//! The append-only operation journal, the only state that Suds keeps
//! between runs. The file `journal.jsonl` holds one JSON record on each line,
//! and Suds never rewrites or removes a record. Every move writes a record
//! before its rename and another after it, so the next run can tell whether
//! an interrupted rename happened. An exclusive lock on `journal.lock` keeps
//! two processes from writing simultaneously. Bytes after the last line feed remain
//! from an append that did not finish and form no record, so a reader sets
//! them aside and a writer removes them.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::development::Environment;
use crate::inspection::EntryRevision;
use crate::organize::native::NativePath;
use crate::organize::plan::{MovePlan, Refusal, RefusalCode};
use crate::reclaim::execute::Authority;
use crate::reclaim::plan::ReclaimPlan;
use crate::seed::SeedPlan;
use crate::state::Directories;
use crate::timestamp;

/// The schema tag of every journal record.
pub const JOURNAL_SCHEMA: &str = "suds.journal/v1";

const JOURNAL_FILE: &str = "journal.jsonl";
const LOCK_FILE: &str = "journal.lock";

/// One immutable record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: String,
    /// The record's position in the journal, from 1.
    pub sequence: u64,
    /// The time of the record, in RFC 3339 form and UTC.
    pub at: String,
    #[serde(flatten)]
    pub event: Event,
}

/// What a record states. Each `index` names a move by its position in the
/// run's plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Suds built this plan. Only a plan that the journal records can run.
    PlanCreated {
        plan: MovePlan,
    },
    RunStarted {
        run: String,
        plan: String,
    },
    /// Suds verified the move's preconditions and is about to rename.
    MoveStarted {
        run: String,
        index: usize,
    },
    /// The rename succeeded. The revision describes the entry at its
    /// destination, or is absent when Suds could not read it.
    MoveApplied {
        run: String,
        index: usize,
        revision: Option<EntryRevision>,
    },
    MoveRefused {
        run: String,
        index: usize,
        refusal: Refusal,
    },
    /// A rename or a reversal succeeded, but Suds cannot establish where the
    /// planned entry lies. A person must examine both paths.
    MoveUnresolved {
        run: String,
        index: usize,
        detail: String,
    },
    /// A later run examined a rename that an interruption left without an
    /// outcome.
    Reconciled {
        run: String,
        index: usize,
        finding: Finding,
        revision: Option<EntryRevision>,
        /// For an unresolved finding, what Suds found at each path.
        detail: Option<String>,
    },
    RunCompleted {
        run: String,
        status: RunStatus,
        /// Whether reconciliation, rather than the run itself, closed the run.
        interrupted: bool,
    },
    UndoStarted {
        run: String,
    },
    /// Suds verified the reversal's preconditions and is about to rename.
    ReverseStarted {
        run: String,
        index: usize,
    },
    MoveReversed {
        run: String,
        index: usize,
    },
    ReverseRefused {
        run: String,
        index: usize,
        refusal: Refusal,
    },
    UndoCompleted {
        run: String,
        status: RunStatus,
        interrupted: bool,
    },
    /// Suds built this reclaim plan and is about to apply it.
    ReclaimPlanned {
        plan: ReclaimPlan,
    },
    /// A person saved this plan of trims, so a later apply runs it and builds no other.
    StoresPlanned {
        plan: crate::stores::StoresPlan,
    },
    ReclaimStarted {
        run: String,
        plan: String,
        authority: Authority,
    },
    /// Suds verified the removal's preconditions and is about to remove the
    /// directory that `index` names in the run's plan.
    RemovalStarted {
        run: String,
        index: usize,
    },
    Removed {
        run: String,
        index: usize,
        freed_bytes: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<String>,
    },
    RemovalRefused {
        run: String,
        index: usize,
        reason: String,
    },
    ReclaimCompleted {
        run: String,
        status: RunStatus,
        freed_bytes: u64,
    },
    /// Suds is about to hold each store of this plan to its budget.
    StoresStarted {
        run: String,
        plan: String,
        authority: Authority,
    },
    /// Suds is about to run the store's own program with this command.
    StoreTrimStarted {
        run: String,
        store: String,
        command: String,
    },
    StoreTrimmed {
        run: String,
        store: String,
        before_bytes: u64,
        after_bytes: u64,
    },
    StoreTrimFailed {
        run: String,
        store: String,
        reason: String,
    },
    StoresCompleted {
        run: String,
        status: RunStatus,
        freed_bytes: u64,
    },
    /// Suds is about to place the units of `scheduler`, which a person
    /// approved.
    UnitsStarted {
        run: String,
        scheduler: String,
    },
    /// Suds wrote the unit's file at `path`.
    UnitPlaced {
        run: String,
        path: NativePath,
    },
    /// The scheduler's own program ran with this command.
    UnitCommandRan {
        run: String,
        command: String,
    },
    /// Suds placed no file at the path, or the command failed. The step
    /// is that path or that command.
    UnitStepFailed {
        run: String,
        step: String,
        reason: String,
    },
    UnitsCompleted {
        run: String,
        status: RunStatus,
    },
    /// Suds is about to clone build state into a checkout, for the client
    /// that asked, or for the person who ran the command.
    SeedStarted {
        run: String,
        plan: SeedPlan,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client: Option<String>,
    },
    SeedCloned {
        run: String,
        path: NativePath,
        files: u64,
        shared_bytes: u64,
    },
    SeedRefused {
        run: String,
        path: NativePath,
        reason: String,
    },
    SeedCompleted {
        run: String,
        status: RunStatus,
    },
}

