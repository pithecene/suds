//! The `stores` command.

use std::io::{self, Write};
use std::process::ExitCode;

use suds_core::coordination::Mutation;
use suds_core::development::{self, Environment};
use suds_core::installed::Executable;
use suds_core::organize::journal::{Event, Journal};
use suds_core::reclaim::execute::Authority;
use suds_core::stores::{
    self, Budgets, Decision, EngineUsage, Entry, Inputs, ProgramSelection, StoreOutcome,
    StoresPlan, StoresReport, TrimState, builder_budget_option, engine_usage, measure_after,
    parse_budget, plan_stores,
};

use crate::cli::StoresArgs;
use crate::now_seconds;
use crate::organize::{journal_directory, record_plan};
use crate::output::{emit, finish, planned, ran};
use crate::table::{escape, format_bytes, write_rows};

pub fn stores_command(args: &StoresArgs) -> ExitCode {
    finish(run(args))
}

fn run(args: &StoresArgs) -> Result<ExitCode, String> {
    if let Some(id) = &args.apply {
        return apply(args, id);
    }
    let mut budgets = Budgets::default();
    for word in &args.budgets {
        let (id, bytes) = parse_budget(word)?;
        budgets.set(&id, bytes);
    }
    let mut programs = crate::clients::resolved_programs();
    // One selection serves the engine's reading and each trim, so one listing of mise answers the whole plan.
    let mut selection = ProgramSelection::new(&programs);
    // The command asks the engine before it plans, so it runs the Docker that the selection binds, and a trim of
    // Docker later binds the same file or refuses. A Docker that the selection refuses or that no search finds
    // reads nothing, and the engine's audit states the reason.
    let docker = match selection.resolve(&programs.docker) {
        Ok(Some(found)) => {
            programs.docker = found.lookup.as_path().to_path_buf();
            Ok(found)
        }
        Ok(None) => Err(format!(
            "no program {} stands on the search path or in a version manager's directory",
            programs.docker.display()
        )),
        Err(reason) => Err(reason),
    };
    // An inspection without a workspace measures the stores alone, and each
    // root adds what its checkouts hold.
    let workspaces = crate::workspaces_of(&args.roots)?;
    let scan = development::inspect(&workspaces, &Environment::of_process());
    let (engine, budget_option) = match &docker {
        Err(reason) => (Err(reason.clone()), "--keep-storage"),
        Ok(found) => read_engine(found, &programs.docker),
    };
    let inputs = Inputs {
        budgets: &budgets,
        programs: &programs,
        engine: &engine,
        builder_budget_option: budget_option,
        idle_seconds: args.idle_minutes.saturating_mul(60),
        now: now_seconds(),
    };
    let mut plan = plan_stores(&scan, &inputs);
    // The boundary refuses a trim whose program cannot prove that it excludes the store's readers, so the plan shows
    // that refusal before it asks any program a question.
    stores::block_trims_without_reader_exclusion(&mut plan);
    // A run from the command line may start each trim's program, so the plan binds the files that it starts.
    selection.bind(&mut plan, &programs);

    // A saved plan's identifier binds its whole content, so the person who reads this plan applies exactly it.
    let mut saved = None;
    if args.save {
        stores::seal(&mut plan)?;
        // A named journal stands apart from the state directory, so the command names the directory that accepted the
        // plan. The default journal lies in the state directory, so the command names none: an apply under another
        // state directory then finds no plan, rather than one whose registry and pressure lie elsewhere.
        let accepted = record_plan(&args.journal, Event::StoresPlanned { plan: plan.clone() })?;
        saved = Some(args.journal.directory.as_ref().map(|_| accepted));
    }
    planned(emit(args.format, &plan, |out, plan| {
        write_plan(out, plan, saved.as_ref().map(Option::as_deref))
    }))
}

