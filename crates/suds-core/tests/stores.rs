//! Tests of the stores plan and its adapters against stub programs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use std::sync::Arc;
use suds_core::budget::{Budget, BudgetTracker};
use suds_core::development::{DevelopmentScan, Ecosystem, Store, StoreClass, StoreStatus};
use suds_core::model::Measure;
use suds_core::organize::journal::{Journal, JournalState, RunKind, RunStatus, read};
use suds_core::reclaim::execute::Authority;
use suds_core::stores::{
    Budgets, DOCKER_ANONYMOUS_VOLUMES, DOCKER_BUILD_CACHE, DOCKER_IMAGES, DOCKER_NAMED_VOLUMES,
    DOCKER_VOLUMES_IN_USE, Decision, EngineUsage, Inputs, LARGEST_ENTRIES, Programs, StoreOutcome,
    StoresPlan, StoresReport, TrimState, apply, apply_with_tracker, builder_budget_option,
    measure_after, plan_stores,
};
use tempfile::TempDir;

mod support;
use support::program;

const GIB: u64 = 1024 * 1024 * 1024;
/// A time long after every `newest_modified` of the fixture.
const NOW: i64 = 2_000_000_000;

/// A directory of stub programs. Each stub appends its name and its
/// arguments to one log, and the stub of pnpm fails.
struct Stubs {
    dir: TempDir,
}

impl Stubs {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        for name in [
            "go", "pnpm", "ccache", "mise", "docker", "conan", "uv", "pip", "npm",
        ] {
            let status = if name == "pnpm" { 1 } else { 0 };
            // Each line holds the stub's arguments, the variables that bind
            // it to a fixture store, and its working directory.
            let script = format!(
                "#!/bin/sh\nvars=$(env | grep -E '^(GOCACHE|GOMODCACHE|MISE_DATA_DIR|CONAN_HOME|UV_CACHE_DIR|PIP_CACHE_DIR|npm_config_cache)=/stores' | sort | tr '\\n' ' ')\necho \"{name} $* | $vars| $(pwd)\" >> \"{}\"\necho refused >&2\nexit {status}\n",
                dir.path().join("log").display()
            );
            program(&dir.path().join(name), &script, "755");
        }
        Stubs { dir }
    }

    fn programs(&self) -> Programs {
        let stub = |name: &str| self.dir.path().join(name);
        Programs {
            go: stub("go"),
            pnpm: stub("pnpm"),
            ccache: stub("ccache"),
            mise: stub("mise"),
            docker: stub("docker"),
            conan: stub("conan"),
            uv: stub("uv"),
            pip: stub("pip"),
            npm: stub("npm"),
            search: None,
        }
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn store(id: &str, ecosystem: Ecosystem, gib: u64, status: StoreStatus) -> Store {
    Store {
        id: id.to_owned(),
        class: StoreClass::SharedStore,
        ecosystem,
        // An eviction names a directory that exists. This one is no cache of
        // Go, so a run refuses it.
        path: if id == "go.build-cache" {
            PathBuf::from("/usr/share")
        } else {
            PathBuf::from("/stores").join(id)
        },
        status,
        measure: Measure {
            allocated_bytes: gib * GIB,
            newest_modified: Some("2026-01-01T00:00:00Z".to_owned()),
            ..Measure::default()
        },
        owner: None,
    }
}

fn scan(stores: Vec<Store>) -> DevelopmentScan {
    DevelopmentScan {
        workspaces: Vec::new(),
        checkouts: Vec::new(),
        stores,
        skipped_mount_count: 0,
        error_count: 0,
        errors: Vec::new(),
        outcome: suds_core::budget::ExecutionOutcome::Complete,
        entries_visited: 0,
        directories_deferred: 0,
        draining_workers: 0,
    }
}

fn every_store() -> DevelopmentScan {
    let present = StoreStatus::Present;
    scan(vec![
        store("go.build-cache", Ecosystem::Go, 82, present),
        store("go.module-cache", Ecosystem::Go, 11, present),
        store("pnpm.store", Ecosystem::Pnpm, 14, present),
        store("ccache.cache", Ecosystem::Ccache, 12, present),
        store("mise.installs", Ecosystem::Mise, 33, present),
        store("cargo.registry", Ecosystem::Cargo, 50, present),
        store("sccache.cache", Ecosystem::Sccache, 1, StoreStatus::Absent),
        store(
            "vcpkg.binary-cache",
            Ecosystem::Vcpkg,
            9,
            StoreStatus::Unrecognized,
        ),
        store("conan.cache", Ecosystem::Conan, 25, present),
        store("uv.cache", Ecosystem::Uv, 11, present),
        store("pip.cache", Ecosystem::Pip, 11, present),
        store("npm.cache", Ecosystem::Npm, 11, present),
        store("bazel.output-bases", Ecosystem::Bazel, 40, present),
    ])
}

fn engine() -> Result<EngineUsage, String> {
    Ok(EngineUsage {
        images: 134 * GIB,
        build_cache: 13 * GIB,
        unused_anonymous_volumes: 40 * GIB,
        unused_named_volumes: vec![("database".to_owned(), 2 * GIB)],
        volumes_in_use: vec![
            ("engine-state".to_owned(), 118 * GIB),
            ("postgres".to_owned(), 6 * GIB),
            ("models".to_owned(), 5 * GIB),
            ("cache".to_owned(), 512 * 1024 * 1024),
            ("queue".to_owned(), 3 * 1024 * 1024),
            ("anonymous".to_owned(), 100),
        ],
    })
}

fn plan(scan: &DevelopmentScan, programs: &Programs, now: i64) -> StoresPlan {
    let budgets = Budgets::default();
    let engine = engine();
    plan_stores(
        scan,
        &Inputs {
            budgets: &budgets,
            programs,
            engine: &engine,
            builder_budget_option: "--keep-storage",
            idle_seconds: 3600,
            now,
        },
    )
}

fn decision<'a>(plan: &'a StoresPlan, id: &str) -> &'a Decision {
    &plan
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .unwrap_or_else(|| panic!("no entry {id}"))
        .decision
}

