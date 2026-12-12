//! The allocation evidence that a scan captures for one file, in the forms
//! of decision 0008. A provider states each byte of a file in one form
//! alone, and it states as proven only what its filesystem answered.

/// The namespace in which a filesystem numbers its objects, which is the
/// device that `stat` names. One subvolume of Btrfs is one namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Namespace(pub(crate) u64);

/// The space in which allocation evidence is comparable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Domain {
    /// A filesystem whose every object lies on the one device that `stat`
    /// names, such as an APFS volume.
    Device(u64),
    /// A filesystem that states its own identity across the devices that
    /// `stat` names for its parts, such as a Btrfs with several subvolumes.
    #[cfg(any(target_os = "linux", test))]
    Filesystem([u8; 16]),
}

/// The identity of one stored object, which every hard link to it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ObjectId {
    pub(crate) namespace: Namespace,
    pub(crate) inode: u64,
}

/// The inode's change time at an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Stamp {
    pub(crate) seconds: i64,
    pub(crate) nanoseconds: u32,
}

impl Stamp {
    /// The stamp of a change time in seconds and nanoseconds. A filesystem
    /// states nanoseconds within one second, and any other count reads as 0.
    pub(crate) fn from_parts(seconds: i64, nanoseconds: i64) -> Self {
        Stamp {
            seconds,
            nanoseconds: u32::try_from(nanoseconds).unwrap_or(0),
        }
    }
}

/// The bytes from `start` up to `start + length` of a domain, at a place
/// that the provider mapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Extent {
    pub(crate) start: u64,
    pub(crate) length: u64,
}

/// A whole allocation that every member of `group` shares, without a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Equivalence {
    pub(crate) group: u64,
    pub(crate) bytes: u64,
}

/// One object's allocation in one domain. Each byte counts in one field
/// alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub(crate) domain: Domain,
    /// Bytes that the filesystem states no other object holds.
    pub(crate) unshared_bytes: u64,
    /// Shared bytes at the places that the filesystem mapped.
    pub(crate) extents: Vec<Extent>,
    /// The whole allocation that the object shares with its group.
    pub(crate) equivalence: Option<Equivalence>,
    /// Bytes of a proven count whose sharing the provider did not establish.
    pub(crate) unestablished_bytes: u64,
    /// The bytes that `stat` reports where the provider could prove no
    /// count, which stands in place of every other field.
    pub(crate) estimated_bytes: Option<u64>,
    /// Why the count is an estimate, where the provider names the cause.
    pub(crate) unproven: Option<Unproven>,
}

/// Why a provider proved no count of a file's allocation. A qualification
/// reads the cause to tell an estimate that a later reading resolves from
/// one that stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    not(target_os = "linux"),
    expect(dead_code, reason = "the Linux provider alone names every cause")
)]
pub(crate) enum Unproven {
    /// The filesystem has assigned an extent no place yet.
    Delayed,
    /// An extent's place is unknown, and no allocation of it is pending.
    Unplaced,
    /// The filesystem compressed, encoded, or encrypted an extent.
    Encoded,
    /// An extent carries a flag that the capture does not know.
    Unrecognized,
    /// The map exceeds the file's allocation, or an extent's end overflows.
    Beyond,
    /// The capture read no complete map of the file.
    Unmapped,
    /// The filesystem did not answer the domain of the entry's blocks.
    Undomained,
    /// The capture could not open the file or read its state.
    Unread,
    /// The file showed another state than the scan read.
    Moved,
}

impl Allocation {
    fn empty(domain: Domain) -> Self {
        Allocation {
            domain,
            unshared_bytes: 0,
            extents: Vec::new(),
            equivalence: None,
            unestablished_bytes: 0,
            estimated_bytes: None,
            unproven: None,
        }
    }

    /// Whether `other` states the same count and the same sharing. The
    /// cause of an estimate is a diagnostic and no part of that evidence.
    pub(crate) fn agrees(&self, other: &Self) -> bool {
        let evidence = |held: &Self| {
            let counts = (held.unshared_bytes, held.unestablished_bytes);
            (held.domain, counts, held.equivalence, held.estimated_bytes)
        };
        evidence(self) == evidence(other) && self.extents == other.extents
    }

    /// This allocation with the cause of its estimate.
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn because(mut self, cause: Unproven) -> Self {
        self.unproven = Some(cause);
        self
    }

    /// An allocation whose count the provider could not prove.
    pub(crate) fn estimated(domain: Domain, bytes: u64) -> Self {
        Allocation {
            estimated_bytes: Some(bytes),
            ..Self::empty(domain)
        }
    }

    /// An allocation of a proven count whose sharing stays open.
    pub(crate) fn unestablished(domain: Domain, bytes: u64) -> Self {
        Allocation {
            unestablished_bytes: bytes,
            ..Self::empty(domain)
        }
    }

    /// An allocation that no other object shares.
    #[cfg(test)]
    pub(crate) fn unshared(domain: Domain, bytes: u64) -> Self {
        Allocation {
            unshared_bytes: bytes,
            ..Self::empty(domain)
        }
    }
}

/// One object as a scan observed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observation {
    pub(crate) id: ObjectId,
    pub(crate) changed: Stamp,
    pub(crate) allocation: Allocation,
}

/// One extent of the kernel's map of a file, as the Linux provider reads
/// it.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub(crate) physical: u64,
    pub(crate) length: u64,
    /// Another object holds the extent too.
    pub(crate) shared: bool,
    /// Why the extent's length is no count of the blocks that it occupies:
    /// the filesystem compressed or encrypted it, or has assigned it no
    /// place. A counted extent names none.
    pub(crate) uncounted: Option<Unproven>,
    /// The data lies inside the filesystem's metadata, at no place.
    pub(crate) inline: bool,
}

#[cfg(any(target_os = "linux", test))]
impl Mapped {
    /// The file's last extent, which states nothing of its allocation.
    pub(crate) const LAST: u32 = 0x1;
    /// The extent's place on the disk is unknown.
    pub(crate) const UNKNOWN: u32 = 0x2;
    /// The filesystem has assigned the extent no place yet.
    const DELAYED: u32 = 0x4;
    /// The filesystem compressed or otherwise encoded the extent.
    pub(crate) const ENCODED: u32 = 0x8;
    /// The filesystem encrypted the extent, and it marks such an extent
    /// encoded too.
    const ENCRYPTED: u32 = 0x80;
    /// The extent's bounds lie on no block boundary.
    const UNALIGNED: u32 = 0x100;
    /// The data lies inside the filesystem's metadata, whole or as a tail.
    const INLINE: u32 = 0x200 | 0x400;
    /// The extent holds allocated blocks without written data.
    const UNWRITTEN: u32 = 0x800;
    /// The filesystem reports several extents as this one.
    const MERGED: u32 = 0x1000;
    /// Another object holds the extent too.
    pub(crate) const SHARED: u32 = 0x2000;

    /// The flags whose meaning the capture knows.
    const KNOWN: u32 = Self::LAST
        | Self::UNKNOWN
        | Self::DELAYED
        | Self::ENCODED
        | Self::ENCRYPTED
        | Self::UNALIGNED
        | Self::INLINE
        | Self::UNWRITTEN
        | Self::MERGED
        | Self::SHARED;

    /// One extent of the kernel's map by its raw `flags`. A flag that the
    /// capture does not know could change what the extent's length means,
    /// so such an extent has no count.
    pub(crate) fn from_flags(physical: u64, length: u64, flags: u32) -> Self {
        // The kernel marks a delayed extent's place unknown too, so the
        // pending allocation names the cause before the unknown place.
        let uncounted = if flags & Self::DELAYED != 0 {
            Some(Unproven::Delayed)
        } else if flags & Self::UNKNOWN != 0 {
            Some(Unproven::Unplaced)
        } else if flags & (Self::ENCODED | Self::ENCRYPTED) != 0 {
            Some(Unproven::Encoded)
        } else if flags & !Self::KNOWN != 0 {
            Some(Unproven::Unrecognized)
        } else {
            None
        };
        Mapped {
            physical,
            length,
            shared: flags & Self::SHARED != 0,
            uncounted,
            inline: flags & Self::INLINE != 0,
        }
    }
}

/// The allocation of a file by its complete map and its `allocated` bytes.
/// A shared extent keeps its place, and an extent that no other object
/// holds is unshared. Inline data and any allocation beyond the map stay
/// open. A map without a count, or beyond the allocation, is an estimate.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn from_map(domain: Domain, allocated: u64, mapped: &[Mapped]) -> Allocation {
    let estimate = |cause| Allocation::estimated(domain, allocated).because(cause);
    // The first cause in the order of `Unproven` names the estimate, so a
    // delayed extent beside an encoded one reads as delayed.
    if let Some(cause) = mapped.iter().filter_map(|extent| extent.uncounted).min() {
        return estimate(cause);
    }
    let mut extents = Vec::new();
    let mut placed = 0_u64;
    let mut unshared_bytes = 0_u64;
    for extent in mapped {
        if extent.inline || extent.length == 0 {
            continue;
        }
        let sum = if extent.shared {
            if extent.physical.checked_add(extent.length).is_none() {
                return estimate(Unproven::Beyond);
            }
            extents.push(Extent {
                start: extent.physical,
                length: extent.length,
            });
            &mut placed
        } else {
            &mut unshared_bytes
        };
        let Some(next) = sum.checked_add(extent.length) else {
            return estimate(Unproven::Beyond);
        };
        *sum = next;
    }
    let rest = placed
        .checked_add(unshared_bytes)
        .and_then(|counted| allocated.checked_sub(counted));
    let Some(unestablished_bytes) = rest else {
        return estimate(Unproven::Beyond);
    };
    Allocation {
        unshared_bytes,
        extents,
        unestablished_bytes,
        ..Allocation::empty(domain)
    }
}

/// What APFS answers about one file's sharing.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ApfsAnswer {
    /// The allocated bytes of every fork.
    pub(crate) allocated: u64,
    /// The allocated bytes of the data fork alone.
    pub(crate) data_allocated: u64,
    /// The bytes that this file alone holds, which its removal frees.
    pub(crate) private: u64,
    /// The number that the file shares with its whole clones.
    pub(crate) clone: u64,
    /// The file's data shares every block with another file.
    pub(crate) shares_all: bool,
}

/// The allocation of a file by what APFS answered about it. A file whose
/// data shares every block is a member of its clone group, without a place.
/// Of any other file, the private bytes are unshared. The rest stays open,
/// since a clone or a snapshot holds it and the attributes name neither.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn from_apfs(domain: Domain, answer: ApfsAnswer) -> Allocation {
    let ApfsAnswer {
        allocated,
        data_allocated,
        private,
        clone,
        shares_all,
    } = answer;
    let data = data_allocated.min(allocated);
    if shares_all && data > 0 {
        let rest = allocated - data;
        let unshared_bytes = private.min(rest);
        return Allocation {
            unshared_bytes,
            equivalence: Some(Equivalence {
                group: clone,
                bytes: data,
            }),
            unestablished_bytes: rest - unshared_bytes,
            ..Allocation::empty(domain)
        };
    }
    let unshared_bytes = private.min(allocated);
    Allocation {
        unshared_bytes,
        unestablished_bytes: allocated - unshared_bytes,
        ..Allocation::empty(domain)
    }
}

