//! The macOS window's bridge to the window's model.
//!
//! UniFFI generates the Swift interface of this crate, so the Swift window calls `suds-core`
//! in process, as decision 0005 requires. The Swift window hands each event to a `Session`
//! on its main thread and draws the parts of the screen that the session marks as changed.
//! The session runs a slow act on a thread of its own and wakes the window, which takes the
//! result on its main thread. Each type here is a record of plain values, because the
//! generated interface carries no Rust type of the model.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use suds_core::development::Environment;
use suds_core::reclaim::execute::ReclaimReport;
use suds_core::reclaim::plan::ReclaimPlan;
use suds_view::{Grouping, History, Proposal, Sort};
use suds_window as model;

uniffi::setup_scaffolding!();

/// The variable that names a reading's file. The window shows that reading and measures
/// nothing.
const SHOWN: &str = "SUDS_SHOW_READING";

#[derive(uniffi::Record)]
pub struct ClassItem {
    pub label: String,
    pub detail: String,
    pub share: f32,
    pub tint: u32,
}

#[derive(uniffi::Record)]
pub struct RowItem {
    pub project: bool,
    pub open: bool,
    pub name: String,
    pub caption: String,
    pub total: String,
    pub build: String,
    pub modified: String,
    pub share: f32,
    pub build_share: f32,
    pub state: String,
    pub state_rank: i32,
    pub tint: u32,
}

#[derive(uniffi::Record)]
pub struct FrameItem {
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub bx: f32,
    pub by: f32,
    pub bw: f32,
    pub bh: f32,
    pub name: String,
    pub tip: String,
    pub labelled: bool,
    pub detailed: bool,
}

#[derive(uniffi::Record)]
pub struct TileItem {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub bx: f32,
    pub by: f32,
    pub bw: f32,
    pub bh: f32,
    pub id: i32,
    pub name: String,
    pub tip: String,
    pub tint: u32,
}

#[derive(uniffi::Record)]
pub struct BuildItem {
    pub path: String,
    pub ecosystem: String,
    pub size: String,
    pub modified: String,
}

#[derive(uniffi::Record)]
pub struct FactItem {
    pub label: String,
    pub value: String,
}

#[derive(uniffi::Record)]
pub struct PlanItem {
    pub id: i32,
    pub name: String,
    pub caption: String,
    pub reason: String,
    pub size: String,
    pub included: bool,
    pub checkout: bool,
}

#[derive(uniffi::Record)]
pub struct KeptItem {
    pub label: String,
    pub detail: String,
}

#[derive(uniffi::Record)]
pub struct OutcomeItem {
    pub path: String,
    pub detail: String,
    pub removed: bool,
}

#[derive(uniffi::Record)]
pub struct StepItem {
    pub name: String,
    pub path: String,
    pub detail: String,
    pub done: bool,
}

#[derive(uniffi::Record)]
pub struct RunItem {
    pub id: i32,
    pub name: String,
    pub caption: String,
    pub size: String,
    pub state: String,
    pub rank: i32,
}

#[derive(uniffi::Record)]
pub struct StoreItem {
    pub id: String,
    pub path: String,
    pub size: String,
    pub budget: String,
    pub share: f32,
    pub over: bool,
    pub absent: bool,
    pub group: bool,
    pub open: bool,
}

/// The view that fills the window beneath the storage's cards.
#[derive(uniffi::Enum)]
pub enum Page {
    Storage,
    Plan,
    History,
}

/// The order of the projects and of their checkouts.
#[derive(uniffi::Enum)]
pub enum Order {
    Size,
    Name,
    Modified,
    BuildState,
}

/// What the stores of one group share.
#[derive(uniffi::Enum)]
pub enum StoreGrouping {
    Ecosystem,
    Tool,
    Class,
}

/// A list that should scroll until it shows its selected row.
#[derive(uniffi::Enum)]
pub enum Reveal {
    Outline,
    Plan { row: u32 },
    History { row: u32 },
}

#[derive(uniffi::Record)]
pub struct Storage {
    pub loading: bool,
    pub notice: String,
    pub notices: Vec<String>,
    pub measured: bool,
    pub observed: String,
    pub caption: String,
    pub usage: String,
    pub ceiling: String,
    pub level: String,
    pub level_rank: i32,
    pub pressure_share: f32,
    pub pressure_facts: String,
    pub classes: Vec<ClassItem>,
}

