//! The Suds window.
//!
//! The window measures the workstation on a thread of its own and draws what the window's
//! model holds. The crate `suds-window` holds that model, which the macOS window draws too.
//! This file turns each event into a call on the model, and each changed part of the screen
//! into the interface's properties. The window changes the disk only through a reclaim plan
//! that a person approves.

mod items;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::{ComponentHandle, Model as _, ModelRc, SharedString, VecModel, Weak};
use suds_core::development::Environment;
use suds_view::{Grouping, Sort};
use suds_window::{Model, Page, Reveal, Screen, now};

slint::include_modules!();

/// The variable that names a reading's file. The window shows that reading and measures
/// nothing.
const SHOWN: &str = "SUDS_SHOW_READING";

/// The height of one row of the outline, as `window.slint` draws it.
const ROW: f32 = 38.0;

/// The height of one row of the plan's removals, as `window.slint` draws it.
const PLAN_ROW: f32 = 44.0;

/// The height of one row of the history's runs, as `window.slint` draws it.
const RUN_ROW: f32 = 44.0;

fn sort_of(index: i32) -> Sort {
    match index {
        1 => Sort::Name,
        2 => Sort::Modified,
        3 => Sort::BuildState,
        _ => Sort::Size,
    }
}

fn grouping_of(index: i32) -> Grouping {
    match index {
        1 => Grouping::Tool,
        2 => Grouping::Class,
        _ => Grouping::Ecosystem,
    }
}

fn list<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

/// The interface's number for a selection, which states none as -1.
fn selected(position: Option<i32>) -> i32 {
    position.unwrap_or(-1)
}

/// The outline's offset that shows the row at `row`, from its offset now and the height that
/// it shows. The offsets count downward from the outline's top.
fn revealing(row: i32, offset: f32, visible: f32) -> f32 {
    revealing_of(row, ROW, offset, visible)
}

/// The offset of a list with rows of `height` that shows the row at `row`.
fn revealing_of(row: i32, height: f32, offset: f32, visible: f32) -> f32 {
    let top = row as f32 * height;
    if top < offset {
        top
    } else if top + height > offset + visible {
        top + height - visible
    } else {
        offset
    }
}

/// Scrolls a list until it shows the row that the model selected.
fn reveal(window: &Window, reveal: Reveal) {
    match reveal {
        Reveal::Outline => {
            let (row, visible) = (window.get_selected(), window.get_list_visible());
            if row >= 0 && visible > 0.0 {
                window.set_list_y(-revealing(row, -window.get_list_y(), visible));
            }
        }
        Reveal::Plan(row) => {
            let (row, visible) = (i32::try_from(row).unwrap_or(0), window.get_plan_visible());
            if visible > 0.0 {
                let offset = revealing_of(row, PLAN_ROW, -window.get_plan_y(), visible);
                window.set_plan_y(-offset);
            }
        }
        Reveal::History(row) => {
            let (row, visible) = (
                i32::try_from(row).unwrap_or(0),
                window.get_history_visible(),
            );
            if visible > 0.0 {
                let offset = revealing_of(row, RUN_ROW, -window.get_history_y(), visible);
                window.set_history_y(-offset);
            }
        }
    }
}

/// Draws the storage's cards.
fn paint_storage(window: &Window, screen: &Screen) {
    let storage = &screen.storage;
    window.set_loading(storage.loading);
    window.set_notice(storage.notice.as_str().into());
    let notices = storage.notices.iter().map(SharedString::from);
    window.set_notices(list(notices.collect()));
    window.set_measured(storage.measured);
    window.set_measured_caption(storage.caption.as_str().into());
    window.set_usage(storage.usage.as_str().into());
    window.set_ceiling(storage.ceiling.as_str().into());
    window.set_level(storage.level.as_str().into());
    window.set_level_rank(storage.level_rank);
    window.set_pressure_share(storage.pressure_share);
    window.set_pressure_facts(storage.pressure_facts.as_str().into());
    window.set_classes(list(storage.classes.iter().map(items::class).collect()));
}