/// Applies the plan that the journal records as `id`. A person inspected that plan, so the run builds no other, and
/// each trim still passes the boundary of every store mutation.
fn apply(args: &StoresArgs, id: &str) -> Result<ExitCode, String> {
    // A trim changes what a maintenance pass measures, so it waits for any maintenance run and marks each pass that
    // counted its store. Maintenance takes its lock before the journal, and the trim takes the two in the same order.
    let mut mutation = Mutation::begin(&crate::state_directories()?)?;
    let directory = journal_directory(&args.journal)?;
    let mut journal = Journal::open(&directory).map_err(|err| err.to_string())?;
    let mut plan = stores::recorded(&journal, id)?;
    // The record holds no claim that a program excludes its store's readers, so this process qualifies each program
    // from its own adapters, and the plan shows each refused trim before the run starts.
    stores::qualify_reader_exclusion(&mut plan, &crate::clients::resolved_programs());
    stores::block_trims_without_reader_exclusion(&mut plan);
    let report = stores::apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut mutation,
        &Environment::of_process(),
        &mut |entry| {
            // The engine's measure after a trim comes from the Docker that the plan bound, so that binding must hold
            // before and after the measure.
            let Decision::Trim { trim } = &entry.decision else {
                return measure_after(entry, std::path::Path::new("docker"));
            };
            let check = || {
                if entry.path.is_none() {
                    trim.refusal().map_or(Ok(()), Err)
                } else {
                    Ok(())
                }
            };
            check()?;
            let measured = measure_after(entry, &trim.program)?;
            check()?;
            Ok(measured)
        },
    )
    .map_err(|err| err.to_string())?;
    let failed = report.trims.iter().any(|trim| trim.failure.is_some());
    let written = emit(args.format, &report, write_report);
    ran(written, failed)
}

/// The engine's usage and the builder's option, read through the bound Docker at `docker`. A reading counts only
/// while the same file stood before and after it, so the plan's measures come from the Docker that its trims bind.
fn read_engine(
    found: &Executable,
    docker: &std::path::Path,
) -> (Result<EngineUsage, String>, &'static str) {
    if let Some(reason) = found.refusal() {
        return (Err(reason), "--keep-storage");
    }
    let usage = engine_usage(docker);
    let option = builder_budget_option(docker);
    match found.refusal() {
        Some(reason) => (
            Err(format!(
                "Docker changed during the engine's reading: {reason}"
            )),
            "--keep-storage",
        ),
        None => (usage, option),
    }
}

/// One store's row of the plan's table.
fn plan_row(entry: &Entry) -> Vec<String> {
    let (decision, detail) = match &entry.decision {
        Decision::Within => ("within", String::new()),
        // A person sees what the trim removes, such as the one layout of a pnpm store, beside its command.
        Decision::Trim { trim } => ("trim", format!("{}: {}", trim.removes, trim.display())),
        Decision::Evict { eviction } => ("evict", eviction.display()),
        Decision::Audit { reason } => ("audit", reason.clone()),
        Decision::Keep { reason } => ("keep", reason.clone()),
        Decision::Blocked { reason } => ("blocked", reason.clone()),
        Decision::Stopped { reason } => ("stopped", reason.clone()),
        Decision::Unavailable { reason } => ("unavailable", reason.clone()),
        Decision::AwaitsPerson { names } => (
            "awaits a person",
            format!("{} named volumes that no container uses", names.len()),
        ),
    };
    let budget = entry
        .budget_bytes
        .map_or_else(|| "-".to_owned(), format_bytes);
    vec![
        entry.id.clone(),
        entry
            .measured_bytes
            .map_or_else(|| "-".to_owned(), format_bytes),
        budget,
        decision.to_owned(),
        escape(&detail),
    ]
}

