//! The working directories of the machine's processes, and the processes that hold a store's entries.
//!
//! A process that works in a checkout may read or write its build state, so
//! Suds removes nothing beneath such a checkout.

use std::path::{Path, PathBuf};

use crate::helper::HelperRunner;

/// The working directory of each process that the observation could read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Liveness {
    directories: Vec<PathBuf>,
    /// Each process of this user whose working directory the system would
    /// not show. Such a process can still write in this user's checkouts.
    unreadable: Vec<String>,
}

impl Liveness {
    /// A fixed set of working directories.
    pub fn of(directories: Vec<PathBuf>) -> Self {
        Liveness {
            directories,
            unreadable: Vec::new(),
        }
    }

    /// The observation with these processes of unknown working directory.
    #[must_use]
    pub fn with_unreadable(mut self, processes: Vec<String>) -> Self {
        self.unreadable = processes;
        self
    }

    /// Each process of this user whose working directory stayed unknown, by
    /// its identifier and its name.
    pub fn unreadable(&self) -> &[String] {
        &self.unreadable
    }

    /// The working directory of a process that lies at `tree` or beneath it.
    pub fn within(&self, tree: &Path) -> Option<&Path> {
        self.directories
            .iter()
            .map(PathBuf::as_path)
            .find(|directory| directory.starts_with(tree))
    }