#[test]
fn decides_each_store_by_its_budget_and_its_program() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(), &stubs.programs(), NOW);

    let Decision::Evict { eviction } = decision(&plan, "go.build-cache") else {
        panic!("the cache exceeds its budget");
    };
    assert_eq!(eviction.budget_bytes, 10 * GIB);
    // Go states a use to the hour, so an hour joins the idle time.
    assert_eq!(eviction.used_since, NOW - 2 * 3600);
    for id in [
        "go.module-cache",
        "pnpm.store",
        "ccache.cache",
        "mise.installs",
        "conan.cache",
        "uv.cache",
        "pip.cache",
        "npm.cache",
        DOCKER_IMAGES,
        DOCKER_BUILD_CACHE,
        DOCKER_ANONYMOUS_VOLUMES,
    ] {
        assert!(matches!(decision(&plan, id), Decision::Trim { .. }), "{id}");
    }
    // Cargo bounds its own registry, so the store has no budget here.
    assert!(matches!(
        decision(&plan, "cargo.registry"),
        Decision::Audit { .. }
    ));
    assert!(matches!(
        decision(&plan, "vcpkg.binary-cache"),
        Decision::Audit { .. }
    ));
    // Bazel cleans one workspace's output base at a time and offers no trim
    // of them all, so the store has no budget here.
    assert!(matches!(
        decision(&plan, "bazel.output-bases"),
        Decision::Audit { .. }
    ));
    assert!(plan.entries.iter().all(|entry| entry.id != "sccache.cache"));
    assert_eq!(
        decision(&plan, DOCKER_NAMED_VOLUMES),
        &Decision::AwaitsPerson {
            names: vec!["database".to_owned()]
        }
    );
}

#[test]
fn reports_the_volumes_in_use_and_trims_none() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(), &stubs.programs(), NOW);
    let entry = plan
        .entries
        .iter()
        .find(|entry| entry.id == DOCKER_VOLUMES_IN_USE)
        .unwrap();
    assert_eq!(
        entry.measured_bytes,
        Some(129 * GIB + 515 * 1024 * 1024 + 100)
    );
    assert_eq!(entry.budget_bytes, None);
    assert_eq!(
        entry.decision,
        Decision::Audit {
            reason: "a container uses each volume, so only its owner removes one: engine-state (118.0 GiB), postgres (6.0 GiB), models (5.0 GiB), cache (512.0 MiB), queue (3.0 MiB), and 1 more".to_owned()
        }
    );

    let journal_dir = stubs.dir.path().join("journal");
    let mut journal = Journal::open(&journal_dir).unwrap();
    let report = apply(&mut journal, &plan, Authority::Person, &mut |entry| {
        Ok(entry.budget_bytes.unwrap_or(0))
    })
    .unwrap();
    assert!(
        report
            .trims
            .iter()
            .all(|trim| trim.store != DOCKER_VOLUMES_IN_USE)
    );
    assert!(stubs.log().iter().all(|line| !line.contains("volume rm")));
}

