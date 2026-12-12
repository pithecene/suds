//! The mount points of the system. The boundary of a store's mutation reads them to exclude an overlap that no path
//! shows, such as a bind mount within the store or within a checkout that a client holds.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::budget::BudgetTracker;

/// The first mount point that lies at or beneath one of `roots`, with that root, or none. A mount at or beneath a root
/// can carry another directory's entries into it, so paths alone cannot exclude an overlap. A root that no longer
/// exists holds no mount.
pub fn mount_beneath(
    roots: &[&Path],
    tracker: &Arc<BudgetTracker>,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let points = mount_points(tracker)?;
    for root in roots {
        let resolved = match std::fs::canonicalize(root) {
            Ok(resolved) => resolved,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("could not resolve {}: {err}", root.display())),
        };
        for spelling in spellings(&resolved) {
            if let Some(point) = points.iter().find(|point| point.starts_with(&spelling)) {
                return Ok(Some((point.clone(), root.to_path_buf())));
            }
        }
    }
    Ok(None)
}

/// Each spelling of `resolved` that the mount table may use. On macOS, the system's mount table names a path of the
/// user's data through the data volume's mount point, which a firmlink hides from the resolved path.
fn spellings(resolved: &Path) -> Vec<PathBuf> {
    let mut spellings = vec![resolved.to_path_buf()];
    if cfg!(target_os = "macos")
        && let Ok(relative) = resolved.strip_prefix("/")
    {
        spellings.push(Path::new("/System/Volumes/Data").join(relative));
    }
    spellings
}

/// Every mount point of the process's view of the system, read from `/proc/self/mountinfo`.
#[cfg(target_os = "linux")]
fn mount_points(tracker: &Arc<BudgetTracker>) -> Result<Vec<PathBuf>, String> {
    let table = std::fs::read("/proc/self/mountinfo")
        .map_err(|err| format!("could not read /proc/self/mountinfo: {err}"))?;
    if tracker.is_stopped() {
        return Err("the run's budget stopped while Suds read the mount table".to_owned());
    }
    parse_mountinfo(&table)
}

/// Every mount point that the system's `mount` program lists. The program owns no state of Suds, and it reads the
/// mount table, which macOS offers to a safe call only through it.
#[cfg(target_os = "macos")]
fn mount_points(tracker: &Arc<BudgetTracker>) -> Result<Vec<PathBuf>, String> {
    let runner = crate::helper::HelperRunner::new(crate::helper::HelperPolicy {
        tracker: Some(Arc::clone(tracker)),
        ..crate::helper::HelperPolicy::default()
    });
    let output = runner
        .run(crate::helper::HelperSpec {
            operation: "mount".to_owned(),
            program: PathBuf::from("/sbin/mount"),
            args: Vec::new(),
            current_dir: None,
            env_set: Vec::new(),
            env_remove: Vec::new(),
            stdin: None,
        })
        .map_err(|err| format!("could not run /sbin/mount: {err}"))?;
    let warnings = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() || !warnings.trim().is_empty() {
        return Err(format!(
            "/sbin/mount could not list every mount ({}): {}",
            output.status,
            warnings.trim()
        ));
    }
    let lines = parse_mount_listing(&output.stdout)?;
    confirmed_points(&lines, &|point| {
        if tracker.is_stopped() {
            return Err("the run's budget stopped while Suds read the mount table".to_owned());
        }
        names_its_mount(point)
    })
}

/// Whether the system's own record of the filesystem at `point` names `point` as its mount point. A reading that no
/// mount stands at reads as none.
#[cfg(target_os = "macos")]
fn names_its_mount(point: &Path) -> Result<bool, String> {
    use std::os::unix::ffi::OsStrExt;
    let record = match rustix::fs::statfs(point) {
        Ok(record) => record,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(false),
        Err(err) => {
            return Err(format!(
                "could not read the mount at {}: {err}",
                point.display()
            ));
        }
    };
    let named: Vec<u8> = record
        .f_mntonname
        .iter()
        .take_while(|unit| **unit != 0)
        .map(|unit| u8::from_ne_bytes(unit.to_ne_bytes()))
        .collect();
    Ok(named == point.as_os_str().as_bytes())
}

/// The confirmed mount point of each line of `lines`, each line's readings in order. The listing escapes nothing, so a
/// mount point with a newline can split into fragments that each look whole. A line none of whose readings `is_mount`
/// confirms therefore refuses the whole listing, since Suds cannot exclude a mount that it cannot read back.
#[cfg(any(target_os = "macos", test))]
fn confirmed_points(
    lines: &[Vec<PathBuf>],
    is_mount: &dyn Fn(&Path) -> Result<bool, String>,
) -> Result<Vec<PathBuf>, String> {
    let mut points = Vec::new();
    for readings in lines {
        let mut confirmed = None;
        for reading in readings {
            if is_mount(reading)? {
                confirmed = Some(reading.clone());
                break;
            }
        }
        let Some(point) = confirmed else {
            return Err(format!(
                "no reading of a line of the mount listing names a mount: {readings:?}"
            ));
        };
        points.push(point);
    }
    Ok(points)
}

/// The mount points of a `/proc/self/mountinfo` table. The fifth field holds each mount point, with a space, a tab, a
/// newline, and a backslash written as a backslash and three octal digits.
#[cfg(any(target_os = "linux", test))]
fn parse_mountinfo(table: &[u8]) -> Result<Vec<PathBuf>, String> {
    use std::os::unix::ffi::OsStringExt;
    let mut points = Vec::new();
    for line in table.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let point = line
            .split(|byte| *byte == b' ')
            .nth(4)
            .ok_or_else(|| "a record of the mount table holds fewer than five fields".to_owned())?;
        points.push(PathBuf::from(std::ffi::OsString::from_vec(unescape_octal(
            point,
        )?)));
    }
    Ok(points)
}

