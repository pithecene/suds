//! What the window holds from one event to the next, and what it shows.
//!
//! A window hands each event to the model, and then draws the parts of the screen that the
//! model marks as changed. The model starts no thread: a window runs each measurement, plan,
//! and run on a thread of its own and hands the result back.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use suds_core::development::Environment;
use suds_core::reclaim::execute::ReclaimReport;
use suds_core::reclaim::plan::ReclaimPlan;
use suds_view::{
    Checkout, Grouping, History, Observation, Progress, Project, Proposal, Sort, Upkeep,
    Workstation, last_reading, map, observe_reporting, projects, reading_at, save_reading,
    store_groups, upkeep,
};

use crate::items::{
    BuildItem, ClassItem, FactItem, FrameItem, KeptItem, OutcomeItem, PlanItem, RowItem, RunItem,
    StepItem, StoreItem, TileItem,
};
use crate::{history, plan, present};

/// The time in seconds since the Unix epoch.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// The view that fills the window beneath the storage's cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Storage,
    Plan,
    History,
}

/// The storage's cards: the reading's standing, the pressure, and the classes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Storage {
    /// Whether a measurement runs.
    pub loading: bool,
    /// The reason that the last reading showed nothing.
    pub notice: String,
    /// What a whole reading still leaves for a person to know, one item for each line.
    pub notices: Vec<String>,
    pub measured: bool,
    pub observed: String,
    /// The line beside the storage's heading: when the window measured, and whether it
    /// measures now.
    pub caption: String,
    pub usage: String,
    pub ceiling: String,
    pub level: String,
    pub level_rank: i32,
    pub pressure_share: f32,
    pub pressure_facts: String,
    pub classes: Vec<ClassItem>,
}

/// The outline's rows and the count beside its heading.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outline {
    pub rows: Vec<RowItem>,
    pub checkout_count: String,
}

/// The storage map at the size that the window gave it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Drawn {
    pub frames: Vec<FrameItem>,
    pub tiles: Vec<TileItem>,
}

/// The selection: its marks in the outline and on the map, and the detail pane's text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Selection {
    pub has_detail: bool,
    pub kind: String,
    pub name: String,
    pub path: String,
    pub facts: Vec<FactItem>,
    pub builds: Vec<BuildItem>,
    /// The identifier of the selected checkout's tile.
    pub tile: Option<i32>,
    /// The identifier of the selected project's frame.
    pub frame: Option<i32>,
    /// The outline's selected row.
    pub row: Option<i32>,
}

/// The reclaim plan's view, and the run that follows an approval.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlanView {
    pub planning: bool,
    pub applying: bool,
    pub error: String,
    pub rows: Vec<PlanItem>,
    pub kept: Vec<KeptItem>,
    pub summary: String,
    pub count: i32,
    /// Whether the window asks once more before a run. An approval runs only then.
    pub confirming: bool,
    /// The words on the button that approves the run.
    pub action: String,
    /// What a screen reader says of that button: its words, and what the press does.
    pub action_label: String,
    /// The line beside that button, which states what an approval does.
    pub prompt: String,
    /// What the plan says of a partial inspection and of hidden processes.
    pub hidden: String,
    /// Whether those processes keep each directory.
    pub held: bool,
    pub selected: Option<i32>,
    /// Whether a person asked the window to close during a run.
    pub closing: bool,
    pub evidence: Vec<String>,
    pub has_outcome: bool,
    pub outcome_rows: Vec<OutcomeItem>,
    pub outcome_summary: String,
}

/// The history: the journal's runs, and the steps of the selected run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Journal {
    pub loading: bool,
    pub error: String,
    pub rows: Vec<RunItem>,
    pub summary: String,
    pub selected: Option<i32>,
    pub run: String,
    pub steps: Vec<StepItem>,
}

/// Everything that the window shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    pub page: Page,
    pub storage: Storage,
    pub outline: Outline,
    pub map: Drawn,
    pub selection: Selection,
    pub stores: Vec<StoreItem>,
    pub plan: PlanView,
    pub journal: Journal,
}

/// A list that should scroll until it shows its selected row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reveal {
    /// The outline, at the selection's row.
    Outline,
    /// The plan's removals, at this row.
    Plan(usize),
    /// The history's runs, at this row.
    History(usize),
}

/// The parts of the screen that changed since a window last drew them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Changed {
    pub page: bool,
    pub storage: bool,
    pub outline: bool,
    pub map: bool,
    pub selection: bool,
    pub stores: bool,
    /// The plan's view apart from its lists of removals, of kept groups, and of results.
    pub plan: bool,
    /// The plan's removals and kept groups are new lists.
    pub plan_rows: bool,
    /// The plan's removals are the same rows with new marks, so a list keeps its place.
    pub plan_marks: bool,
    /// The run's results are a new list.
    pub outcome: bool,
    /// The history apart from its list of runs.
    pub journal: bool,
    /// The history's runs are a new list.
    pub journal_rows: bool,
    pub reveal: Option<Reveal>,
    /// A person asked the window to close during a run, and the run has ended.
    pub quit: bool,
}

/// One measurement of the workstation, as a thread hands it to the window.
pub struct Reading {
    reading: Result<Observation, String>,
    upkeep: Upkeep,
    /// The reason that Suds could not save the reading.
    unsaved: Option<String>,
}

/// Measures the workstation and reads the standing of the scheduled maintenance. A window
/// calls this on a thread of its own.
pub fn reading(environment: &Environment) -> Reading {
    reading_reporting(environment, &mut |_| {})
}

/// Like [`reading`], and hands `report` the measurement in progress each time the scan
/// finishes a part. A window builds a view of it with `Progress::view` when it can draw one,
/// and hands that view to [`Model::show_partial`] on its own thread.
pub fn reading_reporting(
    environment: &Environment,
    report: &mut dyn FnMut(&mut Progress<'_>),
) -> Reading {
    let reading = observe_reporting(environment, now(), report);
    let upkeep = upkeep(environment, now());
    // The next window opens with this reading's figures, so the thread saves a whole one.
    let unsaved = match &reading {
        Ok(Observation::Measured(view)) => save_reading(environment, view).err(),
        _ => None,
    };
    Reading {
        reading,
        upkeep,
        unsaved,
    }
}

/// One row of the outline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    /// A project, by its position among the projects.
    Project(usize),
    /// A checkout, by its position among the reading's checkouts.
    Checkout(usize),
}

/// What the window has selected: a project by its key, or a checkout by its path. A position
/// names another entry after a new reading.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Project(String),
    Checkout(String),
}

/// The selection after a choice of `row`. A second choice of the selected row lets it go.
fn chosen(now: Option<usize>, row: i32) -> Option<usize> {
    let row = usize::try_from(row).ok();
    row.filter(|row| now != Some(*row))
}

/// The row that a key's move by `step` selects among `count` rows. The first move selects
/// the first row.
fn stepped(now: Option<usize>, step: i32, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match now {
        Some(row) => row.saturating_add_signed(step as isize).min(last),
        None => 0,
    })
}

