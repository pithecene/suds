//! The development profile: checkouts, their build state, and shared stores.
//!
//! Each class rests on proof from its ecosystem's own layout, and a name
//! alone proves none. The profile reads metadata, with one exception: the
//! `.git` file of a linked checkout, whose first line names its repository.
//! The profile changes nothing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::ahead::{Entry, Layout};
use crate::budget::{Budget, ExecutionOutcome};
use crate::inspection::ScanError;
use crate::model::{EntryKind, Measure, Platform, ReportStatus, TraversalError};
use crate::roots::normalize;
use crate::scan::{CapturedUnit, ScanDedup, SharedScan};
use crate::timestamp;

/// The schema tag of every development report.
pub const DEVELOPMENT_SCHEMA: &str = "suds.development/v1";

/// The longest `.git` file that the profile reads. A linked checkout's file
/// holds one line with a path.
pub(crate) const POINTER_LIMIT: u64 = 4096;

/// The program whose layout proves a class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ecosystem {
    Bazel,
    Cargo,
    Ccache,
    Cmake,
    Conan,
    Go,
    Lima,
    Mise,
    Node,
    Npm,
    Pip,
    Pnpm,
    Sccache,
    Uv,
    Vcpkg,
}

labels!(Ecosystem {
    Bazel => "bazel",
    Cargo => "cargo",
    Ccache => "ccache",
    Cmake => "cmake",
    Conan => "conan",
    Go => "go",
    Lima => "lima",
    Mise => "mise",
    Node => "node",
    Npm => "npm",
    Pip => "pip",
    Pnpm => "pnpm",
    Sccache => "sccache",
    Uv => "uv",
    Vcpkg => "vcpkg",
});

/// Whether a checkout holds its repository or borrows another checkout's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    /// The checkout's `.git` is a directory, so it holds the repository.
    Main,
    /// The checkout's `.git` is a file that names a main checkout's
    /// `worktrees` directory.
    Linked,
}

/// One directory of derived state beneath a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildState {
    pub path: PathBuf,
    pub ecosystem: Ecosystem,
    /// The directory without any checkout beneath it.
    pub measure: Measure,
    /// What the directory holds besides derived state.
    pub survey: Survey,
    /// Each repository beneath it that the build's own layout proves
    /// fetched. A removal asks Git whether each one holds work that no
    /// remote holds.
    pub repositories: Vec<PathBuf>,
}

/// What a directory of build state holds that a build does not regenerate,
/// and what the measurement could not see. A directory counts as derived
/// state as a whole only when every count is zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Survey {
    /// The directories beneath it that hold a `.git` entry and that no
    /// layout proves fetched. Each one is a checkout.
    pub checkouts_beneath: u64,
    /// The mount points beneath it, which the measurement did not enter.
    pub skipped_mount_count: u64,
    /// The entries beneath it that the measurement could not read.
    pub error_count: u64,
    /// The directories in it that belong to another user, whose entries the
    /// user who runs Suds cannot remove.
    #[serde(default)]
    pub foreign_directory_count: u64,
}

impl Survey {
    pub fn is_clear(&self) -> bool {
        *self == Survey::default()
    }
}

/// One checkout with the build state beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub path: PathBuf,
    pub kind: CheckoutKind,
    /// For a linked checkout, the main checkout that holds its repository.
    pub repository: Option<PathBuf>,
    /// The checkout without its build state and without any checkout
    /// beneath it.
    pub own: Measure,
    pub build_state: Vec<BuildState>,
}

/// The class of a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreClass {
    /// Content that every checkout of an ecosystem reads from one copy.
    SharedStore,
    /// Installed tools, each at the version that a pin names.
    Toolchain,
    /// A virtual machine's disk, on which a container engine runs. The
    /// disk holds the engine's volumes, so no build regenerates it.
    Machine,
}

/// What the profile found at a store's location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreStatus {
    /// The directory exists and holds its program's marker.
    Present,
    /// No directory exists at the location.
    Absent,
    /// A directory exists without its program's marker, so nothing proves
    /// that the program owns it.
    Unrecognized,
    /// Suds could not examine the location, or a symbolic link stands on
    /// its path beneath the home directory. The report's errors name the
    /// path.
    Unreadable,
}

/// One shared store or toolchain directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    pub id: String,
    pub class: StoreClass,
    pub ecosystem: Ecosystem,
    pub path: PathBuf,
    pub status: StoreStatus,
    pub measure: Measure,
    /// For a toolchain that a checkout fetched into its own tree, that
    /// checkout. A store at a program's own location has no owner.
    pub owner: Option<PathBuf>,
    /// The device and inode of the directory that the scan measured, where
    /// it stood, so a plan binds the directory that supplied the measure.
    pub identity: Option<(u64, u64)>,
    /// The device and inode of the store's first marker, where it is a
    /// directory, as npm's `_cacache` is.
    pub marker_identity: Option<(u64, u64)>,
}

/// The device and inode of the directory at `path`, without following a
/// link, or none where no directory stands there.
fn directory_identity(path: &Path) -> io::Result<Option<(u64, u64)>> {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(Some((metadata.dev(), metadata.ino()))),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// The identity of the directory at `path`, recording a failure of the
/// reading in `scan`, so a store whose identity is unknown states why.
fn recorded_identity(scan: &mut SharedScan, path: &Path) -> Option<(u64, u64)> {
    match directory_identity(path) {
        Ok(identity) => identity,
        Err(err) => {
            scan.record_error(path, &err);
            None
        }
    }
}

/// The flags that open a directory of a store's path for its identity alone. Linux opens a path and macOS a search,
/// and neither needs permission to list the directory. No started program inherits the descriptor.
fn search_flags() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    let base = OFlags::DIRECTORY | OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    {
        base | OFlags::PATH
    }
    #[cfg(target_os = "macos")]
    {
        base | OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        base | OFlags::RDONLY
    }
}

/// The device and inode of the directory that `descriptor` holds open.
fn opened_identity(descriptor: &std::os::fd::OwnedFd) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::File::from(descriptor.try_clone()?).metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

/// What one component of a store's path proved to be when its opening as a directory failed.
enum Refused {
    /// Nothing stands there.
    Absent,
    /// A symbolic link stands there.
    Link,
    /// Something other than a directory or a link stands there.
    Other,
}

/// Opens the component `name` beneath the open directory `parent` as a directory, without following a link.
fn open_component(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
) -> io::Result<Result<std::os::fd::OwnedFd, Refused>> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    match rustix::fs::openat(
        parent,
        name,
        search_flags() | OFlags::NOFOLLOW,
        Mode::empty(),
    ) {
        Ok(descriptor) => Ok(Ok(descriptor)),
        Err(rustix::io::Errno::NOENT) => Ok(Err(Refused::Absent)),
        // The opening refuses a link and a file alike, so a reading of the entry itself tells them apart.
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink => {
                    Ok(Err(Refused::Link))
                }
                Ok(_) => Ok(Err(Refused::Other)),
                Err(rustix::io::Errno::NOENT) => Ok(Err(Refused::Absent)),
                Err(err) => Err(err.into()),
            }
        }
        Err(err) => Err(err.into()),
    }
}

/// The error of a component that stands above the end of a path and is no directory.
fn not_a_directory() -> io::Error {
    io::Error::from_raw_os_error(rustix::io::Errno::NOTDIR.raw_os_error())
}

/// What one probe read: the store's identity where a directory stands there, and its marker's, or the failure of
/// the marker's reading alone.
#[derive(Debug)]
struct Probed {
    store: Option<(u64, u64)>,
    marker: io::Result<Option<(u64, u64)>>,
}

/// The identities of a store and its `marker`, read from directories that the probe opens one component at a time.
/// Beneath `home`, no opening follows a link, and a link refuses the probe as the walk refuses one. Elsewhere only
/// the store itself opens without following one. The marker opens beneath the opened store. Two probes are two
/// samples, not one snapshot.
fn probe_identities(
    store: &Path,
    marker: Option<&Path>,
    home: Option<&Path>,
) -> io::Result<Probed> {
    let root = rustix::fs::open("/", search_flags(), rustix::fs::Mode::empty())?;
    let root_identity = opened_identity(&root)?;
    probe_identities_between(store, marker, home, root_identity, &mut |_| {})
}

/// `probe_identities` against the filesystem root's identity `root`, which calls `opened` after each opening, so a
/// test changes the filesystem between two openings.
fn probe_identities_between(
    store: &Path,
    marker: Option<&Path>,
    home: Option<&Path>,
    root: (u64, u64),
    opened: &mut dyn FnMut(&Path),
) -> io::Result<Probed> {
    use rustix::fs::Mode;
    let nothing = || Probed {
        store: None,
        marker: Ok(None),
    };
    // A `..` names a directory through the one below it, which a link or a missing permission there may change. The
    // probe refuses the spelling anywhere in the path, so the store keeps its measure and binds no operation.
    if store
        .components()
        .any(|component| component == std::path::Component::ParentDir)
    {
        return Err(io::Error::other(format!(
            "{} names its store through `..`, so the probe reads no identity of it",
            store.display()
        )));
    }
    let beneath_home = home.filter(|home| store.starts_with(home) && store != *home);
    // Outside home the system resolves the parent, and the store itself opens without following a link.
    let (prefix, rest) = match beneath_home {
        Some(home) => (
            home.to_path_buf(),
            store.strip_prefix(home).unwrap_or(store).to_path_buf(),
        ),
        None => match (store.parent(), store.file_name()) {
            (Some(parent), Some(name)) => (parent.to_path_buf(), PathBuf::from(name)),
            // The root, or a path that ends in `..`, names no entry that the probe opens without following a link,
            // so nothing proves its identity, and no operation binds it.
            _ => {
                return Err(io::Error::other(format!(
                    "{} names no directory of its own, so the probe reads no identity of it",
                    store.display()
                )));
            }
        },
    };
    let mut descriptor = match rustix::fs::open(&prefix, search_flags(), Mode::empty()) {
        Ok(descriptor) => descriptor,
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => return Ok(nothing()),
        Err(err) => return Err(err.into()),
    };
    opened(&prefix);
    let components: Vec<_> = rest.components().collect();
    let mut walked = prefix;
    for (index, component) in components.iter().enumerate() {
        let last = index + 1 == components.len();
        let name = match component {
            std::path::Component::Normal(name) => *name,
            std::path::Component::CurDir => continue,
            _ => {
                return Err(io::Error::other(format!(
                    "{} names a component that the probe does not open",
                    store.display()
                )));
            }
        };
        walked.push(name);
        match open_component(&descriptor, name)? {
            Ok(next) => descriptor = next,
            Err(Refused::Absent) => return Ok(nothing()),
            Err(Refused::Link) if beneath_home.is_some() => {
                return Err(io::Error::other(format!(
                    "{} is a symbolic link on the store's path, and the inspection follows no symbolic link",
                    walked.display()
                )));
            }
            Err(Refused::Link) => return Ok(nothing()),
            Err(Refused::Other) if last => return Ok(nothing()),
            Err(Refused::Other) => return Err(not_a_directory()),
        }
        opened(&walked);
    }
    let store_identity = opened_identity(&descriptor)?;
    // The filesystem's root under any spelling proves no store, so no operation binds it.
    if root == store_identity {
        return Err(io::Error::other(format!(
            "{} is the filesystem's root, so the probe reads no identity of it",
            store.display()
        )));
    }
    let marker = match marker {
        Some(marker) => marker_beneath(&descriptor, marker.strip_prefix(store).unwrap_or(marker)),
        None => Ok(None),
    };
    Ok(Probed {
        store: Some(store_identity),
        marker,
    })
}

