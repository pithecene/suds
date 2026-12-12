//! One unattended run: a measurement, and a reclamation where the owner's
//! settings hold the standing approval.
//!
//! A schedule starts this run with no person present. The run always
//! measures the development storage and records the pressure. It removes
//! derived state and eligible landed checkouts and trims stores under the
//! standing approval of decision 0002. The journal records that authority.

use std::cell::LazyCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;

use crate::arena;
use crate::budget::{self, Budget, BudgetTracker, ExecutionOutcome, StopCause};
use crate::clones::Counted;
use crate::coordination::{self, ObservationGuard, Pass, counted_removal, counted_store};
use crate::development::{
    self, DevelopmentScan, Environment, SliceResume, Store, StoreClass, StoreStatus,
};
use crate::go_cache;
use crate::model::{ReportStatus, TraversalError};
use crate::organize::journal::Journal;
use crate::organize::native::NativePath;
use crate::pressure::{self, Measurement, Pressure, Thresholds};
use crate::reclaim::execute::{self, Authority, Conditions, ReclaimReport};
use crate::reclaim::git::Git;
use crate::reclaim::liveness::Liveness;
use crate::reclaim::plan::{Candidate, CheckoutScope, Observed, Policy, plan_reclaim};
use crate::registry;
use crate::scan::ScanDedup;
use crate::state::{
    self, CursorDedup, Directories, MAINTAIN_ATTEMPT_SCHEMA, MAINTAIN_CURSOR_SCHEMA,
    MAINTAIN_LAST_SCHEMA, MaintainCursor, MaintainCursorMode, PendingEviction, Settings,
    write_staged,
};
use crate::stores::{self, Budgets, Inputs, ProgramSelection, Programs, StoresReport, TrimState};
use crate::timestamp;

/// The schema tag of a maintenance run's result.
pub const MAINTENANCE_SCHEMA: &str = "suds.maintenance/v1";

/// The result of one maintenance run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MaintenanceReport {
    pub schema: String,
    pub pressure: Pressure,
    /// Execution outcome of this run (`complete`, `partial`, `cancelled`,
    /// `exhausted`, or `errored`).
    pub outcome: ExecutionOutcome,
    /// Whether durable pause state held this run to a measurement that reclaims nothing.
    pub paused: bool,
    /// Reason recorded in durable pause state, when paused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// Filesystem entries visited within this run's execution budget.
    pub entries_visited: u64,
    /// Oversized directories deferred rather than allocated in full.
    pub directories_deferred: u64,
    /// Background workers still draining when the run ended.
    pub draining_workers: usize,
    /// The entries that the inspection could not read. A count above zero
    /// makes the pressure's usage a lower bound.
    pub error_count: u64,
    /// The first of those entries, in traversal order.
    pub errors: Vec<TraversalError>,
    /// Whether the settings hold the owner's standing approval.
    pub standing_approval: bool,
    /// Observed free bytes on the primary filesystem before maintenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem_available_before_bytes: Option<u64>,
    /// Observed free bytes on the primary filesystem after maintenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem_available_after_bytes: Option<u64>,
    pub reclaim: Option<ReclaimReport>,
    /// The evictions and trims that an earlier run measured and left pending, which this run ran before its scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_stores: Option<StoresReport>,
    pub stores: Option<StoresReport>,
    /// Why this run skipped its stores phase, when it did not reach the stores. A trim from an earlier run then stays that
    /// run's outcome, not this one's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stores_skipped: Option<String>,
    /// Each store that a pass without its stores phase measured, in this slice or an earlier one, with its deficit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unscheduled_stores: Vec<stores::StoreOutcome>,
    /// Each condition that left the run short, in the order of its phases. Each one states a fact and no cause beyond
    /// it.
    pub incomplete: Vec<IncompleteReason>,
    /// What the run used of its budget.
    pub budget: BudgetUse,
    /// Why Suds could not record this report in `maintain-last.json`, when it could not. The record itself never holds
    /// this field, since Suds learns of the failure only after its write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_failure: Option<String>,
}

impl MaintenanceReport {
    /// Whether the run ended short: a condition in `incomplete`, an outcome or a reading that is not complete, a
    /// traversal error, a removal that failed, or a trim that failed. A partial run ends with status 1.
    pub fn is_partial(&self) -> bool {
        !self.incomplete.is_empty()
            || !self.outcome.is_complete()
            || !self.pressure.complete
            || self.error_count > 0
            || self.failed_removals() > 0
            || self.failed_trims() > 0
    }

    /// The pending evictions whose cache this run could not measure, so a transient read error leaves the run partial.
    fn unmeasured_pending(&self) -> usize {
        self.pending_stores
            .iter()
            .flat_map(|stores| &stores.stores)
            .filter(|outcome| outcome.state == TrimState::NotMeasured)
            .count()
    }

    fn failed_removals(&self) -> usize {
        self.reclaim
            .iter()
            .flat_map(|reclaim| &reclaim.removals)
            .filter(|removal| !removal.removed)
            .count()
    }

    fn failed_trims(&self) -> usize {
        self.pending_stores
            .iter()
            .chain(&self.stores)
            .flat_map(|stores| &stores.trims)
            .filter(|trim| trim.failure.is_some())
            .count()
    }
}

/// A phase of a maintenance run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// The slice that measures the development storage.
    Scan,
    /// The verification and removal of derived state.
    Reclaim,
    /// The trims of the shared stores.
    Stores,
    /// The measurement after the reclamation.
    PostScan,
}

/// A condition that left a maintenance run short of a complete measurement and reclamation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum IncompleteReason {
    /// The budget stopped the run. Its phase is the first phase whose work the stop denied: the phase that it cut
    /// short, or the phase that it kept from starting.
    BudgetStopped { cause: StopCause, phase: Phase },
    /// Pending evictions whose cache the run could not measure again, so it removed nothing from them.
    PendingStoresUnmeasured { count: usize },
    /// Pending evictions that waited because Suds could not read a pass that may have counted their cache.
    PendingStoresUnjudged { count: usize },
    /// The scan reached its share of the entries, which keeps the rest of the budget for verification and
    /// reclamation.
    ScanSliceCapped,
    /// The scan's own traversal ended short, through a stop, a deferred directory, or an error.
    ScanIncomplete { outcome: ExecutionOutcome },
    /// Checkouts that the cursor keeps for a later run.
    CheckoutsRemaining { count: usize },
    /// Stores that the cursor keeps for a later run.
    StoresRemaining,
    /// The scan has not yet counted the workspaces outside the checkouts.
    WorkspacesUncounted,
    /// Workspaces whose measurement the scan could not finish.
    WorkspacesUnmeasured { count: usize },
    /// The traversal of this run could not read some entries.
    TraversalErrors { count: u64 },
    /// An earlier slice of the cursor met traversal errors, and they hold every later slice of it incomplete.
    EarlierSliceErrors,
    /// A reclamation in an earlier slice of the cursor changed state that its total counted.
    EarlierSliceInvalidated,
    /// The traversal deferred directories that held too many entries.
    DirectoriesDeferred { count: u64 },
    /// Removals that the reclamation refused or that failed. The journal records each one's reason.
    RemovalsFailed { count: usize },
    /// Trims that failed. The journal records each one's reason.
    TrimsFailed { count: usize },
    /// The launch limit refused helpers, so the reclamation kept the checkouts that it could not verify.
    HelperLimitReached { refused: u64 },
    /// The measurement after the reclamation ended short.
    PostScanIncomplete,
}

/// What a maintenance run used of its budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BudgetUse {
    pub entries_visited: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<u64>,
    pub elapsed_ms: u64,
    /// The time that the deadline left the run when it began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_allowed_ms: Option<u64>,
    /// The launches of external programs, such as Git and `lsof`, that the run charged against its allowance. A
    /// charged launch can still fail to start.
    pub helper_launches: u64,
    /// The launches that the allowance refused.
    pub helper_launches_refused: u64,
    pub max_helper_launches: u64,
}

/// The helpers that a run charged and the launches that its limit refused.
#[derive(Debug, Clone, Copy, Default)]
struct HelperUse {
    charged: u64,
    refused: u64,
}

impl HelperUse {
    /// The launches that every runner of the run charged to its tracker.
    fn of(tracker: &BudgetTracker) -> Self {
        HelperUse {
            charged: tracker.launches(),
            refused: tracker.refused_launches(),
        }
    }
}

impl BudgetUse {
    fn of(tracker: &BudgetTracker, helpers: HelperUse) -> BudgetUse {
        BudgetUse {
            entries_visited: tracker.entries_visited(),
            max_entries: tracker.budget().max_entries,
            elapsed_ms: duration_ms(tracker.elapsed()),
            time_allowed_ms: tracker.time_allowed().map(duration_ms),
            helper_launches: helpers.charged,
            helper_launches_refused: helpers.refused,
            max_helper_launches: crate::helper::MAINTENANCE_MAX_LAUNCHES,
        }
    }
}

fn duration_ms(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The outcome of one maintenance run that held the lock.
#[derive(Serialize)]
#[serde(untagged)]
enum RunOutcome<'a> {
    /// `partial` states [`MaintenanceReport::is_partial`].
    Measured {
        partial: bool,
        report: &'a MaintenanceReport,
    },
    /// A failure's message can quote a value from a file, so the record names its stage alone.
    Failed { stage: &'static str },
}

#[derive(Serialize)]
struct RunRecord<'a> {
    schema: &'static str,
    recorded_at: String,
    #[serde(flatten)]
    outcome: RunOutcome<'a>,
}

/// The stage of an attempt that failed before it held the maintenance lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStage {
    /// Suds could not read the settings.
    Settings,
    /// Suds could not read the durable pause.
    Pause,
    /// The settings name no root.
    Roots,
    /// The run could not take the maintenance lock, through cancellation, a timeout, or an error.
    Lock,
}

#[derive(Serialize)]
struct AttemptRecord {
    schema: &'static str,
    recorded_at: String,
    stage: AttemptStage,
}

fn recorded_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        });
    timestamp::format_utc(seconds)
}

/// Records an attempt that failed before it held the maintenance lock in `maintain-attempt.json`. Such an attempt
/// never replaces `maintain-last.json`: it ran outside the lock, so a newer run's record may already stand there.
/// Returns the failure to write the record, which leaves the attempt's own failure as it stands.
pub fn record_attempt(directories: &Directories, stage: AttemptStage) -> Result<(), String> {
    let record = AttemptRecord {
        schema: MAINTAIN_ATTEMPT_SCHEMA,
        recorded_at: recorded_now(),
        stage,
    };
    write_record(&directories.maintain_attempt(), &record)
}

/// Records the run that holds the maintenance lock in `maintain-last.json`. The caller holds the lock, so the
/// records follow the order in which runs took it.
fn record_run(directories: &Directories, outcome: RunOutcome<'_>) -> Result<(), String> {
    let record = RunRecord {
        schema: MAINTAIN_LAST_SCHEMA,
        recorded_at: recorded_now(),
        outcome,
    };
    write_record(&directories.maintain_last(), &record)
}

