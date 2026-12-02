//! The programs that mise installed, as a trim outside every project runs them.
//!
//! The shim that mise writes runs the version that a configuration names for the working directory. Each trim runs
//! from the root directory, where only mise's global configuration applies, so the shim of a tool that only a
//! project pins names no version there and refuses. Suds then selects an installation from mise's own listing and
//! runs the installation's program by its path. The selection never runs `mise exec`, which may install a version.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::organize::native::NativePath;

/// A program file that a plan bound, by its path and the identity of the file at that path. A run starts the
/// program only while the same file stands there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Executable {
    pub path: NativePath,
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub modified_seconds: i64,
    pub modified_nanoseconds: i64,
    pub changed_seconds: i64,
    pub changed_nanoseconds: i64,
}

impl Executable {
    /// Binds the file that `path` names. Each link resolves, so a later run starts the file that the plan inspected
    /// and no file that a link comes to name.
    pub fn bind(path: &Path) -> Result<Executable, String> {
        let resolved = fs::canonicalize(path)
            .map_err(|err| format!("could not resolve {}: {err}", path.display()))?;
        let metadata = fs::symlink_metadata(&resolved)
            .map_err(|err| format!("could not read {}: {err}", resolved.display()))?;
        if !metadata.is_file() {
            return Err(format!("{} is no file", resolved.display()));
        }
        Ok(Executable {
            path: NativePath::new(resolved),
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.size(),
            modified_seconds: metadata.mtime(),
            modified_nanoseconds: metadata.mtime_nsec(),
            changed_seconds: metadata.ctime(),
            changed_nanoseconds: metadata.ctime_nsec(),
        })
    }

    /// The reason a run must not start the program: its file no longer exists, or another file stands at its path.
    pub fn refusal(&self) -> Option<String> {
        let path = self.path.display();
        let metadata = match fs::symlink_metadata(self.path.as_path()) {
            Ok(metadata) => metadata,
            Err(err) => {
                return Some(format!(
                    "{path}, which the plan selected, no longer exists: {err}"
                ));
            }
        };
        let same = metadata.is_file()
            && metadata.dev() == self.device
            && metadata.ino() == self.inode
            && metadata.size() == self.size
            && metadata.mtime() == self.modified_seconds
            && metadata.mtime_nsec() == self.modified_nanoseconds
            && metadata.ctime() == self.changed_seconds
            && metadata.ctime_nsec() == self.changed_nanoseconds;
        if same {
            None
        } else {
            Some(format!(
                "another file stands at {path} since the plan selected it"
            ))
        }
    }
}

/// Whether `program` is a shim of mise: a link to mise itself that stands under the name of another program.
pub fn is_mise_shim(program: &Path) -> bool {
    let Ok(target) = fs::read_link(program) else {
        return false;
    };
    let mise = std::ffi::OsStr::new("mise");
    target.file_name() == Some(mise) && program.file_name() != Some(mise)
}

/// One version of a tool as `mise ls --json` lists it.
#[derive(Debug, Deserialize)]
struct Listed {
    version: String,
    install_path: PathBuf,
    #[serde(default)]
    active: bool,
}

/// One installation that holds a program of the name that a trim runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// The tool, as mise names it.
    pub tool: String,
    pub version: String,
    /// The program's file within the installation.
    pub program: PathBuf,
    /// Whether mise's global configuration names this version, so that the shim runs it from the root directory.
    pub active: bool,
}