/// The identity of the marker at `relative` beneath the opened store `store`, opened without following a link. A
/// marker that is absent, a link, or no directory has none, and a component above it that is no directory fails the
/// reading.
fn marker_beneath(store: &std::os::fd::OwnedFd, relative: &Path) -> io::Result<Option<(u64, u64)>> {
    let components: Vec<_> = relative.components().collect();
    let mut descriptor = store.try_clone()?;
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            return Ok(None);
        };
        let last = index + 1 == components.len();
        match open_component(&descriptor, name)? {
            Ok(next) => descriptor = next,
            Err(Refused::Other) if !last => return Err(not_a_directory()),
            Err(_) => return Ok(None),
        }
    }
    opened_identity(&descriptor).map(Some)
}

/// What became of a directory's identity across a store's walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Across {
    /// The same directory, or none, stood before the walk and after it.
    Held(Option<(u64, u64)>),
    /// A different directory stood after the walk than before it.
    Replaced,
    /// A probe failed, so nothing proves the directory, and the scan records why.
    Unknown,
}

/// The identities of a store and of its first marker across the store's walk, and whether a probe that succeeded
/// contradicted what the walk found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WalkIdentities {
    store: Across,
    marker: Across,
    disagrees: bool,
}

/// What a store's walk reports beside its own result: whether it found the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WalkFound {
    present: bool,
}

/// Runs `walk` between two probes of the store and its `marker`. The scan records a probe's failure unless the walk
/// recorded the same failure at the store's path, so one refusal counts once and a distinct one still counts. A
/// reading counts only where the walk left the same directory standing.
fn walk_across_identities<T>(
    scan: &mut SharedScan,
    store: &Path,
    marker: Option<&Path>,
    home: Option<&Path>,
    walk: impl FnOnce(&mut SharedScan) -> (T, WalkFound),
) -> (T, WalkIdentities) {
    let before = probe_identities(store, marker, home);
    scan.watch(store);
    let (walked, found) = walk(scan);
    let walk_failures = scan.watched_failures();
    let after = probe_identities(store, marker, home);
    // Each probe's failure counts once by its kind and text, so a second probe that fails otherwise than the first
    // still states its own failure.
    let mut store_failures: Vec<io::Error> = Vec::new();
    let mut marker_failures: Vec<io::Error> = Vec::new();
    let keep = |failures: &mut Vec<io::Error>, err: io::Error| {
        let seen = failures
            .iter()
            .any(|kept| kept.kind() == err.kind() && kept.to_string() == err.to_string());
        if !seen {
            failures.push(err);
        }
    };
    let mut samples = |probed: io::Result<Probed>| match probed {
        Ok(probed) => {
            let marker_sample = match probed.marker {
                Ok(identity) => Some(identity),
                Err(err) => {
                    keep(&mut marker_failures, err);
                    None
                }
            };
            (Some(probed.store), marker_sample)
        }
        Err(err) => {
            keep(&mut store_failures, err);
            (None, None)
        }
    };
    let (store_before, marker_before) = samples(before);
    let (store_after, marker_after) = samples(after);
    let recorded_by_walk = |err: &io::Error| {
        walk_failures
            .iter()
            .any(|(kind, text)| *kind == err.kind() && *text == err.to_string())
    };
    for err in store_failures.iter().filter(|err| !recorded_by_walk(err)) {
        scan.record_error(store, err);
    }
    if let Some(marker) = marker {
        for err in &marker_failures {
            scan.record_error(marker, err);
        }
    }
    let across = |before: Option<Option<(u64, u64)>>, after: Option<Option<(u64, u64)>>| match (
        before, after,
    ) {
        (Some(before), Some(after)) if before == after => Across::Held(after),
        (Some(_), Some(_)) => Across::Replaced,
        _ => Across::Unknown,
    };
    // A probe that succeeded is evidence of its own, even where the other failed.
    let disagrees = [store_before, store_after]
        .iter()
        .flatten()
        .any(|sample| sample.is_some() != found.present);
    let identities = WalkIdentities {
        store: across(store_before, store_after),
        marker: across(marker_before, marker_after),
        disagrees,
    };
    (walked, identities)
}

/// The identity that a plan may bind for the directory at `path`, which
/// belongs to a store that `present` says the walk measured. A directory that
/// changed during the walk, or that no probe could read, binds nothing, and
/// the scan records a change.
fn settled_identity(
    scan: &mut SharedScan,
    path: &Path,
    present: bool,
    across: Across,
) -> Option<(u64, u64)> {
    match across {
        Across::Held(identity) if present => identity,
        Across::Held(_) | Across::Unknown => None,
        Across::Replaced => {
            scan.record_error(
                path,
                &io::Error::other(
                    "the directory changed during the store's walk, so the next pass measures it again",
                ),
            );
            None
        }
    }
}

/// Settles a store's walk: the identity of the store and of its marker that a plan may bind, and whether the store
/// changed, which withholds its completion. A store or marker that another directory replaced during the walk keeps
/// no measure of its own, and the next pass measures it again. So does a walk that disagrees with a probe, as when
/// a directory left and came back. The scan records each change once.
fn settle_walk(
    scan: &mut SharedScan,
    path: &Path,
    marker_path: Option<&Path>,
    present: bool,
    identities: WalkIdentities,
) -> Settled {
    let identity = settled_identity(scan, path, present, identities.store);
    // A marker that left with its whole store states no change of its own, since the store's states it.
    let marker_identity = match marker_path {
        Some(_) if identities.store == Across::Replaced => None,
        Some(marker) => settled_identity(scan, marker, present, identities.marker),
        None => None,
    };
    // A store that another directory replaced already states why, so its disagreement adds no error.
    if identities.disagrees && identities.store != Across::Replaced {
        scan.record_error(
            path,
            &io::Error::other(
                "the store's walk disagreed with its readings, so the next pass measures it again",
            ),
        );
    }
    let changed = identities.disagrees
        || identities.store == Across::Replaced
        || identities.marker == Across::Replaced;
    Settled {
        identity,
        marker_identity,
        changed,
    }
}

/// What a store's walk settled: the identities that a plan may bind, and whether the store changed.
struct Settled {
    identity: Option<(u64, u64)>,
    marker_identity: Option<(u64, u64)>,
    changed: bool,
}

/// One directory that the caller named as a place to look for checkouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub path: PathBuf,
    /// Whether the scan could measure the directory.
    pub measured: bool,
    /// Everything beneath the directory that belongs to no class.
    pub unclassified: Measure,
}

/// The lossless result of a development inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevelopmentScan {
    pub workspaces: Vec<Workspace>,
    pub checkouts: Vec<Checkout>,
    pub stores: Vec<Store>,
    pub outcome: ExecutionOutcome,
    pub entries_visited: u64,
    pub directories_deferred: u64,
    pub draining_workers: usize,
    pub skipped_mount_count: u64,
    pub error_count: u64,
    /// The first traversal errors, in traversal order.
    pub errors: Vec<ScanError>,
}

/// The process's home directory and the variables that locate each store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Environment {
    pub home: Option<PathBuf>,
    pub variables: HashMap<String, OsString>,
}

impl Environment {
    /// The environment of this process.
    pub fn of_process() -> Self {
        Environment {
            home: env::home_dir().filter(|home| home.is_absolute()),
            variables: env::vars_os()
                .filter_map(|(name, value)| Some((name.into_string().ok()?, value)))
                .collect(),
        }
    }

    /// The absolute path that `name` holds. A program ignores a relative
    /// path in these variables, and so does the profile.
    fn path(&self, name: &str) -> Option<PathBuf> {
        self.variables
            .get(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    fn home(&self, relative: &str) -> Option<PathBuf> {
        self.home.as_ref().map(|home| home.join(relative))
    }

    fn cache_home(&self) -> Option<PathBuf> {
        self.path("XDG_CACHE_HOME")
            .or_else(|| self.home(default_cache_home()))
    }

    fn data_home(&self) -> Option<PathBuf> {
        self.path("XDG_DATA_HOME")
            .or_else(|| self.home(".local/share"))
    }
}

#[cfg(target_os = "linux")]
fn default_cache_home() -> &'static str {
    ".cache"
}

#[cfg(target_os = "macos")]
fn default_cache_home() -> &'static str {
    "Library/Caches"
}

/// A store's identifier, its location, and the entry that proves its owner.
struct StoreSpec {
    id: &'static str,
    class: StoreClass,
    ecosystem: Ecosystem,
    path: Option<PathBuf>,
    /// The entries beneath the store that only its program writes. The
    /// store is its program's only when every one stands there, and a store
    /// without any is its program's by its location alone.
    markers: Vec<Marker>,
    /// Entries beneath the store of which at least one must stand, where
    /// releases of the program leave different ones. An empty list asks
    /// for none.
    any_marker: Vec<Marker>,
}