fn write_record(path: &Path, record: &impl Serialize) -> Result<(), String> {
    let failed =
        |err: std::io::Error| format!("could not record the run at {}: {err}", path.display());
    let text = serde_json::to_vec_pretty(record).map_err(|err| failed(err.into()))?;
    write_staged(path, &text).map_err(failed)
}

/// Joins a failure to record a run to the run's own failure, so neither hides the other.
fn with_record_failure(failure: String, recorded: Result<(), String>) -> String {
    match recorded {
        Ok(()) => failure,
        Err(record_failure) => format!("{failure}; {record_failure}"),
    }
}

/// What a maintenance run reads beside the settings.
pub struct Context<'a> {
    pub directories: &'a Directories,
    pub environment: &'a Environment,
    pub programs: &'a Programs,
    pub git: &'a Git,
    /// The time of the run, in seconds since the Unix epoch.
    pub now: i64,
    /// Reads the capacity and the free bytes of the filesystem that holds
    /// `path`, for the pressure. A run passes `pressure::filesystem`. A test
    /// passes fixed figures, so its level does not follow the host's disk.
    pub filesystem: fn(&Path) -> Option<(u64, u64)>,
}

/// Measures the development storage, records the pressure, and reclaims
/// under the standing approval.
pub fn maintain(settings: &Settings, context: &Context<'_>) -> Result<MaintenanceReport, String> {
    let started = Instant::now();
    let mut clock = || {
        context
            .now
            .saturating_add(i64::try_from(started.elapsed().as_secs()).unwrap_or(0))
    };
    maintain_with_clock(settings, context, &mut clock)
}

/// Like [`maintain`], reading observation timestamps from `clock` after
/// acquiring the maintenance lock and after cleanup.
pub fn maintain_with_clock(
    settings: &Settings,
    context: &Context<'_>,
    clock: &mut dyn FnMut() -> i64,
) -> Result<MaintenanceReport, String> {
    maintain_with_budget(settings, context, &Budget::for_maintenance(), clock)
}

/// The durable pause, where one is in force. An unreadable record is an error, so a broken pause never lets a run
/// reclaim.
fn active_pause(context: &Context<'_>) -> Result<Option<state::PauseState>, String> {
    Ok(state::read_pause(&context.directories.pause())?.filter(|pause| pause.paused))
}

/// Like [`maintain_with_clock`], governed by an explicit execution `budget`.
/// Reads durable pause state before taking any lock. A paused run measures within the budget and reclaims nothing.
pub fn maintain_with_budget(
    settings: &Settings,
    context: &Context<'_>,
    budget: &Budget,
    clock: &mut dyn FnMut() -> i64,
) -> Result<MaintenanceReport, String> {
    maintain_inner(
        settings,
        context,
        budget,
        clock,
        false,
        MaintainHooks::default(),
    )
}

/// Optional hooks for deterministic tests of the order in which runs record their reports.
#[derive(Default)]
pub struct MaintainHooks<'a> {
    /// Runs while the run still holds the maintenance lock, immediately after it records its report.
    pub after_record: Option<&'a mut dyn FnMut()>,
    /// Runs after the run lets the maintenance lock go, immediately before it returns its result.
    pub after_unlock: Option<&'a mut dyn FnMut()>,
}

/// Like [`maintain_with_budget`], or [`maintain_observe_with_budget`] when `observe_only` holds, with `hooks`.
pub fn maintain_with_hooks(
    settings: &Settings,
    context: &Context<'_>,
    budget: &Budget,
    clock: &mut dyn FnMut() -> i64,
    observe_only: bool,
    hooks: MaintainHooks<'_>,
) -> Result<MaintenanceReport, String> {
    maintain_inner(settings, context, budget, clock, observe_only, hooks)
}

/// Measures development storage without reclaiming or modifying durable pause
/// state, advancing the bounded maintenance cursor across slices until a full
/// reading completes.
pub fn maintain_observe(
    settings: &Settings,
    context: &Context<'_>,
) -> Result<MaintenanceReport, String> {
    let started = Instant::now();
    let mut clock = || {
        context
            .now
            .saturating_add(i64::try_from(started.elapsed().as_secs()).unwrap_or(0))
    };
    maintain_observe_with_budget(settings, context, &Budget::for_maintenance(), &mut clock)
}

/// Like [`maintain_observe`], governed by an explicit execution `budget`.
pub fn maintain_observe_with_budget(
    settings: &Settings,
    context: &Context<'_>,
    budget: &Budget,
    clock: &mut dyn FnMut() -> i64,
) -> Result<MaintenanceReport, String> {
    maintain_inner(
        settings,
        context,
        budget,
        clock,
        true,
        MaintainHooks::default(),
    )
}

/// Why a pass whose scan spans more than one slice trims no store.
const SLICED_PASS: &str =
    "the scan of this pass spans more than one slice, so the run skipped its stores phase";

/// Why a pass whose single scan read short trims no store.
const INCOMPLETE_SCAN: &str =
    "the scan of this pass is incomplete, so the run skipped its stores phase";

/// What stopped a scan that left nothing for a later slice to resume.
fn stop_of_scan(cause: StopCause) -> &'static str {
    match cause {
        StopCause::Cancelled => "a cancellation stopped the scan before it measured any work whole",
        StopCause::EntryLimit => {
            "the scan met its limit of entries before it measured any work whole"
        }
        StopCause::Deadline => "the scan met its deadline before it measured any work whole",
    }
}

/// The stores that a slice found: those that it measured whole, and the others.
struct SliceStores<'a> {
    measured: Vec<&'a Store>,
    unmeasured: Vec<&'a Store>,
}

/// Splits the stores of `scan` that exist by the rule that counts a store toward the pass's usage, so only a store
/// that this slice measured whole states a measure.
fn slice_stores<'a>(
    scan: &'a DevelopmentScan,
    completed_checkouts: &HashSet<PathBuf>,
    completed_stores: &HashSet<String>,
    count_workspaces: bool,
) -> SliceStores<'a> {
    let mut slice = SliceStores {
        measured: Vec::new(),
        unmeasured: Vec::new(),
    };
    for store in &scan.stores {
        if store.status == StoreStatus::Absent {
            continue;
        }
        if store_counted_in_completed(
            store,
            completed_checkouts,
            completed_stores,
            count_workspaces,
        ) {
            slice.measured.push(store);
        } else {
            slice.unmeasured.push(store);
        }
    }
    slice
}

/// The budget of each store under `settings`.
fn budgets_of(settings: &Settings) -> Budgets {
    let mut budgets = Budgets::default();
    for (id, bytes) in &settings.budgets {
        budgets.set(id, *bytes);
    }
    budgets
}

/// Records in `report` why this run skipped its stores phase, and the outcome of each store that the pass found.
fn report_skipped_stores(
    report: &mut MaintenanceReport,
    reason: &str,
    prior: &[state::StoreMeasure],
    current: Vec<state::StoreMeasure>,
) {
    // A store whose pending eviction this run attempted states its outcome there, so no earlier measure stands
    // beside it. A held eviction states no size, so the pass's measure of the store, with its time, still stands.
    let attempted: Vec<StoreIdentity> = report
        .pending_stores
        .iter()
        .flat_map(|run| &run.stores)
        .filter(|outcome| {
            !(outcome.state == TrimState::Protected && outcome.measured_bytes.is_none())
        })
        .map(|outcome| (outcome.store.clone(), outcome.path.clone()))
        .collect();
    report.unscheduled_stores = unscheduled_outcomes(prior, current, reason)
        .into_iter()
        .filter(|outcome| !attempted.contains(&(outcome.store.clone(), outcome.path.clone())))
        .collect();
    report.stores_skipped = Some(reason.to_owned());
}

/// Each store that this slice found, at `now`, with the budget that applied. A store that the slice measured whole
/// states its size, and another states why it has none.
fn slice_store_measures(
    slice: &SliceStores<'_>,
    budgets: &Budgets,
    now: i64,
) -> Vec<state::StoreMeasure> {
    let measured = slice
        .measured
        .iter()
        .map(|store| (*store, Some(store.measure.allocated_bytes), None));
    let unmeasured = slice.unmeasured.iter().map(|store| {
        let reason = if store.status == StoreStatus::Unreadable {
            "Suds could not examine the store"
        } else {
            "this slice did not measure the store whole"
        };
        (*store, None, Some(reason.to_owned()))
    });
    measured
        .chain(unmeasured)
        .map(
            |(store, allocated_bytes, unmeasured_reason)| state::StoreMeasure {
                id: store.id.clone(),
                path: NativePath::new(store.path.clone()),
                allocated_bytes,
                unmeasured_reason,
                budget_bytes: budgets.of(&store.id),
                measured_at: timestamp::format_utc(now),
            },
        )
        .collect()
}

/// A store's identity across slices: its identifier and its directory.
fn store_key(measure: &state::StoreMeasure) -> (String, NativePath) {
    (measure.id.clone(), measure.path.clone())
}

/// The stores that the pass found: each earlier slice's, with this slice's in place of any store, named by its
/// identifier and its directory, that it found again. A slice that could not measure a store whole keeps an earlier
/// slice's size of it. Each store states whether its measure comes from an earlier slice.
fn merge_store_measures(
    prior: &[state::StoreMeasure],
    current: Vec<state::StoreMeasure>,
) -> Vec<(state::StoreMeasure, bool)> {
    let mut merged: Vec<(state::StoreMeasure, bool)> = prior
        .iter()
        .map(|measure| (measure.clone(), true))
        .collect();
    let mut index: HashMap<(String, NativePath), usize> = merged
        .iter()
        .enumerate()
        .map(|(position, (measure, _))| (store_key(measure), position))
        .collect();
    for measure in current {
        match index.get(&store_key(&measure)) {
            Some(&position)
                if measure.allocated_bytes.is_none()
                    && merged[position].0.allocated_bytes.is_some() => {}
            Some(&position) => merged[position] = (measure, false),
            None => {
                index.insert(store_key(&measure), merged.len());
                merged.push((measure, false));
            }
        }
    }
    merged.sort_by(|(a, _), (b, _)| (&a.id, a.path.as_path()).cmp(&(&b.id, b.path.as_path())));
    merged
}

/// The stores that the pass found, as the cursor records them.
fn store_measures_after(
    prior: &[state::StoreMeasure],
    current: Vec<state::StoreMeasure>,
) -> Vec<state::StoreMeasure> {
    merge_store_measures(prior, current)
        .into_iter()
        .map(|(measure, _)| measure)
        .collect()
}