/// Marks the selection in the outline and on the map, and fills the detail pane with it.
fn paint_selection(window: &Window, screen: &Screen) {
    let selection = &screen.selection;
    window.set_has_detail(selection.has_detail);
    window.set_detail_kind(selection.kind.as_str().into());
    window.set_detail_name(selection.name.as_str().into());
    window.set_detail_path(selection.path.as_str().into());
    window.set_detail_facts(list(selection.facts.iter().map(items::fact).collect()));
    window.set_detail_builds(list(selection.builds.iter().map(items::build).collect()));
    window.set_selected_tile(selected(selection.tile));
    window.set_selected_frame(selected(selection.frame));
    window.set_selected(selected(selection.row));
}

/// Draws the plan's view apart from its lists.
fn paint_plan(window: &Window, screen: &Screen) {
    let plan = &screen.plan;
    window.set_planning(plan.planning);
    window.set_applying(plan.applying);
    window.set_plan_error(plan.error.as_str().into());
    window.set_plan_summary(plan.summary.as_str().into());
    window.set_plan_count(plan.count);
    window.set_confirming(plan.confirming);
    window.set_plan_action(plan.action.as_str().into());
    window.set_plan_action_label(plan.action_label.as_str().into());
    window.set_plan_prompt(plan.prompt.as_str().into());
    window.set_plan_hidden(plan.hidden.as_str().into());
    window.set_plan_held(plan.held);
    window.set_plan_selected(selected(plan.selected));
    window.set_closing(plan.closing);
    let evidence = plan.evidence.iter().map(SharedString::from);
    window.set_plan_evidence(list(evidence.collect()));
    window.set_has_outcome(plan.has_outcome);
    window.set_outcome_summary(plan.outcome_summary.as_str().into());
}

/// Draws the history apart from its list of runs.
fn paint_journal(window: &Window, screen: &Screen) {
    let journal = &screen.journal;
    window.set_history_loading(journal.loading);
    window.set_history_error(journal.error.as_str().into());
    window.set_history_summary(journal.summary.as_str().into());
    window.set_history_selected(selected(journal.selected));
    window.set_history_run(journal.run.as_str().into());
    window.set_history_steps(list(journal.steps.iter().map(items::step).collect()));
}

/// Draws each part of the screen that the model changed since the last call.
fn paint(window: &Window, model: &mut Model) {
    let changed = model.take_changes();
    let screen = model.screen();
    if changed.page {
        window.set_page(match screen.page {
            Page::Storage => 0,
            Page::Plan => 1,
            Page::History => 2,
        });
    }
    if changed.storage {
        paint_storage(window, screen);
    }
    if changed.stores {
        window.set_stores(list(screen.stores.iter().map(items::store).collect()));
    }
    if changed.outline {
        window.set_checkout_count(screen.outline.checkout_count.as_str().into());
        window.set_rows(list(screen.outline.rows.iter().map(items::row).collect()));
    }
    if changed.map {
        window.set_frames(list(screen.map.frames.iter().map(items::frame).collect()));
        window.set_tiles(list(screen.map.tiles.iter().map(items::tile).collect()));
    }
    if changed.selection {
        paint_selection(window, screen);
    }
    if changed.plan {
        paint_plan(window, screen);
    }
    if changed.plan_rows {
        window.set_plan_rows(list(screen.plan.rows.iter().map(items::removal).collect()));
        window.set_plan_kept(list(screen.plan.kept.iter().map(items::kept).collect()));
    } else if changed.plan_marks {
        // The rows keep their model, so the list keeps its place. Only a row whose mark
        // changed takes new data.
        let rows = window.get_plan_rows();
        for (position, item) in screen.plan.rows.iter().enumerate() {
            let marked = rows.row_data(position).map(|row| row.included);
            if marked != Some(item.included) {
                rows.set_row_data(position, items::removal(item));
            }
        }
    }
    if changed.outcome {
        let rows = screen.plan.outcome_rows.iter().map(items::outcome);
        window.set_outcome_rows(list(rows.collect()));
    }
    if changed.journal {
        paint_journal(window, screen);
    }
    if changed.journal_rows {
        window.set_history_rows(list(screen.journal.rows.iter().map(items::run).collect()));
    }
    if let Some(list) = changed.reveal {
        reveal(window, list);
    }
    // A person asked the window to close during the run, and the run has ended.
    if changed.quit {
        let _ = slint::quit_event_loop();
    }
}

