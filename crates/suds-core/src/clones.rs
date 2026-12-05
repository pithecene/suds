//! The extents that a file shares with another file.
//!
//! A filesystem that clones files, such as btrfs, XFS, or APFS, stores a cloned
//! block once for each file that holds it. A measurement that sums each
//! file's blocks counts such a block once for each file. The kernel names
//! each shared extent of a file, so a scan counts the extent in the first
//! file that reaches it, as it counts a file with several links. APFS names
//! the file's clones in place of its extents.

use std::collections::{BTreeMap, HashMap};
use std::fs::Metadata;
use std::io;
use std::path::Path;

use crate::contribution::{Allocation, Domain, Stamp};
#[cfg(target_os = "macos")]
use crate::contribution::{ApfsAnswer, from_apfs, from_places};
#[cfg(target_os = "linux")]
use crate::contribution::{Mapped, from_map};

/// One extent on the disk: its first byte and its length in bytes. On macOS,
/// the number of a file's clones stands in for the place on the disk.
pub(crate) type Extent = (u64, u64);

/// The ranges of each filesystem's disk that a scan has counted.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Counted {
    /// For each device, each counted range by its first byte, with the
    /// byte after its last. No two ranges of a device touch.
    devices: HashMap<u64, BTreeMap<u64, u64>>,
}

impl Counted {
    /// Counts `extent` on `device`, and returns how many of its bytes the
    /// scan counted before. Two clones can name one block through extents
    /// of different bounds. A device names one subvolume of btrfs.
    pub(crate) fn claim(&mut self, device: u64, extent: Extent) -> u64 {
        let (mut start, length) = extent;
        let mut end = start.saturating_add(length);
        let ranges = self.devices.entry(device).or_default();
        let mut before = 0_u64;
        let touching: Vec<(u64, u64)> = ranges
            .range(..=end)
            .rev()
            .take_while(|(_, range_end)| **range_end >= start)
            .map(|(range_start, range_end)| (*range_start, *range_end))
            .collect();
        for (range_start, range_end) in touching {
            let shared = range_end.min(end).saturating_sub(range_start.max(start));
            before = before.saturating_add(shared);
            start = start.min(range_start);
            end = end.max(range_end);
            ranges.remove(&range_start);
        }
        ranges.insert(start, end);
        before
    }

    /// Returns the sub-extents of `extent` on `device` not yet covered by any
    /// counted range, without mutating `self`.
    pub(crate) fn uncovered(&self, device: u64, extent: Extent) -> Vec<Extent> {
        let (start, length) = extent;
        if length == 0 {
            return Vec::new();
        }
        let end = start.saturating_add(length);
        let Some(ranges) = self.devices.get(&device) else {
            return vec![extent];
        };
        let mut cursor = start;
        let mut result = Vec::new();
        if let Some((_, &range_end)) = ranges.range(..=start).next_back()
            && range_end > start
        {
            cursor = range_end.min(end);
        }
        for (&range_start, &range_end) in ranges.range(start..end) {
            if range_start > cursor {
                result.push((cursor, range_start - cursor));
            }
            if range_end > cursor {
                cursor = range_end.min(end);
            }
            if cursor >= end {
                break;
            }
        }
        if cursor < end {
            result.push((cursor, end - cursor));
        }
        result
    }

