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
use crate::contribution::{Mapped, Unproven, from_map};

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
/// returned for it, where `allocated` counts every fork. A filesystem that
/// leaves an attribute out states nothing of the file's sharing, which
/// then stays open.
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
    /// The error of each request that the capture alone made and that
    /// failed. The measure keeps its own errors, and these never join them.
    pub(crate) failures: Vec<io::Error>,
    /// The file showed another state than the scan read, so the scan's
    /// observation of it no longer stands.
    pub(crate) moved: bool,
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
/// the opened file shows `state` before and after the requests. The answer
/// holds no allocation where APFS placed no run or the budget stopped. A
/// file that shows another state is `moved`, which is no missing place.
#[cfg(target_os = "macos")]
pub(crate) fn placed(path: &Path, state: State, stopped: &dyn Fn() -> bool) -> Placed {
    use rustix::fs::{Mode, OFlags, SeekFrom, fstat, fstatfs, open, seek};
    use rustix::io::Errno;

    let answer = |allocation, failure: Option<io::Error>, moved| Placed {
        allocation,
        failure,
        moved,
    };
    let failed = |errno: Errno| answer(None, Some(errno.into()), false);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match open(path, flags, Mode::empty()) {
        Ok(file) => file,
        // A path that names the file no longer keeps its error, and the
        // scan's reading of the file no longer stands.
        Err(errno) => return answer(None, Some(errno.into()), names_another(errno)),
    };
    let opened = match fstat(&file) {
        Ok(opened) if opened_state(&opened) == state => opened,
        Ok(_) => return answer(None, None, true),
        Err(errno) => return failed(errno),
    };
    let block = match fstatfs(&file) {
        Ok(filesystem) => u64::from(filesystem.f_bsize),
        Err(errno) => return failed(errno),
    };
    let size = u64::try_from(opened.st_size).unwrap_or(0);
    let mut pieces = Vec::new();
    let mut failure = None;
    // The system answers "no such address" where no data follows.
    let mut next = match seek(&file, SeekFrom::Data(0)) {
        Ok(at) => Some(at),
        Err(Errno::NXIO) => None,
        Err(errno) => return failed(errno),
    };
    'runs: while let Some(mut at) = next.filter(|at| *at < size) {
        let hole = match seek(&file, SeekFrom::Hole(at)) {
            Ok(hole) => hole.min(size),
            Err(Errno::NXIO) => size,
            Err(errno) => {
                failure = Some(errno.into());
                break;
            }
        };
        while at < hole {
            if stopped() {
                return answer(None, None, false);
            }
            match apfs::place(&file, at, hole - at) {
                Ok(Some((place, length))) => {
                    pieces.push((place, length));
                    at += length;
                }
                Ok(None) => break 'runs,
                Err(err) => {
                    failure = Some(err);
                    break 'runs;
                }
            }
        }
        next = match seek(&file, SeekFrom::Data(hole)) {
            Ok(following) if following > at => Some(following),
            Ok(_) | Err(Errno::NXIO) => None,
            Err(errno) => {
                failure = Some(errno.into());
                None
            }
        };
    }
    match fstat(&file) {
        Ok(after) if opened_state(&after) == state => {}
        Ok(_) => return answer(None, failure, true),
        Err(errno) => return failed(errno),
    }
    if pieces.is_empty() {
        return answer(None, failure, false);
    }
    let domain = Domain::Device(state.device);
    let allocation = from_places(domain, state.allocated, block, &pieces);
    answer(allocation, failure, false)
}

/// What the place requests for one file answered.
#[cfg(target_os = "macos")]
pub(crate) struct Placed {
    pub(crate) allocation: Option<Allocation>,
    pub(crate) failure: Option<io::Error>,
    /// The opened file showed another state than the scan read, so the
    /// scan's evidence for it no longer stands.
    pub(crate) moved: bool,
}

#[cfg(target_os = "macos")]
impl Placed {
    /// The allocation that the object's observation states, given what the
    /// attributes stated for the state that the scan read. A file that
    /// moved keeps none of that evidence, and its count is an estimate.
    pub(crate) fn over(self, attributes: &Allocation, state: State) -> Allocation {
        if self.moved {
            return Allocation::estimated(attributes.domain, state.allocated);
        }
        self.allocation.unwrap_or_else(|| attributes.clone())
    }
}