thread_local! {
    /// The interface thread's handle on the window's model, for a result that arrives from another thread.
    static MODEL: RefCell<Option<Rc<RefCell<Model>>>> = const { RefCell::new(None) };
}

/// Runs `work` on a thread of its own, hands its result to `done` on the interface's thread,
/// and draws what `done` changed. The model lives on the interface's thread, so the working
/// thread carries only the weak handle.
fn background<T: Send + 'static>(
    window: &Window,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut Model, T) + Send + 'static,
) {
    let weak: Weak<Window> = window.as_weak();
    std::thread::spawn(move || {
        let result = work();
        let _ = weak.upgrade_in_event_loop(move |window| {
            MODEL.with(|slot| {
                if let Some(model) = slot.borrow().as_ref() {
                    let model = &mut model.borrow_mut();
                    done(model, result);
                    paint(&window, model);
                }
            });
        });
    });
}

/// Measures the workstation on a thread of its own and draws the reading on the interface's thread.
/// The interface draws each part of the measurement as the scan finishes it.
fn measure(window: &Window, model: &mut Model) {
    if !model.measure() {
        return;
    }
    paint(window, model);
    let weak: Weak<Window> = window.as_weak();
    // The thread builds the next reading in progress only once the interface has drawn the
    // last, so a scan that finishes parts faster than the interface draws queues none.
    let drawn = Arc::new(AtomicBool::new(true));
    background(
        window,
        move || {
            suds_window::reading_reporting(&Environment::of_process(), &mut |progress| {
                if !drawn.swap(false, Ordering::AcqRel) {
                    return;
                }
                let view = progress.view();
                let drawn = Arc::clone(&drawn);
                // Without an interface to draw it, the measurement still runs to its end.
                let _ = weak.upgrade_in_event_loop(move |window| {
                    MODEL.with(|slot| {
                        if let Some(model) = slot.borrow().as_ref() {
                            let model = &mut model.borrow_mut();
                            model.show_partial(view);
                            paint(&window, model);
                        }
                    });
                    drawn.store(true, Ordering::Release);
                });
            })
        },
        |model, reading| model.show(reading),
    );
}

