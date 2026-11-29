//! The macOS window's bridge to the window's model.
//!
//! UniFFI generates the Swift interface of this crate, so the Swift window calls `suds-core`
//! in process, as decision 0005 requires. The Swift window hands each event to a `Session`
//! on its main thread and draws the parts of the screen that the session marks as changed.
//! A slow act runs as `Work` on a thread of the window's own, and its result returns to the
//! session on the main thread. Each type here is a record of plain values, because the
//! generated interface carries no Rust type of the model.

use std::path::Path;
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

/// What a request for a slow act changed, and the work of an accepted request. The window
/// calls `run` on the work from a thread of its own, and then calls `finish` on the work
/// from its main thread.
#[derive(uniffi::Record)]
pub struct Begun {
    pub changes: Changes,
    pub work: Option<Arc<Work>>,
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

impl Task {
    fn act(&self) -> model::Act {
        match self {
            Task::Measure => model::Act::Measure,
            Task::Plan { .. } => model::Act::Plan,
            Task::Apply(_) => model::Act::Run,
            Task::History => model::Act::History,
        }
    }
}

/// What a slow act found.
enum Found {
    Reading(model::Reading),
    Plan(Result<Proposal, String>),
    Outcome(Result<ReclaimReport, String>),
    History(Result<History, String>),
}

/// The work of one accepted request. It holds the session that accepted it and what that
/// session approved, so its result reaches no other session and no later request replaces
/// it. It runs once and its result is installed once.
#[derive(uniffi::Object)]
pub struct Work {
    session: Arc<Session>,
    task: Mutex<Option<Task>>,
    found: Mutex<Option<Found>>,
}

impl Work {
    fn task(&self) -> MutexGuard<'_, Option<Task>> {
        self.task
            .lock()
            .expect("no act panics while it holds its task")
    }

    fn found(&self) -> MutexGuard<'_, Option<Found>> {
        self.found
            .lock()
            .expect("no act panics while it holds its result")
    }

    /// Runs the act in `environment`. A second call runs nothing.
    fn run_in(&self, environment: &Environment) {
        let Some(task) = self.task().take() else {
            return;
        };
        let found = match task {
            Task::Measure => Found::Reading(model::reading(environment)),
            Task::Plan { tolerate } => {
                Found::Plan(suds_view::propose(environment, tolerate, model::now()))
            }
            Task::Apply(chosen) => {
                Found::Outcome(suds_view::apply(environment, &chosen, model::now()))
            }
            Task::History => Found::History(suds_view::history(environment)),
        };
        *self.found() = Some(found);
    }
}

#[uniffi::export]
impl Work {
    /// Runs the act through the core. It touches no model, so the window calls it from a
    /// thread of its own. A second call runs nothing.
    pub fn run(&self) {
        self.run_in(&Environment::of_process());
    }

    /// Installs what the act found in the session that accepted the request, and returns
    /// what it changed. The window calls it on its main thread, so a row's position always
    /// names the row that the window shows. Work that has not run, and a second call,
    /// install nothing.
    pub fn finish(&self) -> Changes {
        let found = self.found().take();
        self.session.event(|model| match found {
            Some(Found::Reading(reading)) => model.show(reading),
            Some(Found::Plan(proposal)) => model.show_plan(proposal),
            Some(Found::Outcome(report)) => model.show_outcome(report),
            Some(Found::History(read)) => model.show_history(read),
            None => {}
        })
    }
}

impl Drop for Work {
    /// A window may drop work that it never ran. The session's guard would then refuse
    /// each later request of that kind, so the model releases it.
    fn drop(&mut self) {
        let unrun = self.task().take();
        if let Some(task) = unrun {
            let mut model = self.session.model();
            model.abandon(task.act());
        }
    }
}

/// One window's model. The Swift window calls it from its main thread alone.
#[derive(uniffi::Object)]
pub struct Session {
    model: Mutex<model::Model>,
}

impl Session {
    fn model(&self) -> MutexGuard<'_, model::Model> {
        self.model
            .lock()
            .expect("no event panics while it holds the model")
    }

    /// Hands one event to the model and returns what it changed.
    fn event(&self, event: impl FnOnce(&mut model::Model)) -> Changes {
        let mut model = self.model();
        event(&mut model);
        changes(model.take_changes())
    }

    /// Hands a request for a slow act to the model, which accepts it or refuses it. The
    /// work of an accepted request holds this session.
    fn begin(self: &Arc<Self>, begin: impl FnOnce(&mut model::Model) -> Option<Task>) -> Begun {
        let mut model = self.model();
        let task = begin(&mut model);
        let changes = changes(model.take_changes());
        drop(model);
        let work = task.map(|task| {
            Arc::new(Work {
                session: Arc::clone(self),
                task: Mutex::new(Some(task)),
                found: Mutex::new(None),
            })
        });
        Begun { changes, work }
    }
}