#[derive(uniffi::Record)]
pub struct Outline {
    pub rows: Vec<RowItem>,
    pub checkout_count: String,
}

#[derive(uniffi::Record)]
pub struct Drawn {
    pub frames: Vec<FrameItem>,
    pub tiles: Vec<TileItem>,
}

#[derive(uniffi::Record)]
pub struct Selection {
    pub has_detail: bool,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub facts: Vec<FactItem>,
    pub builds: Vec<BuildItem>,
    pub tile: Option<i32>,
    pub frame: Option<i32>,
    pub row: Option<i32>,
}

/// The plan's view apart from its lists, which `PlanRows`, the marks, and the results carry.
#[derive(uniffi::Record)]
pub struct PlanView {
    pub planning: bool,
    pub applying: bool,
    pub error: String,
    pub summary: String,
    pub count: i32,
    /// Whether the window asks once more before a run. An approval runs only then.
    pub confirming: bool,
    pub action: String,
    pub action_label: String,
    pub prompt: String,
    pub hidden: String,
    pub held: bool,
    pub selected: Option<i32>,
    pub closing: bool,
    pub evidence: Vec<String>,
    pub has_outcome: bool,
    pub outcome_summary: String,
}

/// The plan's removals and the groups that it keeps.
#[derive(uniffi::Record)]
pub struct PlanRows {
    pub rows: Vec<PlanItem>,
    pub kept: Vec<KeptItem>,
}

/// The history apart from its list of runs.
#[derive(uniffi::Record)]
pub struct Journal {
    pub loading: bool,
    pub error: String,
    pub summary: String,
    pub selected: Option<i32>,
    pub run: String,
    pub steps: Vec<StepItem>,
}

/// The parts of the screen that changed since the window last drew them. Each part has a
/// reader of its own on the session, so the window copies only what changed.
#[derive(uniffi::Record)]
pub struct Changes {
    pub page: bool,
    pub storage: bool,
    pub outline: bool,
    pub map: bool,
    pub selection: bool,
    pub stores: bool,
    pub plan: bool,
    pub plan_rows: bool,
    pub plan_marks: bool,
    pub outcome: bool,
    pub journal: bool,
    pub journal_rows: bool,
    pub reveal: Option<Reveal>,
    pub quit: bool,
}

/// Whether the window may close now, and what the question changed.
#[derive(uniffi::Record)]
pub struct Leave {
    pub may_close: bool,
    pub changes: Changes,
}

fn class(item: &model::ClassItem) -> ClassItem {
    ClassItem {
        label: item.label.clone(),
        detail: item.detail.clone(),
        share: item.share,
        tint: item.tint,
    }
}

fn row(item: &model::RowItem) -> RowItem {
    RowItem {
        project: item.project,
        open: item.open,
        name: item.name.clone(),
        caption: item.caption.clone(),
        total: item.total.clone(),
        build: item.build.clone(),
        modified: item.modified.clone(),
        share: item.share,
        build_share: item.build_share,
        state: item.state.clone(),
        state_rank: item.state_rank,
        tint: item.tint,
    }
}

fn frame(item: &model::FrameItem) -> FrameItem {
    FrameItem {
        id: item.id,
        x: item.x,
        y: item.y,
        w: item.w,
        h: item.h,
        bx: item.bx,
        by: item.by,
        bw: item.bw,
        bh: item.bh,
        name: item.name.clone(),
        tip: item.tip.clone(),
        labelled: item.labelled,
        detailed: item.detailed,
    }
}

fn tile(item: &model::TileItem) -> TileItem {
    TileItem {
        x: item.x,
        y: item.y,
        w: item.w,
        h: item.h,
        bx: item.bx,
        by: item.by,
        bw: item.bw,
        bh: item.bh,
        id: item.id,
        name: item.name.clone(),
        tip: item.tip.clone(),
        tint: item.tint,
    }
}

fn build_item(item: &model::BuildItem) -> BuildItem {
    BuildItem {
        path: item.path.clone(),
        ecosystem: item.ecosystem.clone(),
        size: item.size.clone(),
        modified: item.modified.clone(),
    }
}

