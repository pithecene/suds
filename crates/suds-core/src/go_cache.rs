//! Eviction from Go's build cache.
//!
//! Go offers no trim to a size, and its own trim removes what stood unused
//! for five days. Suds evicts the entries that Go used least recently until
//! the cache meets its budget (docs/decisions/0007-go-cache-eviction.md).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::ffi::{CStr, CString};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat};
use serde::{Deserialize, Serialize};

use crate::organize::native::NativePath;
use crate::timestamp;

/// Go records a use in an entry's modification time at most once an hour,
/// so an entry may have served a build an hour after that time.
pub const USE_PRECISION_SECONDS: u64 = 3600;

/// The eviction that brings a Go build cache to its budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Eviction {
    pub directory: NativePath,
    /// The device and the inode of the planned directory.
    pub device: u64,
    pub inode: u64,
    pub budget_bytes: u64,
    /// The time from which a use keeps an entry, in seconds since the Unix
    /// epoch.
    pub used_since: i64,
}

/// One entry of the cache that Suds may evict. Entries order by their last use, then by name, and the name tells
/// apart any two entries of one cache, so two candidates are equal where that order finds them equal.
struct Candidate {
    used: (i64, i64),
    subdirectory: u8,
    name: CString,
    device: i128,
    inode: u64,
    bytes: u64,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.used, &self.name).cmp(&(other.used, &other.name))
    }
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Eq for Candidate {}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Eviction {
    /// The eviction of a directory as it stands, or the reason that Suds
    /// cannot read it.
    pub fn of(directory: &Path, budget_bytes: u64, used_since: i64) -> Result<Self, String> {
        let meta = std::fs::symlink_metadata(directory)
            .map_err(|err| format!("could not read {}: {err}", directory.display()))?;
        if !meta.is_dir() {
            return Err(format!("{} is no directory", directory.display()));
        }
        Ok(Eviction {
            directory: NativePath::new(directory.to_path_buf()),
            device: meta.dev(),
            inode: meta.ino(),
            budget_bytes,
            used_since,
        })
    }

    /// The eviction in words, for display and for the journal.
    pub fn display(&self) -> String {
        format!(
            "evict from {} the entries that Go used least recently before {}, until {} bytes remain",
            self.directory.display(),
            timestamp::format_utc(self.used_since),
            self.budget_bytes
        )
    }

    /// Evicts entries until the cache meets its budget or holds no entry
    /// that stood unused. A failure to remove one entry leaves the others to
    /// proceed, and the result names the first.
    pub fn run(&self) -> Result<(), String> {
        self.run_checked().map_err(|failure| match failure {
            EvictionFailure::Refused(reason)
            | EvictionFailure::Failed(reason)
            | EvictionFailure::Stopped(reason) => reason,
        })
    }

    /// [`Eviction::run`], which states whether the checks before any removal refused the cache or a removal failed.
    /// The eviction removes from the directory that its checks opened.
    pub fn run_checked(&self) -> Result<(), EvictionFailure> {
        self.run_gated(&mut || Ok(()))
    }

    /// [`Eviction::run_checked`], which calls `before_first_removal` once, immediately before its first removal. A
    /// failure of that call refuses the eviction, and the eviction then removes nothing.
    pub fn run_gated(
        &self,
        before_first_removal: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), EvictionFailure> {
        self.run_bounded(&|| false, before_first_removal)
    }

    /// [`Eviction::run_gated`], which asks `stopped` before it reads each entry and before each removal, so the run's
    /// budget and its cancellation bound the eviction as they bound the scan. A stop before the first removal leaves
    /// the cache as the plan measured it. A stop after a removal leaves its size unknown, so it fails the eviction.
    pub fn run_bounded(
        &self,
        stopped: &dyn Fn() -> bool,
        before_first_removal: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), EvictionFailure> {
        let root = self.checked_root().map_err(EvictionFailure::Refused)?;
        let mut gate = Gate {
            before_first_removal,
            passed: false,
        };
        self.evict_from(&root, &mut gate, stopped)
    }

    /// Opens the planned cache and checks that it is still the directory, the layout, and the place that the plan
    /// named.
    fn checked_root(&self) -> Result<OwnedFd, String> {
        let path = self.directory.as_path();
        let root = open_directory(rustix::fs::CWD, path)
            .map_err(|err| format!("could not open {}: {err}", path.display()))?;
        // A link in place of a parent would lead to a directory that the plan
        // did not name.
        let meta = std::fs::File::from(root.try_clone().map_err(|err| err.to_string())?)
            .metadata()
            .map_err(|err| err.to_string())?;
        if (meta.dev(), meta.ino()) != (self.device, self.inode) {
            return Err(format!(
                "{} is not the directory that the plan named",
                path.display()
            ));
        }
        // The plan proved the layout, and the directory may have changed since.
        if !has_layout(&root) {
            return Err(format!(
                "{} no longer has the layout of Go's build cache",
                path.display()
            ));
        }
        // A repository may have appeared around the cache since the plan.
        if inside_checkout(path)? {
            return Err(format!("{} lies inside a checkout", path.display()));
        }
        // The check read the path, so the path must lead to the opened cache.
        let now = Eviction::of(path, 0, 0)?;
        if (now.device, now.inode) != (self.device, self.inode) {
            return Err(format!("{} changed during the run", path.display()));
        }
        Ok(root)
    }

    /// Evicts from the checked cache `root` until it meets its budget.
    fn evict_from(
        &self,
        root: &OwnedFd,
        gate: &mut Gate<'_>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), EvictionFailure> {
        let root = root
            .try_clone()
            .map_err(|err| EvictionFailure::Failed(err.to_string()))?;
        // A heap yields the least recently used entry first. Each entry joins it as the read finds it and leaves it
        // when its removal comes, so the ordering takes place between two checks of the run's budget.
        let mut candidates: BinaryHeap<Reverse<Candidate>> = BinaryHeap::new();
        let mut total = 0u64;
        for subdirectory in 0..=u8::MAX {
            if let Some(directory) =
                open_subdirectory(&root, subdirectory).map_err(EvictionFailure::Failed)?
            {
                match self
                    .collect(&directory, subdirectory, &mut candidates, stopped)
                    .map_err(EvictionFailure::Failed)?
                {
                    Some(bytes) => total += bytes,
                    None => return Err(stopped_before_removal()),
                }
            }
        }
        // A stop during the last read leaves no removal loop to notice it where the cache already fits its budget.
        if stopped() {
            return Err(stopped_before_removal());
        }
        let mut excess = total.saturating_sub(self.budget_bytes);
        let mut failures = 0u64;
        let mut first_failure = None;
        let mut gone = 0u64;
        while excess > 0 {
            if stopped() {
                return Err(stopped_after(gone, failures, first_failure));
            }
            let Some(Reverse(candidate)) = candidates.pop() else {
                break;
            };
            match evict(&root, &candidate, gate, stopped) {
                Err(Stay::Stopped) => return Err(stopped_after(gone, failures, first_failure)),
                Ok(Outcome::Gone) => {
                    gone += 1;
                    excess = excess.saturating_sub(candidate.bytes);
                }
                Ok(Outcome::Kept) => {}
                // A gate that fails while the run's budget stops may have failed on the stop. The eviction then reads as
                // stopped, like an eviction whose budget stops during a passing gate, and the result keeps the gate's
                // reason, which may name an unreadable path.
                Err(Stay::Gate(reason)) if stopped() => {
                    return Err(match stopped_after(gone, failures, first_failure) {
                        EvictionFailure::Stopped(stop) => EvictionFailure::Stopped(format!(
                            "{stop}, and the gate failed: {reason}"
                        )),
                        other => other,
                    });
                }
                // The call precedes the first removal, so the eviction removed nothing. An earlier failure to read an
                // entry stays in the result.
                Err(Stay::Gate(reason)) => {
                    return Err(EvictionFailure::Refused(match first_failure {
                        None => reason,
                        Some(first) => format!(
                            "{reason}, and {failures} entries stayed before it, the first: {first}"
                        ),
                    }));
                }
                Err(Stay::Removal(reason)) => {
                    failures += 1;
                    first_failure.get_or_insert(reason);
                }
            }
        }
        match first_failure {
            None => Ok(()),
            Some(reason) => Err(EvictionFailure::Failed(format!(
                "{failures} entries stayed, and the first: {reason}"
            ))),
        }
    }

    /// Adds each entry of `directory` that stood unused since the cutoff, and
    /// returns the allocated bytes of every entry that Suds may ever evict, or
    /// none where `stopped` ended the read.
    // The type of a stat field differs between systems, so a conversion that one system needs is useless on another.
    #[allow(clippy::unnecessary_fallible_conversions, clippy::useless_conversion)]
    fn collect(
        &self,
        directory: &OwnedFd,
        subdirectory: u8,
        candidates: &mut BinaryHeap<Reverse<Candidate>>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<u64>, String> {
        let failed = |err: rustix::io::Errno| {
            format!("could not read the directory {subdirectory:02x} of the cache: {err}")
        };
        let mut total = 0u64;
        let mut entries = Dir::read_from(directory).map_err(failed)?;
        loop {
            // The check precedes each read of the directory, so a stop admits no further read, and a read that the
            // check admitted keeps its error.
            if stopped() {
                return Ok(None);
            }
            let Some(entry) = entries.next() else {
                break;
            };
            let entry = entry.map_err(failed)?;
            let name = entry.file_name();
            if !is_entry_name(name, subdirectory) {
                continue;
            }
            // Go may remove an entry during the read.
            let Found::Entry(stat) = entry_stat(directory, name)? else {
                continue;
            };
            // A directory of another filesystem, mounted here, is no part of
            // the cache.
            if u64::try_from(stat.st_dev).ok() != Some(self.device) {
                continue;
            }
            let bytes = u64::try_from(stat.st_blocks).unwrap_or(0) * 512;
            total += bytes;
            if used(&stat).0 < self.used_since {
                candidates.push(Reverse(Candidate {
                    used: used(&stat),
                    subdirectory,
                    name: name.to_owned(),
                    device: i128::from(stat.st_dev),
                    inode: stat.st_ino,
                    bytes,
                }));
            }
        }
        Ok(Some(total))
    }
}

/// The failure of an eviction that the run's budget stopped before its first removal, so the cache stands as the plan
/// measured it.
fn stopped_before_removal() -> EvictionFailure {
    stopped_after(0, 0, None)
}

/// The failure of an eviction that the run's budget stopped once `gone` entries went and `failures` stayed, the first
/// for the reason `first_failure`. With no entry gone, the cache stands as the plan measured it, so the eviction reads
/// as stopped. Otherwise its size is unknown, so the eviction fails.
fn stopped_after(gone: u64, failures: u64, first_failure: Option<String>) -> EvictionFailure {
    let stayed = match first_failure {
        Some(first) => format!(", and {failures} entries stayed, the first: {first}"),
        None => String::new(),
    };
    if gone == 0 {
        return EvictionFailure::Stopped(format!(
            "the run's budget stopped the eviction before any entry went{stayed}"
        ));
    }
    EvictionFailure::Failed(format!(
        "the run's budget stopped the eviction after {gone} entries went{stayed}"
    ))
}

/// Whether a checkout contains `directory`, wherever its path leads. A client
/// may hold that checkout, and the scan may not have reached it.
pub fn inside_checkout(directory: &Path) -> Result<bool, String> {
    let failed =
        |path: &Path, err: std::io::Error| format!("could not read {}: {err}", path.display());
    let real = std::fs::canonicalize(directory).map_err(|err| failed(directory, err))?;
    for ancestor in real.ancestors() {
        let repository = ancestor.join(".git");
        match std::fs::symlink_metadata(&repository) {
            Ok(_) => return Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(failed(&repository, err)),
        }
    }
    Ok(false)
}

/// What became of one entry.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Suds removed the entry, or Go's own trim did.
    Gone,
    /// Something used or replaced the entry since Suds read it.
    Kept,
}