/// What the window holds from one event to the next.
#[derive(Default)]
pub struct Model {
    screen: Screen,
    changed: Changed,
    view: Option<Workstation>,
    /// The filter's text and the order of the projects, as the window last stated them.
    query: String,
    sort: Sort,
    /// The projects that the filter keeps, in the order of the sort.
    projects: Vec<Project>,
    rows: Vec<Row>,
    /// The keys of the projects whose checkouts the outline shows.
    open: BTreeSet<String>,
    /// Whether the query holds text. The outline then shows each kept checkout.
    filtered: bool,
    pick: Option<Pick>,
    /// The size of the storage map.
    map: (f32, f32),
    /// The home directory, which the window writes as a tilde.
    home: Option<String>,
    /// Whether a measurement runs. A second request waits for none and starts none.
    measuring: bool,
    /// The time of the last whole reading that the window drew, a measured one or a saved one.
    observed_at: Option<String>,
    /// The reclaim plan that the window shows.
    proposal: Option<Proposal>,
    /// The removals that a person left out of the run, by their candidates.
    excluded: BTreeSet<usize>,
    /// The removal whose evidence the window shows.
    evidence: Option<usize>,
    /// Whether a plan or a run is in progress. A second request starts none.
    working: bool,
    /// Whether a run is removing directories. The window stays until it ends.
    applying: bool,
    /// Whether a run began since the plan's view opened. A run that fails may still have
    /// changed the disk.
    ran: bool,
    /// Whether a person asked the window to close during a run.
    leaving: bool,
    /// The journal's runs that the window shows.
    history: Option<History>,
    /// The run whose steps the window shows, by its position in the history.
    run: Option<usize>,
    /// Whether a reading of the journal is in progress. A second request starts none.
    reading: bool,
    /// What the stores of one group share.
    grouping: Grouping,
    /// The labels of the groups whose stores the pane shows.
    shown: BTreeSet<String>,
    /// The reason that Suds could not read the saved reading at the window's opening.
    unread: Option<String>,
    /// Whether the window shows the reading of a file that a person named. It then measures
    /// nothing.
    fixed: bool,
}

