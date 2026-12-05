//! A reference calculation of the arena's accounting, as decision 0008
//! states it. Each call derives the usage's bounds from every unit's
//! normalized contributions. The calculation reads no filesystem, keeps no
//! index between two calls, and charges no first owner.

use std::collections::BTreeMap;
use std::fmt;

/// The namespace in which a filesystem numbers its objects. One subvolume of
/// Btrfs is one namespace, so two subvolumes can hold one inode number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Namespace(pub u64);

/// The space in which a provider's allocation evidence is comparable. Two
/// namespaces can lie in one domain, such as two subvolumes of one Btrfs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Domain(pub u64);

/// The identity of one stored object. Every hard link to the object names
/// the same identity. The identity outlives no reuse of the inode number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectId {
    pub namespace: Namespace,
    pub inode: u64,
}

/// The inode's change time at an observation. Two observations of one
/// identity with different stamps describe different states of the object,
/// or two objects that held the number in turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Stamp {
    pub seconds: i64,
    pub nanoseconds: u32,
}

/// The bytes from `start` up to `start + length` of a domain, at a place
/// that the provider mapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Extent {
    pub start: u64,
    pub length: u64,
}

/// The provider's statement that the object holds the whole allocation of
/// `group`, which is `bytes` long. The statement names no place. Members
/// that state unequal sizes establish no equivalence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Equivalence {
    pub group: u64,
    pub bytes: u64,
}

/// What one observation states of an object's allocation. One object holds
/// each part that applies to it, and every count is of distinct bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Allocation {
    pub domain: Domain,
    /// The bytes that the provider proved no other object shares.
    pub unshared_bytes: u64,
    /// The mapped places that another object of the domain may also hold.
    pub extents: Vec<Extent>,
    /// The allocation that the object holds whole with a group's members.
    pub equivalence: Option<Equivalence>,
    /// The counted bytes whose sharing within the domain stays open.
    pub unestablished_bytes: u64,
    /// The bytes by a method that proves no bound, where one took part.
    pub estimated_bytes: Option<u64>,
}

/// One observation of an object. Several links may name the object, in one
/// unit or in several, and the bounds count it once.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Observation {
    pub id: ObjectId,
    pub changed: Stamp,
    pub allocation: Allocation,
}

/// One normalized fact of a unit's allocation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Contribution {
    /// Bytes of no file object, such as a directory's own blocks, which no
    /// later link or clone can reach.
    Unshared { bytes: u64 },
    /// The summed allocation of objects with one link each, which keep no
    /// identity. The sum joins only bounds that tolerate an overlap, so a
    /// later link or clone of such an object breaks neither bound. The field
    /// `largest` holds the greatest allocation among them.
    Unestablished {
        domain: Domain,
        bytes: u64,
        largest: u64,
    },
    /// Bytes outside every observed object, by a method that proves neither
    /// a lower nor an upper bound.
    Estimated { bytes: u64 },
    /// One observation of an object.
    Object(Observation),
}

/// An object whose observations disagree, with its observing units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub id: ObjectId,
    pub units: Vec<Vec<u8>>,
}

/// Why the reference refused an operation or derived no bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A unit's key holds no byte.
    EmptyKey,
    /// An insertion named a unit that the reference holds.
    DuplicateUnit,
    /// A replacement or a removal named a unit that the reference lacks.
    MissingUnit,
    /// An extent holds no byte.
    EmptyExtent { domain: Domain, start: u64 },
    /// An extent ends beyond the last offset that a `u64` states.
    ExtentOverflow { domain: Domain, start: u64 },
    /// An equivalence states no byte.
    EmptyEquivalence { domain: Domain, group: u64 },
    /// The largest object of an unestablished sum exceeds the sum, or one of
    /// the two is zero while the other is not.
    Largest { bytes: u64, largest: u64 },
    /// Two observations of one object disagree. The error names the least
    /// such identity.
    Conflict { id: ObjectId },
    /// A figure that the bounds report exceeds a `u64`.
    Overflow,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for Error {}