/// The call that must succeed once, immediately before the first removal of an eviction.
struct Gate<'a> {
    before_first_removal: &'a mut dyn FnMut() -> Result<(), String>,
    passed: bool,
}

/// Why an entry stayed in the cache.
#[derive(Debug, PartialEq, Eq)]
enum Stay {
    /// The call before the first removal failed, so the eviction removes nothing.
    Gate(String),
    /// Suds could not read or remove the entry.
    Removal(String),
    /// The run's budget stopped the eviction after the entry's checks and before its removal.
    Stopped,
}

/// Removes one entry, unless something used or replaced it since Suds read it.
fn evict(
    root: &OwnedFd,
    candidate: &Candidate,
    gate: &mut Gate<'_>,
    stopped: &dyn Fn() -> bool,
) -> Result<Outcome, Stay> {
    let Some(directory) = open_subdirectory(root, candidate.subdirectory).map_err(Stay::Removal)?
    else {
        return Ok(Outcome::Kept);
    };
    let stat = match entry_stat(&directory, &candidate.name).map_err(Stay::Removal)? {
        Found::Entry(stat) => stat,
        Found::Absent => return Ok(Outcome::Gone),
        Found::Other => return Ok(Outcome::Kept),
    };
    if !unchanged(&stat, candidate) {
        return Ok(Outcome::Kept);
    }
    if !gate.passed {
        (gate.before_first_removal)().map_err(Stay::Gate)?;
        gate.passed = true;
        // A build may have used the entry during the call, so the entry must still be the one that the read found.
        match entry_stat(&directory, &candidate.name).map_err(Stay::Removal)? {
            Found::Entry(stat) if unchanged(&stat, candidate) => {}
            Found::Absent => return Ok(Outcome::Gone),
            Found::Entry(_) | Found::Other => return Ok(Outcome::Kept),
        }
    }
    // The call before the first removal may take long enough for the run's budget to stop, so the check comes last.
    if stopped() {
        return Err(Stay::Stopped);
    }
    match rustix::fs::unlinkat(&directory, &candidate.name, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(Outcome::Gone),
        Err(err) => Err(Stay::Removal(format!(
            "could not remove {}: {err}",
            candidate.name.to_string_lossy()
        ))),
    }
}

