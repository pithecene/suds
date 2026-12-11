//! Bounded external helper execution with concurrency, launch-rate, output, and
//! spawn-plus-wait deadline enforcement.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use crate::budget;

static GLOBAL_CANCEL: AtomicBool = AtomicBool::new(false);
static ACTIVE_GROUPS: OnceLock<Mutex<BTreeSet<i32>>> = OnceLock::new();
static DRAINING_HANDLES: OnceLock<Mutex<Vec<std::thread::JoinHandle<()>>>> = OnceLock::new();

fn active_groups() -> &'static Mutex<BTreeSet<i32>> {
    ACTIVE_GROUPS.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn draining_handles() -> &'static Mutex<Vec<std::thread::JoinHandle<()>>> {
    DRAINING_HANDLES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Whether a signal requested process-wide cancellation (`SIGINT`/`SIGTERM`).
pub fn is_globally_cancelled() -> bool {
    GLOBAL_CANCEL.load(Ordering::Acquire)
}

/// Signals process-wide cancellation and sends `SIGKILL` to every live helper
/// process group so separate helper groups cannot outlive the CLI process.
pub fn request_global_cancel() {
    GLOBAL_CANCEL.store(true, Ordering::Release);
    kill_all_active_groups();
}

fn kill_all_active_groups() {
    // The signals go out under the lock, so a group that leaves the set waits for each signal already meant for it,
    // and no signal reaches a group that takes its number later.
    let guard = active_groups()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    for raw in guard.iter() {
        if let Some(pgid) = rustix::process::Pid::from_raw(*raw) {
            let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
        }
    }
}

/// Kills active helper process groups and joins draining worker threads so
/// process exit drops no exclusion lock before every child exits and reaps.
pub fn drain_active_helpers() {
    kill_all_active_groups();
    let handles: Vec<std::thread::JoinHandle<()>> = {
        let mut guard = draining_handles()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        std::mem::take(&mut *guard)
    };
    for handle in handles {
        let _ = handle.join();
    }
}

fn track_draining_handle(handle: std::thread::JoinHandle<()>) {
    let mut guard = draining_handles()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    guard.retain(|existing| !existing.is_finished());
    guard.push(handle);
}

struct ActiveGroupGuard(i32);

impl ActiveGroupGuard {
    fn register(pgid: i32) -> Self {
        if pgid > 0 {
            active_groups()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .insert(pgid);
        }
        ActiveGroupGuard(pgid)
    }
}

impl Drop for ActiveGroupGuard {
    fn drop(&mut self) {
        if self.0 > 0 {
            active_groups()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .remove(&self.0);
        }
    }
}

/// Default maximum bytes captured from each helper stream (`4 MiB`).
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// Default per-call timeout covering process spawn, execution, and output drain.
pub const DEFAULT_PER_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Limits applied to every helper process launched through a [`HelperRunner`].
#[derive(Debug, Clone)]
pub struct HelperPolicy {
    /// Maximum helper subprocesses in flight at once.
    pub max_concurrent: usize,
    /// Per-call timeout covering spawn, execution, and output drain.
    pub per_call_timeout: Duration,
    /// Maximum bytes captured from standard output or standard error.
    pub max_output_bytes: usize,
    /// Minimum spacing between successive helper launches.
    pub min_launch_interval: Duration,
    /// Optional cap on total helper launches for this runner.
    pub max_launches: Option<u64>,
    /// Shared cancellation flag that stops new launches and terminates active children.
    pub cancel: Arc<AtomicBool>,
    /// Optional overall monotonic deadline for the enclosing operation.
    pub deadline: Option<Instant>,
    /// Apply OS background priority to helper worker threads.
    pub background_priority: bool,
    /// The tracker of the enclosing operation. Each check that refuses or stops a helper on the operation's cancellation
    /// or deadline notes that cause there, so the operation's report names the stop that denied the helper. A runner
    /// with a tracker takes its cancellation flag and its deadline from the tracker's budget.
    pub tracker: Option<Arc<budget::BudgetTracker>>,
}

