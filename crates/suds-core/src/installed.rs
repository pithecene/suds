//! The programs that mise installed, as a trim outside every project runs them.
//!
//! The shim that mise writes runs the version that a configuration names for the working directory. Each trim runs
//! from the root directory, where only mise's global configuration applies, so the shim of a tool that only a
//! project pins names no version there and refuses. Suds then selects an installation from mise's own listing and
//! runs the installation's program by its path. The selection never runs `mise exec`, which may install a version,
//! and it asks mise in offline mode.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::helper::{HelperRunner, HelperSpec};
use crate::organize::native::NativePath;

/// A program file that a plan bound: the path where the search finds it, the file that path names through each
/// link, and that file's identity. A run starts the program only while the path still names the same file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Executable {
    /// The path where the search finds the program, as a launcher's search path looks it up.
    pub lookup: NativePath,
    /// The file that the lookup path names through each link.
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
    /// Binds the program at `lookup` and the file that it names through each link.
    pub fn bind(lookup: &Path) -> Result<Executable, String> {
        let resolved = fs::canonicalize(lookup)
            .map_err(|err| format!("could not resolve {}: {err}", lookup.display()))?;
        let metadata = fs::symlink_metadata(&resolved)
            .map_err(|err| format!("could not read {}: {err}", resolved.display()))?;
        if !metadata.is_file() {
            return Err(format!("{} is no file", resolved.display()));
        }
        Ok(Executable {
            lookup: NativePath::new(lookup.to_path_buf()),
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

    /// The reason a run must not start the program: its lookup path names another file, its file no longer exists,
    /// or another file stands at its path.
    pub fn refusal(&self) -> Option<String> {
        let lookup = self.lookup.display();
        let path = self.path.display();
        match fs::canonicalize(self.lookup.as_path()) {
            Ok(resolved) if resolved == self.path.as_path() => {}
            Ok(resolved) => {
                return Some(format!(
                    "{lookup} names {} since the plan selected {path}",
                    resolved.display()
                ));
            }
            Err(err) => {
                return Some(format!(
                    "{lookup}, which the plan selected, no longer exists: {err}"
                ));
            }
        }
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

/// The mise binary that `program` runs where `program` is a shim: a path, named for another program, whose links
/// lead to a file of mise. A link to a shim, such as one in `~/.local/bin`, is a shim too. The file's name reads
/// `mise` or a versioned `mise-<version>`, or the file is the one of the mise that the search found.
pub fn mise_of_shim(program: &Path, mise: Option<&Path>) -> Option<PathBuf> {
    if program.file_name() == Some(std::ffi::OsStr::new("mise")) {
        return None;
    }
    let resolved = fs::canonicalize(program).ok()?;
    // A versioned binary names its version after `mise-`, as `mise-2026.10.18`, and a wrapper of another name is
    // the operator's own program.
    let named = resolved
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name == "mise"
                || name
                    .strip_prefix("mise-")
                    .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
        });
    let found = mise.and_then(|mise| fs::canonicalize(mise).ok());
    (named || found.as_ref() == Some(&resolved)).then_some(resolved)
}

/// The tool whose installation provides `program`. npm stands in Node's installation, and pip in Python's.
pub fn tool_of(program: &str) -> &str {
    match program {
        "npm" | "npx" => "node",
        "pip" | "pip3" => "python",
        other => other,
    }
}

/// Whether mise's name of a tool names `tool`. The name after its backend counts, as `pnpm` in `npm:pnpm`, and so
/// does its last part, as `pnpm` in `aqua:pnpm/pnpm`, or an owner's command-line tool, as `aqua:docker/cli` names
/// Docker's. A tool that only a part of a module path names, such as `go` in
/// `go:golang.org/x/tools/cmd/stringer`, is another tool.
fn names_tool(listed: &str, tool: &str) -> bool {
    let name = listed.split_once(':').map_or(listed, |(_, rest)| rest);
    name == tool || name.rsplit('/').next() == Some(tool) || name == format!("{tool}/cli")
}

/// A version as tools state it: release numbers, then an optional prerelease. A prerelease precedes its release,
/// and build metadata after `+` takes no part in the order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    release: Vec<u64>,
    prerelease: Option<Vec<String>>,
}

impl Version {
    /// Reads a version. A prerelease follows a hyphen, as in `12.0.0-rc.1`, or the digits of a release part
    /// directly, as Go writes `1.25rc1` and Python writes `3.14.0rc1`.
    pub fn parse(text: &str) -> Version {
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split('+').next().unwrap_or(text);
        let (release_text, hyphenated) = match text.split_once('-') {
            Some((release, prerelease)) => (release, Some(prerelease)),
            None => (text, None),
        };
        let mut release = Vec::new();
        let mut prerelease: Option<Vec<String>> = None;
        for part in release_text.split('.') {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            let Ok(number) = digits.parse::<u64>() else {
                break;
            };
            release.push(number);
            // An attached prerelease such as Go's `rc10` counts by its number, so it splits into its word and number.
            let rest = &part[digits.len()..];
            if !rest.is_empty() {
                let word: String = rest.chars().take_while(|c| !c.is_ascii_digit()).collect();
                let number = &rest[word.len()..];
                let mut identifiers = vec![word];
                if !number.is_empty() {
                    identifiers.push(number.to_owned());
                }
                prerelease = Some(identifiers);
                break;
            }
        }
        if let Some(hyphenated) = hyphenated {
            prerelease = Some(hyphenated.split('.').map(str::to_owned).collect());
        }
        Version {
            release,
            prerelease,
        }
    }

    /// Whether the version is a release at or after `floor`, whose parts are release numbers.
    pub fn at_least(&self, floor: &[u64]) -> bool {
        *self
            >= Version {
                release: floor.to_vec(),
                prerelease: None,
            }
    }

    /// The first release number, which names a major version.
    pub fn major(&self) -> Option<u64> {
        self.release.first().copied()
    }
}

/// Orders two identifiers of a prerelease as SemVer does: numbers by their value and before words, and words by
/// their text.
fn compare_identifier(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let length = self.release.len().max(other.release.len());
        for index in 0..length {
            let ours = self.release.get(index).copied().unwrap_or(0);
            let theirs = other.release.get(index).copied().unwrap_or(0);
            match ours.cmp(&theirs) {
                Ordering::Equal => {}
                unequal => return unequal,
            }
        }
        match (&self.prerelease, &other.prerelease) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(ours), Some(theirs)) => {
                for (a, b) in ours.iter().zip(theirs) {
                    match compare_identifier(a, b) {
                        Ordering::Equal => {}
                        unequal => return unequal,
                    }
                }
                ours.len().cmp(&theirs.len())
            }
        }
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One version of a tool as `mise ls --json` lists it.
#[derive(Debug, Clone, Deserialize)]
struct Listed {
    version: String,
    install_path: PathBuf,
    #[serde(default)]
    installed: bool,
    #[serde(default)]
    active: bool,
    /// The configuration file that names this version. From the root directory only mise's global configuration
    /// applies, so a source marks the operator's selection, installed or not.
    #[serde(default)]
    source: Option<serde_json::Value>,
}