#[test]
fn leaves_a_store_within_its_budget_and_one_that_a_build_may_write() {
    let stubs = Stubs::new();
    let small = scan(vec![store(
        "go.build-cache",
        Ecosystem::Go,
        3,
        StoreStatus::Present,
    )]);
    assert_eq!(
        decision(&plan(&small, &stubs.programs(), NOW), "go.build-cache"),
        &Decision::Within
    );

    // The plan's time lies minutes after the store's newest entry.
    let just_after = 1_767_225_600 + 600;
    let busy = plan(&every_store(), &stubs.programs(), just_after);
    assert!(matches!(
        decision(&busy, "go.module-cache"),
        Decision::Keep { .. }
    ));
    // Each entry of Go's build cache states its own last use, so a build
    // elsewhere in the cache keeps only the entries that it uses.
    assert!(matches!(
        decision(&busy, "go.build-cache"),
        Decision::Evict { .. }
    ));
}

#[test]
fn keeps_a_build_cache_inside_a_checkout_and_audits_one_that_it_cannot_read() {
    let stubs = Stubs::new();
    let present = StoreStatus::Present;
    let mut inside = scan(vec![store("go.build-cache", Ecosystem::Go, 82, present)]);
    let checkout = TempDir::new().unwrap();
    fs::create_dir_all(checkout.path().join("cache")).unwrap();
    fs::create_dir(checkout.path().join(".git")).unwrap();
    inside.stores[0].path = checkout.path().join("cache");
    assert!(matches!(
        decision(&plan(&inside, &stubs.programs(), NOW), "go.build-cache"),
        Decision::Keep { .. }
    ));

    let mut absent = scan(vec![store("go.build-cache", Ecosystem::Go, 82, present)]);
    absent.stores[0].path = PathBuf::from("/stores/absent");
    assert!(matches!(
        decision(&plan(&absent, &stubs.programs(), NOW), "go.build-cache"),
        Decision::Audit { .. }
    ));
}

#[test]
fn runs_each_program_with_its_exact_arguments_and_journals_each_trim() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(), &stubs.programs(), NOW);
    let journal_dir = stubs.dir.path().join("journal");
    let mut journal = Journal::open(&journal_dir).unwrap();
    let report = apply(&mut journal, &plan, Authority::Person, &mut |entry| {
        Ok(entry.budget_bytes.unwrap_or(0))
    })
    .unwrap();
    drop(journal);

    // Each command names the store that the plan measured, through an
    // argument or a variable, and runs in the root directory.
    let cache_budget = 10 * GIB;
    assert_eq!(
        stubs.log(),
        [
            "go clean -modcache | GOMODCACHE=/stores/go.module-cache | /".to_owned(),
            "pnpm store prune --store-dir /stores/pnpm.store | | /".to_owned(),
            "ccache --trim-dir /stores/ccache.cache --trim-max-size 10485760Ki | | /".to_owned(),
            "mise prune --yes | MISE_DATA_DIR=/stores | /".to_owned(),
            "conan cache clean * --build --temp | CONAN_HOME=/stores/conan.cache | /".to_owned(),
            "uv cache prune | UV_CACHE_DIR=/stores/uv.cache | /".to_owned(),
            "pip cache purge | PIP_CACHE_DIR=/stores/pip.cache | /".to_owned(),
            "npm cache clean --force | npm_config_cache=/stores/npm.cache | /".to_owned(),
            "docker image prune --all --force | | /".to_owned(),
            format!("docker builder prune --force --keep-storage {cache_budget} | | /"),
            "docker volume prune --force | | /".to_owned(),
        ]
    );

    // The stub of pnpm fails and the fixture's directory is no cache,
    // and the other trims proceed.
    assert_eq!(report.status, RunStatus::Partial);
    let failed: Vec<&str> = report
        .trims
        .iter()
        .filter(|trim| trim.failure.is_some())
        .map(|trim| trim.store.as_str())
        .collect();
    assert_eq!(failed, ["go.build-cache", "pnpm.store"]);
    assert_eq!(
        report.freed_bytes,
        (1 + 2 + 13 + 5 + 1 + 1 + 1 + 114 + 3 + 39) * GIB
    );

    let summaries = JournalState::from_records(&read(&journal_dir).unwrap()).summaries();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].kind, RunKind::Stores);
    assert_eq!(summaries[0].trims.len(), 12);
    assert!(
        summaries[0].trims[0]
            .command
            .starts_with("evict from /usr/share")
    );
    assert_eq!(summaries[0].trims[1].command, {
        let go: &Path = &stubs.programs().go;
        format!(
            "GOMODCACHE=/stores/go.module-cache {} clean -modcache",
            go.display()
        )
    });
    assert!(
        summaries[0].trims[2]
            .reason
            .as_ref()
            .unwrap()
            .contains("refused")
    );
}