fn write_plan(
    out: &mut impl Write,
    plan: &StoresPlan,
    saved: Option<Option<&std::path::Path>>,
) -> io::Result<()> {
    let header = ["STORE", "MEASURED", "BUDGET", "DECISION", "DETAIL"].map(str::to_owned);
    let rows: Vec<Vec<String>> = std::iter::once(header.to_vec())
        .chain(plan.entries.iter().map(plan_row))
        .collect();
    write_rows(out, "", &rows, &[false, true, true, false, false])?;
    let trims = plan
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.decision,
                Decision::Trim { .. } | Decision::Evict { .. }
            )
        })
        .count();
    writeln!(out)?;
    writeln!(
        out,
        "The plan runs {trims} trims, each through the store's own program, except that Suds evicts from Go's build cache itself. Suds changed nothing."
    )?;
    let Some(journal) = saved else {
        return writeln!(out, "Save the plan with --save to apply it.");
    };
    let Some(journal) = journal else {
        return writeln!(out, "Apply the plan with: suds stores --apply {}", plan.id);
    };
    let (word, portable) = shell_word(journal.as_os_str());
    let shell = if portable { "" } else { " in bash or zsh" };
    writeln!(
        out,
        "Apply the plan{shell} with: suds stores --apply {} --journal {word}",
        plan.id
    )
}

/// `word` as one word of a shell that reads back as its exact bytes, and whether every POSIX shell reads it. A word of
/// printable text stands in single quotes. Any other word takes dollar-single-quotes, which bash and zsh read but dash
/// does not, with each byte outside printable ASCII as three octal digits, so no control byte reaches the terminal.
fn shell_word(word: &std::ffi::OsStr) -> (String, bool) {
    use std::os::unix::ffi::OsStrExt;
    if let Some(text) = word.to_str()
        && !text.chars().any(char::is_control)
    {
        return (format!("'{}'", text.replace('\'', "'\\''")), true);
    }
    let mut quoted = String::from("$'");
    for byte in word.as_bytes() {
        match byte {
            b'\'' | b'\\' => {
                quoted.push('\\');
                quoted.push(char::from(*byte));
            }
            b' '..=b'~' => quoted.push(char::from(*byte)),
            _ => quoted.push_str(&format!("\\{byte:03o}")),
        }
    }
    quoted.push('\'');
    (quoted, false)
}

fn write_report(out: &mut impl Write, report: &StoresReport) -> io::Result<()> {
    for trim in &report.trims {
        match (&trim.failure, trim.after_bytes) {
            (None, Some(after)) => writeln!(
                out,
                "trimmed  {}  {} -> {}  {}",
                trim.store,
                format_bytes(trim.before_bytes),
                format_bytes(after),
                escape(&trim.command)
            )?,
            (failure, _) => writeln!(
                out,
                "failed   {}  {}: {}",
                trim.store,
                escape(&trim.command),
                escape(failure.as_deref().unwrap_or("the store has no measure"))
            )?,
        }
    }
    writeln!(
        out,
        "Run {} freed about {}. The journal records each trim.",
        report.run,
        format_bytes(report.freed_bytes)
    )?;
    write_store_outcomes(out, &report.stores)
}

/// The label of a store's state, as a person reads it beside the store.
fn state_label(state: TrimState) -> &'static str {
    match state {
        TrimState::NotMeasured => "not measured",
        TrimState::WithinBudget => "within its budget",
        TrimState::NotScheduled => "not scheduled",
        TrimState::Protected => "protected",
        TrimState::Blocked => "blocked",
        TrimState::Unsupported => "unsupported",
        TrimState::Stopped => "stopped by the run's budget",
        TrimState::FailedToLaunch => "its program could not start",
        TrimState::Failed => "failed",
        TrimState::FreedNothing => "trimmed, and freed nothing",
        TrimState::Freed => "trimmed",
    }
}