    /// Merges all counted ranges from `other` into `self`.
    pub(crate) fn merge(&mut self, other: Counted) {
        for (device, ranges) in other.devices {
            for (start, end) in ranges {
                let length = end.saturating_sub(start);
                if length > 0 {
                    self.claim(device, (start, length));
                }
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        self.devices.clear();
    }

    /// Exports counted ranges in deterministic device and start-offset order.
    pub(crate) fn to_device_extents(&self) -> Vec<crate::state::DeviceExtents> {
        let mut devices: Vec<crate::state::DeviceExtents> = self
            .devices
            .iter()
            .filter(|(_, ranges)| !ranges.is_empty())
            .map(|(&device, ranges)| crate::state::DeviceExtents {
                device,
                ranges: ranges.iter().map(|(&s, &e)| (s, e)).collect(),
            })
            .collect();
        devices.sort_by_key(|entry| entry.device);
        devices
    }

    /// Reconstructs counted ranges from persisted `(start, end)` intervals.
    pub(crate) fn from_device_extents(data: &[crate::state::DeviceExtents]) -> Self {
        let mut counted = Counted::default();
        for entry in data {
            for &(start, end) in &entry.ranges {
                let length = end.saturating_sub(start);
                if length > 0 {
                    counted.claim(entry.device, (start, length));
                }
            }
        }
        counted
    }
}

/// The size below which a scan asks for no file's clones. Each question costs
/// one call, and small files hold few shared bytes. The floor kept 89 percent
/// of the correction on one Linux workstation, which cost a seventh of the
/// time. It kept 97 percent on one macOS workstation, at a fourteenth.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const FLOOR: u64 = 16 * 1024;

#[cfg(target_os = "macos")]
pub(crate) const SHARES_ALL: u64 = apfs::SHARES_ALL;

#[cfg(target_os = "macos")]
pub(crate) fn apfs_extent(number: u64, bytes: u64) -> Option<Extent> {
    apfs::extent(number, bytes)
}

/// The allocation of a file on `domain` by the attributes that APFS
/// returned for it. `allocated` counts every fork. A filesystem that leaves
/// an attribute out states nothing of the file's sharing, which then stays
/// open.
#[cfg(target_os = "macos")]
pub(crate) fn apfs_allocation(
    domain: Domain,
    allocated: u64,
    data_allocated: Option<u64>,
    private: Option<u64>,
    clone: Option<u64>,
    flags: Option<u64>,
) -> Allocation {
    let (Some(data_allocated), Some(private), Some(clone), Some(flags)) =
        (data_allocated, private, clone, flags)
    else {
        return Allocation::unestablished(domain, allocated);
    };
    from_apfs(
        domain,
        ApfsAnswer {
            allocated,
            data_allocated,
            private,
            clone,
            shares_all: flags & apfs::SHARES_ALL != 0,
        },
    )
}

/// What a capturing probe reads of one regular file.
pub(crate) struct Evidence {
    /// The shared extents that the scan's measure discounts, by the rules
    /// of `shared`.
    pub(crate) shared: io::Result<Vec<Extent>>,
    pub(crate) allocation: Allocation,
    /// The error of a request that the capture alone made. The measure
    /// keeps its own errors, and this one never joins them.
    pub(crate) failure: Option<io::Error>,
}

/// The state of a file as the scan's metadata showed it. Evidence that a
/// later request reads describes that state only where the opened file
/// still shows all of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) device: u64,
    pub(crate) inode: u64,
    pub(crate) allocated: u64,
    pub(crate) changed: Stamp,
}

impl State {
    pub(crate) fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;

        State {
            device: meta.dev(),
            inode: meta.ino(),
            allocated: meta.blocks().saturating_mul(512),
            changed: Stamp::from_parts(meta.ctime(), meta.ctime_nsec()),
        }
    }
}

/// The state that an opened file shows, in the form of the scan's own
/// reading.
#[cfg(target_os = "macos")]
fn opened_state(opened: &rustix::fs::Stat) -> State {
    State {
        device: u64::from(opened.st_dev.cast_unsigned()),
        inode: opened.st_ino,
        allocated: u64::try_from(opened.st_blocks)
            .unwrap_or(0)
            .saturating_mul(512),
        changed: Stamp::from_parts(opened.st_ctime, opened.st_ctime_nsec),
    }
}

/// The allocation of the file at `path` by the places of its data, where
/// the opened file still shows `state`. The places belong to the opened
/// file. The function asks `stopped` before each run.
///
/// It returns none where the opened file shows another state before or
/// after the requests, where the budget stopped them, and where APFS
/// answered no run's place, so the caller keeps what the attributes
/// stated. Where APFS answered some runs and then none, the answered runs
/// stand and the sharing of the rest stays open. An error states that
/// Suds could not open or read the file.
#[cfg(target_os = "macos")]
pub(crate) fn placed(
    path: &Path,
    state: State,
    stopped: &dyn Fn() -> bool,
) -> io::Result<Option<Allocation>> {
    use rustix::fs::{Mode, OFlags, SeekFrom, fstat, fstatfs, open, seek};

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = open(path, flags, Mode::empty())?;
    let opened = fstat(&file)?;
    if opened_state(&opened) != state {
        return Ok(None);
    }
    let block = u64::from(fstatfs(&file)?.f_bsize);
    let size = u64::try_from(opened.st_size).unwrap_or(0);
    let mut pieces = Vec::new();
    // A file without a run of data answers no place to keep.
    let Ok(mut at) = seek(&file, SeekFrom::Data(0)) else {
        return Ok(None);
    };
    'runs: while at < size {
        let hole = seek(&file, SeekFrom::Hole(at)).unwrap_or(size).min(size);
        while at < hole {
            if stopped() {
                return Ok(None);
            }
            let Some((place, length)) = apfs::place(&file, at, hole - at) else {
                break 'runs;
            };
            pieces.push((place, length));
            at += length;
        }
        match seek(&file, SeekFrom::Data(hole)) {
            Ok(next) if next > at => at = next,
            _ => break,
        }
    }
    if pieces.is_empty() || opened_state(&fstat(&file)?) != state {
        return Ok(None);
    }
    Ok(from_places(
        Domain::Device(state.device),
        state.allocated,
        block,
        &pieces,
    ))
}