impl Default for HelperPolicy {
    fn default() -> Self {
        HelperPolicy {
            max_concurrent: 1,
            per_call_timeout: DEFAULT_PER_CALL_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            min_launch_interval: Duration::ZERO,
            max_launches: None,
            cancel: Arc::new(AtomicBool::new(false)),
            deadline: None,
            background_priority: false,
            tracker: None,
        }
    }
}

/// The most external programs that one unattended maintenance run launches.
pub const MAINTENANCE_MAX_LAUNCHES: u64 = 256;

impl HelperPolicy {
    /// Bounded helper policy for unattended maintenance runs.
    pub fn for_maintenance(cancel: Arc<AtomicBool>, deadline: Option<Instant>) -> Self {
        HelperPolicy {
            max_concurrent: 1,
            per_call_timeout: DEFAULT_PER_CALL_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            min_launch_interval: Duration::from_millis(25),
            max_launches: Some(MAINTENANCE_MAX_LAUNCHES),
            cancel,
            deadline,
            background_priority: true,
            tracker: None,
        }
    }
}

/// Specification of one external helper invocation.
#[derive(Debug, Clone)]
pub struct HelperSpec {
    pub operation: String,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub current_dir: Option<PathBuf>,
    pub env_set: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub stdin: Option<Vec<u8>>,
}

/// Captured result of a completed helper process.
#[derive(Debug, Clone)]
pub struct HelperOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Reason a helper invocation did not finish normally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperError {
    Cancelled {
        operation: String,
    },
    BudgetExhausted {
        operation: String,
        reason: String,
    },
    TimedOut {
        operation: String,
        program: PathBuf,
        draining: usize,
    },
    OutputExceeded {
        operation: String,
        limit: usize,
    },
    SpawnFailed {
        operation: String,
        program: PathBuf,
        reason: String,
    },
}

impl fmt::Display for HelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HelperError::Cancelled { operation } => {
                write!(f, "helper cancelled during {operation}")
            }
            HelperError::BudgetExhausted { operation, reason } => {
                write!(f, "helper budget exhausted during {operation}: {reason}")
            }
            HelperError::TimedOut {
                operation,
                program,
                draining,
            } => write!(
                f,
                "helper {} timed out during {operation} (draining: {draining})",
                program.display()
            ),
            HelperError::OutputExceeded { operation, limit } => {
                write!(f, "helper output exceeded {limit} bytes during {operation}")
            }
            HelperError::SpawnFailed {
                operation,
                program,
                reason,
            } => write!(
                f,
                "could not run {} during {operation}: {reason}",
                program.display()
            ),
        }
    }
}

impl std::error::Error for HelperError {}

/// Coordinates bounded helper launches across one operation.
#[derive(Debug)]
pub struct HelperRunner {
    policy: HelperPolicy,
    in_flight: Arc<AtomicUsize>,
    draining: Arc<AtomicUsize>,
    launches: AtomicU64,
    /// Launches that the launch limit refused.
    refused_launches: AtomicU64,
    last_launch: Mutex<Option<Instant>>,
}

struct SlotGuard {
    in_flight: Arc<AtomicUsize>,
    draining: Arc<AtomicUsize>,
    marked_draining: Arc<AtomicBool>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if self.marked_draining.load(Ordering::Acquire) {
            self.draining.fetch_sub(1, Ordering::AcqRel);
        }
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Where a helper notes the stop of its operation that refused or ended it.
#[derive(Clone)]
struct StopNotes {
    tracker: Option<Arc<budget::BudgetTracker>>,
    /// The operation's own deadline, which a call's deadline equals only when the operation's deadline bounds it.
    operation_deadline: Option<Instant>,
}

impl StopNotes {
    fn cancelled(&self) {
        if let Some(tracker) = &self.tracker {
            tracker.note_stop(budget::StopCause::Cancelled);
        }
    }

