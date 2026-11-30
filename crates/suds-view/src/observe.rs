//! One reading of a live workstation through the core.

use std::collections::HashMap;

use suds_core::arena::{self, Arena};
use suds_core::budget::ExecutionOutcome;
use suds_core::development::{self, DevelopmentScan, Environment, Part};
use suds_core::maintain;
use suds_core::pressure::{self, Measurement, Pressure, Thresholds};
use suds_core::registry::{self, Reading};
use suds_core::state::{Directories, Settings, load_settings};
use suds_core::stores::Budgets;

use crate::remote;
use crate::workstation::{Workstation, workstation};

/// What one reading of the workstation found.
#[derive(Debug, Clone, PartialEq)]
pub enum Observation {
    /// The settings name no root, so no development storage has a measure.
    /// The value is the settings file that a person edits.
    Unconfigured(String),
    Measured(Box<Workstation>),
}

fn budgets_of(settings: &Settings) -> Budgets {
    let mut budgets = Budgets::default();
    for (id, bytes) in &settings.budgets {
        budgets.set(id, *bytes);
    }
    budgets
}

/// Measures the roots that the settings name and returns the first view. The
/// reading changes nothing: it writes no pressure reading and no journal.
/// `now` is the time in seconds since the Unix epoch.
pub fn observe(environment: &Environment, now: i64) -> Result<Observation, String> {
    observe_reporting(environment, now, &mut |_| {})
}

/// A measurement in progress: the parts that the scan has finished so far, and what a
/// reading of them needs. A window asks for its view only when it can draw one, so a scan
/// that finishes parts faster than the window draws builds no view in vain.
pub struct Progress<'a> {
    scan: &'a DevelopmentScan,
    now: i64,
    previous: Option<&'a Pressure>,
    audited: &'a Arena,
    registry: &'a Reading,
    budgets: &'a Budgets,
    origins: &'a mut HashMap<String, Option<String>>,
}

impl Progress<'_> {
    /// The view of the parts so far. The usage is a lower bound of the whole, so the level
    /// that it states never falls below the level that the last whole reading held.
    pub fn view(&mut self) -> Workstation {
        let reading = pressure_of(self.scan, false, self.audited, self.previous, self.now);
        let mut view = workstation(
            self.scan,
            self.now,
            Some(&reading),
            self.registry,
            self.budgets,
        );
        remote::fill_from(&mut view.checkouts, self.origins);
        view
    }
}

/// The pressure that `scan` shows against the arena's ceiling, after the `previous` reading.
fn pressure_of(
    scan: &DevelopmentScan,
    complete: bool,
    audited: &Arena,
    previous: Option<&Pressure>,
    now: i64,
) -> Pressure {
    pressure::next(
        previous,
        Measurement {
            usage_bytes: pressure::usage(scan),
            ceiling_bytes: audited.ceiling_bytes,
            enforced: audited.enforced,
            filesystem_available_bytes: Some(audited.available_bytes),
            filesystem_capacity_bytes: Some(audited.capacity_bytes),
            complete,
            now,
        },
        Thresholds::default(),
    )
}

/// Like [`observe`], and hands `report` the measurement in progress each time the scan
/// finishes a workspace, a checkout, or a store.
pub fn observe_reporting(
    environment: &Environment,
    now: i64,
    report: &mut dyn FnMut(&mut Progress<'_>),
) -> Result<Observation, String> {
    let directories = Directories::of(environment)
        .ok_or("the environment names no home directory, so Suds has no settings to read")?;
    let settings = load_settings(&directories.settings())?;
    let Some(first) = settings.roots.first() else {
        return Ok(Observation::Unconfigured(
            directories.settings().to_string_lossy().into_owned(),
        ));
    };
    // The pressure counts every root and every store, as a maintenance run counts them.
    let others: Vec<_> = settings
        .roots
        .iter()
        .skip(1)
        .cloned()
        .chain(development::store_locations(environment))
        .collect();
    // The audit precedes the scan, so a reading in progress states its usage against the
    // arena's ceiling.
    let audited = arena::audit(first, &others, settings.ceiling_bytes)?;
    let previous = maintain::read_pressure(&directories.pressure());
    let budgets = budgets_of(&settings);
    let mut origins = HashMap::new();
    // The parts and the holds of the measurement's start serve only the readings in progress,
    // so the block releases them before the whole reading.
    let scan = {
        // The view states an unreadable registry, so no hold never reads as an empty registry.
        let registry = registry::reading(&directories.registry());
        let mut parts = DevelopmentScan {
            workspaces: Vec::new(),
            checkouts: Vec::new(),
            stores: Vec::new(),
            outcome: ExecutionOutcome::Partial,
            entries_visited: 0,
            directories_deferred: 0,
            draining_workers: 0,
            skipped_mount_count: 0,
            error_count: 0,
            errors: Vec::new(),
        };
        development::inspect_reporting(&settings.roots, environment, &mut |part, errors| {
            parts.error_count = errors;
            match part {
                Part::Workspace(workspace) => parts.workspaces.push(workspace.clone()),
                Part::Checkout(checkout) => parts.checkouts.push(checkout.clone()),
                Part::Store(store) => parts.stores.push(store.clone()),
            }
            report(&mut Progress {
                scan: &parts,
                now,
                previous: previous.as_ref(),
                audited: &audited,
                registry: &registry,
                budgets: &budgets,
                origins: &mut origins,
            });
        })
    };
    let complete = scan.error_count == 0 && scan.workspaces.iter().all(|w| w.measured);
    let reading = pressure_of(&scan, complete, &audited, previous.as_ref(), now);
    // A client may register or release a checkout while the scan runs, so the whole reading
    // reads the holds again.
    let registry = registry::reading(&directories.registry());
    let mut view = workstation(&scan, now, Some(&reading), &registry, &budgets);
    remote::fill_from(&mut view.checkouts, &mut origins);
    Ok(Observation::Measured(Box::new(view)))
}