/// What a capturing probe reads of the regular file at `path`, whose
/// metadata the scan read as `meta`. APFS answers for a path, so the
/// answer names its file and that file's state. An answer about another
/// state than `meta` leaves the sharing open, and so does an answer that
/// fails. The answer is one call, which no budget interrupts.
#[cfg(target_os = "macos")]
pub(crate) fn evidence(path: &Path, meta: &Metadata, _stopped: &dyn Fn() -> bool) -> Evidence {
    let state = State::of(meta);
    let domain = Domain::Device(state.device);
    let (allocation, failure) = match apfs::sharing(path) {
        Ok(Some(sharing)) if sharing.state == state => (
            apfs_allocation(
                domain,
                state.allocated,
                Some(sharing.data_allocated),
                Some(sharing.private),
                Some(sharing.clone),
                Some(sharing.flags),
            ),
            None,
        ),
        Ok(_) => (Allocation::unestablished(domain, state.allocated), None),
        Err(err) => (
            Allocation::unestablished(domain, state.allocated),
            Some(err),
        ),
    };
    Evidence {
        shared: shared(path, meta),
        allocation,
        failure,
    }
}

/// The state that an opened file shows, in the form of the scan's own
/// reading.
#[cfg(target_os = "linux")]
fn opened_state(opened: &rustix::fs::Stat) -> State {
    State {
        device: opened.st_dev,
        inode: opened.st_ino,
        allocated: u64::try_from(opened.st_blocks)
            .unwrap_or(0)
            .saturating_mul(512),
        changed: Stamp::from_parts(
            opened.st_ctime,
            i64::try_from(opened.st_ctime_nsec).unwrap_or(-1),
        ),
    }
}