/// The bytes of `field` with each escape of a backslash and three octal digits read back as its byte.
#[cfg(any(target_os = "linux", test))]
fn unescape_octal(field: &[u8]) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut position = 0;
    while position < field.len() {
        if field[position] != b'\\' {
            bytes.push(field[position]);
            position += 1;
            continue;
        }
        let digits = field
            .get(position + 1..position + 4)
            .filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)))
            .ok_or_else(|| "a mount point of the mount table holds an unknown escape".to_owned())?;
        let value = digits
            .iter()
            .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
        bytes.push(
            u8::try_from(value).map_err(|_| "a mount point's escape exceeds a byte".to_owned())?,
        );
        position += 4;
    }
    Ok(bytes)
}

/// The readings of each line of the listing of macOS's `mount`, one line of `SOURCE on POINT (OPTIONS)` for each
/// mount. A line whose source or point holds ` on /` has more than one reading, and the function returns each. A line without both parts, as a point with a
/// newline leaves, refuses the whole listing, since Suds cannot read its point back.
#[cfg(any(target_os = "macos", test))]
fn parse_mount_listing(listing: &[u8]) -> Result<Vec<Vec<PathBuf>>, String> {
    use std::os::unix::ffi::OsStrExt;
    let mut lines = Vec::new();
    for line in listing.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let unreadable = || {
            format!(
                "a line of the mount listing names no mount point that Suds can read back: {}",
                String::from_utf8_lossy(line)
            )
        };
        let Some(end) = line.windows(2).rposition(|pair| pair == b" (") else {
            return Err(unreadable());
        };
        if !line.ends_with(b")") || !line[..end].windows(5).any(|part| part == b" on /") {
            return Err(unreadable());
        }
        let body = &line[..end];
        let mut readings = Vec::new();
        for start in 0..body.len() {
            if body[start..].starts_with(b" on /") {
                let point = &body[start + 4..];
                readings.push(PathBuf::from(std::ffi::OsStr::from_bytes(point)));
            }
        }
        lines.push(readings);
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use std::path::Path;

    use super::{confirmed_points, parse_mount_listing, parse_mountinfo};

    /// The table's fifth field names each mount point, and an escaped space or backslash reads back as itself.
    #[test]
    fn a_mountinfo_table_names_each_mount_point() {
        let table = b"22 1 0:21 / / rw - ext4 /dev/root rw\n\
                      40 22 0:35 /src /home/a\\040b/store rw - ext4 /dev/sda1 rw\n\
                      41 22 0:36 / /home/c\\134d rw - tmpfs tmpfs rw\n";
        assert_eq!(
            parse_mountinfo(table).unwrap(),
            vec![
                PathBuf::from("/"),
                PathBuf::from("/home/a b/store"),
                PathBuf::from("/home/c\\d"),
            ]
        );
        assert!(parse_mountinfo(b"22 1 0:21 / /a\\9 rw\n").is_err());
        assert!(parse_mountinfo(b"22 1 0:21\n").is_err());
    }

    /// Each line of the listing yields its readings, and a line with two readings yields both.
    #[test]
    fn a_mount_listing_names_each_mount_point() {
        let listing = b"/dev/disk3s1 on /System/Volumes/Data (apfs, local)\n\
                        map auto_home on /System/Volumes/Data/home (autofs, automounted)\n\
                        //u@host/share on /Volumes/x on /y (smbfs)\n";
        assert_eq!(
            parse_mount_listing(listing).unwrap(),
            vec![
                vec![PathBuf::from("/System/Volumes/Data")],
                vec![PathBuf::from("/System/Volumes/Data/home")],
                vec![PathBuf::from("/Volumes/x on /y"), PathBuf::from("/y")],
            ]
        );
    }

    /// A mount point that holds a newline splits its line in two, and neither half reads back, so the listing refuses.
    #[test]
    fn a_mount_point_with_a_newline_refuses_the_listing() {
        let listing = b"/dev/disk3s1 on /System/Volumes/Data (apfs, local)\n\
                        /dev/disk4s1 on /Volumes/a\nb (apfs, local)\n";
        assert!(parse_mount_listing(listing).is_err());
    }

    /// The system confirms one reading of each line, and a mount point whose newline splits it into two fragments that
    /// each look whole leaves lines that no mount confirms, so the listing refuses.
    #[test]
    fn only_a_confirmed_reading_names_a_mount() {
        let mounts = [
            Path::new("/"),
            Path::new("/y"),
            Path::new("/Volumes/a (apfs)\n/dev/b on /c"),
        ];
        let is_mount = |point: &Path| Ok(mounts.contains(&point));
        let listing = b"/dev/disk3s1 on / (apfs)\n//u@host/share on /Volumes/x on /y (smbfs)\n";
        let lines = parse_mount_listing(listing).unwrap();
        assert_eq!(
            confirmed_points(&lines, &is_mount).unwrap(),
            vec![PathBuf::from("/"), PathBuf::from("/y")]
        );
        let split = b"/dev/disk3s1 on / (apfs)\n/dev/a on /Volumes/a (apfs)\n/dev/b on /c (apfs)\n";
        let lines = parse_mount_listing(split).unwrap();
        assert!(confirmed_points(&lines, &is_mount).is_err());
    }
}