/// Each store at the location that its program documents: the program's own
/// variable first, and its default beneath the home directory otherwise.
fn store_specs(environment: &Environment) -> Vec<StoreSpec> {
    let shared = StoreClass::SharedStore;
    let go_path = environment
        .variables
        .get("GOPATH")
        .and_then(|value| env::split_paths(value).next())
        .filter(|path| path.is_absolute())
        .or_else(|| environment.home("go"));
    let cargo_home = environment
        .path("CARGO_HOME")
        .or_else(|| environment.home(".cargo"));
    // The store of pnpm lies beneath the program's home directory, which
    // `PNPM_HOME` names when the variable holds a path.
    let pnpm_data = environment.path("PNPM_HOME").or_else(|| {
        if cfg!(target_os = "macos") && environment.path("XDG_DATA_HOME").is_none() {
            environment.home("Library/pnpm")
        } else {
            environment.data_home().map(|data| data.join("pnpm"))
        }
    });
    let sccache = if cfg!(target_os = "macos") {
        environment.home("Library/Caches/Mozilla.sccache")
    } else {
        environment.cache_home().map(|cache| cache.join("sccache"))
    };
    // On every platform but Windows, macOS included, vcpkg and uv keep their
    // caches beneath `~/.cache` unless a variable names another directory.
    let xdg_cache = environment
        .path("XDG_CACHE_HOME")
        .or_else(|| environment.home(".cache"));
    let vcpkg_cache = xdg_cache.as_ref().map(|cache| cache.join("vcpkg/archives"));
    let uv_cache = xdg_cache.map(|cache| cache.join("uv"));
    // On macOS, pip keeps the system's own cache directory and reads no XDG
    // variable.
    let pip_cache = if cfg!(target_os = "macos") {
        environment.home("Library/Caches/pip")
    } else {
        environment.cache_home().map(|cache| cache.join("pip"))
    };
    // Bazel names its directory beneath the root after the user who runs
    // Bazel. On macOS the root lies beneath `/private/var/tmp`, which the
    // system owns, so the profile looks for the root on Linux alone.
    let bazel_user = environment
        .variables
        .get("USER")
        .and_then(|user| user.to_str())
        .filter(|user| !user.is_empty() && !user.contains('/'));
    let bazel_root = if cfg!(target_os = "linux") {
        bazel_user.and_then(|_| environment.home(".cache/bazel"))
    } else {
        None
    };
    vec![
        StoreSpec {
            id: "go.build-cache",
            class: shared,
            ecosystem: Ecosystem::Go,
            path: environment
                .path("GOCACHE")
                .or_else(|| environment.cache_home().map(|cache| cache.join("go-build"))),
            markers: vec![Marker::file("README")],
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "go.module-cache",
            class: shared,
            ecosystem: Ecosystem::Go,
            path: environment
                .path("GOMODCACHE")
                .or_else(|| go_path.map(|path| path.join("pkg/mod"))),
            markers: vec![Marker::dir("cache/download")],
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "cargo.registry",
            class: shared,
            ecosystem: Ecosystem::Cargo,
            path: cargo_home.map(|home| home.join("registry")),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "pnpm.store",
            class: shared,
            ecosystem: Ecosystem::Pnpm,
            path: pnpm_data.map(|data| data.join("store")),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "sccache.cache",
            class: shared,
            ecosystem: Ecosystem::Sccache,
            path: environment.path("SCCACHE_DIR").or(sccache),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "ccache.cache",
            class: shared,
            ecosystem: Ecosystem::Ccache,
            path: environment
                .path("CCACHE_DIR")
                .or_else(|| environment.cache_home().map(|cache| cache.join("ccache"))),
            markers: Vec::new(),
            // ccache tags each of its sixteen first-level directories, so one tag proves the layout, and a directory
            // that a variable names by mistake reads as unrecognized.
            any_marker: CCACHE_LEVELS
                .iter()
                .map(|level| Marker::file(&format!("{level}/CACHEDIR.TAG")))
                .collect(),
        },
        StoreSpec {
            id: "vcpkg.binary-cache",
            class: shared,
            ecosystem: Ecosystem::Vcpkg,
            path: environment
                .path("VCPKG_DEFAULT_BINARY_CACHE")
                .or(vcpkg_cache),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
        // Conan 2 records its packages in a database beneath `p`, and
        // Conan 1 kept no such file, so the database proves the layout that
        // `conan cache clean` trims.
        StoreSpec {
            id: "conan.cache",
            class: shared,
            ecosystem: Ecosystem::Conan,
            path: environment
                .path("CONAN_HOME")
                .or_else(|| environment.home(".conan2")),
            markers: vec![Marker::file("p/cache.sqlite3")],
            any_marker: Vec::new(),
        },
        // Other tools tag a cache directory too, so the tag proves uv's
        // cache only beside an entry of uv's own. A recent uv takes the lock
        // for each use, and an older one writes no lock but keeps its
        // unpacked archives in `archive-v0`, whose name every release shares.
        StoreSpec {
            id: "uv.cache",
            class: shared,
            ecosystem: Ecosystem::Uv,
            path: environment.path("UV_CACHE_DIR").or(uv_cache),
            markers: vec![Marker::file("CACHEDIR.TAG")],
            any_marker: vec![Marker::file(".lock"), Marker::dir("archive-v0")],
        },
        StoreSpec {
            id: "pip.cache",
            class: shared,
            ecosystem: Ecosystem::Pip,
            path: environment.path("PIP_CACHE_DIR").or(pip_cache),
            markers: vec![Marker::dir("http-v2")],
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "npm.cache",
            class: shared,
            ecosystem: Ecosystem::Npm,
            path: environment
                .path("npm_config_cache")
                .or_else(|| environment.home(".npm")),
            markers: vec![Marker::dir("_cacache")],
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "bazel.output-bases",
            class: shared,
            ecosystem: Ecosystem::Bazel,
            path: bazel_root,
            markers: bazel_user
                .map(|user| vec![Marker::dir(&format!("_bazel_{user}"))])
                .unwrap_or_default(),
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "lima.machines",
            class: StoreClass::Machine,
            ecosystem: Ecosystem::Lima,
            path: environment
                .path("LIMA_HOME")
                .or_else(|| environment.home(".lima")),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
        // Colima keeps its machines in a Lima directory of its own.
        StoreSpec {
            id: "colima.machines",
            class: StoreClass::Machine,
            ecosystem: Ecosystem::Lima,
            path: environment
                .path("COLIMA_HOME")
                .or_else(|| environment.home(".colima")),
            markers: vec![Marker::dir("_lima")],
            any_marker: Vec::new(),
        },
        StoreSpec {
            id: "mise.installs",
            class: StoreClass::Toolchain,
            ecosystem: Ecosystem::Mise,
            path: environment
                .path("MISE_DATA_DIR")
                .or_else(|| environment.data_home().map(|data| data.join("mise")))
                .map(|data| data.join("installs")),
            markers: Vec::new(),
            any_marker: Vec::new(),
        },
    ]
}

/// Whether `id` names one of the configured machine-wide stores in `store_specs`.
pub(crate) fn is_configured_store(id: &str) -> bool {
    matches!(
        id,
        "go.build-cache"
            | "go.module-cache"
            | "cargo.registry"
            | "pnpm.store"
            | "sccache.cache"
            | "ccache.cache"
            | "vcpkg.binary-cache"
            | "conan.cache"
            | "uv.cache"
            | "pip.cache"
            | "npm.cache"
            | "bazel.output-bases"
            | "lima.machines"
            | "colima.machines"
            | "mise.installs"
    )
}

/// The identity of the store directory at `path`, read as discovery reads it: beneath the home directory of
/// `environment`, no opening follows a link. A link there refuses the identity, as it refuses the walk.
pub(crate) fn store_identity(
    environment: &Environment,
    path: &Path,
) -> io::Result<Option<(u64, u64)>> {
    probe_identities(path, None, environment.home.as_deref()).map(|probed| probed.store)
}

/// The directory that discovery names for the store `id` under `environment`, or none where it names no directory.
pub fn store_path(environment: &Environment, id: &str) -> Option<PathBuf> {
    store_specs(environment)
        .into_iter()
        .find(|spec| spec.id == id)
        .and_then(|spec| spec.path)
}

/// Proves again that `path` has the layout that discovery requires of the store `id`: each of its markers stands, and
/// one of its alternative markers where it names any. Returns the identity of its first marker where that marker is a
/// directory, as discovery binds it, or none. A pending record carries no proof of its own, so a run that acts on one proves
/// the layout again rather than trust a directory that only kept its identity.
pub fn store_layout(
    environment: &Environment,
    id: &str,
    path: &Path,
    identity: Option<(u64, u64)>,
) -> Result<Option<(u64, u64)>, String> {
    let Some(spec) = store_specs(environment)
        .into_iter()
        .find(|spec| spec.id == id)
    else {
        return Err(format!("discovery knows no store {id}"));
    };
    layout_refusal(&spec.markers, &spec.any_marker, path, identity)
        .map_err(|err| format!("could not read the layout of {}: {err}", path.display()))?
}

/// The directory of each store that exists, without a measurement. An
/// audit of the arena needs each location and no size.
pub fn store_locations(environment: &Environment) -> Vec<PathBuf> {
    store_specs(environment)
        .into_iter()
        .filter_map(|spec| spec.path)
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .collect()
}

/// The first-level directories of a ccache store, each of which ccache tags as a cache directory.
const CCACHE_LEVELS: [&str; 16] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "a", "b", "c", "d", "e", "f",
];

/// What a directory's own layout proves about it.
enum Claim {
    Checkout(CheckoutKind, Option<PathBuf>),
    Build(Ecosystem),
    Toolchain(Ecosystem),
    /// A virtual machine of Lima, which Colima runs too.
    Machine,
}

fn is_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

fn is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// An entry beneath a store that only its program writes, by its path beneath the store and its kind.
struct Marker {
    path: String,
    directory: bool,
}

impl Marker {
    fn file(path: &str) -> Marker {
        Marker {
            path: path.to_owned(),
            directory: false,
        }
    }

    fn dir(path: &str) -> Marker {
        Marker {
            path: path.to_owned(),
            directory: true,
        }
    }

    /// Whether the marker stands beneath the opened store `store` with its kind. Each component of its path opens
    /// beneath the directory above it without following a link, and the last one is a file or a directory as the
    /// marker states: a symbolic link names an entry elsewhere, so it proves nothing about the store's own layout, and
    /// a directory replaced during the walk cannot lead it outside the store. An entry that Suds cannot read is an
    /// error, not a missing marker.
    /// Returns none where the marker does not stand, and otherwise the identity of a directory marker, read from the
    /// descriptor that the walk opened, or none for a file marker.
    fn stands(&self, store: &std::os::fd::OwnedFd) -> io::Result<Option<Option<(u64, u64)>>> {
        use rustix::fs::{AtFlags, FileType};
        let components: Vec<_> = Path::new(&self.path).components().collect();
        let mut descriptor = store.try_clone()?;
        for (position, component) in components.iter().enumerate() {
            let std::path::Component::Normal(name) = component else {
                return Ok(None);
            };
            let last = position + 1 == components.len();
            if last && !self.directory {
                return match rustix::fs::statat(&descriptor, *name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
                        Ok(Some(None))
                    }
                    Ok(_) | Err(rustix::io::Errno::NOENT) => Ok(None),
                    Err(err) => Err(err.into()),
                };
            }
            match open_component(&descriptor, name)? {
                Ok(next) => descriptor = next,
                Err(_) => return Ok(None),
            }
        }
        Ok(Some(Some(descriptor_identity(&descriptor)?)))
    }
}

/// The device and inode of the open file `descriptor`.
fn descriptor_identity(descriptor: &std::os::fd::OwnedFd) -> io::Result<(u64, u64)> {
    let stat = rustix::fs::fstat(descriptor)?;
    #[allow(clippy::unnecessary_cast)]
    Ok((stat.st_dev as u64, stat.st_ino as u64))
}