/// What a capturing probe reads of the regular file at `path`, whose
/// metadata the scan read as `meta`. APFS answers for a path and names the
/// state that it describes. Another state than `meta`, or a failed answer,
/// leaves the sharing open. No budget interrupts the one call.
#[cfg(target_os = "macos")]
pub(crate) fn evidence(path: &Path, meta: &Metadata, _stopped: &dyn Fn() -> bool) -> Evidence {
    let state = State::of(meta);
    let domain = Domain::Device(state.device);
    let open = || Allocation::unestablished(domain, state.allocated);
    let (allocation, failure, moved) = match apfs::sharing(path) {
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
            false,
        ),
        // An answer about another state shows that the scan's reading no
        // longer stands, so even its count is an estimate.
        Ok(Some(_)) => (Allocation::estimated(domain, state.allocated), None, true),
        Ok(None) => (open(), None, false),
        // A path that names the file no longer keeps its error too.
        Err(err) if rustix::io::Errno::from_io_error(&err).is_some_and(names_another) => (
            Allocation::estimated(domain, state.allocated),
            Some(err),
            true,
        ),
        Err(err) => (open(), Some(err), false),
    };
    // The measure's own lookup can find another file at the path after the
    // first lookup found the file that the scan read.
    let (shared, replaced) = match clone_extent(path, meta) {
        Ok(Some(shared)) => (Ok(shared), false),
        Ok(None) => (Ok(Vec::new()), true),
        Err(err) => {
            let gone = rustix::io::Errno::from_io_error(&err).is_some_and(names_another);
            (Err(err), gone)
        }
    };
    Evidence {
        shared,
        allocation: if replaced && !moved {
            Allocation::estimated(domain, state.allocated)
        } else {
            allocation
        },
        failures: failure.into_iter().collect(),
        moved: moved || replaced,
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

/// What a capturing probe reads when it maps the regular file at `path`
/// once, and asks `stopped` before each page. The shared extents follow
/// `shared`. The allocation is an estimate wherever the map proves no count
/// for the state that `meta` showed, since `stat` alone proves none.
#[cfg(target_os = "linux")]
pub(crate) fn evidence(path: &Path, meta: &Metadata, stopped: &dyn Fn() -> bool) -> Evidence {
    use rustix::fs::{Mode, OFlags, fstat, open};
    use rustix::io::Errno;

    let state = State::of(meta);
    let counted = state.allocated != 0 && meta.len() >= FLOOR;
    let estimate = |domain, cause| Allocation::estimated(domain, state.allocated).because(cause);
    // A file in another state is a known invalidation. Any other lost
    // reading of the file's state leaves the file unread.
    let lost = |moved: bool| {
        if moved {
            Unproven::Moved
        } else {
            Unproven::Unread
        }
    };
    let device = Domain::Device(state.device);
    // The measure opens and maps a file at or above its floor, so an error
    // of those requests is the measure's own there. Below the floor the
    // capture alone makes them, and their error is the capture's.
    let common = |errno: Errno| -> (io::Result<Vec<Extent>>, Option<io::Error>) {
        if counted {
            (Err(errno.into()), None)
        } else {
            (Ok(Vec::new()), Some(errno.into()))
        }
    };
    // A file that the capture cannot hold to the state that the scan read
    // gives the measure no range to discount, since the range could
    // belong to another file.
    let unvalidated = |failures: Vec<io::Error>, moved: bool| Evidence {
        shared: Ok(Vec::new()),
        allocation: estimate(device, lost(moved)),
        failures,
        moved,
    };
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match open(path, flags, Mode::empty()) {
        Ok(file) => file,
        Err(errno) => {
            let (shared, failure) = common(errno);
            // A path that names the file no longer keeps its error, and
            // the scan's reading of the file no longer stands.
            return Evidence {
                shared,
                allocation: estimate(device, lost(names_another(errno))),
                failures: failure.into_iter().collect(),
                moved: names_another(errno),
            };
        }
    };
    match fstat(&file) {
        Ok(opened) if opened_state(&opened) == state => {}
        Ok(_) => return unvalidated(Vec::new(), true),
        Err(errno) => return unvalidated(vec![errno.into()], false),
    }
    // Each failed request of the capture keeps its own error.
    let mut failures: Vec<io::Error> = Vec::new();
    // A Btrfs that names no identity leaves its places comparable to no
    // other subvolume's, so its map then proves nothing.
    let domain = match map::filesystem(&file) {
        Ok(Some(filesystem)) => Some(Domain::Filesystem(filesystem)),
        Ok(None) => Some(device),
        Err(errno) => {
            failures.push(errno.into());
            None
        }
    };
    let mut mapped = Vec::new();
    let mut request = map::Request::default();
    let mut unmapped = None;
    let mut cut = false;
    loop {
        if stopped() {
            cut = true;
            break;
        }
        if let Err(errno) = map::read(&file, &mut request) {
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
        Some(Errno::OPNOTSUPP | Errno::NOTTY | Errno::INVAL) => Ok(Vec::new()),
        None if counted => Ok(mapped
            .iter()
            .filter(|(_, _, flags)| map::counts(*flags))
            .map(|(physical, length, _)| (*physical, *length))
            .collect()),
        None => Ok(Vec::new()),
        Some(errno) => {
            let (shared, mapping) = common(errno);
            failures.extend(mapping);
            shared
        }
    };
    // The map describes the state that the scan read only where the
    // opened file still shows it.
    let moved = match fstat(&file) {
        Ok(after) if opened_state(&after) == state => None,
        Ok(_) => Some(true),
        Err(errno) => {
            failures.push(errno.into());
            Some(false)
        }
    };
    if let Some(moved) = moved {
        // The ranges that the map did return could belong to another
        // state of the file. An error of the map itself stays the
        // measure's to report.
        return Evidence {
            shared: shared.and(Ok(Vec::new())),
            allocation: estimate(device, lost(moved)),
            failures,
            moved,
        };
    }
    let allocation = match domain {
        Some(domain) if !cut && unmapped.is_none() => {
            let mapped: Vec<Mapped> = mapped
                .iter()
                .map(|(physical, length, flags)| Mapped::from_flags(*physical, *length, *flags))
                .collect();
            from_map(domain, state.allocated, &mapped)
        }
        // A Btrfs without an identity leaves a complete map without its
        // domain. A stopped budget and a failed map leave no complete map.
        None if !cut && unmapped.is_none() => estimate(device, Unproven::Undomained),
        _ => estimate(domain.unwrap_or(device), Unproven::Unmapped),
    };
    Evidence {
        shared,
        allocation,
        failures,
        moved: false,
    }
}

/// The raw flags of each extent of the file at `path`, as the kernel's map
/// states them, for a fixture that checks what the filesystem did to its
/// data without asking the capture.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn raw_flags(path: &Path) -> io::Result<Vec<u32>> {
    use rustix::fs::{Mode, OFlags, open};

    let file = open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
    Ok(map::flags(&file)?)
}

/// The directory that holds the entry at `path`, and the entry's name in
/// it. A bare name lies in the current directory, which a path names as `.`.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn holder_of(path: &Path) -> Option<(&Path, &std::ffi::OsStr)> {
    let name = path.file_name()?;
    let holder = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    Some((holder.unwrap_or(Path::new(".")), name))
}