/// The allocation of a file by the places of its data. Each of `pieces` is
/// a run with its first place, and `block` is the filesystem's block size.
/// A piece widens to whole blocks and counts once as a mapped place, and
/// the rest stays open. Pieces beyond the allocation return none.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn from_places(
    domain: Domain,
    allocated: u64,
    block: u64,
    pieces: &[(u64, u64)],
) -> Option<Allocation> {
    if block == 0 {
        return None;
    }
    let mut widened = Vec::with_capacity(pieces.len());
    for &(start, length) in pieces {
        if length == 0 {
            continue;
        }
        let end = start.checked_add(length)?.checked_next_multiple_of(block)?;
        widened.push((start - start % block, end));
    }
    widened.sort_unstable();
    let mut extents: Vec<Extent> = Vec::new();
    let mut mapped = 0_u64;
    let mut covered = 0_u64;
    for (start, end) in widened {
        let start = start.max(covered);
        if end <= start {
            continue;
        }
        mapped = mapped.checked_add(end - start)?;
        match extents.last_mut() {
            Some(last) if last.start + last.length == start => last.length += end - start,
            _ => extents.push(Extent {
                start,
                length: end - start,
            }),
        }
        covered = end;
    }
    Some(Allocation {
        extents,
        unestablished_bytes: allocated.checked_sub(mapped)?,
        ..Allocation::empty(domain)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Allocation, ApfsAnswer, Domain, Equivalence, Extent, Mapped, Unproven, from_apfs, from_map,
        from_places,
    };

    #[test]
    fn places_widen_to_their_blocks_and_join() {
        // A file of 100 bytes occupies one block, like its clone.
        let tiny = from_places(DOMAIN, 4096, 4096, &[(8192, 100)]).unwrap();
        assert_eq!(
            tiny.extents,
            vec![Extent {
                start: 8192,
                length: 4096
            }]
        );
        assert_eq!(tiny.unestablished_bytes, 0);
        // Two runs that touch after widening are one place, and a fork
        // beyond the data keeps its sharing open.
        let joined = from_places(DOMAIN, 16384, 4096, &[(4096, 4000), (8192, 4096)]).unwrap();
        assert_eq!(
            joined.extents,
            vec![Extent {
                start: 4096,
                length: 8192
            }]
        );
        assert_eq!(joined.unestablished_bytes, 8192);
        assert_eq!(joined.unshared_bytes, 0);
    }

    #[test]
    fn places_beyond_the_allocation_state_nothing() {
        assert_eq!(from_places(DOMAIN, 4096, 4096, &[(0, 8192)]), None);
        assert_eq!(from_places(DOMAIN, 4096, 0, &[(0, 4096)]), None);
        assert_eq!(
            from_places(DOMAIN, 4096, 4096, &[(u64::MAX - 10, 100)]),
            None
        );
    }

    const DOMAIN: Domain = Domain::Device(7);
    const MIB: u64 = 1 << 20;

    fn extent(physical: u64, length: u64, shared: bool) -> Mapped {
        Mapped {
            physical,
            length,
            shared,
            uncounted: None,
            inline: false,
        }
    }

    /// The estimate of `bytes` that names `cause`.
    fn estimate(bytes: u64, cause: Unproven) -> Allocation {
        Allocation::estimated(DOMAIN, bytes).because(cause)
    }

    #[test]
    fn an_estimates_cause_is_no_part_of_its_evidence() {
        let moved = estimate(4 * MIB, Unproven::Moved);
        assert!(moved.agrees(&estimate(4 * MIB, Unproven::Delayed)));
        assert!(moved.agrees(&Allocation::estimated(DOMAIN, 4 * MIB)));
        assert!(!moved.agrees(&estimate(8 * MIB, Unproven::Moved)));
        assert!(!moved.agrees(&Allocation::unshared(DOMAIN, 4 * MIB)));
    }

    #[test]
    fn a_map_without_sharing_is_unshared() {
        let allocation = from_map(DOMAIN, 4 * MIB, &[extent(100 * MIB, 4 * MIB, false)]);
        assert_eq!(allocation, Allocation::unshared(DOMAIN, 4 * MIB));
    }

    #[test]
    fn a_diverged_clone_keeps_its_shared_extent_and_its_own_bytes() {
        let mapped = [
            extent(900 * MIB, MIB, false),
            extent(101 * MIB, 3 * MIB, true),
        ];
        let domain = Domain::Filesystem([7; 16]);
        let allocation = from_map(domain, 4 * MIB, &mapped);
        assert_eq!(allocation.domain, domain);
        assert_eq!(allocation.unshared_bytes, MIB);
        assert_eq!(
            allocation.extents,
            vec![Extent {
                start: 101 * MIB,
                length: 3 * MIB
            }]
        );
        assert_eq!(allocation.unestablished_bytes, 0);
        assert_eq!(allocation.estimated_bytes, None);
    }

    #[test]
    fn an_extent_without_a_count_leaves_an_estimate() {
        let mut encoded = extent(5 * MIB, 128 * 1024, true);
        encoded.uncounted = Some(Unproven::Encoded);
        let allocation = from_map(DOMAIN, 4 * MIB, &[extent(MIB, MIB, false), encoded]);
        assert_eq!(allocation, estimate(4 * MIB, Unproven::Encoded));
        // A pending allocation beside it names the estimate, since a later
        // reading resolves that one.
        let mut delayed = extent(0, MIB, false);
        delayed.uncounted = Some(Unproven::Delayed);
        let allocation = from_map(DOMAIN, 4 * MIB, &[encoded, delayed]);
        assert_eq!(allocation, estimate(4 * MIB, Unproven::Delayed));
    }

    #[test]
    fn inline_data_reaches_no_place() {
        // Decision 0008 lets no extent without a known place yield
        // unshared bytes, whether the kernel marks it shared or not.
        for shared in [false, true] {
            let mut inline = extent(0, 4096, shared);
            inline.inline = true;
            let allocation = from_map(DOMAIN, 4096, &[inline]);
            assert!(allocation.extents.is_empty());
            assert_eq!(allocation.unshared_bytes, 0);
            assert_eq!(allocation.unestablished_bytes, 4096);
            assert_eq!(allocation.estimated_bytes, None);
        }
    }

    #[test]
    fn allocation_beyond_the_map_stays_open() {
        // A block of extended attributes counts in the file's blocks and in
        // no extent of its data.
        let mapped = [extent(100 * MIB, 4 * MIB, false)];
        let allocation = from_map(DOMAIN, 4 * MIB + 4096, &mapped);
        assert_eq!(allocation.unshared_bytes, 4 * MIB);
        assert_eq!(allocation.unestablished_bytes, 4096);
        assert_eq!(allocation.estimated_bytes, None);

        let allocation = from_map(DOMAIN, MIB, &mapped);
        assert_eq!(allocation, estimate(MIB, Unproven::Beyond));
    }

    #[test]
    fn a_flag_that_the_capture_does_not_know_leaves_no_count() {
        let known = Mapped::from_flags(MIB, MIB, Mapped::SHARED | Mapped::LAST | 0x800 | 0x1000);
        assert!(known.shared && known.uncounted.is_none() && !known.inline);
        let inline = Mapped::from_flags(0, 4096, 0x100 | 0x200 | Mapped::LAST);
        assert!(inline.inline && inline.uncounted.is_none() && !inline.shared);
        // The kernel marks a delayed extent's place unknown as well.
        for (flags, cause) in [
            (Mapped::UNKNOWN, Unproven::Unplaced),
            (0x4, Unproven::Delayed),
            (0x4 | Mapped::UNKNOWN | Mapped::LAST, Unproven::Delayed),
            (Mapped::ENCODED, Unproven::Encoded),
            (0x80, Unproven::Encoded),
        ] {
            let extent = Mapped::from_flags(MIB, MIB, flags);
            assert_eq!(extent.uncounted, Some(cause), "{flags:#x}");
        }
        // No header names these bits, with or without a shared extent.
        for flags in [0x10, 0x4000, 0x8000_0000, Mapped::SHARED | 0x4000] {
            let extent = Mapped::from_flags(MIB, MIB, flags);
            assert_eq!(extent.uncounted, Some(Unproven::Unrecognized), "{flags:#x}");
            let allocation = from_map(DOMAIN, MIB, &[extent]);
            assert_eq!(allocation, estimate(MIB, Unproven::Unrecognized));
        }
    }

    #[test]
    fn shared_extents_beyond_the_allocation_leave_an_estimate() {
        let allocation = from_map(DOMAIN, MIB, &[extent(MIB, 2 * MIB, true)]);
        assert_eq!(allocation, estimate(MIB, Unproven::Beyond));
        let allocation = from_map(DOMAIN, MIB, &[extent(u64::MAX, 2, true)]);
        assert_eq!(allocation, estimate(MIB, Unproven::Beyond));
    }

    fn answer(private: u64, shares_all: bool) -> ApfsAnswer {
        ApfsAnswer {
            allocated: 4 * MIB,
            data_allocated: 4 * MIB,
            private,
            clone: 42,
            shares_all,
        }
    }

    #[test]
    fn a_file_that_nothing_else_holds_is_unshared() {
        let allocation = from_apfs(DOMAIN, answer(4 * MIB, false));
        assert_eq!(allocation, Allocation::unshared(DOMAIN, 4 * MIB));
    }

    #[test]
    fn bytes_that_a_snapshot_holds_are_not_unshared() {
        // The file has no clone, and a snapshot keeps three of its four
        // mebibytes, which a removal of the file would not free.
        let allocation = from_apfs(DOMAIN, answer(MIB, false));
        assert_eq!(allocation.unshared_bytes, MIB);
        assert_eq!(allocation.unestablished_bytes, 3 * MIB);
    }

    #[test]
    fn a_whole_clone_is_a_member_of_its_group() {
        let allocation = from_apfs(DOMAIN, answer(0, true));
        assert_eq!(
            allocation.equivalence,
            Some(Equivalence {
                group: 42,
                bytes: 4 * MIB
            })
        );
        assert_eq!(allocation.unshared_bytes, 0);
        assert_eq!(allocation.unestablished_bytes, 0);
    }

    #[test]
    fn a_whole_clone_keeps_its_other_forks_apart() {
        let mut forked = answer(MIB / 2, true);
        forked.allocated = 5 * MIB;
        let allocation = from_apfs(DOMAIN, forked);
        assert_eq!(allocation.unshared_bytes, MIB / 2);
        assert_eq!(allocation.unestablished_bytes, MIB / 2);
        assert_eq!(
            allocation.equivalence.map(|group| group.bytes),
            Some(4 * MIB)
        );
    }

    #[test]
    fn a_diverged_clone_proves_its_private_bytes_alone() {
        let allocation = from_apfs(DOMAIN, answer(MIB, false));
        assert_eq!(allocation.unshared_bytes, MIB);
        assert_eq!(allocation.unestablished_bytes, 3 * MIB);
        assert_eq!(allocation.equivalence, None);
    }

    #[test]
    fn private_bytes_beyond_the_allocation_never_exceed_it() {
        let allocation = from_apfs(DOMAIN, answer(9 * MIB, false));
        assert_eq!(allocation.unshared_bytes, 4 * MIB);
        assert_eq!(allocation.unestablished_bytes, 0);
    }
}

/// The reference calculation of decision 0008, which the fixtures hold the
/// captured evidence against.
#[cfg(test)]
#[expect(
    dead_code,
    reason = "the fixtures insert one unit and read its bounds, and use no other part"
)]
#[path = "../tests/support/accounting.rs"]
mod reference;

/// Real files on the filesystem of the temporary directory. Each fixture
/// compares the bounds of the captured evidence with an allocation that
/// the fixture knows from its own construction.
#[cfg(test)]
mod fixtures {
    use std::fs::{self, File, OpenOptions};
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::sync::Arc;

    use tempfile::TempDir;

    use super::reference::{self, Contribution, Reference};
    use super::{Domain, Observation};
    use crate::scan::SharedScan;

    const MIB: usize = 1 << 20;