/// Why `path` lacks the layout of a store whose entries `markers` must all stand and one of `any_marker` where it names
/// any, or none where they prove it. An entry that Suds cannot read is an error.
fn layout_refusal(
    markers: &[Marker],
    any_marker: &[Marker],
    path: &Path,
    identity: Option<(u64, u64)>,
) -> io::Result<Result<Option<(u64, u64)>, String>> {
    // The markers open beneath the store's own descriptor, so a change of the path during the checks moves none of them
    // outside the store.
    let store = match rustix::fs::open(
        path,
        search_flags() | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::empty(),
    ) {
        Ok(store) => store,
        Err(rustix::io::Errno::NOENT) => {
            return Ok(Err(format!("{} does not exist", path.display())));
        }
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Ok(Err(format!("{} is no directory", path.display())));
        }
        Err(err) => return Err(err.into()),
    };
    // The proof holds for the directory that the plan measured alone, so another directory at the path refuses it.
    if identity.is_some_and(|identity| identity != descriptor_identity(&store).unwrap_or((0, 0))) {
        return Ok(Err(format!(
            "another directory stands at {} since the plan measured the store",
            path.display()
        )));
    }
    // The first marker's identity comes from the same walk that proves it, so a marker replaced after the walk cannot
    // lend its identity to the proof.
    let mut first_identity = None;
    for (position, marker) in markers.iter().enumerate() {
        match marker.stands(&store)? {
            None => {
                return Ok(Err(format!(
                    "{} lacks the store's marker {}",
                    path.display(),
                    marker.path
                )));
            }
            Some(identity) if position == 0 => first_identity = identity,
            Some(_) => {}
        }
    }
    if !any_marker.is_empty() {
        let mut found = false;
        for marker in any_marker {
            if marker.stands(&store)?.is_some() {
                found = true;
                break;
            }
        }
        if !found {
            return Ok(Err(format!(
                "{} holds none of the store's markers",
                path.display()
            )));
        }
    }
    Ok(Ok(first_identity))
}

/// Whether `own` has the layout of Go's build cache: its notice, its trim
/// record, and the first and the last of its 256 directories.
fn go_build_cache(own: &Layout<'_>) -> bool {
    own.file("README") && own.file("trim.txt") && own.dir("00") && own.dir("ff")
}

/// Whether `own` holds a virtual machine of Lima: its configuration beside
/// a disk, or a data disk that Lima keeps apart from a machine.
fn machine_at(own: &Layout<'_>) -> bool {
    (own.file("lima.yaml") && (own.file("diffdisk") || own.file("basedisk")))
        || own.file("datadisk")
}

/// Classifies the directory at `dir` by asking the filesystem for each
/// entry that its ecosystem writes.
fn claim_at(dir: &Path, in_checkout: bool) -> Option<Claim> {
    let beside = dir.parent().map(Layout::Asked);
    claim(dir, &Layout::Asked(dir), beside.as_ref(), in_checkout)
}

/// Classifies one directory of a traversal from the listings that the
/// traversal read.
fn claim_of(entry: &Entry<'_>, in_checkout: bool) -> Option<Claim> {
    claim(entry.path, &entry.own, Some(&entry.beside), in_checkout)
}

/// Classifies `dir` from the entries that its ecosystem writes: `own` is
/// what the directory holds, and `beside` is what its parent holds. Build
/// state has an owner, so the profile claims it only beneath a checkout.
fn claim(
    dir: &Path,
    own: &Layout<'_>,
    beside: Option<&Layout<'_>>,
    in_checkout: bool,
) -> Option<Claim> {
    // A vcpkg checkout holds a repository of its own, so its marker decides
    // before the `.git` entry.
    if own.file(".vcpkg-root") {
        return Some(Claim::Toolchain(Ecosystem::Vcpkg));
    }
    if machine_at(own) {
        return Some(Claim::Machine);
    }
    match own.entry(".git") {
        Some(EntryKind::Directory) => return Some(Claim::Checkout(CheckoutKind::Main, None)),
        Some(EntryKind::File) => {
            // A submodule's file names a `modules` directory, so the
            // submodule stays a part of its parent checkout.
            if let Some(repository) = linked_repository(dir, &dir.join(".git")) {
                return Some(Claim::Checkout(CheckoutKind::Linked, Some(repository)));
            }
        }
        _ => {}
    }
    if !in_checkout {
        return None;
    }
    let beside = beside?;
    let ecosystem = match dir.file_name()?.to_str() {
        Some("target") if own.file("CACHEDIR.TAG") && beside.file("Cargo.toml") => Ecosystem::Cargo,
        // A workspace's root may hold no manifest of its own, and each
        // package manager writes a state file into the directory.
        Some("node_modules")
            if beside.file("package.json")
                || beside.file("pnpm-workspace.yaml")
                || own.file(".modules.yaml")
                || own.file(".package-lock.json") =>
        {
            Ecosystem::Node
        }
        Some("vcpkg_installed") if beside.file("vcpkg.json") => Ecosystem::Vcpkg,
        _ if own.file("CMakeCache.txt") => Ecosystem::Cmake,
        // A project may point a cache into its own checkout, where each
        // checkout then fills a copy. The cache's program names it there.
        _ if go_build_cache(own)
            || (own.dir("cache") && is_dir(&dir.join("cache").join("download"))) =>
        {
            Ecosystem::Go
        }
        _ if own.dir("0") && {
            let first = dir.join("0");
            is_file(&first.join("CACHEDIR.TAG")) && is_file(&first.join("stats"))
        } =>
        {
            Ecosystem::Ccache
        }
        _ => return None,
    };
    Some(Claim::Build(ecosystem))
}

/// Whether the layout of `dir` proves a checkout, main or linked.
pub(crate) fn is_checkout(dir: &Path) -> bool {
    matches!(claim_at(dir, false), Some(Claim::Checkout(..)))
}

/// Each directory of build state beneath `checkout`, sharing an existing
/// execution `tracker` so entry budgets apply across multiple sibling scans.
pub(crate) fn build_states_with_tracker(
    checkout: &Path,
    tracker: Arc<crate::budget::BudgetTracker>,
) -> (Vec<BuildState>, u64, Option<ScanError>) {
    let mut scan = SharedScan::with_tracker(tracker);
    let claims = Arc::new(|entry: &Entry<'_>| claim_of(entry, true).is_some());
    let Some(bounded) = scan.measure(checkout, claims) else {
        return (
            Vec::new(),
            scan.error_count(),
            scan.errors().first().cloned(),
        );
    };
    let mut states = Vec::new();
    for dir in bounded.set_aside {
        if scan.is_stopped() {
            break;
        }
        if let Some(Claim::Build(ecosystem)) = claim_at(&dir, true) {
            let build = measure_build(&mut scan, &dir, ecosystem);
            states.push(BuildState {
                path: dir,
                ecosystem,
                measure: build.measure,
                survey: build.survey,
                repositories: build.fetched,
            });
        }
    }
    (states, scan.error_count(), scan.errors().first().cloned())
}

/// The ecosystem whose layout proves that `dir` is build state beneath a
/// checkout.
pub(crate) fn build_state_at(dir: &Path) -> Option<Ecosystem> {
    match claim_at(dir, true) {
        Some(Claim::Build(ecosystem)) => Some(ecosystem),
        _ => None,
    }
}

/// The ecosystem whose layout proves that `dir` is a toolchain that a
/// checkout fetched into its own tree.
pub(crate) fn toolchain_at(dir: &Path) -> Option<Ecosystem> {
    match claim_at(dir, true) {
        Some(Claim::Toolchain(ecosystem)) => Some(ecosystem),
        _ => None,
    }
}

/// The main checkout that the `.git` file of `dir` names, when the file
/// names an entry of that checkout's `worktrees` directory.
pub(crate) fn linked_repository(dir: &Path, git: &Path) -> Option<PathBuf> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(git)
        .ok()?;
    let mut text = String::new();
    file.take(POINTER_LIMIT).read_to_string(&mut text).ok()?;
    let pointer = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    let entry = normalize(&dir.join(pointer));
    let worktrees = entry.parent()?;
    let repository = worktrees.parent()?;
    if worktrees.file_name()? != "worktrees" || repository.file_name()? != ".git" {
        return None;
    }
    repository.parent().map(Path::to_path_buf)
}

/// One part of a scan in progress, handed over once the scan will change its figures no
/// more.
#[derive(Debug, Clone, Copy)]
pub enum Part<'a> {
    Workspace(&'a Workspace),
    Checkout(&'a Checkout),
    Store(&'a Store),
}

/// The listener of a scan in progress, or none.
type Listener<'r> = Option<&'r mut dyn FnMut(Part<'_>, u64)>;

/// Inspects each workspace for checkouts and then each store. The checkouts
/// come first, so a file that a checkout shares with a store through a hard
/// link counts toward the checkout, as `du` counts it there.
pub fn inspect(workspaces: &[PathBuf], environment: &Environment) -> DevelopmentScan {
    inspect_with_budget(workspaces, environment, Budget::default())
}

/// Like [`inspect`], and hands `report` each workspace, checkout, and store as its figures
/// become final, with the count of entries that the scan could not read so far. A window
/// can then draw the measurement while it runs. It returns the scan of [`inspect`].
pub fn inspect_reporting(
    workspaces: &[PathBuf],
    environment: &Environment,
    report: &mut dyn FnMut(Part<'_>, u64),
) -> DevelopmentScan {
    inspect_from(workspaces, environment, Budget::default(), Some(report))
}

/// Result of a bounded inspection slice, including completed and remaining
/// pending checkouts so multi-run maintenance reaches nested worktrees.
pub(crate) struct InspectSlice {
    pub scan: DevelopmentScan,
    pub completed_checkouts: Vec<PathBuf>,
    pub remaining_pending: Vec<PathBuf>,
    pub completed_stores: Vec<String>,
    pub remaining_stores: bool,
    pub workspaces_complete: bool,
    pub slice_capped: bool,
    pub committed_dedup: ScanDedup,
    pub shared_checkouts: HashSet<PathBuf>,
    pub shared_builds: HashSet<PathBuf>,
    /// The allocation evidence of each measurement of the slice, where the
    /// caller asked for its capture. The figures above keep their values.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the durable inventory reads the units, and this task's tests read them until it lands"
        )
    )]
    pub units: Vec<CapturedUnit>,
}

/// Cursor-resume inputs for [`inspect_with_tracker`].
pub(crate) struct SliceResume<'a> {
    pub skip_checkouts: &'a HashSet<PathBuf>,
    pub seed_pending: &'a [PathBuf],
    pub skip_stores: &'a HashSet<String>,
    pub skip_workspaces: bool,
    pub prior_machine_paths: &'a [PathBuf],
    pub prior_dedup: Option<ScanDedup>,
    pub scan_entry_cap: Option<u64>,
    /// Whether the slice captures each measurement's allocation evidence.
    pub capture: bool,
}

/// Like [`inspect`], governed by `budget`. An exhausted or cancelled budget
/// stops admitting new work and marks the scan incomplete.
pub fn inspect_with_budget(
    workspaces: &[PathBuf],
    environment: &Environment,
    budget: Budget,
) -> DevelopmentScan {
    inspect_from(workspaces, environment, budget, None)
}