/// The identity of the Btrfs that holds the entry at `path`, which its
/// directory answers where it still holds the entry in `state` on its own
/// device. The kernel resolves the directory through no link, and the
/// entry across no mount. A refusal on either ground answers none.
#[cfg(target_os = "linux")]
pub(crate) fn holder_identity(path: &Path, state: State) -> Result<Held, rustix::io::Errno> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, fstat, openat2};
    use rustix::io::Errno;

    let Some((holder, name)) = holder_of(path) else {
        return Ok(Held::Unanswered);
    };
    // A link in the path, a mount at the name, and a kernel without the
    // guarded lookup each leave the identity unanswered, and none is an
    // error of the capture.
    let guarded = |opened: Result<_, Errno>| match opened {
        Ok(opened) => Ok(Some(opened)),
        Err(Errno::LOOP | Errno::XDEV | Errno::NOSYS) => Ok(None),
        Err(errno) => Err(errno),
    };
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let opened = openat2(
        CWD,
        holder,
        directory,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    );
    let holder = match opened {
        // No directory stands at the holder's path any more.
        Err(errno @ (Errno::NOENT | Errno::NOTDIR)) => return Ok(Held::Moved(Some(errno))),
        opened => guarded(opened)?,
    };
    let Some(holder) = holder else {
        return Ok(Held::Unanswered);
    };
    // The entry that the held directory names proves that this directory
    // holds the object, whatever its path names by now.
    let entry = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let within = ResolveFlags::NO_XDEV | ResolveFlags::BENEATH;
    let entry = match openat2(&holder, name, entry, Mode::empty(), within) {
        // The directory holds the name no longer.
        Err(errno @ Errno::NOENT) => return Ok(Held::Moved(Some(errno))),
        opened => guarded(opened)?,
    };
    let Some(entry) = entry else {
        return Ok(Held::Unanswered);
    };
    if opened_state(&fstat(&entry)?) != state {
        return Ok(Held::Moved(None));
    }
    if fstat(&holder)?.st_dev != state.device {
        return Ok(Held::Unanswered);
    }
    Ok(map::filesystem(&holder)?.map_or(Held::Unanswered, Held::Domain))
}

