//! The command-line interface.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use suds_core::registry::ExpectedEntry;

/// Local-first environment manager for developer workstations.
///
/// Suds measures storage and moves entries only through a reviewed plan,
/// which the journal records and `suds undo` reverses.
#[derive(Debug, Parser)]
#[command(name = "suds", version, long_version = suds_build::long_version())]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Measure the storage of user-owned roots without modifying them.
    ///
    /// Without `--root`, Suds inspects the macOS profile: the user's caches,
    /// logs, Xcode derived data, downloads, and trash.
    Inspect(InspectArgs),

    /// Build a plan and write it to a file, without moving anything.
    #[command(subcommand)]
    Plan(PlanCommand),

    /// Apply a plan that `suds plan` built, and write the run's result as JSON.
    Apply(ApplyArgs),

    /// List the runs that the journal records, most recent first.
    Journal(JournalArgs),

    /// Return each entry that a run moved to its original path.
    Undo(UndoArgs),

    /// Plan the removal of build state that no process uses, and remove it
    /// with `--apply`. A build regenerates build state, so its removal is
    /// permanent.
    Reclaim(ReclaimArgs),

    /// Plan the seed of a checkout's build state from another checkout of
    /// its repository, and clone it with `--apply`. A clone shares its
    /// blocks with its source until one of the two changes.
    Seed(SeedArgs),

    /// Plan each shared store's trim to its budget, and run the trims with
    /// `--apply`. Each trim is a command of the store's own program.
    Stores(StoresArgs),

    /// Record that a client holds a checkout. Suds removes nothing beneath
    /// a checkout that a client registered and has not released.
    Register(HoldArgs),

    /// Record that a client released a checkout that it registered.
    Release(HoldArgs),

    /// Print the last pressure reading that `suds maintain` recorded.
    Pressure(PressureArgs),

    /// Measure the development storage and record its pressure. Under the
    /// settings' standing approval, also reclaim and trim the stores.
    Maintain(MaintainArgs),

    /// Print, install, or check the units that run `suds maintain` on a
    /// schedule.
    Schedule(ScheduleArgs),

    /// Report the ceiling of development storage, whether a filesystem
    /// enforces it, and the commands that would make one enforce it.
    Arena(ArenaArgs),
}

#[derive(Debug, Args)]
pub struct ArenaArgs {
    /// The directory of the development tree. Without the option, Suds
    /// audits the first root of the settings.
    #[arg(long = "root", value_name = "DIR")]
    pub root: Option<PathBuf>,

    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,
}

#[derive(Debug, Args)]
pub struct HoldArgs {
    /// The checkout's directory.
    #[arg(long, value_name = "DIR")]
    pub checkout: PathBuf,

    /// The client's name, such as `bosun`.
    #[arg(long, value_name = "NAME")]
    pub client: String,

    /// The client's own name for the work, such as a workflow's identifier.
    #[arg(long, value_name = "ID")]
    pub attempt: Option<String>,

    /// With `register`, the text for who claims the checkout, such as a
    /// session. A plan shows it to the person who approves the plan.
    #[arg(long, value_name = "TEXT")]
    pub claim: Option<String>,

    /// With `release`, the commit at the checkout's head whose change a
    /// remote holds, though perhaps by another commit, as after a squash.
    #[arg(long, value_name = "COMMIT")]
    pub landed: Option<String>,

    /// With `release`, state that the session or the person who claimed the
    /// checkout ends that claim. Any other release keeps a linked checkout, and
    /// its build output too unless each claimant released the build state.
    #[arg(long)]
    pub claim_ended: bool,

    /// With `release`, release only the build state beneath the checkout. The
    /// claim on the checkout stays, and a later registration protects the
    /// build state again.
    #[arg(long, conflicts_with_all = ["claim_ended", "landed"])]
    pub build_state: bool,