/// What reconciliation found at an interrupted rename's two paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finding {
    /// The entry lies at its destination, so the move happened.
    Applied,
    /// The entry lies at its source, and the destination is free.
    NotApplied,
    /// The entry lies at its source again, so the reversal happened.
    Reversed,
    /// The entry still lies at its destination, and the source is free.
    NotReversed,
    /// Neither state holds. A person must examine both paths.
    Unresolved,
}

/// The outcome of a run or an undo as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Every move succeeded.
    Complete,
    /// Some moves succeeded and others did not.
    Partial,
    /// No move succeeded.
    Refused,
}

impl RunStatus {
    /// A run without a step refused nothing, so it completes, as a scheduled installation without a step does. A
    /// reclaim whose plan holds nothing then reads as complete in the journal, and not as a refusal.
    pub fn from_counts(succeeded: usize, total: usize) -> Self {
        if succeeded == total {
            RunStatus::Complete
        } else if succeeded > 0 {
            RunStatus::Partial
        } else {
            RunStatus::Refused
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RunStatus::Complete => "complete",
            RunStatus::Partial => "partial",
            RunStatus::Refused => "refused",
        }
    }
}

/// The reason that Suds could not use the journal.
#[derive(Debug)]
pub enum JournalError {
    /// The process has no home directory in which to keep the journal.
    NoHome,
    /// Another Suds process holds the journal's lock.
    Busy,
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// A file of the journal is a symbolic link or no regular file. Suds
    /// follows no link, so it reads and writes no such file.
    NotAFile {
        path: PathBuf,
    },
    /// A line of the journal is not a record that this release reads.
    Corrupt {
        line: usize,
        message: String,
    },
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::NoHome => write!(
                f,
                "no home directory exists for this process, so Suds has no journal directory. Name one with --journal DIR."
            ),
            JournalError::Busy => write!(
                f,
                "another Suds process is applying or undoing a plan. Try again when it finishes."
            ),
            JournalError::Io { path, source } => {
                write!(
                    f,
                    "could not use the journal at {}: {source}",
                    path.display()
                )
            }
            JournalError::NotAFile { path } => write!(
                f,
                "{} is a symbolic link or no regular file, so Suds neither reads nor writes it",
                path.display()
            ),
            JournalError::Corrupt { line, message } => write!(
                f,
                "line {line} of the journal is not a record that this release reads: {message}"
            ),
        }
    }
}

impl std::error::Error for JournalError {}

/// The journal directory, which lies in the user's state directory
/// (`state::Directories`).
pub fn default_directory() -> Result<PathBuf, JournalError> {
    Directories::of(&Environment::of_process())
        .map(|directories| directories.journal())
        .ok_or(JournalError::NoHome)
}

/// The journal, opened for writing under its exclusive lock.
pub struct Journal {
    /// The journal directory's canonical path.
    directory: PathBuf,
    path: PathBuf,
    file: File,
    records: Vec<Record>,
    /// The lock lasts as long as this handle.
    _lock: File,
}