#[test]
fn audits_the_engine_when_it_does_not_answer() {
    let stubs = Stubs::new();
    let budgets = Budgets::default();
    let engine = Err("the engine does not run".to_owned());
    let plan = plan_stores(
        &scan(Vec::new()),
        &Inputs {
            budgets: &budgets,
            programs: &stubs.programs(),
            engine: &engine,
            builder_budget_option: "--keep-storage",
            idle_seconds: 3600,
            now: NOW,
        },
    );
    assert_eq!(plan.entries.len(), 1);
    assert!(matches!(plan.entries[0].decision, Decision::Audit { .. }));
    // A store that Suds could not measure states no size.
    assert_eq!(plan.entries[0].measured_bytes, None);
}

#[test]
fn reads_the_build_cache_option_from_the_engine_help() {
    let dir = TempDir::new().unwrap();
    let stub = |name: &str, help: &str| {
        let path = dir.path().join(name);
        program(&path, &format!("#!/bin/sh\necho '{help}'\n"), "755");
        path
    };
    let buildx = stub("buildx", "      --max-used-space bytes   Maximum amount");
    let classic = stub(
        "classic",
        "      --keep-storage bytes   Amount of disk space",
    );
    assert_eq!(builder_budget_option(&buildx), "--max-used-space");
    assert_eq!(builder_budget_option(&classic), "--keep-storage");
    assert_eq!(
        builder_budget_option(&dir.path().join("missing")),
        "--keep-storage"
    );
}