fn fact(item: &model::FactItem) -> FactItem {
    FactItem {
        label: item.label.clone(),
        value: item.value.clone(),
    }
}

fn removal(item: &model::PlanItem) -> PlanItem {
    PlanItem {
        id: item.id,
        name: item.name.clone(),
        caption: item.caption.clone(),
        reason: item.reason.clone(),
        size: item.size.clone(),
        included: item.included,
        checkout: item.checkout,
    }
}

fn kept(item: &model::KeptItem) -> KeptItem {
    KeptItem {
        label: item.label.clone(),
        detail: item.detail.clone(),
    }
}

fn outcome(item: &model::OutcomeItem) -> OutcomeItem {
    OutcomeItem {
        path: item.path.clone(),
        detail: item.detail.clone(),
        removed: item.removed,
    }
}

fn step(item: &model::StepItem) -> StepItem {
    StepItem {
        name: item.name.clone(),
        path: item.path.clone(),
        detail: item.detail.clone(),
        done: item.done,
    }
}

fn run(item: &model::RunItem) -> RunItem {
    RunItem {
        id: item.id,
        name: item.name.clone(),
        caption: item.caption.clone(),
        size: item.size.clone(),
        state: item.state.clone(),
        rank: item.rank,
    }
}

fn store(item: &model::StoreItem) -> StoreItem {
    StoreItem {
        id: item.id.clone(),
        path: item.path.clone(),
        size: item.size.clone(),
        budget: item.budget.clone(),
        share: item.share,
        over: item.over,
        absent: item.absent,
        group: item.group,
        open: item.open,
    }
}

/// A row's position as the generated interface carries it.
fn position(row: usize) -> u32 {
    u32::try_from(row).unwrap_or(u32::MAX)
}

fn changes(changed: model::Changed) -> Changes {
    Changes {
        page: changed.page,
        storage: changed.storage,
        outline: changed.outline,
        map: changed.map,
        selection: changed.selection,
        stores: changed.stores,
        plan: changed.plan,
        plan_rows: changed.plan_rows,
        plan_marks: changed.plan_marks,
        outcome: changed.outcome,
        journal: changed.journal,
        journal_rows: changed.journal_rows,
        reveal: changed.reveal.map(|reveal| match reveal {
            model::Reveal::Outline => Reveal::Outline,
            model::Reveal::Plan(row) => Reveal::Plan { row: position(row) },
            model::Reveal::History(row) => Reveal::History { row: position(row) },
        }),
        quit: changed.quit,
    }
}

/// The version of this build with its commit, as About states it.
#[uniffi::export]
pub fn build() -> String {
    suds_build::build()
}

/// The owner, the licence, the licence's address, and the contact address, one for each line.
#[uniffi::export]
pub fn build_notice() -> Vec<String> {
    suds_build::notice().map(str::to_owned).to_vec()
}

/// The slow act of one accepted request.
enum Task {
    Measure,
    /// A plan, with whether it proceeds although the system hides processes.
    Plan {
        tolerate: bool,
    },
    /// The run of the part of a plan that a person approved.
    Apply(ReclaimPlan),
    History,
}

/// What a slow act found.
enum Found {
    /// The parts that a measurement in progress has finished.
    Partial(model::Workstation),
    Reading(model::Reading),
    Plan(Result<Proposal, String>),
    Outcome(Result<ReclaimReport, String>),
    History(Result<History, String>),
}

/// Runs one act through the core. It touches no model, and a measurement hands each reading
/// in progress to `session`.
fn perform(task: Task, session: &Session) -> Found {
    let environment = &session.environment;
    match task {
        Task::Measure => Found::Reading(model::reading_reporting(environment, &mut |progress| {
            session.offer(progress);
        })),
        Task::Plan { tolerate } => {
            Found::Plan(suds_view::propose(environment, tolerate, model::now()))
        }
        Task::Apply(chosen) => Found::Outcome(suds_view::apply(environment, &chosen, model::now())),
        Task::History => Found::History(suds_view::history(environment)),
    }
}

/// What the session calls from the thread of a slow act once the act has a result. The
/// window answers on its main thread with `Session::deliver`.
#[uniffi::export(callback_interface)]
pub trait Wake: Send + Sync {
    fn wake(&self);
}