/// The outcome of each store that a pass without its stores phase found: this slice's measure, or an earlier
/// slice's with its time. The reason states why no trim ran, so no earlier run's trim reads as this pass's, and a
/// store without a size reads as not measured.
fn unscheduled_outcomes(
    prior: &[state::StoreMeasure],
    current: Vec<state::StoreMeasure>,
    reason: &str,
) -> Vec<stores::StoreOutcome> {
    merge_store_measures(prior, current)
        .into_iter()
        .map(|(measure, earlier)| {
            // The budget that applied when the slice found the store, so an edit of the settings between slices
            // neither erases a deficit nor states one that no slice measured.
            let budget_bytes = measure.budget_bytes;
            let deficit_bytes = match (measure.allocated_bytes, budget_bytes) {
                (Some(size), Some(budget)) if size > budget => Some(size - budget),
                _ => None,
            };
            let (state, reason) = match (&measure.unmeasured_reason, earlier) {
                (Some(why), false) => (stores::TrimState::NotMeasured, why.clone()),
                (Some(why), true) => (
                    stores::TrimState::NotMeasured,
                    format!("{why} in an earlier slice, at {}", measure.measured_at),
                ),
                (None, false) => (stores::TrimState::NotScheduled, reason.to_owned()),
                (None, true) => (
                    stores::TrimState::NotScheduled,
                    format!(
                        "{reason}, and an earlier slice measured the store at {}",
                        measure.measured_at
                    ),
                ),
            };
            stores::StoreOutcome {
                store: measure.id,
                path: Some(measure.path),
                state,
                reason: Some(reason),
                measured_bytes: measure.allocated_bytes,
                after_bytes: None,
                budget_bytes,
                deficit_bytes,
            }
        })
        .collect()
}

fn store_counted_in_completed(
    store: &Store,
    completed_checkouts: &HashSet<PathBuf>,
    completed_stores: &HashSet<String>,
    count_workspaces: bool,
) -> bool {
    if matches!(store.status, StoreStatus::Absent | StoreStatus::Unreadable) {
        return false;
    }
    if let Some(owner) = &store.owner {
        completed_checkouts.contains(owner)
    } else if development::is_configured_store(&store.id) {
        completed_stores.contains(&store.id)
    } else {
        count_workspaces
    }
}

fn store_counted_in_incomplete(
    store: &Store,
    completed_checkouts: &HashSet<PathBuf>,
    completed_stores: &HashSet<String>,
    include_workspaces: bool,
) -> bool {
    if matches!(store.status, StoreStatus::Absent | StoreStatus::Unreadable) {
        return false;
    }
    if let Some(owner) = &store.owner {
        !completed_checkouts.contains(owner)
    } else if development::is_configured_store(&store.id) {
        !completed_stores.contains(&store.id)
    } else {
        include_workspaces
    }
}

fn completed_slice_usage(
    scan: &DevelopmentScan,
    completed_checkouts: &HashSet<PathBuf>,
    completed_stores: &HashSet<String>,
    reclaimed_paths: &HashSet<PathBuf>,
    count_workspaces: bool,
) -> u64 {
    let workspaces: u64 = if count_workspaces {
        scan.workspaces
            .iter()
            .map(|workspace| workspace.unclassified.allocated_bytes)
            .sum()
    } else {
        0
    };
    let checkouts: u64 = scan
        .checkouts
        .iter()
        .filter(|checkout| {
            completed_checkouts.contains(&checkout.path)
                && !reclaimed_paths.contains(&checkout.path)
        })
        .map(|checkout| {
            checkout.own.allocated_bytes
                + checkout
                    .build_state
                    .iter()
                    .filter(|build| !reclaimed_paths.contains(&build.path))
                    .map(|build| build.measure.allocated_bytes)
                    .sum::<u64>()
        })
        .sum();
    let stores: u64 = scan
        .stores
        .iter()
        .filter(|store| {
            !reclaimed_paths.contains(&store.path)
                && store_counted_in_completed(
                    store,
                    completed_checkouts,
                    completed_stores,
                    count_workspaces,
                )
        })
        .map(|store| store.measure.allocated_bytes)
        .sum();
    workspaces.saturating_add(checkouts).saturating_add(stores)
}

fn incomplete_slice_usage(
    scan: &DevelopmentScan,
    completed_checkouts: &HashSet<PathBuf>,
    completed_stores: &HashSet<String>,
    include_workspaces: bool,
) -> u64 {
    let workspaces: u64 = if include_workspaces {
        scan.workspaces
            .iter()
            .map(|workspace| workspace.unclassified.allocated_bytes)
            .sum()
    } else {
        0
    };
    let checkouts: u64 = scan
        .checkouts
        .iter()
        .filter(|checkout| !completed_checkouts.contains(&checkout.path))
        .map(|checkout| {
            checkout.own.allocated_bytes
                + checkout
                    .build_state
                    .iter()
                    .map(|build| build.measure.allocated_bytes)
                    .sum::<u64>()
        })
        .sum();
    let stores: u64 = scan
        .stores
        .iter()
        .filter(|store| {
            store_counted_in_incomplete(
                store,
                completed_checkouts,
                completed_stores,
                include_workspaces,
            )
        })
        .map(|store| store.measure.allocated_bytes)
        .sum();
    workspaces.saturating_add(checkouts).saturating_add(stores)
}

fn dedup_to_cursor(dedup: &ScanDedup) -> CursorDedup {
    let mut linked: Vec<(u64, u64)> = dedup.linked.iter().copied().collect();
    linked.sort_unstable();
    CursorDedup {
        linked,
        cloned: dedup.cloned.to_device_extents(),
    }
}

fn dedup_from_cursor(cursor: &CursorDedup) -> ScanDedup {
    ScanDedup {
        linked: cursor.linked.iter().copied().collect(),
        cloned: Counted::from_device_extents(&cursor.cloned),
    }
}

/// What a run learns as it goes and its report states at the end.
struct RunFacts {
    slice_capped: bool,
    scan_outcome: ExecutionOutcome,
    remaining_stores: bool,
    workspaces_counted: bool,
    workspaces_unmeasured: usize,
    earlier_slice_errors: bool,
    earlier_slice_invalidated: bool,
    post_scan_incomplete: bool,
    /// Whether the measurement after the reclamation completed, which supersedes the conditions of the scan slice.
    post_scan_complete: bool,
    /// The caches whose eviction waited because Suds could not read a pass that may have counted them, each once.
    unjudged_stores: usize,
    /// The first phase whose work the budget's stop denied.
    stopped_in: Option<Phase>,
}

impl RunFacts {
    fn end_phase(&mut self, tracker: &BudgetTracker, phase: Phase) {
        // Only a check that denied the run work notes a cause, so reading it here creates no stop. The scan's slice
        // cap ends only the scan and has no cause.
        if self.stopped_in.is_none() && tracker.stop_cause().is_some() {
            self.stopped_in = Some(phase);
        }
    }

    /// Whether the budget denies `phase` before it starts. A denied phase is the phase that the stop first held back,
    /// although the phase before it finished its work.
    fn deny(&mut self, tracker: &BudgetTracker, phase: Phase) -> bool {
        if !tracker.is_stopped() {
            return false;
        }
        if self.stopped_in.is_none() {
            self.stopped_in = Some(phase);
        }
        true
    }
}

/// The outcome of a run that a budget's stop cut short.
fn stopped_outcome(cause: StopCause) -> ExecutionOutcome {
    match cause {
        StopCause::Cancelled => ExecutionOutcome::Cancelled,
        StopCause::EntryLimit | StopCause::Deadline => ExecutionOutcome::Exhausted,
    }
}

/// States in `report` the budget's use and every condition that left the run short, from the facts of the run.
fn conclude(
    report: &mut MaintenanceReport,
    facts: &RunFacts,
    tracker: &BudgetTracker,
    remaining_checkouts: usize,
    helpers: HelperUse,
) {
    let mut reasons = Vec::new();
    if let (Some(cause), Some(phase)) = (tracker.stop_cause(), facts.stopped_in) {
        reasons.push(IncompleteReason::BudgetStopped { cause, phase });
    }
    // The pending evictions run before the scan, so their gap leads the scan's.
    let unmeasured_pending = report.unmeasured_pending();
    if unmeasured_pending > 0 {
        reasons.push(IncompleteReason::PendingStoresUnmeasured {
            count: unmeasured_pending,
        });
    }
    if facts.unjudged_stores > 0 {
        reasons.push(IncompleteReason::PendingStoresUnjudged {
            count: facts.unjudged_stores,
        });
    }
    // A complete measurement after the reclamation reads every root again, so the slice's gaps and the cursor's
    // conditions no longer describe the reading that the run leaves.
    let slice_stands = !facts.post_scan_complete;
    if slice_stands && facts.slice_capped {
        reasons.push(IncompleteReason::ScanSliceCapped);
    }
    if slice_stands && !facts.scan_outcome.is_complete() {
        reasons.push(IncompleteReason::ScanIncomplete {
            outcome: facts.scan_outcome,
        });
    }
    if remaining_checkouts > 0 {
        reasons.push(IncompleteReason::CheckoutsRemaining {
            count: remaining_checkouts,
        });
    }
    if facts.remaining_stores {
        reasons.push(IncompleteReason::StoresRemaining);
    }
    if slice_stands && !facts.workspaces_counted {
        reasons.push(IncompleteReason::WorkspacesUncounted);
    }
    if slice_stands && facts.workspaces_unmeasured > 0 {
        reasons.push(IncompleteReason::WorkspacesUnmeasured {
            count: facts.workspaces_unmeasured,
        });
    }
    if report.error_count > 0 {
        reasons.push(IncompleteReason::TraversalErrors {
            count: report.error_count,
        });
    }
    if slice_stands && facts.earlier_slice_errors {
        reasons.push(IncompleteReason::EarlierSliceErrors);
    }
    if slice_stands && facts.earlier_slice_invalidated {
        reasons.push(IncompleteReason::EarlierSliceInvalidated);
    }
    let deferred = tracker.directories_deferred();
    if deferred > 0 {
        reasons.push(IncompleteReason::DirectoriesDeferred { count: deferred });
    }
    let failed_removals = report.failed_removals();
    if failed_removals > 0 {
        reasons.push(IncompleteReason::RemovalsFailed {
            count: failed_removals,
        });
    }
    let failed_trims = report.failed_trims();
    if failed_trims > 0 {
        reasons.push(IncompleteReason::TrimsFailed {
            count: failed_trims,
        });
    }
    if helpers.refused > 0 {
        reasons.push(IncompleteReason::HelperLimitReached {
            refused: helpers.refused,
        });
    }
    if facts.post_scan_incomplete {
        reasons.push(IncompleteReason::PostScanIncomplete);
    }
    report.incomplete = reasons;
    report.budget = BudgetUse::of(tracker, helpers);
}