#[test]
fn a_measurement_that_cannot_read_the_store_states_no_size() {
    use std::os::unix::fs::MetadataExt;

    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let cache = root.join("cache");
    fs::create_dir_all(cache.join("hidden")).unwrap();
    fs::write(cache.join("entry"), b"data").unwrap();
    let mut scanned = scan(vec![store(
        "go.build-cache",
        Ecosystem::Go,
        82,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path.clone_from(&cache);
    let stubs = Stubs::new();
    let plan = plan(&scanned, &stubs.programs(), NOW);
    let entry = &plan.entries[0];
    assert!(measure_after(entry, &stubs.programs().docker).unwrap() > 0);

    // The superuser reads every directory, so the rest holds only for an
    // ordinary user.
    if fs::symlink_metadata(&cache).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(cache.join("hidden"), fs::Permissions::from_mode(0o000)).unwrap();
    let measured = measure_after(entry, &stubs.programs().docker);
    fs::set_permissions(cache.join("hidden"), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(measured.unwrap_err().contains("could not measure"));
}

/// macOS rejects a file name that is not valid UTF-8, so this test runs on
/// Linux alone.
#[cfg(target_os = "linux")]
#[test]
fn a_command_receives_the_bytes_of_a_path_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let store_path = root.join(OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&store_path).unwrap();
    let log = root.join("received");
    let ccache = root.join("ccache");
    let script = format!(
        "#!/bin/sh\ntest -d \"$2\" && echo found > \"{}\"\n",
        log.display()
    );
    program(&ccache, &script, "755");
    let mut scanned = scan(vec![store(
        "ccache.cache",
        Ecosystem::Ccache,
        12,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path.clone_from(&store_path);
    let programs = Programs {
        ccache,
        ..Stubs::new().programs()
    };
    let plan = plan(&scanned, &programs, NOW);
    assert_eq!(plan.entries[0].path.as_ref().unwrap().as_path(), store_path);
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    apply(&mut journal, &plan, Authority::Person, &mut |_| Ok(0)).unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap(), "found\n");
}

#[test]
fn reports_a_machine_and_trims_none() {
    let stubs = Stubs::new();
    let machine = |id: &str, gib: u64, owner: Option<&str>| Store {
        class: StoreClass::Machine,
        owner: owner.map(PathBuf::from),
        ..store(id, Ecosystem::Lima, gib, StoreStatus::Present)
    };
    let stores = scan(vec![
        machine("colima.machines", 160, None),
        machine("lima.machines", 20, None),
        machine("lima.machine", 1, Some("/workspace/repo")),
        machine("other.machine", 160, None),
    ]);
    let first = plan(&stores, &stubs.programs(), NOW);
    // A disk beyond its budget and a machine inside a checkout both reach
    // the person, and no program trims either.
    let Decision::Audit { reason } = decision(&first, "colima.machines") else {
        panic!("a large machine is an audit");
    };
    assert!(reason.contains("exceeds its budget"));
    assert_eq!(decision(&first, "lima.machines"), &Decision::Within);
    let Decision::Audit { reason } = decision(&first, "lima.machine") else {
        panic!("a machine inside a checkout is an audit");
    };
    assert!(reason.contains("a checkout holds a virtual machine"));
    // A machine without a budget is no machine within one.
    assert!(matches!(
        decision(&first, "other.machine"),
        Decision::Audit { .. }
    ));
    // A machine that the walk found outside a checkout has the budget too.
    let stray = scan(vec![machine("lima.machine", 160, None)]);
    let second = plan(&stray, &stubs.programs(), NOW);
    assert!(matches!(
        decision(&second, "lima.machine"),
        Decision::Audit { .. }
    ));
}

#[test]
fn a_program_outside_the_search_path_resolves_in_a_version_managers_directory() {
    use suds_core::development::Environment;

    let temp = TempDir::new().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let place = |directory: &str, name: &str, mode: &str| {
        let path = home.join(directory).join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        program(&path, "#!/bin/sh\n", mode);
        path
    };
    let shim = place(".local/share/mise/shims", "pnpm", "755");
    // A later place holds the program too, and the first place wins.
    place(".local/bin", "pnpm", "755");
    // A file that no user may run is no program.
    place(".local/share/mise/shims", "ccache", "644");
    let later = place(".cargo/bin", "ccache", "755");
    place("searched", "docker", "755");
    place(".local/bin", "docker", "755");

    let searched = ("PATH".to_owned(), home.join("searched").into());
    let environment = Environment {
        home: Some(home.clone()),
        variables: [searched].into(),
    };
    let resolution = Programs::resolved(&environment);
    let programs = &resolution.programs;
    assert_eq!(programs.pnpm, shim);
    assert_eq!(programs.ccache, later);
    // The search path resolves the name, so the name stays as it stood.
    assert_eq!(programs.docker, Path::new("docker"));
    assert_eq!(resolution.unread, Vec::<String>::new());

    // A found program starts its own programs from the searched and the known places.
    let search = programs
        .search
        .clone()
        .expect("a program stands beyond the search path");
    let places: Vec<PathBuf> = std::env::split_paths(&search).collect();
    assert_eq!(places[0], home.join("searched"));
    assert!(places.contains(&home.join(".local/share/mise/shims")));
    assert!(!places.contains(&home.join(".asdf/shims")));

    // A directory that refuses a reading stands in the result.
    let closed = home.join(".local/share/mise/shims");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::metadata(closed.join("pnpm")).is_err();
    let resolution = Programs::resolved(&environment);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    // A superuser reads the closed directory, and the search then misses nothing.
    assert_eq!(!resolution.unread.is_empty(), denied);
    if denied {
        assert!(
            resolution.unread[0].contains("mise/shims/"),
            "{:?}",
            resolution.unread
        );
        assert_eq!(resolution.programs.pnpm, home.join(".local/bin/pnpm"));
    }
}

#[test]
fn a_program_beyond_the_search_path_runs_with_the_known_places_on_its_path() {
    let stubs = Stubs::new();
    let found = Programs {
        search: Some(PathBuf::from("/known/bin:/usr/bin")),
        ..stubs.programs()
    };
    let named = Programs {
        search: Some(PathBuf::from("/known/bin")),
        ..Programs::default()
    };
    for (programs, carries) in [(found, true), (named, false)] {
        let present = StoreStatus::Present;
        let scan = scan(vec![store("pnpm.store", Ecosystem::Pnpm, 30, present)]);
        let plan = plan(&scan, &programs, NOW);
        let Decision::Trim { trim } = &plan.entries[0].decision else {
            panic!("the store exceeds its budget");
        };
        let path = trim.environment.iter().find(|(name, _)| name == "PATH");
        assert_eq!(path.is_some(), carries, "{}", trim.display());
    }
}

/// A pip cache in a temporary directory whose `http-v2` is a real directory
/// or a link to a directory outside the store.
fn pip_store(root: &Path, linked: bool) -> PathBuf {
    let store_path = root.join("pip");
    fs::create_dir_all(store_path.join("wheels")).unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("precious"), b"kept").unwrap();
    if linked {
        std::os::unix::fs::symlink(&outside, store_path.join("http-v2")).unwrap();
    } else {
        fs::create_dir_all(store_path.join("http-v2")).unwrap();
    }
    store_path
}

/// The temporary directory's real path. On macOS the system keeps temporary
/// directories beneath a link, and a trim refuses a store beneath one.
fn resolved(temporary: &TempDir) -> PathBuf {
    fs::canonicalize(temporary.path()).unwrap()
}

/// The failure of the pip trim in `report`, after checking that pip never ran.
fn pip_failure(stubs: &Stubs, report: &StoresReport) -> String {
    assert!(!stubs.log().iter().any(|line| line.starts_with("pip ")));
    let pip_trim = report.trims.iter().find(|trim| trim.store == "pip.cache");
    pip_trim.unwrap().failure.clone().unwrap()
}

fn pip_scan(store_path: &Path) -> DevelopmentScan {
    let mut pip = store("pip.cache", Ecosystem::Pip, 11, StoreStatus::Present);
    pip.path = store_path.to_path_buf();
    scan(vec![pip])
}

#[test]
fn keeps_a_pip_cache_whose_purged_directory_is_a_link() {
    let stubs = Stubs::new();
    let temporary = TempDir::new().unwrap();
    let root = resolved(&temporary);
    let store_path = pip_store(&root, true);
    let plan = plan(&pip_scan(&store_path), &stubs.programs(), NOW);

    let Decision::Keep { reason } = decision(&plan, "pip.cache") else {
        panic!("a link in a purged directory keeps the store");
    };
    assert!(reason.contains("http-v2 is a symbolic link"), "{reason}");
}

#[test]
fn a_pip_trim_refuses_a_link_that_appears_after_the_plan() {
    let stubs = Stubs::new();
    let temporary = TempDir::new().unwrap();
    let root = resolved(&temporary);
    let store_path = pip_store(&root, false);
    let plan = plan(&pip_scan(&store_path), &stubs.programs(), NOW);
    let Decision::Trim { trim } = decision(&plan, "pip.cache") else {
        panic!("the store exceeds its budget");
    };
    assert_eq!(trim.unlinked.len(), 4);

    fs::remove_dir(store_path.join("http-v2")).unwrap();
    std::os::unix::fs::symlink(root.join("outside"), store_path.join("http-v2")).unwrap();
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let report = apply(&mut journal, &plan, Authority::Person, &mut |_| Ok(0)).unwrap();

    // The run checks again before the program starts, so pip never runs,
    // while the engine's own trims proceed.
    let failure = pip_failure(&stubs, &report);
    assert!(failure.contains("http-v2 is a symbolic link"), "{failure}");
    assert!(root.join("outside/precious").exists());
}

#[test]
fn a_pip_trim_refuses_a_store_that_became_a_link_after_the_plan() {
    let stubs = Stubs::new();
    let temporary = TempDir::new().unwrap();
    let root = resolved(&temporary);
    let store_path = pip_store(&root, false);
    let plan = plan(&pip_scan(&store_path), &stubs.programs(), NOW);
    assert!(matches!(
        decision(&plan, "pip.cache"),
        Decision::Trim { .. }
    ));

    // A whole cache elsewhere, with ordinary directories, takes the store's place.
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(elsewhere.join("http-v2")).unwrap();
    fs::write(elsewhere.join("http-v2/precious"), b"kept").unwrap();
    fs::remove_dir_all(&store_path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &store_path).unwrap();
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let report = apply(&mut journal, &plan, Authority::Person, &mut |_| Ok(0)).unwrap();

    let failure = pip_failure(&stubs, &report);
    assert!(failure.contains("symbolic link"), "{failure}");
    assert!(elsewhere.join("http-v2/precious").exists());
}

fn outcome<'a>(report: &'a StoresReport, id: &str) -> &'a StoreOutcome {
    report
        .stores
        .iter()
        .find(|store| store.store == id)
        .unwrap_or_else(|| panic!("no outcome {id}"))
}

/// Each store of the plan reads its own state. A program that never started reads apart from one that failed, and
/// a trim that freed nothing reads apart from one that freed space. The stores that no trim touched read apart too.
#[test]
fn reports_each_stores_state_apart() {
    let stubs = Stubs::new();
    let mut programs = stubs.programs();
    programs.conan = stubs.dir.path().join("absent-conan");
    let plan = plan(&every_store(), &programs, NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    // The store of uv keeps its size after its trim, and every other trimmed store meets its budget.
    let report = apply(&mut journal, &plan, Authority::Person, &mut |entry| {
        if entry.id == "uv.cache" {
            Ok(entry.measured_bytes.unwrap())
        } else {
            Ok(entry.budget_bytes.unwrap_or(0))
        }
    })
    .unwrap();

    assert_eq!(report.stores.len(), plan.entries.len());
    let state = |id: &str| outcome(&report, id).state;
    assert_eq!(state("conan.cache"), TrimState::FailedToLaunch);
    // The fixture's directory is no cache of Go, so the eviction refuses before it removes an entry.
    assert_eq!(state("go.build-cache"), TrimState::Blocked);
    assert_eq!(state("pnpm.store"), TrimState::Failed);
    assert_eq!(state("uv.cache"), TrimState::FreedNothing);
    assert_eq!(state("npm.cache"), TrimState::Freed);
    assert_eq!(state("cargo.registry"), TrimState::Unsupported);
    assert_eq!(state(DOCKER_NAMED_VOLUMES), TrimState::Protected);
    let conan = outcome(&report, "conan.cache").reason.clone().unwrap();
    assert!(conan.contains("could not run"), "{conan}");

    // A store that its trim leaves beyond its budget states its deficit. A store that its trim brought within its
    // budget states none, and a failed trim leaves the size unknown, so it states none either.
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.deficit_bytes, Some(11 * GIB - uv.budget_bytes.unwrap()));
    // The fixture's store holds no directory, so its ranking reads as partial.
    assert_eq!(uv.largest_complete, Some(false));
    assert_eq!(outcome(&report, "npm.cache").deficit_bytes, None);
    assert_eq!(outcome(&report, "pnpm.store").deficit_bytes, None);
}

/// A store that stays beyond its budget names its largest entries at its top level, from the largest.
#[test]
fn ranks_the_largest_entries_of_a_store_beyond_its_budget() {
    let stubs = Stubs::new();
    let root = TempDir::new().unwrap();
    let store_dir = root.path().join("uv-cache");
    let mebibyte = 1024 * 1024;
    fs::create_dir_all(store_dir.join("a")).unwrap();
    fs::write(store_dir.join("a").join("wheel"), vec![b'a'; 3 * mebibyte]).unwrap();
    fs::create_dir_all(store_dir.join("b")).unwrap();
    fs::write(store_dir.join("b").join("wheel"), vec![b'b'; mebibyte]).unwrap();
    fs::write(store_dir.join("c.bin"), vec![b'c'; 2 * mebibyte]).unwrap();
    for index in 0..6 {
        fs::write(store_dir.join(format!("small-{index}")), "s").unwrap();
    }
    let report = untrimmed(&stubs, &store_dir);

    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.largest_complete, Some(true));
    assert_eq!(uv.largest.len(), LARGEST_ENTRIES);
    let first: Vec<PathBuf> = uv.largest[..3]
        .iter()
        .map(|entry| entry.path.as_path().to_path_buf())
        .collect();
    assert_eq!(
        first,
        [
            store_dir.join("a"),
            store_dir.join("c.bin"),
            store_dir.join("b")
        ]
    );
}

/// A run that trims no store through a program outside Suds starts none, and each such store reads as not
/// scheduled.
#[test]
fn a_run_without_external_trims_reads_them_as_not_scheduled() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(), &stubs.programs(), NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::StandingApproval,
        &tracker,
        false,
        &mut |entry| Ok(entry.budget_bytes.unwrap_or(0)),
    )
    .unwrap();
    assert!(stubs.log().is_empty(), "{:?}", stubs.log());
    for id in ["pnpm.store", "conan.cache", "uv.cache", DOCKER_IMAGES] {
        let store = outcome(&report, id);
        assert_eq!(store.state, TrimState::NotScheduled, "{id}");
        assert!(store.deficit_bytes.is_some(), "{id}");
    }
}