impl Journal {
    /// Opens the journal in `dir`, creating the directory and the journal
    /// when they do not exist. The call fails after a short wait when
    /// another process holds the lock.
    pub fn open(dir: &Path) -> Result<Journal, JournalError> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|source| io_error(dir, source))?;
        let lock = open_lock(dir)?;
        acquire(dir, || lock.try_lock())?;
        let directory = fs::canonicalize(dir).map_err(|source| io_error(dir, source))?;
        let path = dir.join(JOURNAL_FILE);
        let mut options = OpenOptions::new();
        options.read(true).append(true).create(true).mode(0o600);
        let mut file = open_regular(&mut options, &path)?;
        let (records, committed) = read_records(&mut file, &path)?;
        let length = file
            .metadata()
            .map_err(|source| io_error(&path, source))?
            .len();
        if committed < length {
            // The bytes after the last line feed form no record, and the next
            // append must start on a line of its own.
            file.set_len(committed)
                .and_then(|()| file.sync_data())
                .map_err(|source| io_error(&path, source))?;
        }
        Ok(Journal {
            directory,
            path,
            file,
            records,
            _lock: lock,
        })
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }

    /// The journal directory's canonical path, which no move may relocate.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Appends one record and waits until the storage device holds it, so
    /// that no rename can precede its record on disk.
    pub fn append(&mut self, event: Event) -> Result<(), JournalError> {
        let record = Record {
            schema: JOURNAL_SCHEMA.to_owned(),
            sequence: u64::try_from(self.records.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1),
            at: timestamp::format_utc(now_seconds()),
            event,
        };
        let mut line = serde_json::to_vec(&record).map_err(|err| JournalError::Corrupt {
            line: self.records.len() + 1,
            message: err.to_string(),
        })?;
        line.push(b'\n');
        // One write of the whole line keeps a record contiguous, because the
        // file opens in append mode.
        self.file
            .write_all(&line)
            .and_then(|()| self.file.sync_data())
            .map_err(|source| io_error(&self.path, source))?;
        self.records.push(record);
        Ok(())
    }

    pub fn state(&self) -> JournalState {
        JournalState::from_records(&self.records)
    }
}

/// Reads the journal in `dir` under a shared lock, without creating anything.
/// A directory without a journal holds no record.
pub fn read(dir: &Path) -> Result<Vec<Record>, JournalError> {
    let path = dir.join(JOURNAL_FILE);
    let mut options = OpenOptions::new();
    options.read(true);
    let mut file = match open_regular(&mut options, &path) {
        Ok(file) => file,
        Err(JournalError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(err) => return Err(err),
    };
    let lock = open_lock(dir)?;
    acquire(dir, || lock.try_lock_shared())?;
    read_records(&mut file, &path).map(|(records, _)| records)
}

/// The time for which a caller waits for the journal's lock.
const LOCK_PATIENCE: Duration = Duration::from_millis(250);

/// Takes the journal's lock, and reports a busy journal only after a short
/// wait. A process that this one starts holds a copy of the lock until it
/// runs its own program, so a released lock can read as held for an instant.
fn acquire(
    dir: &Path,
    mut attempt: impl FnMut() -> Result<(), TryLockError>,
) -> Result<(), JournalError> {
    let started = Instant::now();
    loop {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_PATIENCE => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => return Err(JournalError::Busy),
            Err(TryLockError::Error(source)) => {
                return Err(io_error(&dir.join(LOCK_FILE), source));
            }
        }
    }
}

fn open_lock(dir: &Path) -> Result<File, JournalError> {
    let path = dir.join(LOCK_FILE);
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false).mode(0o600);
    open_regular(&mut options, &path)
}

/// Opens a file of the journal without following a symbolic link at its
/// final component, and refuses anything that is no regular file. A link
/// there would make Suds read or append to a file outside the journal
/// directory, which no plan names.
fn open_regular(options: &mut OpenOptions, path: &Path) -> Result<File, JournalError> {
    let not_a_file = || JournalError::NotAFile {
        path: path.to_path_buf(),
    };
    let file = options
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)
        .map_err(|source| {
            // The kernel reports a link at the final component as a loop.
            if source.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
                not_a_file()
            } else {
                io_error(path, source)
            }
        })?;
    let meta = file.metadata().map_err(|source| io_error(path, source))?;
    if meta.is_file() {
        Ok(file)
    } else {
        Err(not_a_file())
    }
}

/// Reads every committed record, and returns them with the length in bytes
/// that they occupy. The bytes beyond that length hold no line feed, so they
/// are the remains of an append that did not finish.
fn read_records(file: &mut File, path: &Path) -> Result<(Vec<Record>, u64), JournalError> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|source| io_error(path, source))?;
    let committed = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |last| last + 1);
    let mut records = Vec::new();
    for (index, line) in bytes[..committed]
        .split_inclusive(|byte| *byte == b'\n')
        .enumerate()
    {
        let number = index + 1;
        let record: Record = serde_json::from_slice(line).map_err(|err| JournalError::Corrupt {
            line: number,
            message: err.to_string(),
        })?;
        if record.schema != JOURNAL_SCHEMA {
            return Err(JournalError::Corrupt {
                line: number,
                message: format!("the schema {} is not {JOURNAL_SCHEMA}", record.schema),
            });
        }
        if usize::try_from(record.sequence).ok() != Some(number) {
            return Err(JournalError::Corrupt {
                line: number,
                message: format!("the record's sequence is {}", record.sequence),
            });
        }
        records.push(record);
    }
    Ok((records, u64::try_from(committed).unwrap_or(u64::MAX)))
}