fn maintain_inner(
    settings: &Settings,
    context: &Context<'_>,
    budget: &Budget,
    clock: &mut dyn FnMut() -> i64,
    observe_only: bool,
    mut hooks: MaintainHooks<'_>,
) -> Result<MaintenanceReport, String> {
    let directories = context.directories;
    // An unreadable or malformed pause record fails closed, before any lock or scan.
    if !observe_only && let Err(failure) = active_pause(context) {
        let recorded = record_attempt(directories, AttemptStage::Pause);
        return Err(with_record_failure(failure, recorded));
    }
    let Some(first) = settings.roots.first() else {
        let failure =
            "the settings name no root, so Suds has no development storage to measure".to_owned();
        let recorded = record_attempt(directories, AttemptStage::Roots);
        return Err(with_record_failure(failure, recorded));
    };
    // Coordinate concurrent maintenance callers before scanning the workspace.
    let maintain_lock = match registry::lock_bounded(
        &coordination::maintenance_lock(directories),
        &budget.cancel,
        std::time::Duration::from_secs(5),
        "maintain",
    ) {
        Ok(lock) => lock,
        Err(failure) => {
            let recorded = record_attempt(directories, AttemptStage::Lock);
            return Err(with_record_failure(failure, recorded));
        }
    };
    let result = maintain_locked(settings, context, budget, clock, observe_only, first);
    // The record follows the order of the lock only while this run holds it. A record written after the lock drops
    // could replace the record of a run that took the lock later.
    let recorded = match result {
        Ok(mut report) => {
            let written = record_run(
                directories,
                RunOutcome::Measured {
                    partial: report.is_partial(),
                    report: &report,
                },
            );
            report.record_failure = written.err();
            Ok(report)
        }
        Err(failure) => {
            let written = record_run(
                directories,
                RunOutcome::Failed {
                    stage: "maintenance",
                },
            );
            Err(with_record_failure(failure, written))
        }
    };
    if let Some(after_record) = hooks.after_record.as_mut() {
        after_record();
    }
    drop(maintain_lock);
    if let Some(after_unlock) = hooks.after_unlock.as_mut() {
        after_unlock();
    }
    recorded
}