/// What an entry's directory answers of the Btrfs that holds the entry.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    /// The identity of the filesystem, which names the entry's domain.
    Domain([u8; 16]),
    /// No guarded lookup reached the entry, or the filesystem names none.
    Unanswered,
    /// The directory holds another entry at the name, or none, so the
    /// scan's reading of the entry no longer stands. A lookup that failed
    /// on the way keeps its error.
    Moved(Option<rustix::io::Errno>),
}

/// Whether the error of an open shows that the path names the file that
/// the scan read no longer: no entry, no directory above it, or a link.
#[cfg(unix)]
fn names_another(errno: rustix::io::Errno) -> bool {
    use rustix::io::Errno;

    matches!(errno, Errno::NOENT | Errno::NOTDIR | Errno::LOOP)
}

/// The allocation of an entry that is no regular file, with the error of a
/// failed request. No request states whether another object holds such an
/// entry's blocks, so their sharing stays open in its domain. On a Btrfs
/// a directory answers that domain, for itself or for an entry that it holds.
#[cfg(target_os = "linux")]
pub(crate) fn entry_allocation(path: &Path, meta: &Metadata, directory: bool) -> Evidence {
    use rustix::fs::{Mode, OFlags, fstat, open};
    use rustix::io::Errno;

    let state = State::of(meta);
    let device = Domain::Device(state.device);
    let answer = |allocation, failure: Option<Errno>, moved| Evidence {
        shared: Ok(Vec::new()),
        allocation,
        failures: failure.map(io::Error::from).into_iter().collect(),
        moved,
    };
    let estimate = |cause, failure, moved| {
        let allocation = Allocation::estimated(device, state.allocated).because(cause);
        answer(allocation, failure, moved)
    };
    let lost = |moved: bool| {
        if moved {
            Unproven::Moved
        } else {
            Unproven::Unread
        }
    };
    let flags = if directory {
        OFlags::RDONLY | OFlags::DIRECTORY
    } else {
        OFlags::PATH
    };
    let file = match open(
        path,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(file) => file,
        // A path that names the entry no longer keeps its error, and the
        // scan's reading of the entry no longer stands.
        Err(errno) => {
            let moved = names_another(errno);
            return estimate(lost(moved), Some(errno), moved);
        }
    };
    match fstat(&file) {
        Ok(opened) if opened_state(&opened) == state => {}
        // The entry shows another state than the scan read.
        Ok(_) => return estimate(Unproven::Moved, None, true),
        Err(errno) => return estimate(Unproven::Unread, Some(errno), false),
    }
    let domain = if directory {
        map::filesystem(&file)
    } else {
        match map::is_btrfs(&file) {
            Ok(false) => Ok(None),
            Ok(true) => match holder_identity(path, state) {
                Ok(Held::Domain(filesystem)) => Ok(Some(filesystem)),
                Ok(Held::Unanswered) => return estimate(Unproven::Undomained, None, false),
                Ok(Held::Moved(failure)) => return estimate(Unproven::Moved, failure, true),
                Err(errno) => Err(errno),
            },
            Err(errno) => Err(errno),
        }
    };
    let open = |domain| Allocation::unestablished(domain, state.allocated);
    match domain {
        Ok(Some(filesystem)) => answer(open(Domain::Filesystem(filesystem)), None, false),
        Ok(None) => answer(open(device), None, false),
        Err(errno) => estimate(Unproven::Undomained, Some(errno), false),
    }
}