#[uniffi::export]
impl Session {
    /// A session of a window that writes the process's home directory as a tilde.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        let home = Environment::of_process().home;
        let home = home.map(|home| home.to_string_lossy().into_owned());
        Arc::new(Session {
            model: Mutex::new(model::Model::new(home)),
        })
    }

    /// Opens the window with a saved reading: the one of the file that the environment
    /// names, or the last one. The window measures next.
    pub fn open(&self) -> Changes {
        self.event(|model| match std::env::var_os(SHOWN) {
            Some(path) => model.open_named(Path::new(&path)),
            None => model.open_last(&Environment::of_process()),
        })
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
    pub fn measure(self: Arc<Self>) -> Begun {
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
    pub fn plan_reclaim(self: Arc<Self>, tolerate: bool) -> Begun {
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
    /// once more. The work holds that part, and its run applies it through the core, which
    /// writes the journal. A request without the first press, and one during a run, start none.
    pub fn plan_apply(self: Arc<Self>) -> Begun {
        self.begin(|model| model.approve().map(Task::Apply))
    }

    /// Leaves the plan's view. A run made the storage's figures stale, so the result then
    /// holds the work of a new measurement, where the model accepts one.
    pub fn plan_close(self: Arc<Self>) -> Begun {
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
    pub fn history(self: Arc<Self>) -> Begun {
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

    use suds_core::development::Environment;
    use suds_window as model;

    use super::{Page, Reveal, Session, changes};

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
    fn a_second_request_gets_no_work_while_the_first_is_in_progress() {
        let session = Session::new();
        let first = session.clone().plan_reclaim(false);
        assert!(first.work.is_some() && first.changes.page);
        assert!(matches!(session.page(), Page::Plan));
        assert!(session.plan().planning);
        assert!(session.clone().plan_reclaim(false).work.is_none());
    }

    #[test]
    fn work_that_has_not_run_installs_nothing() {
        let session = Session::new();
        let begun = session.clone().plan_reclaim(false);
        let work = begun.work.expect("the work of an accepted request");
        // The plan's view is still open and still planning, because no result arrived.
        let changes = work.finish();
        assert!(!changes.plan && !changes.plan_rows);
        assert!(session.plan().planning);
    }

    #[test]
    fn work_runs_once_and_its_result_reaches_its_session_once() {
        // A home that holds no journal, so the act reads nothing of this workstation.
        let home = tempfile::TempDir::new().unwrap();
        let environment = Environment {
            home: Some(home.path().canonicalize().unwrap()),
            variables: HashMap::new(),
        };
        let session = Session::new();
        let other = Session::new();
        let work = session
            .clone()
            .history()
            .work
            .expect("the accepted request");
        assert!(session.journal().loading);

        work.run_in(&environment);
        work.run_in(&environment);
        let first = work.finish();
        assert!(first.journal && first.journal_rows);
        assert!(!session.journal().loading);
        assert!(session.journal().error.is_empty());
        assert!(session.journal_rows().is_empty());
        // The result is spent, and it never reached the session that did not ask.
        let second = work.finish();
        assert!(!second.journal && !second.journal_rows);
        assert!(matches!(other.page(), Page::Storage));
        assert!(!other.journal().loading);
        // The reading ended, so the session accepts the next request.
        assert!(session.clone().history().work.is_some());
    }

    #[test]
    fn work_that_a_window_drops_before_it_runs_releases_the_request() {
        let session = Session::new();
        let begun = session.clone().plan_reclaim(false);
        assert!(begun.work.is_some());
        assert!(session.clone().plan_reclaim(false).work.is_none());
        drop(begun);
        assert!(!session.plan().planning);
        assert!(session.clone().plan_reclaim(false).work.is_some());
    }

    #[test]
    fn an_approval_without_a_plan_gets_no_work() {
        let session = Session::new();
        // The first press asks about nothing, so the second approves nothing.
        session.plan_ask();
        assert!(!session.plan().confirming);
        assert!(session.clone().plan_apply().work.is_none());
        assert!(!session.plan().applying && !session.plan().has_outcome);
    }

    #[test]
    fn a_plan_view_that_closes_before_a_run_asks_for_no_measurement() {
        let session = Session::new();
        let planning = session.clone().plan_reclaim(false);
        assert!(planning.work.is_some());
        // No run began, so the storage's figures still hold.
        let closed = session.clone().plan_close();
        assert!(closed.work.is_none() && closed.changes.page);
        assert!(matches!(session.page(), Page::Storage));
        assert!(session.leave().may_close);
    }
}