/// The run itself, while it holds the maintenance lock.
fn maintain_locked(
    settings: &Settings,
    context: &Context<'_>,
    budget: &Budget,
    clock: &mut dyn FnMut() -> i64,
    observe_only: bool,
    first: &Path,
) -> Result<MaintenanceReport, String> {
    let path = context.directories.pressure();
    // Read the pause after acquiring the lock, so a pause that arrives during contention holds a queued run too. A
    // pause stops reclamation and never the reading: the paused run takes the bounded observation slice, so a
    // client's wait for the next pressure reading ends while the pause holds recovery.
    let pause = if observe_only {
        None
    } else {
        active_pause(context)?
    };
    let observe_only = observe_only || pause.is_some();
    if budget.background_priority {
        budget::apply_background_thread_policy();
    }
    let tracker = BudgetTracker::new(budget.clone());
    // Every helper that the run starts, from a pending trim through reclamation, draws on one allowance.
    tracker.limit_launches(crate::helper::MAINTENANCE_MAX_LAUNCHES);
    let cursor_mode = if observe_only || !settings.standing_approval {
        MaintainCursorMode::Observe
    } else {
        MaintainCursorMode::Reclaim
    };
    let cursor_path = context.directories.maintain_cursor(cursor_mode);
    // Only a reclaiming run removes anything, and each of its removals first marks the observation's pass stale when
    // that pass counted what the removal changes.
    let mut observation = ObservationGuard::new(
        context
            .directories
            .maintain_cursor(MaintainCursorMode::Observe),
    );
    // The pressure counts every root and every store, so the audit covers each of them. The audit refuses a root that
    // left its place before any removal, and it reads the free space before this run changed it.
    let others: Vec<_> = settings
        .roots
        .iter()
        .skip(1)
        .cloned()
        .chain(development::store_locations(context.environment))
        .collect();
    let audited = arena::audit(first, &others, settings.ceiling_bytes)?;
    let available_before = Some(audited.available_bytes);
    // The evictions that an earlier slice measured run before the scan, which could otherwise spend the budget of
    // every run in a pass that no single run completes.
    let evictions_path = context.directories.maintain_evictions();
    // One reading of the cursor decides both the eviction and the scan's resumption, so the two cannot disagree. It
    // follows no link and waits for no writer. A pass that Suds cannot read may have counted what a removal changes,
    // and a fresh pass would replace it, so such a cursor fails the run before any removal.
    let read_cursor = state::read_maintain_cursor_before_removal(&cursor_path)?;
    // A pass over other roots holds the eviction too: it stays on disk until a new pass replaces it, and the owner's
    // return to its roots would resume its total.
    let (pending_stores, mut unjudged_stores) = if cursor_mode == MaintainCursorMode::Reclaim {
        run_pending_evictions(
            settings,
            context,
            &tracker,
            &evictions_path,
            read_cursor.as_ref(),
            &mut observation,
        )?
    } else {
        (None, Vec::new())
    };
    let existing_cursor =
        read_cursor.filter(|cursor| cursor.roots == settings.roots && cursor.mode == cursor_mode);
    let stopped_before_scan = tracker.stop_cause().is_some();
    // A pending eviction changed the free space, so the reading after maintenance starts from a sample taken after it.
    let available_after_pending = if pending_stores.is_some() {
        Some(arena::audit(first, &others, settings.ceiling_bytes)?.available_bytes)
    } else {
        available_before
    };
    let skip_set: HashSet<PathBuf> = existing_cursor
        .as_ref()
        .map(|cursor| cursor.completed_checkouts.iter().cloned().collect())
        .unwrap_or_default();
    let skip_stores: HashSet<String> = existing_cursor
        .as_ref()
        .map(|cursor| cursor.completed_stores.iter().cloned().collect())
        .unwrap_or_default();
    let prior_machine_paths: Vec<PathBuf> = existing_cursor
        .as_ref()
        .map(|cursor| cursor.discovered_machine_paths.clone())
        .unwrap_or_default();
    let prior_usage = existing_cursor
        .as_ref()
        .map_or(0, |cursor| cursor.accumulated_usage_bytes);
    let prior_workspaces_counted = existing_cursor
        .as_ref()
        .is_some_and(|cursor| cursor.workspaces_counted);
    let prior_had_errors = existing_cursor
        .as_ref()
        .is_some_and(|cursor| cursor.had_errors);
    let prior_invalidated = existing_cursor
        .as_ref()
        .is_some_and(|cursor| cursor.measurement_invalidated);
    let prior_dedup = existing_cursor
        .as_ref()
        .map(|cursor| dedup_from_cursor(&cursor.dedup));
    let prior_store_measures: Vec<state::StoreMeasure> = existing_cursor
        .as_ref()
        .map(|cursor| cursor.store_measures.clone())
        .unwrap_or_default();
    let seed_pending: Vec<PathBuf> = existing_cursor
        .map(|cursor| cursor.pending_checkouts)
        .unwrap_or_default();
    // Reserve 40% of the unified entry budget for verification and bounded
    // reclamation under standing approval (survey and status checks visit each
    // candidate twice) without resetting the run's entry budget.
    let scan_entry_cap = if !observe_only && settings.standing_approval {
        budget
            .max_entries
            .filter(|limit| *limit >= 5)
            .map(|limit| (limit.saturating_mul(3) / 5).max(1))
    } else {
        None
    };
    let slice = development::inspect_with_tracker(
        &settings.roots,
        context.environment,
        Arc::clone(&tracker),
        SliceResume {
            skip_checkouts: &skip_set,
            seed_pending: &seed_pending,
            skip_stores: &skip_stores,
            skip_workspaces: prior_workspaces_counted,
            prior_machine_paths: &prior_machine_paths,
            prior_dedup,
            scan_entry_cap,
            capture: false,
        },
        None,
    );
    let scan = slice.scan;
    let initial_now = clock();
    let inspection = development::build_report(&scan, initial_now);
    let mut completed_this_run = slice.completed_checkouts;
    let mut remaining_pending = slice.remaining_pending;
    let completed_stores_this_run = slice.completed_stores;
    let remaining_stores = slice.remaining_stores;
    let committed_dedup = slice.committed_dedup;
    let shared_checkouts = slice.shared_checkouts;
    let shared_builds = slice.shared_builds;
    let has_remaining = !remaining_pending.is_empty();
    let had_errors_any = prior_had_errors || inspection.error_count > 0;
    let slice_incomplete =
        slice.slice_capped || !scan.outcome.is_complete() || has_remaining || remaining_stores;
    let workspaces_ok = prior_workspaces_counted || slice.workspaces_complete;
    let mut facts = RunFacts {
        slice_capped: slice.slice_capped,
        scan_outcome: scan.outcome,
        remaining_stores,
        workspaces_counted: workspaces_ok,
        workspaces_unmeasured: scan
            .workspaces
            .iter()
            .filter(|workspace| !workspace.measured)
            .count(),
        earlier_slice_errors: prior_had_errors,
        earlier_slice_invalidated: prior_invalidated,
        post_scan_incomplete: false,
        unjudged_stores: 0,
        post_scan_complete: false,
        // A stop that the pending evictions met denied store work before the scan began.
        stopped_in: stopped_before_scan.then_some(Phase::Stores),
    };
    facts.end_phase(&tracker, Phase::Scan);
    let full_scan_complete = !slice_incomplete
        && workspaces_ok
        && !had_errors_any
        && !prior_invalidated
        && inspection.status == ReportStatus::Complete;
    // A cursor that holds only the stores of earlier slices still continues a pass, so the pass trims no store.
    let single_pass_complete = full_scan_complete
        && skip_set.is_empty()
        && seed_pending.is_empty()
        && skip_stores.is_empty()
        && !prior_workspaces_counted
        && prior_store_measures.is_empty();
    // A pass that resumed a cursor, met its slice's cap, or met its budget's stop spans slices. A single scan that
    // read short for another cause, such as an entry that it could not read, is incomplete, so each names its own
    // reason for an untrimmed store.
    let resumed_pass = !skip_set.is_empty()
        || !seed_pending.is_empty()
        || !skip_stores.is_empty()
        || prior_workspaces_counted
        || !prior_store_measures.is_empty();
    let completed_checkout_set: HashSet<PathBuf> = completed_this_run.iter().cloned().collect();
    let completed_store_set: HashSet<String> = completed_stores_this_run.iter().cloned().collect();
    let count_workspaces = !prior_workspaces_counted && slice.workspaces_complete;
    // A stop leaves the rest of the pass to a later slice only when the cursor records progress that the next run
    // resumes. Otherwise the next run starts a fresh pass, so the reason names the stop itself.
    let resumable = !completed_this_run.is_empty()
        || !remaining_pending.is_empty()
        || !completed_stores_this_run.is_empty()
        || count_workspaces;
    let stop_cause = tracker.stop_cause();
    let unfinished_reason = if resumed_pass
        || ((slice.slice_capped || stop_cause.is_some()) && resumable)
    {
        SLICED_PASS.to_owned()
    } else if let Some(cause) = stop_cause {
        format!(
            "{}, so the run skipped its stores phase",
            stop_of_scan(cause)
        )
    } else if slice.slice_capped {
        "the scan met the cap of its slice before it measured any work whole, so the run skipped its stores phase"
                .to_owned()
    } else {
        INCOMPLETE_SCAN.to_owned()
    };
    let empty_reclaimed = HashSet::new();
    let slice_completed_bytes = completed_slice_usage(
        &scan,
        &completed_checkout_set,
        &completed_store_set,
        &empty_reclaimed,
        count_workspaces,
    );
    // The total of an invalidated pass may count state that no longer exists, so its reading counts only this slice's
    // bytes, a lower bound.
    let counted_prior_usage = if prior_invalidated { 0 } else { prior_usage };
    let accumulated_usage = counted_prior_usage.saturating_add(slice_completed_bytes);
    let measured_usage = if full_scan_complete {
        accumulated_usage
    } else {
        accumulated_usage.saturating_add(incomplete_slice_usage(
            &scan,
            &completed_checkout_set,
            &completed_store_set,
            !prior_workspaces_counted && !count_workspaces,
        ))
    };
    let workspaces_counted_after = prior_workspaces_counted || count_workspaces;
    let found_store = scan
        .stores
        .iter()
        .any(|store| store.status != StoreStatus::Absent);
    // The scan's completion, not the reclamation's, states which stores this slice measured whole. The first use
    // builds the measures, so a pass that writes no cursor and skips no store builds none.
    let slice_measures = LazyCell::new(|| {
        slice_store_measures(
            &slice_stores(
                &scan,
                &completed_checkout_set,
                &completed_store_set,
                count_workspaces,
            ),
            &budgets_of(settings),
            initial_now,
        )
    });
    let persist_cursor = |completed_now: &[PathBuf],
                          pending_now: &[PathBuf],
                          reclaimed_paths: &HashSet<PathBuf>,
                          invalidated_now: bool,
                          incomplete: bool|
     -> Result<(), String> {
        if !incomplete && pending_now.is_empty() && !remaining_stores {
            state::clear_maintain_cursor(&cursor_path)?;
        } else if !completed_now.is_empty()
            || !pending_now.is_empty()
            || !completed_stores_this_run.is_empty()
            || count_workspaces
            // A resumed pass keeps each store that this slice found, although the slice advanced no other progress.
            || (resumed_pass && found_store)
        {
            let mut completed: Vec<PathBuf> = skip_set
                .iter()
                .cloned()
                .chain(completed_now.iter().cloned())
                .collect();
            completed.sort();
            completed.dedup();
            let mut pending: Vec<PathBuf> = pending_now.to_vec();
            pending.sort();
            pending.dedup();
            pending.retain(|p| !completed.contains(p));
            let mut stores: Vec<String> = skip_stores
                .iter()
                .cloned()
                .chain(completed_stores_this_run.iter().cloned())
                .collect();
            stores.sort();
            stores.dedup();
            let completed_now_set: HashSet<PathBuf> = completed_now.iter().cloned().collect();
            let mut machine_paths: Vec<PathBuf> = prior_machine_paths
                .iter()
                .cloned()
                .chain(
                    scan.stores
                        .iter()
                        .filter(|store| {
                            store.class == development::StoreClass::Machine
                                && !development::is_configured_store(&store.id)
                                && store_counted_in_completed(
                                    store,
                                    &completed_now_set,
                                    &completed_store_set,
                                    count_workspaces,
                                )
                        })
                        .map(|store| store.path.clone()),
                )
                .collect();
            machine_paths.sort();
            machine_paths.dedup();
            let usage_after = prior_usage.saturating_add(completed_slice_usage(
                &scan,
                &completed_now_set,
                &completed_store_set,
                reclaimed_paths,
                count_workspaces,
            ));
            state::write_maintain_cursor(
                &cursor_path,
                &MaintainCursor {
                    schema: MAINTAIN_CURSOR_SCHEMA.to_owned(),
                    mode: cursor_mode,
                    roots: settings.roots.clone(),
                    completed_checkouts: completed,
                    pending_checkouts: pending,
                    completed_stores: stores,
                    discovered_machine_paths: machine_paths,
                    accumulated_usage_bytes: usage_after,
                    workspaces_counted: workspaces_counted_after,
                    had_errors: had_errors_any,
                    measurement_invalidated: prior_invalidated || invalidated_now,
                    dedup: dedup_to_cursor(&committed_dedup),
                    updated_at: timestamp::format_utc(initial_now),
                    store_measures: store_measures_after(
                        &prior_store_measures,
                        slice_measures.to_vec(),
                    ),
                },
            )?;
        }
        Ok(())
    };
    let filesystem_before = (context.filesystem)(first);
    let measurement = Measurement {
        usage_bytes: measured_usage,
        ceiling_bytes: audited.ceiling_bytes,
        enforced: audited.enforced,
        filesystem_available_bytes: filesystem_before.map(|(_, available)| available),
        filesystem_capacity_bytes: filesystem_before.map(|(capacity, _)| capacity),
        complete: full_scan_complete,
        now: initial_now,
    };
    let reading = pressure::next(
        read_pressure(&path).as_ref(),
        measurement,
        Thresholds::default(),
    );
    write_pressure(&path, &reading)?;
    let initial_outcome = if full_scan_complete {
        ExecutionOutcome::Complete
    } else if let (Some(_), Some(cause)) = (facts.stopped_in, tracker.stop_cause()) {
        // Only a stop that the scan met counts here. A check made only to report would create a stop that denied
        // no work.
        stopped_outcome(cause)
    } else if slice.slice_capped {
        ExecutionOutcome::Exhausted
    } else if slice_incomplete {
        ExecutionOutcome::Partial
    } else if had_errors_any {
        ExecutionOutcome::Errored
    } else {
        scan.outcome
    };
    let mut report = MaintenanceReport {
        schema: MAINTENANCE_SCHEMA.to_owned(),
        pressure: reading.clone(),
        outcome: initial_outcome,
        paused: pause.is_some(),
        pause_reason: pause.and_then(|pause| pause.reason),
        entries_visited: tracker.entries_visited(),
        directories_deferred: tracker.directories_deferred(),
        draining_workers: tracker.draining_workers(),
        error_count: inspection.error_count,
        errors: inspection.errors,
        standing_approval: settings.standing_approval,
        filesystem_available_before_bytes: available_before,
        filesystem_available_after_bytes: available_after_pending,
        reclaim: None,
        pending_stores,
        stores: None,
        stores_skipped: None,
        unscheduled_stores: Vec::new(),
        incomplete: Vec::new(),
        budget: BudgetUse::of(&tracker, HelperUse::default()),
        record_failure: None,
    };
    // A run whose stores phase does not run leaves pending each store that this slice measured whole.
    let record_pending = || {
        let measured = slice_stores(
            &scan,
            &completed_checkout_set,
            &completed_store_set,
            count_workspaces,
        )
        .measured;
        record_pending_evictions(
            &evictions_path,
            &measured,
            &budgets_of(settings),
            context.programs,
            initial_now,
        )
    };
    if observe_only || !settings.standing_approval {
        persist_cursor(
            &completed_this_run,
            &remaining_pending,
            &empty_reclaimed,
            false,
            slice_incomplete,
        )?;
        let reason = if observe_only {
            "this run observes only"
        } else {
            "the settings hold no standing approval"
        };
        report_skipped_stores(
            &mut report,
            reason,
            &prior_store_measures,
            slice_measures.to_vec(),
        );
        facts.unjudged_stores = unjudged_stores.len();
        conclude(
            &mut report,
            &facts,
            &tracker,
            remaining_pending.len(),
            HelperUse::of(&tracker),
        );
        return Ok(report);
    }
    let completed_set: HashSet<PathBuf> = completed_this_run.iter().cloned().collect();
    let reclaim_scan: DevelopmentScan = if full_scan_complete {
        scan.clone()
    } else {
        // On a partial or sliced run, act only on checkouts whose survey
        // completed cleanly in this slice, keeping derived-only scope.
        let mut partial = scan.clone();
        partial
            .checkouts
            .retain(|checkout| completed_set.contains(&checkout.path));
        partial
    };
    if reclaim_scan.checkouts.is_empty() && !full_scan_complete {
        persist_cursor(
            &completed_this_run,
            &remaining_pending,
            &empty_reclaimed,
            false,
            slice_incomplete,
        )?;
        record_pending()?;
        report_skipped_stores(
            &mut report,
            &unfinished_reason,
            &prior_store_measures,
            slice_measures.to_vec(),
        );
        facts.unjudged_stores = unjudged_stores.len();
        conclude(
            &mut report,
            &facts,
            &tracker,
            remaining_pending.len(),
            HelperUse::of(&tracker),
        );
        return Ok(report);
    }

    let idle_seconds = settings.idle_minutes.saturating_mul(60);
    let registry_path = context.directories.registry();
    let standings = registry::reading(&registry_path);
    let policy = Policy {
        idle_seconds,
        // A checkout leaves only through a plan that a person approved.
        checkouts: CheckoutScope::DerivedOnly,
        tolerate_unreadable_processes: settings.tolerate_unreadable_processes,
        // No person reads the plan before its removals, so it names the first reason alone.
        every_reason: false,
    };
    // The helpers note in the tracker each stop that refuses their launch, so the report names the stop that held
    // back the reclamation.
    let helper_runner = crate::helper::HelperRunner::new(crate::helper::HelperPolicy {
        tracker: Some(Arc::clone(&tracker)),
        // The run's tracker holds the run's one launch limit, so its refusals reach the report.
        max_launches: None,
        ..crate::helper::HelperPolicy::for_maintenance(Arc::clone(&budget.cancel), budget.deadline)
    });
    let bounded_git = context.git.clone().with_runner(Arc::clone(&helper_runner));
    let observed = Observed {
        liveness: &Liveness::observe_with_runner(&helper_runner),
        registry: &standings,
    };
    let plan = plan_reclaim(&reclaim_scan, &observed, &bounded_git, policy, context.now);
    let mut journal =
        Journal::open(&context.directories.journal()).map_err(|err| err.to_string())?;
    let mut observe_bounded = || Liveness::observe_with_runner(&helper_runner);
    let mut before_removal = |candidate: &Candidate| {
        observation.before_removal(&|pass| {
            counted_removal(
                pass,
                candidate.path.as_path(),
                &[candidate.checkout.as_path()],
            )
        })
    };
    let conditions = Conditions {
        authority: Authority::StandingApproval,
        observe: &mut observe_bounded,
        registry: &mut || registry::reading(&registry_path),
        registry_path: Some(&registry_path),
        git: &bounded_git,
        now: context.now,
    };
    let exec_bounds = execute::ExecutionBounds {
        tracker: Arc::clone(&tracker),
        lock_timeout: std::time::Duration::from_secs(5),
        max_entries_per_candidate: Some(500_000),
    };
    let reclaim_report = execute::apply_with_bounds(
        &mut journal,
        &plan,
        conditions,
        execute::ApplyHooks {
            before_removal: Some(&mut before_removal),
            ..execute::ApplyHooks::default()
        },
        Some(&exec_bounds),
    )
    .map_err(|err| err.to_string())?;
    // Move any checkout whose verification stopped on budget back to pending so
    // the next bounded run retries its reclamation instead of skipping it.
    let mut budget_deferred: HashSet<PathBuf> = HashSet::new();
    let mut reclaimed_paths: HashSet<PathBuf> = HashSet::new();
    let mut partly_removed = false;
    for removal in &reclaim_report.removals {
        if removal.removed {
            if let Some(candidate) = plan.candidates.get(removal.index) {
                reclaimed_paths.insert(candidate.path.as_path().to_path_buf());
            }
        } else if removal.stopped_by_run
            && let Some(candidate) = plan.candidates.get(removal.index)
        {
            budget_deferred.insert(candidate.checkout.as_path().to_path_buf());
        } else if removal.started {
            // A deletion that began and failed may have changed the tree that the pass counted.
            partly_removed = true;
        }
        // Any other refusal, as the cap on one candidate's verification, removed nothing, and a retry in this pass
        // would meet the same refusal. The checkout keeps its place, and the next pass reconsiders its build state.
    }
    let budget_deferred = retried_in_this_pass(budget_deferred, &shared_checkouts);
    let invalidated_now =
        partly_removed || reclaimed_paths.iter().any(|p| shared_builds.contains(p));
    if !budget_deferred.is_empty() {
        completed_this_run.retain(|path| !budget_deferred.contains(path));
        remaining_pending.extend(budget_deferred);
    }
    let run_incomplete =
        slice_incomplete || !remaining_pending.is_empty() || tracker.stop_cause().is_some();
    persist_cursor(
        &completed_this_run,
        &remaining_pending,
        &reclaimed_paths,
        invalidated_now,
        run_incomplete,
    )?;
    report.reclaim = Some(reclaim_report);
    facts.end_phase(&tracker, Phase::Reclaim);
    report.entries_visited = tracker.entries_visited();
    report.directories_deferred = tracker.directories_deferred();
    report.draining_workers = tracker.draining_workers();

    // Automatic maintenance reads no container engine, since `docker system df` takes no budget. The phase runs on a
    // complete initial pass with remaining budget. A checkout whose reclamation the budget refused keeps the pass open,
    // so the run then leaves the stores to a later run, as a run that continues its pass leaves them.
    let pass_open = !remaining_pending.is_empty();
    let stores_allowed = single_pass_complete && !pass_open && !facts.deny(&tracker, Phase::Stores);
    if !stores_allowed {
        let reason = if !single_pass_complete {
            unfinished_reason.as_str()
        } else if pass_open {
            "the reclamation left checkouts for a later run of the pass, so the run skipped its stores phase"
        } else {
            "the run's budget stopped before the stores"
        };
        report_skipped_stores(
            &mut report,
            reason,
            &prior_store_measures,
            slice_measures.to_vec(),
        );
        record_pending()?;
    }
    if stores_allowed {
        let budgets = budgets_of(settings);
        let engine = Err(
            "external container engine telemetry skipped during automatic maintenance".to_owned(),
        );
        let inputs = Inputs {
            budgets: &budgets,
            programs: context.programs,
            engine: &engine,
            builder_budget_option: "",
            idle_seconds,
            now: context.now,
        };
        let mut stores_plan = stores::plan_stores(&scan, &inputs);
        block_trims_inside_checkouts(&mut stores_plan);
        stores::block_trims_without_reader_exclusion(&mut stores_plan);
        // An observation's pass that counted a store holds its removal here too, and the store's record waits for a
        // later run. The run's own pass ended with this slice, so it holds nothing.
        let mut held: Vec<&Store> = Vec::new();
        let mut attempted: Vec<StoreIdentity> = Vec::new();
        for entry in &mut stores_plan.entries {
            if !removes(entry) {
                continue;
            }
            let reason = match hold_reason(None, &mut observation, entry) {
                None => {
                    attempted.push((entry.id.clone(), entry.path.clone()));
                    continue;
                }
                Some(Hold::Counted(reason)) => reason,
                Some(Hold::Unjudged(reason)) => {
                    let identity = (entry.id.clone(), entry.path.clone());
                    if !unjudged_stores.contains(&identity) {
                        unjudged_stores.push(identity);
                    }
                    reason
                }
            };
            held.extend(scan.stores.iter().filter(|store| {
                store.id == entry.id
                    && entry.path.as_ref().map(NativePath::as_path) == Some(store.path.as_path())
            }));
            entry.decision = stores::Decision::Keep { reason };
        }
        if !held.is_empty() {
            record_pending_evictions(
                &evictions_path,
                &held,
                &budgets,
                context.programs,
                initial_now,
            )?;
        }
        // Each trim starts the file that the selection binds, and the selection's questions run under the run's
        // budget.
        ProgramSelection::with_tracker(context.programs, &tracker)
            .bind(&mut stores_plan, context.programs);
        let docker = &context.programs.docker;
        let boundary = stores::Boundary {
            directories: context.directories,
            environment: context.environment,
        };
        report.stores = Some(
            stores::apply_gated(
                &mut journal,
                &stores_plan,
                Authority::StandingApproval,
                &tracker,
                true,
                &boundary,
                &mut |entry| stores::measure_after_with_tracker(entry, docker, &tracker),
                &mut |entry| observation.before_removal(&|pass| counted_entry(pass, entry)),
            )
            .map_err(|err| err.to_string())?,
        );
        // An eviction that this phase attempted ends any record of its cache, as each attempt ends its record. A run
        // that fails before the attempt keeps the record for the next run.
        if !attempted.is_empty() {
            retire_pending_evictions(&evictions_path, &attempted)?;
        }
        facts.end_phase(&tracker, Phase::Stores);
    }

    // Publish a post-maintenance observation sharing the same tracker when the
    // pass finished all checkouts and remaining budget permits. An incomplete
    // post-observation never erases an active `lower_since` window established
    // by a complete initial observation unless its lower bound raises pressure.
    if !run_incomplete && !facts.deny(&tracker, Phase::PostScan) {
        let empty_checkouts = HashSet::new();
        let empty_stores = HashSet::new();
        let post_slice = development::inspect_with_tracker(
            &settings.roots,
            context.environment,
            Arc::clone(&tracker),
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
            None,
        );
        let post_scan = post_slice.scan;
        let post_now = clock();
        let post_inspection = development::build_report(&post_scan, post_now);
        let post_audited = arena::audit(first, &others, settings.ceiling_bytes)?;
        let available_after = Some(post_audited.available_bytes);
        let filesystem_after = (context.filesystem)(first);
        let post_complete =
            post_inspection.status == ReportStatus::Complete && post_scan.outcome.is_complete();
        let post_measurement = Measurement {
            usage_bytes: pressure::usage(&post_scan),
            ceiling_bytes: post_audited.ceiling_bytes,
            enforced: post_audited.enforced,
            filesystem_available_bytes: filesystem_after.map(|(_, available)| available),
            filesystem_capacity_bytes: filesystem_after.map(|(capacity, _)| capacity),
            complete: post_complete,
            now: post_now,
        };
        let post_reading = pressure::next(Some(&reading), post_measurement, Thresholds::default());
        if post_complete || post_reading.level > reading.level {
            write_pressure(&path, &post_reading)?;
            report.pressure = post_reading;
        }
        // A stop that the measurement met cut it short, and otherwise its own gaps left it short. The live cancellation
        // flag decides nothing here, since it can rise after the measurement finished.
        report.outcome = if post_complete {
            ExecutionOutcome::Complete
        } else if let Some(cause) = tracker.stop_cause() {
            stopped_outcome(cause)
        } else {
            ExecutionOutcome::Partial
        };
        facts.post_scan_incomplete = !post_complete;
        facts.post_scan_complete = post_complete;
        facts.end_phase(&tracker, Phase::PostScan);
        report.filesystem_available_after_bytes = available_after;
        if post_inspection.error_count > 0 {
            report.error_count = report
                .error_count
                .saturating_add(post_inspection.error_count);
            report.errors.extend(post_inspection.errors);
        }
    } else {
        let post_audited = arena::audit(first, &others, settings.ceiling_bytes)?;
        report.filesystem_available_after_bytes = Some(post_audited.available_bytes);
        if let (Some(_), Some(cause)) = (facts.stopped_in, tracker.stop_cause()) {
            report.outcome = stopped_outcome(cause);
        }
    }
    // A trim's gate marked the published reading after the run recorded it, and the report states the same reading
    // unless a newer one replaced it.
    if let Some(published) = read_pressure(&path)
        && published.observed_at == report.pressure.observed_at
    {
        report.pressure = published;
    }
    report.entries_visited = tracker.entries_visited();
    report.directories_deferred = tracker.directories_deferred();
    report.draining_workers = tracker.draining_workers();
    facts.unjudged_stores = unjudged_stores.len();
    conclude(
        &mut report,
        &facts,
        &tracker,
        remaining_pending.len(),
        HelperUse::of(&tracker),
    );
    Ok(report)
}