fn io_error(path: &Path, source: io::Error) -> JournalError {
    JournalError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// The state of one move, as the journal's records establish it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveStatus {
    /// The run ended before it reached the move.
    NotStarted,
    /// The rename's outcome is unrecorded. Reconciliation resolves it.
    Started,
    Applied,
    Refused,
    /// An interruption stopped the run before the rename.
    NotApplied,
    /// The paths match neither outcome. A person must examine them.
    Unresolved,
    /// The reversal's outcome is unrecorded. Reconciliation resolves it.
    Reversing,
    Reversed,
}

impl MoveStatus {
    pub fn label(self) -> &'static str {
        match self {
            MoveStatus::NotStarted => "not started",
            MoveStatus::Started => "started",
            MoveStatus::Applied => "applied",
            MoveStatus::Refused => "refused",
            MoveStatus::NotApplied => "not applied",
            MoveStatus::Unresolved => "unresolved",
            MoveStatus::Reversing => "reversing",
            MoveStatus::Reversed => "reversed",
        }
    }
}

/// One move's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveState {
    pub status: MoveStatus,
    /// The entry's revision at its destination after the move.
    pub revision: Option<EntryRevision>,
    /// The most recent refusal of the move or of its reversal.
    pub refusal: Option<Refusal>,
}

/// One run's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunState {
    pub run: String,
    pub plan: String,
    /// The sequence of the record that started the run.
    pub sequence: u64,
    pub started_at: String,
    pub moves: Vec<MoveState>,
    pub completed: Option<RunStatus>,
    pub interrupted: bool,
    /// Whether an undo started and has no completion record.
    pub undo_open: bool,
    /// The outcome of the most recent completed undo.
    pub undo: Option<RunStatus>,
}

/// The plans and runs that the journal's records establish.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JournalState {
    pub plans: HashMap<String, MovePlan>,
    /// The runs in the order in which they started.
    pub runs: Vec<RunState>,
    pub reclaim_plans: HashMap<String, ReclaimPlan>,
    /// The reclaim runs in the order in which they started.
    pub reclaims: Vec<ReclaimState>,
    /// The stores runs in the order in which they started.
    pub stores: Vec<StoresState>,
    /// The runs that placed a scheduler's units, in the same order.
    pub units: Vec<UnitsState>,
    /// The runs that seeded a checkout's build state, in the same order. A
    /// step names a directory that the run cloned.
    pub seeds: Vec<UnitsState>,
}

/// One run that placed a scheduler's units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitsState {
    pub run: String,
    /// The sequence of the record that started the run.
    pub sequence: u64,
    pub started_at: String,
    pub steps: Vec<UnitStepSummary>,
    pub completed: Option<RunStatus>,
}

impl UnitsState {
    /// A run that the record started, with no step yet.
    fn started(run: &str, record: &Record) -> Self {
        UnitsState {
            run: run.to_owned(),
            sequence: record.sequence,
            started_at: record.at.clone(),
            steps: Vec::new(),
            completed: None,
        }
    }
}

/// One stores run's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoresState {
    pub run: String,
    pub plan: String,
    /// The sequence of the record that started the run.
    pub sequence: u64,
    pub started_at: String,
    pub trims: Vec<StoreTrimSummary>,
    pub completed: Option<RunStatus>,
}

/// One reclaim run's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimState {
    pub run: String,
    pub plan: String,
    /// The sequence of the record that started the run.
    pub sequence: u64,
    pub started_at: String,
    pub authority: Authority,
    /// Each candidate that the run reached, by its position in the plan.
    pub removals: Vec<(usize, RemovalState)>,
    pub completed: Option<RunStatus>,
}

/// What the journal records of one removal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalState {
    /// The removal started, and no record states its outcome.
    Started,
    Removed {
        freed_bytes: u64,
    },
    Refused {
        reason: String,
    },
}

impl JournalState {
    pub fn from_records(records: &[Record]) -> Self {
        let mut state = JournalState::default();
        for record in records {
            state.apply(record);
        }
        state
    }

    pub fn run(&self, run: &str) -> Option<&RunState> {
        self.runs.iter().find(|state| state.run == run)
    }