/// What a capturing probe reads of the regular file at `path`, whose
/// metadata the scan read as `meta`, in one reading of the kernel's map.
/// The function asks `stopped` before each page of the map.
///
/// The shared extents follow the rules of `shared`, floor included. The
/// allocation comes from the whole map of a file of any size. It is an
/// estimate wherever the map proves no count for the state that `meta`
/// showed: where Suds cannot open or map the file, where the opened file
/// shows another state before or after the reading, where the budget
/// stopped the reading, and where a Btrfs does not answer its identity.
/// `stat` alone proves no count on a filesystem that compresses.
#[cfg(target_os = "linux")]
pub(crate) fn evidence(path: &Path, meta: &Metadata, stopped: &dyn Fn() -> bool) -> Evidence {
    use rustix::fs::{Mode, OFlags, fstat, open};
    use rustix::io::Errno;

    let state = State::of(meta);
    let counted = state.allocated != 0 && meta.len() >= FLOOR;
    let estimate = |domain| Allocation::estimated(domain, state.allocated);
    let device = Domain::Device(state.device);
    // The measure reports a failure only for a file that it would map.
    let failed = |errno: Errno| Evidence {
        shared: if counted {
            Err(errno.into())
        } else {
            Ok(Vec::new())
        },
        allocation: estimate(device),
        failure: Some(errno.into()),
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match open(path, flags, Mode::empty()) {
        Ok(file) => file,
        Err(errno) => return failed(errno),
    };
    let opened = match fstat(&file) {
        Ok(opened) => opened,
        Err(errno) => return failed(errno),
    };
    let mut proven = opened_state(&opened) == state;
    let mut failure = None;
    let domain = match map::filesystem(&file) {
        Ok(Some(filesystem)) => Domain::Filesystem(filesystem),
        Ok(None) => device,
        // A Btrfs that names no identity leaves its places comparable to
        // no other subvolume's.
        Err(errno) => {
            proven = false;
            failure = Some(errno.into());
            device
        }
    };
    let mut mapped = Vec::new();
    let mut request = map::Request::default();
    let mut unmapped = None;
    loop {
        if stopped() {
            proven = false;
            break;
        }
        if let Err(errno) = map::read(&file, &mut request) {
            proven = false;
            unmapped = Some(errno);
            break;
        }
        let page = request.mapped();
        let Some(last) = page.last() else {
            break;
        };
        mapped.extend(
            page.iter()
                .map(|extent| (extent.physical, extent.length, extent.flags)),
        );
        if last.flags & Mapped::LAST != 0 {
            break;
        }
        request.start = last.logical.saturating_add(last.length);
    }
    let shared = match unmapped {
        // The filesystem offers no map, so no file of it counts less.
        Some(Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL) | None => Ok(if counted {
            mapped
                .iter()
                .filter(|(_, _, flags)| map::counts(*flags))
                .map(|(physical, length, _)| (*physical, *length))
                .collect()
        } else {
            Vec::new()
        }),
        Some(errno) => {
            failure = Some(errno.into());
            if counted {
                Err(errno.into())
            } else {
                Ok(Vec::new())
            }
        }
    };
    proven = proven && fstat(&file).is_ok_and(|after| opened_state(&after) == state);
    let allocation = if proven {
        let mapped: Vec<Mapped> = mapped
            .iter()
            .map(|(physical, length, flags)| Mapped::from_flags(*physical, *length, *flags))
            .collect();
        from_map(domain, state.allocated, &mapped)
    } else {
        estimate(domain)
    };
    Evidence {
        shared,
        allocation,
        failure,
    }
}

/// No other system states a file's sharing, so its count stays an estimate.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn evidence(path: &Path, meta: &Metadata, _stopped: &dyn Fn() -> bool) -> Evidence {
    let state = State::of(meta);
    Evidence {
        shared: shared(path, meta),
        allocation: Allocation::estimated(Domain::Device(state.device), state.allocated),
        failure: None,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn query_dir_bulk(
    fd: &rustix::fd::OwnedFd,
    request: &mut libc::attrlist,
    buf: &mut [u8],
) -> io::Result<i32> {
    apfs::ask(apfs::Ask::Directory(fd, request, buf))
}

/// Each extent of the regular file at `path` that the file shares, in the
/// file's order. A file below the floor yields none, and so does a
/// filesystem that maps no file. An error states that Suds could not open
/// or map the file, whose blocks then count in full.
#[cfg(target_os = "linux")]
pub(crate) fn shared(path: &Path, meta: &Metadata) -> io::Result<Vec<Extent>> {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{Mode, OFlags, open};
    use rustix::io::Errno;

    if meta.blocks() == 0 || meta.len() < FLOOR {
        return Ok(Vec::new());
    }
    // Another entry may have replaced the file. The open follows no link
    // and waits on no pipe.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = open(path, flags, Mode::empty())?;
    let mut extents = Vec::new();
    let mut request = map::Request::default();
    loop {
        match map::read(&file, &mut request) {
            Ok(()) => {}
            // The filesystem offers no map, so no file of it counts less.
            Err(Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL) => return Ok(Vec::new()),
            Err(errno) => return Err(errno.into()),
        }
        let mapped = request.mapped();
        let Some(last) = mapped.last() else {
            return Ok(extents);
        };
        extents.extend(
            mapped
                .iter()
                .filter(|extent| map::counts(extent.flags))
                .map(|extent| (extent.physical, extent.length)),
        );
        if last.flags & map::LAST != 0 {
            return Ok(extents);
        }
        request.start = last.logical.saturating_add(last.length);
    }
}

/// The kernel's map of a file's extents, which Linux names FIEMAP.
#[cfg(target_os = "linux")]
mod map {
    use std::os::fd::OwnedFd;

    use rustix::io::Errno;
    use rustix::ioctl::{Updater, ioctl};

    /// The request's number, which the kernel's headers name
    /// `FS_IOC_FIEMAP`.
    const OPCODE: rustix::ioctl::Opcode = 0xC020_660B;

    /// How many extents one request reads.
    const ROOM: usize = 64;

    /// The file's last extent.
    pub const LAST: u32 = 0x1;
    /// The extent's place on the disk is unknown.
    const UNKNOWN: u32 = 0x2;
    /// The filesystem compressed or encrypted the extent.
    const ENCODED: u32 = 0x8;
    /// Another file holds the extent too.
    const SHARED: u32 = 0x2000;

    /// The request's number, which the kernel's headers name
    /// `BTRFS_IOC_FS_INFO`.
    const IDENTITY: rustix::ioctl::Opcode = 0x8400_941F;

    /// The answer, in the kernel's layout of `struct
    /// btrfs_ioctl_fs_info_args`, of which Suds reads the identity alone.
    #[repr(C)]
    struct Identity {
        max_id: u64,
        devices: u64,
        filesystem: [u8; 16],
        rest: [u8; 992],
    }

    /// Sends `file` the request `OPCODE`, which reads and writes `value`.
    /// Each caller in this module pairs an opcode with the structure whose
    /// size and layout the opcode states.
    #[expect(
        unsafe_code,
        reason = "rustix offers the kernel's extent map and a Btrfs's identity through its unsafe ioctl alone"
    )]
    fn ask<const OPCODE: rustix::ioctl::Opcode, T>(
        file: &OwnedFd,
        value: &mut T,
    ) -> Result<(), Errno> {
        // SAFETY: the kernel reads and writes at most the bytes that the
        // opcode's size field states, and `T` holds that many in the
        // kernel's layout. FIEMAP writes at most `room` extents behind its
        // header, which `Request` holds.
        unsafe { ioctl(file, Updater::<OPCODE, T>::new(value)) }
    }

    /// The identity of the Btrfs that holds `file`, which every subvolume
    /// of it shares. A filesystem without the request answers none, and an
    /// error states that a filesystem with it did not answer.
    pub fn filesystem(file: &OwnedFd) -> Result<Option<[u8; 16]>, Errno> {
        let mut answer = Identity {
            max_id: 0,
            devices: 0,
            filesystem: [0; 16],
            rest: [0; 992],
        };
        match ask::<IDENTITY, Identity>(file, &mut answer) {
            Ok(()) => Ok(Some(answer.filesystem)),
            Err(Errno::NOTTY | Errno::INVAL | Errno::OPNOTSUPP) => Ok(None),
            Err(errno) => Err(errno),
        }
    }

    /// One extent, in the kernel's layout of `struct fiemap_extent`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub struct Mapped {
        pub logical: u64,
        pub physical: u64,
        pub length: u64,
        reserved_wide: [u64; 2],
        pub flags: u32,
        reserved: [u32; 3],
    }

    /// One request, in the kernel's layout of `struct fiemap` with room
    /// for its extents behind the header.
    #[repr(C)]
    pub struct Request {
        /// The byte of the file at which the map begins.
        pub start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        room: u32,
        reserved: u32,
        extents: [Mapped; ROOM],
    }

    impl Default for Request {
        fn default() -> Self {
            Request {
                start: 0,
                length: u64::MAX,
                // Without the flag of a sync, the request writes no data.
                flags: 0,
                mapped: 0,
                room: ROOM as u32,
                reserved: 0,
                extents: [Mapped::default(); ROOM],
            }
        }
    }

    impl Request {
        /// The extents that the last reading filled.
        pub fn mapped(&self) -> &[Mapped] {
            &self.extents[..(self.mapped as usize).min(ROOM)]
        }
    }

    /// Reads the extents of `file` from the request's start.
    pub fn read(file: &OwnedFd, request: &mut Request) -> Result<(), Errno> {
        request.mapped = 0;
        ask::<OPCODE, Request>(file, request)
    }

    /// Whether an extent with `flags` counts as shared. An encoded extent
    /// states its length before compression, which exceeds the blocks that
    /// it occupies, so the scan leaves it in each file.
    pub fn counts(flags: u32) -> bool {
        flags & SHARED != 0 && flags & (ENCODED | UNKNOWN) == 0
    }

    #[cfg(test)]
    mod tests {
        use super::{ENCODED, LAST, Mapped, Request, SHARED, UNKNOWN, counts};

        #[test]
        fn leaves_an_encoded_extent_in_each_file() {
            assert!(counts(SHARED));
            assert!(counts(SHARED | LAST));
            assert!(!counts(LAST));
            assert!(!counts(SHARED | ENCODED));
            assert!(!counts(SHARED | UNKNOWN));
        }

        #[test]
        fn a_request_holds_the_kernels_layout() {
            assert_eq!(size_of::<Mapped>(), 56);
            assert_eq!(size_of::<Request>(), 32 + 64 * 56);
            assert!(Request::default().mapped().is_empty());
        }
    }
}