    /// Reads each process's working directory from `/proc`, and leaves out
    /// another user's process, whose link the kernel refuses. The kernel
    /// also refuses the link of this user's process that forbids its own
    /// inspection, and the observation names each one as unreadable.
    #[cfg(target_os = "linux")]
    pub fn observe() -> Result<Self, String> {
        use std::os::unix::fs::MetadataExt;

        let this_user = std::fs::metadata("/proc/self")
            .map_err(|err| format!("could not read /proc/self: {err}"))?
            .uid();
        let entries = std::fs::read_dir("/proc")
            .map_err(|err| format!("could not list the processes in /proc: {err}"))?;
        let mut liveness = Liveness::default();
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name();
            let Some(process) = name
                .to_str()
                .filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
            else {
                continue;
            };
            let path = entry.path();
            match std::fs::read_link(path.join("cwd")) {
                Ok(directory) => liveness.directories.push(directory),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    let owner = std::fs::metadata(&path).map(|meta| meta.uid());
                    if owner.is_ok_and(|owner| owner == this_user) {
                        let command = std::fs::read_to_string(path.join("comm"))
                            .map_or_else(|_| "unknown".to_owned(), |text| text.trim().to_owned());
                        liveness.unreadable.push(format!("{process} ({command})"));
                    }
                }
            }
        }
        Ok(liveness)
    }

    #[cfg(target_os = "linux")]
    pub fn observe_with_runner(_runner: &HelperRunner) -> Result<Self, String> {
        Self::observe()
    }

    /// Asks `lsof`, which reads the system's process table, for each
    /// process's working directory within default helper bounds.
    #[cfg(target_os = "macos")]
    pub fn observe() -> Result<Self, String> {
        let runner = HelperRunner::new(crate::helper::HelperPolicy::default());
        Self::observe_with_runner(&runner)
    }

    /// Asks `lsof` through `runner` for each process's working directory.
    /// Same-user processes whose working directory `lsof` could not read
    /// stay recorded as unreadable.
    #[cfg(target_os = "macos")]
    pub fn observe_with_runner(runner: &HelperRunner) -> Result<Self, String> {
        use std::ffi::OsString;

        let this_user = rustix::process::getuid().as_raw();
        let output = runner
            .run(crate::helper::HelperSpec {
                operation: "lsof".to_owned(),
                program: PathBuf::from("/usr/sbin/lsof"),
                args: ["-a", "-d", "cwd", "-F", "pcun"]
                    .into_iter()
                    .map(OsString::from)
                    .collect(),
                current_dir: None,
                env_set: Vec::new(),
                env_remove: Vec::new(),
                stdin: None,
            })
            .map_err(|err| format!("could not run /usr/sbin/lsof: {err}"))?;
        // The program exits with a failure when it cannot read one process,
        // and it still lists the others.
        if output.stdout.is_empty() {
            return Err(format!(
                "/usr/sbin/lsof listed no working directory: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(parse_lsof_with_uid(&output.stdout, this_user))
    }
}

/// Parses `lsof -F pcun` (or `-F n`) output, keeping readable working
/// directories and recording unreadable same-user processes with their PID
/// and command name.
#[cfg(any(target_os = "macos", test))]
fn parse_lsof_with_uid(output: &[u8], this_user: u32) -> Liveness {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let mut liveness = Liveness::default();
    let mut pid: Option<String> = None;
    let mut command: Option<String> = None;
    let mut uid: Option<u32> = None;
    for line in output.split(|byte| *byte == b'\n') {
        if let Some(rest) = line.strip_prefix(b"p") {
            pid = Some(String::from_utf8_lossy(rest).into_owned());
            command = None;
            uid = None;
        } else if let Some(rest) = line.strip_prefix(b"c") {
            command = Some(String::from_utf8_lossy(rest).into_owned());
        } else if let Some(rest) = line.strip_prefix(b"u") {
            uid = std::str::from_utf8(rest).ok().and_then(|s| s.parse().ok());
        } else if let Some(name) = line.strip_prefix(b"n") {
            if name.first() == Some(&b'/') {
                liveness
                    .directories
                    .push(PathBuf::from(OsStr::from_bytes(name)));
            } else if !name.is_empty() && uid == Some(this_user) {
                let proc_id = pid.as_deref().unwrap_or("unknown");
                let proc_cmd = command.as_deref().unwrap_or("unknown");
                liveness.unreadable.push(format!("{proc_id} ({proc_cmd})"));
            }
        }
    }
    liveness
}

/// A process that holds an entry beneath `store`: its working directory, its program, a file that it holds open, or a
/// file that it maps. None where no process of this user holds one. A store's program removes what it chooses, and an
/// idle modification time does not show that no build reads an entry, so a trim runs only where no process holds one.
/// A process of this user that Suds cannot read could hold one, so it is an error, as is any failure to read the
/// process table but the end of a process or of a descriptor during the scan. Suds skips its own process. The scan
/// checks the run's budget as it goes, so a stopped run releases its locks without finishing it.
#[cfg(target_os = "linux")]
pub fn holder_beneath(
    store: &Path,
    tracker: &std::sync::Arc<crate::budget::BudgetTracker>,
) -> Result<Option<String>, String> {
    use std::io::BufRead;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let gone = |err: &std::io::Error| {
        err.kind() == std::io::ErrorKind::NotFound || err.raw_os_error() == Some(libc_esrch())
    };
    let stopped = || {
        tracker
            .is_stopped()
            .then(|| "the run's budget stopped while Suds read the processes".to_owned())
    };
    let this_user = std::fs::metadata("/proc/self")
        .map_err(|err| format!("could not read /proc/self: {err}"))?
        .uid();
    let own = std::process::id().to_string();
    let entries = std::fs::read_dir("/proc")
        .map_err(|err| format!("could not list the processes in /proc: {err}"))?;
    for entry in entries {
        if let Some(reason) = stopped() {
            return Err(reason);
        }
        let entry = entry.map_err(|err| format!("could not list the processes in /proc: {err}"))?;
        let name = entry.file_name();
        let Some(process) = name
            .to_str()
            .filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit()))
        else {
            continue;
        };
        if process == own {
            continue;
        }
        let path = entry.path();
        // Another user's process reads none of this user's stores, and the kernel shows none of its links.
        match std::fs::metadata(&path) {
            Ok(meta) if meta.uid() == this_user => {}
            Ok(_) => continue,
            Err(err) if gone(&err) => continue,
            Err(err) => return Err(format!("could not read {}: {err}", path.display())),
        }
        let command = std::fs::read_to_string(path.join("comm"))
            .map_or_else(|_| "unknown".to_owned(), |text| text.trim().to_owned());
        let holds = |held: &Path| {
            held.starts_with(store)
                .then(|| format!("process {process} ({command}) holds {}", held.display()))
        };
        let unreadable = |what: &str, err: std::io::Error| {
            format!("could not read the {what} of process {process} ({command}): {err}")
        };
        for link in ["cwd", "exe"] {
            match std::fs::read_link(path.join(link)) {
                Ok(held) => {
                    if let Some(found) = holds(&held) {
                        return Ok(Some(found));
                    }
                }
                Err(err) if gone(&err) => {}
                Err(err) => return Err(unreadable(link, err)),
            }
        }
        let descriptors = match std::fs::read_dir(path.join("fd")) {
            Ok(descriptors) => descriptors,
            // A process that ended since the listing holds nothing.
            Err(err) if gone(&err) => continue,
            Err(err) => return Err(unreadable("open files", err)),
        };
        for descriptor in descriptors {
            if let Some(reason) = stopped() {
                return Err(reason);
            }
            let descriptor = match descriptor {
                Ok(descriptor) => descriptor,
                Err(err) if gone(&err) => break,
                Err(err) => return Err(unreadable("open files", err)),
            };
            match std::fs::read_link(descriptor.path()) {
                Ok(held) => {
                    if let Some(found) = holds(&held) {
                        return Ok(Some(found));
                    }
                }
                // A descriptor that closed since the listing holds nothing.
                Err(err) if gone(&err) => {}
                Err(err) => return Err(unreadable("open files", err)),
            }
        }
        let maps = match std::fs::File::open(path.join("maps")) {
            Ok(maps) => std::io::BufReader::new(maps),
            Err(err) if gone(&err) => continue,
            Err(err) => return Err(unreadable("mapped files", err)),
        };
        for line in maps.split(b'\n') {
            if let Some(reason) = stopped() {
                return Err(reason);
            }
            let line = match line {
                Ok(line) => line,
                Err(err) if gone(&err) => break,
                Err(err) => return Err(unreadable("mapped files", err)),
            };
            // Procfs spells a newline in the path as `\012` and leaves a literal backslash unchanged. The scan
            // therefore checks the path in both readings, and a file beneath the store under either one holds the
            // store.
            if let Some(mapped) = mapped_path(&line) {
                for spelling in [mapped.to_vec(), unescape_newlines(mapped)] {
                    if let Some(found) = holds(Path::new(std::ffi::OsStr::from_bytes(&spelling))) {
                        return Ok(Some(found));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// The path in `spelled` with each `\012` that procfs writes for a newline read back as the newline.
#[cfg(any(target_os = "linux", test))]
fn unescape_newlines(spelled: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(spelled.len());
    let mut rest = spelled;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(b"\\012") {
            path.push(b'\n');
            rest = after;
        } else {
            path.push(rest[0]);
            rest = &rest[1..];
        }
    }
    path
}

/// The error number of a process that no longer exists, which Linux returns for some reads of a process that ended
/// during them.
#[cfg(target_os = "linux")]
fn libc_esrch() -> i32 {
    rustix::io::Errno::SRCH.raw_os_error()
}

/// The path of the file that a record of `/proc/PID/maps` maps, or none for an anonymous mapping. The record holds five
/// fields of fixed form, the range, the permissions, the offset, the device, and the inode, and its remainder past the
/// spaces that align it is the path, spaces included.
#[cfg(any(target_os = "linux", test))]
fn mapped_path(record: &[u8]) -> Option<&[u8]> {
    let mut rest = record;
    for _ in 0..5 {
        let start = rest.iter().position(|byte| *byte != b' ')?;
        rest = &rest[start..];
        let end = rest.iter().position(|byte| *byte == b' ')?;
        rest = &rest[end..];
    }
    let start = rest.iter().position(|byte| *byte != b' ')?;
    let path = &rest[start..];
    path.starts_with(b"/").then_some(path)
}

/// A process that holds an entry beneath `store`, as the Linux form states, from `lsof`'s listing of each open file of
/// this user's processes, their working directories, programs, and mapped files included. The question runs under the
/// run's budget, and the listing of a busy machine exceeds the runner's usual bound on output.
#[cfg(target_os = "macos")]
pub fn holder_beneath(
    store: &Path,
    tracker: &std::sync::Arc<crate::budget::BudgetTracker>,
) -> Result<Option<String>, String> {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::OsStrExt;

    let this_user = rustix::process::getuid().as_raw();
    let runner = HelperRunner::new(crate::helper::HelperPolicy {
        tracker: Some(std::sync::Arc::clone(tracker)),
        max_output_bytes: 256 * 1024 * 1024,
        ..crate::helper::HelperPolicy::default()
    });
    let output = runner
        .run(crate::helper::HelperSpec {
            operation: "lsof".to_owned(),
            program: PathBuf::from("/usr/sbin/lsof"),
            args: ["-n", "-P", "-u", &this_user.to_string(), "-F", "pcn"]
                .into_iter()
                .map(OsString::from)
                .collect(),
            current_dir: None,
            env_set: Vec::new(),
            env_remove: Vec::new(),
            stdin: None,
        })
        .map_err(|err| format!("could not run /usr/sbin/lsof: {err}"))?;
    // The program exits with a failure, or warns, when it cannot read a file, and it still lists the others. An entry
    // that it could not read may lie beneath the store, so only a clean listing proves that no process holds one.
    let warnings = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() || !warnings.trim().is_empty() {
        return Err(format!(
            "/usr/sbin/lsof could not list every open file ({}): {}",
            output.status,
            warnings.trim()
        ));
    }
    let own = std::process::id().to_string();
    let mut process = String::new();
    let mut command = String::new();
    for line in output.stdout.split(|byte| *byte == b'\n') {
        if let Some(rest) = line.strip_prefix(b"p") {
            process = String::from_utf8_lossy(rest).into_owned();
            command.clear();
        } else if let Some(rest) = line.strip_prefix(b"c") {
            command = String::from_utf8_lossy(rest).into_owned();
        } else if let Some(name) = line.strip_prefix(b"n")
            && process != own
            && name.first() == Some(&b'/')
        {
            let held = Path::new(OsStr::from_bytes(name));
            if held.starts_with(store) {
                return Ok(Some(format!(
                    "process {process} ({command}) holds {}",
                    held.display()
                )));
            }
        }
    }
    Ok(None)
}

/// The paths of the name fields in `lsof -F n` output, one field on a line.
#[cfg(test)]
fn parse_lsof(output: &[u8]) -> Vec<PathBuf> {
    parse_lsof_with_uid(output, 0).directories
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Liveness, mapped_path, parse_lsof, parse_lsof_with_uid, unescape_newlines};

    /// A mapped file's path is the record's remainder past its five fields, spaces included, and an anonymous mapping
    /// names none.
    #[test]
    fn a_mapped_path_keeps_its_spaces() {
        let record = b"7f00-7f10 r--p 00000000 08:01 123                        /home/sam/build caches/go/x.so";
        assert_eq!(
            mapped_path(record),
            Some(&b"/home/sam/build caches/go/x.so"[..])
        );
        assert_eq!(mapped_path(b"7f00-7f10 rw-p 00000000 00:00 0 "), None);
        assert_eq!(
            mapped_path(b"7f00-7f10 rw-p 00000000 00:00 0      [heap]"),
            None
        );
    }

    /// Procfs writes a newline in a mapped path as `\012`, and the scan reads it back, leaving every other byte as it
    /// came.
    #[test]
    fn a_mapped_path_reads_its_escaped_newline_back() {
        assert_eq!(unescape_newlines(b"/s/a\\012b/f"), b"/s/a\nb/f".to_vec());
        assert_eq!(unescape_newlines(b"/s/\\01/f\\"), b"/s/\\01/f\\".to_vec());
        assert_eq!(unescape_newlines(b""), Vec::<u8>::new());
    }

    #[test]
    fn finds_a_process_at_a_tree_or_beneath_it() {
        let liveness = Liveness::of(vec![PathBuf::from("/work/repo/src")]);
        assert_eq!(
            liveness.within(Path::new("/work/repo")),
            Some(Path::new("/work/repo/src"))
        );
        assert_eq!(liveness.within(Path::new("/work/repository")), None);
        assert_eq!(liveness.within(Path::new("/work/repo/src/deep")), None);
    }

    #[test]
    fn reads_the_name_fields_of_lsof() {
        let output = b"p101\nfcwd\nn/Users/a/work\np102\nfcwd\nn/\nnpipe\n";
        assert_eq!(
            parse_lsof(output),
            [PathBuf::from("/Users/a/work"), PathBuf::from("/")]
        );
    }

    #[test]
    fn preserves_same_user_unreadable_lsof_entries_and_ignores_other_users() {
        let output = concat!(
            "p101\ncrustc\nu501\nfcwd\nn/Users/a/work\n",
            "p102\ncagent\nu501\nfcwd\nn(readlink: Permission denied)\n",
            "p103\ncrootd\nu0\nfcwd\nn(readlink: Permission denied)\n",
        );
        let liveness = parse_lsof_with_uid(output.as_bytes(), 501);
        assert_eq!(liveness.directories, [PathBuf::from("/Users/a/work")]);
        assert_eq!(liveness.unreadable(), ["102 (agent)"]);
    }

    #[test]
    fn observes_this_process() {
        let here = std::env::current_dir().unwrap();
        let liveness = Liveness::observe().unwrap();
        assert!(liveness.within(&here).is_some());
    }
}
