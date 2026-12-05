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

/// One normalized fact of a unit's allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Contribution {
    /// Bytes that this unit alone references.
    Exclusive { bytes: u64 },
    /// An object that several links may name, in one unit or in several.
    /// The aggregate counts the object once.
    Object { id: ObjectId, bytes: u64 },
    /// The bytes from `start` up to `start + length` of one allocation
    /// space. A space is one filesystem under one provider's semantics, so
    /// ranges of two spaces never overlap. The aggregate counts the union
    /// of a space's ranges.
    Range { space: u64, start: u64, length: u64 },
    /// Bytes whose sharing the provider could not establish. The aggregate
    /// keeps them apart from every other figure.
    Unknown { bytes: u64 },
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
    /// Two contributions give one object different sizes. The error names
    /// the least such identity.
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
                "two contributions give inode {} of filesystem {} different sizes",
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
    /// The size of each distinct object, counted once.
    pub object_bytes: u64,
    /// The size of the union of each space's ranges.
    pub range_bytes: u64,
    /// The sum of the contributions of unknown sharing.
    pub unknown_bytes: u64,
}

impl Aggregate {
    /// The allocation that the contributions establish: the exclusive
    /// bytes, the objects, and the ranges. It leaves the unknown bytes out.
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
        validate(key, contributions)?;
        if self.units.contains_key(key) {
            return Err(Error::DuplicateUnit);
        }
        self.units.insert(key.to_owned(), contributions.to_vec());
        Ok(())
    }

    /// Replaces every contribution of a unit that the model holds. No
    /// contribution of the earlier observation remains.
    pub fn replace(&mut self, key: &str, contributions: &[Contribution]) -> Result<(), Error> {
        validate(key, contributions)?;
        let Some(held) = self.units.get_mut(key) else {
            return Err(Error::MissingUnit);
        };
        *held = contributions.to_vec();
        Ok(())
    }

    /// Removes a unit that the model holds, with every contribution of it.
    pub fn remove(&mut self, key: &str) -> Result<(), Error> {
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
    /// between two sizes of one object takes precedence over an overflow.
    pub fn aggregate(&self) -> Result<Aggregate, Error> {
        let mut exclusive_bytes = Some(0_u64);
        let mut unknown_bytes = Some(0_u64);
        let mut objects: BTreeMap<ObjectId, u64> = BTreeMap::new();
        let mut conflict: Option<ObjectId> = None;
        let mut ranges: Vec<(u64, u64, u64)> = Vec::new();
        for contribution in self.units.values().flatten() {
            match *contribution {
                Contribution::Exclusive { bytes } => {
                    exclusive_bytes = exclusive_bytes.and_then(|sum| sum.checked_add(bytes));
                }
                Contribution::Unknown { bytes } => {
                    unknown_bytes = unknown_bytes.and_then(|sum| sum.checked_add(bytes));
                }
                Contribution::Object { id, bytes } => {
                    let held = *objects.entry(id).or_insert(bytes);
                    if held != bytes {
                        conflict = Some(conflict.map_or(id, |least| least.min(id)));
                    }
                }
                Contribution::Range {
                    space,
                    start,
                    length,
                } => {
                    let end = start.checked_add(length).ok_or(Error::RangeOverflow {
                        space,
                        start,
                        length,
                    })?;
                    ranges.push((space, start, end));
                }
            }
        }
        if let Some(id) = conflict {
            return Err(Error::ConflictingObject { id });
        }
        let mut object_bytes = 0_u64;
        for bytes in objects.values() {
            object_bytes = object_bytes.checked_add(*bytes).ok_or(Error::Overflow)?;
        }
        Ok(Aggregate {
            exclusive_bytes: exclusive_bytes.ok_or(Error::Overflow)?,
            object_bytes,
            range_bytes: union_bytes(ranges)?,
            unknown_bytes: unknown_bytes.ok_or(Error::Overflow)?,
        })
    }
}

/// Refuses a key without a character and a range that holds no byte or
/// ends beyond a `u64`.
fn validate(key: &str, contributions: &[Contribution]) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::EmptyKey);
    }
    for contribution in contributions {
        if let Contribution::Range {
            space,
            start,
            length,
        } = *contribution
        {
            if length == 0 {
                return Err(Error::EmptyRange { space, start });
            }
            if start.checked_add(length).is_none() {
                return Err(Error::RangeOverflow {
                    space,
                    start,
                    length,
                });
            }
        }
    }
    Ok(())
}

/// The bytes that the ranges cover, each byte of each space once. Each
/// range states its space, its first byte, and the byte after its last.
fn union_bytes(mut ranges: Vec<(u64, u64, u64)>) -> Result<u64, Error> {
    ranges.sort_unstable();
    let mut total = 0_u64;
    let mut open: Option<(u64, u64, u64)> = None;
    for (space, start, end) in ranges {
        match open {
            Some((open_space, open_start, open_end))
                if open_space == space && start <= open_end =>
            {
                open = Some((open_space, open_start, open_end.max(end)));
            }
            Some((_, open_start, open_end)) => {
                total = total
                    .checked_add(open_end - open_start)
                    .ok_or(Error::Overflow)?;
                open = Some((space, start, end));
            }
            None => open = Some((space, start, end)),
        }
    }
    if let Some((_, open_start, open_end)) = open {
        total = total
            .checked_add(open_end - open_start)
            .ok_or(Error::Overflow)?;
    }
    Ok(total)
}