/// One window's model. The Swift window calls it from its main thread alone. The session
/// runs each accepted act itself and keeps the result until that thread takes it, so the
/// window holds no handle on an act.
#[derive(uniffi::Object)]
pub struct Session {
    model: Mutex<model::Model>,
    /// The results that wait for the window's main thread, in the order of their arrival.
    found: Mutex<Vec<Found>>,
    wake: Box<dyn Wake>,
    environment: Environment,
    /// Whether the window has drawn the last reading in progress. A measurement builds the next
    /// one only then, so a scan that finishes parts faster than the window draws queues none.
    drawn: AtomicBool,
    /// How many acts this session started, which a test reads to count them.
    #[cfg(test)]
    started: std::sync::atomic::AtomicUsize,
}

impl Session {
    fn with(environment: Environment, wake: Box<dyn Wake>) -> Arc<Self> {
        let home = environment.home.as_ref();
        let home = home.map(|home| home.to_string_lossy().into_owned());
        Arc::new(Session {
            model: Mutex::new(model::Model::new(home)),
            found: Mutex::new(Vec::new()),
            wake,
            environment,
            drawn: AtomicBool::new(true),
            #[cfg(test)]
            started: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn model(&self) -> MutexGuard<'_, model::Model> {
        self.model
            .lock()
            .expect("no event panics while it holds the model")
    }

    fn found(&self) -> MutexGuard<'_, Vec<Found>> {
        self.found
            .lock()
            .expect("no act panics while it holds the results")
    }

    /// Hands one event to the model and returns what it changed.
    fn event(&self, event: impl FnOnce(&mut model::Model)) -> Changes {
        let mut model = self.model();
        event(&mut model);
        changes(model.take_changes())
    }

    /// Hands the window a view of the measurement in progress, unless the window has still to
    /// draw the last one.
    fn offer(&self, progress: &mut model::Progress<'_>) {
        if !self.drawn.swap(false, Ordering::AcqRel) {
            return;
        }
        let view = progress.view();
        self.found().push(Found::Partial(view));
        self.wake.wake();
    }

    /// Hands a request for a slow act to the model, which accepts it or refuses it. For an
    /// accepted request, a thread of its own runs the act once, keeps the result, and wakes
    /// the window. The thread holds the session, so the result reaches no other one.
    fn begin(self: &Arc<Self>, begin: impl FnOnce(&mut model::Model) -> Option<Task>) -> Changes {
        let mut model = self.model();
        let task = begin(&mut model);
        let changes = changes(model.take_changes());
        drop(model);
        if let Some(task) = task {
            #[cfg(test)]
            self.started
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let session = Arc::clone(self);
            std::thread::spawn(move || {
                let found = perform(task, &session);
                session.found().push(found);
                session.wake.wake();
            });
        }
        changes
    }
}

#[uniffi::export]
impl Session {
    /// A session of a window in the process's own environment. The session calls `wake`
    /// from another thread each time a slow act has a result.
    #[uniffi::constructor]
    pub fn new(wake: Box<dyn Wake>) -> Arc<Self> {
        Session::with(Environment::of_process(), wake)
    }

    /// Opens the window with a saved reading: the one of the file that the environment
    /// names, or the last one. The window measures next.
    pub fn open(&self) -> Changes {
        self.event(|model| match std::env::var_os(SHOWN) {
            Some(path) => model.open_named(Path::new(&path)),
            None => model.open_last(&self.environment),
        })
    }

    /// Installs each result that waits, and returns what they changed. The window calls it
    /// on its main thread after a wake, so a row's position always names the row that the
    /// window shows. The session installs a result once, and a call without one changes nothing.
    pub fn deliver(&self) -> Changes {
        let found = std::mem::take(&mut *self.found());
        let mut drew_partial = false;
        let changes = self.event(|model| {
            for found in found {
                match found {
                    Found::Partial(view) => {
                        drew_partial = true;
                        model.show_partial(view);
                    }
                    Found::Reading(reading) => model.show(reading),
                    Found::Plan(proposal) => model.show_plan(proposal),
                    Found::Outcome(report) => model.show_outcome(report),
                    Found::History(read) => model.show_history(read),
                }
            }
        });
        // The window draws these changes on its main thread before it delivers again, so the
        // measurement may build the next reading in progress once the window holds this one.
        // A delivery of another result leaves the measurement waiting.
        if drew_partial {
            self.drawn.store(true, Ordering::Release);
        }
        changes
    }