/// A store by its identifier and its path, as a pending eviction names it.
type StoreIdentity = (String, Option<NativePath>);

/// Whether the plan's `entry` removes from its store, as an eviction or a trim does.
fn removes(entry: &stores::Entry) -> bool {
    matches!(
        entry.decision,
        stores::Decision::Evict { .. } | stores::Decision::Trim { .. }
    )
}

/// Runs the evictions and trims at `path` that earlier runs left pending. Each attempt ends its record, a stop included,
/// since a store that outgrew the run's budget would otherwise spend every later run's budget before its scan. A later
/// slice that measures the store whole above its budget records it again. A removal from a store that a pass in
/// progress counted waits, with its record, until that pass ends, as `hold_reason` explains.
fn run_pending_evictions(
    settings: &Settings,
    context: &Context<'_>,
    tracker: &Arc<BudgetTracker>,
    path: &Path,
    pass: Option<&MaintainCursor>,
    observation: &mut ObservationGuard,
) -> Result<(Option<StoresReport>, Vec<StoreIdentity>), String> {
    let pending = state::read_pending_evictions(path)?;
    if pending.is_empty() {
        return Ok((None, Vec::new()));
    }
    let budgets = budgets_of(settings);
    let engine = Err("a pending eviction reads no container engine".to_owned());
    let inputs = Inputs {
        budgets: &budgets,
        programs: context.programs,
        engine: &engine,
        builder_budget_option: "",
        idle_seconds: settings.idle_minutes.saturating_mul(60),
        now: context.now,
    };
    let mut plan = stores::plan_pending(&pending, context.environment, &inputs);
    let docker = &context.programs.docker;
    // A pass that carries the stale mark already loses nothing more to a removal, so it holds none. The run builds its
    // view of the pass only once a removal asks for it.
    let mut own_pass: Option<Option<Pass>> = None;
    let mut unjudged: Vec<StoreIdentity> = Vec::new();
    let mut waiting: Vec<PendingEviction> = Vec::new();
    // Each held store keeps its place in the plan, since the report states the outcomes in the plan's order.
    let mut held: Vec<(usize, stores::StoreOutcome)> = Vec::new();
    let mut planned = Vec::new();
    for (position, mut entry) in std::mem::take(&mut plan.entries).into_iter().enumerate() {
        // A trim that the boundary refuses removes nothing, so no pass holds it, and its record ends. The run measures
        // no refused store, so an earlier slice's measure states nothing of it.
        let trims = matches!(entry.decision, stores::Decision::Trim { .. });
        block_trim_inside_checkout(&mut entry);
        stores::block_trim_without_reader_exclusion(&mut entry);
        if trims && matches!(entry.decision, stores::Decision::Blocked { .. }) {
            entry.measured_bytes = None;
        }
        if removes(&entry)
            && let Some(hold) = hold_reason(
                own_pass
                    .get_or_insert_with(|| {
                        pass.filter(|cursor| !cursor.measurement_invalidated)
                            .cloned()
                            .map(Pass::of)
                    })
                    .as_ref(),
                observation,
                &entry,
            )
        {
            let reason = match hold {
                Hold::Counted(reason) => reason,
                Hold::Unjudged(reason) => {
                    let identity = (entry.id.clone(), entry.path.clone());
                    if !unjudged.contains(&identity) {
                        unjudged.push(identity);
                    }
                    reason
                }
            };
            waiting.push(pending[position].clone());
            held.push((position, waiting_outcome(entry, reason)));
            continue;
        }
        planned.push(entry);
    }
    plan.entries = planned;
    let idle = i64::try_from(inputs.idle_seconds).unwrap_or(i64::MAX);
    let idle_since = timestamp::format_utc(context.now.saturating_sub(idle));
    // Each trim through a store's own program starts the file that the selection binds, and the selection's questions
    // run under the run's budget.
    let mut selection = ProgramSelection::with_tracker(context.programs, tracker);
    // The phase measures, qualifies and trims each store before it measures the next, so a later store whose measure
    // spends the budget leaves every earlier trim done. The store's present size, not the record's, decides the trim,
    // since the store or its budget may have changed after the record. The phase also leaves a store that a build
    // changed within the idle time, as the stores phase leaves one.
    let mut prepare = |entry: &mut stores::Entry| {
        if let Some(directory) = entry.path.clone().filter(|_| removes(entry)) {
            let trim = matches!(entry.decision, stores::Decision::Trim { .. });
            match stores::measure_directory_with_change(
                directory.as_path(),
                tracker,
                "before its trim",
            ) {
                Ok((now, newest)) => {
                    entry.measured_bytes = Some(now);
                    if entry.budget_bytes.is_some_and(|budget| now <= budget) {
                        entry.decision = stores::Decision::Within;
                    } else if let Some(newest) =
                        newest.filter(|newest| trim && *newest > idle_since)
                    {
                        entry.decision = stores::recently_changed(&newest, &idle_since);
                    }
                }
                // A stop leaves no size of this run, so the store reads as stopped with no size and no trim's figures.
                Err(reason) if tracker.is_stopped() => {
                    entry.measured_bytes = None;
                    entry.decision = stores::Decision::Stopped { reason };
                    return;
                }
                // The record's size is no measure of this run, so the store reads as not measured.
                Err(reason) => {
                    entry.measured_bytes = None;
                    entry.decision = stores::Decision::Audit { reason };
                }
            }
        }
        selection.bind_entry(entry, context.programs);
    };
    let mut journal =
        Journal::open(&context.directories.journal()).map_err(|err| err.to_string())?;
    // No pass that counted a store reaches its removal, since each such removal waits. The guard still syncs the state
    // directory before the first removal, so a mark that an earlier run saved survives any power loss that keeps the
    // removal.
    let mut before_removal = |entry: &stores::Entry| -> Result<(), String> {
        observation.before_removal(&|judged| counted_entry(judged, entry))
    };
    let mut report = stores::apply_prepared(
        &mut journal,
        &plan,
        Authority::StandingApproval,
        tracker,
        true,
        &stores::Boundary {
            directories: context.directories,
            environment: context.environment,
        },
        &mut prepare,
        &mut |entry| stores::measure_after_with_tracker(entry, docker, tracker),
        &mut before_removal,
    )
    .map_err(|err| err.to_string())?;
    // The positions rise, so each insertion leaves the earlier ones in place.
    for (position, outcome) in held {
        report.stores.insert(position, outcome);
    }
    // A run in which every removal waits leaves the record as it found it, and writes nothing.
    if waiting != pending {
        state::write_pending_evictions(path, &waiting)?;
    }
    Ok((Some(report), unjudged))
}