    /// With `release --build-state`, the revision of the `.git` entry that the
    /// client checked and holds open until the release returns. Suds refuses
    /// the release when the entry at the checkout's `.git` differs in any field.
    #[arg(
        long,
        value_name = "DEVICE:INODE:SIZE:SECONDS:NANOSECONDS",
        requires = "build_state"
    )]
    pub expect_entry: Option<ExpectedEntry>,

    /// With `--expect-entry`, the bytes after `gitdir: ` that the client read
    /// from the open `.git` file. Suds refuses the release when the file holds
    /// another pointer.
    #[arg(
        long,
        value_name = "POINTER",
        requires = "expect_entry",
        allow_hyphen_values = true
    )]
    pub expect_gitdir: Option<OsString>,
}

#[derive(Debug, Args)]
pub struct SeedArgs {
    /// The checkout that receives the build state.
    #[arg(value_name = "CHECKOUT")]
    pub checkout: PathBuf,

    /// The checkout whose build state Suds clones. Without the option, Suds
    /// takes the checkout of the repository whose build state changed last.
    #[arg(long, value_name = "CHECKOUT")]
    pub from: Option<PathBuf>,

    /// The client that asks, such as `bosun`, for the journal.
    #[arg(long, value_name = "NAME")]
    pub client: Option<String>,

    /// Clone what the plan names. Without the option, Suds prints the plan
    /// and changes nothing.
    #[arg(long)]
    pub apply: bool,

    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct PressureArgs {
    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,
}

#[derive(Debug, Args)]
pub struct MaintainArgs {
    /// Persist durable maintenance pause state without taking a mutation lock.
    #[arg(long, conflicts_with_all = ["resume", "status", "observe"])]
    pub pause: bool,

    /// Optional reason recorded when pausing maintenance.
    #[arg(long, value_name = "TEXT", requires = "pause")]
    pub reason: Option<String>,

    /// Clear durable maintenance pause state without taking a mutation lock.
    #[arg(long, conflicts_with_all = ["pause", "status", "observe"])]
    pub resume: bool,

    /// Print cached pause and pressure state without running a scan or taking a lock.
    #[arg(long, conflicts_with_all = ["pause", "resume", "observe"])]
    pub status: bool,

    /// Run a bounded observation slice to update pressure without reclaiming or changing pause state.
    #[arg(long, conflicts_with_all = ["pause", "resume", "status"])]
    pub observe: bool,

    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,
}

#[derive(Debug, Args)]
pub struct ScheduleArgs {
    /// The scheduler of the units. The default is the scheduler of this
    /// system: launchd on macOS, and systemd on Linux.
    #[arg(long, value_enum)]
    pub scheduler: Option<Scheduler>,

    /// The time between two runs.
    #[arg(long, value_name = "MINUTES", default_value_t = 30)]
    pub minutes: u64,

    /// Plan the installation: each file that it writes and each command
    /// that it runs. The plan changes nothing without `--apply`.
    #[arg(long, conflicts_with = "check")]
    pub install: bool,

    /// Apply the installation's plan. The journal records each step.
    #[arg(long, requires = "install")]
    pub apply: bool,

    /// State whether the placed units are the units of this release. The
    /// status is 1 for absent or stale units.
    #[arg(long)]
    pub check: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Scheduler {
    Systemd,
    Launchd,
}

#[derive(Debug, Args)]
pub struct StoresArgs {
    /// A directory beneath which Suds looks for checkouts, so the plan
    /// reports each virtual machine that a checkout holds. Repeat the
    /// option for several directories.
    #[arg(long = "root", value_name = "DIR")]
    pub roots: Vec<PathBuf>,

    /// A store's budget, as in `go.build-cache=10G`. Repeat the option for
    /// several stores.
    #[arg(long = "budget", value_name = "STORE=SIZE")]
    pub budgets: Vec<OsString>,

    /// The time for which a store must have stood unchanged.
    #[arg(long, value_name = "MINUTES", default_value_t = 60)]
    pub idle_minutes: u64,