/// The allocation of an entry that is no regular file, as `stat` counts
/// its blocks. No request states whether another object holds them, so
/// their sharing stays open on the entry's device, which names the domain
/// on a system whose filesystems span no second device.
#[cfg(not(target_os = "linux"))]
pub(crate) fn entry_allocation(_path: &Path, meta: &Metadata, _directory: bool) -> Evidence {
    let state = State::of(meta);
    Evidence {
        shared: Ok(Vec::new()),
        allocation: Allocation::unestablished(Domain::Device(state.device), state.allocated),
        failures: Vec::new(),
        moved: false,
    }
}

/// No other system states a file's sharing, so its count stays an estimate.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn evidence(path: &Path, meta: &Metadata, _stopped: &dyn Fn() -> bool) -> Evidence {
    let state = State::of(meta);
    Evidence {
        shared: shared(path, meta),
        allocation: Allocation::estimated(Domain::Device(state.device), state.allocated),
        failures: Vec::new(),
        moved: false,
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

    /// One question for the single boundary to the kernel's requests on
    /// Linux. Each variant holds the one structure that its request reads
    /// and writes, so no caller pairs a request with another layout.
    enum Ask<'a> {
        Map(&'a mut Request),
        Identity(&'a mut Identity),
    }

    /// Sends `file` the request of `ask`.
    #[expect(
        unsafe_code,
        reason = "rustix offers the kernel's extent map and a Btrfs's identity through its unsafe ioctl alone"
    )]
    fn ask(file: &OwnedFd, ask: Ask<'_>) -> Result<(), Errno> {
        // SAFETY: each opcode's size field states the bytes of the structure
        // beside it, which holds the kernel's layout. FIEMAP writes at most
        // `room` extents behind its header, which `Request` holds.
        match ask {
            Ask::Map(request) => unsafe { ioctl(file, Updater::<OPCODE, Request>::new(request)) },
            Ask::Identity(answer) => unsafe {
                ioctl(file, Updater::<IDENTITY, Identity>::new(answer))
            },
        }
    }

    /// The number by which a Btrfs names its kind, which the kernel's
    /// headers name `BTRFS_SUPER_MAGIC`.
    const BTRFS: i128 = 0x9123_683E;

    /// Whether a Btrfs holds `file`. The kernel states a filesystem's kind
    /// in a field whose width and sign differ between processors, so the
    /// comparison reads its low 32 bits as they stand.
    pub fn is_btrfs(file: &OwnedFd) -> Result<bool, Errno> {
        let kind = i128::from(rustix::fs::fstatfs(file)?.f_type);
        Ok(kind & 0xFFFF_FFFF == BTRFS)
    }

    /// The identity of the Btrfs that holds `file`, which every subvolume
    /// of it shares. A filesystem of another kind answers none, and its
    /// device then names its domain. An error states that the kind stayed
    /// unknown, or that a Btrfs did not answer its identity.
    pub fn filesystem(file: &OwnedFd) -> Result<Option<[u8; 16]>, Errno> {
        if !is_btrfs(file)? {
            return Ok(None);
        }
        let mut answer = Identity {
            max_id: 0,
            devices: 0,
            filesystem: [0; 16],
            rest: [0; 992],
        };
        ask(file, Ask::Identity(&mut answer))?;
        Ok(Some(answer.filesystem))
    }

    /// The flags of each extent of `file`, in the file's order, for a
    /// fixture that checks what the filesystem did to its data.
    #[cfg(test)]
    pub fn flags(file: &OwnedFd) -> Result<Vec<u32>, Errno> {
        let mut flags = Vec::new();
        let mut request = Request::default();
        loop {
            read(file, &mut request)?;
            let Some(last) = request.mapped().last().copied() else {
                return Ok(flags);
            };
            flags.extend(request.mapped().iter().map(|extent| extent.flags));
            if last.flags & LAST != 0 {
                return Ok(flags);
            }
            request.start = last.logical.saturating_add(last.length);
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
        ask(file, Ask::Map(request))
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
    Ok(clone_extent(path, meta)?.unwrap_or_default())
}

/// Whether APFS states every attribute of the sharing of the file at
/// `path`, so a fixture knows what the capture can prove of it.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn states_sharing(path: &Path) -> io::Result<bool> {
    Ok(apfs::sharing(path)?.is_some())
}

