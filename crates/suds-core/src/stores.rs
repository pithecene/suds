//! Budgets of the shared stores.
//!
//! Each store belongs to a program, and that program trims it: Suds runs the
//! program's own command through a typed adapter. Go's build cache is the
//! one exception, because Go offers no trim to a size, and Suds evicts its
//! entries itself (docs/decisions/0007-go-cache-eviction.md). Suds only
//! reports a store whose program offers no trim.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::budget::{Budget, BudgetTracker};
use crate::coordination::Mutation;
use crate::development::{self, DevelopmentScan, Environment, Store, StoreClass, StoreStatus};
use crate::go_cache::{Eviction, USE_PRECISION_SECONDS, inside_checkout};
use crate::helper::{HelperError, HelperPolicy, HelperRunner, HelperSpec};
use crate::installed::{self, Executable};
use crate::organize::journal::{Event, Journal, JournalError, RunStatus};
use crate::organize::native::NativePath;
use crate::organize::plan::new_id;
use crate::reclaim::execute::Authority;
use crate::scan::SharedScan;
use crate::state::PendingEviction;
use crate::timestamp;

/// The schema tag of every stores plan.
pub const STORES_SCHEMA: &str = "suds.stores/v1";
/// The schema tag of a stores run's result.
pub const STORES_RUN_SCHEMA: &str = "suds.stores-run/v1";

const GIB: u64 = 1024 * 1024 * 1024;

/// The identifier of Go's build cache.
pub const GO_BUILD_CACHE: &str = "go.build-cache";
/// The identifier of the container engine's images.
pub const DOCKER_IMAGES: &str = "docker.images";
/// The identifier of the container engine's build cache.
pub const DOCKER_BUILD_CACHE: &str = "docker.build-cache";
/// The identifier of the volumes that the engine created without a name.
pub const DOCKER_ANONYMOUS_VOLUMES: &str = "docker.anonymous-volumes";
/// The identifier of the named volumes that no container uses.
pub const DOCKER_NAMED_VOLUMES: &str = "docker.named-volumes";
/// The identifier of the volumes that a container uses.
pub const DOCKER_VOLUMES_IN_USE: &str = "docker.volumes-in-use";

/// How many volumes in use the reason of a plan names. A person looks for
/// the volume that holds the space, and the largest ones come first.
const VOLUMES_IN_USE_NAMED: usize = 5;

/// The size in bytes that each store may reach before its program trims it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budgets {
    bytes: HashMap<String, u64>,
}

impl Default for Budgets {
    fn default() -> Self {
        let defaults = [
            ("go.build-cache", 10),
            ("go.module-cache", 10),
            ("pnpm.store", 10),
            // The program bounds its own cache at 5 GiB by default, so a
            // budget of that size would trim on every run and free nothing.
            ("ccache.cache", 10),
            ("mise.installs", 20),
            // The trim keeps every package, so the store keeps the binaries
            // of each dependency after it and needs more room than a cache
            // that its trim empties.
            ("conan.cache", 20),
            ("uv.cache", 10),
            ("pip.cache", 10),
            ("npm.cache", 10),
            (DOCKER_IMAGES, 20),
            (DOCKER_BUILD_CACHE, 10),
            (DOCKER_ANONYMOUS_VOLUMES, 1),
            ("lima.machines", 60),
            ("colima.machines", 60),
            // One machine that the walk of a workspace found.
            ("lima.machine", 60),
        ];
        Budgets {
            bytes: defaults
                .into_iter()
                .map(|(id, gib)| (id.to_owned(), gib * GIB))
                .collect(),
        }
    }
}

impl Budgets {
    pub fn set(&mut self, id: &str, bytes: u64) {
        self.bytes.insert(id.to_owned(), bytes);
    }

    pub fn of(&self, id: &str) -> Option<u64> {
        self.bytes.get(id).copied()
    }
}

/// The program of each adapter. A test names a stub in place of a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Programs {
    pub go: PathBuf,
    pub pnpm: PathBuf,
    pub ccache: PathBuf,
    pub mise: PathBuf,
    pub docker: PathBuf,
    pub conan: PathBuf,
    pub uv: PathBuf,
    /// The program `pip`, not `python3 -m pip`: an interpreter on the search
    /// path may lack the module, and the program stands where its
    /// installation put it.
    pub pip: PathBuf,
    pub npm: PathBuf,
    /// The runtime that npm and pnpm start through the search path.
    pub node: PathBuf,
    /// The search path of a program that Suds found beyond the process's
    /// search path. Such a program may start another, as a launcher of
    /// pnpm starts Node, and that one stands beside it.
    pub search: Option<PathBuf>,
    /// The stores whose program proves that no other process reads or writes an entry that it removes. No program of
    /// this release proves that, so a run names none, and a test names a stub that stands for such a program.
    pub excluding_readers: Vec<String>,
}

/// The programs as a run finds them, with each directory that the search
/// could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub programs: Programs,
    /// Each failure of the search, apart from an absent file. A program
    /// may stand in such a directory unseen.
    pub unread: Vec<String>,
}

impl Default for Programs {
    /// Each program by the name that the process's search path resolves.
    fn default() -> Self {
        Programs {
            go: PathBuf::from("go"),
            pnpm: PathBuf::from("pnpm"),
            ccache: PathBuf::from("ccache"),
            mise: PathBuf::from("mise"),
            docker: PathBuf::from("docker"),
            conan: PathBuf::from("conan"),
            uv: PathBuf::from("uv"),
            pip: PathBuf::from("pip"),
            npm: PathBuf::from("npm"),
            node: PathBuf::from("node"),
            search: None,
            excluding_readers: Vec::new(),
        }
    }
}

/// Where a version manager or a package manager places its programs,
/// beneath the home directory. A scheduler's search path names none of them.
const HOME_PLACES: [&str; 9] = [
    ".local/share/mise/shims",
    ".asdf/shims",
    ".local/bin",
    ".cargo/bin",
    "go/bin",
    ".local/share/pnpm",
    "Library/pnpm",
    ".volta/bin",
    ".nix-profile/bin",
];

/// The same places outside the home directory.
const SYSTEM_PLACES: [&str; 4] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/local/go/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Whether `path` is a file that this user may run. An absent file is no
/// program, and every other failure of the reading is the caller's to state.
fn runs(path: &Path) -> std::io::Result<bool> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    use std::os::unix::fs::PermissionsExt;
    match path.metadata() {
        Ok(meta) => Ok(meta.is_file() && meta.permissions().mode() & 0o111 != 0),
        Err(err) if matches!(err.kind(), NotFound | NotADirectory) => Ok(false),
        Err(err) => Err(err),
    }
}

impl Programs {
    /// Each program as a run of `environment` finds it. A name that the
    /// search path resolves stays a name. Another name becomes the path of
    /// the program in the first known place that holds it, so a run under a
    /// scheduler's short search path still finds a store's program.
    pub fn resolved(environment: &Environment) -> Resolution {
        let searched = environment.variables.get("PATH");
        let searched: Vec<PathBuf> =
            searched.map_or_else(Vec::new, |path| std::env::split_paths(path).collect());
        let home = environment.home.as_ref();
        let known = HOME_PLACES
            .iter()
            .filter_map(|place| Some(home?.join(place)));
        let known: Vec<PathBuf> = known
            .chain(SYSTEM_PLACES.iter().map(PathBuf::from))
            .collect();
        let mut unread = Vec::new();
        let mut beyond = false;
        let mut holds = |path: &Path| {
            runs(path).unwrap_or_else(|err| {
                unread.push(format!("could not read {}: {err}", path.display()));
                false
            })
        };
        let mut find = |name: PathBuf| {
            if searched
                .iter()
                .any(|directory| holds(&directory.join(&name)))
            {
                return name;
            }
            let mut places = known.iter().map(|directory| directory.join(&name));
            let found = places.find(|path| holds(path));
            beyond |= found.is_some();
            found.unwrap_or(name)
        };
        let named = Programs::default();
        let (go, pnpm, ccache) = (find(named.go), find(named.pnpm), find(named.ccache));
        let (mise, docker) = (find(named.mise), find(named.docker));
        let (conan, uv) = (find(named.conan), find(named.uv));
        let (pip, npm, node) = (find(named.pip), find(named.npm), find(named.node));
        // A program beyond the search path runs with the known places on its own path.
        let places = searched
            .iter()
            .chain(known.iter().filter(|place| place.is_dir()));
        let search = std::env::join_paths(places).ok().map(PathBuf::from);
        unread.dedup();
        Resolution {
            programs: Programs {
                go,
                pnpm,
                ccache,
                mise,
                docker,
                conan,
                uv,
                pip,
                npm,
                node,
                search: search.filter(|_| beyond),
                excluding_readers: Vec::new(),
            },
            unread,
        }
    }
}

/// One word of a program's command: plain text, or a native path, whose
/// bytes the command receives unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Argument {
    Word(String),
    Path(NativePath),
}

fn word(text: &str) -> Argument {
    Argument::Word(text.to_owned())
}

fn native(path: &Path) -> Argument {
    Argument::Path(NativePath::new(path.to_path_buf()))
}

/// One program's trim of its own store. The command names the store that
/// Suds inspected, through an argument or a variable, and it runs in the
/// root directory, so no project's configuration redirects it to another
/// store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trim {
    pub program: PathBuf,
    pub arguments: Vec<Argument>,
    /// Each variable that binds the command to the inspected store.
    pub environment: Vec<(String, NativePath)>,
    /// What the program's command removes.
    pub removes: String,
    /// Each directory where the program starts a removal and follows a
    /// symbolic link, so a link there would carry the removal outside the
    /// store. The trim refuses to plan or run while one of them is a link.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlinked: Vec<NativePath>,
    /// Each program file that the trim starts, as the plan selected it: the program, then the runtime that it
    /// starts. The trim refuses to run once one of them no longer exists or another file stands in its place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bound: Vec<Executable>,
    /// The JavaScript entry point that the bound Node runs, where the program runs on Node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<NativePath>,
    /// The store's directory and its layout's, as the plan measured and the selection's question named them. The
    /// trim refuses to run once one of them no longer exists or another directory stands in its place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directories: Vec<BoundDirectory>,
    /// The layout that the program named under the store's configuration, which the run asks for again before the
    /// program acts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<NativePath>,
    /// Each variable that sets a value of the command other than a path, such as the size that it trims to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<(String, String)>,
    /// Whether the program proves that no other process reads or writes an entry that it removes. The boundary of
    /// every store mutation refuses a trim without that proof, and no adapter of this release has one. A saved plan
    /// carries no such claim, so the process that applies it qualifies each program from its own adapters again.
    #[serde(skip)]
    pub excludes_readers: bool,
}

/// A directory that a plan bound by its path and its identity, or by its absence where no directory stood there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundDirectory {
    pub path: NativePath,
    /// The directory's device and inode, or none where the path named nothing.
    pub identity: Option<(u64, u64)>,
}

impl BoundDirectory {
    fn bind(path: &Path) -> Result<BoundDirectory, String> {
        use std::os::unix::fs::MetadataExt;
        let identity = match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => Some((metadata.dev(), metadata.ino())),
            Ok(_) => return Err(format!("{} is no directory", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("could not read {}: {err}", path.display())),
        };
        Ok(BoundDirectory {
            path: NativePath::new(path.to_path_buf()),
            identity,
        })
    }

    /// The reason a run must not act on the directory: it no longer exists, another directory stands at its path, or
    /// a directory stands where none stood.
    fn refusal(&self) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let path = self.path.display();
        let now = match fs::symlink_metadata(self.path.as_path()) {
            Ok(metadata) if metadata.is_dir() => Some((metadata.dev(), metadata.ino())),
            Ok(_) => return Some(format!("{path} is no longer a directory")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Some(format!("could not read {path}: {err}")),
        };
        match (self.identity, now) {
            (Some(planned), Some(now)) if planned == now => None,
            (None, None) => None,
            (Some(_), None) => Some(format!("{path}, which the plan measured, no longer exists")),
            (None, Some(_)) => Some(format!(
                "a directory stands at {path} where the plan found none"
            )),
            (Some(_), Some(_)) => Some(format!(
                "another directory stands at {path} since the plan measured it"
            )),
        }
    }
}

impl Trim {
    fn new(program: &Path, arguments: Vec<Argument>, removes: &str) -> Self {
        Trim {
            program: program.to_path_buf(),
            arguments,
            environment: Vec::new(),
            removes: removes.to_owned(),
            unlinked: Vec::new(),
            bound: Vec::new(),
            entry: None,
            directories: Vec::new(),
            layout: None,
            settings: Vec::new(),
            excludes_readers: false,
        }
    }

    /// Sets `variable` to `value` for the program, where the value names no path.
    fn setting(mut self, variable: &str, value: String) -> Self {
        self.settings.push((variable.to_owned(), value));
        self
    }

    fn with(mut self, variable: &str, path: &Path) -> Self {
        self.environment
            .push((variable.to_owned(), NativePath::new(path.to_path_buf())));
        self
    }

    /// Names the store and each directory beneath it that the program
    /// traverses. The store comes first, because a link swapped in at the
    /// store would carry every directory beneath it elsewhere.
    fn unlinked_beneath(mut self, store: &Path, names: &[&str]) -> Self {
        self.unlinked.push(NativePath::new(store.to_path_buf()));
        for name in names {
            self.unlinked.push(NativePath::new(store.join(name)));
        }
        self
    }