/// A file that two top-level entries share by a hard link counts once, toward the first of them by name, as the
/// store's own measure counts it.
#[test]
fn a_linked_file_counts_once_in_the_ranking() {
    let stubs = Stubs::new();
    let root = TempDir::new().unwrap();
    let store_dir = root.path().join("uv-cache");
    let mebibyte = 1024 * 1024;
    for name in ["x", "y", "z"] {
        fs::create_dir_all(store_dir.join(name)).unwrap();
    }
    fs::write(store_dir.join("x").join("wheel"), vec![b'x'; 4 * mebibyte]).unwrap();
    fs::hard_link(
        store_dir.join("x").join("wheel"),
        store_dir.join("y").join("wheel"),
    )
    .unwrap();
    fs::write(store_dir.join("z").join("wheel"), vec![b'z'; mebibyte]).unwrap();
    let report = untrimmed(&stubs, &store_dir);
    let ranked: Vec<PathBuf> = outcome(&report, "uv.cache")
        .largest
        .iter()
        .map(|entry| entry.path.as_path().to_path_buf())
        .collect();
    assert_eq!(
        ranked,
        [
            store_dir.join("x"),
            store_dir.join("z"),
            store_dir.join("y")
        ]
    );
}

/// A store that Suds could not examine states no size, and reads as not measured.
#[test]
fn an_unreadable_store_reads_as_not_measured() {
    let stubs = Stubs::new();
    let plan = plan(
        &scan(vec![store(
            "uv.cache",
            Ecosystem::Uv,
            0,
            StoreStatus::Unreadable,
        )]),
        &stubs.programs(),
        NOW,
    );
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let report = apply(&mut journal, &plan, Authority::Person, &mut |_| Ok(0)).unwrap();
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.state, TrimState::NotMeasured);
    assert_eq!(uv.measured_bytes, None);
}