/// Why an eviction waits.
enum Hold {
    /// A pass in progress counted the cache.
    Counted(String),
    /// Suds could not read a pass that may have counted the cache, which leaves the run incomplete.
    Unjudged(String),
}

/// Why the eviction of `entry` waits, or none. It waits where the run's own pass `own`, which carries no stale mark, or
/// the observation's unmarked pass counted its cache. The removal would leave that pass's total stale, and a stale pass
/// never ends in a complete reading, so a held level could never fall. A failure to read or judge a pass holds the
/// eviction too.
fn hold_reason(
    own: Option<&Pass>,
    observation: &mut ObservationGuard,
    entry: &stores::Entry,
) -> Option<Hold> {
    let own_counted = match own {
        Some(pass) => counted_entry(pass, entry),
        None => Ok(false),
    };
    let counted = match own_counted {
        Ok(false) => observation.counts(&|pass| counted_entry(pass, entry)),
        other => other,
    };
    match counted {
        Ok(false) => None,
        Ok(true) => Some(Hold::Counted(
            "a pass in progress counted the cache, so the eviction waits until that pass ends"
                .to_owned(),
        )),
        Err(err) => Some(Hold::Unjudged(format!(
            "the eviction waits, since Suds could not judge a pass in progress: {err}"
        ))),
    }
}

/// The outcome of `entry`, whose eviction waits for `reason` and removes nothing in this run.
fn waiting_outcome(entry: stores::Entry, reason: String) -> stores::StoreOutcome {
    stores::StoreOutcome {
        store: entry.id,
        path: entry.path,
        state: TrimState::Protected,
        reason: Some(reason),
        measured_bytes: None,
        after_bytes: None,
        budget_bytes: entry.budget_bytes,
        deficit_bytes: None,
    }
}

/// The registry's coordination lock, which a phase of trims holds from each trim's final check through its program's
/// end, so no client registers a checkout that a running trim could reach. A lock that Suds cannot take refuses every
/// trim of the phase.
fn lock_registry_for_trims(
    directories: &Directories,
    tracker: &Arc<BudgetTracker>,
) -> Result<registry::CoordinationLock, String> {
    // The wait ends with the run's budget too, so a run with moments left spends no more on the lock.
    let mut wait = std::time::Duration::from_secs(5);
    if let Some(deadline) = tracker.budget().deadline {
        wait = wait.min(deadline.saturating_duration_since(std::time::Instant::now()));
    }
    registry::lock_bounded(
        &directories.registry(),
        tracker.cancel_flag(),
        wait,
        "store trims",
    )
}

/// The boundary of every mutation of a store, a scheduled run's and a person's alike. It runs immediately before the
/// first removal, under the registry's lock `registry`, which it takes at its first mutation. A mutation fails where a
/// held checkout overlaps the store or a mount lies beneath either. A trim also fails on a program that cannot exclude
/// the store's readers, a checkout or a process inside the store, or a store whose layout or identity changed.
pub fn store_gate(
    directories: &Directories,
    environment: &development::Environment,
    tracker: &Arc<BudgetTracker>,
    registry: &mut Option<Result<registry::CoordinationLock, String>>,
    entry: &stores::Entry,
) -> Result<(), String> {
    match &entry.decision {
        // A check of the processes holds at its moment alone, and a build outside the registry can open an entry after
        // it. So only a program that proves that no other process reads or writes what it removes may trim, whoever
        // approved the run. The boundary refuses any other before it spends a lock or a read.
        stores::Decision::Trim { trim } if !trim.excludes_readers => {
            return Err(stores::reader_exclusion_refusal(&entry.id));
        }
        // Suds evicts from Go's build cache under Go's own rules for each entry, so an eviction skips the checks of a
        // program's trim. It shares the registry's lock and the checks of overlaps and mounts.
        stores::Decision::Trim { .. } | stores::Decision::Evict { .. } => {}
        _ => return Ok(()),
    }
    let eviction = matches!(entry.decision, stores::Decision::Evict { .. });
    let Some(path) = entry.path.as_ref() else {
        return Ok(());
    };
    // The phase takes the lock at its first trim that reaches the gate, after the trim's preparation, and holds it
    // from that check through the end of every later program.
    let registry = registry.get_or_insert_with(|| lock_registry_for_trims(directories, tracker));
    if let Err(reason) = registry {
        return Err(format!("Suds could not lock the registry: {reason}"));
    }
    let standings = registry::reading(&directories.registry())?;
    // The check compares the device and inode along each side's ancestry, so a bind mount, a linked parent, or another
    // spelling of either path hides no overlap. A checkout that no longer stands holds nothing that the trim reaches,
    // and one that Suds cannot resolve holds the trim.
    let store_lineage = crate::coordination::lineage(path.as_path())
        .map_err(|err| format!("could not resolve {}: {err}", path.as_path().display()))?;
    for (held, standing) in &standings {
        if standing.event != registry::Event::Registered {
            continue;
        }
        let held_lineage = match crate::coordination::lineage(held) {
            Ok(held_lineage) => held_lineage,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(format!(
                    "could not resolve the held checkout {}: {err}",
                    held.display()
                ));
            }
        };
        if crate::coordination::overlap(&store_lineage, &held_lineage) {
            return Err(format!(
                "a client holds the checkout {}, which overlaps the store",
                held.display()
            ));
        }
    }
    // A mount at or beneath the store or a held checkout can carry one's entries into the other. No comparison of
    // paths shows a bind mount of a checkout's directory into a cache bucket, so any such mount refuses.
    let mut roots = vec![path.as_path()];
    roots.extend(
        standings
            .iter()
            .filter(|(_, standing)| standing.event == registry::Event::Registered)
            .map(|(held, _)| held.as_path()),
    );
    if let Some((point, root)) = crate::mounts::mount_beneath(&roots, tracker)? {
        return Err(format!(
            "the mount table lists {} at or beneath {}, so Suds cannot exclude an overlap of the store and a held checkout",
            point.display(),
            root.display()
        ));
    }
    // The eviction, like a trim, changes what the published reading measured.
    if eviction {
        return invalidate_pressure(
            &directories.pressure(),
            entry.measured_bytes.unwrap_or(u64::MAX),
        );
    }
    // A program removes what it chooses, a whole store or one unreferenced directory, so a checkout that no client
    // registered anywhere inside the store could go with it.
    if let Some(checkout) = stores::checkout_beneath(path.as_path(), tracker)? {
        return Err(format!(
            "{} lies inside the store, and the trim would remove it with the store",
            checkout.display()
        ));
    }
    // A process that holds an entry of the store could lose it to the program, so its holder refuses the trim.
    match crate::reclaim::liveness::holder_beneath(path.as_path(), tracker) {
        Ok(None) => {}
        Ok(Some(holder)) => return Err(format!("{holder}, so the trim waits")),
        Err(err) => {
            return Err(format!(
                "Suds could not read the processes that may hold the store: {err}"
            ));
        }
    }
    // The listing of every open file can take a while, so the proof of the store's layout comes last. It proves that
    // the store is still the directory that the plan measured, with the marker that the plan bound.
    let marker = development::store_layout(environment, &entry.id, path.as_path(), entry.identity)?;
    if entry.marker_identity.is_some() && marker != entry.marker_identity {
        return Err(format!(
            "the marker of {} changed since the plan measured the store",
            path.as_path().display()
        ));
    }
    // A store of unknown size could hold the whole usage.
    invalidate_pressure(
        &directories.pressure(),
        entry.measured_bytes.unwrap_or(u64::MAX),
    )?;
    Ok(())
}