/// The scan of [`inspect_with_budget`], with the listener of [`inspect_reporting`] or none.
fn inspect_from(
    workspaces: &[PathBuf],
    environment: &Environment,
    budget: Budget,
    report: Listener<'_>,
) -> DevelopmentScan {
    let tracker = crate::budget::BudgetTracker::new(budget);
    let empty_checkouts = HashSet::new();
    let empty_stores = HashSet::new();
    inspect_with_tracker(
        workspaces,
        environment,
        tracker,
        SliceResume {
            skip_checkouts: &empty_checkouts,
            seed_pending: &[],
            skip_stores: &empty_stores,
            skip_workspaces: false,
            prior_machine_paths: &[],
            prior_dedup: None,
            scan_entry_cap: None,
            capture: false,
        },
        report,
    )
    .scan
}

/// Inspects workspaces and stores sharing an existing `tracker`, resuming
/// cursor state in `resume` with transactional cross-slice deduplication. A `report` hears
/// of each part as its figures become final.
pub(crate) fn inspect_with_tracker(
    workspaces: &[PathBuf],
    environment: &Environment,
    tracker: Arc<crate::budget::BudgetTracker>,
    resume: SliceResume<'_>,
    mut report: Listener<'_>,
) -> InspectSlice {
    let SliceResume {
        skip_checkouts,
        seed_pending,
        skip_stores,
        skip_workspaces,
        prior_machine_paths,
        prior_dedup,
        scan_entry_cap,
        capture,
    } = resume;
    tracker.set_phase_entry_cap(scan_entry_cap);
    let mut scan =
        SharedScan::with_tracker_and_dedup(Arc::clone(&tracker), prior_dedup.unwrap_or_default());
    if capture {
        scan = scan.capturing();
    }
    let mut found = Found::default();
    let mut results = Vec::new();
    let mut completed_checkouts = Vec::new();
    let mut remaining_pending = Vec::new();
    let mut shared_checkouts = HashSet::new();
    let mut shared_builds = HashSet::new();
    // A walk measures each toolchain or machine that it meets inside a workspace or a
    // checkout, so the scan reports that store when the walk adds it.
    let mut stores_reported = 0;
    for path in seed_pending {
        if skip_checkouts.contains(path) {
            continue;
        }
        if let Some(claimed @ Claim::Checkout(..)) = claim_at(path, false) {
            found.take(&mut scan, path.clone(), claimed, None);
        }
    }
    let workspaces_complete = if skip_workspaces {
        false
    } else {
        let deferred_before_ws = scan.directories_deferred();
        for path in outermost(workspaces) {
            if scan.is_stopped() {
                results.push(Workspace {
                    path: path.clone(),
                    measured: false,
                    unclassified: Measure::default(),
                });
                if let (Some(report), Some(last)) = (report.as_mut(), results.last()) {
                    report(Part::Workspace(last), scan.error_count());
                }
                continue;
            }
            let mut workspace = Workspace {
                path: path.clone(),
                measured: true,
                unclassified: Measure::default(),
            };
            if let Some(claimed) = claim_at(path, false) {
                found.take(&mut scan, path.clone(), claimed, None);
                report_stores(
                    &mut report,
                    &found.stores,
                    &mut stores_reported,
                    scan.error_count(),
                );
            } else if let Some(bounded) =
                scan.measure(path, Arc::new(|entry| claim_of(entry, false).is_some()))
            {
                workspace.unclassified = bounded.measure;
                let mut set_aside = bounded.set_aside;
                set_aside.sort();
                for dir in set_aside {
                    if scan.is_stopped() {
                        break;
                    }
                    if let Some(claimed) = claim_at(&dir, false) {
                        found.take(&mut scan, dir, claimed, None);
                        report_stores(
                            &mut report,
                            &found.stores,
                            &mut stores_reported,
                            scan.error_count(),
                        );
                    }
                }
            } else {
                workspace.measured = false;
            }
            results.push(workspace);
            if let (Some(report), Some(last)) = (report.as_mut(), results.last()) {
                report(Part::Workspace(last), scan.error_count());
            }
        }
        let complete = !scan.is_stopped()
            && deferred_before_ws == scan.directories_deferred()
            && results.iter().all(|w| w.measured);
        if complete {
            scan.commit_dedup();
        } else {
            scan.discard_dedup();
        }
        complete
    };
    while let Some(mut checkout) = found.pending.pop_front() {
        if skip_checkouts.contains(&checkout.path) {
            continue;
        }
        if scan.is_stopped() {
            remaining_pending.push(checkout.path);
            break;
        }
        let deferred_before = scan.directories_deferred();
        let shared_before_checkout = scan.staged_insertions();
        let mut checkout_shared_builds = Vec::new();
        let mut checkout_complete = false;
        if let Some(bounded) = scan.measure(
            &checkout.path,
            Arc::new(|entry| claim_of(entry, true).is_some()),
        ) {
            checkout.own = bounded.measure;
            let mut set_aside = bounded.set_aside;
            set_aside.sort();
            for dir in set_aside {
                if scan.is_stopped() {
                    break;
                }
                match claim_at(&dir, true) {
                    Some(Claim::Build(ecosystem)) => {
                        // A repository that the build fetched belongs to
                        // the build. Any other one is a checkout, and the
                        // report lists it as one.
                        let shared_before_build = scan.staged_insertions();
                        let build = measure_build(&mut scan, &dir, ecosystem);
                        if scan.staged_insertions() > shared_before_build {
                            checkout_shared_builds.push(dir.clone());
                        }
                        let mut unproven = build.unproven;
                        unproven.sort();
                        for path in unproven {
                            if scan.is_stopped() {
                                break;
                            }
                            if let Some(claimed) = claim_at(&path, false) {
                                found.take(&mut scan, path, claimed, Some(&checkout.path));
                                report_stores(
                                    &mut report,
                                    &found.stores,
                                    &mut stores_reported,
                                    scan.error_count(),
                                );
                            }
                        }
                        checkout.build_state.push(BuildState {
                            path: dir,
                            ecosystem,
                            measure: build.measure,
                            survey: build.survey,
                            repositories: build.fetched,
                        });
                    }
                    Some(claimed) => {
                        found.take(&mut scan, dir, claimed, Some(&checkout.path));
                        report_stores(
                            &mut report,
                            &found.stores,
                            &mut stores_reported,
                            scan.error_count(),
                        );
                    }
                    None => {}
                }
            }
            checkout_complete =
                !scan.is_stopped() && deferred_before == scan.directories_deferred();
        }
        if checkout_complete {
            if scan.staged_insertions() > shared_before_checkout {
                shared_checkouts.insert(checkout.path.clone());
            }
            shared_builds.extend(checkout_shared_builds);
            scan.commit_dedup();
            completed_checkouts.push(checkout.path.clone());
        } else {
            scan.discard_dedup();
            // Retain unfinished checkouts so the next bounded run resumes them.
            remaining_pending.push(checkout.path.clone());
        }
        found.checkouts.push(checkout);
        if let (Some(report), Some(last)) = (report.as_mut(), found.checkouts.last()) {
            report(Part::Checkout(last), scan.error_count());
        }
        if scan.is_stopped() {
            break;
        }
    }
    for pending in found.pending {
        if !skip_checkouts.contains(&pending.path) {
            remaining_pending.push(pending.path);
        }
    }
    remaining_pending.sort();
    remaining_pending.dedup();
    remaining_pending.retain(|p| !completed_checkouts.contains(p));
    let mut completed_stores = Vec::new();
    let mut remaining_stores = !remaining_pending.is_empty() || scan.is_stopped();
    if !remaining_stores {
        for spec in store_specs(environment) {
            if skip_stores.contains(spec.id) {
                continue;
            }
            if scan.is_stopped() {
                remaining_stores = true;
                break;
            }
            let Some(path) = spec.path else {
                completed_stores.push(spec.id.to_owned());
                continue;
            };
            // A workspace may hold a machines directory, and the walk has then
            // counted each machine in it already.
            let counted =
                |store: &Store| store.class == StoreClass::Machine && store.path.starts_with(&path);
            let prior_counted = prior_machine_paths.iter().any(|p| p.starts_with(&path));
            if spec.class == StoreClass::Machine
                && (found.stores.iter().any(counted) || prior_counted)
            {
                completed_stores.push(spec.id.to_owned());
                continue;
            }
            let deferred_before = scan.directories_deferred();
            // A plan binds the store and its first marker, as npm's `_cacache`, so each must be the directory that
            // the walk measured.
            let marker_path = spec.markers.first().map(|marker| path.join(&marker.path));
            let (walked, identities) = walk_across_identities(
                &mut scan,
                &path,
                marker_path.as_deref(),
                environment.home.as_deref(),
                |scan| {
                    let examined = examine_store(&path, environment.home.as_deref());
                    if let Err(err) = &examined {
                        scan.record_error(&path, err);
                    }
                    let present = matches!(examined, Ok(true));
                    let measure = if present {
                        measure_whole(scan, &path)
                    } else {
                        Measure::default()
                    };
                    let found = WalkFound { present };
                    ((examined, measure), found)
                },
            );
            let (examined, measure) = walked;
            let present = matches!(examined, Ok(true));
            let Settled {
                identity,
                marker_identity,
                changed: replaced,
            } = settle_walk(
                &mut scan,
                &path,
                marker_path.as_deref(),
                present,
                identities,
            );
            let measure = if replaced {
                Measure::default()
            } else {
                measure
            };
            let status = if examined.is_err() || replaced {
                StoreStatus::Unreadable
            } else if !present {
                StoreStatus::Absent
            } else {
                match layout_refusal(&spec.markers, &spec.any_marker, &path, identity) {
                    Ok(Ok(_)) => StoreStatus::Present,
                    Ok(Err(_)) => StoreStatus::Unrecognized,
                    // A marker that Suds cannot read leaves the store unproven, and the error stands in the scan.
                    Err(err) => {
                        scan.record_error(&path, &err);
                        StoreStatus::Unreadable
                    }
                }
            };
            let store_complete =
                !replaced && !scan.is_stopped() && deferred_before == scan.directories_deferred();
            if store_complete {
                scan.commit_dedup();
                completed_stores.push(spec.id.to_owned());
            } else {
                scan.discard_dedup();
                remaining_stores = true;
            }
            found.stores.push(Store {
                id: spec.id.to_owned(),
                class: spec.class,
                ecosystem: spec.ecosystem,
                path,
                status,
                measure,
                owner: None,
                identity,
                marker_identity,
            });
            let errors = scan.error_count();
            report_stores(&mut report, &found.stores, &mut stores_reported, errors);
        }
    }
    // A scan that stopped early may hold a store that no report has handed over yet.
    let errors = scan.error_count();
    report_stores(&mut report, &found.stores, &mut stores_reported, errors);
    let slice_capped = tracker.is_phase_capped();
    let outcome = if slice_capped && scan.outcome().is_complete() {
        ExecutionOutcome::Exhausted
    } else {
        scan.outcome()
    };
    tracker.set_phase_entry_cap(None);
    let entries_visited = scan.entries_visited();
    let directories_deferred = scan.directories_deferred();
    let draining_workers = scan.draining_workers();
    let skipped_mount_count = scan.skipped_mount_count();
    let error_count = scan.error_count();
    let errors = scan.errors().to_vec();
    let units = scan.take_units();
    let committed_dedup = scan.into_committed_dedup();
    InspectSlice {
        scan: DevelopmentScan {
            workspaces: results,
            checkouts: found.checkouts,
            stores: found.stores,
            outcome,
            entries_visited,
            directories_deferred,
            draining_workers,
            skipped_mount_count,
            error_count,
            errors,
        },
        completed_checkouts,
        remaining_pending,
        completed_stores,
        remaining_stores,
        workspaces_complete,
        slice_capped,
        committed_dedup,
        shared_checkouts,
        shared_builds,
        units,
    }
}