impl Model {
    /// A model of a window that writes the home directory at `home` as a tilde.
    pub fn new(home: Option<String>) -> Self {
        Model {
            home,
            ..Model::default()
        }
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The parts of the screen that changed since the last call. A window draws them.
    pub fn take_changes(&mut self) -> Changed {
        std::mem::take(&mut self.changed)
    }

    /// Marks a measurement as running, unless one runs already.
    fn begin(&mut self) -> bool {
        !std::mem::replace(&mut self.measuring, true)
    }

    /// Marks a plan or a run as in progress, unless one is already.
    fn work(&mut self) -> bool {
        !std::mem::replace(&mut self.working, true)
    }

    fn checkouts(&self) -> &[Checkout] {
        self.view.as_ref().map_or(&[], |view| &view.checkouts)
    }

    /// Groups the checkouts that `query` keeps, in the order of `sort`, and lays the outline out.
    fn group(&mut self, query: &str, sort: Sort) {
        self.projects = projects(self.checkouts(), query, sort);
        self.filtered = !query.trim().is_empty();
        self.lay();
    }

    /// Whether the outline shows the checkouts of the project at `path`.
    fn shows(&self, path: &str) -> bool {
        self.filtered || self.open.contains(path)
    }

    /// Lays the outline out: each project, and beneath an open one, its checkouts.
    fn lay(&mut self) {
        let mut rows = Vec::new();
        for (position, project) in self.projects.iter().enumerate() {
            rows.push(Row::Project(position));
            if self.shows(&project.key) {
                rows.extend(project.members.iter().map(|member| Row::Checkout(*member)));
            }
        }
        self.rows = rows;
    }

    /// What the outline's row at `row` selects.
    fn pick_at(&self, row: i32) -> Option<Pick> {
        Some(match *self.rows.get(usize::try_from(row).ok()?)? {
            Row::Project(position) => Pick::Project(self.projects.get(position)?.key.clone()),
            Row::Checkout(position) => Pick::Checkout(self.checkouts().get(position)?.path.clone()),
        })
    }

    /// The row of the outline that shows `pick`. A checkout of a closed project has none.
    fn row_of(&self, pick: &Pick) -> Option<i32> {
        let row = self.rows.iter().position(|row| match (row, pick) {
            (Row::Project(position), Pick::Project(path)) => self.projects[*position].key == *path,
            (Row::Checkout(position), Pick::Checkout(path)) => {
                self.checkouts()[*position].path == *path
            }
            _ => false,
        })?;
        i32::try_from(row).ok()
    }

    /// The position among the projects of the one that holds the checkout at `checkout`.
    fn project_of(&self, checkout: usize) -> Option<usize> {
        self.projects
            .iter()
            .position(|project| project.members.contains(&checkout))
    }

    /// Selects `pick`, or lets the selection go when the selection is `pick` already.
    fn toggle(&mut self, pick: Pick) {
        self.pick = if self.pick.as_ref() == Some(&pick) {
            None
        } else {
            Some(pick)
        };
    }

    /// Opens or closes the project at `path`.
    fn set_open(&mut self, path: &str, open: bool) {
        if open {
            self.open.insert(path.to_owned());
        } else {
            self.open.remove(path);
        }
        self.lay();
    }

    /// The marks and the detail pane's text of `pick`, or nothing for a selection that the
    /// reading or the filter no longer holds.
    fn selection_of(&self, pick: &Pick) -> Option<Selection> {
        let home = self.home.as_deref();
        match pick {
            Pick::Project(path) => {
                let position = self.projects.iter().position(|p| p.key == *path)?;
                let project = &self.projects[position];
                Some(Selection {
                    has_detail: true,
                    kind: "PROJECT".to_owned(),
                    name: project.name.clone(),
                    path: present::short(&project.key, home),
                    facts: present::project_facts(project),
                    builds: Vec::new(),
                    tile: None,
                    frame: Some(i32::try_from(position).ok()?),
                    row: None,
                })
            }
            Pick::Checkout(path) => {
                let position = self.checkouts().iter().position(|c| c.path == *path)?;
                let frame = self.project_of(position)?;
                let checkout = &self.checkouts()[position];
                Some(Selection {
                    has_detail: true,
                    kind: "CHECKOUT".to_owned(),
                    name: checkout.name.clone(),
                    path: present::short(&checkout.path, home),
                    facts: present::facts(checkout, home),
                    builds: present::builds(checkout),
                    tile: Some(i32::try_from(position).ok()?),
                    frame: Some(i32::try_from(frame).ok()?),
                    row: None,
                })
            }
        }
    }

    /// Marks the selection in the outline and on the map, and fills the detail pane with it.
    /// A selection that the reading or the filter no longer holds lets go, unless `keep_missing`.
    fn show_pick(&mut self, keep_missing: bool) {
        let found = self.pick.as_ref().and_then(|pick| self.selection_of(pick));
        if found.is_none() && !keep_missing {
            self.pick = None;
        }
        let mut selection = found.unwrap_or_default();
        selection.row = self.pick.as_ref().and_then(|pick| self.row_of(pick));
        self.screen.selection = selection;
        self.changed.selection = true;
    }

    /// Fills the outline with the model's rows.
    fn show_rows(&mut self) {
        let home = self.home.as_deref();
        let largest = self.projects.iter().map(Project::total_bytes).max();
        let rows = self.rows.iter().map(|row| match *row {
            Row::Project(position) => {
                let project = &self.projects[position];
                present::project_row(project, self.shows(&project.key), home)
            }
            Row::Checkout(position) => {
                present::checkout_row(&self.checkouts()[position], largest.unwrap_or(0), home)
            }
        });
        let rows: Vec<RowItem> = rows.collect();
        self.screen.outline.rows = rows;
        self.changed.outline = true;
    }

    /// Draws the storage map of the model's projects at the map's size.
    fn show_map(&mut self) {
        let (width, height) = self.map;
        let drawn = map(&self.projects, self.checkouts(), width, height);
        let frames = drawn.frames.iter();
        let frames = frames.map(|frame| present::frame(frame, &self.projects[frame.project]));
        let tiles = drawn.tiles.iter().map(|tile| {
            let checkout = &self.checkouts()[tile.checkout];
            present::tile(tile, checkout, &self.projects[tile.project])
        });
        let drawn = Drawn {
            frames: frames.collect(),
            tiles: tiles.collect(),
        };
        self.screen.map = drawn;
        self.changed.map = true;
    }

    /// Groups the checkouts that the query keeps, in the order of the sort, and draws the
    /// outline, the map, and the selection. With `keep_missing`, a selection that the reading
    /// lacks stays, because the parts of a measurement may not have reached it yet.
    fn show_projects(&mut self, keep_missing: bool) {
        let (query, sort) = (self.query.clone(), self.sort);
        self.group(&query, sort);
        let kept: usize = self.projects.iter().map(|p| p.members.len()).sum();
        self.screen.outline.checkout_count =
            present::counts(self.projects.len(), kept, self.checkouts().len());
        self.show_rows();
        self.show_map();
        self.show_pick(keep_missing);
    }

    /// Draws the stores in their groups, with the stores of each open group.
    fn show_stores(&mut self) {
        let Some(view) = &self.view else {
            return;
        };
        let groups = store_groups(&view.stores, self.grouping);
        self.screen.stores = present::store_rows(&groups, &self.shown);
        self.changed.stores = true;
    }

    /// Draws the figures of one reading: a measurement's, the saved one's at the window's
    /// opening, or one `in_progress` that holds the parts of a measurement so far.
    fn draw(&mut self, view: Workstation, in_progress: bool) {
        // A reading in progress keeps the time of the whole reading that it has yet to replace.
        if !in_progress {
            self.observed_at = Some(view.observed_at.clone());
        }
        let storage = &mut self.screen.storage;
        if let Some(card) = &view.pressure {
            let (level, rank) = present::level(card.level);
            storage.usage = suds_view::bytes(card.usage_bytes);
            storage.ceiling = format!("{} ceiling", suds_view::bytes(card.ceiling_bytes));
            storage.level = level.to_owned();
            storage.level_rank = rank;
            storage.pressure_share = card.share;
            storage.pressure_facts = present::pressure_facts(card, in_progress);
        }
        let classes = view.classes.iter().enumerate();
        storage.classes = classes
            .map(|(position, class)| present::class(position, class))
            .collect();
        storage.measured = true;
        self.changed.storage = true;
        self.show_caption();
        // The selection names its entry by path, so it follows the entry into the new reading.
        self.view = Some(view);
        self.show_stores();
        self.show_projects(in_progress);
    }

    /// Draws a saved reading with its notices: the last one, or the one of a named file. The
    /// reading left entries unread when Suds saved it, so its notices open with it.
    fn open_saved(&mut self, view: Workstation) {
        self.screen.storage.notices = present::saved_notices(&view);
        self.draw(view, false);
    }

    /// States when the window measured and whether it measures now. The model reads the clock
    /// as it states the time, so a reading of the day before states its day, also while the
    /// window measures again after midnight.
    fn show_caption(&mut self) {
        self.show_caption_at(now());
    }

    /// Like [`Self::show_caption`], at the time `now` in seconds since the Unix epoch.
    fn show_caption_at(&mut self, now: i64) {
        let storage = &mut self.screen.storage;
        let observed = self
            .observed_at
            .as_deref()
            .map(|at| present::measured(at, now));
        storage.observed = observed.unwrap_or_default();
        let whole = self.observed_at.is_some();
        storage.caption = present::caption(&storage.observed, storage.loading, whole);
        self.changed.storage = true;
    }

    /// Opens the window with the reading of the file at `path` in place of each measurement,
    /// so a picture of the window shows no real workstation.
    pub fn open_named(&mut self, path: &Path) {
        self.fixed = true;
        match reading_at(path) {
            Ok(view) => self.open_saved(view),
            Err(reason) => {
                self.screen.storage.notice = reason;
                self.changed.storage = true;
            }
        }
    }

    /// Opens the window with the reading that Suds saved last, because a measurement takes
    /// time. A window measures next.
    pub fn open_last(&mut self, environment: &Environment) {
        match last_reading(environment) {
            Ok(Some(view)) => self.open_saved(view),
            Ok(None) => {}
            // The notices show beside the figures, so the measurement that follows states this one.
            Err(reason) => self.unread = Some(reason),
        }
    }

    /// Begins a measurement, and returns whether a window should run one. A measurement in
    /// progress, and a window that shows a named reading, start none.
    pub fn measure(&mut self) -> bool {
        // The button, the menu, and the key all arrive here, so one guard covers each of them.
        if self.fixed || !self.begin() {
            return false;
        }
        self.screen.storage.loading = true;
        self.show_caption();
        true
    }

    /// Draws the parts that a measurement in progress has finished. The storage still states
    /// that it measures, and its notices wait for the whole reading. A view that arrives after
    /// its measurement ended changes nothing.
    pub fn show_partial(&mut self, mut view: Workstation) {
        if !self.measuring {
            return;
        }
        // The usage so far is a lower bound, so the level stays at least the one that the window
        // shows. The parts state a level once the whole reading arrives.
        let shown = self.view.as_ref().and_then(|view| view.pressure.as_ref());
        if let (Some(card), Some(shown)) = (view.pressure.as_mut(), shown.map(|card| card.level)) {
            card.level = card.level.max(shown);
        }
        // The parts replace the reason that the last reading showed nothing.
        self.screen.storage.notice = String::new();
        self.draw(view, true);
    }

    /// Draws one reading, with the standing of the scheduled maintenance beside it.
    pub fn show(&mut self, reading: Reading) {
        self.measuring = false;
        self.screen.storage.loading = false;
        self.show_caption();
        let view = match reading.reading {
            Err(reason) => {
                self.screen.storage.notice =
                    format!("Suds could not measure the workstation: {reason}");
                return;
            }
            Ok(Observation::Unconfigured(settings)) => {
                self.screen.storage.measured = false;
                self.screen.storage.notice = format!(
                    "The settings name no root, so Suds has no development storage to measure. Name each workspace directory under \"roots\" in {settings}, then measure again."
                );
                return;
            }
            Ok(Observation::Measured(view)) => *view,
        };
        let unread = present::notice(view.error_count, view.registry_error.as_deref());
        let unread_saved = present::unread_saved(self.unread.as_deref());
        let upkeep = [
            present::upkeep(&reading.upkeep),
            present::unsaved(reading.unsaved.as_deref()),
            unread_saved,
        ]
        .join("\n");
        // A whole reading's notices stand behind a chip, and the notice above the storage tells
        // only of a reading that failed.
        self.screen.storage.notices = present::notices(&unread, &upkeep);
        self.screen.storage.notice = String::new();
        self.draw(view, false);
    }

    /// States the filter's text and the order of the projects, and draws the outline, the
    /// map, and the selection.
    pub fn arrange(&mut self, query: &str, sort: Sort) {
        // A new order hides nothing, so during a measurement it keeps a selection that the parts
        // have not reached yet. A new filter lets a hidden selection go. Two queries filter alike
        // when they differ in surrounding spaces or the case of ASCII letters, as
        // `suds_view::arrange` matches them.
        let same_filter = query.trim().eq_ignore_ascii_case(self.query.trim());
        let keep_missing = self.measuring && same_filter;
        self.query = query.to_owned();
        self.sort = sort;
        self.show_projects(keep_missing);
    }

    /// A click on the outline's row at `row`: it selects the row, opens or closes a project,
    /// and lets a selected checkout go.
    pub fn activate(&mut self, row: i32) {
        let Some(pick) = self.pick_at(row) else {
            return;
        };
        match &pick {
            // A click on a project opens or closes it and selects it.
            Pick::Project(path) => {
                let open = !self.open.contains(path);
                self.set_open(path, open);
                self.pick = Some(pick);
                self.show_rows();
            }
            Pick::Checkout(_) => self.toggle(pick),
        }
        self.show_pick(false);
    }

    /// A key's move to the outline's row at `row`, which selects it and changes nothing else.
    pub fn move_to(&mut self, row: i32) {
        self.pick = self.pick_at(row);
        self.show_pick(false);
        self.changed.reveal = Some(Reveal::Outline);
    }

    /// The right or the left key on the outline's row at `row`.
    pub fn open(&mut self, row: i32, open: bool) {
        match self.pick_at(row) {
            Some(Pick::Project(path)) => self.set_open(&path, open),
            // The left key on a checkout moves to its project.
            Some(Pick::Checkout(path)) if !open => {
                let position = self.checkouts().iter().position(|c| c.path == path);
                let project = position.and_then(|position| self.project_of(position));
                if let Some(project) = project {
                    self.pick = Some(Pick::Project(self.projects[project].key.clone()));
                }
            }
            _ => return,
        }
        self.show_rows();
        self.show_pick(false);
        self.changed.reveal = Some(Reveal::Outline);
    }

    /// Lets the selection go.
    pub fn clear(&mut self) {
        self.pick = None;
        self.show_pick(false);
    }

    /// A click on the map's tile of the checkout at `checkout`.
    pub fn pick(&mut self, checkout: i32) {
        let position = usize::try_from(checkout).ok();
        let found = position.and_then(|position| {
            let path = self.checkouts().get(position)?.path.clone();
            Some((path, self.project_of(position)?))
        });
        let Some((path, project)) = found else {
            return;
        };
        self.toggle(Pick::Checkout(path));
        // The outline opens the project, so the selected checkout has a row.
        let project = self.projects[project].key.clone();
        self.set_open(&project, true);
        self.show_rows();
        self.show_pick(false);
        self.changed.reveal = Some(Reveal::Outline);
    }

    /// A click on the map's frame of the project at `frame`.
    pub fn pick_project(&mut self, frame: i32) {
        let position = usize::try_from(frame).ok();
        if let Some(project) = position.and_then(|position| self.projects.get(position)) {
            let key = project.key.clone();
            self.toggle(Pick::Project(key));
            self.show_pick(false);
            self.changed.reveal = Some(Reveal::Outline);
        }
    }

    /// States the size of the storage map and draws the map at that size.
    pub fn layout(&mut self, width: f32, height: f32) {
        self.map = (width, height);
        self.show_map();
    }

    /// States what the stores of one group share, and draws the groups shut.
    pub fn group_stores(&mut self, grouping: Grouping) {
        self.grouping = grouping;
        // A label of one grouping names no group of the other.
        self.shown.clear();
        self.show_stores();
    }

    /// Opens or shuts the group of stores with `label`.
    pub fn toggle_store(&mut self, label: &str) {
        if !self.shown.remove(label) {
            self.shown.insert(label.to_owned());
        }
        self.show_stores();
    }

    /// Draws the plan's sums and the evidence of the selected removal.
    fn show_choice(&mut self) {
        let Some(proposal) = &self.proposal else {
            return;
        };
        let removing = proposal.removing(&self.excluded);
        let picked = self.evidence;
        let facts =
            picked.map(|candidate| plan::evidence(proposal, candidate, self.home.as_deref()));
        let view = &mut self.screen.plan;
        view.summary = plan::summary(removing);
        view.action = plan::approval(removing, view.confirming);
        view.action_label = plan::approval_label(&view.action, &view.summary, view.confirming);
        view.prompt = plan::prompt(view.confirming).to_owned();
        view.count = i32::try_from(removing.0).unwrap_or(i32::MAX);
        view.evidence = facts.unwrap_or_default();
        view.selected = picked.and_then(|candidate| i32::try_from(candidate).ok());
        self.changed.plan = true;
    }

    /// Opens the plan's view, and returns whether a window should build a plan. A plan or a
    /// run in progress starts none.
    pub fn plan(&mut self) -> bool {
        if !self.work() {
            return false;
        }
        (self.proposal, self.evidence, self.ran) = (None, None, false);
        self.excluded.clear();
        self.screen.page = Page::Plan;
        self.screen.plan = PlanView {
            planning: true,
            action: plan::approval((0, 0), false),
            prompt: plan::prompt(false).to_owned(),
            ..PlanView::default()
        };
        self.changed.page = true;
        self.changed.plan = true;
        self.changed.plan_rows = true;
        self.changed.outcome = true;
        true
    }

    /// Draws the plan that a thread built. A person may leave the plan's view while the plan
    /// builds. The model then drops the plan, because nobody inspected it, and no later
    /// approval can run it.
    pub fn show_plan(&mut self, proposal: Result<Proposal, String>) {
        self.working = false;
        self.screen.plan.planning = false;
        self.changed.plan = true;
        if self.screen.page != Page::Plan {
            return;
        }
        match proposal {
            Err(reason) => {
                self.screen.plan.error = format!("Suds could not plan: {reason}");
            }
            Ok(proposal) => {
                let rows = proposal.removals.iter();
                let rows = rows.map(|entry| plan::row(entry, &self.excluded));
                self.screen.plan.rows = rows.collect();
                self.screen.plan.kept = proposal.kept.iter().map(plan::kept).collect();
                self.screen.plan.hidden = plan::notice(&proposal);
                self.screen.plan.held = proposal.held_by_hidden();
                self.changed.plan_rows = true;
                self.proposal = Some(proposal);
                self.show_choice();
            }
        }
    }

    /// Marks the removal at `candidate` as left out or taken in, and draws each row's mark.
    pub fn plan_toggle(&mut self, candidate: i32) {
        let (Some(proposal), Ok(candidate)) = (&self.proposal, usize::try_from(candidate)) else {
            return;
        };
        proposal.toggle(&mut self.excluded, candidate);
        // One mark may change several rows, because a checkout takes its build state with it.
        // Each row keeps its text and its place, so a list keeps its place too.
        let rows = self.screen.plan.rows.iter_mut();
        for (row, entry) in rows.zip(&proposal.removals) {
            row.included = !self.excluded.contains(&entry.candidate);
        }
        self.changed.plan_marks = true;
        // A changed plan needs a new first press, so the window asks about what it now removes.
        self.screen.plan.confirming = false;
        self.show_choice();
    }

    /// A click on the removal at `candidate`, which shows its evidence. A second click lets
    /// it go.
    pub fn plan_pick(&mut self, candidate: i32) {
        self.evidence = chosen(self.evidence, candidate);
        self.show_choice();
    }

    /// Moves the evidence's selection by `step` rows of the plan and returns the new row.
    /// The first move selects the first row.
    pub fn plan_step(&mut self, step: i32) -> Option<usize> {
        let removals = &self.proposal.as_ref()?.removals;
        let now = self.evidence.and_then(|candidate| {
            let mut rows = removals.iter();
            rows.position(|entry| entry.candidate == candidate)
        });
        let row = stepped(now, step, removals.len())?;
        self.evidence = Some(removals[row].candidate);
        self.show_choice();
        self.changed.reveal = Some(Reveal::Plan(row));
        Some(row)
    }

    /// Whether the window shows a plan that a person can read and approve now.
    fn reviewing(&self) -> bool {
        self.screen.page == Page::Plan && !self.working && !self.screen.plan.has_outcome
    }

    /// The first press of the button that approves a run. The window then asks once more,
    /// because a removal is permanent. A plan that removes nothing has nothing to ask about.
    pub fn plan_ask(&mut self) {
        // The question belongs to a plan that a person can read now. Another page, a run in
        // progress, and a finished run show no plan, so none of them takes a press.
        if !self.reviewing() {
            return;
        }
        let Some(proposal) = &self.proposal else {
            return;
        };
        if proposal.removing(&self.excluded).0 == 0 {
            return;
        }
        self.screen.plan.confirming = true;
        self.show_choice();
    }

    /// Takes the first press back, so the next press asks again.
    pub fn plan_cancel(&mut self) {
        self.screen.plan.confirming = false;
        self.changed.plan = true;
        self.show_choice();
    }

    /// Begins a run of the marked part of the plan, and returns that part for a window to
    /// apply. Only the second press approves: a window that has not asked once more begins
    /// no run. A run in progress, or a view without a plan, begins none either.
    pub fn approve(&mut self) -> Option<ReclaimPlan> {
        if !self.screen.plan.confirming || !self.reviewing() {
            return None;
        }
        let chosen = self.proposal.as_ref()?.chosen(&self.excluded);
        if !self.work() {
            return None;
        }
        (self.applying, self.ran) = (true, true);
        self.screen.plan.confirming = false;
        self.screen.plan.applying = true;
        self.changed.plan = true;
        self.show_choice();
        Some(chosen)
    }

    /// Ends a run, and returns whether a person asked the window to close during it.
    fn finish(&mut self) -> bool {
        (self.working, self.applying) = (false, false);
        self.leaving
    }

    /// Shows what a run did. The changes then tell a window to close, where a person asked
    /// for that during the run.
    pub fn show_outcome(&mut self, report: Result<ReclaimReport, String>) {
        let leaving = self.finish();
        // The run spent the plan, so no later press can approve it again.
        (self.proposal, self.evidence) = (None, None);
        self.excluded.clear();
        self.screen.plan.applying = false;
        self.changed.plan = true;
        match report {
            Err(reason) => {
                self.screen.plan.error = format!("Suds could not run the plan: {reason}");
            }
            Ok(report) => {
                let (rows, line) = plan::outcome(&report, self.home.as_deref());
                self.screen.plan.outcome_rows = rows;
                self.screen.plan.outcome_summary = line;
                self.screen.plan.has_outcome = true;
                self.changed.outcome = true;
            }
        }
        self.changed.quit = leaving;
    }

    /// Leaves the plan's view, and returns whether a window should measure again. A run that
    /// began may have changed the disk, whether it ended well or not, so the storage's
    /// figures are stale.
    pub fn plan_close(&mut self) -> bool {
        self.screen.page = Page::Storage;
        self.changed.page = true;
        // A first press belongs to the plan that stood here, so it leaves with that plan, and
        // the button's words go back with it.
        self.plan_cancel();
        self.proposal = None;
        self.ran
    }

    /// Whether the window may close now. A run in progress keeps it open until the run
    /// ends, so no removal stops halfway and the journal records each outcome.
    pub fn leave(&mut self) -> bool {
        self.leaving = self.applying;
        if self.applying {
            self.screen.plan.closing = true;
            self.changed.plan = true;
        }
        !self.applying
    }

    /// Draws the steps of the selected run.
    fn show_run(&mut self) {
        let runs = self.history.as_ref().map(|history| &history.runs);
        let run = self.run.and_then(|position| runs?.get(position));
        let steps = run.map(|run| history::steps(run, self.home.as_deref()));
        let name = run.map_or("", |run| run.run.as_str()).to_owned();
        let journal = &mut self.screen.journal;
        journal.selected = self.run.and_then(|position| i32::try_from(position).ok());
        journal.run = name;
        journal.steps = steps.unwrap_or_default();
        self.changed.journal = true;
    }

    /// Opens the history, and returns whether a window should read the journal. A reading in
    /// progress starts none.
    pub fn history(&mut self) -> bool {
        if std::mem::replace(&mut self.reading, true) {
            return false;
        }
        (self.history, self.run) = (None, None);
        self.screen.page = Page::History;
        // A first press belongs to the plan's page, so it does not survive a change of page,
        // and the button's words go back with it.
        self.plan_cancel();
        self.screen.journal = Journal {
            loading: true,
            ..Journal::default()
        };
        self.changed.page = true;
        self.changed.journal_rows = true;
        self.show_run();
        true
    }

    /// Draws the history that a thread read.
    pub fn show_history(&mut self, read: Result<History, String>) {
        self.reading = false;
        self.screen.journal.loading = false;
        self.changed.journal = true;
        match read {
            Err(reason) => {
                self.screen.journal.error = format!("Suds could not read the journal: {reason}");
            }
            Ok(read) => {
                let rows = read.runs.iter().enumerate();
                let rows = rows.map(|(position, run)| history::row(position, run));
                self.screen.journal.rows = rows.collect();
                self.screen.journal.summary = history::summary(&read);
                self.changed.journal_rows = true;
                self.history = Some(read);
            }
        }
    }

    /// A click on the run at `run`, which shows its steps. A second click lets it go.
    pub fn history_pick(&mut self, run: i32) {
        self.run = chosen(self.run, run);
        self.show_run();
    }

    /// Moves the history's selection by `step` runs and returns the new row.
    pub fn history_step(&mut self, step: i32) -> Option<usize> {
        let count = self.history.as_ref()?.runs.len();
        let row = stepped(self.run, step, count)?;
        self.run = Some(row);
        self.show_run();
        self.changed.reveal = Some(Reveal::History(row));
        Some(row)
    }

    /// Leaves the history.
    pub fn history_close(&mut self) {
        self.screen.page = Page::Storage;
        self.changed.page = true;
        self.history = None;
    }
}

#[cfg(test)]
mod tests {
    use suds_core::development::{Checkout, CheckoutKind, DevelopmentScan};
    use suds_core::model::Measure;
    use suds_core::pressure::Level;
    use suds_core::stores::Budgets;
    use suds_view::{Observation, PressureCard, Sort, Upkeep, Workstation, workstation};