/// Prints each store's state in a table, with the deficit of each store that stays beyond its budget.
pub fn write_store_outcomes(out: &mut impl Write, stores: &[StoreOutcome]) -> io::Result<()> {
    if stores.is_empty() {
        return Ok(());
    }
    let size = |bytes: Option<u64>| bytes.map_or_else(|| "-".to_owned(), format_bytes);
    // Two stores can share an identifier, as two virtual machines do, so a repeated one carries its directory, in a
    // form that tells apart any two native names.
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for store in stores {
        *counts.entry(store.store.as_str()).or_default() += 1;
    }
    let label = |store: &StoreOutcome| {
        let repeated = counts.get(store.store.as_str()).copied().unwrap_or(0) > 1;
        match (&store.path, repeated) {
            (Some(path), true) => format!("{} ({:?})", store.store, path.as_path()),
            _ => store.store.clone(),
        }
    };
    let header = ["STORE", "STATE", "MEASURED", "BUDGET", "BEYOND", "REASON"].map(str::to_owned);
    let rows: Vec<Vec<String>> = std::iter::once(header.to_vec())
        .chain(stores.iter().map(|store| {
            vec![
                label(store),
                state_label(store.state).to_owned(),
                // A trim that ran and failed may have changed the store, so its size is unknown, and the column shows
                // no figure rather than the measure from before the trim.
                size(if store.state == TrimState::Failed {
                    None
                } else {
                    store.after_bytes.or(store.measured_bytes)
                }),
                size(store.budget_bytes),
                size(store.deficit_bytes),
                escape(store.reason.as_deref().unwrap_or("")),
            ]
        }))
        .collect();
    writeln!(out)?;
    write_rows(out, "", &rows, &[false, false, true, true, true, false])
}

#[cfg(test)]
mod tests {
    use suds_core::stores::{StoreOutcome, TrimState};

    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::process::Command;

    use super::{shell_word, write_store_outcomes};
    use crate::table::format_bytes;

    const MEASURED: u64 = 3 * 1024 * 1024 * 1024;
    const BUDGET: u64 = 1024 * 1024 * 1024;

    fn outcome(store: &str, state: TrimState) -> StoreOutcome {
        StoreOutcome {
            store: store.to_owned(),
            path: None,
            state,
            reason: None,
            measured_bytes: Some(MEASURED),
            after_bytes: None,
            budget_bytes: Some(BUDGET),
            deficit_bytes: None,
        }
    }

    /// Printable text stands in single quotes. A word with a control byte or outside UTF-8 spells each such byte in
    /// octal, so the terminal shows no control byte, and the shell reads back the word's exact bytes.
    #[test]
    fn a_shell_word_keeps_its_bytes_and_shows_no_control() {
        let words: [&[u8]; 4] = [b"/a journal's", b"/a\r\x1b[2Jb", b"/\xff'\\", b"/0\x017"];
        for word in words {
            let (quoted, portable) = shell_word(OsStr::from_bytes(word));
            assert!(
                quoted.bytes().all(|byte| (b' '..=b'~').contains(&byte)),
                "{quoted}"
            );
            assert_eq!(
                portable,
                std::str::from_utf8(word).is_ok_and(|text| !text.chars().any(char::is_control))
            );
            // The shell that the hint names reads the word back as the path's exact bytes.
            let shell = if portable { "/bin/sh" } else { "bash" };
            let read = Command::new(shell)
                .arg("-c")
                .arg(format!("printf %s {quoted}"))
                .output()
                .unwrap();
            assert_eq!(read.stdout, word, "{quoted}");
        }
    }

    /// A trim that failed may have changed its store, so its row shows no size, while a trim that stopped before it
    /// changed anything keeps the plan's measure.
    #[test]
    fn a_failed_trim_shows_no_size_and_a_stopped_trim_keeps_its_measure() {
        let stores = [
            outcome("failed-store", TrimState::Failed),
            outcome("stopped-store", TrimState::Stopped),
        ];
        let mut out = Vec::new();
        write_store_outcomes(&mut out, &stores).unwrap();
        let printed = String::from_utf8(out).unwrap();
        // The table parts its cells with two spaces at least, and no cell here holds two spaces in a row.
        let cells = |start: &str| -> Vec<String> {
            let line = printed
                .lines()
                .find(|line| line.starts_with(start))
                .unwrap();
            line.split("  ")
                .map(str::trim)
                .filter(|cell| !cell.is_empty())
                .map(str::to_owned)
                .collect()
        };
        assert_eq!(cells("STORE")[2], "MEASURED", "{printed}");
        assert_eq!(cells("failed-store")[2], "-", "{printed}");
        assert_eq!(
            cells("stopped-store")[2],
            format_bytes(MEASURED),
            "{printed}"
        );
        assert_eq!(cells("failed-store")[3], format_bytes(BUDGET), "{printed}");
    }
}