/// The report of a trim that leaves uv's store at `store_dir` as large as before, beyond its budget.
fn untrimmed(stubs: &Stubs, store_dir: &Path) -> StoresReport {
    let mut uv = store("uv.cache", Ecosystem::Uv, 11, StoreStatus::Present);
    uv.path = store_dir.to_path_buf();
    let plan = plan(&scan(vec![uv]), &stubs.programs(), NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    apply(&mut journal, &plan, Authority::Person, &mut |entry| {
        Ok(entry.measured_bytes.unwrap())
    })
    .unwrap()
}

/// The report of Conan's trim through a stand-in at `shims/conan` that prints mise's refusal for the shim of
/// `program` and fails.
fn trim_through_shim(stubs: &Stubs, program_named: &str) -> StoresReport {
    let shims = stubs.dir.path().join("shims");
    fs::create_dir_all(&shims).unwrap();
    let conan = shims.join("conan");
    // prose disable commitment/passive: the script quotes mise's own message, which the adapter must recognize
    let script = format!(
        "#!/bin/sh\necho 'mise ERROR No version is set for shim: {program_named}' >&2\nexit 1\n"
    );
    // prose end
    program(&conan, &script, "755");
    let mut programs = stubs.programs();
    programs.conan = conan;
    let conan_store = store("conan.cache", Ecosystem::Conan, 25, StoreStatus::Present);
    let plan = plan(&scan(vec![conan_store]), &programs, NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    apply(&mut journal, &plan, Authority::Person, &mut |entry| {
        Ok(entry.budget_bytes.unwrap_or(0))
    })
    .unwrap()
}

/// The shim of a version manager that names no version of its program outside a project starts no program, so the
/// trim reads as a program that could not start.
#[test]
fn a_shim_that_starts_no_program_reads_as_a_failed_launch() {
    let stubs = Stubs::new();
    let report = trim_through_shim(&stubs, "conan");
    let conan = outcome(&report, "conan.cache");
    assert_eq!(conan.state, TrimState::FailedToLaunch);
    assert!(
        conan
            .reason
            .as_deref()
            .unwrap()
            .contains("started no program")
    );
}

/// A program that ran and forwarded a refusal of another program's shim reads as a failed run, since the program
/// itself started.
#[test]
fn a_forwarded_shim_refusal_reads_as_a_failed_run() {
    let stubs = Stubs::new();
    let report = trim_through_shim(&stubs, "node");
    assert_eq!(outcome(&report, "conan.cache").state, TrimState::Failed);
}

/// A ranking names the entry that it could not read, and only that entry, with the count of such entries.
#[test]
fn a_ranking_names_the_entry_that_it_could_not_read() {
    use std::os::unix::fs::MetadataExt;
    let stubs = Stubs::new();
    let root = TempDir::new().unwrap();
    let store_dir = root.path().join("uv-cache");
    let locked = store_dir.join("a").join("private");
    fs::create_dir_all(&locked).unwrap();
    fs::create_dir_all(store_dir.join("b")).unwrap();
    fs::write(store_dir.join("b").join("wheel"), "b").unwrap();
    // The superuser reads every directory, so the test holds only for an ordinary user.
    if fs::symlink_metadata(&locked).unwrap().uid() == 0 {
        return;
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let report = untrimmed(&stubs, &store_dir);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.largest_complete, Some(false));
    assert_eq!(uv.ranking_error_count, 1);
    assert_eq!(uv.ranking_errors.len(), 1, "{:?}", uv.ranking_errors);
    let named = uv.ranking_errors[0].contains(&*locked.to_string_lossy());
    assert!(named, "{:?}", uv.ranking_errors);
}