    /// The reason the trim must not run, when a directory that the program
    /// traverses is a symbolic link or lies beneath one, or when Suds cannot
    /// tell. An absent directory holds nothing to remove.
    pub fn refusal(&self) -> Option<String> {
        for executable in &self.bound {
            if let Some(reason) = executable.refusal() {
                return Some(reason);
            }
        }
        for path in &self.unlinked {
            // Reading an entry's own metadata still follows a link among its
            // ancestors, so the parent must resolve to itself.
            if let Some(parent) = path.as_path().parent() {
                match fs::canonicalize(parent) {
                    Ok(resolved) if resolved == parent => {}
                    Ok(resolved) => {
                        return Some(format!(
                            "{} lies beneath a symbolic link and resolves to {}",
                            path.display(),
                            resolved
                                .join(path.as_path().file_name().unwrap_or_default())
                                .display()
                        ));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Some(format!(
                            "Suds could not resolve the directory above {}: {err}",
                            path.display()
                        ));
                    }
                }
            }
            match fs::symlink_metadata(path.as_path()) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Some(format!(
                        "{} is a symbolic link, and the program's removal would follow it outside the store",
                        path.display()
                    ));
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Some(format!(
                        "Suds could not read {} to prove that it is no symbolic link: {err}",
                        path.display()
                    ));
                }
            }
        }
        // The store and its layout must be the directories that the plan measured.
        self.directories.iter().find_map(BoundDirectory::refusal)
    }

    /// The command as a person would type it, for display alone.
    pub fn display(&self) -> String {
        let variables = self
            .environment
            .iter()
            .map(|(name, path)| format!("{name}={}", path.display()))
            .chain(
                self.settings
                    .iter()
                    .map(|(name, value)| format!("{name}={value}")),
            );
        let arguments = self.arguments.iter().map(|argument| match argument {
            Argument::Word(text) => text.clone(),
            Argument::Path(path) => path.display(),
        });
        let program = match self.bound.first() {
            Some(executable) => executable.lookup.display(),
            None => self.program.display().to_string(),
        };
        // A person who inspects the plan sees the Node and the entry point that the run starts.
        let entry = self.entry.as_ref().map(NativePath::display);
        variables
            .chain([program])
            .chain(entry)
            .chain(arguments)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The command that the run starts once its checks pass: the bound program through the path that answered the
    /// selection's question, with the bound entry point first where the program is Node. None where the plan bound
    /// no program. The command names Node by its path, so no search for `node` chooses the runtime.
    fn spec(&self) -> Option<HelperSpec> {
        let program = self.bound.first()?.lookup.as_path().to_path_buf();
        let env_set =
            node_settings()
                .into_iter()
                .chain(self.environment.iter().map(|(name, path)| {
                    (OsString::from(name), path.as_path().as_os_str().to_owned())
                }))
                .chain(
                    self.settings
                        .iter()
                        .map(|(name, value)| (OsString::from(name), OsString::from(value))),
                )
                .collect();
        Some(HelperSpec {
            operation: "store trim".to_owned(),
            program,
            args: self.arguments_of(&self.arguments),
            current_dir: Some(PathBuf::from("/")),
            env_set,
            env_remove: preloads(),
            stdin: None,
        })
    }

    /// The command of [`Trim::spec`], which a test starts without the runner.
    #[cfg(test)]
    fn command(&self) -> Option<Command> {
        let spec = self.spec()?;
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        for name in &spec.env_remove {
            command.env_remove(name);
        }
        for (name, value) in &spec.env_set {
            command.env(name, value);
        }
        if let Some(directory) = &spec.current_dir {
            command.current_dir(directory);
        }
        Some(command)
    }

    /// The words that the bound program receives for `arguments`: the entry point first where the program is Node.
    fn arguments_of(&self, arguments: &[Argument]) -> Vec<OsString> {
        let entry = self
            .entry
            .iter()
            .map(|entry| entry.as_path().as_os_str().to_os_string());
        let words = arguments.iter().map(|argument| match argument {
            Argument::Word(text) => OsString::from(text),
            Argument::Path(path) => path.as_path().as_os_str().to_os_string(),
        });
        entry.chain(words).collect()
    }

    /// The reason a run must not act, where the program now names another layout of the store than the plan bound,
    /// as after a change of its configuration. The question reads state and changes none.
    fn layout_refusal(&self, tracker: &Arc<BudgetTracker>) -> Option<String> {
        let layout = self.layout.as_ref()?;
        let program = self.bound.first()?;
        let store = layout.as_path().parent()?;
        let question = [
            word("store"),
            word("path"),
            word("--store-dir"),
            native(store),
            word(PNPM_NO_DOWNLOAD[0]),
            word(PNPM_NO_DOWNLOAD[1]),
        ];
        // The question runs under the run's own budget, so a cancellation or a deadline stops it.
        let runner = HelperRunner::new(HelperPolicy {
            tracker: Some(Arc::clone(tracker)),
            ..HelperPolicy::default()
        });
        let output = runner.run(HelperSpec {
            operation: "layout check".to_owned(),
            program: program.lookup.as_path().to_path_buf(),
            args: self.arguments_of(&question),
            current_dir: Some(PathBuf::from("/")),
            env_set: node_settings()
                .into_iter()
                .chain(self.environment.iter().map(|(name, path)| {
                    (OsString::from(name), path.as_path().as_os_str().to_owned())
                }))
                .collect(),
            env_remove: preloads(),
            stdin: None,
        });
        let answer = match output {
            Ok(output) if output.status.success() => answered_path(&output.stdout),
            Ok(output) => {
                return Some(format!(
                    "the program could not name its layout again: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            Err(err) => {
                return Some(format!(
                    "the program could not name its layout again: {err}"
                ));
            }
        };
        (answer != layout.as_path()).then(|| {
            format!(
                "the program now names the layout {}, not {} that the plan bound",
                answer.display(),
                layout.display()
            )
        })
    }

    /// Whether the shim of mise refused to start this trim's own program. Its message names the program, so a
    /// program that ran and forwarded another shim's refusal does not read as one that never started.
    fn shim_refused(&self, errors: &str) -> bool {
        let Some(name) = self.program.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let refusal = format!("{SHIM_REFUSAL}: {name}");
        errors
            .lines()
            .any(|line| line.trim_end().ends_with(&refusal))
    }

    fn run(
        &self,
        tracker: &Arc<BudgetTracker>,
        before_start: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), TrimFailure> {
        // The plan checked the directories, and a link may have appeared
        // since, so the run checks them again before the program starts.
        if let Some(reason) = self.refusal() {
            return Err(TrimFailure::Refused(reason));
        }
        // A stop of the run's budget during the layout's question holds the trim as stopped, whatever the question
        // answered, as does a launch of the question that the run's launch limit refused.
        let refused_before = tracker.refused_launches();
        let layout = self.layout_refusal(tracker);
        if tracker.is_stopped() || tracker.refused_launches() != refused_before {
            return Err(TrimFailure::Stopped(
                "the run's budget stopped before the trim started".to_owned(),
            ));
        }
        if let Some(reason) = layout {
            return Err(TrimFailure::Refused(reason));
        }
        // The layout's question ran a program of its own, so the files and directories must still stand after it.
        if let Some(reason) = self.refusal() {
            return Err(TrimFailure::Refused(reason));
        }
        // The final check read the filesystem, and a stop during it holds the trim before its program starts.
        if tracker.is_stopped() {
            return Err(TrimFailure::Stopped(
                "the run's budget stopped before the trim started".to_owned(),
            ));
        }
        // The run starts the bound program, which the check above found unchanged, and a plan that bound no program
        // starts none.
        let Some(spec) = self.spec() else {
            return Err(TrimFailure::Refused(
                "the plan bound no program to the trim, so the run starts none".to_owned(),
            ));
        };
        // Every check passed, so the trim will start its program. Only now may a pass in progress take the mark, which
        // a trim that Suds refused would spend for nothing.
        // The gate read and wrote the cursors and may have asked a program. So a stop during the gate, or a question
        // whose launch the run's limit refused, holds the trim as stopped, whatever the gate answered.
        let refused_before_gate = tracker.refused_launches();
        let gate = before_start();
        if tracker.is_stopped() || tracker.refused_launches() != refused_before_gate {
            return Err(TrimFailure::Stopped(
                "the run's budget stopped before the trim started".to_owned(),
            ));
        }
        gate.map_err(TrimFailure::Refused)?;
        // The gate can take a while, so the files and directories that the plan bound must still stand after it.
        if let Some(reason) = self.refusal() {
            return Err(TrimFailure::Refused(reason));
        }
        // The program runs in a process group of its own under the run's budget. A cancellation, a terminal's
        // interrupt included, or the run's deadline kills the group, so an unattended run's trim ends within its
        // budget and the hold on the maintenance lock ends with it.
        let runner = HelperRunner::new(HelperPolicy {
            tracker: Some(Arc::clone(tracker)),
            per_call_timeout: TRIM_TIMEOUT,
            ..HelperPolicy::default()
        });
        // The run waits until it reaps the killed group, so no program of the trim outlives the run's hold on the
        // maintenance lock.
        let output = runner
            .run_holding(spec, ())
            .map(|(output, ())| output)
            .map_err(|err| match err {
                // A stop after the program started may follow its first removal.
                HelperError::Cancelled { .. } | HelperError::BudgetExhausted { .. }
                    if runner.launches() > 0 =>
                {
                    TrimFailure::Interrupted(format!("the run's budget stopped the trim: {err}"))
                }
                HelperError::Cancelled { .. } | HelperError::BudgetExhausted { .. } => {
                    TrimFailure::Stopped(format!("the run's budget stopped the trim: {err}"))
                }
                // The run's deadline reached while the program ran reads as a timeout of the call, and the tracker
                // notes the run's stop. A timeout without that stop is the trim's own bound.
                HelperError::TimedOut { .. } if tracker.is_stopped() => {
                    TrimFailure::Interrupted(format!("the run's budget stopped the trim: {err}"))
                }
                HelperError::SpawnFailed { .. } => TrimFailure::Launch(err.to_string()),
                HelperError::TimedOut { .. } | HelperError::OutputExceeded { .. } => {
                    TrimFailure::Run(err.to_string())
                }
            })?;
        let errors = String::from_utf8_lossy(&output.stderr);
        if output.status.success() {
            Ok(())
        } else if self.shim_refused(&errors) {
            // The shim of a version manager refused to start the program, so the program itself never ran.
            Err(TrimFailure::Launch(format!(
                "the shim {} started no program: {}",
                self.program.display(),
                errors.trim()
            )))
        } else {
            Err(TrimFailure::Run(format!(
                "{} failed: {}",
                self.display(),
                errors.trim()
            )))
        }
    }
}

/// The longest that one trim's program runs. An unattended run's deadline ends it sooner, and a person's run has no
/// deadline of its own, so this bound stays far above any trim that completes.
const TRIM_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

/// What the shim that mise writes prints when it names no version of its program outside a project.
// prose disable commitment/passive: the string quotes mise's own message, which the match must equal
const SHIM_REFUSAL: &str = "No version is set for shim";
// prose end

/// Why a store's trim did not complete. A person acts on each kind apart: a
/// refusal protects the store, a program that never started needs an
/// installation, and a program that failed needs its own diagnosis.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TrimFailure {
    /// A check before the program refused the trim.
    Refused(String),
    /// The program could not start.
    Launch(String),
    /// The program ran and failed.
    Run(String),
    /// The run's budget stopped the trim before its program started.
    Stopped(String),
    /// The run's budget stopped the trim while its program ran, so the program may have changed the store.
    Interrupted(String),
}

impl TrimFailure {
    fn reason(&self) -> &str {
        match self {
            TrimFailure::Refused(reason)
            | TrimFailure::Launch(reason)
            | TrimFailure::Run(reason)
            | TrimFailure::Stopped(reason)
            | TrimFailure::Interrupted(reason) => reason,
        }
    }

    /// Whether the store may differ from the plan's measure, since the program ran.
    fn may_have_changed(&self) -> bool {
        matches!(self, TrimFailure::Run(_) | TrimFailure::Interrupted(_))
    }

    fn state(&self) -> TrimState {
        match self {
            TrimFailure::Refused(_) => TrimState::Blocked,
            TrimFailure::Launch(_) => TrimState::FailedToLaunch,
            TrimFailure::Run(_) => TrimState::Failed,
            TrimFailure::Stopped(_) | TrimFailure::Interrupted(_) => TrimState::Stopped,
        }
    }
}

/// The option of `docker builder prune` that bounds the build cache. The
/// engine's own builder names it `--keep-storage`, and the buildx builder
/// names it `--max-used-space`, so the adapter reads the command's help.
pub fn builder_budget_option(docker: &Path) -> &'static str {
    let help = Command::new(docker)
        .args(["builder", "prune", "--help"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    if help.contains("--max-used-space") {
        "--max-used-space"
    } else {
        "--keep-storage"
    }
}

/// Whether a run can bring the store `id` within a budget: Suds evicts Go's build cache itself, and another store needs
/// a trim of its own program that `programs` qualifies. The boundary blocks any other trim, so no run keeps a record of
/// one.
pub fn reduces(id: &str, programs: &Programs) -> bool {
    if id == GO_BUILD_CACHE {
        return true;
    }
    if !programs.excluding_readers.iter().any(|store| store == id) {
        return false;
    }
    // The question names a placeholder for every program and path, since it asks only which stores have a trim.
    let unnamed = PathBuf::new();
    let programs = Programs {
        go: unnamed.clone(),
        pnpm: unnamed.clone(),
        ccache: unnamed.clone(),
        mise: unnamed.clone(),
        docker: unnamed.clone(),
        conan: unnamed.clone(),
        uv: unnamed.clone(),
        pip: unnamed.clone(),
        npm: unnamed.clone(),
        node: unnamed,
        search: None,
        excluding_readers: Vec::new(),
    };
    let budgets = Budgets::default();
    let engine = Err(String::new());
    let inputs = Inputs {
        budgets: &budgets,
        programs: &programs,
        engine: &engine,
        builder_budget_option: "",
        idle_seconds: 0,
        now: 0,
    };
    trim_of(id, Some(Path::new("/placeholder/store")), 0, &inputs).is_some()
}

/// The trim that a store's own program offers, or none.
fn trim_of(id: &str, path: Option<&Path>, budget: u64, inputs: &Inputs<'_>) -> Option<Trim> {
    let programs = inputs.programs;
    let trim = match id {
        "go.module-cache" => Trim::new(
            &programs.go,
            vec![word("clean"), word("-modcache")],
            "every downloaded module, which the next build downloads again",
        )
        .with("GOMODCACHE", path?),
        "pnpm.store" => Trim::new(
            &programs.pnpm,
            vec![
                word("store"),
                word("prune"),
                word("--store-dir"),
                native(path?),
                word(PNPM_NO_DOWNLOAD[0]),
                word(PNPM_NO_DOWNLOAD[1]),
            ],
            "each package file that no project holds by a hard link",
        ),
        // A local cache refuses the remote cleanup `--trim-dir`, so the program cleans the cache that `CCACHE_DIR`
        // names to the size that `CCACHE_MAXSIZE` states for this run alone, which changes no configuration. The
        // program reads a size without a unit in gibibytes, so the adapter states the budget in kibibytes.
        "ccache.cache" => Trim::new(
            &programs.ccache,
            vec![word("--cleanup")],
            "the least recently used results beyond the budget",
        )
        .with("CCACHE_DIR", path?)
        // A limit of zero means no limit to ccache, so a budget below a kibibyte asks for the least that it states.
        .setting(
            "CCACHE_MAXSIZE",
            format!("{}Ki", (budget / 1024).max(1)),
        ),
        "mise.installs" => Trim::new(
            &programs.mise,
            vec![word("prune"), word("--yes")],
            "each tool version that no tracked configuration names",
        )
        .with("MISE_DATA_DIR", path?.parent()?),
        // The build folders and the temporaries of a finished build serve no
        // later one, and the packages that the next build reuses stay.
        "conan.cache" => Trim::new(
            &programs.conan,
            vec![
                word("cache"),
                word("clean"),
                word("*"),
                word("--build"),
                word("--temp"),
            ],
            "the build folders and the temporaries of every package, while its packages stay",
        )
        .with("CONAN_HOME", path?),
        // Without `--force`, uv waits for each process that holds the cache,
        // so the trim removes no entry that a running process reads.
        "uv.cache" => Trim::new(
            &programs.uv,
            vec![word("cache"), word("prune")],
            "each entry that uv no longer reaches, such as one that an older version wrote",
        )
        .with("UV_CACHE_DIR", path?),
        "pip.cache" => Trim::new(
            &programs.pip,
            vec![word("cache"), word("purge")],
            "every cached download and built wheel, which the next installation fetches or builds again",
        )
        .with("PIP_CACHE_DIR", path?)
        // The purge walks these directories and follows a link in them, and
        // the variable confines nothing else.
        .unlinked_beneath(path?, &["http", "http-v2", "wheels"]),
        "npm.cache" => Trim::new(
            &programs.npm,
            vec![word("cache"), word("clean"), word("--force")],
            "every cached package, which the next installation downloads again",
        )
        .with("npm_config_cache", path?),
        DOCKER_BUILD_CACHE => Trim::new(
            &programs.docker,
            vec![
                word("builder"),
                word("prune"),
                word("--force"),
                word(inputs.builder_budget_option),
                word(&budget.to_string()),
            ],
            "the build cache beyond the budget",
        ),
        DOCKER_IMAGES => Trim::new(
            &programs.docker,
            vec![word("image"), word("prune"), word("--all"), word("--force")],
            "each image that no container uses",
        ),
        DOCKER_ANONYMOUS_VOLUMES => Trim::new(
            &programs.docker,
            vec![word("volume"), word("prune"), word("--force")],
            "each anonymous volume that no container uses",
        ),
        _ => return None,
    };
    // A program that Suds found beyond the search path starts its own programs there.
    Some(match &programs.search {
        Some(search) if trim.program.is_absolute() => trim.with("PATH", search),
        _ => trim,
    })
}

/// What a plan decides for one store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// The store lies within its budget.
    Within,
    /// The store exceeds its budget, and its program trims it.
    Trim { trim: Trim },
    /// The store exceeds its budget, and Suds evicts the entries that its
    /// program used least recently.
    Evict { eviction: Eviction },
    /// The store has no budget, or its program offers no trim, so Suds
    /// reports its size alone.
    Audit { reason: String },
    /// The store exceeds its budget, and a rule keeps it for now.
    Keep { reason: String },
    /// The store exceeds its budget and Suds trims it, but a check that the
    /// trim needs failed, so the trim waits for a later plan.
    Blocked { reason: String },
    /// The run's budget or a cancellation stopped the run while it qualified the trim's program, so the store waits for
    /// a later run.
    Stopped { reason: String },
    /// The store exceeds its budget, and no installed tool can maintain it.
    /// The store keeps its measure, and the reason names the missing tool.
    Unavailable { reason: String },
    /// The entries hold data that no program can regenerate, so they wait
    /// for a person.
    AwaitsPerson { names: Vec<String> },
}

/// One store of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// The store's directory, or none for a store of the container engine.
    pub path: Option<NativePath>,
    /// The store's size, or none where Suds could not measure it.
    pub measured_bytes: Option<u64>,
    pub budget_bytes: Option<u64>,
    /// The device and inode of the directory that the scan measured, so the plan binds the store that supplied
    /// its measure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<(u64, u64)>,
    /// The device and inode of the store's first marker directory as the scan saw it, such as npm's `_cacache`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_identity: Option<(u64, u64)>,
    #[serde(flatten)]
    pub decision: Decision,
}