/// The data of the regular file at `path`, as one extent, where it shares
/// every block with a clone. APFS gives a file that changes another number.
/// A file below the floor counts in full.
#[cfg(target_os = "macos")]
pub(crate) fn shared(path: &Path, meta: &Metadata) -> io::Result<Vec<Extent>> {
    use std::os::unix::fs::MetadataExt;

    if meta.blocks() == 0 || meta.len() < FLOOR {
        return Ok(Vec::new());
    }
    let Some(clones) = apfs::clones(path)? else {
        return Ok(Vec::new());
    };
    // Another entry may have taken the path since the scan read `meta`.
    if (clones.device, clones.inode) != (meta.dev(), meta.ino()) {
        return Ok(Vec::new());
    }
    let bytes = clones.bytes.min(meta.blocks() * 512);
    Ok(apfs::extent(clones.number, bytes).into_iter().collect())
}

/// The attributes by which APFS names a file's clones.
#[cfg(target_os = "macos")]
mod apfs {
    use std::ffi::{CStr, CString};
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use rustix::fd::OwnedFd;

    use super::{Extent, Stamp, State};

    /// The file shares every block with another file, which the system's
    /// headers name `EF_SHARES_ALL_BLOCKS`.
    pub(super) const SHARES_ALL: u64 = 0x40;
    /// Size of the kernel's packed answer about one file's sharing.
    const SHARING_LEN: usize = 4 + 20 + 4 + 16 + 8 + 8 + 8 + 8 + 8 + 8;