    use suds_core::reclaim::plan::{RECLAIM_SCHEMA, ReclaimPlan, Subject};
    use suds_view::{Entry, Proposal};

    use super::{Changed, Model, Page, Pick, Reading, Reveal, Row, Screen, chosen};

    /// A model that shows a plan of removals with these candidates.
    fn planned(candidates: &[usize]) -> Model {
        let plan = ReclaimPlan {
            schema: RECLAIM_SCHEMA.into(),
            id: "plan-1".into(),
            created_at: "2026-11-21T00:00:00Z".into(),
            idle_seconds: 3600,
            tolerate_unreadable_processes: false,
            candidates: Vec::new(),
        };
        let entry = |candidate: &usize| Entry {
            candidate: *candidate,
            path: format!("/work/{candidate}"),
            checkout: format!("/work/{candidate}"),
            project: "work".into(),
            subject: Subject::LinkedCheckout,
            bytes: 1,
            within: None,
            evidence: Vec::new(),
        };
        Model {
            // The plan's page shows the plan, so a person can approve it.
            screen: Screen {
                page: Page::Plan,
                ..Screen::default()
            },
            proposal: Some(Proposal {
                removals: candidates.iter().map(entry).collect(),
                ..Proposal::of(plan, Vec::new())
            }),
            ..Model::default()
        }
    }