    /// Notes the operation's deadline once it has passed and bounded the call, so a call's own timeout notes nothing.
    fn deadline_reached(&self, call_deadline: Instant) {
        if let Some(tracker) = &self.tracker
            && self.operation_deadline == Some(call_deadline)
            && Instant::now() >= call_deadline
        {
            tracker.note_stop(budget::StopCause::Deadline);
        }
    }
}

/// Notes a cancellation of the operation that stops this worker. A slot that the runner already stopped, on a call's
/// own timeout or on a stop that it noted itself, owes the operation no cause, although the operation's flag may rise
/// while the worker drains.
fn note_operation_cancel(slot_cancel: &AtomicBool, shared_cancel: &AtomicBool, notes: &StopNotes) {
    if slot_cancel.load(Ordering::Acquire) {
        return;
    }
    if shared_cancel.load(Ordering::Acquire) || is_globally_cancelled() {
        notes.cancelled();
    }
}

impl HelperRunner {
    pub fn new(mut policy: HelperPolicy) -> Arc<Self> {
        if let Some(tracker) = &policy.tracker {
            policy.cancel = Arc::clone(&tracker.budget().cancel);
            policy.deadline = tracker.budget().deadline;
        }
        Arc::new(HelperRunner {
            policy,
            in_flight: Arc::new(AtomicUsize::new(0)),
            draining: Arc::new(AtomicUsize::new(0)),
            launches: AtomicU64::new(0),
            refused_launches: AtomicU64::new(0),
            last_launch: Mutex::new(None),
        })
    }