/// A plan to hold each store to its budget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoresPlan {
    pub schema: String,
    pub id: String,
    /// The time at which Suds built the plan, in RFC 3339 form and UTC.
    pub created_at: String,
    pub entries: Vec<Entry>,
}

/// What the container engine holds, in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineUsage {
    pub images: u64,
    pub build_cache: u64,
    /// The anonymous volumes that no container uses.
    pub unused_anonymous_volumes: u64,
    /// The named volumes that no container uses, each with its size.
    pub unused_named_volumes: Vec<(String, u64)>,
    /// The volumes that a container uses, named or anonymous, each with its
    /// size, the largest first.
    pub volumes_in_use: Vec<(String, u64)>,
}

/// Asks the container engine for its disk usage. The engine reports each
/// size as a decimal figure with a unit.
pub fn engine_usage(docker: &Path) -> Result<EngineUsage, String> {
    engine_usage_with_tracker(docker, &BudgetTracker::new(Budget::default()))
}

/// Like [`engine_usage`], under the execution `tracker`. The question runs in a process group of its own within the
/// runner's per-call timeout and output bound. A termination signal or the tracker's stop kills the group, so a
/// stalled engine holds no lock past the bound. Every measure of the engine, before a trim and after it, meets the
/// same limits.
pub(crate) fn engine_usage_with_tracker(
    docker: &Path,
    tracker: &Arc<BudgetTracker>,
) -> Result<EngineUsage, String> {
    // An interrupt that comes after a trim's program exits reaches no program, so the query after the trim starts
    // only while no interrupt stands.
    if crate::helper::is_globally_cancelled() {
        return Err(format!(
            "a termination signal came before {} system df started",
            docker.display()
        ));
    }
    let runner = HelperRunner::new(HelperPolicy {
        tracker: Some(Arc::clone(tracker)),
        ..HelperPolicy::default()
    });
    let output = runner
        .run(crate::helper::HelperSpec {
            operation: "docker system df".to_owned(),
            program: docker.to_path_buf(),
            args: ["system", "df", "--verbose", "--format", "{{json .}}"]
                .into_iter()
                .map(std::ffi::OsString::from)
                .collect(),
            current_dir: None,
            env_set: Vec::new(),
            env_remove: Vec::new(),
            stdin: None,
        })
        .map_err(|err| format!("could not run {}: {err}", docker.display()))?;
    usage_of_answer(docker, &output.status, &output.stdout, &output.stderr)
}

/// The engine's usage from its answer to `system df`.
fn usage_of_answer(
    docker: &Path,
    status: &std::process::ExitStatus,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<EngineUsage, String> {
    if !status.success() {
        // The first line names the failure, and a table shows one line.
        let stderr = String::from_utf8_lossy(stderr);
        return Err(format!(
            "{} system df failed: {}",
            docker.display(),
            stderr.lines().next().unwrap_or("").trim()
        ));
    }
    parse_engine_usage(stdout)
}

fn parse_engine_usage(json: &[u8]) -> Result<EngineUsage, String> {
    let report: serde_json::Value = serde_json::from_slice(json)
        .map_err(|err| format!("the engine's usage report is not JSON: {err}"))?;
    let rows = |key: &str| {
        report[key]
            .as_array()
            .map_or(&[][..], |rows| rows.as_slice())
    };
    let size =
        |row: &serde_json::Value, key: &str| row[key].as_str().and_then(parse_size).unwrap_or(0);
    let mut usage = EngineUsage {
        // An image's unique size leaves out the layers that it shares, so
        // the sum counts each shared layer in no image. The figure is a
        // lower bound.
        images: rows("Images")
            .iter()
            .map(|row| size(row, "UniqueSize"))
            .sum(),
        build_cache: rows("BuildCache").iter().map(|row| size(row, "Size")).sum(),
        ..EngineUsage::default()
    };
    for volume in rows("Volumes") {
        let bytes = size(volume, "Size");
        if volume["Links"].as_str() != Some("0") {
            if let Some(name) = volume["Name"].as_str() {
                usage.volumes_in_use.push((name.to_owned(), bytes));
            }
            continue;
        }
        let anonymous = volume["Labels"]
            .as_str()
            .is_some_and(|labels| labels.contains("com.docker.volume.anonymous"));
        if anonymous {
            usage.unused_anonymous_volumes += bytes;
        } else if let Some(name) = volume["Name"].as_str() {
            usage.unused_named_volumes.push((name.to_owned(), bytes));
        }
    }
    // The largest volume leads, so the plan names the one that holds the
    // space. The name breaks a tie, so two runs list the volumes alike.
    usage
        .volumes_in_use
        .sort_by(|(left_name, left_bytes), (right_name, right_bytes)| {
            right_bytes
                .cmp(left_bytes)
                .then_with(|| left_name.cmp(right_name))
        });
    Ok(usage)
}

/// Parses a size such as `447.4MB` or `0B`, in the engine's decimal units,
/// or a size such as `10G` or `500M`, in binary units, as a person names a
/// budget.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let number: f64 = number.parse().ok()?;
    let scale: f64 = match unit.trim() {
        "" | "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "K" | "KiB" => 1024.0,
        "M" | "MiB" => 1024.0 * 1024.0,
        "G" | "GiB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = number * scale;
    if !bytes.is_finite() || bytes < 0.0 {
        return None;
    }
    // A size beyond the range of `u64` saturates, and no store reaches it.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the value is finite and not negative, and the cast saturates"
    )]
    Some(bytes as u64)
}

/// What a plan needs beside the inspection.
pub struct Inputs<'a> {
    pub budgets: &'a Budgets,
    pub programs: &'a Programs,
    /// The engine's usage, or the reason that Suds could not read it.
    pub engine: &'a Result<EngineUsage, String>,
    /// The option that bounds the engine's build cache
    /// (`builder_budget_option`).
    pub builder_budget_option: &'a str,
    /// The time for which a store must have stood unchanged before its
    /// program trims it, in seconds. A build in progress writes its store.
    pub idle_seconds: u64,
    pub now: i64,
}

/// Decides a virtual machine's disk. The disk holds its engine's volumes,
/// so Suds trims none and reports each one that a person should see.
fn machine(store: &Store, budget: Option<u64>) -> Decision {
    if store.owner.is_some() {
        return Decision::Audit {
            reason: "a checkout holds a virtual machine of its own, where one engine could serve every checkout"
                .to_owned(),
        };
    }
    match budget {
        Some(budget) if store.measure.allocated_bytes <= budget => Decision::Within,
        Some(_) => Decision::Audit {
            reason: "the machine's disk exceeds its budget, and only its owner shrinks or removes a machine"
                .to_owned(),
        },
        None => Decision::Audit {
            reason: "the machine has no budget".to_owned(),
        },
    }
}

/// Plans each store's trim from an inspection and the engine's usage.
pub fn plan_stores(scan: &DevelopmentScan, inputs: &Inputs<'_>) -> StoresPlan {
    let idle = i64::try_from(inputs.idle_seconds).unwrap_or(i64::MAX);
    let idle_since = timestamp::format_utc(inputs.now.saturating_sub(idle));
    let mut entries = Vec::new();
    for store in &scan.stores {
        let budget = inputs.budgets.of(&store.id);
        let measured = store.measure.allocated_bytes;
        let decision = match (store.status, budget) {
            (StoreStatus::Absent, _) => continue,
            (StoreStatus::Present, _) if store.class == StoreClass::Machine => {
                machine(store, budget)
            }
            (StoreStatus::Unreadable, _) => Decision::Audit {
                reason: "Suds could not examine the store".to_owned(),
            },
            (StoreStatus::Unrecognized, _) => Decision::Audit {
                reason: "the directory lacks its program's marker, so nothing proves its owner"
                    .to_owned(),
            },
            (StoreStatus::Present, None) => Decision::Audit {
                reason: "the store has no budget".to_owned(),
            },
            (StoreStatus::Present, Some(budget)) if measured <= budget => Decision::Within,
            // A build in progress keeps the entries that it uses, so a recent
            // change elsewhere in the cache keeps nothing else.
            (StoreStatus::Present, Some(budget)) if store.id == GO_BUILD_CACHE => {
                go_eviction(&store.path, store.identity, budget, inputs)
            }
            (StoreStatus::Present, Some(budget)) => {
                let recent = store
                    .measure
                    .newest_modified
                    .as_deref()
                    .filter(|newest| *newest > idle_since.as_str());
                match recent {
                    Some(newest) => recently_changed(newest, &idle_since),
                    None => trim_decision(&store.id, &store.path, budget, inputs),
                }
            }
        };
        entries.push(Entry {
            id: store.id.clone(),
            path: Some(NativePath::new(store.path.clone())),
            // Suds could not examine an unreadable store, so its walk states no size.
            measured_bytes: (store.status != StoreStatus::Unreadable).then_some(measured),
            budget_bytes: budget,
            identity: store.identity,
            marker_identity: store.marker_identity,
            decision,
        });
    }
    match inputs.engine {
        Ok(usage) => entries.extend(engine_entries(usage, inputs)),
        Err(reason) => entries.push(Entry {
            id: "docker".to_owned(),
            path: None,
            measured_bytes: None,
            budget_bytes: None,
            identity: None,
            marker_identity: None,
            decision: Decision::Audit {
                reason: reason.clone(),
            },
        }),
    }
    let mut plan = StoresPlan {
        schema: STORES_SCHEMA.to_owned(),
        id: new_id("stores"),
        created_at: timestamp::format_utc(inputs.now),
        entries,
    };
    qualify_reader_exclusion(&mut plan, inputs.programs);
    plan
}

/// The decision for a store that changed at `newest`, after `idle_since`: a build may still write it, so it stays.
pub(crate) fn recently_changed(newest: &str, idle_since: &str) -> Decision {
    Decision::Keep {
        reason: format!(
            "an entry changed at {newest}, after {idle_since}, so a build may write the store"
        ),
    }
}

/// The trim of the store `id` at `path` to `budget` through its own program, or the reason that none runs.
fn trim_decision(id: &str, path: &Path, budget: u64, inputs: &Inputs<'_>) -> Decision {
    match trim_of(id, Some(path), budget, inputs) {
        Some(trim) => match trim.refusal() {
            Some(reason) => Decision::Keep { reason },
            None => Decision::Trim { trim },
        },
        None => Decision::Audit {
            reason: "the store's program offers no trim".to_owned(),
        },
    }
}