impl Listed {
    fn configured(&self) -> bool {
        self.active || self.source.is_some()
    }
}

/// One executable as `mise bin-paths --json` names it.
#[derive(Debug, Clone, Deserialize)]
struct Exported {
    name: String,
    path: PathBuf,
}

/// One installation that holds a program of the name that a trim runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// The tool, as mise names it.
    pub tool: String,
    pub version: String,
    /// The program's file, as mise exports it from the installation.
    pub program: PathBuf,
    /// Whether mise's global configuration names this version, so that the shim runs it from the root directory.
    pub active: bool,
}

/// The opening of each reason that no installed tool exists for a store, apart from a tool that exists and cannot
/// serve it. The store keeps its measure, and its report names the missing capability.
pub const UNAVAILABLE: &str = "no installed tool can maintain the store";

/// The variables of each call to mise: offline, so a call reaches no network and installs nothing.
fn offline() -> Vec<(OsString, OsString)> {
    vec![(OsString::from("MISE_OFFLINE"), OsString::from("1"))]
}

/// Runs mise with `arguments` from the root directory, within the runner's deadline and output limit.
fn ask_mise(
    mise: &Path,
    arguments: Vec<OsString>,
    runner: &HelperRunner,
) -> Result<Vec<u8>, String> {
    let output = runner
        .run(HelperSpec {
            operation: "mise listing".to_owned(),
            program: mise.to_path_buf(),
            args: arguments,
            current_dir: Some(PathBuf::from("/")),
            env_set: offline(),
            env_remove: Vec::new(),
            stdin: None,
        })
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{} failed: {}",
            mise.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// The directories that the plain `bin-paths` answer names, one native path to a line. Only an absolute directory
/// without `.` or `..` within an installed version counts. No reported path then leads the listing beside the
/// installation that it names, and none resolves against Suds's own working directory.
fn exported_directories(answer: &[u8], tools: &BTreeMap<String, Vec<Listed>>) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let installations: Vec<&Path> = tools
        .values()
        .flatten()
        .filter(|listed| listed.installed)
        .map(|listed| listed.install_path.as_path())
        .collect();
    answer
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| PathBuf::from(std::ffi::OsStr::from_bytes(line)))
        .filter(|path| {
            path.is_absolute()
                && path.components().all(|component| {
                    matches!(
                        component,
                        std::path::Component::RootDir | std::path::Component::Normal(_)
                    )
                })
                && installations
                    .iter()
                    .any(|installation| path.starts_with(installation))
        })
        .collect()
}