/// The bounds that the recorded contributions prove together. Decision
/// 0008 states when they qualify as a claim of the live filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// The usage is at least this many bytes.
    pub lower_bytes: u64,
    /// The usage is at most this many bytes. An estimate proves no upper
    /// bound, so one estimate of any size leaves none.
    pub upper_bytes: Option<u64>,
    /// The sum of the estimates, or none where no estimate took part.
    pub estimated_bytes: Option<u64>,
}

impl Bounds {
    /// The usage, where both bounds agree.
    pub fn exact(&self) -> Option<u64> {
        self.upper_bytes.filter(|upper| *upper == self.lower_bytes)
    }
}

/// What one domain's evidence holds, before its bounds.
struct Evidence {
    extents: Vec<Extent>,
    /// Each group's bytes, one figure for each distinct object.
    groups: BTreeMap<u64, Vec<u64>>,
    /// The sum of the open bytes, or none once it exceeds a `u64`.
    open_sum: Option<u64>,
    /// The greatest allocation that one identified object proves.
    largest_piece: u64,
    /// The greatest object of the sums that keep no identity.
    pooled_largest: u64,
    /// The identified objects' unshared bytes, or none beyond a `u64`.
    unshared: Option<u64>,
}

impl Default for Evidence {
    fn default() -> Self {
        Evidence {
            extents: Vec::new(),
            groups: BTreeMap::new(),
            open_sum: Some(0),
            largest_piece: 0,
            pooled_largest: 0,
            unshared: Some(0),
        }
    }
}

impl Evidence {
    /// Takes a sum of objects that keep no identity.
    fn pool(&mut self, bytes: u64, largest: u64) {
        self.open_sum = self.open_sum.and_then(|sum| sum.checked_add(bytes));
        self.pooled_largest = self.pooled_largest.max(largest);
    }

    /// Takes one identified object's open bytes, its unshared bytes, and
    /// the whole of its other forms.
    fn hold(&mut self, open: u64, unshared: u64, whole: u64) {
        self.open_sum = self.open_sum.and_then(|sum| sum.checked_add(open));
        self.unshared = self.unshared.and_then(|sum| sum.checked_add(unshared));
        self.largest_piece = self.largest_piece.max(whole);
    }
}

/// A sum of estimates that records whether any estimate took part.
#[derive(Default)]
struct Estimates {
    present: bool,
    sum: Option<u64>,
}

impl Estimates {
    fn add(&mut self, bytes: u64) {
        let held = if self.present { self.sum } else { Some(0) };
        self.sum = held.and_then(|sum| sum.checked_add(bytes));
        self.present = true;
    }
}

/// The units of one scope, each with the contributions of its last
/// observation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reference {
    units: BTreeMap<Vec<u8>, Vec<Contribution>>,
}

impl Reference {
    pub fn new() -> Self {
        Reference::default()
    }

    /// Adds a unit that the reference lacks. A unit may hold no
    /// contribution, which differs from an absent unit.
    pub fn insert(&mut self, key: &[u8], contributions: &[Contribution]) -> Result<(), Error> {
        validate_key(key)?;
        validate(contributions)?;
        if self.units.contains_key(key) {
            return Err(Error::DuplicateUnit);
        }
        self.units.insert(key.to_vec(), contributions.to_vec());
        Ok(())
    }

    /// Replaces every contribution of a unit that the reference holds.
    pub fn replace(&mut self, key: &[u8], contributions: &[Contribution]) -> Result<(), Error> {
        validate_key(key)?;
        validate(contributions)?;
        let Some(held) = self.units.get_mut(key) else {
            return Err(Error::MissingUnit);
        };
        *held = contributions.to_vec();
        Ok(())
    }

    /// Removes a unit that the reference holds, with every contribution.
    pub fn remove(&mut self, key: &[u8]) -> Result<(), Error> {
        validate_key(key)?;
        match self.units.remove(key) {
            Some(_) => Ok(()),
            None => Err(Error::MissingUnit),
        }
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        self.units.contains_key(key)
    }