/// The eviction of Go's build cache at `path` to `budget`, bound to the directory `identity` that a scan measured.
fn go_eviction(
    path: &Path,
    identity: Option<(u64, u64)>,
    budget: u64,
    inputs: &Inputs<'_>,
) -> Decision {
    let kept = inputs.idle_seconds.saturating_add(USE_PRECISION_SECONDS);
    let since = inputs
        .now
        .saturating_sub(i64::try_from(kept).unwrap_or(i64::MAX));
    // The eviction binds the directory that the scan measured, so a store whose identity the scan could not record,
    // or that another directory replaced since, plans no removal.
    let measured_identity = |eviction: Eviction| {
        if identity == Some((eviction.device, eviction.inode)) {
            Ok(eviction)
        } else {
            Err(format!(
                "{} is not the directory that the scan measured, or the scan recorded no identity of it",
                path.display()
            ))
        }
    };
    match Eviction::of(path, budget, since)
        .and_then(measured_identity)
        .and_then(|eviction| inside_checkout(path).map(|inside| (eviction, inside)))
    {
        // A trim removes nothing beneath a checkout that a client may hold.
        Ok((_, true)) => Decision::Keep {
            reason: "the cache lies inside a checkout".to_owned(),
        },
        Ok((eviction, false)) => Decision::Evict { eviction },
        Err(reason) => Decision::Blocked { reason },
    }
}

/// Plans the evictions that an earlier maintenance run measured and left pending, under the budgets of `inputs`.
/// Each binds the directory that its slice measured, which must still be the store that discovery names under
/// `environment`, by a route that discovery accepts. The record's size only scheduled the eviction, so the caller
/// measures the cache again before any removal.
pub fn plan_pending(
    pending: &[PendingEviction],
    environment: &Environment,
    inputs: &Inputs<'_>,
) -> StoresPlan {
    let entries = pending
        .iter()
        .map(|store| {
            let budget = inputs.budgets.of(&store.id);
            let current = development::store_path(environment, &store.id);
            let mut marker_identity = None;
            let decision = match budget {
                // A record names no authority of its own, so a store that the settings no longer place there keeps
                // its entries.
                _ if current.as_deref() != Some(store.path.as_path()) => Decision::Blocked {
                    reason: format!(
                        "{} is no longer the directory that discovery names for the store",
                        store.path.display()
                    ),
                },
                None => Decision::Audit {
                    reason: "the store has no budget".to_owned(),
                },
                // The path must still lead to the recorded directory by the route that discovery accepts, so a link
                // that replaced a parent beneath the home directory refuses the eviction.
                Some(budget) => {
                    match development::store_identity(environment, store.path.as_path()) {
                        Ok(Some(identity))
                            if identity == (store.device, store.inode)
                                && store.id == GO_BUILD_CACHE =>
                        {
                            go_eviction(store.path.as_path(), Some(identity), budget, inputs)
                        }
                        // The run that performs the trim judges the store's recent changes, since a pending record
                        // states none. It also proves the store's layout again, since a directory may keep its
                        // identity and lose the layout that made it a store.
                        Ok(Some(identity)) if identity == (store.device, store.inode) => {
                            match development::store_layout(
                                environment,
                                &store.id,
                                store.path.as_path(),
                                Some(identity),
                            ) {
                                Ok(marker) => {
                                    marker_identity = marker;
                                    trim_decision(&store.id, store.path.as_path(), budget, inputs)
                                }
                                Err(reason) => Decision::Blocked { reason },
                            }
                        }
                        Ok(_) => Decision::Blocked {
                            reason: format!(
                                "{} no longer leads to the directory that the slice measured",
                                store.path.display()
                            ),
                        },
                        Err(err) => Decision::Blocked {
                            reason: format!("could not read {}: {err}", store.path.display()),
                        },
                    }
                }
            };
            // The record's size only scheduled the work, and the run measures each store that it may trim again. A
            // store that the plan refuses keeps no size, so the report states no deficit from an earlier slice's
            // measure.
            let measured_bytes = matches!(decision, Decision::Trim { .. } | Decision::Evict { .. })
                .then_some(store.measured_bytes);
            Entry {
                id: store.id.clone(),
                path: Some(store.path.clone()),
                measured_bytes,
                budget_bytes: budget,
                identity: Some((store.device, store.inode)),
                marker_identity,
                decision,
            }
        })
        .collect();
    let mut plan = StoresPlan {
        schema: STORES_SCHEMA.to_owned(),
        id: new_id("stores"),
        created_at: timestamp::format_utc(inputs.now),
        entries,
    };
    qualify_reader_exclusion(&mut plan, inputs.programs);
    plan
}

/// Whether a store's program runs on Node. Suds starts such a program through the selected Node by its path, so no
/// search for `node` chooses the runtime.
fn runs_on_node(id: &str) -> bool {
    matches!(id, "npm.cache" | "pnpm.store")
}

/// The directories where a trim's command finds its programs: the path that Suds found beyond the process's own, or
/// the process's. A relative directory names a place in the caller's directory, and each trim runs from the root,
/// so the search keeps no relative directory.
fn inherited_search(programs: &Programs) -> Vec<PathBuf> {
    let search = match &programs.search {
        Some(search) => Some(search.as_os_str().to_owned()),
        None => std::env::var_os("PATH"),
    };
    search
        .map_or_else(Vec::new, |path| std::env::split_paths(&path).collect())
        .into_iter()
        .filter(|directory: &PathBuf| directory.is_absolute())
        .collect()
}

/// The file that `program` names: itself where it is a path, or the first program of that name on `search`. A
/// failure to read a place other than its absence refuses the search with its reason.
fn locate(program: &Path, search: &[PathBuf]) -> Result<Option<PathBuf>, String> {
    // A relative path names a place in the caller's directory, and each trim runs from the root, so no search
    // stands in for it.
    if !program.is_absolute() && program.components().count() > 1 {
        return Err(format!(
            "{} names a path relative to the caller's directory",
            program.display()
        ));
    }
    let holds =
        |path: &Path| runs(path).map_err(|err| format!("could not read {}: {err}", path.display()));
    if program.is_absolute() {
        return Ok(holds(program)?.then(|| program.to_path_buf()));
    }
    for directory in search {
        let path = directory.join(program);
        if holds(&path)? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// The settings that keep pnpm from fetching anything: a `use-node-version` in the user's configuration would
/// download Node before any command answers, and the update notifier asks the registry. A setting on the command
/// line overrides every configuration file, where an empty variable does not.
const PNPM_NO_DOWNLOAD: [&str; 2] = [
    "--config.use-node-version=",
    "--config.update-notifier=false",
];

/// The variables through which Node loads a project's code or writes outside the store. `NODE_OPTIONS` preloads a
/// module, and `NODE_PATH` adds modules. The others name files that Node writes: coverage, a compile cache, and
/// warnings. A probe and a trim run without them, so no discovery runs a project's
/// script or writes a file.
fn preloads() -> Vec<OsString> {
    [
        "NODE_OPTIONS",
        "NODE_PATH",
        "NODE_V8_COVERAGE",
        "NODE_COMPILE_CACHE",
        "NODE_REDIRECT_WARNINGS",
    ]
    .map(OsString::from)
    .to_vec()
}

/// The variables that a probe and a trim set for Node. A program may enable Node's compile cache by itself, and
/// `NODE_DISABLE_COMPILE_CACHE` keeps that cache from writing a file.
fn node_settings() -> Vec<(OsString, OsString)> {
    vec![(
        OsString::from("NODE_DISABLE_COMPILE_CACHE"),
        OsString::from("1"),
    )]
}

/// The search path of a command that the selected Node runs: Node's directory first, for any program that the
/// command itself starts by name, then the inherited directories, which keep the system's programs. The command
/// starts Node by its path, so the search path decides no runtime of the trim itself.
fn search_with(directory: Option<&Path>, inherited: &[PathBuf]) -> Result<OsString, String> {
    let places = directory
        .into_iter()
        .chain(inherited.iter().map(PathBuf::as_path));
    std::env::join_paths(places).map_err(|err| format!("could not join the search path: {err}"))
}

/// The four bytes that begin a native program: ELF, and Mach-O in each byte order and as a universal binary.
const NATIVE_MAGIC: [[u8; 4]; 6] = [
    [0x7f, b'E', b'L', b'F'],
    [0xfe, 0xed, 0xfa, 0xce],
    [0xfe, 0xed, 0xfa, 0xcf],
    [0xce, 0xfa, 0xed, 0xfe],
    [0xcf, 0xfa, 0xed, 0xfe],
    [0xca, 0xfe, 0xba, 0xbe],
];

/// Whether the file at `path` is a native program, which carries its own runtime. Suds reads the four bytes that
/// name the file's format, and only while a person's `suds stores` selects its programs.
fn native_program(bound: &Executable) -> Result<bool, String> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let path = bound.path.as_path();
    let failed = |err: std::io::Error| format!("could not read {}: {err}", path.display());
    // The opening neither waits on a pipe nor follows a link that replaced the file, and the opened file must be the
    // bound one before Suds reads it.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = rustix::fs::open(path, flags, Mode::empty()).map_err(|err| failed(err.into()))?;
    let mut file = fs::File::from(opened);
    let metadata = file.metadata().map_err(failed)?;
    let same = metadata.dev() == bound.device && metadata.ino() == bound.inode;
    if !metadata.is_file() || !same {
        return Err(format!(
            "{} is no longer the file that the selection bound",
            path.display()
        ));
    }
    let mut magic = [0u8; 4];
    match file.read_exact(&mut magic) {
        Ok(()) => Ok(NATIVE_MAGIC.contains(&magic)),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(failed(err)),
    }
}

/// Asks the Node at `node` for the path of the program that runs, and checks that the file it states is `runtime`,
/// by device and inode rather than by the path's spelling. A native file that launches another Node states that
/// other Node, so the selection binds it to no plan. The check confirms an installation that the selection already
/// trusts, and it proves nothing against a program that states a false path.
fn node_states_itself(
    runner: &HelperRunner,
    node: &Path,
    runtime: &Executable,
) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let invocation = Invocation {
        program: node,
        entry: None,
    };
    let question = [OsStr::new("-p"), OsStr::new("process.execPath")];
    let answer = ask(runner, &invocation, &question, Vec::new()).map_err(|reason| {
        format!(
            "{} did not state its own path as Node does: {reason}",
            node.display()
        )
    })?;
    let line = answer.strip_suffix(b"\n").unwrap_or(&answer);
    let stated = Path::new(OsStr::from_bytes(line));
    if !stated.is_absolute() {
        return Err(format!(
            "{} stated no absolute path of the program that runs",
            node.display()
        ));
    }
    let metadata = fs::metadata(stated).map_err(|err| {
        format!(
            "could not read {}, which {} stated: {err}",
            stated.display(),
            node.display()
        )
    })?;
    if (metadata.dev(), metadata.ino()) != (runtime.device, runtime.inode) {
        return Err(format!(
            "{} runs {}, not the Node that the selection bound",
            node.display(),
            stated.display()
        ));
    }
    Ok(())
}

/// Whether a regular file stands at `path`, through its links. An absent file is none, and every other failure of
/// the reading refuses with its reason.
fn file_stands(path: &Path) -> Result<bool, String> {
    match path.metadata() {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(format!("could not read {}: {err}", path.display())),
    }
}

/// How a program that runs on Node starts.
enum Launch {
    /// A native program, which carries its own runtime.
    Native,
    /// A JavaScript entry point that Node runs, with the Node that its own installation holds, where one stands.
    Entry {
        entry: PathBuf,
        node: Option<PathBuf>,
    },
}

/// The reason that `path` is a version manager's dispatcher, which chooses the program that it starts at each run, so
/// starting it binds no program. Suds resolves only mise's dispatchers, through mise's listing, and refuses Volta's
/// and asdf's.
fn dispatcher(path: &Path) -> Option<String> {
    let resolved = fs::canonicalize(path).ok();
    // A link may lead to a dispatcher, so both the path and the file that it names count.
    let beneath = |first: &str, second: &str| {
        let within = |checked: &Path| {
            let parts: Vec<&OsStr> = checked.iter().collect();
            parts
                .windows(2)
                .any(|pair| pair[0] == OsStr::new(first) && pair[1] == OsStr::new(second))
        };
        within(path) || resolved.as_deref().is_some_and(within)
    };
    let named = |name: &str| {
        resolved
            .as_ref()
            .and_then(|resolved| resolved.file_name())
            .is_some_and(|file| file == OsStr::new(name))
    };
    if beneath(".volta", "bin") || named("volta-shim") {
        return Some(format!(
            "{} is a dispatcher of Volta, which chooses its program at each run",
            path.display()
        ));
    }
    if beneath(".asdf", "shims") {
        return Some(format!(
            "{} is a dispatcher of asdf, which chooses its program at each run",
            path.display()
        ));
    }
    None
}

/// How the program `name` at `candidate` starts, and the binding of its file, which Suds binds before it reads it.
/// A JavaScript file runs under Node as itself, npm from Node's distribution runs its own entry point, and only pnpm
/// comes native. Any other launcher starts its runtime by means that no binding proves, so the selection refuses it.
fn launch_of(candidate: &Path, name: &str) -> Result<(Launch, Executable), String> {
    if let Some(reason) = dispatcher(candidate) {
        return Err(reason);
    }
    let bound = Executable::bind(candidate)?;
    // A proxy of Corepack may download its program, so the file that the plan binds must be none.
    if installed::corepack_proxy(bound.path.as_path(), name)? {
        return Err(format!(
            "{} is a proxy of Corepack, which may download its program",
            candidate.display()
        ));
    }
    let javascript = bound
        .path
        .as_path()
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| matches!(extension, "js" | "cjs" | "mjs"));
    let launch = if javascript {
        Launch::Entry {
            entry: candidate.to_path_buf(),
            node: beside_node(candidate)?,
        }
    } else if let Some(distribution) = npm_of_distribution(candidate, name)? {
        distribution
    } else if name == "pnpm" && native_program(&bound)? {
        Launch::Native
    } else {
        return Err(format!(
            "{} is a launcher that starts its runtime by itself, so no binding proves which Node it runs",
            candidate.display()
        ));
    };
    // The file that the classification read must be the file that the plan binds.
    if let Some(reason) = bound.refusal() {
        return Err(format!("it changed while Suds read it: {reason}"));
    }
    Ok((launch, bound))
}

