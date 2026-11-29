//! The macOS window's bridge to the window's model.
//!
//! UniFFI generates the Swift interface of this crate, so the Swift window calls `suds-core`
//! in process, as decision 0005 requires. The Swift window hands each event to a `Session`
//! and draws the parts of the screen that the session marks as changed. Each type here is a
//! record of plain values, because the generated interface carries no Rust type of the model.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use suds_core::development::Environment;
use suds_core::reclaim::plan::ReclaimPlan;
use suds_view::{Grouping, Sort};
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

#[derive(uniffi::Record)]
pub struct PlanView {
    pub planning: bool,
    pub applying: bool,
    pub error: String,
    pub rows: Vec<PlanItem>,
    pub kept: Vec<KeptItem>,
    pub summary: String,
    pub count: i32,
    pub action: String,
    pub hidden: String,
    pub held: bool,
    pub selected: Option<i32>,
    pub closing: bool,
    pub evidence: Vec<String>,
    pub has_outcome: bool,
    pub outcome_rows: Vec<OutcomeItem>,
    pub outcome_summary: String,
}

#[derive(uniffi::Record)]
pub struct Journal {
    pub loading: bool,
    pub error: String,
    pub rows: Vec<RunItem>,
    pub summary: String,
    pub selected: Option<i32>,
    pub run: String,
    pub steps: Vec<StepItem>,
}

/// The parts of the screen that changed since the window last drew them.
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
    pub unconfirm: bool,
    pub journal: bool,
    pub journal_rows: bool,
    pub reveal: Option<Reveal>,
    pub quit: bool,
}

/// What the first half of a slow act changed, and whether the window should run its second
/// half on a thread of its own.
#[derive(uniffi::Record)]
pub struct Begun {
    pub started: bool,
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
        unconfirm: changed.unconfirm,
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

/// One window's model, which the Swift window reaches from its main thread and from the
/// thread of each slow act.
#[derive(uniffi::Object)]
pub struct Session {
    model: Mutex<model::Model>,
    /// The approved part of a plan, between the approval and its run.
    chosen: Mutex<Option<ReclaimPlan>>,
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

    /// Hands the first half of a slow act to the model.
    fn begin(&self, begin: impl FnOnce(&mut model::Model) -> bool) -> Begun {
        let mut model = self.model();
        let started = begin(&mut model);
        Begun {
            started,
            changes: changes(model.take_changes()),
        }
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
            chosen: Mutex::new(None),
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

    pub fn plan(&self) -> PlanView {
        let model = self.model();
        let plan = &model.screen().plan;
        PlanView {
            planning: plan.planning,
            applying: plan.applying,
            error: plan.error.clone(),
            rows: plan.rows.iter().map(removal).collect(),
            kept: plan.kept.iter().map(kept).collect(),
            summary: plan.summary.clone(),
            count: plan.count,
            action: plan.action.clone(),
            hidden: plan.hidden.clone(),
            held: plan.held,
            selected: plan.selected,
            closing: plan.closing,
            evidence: plan.evidence.clone(),
            has_outcome: plan.has_outcome,
            outcome_rows: plan.outcome_rows.iter().map(outcome).collect(),
            outcome_summary: plan.outcome_summary.clone(),
        }
    }

    pub fn journal(&self) -> Journal {
        let model = self.model();
        let journal = &model.screen().journal;
        Journal {
            loading: journal.loading,
            error: journal.error.clone(),
            rows: journal.rows.iter().map(run).collect(),
            summary: journal.summary.clone(),
            selected: journal.selected,
            run: journal.run.clone(),
            steps: journal.steps.iter().map(step).collect(),
        }
    }

    /// Begins a measurement. The window runs `measure` on a thread of its own when it started.
    pub fn begin_measure(&self) -> Begun {
        self.begin(model::Model::measure)
    }

    /// Measures the workstation and draws the reading. The model stays free for other events
    /// while the measurement runs.
    pub fn measure(&self) -> Changes {
        let reading = model::reading(&Environment::of_process());
        self.event(|model| model.show(reading))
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

    /// Opens the plan's view. The window runs `plan` on a thread of its own when it started.
    pub fn begin_plan(&self) -> Begun {
        self.begin(model::Model::plan)
    }

    /// Builds a reclaim plan and draws it. A plan changes nothing on the disk.
    pub fn plan_reclaim(&self, tolerate: bool) -> Changes {
        let proposal = suds_view::propose(&Environment::of_process(), tolerate, model::now());
        self.event(|model| model.show_plan(proposal))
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

    /// Records a person's approval of the marked part of the plan. The window runs `apply`
    /// on a thread of its own when a run started.
    pub fn begin_apply(&self) -> Begun {
        let mut model = self.model();
        let chosen = model.approve();
        let started = chosen.is_some();
        *self
            .chosen
            .lock()
            .expect("no approval panics while it holds the chosen plan") = chosen;
        Begun {
            started,
            changes: changes(model.take_changes()),
        }
    }

    /// Applies the approved part of the plan through the core, which writes the journal,
    /// and shows what the run did. A call without an approval applies nothing.
    pub fn apply(&self) -> Changes {
        let chosen = self
            .chosen
            .lock()
            .expect("no approval panics while it holds the chosen plan")
            .take();
        let Some(chosen) = chosen else {
            return self.event(|_| {});
        };
        let report = suds_view::apply(&Environment::of_process(), &chosen, model::now());
        self.event(|model| model.show_outcome(report))
    }

    /// Leaves the plan's view. The window measures again when the result says started.
    pub fn plan_close(&self) -> Begun {
        self.begin(model::Model::plan_close)
    }

    /// Whether the window may close now. A run in progress keeps it open until the run ends.
    pub fn leave(&self) -> Begun {
        self.begin(model::Model::leave)
    }

    /// Opens the history. The window runs `read_history` on a thread of its own when it started.
    pub fn begin_history(&self) -> Begun {
        self.begin(model::Model::history)
    }

    /// Reads the journal and draws its runs.
    pub fn read_history(&self) -> Changes {
        let read = suds_view::history(&Environment::of_process());
        self.event(|model| model.show_history(read))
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
    fn a_second_request_starts_no_plan_while_the_first_is_in_progress() {
        let session = Session::new();
        let first = session.begin_plan();
        assert!(first.started && first.changes.page);
        assert!(matches!(session.page(), Page::Plan));
        assert!(session.plan().planning);
        assert!(!session.begin_plan().started);
    }

    #[test]
    fn a_run_without_an_approval_applies_nothing() {
        let session = Session::new();
        assert!(!session.begin_apply().started);
        let changes = session.apply();
        assert!(!changes.plan && !changes.outcome);
        assert!(!session.plan().has_outcome);
    }
}