/// The call `bin-paths` with each installed version, as `tool@version`.
fn arguments_without_json(tools: &BTreeMap<String, Vec<Listed>>) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = vec!["bin-paths".into()];
    for (tool, versions) in tools {
        for listed in versions.iter().filter(|listed| listed.installed) {
            arguments.push(format!("{tool}@{}", listed.version).into());
        }
    }
    arguments
}

/// The executables in each directory of `directories`, which mise's `bin-paths` reported, by their metadata alone. A
/// link whose target is absent is no program, and every other failure of a reading refuses the listing with the path
/// and its cause.
fn exports_in(directories: &[PathBuf]) -> Result<Vec<Exported>, String> {
    use std::os::unix::fs::PermissionsExt;
    let mut exported = Vec::new();
    for place in directories {
        let entries = match fs::read_dir(place) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("could not read {}: {err}", place.display())),
        };
        for entry in entries {
            let entry =
                entry.map_err(|err| format!("could not read {}: {err}", place.display()))?;
            let path = entry.path();
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == ErrorKind::NotFound => continue,
                Err(err) => return Err(format!("could not read {}: {err}", path.display())),
            };
            if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
                exported.push(Exported {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path,
                });
            }
        }
    }
    Ok(exported)
}

/// mise's listing of the versions that it installed or that its configuration names, as mise states it from the
/// root directory, with the programs that each installed version exports.
#[derive(Debug, Clone)]
pub struct Listing {
    tools: BTreeMap<String, Vec<Listed>>,
    exported: Vec<Exported>,
}

impl Listing {
    /// Reads the listing once: the versions, then the programs of every installed version in one call.
    pub fn read(mise: &Path, runner: &HelperRunner) -> Result<Listing, String> {
        let listing = ask_mise(mise, vec!["ls".into(), "--json".into()], runner)?;
        let tools: BTreeMap<String, Vec<Listed>> = serde_json::from_slice(&listing)
            .map_err(|err| format!("could not read mise's listing: {err}"))?;
        let mut arguments: Vec<OsString> = vec!["bin-paths".into(), "--json".into()];
        arguments.extend(arguments_without_json(&tools).into_iter().skip(1));
        let exported = if arguments.len() > 2 {
            match ask_mise(mise, arguments, runner) {
                Ok(output) => serde_json::from_slice(&output)
                    .map_err(|err| format!("could not read mise's programs: {err}"))?,
                // An earlier mise offers no `bin-paths --json`, so Suds asks it for the directories that it exports
                // and lists their programs. Each still meets the selection's qualification.
                Err(reason) if reason.contains("unexpected argument '--json'") => {
                    let plain: Vec<OsString> = arguments_without_json(&tools);
                    let output = ask_mise(mise, plain, runner)?;
                    let directories = exported_directories(&output, &tools);
                    exports_in(&directories)?
                }
                Err(reason) => return Err(reason),
            }
        } else {
            Vec::new()
        };
        Ok(Listing { tools, exported })
    }

