//! A pure model of the arena's accounting, as decision 0008 states it.
//!
//! The model holds each measurement unit's normalized contributions and
//! derives the aggregate from all of them on every call. It reads no
//! filesystem and no pressure, keeps no index between two calls, and charges
//! no unit for allocation that another unit also references. A later index
//! checks its totals against this model, which a reader verifies by reading.

use std::collections::BTreeMap;
use std::fmt;

/// The identity of one stored object: its filesystem and its inode. Every
/// hard link to the object names the same identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId {
    pub filesystem: u64,
    pub inode: u64,
}

/// The bytes from `start` up to `start + length` of one allocation space.
/// A space is one filesystem under one provider's semantics, so ranges of
/// two spaces never overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllocationRange {
    pub space: u64,
    pub start: u64,
    pub length: u64,
}

/// What one observation states of an object's allocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Allocation {
    /// The object holds this many bytes, and no other object shares them.
    Whole { bytes: u64 },
    /// The object holds these ranges, which another object may also hold.
    /// The aggregate counts the union of every object's ranges.
    Ranges(Vec<AllocationRange>),
    /// The object holds this many bytes, and the provider could not
    /// establish whether another object shares them.
    Unknown { bytes: u64 },
}

/// One normalized fact of a unit's allocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Contribution {
    /// Bytes that this unit alone references, outside every object.
    Exclusive { bytes: u64 },
    /// Bytes outside every object whose sharing the provider could not
    /// establish.
    Unknown { bytes: u64 },
    /// One observation of an object. Several links may name the object, in
    /// one unit or in several, and the aggregate counts it once. Every
    /// observation of one object must state the same allocation.
    Object {
        id: ObjectId,
        allocation: Allocation,
    },
}

/// Why the model refused an operation or derived no aggregate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A unit's key holds no character.
    EmptyKey,
    /// An insertion named a unit that the model holds.
    DuplicateUnit,
    /// A replacement or a removal named a unit that the model lacks.
    MissingUnit,
    /// A range holds no byte.
    EmptyRange { space: u64, start: u64 },
    /// A range ends beyond the last offset that a `u64` states.
    RangeOverflow { space: u64, start: u64, length: u64 },
    /// Two observations give one object different allocations. The error
    /// names the least such identity.
    ConflictingObject { id: ObjectId },
    /// A figure of the aggregate exceeds a `u64`.
    Overflow,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::EmptyKey => write!(formatter, "the unit's key is empty"),
            Error::DuplicateUnit => write!(formatter, "the model already holds the unit"),
            Error::MissingUnit => write!(formatter, "the model holds no such unit"),
            Error::EmptyRange { space, start } => {
                write!(
                    formatter,
                    "the range at {start} of space {space} holds no byte"
                )
            }
            Error::RangeOverflow {
                space,
                start,
                length,
            } => write!(
                formatter,
                "the range of {length} bytes at {start} of space {space} ends beyond a u64"
            ),
            Error::ConflictingObject { id } => write!(
                formatter,
                "two observations give inode {} of filesystem {} different allocations",
                id.inode, id.filesystem
            ),
            Error::Overflow => write!(formatter, "a figure of the aggregate exceeds a u64"),
        }
    }
}

impl std::error::Error for Error {}

/// The figures that the model derives from every unit's contributions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aggregate {
    /// The sum of the exclusive contributions.
    pub exclusive_bytes: u64,
    /// The size of each distinct object that states its whole size.
    pub object_bytes: u64,
    /// The size of the union of every object's ranges.
    pub range_bytes: u64,
    /// The bytes of unknown sharing: each such object once, and each such
    /// contribution outside an object.
    pub unknown_bytes: u64,
}

impl Aggregate {
    /// The allocation that the contributions establish: the exclusive
    /// bytes, the whole objects, and the ranges. It leaves the unknown
    /// bytes out.
    pub fn established_bytes(&self) -> Result<u64, Error> {
        self.exclusive_bytes
            .checked_add(self.object_bytes)
            .and_then(|bytes| bytes.checked_add(self.range_bytes))
            .ok_or(Error::Overflow)
    }
}

/// The units of one scope, each with the contributions of its last
/// observation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    units: BTreeMap<String, Vec<Contribution>>,
}

impl Model {
    /// A model that holds no unit.
    pub fn new() -> Self {
        Model::default()
    }

    /// Adds a unit that the model lacks. A unit may hold no contribution,
    /// which differs from an absent unit.
    pub fn insert(&mut self, key: &str, contributions: &[Contribution]) -> Result<(), Error> {
        validate_key(key)?;
        validate(contributions)?;
        if self.units.contains_key(key) {
            return Err(Error::DuplicateUnit);
        }
        self.units.insert(key.to_owned(), contributions.to_vec());
        Ok(())
    }