    pub fn unit_count(&self) -> usize {
        self.units.len()
    }

    /// Each object whose observations disagree, ordered by identity. Each
    /// conflict lists its units ordered by key.
    pub fn conflicts(&self) -> Result<Vec<Conflict>, Error> {
        let mut seen: BTreeMap<ObjectId, (Observation, Vec<Vec<u8>>, bool)> = BTreeMap::new();
        for (key, contributions) in &self.units {
            for contribution in contributions {
                let Contribution::Object(observation) = contribution else {
                    continue;
                };
                let stated = merged(observation)?;
                let entry = seen
                    .entry(stated.id)
                    .or_insert_with(|| (stated.clone(), Vec::new(), false));
                entry.2 |= entry.0 != stated;
                if entry.1.last() != Some(key) {
                    entry.1.push(key.clone());
                }
            }
        }
        Ok(seen
            .into_iter()
            .filter(|(_, (_, _, disagree))| *disagree)
            .map(|(id, (_, units, _))| Conflict { id, units })
            .collect())
    }

    /// Derives the bounds from every unit's contributions. A conflict takes
    /// precedence over an overflow. An upper bound that an estimate removes
    /// overflows nothing.
    pub fn bounds(&self) -> Result<Bounds, Error> {
        if let Some(conflict) = self.conflicts()?.first() {
            return Err(Error::Conflict { id: conflict.id });
        }
        let mut unshared = Some(0_u64);
        let mut estimates = Estimates::default();
        let mut domains: BTreeMap<Domain, Evidence> = BTreeMap::new();
        let mut objects: BTreeMap<ObjectId, &Allocation> = BTreeMap::new();
        for contribution in self.units.values().flatten() {
            match contribution {
                Contribution::Unshared { bytes } => {
                    unshared = unshared.and_then(|sum| sum.checked_add(*bytes));
                }
                Contribution::Estimated { bytes } => estimates.add(*bytes),
                Contribution::Unestablished {
                    domain,
                    bytes,
                    largest,
                } => domains.entry(*domain).or_default().pool(*bytes, *largest),
                Contribution::Object(observation) => {
                    objects.insert(observation.id, &observation.allocation);
                }
            }
        }
        for allocation in objects.values() {
            if let Some(bytes) = allocation.estimated_bytes {
                estimates.add(bytes);
            }
            let evidence = domains.entry(allocation.domain).or_default();
            evidence.extents.extend(&allocation.extents);
            if let Some(equivalence) = allocation.equivalence {
                evidence
                    .groups
                    .entry(equivalence.group)
                    .or_default()
                    .push(equivalence.bytes);
            }
            // One object counts each byte in one form, so its forms add up.
            let mut whole = Some(allocation.unestablished_bytes);
            for extent in union(allocation.extents.clone())? {
                whole = whole.and_then(|sum| sum.checked_add(extent.length));
            }
            if let Some(equivalence) = allocation.equivalence {
                whole = whole.and_then(|sum| sum.checked_add(equivalence.bytes));
            }
            let whole = whole.ok_or(Error::Overflow)?;
            evidence.hold(
                allocation.unestablished_bytes,
                allocation.unshared_bytes,
                whole,
            );
        }
        let mut lower = unshared;
        let mut upper = unshared;
        for evidence in domains.into_values() {
            let (domain_lower, domain_upper) = domain_bounds(evidence)?;
            lower = lower.and_then(|sum| sum.checked_add(domain_lower));
            upper = upper.and_then(|sum| sum.checked_add(domain_upper?));
        }
        let (upper_bytes, estimated_bytes) = if estimates.present {
            (None, Some(estimates.sum.ok_or(Error::Overflow)?))
        } else {
            (Some(upper.ok_or(Error::Overflow)?), None)
        };
        Ok(Bounds {
            lower_bytes: lower.ok_or(Error::Overflow)?,
            upper_bytes,
            estimated_bytes,
        })
    }
}