    /// What APFS states about the sharing of one file's blocks.
    pub struct Sharing {
        /// The state of the file that the answer describes.
        pub state: State,
        /// The allocated bytes of the data alone.
        pub data_allocated: u64,
        /// The bytes that a removal of the file would free at once.
        pub private: u64,
        /// The number that the file shares with its whole clones.
        pub clone: u64,
        pub flags: u64,
    }

    /// The first place on the device of the run of `file` that starts at
    /// byte `at`, with the bytes that lie there in one piece, at most
    /// `length`. The system's headers name the request `F_LOG2PHYS_EXT`.
    pub fn place(file: &OwnedFd, at: u64, length: u64) -> Option<(u64, u64)> {
        let mut answer = libc::log2phys {
            l2p_flags: 0,
            l2p_contigbytes: i64::try_from(length).ok()?,
            l2p_devoffset: i64::try_from(at).ok()?,
        };
        ask(Ask::Place(file, &mut answer)).ok()?;
        let piece = u64::try_from(answer.l2p_contigbytes).ok()?.min(length);
        (piece > 0).then_some(())?;
        Some((u64::try_from(answer.l2p_devoffset).ok()?, piece))
    }

    /// The sharing of the file at `path`, or none where the filesystem
    /// leaves any of its attributes out.
    pub fn sharing(path: &Path) -> io::Result<Option<Sharing>> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_RETURNED_ATTRS
                | libc::ATTR_CMN_DEVID
                | libc::ATTR_CMN_CHGTIME
                | libc::ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATAALLOCSIZE,
            forkattr: libc::ATTR_CMNEXT_PRIVATESIZE
                | libc::ATTR_CMNEXT_CLONEID
                | libc::ATTR_CMNEXT_EXT_FLAGS,
        };
        let mut buf = [0_u8; SHARING_LEN];
        if let Err(err) = ask(Ask::Path(&path, &mut request, &mut buf)) {
            return match err.raw_os_error() {
                Some(libc::EINVAL | libc::ENOTSUP) => Ok(None),
                _ => Err(err),
            };
        }
        // An attribute that the filesystem leaves out moves those behind it.
        let complete = read_u32(&buf, 4) == request.commonattr
            && read_u32(&buf, 16) == request.fileattr
            && read_u32(&buf, 20) == request.forkattr;
        if !complete {
            return Ok(None);
        }
        // The answer packs the device, the change time, and the file's
        // number, then the two sizes, then the three extended attributes.
        Ok(Some(Sharing {
            state: State {
                device: u64::from(read_i32(&buf, 24).cast_unsigned()),
                inode: read_u64(&buf, 44),
                allocated: u64::try_from(read_i64(&buf, 52)).unwrap_or(0),
                changed: Stamp::from_parts(read_i64(&buf, 28), read_i64(&buf, 36)),
            },
            data_allocated: u64::try_from(read_i64(&buf, 60)).unwrap_or(0),
            private: u64::try_from(read_i64(&buf, 68)).unwrap_or(0),
            clone: read_u64(&buf, 76),
            flags: read_u64(&buf, 84),
        }))
    }

    /// The range of places that each number owns, so no two numbers' extents
    /// touch.
    const SPAN: u64 = 1 << 32;
    /// Size of the kernel's packed single-file answer buffer.
    const ANSWER_LEN: usize = 4 + 20 + 4 + 8 + 8 + 8 + 8;

    /// One question for the single boundary to the system's calls on
    /// macOS: the attributes of a path or of a directory's entries, or the
    /// place of one run of an open file.
    pub(super) enum Ask<'a> {
        Path(&'a CStr, &'a mut libc::attrlist, &'a mut [u8]),
        Directory(&'a OwnedFd, &'a mut libc::attrlist, &'a mut [u8]),
        Place(&'a OwnedFd, &'a mut libc::log2phys),
    }

    /// A file whose data shares every block with another file.
    pub struct Clones {
        pub device: u64,
        pub inode: u64,
        /// The number that the file shares with its clones.
        pub number: u64,
        /// The allocated bytes of the data alone. A resource fork is no part
        /// of what the number names.
        pub bytes: u64,
    }

    /// Asks macOS for the attributes of one path (`getattrlist`), for those
    /// of an open directory's entries (`getattrlistbulk`), or for the place
    /// of one run of an open file (`fcntl` with `F_LOG2PHYS_EXT`).
    #[expect(
        unsafe_code,
        reason = "no safe interface reads the clone attributes of APFS or the places of a file's data"
    )]
    pub(super) fn ask(ask: Ask<'_>) -> io::Result<i32> {
        // SAFETY: each attribute request holds a valid `attrlist` and a
        // buffer that is writable for its length, with a NUL-terminated
        // path or an open directory descriptor. The place request reads
        // and writes the one `log2phys` that its pointer names, on an open
        // descriptor.
        let status = match ask {
            Ask::Path(path, request, buf) => unsafe {
                libc::getattrlist(
                    path.as_ptr(),
                    (&raw mut *request).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    libc::FSOPT_ATTR_CMN_EXTENDED | libc::FSOPT_NOFOLLOW,
                )
            },
            Ask::Directory(fd, request, buf) => unsafe {
                libc::getattrlistbulk(
                    fd.as_raw_fd(),
                    (&raw mut *request).cast(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                    u64::from(libc::FSOPT_ATTR_CMN_EXTENDED),
                )
            },
            Ask::Place(fd, answer) => unsafe {
                libc::fcntl(fd.as_raw_fd(), libc::F_LOG2PHYS_EXT, &raw mut *answer)
            },
        };
        if status < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(status)
        }
    }

    fn read_u32(bytes: &[u8], offset: usize) -> u32 {
        u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_i32(bytes: &[u8], offset: usize) -> i32 {
        i32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    fn read_u64(bytes: &[u8], offset: usize) -> u64 {
        u64::from_ne_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    fn read_i64(bytes: &[u8], offset: usize) -> i64 {
        i64::from_ne_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    /// The clones of the file at `path`, or none where the file shares less
    /// than every block or the filesystem names no clones.
    pub fn clones(path: &Path) -> io::Result<Option<Clones>> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        let mut request = libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: libc::ATTR_CMN_RETURNED_ATTRS
                | libc::ATTR_CMN_DEVID
                | libc::ATTR_CMN_FILEID,
            volattr: 0,
            dirattr: 0,
            fileattr: libc::ATTR_FILE_DATAALLOCSIZE,
            forkattr: libc::ATTR_CMNEXT_CLONEID | libc::ATTR_CMNEXT_EXT_FLAGS,
        };
        let mut buf = [0_u8; ANSWER_LEN];
        if let Err(err) = ask(Ask::Path(&path, &mut request, &mut buf)) {
            // A filesystem without these attributes names no clone.
            return match err.raw_os_error() {
                Some(libc::EINVAL | libc::ENOTSUP) => Ok(None),
                _ => Err(err),
            };
        }
        let returned_common = read_u32(&buf, 4);
        let returned_file = read_u32(&buf, 16);
        let returned_fork = read_u32(&buf, 20);
        // An attribute that the filesystem leaves out moves those behind it.
        let complete = returned_common == request.commonattr
            && returned_file == request.fileattr
            && returned_fork == request.forkattr;
        let flags = read_u64(&buf, 52);
        if !complete || flags & SHARES_ALL == 0 {
            return Ok(None);
        }
        Ok(Some(Clones {
            device: u64::from(read_i32(&buf, 24).cast_unsigned()),
            inode: read_u64(&buf, 28),
            number: read_u64(&buf, 44),
            bytes: u64::try_from(read_i64(&buf, 36)).unwrap_or(0),
        }))
    }

    /// The extent that stands for `bytes` of the clones `number`, or none
    /// where the two exceed the range of places.
    pub fn extent(number: u64, bytes: u64) -> Option<Extent> {
        (bytes < SPAN).then_some(())?;
        Some((number.checked_mul(SPAN)?, bytes))
    }

    #[cfg(test)]
    mod tests {
        use super::{ANSWER_LEN, extent};

        #[test]
        fn the_answer_holds_the_kernels_layout() {
            assert_eq!(ANSWER_LEN, 4 + 20 + 4 + 8 + 8 + 8 + 8);
        }

        #[test]
        fn two_numbers_own_ranges_apart() {
            let (first, length) = extent(7, (1 << 32) - 1).unwrap();
            assert!(first + length < extent(8, 1).unwrap().0);
            assert_eq!(extent(7, 1 << 32), None);
            assert_eq!(extent(1 << 33, 1), None);
        }
    }
}

/// No other system names a shared extent to a scan.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn shared(_path: &Path, _meta: &Metadata) -> io::Result<Vec<Extent>> {
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::Counted;

    #[test]
    fn counts_each_byte_of_a_device_once_whatever_the_extents_bounds() {
        let mut counted = Counted::default();
        assert_eq!(counted.claim(1, (1000, 300)), 0);
        // The same extent again, and a part of it under other bounds.
        assert_eq!(counted.claim(1, (1000, 300)), 300);
        assert_eq!(counted.claim(1, (1100, 50)), 50);
        // An extent that begins before the range and ends within it.
        assert_eq!(counted.claim(1, (900, 150)), 50);
        // An extent that spans two ranges and the gap between them.
        assert_eq!(counted.claim(1, (2000, 100)), 0);
        assert_eq!(counted.claim(1, (1200, 850)), 150);
        assert_eq!(counted.claim(1, (900, 1200)), 1200);
        // A neighbour shares no byte.
        assert_eq!(counted.claim(1, (2100, 10)), 0);
        // Another filesystem numbers its own bytes.
        assert_eq!(counted.claim(2, (1000, 300)), 0);
    }

    #[test]
    fn uncovered_merge_and_serialization_preserve_intervals() {
        let mut base = Counted::default();
        assert_eq!(base.claim(1, (100, 100)), 0);
        assert_eq!(base.claim(1, (300, 100)), 0);

        assert_eq!(base.uncovered(1, (150, 200)), vec![(200, 100)]);
        assert_eq!(base.uncovered(1, (100, 100)), Vec::<(u64, u64)>::new());
        assert_eq!(base.uncovered(1, (50, 200)), vec![(50, 50), (200, 50)]);
        assert_eq!(base.uncovered(2, (100, 50)), vec![(100, 50)]);

        let mut staged = Counted::default();
        assert_eq!(staged.claim(1, (200, 100)), 0);
        base.merge(staged);
        assert_eq!(base.uncovered(1, (100, 300)), Vec::<(u64, u64)>::new());

        let roundtrip = Counted::from_device_extents(&base.to_device_extents());
        assert_eq!(roundtrip, base);
    }
}