/// Whether `path` is a file that this user may run.
fn runs(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// The program named `name` within the installation at `root`. An installation keeps its programs in `bin` or at
/// its root, and one that holds the name in both places is ambiguous, so Suds selects neither.
fn program_within(root: &Path, name: &str) -> Result<Option<PathBuf>, String> {
    let beneath = root.join("bin").join(name);
    let beside = root.join(name);
    match (runs(&beneath), runs(&beside)) {
        (true, true) => Err(format!(
            "{} holds two programs named {name}, {} and {}",
            root.display(),
            beneath.display(),
            beside.display()
        )),
        (true, false) => Ok(Some(beneath)),
        (false, true) => Ok(Some(beside)),
        (false, false) => Ok(None),
    }
}

/// Reads mise's listing of its installed versions, as `mise ls` states it from the root directory.
fn parse_listing(json: &[u8]) -> Result<BTreeMap<String, Vec<Listed>>, String> {
    serde_json::from_slice(json).map_err(|err| format!("could not read mise's listing: {err}"))
}

/// Each installation that mise lists and that holds a program named `name`, with each installation that holds the
/// name ambiguously. mise runs from the root directory, where only its global configuration applies.
pub fn installations(mise: &Path, name: &str) -> Result<(Vec<Installation>, Vec<String>), String> {
    let output = Command::new(mise)
        .args(["ls", "--json", "--installed"])
        .current_dir("/")
        .output()
        .map_err(|err| format!("could not run {}: {err}", mise.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} ls failed: {}",
            mise.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let listing = parse_listing(&output.stdout)?;
    let mut found = Vec::new();
    let mut ambiguous = Vec::new();
    for (tool, versions) in listing {
        for listed in versions {
            match program_within(&listed.install_path, name) {
                Ok(Some(program)) => found.push(Installation {
                    tool: tool.clone(),
                    version: listed.version,
                    program,
                    active: listed.active,
                }),
                Ok(None) => {}
                Err(reason) => ambiguous.push(reason),
            }
        }
    }
    Ok((found, ambiguous))
}

/// The numeric parts of a version, in order, up to the first part that is no number. A version that begins with
/// no number sorts before every other.
pub fn version_key(version: &str) -> Vec<u64> {
    let mut key = Vec::new();
    for part in version.split(['.', '-', '+']) {
        match part.parse::<u64>() {
            Ok(number) => key.push(number),
            Err(_) => break,
        }
    }
    key
}

/// Selects the installation of `name` that a trim runs from the root directory. A version that mise's global
/// configuration names is the operator's selection, so Suds selects it or refuses, and selects no other in its
/// place. Without one, Suds selects the newest installed version that `handles` accepts, and among installations
/// of one version, the first by its path. The refusal names each version and why it cannot serve.
pub fn select(
    mise: &Path,
    name: &str,
    handles: &mut dyn FnMut(&Installation) -> Result<(), String>,
) -> Result<Installation, String> {
    let (mut found, ambiguous) = installations(mise, name)?;
    let active: Vec<&Installation> = found.iter().filter(|found| found.active).collect();
    match active.as_slice() {
        [] => {}
        [selected] => {
            let selected = (*selected).clone();
            return match handles(&selected) {
                Ok(()) => Ok(selected),
                Err(reason) => Err(format!(
                    "{name} {}, which mise's global configuration names, cannot serve the store: {reason}",
                    selected.version
                )),
            };
        }
        several => {
            let names: Vec<String> = several
                .iter()
                .map(|found| format!("{} {}", found.tool, found.version))
                .collect();
            return Err(format!(
                "mise's global configuration names several installations of {name}: {}",
                names.join(", ")
            ));
        }
    }
    if found.is_empty() {
        let mut reason = format!("mise installed no version of {name}");
        if !ambiguous.is_empty() {
            reason.push_str(&format!(", apart from {}", ambiguous.join("; ")));
        }
        return Err(reason);
    }
    found.sort_by(|a, b| {
        version_key(&b.version)
            .cmp(&version_key(&a.version))
            .then_with(|| a.program.cmp(&b.program))
    });
    let mut refusals = ambiguous;
    for candidate in found {
        match handles(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(reason) => refusals.push(format!("{name} {}: {reason}", candidate.version)),
        }
    }
    Err(format!(
        "no installed version of {name} can serve the store: {}",
        refusals.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_versions_by_their_numbers() {
        assert!(version_key("12.15.0") > version_key("10.28.2"));
        assert!(version_key("2.26.2") > version_key("2.9.10"));
        assert!(version_key("1.0.0") > version_key("ref:main"));
        assert_eq!(version_key("4.14.2-rc1"), vec![4, 14, 2]);
    }

    #[test]
    fn reads_the_listing_of_each_tool() {
        let json = br#"{"pnpm": [{"version": "12.15.0", "install_path": "/i/pnpm/12.15.0", "installed": true, "active": false}],
            "conan": [{"version": "2.26.2", "install_path": "/i/conan/2.26.2", "installed": true, "active": true}]}"#;
        let listing = parse_listing(json).unwrap();
        assert_eq!(listing["pnpm"][0].version, "12.15.0");
        assert!(listing["conan"][0].active);
        assert!(parse_listing(b"not json").is_err());
    }
}