    fn apply(&mut self, record: &Record) {
        match &record.event {
            Event::PlanCreated { plan } => {
                self.plans.insert(plan.id.clone(), plan.clone());
            }
            Event::RunStarted { run, plan } => {
                let count = self.plans.get(plan).map_or(0, |plan| plan.moves.len());
                self.runs.push(RunState {
                    run: run.clone(),
                    plan: plan.clone(),
                    sequence: record.sequence,
                    started_at: record.at.clone(),
                    moves: vec![
                        MoveState {
                            status: MoveStatus::NotStarted,
                            revision: None,
                            refusal: None,
                        };
                        count
                    ],
                    completed: None,
                    interrupted: false,
                    undo_open: false,
                    undo: None,
                });
            }
            Event::MoveStarted { run, index } => {
                self.update_move(run, *index, |state| state.status = MoveStatus::Started);
            }
            Event::MoveApplied {
                run,
                index,
                revision,
            } => self.update_move(run, *index, |state| {
                state.status = MoveStatus::Applied;
                state.revision = *revision;
            }),
            Event::MoveRefused {
                run,
                index,
                refusal,
            } => self.update_move(run, *index, |state| {
                state.status = MoveStatus::Refused;
                state.refusal = Some(refusal.clone());
            }),
            Event::MoveUnresolved { run, index, detail } => {
                self.update_move(run, *index, |state| {
                    state.status = MoveStatus::Unresolved;
                    state.refusal = Some(Refusal::new(RefusalCode::Unresolved, detail.clone()));
                });
            }
            Event::Reconciled {
                run,
                index,
                finding,
                revision,
                detail,
            } => self.update_move(run, *index, |state| {
                state.status = match finding {
                    Finding::Applied | Finding::NotReversed => MoveStatus::Applied,
                    Finding::NotApplied => MoveStatus::NotApplied,
                    Finding::Reversed => MoveStatus::Reversed,
                    Finding::Unresolved => MoveStatus::Unresolved,
                };
                if revision.is_some() {
                    state.revision = *revision;
                }
                if let Some(detail) = detail {
                    state.refusal = Some(Refusal::new(RefusalCode::Unresolved, detail.clone()));
                }
            }),
            Event::RunCompleted {
                run,
                status,
                interrupted,
            } => {
                if let Some(state) = self.run_mut(run) {
                    state.completed = Some(*status);
                    state.interrupted = *interrupted;
                }
            }
            Event::UndoStarted { run } => {
                if let Some(state) = self.run_mut(run) {
                    state.undo_open = true;
                }
            }
            Event::ReverseStarted { run, index } => {
                self.update_move(run, *index, |state| state.status = MoveStatus::Reversing);
            }
            Event::MoveReversed { run, index } => {
                self.update_move(run, *index, |state| {
                    state.status = MoveStatus::Reversed;
                    state.refusal = None;
                });
            }
            Event::ReverseRefused {
                run,
                index,
                refusal,
            } => self.update_move(run, *index, |state| {
                state.status = MoveStatus::Applied;
                state.refusal = Some(refusal.clone());
            }),
            Event::UndoCompleted { run, status, .. } => {
                if let Some(state) = self.run_mut(run) {
                    state.undo_open = false;
                    state.undo = Some(*status);
                }
            }
            Event::ReclaimPlanned { plan } => {
                self.reclaim_plans.insert(plan.id.clone(), plan.clone());
            }
            // A saved plan of trims starts no run, and an apply reads it from the records.
            Event::StoresPlanned { .. } => {}
            Event::ReclaimStarted {
                run,
                plan,
                authority,
            } => self.reclaims.push(ReclaimState {
                run: run.clone(),
                plan: plan.clone(),
                sequence: record.sequence,
                started_at: record.at.clone(),
                authority: *authority,
                removals: Vec::new(),
                completed: None,
            }),
            Event::RemovalStarted { run, index } => {
                self.set_removal(run, *index, RemovalState::Started);
            }
            Event::Removed {
                run,
                index,
                freed_bytes,
                ..
            } => {
                let freed_bytes = *freed_bytes;
                self.set_removal(run, *index, RemovalState::Removed { freed_bytes });
            }
            Event::RemovalRefused { run, index, reason } => {
                let reason = reason.clone();
                self.set_removal(run, *index, RemovalState::Refused { reason });
            }
            Event::ReclaimCompleted { run, status, .. } => {
                if let Some(state) = self.reclaims.iter_mut().find(|state| state.run == *run) {
                    state.completed = Some(*status);
                }
            }
            Event::StoresStarted { run, plan, .. } => self.stores.push(StoresState {
                run: run.clone(),
                plan: plan.clone(),
                sequence: record.sequence,
                started_at: record.at.clone(),
                trims: Vec::new(),
                completed: None,
            }),
            Event::StoreTrimStarted {
                run,
                store,
                command,
            } => {
                if let Some(state) = self.stores.iter_mut().find(|state| state.run == *run) {
                    state.trims.push(StoreTrimSummary {
                        store: store.clone(),
                        command: command.clone(),
                        before_bytes: None,
                        after_bytes: None,
                        reason: None,
                    });
                }
            }
            Event::StoreTrimmed {
                run,
                store,
                before_bytes,
                after_bytes,
            } => self.update_trim(run, store, |trim| {
                trim.before_bytes = Some(*before_bytes);
                trim.after_bytes = Some(*after_bytes);
            }),
            Event::StoreTrimFailed { run, store, reason } => {
                self.update_trim(run, store, |trim| trim.reason = Some(reason.clone()));
            }
            Event::StoresCompleted { run, status, .. } => {
                if let Some(state) = self.stores.iter_mut().find(|state| state.run == *run) {
                    state.completed = Some(*status);
                }
            }
            Event::UnitsStarted { run, .. } => self.units.push(UnitsState::started(run, record)),
            Event::UnitPlaced { run, path } => self.unit_step(run, path.display(), None),
            Event::UnitCommandRan { run, command } => self.unit_step(run, command.clone(), None),
            Event::UnitStepFailed { run, step, reason } => {
                self.unit_step(run, step.clone(), Some(reason.clone()));
            }
            Event::UnitsCompleted { run, status } => {
                if let Some(state) = self.units.iter_mut().find(|state| state.run == *run) {
                    state.completed = Some(*status);
                }
            }
            Event::SeedStarted { run, .. } => self.seeds.push(UnitsState::started(run, record)),
            Event::SeedCloned { run, path, .. } => self.seed_step(run, path.display(), None),
            Event::SeedRefused { run, path, reason } => {
                self.seed_step(run, path.display(), Some(reason.clone()));
            }
            Event::SeedCompleted { run, status } => {
                if let Some(state) = self.seeds.iter_mut().find(|state| state.run == *run) {
                    state.completed = Some(*status);
                }
            }
        }
    }