    fn stop_notes(&self) -> StopNotes {
        StopNotes {
            tracker: self.policy.tracker.clone(),
            operation_deadline: self.policy.deadline,
        }
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    pub fn draining(&self) -> usize {
        self.draining.load(Ordering::Acquire)
    }

    /// The launches that the runner charged against its allowance. A charged launch can still fail to start, through a
    /// missing program or a cancellation while it waits its turn.
    pub fn launches(&self) -> u64 {
        self.launches.load(Ordering::Acquire)
    }

    /// The launches that the launch limit refused.
    pub fn refused_launches(&self) -> u64 {
        self.refused_launches.load(Ordering::Acquire)
    }

    fn effective_deadline(&self) -> Instant {
        let per_call = Instant::now() + self.policy.per_call_timeout;
        match self.policy.deadline {
            Some(overall) => per_call.min(overall),
            None => per_call,
        }
    }

    fn acquire_slot(
        &self,
        operation: &str,
        program: &Path,
        deadline: Instant,
    ) -> Result<SlotGuard, HelperError> {
        let cap = self.policy.max_concurrent.max(1);
        loop {
            if self.policy.cancel.load(Ordering::Acquire) || is_globally_cancelled() {
                self.stop_notes().cancelled();
                return Err(HelperError::Cancelled {
                    operation: operation.to_owned(),
                });
            }
            if Instant::now() >= deadline {
                self.stop_notes().deadline_reached(deadline);
                return Err(HelperError::TimedOut {
                    operation: operation.to_owned(),
                    program: program.to_path_buf(),
                    draining: self.draining(),
                });
            }
            let current = self.in_flight.load(Ordering::Acquire);
            if current < cap
                && self
                    .in_flight
                    .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Ok(SlotGuard {
                    in_flight: Arc::clone(&self.in_flight),
                    draining: Arc::clone(&self.draining),
                    marked_draining: Arc::new(AtomicBool::new(false)),
                });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn pace_launch(
        &self,
        operation: &str,
        program: &Path,
        deadline: Instant,
    ) -> Result<(), HelperError> {
        if self.policy.min_launch_interval.is_zero() {
            return Ok(());
        }
        loop {
            if self.policy.cancel.load(Ordering::Acquire) || is_globally_cancelled() {
                self.stop_notes().cancelled();
                return Err(HelperError::Cancelled {
                    operation: operation.to_owned(),
                });
            }
            let wait = {
                let guard = self
                    .last_launch
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                guard.and_then(|last| {
                    let target = last + self.policy.min_launch_interval;
                    let now = Instant::now();
                    (target > now).then_some(target - now)
                })
            };
            let Some(remaining) = wait else {
                break;
            };
            if Instant::now() >= deadline {
                self.stop_notes().deadline_reached(deadline);
                return Err(HelperError::TimedOut {
                    operation: operation.to_owned(),
                    program: program.to_path_buf(),
                    draining: self.draining(),
                });
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
        let mut guard = self
            .last_launch
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        *guard = Some(Instant::now());
        Ok(())
    }

    /// Executes `spec` within this runner's concurrency, rate, output, and
    /// deadline bounds. The deadline covers both `spawn` and process wait.
    pub fn run(&self, spec: HelperSpec) -> Result<HelperOutput, HelperError> {
        self.run_inner(spec, (), false).map(|(output, ())| output)
    }

    /// Executes `spec` while holding `guard` until the child group exits and
    /// reaps. On timeout or cancellation, kills the group and joins the worker
    /// before returning so exclusion holds through shutdown.
    pub fn run_holding<G: Send + 'static>(
        &self,
        spec: HelperSpec,
        guard: G,
    ) -> Result<(HelperOutput, G), HelperError> {
        self.run_inner(spec, guard, true)
    }

    fn run_inner<G: Send + 'static>(
        &self,
        spec: HelperSpec,
        guard: G,
        wait_for_reap_on_stop: bool,
    ) -> Result<(HelperOutput, G), HelperError> {
        let notes = self.stop_notes();
        if self.policy.cancel.load(Ordering::Acquire) || is_globally_cancelled() {
            notes.cancelled();
            return Err(HelperError::Cancelled {
                operation: spec.operation,
            });
        }
        if let Some(overall) = self.policy.deadline
            && Instant::now() >= overall
        {
            notes.deadline_reached(overall);
            return Err(HelperError::BudgetExhausted {
                operation: spec.operation,
                reason: "operation deadline elapsed".to_owned(),
            });
        }
        let deadline = self.effective_deadline();
        let slot_guard = self.acquire_slot(&spec.operation, &spec.program, deadline)?;
        if let Some(limit) = self.policy.max_launches {
            let next = self.launches.fetch_add(1, Ordering::AcqRel) + 1;
            if next > limit {
                self.launches.fetch_sub(1, Ordering::AcqRel);
                self.refused_launches.fetch_add(1, Ordering::AcqRel);
                return Err(HelperError::BudgetExhausted {
                    operation: spec.operation,
                    reason: format!("launch limit of {limit} reached"),
                });
            }
        } else {
            self.launches.fetch_add(1, Ordering::AcqRel);
        }
        crate::bench::record_helper_launch();
        self.pace_launch(&spec.operation, &spec.program, deadline)?;

        let slot_cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&slot_cancel);
        let shared_cancel = Arc::clone(&self.policy.cancel);
        let child_pgid = Arc::new(AtomicI32::new(0));
        let worker_pgid = Arc::clone(&child_pgid);
        let marked_draining = Arc::clone(&slot_guard.marked_draining);
        let max_output = self.policy.max_output_bytes;
        let background = self.policy.background_priority;
        let operation = spec.operation.clone();
        let program = spec.program.clone();
        let (tx, rx) = mpsc::channel();
        let worker_notes = notes.clone();

        let handle = std::thread::Builder::new()
            .name("suds-helper".to_owned())
            .spawn(move || {
                let _slot_guard = slot_guard;
                if background {
                    budget::apply_background_thread_policy();
                }
                let result = run_worker(
                    spec,
                    max_output,
                    deadline,
                    &worker_cancel,
                    &shared_cancel,
                    &worker_pgid,
                    &worker_notes,
                );
                let _ = tx.send(result.map(|output| (output, guard)));
            })
            .map_err(|err| HelperError::SpawnFailed {
                operation: operation.clone(),
                program: program.clone(),
                reason: err.to_string(),
            })?;

        let stop_and_settle = |handle: std::thread::JoinHandle<()>| {
            slot_cancel.store(true, Ordering::Release);
            let raw_pgid = child_pgid.load(Ordering::Acquire);
            if raw_pgid > 0
                && let Some(pgid) = rustix::process::Pid::from_raw(raw_pgid)
            {
                let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
            }
            if !marked_draining.swap(true, Ordering::AcqRel) {
                self.draining.fetch_add(1, Ordering::AcqRel);
            }
            if wait_for_reap_on_stop {
                let _ = handle.join();
            } else {
                track_draining_handle(handle);
            }
        };

        loop {
            let now = Instant::now();
            if self.policy.cancel.load(Ordering::Acquire) || is_globally_cancelled() {
                notes.cancelled();
                stop_and_settle(handle);
                return Err(HelperError::Cancelled { operation });
            }
            if now >= deadline {
                notes.deadline_reached(deadline);
                stop_and_settle(handle);
                return Err(HelperError::TimedOut {
                    operation,
                    program,
                    draining: self.draining(),
                });
            }
            let wait = (deadline - now).min(Duration::from_millis(20));
            match rx.recv_timeout(wait) {
                Ok(result) => {
                    let _ = handle.join();
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = handle.join();
                    return Err(HelperError::SpawnFailed {
                        operation,
                        program,
                        reason: "helper worker exited without a result".to_owned(),
                    });
                }
            }
        }
    }
}

fn terminate_group(child: &mut std::process::Child) {
    if let Ok(raw) = i32::try_from(child.id())
        && let Some(pgid) = rustix::process::Pid::from_raw(raw)
    {
        let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What a program that ran in its own process group returned.
pub(crate) struct GroupOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Why a program that ran in its own process group returned no output of its own.
pub(crate) enum GroupFailure {
    /// The program could not start.
    Launch(io::Error),
    /// A stop of the run, or a termination signal of the process, ended the group.
    Stopped,
    /// The program started, but Suds could not follow it, so Suds ended its group.
    Unfollowed(io::Error),
    /// The group ended, but a process that the program moved out of its group still holds the program's output.
    Escaped,
}

/// How long the readers of a program's streams may run on once its group ends. A process that left the group may
/// hold a stream open, and the caller may hold a lock that must not wait on it.
const STREAM_GRACE: Duration = Duration::from_secs(2);

/// Runs `command` in a process group of its own until it exits or `stopped` holds, and returns its status, its standard
/// output where `capture_stdout` asks for it, and its standard error. A caller may hold a lock, so a stop or a
/// termination signal ends the whole group. The program's exit ends the rest of its group too, since a process left
/// behind could hold its streams open or go on changing what it changed.
pub(crate) fn run_in_group(
    command: &mut Command,
    capture_stdout: bool,
    stopped: &dyn Fn() -> bool,
) -> Result<GroupOutput, GroupFailure> {
    command
        .stdin(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = command.spawn().map_err(GroupFailure::Launch)?;
    let pid = rustix::process::Pid::from_child(&child);
    let group = ActiveGroupGuard::register(pid.as_raw_nonzero().get());
    // A reader drains each stream as the program writes it, since a full pipe would stall the program.
    let readers = drain(child.stdout.take()).and_then(|stdout| {
        let stderr = drain(child.stderr.take())?;
        Ok((stdout, stderr))
    });
    let waited = match &readers {
        Err(_) => Ok(()),
        Ok(_) => wait_unreaped(pid, stopped),
    };
    // Suds has not reaped the leader yet, so its process ID still names it and its group, and no other process can
    // take the ID. A leader that Suds no longer holds, as where the process ignores the signal of a child's exit,
    // receives no signal.
    if leader_unreaped(pid) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        // The program may have joined another group, where only its own ID reaches it.
        let _ = child.kill();
    }
    drop(group);
    let status = child.wait();
    let (stdout, stderr) = readers.map_err(GroupFailure::Unfollowed)?;
    waited?;
    let status = status.map_err(GroupFailure::Unfollowed)?;
    // Both streams share one grace, so the wait after the group ends stays within it.
    let deadline = Instant::now() + STREAM_GRACE;
    let stdout = stdout
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| GroupFailure::Escaped)?;
    let stderr = stderr
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| GroupFailure::Escaped)?;
    Ok(GroupOutput {
        status,
        stdout,
        stderr,
    })
}

/// Whether the process `pid` is a child of Suds that no one has reaped, running or exited, so that its ID names no
/// other process.
fn leader_unreaped(pid: rustix::process::Pid) -> bool {
    use rustix::process::{WaitId, WaitIdOptions};
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    rustix::process::waitid(WaitId::Pid(pid), options).is_ok()
}

/// Waits until the process `pid` exits or `stopped` holds, and leaves the process unreaped.
fn wait_unreaped(
    pid: rustix::process::Pid,
    stopped: &dyn Fn() -> bool,
) -> Result<(), GroupFailure> {
    use rustix::process::{WaitId, WaitIdOptions};
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    loop {
        if stopped() || is_globally_cancelled() {
            return Err(GroupFailure::Stopped);
        }
        match rustix::process::waitid(WaitId::Pid(pid), options) {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(err) => return Err(GroupFailure::Unfollowed(err.into())),
        }
    }
}

/// A reader that sends what `stream` holds once it ends. For a program with no such stream, it sends an empty
/// reading before it returns.
fn drain(stream: Option<impl Read + Send + 'static>) -> io::Result<mpsc::Receiver<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    let Some(mut stream) = stream else {
        let _ = sender.send(Vec::new());
        return Ok(receiver);
    };
    std::thread::Builder::new()
        .name("suds-stream".to_owned())
        .spawn(move || {
            // A process that left the group may write on without end, so the reader keeps a bounded share and
            // discards the rest.
            let mut out = Vec::new();
            let mut chunk = [0_u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let room = DEFAULT_MAX_OUTPUT_BYTES.saturating_sub(out.len());
                        out.extend_from_slice(&chunk[..read.min(room)]);
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = sender.send(out);
        })?;
    Ok(receiver)
}

fn read_bounded(mut stream: impl Read, limit: usize) -> Result<Vec<u8>, io::Error> {
    let mut out = Vec::new();
    let take_limit = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    stream.by_ref().take(take_limit).read_to_end(&mut out)?;
    Ok(out)
}

fn run_worker(
    spec: HelperSpec,
    max_output: usize,
    deadline: Instant,
    slot_cancel: &AtomicBool,
    shared_cancel: &AtomicBool,
    child_pgid: &AtomicI32,
    notes: &StopNotes,
) -> Result<HelperOutput, HelperError> {
    let mut command = Command::new(&spec.program);
    command.args(&spec.args);
    if let Some(dir) = &spec.current_dir {
        command.current_dir(dir);
    }
    for key in &spec.env_remove {
        command.env_remove(key);
    }
    for (key, value) in &spec.env_set {
        command.env(key, value);
    }
    command
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = command.spawn().map_err(|err| HelperError::SpawnFailed {
        operation: spec.operation.clone(),
        program: spec.program.clone(),
        reason: err.to_string(),
    })?;

    let raw_pgid = i32::try_from(child.id()).unwrap_or(0);
    let _active_group = ActiveGroupGuard::register(raw_pgid);
    child_pgid.store(raw_pgid, Ordering::Release);

    if slot_cancel.load(Ordering::Acquire)
        || shared_cancel.load(Ordering::Acquire)
        || is_globally_cancelled()
    {
        note_operation_cancel(slot_cancel, shared_cancel, notes);
        terminate_group(&mut child);
        return Err(HelperError::Cancelled {
            operation: spec.operation,
        });
    }

    if let Some(input) = spec.stdin
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = std::thread::Builder::new()
            .name("suds-helper-in".to_owned())
            .spawn(move || {
                let _ = stdin.write_all(&input);
            });
    }

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_handle = stdout_pipe.and_then(|pipe| {
        std::thread::Builder::new()
            .name("suds-helper-out".to_owned())
            .spawn(move || {
                let _ = out_tx.send(read_bounded(pipe, max_output));
            })
            .ok()
    });
    let err_handle = stderr_pipe.and_then(|pipe| {
        std::thread::Builder::new()
            .name("suds-helper-err".to_owned())
            .spawn(move || {
                let _ = err_tx.send(read_bounded(pipe, max_output));
            })
            .ok()
    });

    let join_readers = |out_handle: Option<std::thread::JoinHandle<()>>,
                        err_handle: Option<std::thread::JoinHandle<()>>| {
        if let Some(handle) = out_handle {
            let _ = handle.join();
        }
        if let Some(handle) = err_handle {
            let _ = handle.join();
        }
    };

    let status = loop {
        if slot_cancel.load(Ordering::Acquire)
            || shared_cancel.load(Ordering::Acquire)
            || is_globally_cancelled()
        {
            note_operation_cancel(slot_cancel, shared_cancel, notes);
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::Cancelled {
                operation: spec.operation,
            });
        }
        if Instant::now() >= deadline {
            notes.deadline_reached(deadline);
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::TimedOut {
                operation: spec.operation,
                program: spec.program,
                draining: 0,
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(err) => {
                terminate_group(&mut child);
                join_readers(out_handle, err_handle);
                return Err(HelperError::SpawnFailed {
                    operation: spec.operation,
                    program: spec.program,
                    reason: err.to_string(),
                });
            }
        }
    };

    let drain_budget = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(50));
    let stdout = match out_rx.recv_timeout(drain_budget) {
        Ok(res) => res.map_err(|err| HelperError::SpawnFailed {
            operation: spec.operation.clone(),
            program: spec.program.clone(),
            reason: err.to_string(),
        })?,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            notes.deadline_reached(deadline);
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::TimedOut {
                operation: spec.operation,
                program: spec.program,
                draining: 0,
            });
        }
        // A reader that exits without a result failed, and its time had not run out.
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::SpawnFailed {
                operation: spec.operation,
                program: spec.program,
                reason: "the helper's output reader exited without a result".to_owned(),
            });
        }
    };
    let stderr = match err_rx.recv_timeout(drain_budget) {
        Ok(res) => res.map_err(|err| HelperError::SpawnFailed {
            operation: spec.operation.clone(),
            program: spec.program.clone(),
            reason: err.to_string(),
        })?,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            notes.deadline_reached(deadline);
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::TimedOut {
                operation: spec.operation,
                program: spec.program,
                draining: 0,
            });
        }
        // A reader that exits without a result failed, and its time had not run out.
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            terminate_group(&mut child);
            join_readers(out_handle, err_handle);
            return Err(HelperError::SpawnFailed {
                operation: spec.operation,
                program: spec.program,
                reason: "the helper's output reader exited without a result".to_owned(),
            });
        }
    };
    join_readers(out_handle, err_handle);

    if stdout.len() > max_output || stderr.len() > max_output {
        return Err(HelperError::OutputExceeded {
            operation: spec.operation,
            limit: max_output,
        });
    }

    Ok(HelperOutput {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes_for(tracker: &Arc<budget::BudgetTracker>) -> StopNotes {
        StopNotes {
            tracker: Some(Arc::clone(tracker)),
            operation_deadline: None,
        }
    }

    #[test]
    fn a_cancellation_after_the_runner_stopped_the_slot_is_no_stop_of_the_helper() {
        let tracker = budget::BudgetTracker::new(budget::Budget::default());
        let slot_cancel = AtomicBool::new(true);
        let shared_cancel = AtomicBool::new(true);
        note_operation_cancel(&slot_cancel, &shared_cancel, &notes_for(&tracker));
        assert_eq!(tracker.stop_cause(), None);
    }

    #[test]
    fn a_cancellation_that_stops_a_running_slot_is_noted() {
        let tracker = budget::BudgetTracker::new(budget::Budget::default());
        let slot_cancel = AtomicBool::new(false);
        let shared_cancel = AtomicBool::new(true);
        note_operation_cancel(&slot_cancel, &shared_cancel, &notes_for(&tracker));
        assert_eq!(tracker.stop_cause(), Some(budget::StopCause::Cancelled));
    }
}