/// The least and the greatest allocation that one domain's evidence admits.
/// The upper figure is none once it exceeds a `u64`.
fn domain_bounds(evidence: Evidence) -> Result<(u64, Option<u64>), Error> {
    let mut mapped = 0_u64;
    for extent in union(evidence.extents)? {
        // The union of extents within a `u64` of offsets fits a `u64`.
        mapped += extent.length;
    }
    // Evidence without a place may lie within the mapped bytes or within
    // other such evidence, so the union holds at least the greatest piece.
    let mut lower = mapped.max(evidence.largest_piece);
    let mut upper = evidence
        .open_sum
        .and_then(|sum| sum.checked_add(mapped))
        .and_then(|sum| sum.checked_add(evidence.unshared?));
    for bytes in evidence.groups.values() {
        let greatest = bytes.iter().copied().max().unwrap_or(0);
        let agree = bytes.iter().all(|held| *held == greatest);
        // Agreeing members hold one allocation. Members whose sizes differ
        // establish no equivalence, so each counts as bytes of open sharing.
        let most = if agree {
            Some(greatest)
        } else {
            bytes
                .iter()
                .try_fold(0_u64, |sum, held| sum.checked_add(*held))
        };
        lower = lower.max(greatest);
        upper = upper.and_then(|sum| sum.checked_add(most?));
    }
    // Unshared bytes lie apart from every other identified byte. A pooled
    // object may be an identified one that returned, so it only competes.
    let identified = evidence
        .unshared
        .and_then(|sum| sum.checked_add(lower))
        .ok_or(Error::Overflow)?;
    Ok((identified.max(evidence.pooled_largest), upper))
}

fn validate_key(key: &[u8]) -> Result<(), Error> {
    if key.is_empty() {
        return Err(Error::EmptyKey);
    }
    Ok(())
}

fn validate(contributions: &[Contribution]) -> Result<(), Error> {
    for contribution in contributions {
        match contribution {
            Contribution::Unestablished { bytes, largest, .. } => {
                if largest > bytes || (*largest == 0) != (*bytes == 0) {
                    return Err(Error::Largest {
                        bytes: *bytes,
                        largest: *largest,
                    });
                }
            }
            Contribution::Object(observation) => {
                let allocation = &observation.allocation;
                let domain = allocation.domain;
                for extent in &allocation.extents {
                    if extent.length == 0 {
                        return Err(Error::EmptyExtent {
                            domain,
                            start: extent.start,
                        });
                    }
                    end_of(domain, *extent)?;
                }
                if let Some(equivalence) = allocation.equivalence
                    && equivalence.bytes == 0
                {
                    return Err(Error::EmptyEquivalence {
                        domain,
                        group: equivalence.group,
                    });
                }
            }
            Contribution::Unshared { .. } | Contribution::Estimated { .. } => {}
        }
    }
    Ok(())
}

/// The byte after the last byte of `extent`.
fn end_of(domain: Domain, extent: Extent) -> Result<u64, Error> {
    extent
        .start
        .checked_add(extent.length)
        .ok_or(Error::ExtentOverflow {
            domain,
            start: extent.start,
        })
}

/// The observation with its extents as their union, so two observations
/// that split the same bytes differently compare as equal.
fn merged(observation: &Observation) -> Result<Observation, Error> {
    let mut stated = observation.clone();
    stated.allocation.extents = union(stated.allocation.extents)?;
    Ok(stated)
}

/// The union of one domain's extents, ordered by start. No two of them
/// overlap or touch.
fn union(mut extents: Vec<Extent>) -> Result<Vec<Extent>, Error> {
    extents.sort_unstable();
    let mut merged: Vec<Extent> = Vec::new();
    for extent in extents {
        let end = extent
            .start
            .checked_add(extent.length)
            .ok_or(Error::Overflow)?;
        if let Some(last) = merged.last_mut() {
            let last_end = last.start + last.length;
            if extent.start <= last_end {
                last.length = last_end.max(end) - last.start;
                continue;
            }
        }
        merged.push(extent);
    }
    Ok(merged)
}