/// The Node beside `candidate`, which a launcher's own installation holds, where one stands.
fn beside_node(candidate: &Path) -> Result<Option<PathBuf>, String> {
    let Some(own) = candidate.parent() else {
        return Ok(None);
    };
    let node = own.join("node");
    let stands = runs(&node).map_err(|err| format!("could not read {}: {err}", node.display()))?;
    Ok(stands.then_some(node))
}

/// npm's entry point and Node in the distribution of Node that holds `candidate` as its `bin/npm`.
fn npm_of_distribution(candidate: &Path, name: &str) -> Result<Option<Launch>, String> {
    if name != "npm" {
        return Ok(None);
    }
    let Some(bin) = candidate.parent() else {
        return Ok(None);
    };
    let Some(installation) = bin.parent() else {
        return Ok(None);
    };
    let entry = installation.join("lib/node_modules/npm/bin/npm-cli.js");
    let Some(node) = beside_node(candidate)? else {
        return Ok(None);
    };
    if !file_stands(&entry)? {
        return Ok(None);
    }
    Ok(Some(Launch::Entry {
        entry,
        node: Some(node),
    }))
}

/// The selection of the programs of one command: the search path, the mise that the search finds, mise's listing,
/// which the selection reads once, and each program that the command resolved before its plan. Each program of one
/// plan therefore comes from one listing, and a trim binds the file that supplied the plan's measures.
pub struct ProgramSelection {
    /// The budget of a run that bounds the selection's questions, whose stop ends each binding that remains.
    tracker: Option<Arc<BudgetTracker>>,
    inherited: Vec<PathBuf>,
    /// The mise that the search finds, or the reason that the search failed, which only a shim of mise needs.
    mise: Result<Option<PathBuf>, String>,
    runner: Arc<HelperRunner>,
    /// mise's listing, with the mise file that wrote it.
    listing: Option<(Executable, Result<installed::Listing, String>)>,
    /// Each program that the command resolved before its plan, by the path that it requested.
    resolved: Vec<(PathBuf, Executable)>,
}

impl ProgramSelection {
    pub fn new(programs: &Programs) -> Self {
        let inherited = inherited_search(programs);
        let mise = locate(&programs.mise, &inherited);
        ProgramSelection {
            inherited,
            mise,
            runner: HelperRunner::new(HelperPolicy::default()),
            listing: None,
            resolved: Vec::new(),
            tracker: None,
        }
    }

    /// A selection whose questions run under the budget of `tracker`, for a run that the budget bounds.
    pub fn with_tracker(programs: &Programs, tracker: &Arc<BudgetTracker>) -> Self {
        let mut selection = ProgramSelection::new(programs);
        selection.runner = HelperRunner::new(HelperPolicy {
            tracker: Some(Arc::clone(tracker)),
            ..HelperPolicy::default()
        });
        selection.tracker = Some(Arc::clone(tracker));
        selection
    }

    /// The mise that a shim at `path` runs, where `path` is a shim.
    fn shim_target(&self, path: &Path) -> Option<PathBuf> {
        let found = self.mise.as_ref().ok().and_then(Option::as_deref);
        installed::mise_of_shim(path, found)
    }

    /// mise's listing, which the selection reads once, through the mise that the search finds. A shim of another
    /// mise names installations that this mise may not list, so the selection refuses it.
    fn listing(&mut self, shim: &Path, target: &Path) -> Result<installed::Listing, String> {
        let mise = match &self.mise {
            Ok(Some(mise)) => mise.clone(),
            Ok(None) => {
                return Err(format!(
                    "{} is a shim of mise, and Suds found no mise to list its installations",
                    shim.display()
                ));
            }
            Err(reason) => return Err(reason.clone()),
        };
        if fs::canonicalize(&mise).ok().as_deref() != Some(target) {
            return Err(format!(
                "{} is a shim of the mise at {}, and the search finds another mise at {}",
                shim.display(),
                target.display(),
                mise.display()
            ));
        }
        // The listing serves a later shim only while the mise that wrote it stands unchanged. A refusal, as of a mise
        // that offers no `bin-paths --json`, serves the same way, since the same file cannot answer otherwise.
        if let Some((writer, listing)) = &self.listing {
            if let Some(reason) = writer.refusal() {
                return Err(format!(
                    "mise changed since it listed its installations: {reason}"
                ));
            }
            return listing.clone();
        }
        let writer = Executable::bind(&mise)?;
        let refused_before = self
            .tracker
            .as_ref()
            .map(|tracker| tracker.refused_launches());
        let listing = installed::Listing::read(&mise, &self.runner);
        // The listing takes two calls, and both must come from the same mise.
        if let Some(reason) = writer.refusal() {
            return Err(format!(
                "mise changed while it listed its installations: {reason}"
            ));
        }
        // A listing that the run's stop or its launch limit cut short says nothing of mise, so a later store asks again
        // and meets the same stop as a stop.
        let cut_short = self.tracker.as_ref().is_some_and(|tracker| {
            tracker.is_stopped() || Some(tracker.refused_launches()) != refused_before
        });
        if !cut_short {
            self.listing = Some((writer, listing.clone()));
        }
        listing
    }

    /// The candidates for the program at `found`: the installations that mise exports for a shim, or the file
    /// itself. Each candidate meets `serves`, which returns what the selection carries into the binding.
    fn candidate<T>(
        &mut self,
        found: &Path,
        serves: &mut dyn FnMut(&mut Self, &Path) -> Result<T, String>,
    ) -> Result<(PathBuf, T), String> {
        let Some(target) = self.shim_target(found) else {
            // A dispatcher of another version manager chooses its program at each run, whichever route found it.
            if let Some(reason) = dispatcher(found) {
                return Err(reason);
            }
            // A proxy of Corepack may download its program, whichever route found it.
            let name = found.file_name().and_then(OsStr::to_str).unwrap_or("");
            if installed::corepack_proxy(found, name)? {
                return Err(format!(
                    "{} is a proxy of Corepack, which may download its program",
                    found.display()
                ));
            }
            let carried = serves(self, found)?;
            return Ok((found.to_path_buf(), carried));
        };
        let name = found
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| format!("{} names no program", found.display()))?
            .to_owned();
        self.select_from_mise(found, &target, &name, serves)
    }

    /// The installation of `name` that Suds selects from mise's listing through the mise at `target`. The result
    /// carries what `serves` returned. The argument `origin` names the path that led the selection to mise.
    fn select_from_mise<T>(
        &mut self,
        origin: &Path,
        target: &Path,
        name: &str,
        serves: &mut dyn FnMut(&mut Self, &Path) -> Result<T, String>,
    ) -> Result<(PathBuf, T), String> {
        let listing = self.listing(origin, target)?;
        let (selected, carried) = installed::select(&listing, name, &mut |candidate| {
            // A program that mise lists may itself lead to a dispatcher, of mise or of another manager.
            if let Some(reason) = dispatcher(&candidate.program) {
                return Err(reason);
            }
            if self.shim_target(&candidate.program).is_some() {
                return Err(format!(
                    "{} leads to a shim of mise, not to an installation",
                    candidate.program.display()
                ));
            }
            serves(self, &candidate.program)
        })?;
        Ok((selected.program, carried))
    }

    /// The program that `program` names, with what `serves` carried from its question.
    fn program<T>(
        &mut self,
        program: &Path,
        serves: &mut dyn FnMut(&mut Self, &Path) -> Result<T, String>,
    ) -> Result<(PathBuf, T), String> {
        if let Some(found) = locate(program, &self.inherited)? {
            return self.candidate(&found, serves);
        }
        // No search finds the program, as a scheduler's short search path may miss each of mise's shims, so mise's
        // own listing of its installations stands in as the place to look.
        let missing = format!(
            "{}: no program {} stands on the search path or in a version manager's directory",
            installed::UNAVAILABLE,
            program.display()
        );
        // A program named by its path is an explicit selection, so no installation of mise stands in for it.
        let bare = !program.is_absolute() && program.components().count() == 1;
        if !bare {
            return Err(missing);
        }
        let mise = match &self.mise {
            Ok(Some(mise)) => mise.clone(),
            Ok(None) => return Err(missing),
            Err(reason) => return Err(reason.clone()),
        };
        let Some(name) = program.file_name().and_then(OsStr::to_str) else {
            return Err(missing);
        };
        let target = fs::canonicalize(&mise)
            .map_err(|err| format!("could not resolve {}: {err}", mise.display()))?;
        self.select_from_mise(&mise, &target, name, serves)
    }

    /// The file that the command runs for `program`, bound: the installation that Suds selects for a shim of mise, or
    /// the file that the search finds. None where neither the search nor mise holds the program. The command reads the
    /// engine's usage through Docker before any plan, and the trims of Docker later bind the same file or refuse.
    pub fn resolve(&mut self, program: &Path) -> Result<Option<Executable>, String> {
        let found = match self.program(program, &mut |_, _| Ok(())) {
            Ok((found, ())) => found,
            // Neither the search nor mise holds the program.
            Err(reason) if reason.starts_with(installed::UNAVAILABLE) => return Ok(None),
            Err(reason) => return Err(reason),
        };
        let executable = Executable::bind(&found)?;
        self.resolved
            .push((program.to_path_buf(), executable.clone()));
        Ok(Some(executable))
    }

    /// Binds each trim of `plan` to the program files that it starts, so the apply runs those files or refuses. A
    /// trim whose program Suds cannot select reads as blocked, with the reason. A selection asks a program about its
    /// store, so a run that starts no program outside Suds binds no trim.
    pub fn bind(&mut self, plan: &mut StoresPlan, programs: &Programs) {
        for entry in &mut plan.entries {
            self.bind_entry(entry, programs);
        }
    }

    /// Binds the trim of one `entry`, as [`ProgramSelection::bind`] binds each trim of a plan.
    pub fn bind_entry(&mut self, entry: &mut Entry, programs: &Programs) {
        let Decision::Trim { trim } = &entry.decision else {
            return;
        };
        // A question that the run's launch limit refused says nothing of the program either.
        let refused_before = self
            .tracker
            .as_ref()
            .map(|tracker| tracker.refused_launches());
        let store = entry.path.as_ref().map(|path| path.as_path().to_path_buf());
        let measured = Measured {
            store: entry.identity,
            marker: entry.marker_identity,
        };
        entry.decision =
            match bind_trim(self, programs, trim, &entry.id, store.as_deref(), measured) {
                Ok(trim) => Decision::Trim { trim },
                // A question that the run's stop cut short says nothing of the program.
                Err(reason)
                    if self.tracker.as_ref().is_some_and(|tracker| {
                        tracker.is_stopped() || Some(tracker.refused_launches()) != refused_before
                    }) =>
                {
                    Decision::Stopped { reason }
                }
                Err(reason) if reason.starts_with(installed::UNAVAILABLE) => {
                    Decision::Unavailable { reason }
                }
                Err(reason) => Decision::Blocked { reason },
            };
    }
}

/// Binds each trim of `plan`, with a selection of its own.
pub fn bind_programs(plan: &mut StoresPlan, programs: &Programs) {
    ProgramSelection::new(programs).bind(plan, programs);
}

/// The variables of a trim's command, with the search path that its runtime needs in place of an inherited one.
fn variables_with_search(trim: &Trim, search: Option<&OsString>) -> Vec<(OsString, OsString)> {
    let mut variables: Vec<(OsString, OsString)> = trim
        .environment
        .iter()
        .filter(|(name, _)| search.is_none() || name != "PATH")
        .map(|(name, path)| (OsString::from(name), path.as_path().as_os_str().to_owned()))
        .collect();
    if let Some(search) = search {
        variables.push((OsString::from("PATH"), search.clone()));
    }
    variables
}

/// How a trim starts its program: the file that the run starts, and the entry point that it runs where the file
/// is Node.
struct Invocation<'a> {
    program: &'a Path,
    entry: Option<&'a Path>,
}