    pub fn page(&self) -> Page {
        match self.model().screen().page {
            model::Page::Storage => Page::Storage,
            model::Page::Plan => Page::Plan,
            model::Page::History => Page::History,
        }
    }

    pub fn storage(&self) -> Storage {
        let model = self.model();
        let storage = &model.screen().storage;
        Storage {
            loading: storage.loading,
            notice: storage.notice.clone(),
            notices: storage.notices.clone(),
            measured: storage.measured,
            observed: storage.observed.clone(),
            caption: storage.caption.clone(),
            usage: storage.usage.clone(),
            ceiling: storage.ceiling.clone(),
            level: storage.level.clone(),
            level_rank: storage.level_rank,
            pressure_share: storage.pressure_share,
            pressure_facts: storage.pressure_facts.clone(),
            classes: storage.classes.iter().map(class).collect(),
        }
    }

    pub fn outline(&self) -> Outline {
        let model = self.model();
        let outline = &model.screen().outline;
        Outline {
            rows: outline.rows.iter().map(row).collect(),
            checkout_count: outline.checkout_count.clone(),
        }
    }

    pub fn map(&self) -> Drawn {
        let model = self.model();
        let map = &model.screen().map;
        Drawn {
            frames: map.frames.iter().map(frame).collect(),
            tiles: map.tiles.iter().map(tile).collect(),
        }
    }

    pub fn selection(&self) -> Selection {
        let model = self.model();
        let selection = &model.screen().selection;
        Selection {
            has_detail: selection.has_detail,
            kind: selection.kind.clone(),
            name: selection.name.clone(),
            path: selection.path.clone(),
            facts: selection.facts.iter().map(fact).collect(),
            builds: selection.builds.iter().map(build_item).collect(),
            tile: selection.tile,
            frame: selection.frame,
            row: selection.row,
        }
    }

    pub fn stores(&self) -> Vec<StoreItem> {
        self.model().screen().stores.iter().map(store).collect()
    }

    /// The plan's view apart from its lists. The change `plan` marks it.
    pub fn plan(&self) -> PlanView {
        let model = self.model();
        let plan = &model.screen().plan;
        PlanView {
            planning: plan.planning,
            applying: plan.applying,
            error: plan.error.clone(),
            summary: plan.summary.clone(),
            count: plan.count,
            confirming: plan.confirming,
            action: plan.action.clone(),
            action_label: plan.action_label.clone(),
            prompt: plan.prompt.clone(),
            hidden: plan.hidden.clone(),
            held: plan.held,
            selected: plan.selected,
            closing: plan.closing,
            evidence: plan.evidence.clone(),
            has_outcome: plan.has_outcome,
            outcome_summary: plan.outcome_summary.clone(),
        }
    }

    /// The plan's removals and kept groups. The change `plan_rows` marks them.
    pub fn plan_rows(&self) -> PlanRows {
        let model = self.model();
        let plan = &model.screen().plan;
        PlanRows {
            rows: plan.rows.iter().map(removal).collect(),
            kept: plan.kept.iter().map(kept).collect(),
        }
    }

    /// Whether a run removes each of the plan's rows, in the rows' order. The change
    /// `plan_marks` marks them, and a row keeps its text.
    pub fn plan_marks(&self) -> Vec<bool> {
        let model = self.model();
        let rows = model.screen().plan.rows.iter();
        rows.map(|row| row.included).collect()
    }

    /// What a run did with each directory. The change `outcome` marks them.
    pub fn outcome_rows(&self) -> Vec<OutcomeItem> {
        let model = self.model();
        let rows = model.screen().plan.outcome_rows.iter();
        rows.map(outcome).collect()
    }

    /// The history apart from its list of runs. The change `journal` marks it.
    pub fn journal(&self) -> Journal {
        let model = self.model();
        let journal = &model.screen().journal;
        Journal {
            loading: journal.loading,
            error: journal.error.clone(),
            summary: journal.summary.clone(),
            selected: journal.selected,
            run: journal.run.clone(),
            steps: journal.steps.iter().map(step).collect(),
        }
    }