    fn seed_step(&mut self, run: &str, step: String, reason: Option<String>) {
        if let Some(state) = self.seeds.iter_mut().find(|state| state.run == run) {
            state.steps.push(UnitStepSummary { step, reason });
        }
    }

    fn unit_step(&mut self, run: &str, step: String, reason: Option<String>) {
        if let Some(state) = self.units.iter_mut().find(|state| state.run == run) {
            state.steps.push(UnitStepSummary { step, reason });
        }
    }

    fn update_trim(&mut self, run: &str, store: &str, change: impl FnOnce(&mut StoreTrimSummary)) {
        let trim = self
            .stores
            .iter_mut()
            .find(|state| state.run == run)
            .and_then(|state| {
                state
                    .trims
                    .iter_mut()
                    .rev()
                    .find(|trim| trim.store == store)
            });
        if let Some(trim) = trim {
            change(trim);
        }
    }

    /// Records the latest state of one removal of a reclaim run.
    fn set_removal(&mut self, run: &str, index: usize, removal: RemovalState) {
        let Some(state) = self.reclaims.iter_mut().find(|state| state.run == run) else {
            return;
        };
        match state.removals.iter_mut().find(|(at, _)| *at == index) {
            Some(entry) => entry.1 = removal,
            None => state.removals.push((index, removal)),
        }
    }

    fn run_mut(&mut self, run: &str) -> Option<&mut RunState> {
        self.runs.iter_mut().find(|state| state.run == run)
    }

    fn update_move(&mut self, run: &str, index: usize, change: impl FnOnce(&mut MoveState)) {
        if let Some(state) = self.run_mut(run)
            && let Some(entry) = state.moves.get_mut(index)
        {
            change(entry);
        }
    }

    /// Each run with its plan's paths, most recent first. A reclaim run
    /// lists its removals and offers no undo.
    pub fn summaries(&self) -> Vec<RunSummary> {
        let mut summaries: Vec<(u64, RunSummary)> = self
            .reclaims
            .iter()
            .map(|run| (run.sequence, self.reclaim_summary(run)))
            .chain(
                self.stores
                    .iter()
                    .map(|run| (run.sequence, stores_summary(run))),
            )
            .chain(
                self.units
                    .iter()
                    .map(|run| (run.sequence, units_summary(run))),
            )
            .chain(
                self.seeds
                    .iter()
                    .map(|run| (run.sequence, seed_summary(run))),
            )
            .chain(self.move_summaries())
            .collect();
        summaries.sort_by_key(|(sequence, _)| std::cmp::Reverse(*sequence));
        summaries.into_iter().map(|(_, summary)| summary).collect()
    }