    #[test]
    fn the_keys_move_the_evidence_through_the_plan_and_stop_at_its_ends() {
        let mut model = planned(&[7, 3, 5]);
        assert_eq!(model.plan_step(1), Some(0));
        assert_eq!(model.evidence, Some(7));
        assert_eq!(model.plan_step(1), Some(1));
        assert_eq!(model.plan_step(5), Some(2));
        assert_eq!(model.evidence, Some(5));
        // The screen marks the removal by its candidate, and the list scrolls to its row.
        assert_eq!(model.screen().plan.selected, Some(5));
        assert_eq!(model.take_changes().reveal, Some(Reveal::Plan(2)));
        assert_eq!(model.plan_step(-9), Some(0));
        assert_eq!(planned(&[]).plan_step(1), None);
        assert_eq!(Model::default().plan_step(1), None);
    }

    #[test]
    fn the_keys_move_through_the_history_and_stop_at_its_ends() {
        let run = |name: &str| suds_view::Run {
            run: name.into(),
            kind: suds_core::organize::journal::RunKind::Reclaim,
            started_at: String::new(),
            status: None,
            interrupted: false,
            undo: None,
            authority: None,
            steps: Vec::new(),
        };
        let runs = vec![run("a"), run("b")];
        let mut model = Model {
            history: Some(suds_view::History { runs }),
            ..Model::default()
        };
        assert_eq!(model.history_step(1), Some(0));
        assert_eq!(model.history_step(1), Some(1));
        assert_eq!(model.history_step(1), Some(1));
        assert_eq!(model.screen().journal.run, "b");
        assert_eq!(model.history_step(-5), Some(0));
        assert_eq!(chosen(Some(1), 0), Some(0));
        assert_eq!(chosen(Some(1), 1), None);
        assert_eq!(chosen(None, -1), None);
        // A window without a history, and a history without a run, select nothing.
        assert_eq!(Model::default().history_step(1), None);
        model.history = Some(suds_view::History::default());
        assert_eq!(model.history_step(1), None);
    }