/// Runs `invocation` with `arguments` from the root directory under `variables`, within the runner's deadline and
/// output limit, and returns what it printed. Each question that a selection asks reads state and changes none.
fn ask(
    runner: &HelperRunner,
    invocation: &Invocation<'_>,
    arguments: &[&OsStr],
    variables: Vec<(OsString, OsString)>,
) -> Result<Vec<u8>, String> {
    let mut args: Vec<OsString> = invocation
        .entry
        .map(|entry| entry.as_os_str().to_os_string())
        .into_iter()
        .collect();
    args.extend(arguments.iter().map(|argument| argument.to_os_string()));
    let output = runner
        .run(HelperSpec {
            operation: "program selection".to_owned(),
            program: invocation.program.to_path_buf(),
            args,
            current_dir: Some(PathBuf::from("/")),
            env_set: node_settings().into_iter().chain(variables).collect(),
            env_remove: preloads(),
            stdin: None,
        })
        .map_err(|err| format!("it could not answer: {err}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "it could not answer: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// The version that a program states in the first line of its `--version`, after `prefix`.
fn stated_version(text: &[u8], prefix: &str) -> Option<installed::Version> {
    let text = String::from_utf8_lossy(text);
    let line = text.lines().next()?;
    let version = line
        .trim()
        .strip_prefix(prefix)?
        .split_whitespace()
        .next()?;
    Some(installed::Version::parse(version))
}

/// The version that npm states, which must read as a whole semantic version, as npm writes it: three release
/// numbers, then an optional prerelease and optional build metadata.
fn npm_version(answer: &[u8]) -> Option<installed::Version> {
    // The answer holds the version and its line's end alone, so further output qualifies no candidate.
    let text = std::str::from_utf8(answer).ok()?;
    let line = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    strict_semantic_version(line).then(|| installed::Version::parse(line))
}

/// Whether `text` is a semantic version as SemVer 2.0.0 states one. A number has no leading zero, and each
/// identifier of the prerelease or the build metadata holds ASCII letters, digits, and hyphens.
fn strict_semantic_version(text: &str) -> bool {
    let number = |part: &str| {
        !part.is_empty()
            && part.chars().all(|c| c.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    let identifier = |part: &str| {
        !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let (release_and_prerelease, build) = match text.split_once('+') {
        Some((head, build)) => (head, Some(build)),
        None => (text, None),
    };
    let (release, prerelease) = match release_and_prerelease.split_once('-') {
        Some((release, prerelease)) => (release, Some(prerelease)),
        None => (release_and_prerelease, None),
    };
    let numbers: Vec<&str> = release.split('.').collect();
    let release_holds = numbers.len() == 3 && numbers.iter().all(|part| number(part));
    let prerelease_holds = prerelease.is_none_or(|prerelease| {
        prerelease.split('.').all(|part| {
            let numeric = part.chars().all(|c| c.is_ascii_digit());
            identifier(part) && (!numeric || number(part))
        })
    });
    let build_holds = build.is_none_or(|build| build.split('.').all(identifier));
    release_holds && prerelease_holds && build_holds
}

/// The path that `answer` names, as native bytes without the line's end.
fn answered_path(answer: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = answer;
    while let Some((last, rest)) = bytes.split_last() {
        if *last == b'\n' || *last == b'\r' {
            bytes = rest;
        } else {
            break;
        }
    }
    PathBuf::from(OsStr::from_bytes(bytes))
}

/// The directory of pnpm's layout that `answer` names. It must be one directory of the store itself: a plain name
/// beneath the store, not a link. The path comes from that name, so no trailing separator follows a link.
fn layout_within(store: &Path, answer: &Path) -> Result<PathBuf, String> {
    let lacks = || {
        format!(
            "it keeps its packages in {}, which the store lacks",
            answer.display()
        )
    };
    let name = match answer.components().next_back() {
        Some(Component::Normal(name)) => name,
        _ => return Err(lacks()),
    };
    if answer.parent() != Some(store) {
        return Err(lacks());
    }
    let layout = store.join(name);
    match fs::symlink_metadata(&layout) {
        Ok(metadata) if metadata.is_dir() => Ok(layout),
        Ok(_) => Err(lacks()),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Err(lacks())
        }
        Err(err) => Err(format!("could not read {}: {err}", layout.display())),
    }
}

/// Whether the program at `program` handles the store's actual layout under its effective configuration, and the
/// directory of that layout where the program names one. The program states its own layout, so a configuration
/// that moves the layout moves the answer.
fn serves_layout(
    runner: &HelperRunner,
    id: &str,
    store: Option<&Path>,
    program: &Invocation<'_>,
    variables: Vec<(OsString, OsString)>,
) -> Result<Option<PathBuf>, String> {
    match (id, store) {
        // Each release of pnpm keeps its packages in a directory of the store that names its layout's version, and
        // a release that writes another version reads none of the packages that the store holds.
        ("pnpm.store", Some(store)) => {
            let arguments = [
                OsStr::new("store"),
                OsStr::new("path"),
                OsStr::new("--store-dir"),
                store.as_os_str(),
                OsStr::new(PNPM_NO_DOWNLOAD[0]),
                OsStr::new(PNPM_NO_DOWNLOAD[1]),
            ];
            let answer = answered_path(&ask(runner, program, &arguments, variables)?);
            layout_within(store, &answer).map(Some)
        }
        // The program npm must start under the Node that runs it, so a release that needs a newer Node never reaches
        // the trim.
        // npm 5 brought the `_cacache` layout that the trim removes, so an earlier npm cannot serve the store.
        ("npm.cache", _) => {
            let answer = ask(runner, program, &[OsStr::new("--version")], variables)?;
            let version =
                npm_version(&answer).ok_or_else(|| "it states no version of npm".to_owned())?;
            if version.at_least(&[5]) {
                Ok(None)
            } else {
                Err(format!(
                    "it is npm {version:?}, and npm 5 brought the cache layout that the store holds"
                ))
            }
        }
        // The store's database beneath `p` proves Conan 2's layout, which Conan 1 does not read.
        ("conan.cache", _) => {
            let answer = ask(runner, program, &[OsStr::new("--version")], variables)?;
            let version = stated_version(&answer, "Conan version ")
                .ok_or_else(|| "it states no version".to_owned())?;
            if version.major() == Some(2) {
                Ok(None)
            } else {
                Err(format!(
                    "it is Conan {version:?}, and only Conan 2 reads the database that the store holds"
                ))
            }
        }
        // The adapter admits ccache 4.4 and later.
        ("ccache.cache", _) => {
            let answer = ask(runner, program, &[OsStr::new("--version")], variables)?;
            let version = stated_version(&answer, "ccache version ")
                .ok_or_else(|| "it states no version".to_owned())?;
            if version.at_least(&[4, 4]) {
                Ok(None)
            } else {
                Err(format!(
                    "it is ccache {version:?}, and the adapter admits ccache 4.4 and later"
                ))
            }
        }
        _ => Ok(None),
    }
}

/// The layouts of the pnpm store at `store` other than `layout`: each directory named `v` and a version number. The
/// listing reads names alone.
fn other_layouts(store: &Path, layout: &Path) -> Result<Vec<String>, String> {
    let entries =
        fs::read_dir(store).map_err(|err| format!("could not read {}: {err}", store.display()))?;
    let mut others = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("could not read {}: {err}", store.display()))?;
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        // A layout is a directory of the store itself, and the entry's own type follows no link.
        let directory = entry
            .file_type()
            .map_err(|err| format!("could not read {}: {err}", entry.path().display()))?
            .is_dir();
        if !directory {
            continue;
        }
        let versioned = text
            .strip_prefix('v')
            .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()));
        if versioned && entry.path() != layout {
            others.push(text.to_owned());
        }
    }
    others.sort();
    Ok(others)
}

/// The identities of the directories that the scan measured for a store: its own and its first marker's.
#[derive(Debug, Clone, Copy)]
struct Measured {
    store: Option<(u64, u64)>,
    marker: Option<(u64, u64)>,
}

/// What one candidate carries out of the selection's question: the files that answered, the entry point that Node
/// ran, the search path that it answered under, and the directory of the store's layout.
struct Served {
    bound: Vec<Executable>,
    entry: Option<PathBuf>,
    search: Option<OsString>,
    layout: Option<PathBuf>,
}

/// Asks the question of `invocation`, whose files `bound` holds, under `search`, and checks that the same files
/// stood through the answer, so the plan binds the files that answered.
fn ask_bound(
    selection: &ProgramSelection,
    trim: &Trim,
    id: &str,
    store: Option<&Path>,
    invocation: &Invocation<'_>,
    bound: Vec<Executable>,
    search: Option<OsString>,
) -> Result<Served, String> {
    let variables = variables_with_search(trim, search.as_ref());
    let layout = serves_layout(&selection.runner, id, store, invocation, variables)?;
    for executable in &bound {
        if let Some(reason) = executable.refusal() {
            return Err(format!("it changed while it answered: {reason}"));
        }
    }
    Ok(Served {
        bound,
        entry: invocation.entry.map(Path::to_path_buf),
        search,
        layout,
    })
}

/// Binds `trim` to the files that it starts: the installation that Suds selects for a shim of mise, or the file
/// that the search found. A program that runs on Node starts as its entry point under the selected Node, by Node's
/// path, unless it is a native program that carries its own runtime. The plan binds the files that answered the
/// selection's question.
fn bind_trim(
    selection: &mut ProgramSelection,
    programs: &Programs,
    trim: &Trim,
    id: &str,
    store: Option<&Path>,
    measured: Measured,
) -> Result<Trim, String> {
    let Measured {
        store: measured,
        marker,
    } = measured;
    let inherited = selection.inherited.clone();
    let name = trim
        .program
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_owned();
    let mut serves = |selection: &mut ProgramSelection,
                      candidate: &Path|
     -> Result<Served, String> {
        let alone = Invocation {
            program: candidate,
            entry: None,
        };
        if !runs_on_node(id) {
            let bound = vec![Executable::bind(candidate)?];
            return ask_bound(selection, trim, id, store, &alone, bound, None);
        }
        let (launch, program) = launch_of(candidate, &name)?;
        let (entry, beside) = match launch {
            // A native pnpm keeps the search path without its relative directories, like every other trim.
            Launch::Native => {
                let search = search_with(None, &inherited)?;
                return ask_bound(
                    selection,
                    trim,
                    id,
                    store,
                    &alone,
                    vec![program],
                    Some(search),
                );
            }
            Launch::Entry { entry, node } => (entry, node),
        };
        // The plan binds the entry point once, and that bound file must be no proxy of Corepack, which may download
        // its program.
        let bound_entry = if entry == program.lookup.as_path() {
            program.clone()
        } else {
            Executable::bind(&entry)?
        };
        if installed::corepack_proxy(bound_entry.path.as_path(), &name)? {
            return Err(format!(
                "{} is a proxy of Corepack, which may download its program",
                entry.display()
            ));
        }
        // Each candidate Node answers the question with the entry point, so the selection prefers an older Node
        // that serves the store to a newer one that cannot run it.
        let mut with_node = |selection: &mut ProgramSelection,
                             node: &Path|
         -> Result<Served, String> {
            // A dispatcher of another version manager chooses its Node at each run, and a script stands in
            // for a Node that no binding proves, so only a native Node binds.
            if let Some(reason) = dispatcher(node) {
                return Err(reason);
            }
            let runtime = Executable::bind(node)?;
            if !native_program(&runtime)? {
                return Err(format!(
                    "{} is a launcher of Node, not Node itself, so no binding proves which Node runs",
                    node.display()
                ));
            }
            node_states_itself(&selection.runner, node, &runtime)?;
            // The plan binds Node, the entry point by the path that found it, and the launcher where it is
            // another file. Node receives the entry's exact resolved file.
            let mut bound = vec![runtime, bound_entry.clone()];
            if entry != program.lookup.as_path() {
                bound.push(program.clone());
            }
            let exact = bound[1].path.as_path().to_path_buf();
            let search = search_with(node.parent(), &inherited)?;
            let invocation = Invocation {
                program: node,
                entry: Some(&exact),
            };
            ask_bound(selection, trim, id, store, &invocation, bound, Some(search))
        };
        let (_, served) = match beside {
            Some(beside) => selection.candidate(&beside, &mut with_node)?,
            None => selection.program(&programs.node, &mut with_node)?,
        };
        Ok(served)
    };
    let (_, served) = selection.program(&trim.program, &mut serves)?;
    // A program that the command resolved before its plan, as Docker for the engine's reading, must be the file that
    // supplied those measures, whatever file the selection takes now.
    let earlier = selection
        .resolved
        .iter()
        .find(|(requested, earlier)| {
            requested == &trim.program || earlier.lookup.as_path() == trim.program
        })
        .map(|(_, earlier)| earlier);
    if let Some(earlier) = earlier
        && served.bound.first() != Some(earlier)
    {
        return Err(format!(
            "{} changed since the command read the engine through it",
            trim.program.display()
        ));
    }
    let mut trim = trim.clone();
    if let Some(search) = served.search {
        trim.environment.retain(|(name, _)| name != "PATH");
        trim.environment
            .push(("PATH".to_owned(), NativePath::new(PathBuf::from(search))));
    }
    // A trim of pnpm acts on its own layout alone, so the plan names each other layout of the store, which no
    // selected pnpm serves.
    if let (Some(store), Some(layout)) = (store, served.layout.as_deref()) {
        let others = other_layouts(store, layout)?;
        if !others.is_empty() {
            trim.removes = format!(
                "{} in the layout {}, while no selected pnpm serves {}",
                trim.removes,
                layout.file_name().unwrap_or_default().to_string_lossy(),
                others.join(", ")
            );
        }
    }
    // The run checks the store and its layout's directory again, so a link swapped in after the plan carries no
    // removal outside the store.
    if let Some(store) = store {
        let bound = BoundDirectory::bind(store)?;
        // The store that the plan binds must be the directory whose measure the plan carries. Where the scan
        // recorded no directory, or the directory disappeared since, nothing proves the measure, and the store's
        // program could create the store.
        if measured.is_none() || bound.identity != measured {
            return Err(format!(
                "{} changed since the scan measured it, or the scan recorded no identity of it",
                store.display()
            ));
        }
        let store_stands = bound.identity.is_some();
        trim.directories.push(bound);
        // The trim of npm removes `_cacache`, which is also its marker, so that directory binds as the scan saw it.
        if id == "npm.cache" {
            let cache = BoundDirectory::bind(&store.join("_cacache"))?;
            // A store that stands proves npm's layout only through a directory `_cacache`, so a store without one
            // binds no trim.
            let unproven = store_stands && cache.identity.is_none();
            if unproven || cache.identity != marker {
                return Err(format!(
                    "{} is not the directory that the scan found as npm's marker",
                    store.join("_cacache").display()
                ));
            }
            trim.directories.push(cache);
        }
    }
    if let (Some(store), Some(layout)) = (store, served.layout) {
        trim.unlinked.push(NativePath::new(store.to_path_buf()));
        trim.unlinked.push(NativePath::new(layout.clone()));
        trim.directories.push(BoundDirectory::bind(&layout)?);
        trim.layout = Some(NativePath::new(layout));
    }
    trim.entry = served.entry.map(NativePath::new);
    trim.bound = served.bound;
    Ok(trim)
}

fn engine_entries(usage: &EngineUsage, inputs: &Inputs<'_>) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (id, measured) in [
        (DOCKER_IMAGES, usage.images),
        (DOCKER_BUILD_CACHE, usage.build_cache),
        (DOCKER_ANONYMOUS_VOLUMES, usage.unused_anonymous_volumes),
    ] {
        let budget = inputs.budgets.of(id);
        let decision = match budget {
            None => Decision::Audit {
                reason: "the store has no budget".to_owned(),
            },
            Some(budget) if measured <= budget => Decision::Within,
            Some(budget) => match trim_of(id, None, budget, inputs) {
                Some(trim) => Decision::Trim { trim },
                None => Decision::Audit {
                    reason: "the store's program offers no trim".to_owned(),
                },
            },
        };
        entries.push(Entry {
            id: id.to_owned(),
            path: None,
            measured_bytes: Some(measured),
            budget_bytes: budget,
            identity: None,
            marker_identity: None,
            decision,
        });
    }
    if !usage.unused_named_volumes.is_empty() {
        entries.push(Entry {
            id: DOCKER_NAMED_VOLUMES.to_owned(),
            path: None,
            measured_bytes: Some(
                usage
                    .unused_named_volumes
                    .iter()
                    .map(|(_, bytes)| bytes)
                    .sum(),
            ),
            budget_bytes: None,
            identity: None,
            marker_identity: None,
            decision: Decision::AwaitsPerson {
                names: usage
                    .unused_named_volumes
                    .iter()
                    .map(|(name, _)| name.clone())
                    .collect(),
            },
        });
    }
    if !usage.volumes_in_use.is_empty() {
        entries.push(Entry {
            id: DOCKER_VOLUMES_IN_USE.to_owned(),
            path: None,
            measured_bytes: Some(usage.volumes_in_use.iter().map(|(_, bytes)| bytes).sum()),
            budget_bytes: None,
            identity: None,
            marker_identity: None,
            decision: Decision::Audit {
                reason: volumes_in_use_reason(&usage.volumes_in_use),
            },
        });
    }
    entries
}