    /// Each installed version that exports a program named `name`, each refusal of a program apart from a
    /// configured version's, and each configured version that cannot supply the program. Last come the refusals of
    /// each configured version's own programs, by its tool and version, which the outcome of that version keeps.
    fn installations_with_configured(&self, name: &str) -> Found {
        let mut found = Vec::new();
        let mut refusals = Vec::new();
        let mut missing = Vec::new();
        let mut configured_refusals = Vec::new();
        let tool = tool_of(name);
        for (listed_tool, versions) in &self.tools {
            for listed in versions {
                let provider = listed.configured() && names_tool(listed_tool, tool);
                if !listed.installed {
                    if provider {
                        missing.push(format!(
                            "{listed_tool} {}, which mise has not installed",
                            listed.version
                        ));
                    }
                    continue;
                }
                let exports: Vec<&Exported> = self
                    .exported
                    .iter()
                    .filter(|exported| {
                        exported.name == name && exported.path.starts_with(&listed.install_path)
                    })
                    .collect();
                if provider && exports.is_empty() {
                    missing.push(format!(
                        "{listed_tool} {}, which exports no {name}",
                        listed.version
                    ));
                }
                // A configured installation blocks only when none of its programs can serve.
                let mut usable = false;
                let mut refused = Vec::new();
                for exported in exports.iter().copied() {
                    let refusal = match corepack_proxy(&exported.path, name) {
                        Ok(false) => None,
                        Ok(true) => Some(format!(
                            "{} is a proxy of Corepack, which may download its program",
                            exported.path.display()
                        )),
                        Err(reason) => Some(reason),
                    };
                    match refusal {
                        None => {
                            usable = true;
                            found.push(Installation {
                                tool: listed_tool.clone(),
                                version: listed.version.clone(),
                                program: exported.path.clone(),
                                active: listed.configured(),
                            });
                        }
                        Some(reason) => refused.push(reason),
                    }
                }
                if provider && !usable && !refused.is_empty() {
                    missing.push(format!(
                        "{listed_tool} {}, whose {name} cannot serve: {}",
                        listed.version,
                        refused.join("; ")
                    ));
                } else if listed.configured() {
                    // The configured version's exports may all count as active although its tool bears another
                    // name, so its refusals stay with it.
                    let key = (listed_tool.clone(), listed.version.clone());
                    configured_refusals
                        .extend(refused.into_iter().map(|reason| (key.clone(), reason)));
                } else {
                    refusals.extend(refused);
                }
            }
        }
        (found, refusals, missing, configured_refusals)
    }
}

/// The installations of a program, the refusals of other versions' programs, the configured versions that cannot
/// supply it, and the refusals of each configured version's programs by its tool and version.
type Found = (
    Vec<Installation>,
    Vec<String>,
    Vec<String>,
    Vec<((String, String), String)>,
);

/// The package managers whose commands Corepack serves through its proxies.
const COREPACK_COMMANDS: [&str; 6] = ["pnpm", "pnpx", "yarn", "yarnpkg", "npm", "npx"];

/// Whether `path` is an entry of Corepack: a script in the `dist` directory of an installation named `corepack`,
/// wherever the installation stands, as `node_modules/corepack/dist/pnpm.js` or `/opt/corepack/dist/pnpm.js`.
fn within_corepack(path: &Path) -> bool {
    let parts: Vec<Component<'_>> = path.components().collect();
    parts.windows(3).any(|triple| {
        triple[0] == Component::Normal("corepack".as_ref())
            && triple[1] == Component::Normal("dist".as_ref())
            && matches!(triple[2], Component::Normal(_))
    })
}

/// Whether the package manager `name` at `path` resolves into Corepack's installation, whose proxies download a
/// package manager on demand. Another program is no proxy, and neither is an absent one. Every other failure of the
/// reading refuses the program with its reason.
pub fn corepack_proxy(path: &Path, name: &str) -> Result<bool, String> {
    if !COREPACK_COMMANDS.contains(&name) {
        return Ok(false);
    }
    match fs::canonicalize(path) {
        Ok(resolved) => Ok(within_corepack(&resolved)),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(err) => Err(format!("could not read {}: {err}", path.display())),
    }
}