    #[test]
    fn a_run_keeps_the_window_open_and_marks_the_storage_stale() {
        let mut model = planned(&[7]);
        assert!(model.leave());
        assert!(!model.ran);

        // The first press only asks, and an approval without it starts no run.
        assert!(model.approve().is_none());
        model.plan_ask();
        assert!(model.screen().plan.confirming);
        assert_eq!(model.screen().plan.action, "Remove permanently");
        assert!(model.approve().is_some());
        assert!(!model.screen().plan.confirming);
        // A second approval starts no run, and the window waits for the first.
        assert!(model.approve().is_none());
        assert!(model.ran);
        assert!(!model.leave());
        assert!(model.screen().plan.closing);
        // The run ends and reports the wish to close. A run that failed is stale too.
        model.show_outcome(Err("the disk is gone".into()));
        assert!(model.take_changes().quit);
        assert!(model.ran);
        assert!(model.leave());
        // The storage's figures are stale, so a window measures again as the view closes.
        assert!(model.plan_close());
        assert_eq!(model.screen().page, Page::Storage);
        assert!(Model::default().approve().is_none());
    }

    /// A model that shows a reading of the named checkouts, each with its size and its repository.
    fn showing(checkouts: &[(&str, u64, Option<&str>)]) -> Model {
        let mut model = Model {
            view: Some(view_of(checkouts)),
            ..Model::default()
        };
        model.group("", Sort::Size);
        model
    }

    /// A reading of the named checkouts, each with its size and its repository.
    fn view_of(checkouts: &[(&str, u64, Option<&str>)]) -> Workstation {
        let scan = DevelopmentScan {
            workspaces: Vec::new(),
            checkouts: checkouts
                .iter()
                .map(|(path, bytes, repository)| Checkout {
                    path: path.into(),
                    kind: if repository.is_some() {
                        CheckoutKind::Linked
                    } else {
                        CheckoutKind::Main
                    },
                    repository: repository.map(Into::into),
                    own: Measure {
                        allocated_bytes: *bytes,
                        ..Measure::default()
                    },
                    build_state: Vec::new(),
                })
                .collect(),
            stores: Vec::new(),
            skipped_mount_count: 0,
            error_count: 0,
            errors: Vec::new(),
            outcome: suds_core::budget::ExecutionOutcome::Complete,
            entries_visited: 0,
            directories_deferred: 0,
            draining_workers: 0,
        };
        workstation(&scan, 0, None, &Ok(Default::default()), &Budgets::default())
    }

    const READING: [(&str, u64, Option<&str>); 3] = [
        ("/work/a", 30, None),
        ("/work/a/.trees/one", 20, Some("/work/a")),
        ("/work/b", 10, None),
    ];

    fn checkout(path: &str) -> Pick {
        Pick::Checkout(path.into())
    }

    #[test]
    fn the_outline_shows_the_checkouts_of_a_project_once_it_opens() {
        let mut model = showing(&READING);
        assert_eq!(model.rows, [Row::Project(0), Row::Project(1)]);
        assert_eq!(model.pick_at(0), Some(Pick::Project("/work/a".into())));

        model.set_open("/work/a", true);
        assert_eq!(model.rows.len(), 4);
        assert_eq!(model.pick_at(2), Some(checkout("/work/a/.trees/one")));
        assert_eq!(model.pick_at(-1), None);
        assert_eq!(model.pick_at(9), None);

        // A filter shows each kept checkout, whether its project is open or not.
        model.group("/work/b", Sort::Size);
        assert_eq!(model.rows, [Row::Project(0), Row::Checkout(2)]);
    }

    #[test]
    fn a_selection_follows_its_checkout_into_a_new_reading() {
        let selected = checkout("/work/a/.trees/one");
        let mut before = showing(&READING);
        before.set_open("/work/a", true);
        assert_eq!(before.row_of(&selected), Some(2));

        // The second reading orders the projects anew, and one checkout left.
        let mut after = showing(&[
            ("/work/b", 90, None),
            ("/work/a/.trees/one", 20, Some("/work/a")),
        ]);
        assert_eq!(after.row_of(&selected), None);
        after.set_open("/work/a", true);
        assert_eq!(after.row_of(&selected), Some(2));
        assert_eq!(after.row_of(&checkout("/work/a")), None);
    }

    #[test]
    fn a_second_choice_of_the_selection_lets_it_go() {
        let mut model = showing(&READING);
        model.toggle(checkout("/work/b"));
        assert_eq!(model.pick, Some(checkout("/work/b")));
        model.toggle(checkout("/work/b"));
        assert_eq!(model.pick, None);
    }