    fn reclaim_summary(&self, run: &ReclaimState) -> RunSummary {
        let plan = self.reclaim_plans.get(&run.plan);
        let removals = run
            .removals
            .iter()
            .filter_map(|(index, state)| {
                let candidate = plan?.candidates.get(*index)?;
                let (removed, freed_bytes, reason) = match state {
                    RemovalState::Started => (false, 0, None),
                    RemovalState::Removed { freed_bytes } => (true, *freed_bytes, None),
                    RemovalState::Refused { reason } => (false, 0, Some(reason.clone())),
                };
                Some(RemovalSummary {
                    path: candidate.path.clone(),
                    removed,
                    freed_bytes,
                    reason,
                })
            })
            .collect();
        RunSummary {
            kind: RunKind::Reclaim,
            run: run.run.clone(),
            plan: run.plan.clone(),
            started_at: run.started_at.clone(),
            status: run.completed,
            interrupted: false,
            undo: None,
            undoable: false,
            moves: Vec::new(),
            removals,
            trims: Vec::new(),
            units: Vec::new(),
        }
    }

    fn move_summaries(&self) -> impl Iterator<Item = (u64, RunSummary)> {
        self.runs.iter().map(|run| {
            let plan = self.plans.get(&run.plan);
            let moves = run
                .moves
                .iter()
                .enumerate()
                .filter_map(|(index, state)| {
                    let planned = plan?.moves.get(index)?;
                    Some(MoveSummary {
                        source: planned.source.clone(),
                        destination: planned.destination.clone(),
                        status: state.status,
                        refusal: state.refusal.clone(),
                    })
                })
                .collect();
            let summary = RunSummary {
                kind: RunKind::Move,
                run: run.run.clone(),
                plan: run.plan.clone(),
                started_at: run.started_at.clone(),
                status: run.completed,
                interrupted: run.interrupted,
                undo: run.undo,
                undoable: run
                    .moves
                    .iter()
                    .any(|state| state.status == MoveStatus::Applied),
                moves,
                removals: Vec::new(),
                trims: Vec::new(),
                units: Vec::new(),
            };
            (run.sequence, summary)
        })
    }
}

/// One run as `suds journal` and the desktop application list it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunSummary {
    pub kind: RunKind,
    pub run: String,
    pub plan: String,
    pub started_at: String,
    /// The run's outcome, or `None` while the run is in progress or until
    /// reconciliation closes an interrupted run.
    pub status: Option<RunStatus>,
    pub interrupted: bool,
    /// The outcome of the most recent undo.
    pub undo: Option<RunStatus>,
    /// Whether any move remains applied, so that an undo could reverse it.
    pub undoable: bool,
    pub moves: Vec<MoveSummary>,
    /// For a reclaim run, each candidate that the run reached.
    pub removals: Vec<RemovalSummary>,
    /// For a stores run, each store that the run trimmed.
    pub trims: Vec<StoreTrimSummary>,
    /// For a run that placed a scheduler's units, each of its steps. For a
    /// run that seeded a checkout, each directory that it reached.
    pub units: Vec<UnitStepSummary>,
}

/// One step of a run that placed a scheduler's units: a file that Suds
/// wrote, or a command of the scheduler's own program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitStepSummary {
    /// The file's path, or the command.
    pub step: String,
    /// The reason that the step failed.
    pub reason: Option<String>,
}

/// One store's trim in a stores run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreTrimSummary {
    pub store: String,
    /// The command of the store's own program.
    pub command: String,
    pub before_bytes: Option<u64>,
    pub after_bytes: Option<u64>,
    /// The reason that the trim failed.
    pub reason: Option<String>,
}

/// The summary of a run that moves no entry and offers no undo.
fn plain_summary(
    kind: RunKind,
    run: &str,
    started_at: &str,
    status: Option<RunStatus>,
) -> RunSummary {
    RunSummary {
        kind,
        run: run.to_owned(),
        plan: String::new(),
        started_at: started_at.to_owned(),
        status,
        interrupted: false,
        undo: None,
        undoable: false,
        moves: Vec::new(),
        removals: Vec::new(),
        trims: Vec::new(),
        units: Vec::new(),
    }
}

fn stores_summary(run: &StoresState) -> RunSummary {
    RunSummary {
        plan: run.plan.clone(),
        trims: run.trims.clone(),
        ..plain_summary(RunKind::Stores, &run.run, &run.started_at, run.completed)
    }
}

fn units_summary(run: &UnitsState) -> RunSummary {
    RunSummary {
        units: run.steps.clone(),
        ..plain_summary(RunKind::Schedule, &run.run, &run.started_at, run.completed)
    }
}

fn seed_summary(run: &UnitsState) -> RunSummary {
    RunSummary {
        units: run.steps.clone(),
        ..plain_summary(RunKind::Seed, &run.run, &run.started_at, run.completed)
    }
}