/// Selects the installation of `name` that a trim runs from the root directory. A version that mise's global
/// configuration names is the operator's selection, so Suds selects it or refuses, also where mise lacks it.
/// Otherwise Suds selects the newest installed version that `serves` accepts, the first by its path among equals,
/// with what `serves` returned. The refusal names each version and why it cannot serve.
pub fn select<T>(
    listing: &Listing,
    name: &str,
    serves: &mut dyn FnMut(&Installation) -> Result<T, String>,
) -> Result<(Installation, T), String> {
    let (mut found, mut refusals, missing, configured_refusals) =
        listing.installations_with_configured(name);
    if !missing.is_empty() {
        return Err(format!(
            "mise's global configuration names {}",
            missing.join(", and ")
        ));
    }
    let active: Vec<Installation> = found.iter().filter(|found| found.active).cloned().collect();
    if !active.is_empty() {
        // One configured installation may export the program in more than one place, so only distinct versions
        // compete.
        let mut versions: Vec<(String, String)> = active
            .iter()
            .map(|found| (found.tool.clone(), found.version.clone()))
            .collect();
        versions.sort();
        versions.dedup();
        if versions.len() > 1 {
            let names: Vec<String> = versions
                .iter()
                .map(|(tool, version)| format!("{tool} {version}"))
                .collect();
            return Err(format!(
                "mise's global configuration names several installations of {name}: {}",
                names.join(", ")
            ));
        }
        // Exports of one version count in the order of their paths, like the selection's tie between equals.
        let mut active = active;
        active.sort_by(|a, b| a.program.cmp(&b.program));
        // The selected version's own refused programs keep their reasons beside those of the programs tried.
        let selected_key = (active[0].tool.clone(), active[0].version.clone());
        let mut reasons: Vec<String> = configured_refusals
            .into_iter()
            .filter(|(key, _)| *key == selected_key)
            .map(|(_, reason)| reason)
            .collect();
        for selected in &active {
            match serves(selected) {
                Ok(carried) => return Ok((selected.clone(), carried)),
                Err(reason) => reasons.push(reason),
            }
        }
        let every_unavailable = reasons.iter().all(|reason| reason.starts_with(UNAVAILABLE));
        let reason = format!(
            "{name} {}, which mise's global configuration names, cannot serve the store: {}",
            active[0].version,
            reasons.join("; ")
        );
        // The operator's selection that lacks a tool it needs leaves the store without one, and no other version
        // stands in.
        return Err(if every_unavailable {
            format!("{UNAVAILABLE}: {reason}")
        } else {
            reason
        });
    }
    // No configured version stands among the installations, so its refused programs count like any other.
    refusals.extend(configured_refusals.into_iter().map(|(_, reason)| reason));
    if found.is_empty() {
        if refusals.is_empty() {
            return Err(format!(
                "{UNAVAILABLE}: mise installed no version of {name}"
            ));
        }
        return Err(format!(
            "no installed version of {name} can serve the store: {}",
            refusals.join("; ")
        ));
    }
    found.sort_by(|a, b| {
        Version::parse(&b.version)
            .cmp(&Version::parse(&a.version))
            .then_with(|| a.program.cmp(&b.program))
    });
    // Where every candidate lacks a tool that it needs, such as a Node, the store has no capable tool at all.
    let mut every_unavailable = refusals.is_empty();
    for candidate in found {
        match serves(&candidate) {
            Ok(carried) => return Ok((candidate, carried)),
            Err(reason) => {
                every_unavailable &= reason.starts_with(UNAVAILABLE);
                refusals.push(format!("{name} {}: {reason}", candidate.version));
            }
        }
    }
    let reasons = refusals.join("; ");
    if every_unavailable {
        return Err(format!(
            "{UNAVAILABLE}: no installed version of {name} has what it needs: {reasons}"
        ));
    }
    Err(format!(
        "no installed version of {name} can serve the store: {reasons}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_corepack_only_in_its_installation() {
        assert!(within_corepack(Path::new(
            "/n/lib/node_modules/corepack/dist/pnpm.js"
        )));
        assert!(within_corepack(Path::new("/opt/corepack/dist/pnpm.js")));
        assert!(!within_corepack(Path::new(
            "/home/corepack/.local/bin/docker"
        )));
    }

    #[test]
    fn orders_versions_by_their_precedence() {
        let parse = Version::parse;
        assert!(parse("12.15.0") > parse("10.28.2"));
        assert!(parse("2.26.2") > parse("2.9.10"));
        assert!(parse("1.0.0") > parse("ref:main"));
        assert!(parse("12.0.0-rc.2") > parse("12.0.0-rc.1"));
        assert!(parse("12.0.0") > parse("12.0.0-rc.2"));
        assert_eq!(parse("1.2.3+7").cmp(&parse("1.2.3")), Ordering::Equal);
        assert!(!parse("4.4-rc1").at_least(&[4, 4]));
        assert!(parse("4.4").at_least(&[4, 4]));
        assert!(parse("v4.14.2").at_least(&[4, 4]));
        assert!(parse("1.25rc1") > parse("1.24.9"));
        assert!(parse("1.25.0") > parse("1.25rc1"));
        assert!(parse("3.14.0") > parse("3.14.0rc1"));
        assert!(parse("1.25rc10") > parse("1.25rc2"));
        assert!(parse("12.0.0-rc.10") > parse("12.0.0-rc.2"));
        // SemVer compares a hyphenated identifier by its text.
        assert!(parse("12.0.0-rc2") > parse("12.0.0-rc10"));
    }

    #[test]
    fn names_a_tool_by_its_short_name() {
        assert!(names_tool("aqua:pnpm/pnpm", "pnpm"));
        assert!(names_tool("npm:pnpm", "pnpm"));
        assert!(names_tool("node", "node"));
        assert!(!names_tool("go:golang.org/x/tools/cmd/stringer", "go"));
        assert!(names_tool("aqua:docker/cli", "docker"));
        assert!(!names_tool("aqua:pnpm/pnpm", "node"));
        assert_eq!(tool_of("pip"), "python");
        assert_eq!(tool_of("npm"), "node");
    }
}