    #[test]
    fn a_click_on_a_tile_opens_its_project_and_fills_the_detail_pane() {
        let mut model = showing(&READING);
        model.arrange("", Sort::Size);
        // The first drawing marks the outline, the map, and the selection, and a window
        // draws each mark once.
        let drawn = model.take_changes();
        assert!(drawn.outline && drawn.map && drawn.selection);
        assert_eq!(model.take_changes(), Changed::default());

        model.pick(1);
        // The click opens a project and selects a checkout, so a window draws both again.
        // The map keeps its rectangles.
        let clicked = model.take_changes();
        assert!(clicked.outline && clicked.selection && !clicked.map);
        assert_eq!(clicked.reveal, Some(Reveal::Outline));
        assert_eq!(model.take_changes(), Changed::default());
        let selection = &model.screen().selection;
        assert!(selection.has_detail);
        assert_eq!(selection.kind, "CHECKOUT");
        assert_eq!(selection.name, "one");
        // The project opened, so the checkout stands on the outline's third row.
        assert_eq!((selection.tile, selection.frame), (Some(1), Some(0)));
        assert_eq!(selection.row, Some(2));
        assert_eq!(model.screen().outline.rows.len(), 4);

        // A second click lets the selection go, and the pane states nothing.
        model.pick(1);
        assert!(!model.screen().selection.has_detail);
        assert_eq!(model.screen().selection.row, None);
    }

    #[test]
    fn a_second_request_starts_no_measurement_while_one_runs() {
        let mut model = Model::default();
        assert!(model.measure());
        assert!(model.screen().storage.loading);
        assert!(!model.measure());
        model.measuring = false;
        assert!(model.measure());
    }

    #[test]
    fn a_measurement_draws_each_part_while_it_runs() {
        let mut model = Model::default();
        assert!(model.measure());
        model.take_changes();
        model.show_partial(view_of(&READING[..1]));
        let changed = model.take_changes();
        assert!(changed.storage && changed.outline && changed.map);
        assert!(model.screen().storage.measured);
        // The measurement still runs, so the storage still states that it loads.
        assert!(model.screen().storage.loading);
        assert_eq!(model.screen().outline.rows.len(), 1);
        model.show_partial(view_of(&READING));
        assert_eq!(model.screen().outline.rows.len(), 2);
        // A second request still starts no second measurement.
        assert!(!model.measure());
    }

    /// A reading of the named checkouts with a pressure card at `level`.
    fn pressing(checkouts: &[(&str, u64, Option<&str>)], level: Level) -> Workstation {
        let mut view = view_of(checkouts);
        view.pressure = Some(PressureCard {
            level,
            usage_bytes: 10,
            ceiling_bytes: 100,
            share: 0.1,
            filesystem_available_bytes: None,
            enforced: false,
            complete: true,
        });
        view
    }

    #[test]
    fn a_refresh_holds_the_level_that_the_window_shows() {
        let mut model = Model::default();
        model.open_saved(pressing(&READING, Level::Hard));
        let hard = model.screen().storage.level.clone();
        assert!(model.measure());
        model.show_partial(pressing(&READING[..1], Level::Normal));
        assert_eq!(model.screen().storage.level, hard);
        model.show_partial(pressing(&READING, Level::Normal));
        assert_eq!(model.screen().storage.level, hard);
    }

    #[test]
    fn a_refresh_keeps_a_selection_that_it_has_not_reached_yet() {
        let mut model = showing(&READING);
        model.toggle(checkout("/work/b"));
        assert!(model.measure());
        // The first part holds only the other project, so the detail waits.
        model.show_partial(view_of(&READING[..1]));
        assert_eq!(model.pick, Some(checkout("/work/b")));
        assert!(model.screen().selection.name.is_empty());
        // The selected checkout arrives, and the selection shows it again.
        model.show_partial(view_of(&READING));
        assert_eq!(model.pick, Some(checkout("/work/b")));
        assert_eq!(model.screen().selection.name, "b");
    }

    #[test]
    fn a_refresh_lets_go_a_selection_that_the_filter_hides() {
        let mut model = showing(&READING);
        model.toggle(checkout("/work/b"));
        assert!(model.measure());
        model.show_partial(view_of(&READING));
        // The reading holds the selected checkout, so only the filter hides it.
        model.arrange("a", Sort::Size);
        assert_eq!(model.pick, None);
        model.arrange("", Sort::Size);
        assert_eq!(model.pick, None);
    }

    #[test]
    fn a_refresh_keeps_a_filtered_project_until_its_matching_checkout_arrives() {
        let mut model = showing(&READING);
        // The filter keeps the project through its linked checkout alone.
        model.arrange("one", Sort::Size);
        let key = model.projects[0].key.clone();
        model.toggle(Pick::Project(key.clone()));
        assert!(model.measure());
        // The main checkout arrives first, and the filter keeps nothing of it.
        model.show_partial(view_of(&READING[..1]));
        assert_eq!(model.pick, Some(Pick::Project(key.clone())));
        model.show_partial(view_of(&READING[..2]));
        assert_eq!(model.pick, Some(Pick::Project(key)));
        assert!(!model.screen().selection.name.is_empty());
    }

    #[test]
    fn a_refresh_keeps_a_pending_selection_through_a_new_order() {
        let mut model = showing(&READING);
        model.toggle(checkout("/work/b"));
        assert!(model.measure());
        model.show_partial(view_of(&READING[..1]));
        // A new order hides nothing, so the selection waits for its checkout.
        model.arrange("", Sort::Name);
        assert_eq!(model.pick, Some(checkout("/work/b")));
        model.show_partial(view_of(&READING));
        assert_eq!(model.screen().selection.name, "b");
    }

    #[test]
    fn a_whole_reading_without_the_selected_entry_lets_it_go() {
        let mut model = showing(&READING);
        model.toggle(checkout("/work/b"));
        assert!(model.measure());
        model.show_partial(view_of(&READING[..1]));
        assert_eq!(model.pick, Some(checkout("/work/b")));
        model.show(Reading {
            reading: Ok(Observation::Measured(Box::new(view_of(&READING[..1])))),
            upkeep: Upkeep {
                schedule: suds_core::schedule::Standing::Current,
                last_run: None,
                overdue: false,
                failed_trims: Vec::new(),
                journal_error: None,
            },
            unsaved: None,
        });
        assert_eq!(model.pick, None);
        // A later reading that holds the checkout again shows no selection of it.
        assert!(model.measure());
        model.show_partial(view_of(&READING));
        assert_eq!(model.pick, None);
        assert!(model.screen().selection.name.is_empty());
    }

    #[test]
    fn a_caption_gains_the_day_of_its_reading_once_the_clock_passes_midnight() {
        // One reading, which stays as it is while the clock moves on.
        let taken = 1_800_000_000;
        let mut reading = view_of(&READING);
        reading.observed_at = suds_core::timestamp::format_utc(taken);
        let mut model = Model::default();
        model.open_saved(reading);
        model.screen.storage.loading = true;
        // At the moment of the reading, the caption states its time alone.
        model.show_caption_at(taken);
        let same_day = model.screen().storage.observed.clone();
        assert!(
            !same_day.is_empty() && !same_day.contains(' '),
            "{same_day}"
        );
        // Two days later, past any midnight, the same reading states its day.
        model.show_caption_at(taken + 2 * 86_400);
        let later = model.screen().storage.observed.clone();
        assert!(later.contains(' ') && later.ends_with(&same_day), "{later}");
        let again = format!("Measured {later} · measuring again…");
        assert_eq!(model.screen().storage.caption, again);
    }