    /// Replaces every contribution of a unit that the model holds. No
    /// contribution of the earlier observation remains.
    pub fn replace(&mut self, key: &str, contributions: &[Contribution]) -> Result<(), Error> {
        validate_key(key)?;
        validate(contributions)?;
        let Some(held) = self.units.get_mut(key) else {
            return Err(Error::MissingUnit);
        };
        *held = contributions.to_vec();
        Ok(())
    }

    /// Removes a unit that the model holds, with every contribution of it.
    pub fn remove(&mut self, key: &str) -> Result<(), Error> {
        validate_key(key)?;
        match self.units.remove(key) {
            Some(_) => Ok(()),
            None => Err(Error::MissingUnit),
        }
    }

    /// Whether the model holds the unit.
    pub fn contains(&self, key: &str) -> bool {
        self.units.contains_key(key)
    }

    /// How many units the model holds.
    pub fn unit_count(&self) -> usize {
        self.units.len()
    }

    /// Derives the aggregate from every unit's contributions. A conflict
    /// between two observations of one object takes precedence over an
    /// overflow.
    pub fn aggregate(&self) -> Result<Aggregate, Error> {
        let mut exclusive_bytes = Some(0_u64);
        let mut unknown_bytes = Some(0_u64);
        let mut objects: BTreeMap<ObjectId, Allocation> = BTreeMap::new();
        let mut conflict: Option<ObjectId> = None;
        for contribution in self.units.values().flatten() {
            match contribution {
                Contribution::Exclusive { bytes } => {
                    exclusive_bytes = exclusive_bytes.and_then(|sum| sum.checked_add(*bytes));
                }
                Contribution::Unknown { bytes } => {
                    unknown_bytes = unknown_bytes.and_then(|sum| sum.checked_add(*bytes));
                }
                Contribution::Object { id, allocation } => {
                    let stated = merged(allocation)?;
                    let held = objects.entry(*id).or_insert_with(|| stated.clone());
                    if *held != stated {
                        conflict = Some(conflict.map_or(*id, |least| least.min(*id)));
                    }
                }
            }
        }
        if let Some(id) = conflict {
            return Err(Error::ConflictingObject { id });
        }
        let mut object_bytes = 0_u64;
        let mut ranges: Vec<AllocationRange> = Vec::new();
        for allocation in objects.values() {
            match allocation {
                Allocation::Whole { bytes } => {
                    object_bytes = object_bytes.checked_add(*bytes).ok_or(Error::Overflow)?;
                }
                Allocation::Unknown { bytes } => {
                    unknown_bytes = unknown_bytes.and_then(|sum| sum.checked_add(*bytes));
                }
                Allocation::Ranges(held) => ranges.extend(held),
            }
        }
        let mut range_bytes = 0_u64;
        for range in union(ranges)? {
            range_bytes = range_bytes
                .checked_add(range.length)
                .ok_or(Error::Overflow)?;
        }
        Ok(Aggregate {
            exclusive_bytes: exclusive_bytes.ok_or(Error::Overflow)?,
            object_bytes,
            range_bytes,
            unknown_bytes: unknown_bytes.ok_or(Error::Overflow)?,
        })
    }
}

/// Refuses a key without a character.
fn validate_key(key: &str) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::EmptyKey);
    }
    Ok(())
}

/// Refuses a range that holds no byte or ends beyond a `u64`.
fn validate(contributions: &[Contribution]) -> Result<(), Error> {
    for contribution in contributions {
        let Contribution::Object {
            allocation: Allocation::Ranges(ranges),
            ..
        } = contribution
        else {
            continue;
        };
        for range in ranges {
            if range.length == 0 {
                return Err(Error::EmptyRange {
                    space: range.space,
                    start: range.start,
                });
            }
            end_of(*range)?;
        }
    }
    Ok(())
}

/// The byte after the last byte of `range`.
fn end_of(range: AllocationRange) -> Result<u64, Error> {
    range
        .start
        .checked_add(range.length)
        .ok_or(Error::RangeOverflow {
            space: range.space,
            start: range.start,
            length: range.length,
        })
}

/// The allocation with its ranges as their union, so two observations that
/// split the same bytes differently compare as equal.
fn merged(allocation: &Allocation) -> Result<Allocation, Error> {
    match allocation {
        Allocation::Ranges(ranges) => Ok(Allocation::Ranges(union(ranges.clone())?)),
        Allocation::Whole { .. } | Allocation::Unknown { .. } => Ok(allocation.clone()),
    }
}

/// The union of the ranges: ranges in the order of their spaces and their
/// starts, of which no two overlap or touch.
fn union(mut ranges: Vec<AllocationRange>) -> Result<Vec<AllocationRange>, Error> {
    ranges.sort_unstable();
    let mut merged: Vec<AllocationRange> = Vec::new();
    for range in ranges {
        let end = end_of(range)?;
        if let Some(last) = merged.last_mut() {
            let last_end = end_of(*last)?;
            if last.space == range.space && range.start <= last_end {
                last.length = last_end.max(end) - last.start;
                continue;
            }
        }
        merged.push(range);
    }
    Ok(merged)
}