/// Hands `report` each store that the scan added since the last call, with the count of
/// entries that the scan could not read so far.
fn report_stores(
    report: &mut Listener<'_>,
    stores: &[Store],
    reported: &mut usize,
    error_count: u64,
) {
    if let Some(report) = report.as_mut() {
        for store in &stores[*reported..] {
            report(Part::Store(store), error_count);
        }
    }
    *reported = stores.len();
}

/// The workspaces that lie beneath no other workspace, in their given
/// order and without a repeat. An outer workspace covers each one beneath
/// it, so a second traversal would count the same entries again.
pub(crate) fn outermost(workspaces: &[PathBuf]) -> Vec<&PathBuf> {
    let mut kept: Vec<&PathBuf> = Vec::new();
    for path in workspaces {
        let covered = workspaces
            .iter()
            .any(|other| other != path && path.starts_with(other));
        if !covered && !kept.contains(&path) {
            kept.push(path);
        }
    }
    kept
}

/// Whether a directory exists at a store's location. The function examines
/// each component beneath the home directory without following a link, as
/// the storage profile examines its default roots. A link there would lead
/// the measurement outside the location that the program documents.
fn examine_store(path: &Path, home: Option<&Path>) -> io::Result<bool> {
    let mut examined = match home {
        Some(home) if path.starts_with(home) => home.to_path_buf(),
        _ => PathBuf::new(),
    };
    let beneath = path.strip_prefix(&examined).unwrap_or(path);
    for component in beneath.components() {
        examined.push(component);
        let meta = match fs::symlink_metadata(&examined) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() && home.is_some_and(|home| path.starts_with(home)) {
            return Err(io::Error::other(format!(
                "{} is a symbolic link on the store's path, and the inspection follows no symbolic link",
                examined.display()
            )));
        }
    }
    fs::symlink_metadata(path).map(|meta| meta.is_dir())
}

/// What a measurement of build state found. The `fetched` repositories are
/// those that the build's own layout proves fetched. The measurement set
/// aside each `unproven` one, which is a checkout.
struct BuildMeasure {
    measure: Measure,
    survey: Survey,
    fetched: Vec<PathBuf>,
    unproven: Vec<PathBuf>,
}

/// Whether the layout of `ecosystem` proves that its build fetched the
/// repository at `dir` beneath the build state at `build`. CMake clones a
/// dependency into `_deps/<name>-src` and keeps its own bookkeeping beside
/// it in `_deps/<name>-subbuild`. No other layout proves a fetch.
fn fetched_by(ecosystem: Ecosystem, build: &Path, dir: &Path) -> bool {
    if ecosystem != Ecosystem::Cmake {
        return false;
    }
    let name = dir.file_name().and_then(|name| name.to_str());
    let (Some(parent), Some(name)) = (dir.parent(), name) else {
        return false;
    };
    let Some(dependency) = name.strip_suffix("-src") else {
        return false;
    };
    parent == build.join("_deps")
        && fs::symlink_metadata(parent.join(format!("{dependency}-subbuild")))
            .is_ok_and(|meta| meta.is_dir())
}

/// Whether the entry is a directory with a `.git` entry of any kind.
fn holds_repository(entry: &Entry<'_>) -> bool {
    entry.kind == EntryKind::Directory && entry.own.entry(".git").is_some()
}

/// Measures one directory of build state and surveys it. A repository that
/// the build fetched counts toward the measure. Any other directory with a
/// `.git` entry is a checkout, so the measurement sets it aside.
fn measure_build(scan: &mut SharedScan, path: &Path, ecosystem: Ecosystem) -> BuildMeasure {
    let (mounts, errors) = (scan.skipped_mount_count(), scan.error_count());
    let foreign = scan.foreign_directory_count();
    let mut fetched = Vec::new();
    let build = path.to_path_buf();
    let bounded = scan.measure_with(
        path,
        Arc::new(move |entry| {
            holds_repository(entry) && !fetched_by(ecosystem, &build, entry.path)
        }),
        &mut |entry| {
            if holds_repository(entry) && fetched_by(ecosystem, path, entry.path) {
                fetched.push(entry.path.to_path_buf());
            }
        },
    );
    let (measure, unproven) = bounded.map_or_else(Default::default, |bounded| {
        (bounded.measure, bounded.set_aside)
    });
    let survey = Survey {
        checkouts_beneath: u64::try_from(unproven.len()).unwrap_or(u64::MAX),
        skipped_mount_count: scan.skipped_mount_count().saturating_sub(mounts),
        error_count: scan.error_count().saturating_sub(errors),
        foreign_directory_count: scan.foreign_directory_count().saturating_sub(foreign),
    };
    BuildMeasure {
        measure,
        survey,
        fetched,
        unproven,
    }
}

/// Measures and surveys the build state at `path` sharing `scan`, so that a
/// removal or seed can verify the directory within its execution budget. The
/// result names each repository that the build fetched.
pub(crate) fn survey_build_state_with(
    path: &Path,
    ecosystem: Ecosystem,
    scan: &mut SharedScan,
) -> (Measure, Survey, Vec<PathBuf>) {
    let found = measure_build(scan, path, ecosystem);
    (found.measure, found.survey, found.fetched)
}

/// Measures the tree at `path` in a scan of its own. The result counts the
/// mount points and the unreadable entries beneath it, and it names each
/// directory beneath it that holds a `.git` entry.
pub(crate) fn survey_tree(path: &Path) -> (Measure, Survey, Vec<PathBuf>) {
    survey_tree_with(path, &mut SharedScan::default(), &mut |_, _| {})
}

pub(crate) fn survey_tree_with(
    path: &Path,
    scan: &mut SharedScan,
    visit: &mut dyn FnMut(&Path, EntryKind),
) -> (Measure, Survey, Vec<PathBuf>) {
    let mut repositories = Vec::new();
    let bounded = scan.measure_with(path, Arc::new(|_| false), &mut |entry| {
        if holds_repository(entry) {
            repositories.push(entry.path.to_path_buf());
        }
        visit(entry.path, entry.kind);
    });
    let survey = Survey {
        checkouts_beneath: 0,
        skipped_mount_count: scan.skipped_mount_count(),
        error_count: scan.error_count(),
        foreign_directory_count: scan.foreign_directory_count(),
    };
    let measure = bounded.map_or_else(Measure::default, |bounded| bounded.measure);
    (measure, survey, repositories)
}

fn measure_whole(scan: &mut SharedScan, path: &Path) -> Measure {
    scan.measure(path, Arc::new(|_| false))
        .map(|bounded| bounded.measure)
        .unwrap_or_default()
}

/// The classified directories that an inspection has found so far.
#[derive(Default)]
struct Found {
    /// The checkouts that await their measurement.
    pending: VecDeque<Checkout>,
    /// The path of each checkout that the inspection has queued, so that no
    /// second route to a checkout measures it again.
    seen: HashSet<PathBuf>,
    checkouts: Vec<Checkout>,
    stores: Vec<Store>,
}

impl Found {
    /// Records what `claimed` found at `path`. The `owner` is the checkout
    /// whose tree holds the path, or none beneath a workspace alone.
    fn take(&mut self, scan: &mut SharedScan, path: PathBuf, claimed: Claim, owner: Option<&Path>) {
        match claimed {
            Claim::Checkout(kind, repository) => {
                if self.seen.insert(path.clone()) {
                    self.pending.push_back(Checkout {
                        path,
                        kind,
                        repository,
                        own: Measure::default(),
                        build_state: Vec::new(),
                    });
                }
            }
            Claim::Toolchain(ecosystem) => {
                let measure = measure_whole(scan, &path);
                let identity = recorded_identity(scan, &path);
                self.stores.push(Store {
                    id: format!("{}.checkout", ecosystem.label()),
                    class: StoreClass::Toolchain,
                    ecosystem,
                    path,
                    status: StoreStatus::Present,
                    measure,
                    owner: owner.map(Path::to_path_buf),
                    identity,
                    marker_identity: None,
                });
            }
            Claim::Machine => {
                let measure = measure_whole(scan, &path);
                let identity = recorded_identity(scan, &path);
                self.stores.push(Store {
                    id: "lima.machine".to_owned(),
                    class: StoreClass::Machine,
                    ecosystem: Ecosystem::Lima,
                    path,
                    status: StoreStatus::Present,
                    measure,
                    owner: owner.map(Path::to_path_buf),
                    identity,
                    marker_identity: None,
                });
            }
            // Build state outside a checkout has no owner, so the profile
            // leaves it unclassified.
            Claim::Build(_) => {}
        }
    }
}

/// One run of `suds inspect --profile development`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevelopmentReport {
    pub schema: String,
    pub platform: Platform,
    /// The time at which the run started, in RFC 3339 form and UTC.
    pub observed_at: String,
    pub status: ReportStatus,
    pub totals: Totals,
    pub workspaces: Vec<WorkspaceResult>,
    pub checkouts: Vec<CheckoutResult>,
    pub stores: Vec<StoreResult>,
    pub skipped_mount_count: u64,
    pub error_count: u64,
    /// The first traversal errors, in traversal order.
    pub errors: Vec<TraversalError>,
}

/// The allocated bytes of each class.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub main_checkouts: ClassTotal,
    pub linked_checkouts: ClassTotal,
    /// The build state beneath every checkout. The checkout totals leave it
    /// out.
    pub build_state: ClassTotal,
    pub shared_stores: ClassTotal,
    pub toolchains: ClassTotal,
    /// The virtual machines' disks, beneath a checkout or beside the stores.
    #[serde(default)]
    pub machines: ClassTotal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassTotal {
    pub count: u64,
    pub allocated_bytes: u64,
    pub logical_bytes: u64,
}