/// Whether `stat` describes the entry that the read found, unused since.
fn unchanged(stat: &Stat, candidate: &Candidate) -> bool {
    used(stat) == candidate.used
        && stat.st_ino == candidate.inode
        && i128::from(stat.st_dev) == candidate.device
}

/// The time at which Go last recorded a use.
fn used(stat: &Stat) -> (i64, i64) {
    #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
    (stat.st_mtime as i64, stat.st_mtime_nsec as i64)
}

/// What Suds found at the name of an entry.
enum Found {
    /// Nothing stands at the name, since Go removed the entry, or Suds did.
    Absent,
    /// Something that Suds may not evict stands at the name.
    Other,
    /// A regular file that this user owns, with one link.
    Entry(Stat),
}

/// The status of a regular file that this user owns. An entry of another
/// kind, such as the directory of a cached executable, stays. So does a file
/// with a second link, whose removal frees nothing.
fn entry_stat(directory: &OwnedFd, name: &CStr) -> Result<Found, String> {
    let stat = match rustix::fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(rustix::io::Errno::NOENT) => return Ok(Found::Absent),
        Err(err) => {
            return Err(format!("could not read {}: {err}", name.to_string_lossy()));
        }
    };
    let regular = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile;
    let own = stat.st_uid == rustix::process::geteuid().as_raw();
    Ok(if regular && own && stat.st_nlink == 1 {
        Found::Entry(stat)
    } else {
        Found::Other
    })
}