/// The reason that a plan states for the volumes in use. Nothing in the
/// engine's layout proves a volume derived, and a container holds each one,
/// so Suds trims none and names the largest for a person to see.
fn volumes_in_use_reason(volumes: &[(String, u64)]) -> String {
    let named: Vec<String> = volumes
        .iter()
        .take(VOLUMES_IN_USE_NAMED)
        .map(|(name, bytes)| format!("{name} ({})", binary_size(*bytes)))
        .collect();
    let mut reason = format!(
        "a container uses each volume, so only its owner removes one: {}",
        named.join(", ")
    );
    let others = volumes.len().saturating_sub(VOLUMES_IN_USE_NAMED);
    if others > 0 {
        reason.push_str(&format!(", and {others} more"));
    }
    reason
}

/// A size in binary units with one decimal place, as a person reads it in
/// a reason.
fn binary_size(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    #[expect(
        clippy::cast_precision_loss,
        reason = "the figure is for display, and one decimal place hides the loss"
    )]
    let value = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GiB", value / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", value / MIB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// The result of one stores run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoresReport {
    pub schema: String,
    pub run: String,
    pub plan: String,
    pub authority: Authority,
    pub status: RunStatus,
    pub freed_bytes: u64,
    pub trims: Vec<TrimOutcome>,
    /// What became of each store of the plan, in the plan's order, whether or not the run trimmed it.
    pub stores: Vec<StoreOutcome>,
}

/// What became of one store in a run, in a form that automation matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrimState {
    /// Suds could not measure the store, so the run decided nothing about it.
    NotMeasured,
    /// The store lies within its budget.
    WithinBudget,
    /// This run trims no store of this kind, as maintenance trims no store through a program outside Suds.
    NotScheduled,
    /// A rule of the plan keeps the store, or its entries wait for a person.
    Protected,
    /// A check before the trim's program refused it.
    Blocked,
    /// The store has no budget, or its program offers no trim.
    Unsupported,
    /// The run's budget stopped before the trim.
    Stopped,
    /// The trim's program could not start.
    FailedToLaunch,
    /// The trim ran and failed, or Suds could not measure the store after it.
    Failed,
    /// The trim ran, and the store's measure did not fall.
    FreedNothing,
    /// The trim ran, and the store's measure fell.
    Freed,
}

/// One store's outcome in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreOutcome {
    pub store: String,
    /// The store's directory, which names it beside another store of the same identifier, or none for a store of
    /// the container engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<NativePath>,
    pub state: TrimState,
    /// Why the store reached its state, where a reason exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The store's measure when Suds planned the run, or none where Suds could not measure it.
    pub measured_bytes: Option<u64>,
    /// The store's measure after its trim, where the trim ran and Suds measured the store again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_bytes: Option<u64>,
    pub budget_bytes: Option<u64>,
    /// How far the store's latest measure stands beyond its budget, or none where it stands within it or Suds
    /// knows no measure or budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deficit_bytes: Option<u64>,
}

/// The outcome of one store's trim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrimOutcome {
    pub store: String,
    pub command: String,
    pub before_bytes: u64,
    /// The store's size after the trim, or none when the trim failed.
    pub after_bytes: Option<u64>,
    pub failure: Option<String>,
}

/// The identifier that binds the whole content of `plan`: the SHA-256 digest of the plan's record without its own
/// identifier. A record that changed after Suds saved it no longer matches its identifier.
pub fn sealed_id(plan: &StoresPlan) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut content = plan.clone();
    content.id = String::new();
    let bytes =
        serde_json::to_vec(&content).map_err(|err| format!("could not encode the plan: {err}"))?;
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("stores-{digest}"))
}

/// Gives `plan` the identifier that binds its content, so a person who saves it applies it by that identifier alone.
pub fn seal(plan: &mut StoresPlan) -> Result<(), String> {
    plan.id = sealed_id(plan)?;
    Ok(())
}

/// The plan that the journal records as `id`, as a person inspected it. A record whose content no longer matches its
/// identifier refuses the whole plan. A store that a trim or an eviction began after the record holds no longer what
/// the plan measured, so its entry reads as blocked, and the record itself stays unchanged.
pub fn recorded(journal: &Journal, id: &str) -> Result<StoresPlan, String> {
    let records = journal.records();
    let Some((position, plan)) =
        records
            .iter()
            .enumerate()
            .find_map(|(position, record)| match &record.event {
                Event::StoresPlanned { plan } if plan.id == id => Some((position, plan)),
                _ => None,
            })
    else {
        return Err(format!("the journal records no plan of trims {id}"));
    };
    if sealed_id(plan)? != id {
        return Err(format!(
            "the journal's record of the plan {id} no longer matches its identifier, so Suds applies none of it"
        ));
    }
    let changed: std::collections::HashSet<&str> = records[position + 1..]
        .iter()
        .filter_map(|record| match &record.event {
            Event::StoreTrimStarted { store, .. } => Some(store.as_str()),
            _ => None,
        })
        .collect();
    let mut plan = plan.clone();
    for entry in &mut plan.entries {
        if changed.contains(entry.id.as_str())
            && matches!(
                entry.decision,
                Decision::Trim { .. } | Decision::Evict { .. }
            )
        {
            entry.decision = Decision::Blocked {
                reason: format!(
                    "a trim of {} began after Suds saved the plan, so the plan's measure of it no longer holds",
                    entry.id
                ),
            };
        }
    }
    Ok(plan)
}

/// What the boundary of every store mutation reads: Suds' own state, for the registry and the published reading, and
/// the environment that names each store's layout.
pub struct Boundary<'a> {
    pub directories: &'a crate::state::Directories,
    pub environment: &'a Environment,
}

/// Marks each trim of `plan` whose store `programs` names among those whose program excludes its readers.
pub fn qualify_reader_exclusion(plan: &mut StoresPlan, programs: &Programs) {
    for entry in &mut plan.entries {
        if let Decision::Trim { trim } = &mut entry.decision {
            trim.excludes_readers = programs.excluding_readers.contains(&entry.id);
        }
    }
}

/// Blocks each trim of `plan` whose program cannot prove that no other process reads or writes an entry that it
/// removes. A run then spends none of its budget on a question to a program whose trim the boundary would refuse.
pub fn block_trims_without_reader_exclusion(plan: &mut StoresPlan) {
    for entry in &mut plan.entries {
        block_trim_without_reader_exclusion(entry);
    }
}

/// Blocks the trim of one `entry` whose program cannot prove that it excludes the store's readers, as
/// [`block_trims_without_reader_exclusion`] does for a plan.
pub fn block_trim_without_reader_exclusion(entry: &mut Entry) {
    if let Decision::Trim { trim } = &entry.decision
        && !trim.excludes_readers
    {
        entry.decision = Decision::Blocked {
            reason: reader_exclusion_refusal(&entry.id),
        };
    }
}

/// The reason that the boundary gives for a trim whose program cannot prove that it excludes the store's readers.
pub fn reader_exclusion_refusal(id: &str) -> String {
    format!(
        "the program of {id} cannot prove that no other process reads or writes an entry that it removes, so Suds \
         refuses the trim"
    )
}

/// Runs each trim of `plan` and measures each store again through `measure`. Each trim first passes `boundary`, which
/// every store mutation passes. Then `mutation` refuses it where a pass that counted the store cannot take its mark.
/// One failure leaves the other trims to proceed, and a journal failure stops the run.
pub fn apply(
    journal: &mut Journal,
    plan: &StoresPlan,
    authority: Authority,
    mutation: &mut Mutation,
    environment: &Environment,
    measure: &mut dyn FnMut(&Entry) -> Result<u64, String>,
) -> Result<StoresReport, JournalError> {
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let directories = mutation.directories().clone();
    let boundary = Boundary {
        directories: &directories,
        environment,
    };
    apply_gated(
        journal,
        plan,
        authority,
        &tracker,
        true,
        &boundary,
        measure,
        &mut |entry| {
            mutation.before_store_removal(
                &entry.id,
                entry.path.as_ref().map(|path| path.as_path()),
                entry.identity,
            )
        },
    )
}

/// Like [`apply`], checking `tracker` before each entry and optionally
/// skipping external subprocess trims so automatic maintenance avoids
/// unbounded external store adapters.
pub fn apply_with_tracker(
    journal: &mut Journal,
    plan: &StoresPlan,
    authority: Authority,
    tracker: &Arc<BudgetTracker>,
    allow_external_trims: bool,
    boundary: &Boundary,
    measure: &mut dyn FnMut(&Entry) -> Result<u64, String>,
) -> Result<StoresReport, JournalError> {
    apply_gated(
        journal,
        plan,
        authority,
        tracker,
        allow_external_trims,
        boundary,
        measure,
        &mut |_| Ok(()),
    )
}