    #[test]
    fn a_refresh_keeps_a_pending_selection_through_an_equal_filter() {
        let mut model = showing(&READING);
        model.arrange("b", Sort::Size);
        model.toggle(checkout("/work/b"));
        assert!(model.measure());
        model.show_partial(view_of(&READING[..1]));
        // The same filter with a space and capitals hides nothing more.
        model.arrange(" B ", Sort::Size);
        assert_eq!(model.pick, Some(checkout("/work/b")));
        model.show_partial(view_of(&READING));
        assert_eq!(model.screen().selection.name, "b");
    }

    #[test]
    fn a_first_measurement_claims_no_earlier_one() {
        let mut model = Model::default();
        assert!(model.measure());
        assert_eq!(model.screen().storage.caption, "Measuring…");
        model.show_partial(view_of(&READING));
        assert_eq!(model.screen().storage.caption, "Measuring…");
        assert!(model.screen().storage.observed.is_empty());

        let mut model = Model::default();
        model.open_saved(view_of(&READING));
        let observed = model.screen().storage.observed.clone();
        assert!(model.measure());
        model.show_partial(view_of(&READING[..1]));
        // The parts keep the time of the whole reading that they have yet to replace.
        assert_eq!(model.screen().storage.observed, observed);
        let again = format!("Measured {observed} · measuring again…");
        assert_eq!(model.screen().storage.caption, again);
    }

    #[test]
    fn the_first_part_clears_the_reason_that_the_last_reading_failed() {
        let mut model = Model::default();
        model.screen.storage.notice = "The settings name no root".into();
        assert!(model.measure());
        model.show_partial(view_of(&READING));
        assert!(model.screen().storage.notice.is_empty());
    }

    #[test]
    fn a_part_that_arrives_after_its_measurement_changes_nothing() {
        let mut model = Model::default();
        model.show_partial(view_of(&READING));
        assert!(!model.screen().storage.measured);
        assert!(model.screen().outline.rows.is_empty());
        assert!(!model.take_changes().storage);
    }

    #[test]
    fn a_second_request_starts_no_plan_while_one_is_in_progress() {
        let mut model = Model::default();
        assert!(model.plan());
        assert_eq!(model.screen().page, Page::Plan);
        assert!(model.screen().plan.planning);
        assert!(!model.plan());
        // A measurement and a plan guard themselves apart.
        assert!(model.measure());
        model.working = false;
        assert!(model.plan());
    }

    /// A plan that removes the directories of these candidates.
    fn proposed(candidates: &[usize]) -> Proposal {
        planned(candidates)
            .proposal
            .expect("the plan that the model shows")
    }

    #[test]
    fn a_plan_that_arrives_after_its_view_closed_is_dropped() {
        let mut model = Model::default();
        assert!(model.plan());
        // A person leaves the view while the plan builds, so nobody inspects the plan.
        assert!(!model.plan_close());
        model.show_plan(Ok(proposed(&[7])));
        assert!(model.proposal.is_none());
        assert!(model.screen().plan.rows.is_empty());
        assert!(model.approve().is_none());
        // The plan is no longer in progress, so the next request builds a new one.
        assert!(model.plan());
        model.show_plan(Ok(proposed(&[7])));
        assert_eq!(model.screen().plan.rows.len(), 1);
        model.plan_ask();
        assert!(model.approve().is_some());
    }

    #[test]
    fn a_mark_changes_a_rows_mark_and_keeps_its_text_and_its_place() {
        let mut model = Model::default();
        assert!(model.plan());
        model.show_plan(Ok(proposed(&[7, 3])));
        let before = model.screen().plan.rows.clone();
        assert!(before.iter().all(|row| row.included));
        // A changed mark takes the first press back, so the window asks about the new plan.
        model.plan_ask();
        assert!(model.screen().plan.confirming);
        model.take_changes();

        model.plan_toggle(3);
        let changed = model.take_changes();
        assert!(changed.plan_marks && !changed.plan_rows);
        let after = &model.screen().plan.rows;
        assert_eq!(after[0], before[0]);
        assert!(!after[1].included);
        assert_eq!(
            (&after[1].name, &after[1].size),
            (&before[1].name, &before[1].size)
        );
        assert_eq!(model.screen().plan.count, 1);
        assert!(!model.screen().plan.confirming);
        assert_eq!(model.screen().plan.action, "Remove 1 directory…");

        // A plan that removes nothing has nothing to ask about.
        model.plan_toggle(7);
        model.plan_ask();
        assert!(!model.screen().plan.confirming);
        model.plan_toggle(7);
        model.plan_ask();
        model.plan_cancel();
        assert!(!model.screen().plan.confirming && model.approve().is_none());
    }

    #[test]
    fn only_a_plan_that_a_person_can_read_takes_the_approval() {
        let mut model = Model::default();
        assert!(model.plan());
        // A plan in progress shows no plan to approve.
        model.plan_ask();
        assert!(!model.screen().plan.confirming);
        model.show_plan(Ok(proposed(&[7])));
        model.plan_ask();
        let label = &model.screen().plan.action_label;
        assert_eq!(label, "Remove permanently, 1 directory · frees about 1 B");
        assert!(model.approve().is_some());
        // A run in progress takes no press, and its end spends the plan.
        model.plan_ask();
        assert!(!model.screen().plan.confirming);
        model.show_outcome(Err("the disk is gone".into()));
        model.plan_ask();
        assert!(!model.screen().plan.confirming);
        assert!(model.approve().is_none());
    }

    /// The words of the approval: the button's, its spoken label, and the prompt beside it.
    fn words(model: &Model) -> (String, String, String) {
        let plan = &model.screen().plan;
        (
            plan.action.clone(),
            plan.action_label.clone(),
            plan.prompt.clone(),
        )
    }

    #[test]
    fn the_approval_needs_the_plans_page_at_both_presses() {
        let mut model = Model::default();
        assert!(model.plan());
        model.show_plan(Ok(proposed(&[7])));
        // Another page shows no plan, so it takes no first press.
        assert!(model.history());
        model.plan_ask();
        assert!(!model.screen().plan.confirming);
        assert!(model.approve().is_none());

        // A first press on the plan's page does not survive a change of page.
        let mut model = Model::default();
        assert!(model.plan());
        model.show_plan(Ok(proposed(&[7])));
        let before = words(&model);
        assert_eq!(before.2, crate::plan::prompt(false));
        model.plan_ask();
        assert!(model.screen().plan.confirming);
        assert_eq!(model.screen().plan.prompt, crate::plan::prompt(true));
        assert!(model.history());
        assert!(!model.screen().plan.confirming);
        // The words of the button, of its label, and of its prompt go back with the press.
        assert_eq!(words(&model), before);
        // The history keeps the plan, and still no press approves it from there.
        assert!(model.approve().is_none());

        // Leaving the plan's view takes the press and its words back too.
        let mut model = Model::default();
        assert!(model.plan());
        model.show_plan(Ok(proposed(&[7])));
        let before = words(&model);
        assert_eq!(before.2, crate::plan::prompt(false));
        model.plan_ask();
        assert_ne!(words(&model), before);
        assert_eq!(model.screen().plan.prompt, crate::plan::prompt(true));
        model.plan_close();
        assert!(!model.screen().plan.confirming);
        assert_eq!(words(&model), before);
        assert!(model.approve().is_none());
    }
}