/// What a run did: it moved entries, removed derived state, trimmed stores, placed a
/// scheduler's units, or seeded a checkout's build state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    Move,
    Reclaim,
    Stores,
    Schedule,
    Seed,
}

/// One removal of a reclaim run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemovalSummary {
    pub path: NativePath,
    pub removed: bool,
    pub freed_bytes: u64,
    /// The reason that the run removed nothing at the path.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MoveSummary {
    pub source: NativePath,
    pub destination: NativePath,
    pub status: MoveStatus,
    pub refusal: Option<Refusal>,
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::{Event, Journal, JournalError, RunStatus, read};

    #[test]
    fn a_run_without_a_step_completes_and_one_whose_steps_all_fail_is_refused() {
        assert_eq!(RunStatus::from_counts(0, 0), RunStatus::Complete);
        assert_eq!(RunStatus::from_counts(2, 2), RunStatus::Complete);
        assert_eq!(RunStatus::from_counts(1, 2), RunStatus::Partial);
        assert_eq!(RunStatus::from_counts(0, 2), RunStatus::Refused);
    }

    #[test]
    fn appends_records_in_sequence_and_reads_them_back() {
        let dir = TempDir::new().unwrap();
        let journal_dir = dir.path().join("journal");
        assert!(read(&journal_dir).unwrap().is_empty());
        assert!(!journal_dir.exists());

        let mut journal = Journal::open(&journal_dir).unwrap();
        journal
            .append(Event::UndoStarted {
                run: "run-1".to_owned(),
            })
            .unwrap();
        journal
            .append(Event::MoveReversed {
                run: "run-1".to_owned(),
                index: 0,
            })
            .unwrap();
        drop(journal);

        let records = read(&journal_dir).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].sequence, 2);
        let text = fs::read_to_string(journal_dir.join("journal.jsonl")).unwrap();
        assert!(
            text.lines()
                .all(|line| line.contains("\"schema\":\"suds.journal/v1\""))
        );
        assert!(text.contains("\"event\":\"move_reversed\""));
    }

    #[test]
    fn a_second_writer_is_refused_while_the_first_holds_the_lock() {
        let dir = TempDir::new().unwrap();
        let first = Journal::open(dir.path()).unwrap();
        assert!(matches!(Journal::open(dir.path()), Err(JournalError::Busy)));
        drop(first);
        assert!(Journal::open(dir.path()).is_ok());
    }

    #[test]
    fn refuses_a_journal_file_that_is_a_symbolic_link() {
        let dir = TempDir::new().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"").unwrap();
        let journal_dir = dir.path().join("journal");
        fs::create_dir(&journal_dir).unwrap();
        std::os::unix::fs::symlink(&outside, journal_dir.join("journal.jsonl")).unwrap();

        assert!(matches!(
            Journal::open(&journal_dir),
            Err(JournalError::NotAFile { .. })
        ));
        assert!(matches!(
            read(&journal_dir),
            Err(JournalError::NotAFile { .. })
        ));
        assert_eq!(fs::read(&outside).unwrap(), b"");
    }

    #[test]
    fn sets_aside_an_append_that_an_interruption_cut_short() {
        let dir = TempDir::new().unwrap();
        let mut journal = Journal::open(dir.path()).unwrap();
        journal
            .append(Event::UndoStarted {
                run: "run-1".to_owned(),
            })
            .unwrap();
        drop(journal);
        let path = dir.path().join("journal.jsonl");
        let committed = fs::read(&path).unwrap();
        let mut cut = committed.clone();
        cut.extend_from_slice(b"{\"schema\":\"suds.journal/v1\",\"seq");
        fs::write(&path, &cut).unwrap();

        // A reader sees the committed record and changes nothing.
        assert_eq!(read(dir.path()).unwrap().len(), 1);
        assert_eq!(fs::read(&path).unwrap(), cut);

        // A writer removes the remains, so its next record starts a line.
        let mut journal = Journal::open(dir.path()).unwrap();
        assert_eq!(journal.records().len(), 1);
        journal
            .append(Event::MoveReversed {
                run: "run-1".to_owned(),
                index: 0,
            })
            .unwrap();
        drop(journal);
        let records = read(dir.path()).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].sequence, 2);
        assert!(fs::read(&path).unwrap().starts_with(&committed));
    }

    #[test]
    fn an_unreadable_line_stops_the_journal() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("journal.jsonl"),
            "{\"schema\":\"suds.journal/v1\"\n",
        )
        .unwrap();
        assert!(matches!(
            Journal::open(dir.path()),
            Err(JournalError::Corrupt { line: 1, .. })
        ));
    }
}