    /// The history's runs. The change `journal_rows` marks them.
    pub fn journal_rows(&self) -> Vec<RunItem> {
        self.model().screen().journal.rows.iter().map(run).collect()
    }

    /// Asks for a measurement. A measurement in progress, and a window that shows a named
    /// reading, accept none.
    pub fn measure(self: Arc<Self>) -> Changes {
        self.begin(|model| model.measure().then_some(Task::Measure))
    }

    pub fn arrange(&self, query: String, order: Order) -> Changes {
        let sort = match order {
            Order::Size => Sort::Size,
            Order::Name => Sort::Name,
            Order::Modified => Sort::Modified,
            Order::BuildState => Sort::BuildState,
        };
        self.event(|model| model.arrange(&query, sort))
    }

    pub fn activate(&self, row: i32) -> Changes {
        self.event(|model| model.activate(row))
    }

    pub fn move_to(&self, row: i32) -> Changes {
        self.event(|model| model.move_to(row))
    }

    pub fn open_row(&self, row: i32, open: bool) -> Changes {
        self.event(|model| model.open(row, open))
    }

    pub fn clear(&self) -> Changes {
        self.event(model::Model::clear)
    }

    pub fn pick(&self, checkout: i32) -> Changes {
        self.event(|model| model.pick(checkout))
    }

    pub fn pick_project(&self, frame: i32) -> Changes {
        self.event(|model| model.pick_project(frame))
    }

    pub fn layout(&self, width: f32, height: f32) -> Changes {
        self.event(|model| model.layout(width, height))
    }

    pub fn group_stores(&self, grouping: StoreGrouping) -> Changes {
        let grouping = match grouping {
            StoreGrouping::Ecosystem => Grouping::Ecosystem,
            StoreGrouping::Tool => Grouping::Tool,
            StoreGrouping::Class => Grouping::Class,
        };
        self.event(|model| model.group_stores(grouping))
    }

    pub fn toggle_store(&self, label: String) -> Changes {
        self.event(|model| model.toggle_store(&label))
    }

    /// Opens the plan's view and asks for a plan, which changes nothing on the disk. With
    /// `tolerate`, the plan proceeds although the system hides processes. A plan or a run in
    /// progress accepts none.
    pub fn plan_reclaim(self: Arc<Self>, tolerate: bool) -> Changes {
        self.begin(|model| model.plan().then_some(Task::Plan { tolerate }))
    }

    pub fn plan_toggle(&self, candidate: i32) -> Changes {
        self.event(|model| model.plan_toggle(candidate))
    }

    pub fn plan_pick(&self, candidate: i32) -> Changes {
        self.event(|model| model.plan_pick(candidate))
    }

    pub fn plan_step(&self, step: i32) -> Changes {
        self.event(|model| {
            model.plan_step(step);
        })
    }

    /// The first press of the button that approves a run. The window then asks once more.
    pub fn plan_ask(&self) -> Changes {
        self.event(model::Model::plan_ask)
    }

    /// Takes the first press back.
    pub fn plan_cancel(&self) -> Changes {
        self.event(model::Model::plan_cancel)
    }

    /// Records a person's approval of the marked part of the plan, after the window asked
    /// once more. The run applies that part through the core, which writes the journal. A
    /// request without the first press, and one during a run, start none.
    pub fn plan_apply(self: Arc<Self>) -> Changes {
        self.begin(|model| model.approve().map(Task::Apply))
    }

    /// Leaves the plan's view. A run made the storage's figures stale, so the session then
    /// measures again, where the model accepts a measurement.
    pub fn plan_close(self: Arc<Self>) -> Changes {
        self.begin(|model| {
            let stale = model.plan_close();
            (stale && model.measure()).then_some(Task::Measure)
        })
    }

    /// Whether the window may close now. A run in progress keeps it open until the run ends.
    pub fn leave(&self) -> Leave {
        let mut model = self.model();
        let may_close = model.leave();
        Leave {
            may_close,
            changes: changes(model.take_changes()),
        }
    }

    /// Opens the history and asks for a reading of the journal. A reading in progress
    /// accepts none.
    pub fn history(self: Arc<Self>) -> Changes {
        self.begin(|model| model.history().then_some(Task::History))
    }