    /// Record the plan in the journal, so a person can apply it by its
    /// identifier, which binds the plan's whole content.
    #[arg(long, conflicts_with = "apply")]
    pub save: bool,

    /// Run the trims of the saved plan of this identifier, and nothing else.
    /// Without the option, Suds prints a plan and changes nothing.
    #[arg(
        long,
        value_name = "PLAN",
        conflicts_with_all = ["roots", "budgets", "idle_minutes"]
    )]
    pub apply: Option<String>,

    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct ReclaimArgs {
    /// A directory beneath which Suds looks for checkouts. Repeat the option
    /// for several directories.
    #[arg(long = "root", value_name = "DIR", required_unless_present = "apply")]
    pub roots: Vec<PathBuf>,

    /// The time for which a directory must have stood unchanged.
    #[arg(long, value_name = "MINUTES", default_value_t = 60)]
    pub idle_minutes: u64,

    /// Consider all linked checkouts. By default, the plan considers only
    /// released linked checkouts alongside derived state.
    #[arg(long)]
    pub checkouts: bool,

    /// Record the plan in the journal, so a person can approve it by its
    /// identifier.
    #[arg(long)]
    pub save: bool,

    /// Remove what the saved plan of this identifier names, and nothing else.
    /// Without the option, Suds prints a plan and removes nothing.
    #[arg(
        long,
        value_name = "PLAN",
        conflicts_with_all = ["roots", "idle_minutes", "checkouts", "save", "tolerate_unreadable_processes"]
    )]
    pub apply: Option<String>,

    /// Proceed while the system hides the working directory of a process of
    /// this user. Without the option, such a process keeps every directory.
    #[arg(long)]
    pub tolerate_unreadable_processes: bool,

    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Subcommand)]
pub enum PlanCommand {
    /// Plan to move direct children of one directory into another directory
    /// on the same filesystem.
    Move(PlanMoveArgs),
}

#[derive(Debug, Args)]
pub struct PlanMoveArgs {
    /// An entry to move. Repeat the option for several entries, which must
    /// share one parent directory.
    #[arg(long = "from", value_name = "PATH", required = true)]
    pub sources: Vec<PathBuf>,

    /// The directory that receives the entries.
    #[arg(long = "to", value_name = "DIR")]
    pub destination: PathBuf,

    /// The file to which Suds writes the plan. Suds refuses to replace an
    /// existing file.
    #[arg(long, value_name = "FILE")]
    pub output: PathBuf,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct ApplyArgs {
    /// The plan file that `suds plan` wrote.
    #[arg(value_name = "PLAN")]
    pub plan: PathBuf,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct JournalArgs {
    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct UndoArgs {
    /// The run identifier that `suds apply` and `suds journal` show.
    #[arg(value_name = "RUN")]
    pub run: String,

    #[command(flatten)]
    pub journal: JournalOption,
}

#[derive(Debug, Args)]
pub struct JournalOption {
    /// The journal directory. The default lies in the user's state
    /// directory: ~/Library/Application Support/Suds/journal on macOS, and
    /// ~/.local/state/suds/journal on Linux.
    #[arg(long = "journal", value_name = "DIR")]
    pub directory: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// The output format.
    #[arg(long, value_enum, default_value_t = Format::Table)]
    pub format: Format,

    /// The profile. The storage profile measures each root. The development
    /// profile finds the checkouts beneath each root and measures them with
    /// their build state, and it measures each shared store and toolchain.
    #[arg(long, value_enum, default_value_t = Profile::Storage)]
    pub profile: Profile,

    /// A root to inspect in place of the default profile. Repeat the option
    /// for several roots.
    #[arg(long = "root", value_name = "PATH")]
    pub roots: Vec<PathBuf>,

    /// The number of direct children that the table lists for each root. The
    /// JSON output lists every child.
    #[arg(long, value_name = "N", default_value_t = 10)]
    pub top: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Profile {
    Storage,
    Development,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Table,
    Json,
}