fn main() -> Result<(), slint::PlatformError> {
    let window = Window::new()?;
    // A desktop finds the window's name and icon in the entry `suds.desktop`, by this identifier.
    // The window takes it when it first shows.
    slint::set_xdg_app_id("suds")?;
    window.set_build(suds_build::build().into());
    window.set_build_notice(list(suds_build::notice().map(SharedString::from).to_vec()));
    let home = Environment::of_process().home;
    let home = home.map(|home| home.to_string_lossy().into_owned());
    let state = Rc::new(RefCell::new(Model::new(home)));

    // Each callback changes the model and then draws what changed.
    macro_rules! on {
        (|$window:ident, $model:ident $(, $argument:ident)*| $body:expr) => {{
            let (weak, state) = (window.as_weak(), state.clone());
            move |$($argument),*| {
                if let Some($window) = weak.upgrade() {
                    let $model = &mut *state.borrow_mut();
                    $body;
                    paint(&$window, $model);
                }
            }
        }};
    }

    // The key and the desktop's close button both wait for a run in progress.
    window.on_quit(on!(|window, model| {
        if model.leave() {
            let _ = slint::quit_event_loop();
        }
    }));
    window.window().on_close_requested({
        let (weak, state) = (window.as_weak(), state.clone());
        move || {
            let model = &mut *state.borrow_mut();
            if model.leave() {
                return slint::CloseRequestResponse::HideWindow;
            }
            if let Some(window) = weak.upgrade() {
                paint(&window, model);
            }
            slint::CloseRequestResponse::KeepWindowShown
        }
    });
    window.on_refresh(on!(|window, model| measure(&window, model)));
    window.on_arrange(on!(
        |window, model, query, sort| model.arrange(query.as_str(), sort_of(sort))
    ));
    window.on_activate(on!(|window, model, row| model.activate(row)));
    window.on_move(on!(|window, model, row| model.move_to(row)));
    window.on_open(on!(|window, model, row, wide| model.open(row, wide)));
    window.on_clear(on!(|window, model| model.clear()));
    window.on_pick(on!(|window, model, checkout| model.pick(checkout)));
    window.on_pick_project(on!(|window, model, frame| model.pick_project(frame)));
    window.on_layout(on!(
        |window, model, width, height| model.layout(width, height)
    ));
    window.on_plan(on!(|window, model, tolerate| {
        if model.plan() {
            background(
                &window,
                move || suds_view::propose(&Environment::of_process(), tolerate, now()),
                |model, proposal| model.show_plan(proposal),
            );
        }
    }));
    window.on_plan_toggle(on!(|window, model, candidate| model.plan_toggle(candidate)));
    window.on_plan_pick(on!(|window, model, candidate| model.plan_pick(candidate)));
    window.on_plan_step(on!(|window, model, step| {
        model.plan_step(step);
    }));
    window.on_plan_ask(on!(|window, model| model.plan_ask()));
    window.on_plan_cancel(on!(|window, model| model.plan_cancel()));
    window.on_plan_apply(on!(|window, model| {
        if let Some(chosen) = model.approve() {
            background(
                &window,
                move || suds_view::apply(&Environment::of_process(), &chosen, now()),
                |model, report| model.show_outcome(report),
            );
        }
    }));
    window.on_plan_close(on!(|window, model| {
        if model.plan_close() {
            measure(&window, model);
        }
    }));
    window.on_store_group(on!(
        |window, model, grouping| model.group_stores(grouping_of(grouping))
    ));
    window.on_store_toggle(on!(
        |window, model, label| model.toggle_store(label.as_str())
    ));
    window.on_history(on!(|window, model| {
        if model.history() {
            background(
                &window,
                || suds_view::history(&Environment::of_process()),
                |model, read| model.show_history(read),
            );
        }
    }));
    window.on_history_pick(on!(|window, model, run| model.history_pick(run)));
    window.on_history_step(on!(|window, model, step| {
        model.history_step(step);
    }));
    window.on_history_close(on!(|window, model| model.history_close()));

    MODEL.with(|slot| *slot.borrow_mut() = Some(state.clone()));

    // The borrow ends before the event loop runs, because each callback borrows the model again.
    {
        let model = &mut *state.borrow_mut();
        // A named reading stands in place of each measurement, so a picture of the window shows
        // no real workstation.
        if let Some(path) = std::env::var_os(SHOWN) {
            model.open_named(Path::new(&path));
            paint(&window, model);
        } else {
            // A measurement takes time, so the window opens with the reading that it saved last.
            model.open_last(&Environment::of_process());
            paint(&window, model);
            measure(&window, model);
        }
    }
    window.run()
}

#[cfg(test)]
mod tests {
    use super::{PLAN_ROW, ROW, revealing, revealing_of};

    #[test]
    fn the_outline_scrolls_only_as_far_as_the_selected_row() {
        let visible = 4.0 * ROW;
        // A row inside the shown rows moves nothing.
        assert_eq!(revealing(2, 0.0, visible), 0.0);
        // A row beneath them arrives at the bottom, and one above them at the top.
        assert_eq!(revealing(9, 0.0, visible), 6.0 * ROW);
        assert_eq!(revealing(1, 6.0 * ROW, visible), ROW);
    }

    #[test]
    fn the_plan_scrolls_by_its_own_rows_height() {
        assert_eq!(
            revealing_of(5, PLAN_ROW, 0.0, 2.0 * PLAN_ROW),
            4.0 * PLAN_ROW
        );
    }
}