    pub fn history_pick(&self, run: i32) -> Changes {
        self.event(|model| model.history_pick(run))
    }

    pub fn history_step(&self, step: i32) -> Changes {
        self.event(|model| {
            model.history_step(step);
        })
    }

    pub fn history_close(&self) -> Changes {
        self.event(model::Model::history_close)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use suds_core::development::Environment;
    use suds_core::state::Directories;
    use suds_window as model;
    use tempfile::TempDir;

    use super::{Page, Reveal, Session, Wake, changes};

    /// A window that counts each wake.
    struct Signal(Mutex<Sender<()>>);

    impl Wake for Signal {
        fn wake(&self) {
            let sender = self
                .0
                .lock()
                .expect("no wake panics while it holds the sender");
            sender.send(()).expect("the test still listens");
        }
    }

    /// A window that holds the act's thread at each wake until the test has drawn the result.
    struct Stepped {
        woke: Mutex<Sender<()>>,
        drawn: Mutex<Receiver<()>>,
    }

    impl Wake for Stepped {
        fn wake(&self) {
            let woke = self
                .woke
                .lock()
                .expect("no wake panics while it holds the sender");
            woke.send(()).expect("the test still listens");
            let drawn = self.drawn.lock().expect("no wake panics while it waits");
            drawn
                .recv_timeout(Duration::from_secs(60))
                .expect("the test draws each result");
        }
    }

    /// A session in a home of its own, so no act reads this workstation, with its wakes.
    fn session() -> (TempDir, Arc<Session>, Receiver<()>) {
        let home = TempDir::new().unwrap();
        let environment = Environment {
            home: Some(home.path().canonicalize().unwrap()),
            variables: HashMap::new(),
        };
        let (sender, wakes) = channel();
        let session = Session::with(environment, Box::new(Signal(Mutex::new(sender))));
        (home, session, wakes)
    }

    /// Waits for the wake of the one act in progress.
    fn woken(wakes: &Receiver<()>) {
        wakes
            .recv_timeout(Duration::from_secs(60))
            .expect("the act ends and wakes the window");
    }

    /// How many acts `session` has started.
    fn started(session: &Session) -> usize {
        session.started.load(Ordering::SeqCst)
    }

    #[test]
    fn the_changes_carry_each_mark_and_the_row_to_reveal() {
        let marked = changes(model::Changed {
            plan_marks: true,
            reveal: Some(model::Reveal::Plan(4)),
            ..model::Changed::default()
        });
        assert!(marked.plan_marks && !marked.plan_rows);
        assert!(matches!(marked.reveal, Some(Reveal::Plan { row: 4 })));
    }

    #[test]
    fn an_accepted_request_runs_one_act_and_installs_one_result() {
        let (_home, session, wakes) = session();
        let (_other_home, other, other_wakes) = self::session();
        let opened = session.clone().history();
        assert!(opened.page && session.journal().loading);
        // A second request finds the reading in progress and starts no second act.
        assert!(!session.clone().history().page);
        assert_eq!(started(&session), 1);

        woken(&wakes);
        // One result waits for the window's main thread, so the screen still loads.
        assert_eq!(session.found().len(), 1);
        assert!(session.journal().loading);
        let first = session.deliver();
        assert!(first.journal && first.journal_rows);
        assert!(!session.journal().loading);
        assert!(session.journal().error.is_empty());
        assert!(session.journal_rows().is_empty());
        // One act ran, so nothing more waits and a second delivery installs nothing.
        assert!(session.found().is_empty());
        let second = session.deliver();
        assert!(!second.journal && !second.journal_rows);
        // The result reached the session that asked, and no other.
        assert_eq!(started(&other), 0);
        assert!(other_wakes.try_recv().is_err());
        assert!(matches!(other.page(), Page::Storage));
        assert!(!other.deliver().journal);
        // The reading ended, so the session accepts the next request.
        assert!(session.clone().history().journal_rows);
        assert_eq!(started(&session), 2);
        woken(&wakes);
        assert_eq!(session.found().len(), 1);
    }

    #[test]
    fn a_measurement_draws_its_parts_before_its_whole_reading() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let environment = Environment {
            home: Some(home.clone()),
            variables: HashMap::new(),
        };
        let (woke, wakes) = channel();
        let (drew, drawn) = channel();
        let stepped = Stepped {
            woke: Mutex::new(woke),
            drawn: Mutex::new(drawn),
        };
        let session = Session::with(environment, Box::new(stepped));
        // Settings that name one root, which holds one checkout.
        let root = home.join("workspace");
        fs::create_dir_all(root.join("app/.git")).unwrap();
        let settings = Directories::of(&session.environment).unwrap().settings();
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let roots = serde_json::json!({ "roots": [root] }).to_string();
        fs::write(settings, roots).unwrap();

        assert!(session.clone().measure().storage);
        assert!(session.storage().loading);
        // The act's thread waits at each wake until the test has drawn what arrived, so each
        // delivery takes one result, and the test sees each reading in progress.
        let mut rows_in_progress = Vec::new();
        while session.storage().loading {
            woken(&wakes);
            let changes = session.deliver();
            if session.storage().loading {
                assert!(changes.storage && session.storage().measured);
                assert_eq!(session.storage().caption, "Measuring…");
                rows_in_progress.push(session.outline().rows.len());
            }
            drew.send(()).unwrap();
        }
        // The root, the checkout, and the stores each brought a reading in progress, and the
        // checkout showed before the whole reading.
        assert!(rows_in_progress.len() >= 3, "{rows_in_progress:?}");
        assert!(rows_in_progress.contains(&1), "{rows_in_progress:?}");
        assert!(session.storage().measured);
        assert_eq!(session.outline().rows.len(), 1);
        assert_eq!(started(&session), 1);
    }