/// Like [`apply_with_tracker`], calling `before_removal` for an eviction immediately before its first removal, and
/// for a trim through another program immediately before the program starts. A failure of that call refuses the
/// trim, which then removes nothing.
#[allow(clippy::too_many_arguments)]
pub fn apply_gated(
    journal: &mut Journal,
    plan: &StoresPlan,
    authority: Authority,
    tracker: &Arc<BudgetTracker>,
    allow_external_trims: bool,
    boundary: &Boundary,
    measure: &mut dyn FnMut(&Entry) -> Result<u64, String>,
    before_removal: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<StoresReport, JournalError> {
    apply_prepared(
        journal,
        plan,
        authority,
        tracker,
        allow_external_trims,
        boundary,
        &mut |_| {},
        measure,
        before_removal,
    )
}

/// Like [`apply_gated`], calling `prepare` on each entry immediately before the run decides it, so a caller measures
/// and qualifies a store only when its turn comes. A stop during one store's trim then leaves every earlier store
/// already decided.
#[allow(clippy::too_many_arguments)]
pub fn apply_prepared(
    journal: &mut Journal,
    plan: &StoresPlan,
    authority: Authority,
    tracker: &Arc<BudgetTracker>,
    allow_external_trims: bool,
    boundary: &Boundary,
    prepare: &mut dyn FnMut(&mut Entry),
    measure: &mut dyn FnMut(&Entry) -> Result<u64, String>,
    before_removal: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<StoresReport, JournalError> {
    // Every route to a store's mutation passes this boundary before the caller's own check, so no caller can run a
    // trim or an eviction past it. The run takes the registry's lock at its first mutation and holds it to the end.
    let mut registry_lock = None;
    let mut before_removal = |entry: &Entry| -> Result<(), String> {
        crate::maintain::store_gate(
            boundary.directories,
            boundary.environment,
            tracker,
            &mut registry_lock,
            entry,
        )?;
        before_removal(entry)
    };
    let before_removal = &mut before_removal;
    let run = new_id("run");
    journal.append(Event::StoresStarted {
        run: run.clone(),
        plan: plan.id.clone(),
        authority,
    })?;
    let mut trims = Vec::new();
    let mut stores = Vec::new();
    for planned in &plan.entries {
        let mut prepared = planned.clone();
        prepare(&mut prepared);
        let entry = &prepared;
        let (state, reason) = match &entry.decision {
            Decision::Within => (TrimState::WithinBudget, None),
            Decision::Audit { reason } if entry.measured_bytes.is_none() => {
                (TrimState::NotMeasured, Some(reason.clone()))
            }
            Decision::Audit { reason } => (TrimState::Unsupported, Some(reason.clone())),
            Decision::Keep { reason } => (TrimState::Protected, Some(reason.clone())),
            Decision::Blocked { reason } => (TrimState::Blocked, Some(reason.clone())),
            Decision::Stopped { reason } => (TrimState::Stopped, Some(reason.clone())),
            Decision::Unavailable { reason } => (TrimState::Unsupported, Some(reason.clone())),
            Decision::AwaitsPerson { names } => (
                TrimState::Protected,
                Some(format!(
                    "{} named volumes wait for a person's approval",
                    names.len()
                )),
            ),
            Decision::Trim { .. } if !allow_external_trims => (
                TrimState::NotScheduled,
                Some("this run trims no store through a program outside Suds".to_owned()),
            ),
            Decision::Trim { .. } | Decision::Evict { .. } => {
                let (trim, outcome) =
                    run_trim(journal, &run, entry, tracker, measure, before_removal)?;
                trims.push(trim);
                stores.push(store_outcome(
                    entry, outcome.0, outcome.1, outcome.2, outcome.3,
                ));
                continue;
            }
        };
        stores.push(store_outcome(entry, state, reason, None, false));
    }
    let succeeded = trims.iter().filter(|trim| trim.failure.is_none()).count();
    let freed_bytes = trims
        .iter()
        .filter_map(|trim| Some(trim.before_bytes.saturating_sub(trim.after_bytes?)))
        .sum();
    let status = RunStatus::from_counts(succeeded, trims.len());
    journal.append(Event::StoresCompleted {
        run: run.clone(),
        status,
        freed_bytes,
    })?;
    Ok(StoresReport {
        schema: STORES_RUN_SCHEMA.to_owned(),
        run,
        plan: plan.id.clone(),
        authority,
        status,
        freed_bytes,
        trims,
        stores,
    })
}

/// The state of a store whose trim the run attempts, its reason, its measure after the trim, and whether a program that
/// ran may have changed the store without a measure after it.
type Attempt = (TrimState, Option<String>, Option<u64>, bool);

/// Runs the trim or the eviction of `entry`, journals it, and measures the store again.
fn run_trim(
    journal: &mut Journal,
    run: &str,
    entry: &Entry,
    tracker: &Arc<BudgetTracker>,
    measure: &mut dyn FnMut(&Entry) -> Result<u64, String>,
    before_removal: &mut dyn FnMut(&Entry) -> Result<(), String>,
) -> Result<(TrimOutcome, Attempt), JournalError> {
    let command = match &entry.decision {
        Decision::Trim { trim } => trim.display(),
        Decision::Evict { eviction } => eviction.display(),
        _ => String::new(),
    };
    let before_bytes = entry.measured_bytes.unwrap_or(0);
    if tracker.is_stopped() {
        let reason = "stopped by execution budget".to_owned();
        journal.append(Event::StoreTrimFailed {
            run: run.to_owned(),
            store: entry.id.clone(),
            reason: reason.clone(),
        })?;
        let trim = TrimOutcome {
            store: entry.id.clone(),
            command,
            before_bytes,
            after_bytes: None,
            failure: Some(reason.clone()),
        };
        return Ok((trim, (TrimState::Stopped, Some(reason), None, false)));
    }
    journal.append(Event::StoreTrimStarted {
        run: run.to_owned(),
        store: entry.id.clone(),
        command: command.clone(),
    })?;
    let ran = match &entry.decision {
        Decision::Evict { eviction } => eviction
            .run_bounded(&|| tracker.is_stopped(), &mut || before_removal(entry))
            .map_err(|failure| match failure {
                crate::go_cache::EvictionFailure::Refused(reason) => TrimFailure::Refused(reason),
                crate::go_cache::EvictionFailure::Failed(reason) => TrimFailure::Run(reason),
                crate::go_cache::EvictionFailure::Stopped(reason) => TrimFailure::Stopped(reason),
            }),
        Decision::Trim { trim } => trim.run(tracker, &mut || before_removal(entry)),
        _ => Ok(()),
    };
    // A measure that fails after a trim that ran leaves the trim's effect unknown.
    let outcome = ran.and_then(|()| measure(entry).map_err(TrimFailure::Run));
    journal.append(match &outcome {
        Ok(after) => Event::StoreTrimmed {
            run: run.to_owned(),
            store: entry.id.clone(),
            before_bytes,
            after_bytes: *after,
        },
        Err(failure) => Event::StoreTrimFailed {
            run: run.to_owned(),
            store: entry.id.clone(),
            reason: failure.reason().to_owned(),
        },
    })?;
    let attempt = match &outcome {
        Ok(after) if *after < before_bytes => (TrimState::Freed, None, Some(*after), false),
        Ok(after) => (TrimState::FreedNothing, None, Some(*after), false),
        Err(failure) => (
            failure.state(),
            Some(failure.reason().to_owned()),
            None,
            failure.may_have_changed(),
        ),
    };
    let trim = TrimOutcome {
        store: entry.id.clone(),
        command,
        before_bytes,
        after_bytes: outcome.as_ref().ok().copied(),
        failure: outcome.err().map(|failure| failure.reason().to_owned()),
    };
    Ok((trim, attempt))
}

/// The outcome of `entry` in a run, with its deficit.
fn store_outcome(
    entry: &Entry,
    state: TrimState,
    reason: Option<String>,
    after_bytes: Option<u64>,
    may_have_changed: bool,
) -> StoreOutcome {
    // A program that ran and failed, or that the run stopped while it ran, may have changed the store, so its size is
    // unknown. A trim that never started left the store as the plan measured it, so that measure still states the
    // deficit.
    let latest = match state {
        TrimState::Freed | TrimState::FreedNothing => after_bytes,
        _ if may_have_changed => None,
        TrimState::Failed => None,
        _ => entry.measured_bytes,
    };
    let deficit_bytes = match (latest, entry.budget_bytes) {
        (Some(latest), Some(budget)) if latest > budget => Some(latest - budget),
        _ => None,
    };
    StoreOutcome {
        store: entry.id.clone(),
        path: entry.path.clone(),
        state,
        reason,
        measured_bytes: entry.measured_bytes,
        after_bytes,
        budget_bytes: entry.budget_bytes,
        deficit_bytes,
    }
}

/// A store's size after its trim: a directory's allocated bytes, or the
/// engine's own figure for one of its stores.
pub fn measure_after(entry: &Entry, docker: &Path) -> Result<u64, String> {
    measure_after_with_tracker(
        entry,
        docker,
        Arc::new(BudgetTracker::new(Budget::default())).as_ref(),
    )
}

/// The allocated bytes of the directory `path`, measured within `tracker`. The moment `when`, such as "after the
/// trim", names the measure in the reason of a failure.
pub(crate) fn measure_directory(
    path: &Path,
    tracker: &Arc<BudgetTracker>,
    when: &str,
) -> Result<u64, String> {
    measure_directory_with_change(path, tracker, when).map(|(bytes, _)| bytes)
}

/// The first checkout beneath the store at `path`, walked within `tracker`, or none. A trim that removes the whole
/// store would remove a checkout inside it along with the store's entries, and a marker proves the store's layout, not
/// that every entry beneath it is the store's own. A walk that could not read an entry, met a mount point, or stopped
/// cannot exclude a checkout, so it is an error.
pub(crate) fn checkout_beneath(
    path: &Path,
    tracker: &Arc<BudgetTracker>,
) -> Result<Option<PathBuf>, String> {
    // The survey reads the entries beneath its start alone, so the store's own `.git` entry needs a check of its own.
    match fs::symlink_metadata(path.join(".git")) {
        Ok(_) => return Ok(Some(path.to_path_buf())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!(
                "Suds could not read whether {} is a checkout: {err}",
                path.display()
            ));
        }
    }
    let mut scan = SharedScan::with_tracker(Arc::clone(tracker));
    let (_, survey, repositories) = development::survey_tree_with(path, &mut scan, &mut |_, _| {});
    if let Some(repository) = repositories.into_iter().next() {
        return Ok(Some(repository));
    }
    if scan.is_stopped() {
        return Err(format!(
            "the execution budget stopped the search of {} for a checkout",
            path.display()
        ));
    }
    if !survey.is_clear() {
        return Err(format!(
            "Suds could not search {} for a checkout: {} entries were unreadable and {} mount points lie beneath it",
            path.display(),
            survey.error_count,
            survey.skipped_mount_count
        ));
    }
    Ok(None)
}

/// Like [`measure_directory`], with the time of the newest change beneath `path`, in RFC 3339 form and UTC.
pub(crate) fn measure_directory_with_change(
    path: &Path,
    tracker: &Arc<BudgetTracker>,
    when: &str,
) -> Result<(u64, Option<String>), String> {
    let mut scan = SharedScan::with_tracker(Arc::clone(tracker));
    let (measure, survey, _) = development::survey_tree_with(path, &mut scan, &mut |_, _| {});
    if scan.is_stopped() {
        return Err(format!(
            "the execution budget stopped the measure of {} {when}",
            path.display()
        ));
    }
    // A measurement that could not read an entry states no size, so the run records a failure and claims no freed
    // space.
    if !survey.is_clear() {
        return Err(format!(
            "Suds could not measure {} {when}: {} entries were unreadable and {} mount points lie beneath it",
            path.display(),
            survey.error_count,
            survey.skipped_mount_count
        ));
    }
    Ok((measure.allocated_bytes, measure.newest_modified))
}

/// Like [`measure_after`], sharing an execution `tracker` for directory re-measurement.
pub(crate) fn measure_after_with_tracker(
    entry: &Entry,
    docker: &Path,
    tracker: &Arc<BudgetTracker>,
) -> Result<u64, String> {
    if let Some(path) = &entry.path {
        // A successful `go clean -modcache` removes the cache's directory itself, so its absence after the trim is a
        // store emptied, and Suds confirms that absence rather than reading it as a failed measure.
        if entry.id == "go.module-cache" {
            match fs::symlink_metadata(path.as_path()) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
                Err(err) => {
                    return Err(format!(
                        "could not read {} after the trim: {err}",
                        path.display()
                    ));
                }
                Ok(_) => {}
            }
        }
        return measure_directory(path.as_path(), tracker, "after the trim");
    }
    // Only a person's run trims the container engine, and it reads the engine's usage after the trim as it read it
    // before, so both measures meet the same limits.
    let usage = engine_usage_with_tracker(docker, tracker)?;
    Ok(match entry.id.as_str() {
        DOCKER_IMAGES => usage.images,
        DOCKER_BUILD_CACHE => usage.build_cache,
        DOCKER_ANONYMOUS_VOLUMES => usage.unused_anonymous_volumes,
        _ => 0,
    })
}

/// A word of a command, for a caller that names a budget on a command line.
pub fn parse_budget(word: &OsString) -> Result<(String, u64), String> {
    let text = word.to_string_lossy();
    let (id, size) = text
        .split_once('=')
        .ok_or_else(|| format!("{text} is not a budget of the form STORE=SIZE"))?;
    let bytes = parse_size(size).ok_or_else(|| format!("{size} is not a size, such as 10G"))?;
    Ok((id.to_owned(), bytes))
}

#[cfg(test)]
mod tests {
    use super::{parse_engine_usage, parse_size};

    #[test]
    fn parses_the_engine_units_and_a_budget_units() {
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("447.4MB"), Some(447_400_000));
        assert_eq!(parse_size("3.67GB"), Some(3_670_000_000));
        assert_eq!(parse_size("10G"), Some(10 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("500M"), Some(500 * 1024 * 1024));
        assert_eq!(parse_size("1024"), Some(1024));
        assert_eq!(parse_size("ten"), None);
        assert_eq!(parse_size("5 parsecs"), None);
    }

    #[test]
    fn reads_the_engine_usage_and_separates_the_volumes() {
        let report = br#"{
            "Images": [{"UniqueSize": "2GB"}, {"UniqueSize": "500MB"}],
            "BuildCache": [{"Size": "1GB"}, {"Size": "0B"}],
            "Volumes": [
                {"Name": "aaa", "Labels": "com.docker.volume.anonymous=", "Links": "0", "Size": "100MB"},
                {"Name": "bbb", "Labels": "com.docker.volume.anonymous=", "Links": "1", "Size": "900MB"},
                {"Name": "database", "Labels": "", "Links": "0", "Size": "300MB"},
                {"Name": "postgres", "Labels": "", "Links": "1", "Size": "6.4GB"},
                {"Name": "engine-state", "Labels": "", "Links": "2", "Size": "127.5GB"}
            ],
            "Containers": []
        }"#;
        let usage = parse_engine_usage(report).unwrap();
        assert_eq!(usage.images, 2_500_000_000);
        assert_eq!(usage.build_cache, 1_000_000_000);
        assert_eq!(usage.unused_anonymous_volumes, 100_000_000);
        assert_eq!(
            usage.unused_named_volumes,
            [("database".to_owned(), 300_000_000)]
        );
        // A volume that a container uses joins no trimmed store, and the
        // largest leads.
        assert_eq!(
            usage.volumes_in_use,
            [
                ("engine-state".to_owned(), 127_500_000_000),
                ("postgres".to_owned(), 6_400_000_000),
                ("bbb".to_owned(), 900_000_000),
            ]
        );
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    /// A run reduces Go's build cache itself and each store whose program it qualifies, and no store that only
    /// reports its size.
    #[test]
    fn a_run_reduces_only_a_store_that_it_can_trim() {
        let trimmed = ["go.module-cache", "ccache.cache", "npm.cache", "pnpm.store"];
        let qualified = Programs {
            excluding_readers: trimmed.iter().map(|id| (*id).to_owned()).collect(),
            ..Programs::default()
        };
        assert!(reduces("go.build-cache", &Programs::default()));
        for id in trimmed {
            assert!(reduces(id, &qualified), "{id}");
            assert!(!reduces(id, &Programs::default()), "{id}");
        }
        for id in [
            "cargo.registry",
            "sccache.cache",
            "vcpkg.binary-cache",
            "bazel.output-bases",
        ] {
            assert!(!reduces(id, &qualified), "{id}");
        }
    }

    /// A Node that disappears after the run's last check leaves the command without a program, and no other Node
    /// that the search path holds stands in.
    #[test]
    fn a_node_that_disappears_before_its_start_starts_no_other() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let log = root.join("log");
        let write = |path: &Path, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let node = root.join("selected/node");
        write(&node, "#!/bin/sh\nexec /bin/sh \"$@\"\n");
        write(
            &root.join("ambient/node"),
            &format!("#!/bin/sh\necho ambient >> \"{}\"\n", log.display()),
        );
        let entry = root.join("entry.cjs");
        write(&entry, "#!/bin/sh\nexit 0\n");
        let mut trim = Trim::new(&root.join("selected/pnpm"), vec![word("store")], "test");
        trim.bound = vec![
            Executable::bind(&node).unwrap(),
            Executable::bind(&entry).unwrap(),
        ];
        trim.entry = Some(NativePath::new(entry.clone()));
        trim.environment
            .push(("PATH".to_owned(), NativePath::new(root.join("ambient"))));
        assert!(trim.refusal().is_none());
        // The disappearance falls between the run's check and its start.
        fs::remove_file(&node).unwrap();
        let started = trim.command().unwrap().output();
        assert!(started.is_err(), "{started:?}");
        assert!(!log.exists());
    }

    /// npm's version must read as a whole semantic version, so a malformed prerelease or build reads as none.
    #[test]
    fn an_npm_version_reads_only_as_a_whole_semantic_version() {
        for good in [
            "10.9.0",
            "6.0.0-beta.1",
            "6.0.0-rc.0+build.5",
            "11.0.0-pre-1",
        ] {
            assert!(strict_semantic_version(good), "{good}");
        }
        assert!(npm_version(b"10.9.0\n").is_some());
        assert!(npm_version(b"10.9.0\nnot a version\n").is_none());
        assert!(npm_version(b" 10.9.0\n").is_none());
        assert!(npm_version(b"10.9.0\r").is_none());
        assert!(npm_version(b"10.9.0\r\n").is_some());
        for bad in [
            "6.0.0+",
            "6.0.0-",
            "6.0.0-not a version",
            "6.0.0-beta..1",
            "6.0.0-01",
            "06.0.0",
            "6.0",
            "6.0.0.1",
            "v6.0.0",
        ] {
            assert!(!strict_semantic_version(bad), "{bad}");
        }
    }

    /// The command that a trim starts carries no variable through which Node loads a project's code first.
    #[test]
    fn a_trim_starts_without_node_preloads() {
        let dir = tempfile::TempDir::new().unwrap();
        let node = dir.path().join("node");
        fs::write(&node, "#!/bin/sh\n").unwrap();
        let mut trim = Trim::new(&node, vec![word("store")], "test");
        trim.bound = vec![Executable::bind(&node).unwrap()];
        let command = trim.command().unwrap();
        for variable in [
            "NODE_OPTIONS",
            "NODE_PATH",
            "NODE_V8_COVERAGE",
            "NODE_COMPILE_CACHE",
            "NODE_REDIRECT_WARNINGS",
        ] {
            let removed = command
                .get_envs()
                .any(|(name, value)| name == variable && value.is_none());
            assert!(removed, "{variable}");
        }
        let disabled = command.get_envs().any(|(name, value)| {
            name == "NODE_DISABLE_COMPILE_CACHE" && value == Some(OsStr::new("1"))
        });
        assert!(disabled);
    }
}