/// Whether `name` is the name that Go gives an entry of this directory: the
/// 64 hexadecimal digits of its hash, then `-a` or `-d`.
fn is_entry_name(name: &CStr, subdirectory: u8) -> bool {
    let name = name.to_bytes();
    name.len() == 66
        && name[..64]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        && name.starts_with(format!("{subdirectory:02x}").as_bytes())
        && (name.ends_with(b"-a") || name.ends_with(b"-d"))
}

fn has_layout(root: &OwnedFd) -> bool {
    let kind = |name: &str| {
        rustix::fs::statat(root, name, AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .map(|stat| FileType::from_raw_mode(stat.st_mode))
    };
    kind("README") == Some(FileType::RegularFile)
        && kind("trim.txt") == Some(FileType::RegularFile)
        && kind("00") == Some(FileType::Directory)
        && kind("ff") == Some(FileType::Directory)
}

/// One of the cache's 256 directories, or none where Go made none or a link
/// stands in its place.
fn open_subdirectory(root: &OwnedFd, subdirectory: u8) -> Result<Option<OwnedFd>, String> {
    use rustix::io::Errno;
    match open_directory(root, Path::new(&format!("{subdirectory:02x}"))) {
        Ok(directory) => Ok(Some(directory)),
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => Ok(None),
        Err(err) => Err(format!(
            "could not open the directory {subdirectory:02x} of the cache: {err}"
        )),
    }
}

fn open_directory(at: impl std::os::fd::AsFd, path: &Path) -> rustix::io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(at, path, flags, Mode::empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    /// A gate whose call already succeeded, so no removal waits on a call.
    fn passed_gate() -> Gate<'static> {
        Gate {
            before_first_removal: Box::leak(Box::new(|| Ok(()))),
            passed: true,
        }
    }

    /// The one entry of a cache as a run collects it, and the entry's path.
    fn collected(root: &Path) -> (OwnedFd, Candidate, PathBuf) {
        let directory = root.join("0c");
        fs::create_dir(&directory).unwrap();
        let path = directory.join(format!("0c{}-d", "a".repeat(62)));
        fs::write(&path, "entry").unwrap();
        let used = SystemTime::now() - Duration::from_secs(500 * 3600);
        fs::File::open(&path).unwrap().set_modified(used).unwrap();
        let eviction = Eviction::of(root, 0, i64::MAX).unwrap();
        let root = open_directory(rustix::fs::CWD, root).unwrap();
        let mut candidates = BinaryHeap::new();
        let subdirectory = open_subdirectory(&root, 0x0c).unwrap().unwrap();
        eviction
            .collect(&subdirectory, 0x0c, &mut candidates, &|| false)
            .unwrap();
        (root, candidates.pop().unwrap().0, path)
    }

    #[test]
    fn evicts_an_entry_that_nothing_touched_since_the_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let (root, candidate, path) = collected(dir.path());
        assert_eq!(
            evict(&root, &candidate, &mut passed_gate(), &|| false),
            Ok(Outcome::Gone)
        );
        assert!(!path.exists());
        // Go may remove the entry first, which frees its space as well.
        assert_eq!(
            evict(&root, &candidate, &mut passed_gate(), &|| false),
            Ok(Outcome::Gone)
        );
    }

    #[test]
    fn states_a_failure_to_read_an_entry() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        // The superuser reads every directory.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let (root, candidate, path) = collected(dir.path());
        let parent = path.parent().unwrap();
        // A directory that a process may list and not search names entries
        // whose status the process cannot read.
        fs::set_permissions(parent, fs::Permissions::from_mode(0o400)).unwrap();
        let outcome = evict(&root, &candidate, &mut passed_gate(), &|| false);
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(path.exists());
    }

    #[test]
    fn collects_no_entry_of_another_device() {
        let dir = tempfile::TempDir::new().unwrap();
        let (root, _, path) = collected(dir.path());
        let eviction = Eviction {
            device: u64::MAX,
            ..Eviction::of(dir.path(), 0, i64::MAX).unwrap()
        };
        let mut candidates = BinaryHeap::new();
        let subdirectory = open_subdirectory(&root, 0x0c).unwrap().unwrap();
        let total = eviction.collect(&subdirectory, 0x0c, &mut candidates, &|| false);
        assert_eq!(total, Ok(Some(0)));
        assert!(candidates.is_empty() && path.exists());
    }

    #[test]
    fn keeps_an_entry_that_a_build_used_or_replaced_since_the_read() {
        let dir = tempfile::TempDir::new().unwrap();
        let (root, candidate, path) = collected(dir.path());
        let file = fs::File::open(&path).unwrap();
        let read = file.metadata().unwrap().modified().unwrap();
        file.set_modified(SystemTime::now()).unwrap();
        assert_eq!(
            evict(&root, &candidate, &mut passed_gate(), &|| false),
            Ok(Outcome::Kept)
        );

        // A new file of the same name and time is another entry.
        let staged = path.with_file_name("staged");
        fs::write(&staged, "another").unwrap();
        fs::File::open(&staged).unwrap().set_modified(read).unwrap();
        fs::rename(&staged, &path).unwrap();
        assert_eq!(
            evict(&root, &candidate, &mut passed_gate(), &|| false),
            Ok(Outcome::Kept)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "another");
    }

    /// A stop that arrives once the read ends reads as stopped, also where the cache already fits its budget and no
    /// removal would ask again. The checks of the read alone come first, so the stop arrives at the check after them.
    #[test]
    fn a_stop_after_the_read_of_a_cache_within_its_budget_reads_as_stopped() {
        let dir = tempfile::TempDir::new().unwrap();
        let (root, _, path) = collected(dir.path());
        let eviction = Eviction::of(dir.path(), u64::MAX, i64::MAX).unwrap();
        let reads = std::cell::Cell::new(0u32);
        let mut candidates = BinaryHeap::new();
        for subdirectory in 0..=u8::MAX {
            if let Some(directory) = open_subdirectory(&root, subdirectory).unwrap() {
                let read = eviction.collect(&directory, subdirectory, &mut candidates, &|| {
                    reads.set(reads.get() + 1);
                    false
                });
                assert_eq!(read.map(|total| total.is_some()), Ok(true));
            }
        }
        let checks = std::cell::Cell::new(0u32);
        let outcome = eviction.evict_from(&root, &mut passed_gate(), &|| {
            checks.set(checks.get() + 1);
            checks.get() > reads.get()
        });
        assert!(
            matches!(outcome, Err(EvictionFailure::Stopped(_))),
            "{outcome:?}"
        );
        assert!(path.exists());
    }
}

/// Why an eviction did not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvictionFailure {
    /// A check before any removal found the cache other than the plan named it, or the call before the first
    /// removal failed.
    Refused(String),
    /// A removal failed after the checks passed, or the run's budget stopped the eviction after a removal.
    Failed(String),
    /// The run's budget stopped the eviction before its first removal.
    Stopped(String),
}