/// Blocks each trim of `plan` through a store's own program where a checkout contains the store, wherever its path
/// leads. A client may hold that checkout, and the run may not have read the registry yet. The program removes what
/// it chooses, so an unattended run leaves such a store to a person, as it leaves Go's build cache inside a checkout.
fn block_trims_inside_checkouts(plan: &mut stores::StoresPlan) {
    for entry in &mut plan.entries {
        block_trim_inside_checkout(entry);
    }
}

/// Blocks the trim of one `entry` whose store lies inside a checkout, as [`block_trims_inside_checkouts`] does for a
/// plan.
fn block_trim_inside_checkout(entry: &mut stores::Entry) {
    if !matches!(entry.decision, stores::Decision::Trim { .. }) {
        return;
    }
    let Some(path) = entry.path.as_ref() else {
        return;
    };
    let reason = match go_cache::inside_checkout(path.as_path()) {
        Ok(false) => return,
        Ok(true) => format!(
            "a checkout contains {}, and a client may hold it, so only a person trims it",
            path.as_path().display()
        ),
        Err(err) => err,
    };
    entry.decision = stores::Decision::Blocked { reason };
}

/// Whether `pass` counted the store of the plan's `entry`.
fn counted_entry(pass: &Pass, entry: &stores::Entry) -> Result<bool, String> {
    counted_store(
        pass,
        &entry.id,
        entry.path.as_ref().map(|path| path.as_path()),
        entry.identity,
    )
}

/// Ends at `path` the record of each store in `attempted`, whose eviction or trim a run attempted.
fn retire_pending_evictions(
    path: &Path,
    attempted: &[(String, Option<NativePath>)],
) -> Result<(), String> {
    let pending = state::read_pending_evictions(path)?;
    let kept: Vec<PendingEviction> = pending
        .iter()
        .filter(|held| !attempted.contains(&(held.id.clone(), Some(held.path.clone()))))
        .cloned()
        .collect();
    if kept != pending {
        state::write_pending_evictions(path, &kept)?;
    }
    Ok(())
}

/// Records at `path` each shared store in `measured` above its budget, for the next run to evict or trim. A store that
/// the slice measured again replaces its earlier record, so a store that fell within its budget leaves none.
fn record_pending_evictions(
    path: &Path,
    measured: &[&Store],
    budgets: &Budgets,
    programs: &stores::Programs,
    now: i64,
) -> Result<(), String> {
    // A directory without its program's marker proves no store, and a machine has no trim, so only a shared store that
    // the scan recognized enters. A store that no run can reduce, as Cargo's registry, keeps its size in the slice's
    // report, with its time, rather than in a record that only repeats it.
    let caches: Vec<&Store> = measured
        .iter()
        .copied()
        .filter(|store| {
            store.status == StoreStatus::Present
                && store.class != StoreClass::Machine
                && stores::reduces(&store.id, programs)
        })
        .collect();
    if caches.is_empty() {
        return Ok(());
    }
    let over: Vec<PendingEviction> = caches
        .iter()
        .filter_map(|store| {
            let budget = budgets.of(&store.id)?;
            let (device, inode) = store.identity?;
            (store.measure.allocated_bytes > budget).then(|| PendingEviction {
                id: store.id.clone(),
                path: NativePath::new(store.path.clone()),
                device,
                inode,
                measured_bytes: store.measure.allocated_bytes,
                measured_at: timestamp::format_utc(now),
            })
        })
        .collect();
    let mut pending = state::read_pending_evictions(path)?;
    pending.retain(|held| {
        !caches
            .iter()
            .any(|store| store.id == held.id && store.path == held.path.as_path())
    });
    pending.extend(over);
    state::write_pending_evictions(path, &pending)
}

/// Marks the published reading at `path` incomplete before a removal of up to `removed_bytes`. A run that stops
/// before its next reading then leaves no total that reads as current. The usage falls by the store's planned size, an
/// estimate, which `suds pressure` labels so. The level stands until a complete reading, which alone can lower it. An
/// unreadable reading refuses the removal, and a missing one leaves nothing to mark.
fn invalidate_pressure(path: &Path, removed_bytes: u64) -> Result<(), String> {
    let Some(text) = crate::state::read_state_file(path)? else {
        return Ok(());
    };
    let reading: Pressure = serde_json::from_slice(&text)
        .map_err(|err| format!("could not read the reading in {}: {err}", path.display()))?;
    write_pressure(
        path,
        &Pressure {
            complete: false,
            usage_bytes: reading.usage_bytes.saturating_sub(removed_bytes),
            ..reading
        },
    )?;
    // The rename reaches the disk with its directory, so a removal that survives a power loss never leaves the old
    // complete reading in place.
    crate::state::sync_parent(path)
}

/// The last reading that a maintenance run recorded, or none.
pub fn read_pressure(path: &Path) -> Option<Pressure> {
    let text = fs::read(path).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Records a reading, as a file of Suds' own state.
fn write_pressure(path: &Path, reading: &Pressure) -> Result<(), String> {
    let failed = |err: std::io::Error| format!("could not write {}: {err}", path.display());
    let text = serde_json::to_vec_pretty(reading).map_err(|err| failed(err.into()))?;
    write_staged(path, &text).map_err(failed)
}

/// The checkouts whose removal the run's budget refused that a later run of this pass retries. Every such refusal comes
/// before the removal, so the pass's count of the checkout stands. A checkout that shares blocks with another unit
/// keeps its place instead: a second scan would meet blocks that the pass already charged, and the pass would end
/// without a complete reading.
fn retried_in_this_pass(
    budget_deferred: HashSet<PathBuf>,
    shared_checkouts: &HashSet<PathBuf>,
) -> HashSet<PathBuf> {
    budget_deferred
        .into_iter()
        .filter(|checkout| !shared_checkouts.contains(checkout))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkout that shares blocks keeps its place in the pass when the budget refuses its removal, and another
    /// returns to the pass's pending checkouts.
    #[test]
    fn only_an_unshared_checkout_is_retried_in_its_pass() {
        let shared = PathBuf::from("/work/shared");
        let alone = PathBuf::from("/work/alone");
        let deferred: HashSet<PathBuf> = [shared.clone(), alone.clone()].into_iter().collect();
        let shared_checkouts: HashSet<PathBuf> = [shared].into_iter().collect();
        let retried = retried_in_this_pass(deferred, &shared_checkouts);
        assert_eq!(retried, [alone].into_iter().collect());
    }

    /// The report of a complete run that touched nothing.
    fn complete_report(tracker: &BudgetTracker) -> MaintenanceReport {
        MaintenanceReport {
            schema: MAINTENANCE_SCHEMA.to_owned(),
            pressure: Pressure {
                schema: pressure::PRESSURE_SCHEMA.to_owned(),
                observed_at: timestamp::format_utc(0),
                level: pressure::Level::Normal,
                lower_since: None,
                usage_bytes: 0,
                ceiling_bytes: 1,
                enforced: false,
                filesystem_available_bytes: None,
                filesystem_capacity_bytes: None,
                complete: true,
            },
            outcome: ExecutionOutcome::Complete,
            paused: false,
            pause_reason: None,
            entries_visited: 0,
            directories_deferred: 0,
            draining_workers: 0,
            error_count: 0,
            errors: Vec::new(),
            standing_approval: true,
            filesystem_available_before_bytes: None,
            filesystem_available_after_bytes: None,
            reclaim: None,
            pending_stores: None,
            stores: None,
            stores_skipped: None,
            unscheduled_stores: Vec::new(),
            incomplete: Vec::new(),
            budget: BudgetUse::of(tracker, HelperUse::default()),
            record_failure: None,
        }
    }

    fn complete_facts() -> RunFacts {
        RunFacts {
            slice_capped: false,
            scan_outcome: ExecutionOutcome::Complete,
            remaining_stores: false,
            workspaces_counted: true,
            workspaces_unmeasured: 0,
            earlier_slice_errors: false,
            earlier_slice_invalidated: false,
            post_scan_incomplete: false,
            post_scan_complete: true,
            unjudged_stores: 0,
            stopped_in: None,
        }
    }

    #[test]
    fn a_stop_that_arrives_between_phases_belongs_to_the_phase_that_it_denies() {
        let tracker = BudgetTracker::new(Budget::default());
        let mut facts = complete_facts();
        facts.end_phase(&tracker, Phase::Reclaim);
        // A cancellation that arrives once the reclamation finished denies the stores, not the reclamation.
        tracker
            .cancel_flag()
            .store(true, std::sync::atomic::Ordering::Release);
        facts.end_phase(&tracker, Phase::Reclaim);
        assert_eq!(facts.stopped_in, None);
        assert!(facts.deny(&tracker, Phase::Stores));
        assert_eq!(facts.stopped_in, Some(Phase::Stores));
        // A later guard keeps the first denied phase.
        assert!(facts.deny(&tracker, Phase::PostScan));
        assert_eq!(facts.stopped_in, Some(Phase::Stores));

        let mut report = complete_report(&tracker);
        conclude(&mut report, &facts, &tracker, 0, HelperUse::default());
        assert_eq!(
            report.incomplete,
            [IncompleteReason::BudgetStopped {
                cause: StopCause::Cancelled,
                phase: Phase::Stores,
            }]
        );
    }

    #[test]
    fn only_a_refused_helper_launch_marks_the_run_short() {
        let tracker = BudgetTracker::new(Budget::default());
        let facts = complete_facts();
        let mut used = complete_report(&tracker);
        let all_allowed = HelperUse {
            charged: crate::helper::MAINTENANCE_MAX_LAUNCHES,
            refused: 0,
        };
        conclude(&mut used, &facts, &tracker, 0, all_allowed);
        assert_eq!(used.incomplete, []);
        assert!(!used.is_partial());
        assert_eq!(used.budget.helper_launches, 256);
        assert_eq!(used.budget.helper_launches_refused, 0);

        let mut refused = complete_report(&tracker);
        let one_refused = HelperUse {
            charged: crate::helper::MAINTENANCE_MAX_LAUNCHES,
            refused: 1,
        };
        conclude(&mut refused, &facts, &tracker, 0, one_refused);
        assert!(refused.is_partial());
        let serialized = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            serialized["incomplete"],
            serde_json::json!([{"reason": "helper_limit_reached", "refused": 1}])
        );
        assert_eq!(serialized["budget"]["helper_launches_refused"], 1);
    }
}