    #[test]
    fn only_a_delivered_reading_in_progress_lets_the_measurement_build_the_next() {
        let (_home, session, _wakes) = session();
        // The model measures, and the measurement has taken the gate and builds a reading in
        // progress. No thread runs, so the test hands every result over itself.
        assert!(session.model().measure());
        assert!(session.drawn.swap(false, Ordering::AcqRel));
        // A delivery that holds no reading in progress, empty or of another act, keeps it shut.
        session.deliver();
        assert!(!session.drawn.load(Ordering::Acquire));
        session
            .found()
            .push(super::Found::History(Ok(Default::default())));
        session.deliver();
        assert!(!session.drawn.load(Ordering::Acquire));
        // The delivery of the reading in progress opens it.
        let view = model::Workstation {
            observed_at: String::new(),
            pressure: None,
            classes: Vec::new(),
            checkouts: Vec::new(),
            stores: Vec::new(),
            error_count: 0,
            registry_error: None,
        };
        session.found().push(super::Found::Partial(view));
        assert!(session.deliver().storage);
        assert!(session.storage().measured && session.storage().loading);
        assert!(session.drawn.load(Ordering::Acquire));
    }

    #[test]
    fn a_plan_opens_its_view_at_once_and_arrives_on_delivery() {
        let (_home, session, wakes) = session();
        let opened = session.clone().plan_reclaim(false);
        assert!(opened.page && matches!(session.page(), Page::Plan));
        assert!(session.plan().planning);
        assert!(!session.clone().plan_reclaim(false).page);

        woken(&wakes);
        assert!(session.plan().planning);
        assert!(session.deliver().plan);
        assert!(!session.plan().planning);
        assert_eq!(started(&session), 1);
    }

    #[test]
    fn an_approval_without_a_plan_starts_no_run() {
        let (_home, session, _wakes) = session();
        // The first press asks about nothing, so the second approves nothing.
        session.plan_ask();
        assert!(!session.plan().confirming);
        session.clone().plan_apply();
        assert!(!session.plan().applying && !session.plan().has_outcome);
        assert_eq!(started(&session), 0);
    }

    #[test]
    fn a_plan_view_that_closes_before_a_run_starts_no_measurement() {
        let (_home, session, wakes) = session();
        session.clone().plan_reclaim(false);
        woken(&wakes);
        session.deliver();
        // No run began, so the storage's figures still hold.
        let closed = session.clone().plan_close();
        assert!(closed.page && matches!(session.page(), Page::Storage));
        assert!(!session.storage().loading);
        assert_eq!(started(&session), 1);
        assert!(session.leave().may_close);
    }
}