/// The questions that this process asked macOS so far: by path, by
/// directory, and for a place.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn asked() -> [u64; 3] {
    let read =
        |count: &std::sync::atomic::AtomicU64| count.load(std::sync::atomic::Ordering::Relaxed);
    apfs::ASKED.each_ref().map(read)
}

/// The extent of `shared`, or none where another entry took the path
/// since the scan read `meta`.
#[cfg(target_os = "macos")]
fn clone_extent(path: &Path, meta: &Metadata) -> io::Result<Option<Vec<Extent>>> {
    use std::os::unix::fs::MetadataExt;

    if meta.blocks() == 0 || meta.len() < FLOOR {
        return Ok(Some(Vec::new()));
    }
    let Some(clones) = apfs::clones(path)? else {
        return Ok(Some(Vec::new()));
    };
    // The identity comes first: a file that shares nothing can have taken
    // the path as well as a clone.
    if (clones.device, clones.inode) != (meta.dev(), meta.ino()) {
        return Ok(None);
    }
    if !clones.whole {
        return Ok(Some(Vec::new()));
    }
    let bytes = clones.bytes.min(meta.blocks() * 512);
    Ok(Some(
        apfs::extent(clones.number, bytes).into_iter().collect(),
    ))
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
        /// The bytes that this file alone holds, which its removal frees.
        pub private: u64,
        /// The number that the file shares with its whole clones.
        pub clone: u64,
        pub flags: u64,
    }

    /// The device's first place for the run of `file` at byte `at`, and the
    /// bytes that lie there in one piece, at most `length`. The request is
    /// `F_LOG2PHYS_EXT`. A hole answers none, as does a file whose
    /// filesystem states no places, and any other refusal is an error.
    pub fn place(file: &OwnedFd, at: u64, length: u64) -> io::Result<Option<(u64, u64)>> {
        let (Ok(contiguous), Ok(offset)) = (i64::try_from(length), i64::try_from(at)) else {
            return Ok(None);
        };
        let mut answer = libc::log2phys {
            l2p_flags: 0,
            l2p_contigbytes: contiguous,
            l2p_devoffset: offset,
        };
        if let Err(err) = ask(Ask::Place(file, &mut answer)) {
            return match err.raw_os_error() {
                Some(libc::ENOTSUP | libc::EINVAL | libc::ERANGE | libc::ENXIO) => Ok(None),
                _ => Err(err),
            };
        }
        // A hole answers the place -1, and no piece.
        let piece = u64::try_from(answer.l2p_contigbytes)
            .unwrap_or(0)
            .min(length);
        Ok(u64::try_from(answer.l2p_devoffset)
            .ok()
            .filter(|_| piece > 0)
            .map(|place| (place, piece)))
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

    /// One question for the single boundary to macOS: a path's attributes,
    /// a directory's entries with theirs, or the place of an open file's run.
    pub(super) enum Ask<'a> {
        Path(&'a CStr, &'a mut libc::attrlist, &'a mut [u8]),
        Directory(&'a OwnedFd, &'a mut libc::attrlist, &'a mut [u8]),
        Place(&'a OwnedFd, &'a mut libc::log2phys),
    }

    /// The questions that this process asked macOS so far, for a
    /// measurement: by path, by directory, and for a place.
    #[cfg(test)]
    pub(super) static ASKED: [std::sync::atomic::AtomicU64; 3] =
        [const { std::sync::atomic::AtomicU64::new(0) }; 3];

    /// What APFS states of a file's clones, with the file's identity.
    pub struct Clones {
        pub device: u64,
        pub inode: u64,
        /// The file's data shares every block with another file.
        pub whole: bool,
        /// The number that the file shares with its clones.
        pub number: u64,
        /// The allocated bytes of the data alone. A resource fork is no part
        /// of what the number names.
        pub bytes: u64,
    }

    /// Asks macOS through `getattrlist`, `getattrlistbulk`, or `fcntl` with
    /// `F_LOG2PHYS_EXT`, as the question requires.
    #[expect(
        unsafe_code,
        reason = "no safe interface reads the clone attributes of APFS or the places of a file's data"
    )]
    pub(super) fn ask(ask: Ask<'_>) -> io::Result<i32> {
        #[cfg(test)]
        {
            let kind = match ask {
                Ask::Path(..) => 0,
                Ask::Directory(..) => 1,
                Ask::Place(..) => 2,
            };
            ASKED[kind].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        // SAFETY: each attribute request holds a valid `attrlist`, a buffer
        // writable for its length, and a NUL-terminated path or an open
        // directory. The place request reads and writes the one `log2phys`
        // that its pointer names, on an open descriptor.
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

    /// The clones of the file at `path` with its identity, or none where
    /// the filesystem names no clones.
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
        // The identity leads the answer, so it stands on the common
        // attributes alone: a directory states no data allocation.
        if returned_common != request.commonattr {
            return Ok(None);
        }
        let stated = returned_file == request.fileattr && returned_fork == request.forkattr;
        let whole = stated && read_u64(&buf, 52) & SHARES_ALL != 0;
        Ok(Some(Clones {
            device: u64::from(read_i32(&buf, 24).cast_unsigned()),
            inode: read_u64(&buf, 28),
            whole,
            number: if whole { read_u64(&buf, 44) } else { 0 },
            bytes: if whole {
                u64::try_from(read_i64(&buf, 36)).unwrap_or(0)
            } else {
                0
            },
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
    use std::ffi::OsStr;
    use std::path::Path;

    use super::{Counted, holder_of};

    #[test]
    fn a_bare_name_lies_in_the_current_directory() {
        let dot = Path::new(".");
        assert_eq!(
            holder_of(Path::new("link")),
            Some((dot, OsStr::new("link")))
        );
        assert_eq!(
            holder_of(Path::new("./link")),
            Some((dot, OsStr::new("link")))
        );
        assert_eq!(
            holder_of(Path::new("/tree/part/link")),
            Some((Path::new("/tree/part"), OsStr::new("link")))
        );
        assert_eq!(holder_of(Path::new("/")), None);
    }

    /// The measure's lookup compares the identity of whatever entry holds
    /// the path, with or without the attributes of a file's clones.
    #[cfg(target_os = "macos")]
    #[test]
    fn another_entry_at_a_files_path_answers_no_extent() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("entry");
        std::fs::write(&path, vec![7_u8; 64 * 1024]).unwrap();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        let read = super::clone_extent(&path, &meta).unwrap();
        assert_eq!(read, Some(Vec::new()), "the file itself shares nothing");

        // The first file keeps its number under another name.
        std::fs::rename(&path, dir.path().join("aside")).unwrap();
        std::fs::write(&path, vec![9_u8; 64 * 1024]).unwrap();
        assert_eq!(super::clone_extent(&path, &meta).unwrap(), None);

        // A directory states no data allocation, and its identity answers.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert_eq!(super::clone_extent(&path, &meta).unwrap(), None);
    }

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
