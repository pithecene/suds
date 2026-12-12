//! The mount points of the system. The boundary of a store's mutation reads them to exclude an overlap that no path
//! shows, such as a bind mount within the store or within a checkout that a client holds.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::budget::BudgetTracker;

/// The text by which the system's table lists the first mount at or beneath one of `roots`, with that root, or none. A
/// mount at or beneath a root can carry another directory's entries into it, so paths alone cannot exclude an overlap.
/// A root that no longer exists holds no mount. A stop of the run's budget before Suds compares a root, or before an
/// answer of no mount, reads as an error. A match refuses the mutation whatever the budget's state.
pub fn mount_beneath(
    roots: &[&Path],
    tracker: &Arc<BudgetTracker>,
) -> Result<Option<(String, PathBuf)>, String> {
    #[cfg(target_os = "linux")]
    let beneath = {
        let points = mount_points(tracker)?;
        move |spelling: &Path| {
            points
                .iter()
                .find(|point| point.starts_with(spelling))
                .map(|point| point.display().to_string())
        }
    };
    #[cfg(target_os = "macos")]
    let beneath = {
        let listing = mount_listing(tracker)?;
        let starts = point_starts(&listing);
        move |spelling: &Path| listing_beneath(&listing, &starts, spelling)
    };
    for root in roots {
        unstopped(tracker)?;
        let resolved = match std::fs::canonicalize(root) {
            Ok(resolved) => resolved,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("could not resolve {}: {err}", root.display())),
        };
        for spelling in spellings(&resolved) {
            if let Some(point) = beneath(&spelling) {
                return Ok(Some((point, root.to_path_buf())));
            }
        }
    }
    // A stop during the last comparison leaves the answer unproven, so the caller changes nothing on it.
    unstopped(tracker)?;
    Ok(None)
}

fn unstopped(tracker: &BudgetTracker) -> Result<(), String> {
    if tracker.is_stopped() {
        return Err(
            "the run's budget stopped while Suds compared the mount table with a root".to_owned(),
        );
    }
    Ok(())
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

/// The listing of the system's `mount` program. The program owns no state of Suds. It reads the kernel's table without
/// waiting on any filesystem, which macOS offers to a safe call only through it.
#[cfg(target_os = "macos")]
fn mount_listing(tracker: &Arc<BudgetTracker>) -> Result<Vec<u8>, String> {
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
    Ok(output.stdout)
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

/// Each offset of macOS's `mount` listing that follows a ` on `, where a record's point may begin.
#[cfg(any(target_os = "macos", test))]
fn point_starts(listing: &[u8]) -> Vec<usize> {
    let mut starts = Vec::new();
    for start in 0..listing.len() {
        if listing[start..].starts_with(b" on ") {
            starts.push(start + 4);
        }
    }
    starts
}

/// The text of the first record of macOS's `mount` listing that may name a mount at or beneath `spelling`, or none.
/// The listing escapes nothing, so Suds cannot know a record's bounds, but each record reads `SOURCE on POINT
/// (OPTIONS)`. Every point follows some ` on `, so a ` on ` that the spelling follows up to a slash, a space, or a
/// newline marks a mount at or beneath it. Suds reads the whole listing, as a point or a root may hold a newline.
#[cfg(any(target_os = "macos", test))]
fn listing_beneath(listing: &[u8], starts: &[usize], spelling: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let wanted = spelling.as_os_str().as_bytes();
    for start in starts {
        let rest = &listing[*start..];
        if !rest.starts_with(wanted)
            || !matches!(rest.get(wanted.len()), None | Some(b'/' | b' ' | b'\n'))
        {
            continue;
        }
        // The report quotes the text from the spelling to the end of the spelling's line.
        let end = rest[wanted.len()..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(rest.len(), |offset| wanted.len() + offset);
        return Some(String::from_utf8_lossy(&rest[..end]).into_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{listing_beneath, parse_mountinfo, point_starts};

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

    fn beneath(listing: &[u8], spelling: &str) -> Option<String> {
        listing_beneath(listing, &point_starts(listing), Path::new(spelling))
    }

    /// A record at or beneath a spelling marks it, and a sibling whose name only begins with the spelling does not.
    #[test]
    fn a_listing_marks_a_mount_at_or_beneath_a_spelling() {
        let listing = b"/dev/disk3s1 on /System/Volumes/Data (apfs, local)\n\
                        map auto_home on /System/Volumes/Data/home (autofs, automounted)\n";
        let home = Some(String::from(
            "/System/Volumes/Data/home (autofs, automounted)",
        ));
        assert_eq!(beneath(listing, "/System/Volumes/Data/home"), home);
        assert_eq!(beneath(listing, "/System/Volumes/Data/hom"), None);
        assert_eq!(beneath(listing, "/Users/a"), None);
        assert_eq!(
            beneath(listing, "/System/Volumes"),
            Some(String::from("/System/Volumes/Data (apfs, local)"))
        );
    }

    /// A source or point that holds ` on /` gives a line two readings, and each of them marks its spelling.
    #[test]
    fn each_reading_of_an_ambiguous_line_marks_its_spelling() {
        let listing = b"//u@host/share on /Volumes/x on /y (smbfs)\n";
        assert_eq!(beneath(listing, "/y"), Some(String::from("/y (smbfs)")));
        assert_eq!(
            beneath(listing, "/Volumes/x"),
            Some(String::from("/Volumes/x on /y (smbfs)"))
        );
    }

    /// A point that holds a newline splits its record into lines that each look whole. The text that begins the point
    /// still marks the spelling that it lies beneath, and a spelling with a newline of its own matches across lines.
    #[test]
    fn a_point_split_by_a_newline_still_marks_its_spelling() {
        let split = b"/dev/disk4s1 on /r/a (apfs)\n/dev/b on /c (apfs, local)\n";
        assert_eq!(beneath(split, "/r"), Some(String::from("/r/a (apfs)")));
        let at_the_root = b"/dev/disk4s1 on /r\nb (apfs, local)\n";
        assert_eq!(beneath(at_the_root, "/r"), Some(String::from("/r")));
        let beneath_a_split_root = b"/dev/disk4s1 on /r\nb/c (apfs, local)\n";
        assert_eq!(
            beneath(beneath_a_split_root, "/r\nb"),
            Some(String::from("/r\nb/c (apfs, local)"))
        );
        assert_eq!(beneath(beneath_a_split_root, "/r\nbc"), None);
    }
}