impl ClassTotal {
    fn add(&mut self, measure: &Measure) {
        self.count = self.count.saturating_add(1);
        self.allocated_bytes = self.allocated_bytes.saturating_add(measure.allocated_bytes);
        self.logical_bytes = self.logical_bytes.saturating_add(measure.logical_bytes);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceResult {
    pub path: String,
    pub measured: bool,
    pub unclassified: Measure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutResult {
    pub path: String,
    pub kind: CheckoutKind,
    pub repository: Option<String>,
    pub own: Measure,
    pub build_state: Vec<BuildStateResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildStateResult {
    pub path: String,
    pub ecosystem: Ecosystem,
    #[serde(flatten)]
    pub measure: Measure,
    #[serde(flatten)]
    pub survey: Survey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreResult {
    pub id: String,
    pub class: StoreClass,
    pub ecosystem: Ecosystem,
    pub path: String,
    pub status: StoreStatus,
    /// For a toolchain that a checkout fetched into its own tree, that
    /// checkout.
    pub owner: Option<String>,
    #[serde(flatten)]
    pub measure: Measure,
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Converts a scan to its report. Only this conversion replaces a path's
/// invalid sequences, so a displayed path never names a file.
pub fn build_report(scan: &DevelopmentScan, observed_at: i64) -> DevelopmentReport {
    let mut totals = Totals::default();
    for checkout in &scan.checkouts {
        match checkout.kind {
            CheckoutKind::Main => totals.main_checkouts.add(&checkout.own),
            CheckoutKind::Linked => totals.linked_checkouts.add(&checkout.own),
        }
        for build in &checkout.build_state {
            totals.build_state.add(&build.measure);
        }
    }
    for store in &scan.stores {
        if matches!(store.status, StoreStatus::Absent | StoreStatus::Unreadable) {
            continue;
        }
        match store.class {
            StoreClass::SharedStore => totals.shared_stores.add(&store.measure),
            StoreClass::Toolchain => totals.toolchains.add(&store.measure),
            StoreClass::Machine => totals.machines.add(&store.measure),
        }
    }
    let complete = scan.outcome.is_complete()
        && scan.error_count == 0
        && scan.workspaces.iter().all(|w| w.measured);
    DevelopmentReport {
        schema: DEVELOPMENT_SCHEMA.to_owned(),
        platform: Platform {
            os: env::consts::OS.to_owned(),
            arch: env::consts::ARCH.to_owned(),
        },
        observed_at: timestamp::format_utc(observed_at),
        status: if complete {
            ReportStatus::Complete
        } else {
            ReportStatus::Partial
        },
        totals,
        workspaces: scan
            .workspaces
            .iter()
            .map(|workspace| WorkspaceResult {
                path: display(&workspace.path),
                measured: workspace.measured,
                unclassified: workspace.unclassified.clone(),
            })
            .collect(),
        checkouts: scan
            .checkouts
            .iter()
            .map(|checkout| CheckoutResult {
                path: display(&checkout.path),
                kind: checkout.kind,
                repository: checkout.repository.as_deref().map(display),
                own: checkout.own.clone(),
                build_state: checkout
                    .build_state
                    .iter()
                    .map(|build| BuildStateResult {
                        path: display(&build.path),
                        ecosystem: build.ecosystem,
                        measure: build.measure.clone(),
                        survey: build.survey,
                    })
                    .collect(),
            })
            .collect(),
        stores: scan
            .stores
            .iter()
            .map(|store| StoreResult {
                id: store.id.clone(),
                class: store.class,
                ecosystem: store.ecosystem,
                path: display(&store.path),
                status: store.status,
                owner: store.owner.as_deref().map(display),
                measure: store.measure.clone(),
            })
            .collect(),
        skipped_mount_count: scan.skipped_mount_count,
        error_count: scan.error_count,
        errors: scan
            .errors
            .iter()
            .map(|error| TraversalError {
                path: display(&error.path),
                kind: error.kind,
                message: error.message.clone(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use tempfile::TempDir;

    use super::{
        Across, Budget, Environment, Part, WalkFound, WalkIdentities, Workspace,
        directory_identity, inspect_from, probe_identities, probe_identities_between, settle_walk,
        settled_identity, walk_across_identities,
    };
    use crate::scan::SharedScan;
    use std::io;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_cancelled_scan_reports_each_workspace_that_it_skips() {
        let temp = TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspaces = [root.join("one"), root.join("two")];
        for workspace in &workspaces {
            fs::create_dir_all(workspace).unwrap();
        }
        let environment = Environment {
            home: Some(root.join("home")),
            ..Environment::default()
        };
        let budget = Budget {
            cancel: Arc::new(AtomicBool::new(true)),
            ..Budget::default()
        };
        let mut reported: Vec<Workspace> = Vec::new();
        let mut listener = |part: Part<'_>, _errors: u64| {
            if let Part::Workspace(workspace) = part {
                reported.push(workspace.clone());
            }
        };
        let scan = inspect_from(&workspaces, &environment, budget, Some(&mut listener));
        assert_eq!(scan.workspaces.len(), 2);
        assert!(scan.workspaces.iter().all(|workspace| !workspace.measured));
        assert_eq!(reported, scan.workspaces);
    }

    /// An npm store and its `_cacache` in a directory of the test's own, after
    /// a walk that `change` performs on the store and its marker.
    struct Walked {
        _directory: TempDir,
        store: PathBuf,
        marker: PathBuf,
        scan: SharedScan,
        identities: WalkIdentities,
    }

    fn walked_npm_store(change: impl FnOnce(&Path, &Path)) -> Walked {
        let directory = TempDir::new().unwrap();
        let store = directory.path().join("npm");
        let marker = store.join("_cacache");
        fs::create_dir_all(&marker).unwrap();
        let mut scan = SharedScan::default();
        let ((), identities) =
            walk_across_identities(&mut scan, &store, Some(&marker), None, |_scan| {
                change(&store, &marker);
                ((), WalkFound { present: true })
            });
        Walked {
            _directory: directory,
            store,
            marker,
            scan,
            identities,
        }
    }

    /// A store whose marker, as npm's `_cacache`, another directory replaces
    /// during the walk binds no marker, so no plan binds an unmeasured
    /// directory.
    #[test]
    fn a_marker_replaced_during_the_walk_binds_nothing() {
        let mut walked = walked_npm_store(|store, marker| {
            fs::rename(marker, store.join("_cacache.measured")).unwrap();
            fs::create_dir(marker).unwrap();
        });
        let store_identity = directory_identity(&walked.store).unwrap();
        assert_eq!(walked.identities.store, Across::Held(store_identity));
        assert_eq!(walked.identities.marker, Across::Replaced);
        let marker = walked.marker.clone();
        let settled = settled_identity(&mut walked.scan, &marker, true, walked.identities.marker);
        assert_eq!(settled, None);
        assert!(
            walked
                .scan
                .errors()
                .iter()
                .any(|error| error.path == marker)
        );
    }

    /// A store that another directory replaces during its walk binds nothing.
    #[test]
    fn a_store_replaced_during_the_walk_binds_nothing() {
        let mut walked = walked_npm_store(|store, marker| {
            fs::rename(store, store.with_file_name("npm.measured")).unwrap();
            fs::create_dir_all(marker).unwrap();
        });
        assert_eq!(walked.identities.store, Across::Replaced);
        assert_eq!(walked.identities.marker, Across::Replaced);
        let store = walked.store.clone();
        let settled = settled_identity(&mut walked.scan, &store, true, walked.identities.store);
        assert_eq!(settled, None);
        assert!(walked.scan.errors().iter().any(|error| error.path == store));
    }

    /// A link in the store's place leads no marker reading through it, and a
    /// file there records no error.
    #[test]
    fn a_store_that_is_no_directory_reads_no_marker() {
        let directory = TempDir::new().unwrap();
        let target = directory.path().join("target");
        fs::create_dir_all(target.join("_cacache")).unwrap();
        let link = directory.path().join("npm");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let file = directory.path().join("file");
        fs::write(&file, "").unwrap();
        for store in [link, file] {
            let mut scan = SharedScan::default();
            let marker = store.join("_cacache");
            let ((), identities) =
                walk_across_identities(&mut scan, &store, Some(&marker), None, |_scan| {
                    ((), WalkFound { present: false })
                });
            assert_eq!(identities.store, Across::Held(None));
            assert_eq!(identities.marker, Across::Held(None));
            assert!(scan.errors().is_empty(), "{:?}", scan.errors());
        }
    }

    /// A link above the store beneath home leads no reading of the store or
    /// its marker through it, and the scan records the refusal.
    #[test]
    fn a_link_above_the_store_leads_no_reading() {
        let directory = TempDir::new().unwrap();
        let home = directory.path().join("home");
        let target = directory.path().join("target");
        fs::create_dir_all(target.join("cache/_cacache")).unwrap();
        fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(&target, home.join("linked")).unwrap();
        let store = home.join("linked/cache");
        let marker = store.join("_cacache");
        let mut scan = SharedScan::default();
        let ((), identities) =
            walk_across_identities(&mut scan, &store, Some(&marker), Some(&home), |_scan| {
                ((), WalkFound { present: false })
            });
        assert_eq!(identities.store, Across::Unknown);
        assert_eq!(identities.marker, Across::Unknown);
        assert!(
            scan.errors().iter().any(|error| error.path == store),
            "{:?}",
            scan.errors()
        );
    }

    /// A store and marker that stand through the walk bind the directories
    /// that the walk measured.
    #[test]
    fn a_store_that_stands_through_the_walk_binds_its_marker() {
        let mut walked = walked_npm_store(|_store, _marker| ());
        let marker_identity = directory_identity(&walked.marker).unwrap();
        assert!(marker_identity.is_some());
        assert_eq!(walked.identities.marker, Across::Held(marker_identity));
        let marker = walked.marker.clone();
        let settled = settled_identity(&mut walked.scan, &marker, true, walked.identities.marker);
        assert_eq!(settled, marker_identity);
        assert!(walked.scan.errors().is_empty());
    }

    /// A home with `a/npm/_cacache`, and an outside directory of the same shape whose directories differ.
    struct Substitution {
        _directory: TempDir,
        home: PathBuf,
        outside: PathBuf,
    }

    fn substitution() -> Substitution {
        let directory = TempDir::new().unwrap();
        let root = fs::canonicalize(directory.path()).unwrap();
        let home = root.join("home");
        let outside = root.join("outside");
        fs::create_dir_all(home.join("a/npm/_cacache")).unwrap();
        fs::create_dir_all(outside.join("a/npm/_cacache")).unwrap();
        Substitution {
            _directory: directory,
            home,
            outside,
        }
    }

    fn identity(path: &Path) -> Option<(u64, u64)> {
        directory_identity(path).unwrap()
    }

    /// The identity of the filesystem's root, as the probe compares it.
    fn root_identity() -> (u64, u64) {
        identity(Path::new("/")).unwrap()
    }

    /// A link that replaces an opened ancestor beneath home leads no reading elsewhere. The probe reads through the
    /// opened directory, and the next probe refuses the link.
    #[test]
    fn an_ancestor_replaced_after_its_opening_leads_no_reading_elsewhere() {
        let fixture = substitution();
        let ancestor = fixture.home.join("a");
        let store = ancestor.join("npm");
        let marker = store.join("_cacache");
        let (original_store, original_marker) = (identity(&store), identity(&marker));
        let moved = fixture.home.join("a.moved");
        let probed = probe_identities_between(
            &store,
            Some(&marker),
            Some(&fixture.home),
            root_identity(),
            &mut |opened| {
                if opened == ancestor {
                    fs::rename(&ancestor, &moved).unwrap();
                    std::os::unix::fs::symlink(fixture.outside.join("a"), &ancestor).unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(
            (probed.store, probed.marker.unwrap()),
            (original_store, original_marker)
        );
        assert_ne!(original_store, identity(&fixture.outside.join("a/npm")));
        let refused = probe_identities(&store, Some(&marker), Some(&fixture.home));
        assert!(refused.is_err(), "{refused:?}");
    }

    /// A store that a link replaces after the probe opened it keeps its marker: the probe resolves the marker beneath
    /// the opened store, never through the path.
    #[test]
    fn a_store_replaced_after_its_opening_keeps_its_own_marker() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let marker = store.join("_cacache");
        let original_marker = identity(&marker);
        let probed = probe_identities_between(
            &store,
            Some(&marker),
            Some(&fixture.home),
            root_identity(),
            &mut |opened| {
                if opened == store {
                    fs::rename(&store, fixture.home.join("a/npm.moved")).unwrap();
                    std::os::unix::fs::symlink(fixture.outside.join("a/npm"), &store).unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(probed.marker.unwrap(), original_marker);
        assert_ne!(
            original_marker,
            identity(&fixture.outside.join("a/npm/_cacache"))
        );
    }

    /// A marker that a link replaces before the probe reads it has no identity, so the probe follows no link to
    /// another cache.
    #[test]
    fn a_marker_replaced_by_a_link_has_no_identity() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let marker = store.join("_cacache");
        let probed = probe_identities_between(
            &store,
            Some(&marker),
            Some(&fixture.home),
            root_identity(),
            &mut |opened| {
                if opened == store {
                    fs::rename(&marker, store.join("_cacache.moved")).unwrap();
                    std::os::unix::fs::symlink(fixture.outside.join("a/npm/_cacache"), &marker)
                        .unwrap();
                }
            },
        )
        .unwrap();
        assert_eq!(
            (probed.store, probed.marker.unwrap()),
            (identity(&store), None)
        );
    }

    /// The probe reads the identities that the path names where nothing changes, refuses a link beneath home,
    /// opens a store outside home through its resolved parent, and reads no identity of a file.
    #[test]
    fn the_probe_reads_a_plain_path_and_refuses_a_link_beneath_home() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let marker = store.join("_cacache");
        let probed = probe_identities(&store, Some(&marker), Some(&fixture.home)).unwrap();
        let marker_identity = probed.marker.unwrap();
        assert_eq!(
            (probed.store, marker_identity),
            (identity(&store), identity(&marker))
        );
        assert!(marker_identity.is_some());

        std::os::unix::fs::symlink(&store, fixture.home.join("linked")).unwrap();
        let linked = fixture.home.join("linked");
        let refused =
            probe_identities(&linked, Some(&linked.join("_cacache")), Some(&fixture.home));
        assert!(refused.is_err(), "{refused:?}");

        let elsewhere = fixture.outside.join("through");
        std::os::unix::fs::symlink(fixture.outside.join("a"), &elsewhere).unwrap();
        let outside_store = elsewhere.join("npm");
        let probed = probe_identities(&outside_store, None, Some(&fixture.home)).unwrap();
        assert_eq!(probed.store, identity(&fixture.outside.join("a/npm")));

        let file = fixture.home.join("file");
        fs::write(&file, "").unwrap();
        let probed =
            probe_identities(&file, Some(&file.join("_cacache")), Some(&fixture.home)).unwrap();
        assert_eq!((probed.store, probed.marker.unwrap()), (None, None));
    }

    /// A store's path that climbs by `..`, beneath home or above it, refuses the probe, so the store binds no
    /// operation.
    #[test]
    fn the_probe_refuses_a_parent_component() {
        let fixture = substitution();
        fs::create_dir_all(fixture.home.join("build")).unwrap();
        let spelled = fixture.home.join("build/../a/npm");
        assert!(probe_identities(&spelled, None, Some(&fixture.home)).is_err());
        let above = fixture.home.join("../outside/a/npm");
        assert!(probe_identities(&above, None, Some(&fixture.home)).is_err());
        fs::create_dir_all(fixture.outside.join("build")).unwrap();
        let elsewhere = fixture.outside.join("build/../a/npm");
        assert!(probe_identities(&elsewhere, None, Some(&fixture.home)).is_err());
    }

    /// A marker that the probe cannot read keeps the store's identity, and a component above a nested marker that is
    /// no directory fails the marker's reading alone.
    #[test]
    fn a_marker_failure_keeps_the_store_identity() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        fs::write(store.join("cache"), "").unwrap();
        let nested = store.join("cache/download");
        let probed = probe_identities(&store, Some(&nested), Some(&fixture.home)).unwrap();
        assert_eq!(probed.store, identity(&store));
        assert!(probed.marker.is_err(), "{:?}", probed.marker);

        let mut scan = SharedScan::default();
        let ((), identities) = walk_across_identities(
            &mut scan,
            &store,
            Some(&nested),
            Some(&fixture.home),
            |_scan| ((), WalkFound { present: true }),
        );
        assert_eq!(identities.store, Across::Held(identity(&store)));
        assert_eq!(identities.marker, Across::Unknown);
        assert!(scan.errors().iter().any(|error| error.path == nested));
        assert!(!scan.errors().iter().any(|error| error.path == store));
    }

    /// A parent that grants search but no listing still lets the probe read the store beneath it.
    #[test]
    fn the_probe_reads_a_store_beneath_a_parent_without_listing() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = substitution();
        let parent = fixture.home.join("a");
        let store = parent.join("npm");
        let expected = identity(&store);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o311)).unwrap();
        let probed = probe_identities(&store, None, None);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(probed.unwrap().store, expected);
    }

    /// A walk that recorded the probe's own refusal at the store's path keeps the probe from recording it again, and
    /// a distinct failure there still counts. The sample of errors is full first, so the count, not the sample, shows
    /// the difference.
    #[test]
    fn a_refusal_that_the_walk_recorded_counts_once() {
        for same in [true, false] {
            let fixture = substitution();
            std::os::unix::fs::symlink(fixture.outside.join("a"), fixture.home.join("linked"))
                .unwrap();
            let store = fixture.home.join("linked/npm");
            let mut scan = SharedScan::default();
            for index in 0..10 {
                let other = fixture.home.join(format!("other-{index}"));
                scan.record_error(&other, &io::Error::other("another failure"));
            }
            let home = fixture.home.clone();
            let ((), _) = walk_across_identities(&mut scan, &store, None, Some(&home), |scan| {
                let failure = if same {
                    super::examine_store(&store, Some(&home)).unwrap_err()
                } else {
                    io::Error::from(io::ErrorKind::PermissionDenied)
                };
                scan.record_error(&store, &failure);
                ((), WalkFound { present: false })
            });
            let expected = if same { 11 } else { 12 };
            assert_eq!(scan.error_count(), expected, "{same}");
        }
    }

    /// The filesystem's root names no directory of its own, so the probe reads no identity of it, and no operation
    /// binds it.
    #[test]
    fn the_probe_reads_no_identity_of_the_root() {
        assert!(probe_identities(Path::new("/"), None, None).is_err());
    }

    /// A probe that succeeded and contradicts the walk withholds completion, even where the other probe failed.
    #[test]
    fn a_successful_probe_that_contradicts_the_walk_disagrees() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let mut scan = SharedScan::default();
        let moved = fixture.home.join("a.moved");
        let ((), identities) =
            walk_across_identities(&mut scan, &store, None, Some(&fixture.home), |_scan| {
                // The walk found the store, and then a link stands above it, so the second probe fails.
                fs::rename(fixture.home.join("a"), &moved).unwrap();
                std::os::unix::fs::symlink(&moved, fixture.home.join("a")).unwrap();
                ((), WalkFound { present: false })
            });
        assert_eq!(identities.store, Across::Unknown);
        assert!(identities.disagrees);
    }

    /// A store whose resolved identity is the filesystem root's, as an alias of the root would have, reads no
    /// identity.
    #[test]
    fn a_store_that_resolves_to_the_root_reads_no_identity() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let posing_root = identity(&store).unwrap();
        let probed =
            probe_identities_between(&store, None, Some(&fixture.home), posing_root, &mut |_| {});
        assert!(probed.is_err(), "{probed:?}");
    }

    /// A store present for the first probe and gone for the walk and the second probe counts as one change, with
    /// one error, although its marker left with it. A marker that another directory replaced on its own states its
    /// own change.
    #[test]
    fn a_store_that_disappears_counts_one_change() {
        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let marker = store.join("_cacache");
        let mut scan = SharedScan::default();
        let ((), identities) = walk_across_identities(
            &mut scan,
            &store,
            Some(&marker),
            Some(&fixture.home),
            |_scan| {
                fs::rename(&store, fixture.home.join("a/npm.gone")).unwrap();
                ((), WalkFound { present: false })
            },
        );
        let settled = settle_walk(&mut scan, &store, Some(&marker), false, identities);
        assert_eq!(settled.identity, None);
        assert!(settled.changed);
        assert_eq!(scan.error_count(), 1, "{:?}", scan.errors());

        let fixture = substitution();
        let store = fixture.home.join("a/npm");
        let marker = store.join("_cacache");
        let mut scan = SharedScan::default();
        let ((), identities) = walk_across_identities(
            &mut scan,
            &store,
            Some(&marker),
            Some(&fixture.home),
            |_scan| {
                fs::rename(&marker, store.join("_cacache.moved")).unwrap();
                fs::create_dir(&marker).unwrap();
                ((), WalkFound { present: true })
            },
        );
        let settled = settle_walk(&mut scan, &store, Some(&marker), true, identities);
        assert!(settled.changed);
        assert!(scan.errors().iter().any(|error| error.path == marker));
        assert_eq!(scan.error_count(), 1, "{:?}", scan.errors());
    }

    /// Two probes that fail for different reasons each state their own failure.
    #[test]
    fn two_distinct_probe_failures_each_count() {
        let fixture = substitution();
        let linked = fixture.home.join("linked");
        std::os::unix::fs::symlink(fixture.outside.join("a"), &linked).unwrap();
        let store = linked.join("npm");
        let mut scan = SharedScan::default();
        let ((), identities) =
            walk_across_identities(&mut scan, &store, None, Some(&fixture.home), |_scan| {
                fs::remove_file(&linked).unwrap();
                fs::write(&linked, "").unwrap();
                ((), WalkFound { present: false })
            });
        assert_eq!(identities.store, Across::Unknown);
        assert_eq!(scan.error_count(), 2, "{:?}", scan.errors());
    }
}