    /// `bytes` bytes that no filesystem compresses, so a fixture that
    /// expects a proven count holds on a mount that compresses.
    fn noise(bytes: usize, seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..bytes)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect()
    }

    /// Writes `bytes` bytes of noise, and syncs them.
    fn fill(path: &Path, bytes: usize, seed: u64) {
        let mut file = File::create(path).unwrap();
        file.write_all(&noise(bytes, seed)).unwrap();
        file.sync_all().unwrap();
    }

    /// Clones `from` to `to`, and returns whether the filesystem did.
    #[cfg(target_os = "macos")]
    fn clone(from: &Path, to: &Path) -> bool {
        use rustix::fs::{CWD, CloneFlags, fclonefileat};

        let source = File::open(from).unwrap();
        fclonefileat(&source, CWD, to, CloneFlags::empty()).is_ok()
    }

    #[cfg(target_os = "linux")]
    fn clone(from: &Path, to: &Path) -> bool {
        use rustix::io::Errno;

        let source = File::open(from).unwrap();
        let target = File::create(to).unwrap();
        let cloned = match rustix::fs::ioctl_ficlone(&target, &source) {
            Ok(()) => true,
            // A filesystem that clones no file refuses in one of these
            // ways, and any other error is a failure of the fixture.
            Err(Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL | Errno::XDEV) => false,
            Err(errno) => panic!("the clone of {} failed: {errno}", from.display()),
        };
        target.sync_all().unwrap();
        cloned
    }

    /// Whether a Btrfs holds the temporary directory, by the filesystem's
    /// own number.
    #[cfg(target_os = "linux")]
    fn on_btrfs() -> bool {
        let kind = rustix::fs::statfs(std::env::temp_dir()).unwrap().f_type;
        i128::from(kind) & 0xFFFF_FFFF == 0x9123_683E
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn clone(_from: &Path, _to: &Path) -> bool {
        false
    }

    fn allocated(path: &Path) -> u64 {
        fs::symlink_metadata(path).unwrap().blocks() * 512
    }

    /// The regular files that a capturing scan of `root` observed. A
    /// fixture of files knows the allocation of its files alone, so the
    /// directories that hold them stay out, whatever blocks they hold.
    fn observe(root: &Path) -> Vec<Observation> {
        let mut files = std::collections::HashSet::new();
        let mut pending = vec![root.to_path_buf()];
        while let Some(path) = pending.pop() {
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                pending.extend(
                    fs::read_dir(&path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
            } else if meta.is_file() {
                files.insert((meta.dev(), meta.ino()));
            }
        }
        observe_all(root)
            .into_iter()
            .filter(|observation| {
                files.contains(&(observation.id.namespace.0, observation.id.inode))
            })
            .collect()
    }

    /// Every object that a capturing scan of `root` observed.
    fn observe_all(root: &Path) -> Vec<Observation> {
        let mut scan = SharedScan::default().capturing();
        scan.measure(root, Arc::new(|_| false)).unwrap();
        flatten(scan.take_units())
    }

    /// The objects of `units` in their order, as one list.
    fn flatten(units: Vec<crate::scan::CapturedUnit>) -> Vec<Observation> {
        units.into_iter().flat_map(|unit| unit.observed).collect()
    }

    /// The bounds that the reference derives from one unit of `observed`.
    fn bounds(observed: &[Observation]) -> reference::Bounds {
        bounds_of(&[observed])
    }

    /// The bounds that the reference derives from `units`, each a unit of
    /// its own with the files that one measurement captured.
    fn bounds_of(units: &[&[Observation]]) -> reference::Bounds {
        let mut domains: Vec<Domain> = Vec::new();
        let mut reference = Reference::new();
        for (index, observed) in units.iter().enumerate() {
            let contributions = contributions(observed, &mut domains);
            let key = format!("unit-{index}");
            reference.insert(key.as_bytes(), &contributions).unwrap();
        }
        reference.bounds().unwrap()
    }

    /// The reference's form of `observed`. Each domain takes its place in
    /// `domains` as its number.
    fn contributions(observed: &[Observation], domains: &mut Vec<Domain>) -> Vec<Contribution> {
        observed
            .iter()
            .map(|observation| {
                let allocation = &observation.allocation;
                let domain = domains
                    .iter()
                    .position(|known| *known == allocation.domain)
                    .unwrap_or_else(|| {
                        domains.push(allocation.domain);
                        domains.len() - 1
                    });
                Contribution::Object(reference::Observation {
                    id: reference::ObjectId {
                        namespace: reference::Namespace(observation.id.namespace.0),
                        inode: observation.id.inode,
                    },
                    changed: reference::Stamp {
                        seconds: observation.changed.seconds,
                        nanoseconds: observation.changed.nanoseconds,
                    },
                    allocation: reference::Allocation {
                        domain: reference::Domain(domain as u64),
                        unshared_bytes: allocation.unshared_bytes,
                        extents: allocation
                            .extents
                            .iter()
                            .map(|extent| reference::Extent {
                                start: extent.start,
                                length: extent.length,
                            })
                            .collect(),
                        equivalence: allocation.equivalence.map(|group| reference::Equivalence {
                            group: group.group,
                            bytes: group.bytes,
                        }),
                        unestablished_bytes: allocation.unestablished_bytes,
                        estimated_bytes: allocation.estimated_bytes,
                    },
                })
            })
            .collect()
    }

    /// Whether the temporary directory's filesystem maps a file's data. A
    /// filesystem that the qualification names maps files. Any other mount
    /// answers through the kernel's raw map of a probe file, and never
    /// through what the capture returned.
    #[cfg(target_os = "linux")]
    fn maps_files() -> bool {
        // The numbers of Btrfs, of ext4 with its predecessors, and of XFS.
        // The field's width differs between processors.
        // The field's sign differs too, so the comparison reads its low 32
        // bits as they stand.
        const MAPPING: [i128; 3] = [0x9123_683E, 0xEF53, 0x5846_5342];
        let kind = rustix::fs::statfs(std::env::temp_dir()).unwrap().f_type;
        if MAPPING.contains(&(i128::from(kind) & 0xFFFF_FFFF)) {
            return true;
        }
        let dir = TempDir::new().unwrap();
        let probe = dir.path().join("probe");
        fill(&probe, 4096, 99);
        raw_map(&probe).is_some_and(|flags| !flags.is_empty())
    }

    /// The raw flags of each extent of the file at `path`, or none where
    /// the filesystem offers no map. Any other failure of the probe is no
    /// answer about the filesystem, so the fixture fails with it.
    #[cfg(target_os = "linux")]
    fn raw_map(path: &Path) -> Option<Vec<u32>> {
        match crate::clones::raw_flags(path) {
            Ok(flags) => Some(flags),
            Err(err) => {
                // The numbers of ENOTTY, EINVAL, and EOPNOTSUPP.
                let unsupported = matches!(err.raw_os_error(), Some(25 | 22 | 95));
                assert!(unsupported, "the probe of {} failed: {err}", path.display());
                None
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn maps_files() -> bool {
        let name = rustix::fs::statfs(std::env::temp_dir())
            .unwrap()
            .f_fstypename;
        let name: Vec<u8> = name
            .iter()
            .take_while(|byte| **byte != 0)
            .map(|byte| byte.to_le_bytes()[0])
            .collect();
        name == b"apfs"
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn maps_files() -> bool {
        false
    }

    /// Whether the fixture's filesystem maps files, in which case the
    /// capture must have proved the count of every file of `observed`. A
    /// filesystem that maps no file proves none, and the fixture then
    /// states that it skipped.
    fn proven(observed: &[Observation], fixture: &str) -> bool {
        if !maps_files() {
            eprintln!("skipped {fixture}: the filesystem maps no file's data");
            return false;
        }
        for observation in observed {
            assert_eq!(
                observation.allocation.estimated_bytes, None,
                "{fixture}: a mapping filesystem proves each file's count"
            );
        }
        true
    }

    #[test]
    fn a_tree_without_sharing_is_exact_and_counts_a_hard_link_once() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fill(&root.join("one"), MIB, 1);
        fill(&root.join("two"), 3 * MIB, 2);
        fill(&root.join("tiny"), 100, 3);
        fs::create_dir(root.join("beneath")).unwrap();
        fs::hard_link(root.join("two"), root.join("beneath/two-again")).unwrap();
        let known = allocated(&root.join("one"))
            + allocated(&root.join("two"))
            + allocated(&root.join("tiny"));

        let observed = observe(root);
        assert_eq!(observed.len(), 4, "every link appears");
        if !proven(&observed, "a tree without sharing") {
            return;
        }
        assert_eq!(bounds(&observed).exact(), Some(known));
    }

    #[test]
    fn a_whole_clone_counts_once() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fill(&root.join("source"), 2 * MIB, 4);
        if !clone(&root.join("source"), &root.join("clone")) {
            eprintln!("skipped a whole clone: the filesystem clones no file");
            return;
        }
        exact(root, "a whole clone", allocated(&root.join("source")));
    }

    /// Holds the files beneath `root` to both bounds at `known` bytes,
    /// where the fixture's filesystem maps files.
    fn exact(root: &Path, fixture: &str, known: u64) {
        let observed = observe(root);
        if proven(&observed, fixture) {
            assert_eq!(bounds(&observed).exact(), Some(known));
        }
    }

    #[test]
    fn a_diverged_clone_lies_within_the_bounds() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fill(&root.join("source"), 4 * MIB, 5);
        if !clone(&root.join("source"), &root.join("diverged")) {
            eprintln!("skipped a diverged clone: the filesystem clones no file");
            return;
        }
        let mut diverged = OpenOptions::new()
            .write(true)
            .open(root.join("diverged"))
            .unwrap();
        diverged.seek(SeekFrom::Start(0)).unwrap();
        diverged.write_all(&noise(MIB, 51)).unwrap();
        diverged.sync_all().unwrap();
        // The pair shares three of its four mebibytes, and each file holds
        // one of its own. Both filesystems name the shared place, so the
        // evidence proves the sum.
        exact(root, "a diverged clone", 5 * MIB as u64);
    }

    #[test]
    fn a_file_of_many_extents_is_exact_across_the_pages_of_its_map() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let path = root.join("sparse");
        let mut file = File::create(&path).unwrap();
        for index in 0..200_u64 {
            file.seek(SeekFrom::Start(index * 64 * 1024)).unwrap();
            file.write_all(&noise(4096, 100 + index)).unwrap();
        }
        file.sync_all().unwrap();
        let known = allocated(&path);

        let observed = observe(root);
        if !proven(&observed, "a file of many extents") {
            return;
        }
        assert_eq!(bounds(&observed).exact(), Some(known));
    }

    #[test]
    fn a_cloned_sparse_file_counts_its_data_once_and_no_hole() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let source = root.join("source");
        let mut file = File::create(&source).unwrap();
        // APFS filled a gap of 4 MiB with blocks and kept one of 24 MiB as a
        // hole, on macOS 26.7.
        file.write_all(&noise(64 * 1024, 52)).unwrap();
        file.seek(SeekFrom::Start(24 * MIB as u64)).unwrap();
        file.write_all(&noise(64 * 1024, 53)).unwrap();
        file.sync_all().unwrap();
        if !clone(&source, &root.join("clone")) {
            eprintln!("skipped a cloned sparse file: the filesystem clones no file");
            return;
        }
        let known = allocated(&source);
        assert!(
            known < 4 * MIB as u64,
            "the fixture's file holds a hole, and it occupies {known} bytes"
        );

        let observed = observe(root);
        if !proven(&observed, "a cloned sparse file") {
            return;
        }
        assert_eq!(bounds(&observed).exact(), Some(known));
    }

    /// APFS states places for a file's data alone. A clone's other fork
    /// has none, so its sharing stays open and the bounds differ by it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_cloned_resource_fork_stays_open_and_counts_in_no_place_twice() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let source = root.join("source");
        fill(&source, MIB, 6);
        fs::write(source.join("..namedfork/rsrc"), vec![7_u8; 256 * 1024]).unwrap();
        File::open(&source).unwrap().sync_all().unwrap();
        if !clone(&source, &root.join("clone")) {
            eprintln!("skipped a cloned resource fork: the filesystem clones no file");
            return;
        }
        // The clone shares the data and the fork, so the pair occupies one
        // file's blocks.
        let known = allocated(&source);
        let fork = known - MIB as u64;
        assert!(fork > 0, "the fixture's file holds a second fork");

        let bounds = bounds(&observe(root));
        assert_eq!(bounds.lower_bytes, known, "{bounds:?}");
        assert_eq!(bounds.upper_bytes, Some(known + fork), "{bounds:?}");
    }

    /// A clone changes nothing of its source. A record of the source's unit
    /// from before the clone still states its bytes unshared, while the
    /// clone's unit states the same bytes at a place. Decision 0008 revokes
    /// such unshared bytes until their unit refreshes.
    #[test]
    fn a_clone_into_another_unit_leaves_the_first_units_record_stale() {
        let dir = TempDir::new().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fill(&first.join("file"), 2 * MIB, 7);
        let earlier = observe(&first);
        if !proven(&earlier, "a clone into another unit") {
            return;
        }
        if !clone(&first.join("file"), &second.join("copy")) {
            eprintln!("skipped a clone into another unit: the filesystem clones no file");
            return;
        }
        File::open(first.join("file")).unwrap().sync_all().unwrap();
        let known = allocated(&first.join("file"));
        let later = observe(&second);

        // The stale record holds the clone's partner by no place and no
        // group. Decision 0008 revokes a record for such sharing.
        assert!(earlier[0].allocation.extents.is_empty());
        assert_eq!(earlier[0].allocation.equivalence, None);
        assert!(!later[0].allocation.extents.is_empty());
        let stale = bounds_of(&[&earlier, &later]);
        assert_eq!(
            stale.lower_bytes,
            2 * known,
            "the stale record counts the bytes twice"
        );

        let refreshed = observe(&first);
        assert_eq!(bounds_of(&[&refreshed, &later]).exact(), Some(known));
    }

    /// A new hard link changes the object's change time, so two units that
    /// hold it from before and after the link conflict, and both refresh.
    #[test]
    fn a_hard_link_into_another_unit_conflicts_until_the_first_unit_refreshes() {
        let dir = TempDir::new().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fill(&first.join("file"), MIB, 8);
        let earlier = observe(&first);
        if !proven(&earlier, "a hard link into another unit") {
            return;
        }
        fs::hard_link(first.join("file"), second.join("link")).unwrap();
        let known = allocated(&first.join("file"));
        let mut later = observe(&second);
        assert_eq!(earlier[0].id, later[0].id);

        // A filesystem stamps a change with a clock of a few milliseconds,
        // so the link may show the earlier time. The two records then
        // agree, and decision 0008 counts the object once.
        if earlier[0].changed == later[0].changed {
            assert_eq!(bounds_of(&[&earlier, &later]).exact(), Some(known));
            // The conflict needs a later time, which the fixture states
            // where the clock gave none.
            later[0].changed.nanoseconds = (later[0].changed.nanoseconds + 1) % 1_000_000_000;
        }
        let mut domains = Vec::new();
        let mut stale = Reference::new();
        stale
            .insert(b"first", &contributions(&earlier, &mut domains))
            .unwrap();
        stale
            .insert(b"second", &contributions(&later, &mut domains))
            .unwrap();
        let conflicts = stale.conflicts().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(
            conflicts[0].units,
            vec![b"first".to_vec(), b"second".to_vec()]
        );
        assert!(stale.bounds().is_err());

        let refreshed = observe(&first);
        let relinked = observe(&second);
        assert_eq!(bounds_of(&[&refreshed, &relinked]).exact(), Some(known));
    }

    /// The scan reads a file's metadata before it asks for the file's
    /// evidence, and another file can take the path between the two.
    #[test]
    fn evidence_about_another_file_than_the_scan_read_proves_nothing() {
        let dir = TempDir::new().unwrap();
        let (read, found) = (dir.path().join("read"), dir.path().join("found"));
        fill(&read, 64 * 1024, 9);
        fill(&found, 2 * MIB, 10);
        // The file that took the path shares its blocks, where the
        // filesystem clones, so its map holds ranges that the measure
        // must not discount from the file that the scan read.
        let cloned = clone(&found, &dir.path().join("partner"));
        if cloned {
            File::open(&found).unwrap().sync_all().unwrap();
        }
        let meta = fs::symlink_metadata(&read).unwrap();
        // APFS names the state of its answer only where the volume states
        // every attribute of a file's sharing.
        #[cfg(target_os = "macos")]
        let stated = [&found, &read]
            .iter()
            .all(|path| crate::clones::states_sharing(path).unwrap());
        #[cfg(not(target_os = "macos"))]
        let stated = true;
        if !stated {
            eprintln!("skipped the states of another file: the volume leaves attributes out");
        }
        let before = allocated(&read);

        let open = |allocation: &super::Allocation| {
            assert_eq!(allocation.unshared_bytes, 0);
            assert!(allocation.extents.is_empty());
            assert_eq!(allocation.equivalence, None);
            assert_eq!(allocation.unestablished_bytes, 0);
            // A reading that no longer stands proves no count either.
            allocation.estimated_bytes
        };
        if stated {
            let evidence = crate::clones::evidence(&found, &meta, &|| false);
            assert_eq!(open(&evidence.allocation), Some(before));
            assert!(evidence.moved, "the scan's reading is known to be invalid");
            assert!(evidence.failures.is_empty(), "a replaced file is no error");
            assert!(evidence.shared.unwrap().is_empty());

            // The same file in another state proves as little: here it
            // grew in place after the scan read its metadata.
            fill(&read, 256 * 1024, 16);
            assert_ne!(allocated(&read), before);
            let evidence = crate::clones::evidence(&read, &meta, &|| false);
            assert_eq!(open(&evidence.allocation), Some(before));
            assert!(evidence.moved);
            assert!(evidence.shared.unwrap().is_empty());
        }

        // A path that names no file any more keeps its error, and the
        // scan's reading stands as little.
        fs::remove_file(&read).unwrap();
        let evidence = crate::clones::evidence(&read, &meta, &|| false);
        assert_eq!(open(&evidence.allocation), Some(before));
        assert!(evidence.moved);
        // The error reaches the measure where the measure makes the
        // request itself, and the capture's failures elsewhere.
        let kept = evidence.failures.len() + usize::from(evidence.shared.is_err());
        assert!(kept >= 1, "the lost request keeps its error");
        #[cfg(target_os = "macos")]
        {
            let state = crate::clones::State::of(&meta);
            let placed = crate::clones::placed(&read, state, &|| false);
            assert!(placed.moved && placed.failure.is_some());
        }
    }

    /// A file that shares its blocks can change between the scan's reading
    /// and the requests for its places. The requests then answer nothing
    /// for the state that the scan read, which is no missing place: the
    /// observation keeps none of the scan's evidence.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_that_changes_under_its_places_keeps_none_of_the_scans_evidence() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("file");
        fill(&path, 2 * MIB, 23);
        if !clone(&path, &dir.path().join("partner")) {
            eprintln!("skipped a file that changes under its places: no clone here");
            return;
        }
        let meta = fs::symlink_metadata(&path).unwrap();
        let state = crate::clones::State::of(&meta);
        let attributes = crate::clones::evidence(&path, &meta, &|| false).allocation;
        assert!(
            attributes.equivalence.is_some(),
            "a whole clone is a member"
        );

        // The budget's question comes after the first state check and
        // before the first place, so the fixture halves the file there.
        let shrunk = std::cell::Cell::new(false);
        let shrink = || {
            if !shrunk.replace(true) {
                let file = OpenOptions::new().write(true).open(&path).unwrap();
                file.set_len(MIB as u64).unwrap();
                file.sync_all().unwrap();
            }
            false
        };
        let placed = crate::clones::placed(&path, state, &shrink);
        assert!(shrunk.get());
        assert!(placed.moved, "the last state check saw another state");
        assert_eq!(placed.allocation, None);
        assert!(placed.failure.is_none(), "a changed file is no error");
        let kept = placed.over(&attributes, state);
        assert_eq!(
            kept,
            super::Allocation::estimated(kept.domain, state.allocated)
        );

        // A file that changed before the requests answers the same way at
        // the first state check, without one request.
        let placed = crate::clones::placed(&path, state, &|| false);
        assert!(placed.moved);
        assert_eq!(placed.over(&attributes, state).equivalence, None);

        // A stopped budget and a file without a place are no change, so
        // the attributes' evidence stands for them.
        let meta = fs::symlink_metadata(&path).unwrap();
        let state = crate::clones::State::of(&meta);
        let stopped = crate::clones::placed(&path, state, &|| true);
        assert!(!stopped.moved);
        assert_eq!(stopped.over(&attributes, state), attributes);
    }

    /// A measurement that cannot read one directory saw a part of its
    /// tree, and a later measurement of the same scan that reads all of
    /// its own tree is complete again.
    #[test]
    fn a_unit_whose_tree_holds_an_unreadable_directory_is_incomplete() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let (partial, whole) = (dir.path().join("partial"), dir.path().join("whole"));
        let closed = partial.join("closed");
        fs::create_dir_all(&closed).unwrap();
        fs::create_dir(&whole).unwrap();
        fill(&partial.join("seen"), 4096, 18);
        fill(&closed.join("unseen"), 4096, 19);
        fill(&whole.join("seen"), 4096, 20);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&closed).is_ok();

        let mut scan = SharedScan::default().capturing();
        scan.measure(&partial, Arc::new(|_| false)).unwrap();
        scan.measure(&whole, Arc::new(|_| false)).unwrap();
        let units = scan.take_units();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            eprintln!("skipped an unreadable directory: this user reads any directory");
            return;
        }
        assert_eq!(units.len(), 2);
        assert!(!units[0].complete, "a directory of the tree stayed unread");
        assert!(units[1].complete);
    }

    /// The measure opens and maps a file at or above its floor, so a
    /// failure there is the measure's own error. The capture adds no
    /// failure of its own for the same request.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_large_file_that_nothing_can_open_is_the_measures_error_alone() {
        let Some((_dir, _path, plain, mut scan)) = closed_file(64 * 1024, 21) else {
            return;
        };
        assert_eq!(plain.error_count(), 1);
        assert_eq!(scan.error_count(), 1);
        let units = scan.take_units();
        assert_eq!(units[0].failure_count, 0);
        assert!(!units[0].complete);
    }

    /// A file that nothing may open, alone in a new directory, with a plain
    /// scan and a capturing scan that measured the directory. The fixture
    /// states that it skipped where this user opens any file.
    #[cfg(target_os = "linux")]
    fn closed_file(
        bytes: usize,
        seed: u64,
    ) -> Option<(TempDir, std::path::PathBuf, SharedScan, SharedScan)> {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let path = dir.path().join("closed");
        fill(&path, bytes, seed);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(&path).is_ok() {
            eprintln!("skipped a file that nothing can open: this user opens any file");
            return None;
        }
        let mut plain = SharedScan::default();
        plain.measure(dir.path(), Arc::new(|_| false)).unwrap();
        let mut scan = SharedScan::default().capturing();
        scan.measure(dir.path(), Arc::new(|_| false)).unwrap();
        Some((dir, path, plain, scan))
    }

    /// A request of the capture alone that fails reaches the unit's
    /// failures, while the measure's errors keep their count.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_the_capture_cannot_open_is_a_failure_of_the_unit_alone() {
        let Some((_dir, path, plain, mut scan)) = closed_file(4096, 17) else {
            return;
        };
        assert_eq!(scan.error_count(), plain.error_count());
        let units = scan.take_units();
        assert_eq!(units[0].failure_count, 1);
        assert_eq!(units[0].failures[0].path, path);
        let estimate = Some(allocated(&path));
        assert!(
            units[0]
                .observed
                .iter()
                .any(|observation| observation.allocation.estimated_bytes == estimate)
        );
    }

    /// The requests for a file's map and for its places end once the
    /// scan's budget stops the work, and they then state no place.
    #[test]
    fn a_stopped_budget_ends_the_requests_for_a_files_places() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("file");
        fill(&path, MIB, 12);
        let meta = fs::symlink_metadata(&path).unwrap();

        #[cfg(target_os = "linux")]
        {
            let allocation = crate::clones::evidence(&path, &meta, &|| true).allocation;
            assert_eq!(allocation.estimated_bytes, Some(allocated(&path)));
            assert!(allocation.extents.is_empty());
        }
        #[cfg(target_os = "macos")]
        {
            let state = crate::clones::State::of(&meta);
            let stopped = crate::clones::placed(&path, state, &|| true);
            assert_eq!(stopped.allocation, None);
            assert!(stopped.failure.is_none());
            let running = crate::clones::placed(&path, state, &|| false);
            assert!(running.failure.is_none());
            assert!(
                running
                    .allocation
                    .is_some_and(|allocation| !allocation.extents.is_empty())
            );
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = meta;
    }

    /// Btrfs reports a compressed file's size before compression as its
    /// blocks, so the file's count is unproven and the unit has no upper
    /// bound.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_compressed_file_is_an_estimate_and_leaves_no_upper_bound() {
        use rustix::fs::{IFlags, ioctl_setflags};

        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let path = root.join("compressed");
        let mut file = File::create(&path).unwrap();
        if ioctl_setflags(&file, IFlags::COMPRESSED).is_err() {
            eprintln!("skipped a compressed file: the filesystem compresses no file");
            return;
        }
        file.write_all(&vec![b'a'; MIB]).unwrap();
        file.sync_all().unwrap();

        // A filesystem can take the flag and still store the data as it
        // came. The kernel's raw map states whether it encoded the file,
        // and only then does the capture owe the estimate.
        let encoded = raw_map(&path).is_some_and(|flags| {
            flags
                .iter()
                .any(|flags| flags & super::Mapped::ENCODED != 0)
        });
        if !encoded {
            eprintln!("skipped a compressed file: the filesystem encoded nothing");
            return;
        }
        let observed = observe(root);
        let estimated = observed[0]
            .allocation
            .estimated_bytes
            .expect("a compressed file's count is unproven");
        assert_eq!(estimated, allocated(&path));
        let bounds = bounds(&observed);
        assert_eq!(bounds.upper_bytes, None);
        assert_eq!(bounds.estimated_bytes, Some(estimated));
    }

    /// A file can change after the capture held it to the state that the
    /// scan read. The reading of its map then describes another state, so
    /// the capture keeps neither the map's ranges nor a proven count.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_that_changes_under_its_map_keeps_no_range_and_no_count() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("file");
        fill(&path, 2 * MIB, 22);
        if !maps_files() {
            eprintln!("skipped a file that changes under its map: the filesystem maps no file");
            return;
        }
        // A clone gives the map a range to discard, where the filesystem
        // clones and its raw map marks the range shared.
        let cloned = clone(&path, &dir.path().join("partner"));
        File::open(&path).unwrap().sync_all().unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        // The measure discounts a shared extent only where its length
        // counts blocks at a known place.
        let countable = |flags: &u32| {
            let excluded = super::Mapped::ENCODED | super::Mapped::UNKNOWN;
            flags & super::Mapped::SHARED != 0 && flags & excluded == 0
        };
        let shared = cloned && raw_map(&path).is_some_and(|flags| flags.iter().any(countable));
        if shared {
            let steady = crate::clones::evidence(&path, &meta, &|| false);
            assert!(!steady.shared.unwrap().is_empty());
        }

        // The budget's question comes after the first state check and
        // before the map, so the fixture halves the file there, once. The
        // shorter map fits the count that the scan read, so only the last
        // state check tells the capture that it describes another state.
        let shrunk = std::cell::Cell::new(false);
        let shrink = || {
            if !shrunk.replace(true) {
                let file = OpenOptions::new().write(true).open(&path).unwrap();
                file.set_len(MIB as u64).unwrap();
                file.sync_all().unwrap();
            }
            false
        };
        let evidence = crate::clones::evidence(&path, &meta, &shrink);
        assert!(shrunk.get());
        assert!(evidence.moved, "the last state check saw another state");
        assert!(evidence.shared.unwrap().is_empty());
        assert_eq!(
            evidence.allocation.estimated_bytes,
            Some(meta.blocks() * 512)
        );
        assert!(evidence.allocation.extents.is_empty());
    }

    /// Two links to one symbolic link name one object. It reaches the
    /// unit by its identity under each link, with or without blocks, so
    /// the reference counts it once.
    #[cfg(target_os = "linux")]
    #[test]
    fn two_links_to_one_symbolic_link_count_once() {
        let dir = TempDir::new().unwrap();
        // The lookup of a link's directory refuses a link in the path, so
        // the fixture names its directory by the path without one.
        let root = &fs::canonicalize(dir.path()).unwrap();
        let link = root.join("link");
        // A target this long needs a block of its own on ext4.
        std::os::unix::fs::symlink("t".repeat(200), &link).unwrap();
        fs::hard_link(&link, root.join("link-again")).unwrap();
        let meta = fs::symlink_metadata(&link).unwrap();
        assert_eq!(meta.nlink(), 2);

        let observed: Vec<Observation> = observe_all(root)
            .into_iter()
            .filter(|observation| observation.id.inode == meta.ino())
            .collect();
        assert_eq!(observed.len(), 2, "each link shows the object");
        assert_eq!(observed[0], observed[1]);
        let bounds = bounds(&observed);
        let allocated = meta.blocks() * 512;
        let allocation = &observed[0].allocation;
        // A link answers no request unless Suds follows it. On a Btrfs its
        // directory answers the filesystem's identity in its place, and
        // the link's device names the domain on any other filesystem.
        // Either way it is the domain of a regular file beside the link.
        fill(&root.join("beside"), 4096, 24);
        let beside = fs::symlink_metadata(root.join("beside")).unwrap();
        let beside = crate::clones::evidence(&root.join("beside"), &beside, &|| false);
        if on_btrfs() && !guarded_lookup() {
            // A kernel without the guarded lookup reaches no directory
            // safely, so the link is an estimate, and that is no failure.
            assert_eq!(allocation.estimated_bytes, Some(allocated));
            assert_eq!(bounds.upper_bytes, None);
            let evidence = crate::clones::entry_allocation(&link, &meta, false);
            assert!(evidence.failures.is_empty());
            assert!(!evidence.moved);
            return;
        }
        assert_eq!(allocation.domain, beside.allocation.domain);
        if on_btrfs() {
            assert!(matches!(allocation.domain, Domain::Filesystem(_)));
        } else {
            assert_eq!(allocation.domain, Domain::Device(meta.dev()));
        }
        assert_eq!(allocation.estimated_bytes, None);
        assert_eq!(allocation.unestablished_bytes, allocated);
        assert_eq!(allocation.unshared_bytes, 0);
        assert_eq!(bounds.upper_bytes, Some(allocated));
    }

    /// Whether the kernel offers the lookup that resolves a path through
    /// no link, which Linux has held since version 5.6.
    #[cfg(target_os = "linux")]
    fn guarded_lookup() -> bool {
        use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};

        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let opened = openat2(CWD, ".", flags, Mode::empty(), ResolveFlags::empty());
        !matches!(opened, Err(rustix::io::Errno::NOSYS))
    }

    /// A directory answers no identity for an entry that Suds would reach
    /// through a link in an earlier part of the path.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_link_in_the_way_to_a_directory_answers_no_identity() {
        use std::os::unix::fs::symlink;

        use crate::clones::Held;

        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        // The link stands in an earlier part of the directory's path, and
        // as its last part, since a lookup may refuse only the last.
        let real = root.join("real");
        let held = real.join("held");
        fs::create_dir_all(&held).unwrap();
        symlink(&real, root.join("via")).unwrap();
        symlink(&held, root.join("last")).unwrap();
        symlink("target", held.join("link")).unwrap();
        let state = crate::clones::State::of(&fs::symlink_metadata(held.join("link")).unwrap());

        for through in ["via/held/link", "last/link"] {
            let identity = crate::clones::holder_identity(&root.join(through), state);
            assert_eq!(identity, Ok(Held::Unanswered), "{through}");
        }
        // The same entry by a path without a link answers on a Btrfs.
        let direct = crate::clones::holder_identity(&held.join("link"), state).unwrap();
        let answered = matches!(direct, Held::Domain(_));
        assert_eq!(answered, on_btrfs() && guarded_lookup());

        // A name that holds another entry, or none, is no unanswered
        // lookup: the scan's reading of the entry no longer stands.
        if guarded_lookup() {
            // The first entry keeps its inode under another name, so the
            // filesystem gives its number to no second entry.
            fs::rename(held.join("link"), held.join("aside")).unwrap();
            let gone = crate::clones::holder_identity(&held.join("link"), state);
            let lost = rustix::io::Errno::NOENT;
            assert_eq!(
                gone,
                Ok(Held::Moved(Some(lost))),
                "the lookup keeps its error"
            );
            symlink("elsewhere", held.join("link")).unwrap();
            let other = crate::clones::holder_identity(&held.join("link"), state);
            assert_eq!(other, Ok(Held::Moved(None)));
            // A holder that stands no longer answers the same way.
            let within = held.join("missing/inner");
            let none = crate::clones::holder_identity(&within, state);
            assert_eq!(none, Ok(Held::Moved(Some(lost))));
        }
    }

    /// An entry with several links reaches its unit under each name even
    /// where it holds no block, so a record of the object from before a
    /// change has something to conflict with.
    #[cfg(target_os = "linux")]
    #[test]
    fn two_links_to_one_entry_without_blocks_both_reach_the_unit() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};

        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let pipe = root.join("pipe");
        mknodat(CWD, &pipe, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
        fs::hard_link(&pipe, root.join("pipe-again")).unwrap();
        let meta = fs::symlink_metadata(&pipe).unwrap();
        assert_eq!((meta.nlink(), meta.blocks()), (2, 0));

        let observed: Vec<Observation> = observe_all(root)
            .into_iter()
            .filter(|observation| observation.id.inode == meta.ino())
            .collect();
        assert_eq!(observed.len(), 2, "each name shows the object");
        assert_eq!(observed[0], observed[1]);
        // A lone entry without blocks, like the directory that holds only
        // these names on a Btrfs, reaches no unit.
        let lone = root.join("lone");
        mknodat(CWD, &lone, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
        let lone = fs::symlink_metadata(&lone).unwrap().ino();
        assert!(
            observe_all(root)
                .iter()
                .all(|observation| observation.id.inode != lone)
        );
    }

    /// Two subvolumes of one Btrfs number their objects apart and share
    /// their blocks, so a clone across them counts once.
    #[cfg(target_os = "linux")]
    #[test]
    fn two_subvolumes_share_a_domain_and_no_namespace() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let subvolume = root.join("subvolume");
        let tool = ["/usr/sbin/btrfs", "/sbin/btrfs", "/usr/bin/btrfs"]
            .into_iter()
            .find(|tool| Path::new(tool).exists());
        let created = tool.is_some_and(|tool| {
            std::process::Command::new(tool)
                .args(["subvolume", "create"])
                .arg(&subvolume)
                .output()
                .is_ok_and(|output| output.status.success())
        });
        if !created {
            eprintln!("skipped two subvolumes: no Btrfs subvolume could be created");
            return;
        }
        fill(&root.join("source"), 2 * MIB, 11);
        // A temporary directory that carries the No_COW attribute passes it
        // to the source, and a new subvolume does not inherit it, so Btrfs
        // refuses a clone between the two.
        if !clone(&root.join("source"), &subvolume.join("clone")) {
            eprintln!("skipped two subvolumes: Btrfs refused the clone across them");
            return;
        }
        File::open(root.join("source")).unwrap().sync_all().unwrap();
        let known = allocated(&root.join("source"));

        // The scan stays on one device, so each subvolume is a measurement
        // of its own.
        let (outer, inner) = (observe(root), observe(&subvolume));
        assert_eq!((outer.len(), inner.len()), (1, 1));
        assert_ne!(outer[0].id.namespace, inner[0].id.namespace);
        assert_eq!(outer[0].allocation.domain, inner[0].allocation.domain);
        assert_eq!(bounds_of(&[&outer, &inner]).exact(), Some(known));

        // A subvolume's root lies on another device than the directory
        // that names it, like an entry under a mount. That directory
        // answers no identity for it, and it answers one for a link that
        // it holds on its own device.
        let nested = crate::clones::State::of(&fs::symlink_metadata(&subvolume).unwrap());
        let unanswered = Ok(crate::clones::Held::Unanswered);
        assert_eq!(
            crate::clones::holder_identity(&subvolume, nested),
            unanswered
        );
        std::os::unix::fs::symlink("target", root.join("link")).unwrap();
        let link = crate::clones::State::of(&fs::symlink_metadata(root.join("link")).unwrap());
        let identity = match crate::clones::holder_identity(&root.join("link"), link).unwrap() {
            crate::clones::Held::Domain(filesystem) => Some(Domain::Filesystem(filesystem)),
            _ => None,
        };
        let expected = guarded_lookup().then_some(outer[0].allocation.domain);
        assert_eq!(identity, expected);
    }

    /// The development scanner hands back one unit for each of its
    /// measurements, beside figures that stay as they are. The shadow
    /// aggregate of those units proves the workspace's known allocation,
    /// and the scanner's own figures sum to it too.
    #[test]
    fn the_development_scanners_units_prove_the_workspaces_allocation() {
        use std::collections::{HashMap, HashSet};

        use crate::budget::{Budget, BudgetTracker};
        use crate::development::{Environment, SliceResume, inspect_with_tracker};

        let dir = TempDir::new().unwrap();
        let (home, workspace) = (dir.path().join("home"), dir.path().join("workspace"));
        let checkout = workspace.join("repository");
        fs::create_dir_all(home.join(".cache")).unwrap();
        fs::create_dir_all(checkout.join(".git")).unwrap();
        fs::create_dir_all(checkout.join("source")).unwrap();
        fs::write(checkout.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        // A file that the system has not yet placed proves no count.
        File::open(checkout.join(".git/HEAD"))
            .unwrap()
            .sync_all()
            .unwrap();
        fill(&workspace.join("notes"), MIB, 13);
        fill(&checkout.join("source/one"), 2 * MIB, 14);
        fs::hard_link(checkout.join("source/one"), checkout.join("one-again")).unwrap();
        // A clone of a workspace's file inside the checkout crosses two
        // units, where the filesystem clones.
        let cloned = clone(&workspace.join("notes"), &checkout.join("source/notes"));
        File::open(workspace.join("notes"))
            .unwrap()
            .sync_all()
            .unwrap();
        let mut known = allocated(&workspace.join("notes"))
            + allocated(&checkout.join("source/one"))
            + allocated(&checkout.join(".git/HEAD"));
        if !cloned {
            fill(&checkout.join("source/notes"), MIB, 15);
            known += allocated(&checkout.join("source/notes"));
        }
        // Each directory holds blocks of its own, which the scanner's
        // figures count and which reach a unit beside its files.
        let directories = [
            workspace.clone(),
            checkout.clone(),
            checkout.join(".git"),
            checkout.join("source"),
        ];
        let other: u64 = directories.iter().map(|path| allocated(path)).sum();
        known += other;

        let inspect = |capture: bool| {
            let (checkouts, stores) = (HashSet::new(), HashSet::new());
            let cache = home.join(".cache").into_os_string();
            let environment = Environment {
                home: Some(home.clone()),
                variables: HashMap::from([("XDG_CACHE_HOME".to_owned(), cache)]),
            };
            inspect_with_tracker(
                std::slice::from_ref(&workspace),
                &environment,
                BudgetTracker::new(Budget::default()),
                SliceResume {
                    skip_checkouts: &checkouts,
                    seed_pending: &[],
                    skip_stores: &stores,
                    skip_workspaces: false,
                    prior_machine_paths: &[],
                    prior_dedup: None,
                    scan_entry_cap: None,
                    capture,
                },
                None,
            )
        };
        let plain = inspect(false);
        let captured = inspect(true);
        assert!(plain.units.is_empty());
        assert_eq!(plain.scan, captured.scan, "the capture changes no figure");

        let starts: Vec<&Path> = captured
            .units
            .iter()
            .map(|unit| unit.start.as_path())
            .collect();
        assert!(starts.contains(&workspace.as_path()), "{starts:?}");
        assert!(starts.contains(&checkout.as_path()), "{starts:?}");
        assert!(captured.units.iter().all(|unit| unit.complete));
        assert!(captured.units.iter().all(|unit| unit.failure_count == 0));
        if !captured
            .units
            .iter()
            .all(|unit| proven(&unit.observed, "the scanner's units"))
        {
            return;
        }
        let mut domains = Vec::new();
        let mut shadow = Reference::new();
        for unit in &captured.units {
            let key = unit.start.as_os_str().as_encoded_bytes();
            shadow
                .insert(key, &contributions(&unit.observed, &mut domains))
                .unwrap();
        }
        // No request states whether another object holds a directory's
        // blocks, or a small file's data inside the filesystem's metadata.
        // The bounds differ by at most those open bytes, and they agree
        // where the filesystem leaves none open.
        let mut seen = HashSet::new();
        let open: u64 = captured
            .units
            .iter()
            .flat_map(|unit| &unit.observed)
            .filter(|observation| seen.insert(observation.id))
            .map(|observation| observation.allocation.unestablished_bytes)
            .sum();
        assert!(open >= other, "each directory's blocks reach a unit");
        let shadow = shadow.bounds().unwrap();
        let upper = shadow
            .upper_bytes
            .expect("no file of the fixture is an estimate");
        assert!(shadow.lower_bytes <= known && known <= upper, "{shadow:?}");
        assert!(upper - shadow.lower_bytes <= open, "{shadow:?}");

        // The scanner's own figures count the same entries. They discount
        // a clone above its floor and a hard link, so they sum to the same
        // allocation here.
        let scan = &captured.scan;
        let own: u64 = scan
            .workspaces
            .iter()
            .map(|workspace| workspace.unclassified.allocated_bytes)
            .chain(
                scan.checkouts
                    .iter()
                    .map(|checkout| checkout.own.allocated_bytes),
            )
            .sum();
        assert_eq!(own, known);
    }

    /// Prints the evidence and the bounds of the trees that the variable
    /// `SUDS_SURVEY_ROOT` names, with the time of their capture. A colon
    /// parts several trees, which form one record like an arena's root
    /// with its stores. Run it in the release profile, with the ignored.
    #[test]
    #[ignore = "a measurement, which asserts nothing"]
    fn the_evidence_of_a_real_tree() {
        let Some(roots) = std::env::var_os("SUDS_SURVEY_ROOT") else {
            eprintln!("skipped: SUDS_SURVEY_ROOT names no tree");
            return;
        };
        let roots: Vec<std::path::PathBuf> = std::env::split_paths(&roots).collect();
        let started = std::time::Instant::now();
        let mut scan = SharedScan::default().capturing();
        // A root whose name holds no entry holds nothing. A root that
        // stayed unread for another reason leaves the coverage incomplete.
        let (mut absent, mut unread) = (0, 0);
        for root in &roots {
            let gone = || match fs::symlink_metadata(root) {
                Err(err) => err.kind() == std::io::ErrorKind::NotFound,
                Ok(_) => false,
            };
            if gone() {
                absent += 1;
                println!("absent: {}", root.display());
            } else if scan.measure(root, Arc::new(|_| false)).is_none() {
                unread += 1;
                println!("unread: {}", root.display());
            }
        }
        let units = scan.take_units();
        let captured = started.elapsed();
        println!("roots: {roots:?}");
        println!(
            "capture: {captured:?}, complete: {}, absent roots: {absent}, unread roots: {unread}, traversal errors: {}, capture failures: {}",
            unread == 0 && units.iter().all(|unit| unit.complete),
            scan.error_count(),
            units.iter().map(|unit| unit.failure_count).sum::<u64>(),
        );
        // The memory that the capture's own units hold: the room of each
        // unit's observations, and the room that each allocation keeps
        // for its places.
        let slots: usize = units.iter().map(|unit| unit.observed.capacity()).sum();
        let places: usize = units
            .iter()
            .flat_map(|unit| &unit.observed)
            .map(|observation| observation.allocation.extents.capacity())
            .sum();
        let held = slots * size_of::<Observation>() + places * size_of::<super::Extent>();
        println!(
            "held: room for {slots} observations of {} bytes and {places} places, {held} bytes",
            size_of::<Observation>(),
        );
        println!(
            "invalidated observations: {}",
            units.iter().map(|unit| unit.invalidated).sum::<u64>()
        );
        println!("peak resident memory after the capture: {:?}", peak());
        // A record names each object under each unit that observes it.
        let references: u64 = units
            .iter()
            .map(|unit| {
                let ids: std::collections::HashSet<_> =
                    unit.observed.iter().map(|held| held.id).collect();
                ids.len() as u64
            })
            .sum();
        let observed = flatten(units);
        cardinalities(&observed, references);
        report("with places", &observed);
        println!("peak resident memory after the bounds: {:?}", peak());
        // A second and a third capture of the trees compare the evidence.
        // They raise the process's peak, so a run for the peak leaves
        // them out.
        if std::env::var_os("SUDS_SURVEY_COMPARE").is_none() {
            return;
        }
        for root in &roots {
            match crate::scan::survey_allocation(root) {
                Some(survey) => println!("{}: {survey:#?}", root.display()),
                None => println!("{}: no survey", root.display()),
            }
        }
        attributes_alone(&roots, &observed);
    }

    /// The greatest resident size of this process so far, in bytes, where
    /// the system states it.
    fn peak() -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            use nix::sys::resource::{UsageWho, getrusage};

            let usage = getrusage(UsageWho::RUSAGE_SELF).ok()?;
            u64::try_from(usage.max_rss()).ok()
        }
        #[cfg(target_os = "linux")]
        {
            let status = fs::read_to_string("/proc/self/status").ok()?;
            let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
            let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
            Some(kib * 1024)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        None
    }

    /// Prints how many facts of each form the record of `observed` holds,
    /// one object once, and two components of its volume. An object takes
    /// 70 bytes there. A place, a group, and a unit's reference to an
    /// object take 16 each. The figures design no format.
    fn cardinalities(observed: &[Observation], references: u64) {
        let mut seen = std::collections::HashSet::new();
        let (mut objects, mut placed, mut places, mut groups) = (0_u64, 0_u64, 0_u64, 0_u64);
        let (mut unshared, mut open, mut estimated) = (0_u64, 0_u64, 0_u64);
        for observation in observed {
            if !seen.insert(observation.id) {
                continue;
            }
            let allocation = &observation.allocation;
            objects += 1;
            placed += u64::from(!allocation.extents.is_empty());
            places += allocation.extents.len() as u64;
            groups += u64::from(allocation.equivalence.is_some());
            estimated += u64::from(allocation.estimated_bytes.is_some());
            open += u64::from(allocation.unestablished_bytes > 0);
            let whole = allocation.extents.is_empty()
                && allocation.equivalence.is_none()
                && allocation.unestablished_bytes == 0
                && allocation.estimated_bytes.is_none();
            unshared += u64::from(whole);
        }
        println!(
            "record: {objects} objects of {} links; {unshared} wholly unshared, {placed} with places, {places} places, {groups} group members, {open} with open bytes, {estimated} estimates",
            observed.len()
        );
        println!(
            "at fixed widths: the objects with their places and groups {} bytes; {references} references to objects with each measured root as one unit, a lower bound of the production units' references, {} bytes",
            objects * 70 + (places + groups) * 16,
            references * 16
        );
    }

    /// The units of one capture, each by its start.
    type Units = std::collections::BTreeMap<std::path::PathBuf, crate::scan::CapturedUnit>;

    /// One capture of a tree whose root is the directory `root`, with the
    /// entries beneath the root that no measurement could start at.
    struct Capture {
        root: (u64, u64),
        units: Units,
        unmeasured: usize,
        /// The time that each unit's measurement took.
        spent: std::collections::BTreeMap<std::path::PathBuf, std::time::Duration>,
    }

    impl Capture {
        /// The units that read a part of their tree or lost a request.
        fn partial(&self) -> usize {
            self.units
                .values()
                .filter(|unit| !unit.complete || unit.failure_count > 0)
                .count()
        }
    }

    /// One capture of the tree at `root`, where each entry beneath the root
    /// is its own unit. The scan reads by path. The capture is none where
    /// a check sees that the path named another tree, or lost an entry.
    fn capture_of(root: &Path) -> Result<Capture, String> {
        let failed = |step: &str, err: std::io::Error| format!("{step} {}: {err}", root.display());
        let held = directory_at(root)?;
        let mut children = Vec::new();
        for entry in fs::read_dir(root).map_err(|err| failed("listing", err))? {
            children.push(entry.map_err(|err| failed("listing", err))?.path());
        }
        children.sort();
        let mut scan = SharedScan::default().capturing();
        let mut units = Units::new();
        let mut unmeasured = 0;
        let mut spent = std::collections::BTreeMap::new();
        for child in &children {
            // A scan of the root would stop at a mount beneath it, so a
            // mount is no unit. A mount that arrives under the measurement
            // leaves its unit out too.
            let mounted = || crate::scan::mount_at(child);
            match mounted() {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => {
                    unmeasured += 1;
                    continue;
                }
            }
            let started = std::time::Instant::now();
            scan.measure(child, Arc::new(|_| false));
            let measured = scan.take_units().pop();
            match (measured, mounted()) {
                (Some(unit), Ok(false)) => {
                    spent.insert(unit.start.clone(), started.elapsed());
                    units.insert(unit.start.clone(), unit);
                }
                _ => unmeasured += 1,
            }
        }
        if directory_at(root)? != held {
            return Err(format!("{} changed under the capture", root.display()));
        }
        Ok(Capture {
            root: held,
            units,
            unmeasured,
            spent,
        })
    }

    /// The identity of the directory at `root`, which no link in its path
    /// reaches. An error of a reading is no answer.
    fn directory_at(root: &Path) -> Result<(u64, u64), String> {
        let Some(meta) = entry_at(root)? else {
            return Err(format!("{} names no entry", root.display()));
        };
        if !meta.is_dir() {
            return Err(format!("{} is no directory", root.display()));
        }
        Ok((meta.dev(), meta.ino()))
    }

    /// The entry at `root`, which no link in its path reaches, or none
    /// where a part of that path names no entry.
    fn entry_at(root: &Path) -> Result<Option<fs::Metadata>, String> {
        let failed = |step: &str, err: std::io::Error| format!("{step} {}: {err}", root.display());
        if root.as_os_str().is_empty() {
            return Err("an empty path names no root".to_owned());
        }
        // No named part of the root's path may be a link. A part that only
        // steps up or stays names no entry of its own.
        let spelled = std::path::absolute(root).map_err(|err| failed("spelling", err))?;
        let mut part = std::path::PathBuf::new();
        for component in spelled.components() {
            part.push(component);
            if matches!(component, std::path::Component::Normal(_)) {
                let meta = match fs::symlink_metadata(&part) {
                    Ok(meta) => meta,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(failed("reading", err)),
                };
                if meta.is_symlink() {
                    return Err(format!(
                        "{} holds the link {}",
                        root.display(),
                        part.display()
                    ));
                }
            }
        }
        match fs::symlink_metadata(root) {
            Ok(meta) => Ok(Some(meta)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(failed("reading", err)),
        }
    }

    /// One capture of each tree that `roots` names, as one record. The
    /// units of two roots never share a start.
    fn captures_of(roots: &[std::path::PathBuf]) -> Result<Vec<Capture>, String> {
        roots.iter().map(|root| capture_of(root)).collect()
    }

    /// The ranges that `extents` cover, in order, with no two that touch.
    fn union_of(extents: &[super::Extent]) -> Vec<(u64, u64)> {
        let mut spans: Vec<(u64, u64)> = extents
            .iter()
            .map(|extent| (extent.start, extent.start + extent.length))
            .collect();
        spans.sort_unstable();
        let mut union: Vec<(u64, u64)> = Vec::new();
        for (start, end) in spans {
            match union.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => union.push((start, end)),
            }
        }
        union
    }

    /// Whether two observations of one object agree, as the reference reads
    /// them: by the change time and by the allocation, however each cuts
    /// its places.
    fn agree(one: &Observation, other: &Observation) -> bool {
        let (a, b) = (&one.allocation, &other.allocation);
        one.changed == other.changed
            && a.domain == b.domain
            && a.unshared_bytes == b.unshared_bytes
            && a.equivalence == b.equivalence
            && a.unestablished_bytes == b.unestablished_bytes
            && a.estimated_bytes == b.estimated_bytes
            && union_of(&a.extents) == union_of(&b.extents)
    }

    /// What decision 0008's rules leave of a record of units.
    #[derive(Default)]
    struct Standing {
        /// The units whose observations no longer qualify, each of which
        /// needs a refresh.
        dirty: std::collections::BTreeSet<std::path::PathBuf>,
        /// The objects that two units show in two states.
        conflicts: usize,
        /// The clone groups whose members state unequal sizes.
        unequal: usize,
        /// The units whose own capture found an observation invalid, and
        /// those observations.
        moved: usize,
        invalidated: u64,
        /// The new observations of sharing whose partner the record holds
        /// by no place and no group.
        lonely: usize,
        /// The new observations with a place that no other object holds,
        /// where the provider leaves open whether two objects share it.
        ambiguous: usize,
        /// The units whose unshared bytes such an observation revokes, and
        /// those bytes, one object once.
        revoked: usize,
        revoked_bytes: u64,
    }

    /// Applies decision 0008's invalidation rules to `record`. An
    /// observation that `earlier` lacks is new, and its sharing without a
    /// partner revokes every unshared byte of its domain. With `strict`, a
    /// place of open sharing that no other object holds revokes too.
    fn standing(record: &Units, earlier: &Units, strict: bool) -> Standing {
        use std::collections::{BTreeSet, HashMap, HashSet};

        let mut standing = Standing::default();
        let mut domains: Vec<Domain> = Vec::new();
        let mut number = |domain: Domain| {
            let known = domains.iter().position(|held| *held == domain);
            known.unwrap_or_else(|| {
                domains.push(domain);
                domains.len() - 1
            }) as u64
        };
        // A unit whose capture saw an entry in another state is dirty.
        for (start, unit) in record {
            if unit.invalidated > 0 {
                standing.moved += 1;
                standing.invalidated += unit.invalidated;
                standing.dirty.insert(start.clone());
            }
        }
        // Conflicts: every unit that observes an object in two states.
        let mut objects: HashMap<super::ObjectId, (&Observation, BTreeSet<&Path>, bool)> =
            HashMap::new();
        for (start, unit) in record {
            for observation in &unit.observed {
                let held =
                    objects
                        .entry(observation.id)
                        .or_insert((observation, BTreeSet::new(), false));
                held.2 |= !agree(held.0, observation);
                held.1.insert(start.as_path());
            }
        }
        for (_, units, conflicting) in objects.values() {
            if *conflicting {
                standing.conflicts += 1;
                standing
                    .dirty
                    .extend(units.iter().map(|unit| unit.to_path_buf()));
            }
        }
        // Each object in one state, once: its group's sizes, and the places
        // of its domain. An object in two states proves no partner.
        #[derive(Default)]
        struct Group<'a> {
            sizes: HashSet<u64>,
            members: usize,
            units: BTreeSet<&'a Path>,
        }
        let mut sizes: HashMap<(u64, u64), Group> = HashMap::new();
        let mut spans: Vec<(u64, u64, u64)> = Vec::new();
        for (observation, units, conflicting) in objects.values() {
            if *conflicting {
                continue;
            }
            let allocation = &observation.allocation;
            let domain = number(allocation.domain);
            if let Some(group) = allocation.equivalence {
                let held = sizes.entry((domain, group.group)).or_default();
                held.sizes.insert(group.bytes);
                held.members += 1;
                held.units.extend(units.iter().copied());
            }
            for (start, end) in union_of(&allocation.extents) {
                spans.push((domain, start, end));
            }
        }
        for group in sizes.values() {
            if group.sizes.len() > 1 {
                standing.unequal += 1;
                standing
                    .dirty
                    .extend(group.units.iter().map(|unit| unit.to_path_buf()));
            }
        }
        // The places that two objects of one domain hold.
        spans.sort_unstable();
        let mut twice = crate::clones::Counted::default();
        let mut reach = (u64::MAX, 0_u64);
        for (domain, start, end) in spans {
            if reach.0 != domain {
                reach = (domain, 0);
            }
            if start < reach.1 {
                twice.claim(domain, (start, end.min(reach.1) - start));
            }
            reach.1 = reach.1.max(end);
        }
        // New sharing without a partner in the record revokes the unshared
        // bytes that its domain recorded earlier, until their units refresh.
        let mut known: HashMap<super::ObjectId, Vec<&Observation>> = HashMap::new();
        for observation in earlier.values().flat_map(|unit| &unit.observed) {
            known.entry(observation.id).or_default().push(observation);
        }
        // Linux maps a place only for a shared extent. APFS maps every run
        // of a file that may share, so a lone place there may be private.
        let places_prove_sharing = !cfg!(target_os = "macos");
        let mut revoking = HashSet::new();
        // Each new state of an object counts, since two units can show a
        // new object in two states of which one alone shares.
        let (mut lonely, mut ambiguous) = (HashSet::new(), HashSet::new());
        for observation in record.values().flat_map(|unit| &unit.observed) {
            let old = known
                .get(&observation.id)
                .is_some_and(|held| held.iter().any(|held| agree(held, observation)));
            if old {
                continue;
            }
            let allocation = &observation.allocation;
            let domain = number(allocation.domain);
            let alone = allocation.extents.iter().any(|extent| {
                !twice
                    .uncovered(domain, (extent.start, extent.length))
                    .is_empty()
            });
            // A group gives a partner only where two members agree.
            let single = allocation.equivalence.is_some_and(|group| {
                sizes
                    .get(&(domain, group.group))
                    .is_none_or(|held| held.members < 2 || held.sizes.len() > 1)
            });
            if single || (alone && places_prove_sharing) {
                lonely.insert(observation.id);
                revoking.insert(domain);
            } else if alone {
                ambiguous.insert(observation.id);
                if strict {
                    revoking.insert(domain);
                }
            }
        }
        standing.lonely = lonely.len();
        standing.ambiguous = ambiguous.len();
        // The captures of one round follow each other, and the record keeps
        // no order of them. Every unit of the domain therefore refreshes,
        // so the count is an upper bound of the bytes that the rule revokes.
        let mut seen = HashSet::new();
        for (start, unit) in record {
            let mut bytes = 0_u64;
            let mut holds = false;
            for observation in &unit.observed {
                let allocation = &observation.allocation;
                if allocation.unshared_bytes > 0 && revoking.contains(&number(allocation.domain)) {
                    holds = true;
                    if seen.insert(observation.id) {
                        bytes += allocation.unshared_bytes;
                    }
                }
            }
            if holds {
                standing.revoked += 1;
                standing.revoked_bytes += bytes;
                standing.dirty.insert(start.clone());
            }
        }
        standing
    }

    /// The bytes that a unit's observations count, one object once.
    fn counted_bytes(unit: &crate::scan::CapturedUnit) -> u64 {
        let mut seen = std::collections::HashSet::new();
        unit.observed
            .iter()
            .filter(|observation| seen.insert(observation.id))
            .map(|observation| {
                let allocation = &observation.allocation;
                let places: u64 = allocation.extents.iter().map(|extent| extent.length).sum();
                allocation.unshared_bytes
                    + places
                    + allocation.equivalence.map_or(0, |group| group.bytes)
                    + allocation.unestablished_bytes
                    + allocation.estimated_bytes.unwrap_or(0)
            })
            .sum()
    }

    /// The roots of a record, each with the identity of its directory.
    type Roots = std::collections::BTreeMap<std::path::PathBuf, (u64, u64)>;

    /// Whether a refresh may measure the unit at `start`: its root is still
    /// the directory that the record read, and no mount stands at the
    /// start. The answer is none where the start holds no entry.
    fn measurable(start: &Path, roots: &Roots) -> Option<bool> {
        let root = start.parent().and_then(|root| roots.get_key_value(root));
        let Some((root, held)) = root else {
            return Some(false);
        };
        if directory_at(root) != Ok(*held) {
            return Some(false);
        }
        match fs::symlink_metadata(start) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(false),
            Ok(_) => Some(matches!(crate::scan::mount_at(start), Ok(false))),
        }
    }

    /// Measures the units at `starts` again, into `record`, within the
    /// roots that the record read. A start that holds no entry leaves the
    /// record. The answer holds the time, and each start that no
    /// measurement could read. The unit of such a start keeps its state.
    fn refresh(
        record: &mut Units,
        starts: &std::collections::BTreeSet<std::path::PathBuf>,
        roots: &Roots,
    ) -> (
        std::time::Duration,
        std::collections::BTreeSet<std::path::PathBuf>,
    ) {
        let started = std::time::Instant::now();
        let mut scan = SharedScan::default().capturing();
        let mut unread = std::collections::BTreeSet::new();
        for start in starts {
            match measurable(start, roots) {
                None => {
                    record.remove(start);
                    continue;
                }
                Some(false) => {
                    unread.insert(start.clone());
                    continue;
                }
                Some(true) => {}
            }
            scan.measure(start, Arc::new(|_| false));
            let measured = scan.take_units().pop();
            // A mount or another root that arrived under the measurement
            // leaves the unit unread, like a tree that it read in part.
            match (measured, measurable(start, roots)) {
                (Some(unit), Some(true)) if unit.complete => {
                    record.insert(unit.start.clone(), unit);
                }
                _ => {
                    unread.insert(start.clone());
                }
            }
        }
        (started.elapsed(), unread)
    }

    /// Prints what the churn of the trees that `SUDS_SURVEY_ROOT` names
    /// costs a record, over `SUDS_CHURN_SECONDS` of the workstation's work.
    /// A colon parts several roots, and each entry beneath a root is one
    /// unit. Decision 0008's rules then name the units to refresh.
    #[test]
    #[ignore = "a measurement, which asserts nothing"]
    fn the_churn_of_a_real_tree() {
        use std::collections::{BTreeSet, HashMap, HashSet};

        let Some(roots) = std::env::var_os("SUDS_SURVEY_ROOT") else {
            eprintln!("skipped: SUDS_SURVEY_ROOT names no tree");
            return;
        };
        let roots: Vec<std::path::PathBuf> = std::env::split_paths(&roots).collect();
        let seconds = std::env::var("SUDS_CHURN_SECONDS")
            .ok()
            .and_then(|seconds| seconds.parse().ok())
            .unwrap_or(60);
        let first = captures_of(&roots);
        std::thread::sleep(std::time::Duration::from_secs(seconds));
        let started = std::time::Instant::now();
        let second = captures_of(&roots);
        let rescan = started.elapsed();
        // Two captures compare only where each read the same directories.
        let (first, second) = match (first, second) {
            (Ok(first), Ok(second)) => (first, second),
            (first, second) => {
                for reason in [first.err(), second.err()].into_iter().flatten() {
                    println!("no reading: {reason}");
                }
                return;
            }
        };
        let held = |captures: &[Capture]| -> Vec<(u64, u64)> {
            captures.iter().map(|capture| capture.root).collect()
        };
        if held(&first) != held(&second) {
            println!("no reading: another directory took a root's name between captures");
            return;
        }
        let held: Roots = roots.iter().cloned().zip(held(&first)).collect();
        // The places of APFS keep no mark of proven sharing, so a lone
        // place revokes unless the run asks for the lenient reading.
        let strict = std::env::var_os("SUDS_CHURN_LENIENT").is_none();
        // A unit that read a part of its tree, or lost a request, states
        // less than its tree holds, so each capture states its coverage.
        for (name, captures) in [("first", &first), ("second", &second)] {
            println!(
                "{name} capture: {} units read a part of their tree or lost a request, {} entries without a unit",
                captures.iter().map(Capture::partial).sum::<usize>(),
                captures
                    .iter()
                    .map(|capture| capture.unmeasured)
                    .sum::<usize>()
            );
        }
        let mut spent = std::collections::BTreeMap::new();
        let mut later = Units::new();
        for capture in second {
            spent.extend(capture.spent);
            later.extend(capture.units);
        }
        let earlier: Units = first
            .into_iter()
            .flat_map(|capture| capture.units)
            .collect();

        // A unit changed where the two captures hold other observations
        // for it, or where the later capture found one of its own invalid.
        let changed = |earlier: &Units, later: &Units| -> HashSet<std::path::PathBuf> {
            // Two captures agree whatever order they met the entries in:
            // each observation takes one agreeing partner of its object.
            let same = |held: &crate::scan::CapturedUnit, unit: &crate::scan::CapturedUnit| {
                let mut rest: HashMap<super::ObjectId, Vec<&Observation>> = HashMap::new();
                for observation in &unit.observed {
                    rest.entry(observation.id).or_default().push(observation);
                }
                let mut paired = |one: &Observation| {
                    let Some(others) = rest.get_mut(&one.id) else {
                        return false;
                    };
                    let partner = others.iter().position(|other| agree(one, other));
                    partner.map(|at| others.swap_remove(at)).is_some()
                };
                held.invalidated == unit.invalidated
                    && held.observed.len() == unit.observed.len()
                    && held.observed.iter().all(&mut paired)
            };
            let differs = |start: &std::path::PathBuf, unit: &crate::scan::CapturedUnit| {
                unit.invalidated > 0 || earlier.get(start).is_none_or(|held| !same(held, unit))
            };
            later
                .iter()
                .filter(|(start, unit)| differs(start, unit))
                .map(|(start, _)| start.clone())
                .chain(
                    earlier
                        .keys()
                        .filter(|start| !later.contains_key(*start))
                        .cloned(),
                )
                .collect()
        };
        let moved = changed(&earlier, &later);
        let links: usize = later.values().map(|unit| unit.observed.len()).sum();
        let total: u64 = later.values().map(counted_bytes).sum();
        println!("roots: {roots:?}");
        println!(
            "units: {}, links: {links}, counted bytes: {total}, capture: {rescan:?}",
            later.len()
        );

        // The record after the refresh that a change of a unit schedules:
        // the earlier observations, with each changed unit's later ones.
        let mut record = earlier.clone();
        let mut unread = BTreeSet::new();
        let (mut cost, mut bytes) = (std::time::Duration::ZERO, 0_u64);
        for start in &moved {
            if let Some(unit) = later.get(start) {
                cost += spent.get(start).copied().unwrap_or_default();
                // A unit that read a part of its tree replaces nothing.
                if unit.complete {
                    bytes += counted_bytes(unit);
                    record.insert(start.clone(), unit.clone());
                } else {
                    unread.insert(start.clone());
                }
            } else if measurable(start, &held).is_none() {
                // Only a start that holds no entry leaves the record.
                record.remove(start);
            } else {
                unread.insert(start.clone());
            }
        }
        println!(
            "after {seconds} s: {} units changed, {bytes} counted bytes, refresh {cost:?}",
            moved.len()
        );
        // What changed, by object: an arrival, a departure, another change
        // time alone, or another allocation. An unread unit proves none.
        let by_id = |units: &Units| -> std::collections::HashMap<super::ObjectId, Observation> {
            let whole =
                |start: &std::path::PathBuf| earlier.get(start).is_none_or(|unit| unit.complete);
            let read = |start: &std::path::PathBuf| {
                moved.contains(start) && !unread.contains(start) && whole(start)
            };
            let changed = units.iter().filter(|(start, _)| read(start));
            changed
                .flat_map(|(_, unit)| unit.observed.iter().cloned())
                .map(|observation| (observation.id, observation))
                .collect()
        };
        let (old, new) = (by_id(&earlier), by_id(&later));
        let (mut arrived, mut restamped, mut reallocated) = (0_u64, 0_u64, 0_u64);
        for (id, observation) in &new {
            match old.get(id) {
                None => arrived += 1,
                Some(held) if !held.allocation.agrees(&observation.allocation) => reallocated += 1,
                Some(held) if held.changed != observation.changed => restamped += 1,
                Some(_) => {}
            }
        }
        let departed = old.keys().filter(|id| !new.contains_key(*id)).count();
        println!(
            "changed objects: {arrived} arrived, {departed} departed, {restamped} with another change time alone, {reallocated} with another allocation"
        );

        // Each round applies the rules to the record, and refreshes the
        // units that they leave unqualified. The tree keeps changing, so a
        // round can find new work.
        let mut before = earlier;
        for round in 1..=4 {
            let left = standing(&record, &before, strict);
            let dirty: BTreeSet<_> = left.dirty.union(&unread).cloned().collect();
            let bytes: u64 = dirty
                .iter()
                .filter_map(|start| record.get(start))
                .map(counted_bytes)
                .sum();
            println!(
                "round {round}: {} units unqualified of {}, {bytes} counted bytes, {} of them unread",
                dirty.len(),
                record.len(),
                unread.len()
            );
            println!(
                "round {round}: {} conflicting objects, {} unequal groups, {} observations in {} units changed under their capture",
                left.conflicts, left.unequal, left.invalidated, left.moved
            );
            println!(
                "round {round}: {} new observations of sharing without a partner, {} new places of open sharing that no other object holds (strict: {strict})",
                left.lonely, left.ambiguous
            );
            println!(
                "round {round}: {} unshared bytes revoked in {} units",
                left.revoked_bytes, left.revoked
            );
            if dirty.is_empty() {
                println!("round {round}: the record qualifies");
                let observed: Vec<Observation> = flatten(record.into_values().collect());
                report("the record", &observed);
                return;
            }
            // A fourth refresh would leave a record that no round reads.
            if round == 4 {
                break;
            }
            before = record.clone();
            let (cost, missed) = refresh(&mut record, &dirty, &held);
            println!("round {round}: refresh of those units {cost:?}");
            unread = missed;
        }
        println!("the record did not qualify after three refreshes");
    }

    /// The estimates of `record` by their cause, each with its count and
    /// its bytes, and the units that hold one.
    fn estimates(
        record: &Units,
    ) -> (
        std::collections::BTreeMap<String, (u64, u64)>,
        std::collections::BTreeSet<std::path::PathBuf>,
    ) {
        let mut causes = std::collections::BTreeMap::new();
        let mut holding = std::collections::BTreeSet::new();
        // An estimate stays with its object, so a second link adds its
        // unit and its cause, and no second count.
        let mut objects = std::collections::BTreeMap::new();
        for (start, unit) in record {
            for observation in &unit.observed {
                let allocation = &observation.allocation;
                let Some(bytes) = allocation.estimated_bytes else {
                    continue;
                };
                holding.insert(start.clone());
                let cause = allocation
                    .unproven
                    .map_or_else(|| "Unstated".to_owned(), |cause| format!("{cause:?}"));
                let held: &mut (u64, std::collections::BTreeSet<String>) =
                    objects.entry(observation.id).or_default();
                held.0 = held.0.max(bytes);
                held.1.insert(cause);
            }
        }
        for (bytes, named) in objects.into_values() {
            let named: Vec<String> = named.into_iter().collect();
            let held: &mut (u64, u64) = causes.entry(named.join("+")).or_default();
            held.0 += 1;
            held.1 += bytes;
        }
        (causes, holding)
    }

    /// The upper bound of `record` as one tree, or none where an estimate
    /// or an object in two states leaves it none.
    fn upper_of(record: &Units) -> Option<u64> {
        bounds_as_one(record)?.upper_bytes
    }

    /// The bounds of `record` as one tree, or none where an object shows
    /// two states.
    fn bounds_as_one(record: &Units) -> Option<reference::Bounds> {
        let observed: Vec<Observation> = record
            .values()
            .flat_map(|unit| unit.observed.iter().cloned())
            .collect();
        let mut reference = Reference::new();
        reference
            .insert(b"tree", &contributions(&observed, &mut Vec::new()))
            .unwrap();
        if !reference.conflicts().unwrap().is_empty() {
            return None;
        }
        Some(reference.bounds().unwrap())
    }

    /// Whether `bounds` name one side of each threshold: a lower bound at
    /// a threshold proves its level, and an upper bound beneath it proves
    /// the level's absence, which a recovery needs. An upper bound covers
    /// the trees only where the capture read all of them.
    #[cfg(target_os = "macos")]
    fn resolves(bounds: &reference::Bounds, thresholds: &[u64], complete: bool) -> bool {
        thresholds.iter().all(|threshold| {
            bounds.lower_bytes >= *threshold
                || complete && bounds.upper_bytes.is_some_and(|upper| upper < *threshold)
        })
    }

    /// Prints the cost of one way to gather the evidence of real trees on
    /// APFS, for a comparison across processes. `SUDS_SURVEY_MODE` names
    /// the way: `attributes`, `places`, or `refined`, which maps a root's
    /// places only while a threshold of `SUDS_SURVEY_CEILING` stays open.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "a measurement, which asserts nothing"]
    fn the_cost_of_a_real_trees_evidence() {
        use std::time::{Duration, Instant};

        let Some(roots) = std::env::var_os("SUDS_SURVEY_ROOT") else {
            eprintln!("skipped: SUDS_SURVEY_ROOT names no tree");
            return;
        };
        let roots: Vec<std::path::PathBuf> = std::env::split_paths(&roots).collect();
        let began = Instant::now();
        // A stated value that names no way or no count would run another
        // experiment under this one's name, so only an absent one defaults.
        let stated = |name: &str| match std::env::var(name) {
            Ok(text) => Some(text),
            Err(std::env::VarError::NotPresent) => None,
            Err(err) => panic!("{name}: {err}"),
        };
        let mode = stated("SUDS_SURVEY_MODE").unwrap_or_else(|| "places".to_owned());
        assert!(
            ["attributes", "places", "refined"].contains(&mode.as_str()),
            "SUDS_SURVEY_MODE names no way: {mode}"
        );
        let ceiling: u64 = stated("SUDS_SURVEY_CEILING").map_or(536_870_912_000, |text| {
            text.parse().expect("SUDS_SURVEY_CEILING states bytes")
        });
        // The shares of the pressure policy's default thresholds.
        let thresholds = [ceiling / 100 * 80, ceiling / 100 * 95];
        // One root's unit with the capture's traversal errors. A root whose
        // name holds no entry answers none, and it holds nothing.
        let unit_of = |root: &Path, places: bool| {
            match entry_at(root) {
                Ok(Some(_)) => {}
                Ok(None) => return (Ok(None), 0),
                Err(reason) => return (Err(reason), 0),
            }
            let scan = SharedScan::default().capturing();
            let mut scan = if places { scan } else { scan.without_places() };
            let read = scan.measure(root, Arc::new(|_| false)).is_some();
            let unit = scan.take_units().pop().filter(|_| read);
            let unit = unit.ok_or_else(|| format!("no reading of {}", root.display()));
            (unit.map(Some), scan.error_count())
        };
        let mut record = Units::new();
        let mut captured = Duration::ZERO;
        // What every capture of the run met, a replaced one included.
        let (mut unread, mut errors, mut invalidated, mut failures) = (0_u32, 0, 0, 0);
        let started = Instant::now();
        for root in &roots {
            let (read, lost) = unit_of(root, mode == "places");
            errors += lost;
            match read {
                Ok(Some(unit)) => {
                    invalidated += unit.invalidated;
                    failures += unit.failure_count;
                    record.insert(root.clone(), unit);
                }
                Ok(None) => println!("absent: {}", root.display()),
                Err(reason) => {
                    unread += 1;
                    println!("unread: {reason}");
                }
            }
        }
        captured += started.elapsed();
        let complete =
            |record: &Units, unread: u32| unread == 0 && record.values().all(|unit| unit.complete);
        println!("mode: {mode}, ceiling: {ceiling}, thresholds: {thresholds:?}");
        println!(
            "first capture: {captured:?}, peak resident memory {:?}, questions by path, by directory, for a place: {:?}",
            peak(),
            crate::clones::asked()
        );
        let mut whole = bounds_as_one(&record);
        println!("first bounds: {whole:?}");
        let mut mapped = 0;
        let settled = |whole: &Option<reference::Bounds>, record: &Units, unread: u32| {
            whole
                .as_ref()
                .is_some_and(|held| resolves(held, &thresholds, complete(record, unread)))
        };
        if mode == "refined" && !settled(&whole, &record, unread) {
            // The root whose own bounds lie widest apart maps first. A
            // root without bounds of its own maps before any other.
            let own = |root: &std::path::PathBuf| {
                let unit: Units = record
                    .get_key_value(root)
                    .map(|(root, unit)| (root.clone(), unit.clone()))
                    .into_iter()
                    .collect();
                bounds_as_one(&unit)
                    .and_then(|own| Some(own.upper_bytes? - own.lower_bytes))
                    .unwrap_or(u64::MAX)
            };
            let mut widths: Vec<(u64, std::path::PathBuf)> = record
                .keys()
                .map(|root| (own(root), root.clone()))
                .collect();
            widths.sort_by(|a, b| b.cmp(a));
            for (width, root) in widths {
                if settled(&whole, &record, unread) {
                    break;
                }
                let started = Instant::now();
                let (read, lost) = unit_of(root.as_path(), true);
                let spent = started.elapsed();
                captured += spent;
                errors += lost;
                // The earlier reading of a root that left, or that no
                // capture reads now, proves nothing of the root.
                record.remove(&root);
                let outcome = match read {
                    Ok(Some(unit)) => {
                        mapped += 1;
                        invalidated += unit.invalidated;
                        failures += unit.failure_count;
                        record.insert(root.clone(), unit);
                        "mapped".to_owned()
                    }
                    Ok(None) => "left without".to_owned(),
                    Err(reason) => {
                        unread += 1;
                        format!("left unread ({reason})")
                    }
                };
                whole = bounds_as_one(&record);
                println!(
                    "{outcome} {} of width {width} in {spent:?}: {whole:?}",
                    root.display()
                );
            }
        }
        let resolved = settled(&whole, &record, unread);
        // The time to the last bounds holds each choice of a root to map.
        let decided = began.elapsed();
        let (causes, _) = estimates(&record);
        println!(
            "captures: {captured:?} in all, the last bounds after {decided:?}, roots mapped after the first: {mapped}, questions by path, by directory, for a place: {:?}",
            crate::clones::asked()
        );
        println!(
            "links: {}, in every capture: {invalidated} invalidated observations, {failures} capture failures, {errors} traversal errors; unread roots: {unread}, units read in part: {}, estimates: {causes:?}",
            record
                .values()
                .map(|unit| unit.observed.len())
                .sum::<usize>(),
            record.values().filter(|unit| !unit.complete).count()
        );
        println!(
            "final bounds: {whole:?}, coverage complete: {}, each threshold resolved: {resolved}",
            complete(&record, unread)
        );
        println!(
            "peak resident memory with the reference's bounds: {:?}",
            peak()
        );
    }

    /// Prints how a record of real trees loses and regains its upper bound
    /// while the trees stay in use. Each round captures the trees and then
    /// measures again only the units that hold an estimate. Two variables
    /// set the run's length and its pause, as `SUDS_RECOVER_SECONDS` shows.
    #[test]
    #[ignore = "a measurement, which asserts nothing"]
    fn the_recovery_of_a_real_trees_upper_bound() {
        use std::time::{Duration, Instant};

        let Some(roots) = std::env::var_os("SUDS_SURVEY_ROOT") else {
            eprintln!("skipped: SUDS_SURVEY_ROOT names no tree");
            return;
        };
        let roots: Vec<std::path::PathBuf> = std::env::split_paths(&roots).collect();
        let seconds = |name: &str, default: u64| {
            let stated = std::env::var(name).ok().and_then(|text| text.parse().ok());
            Duration::from_secs(stated.unwrap_or(default))
        };
        let window = seconds("SUDS_RECOVER_SECONDS", 300);
        let pause = seconds("SUDS_RECOVER_PAUSE", 10);
        let began = Instant::now();
        let (mut rounds, mut bounded, mut recovered, mut lost) = (0_u32, 0_u32, 0_u32, 0_u32);
        // A round whose bound covers a part of its trees, and one that an
        // object in two states left without a bound and without an estimate.
        let (mut narrow, mut conflicted) = (0_u32, 0_u32);
        // No pause outlasts the run's length.
        let rest = || std::thread::sleep(pause.min(window.saturating_sub(began.elapsed())));
        while began.elapsed() < window {
            rounds += 1;
            let started = Instant::now();
            let captures = match captures_of(&roots) {
                Ok(captures) => captures,
                Err(reason) => {
                    println!("no reading: {reason}");
                    return;
                }
            };
            let capture = started.elapsed();
            let held: Roots = roots
                .iter()
                .cloned()
                .zip(captures.iter().map(|capture| capture.root))
                .collect();
            let partial: usize = captures.iter().map(Capture::partial).sum();
            let unmeasured: usize = captures.iter().map(|capture| capture.unmeasured).sum();
            let mut record: Units = captures
                .into_iter()
                .flat_map(|capture| capture.units)
                .collect();
            let at = began.elapsed().as_secs();
            let (causes, mut holding) = estimates(&record);
            let upper = upper_of(&record);
            println!(
                "{at} s: capture {capture:?}, {} units, {partial} read in part, {unmeasured} unmeasured, estimates {causes:?} in {} units, upper bound {upper:?}",
                record.len(),
                holding.len()
            );
            if upper.is_some() || holding.is_empty() {
                let whole = partial == 0 && unmeasured == 0;
                bounded += u32::from(upper.is_some() && whole);
                narrow += u32::from(upper.is_some() && !whole);
                conflicted += u32::from(upper.is_none());
                rest();
                continue;
            }
            let since = Instant::now();
            let (mut spent, mut refreshed, mut back) = (Duration::ZERO, 0_usize, false);
            let mut covered = false;
            for attempt in 1..=12 {
                rest();
                if began.elapsed() >= window {
                    break;
                }
                let (cost, unread) = refresh(&mut record, &holding, &held);
                spent += cost;
                refreshed += holding.len();
                let (causes, next) = estimates(&record);
                let upper = upper_of(&record);
                println!(
                    "  refresh {attempt} after {:?}: {} units in {cost:?}, {} unread, estimates {causes:?}, upper bound {upper:?}",
                    since.elapsed(),
                    holding.len(),
                    unread.len()
                );
                // A bound covers the units that the round's capture found
                // only where the record holds each of them whole.
                covered = unmeasured == 0
                    && unread.is_empty()
                    && record
                        .values()
                        .all(|unit| unit.complete && unit.failure_count == 0);
                // A unit that no refresh could read stays to refresh.
                holding = next;
                holding.extend(unread);
                back = upper.is_some();
                if back || holding.is_empty() {
                    break;
                }
            }
            recovered += u32::from(back && covered);
            narrow += u32::from(back && !covered);
            lost += u32::from(!back);
            println!(
                "  upper bound back: {back}, of every unit that the round found: {}, after {:?}, {refreshed} unit refreshes in {spent:?}",
                back && covered,
                since.elapsed()
            );
        }
        println!(
            "rounds: {rounds}, with an upper bound at once: {bounded}, with one of a part of the trees: {narrow}, without one by a conflict alone: {conflicted}, regained by refresh for the units that the round found: {recovered}, not regained: {lost}"
        );
    }

    /// Prints the bounds of `observed` as one unit, or the conflicts that
    /// leave it none. Decision 0008 qualifies no aggregate over a conflict,
    /// and a live tree can show one object in two states.
    fn report(label: &str, observed: &[Observation]) {
        let started = std::time::Instant::now();
        let mut reference = Reference::new();
        reference
            .insert(b"tree", &contributions(observed, &mut Vec::new()))
            .unwrap();
        let conflicts = reference.conflicts().unwrap();
        println!("{label}: {} links", observed.len());
        if conflicts.is_empty() {
            println!("{label}: {:#?}", reference.bounds().unwrap());
        } else {
            println!(
                "{label}: no bounds, since {} objects showed two states, the first {:?}",
                conflicts.len(),
                conflicts[0].id
            );
        }
        println!("{label}: bounds in {:?}", started.elapsed());
    }

    /// Captures `roots` again from the attributes of APFS alone, and prints
    /// the bounds of that evidence for a comparison on the same trees.
    #[cfg(target_os = "macos")]
    fn attributes_alone(roots: &[std::path::PathBuf], placed: &[Observation]) {
        let started = std::time::Instant::now();
        let mut scan = SharedScan::default().capturing().without_places();
        // A root whose name holds no entry holds nothing, as in the first
        // capture. Any other root without a measurement stayed unread.
        let mut unread = 0;
        for root in roots {
            let read = match fs::symlink_metadata(root) {
                Ok(_) => scan.measure(root, Arc::new(|_| false)).is_some(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    println!("attributes alone, {}: {err}", root.display());
                    false
                }
            };
            if !read {
                unread += 1;
                println!("attributes alone, unread: {}", root.display());
            }
        }
        let units = scan.take_units();
        println!(
            "attributes alone, capture: {:?}, complete: {}, traversal errors: {}, capture failures: {}",
            started.elapsed(),
            unread == 0 && units.iter().all(|unit| unit.complete),
            scan.error_count(),
            units.iter().map(|unit| unit.failure_count).sum::<u64>(),
        );
        let observed = flatten(units);
        report("attributes alone", &observed);
        // The comparison of places reads each object once.
        let mut seen = std::collections::HashSet::new();
        let first: Vec<Observation> = observed
            .into_iter()
            .filter(|observation| seen.insert(observation.id))
            .collect();

        // A clone group states that its members share every block of their
        // data. The places either agree with that or name the members
        // whose places differ.
        let places: std::collections::HashMap<_, _> = placed
            .iter()
            .map(|observation| (observation.id, &observation.allocation))
            .collect();
        // A volume numbers its own clones, so a group lies in its domain.
        let mut groups: std::collections::BTreeMap<(Domain, u64), Vec<&Observation>> =
            std::collections::BTreeMap::new();
        for observation in &first {
            let allocation = &observation.allocation;
            if let Some(group) = allocation.equivalence {
                let key = (allocation.domain, group.group);
                groups.entry(key).or_default().push(observation);
            }
        }
        let (mut apart, mut unplaced, mut shown) = (0_u64, 0_u64, 0);
        for ((_, group), members) in &groups {
            let mut seen: Vec<&Vec<super::Extent>> = Vec::new();
            for member in members {
                match places.get(&member.id) {
                    Some(allocation) if allocation.equivalence.is_none() => {
                        if !seen.contains(&&allocation.extents) {
                            seen.push(&allocation.extents);
                        }
                    }
                    _ => unplaced += 1,
                }
            }
            if seen.len() > 1 {
                apart += 1;
                if shown < 5 {
                    shown += 1;
                    println!(
                        "group {group}: {} members, {} distinct places",
                        members.len(),
                        seen.len()
                    );
                    for member in members.iter().take(4) {
                        let allocation = places.get(&member.id);
                        println!(
                            "   inode {} states {:?}, placed {:?}",
                            member.id.inode,
                            member.allocation.equivalence,
                            allocation.map(|allocation| (
                                &allocation.extents,
                                allocation.unestablished_bytes
                            )),
                        );
                    }
                }
            }
        }
        println!(
            "groups: {}, groups whose members' places differ: {apart}, members without places: {unplaced}",
            groups.len()
        );
    }

    #[cfg(not(target_os = "macos"))]
    fn attributes_alone(_roots: &[std::path::PathBuf], _placed: &[Observation]) {}
}
