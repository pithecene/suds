//! Tests of the stores plan and its adapters against stub programs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use suds_core::budget::{Budget, BudgetTracker};
use suds_core::coordination::Mutation;
use suds_core::development::{DevelopmentScan, Ecosystem, Store, StoreClass, StoreStatus};
use suds_core::model::Measure;
use suds_core::organize::journal::{Journal, JournalState, RunKind, RunStatus, read};
use suds_core::reclaim::execute::Authority;
use suds_core::state::Directories;
use suds_core::stores::{
    Budgets, DOCKER_ANONYMOUS_VOLUMES, DOCKER_BUILD_CACHE, DOCKER_IMAGES, DOCKER_NAMED_VOLUMES,
    DOCKER_VOLUMES_IN_USE, Decision, EngineUsage, Inputs, ProgramSelection, Programs, StoreOutcome,
    StoresPlan, StoresReport, TrimState, apply, apply_gated, apply_with_tracker, bind_programs,
    builder_budget_option, measure_after, plan_pending, plan_stores,
};
use tempfile::TempDir;

mod support;
use support::program;

const GIB: u64 = 1024 * 1024 * 1024;

/// The native stand-in for Node, which states its own path as Node does and runs each entry point through the shell.
fn native_node() -> &'static Path {
    static NODE: OnceLock<PathBuf> = OnceLock::new();
    NODE.get_or_init(|| compile_native("node", &[]))
}

/// A native program that prints its arguments, which stands in for a native pnpm whatever name it runs under.
fn native_echo() -> &'static Path {
    static ECHO: OnceLock<PathBuf> = OnceLock::new();
    ECHO.get_or_init(|| compile_native("echo", &["--cfg", "echo"]))
}

/// A native launcher that states the shell as the Node that runs, as a launcher that hands its work to another Node
/// does.
fn native_launcher() -> &'static Path {
    static LAUNCHER: OnceLock<PathBuf> = OnceLock::new();
    LAUNCHER.get_or_init(|| compile_native("launcher", &["--cfg", "launcher"]))
}

/// Compiles `tests/native/node.rs` with `flags`, through the toolchain that builds the tests, into the tests' own
/// directory of temporary files. Each test copies the program, so a run that compiles it again changes no file that a
/// test bound.
fn compile_native(name: &str, flags: &[&str]) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("native");
    fs::create_dir_all(&directory).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/node.rs");
    let beside_cargo = Path::new(env!("CARGO")).with_file_name("rustc");
    let rustc = if beside_cargo.is_file() {
        beside_cargo
    } else {
        PathBuf::from("rustc")
    };
    // Each process compiles to its own file and renames it into place, so two concurrent runs never write one file.
    let staged = directory.join(format!("{name}.{}", std::process::id()));
    let status = Command::new(rustc)
        .args(["--edition", "2024", "-C", "debuginfo=0", "-o"])
        .arg(&staged)
        .args(flags)
        .arg(&source)
        .status()
        .unwrap();
    assert!(status.success(), "could not compile {}", source.display());
    let compiled = directory.join(name);
    fs::rename(&staged, &compiled).unwrap();
    compiled
}

/// The directory of the fixture's stores, by its resolved path, so no link above it reaches a trim. Each test
/// process shares it, and no test writes beneath it.
fn stores_root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stores");
        fs::create_dir_all(&root).unwrap();
        fs::canonicalize(&root).unwrap()
    })
}

/// The fixture's store `id` as a directory that stands, as the scan finds a present store, so a plan binds its
/// identity. npm's cache holds `_cacache`, and pnpm's store holds the layout that the stub of pnpm names.
/// The store `id` of the shared fixture, with the markers that prove its layout, so a trim reaches its program.
fn fixture_store(id: &str) -> PathBuf {
    let path = stores_root().join(id);
    let (directory, file) = match id {
        "npm.cache" => ("_cacache", None),
        "pnpm.store" => ("v10", None),
        "go.module-cache" => ("cache/download", None),
        "pip.cache" => ("http-v2", None),
        "ccache.cache" => ("0", Some("0/CACHEDIR.TAG")),
        "conan.cache" => ("p", Some("p/cache.sqlite3")),
        "uv.cache" => ("archive-v0", Some("CACHEDIR.TAG")),
        _ => ("", None),
    };
    fs::create_dir_all(path.join(directory)).unwrap();
    if let Some(file) = file {
        fs::write(path.join(file), b"").unwrap();
    }
    path
}

/// Copies the native program `native` to `path`, so the file at `path` is the test's alone.
fn copy_native(native: &Path, path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::copy(native, path).unwrap();
}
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
        // A stub reads the fixture's stores and its log from files beside it, so no path enters the script's source.
        // The entry points of npm and pnpm stand in `lib`.
        for place in [dir.path().to_path_buf(), dir.path().join("lib")] {
            fs::create_dir_all(&place).unwrap();
            fs::write(
                place.join("stores-root"),
                stores_root().as_os_str().as_encoded_bytes(),
            )
            .unwrap();
            fs::write(
                place.join("log-path"),
                dir.path().join("log").as_os_str().as_encoded_bytes(),
            )
            .unwrap();
        }
        for name in [
            "go", "pnpm", "ccache", "mise", "docker", "conan", "uv", "pip", "npm", "node",
        ] {
            let status = if name == "pnpm" { 1 } else { 0 };
            // A stub answers the selection's questions without a line in the log: its version, and pnpm's layout.
            let version = match name {
                "conan" => "Conan version 2.0.0",
                "ccache" => "ccache version 4.9.0",
                "npm" => "10.9.0",
                _ => "stub",
            };
            // Each line holds the stub's arguments, the variables that bind
            // it to a fixture store, and its working directory.
            let script = format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; exit 0; fi\nif [ \"$1\" = store ] && [ \"$2\" = path ]; then if [ \"$5\" = --config.use-node-version= ] && [ \"$6\" = --config.update-notifier=false ]; then echo \"$4/v10\"; exit 0; fi; echo 'a layout question without the settings that keep pnpm from fetching' >&2; exit 1; fi\nhere=$(/usr/bin/dirname \"$0\")\nroot=$(/bin/cat \"$here/stores-root\")\nlog=$(/bin/cat \"$here/log-path\")\nvars=$(/usr/bin/env | /usr/bin/grep -E '^(CCACHE_DIR|GOCACHE|GOMODCACHE|MISE_DATA_DIR|CONAN_HOME|UV_CACHE_DIR|PIP_CACHE_DIR|npm_config_cache)=' | while IFS= read -r line; do case \"${{line#*=}}\" in (\"$root\"/*|\"$root\") echo \"$line\";; esac; done | /usr/bin/sort | /usr/bin/tr '\\n' ' ')\nsize=$(/usr/bin/env | /usr/bin/grep -E '^CCACHE_MAXSIZE=' | /usr/bin/tr '\\n' ' ')\necho \"{name} $* | $vars$size| $(pwd)\" >> \"$log\"\necho refused >&2\nexit {status}\n",
            );
            // The stubs of npm and pnpm are JavaScript entry points that the stub of Node runs, as installations hold them.
            match name {
                // A native program stands in for Node: it states its own path, and the shell runs an entry point
                // as Node runs one.
                "node" => copy_native(native_node(), &dir.path().join(name)),
                "pnpm" | "npm" => {
                    let entry = dir.path().join("lib").join(format!("{name}.cjs"));
                    fs::create_dir_all(entry.parent().unwrap()).unwrap();
                    program(&entry, &script, "755");
                    std::os::unix::fs::symlink(&entry, dir.path().join(name)).unwrap();
                }
                _ => program(&dir.path().join(name), &script, "755"),
            }
        }
        fs::create_dir_all(dir.path().join("pnpm.store/v10")).unwrap();
        Stubs { dir }
    }

    /// The stubs' pnpm store, which holds the layout `v10` that the stub of pnpm names. Its path resolves to itself,
    /// so the check of the store's links passes.
    fn pnpm_store(&self) -> PathBuf {
        fs::canonicalize(self.dir.path())
            .unwrap()
            .join("pnpm.store")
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
            node: stub("node"),
            // The stubs' own directory is their search path, and their script names each system program by its
            // path, so no host's system directory, which may hold a Node, takes part in a test.
            search: Some(self.dir.path().to_path_buf()),
            // A plan of the stubs names no qualified program, so a test that reaches a command qualifies it itself.
            excluding_readers: Vec::new(),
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
            fixture_store(id)
        },
        status,
        measure: Measure {
            allocated_bytes: gib * GIB,
            newest_modified: Some("2026-01-01T00:00:00Z".to_owned()),
            ..Measure::default()
        },
        owner: None,
        identity: None,
        marker_identity: None,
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

/// Every store of the fixture, with the pnpm store in the stubs' own directory, so its layout stands.
fn every_store(stubs: &Stubs) -> DevelopmentScan {
    let present = StoreStatus::Present;
    let mut scanned = scan(vec![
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
    ]);
    for store in &mut scanned.stores {
        if store.id == "pnpm.store" {
            store.path = stubs.pnpm_store();
        }
    }
    scanned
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

/// The device and inode of the directory at `path`, where one stands.
fn directory_identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.is_dir())
        .map(|metadata| (metadata.dev(), metadata.ino()))
}

/// A plan of `scan` at `now`, before the binding of its programs. As the scan does, the plan records the identity
/// of each store directory that stands, and of npm's marker, where a test sets none itself.
fn plan_unbound(scan: &DevelopmentScan, programs: &Programs, now: i64) -> StoresPlan {
    let mut scan = scan.clone();
    for store in &mut scan.stores {
        if store.identity.is_none() {
            store.identity = directory_identity(&store.path);
        }
        if store.marker_identity.is_none() && store.id == "npm.cache" {
            store.marker_identity = directory_identity(&store.path.join("_cacache"));
        }
    }
    let scan = &scan;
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

/// A bound plan of one present store of `gib` GiB.
fn plan_one(programs: &Programs, id: &str, ecosystem: Ecosystem, gib: u64) -> StoresPlan {
    let present = StoreStatus::Present;
    plan(
        &scan(vec![store(id, ecosystem, gib, present)]),
        programs,
        NOW,
    )
}

/// A plan of `scan`, bound to its programs as the command binds it, since a run starts only a bound program. Each stub
/// stands for an adapter that proves that no other process reads what it removes, so the tests of each adapter's
/// command reach the command past the boundary, which refuses every trim of a real program.
fn plan(scan: &DevelopmentScan, programs: &Programs, now: i64) -> StoresPlan {
    let mut plan = plan_unbound(scan, programs, now);
    bind_programs(&mut plan, programs);
    admit_readers(&mut plan);
    plan
}

/// Marks each trim of `plan` as one whose program excludes the store's readers, as a qualified adapter would.
fn admit_readers(plan: &mut StoresPlan) {
    for entry in &mut plan.entries {
        if let Decision::Trim { trim } = &mut entry.decision {
            trim.excludes_readers = true;
        }
    }
}

/// A state directory of its own and the process's environment, which the boundary of every mutation reads.
struct BoundaryState {
    _dir: TempDir,
    directories: Directories,
    environment: suds_core::development::Environment,
}

impl BoundaryState {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let directories = Directories {
            state: dir.path().to_path_buf(),
            config: dir.path().to_path_buf(),
        };
        BoundaryState {
            _dir: dir,
            directories,
            environment: suds_core::development::Environment::of_process(),
        }
    }

    fn boundary(&self) -> suds_core::stores::Boundary<'_> {
        suds_core::stores::Boundary {
            directories: &self.directories,
            environment: &self.environment,
        }
    }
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
    let plan = plan(&every_store(&stubs), &stubs.programs(), NOW);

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
    let plan = plan(&every_store(&stubs), &stubs.programs(), NOW);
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
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |entry| Ok(entry.budget_bytes.unwrap_or(0)),
    )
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
    let busy = plan(&every_store(&stubs), &stubs.programs(), just_after);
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
fn keeps_a_build_cache_inside_a_checkout_and_blocks_one_that_it_cannot_read() {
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
        Decision::Blocked { .. }
    ));
}

#[test]
fn runs_each_program_with_its_exact_arguments_and_journals_each_trim() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(&stubs), &stubs.programs(), NOW);
    let journal_dir = stubs.dir.path().join("journal");
    let mut journal = Journal::open(&journal_dir).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |entry| Ok(entry.budget_bytes.unwrap_or(0)),
    )
    .unwrap();
    drop(journal);

    // Each command names the store that the plan measured, through an
    // argument or a variable, and runs in the root directory.
    let stores = stores_root().display();
    let cache_budget = 10 * GIB;
    assert_eq!(
        stubs.log(),
        [
            format!("go clean -modcache | GOMODCACHE={stores}/go.module-cache | /"),
            format!(
                "pnpm store prune --store-dir {} --config.use-node-version= --config.update-notifier=false | | /",
                stubs.pnpm_store().display()
            ),
            format!(
                "ccache --cleanup | CCACHE_DIR={stores}/ccache.cache CCACHE_MAXSIZE=10485760Ki | /"
            ),
            format!("mise prune --yes | MISE_DATA_DIR={stores} | /"),
            format!("conan cache clean * --build --temp | CONAN_HOME={stores}/conan.cache | /"),
            format!("uv cache prune | UV_CACHE_DIR={stores}/uv.cache | /"),
            format!("pip cache purge | PIP_CACHE_DIR={stores}/pip.cache | /"),
            format!("npm cache clean --force | npm_config_cache={stores}/npm.cache | /"),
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
        let go = stubs.programs().go;
        format!(
            "GOMODCACHE={stores}/go.module-cache PATH={} {} clean -modcache",
            stubs.dir.path().display(),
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
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\ntest -d \"$2\" && echo found > \"{}\"\n",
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
    apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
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
        search: Some(PathBuf::from("/known/bin")),
        ..stubs.programs()
    };
    let present = StoreStatus::Present;
    let scanned = scan(vec![store("uv.cache", Ecosystem::Uv, 30, present)]);
    let plan_found = plan(&scanned, &found, NOW);
    let Decision::Trim { trim } = &plan_found.entries[0].decision else {
        panic!("the store exceeds its budget");
    };
    let path = trim.environment.iter().find(|(name, _)| name == "PATH");
    assert!(path.is_some(), "{}", trim.display());
    // A program that no search finds blocks its trim, so no search path of its own matters.
    let named = Programs {
        search: Some(PathBuf::from("/known/bin")),
        ..Programs::default()
    };
    let plan_named = plan(&scanned, &named, NOW);
    assert!(matches!(
        &plan_named.entries[0].decision,
        Decision::Unavailable { reason } if reason.contains("no program")
    ));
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
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();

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
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();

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
    // No Conan stands anywhere, and no mise lists one either.
    programs.conan = stubs.dir.path().join("absent-conan");
    programs.mise = stubs.dir.path().join("absent-mise");
    // A program whose interpreter no longer exists stands for the plan and cannot start at the run.
    programs.go = stubs.dir.path().join("go-broken");
    program(&programs.go, "#!/nonexistent/interpreter\n", "755");
    let plan = plan(&every_store(&stubs), &programs, NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    // The store of uv keeps its size after its trim, and every other trimmed store meets its budget.
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |entry| {
            if entry.id == "uv.cache" {
                Ok(entry.measured_bytes.unwrap())
            } else {
                Ok(entry.budget_bytes.unwrap_or(0))
            }
        },
    )
    .unwrap();

    assert_eq!(report.stores.len(), plan.entries.len());
    let state = |id: &str| outcome(&report, id).state;
    // No installed Conan exists, so the store keeps its measure and reads as a store that no tool can maintain.
    assert_eq!(state("conan.cache"), TrimState::Unsupported);
    assert_eq!(state("go.module-cache"), TrimState::FailedToLaunch);
    // The fixture's directory is no cache of Go, so the eviction refuses before it removes an entry.
    assert_eq!(state("go.build-cache"), TrimState::Blocked);
    assert_eq!(state("pnpm.store"), TrimState::Failed);
    assert_eq!(state("uv.cache"), TrimState::FreedNothing);
    assert_eq!(state("npm.cache"), TrimState::Freed);
    assert_eq!(state("cargo.registry"), TrimState::Unsupported);
    assert_eq!(state(DOCKER_NAMED_VOLUMES), TrimState::Protected);
    let conan = outcome(&report, "conan.cache").reason.clone().unwrap();
    assert!(conan.contains("no program"), "{conan}");
    let go = outcome(&report, "go.module-cache").reason.clone().unwrap();
    assert!(go.contains("could not run"), "{go}");

    // A store that its trim leaves beyond its budget states its deficit. A store that its trim brought within its
    // budget states none, and a failed trim leaves the size unknown, so it states none either.
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.deficit_bytes, Some(11 * GIB - uv.budget_bytes.unwrap()));
    assert_eq!(outcome(&report, "npm.cache").deficit_bytes, None);
    assert_eq!(outcome(&report, "pnpm.store").deficit_bytes, None);
    // A trim that never started left the store as the plan measured it, so the plan's measure states its deficit.
    for id in ["conan.cache", "go.build-cache"] {
        let store = outcome(&report, id);
        let beyond = store.measured_bytes.unwrap() - store.budget_bytes.unwrap();
        assert_eq!(store.deficit_bytes, Some(beyond), "{id}");
    }
}

/// A Go cache that the eviction's check cannot read blocks the eviction in the plan, and the run reads it as
/// blocked with its deficit, not as a store without a trim.
#[test]
fn a_failed_check_of_an_eviction_reads_as_blocked() {
    let stubs = Stubs::new();
    let mut absent = scan(vec![store(
        "go.build-cache",
        Ecosystem::Go,
        82,
        StoreStatus::Present,
    )]);
    absent.stores[0].path = PathBuf::from("/stores/absent");
    let plan = plan(&absent, &stubs.programs(), NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    let go = outcome(&report, "go.build-cache");
    assert_eq!(go.state, TrimState::Blocked);
    assert_eq!(go.deficit_bytes, Some(82 * GIB - go.budget_bytes.unwrap()));
}

/// A run that trims no store through a program outside Suds starts none, and each such store reads as not
/// scheduled.
#[test]
fn a_run_without_external_trims_reads_them_as_not_scheduled() {
    let stubs = Stubs::new();
    let plan = plan(&every_store(&stubs), &stubs.programs(), NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let gate_state = BoundaryState::new();
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::StandingApproval,
        &tracker,
        false,
        &gate_state.boundary(),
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
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.state, TrimState::NotMeasured);
    assert_eq!(uv.measured_bytes, None);
}

/// The report of Conan's trim through a stand-in at `shims/conan` that prints mise's refusal for the shim of
/// `program` and fails.
fn trim_through_shim(stubs: &Stubs, program_named: &str) -> StoresReport {
    let shims = stubs.dir.path().join("shims");
    fs::create_dir_all(&shims).unwrap();
    let conan = shims.join("conan");
    // prose disable commitment/passive: the script quotes mise's own message, which the adapter must recognize
    // The stub answers the selection's question, as a project's Conan would, and refuses the trim itself.
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'Conan version 2.0.0'\n  exit 0\nfi\necho 'mise ERROR No version is set for shim: {program_named}' >&2\nexit 1\n"
    );
    // prose end
    program(&conan, &script, "755");
    let mut programs = stubs.programs();
    programs.conan = conan;
    let conan_store = store("conan.cache", Ecosystem::Conan, 25, StoreStatus::Present);
    let plan = plan(&scan(vec![conan_store]), &programs, NOW);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |entry| Ok(entry.budget_bytes.unwrap_or(0)),
    )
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

/// A trim that the run's budget stopped before its program started leaves the store as the plan measured it, so the
/// store keeps the plan's deficit, and no program runs.
#[test]
fn a_trim_stopped_before_its_program_keeps_the_plans_deficit() {
    let stubs = Stubs::new();
    let uv = store("uv.cache", Ecosystem::Uv, 25, StoreStatus::Present);
    let plan = plan(&scan(vec![uv]), &stubs.programs(), NOW);
    let budget = Budget::default();
    budget
        .cancel
        .store(true, std::sync::atomic::Ordering::Release);
    let tracker = Arc::new(BudgetTracker::new(budget));
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let gate_state = BoundaryState::new();
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::Person,
        &tracker,
        true,
        &gate_state.boundary(),
        &mut |_| Ok(0),
    )
    .unwrap();
    assert!(stubs.log().is_empty(), "{:?}", stubs.log());
    let uv = outcome(&report, "uv.cache");
    assert_eq!(uv.state, TrimState::Stopped);
    assert_eq!(uv.deficit_bytes, Some(25 * GIB - uv.budget_bytes.unwrap()));
}

/// A disposable installation of mise: a program that prints a fixed listing of versions and of their programs and
/// logs each call, shims that link to it, and installed versions of stub programs. No test installs a tool.
struct FakeMise {
    dir: TempDir,
}

/// One version that the fake mise lists: its tool, its version, its directory, whether the global configuration
/// names it, and whether mise installed it.
struct Listed<'a> {
    tool: &'a str,
    version: &'a str,
    path: &'a Path,
    configured: bool,
    installed: bool,
}

fn listed<'a>(tool: &'a str, version: &'a str, path: &'a Path, configured: bool) -> Listed<'a> {
    Listed {
        tool,
        version,
        path,
        configured,
        installed: true,
    }
}

impl FakeMise {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for directory in ["bin", "shims", "installs", "ambient", "store", "elsewhere"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        fs::write(root.join("listing.json"), "{}").unwrap();
        fs::write(root.join("exported.json"), "[]").unwrap();
        // Run through a shim, mise names no version outside a project and refuses, like the real shim.
        let script = format!(
            "#!/bin/sh\nname=$(basename \"$0\")\nif [ \"$name\" != mise ]; then echo \"mise ERROR No version is set for shim: $name\" >&2; exit 1; fi\necho \"$MISE_OFFLINE $*\" >> \"{root}/calls\"\nif [ \"$1\" = bin-paths ] && [ -f \"{root}/without-json\" ]; then echo \"error: unexpected argument '--json' found\" >&2; exit 2; fi\nif [ \"$1\" = ls ]; then cat \"{root}/listing.json\"; else cat \"{root}/exported.json\"; fi\n",
            root = root.display()
        );
        program(&root.join("bin/mise"), &script, "755");
        FakeMise { dir }
    }

    fn root(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).unwrap()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root().join("log")).unwrap_or_default()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.root().join("calls")).unwrap_or_default()
    }

    /// A shim of mise under `name`.
    fn shim(&self, name: &str) -> PathBuf {
        let shim = self.root().join("shims").join(name);
        if fs::symlink_metadata(&shim).is_err() {
            std::os::unix::fs::symlink(self.root().join("bin/mise"), &shim).unwrap();
        }
        shim
    }

    /// Installs `script` as `name` in `place` of the installation of `tool` at `version`, and returns the
    /// installation's directory.
    fn install(&self, tool: &str, version: &str, place: &str, name: &str, script: &str) -> PathBuf {
        let installation = self.root().join("installs").join(tool).join(version);
        fs::create_dir_all(installation.join(place)).unwrap();
        program(&installation.join(place).join(name), script, "755");
        installation
    }

    /// States which versions mise lists, and as their programs each file in the `bin` directory or at the top of an
    /// installed version.
    fn list(&self, entries: &[Listed<'_>]) {
        let mut tools: std::collections::BTreeMap<String, Vec<serde_json::Value>> =
            std::collections::BTreeMap::new();
        let mut exported = Vec::new();
        for entry in entries {
            // As mise does, a configured version names its configuration file, and only an installed one is active.
            let mut row = serde_json::json!({
                "version": entry.version,
                "install_path": entry.path,
                "installed": entry.installed,
                "active": entry.configured && entry.installed,
            });
            if entry.configured {
                row["source"] =
                    serde_json::json!({"type": "mise.toml", "path": "/home/config.toml"});
            }
            tools.entry(entry.tool.to_owned()).or_default().push(row);
            if !entry.installed {
                continue;
            }
            for place in [entry.path.join("bin"), entry.path.to_path_buf()] {
                let Ok(children) = fs::read_dir(&place) else {
                    continue;
                };
                for child in children {
                    let child = child.unwrap().path();
                    if child.is_file() {
                        exported.push(serde_json::json!({
                            "name": child.file_name().unwrap().to_str().unwrap(),
                            "path": child,
                            "symlink": false,
                        }));
                    }
                }
            }
        }
        fs::write(
            self.root().join("listing.json"),
            serde_json::to_string(&tools).unwrap(),
        )
        .unwrap();
        fs::write(
            self.root().join("exported.json"),
            serde_json::to_string(&exported).unwrap(),
        )
        .unwrap();
    }

    /// Installs `script` as the JavaScript entry point `name` in `place` of the installation of `tool` at `version`,
    /// a link to the script in the installation's `lib`, and returns the installation's directory. The fixture's Node
    /// runs a script through the shell.
    fn entry(&self, tool: &str, version: &str, place: &str, name: &str, script: &str) -> PathBuf {
        let installation = self.root().join("installs").join(tool).join(version);
        let script_path = installation.join("lib").join(format!("{name}.cjs"));
        fs::create_dir_all(script_path.parent().unwrap()).unwrap();
        fs::create_dir_all(installation.join(place)).unwrap();
        program(&script_path, script, "755");
        std::os::unix::fs::symlink(&script_path, installation.join(place).join(name)).unwrap();
        installation
    }

    /// A Node at `path`: a copy of the native stand-in, which states its own path and runs an entry point through
    /// the shell.
    fn node(&self, path: &Path) {
        self.node_from(path, native_node());
    }

    /// A Node at `path` that copies the native program `native`.
    fn node_from(&self, path: &Path, native: &Path) {
        copy_native(native, path);
    }

    /// A pnpm entry point that keeps its packages in the store's directory `layout`, and logs each other command.
    fn pnpm(&self, version: &str, layout: &str) -> PathBuf {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = store ] && [ \"$2\" = path ]; then if [ \"$5\" = --config.use-node-version= ] && [ \"$6\" = --config.update-notifier=false ]; then echo \"$4/{layout}\"; exit 0; fi; echo 'a layout question without the settings that keep pnpm from fetching' >&2; exit 1; fi\necho \"pnpm {version} $*\" >> \"{}\"\n",
            self.root().join("log").display()
        );
        self.entry("pnpm", version, "", "pnpm", &script)
    }

    /// Applies `plan` with a journal of its own, and returns the outcome of the pnpm store.
    fn apply(&self, stubs: &Stubs, plan: &StoresPlan, journal: &str) -> StoreOutcome {
        let mut journal = Journal::open(&stubs.dir.path().join(journal)).unwrap();
        let report = apply(
            &mut journal,
            plan,
            Authority::Person,
            &mut coordinated().mutation,
            &suds_core::development::Environment::of_process(),
            &mut |_| Ok(0),
        )
        .unwrap();
        outcome(&report, "pnpm.store").clone()
    }

    /// The programs of a run whose search path holds the fixture's ambient directory alone. The stubs need only the
    /// shell's own commands, so no host's system directory, which may hold a Node, takes part in a test.
    fn programs(&self, stubs: &Stubs) -> Programs {
        Programs {
            pnpm: self.shim("pnpm"),
            mise: self.root().join("bin/mise"),
            search: Some(self.root().join("ambient")),
            ..stubs.programs()
        }
    }

    /// A plan for a pnpm store of 30 GiB in the fixture's store directory, whose program the plan binds.
    fn plan_pnpm(&self, programs: &Programs) -> StoresPlan {
        let mut scanned = scan(vec![store(
            "pnpm.store",
            Ecosystem::Pnpm,
            30,
            StoreStatus::Present,
        )]);
        scanned.stores[0].path = self.root().join("store");
        plan(&scanned, programs, NOW)
    }
}

fn trim_of_plan<'a>(plan: &'a StoresPlan, id: &str) -> &'a suds_core::stores::Trim {
    match decision(plan, id) {
        Decision::Trim { trim } => trim,
        other => panic!("{id} plans no trim: {other:?}"),
    }
}

/// The program that the plan selects for the trim of `id`: the entry point that Node runs, or the program itself,
/// by the path that the selection found.
fn bound_program(plan: &StoresPlan, id: &str) -> PathBuf {
    let trim = trim_of_plan(plan, id);
    match &trim.entry {
        Some(_) => trim.bound[1].lookup.as_path().to_path_buf(),
        None => trim.bound[0].path.as_path().to_path_buf(),
    }
}

fn blocked_reason(plan: &StoresPlan, id: &str) -> String {
    match decision(plan, id) {
        Decision::Blocked { reason } => reason.clone(),
        other => panic!("{id} reads as no block: {other:?}"),
    }
}

/// A shim that names no version outside a project runs the sole installed version that handles the store, from
/// the installation's own path, and the apply runs that file. Each call to mise runs offline.
#[test]
fn a_shim_without_a_version_runs_the_sole_compatible_installation() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = mise.programs(&stubs);
    let refusal = std::process::Command::new(&programs.pnpm)
        .arg("--version")
        .output()
        .unwrap();
    assert!(!refusal.status.success());
    let plan = mise.plan_pnpm(&programs);
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert_eq!(
        bound_program(&plan, "pnpm.store"),
        installation.join("pnpm")
    );
    // The stubs' Node runs the entry point, and the plan binds both.
    assert_eq!(trim.bound.len(), 2);
    assert_eq!(trim.bound[0].lookup.as_path(), stubs.programs().node);
    // The plan shows the exact entry file that Node runs.
    assert!(
        trim.display()
            .contains(&installation.join("lib/pnpm.cjs").display().to_string())
    );
    assert!(mise.calls().contains("1 ls --json"), "{}", mise.calls());
    assert!(
        mise.calls().contains("1 bin-paths --json pnpm@12.15.0"),
        "{}",
        mise.calls()
    );

    mise.apply(&stubs, &plan, "journal");
    assert!(
        mise.log().contains("pnpm 12.15.0 store prune"),
        "{}",
        mise.log()
    );
}

/// A sole installed version that cannot read the store's layout blocks the trim with its reason.
#[test]
fn a_sole_incompatible_version_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let script = "#!/bin/sh\necho 'Conan version 1.66.0'\n";
    let installation = mise.install("conan", "1.66.0", "bin", "conan", script);
    mise.list(&[listed("conan", "1.66.0", &installation, false)]);
    let programs = Programs {
        conan: mise.shim("conan"),
        ..mise.programs(&stubs)
    };
    let plan = plan_one(&programs, "conan.cache", Ecosystem::Conan, 25);
    let reason = blocked_reason(&plan, "conan.cache");
    assert!(reason.contains("only Conan 2"), "{reason}");
}

/// Of two installed versions, the newest that handles the store's actual layout serves it, although a newer one
/// stands beside it.
#[test]
fn two_versions_serve_the_layout_that_the_store_holds() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let older = mise.pnpm("10.28.2", "v10");
    let newer = mise.pnpm("12.15.0", "v11");
    mise.list(&[
        listed("pnpm", "10.28.2", &older, false),
        listed("pnpm", "12.15.0", &newer, false),
    ]);
    let programs = mise.programs(&stubs);
    fs::create_dir(mise.root().join("store/v10")).unwrap();
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(bound_program(&plan, "pnpm.store"), older.join("pnpm"));

    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(bound_program(&plan, "pnpm.store"), newer.join("pnpm"));
}

/// A configuration that moves the layout moves the program's own answer, so a version that would handle the store
/// under another configuration cannot serve it.
#[test]
fn a_configuration_that_changes_the_layout_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    // The stub reads its layout from a configuration beside the store, through the shell alone.
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = store ]; then read -r layout < \"{}\"; echo \"$4/$layout\"; exit 0; fi\n",
        mise.root().join("rc").display()
    );
    let installation = mise.entry("pnpm", "12.15.0", "", "pnpm", &script);
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = mise.programs(&stubs);
    fs::write(mise.root().join("rc"), "v11\n").unwrap();
    assert!(matches!(
        decision(&mise.plan_pnpm(&programs), "pnpm.store"),
        Decision::Trim { .. }
    ));
    fs::write(mise.root().join("rc"), "v12\n").unwrap();
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(reason.contains("v12"), "{reason}");
}

/// A layout's directory that links to another place stands outside the store, so no version serves it.
#[test]
fn a_layout_that_links_outside_the_store_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    std::os::unix::fs::symlink(mise.root().join("elsewhere"), mise.root().join("store/v11"))
        .unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("lacks"), "{reason}");
}

/// A version that mise's global configuration names is the operator's selection, so a trim that it cannot serve
/// stays blocked, and Suds selects no other version in its place. A named version that mise has not installed blocks
/// the trim too.
#[test]
fn a_globally_named_version_that_cannot_serve_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let named = mise.pnpm("10.28.2", "v10");
    let newer = mise.pnpm("12.15.0", "v11");
    mise.list(&[
        listed("pnpm", "10.28.2", &named, true),
        listed("pnpm", "12.15.0", &newer, false),
    ]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("global configuration"), "{reason}");

    let missing = mise.root().join("installs/pnpm/9.0.0");
    mise.list(&[
        Listed {
            installed: false,
            ..listed("aqua:pnpm/pnpm", "9.0.0", &missing, true)
        },
        listed("pnpm", "12.15.0", &newer, false),
    ]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("has not installed"), "{reason}");
}

/// A proxy of Corepack in Node's installation may download pnpm, so the selection takes no such proxy.
#[test]
fn a_proxy_of_corepack_serves_no_store() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let node = mise.install("node", "24.22.1", "bin", "node", "#!/bin/sh\nexit 0\n");
    let proxy = node.join("lib/node_modules/corepack/dist");
    fs::create_dir_all(&proxy).unwrap();
    program(&proxy.join("pnpm.js"), "#!/bin/sh\nexit 0\n", "755");
    std::os::unix::fs::symlink(proxy.join("pnpm.js"), node.join("bin/pnpm")).unwrap();
    mise.list(&[listed("node", "24.22.1", &node, false)]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("Corepack"), "{reason}");
}

/// A configured installation whose tool bears another name may export pnpm twice: once as a proxy of Corepack and
/// once as an entry point without a Node. The proxy's refusal stays with the installation, so the store reads as
/// blocked rather than as lacking a tool.
#[test]
fn a_configured_bundle_keeps_the_refusal_of_each_export() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let bundle = mise.entry("bundle", "1.0.0", "", "pnpm", script);
    let proxy = bundle.join("corepack/dist");
    fs::create_dir_all(&proxy).unwrap();
    program(&proxy.join("pnpm.js"), "#!/bin/sh\nexit 0\n", "755");
    fs::create_dir_all(bundle.join("bin")).unwrap();
    std::os::unix::fs::symlink(proxy.join("pnpm.js"), bundle.join("bin/pnpm")).unwrap();
    mise.list(&[listed("bundle", "1.0.0", &bundle, true)]);
    let programs = Programs {
        node: PathBuf::from("absent-node"),
        ..mise.programs(&stubs)
    };
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(reason.contains("Corepack"), "{reason}");
}

/// An npm store that stands proves npm's layout only through a directory `_cacache`, so a store without one, or with a
/// file in its place, binds no trim.
#[test]
fn an_npm_store_without_a_cache_directory_binds_no_trim() {
    let stubs = Stubs::new();
    let store_path = stubs.dir.path().join("npm-store");
    fs::create_dir_all(&store_path).unwrap();
    let plan_of = |path: &Path| {
        let mut scanned = scan(vec![store(
            "npm.cache",
            Ecosystem::Npm,
            30,
            StoreStatus::Present,
        )]);
        scanned.stores[0].path = path.to_path_buf();
        plan(&scanned, &stubs.programs(), NOW)
    };
    let reason = blocked_reason(&plan_of(&store_path), "npm.cache");
    assert!(
        reason.contains("is not the directory that the scan found as npm's marker"),
        "{reason}"
    );
    fs::write(store_path.join("_cacache"), "").unwrap();
    let reason = blocked_reason(&plan_of(&store_path), "npm.cache");
    assert!(reason.contains("_cacache"), "{reason}");
}

/// A store that the scan found no directory of binds no trim, since its program could create the store.
#[test]
fn a_store_without_a_directory_binds_no_trim() {
    let stubs = Stubs::new();
    let mut scanned = scan(vec![store(
        "npm.cache",
        Ecosystem::Npm,
        30,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path = stubs.dir.path().join("never-made");
    let reason = blocked_reason(&plan(&scanned, &stubs.programs(), NOW), "npm.cache");
    assert!(
        reason.contains("the scan recorded no identity of it"),
        "{reason}"
    );
}

/// A Go build cache that is not the directory whose identity the scan recorded plans no eviction, since the
/// eviction would bind whatever directory stands there now.
#[test]
fn a_go_cache_without_the_scans_identity_plans_no_eviction() {
    let stubs = Stubs::new();
    let cache = stubs.dir.path().join("go-build");
    fs::create_dir_all(&cache).unwrap();
    let mut scanned = scan(vec![store(
        "go.build-cache",
        Ecosystem::Go,
        30,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path = cache;
    scanned.stores[0].identity = Some((0, 0));
    let reason = blocked_reason(&plan(&scanned, &stubs.programs(), NOW), "go.build-cache");
    assert!(
        reason.contains("not the directory that the scan measured"),
        "{reason}"
    );
}

/// A Go build cache whose identity the scan could not record plans no eviction, although the directory stands.
#[test]
fn a_go_cache_without_a_recorded_identity_plans_no_eviction() {
    let stubs = Stubs::new();
    let cache = stubs.dir.path().join("go-build");
    fs::create_dir_all(&cache).unwrap();
    let mut scanned = scan(vec![store(
        "go.build-cache",
        Ecosystem::Go,
        30,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path = cache;
    let budgets = Budgets::default();
    let engine = engine();
    let programs = stubs.programs();
    let planned = plan_stores(
        &scanned,
        &Inputs {
            budgets: &budgets,
            programs: &programs,
            engine: &engine,
            builder_budget_option: "--keep-storage",
            idle_seconds: 3600,
            now: NOW,
        },
    );
    let reason = blocked_reason(&planned, "go.build-cache");
    assert!(reason.contains("recorded no identity"), "{reason}");
}

/// An earlier mise offers no `bin-paths --json`, so the selection cannot name the programs that mise installed. It
/// states that need rather than guess a directory, and no trim runs.
#[test]
fn an_earlier_mise_without_json_programs_states_what_it_needs() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    fs::write(mise.root().join("without-json"), "").unwrap();
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let reason = match decision(&plan, "pnpm.store") {
        Decision::Blocked { reason } | Decision::Unavailable { reason } => reason.clone(),
        other => panic!("pnpm.store reads as no refusal: {other:?}"),
    };
    assert!(reason.contains("offers no `bin-paths --json`"), "{reason}");
    // The selection asked once with `--json` and tried no plain call after it.
    let calls = mise.calls();
    let bin_paths: Vec<&str> = calls
        .lines()
        .filter(|call| call.contains("bin-paths"))
        .collect();
    assert_eq!(bin_paths.len(), 1, "{calls}");
    assert!(bin_paths[0].contains("bin-paths --json"), "{calls}");
}

/// One selection lists an earlier mise once, so a second program that a shim of the same mise supplies takes the
/// same refusal without asking mise again.
#[test]
fn one_selection_lists_an_earlier_mise_once() {
    let mise = FakeMise::new();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    fs::write(mise.root().join("without-json"), "").unwrap();
    let stubs = Stubs::new();
    let programs = mise.programs(&stubs);
    let mut selection = ProgramSelection::new(&programs);
    for program in [mise.shim("pnpm"), mise.shim("docker")] {
        assert!(
            selection.resolve(&program).is_err(),
            "{}",
            program.display()
        );
    }
    let calls = mise.calls();
    let listings = calls.lines().filter(|call| call.contains(" ls ")).count();
    assert_eq!(listings, 1, "{calls}");
}

/// An installation that disappears after the plan refuses the trim, and no program runs.
#[test]
fn an_installation_that_disappears_refuses_the_trim() {
    let (stubs, mise, installation, plan) = one_pnpm_plan();
    fs::remove_dir_all(&installation).unwrap();
    let pnpm = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm.state, TrimState::Blocked);
    assert!(
        pnpm.reason.as_deref().unwrap().contains("no longer exists"),
        "{pnpm:?}"
    );
    assert_eq!(mise.log(), "");
}

/// A program that no version manager installed keeps the file that the search found, without a call to mise, and
/// another file in its place after the plan refuses the trim. A link to a shim of mise is a shim too.
#[test]
fn a_program_outside_mise_keeps_its_file_and_refuses_a_replacement() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let plain = mise.root().join("ambient/pnpm");
    let answers = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let script = mise.root().join("ambient-lib/pnpm.cjs");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    program(&script, answers, "755");
    std::os::unix::fs::symlink(&script, &plain).unwrap();
    let programs = Programs {
        pnpm: PathBuf::from("pnpm"),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(bound_program(&plan, "pnpm.store"), plain);
    assert_eq!(mise.calls(), "");

    fs::remove_file(&script).unwrap();
    program(&script, answers, "755");
    let pnpm = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm.state, TrimState::Blocked);
    assert!(
        pnpm.reason.as_deref().unwrap().contains("another file"),
        "{pnpm:?}"
    );

    fs::remove_file(&plain).unwrap();
    std::os::unix::fs::symlink(mise.shim("pnpm"), &plain).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(
        bound_program(&plan, "pnpm.store"),
        installation.join("pnpm")
    );
}

/// A program that no search finds blocks the trim, so a program that appears after the plan never runs unbound.
/// A shim whose mise no longer exists names no program either.
#[test]
fn a_program_that_no_search_finds_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let programs = mise.programs(&stubs);
    fs::remove_file(mise.root().join("bin/mise")).unwrap();
    let plan = mise.plan_pnpm(&programs);
    let reason = match decision(&plan, "pnpm.store") {
        Decision::Unavailable { reason } => reason.clone(),
        other => panic!("pnpm.store reads as available: {other:?}"),
    };
    assert!(reason.contains("no program"), "{reason}");
}

/// Docker's shim that names no version outside a project resolves to the installation that mise exports, wherever
/// the installation keeps the program.
#[test]
fn a_shim_of_docker_resolves_to_its_installation() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let installation = mise.install(
        "aqua-docker-cli",
        "29.9.2",
        "docker",
        "docker",
        "#!/bin/sh\n",
    );
    mise.list(&[listed("aqua:docker/cli", "29.9.2", &installation, false)]);
    // The fixture exports what stands in `bin` or at the top, so the test states the program's own place.
    let exported = serde_json::json!([{"name": "docker", "path": installation.join("docker/docker"), "symlink": false}]);
    fs::write(mise.root().join("exported.json"), exported.to_string()).unwrap();
    let programs = Programs {
        docker: mise.shim("docker"),
        ..mise.programs(&stubs)
    };
    let mut selection = ProgramSelection::new(&programs);
    let lookup = |found: Option<suds_core::installed::Executable>| {
        found.map(|executable| executable.lookup.as_path().to_path_buf())
    };
    let resolved = selection.resolve(&programs.docker).unwrap();
    assert_eq!(lookup(resolved), Some(installation.join("docker/docker")));
    // A program that no version manager installed resolves to the file that the search found, and an absent one
    // to none.
    let plain = selection.resolve(&stubs.programs().go).unwrap();
    assert_eq!(lookup(plain), Some(stubs.programs().go));
    let absent = selection.resolve(Path::new("absent-program")).unwrap();
    assert_eq!(absent, None);
}

/// A trim of Docker binds the file through which the command read the engine, so a Docker that another file
/// replaced after that reading blocks the trim.
#[test]
fn a_docker_replaced_after_the_engine_reading_blocks_its_trims() {
    let stubs = Stubs::new();
    let programs = stubs.programs();
    let mut selection = ProgramSelection::new(&programs);
    selection.resolve(&programs.docker).unwrap().unwrap();
    fs::remove_file(&programs.docker).unwrap();
    program(&programs.docker, "#!/bin/sh\nexit 0\n", "755");
    let mut plan = plan_unbound(&every_store(&stubs), &programs, NOW);
    selection.bind(&mut plan, &programs);
    let reason = blocked_reason(&plan, DOCKER_IMAGES);
    assert!(
        reason.contains("changed since the command read the engine"),
        "{reason}"
    );
}

/// A version that mise's global configuration names but that exports no program of the trim's name blocks the trim,
/// although an older version exports one.
#[test]
fn a_configured_version_without_the_program_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let configured = mise.install("pnpm", "12.15.0", "", "pnpx", "#!/bin/sh\n");
    let older = mise.pnpm("11.0.0", "v11");
    mise.list(&[
        listed("pnpm", "12.15.0", &configured, true),
        listed("pnpm", "11.0.0", &older, false),
    ]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("exports no pnpm"), "{reason}");
}

/// A shim that links to a link of a versioned mise binary is a shim of mise, so the selection runs the installation
/// and never the mise binary itself.
#[test]
fn a_shim_of_a_versioned_mise_runs_the_installation() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let versioned = mise.root().join("bin/mise-2026.10.18");
    fs::rename(mise.root().join("bin/mise"), &versioned).unwrap();
    std::os::unix::fs::symlink(&versioned, mise.root().join("bin/mise")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    assert_eq!(
        bound_program(&plan, "pnpm.store"),
        installation.join("pnpm")
    );
}

/// The selected Node runs the entry point by its own path, with the system's directories kept on the search path. A
/// Node elsewhere on that path, such as one in the system's own directory, never answers. Where the selected Node
/// disappears after the plan, the command that the run starts fails, and no other Node stands in.
#[test]
fn the_selected_node_runs_the_entry_point_by_its_path() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let log = mise.root().join("log");
    // The ambient directory stands for the system's: it holds another Node and a program that the entry point needs.
    let ambient = mise.root().join("ambient");
    program(
        &ambient.join("node"),
        &format!("#!/bin/sh\necho ambient node >> \"{}\"\n", log.display()),
        "755",
    );
    program(
        &ambient.join("helper"),
        &format!("#!/bin/sh\necho helper ran >> \"{}\"\n", log.display()),
        "755",
    );
    // The entry point starts a program of the fixture's directory and `basename`, which the system keeps in
    // `/usr/bin` on Linux and macOS alike, so a search path without `/usr/bin` fails the test.
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = store ] && [ \"$2\" = path ]; then echo \"$4/v11\"; exit 0; fi\nhelper\necho \"utility $(basename /a/system)\" >> \"{}\"\n",
        log.display()
    );
    let pnpm = mise.entry("npm-pnpm", "12.15.0", "bin", "pnpm", &script);
    let node = mise.root().join("installs/node/24.22.1");
    mise.node(&node.join("bin/node"));
    mise.list(&[
        listed("npm:pnpm", "12.15.0", &pnpm, false),
        listed("node", "24.22.1", &node, false),
    ]);
    // A host's own `/usr/bin`, which holds a Node on some systems, stays on the search path too.
    let programs = Programs {
        node: mise.shim("node"),
        search: Some(PathBuf::from(format!("{}:/usr/bin", ambient.display()))),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert_eq!(trim.bound[0].lookup.as_path(), node.join("bin/node"));
    // Node receives the exact entry file, so its own search for a module chooses no other.
    assert_eq!(
        trim.entry.as_ref().unwrap().as_path(),
        pnpm.join("lib/pnpm.cjs")
    );
    assert_eq!(trim.bound[1].lookup.as_path(), pnpm.join("bin/pnpm"));
    let (_, search) = trim
        .environment
        .iter()
        .find(|(name, _)| name == "PATH")
        .unwrap();
    let places: Vec<PathBuf> = std::env::split_paths(search.as_path().as_os_str()).collect();
    assert_eq!(places[0], node.join("bin"));
    assert!(places.contains(&ambient), "{places:?}");

    mise.apply(&stubs, &plan, "journal");
    let ran = mise.log();
    assert!(ran.contains("helper ran"), "{ran}");
    assert!(ran.contains("utility system"), "{ran}");
    assert!(!ran.contains("ambient node"), "{ran}");

    // The selected Node disappears after the plan, while another stands on the search path. The run refuses, and
    // the other Node never runs. A unit test covers the disappearance between the run's check and its start.
    fs::remove_file(node.join("bin/node")).unwrap();
    fs::remove_file(&log).unwrap();
    assert_eq!(mise.log(), "");
    assert_eq!(
        mise.apply(&stubs, &plan, "journal-again").state,
        TrimState::Blocked
    );
}

/// A link to the selected Node that comes to name another file after the plan refuses the trim, although the file
/// that the plan bound still stands.
#[test]
fn a_node_link_retargeted_after_the_plan_refuses_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let pnpm = mise.entry("npm-pnpm", "12.15.0", "bin", "pnpm", script);
    let node = mise.root().join("installs/node/24.22.1");
    // Two copies of the native stand-in are two distinct files, like two releases of Node.
    mise.node(&node.join("bin/node-first"));
    mise.node(&node.join("bin/node-second"));
    std::os::unix::fs::symlink(node.join("bin/node-first"), node.join("bin/node")).unwrap();
    mise.list(&[
        listed("npm:pnpm", "12.15.0", &pnpm, false),
        listed("node", "24.22.1", &node, false),
    ]);
    let programs = Programs {
        node: mise.shim("node"),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(trim_of_plan(&plan, "pnpm.store").bound.len(), 2);
    fs::remove_file(node.join("bin/node")).unwrap();
    std::os::unix::fs::symlink(node.join("bin/node-second"), node.join("bin/node")).unwrap();
    let pnpm_store = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm_store.state, TrimState::Blocked);
    let reason = pnpm_store.reason.unwrap();
    assert!(reason.contains("names"), "{reason}");
}

/// A Node beside the entry point runs it, and where that Node is a shim of mise, the installation that the
/// selection takes runs it, so the plan binds a Node and never mise.
#[test]
fn a_node_beside_the_entry_point_runs_it() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let pnpm = mise.entry("npm-pnpm", "12.15.0", "bin", "pnpm", script);
    mise.node(&pnpm.join("bin/node"));
    mise.list(&[listed("npm:pnpm", "12.15.0", &pnpm, false)]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert_eq!(trim.bound[0].lookup.as_path(), pnpm.join("bin/node"));

    fs::remove_file(pnpm.join("bin/node")).unwrap();
    std::os::unix::fs::symlink(mise.shim("node"), pnpm.join("bin/node")).unwrap();
    let node = mise.root().join("installs/node/24.22.1");
    mise.node(&node.join("bin/node"));
    mise.list(&[
        listed("npm:pnpm", "12.15.0", &pnpm, false),
        listed("node", "24.22.1", &node, false),
    ]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert_eq!(trim.bound[0].lookup.as_path(), node.join("bin/node"));
}

/// npm from Node's distribution runs as npm's own entry point under that installation's Node, so the run never
/// starts the distribution's launcher, a script.
#[test]
fn npm_runs_its_entry_point_under_its_installations_node() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let log = mise.root().join("log");
    let node = mise.root().join("installs/node/24.22.1");
    mise.node(&node.join("bin/node"));
    program(
        &node.join("bin/npm"),
        &format!("#!/bin/sh\necho launcher ran >> \"{}\"\n", log.display()),
        "755",
    );
    let cli = node.join("lib/node_modules/npm/bin/npm-cli.js");
    fs::create_dir_all(cli.parent().unwrap()).unwrap();
    program(
        &cli,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 10.9.0; exit 0; fi\necho \"npm-cli $*\" >> \"{}\"\n",
            log.display()
        ),
        "755",
    );
    mise.list(&[listed("node", "24.22.1", &node, false)]);
    let programs = Programs {
        npm: mise.shim("npm"),
        ..mise.programs(&stubs)
    };
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    let trim = trim_of_plan(&plan, "npm.cache");
    assert_eq!(trim.bound[0].lookup.as_path(), node.join("bin/node"));
    assert_eq!(trim.entry.as_ref().unwrap().as_path(), cli);
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    let ran = mise.log();
    assert!(ran.contains("npm-cli cache clean --force"), "{ran}");
    assert!(!ran.contains("launcher ran"), "{ran}");
}

/// A native pnpm carries its own runtime, so the selection asks it directly and binds no Node, and its answer
/// stands with its reason.
#[test]
fn a_native_pnpm_answers_without_node() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let installation = mise.root().join("installs/pnpm/12.15.0");
    fs::create_dir_all(&installation).unwrap();
    // A native program that answers with its own arguments stands for a native pnpm. A system's `echo` may refuse to
    // run under another name, so the test compiles its own.
    copy_native(native_echo(), &installation.join("pnpm"));
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = Programs {
        node: PathBuf::from("absent-node"),
        ..mise.programs(&stubs)
    };
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(reason.contains("which the store lacks"), "{reason}");
    // A selection that asked for Node would name the Node that it lacks.
    assert!(!reason.contains("absent-node"), "{reason}");
}

/// A launcher script that starts its runtime by itself proves no Node, so the selection refuses it.
#[test]
fn a_launcher_that_starts_its_own_runtime_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let launcher = "#!/bin/sh\nexec node \"$0.cjs\" \"$@\"\n";
    let installation = mise.install("pnpm", "12.15.0", "", "pnpm", launcher);
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("starts its runtime by itself"), "{reason}");
}

/// A dispatcher of Volta or asdf chooses its program at each run, so the selection refuses it.
#[test]
fn a_dispatcher_of_another_version_manager_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let shims = mise.root().join("home/.asdf/shims");
    fs::create_dir_all(&shims).unwrap();
    program(&shims.join("pnpm"), "#!/bin/sh\nexit 0\n", "755");
    let programs = Programs {
        pnpm: shims.join("pnpm"),
        ..mise.programs(&stubs)
    };
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(reason.contains("dispatcher of asdf"), "{reason}");
}

/// A store without any installed tool keeps its measure, and the plan and the run name the missing capability, apart
/// from a store whose tool failed a check.
#[test]
fn a_store_without_a_tool_keeps_its_measure_and_names_the_missing_capability() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    mise.list(&[]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let entry = plan
        .entries
        .iter()
        .find(|entry| entry.id == "pnpm.store")
        .unwrap();
    assert_eq!(entry.measured_bytes, Some(30 * GIB));
    match &entry.decision {
        Decision::Unavailable { reason } => {
            assert!(
                reason.contains("mise installed no version of pnpm"),
                "{reason}"
            );
        }
        other => panic!("pnpm.store reads as available: {other:?}"),
    }
    let pnpm = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm.state, TrimState::Unsupported);
    assert_eq!(pnpm.measured_bytes, Some(30 * GIB));
    assert!(pnpm.reason.unwrap().contains("no installed tool"));
}

/// A store that holds two layouts, of which only one has a qualified pnpm, trims that layout alone, and the plan
/// names the layout that no selected pnpm serves.
#[test]
fn a_store_with_two_layouts_trims_only_the_served_one() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v10")).unwrap();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert!(
        trim.removes.contains("in the layout v11"),
        "{}",
        trim.removes
    );
    assert!(
        trim.removes.contains("no selected pnpm serves v10"),
        "{}",
        trim.removes
    );
    let unlinked: Vec<&Path> = trim.unlinked.iter().map(|path| path.as_path()).collect();
    assert!(unlinked.contains(&mise.root().join("store/v11").as_path()));
    assert!(!unlinked.contains(&mise.root().join("store/v10").as_path()));
}

/// Two installations that both serve one store leave one entry and one measure for the store, and the selection
/// binds one of them.
#[test]
fn installations_that_share_a_store_measure_it_once() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let older = mise.pnpm("12.11.2", "v11");
    let newer = mise.pnpm("12.15.0", "v11");
    mise.list(&[
        listed("pnpm", "12.11.2", &older, false),
        listed("pnpm", "12.15.0", &newer, false),
    ]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    let entries = plan
        .entries
        .iter()
        .filter(|entry| entry.id == "pnpm.store")
        .count();
    assert_eq!(entries, 1);
    assert_eq!(bound_program(&plan, "pnpm.store"), newer.join("pnpm"));
}

/// A scheduler's short search path finds mise's shim among the known places, and an interactive search path finds it
/// on the path itself. Both select and bind the same installation.
#[test]
fn a_short_search_path_selects_as_an_interactive_one_does() {
    use suds_core::development::Environment;
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let home = mise.root().join("home");
    let shims = home.join(".local/share/mise/shims");
    fs::create_dir_all(&shims).unwrap();
    std::os::unix::fs::symlink(mise.root().join("bin/mise"), shims.join("pnpm")).unwrap();
    // Each run keeps the search path that its resolution found: the path itself, with the known places where the
    // program stood beyond it.
    let resolve = |path: PathBuf| {
        let environment = Environment {
            home: Some(home.clone()),
            variables: [("PATH".to_owned(), path.clone().into())].into(),
        };
        let found = Programs::resolved(&environment).programs;
        let programs = Programs {
            pnpm: found.pnpm,
            mise: mise.root().join("bin/mise"),
            node: stubs.programs().node,
            search: Some(found.search.unwrap_or(path)),
            ..stubs.programs()
        };
        bound_program(&mise.plan_pnpm(&programs), "pnpm.store")
    };
    // Each search path holds fixture directories alone, so no program of the host takes part.
    let elsewhere = mise.root().join("elsewhere");
    let short = resolve(elsewhere.clone());
    let interactive = resolve(
        std::env::join_paths([shims.clone(), elsewhere])
            .unwrap()
            .into(),
    );
    assert_eq!(short, installation.join("pnpm"));
    assert_eq!(interactive, short);
}

/// A program that no search finds comes from mise's own listing, under the same qualification. A scheduler's short
/// search path may miss mise's shims so.
#[test]
fn a_program_that_no_search_finds_comes_from_mises_listing() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = Programs {
        pnpm: PathBuf::from("pnpm"),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    assert_eq!(
        bound_program(&plan, "pnpm.store"),
        installation.join("pnpm")
    );
    assert!(mise.calls().contains("ls --json"), "{}", mise.calls());
}

/// A store whose configured location is a link to another store is no store of its own: discovery follows no link,
/// so the store reads as unreadable and its target counts once.
#[test]
fn a_store_reached_through_a_link_counts_once() {
    use suds_core::development::{self, Environment};
    let temp = TempDir::new().unwrap();
    let home = temp.path().canonicalize().unwrap();
    fs::create_dir_all(home.join(".npm/_cacache")).unwrap();
    fs::write(home.join(".npm/_cacache/entry"), "n").unwrap();
    std::os::unix::fs::symlink(home.join(".npm"), home.join("npm-alias")).unwrap();
    let environment = Environment {
        home: Some(home.clone()),
        variables: [("npm_config_cache".to_owned(), home.join("npm-alias").into())].into(),
    };
    let scan = development::inspect(&[], &environment);
    let npm: Vec<&Store> = scan
        .stores
        .iter()
        .filter(|store| store.id == "npm.cache")
        .collect();
    assert_eq!(npm.len(), 1);
    assert_ne!(npm[0].status, StoreStatus::Present);
}

/// A store directory that another directory replaced after the plan refuses the trim, so the trim never acts on a
/// store that the plan did not measure.
#[test]
fn a_store_replaced_after_the_plan_refuses_the_trim() {
    let (stubs, mise, _installation, plan) = one_pnpm_plan();
    fs::rename(mise.root().join("store"), mise.root().join("store-aside")).unwrap();
    fs::create_dir_all(mise.root().join("store/v11")).unwrap();
    let pnpm = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm.state, TrimState::Blocked);
    assert!(
        pnpm.reason
            .as_deref()
            .unwrap()
            .contains("another directory"),
        "{pnpm:?}"
    );
    assert!(!mise.log().contains("store prune"), "{}", mise.log());
}

/// A configuration that moves pnpm to another layout after the plan refuses the trim, so pnpm never acts on the
/// layout that the plan said it would leave alone.
#[test]
fn a_layout_that_changes_after_the_plan_refuses_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v10")).unwrap();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let log = mise.root().join("log");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = store ] && [ \"$2\" = path ]; then read -r layout < \"{}\"; echo \"$4/$layout\"; exit 0; fi\necho \"pruned $*\" >> \"{}\"\n",
        mise.root().join("rc").display(),
        log.display()
    );
    let installation = mise.entry("pnpm", "12.15.0", "", "pnpm", &script);
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    fs::write(mise.root().join("rc"), "v11\n").unwrap();
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    fs::write(mise.root().join("rc"), "v10\n").unwrap();
    let pnpm = mise.apply(&stubs, &plan, "journal");
    assert_eq!(pnpm.state, TrimState::Blocked);
    assert!(
        pnpm.reason
            .as_deref()
            .unwrap()
            .contains("now names the layout"),
        "{pnpm:?}"
    );
    assert!(!mise.log().contains("pruned"), "{}", mise.log());
}

/// A Node that a link leads to a dispatcher of asdf chooses its runtime at each run, so the selection refuses it.
#[test]
fn a_node_linked_to_a_dispatcher_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let shims = mise.root().join("home/.asdf/shims");
    fs::create_dir_all(&shims).unwrap();
    program(
        &shims.join("node"),
        "#!/bin/sh\nexec /bin/sh \"$@\"\n",
        "755",
    );
    let linked = mise.root().join("home/.local/bin/node");
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(shims.join("node"), &linked).unwrap();
    let programs = Programs {
        node: linked,
        ..mise.programs(&stubs)
    };
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(reason.contains("dispatcher of asdf"), "{reason}");
}

/// A program named by its path that no longer stands keeps its own refusal, and no installation of mise stands in.
#[test]
fn an_explicit_program_that_is_gone_gets_no_substitute() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = Programs {
        pnpm: mise.root().join("gone/bin/pnpm"),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    assert!(matches!(
        decision(&plan, "pnpm.store"),
        Decision::Unavailable { .. }
    ));
    assert_eq!(mise.calls(), "");
}

/// An npm that cannot start under the Node that would run it fails its question in the plan, before any trim.
#[test]
fn an_npm_that_its_node_cannot_start_blocks_the_trim() {
    let (_stubs, _mise, _node, programs) =
        npm_distribution("#!/bin/sh\necho 'npm needs a newer Node' >&2\nexit 1\n");
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    let reason = blocked_reason(&plan, "npm.cache");
    assert!(reason.contains("npm needs a newer Node"), "{reason}");
}

/// npm's launcher in Node's distribution stays in the plan's binding, so its removal after the plan refuses the trim
/// although npm's entry point runs in its place.
#[test]
fn a_distribution_launcher_removed_after_the_plan_refuses_the_trim() {
    let (stubs, _mise, node, programs) = npm_distribution("#!/bin/sh\necho 10.9.0\n");
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    assert_eq!(trim_of_plan(&plan, "npm.cache").bound.len(), 3);
    fs::remove_file(node.join("bin/npm")).unwrap();
    let mut journal = Journal::open(&stubs.dir.path().join("journal")).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    assert_eq!(outcome(&report, "npm.cache").state, TrimState::Blocked);
}

/// A plan of a pnpm store that holds the layout `v11`, which the sole installed pnpm serves.
fn one_pnpm_plan() -> (Stubs, FakeMise, PathBuf, StoresPlan) {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let plan = mise.plan_pnpm(&mise.programs(&stubs));
    (stubs, mise, installation, plan)
}

/// A distribution of Node whose npm runs `cli` as its entry point, with programs that reach npm through mise.
fn npm_distribution(cli: &str) -> (Stubs, FakeMise, PathBuf, Programs) {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    let node = mise.root().join("installs/node/24.22.1");
    mise.node(&node.join("bin/node"));
    program(&node.join("bin/npm"), "#!/bin/sh\nexit 0\n", "755");
    let entry = node.join("lib/node_modules/npm/bin/npm-cli.js");
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    program(&entry, cli, "755");
    mise.list(&[listed("node", "24.22.1", &node, false)]);
    let programs = Programs {
        npm: mise.shim("npm"),
        ..mise.programs(&stubs)
    };
    (stubs, mise, node, programs)
}

/// An npm older than the `_cacache` layout cannot serve the store, so the plan refuses it.
#[test]
fn an_npm_older_than_its_cache_layout_blocks_the_trim() {
    let (_stubs, _mise, _node, programs) = npm_distribution("#!/bin/sh\necho 4.6.1\n");
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    let reason = blocked_reason(&plan, "npm.cache");
    assert!(reason.contains("npm 5 brought"), "{reason}");
}

/// The selection refuses a program named by a path relative to the caller's directory, and no search stands in
/// for it.
#[test]
fn a_relative_program_path_is_refused() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let programs = Programs {
        pnpm: PathBuf::from("./pnpm"),
        ..mise.programs(&stubs)
    };
    let reason = blocked_reason(&mise.plan_pnpm(&programs), "pnpm.store");
    assert!(
        reason.contains("relative to the caller's directory"),
        "{reason}"
    );
}

/// A store whose directory is not the one that the scan measured blocks the trim, so the plan never binds a measure
/// to another store.
#[test]
fn a_store_that_changed_since_the_scan_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let mut scanned = scan(vec![store(
        "pnpm.store",
        Ecosystem::Pnpm,
        30,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path = mise.root().join("store");
    // The scan measured another directory at the store's path.
    scanned.stores[0].identity = Some((0, 0));
    let plan = plan(&scanned, &mise.programs(&stubs), NOW);
    let reason = blocked_reason(&plan, "pnpm.store");
    assert!(
        reason.contains("changed since the scan measured it"),
        "{reason}"
    );
}

/// An npm whose answer reads as no npm version cannot serve the store, although its leading number passes npm 5.
#[test]
fn an_npm_with_a_malformed_version_blocks_the_trim() {
    let (_stubs, _mise, _node, programs) = npm_distribution("#!/bin/sh\necho 6.not-a-version\n");
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    let reason = blocked_reason(&plan, "npm.cache");
    assert!(reason.contains("no version of npm"), "{reason}");
}

/// A mise named by a path relative to the caller's directory reads no listing, so a program that only mise would
/// supply stays without a tool and mise never runs.
#[test]
fn a_relative_path_to_mise_reads_no_listing() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.pnpm("12.15.0", "v11");
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let programs = Programs {
        pnpm: PathBuf::from("pnpm"),
        mise: PathBuf::from("./mise"),
        ..mise.programs(&stubs)
    };
    let plan = mise.plan_pnpm(&programs);
    assert!(!matches!(
        decision(&plan, "pnpm.store"),
        Decision::Trim { .. }
    ));
    assert_eq!(mise.calls(), "");
}

/// A program that mise lists but that leads to a shim of mise names no installation, so the selection refuses it.
#[test]
fn an_export_that_leads_to_a_shim_is_refused() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let installation = mise.root().join("installs/pnpm/12.15.0");
    fs::create_dir_all(&installation).unwrap();
    std::os::unix::fs::symlink(mise.shim("pnpm"), installation.join("pnpm")).unwrap();
    mise.list(&[listed("pnpm", "12.15.0", &installation, false)]);
    let exported =
        serde_json::json!([{"name": "pnpm", "path": installation.join("pnpm"), "symlink": true}]);
    fs::write(mise.root().join("exported.json"), exported.to_string()).unwrap();
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("shim of mise"), "{reason}");
}

/// A native launcher in Node's place that hands its work to another Node states that other Node, so the selection
/// binds it to no trim.
#[test]
fn a_native_launcher_of_another_node_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let pnpm = mise.entry("npm-pnpm", "12.15.0", "bin", "pnpm", script);
    mise.node_from(&pnpm.join("bin/node"), native_launcher());
    mise.list(&[listed("npm:pnpm", "12.15.0", &pnpm, false)]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(
        reason.contains("not the Node that the selection bound"),
        "{reason}"
    );
}

/// A native program in Node's place that cannot answer Node's question, as `env` cannot, binds no trim, although
/// it would run the entry point.
#[test]
fn a_native_program_that_is_not_node_blocks_the_trim() {
    let stubs = Stubs::new();
    let mise = FakeMise::new();
    fs::create_dir(mise.root().join("store/v11")).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = store ]; then echo \"$4/v11\"; fi\n";
    let pnpm = mise.entry("npm-pnpm", "12.15.0", "bin", "pnpm", script);
    // A link resolves to the system's `env` itself, which macOS refuses to copy.
    std::os::unix::fs::symlink("/usr/bin/env", pnpm.join("bin/node")).unwrap();
    mise.list(&[listed("npm:pnpm", "12.15.0", &pnpm, false)]);
    let reason = blocked_reason(&mise.plan_pnpm(&mise.programs(&stubs)), "pnpm.store");
    assert!(reason.contains("did not state its own path"), "{reason}");
}

/// The host's real Node, by the path that it states for itself: the Node that `SUDS_REAL_NODE` names, or else the
/// first that the search path finds, or none where the host has no Node. A qualification run sets
/// `SUDS_REQUIRE_REAL_NODE`, and then a host without Node fails the test.
fn real_node() -> Option<PathBuf> {
    let named = std::env::var_os("SUDS_REAL_NODE").map(PathBuf::from);
    let search = std::env::var_os("PATH").unwrap_or_default();
    let candidates: Vec<PathBuf> = match named {
        Some(node) => vec![node],
        None => std::env::split_paths(&search)
            .map(|directory| directory.join("node"))
            .collect(),
    };
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        // The question runs in an empty environment from a directory of its own, so neither a variable of Node nor a
        // version manager's selection takes part, and only an installed Node answers.
        let scratch = TempDir::new().unwrap();
        let Ok(output) = Command::new(&candidate)
            .args(["-p", "process.execPath"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir(scratch.path())
            .output()
        else {
            continue;
        };
        let stated = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim_end());
        if output.status.success() && stated.is_file() {
            return Some(stated);
        }
    }
    required_or_skipped("no Node stands on the search path");
    None
}

/// npm's entry point beside the real `node`, or else the npm that the search path finds.
fn real_npm(node: &Path) -> Option<PathBuf> {
    let distribution = node
        .parent()
        .and_then(Path::parent)
        .map(|prefix| prefix.join("lib/node_modules/npm/bin/npm-cli.js"));
    if let Some(entry) = distribution.filter(|entry| entry.is_file()) {
        return Some(entry);
    }
    let search = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&search) {
        let Ok(resolved) = directory.join("npm").canonicalize() else {
            continue;
        };
        if resolved
            .file_name()
            .is_some_and(|name| name == "npm-cli.js")
        {
            return Some(resolved);
        }
    }
    required_or_skipped("no npm stands beside Node or on the search path");
    None
}

/// Fails the test where a qualification run requires the real tools, and otherwise states the skip.
fn required_or_skipped(reason: &str) {
    assert!(
        std::env::var_os("SUDS_REQUIRE_REAL_NODE").is_none(),
        "a qualification run requires the real Node, and {reason}"
    );
    eprintln!("skipped: {reason}");
}

/// A real Node states its own path, and the selection compares the file by its identity, not by the path's
/// spelling, so a link to Node binds the trim to Node itself. Under that Node, npm's own entry point answers the
/// selection's question of its version.
#[test]
fn a_real_node_runs_npm_through_a_link() {
    use std::os::unix::fs::MetadataExt;
    let Some(node) = real_node() else {
        return;
    };
    let Some(npm) = real_npm(&node) else {
        return;
    };
    let stubs = Stubs::new();
    let link = stubs.dir.path().join("real/node");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&node, &link).unwrap();
    let programs = Programs {
        node: link.clone(),
        npm: npm.clone(),
        ..stubs.programs()
    };
    let plan = plan_one(&programs, "npm.cache", Ecosystem::Npm, 30);
    let trim = trim_of_plan(&plan, "npm.cache");
    let runtime = fs::metadata(&node).unwrap();
    assert_eq!(trim.bound[0].lookup.as_path(), link);
    assert_eq!(
        (trim.bound[0].device, trim.bound[0].inode),
        (runtime.dev(), runtime.ino())
    );
    assert_eq!(
        trim.entry.as_ref().unwrap().as_path(),
        npm.canonicalize().unwrap()
    );
}

/// A real native pnpm, which `SUDS_REAL_PNPM` names, or none, and the test states its skip.
fn real_pnpm() -> Option<PathBuf> {
    let named = std::env::var_os("SUDS_REAL_PNPM").map(PathBuf::from);
    if named.is_none() {
        eprintln!("skipped: SUDS_REAL_PNPM names no pnpm");
    }
    named
}

/// A real native pnpm carries its own runtime, so the plan binds it without a Node. It states the one layout that it
/// serves, and the plan names each other layout of the store, which the trim leaves.
#[test]
fn a_real_native_pnpm_serves_its_own_layout() {
    let Some(pnpm) = real_pnpm() else {
        return;
    };
    let stubs = Stubs::new();
    let store_path = stubs.dir.path().join("real-store");
    fs::create_dir_all(store_path.join("v10")).unwrap();
    fs::create_dir_all(store_path.join("v11")).unwrap();
    let mut scanned = scan(vec![store(
        "pnpm.store",
        Ecosystem::Pnpm,
        30,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path = store_path.clone();
    let programs = Programs {
        pnpm,
        node: PathBuf::from("absent-node"),
        ..stubs.programs()
    };
    let plan = plan(&scanned, &programs, NOW);
    let trim = trim_of_plan(&plan, "pnpm.store");
    assert!(trim.entry.is_none());
    assert_eq!(trim.bound.len(), 1);
    assert!(
        trim.layout
            .as_ref()
            .is_some_and(|layout| layout.as_path().starts_with(&store_path))
    );
    assert!(
        trim.removes.contains("while no selected pnpm serves"),
        "{}",
        trim.removes
    );
}

/// Node's questions and npm's answer under the real Node write no file: neither the compile cache nor the coverage
/// that inherited variables name. The test runs the real-Node test again in a child process under those variables,
/// since a test sets no variable of its own process.
#[test]
fn the_real_node_questions_write_no_file() {
    if real_node().is_none() {
        return;
    }
    let scratch = TempDir::new().unwrap();
    let cache = scratch.path().join("compile-cache");
    let coverage = scratch.path().join("coverage");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_real_node_runs_npm_through_a_link",
            "--nocapture",
        ])
        .env("NODE_COMPILE_CACHE", &cache)
        .env("NODE_V8_COVERAGE", &coverage)
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
    assert!(!cache.exists(), "the compile cache holds a file");
    assert!(!coverage.exists(), "the coverage directory holds a file");
}

/// The run's budget bounds an eviction of Go's build cache as it bounds every trim. Here the gate cancels the run
/// before the eviction's first removal, so no entry goes and the store reads as stopped. The eviction charges no entry
/// to the scan's budget.
#[test]
fn a_run_cancelled_at_the_first_removal_stops_its_eviction() {
    use std::os::unix::fs::MetadataExt;
    use suds_core::go_cache::Eviction;
    use suds_core::organize::native::NativePath;
    let dir = TempDir::new().unwrap();
    let cache = fs::canonicalize(dir.path()).unwrap().join("go-build");
    support::go_cache_layout(&cache);
    let entries: Vec<PathBuf> = ["30", "31", "32"]
        .iter()
        .map(|first| {
            let path = cache
                .join(first)
                .join(format!("{first}{}-d", "a".repeat(62)));
            fs::write(&path, vec![7u8; 64 * 1024]).unwrap();
            path
        })
        .collect();
    // An eviction that keeps no use evicts every entry, the oldest first.
    let eviction = Eviction::of(&cache, 0, i64::MAX).unwrap();
    let meta = fs::symlink_metadata(&cache).unwrap();
    let plan = StoresPlan {
        schema: suds_core::stores::STORES_SCHEMA.to_owned(),
        id: "plan-bounded".to_owned(),
        created_at: "2026-12-11T00:00:00Z".to_owned(),
        entries: vec![suds_core::stores::Entry {
            id: "go.build-cache".to_owned(),
            path: Some(NativePath::new(cache.clone())),
            measured_bytes: Some(3 * 64 * 1024),
            budget_bytes: Some(0),
            identity: Some((meta.dev(), meta.ino())),
            marker_identity: None,
            decision: Decision::Evict { eviction },
        }],
    };
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let mut journal = Journal::open(&dir.path().join("journal.jsonl")).unwrap();
    let state = Directories {
        state: dir.path().join("state"),
        config: dir.path().join("state"),
    };
    fs::create_dir_all(&state.state).unwrap();
    let environment = suds_core::development::Environment::of_process();
    let report = suds_core::stores::apply_gated(
        &mut journal,
        &plan,
        Authority::Person,
        &tracker,
        true,
        &suds_core::stores::Boundary {
            directories: &state,
            environment: &environment,
        },
        &mut |_| Ok(0),
        &mut |_| {
            tracker.cancel();
            Ok(())
        },
    )
    .unwrap();
    let outcome = outcome(&report, "go.build-cache");
    assert_eq!(outcome.state, TrimState::Stopped, "{outcome:?}");
    assert!(entries.iter().all(|path| path.exists()));
    assert_eq!(tracker.entries_visited(), 0);
}

/// A run of removals whose state directory holds no pass, so a removal marks nothing.
struct Coordinated {
    mutation: Mutation,
    _state: TempDir,
}

fn coordinated() -> Coordinated {
    let state = TempDir::new().unwrap();
    let directories = Directories {
        state: state.path().to_path_buf(),
        config: state.path().to_path_buf(),
    };
    Coordinated {
        mutation: Mutation::begin(&directories).unwrap(),
        _state: state,
    }
}

/// A store of ccache at its own directory, and the ccache whose trim copies the observation's pass to `copied` as
/// the trim starts.
fn ccache_trim_copying(root: &Path, observation: &Path, copied: &Path) -> StoresPlan {
    let body = format!(
        "/bin/cat \"{}\" > \"{}\"",
        observation.display(),
        copied.display()
    );
    ccache_trim(root, &body)
}

/// A store of ccache at its own directory, and the ccache whose trim runs the shell commands `body`.
fn ccache_trim(root: &Path, body: &str) -> StoresPlan {
    let store_path = root.join("ccache-store");
    fs::create_dir_all(store_path.join("0")).unwrap();
    fs::write(store_path.join("0/CACHEDIR.TAG"), b"").unwrap();
    let ccache = root.join("ccache");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\n{body}\n"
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
    plan(&scanned, &programs, NOW)
}

/// The resolved root of `dir`, and the state directories beneath it.
fn root_and_state(dir: &TempDir) -> (PathBuf, Directories) {
    let root = fs::canonicalize(dir.path()).unwrap();
    let state = Directories {
        state: root.join("state"),
        config: root.join("state"),
    };
    fs::create_dir_all(&state.state).unwrap();
    (root, state)
}

/// A person's trim of the store of ccache, coordinated through `state`, whose program copies the observation's pass
/// to `copied`.
fn trim_ccache_under(root: &Path, state: &Directories, copied: &Path) -> StoresReport {
    use suds_core::state::MaintainCursorMode::Observe;
    let plan = ccache_trim_copying(root, &state.maintain_cursor(Observe), copied);
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut Mutation::begin(state).unwrap(),
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap()
}

/// A pass in progress in `mode` that completed the store of ccache.
fn pass_through_ccache(
    mode: suds_core::state::MaintainCursorMode,
) -> suds_core::state::MaintainCursor {
    suds_core::state::MaintainCursor {
        schema: suds_core::state::MAINTAIN_CURSOR_SCHEMA.to_owned(),
        mode,
        roots: Vec::new(),
        completed_checkouts: Vec::new(),
        pending_checkouts: Vec::new(),
        completed_stores: vec!["ccache.cache".to_owned()],
        discovered_machine_paths: Vec::new(),
        accumulated_usage_bytes: 1,
        workspaces_counted: false,
        had_errors: false,
        measurement_invalidated: false,
        dedup: suds_core::state::CursorDedup::default(),
        updated_at: "2096-10-02T07:06:40Z".to_owned(),
        store_measures: Vec::new(),
    }
}

/// A person's trim through another program changes what each pass in progress counted, so both passes take the
/// stale mark, and the mark reaches the disk before the program starts.
#[test]
fn a_persons_trim_marks_each_pass_that_counted_its_store_before_the_program_starts() {
    use suds_core::state::MaintainCursorMode::{Observe, Reclaim};
    let dir = TempDir::new().unwrap();
    let (root, state) = root_and_state(&dir);
    for mode in [Observe, Reclaim] {
        suds_core::state::write_maintain_cursor(
            &state.maintain_cursor(mode),
            &pass_through_ccache(mode),
        )
        .unwrap();
    }
    let copied = root.join("copied");
    let report = trim_ccache_under(&root, &state, &copied);
    assert_eq!(outcome(&report, "ccache.cache").state, TrimState::Freed);
    let seen = fs::read_to_string(&copied).unwrap();
    assert!(seen.contains("\"measurement_invalidated\": true"), "{seen}");
    for mode in [Observe, Reclaim] {
        let pass = suds_core::state::read_maintain_cursor(&state.maintain_cursor(mode)).unwrap();
        assert!(pass.measurement_invalidated, "{mode:?}");
    }
}

/// An observation that Suds cannot read may hold a pass that counted the store, so a person's trim refuses the store
/// and starts no program.
#[test]
fn a_persons_trim_refuses_its_store_while_the_observation_cannot_be_read() {
    use suds_core::state::MaintainCursorMode::Observe;
    let dir = TempDir::new().unwrap();
    let (root, state) = root_and_state(&dir);
    std::os::unix::fs::symlink(root.join("elsewhere.json"), state.maintain_cursor(Observe))
        .unwrap();
    let copied = root.join("copied");
    let report = trim_ccache_under(&root, &state, &copied);
    let ccache = outcome(&report, "ccache.cache");
    assert!(ccache.reason.is_some(), "{ccache:?}");
    assert_ne!(ccache.state, TrimState::Freed);
    assert!(!copied.exists());
}

/// A trim that its own checks refuse changes nothing, so it leaves the pass that counted its store unmarked.
#[test]
fn a_trim_that_its_checks_refuse_leaves_the_pass_unmarked() {
    use suds_core::state::MaintainCursorMode::Observe;
    let dir = TempDir::new().unwrap();
    let (root, state) = root_and_state(&dir);
    suds_core::state::write_maintain_cursor(
        &state.maintain_cursor(Observe),
        &pass_through_ccache(Observe),
    )
    .unwrap();
    let copied = root.join("copied");
    let plan = ccache_trim_copying(&root, &state.maintain_cursor(Observe), &copied);
    // Another file takes the place of the program that the plan bound.
    fs::remove_file(root.join("ccache")).unwrap();
    program(&root.join("ccache"), "#!/bin/sh\nexit 0\n", "755");
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut Mutation::begin(&state).unwrap(),
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    assert_ne!(outcome(&report, "ccache.cache").state, TrimState::Freed);
    let pass = suds_core::state::read_maintain_cursor(&state.maintain_cursor(Observe)).unwrap();
    assert!(!pass.measurement_invalidated);
}

/// A stop while the gate marks the passes holds the trim before its program starts.
#[test]
fn a_stop_during_the_gate_holds_the_trims_program() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ran = root.join("ran");
    let plan = ccache_trim(&root, ": > \"${0%/*}/ran\"");
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let gate_state = BoundaryState::new();
    let report = apply_gated(
        &mut journal,
        &plan,
        Authority::Person,
        &tracker,
        true,
        &gate_state.boundary(),
        &mut |_| Ok(0),
        &mut |_| {
            tracker.cancel();
            Ok(())
        },
    )
    .unwrap();
    let ccache = outcome(&report, "ccache.cache");
    assert_eq!(ccache.state, TrimState::Stopped, "{ccache:?}");
    assert!(!ran.exists());
}

/// An interrupt that comes after a Docker trim's program exits reaches no program, so the query of Docker's usage
/// after the trim does not start. The interrupt's flag is process-wide, so the scenario runs alone in a process of its
/// own.
#[test]
fn an_interrupt_holds_the_query_of_dockers_usage() {
    support::run_alone("an_interrupt_holds_the_query_of_dockers_usage_alone");
}

#[test]
#[ignore = "it raises the process-wide flag of a termination signal, so only a process of its own runs it"]
fn an_interrupt_holds_the_query_of_dockers_usage_alone() {
    if std::env::var_os(support::ALONE).is_none() {
        return;
    }
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let docker = root.join("docker");
    program(
        &docker,
        "#!/bin/sh\n: > \"${0%/*}/asked\"\necho '{}'\n",
        "755",
    );
    suds_core::helper::request_global_cancel();
    let usage = suds_core::stores::engine_usage(&docker);
    assert!(
        usage
            .as_ref()
            .is_err_and(|failure| failure.contains("termination signal")),
        "{usage:?}"
    );
    assert!(!root.join("asked").exists());
}

/// A trim's program runs under the run's budget. A program that outlives the run's deadline stops with the run, and
/// the run kills the program's group, so an unattended run ends within its budget.
#[test]
fn a_trim_that_outlives_the_deadline_stops_and_its_program_ends() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let store_path = root.join("ccache");
    fs::create_dir_all(store_path.join("0")).unwrap();
    fs::write(store_path.join("0/CACHEDIR.TAG"), b"").unwrap();
    let started = root.join("started");
    let ccache = root.join("ccache-program");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]\nthen\n  echo 'ccache version 4.9.0'\n  exit 0\nfi\necho $$ > \"{}\"\n/bin/sleep 30\n",
        started.display()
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
    assert!(matches!(
        decision(&plan, "ccache.cache"),
        Decision::Trim { .. }
    ));
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let tracker = Arc::new(BudgetTracker::new(Budget {
        deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(2)),
        ..Budget::default()
    }));
    let began = std::time::Instant::now();
    let gate_state = BoundaryState::new();
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::StandingApproval,
        &tracker,
        true,
        &gate_state.boundary(),
        &mut |_| Ok(0),
    )
    .unwrap();
    assert!(began.elapsed() < std::time::Duration::from_secs(20));
    let store = outcome(&report, "ccache.cache");
    assert_eq!(store.state, TrimState::Stopped, "{store:?}");
    // The program ran before the stop, so it may have removed entries, and the report states no deficit.
    assert_eq!(store.deficit_bytes, None, "{store:?}");
    // The run killed the program's group and reaped the program, so no process holds its identifier.
    let pid = fs::read_to_string(&started).unwrap();
    let alive = Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!alive.success(), "the program {} still runs", pid.trim());
}

/// A pending record of npm's cache at `store` under a budget of nothing, and the environment whose variable names the
/// store, as a slice records them. The plan's moment lies a day after the store's changes, so the store reads as idle.
fn plan_of_pending_npm(stubs: &Stubs, store: &Path) -> StoresPlan {
    use suds_core::development::Environment;
    let (device, inode) = directory_identity(store).unwrap();
    let pending = suds_core::state::PendingEviction {
        id: "npm.cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(store.to_path_buf()),
        device,
        inode,
        measured_bytes: GIB,
        measured_at: "2033-05-18T03:33:20Z".to_owned(),
    };
    let environment = Environment {
        home: Some(store.parent().unwrap().to_path_buf()),
        variables: [("npm_config_cache".to_owned(), store.as_os_str().to_owned())]
            .into_iter()
            .collect(),
    };
    let mut budgets = Budgets::default();
    budgets.set("npm.cache", 0);
    let programs = stubs.programs();
    let engine = engine();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    plan_pending(
        &[pending],
        &environment,
        &Inputs {
            budgets: &budgets,
            programs: &programs,
            engine: &engine,
            builder_budget_option: "",
            idle_seconds: 3600,
            now: i64::try_from(now).unwrap() + 86_400,
        },
    )
}

/// A pending trim of npm's cache binds the marker that proves the store, so the run's binding finds the evidence that
/// a fresh plan carries.
#[test]
fn a_pending_trim_of_npm_binds_its_marker() {
    let stubs = Stubs::new();
    let temporary = TempDir::new().unwrap();
    let store = fs::canonicalize(temporary.path()).unwrap().join("npm");
    fs::create_dir_all(store.join("_cacache")).unwrap();
    let plan = plan_of_pending_npm(&stubs, &store);
    let entry = &plan.entries[0];
    assert_eq!(
        entry.marker_identity,
        directory_identity(&store.join("_cacache"))
    );
    assert!(
        !matches!(entry.decision, Decision::Blocked { .. }),
        "{:?}",
        entry.decision
    );
}

/// A directory that kept the identity of a pending store but lost the marker that made it one receives no trim.
#[test]
fn a_pending_trim_of_a_store_that_lost_its_marker_is_blocked() {
    let stubs = Stubs::new();
    let temporary = TempDir::new().unwrap();
    let store = fs::canonicalize(temporary.path()).unwrap().join("npm");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join("unrelated"), "kept").unwrap();
    let plan = plan_of_pending_npm(&stubs, &store);
    match &plan.entries[0].decision {
        Decision::Blocked { reason } => assert!(reason.contains("_cacache"), "{reason}"),
        other => panic!("{other:?}"),
    }
    // The record's size is an earlier slice's, so the refused store keeps none and the report states no deficit.
    assert_eq!(plan.entries[0].measured_bytes, None);
}

/// A binding that the run's stop cuts short reads as stopped, not as a program that failed its checks.
#[test]
fn a_binding_that_the_run_stopped_reads_as_stopped() {
    let stubs = Stubs::new();
    let programs = stubs.programs();
    let present = StoreStatus::Present;
    let mut plan = plan_unbound(
        &scan(vec![store("ccache.cache", Ecosystem::Ccache, 20, present)]),
        &programs,
        NOW,
    );
    assert!(
        matches!(decision(&plan, "ccache.cache"), Decision::Trim { .. }),
        "{:?}",
        decision(&plan, "ccache.cache")
    );
    let tracker = BudgetTracker::new(Budget::default());
    tracker.cancel();
    ProgramSelection::with_tracker(&programs, &tracker).bind(&mut plan, &programs);
    match decision(&plan, "ccache.cache") {
        Decision::Stopped { .. } => {}
        other => panic!("{other:?}"),
    }
}

/// A selection question that the run's launch limit refused says nothing of the program, so the binding reads as
/// stopped by the run's budget, not as a fault of the installation.
#[test]
fn a_binding_whose_question_the_launch_limit_refused_reads_as_stopped() {
    let stubs = Stubs::new();
    let programs = stubs.programs();
    let present = StoreStatus::Present;
    let mut plan = plan_unbound(
        &scan(vec![store("ccache.cache", Ecosystem::Ccache, 20, present)]),
        &programs,
        NOW,
    );
    let tracker = BudgetTracker::new(Budget::default());
    tracker.limit_launches(1);
    let spent = suds_core::helper::HelperRunner::new(suds_core::helper::HelperPolicy {
        tracker: Some(Arc::clone(&tracker)),
        ..suds_core::helper::HelperPolicy::default()
    })
    .run(suds_core::helper::HelperSpec {
        operation: "spend the allowance".to_owned(),
        program: PathBuf::from("/usr/bin/true"),
        args: Vec::new(),
        current_dir: None,
        env_set: Vec::new(),
        env_remove: Vec::new(),
        stdin: None,
    });
    assert!(spent.is_ok(), "{spent:?}");
    ProgramSelection::with_tracker(&programs, &tracker).bind(&mut plan, &programs);
    match decision(&plan, "ccache.cache") {
        Decision::Stopped { .. } => {}
        other => panic!("{other:?}"),
    }
    assert!(!tracker.is_stopped());
}

/// A trim of a local ccache through the ccache that `SUDS_TEST_CCACHE` names brings its results under a budget above
/// nothing. ccache keeps an inode cache in `tmp`, which its limit does not count, so the test counts the results. A stub accepts any command, so only the real program shows that ccache trims a local cache this way. The
/// test does nothing where the variable names no program.
#[test]
fn a_real_ccache_trims_its_local_cache_to_the_budget() {
    trim_a_real_ccache(64 * 1024);
}

/// A budget below a kibibyte trims a real ccache to its floor of one kibibyte, since ccache reads a limit of zero as
/// no limit at all.
#[test]
fn a_real_ccache_under_a_zero_budget_keeps_no_result() {
    trim_a_real_ccache(0);
}

/// Fills a local ccache through the ccache that `SUDS_TEST_CCACHE` names, trims it to `budget`, and checks the
/// results that remain. Where the variable names no program, it does nothing.
fn trim_a_real_ccache(budget: u64) {
    use suds_core::development::Environment;
    let Some(ccache) = std::env::var_os("SUDS_TEST_CCACHE").map(PathBuf::from) else {
        eprintln!("SUDS_TEST_CCACHE names no ccache, so the test does nothing");
        return;
    };
    let temporary = TempDir::new().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let store = root.join("ccache");
    fs::create_dir_all(&store).unwrap();
    for n in 0..12 {
        let source = root.join(format!("unit{n}.c"));
        // Each object holds about 16 KiB, so twelve of them exceed the budget.
        let text = format!(
            "const char unit{n}_data[16384] = {{ {n} }};\nint unit{n}(void) {{ return unit{n}_data[0]; }}\n"
        );
        fs::write(&source, text).unwrap();
        let compiled = Command::new(&ccache)
            .args(["cc", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(root.join(format!("unit{n}.o")))
            .env("CCACHE_DIR", &store)
            .status()
            .unwrap();
        assert!(compiled.success());
    }
    let (device, inode) = directory_identity(&store).unwrap();
    let pending = suds_core::state::PendingEviction {
        id: "ccache.cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(store.clone()),
        device,
        inode,
        measured_bytes: GIB,
        measured_at: "2033-05-18T03:33:20Z".to_owned(),
    };
    let environment = Environment {
        home: Some(root.clone()),
        variables: [("CCACHE_DIR".to_owned(), store.as_os_str().to_owned())]
            .into_iter()
            .collect(),
    };
    let mut budgets = Budgets::default();
    budgets.set("ccache.cache", budget);
    let stubs = Stubs::new();
    let mut programs = stubs.programs();
    programs.ccache = ccache;
    let engine = engine();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut plan = plan_pending(
        &[pending],
        &environment,
        &Inputs {
            budgets: &budgets,
            programs: &programs,
            engine: &engine,
            builder_budget_option: "",
            idle_seconds: 3600,
            now: i64::try_from(now).unwrap() + 86_400,
        },
    );
    plan.entries[0].measured_bytes =
        Some(suds_core::stores::measure_after(&plan.entries[0], &programs.docker).unwrap());
    assert!(
        plan.entries[0].measured_bytes.unwrap() > budget,
        "{:?}",
        plan.entries[0]
    );
    suds_core::stores::bind_programs(&mut plan, &programs);
    assert!(
        matches!(plan.entries[0].decision, Decision::Trim { .. }),
        "{:?}",
        plan.entries[0].decision
    );
    // The test reads what the real program's command removes, so it qualifies the program as an adapter that proves
    // its exclusion of readers, which no adapter of this release does.
    admit_readers(&mut plan);
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let tracker = BudgetTracker::new(Budget::default());
    let state = Directories {
        state: root.join("state"),
        config: root.join("state"),
    };
    fs::create_dir_all(&state.state).unwrap();
    let environment = suds_core::development::Environment::of_process();
    let report = suds_core::stores::apply_with_tracker(
        &mut journal,
        &plan,
        Authority::Person,
        &tracker,
        true,
        &suds_core::stores::Boundary {
            directories: &state,
            environment: &environment,
        },
        &mut |entry| suds_core::stores::measure_after(entry, &programs.docker),
    )
    .unwrap();
    let outcome = &report.stores[0];
    assert_eq!(outcome.state, TrimState::Freed, "{outcome:?}");
    assert!(outcome.after_bytes < outcome.measured_bytes, "{outcome:?}");
    assert!(
        results_bytes(&store) <= budget.max(1024),
        "{} bytes of results remain",
        results_bytes(&store)
    );
}

/// The bytes of the results in the ccache store at `store`: each file but the inode cache in `tmp`, the statistics,
/// and the tags.
fn results_bytes(store: &Path) -> u64 {
    let mut total = 0;
    let mut pending = vec![store.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() && path != store.join("tmp") {
                pending.push(path);
            } else if kind.is_file()
                && !matches!(
                    entry.file_name().to_str(),
                    Some("stats" | "CACHEDIR.TAG" | "ccache.conf")
                )
            {
                total += entry.metadata().unwrap().len();
            }
        }
    }
    total
}

/// A successful `go clean -modcache` removes the module cache's directory itself, so the trim reads as freed with
/// nothing left, not as a failed measure.
#[test]
fn a_module_cache_that_go_removed_whole_reads_as_freed() {
    use suds_core::development::Environment;
    let temporary = TempDir::new().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let store = root.join("gomod");
    fs::create_dir_all(store.join("cache/download")).unwrap();
    fs::write(store.join("cache/download/module.zip"), vec![1u8; 65536]).unwrap();
    let go = root.join("go");
    program(&go, "#!/bin/sh\n/bin/rm -rf \"$GOMODCACHE\"\n", "755");
    let (device, inode) = directory_identity(&store).unwrap();
    let pending = suds_core::state::PendingEviction {
        id: "go.module-cache".to_owned(),
        path: suds_core::organize::native::NativePath::new(store.clone()),
        device,
        inode,
        measured_bytes: GIB,
        measured_at: "2033-05-18T03:33:20Z".to_owned(),
    };
    let environment = Environment {
        home: Some(root.clone()),
        variables: [("GOMODCACHE".to_owned(), store.as_os_str().to_owned())]
            .into_iter()
            .collect(),
    };
    let mut budgets = Budgets::default();
    budgets.set("go.module-cache", 0);
    let stubs = Stubs::new();
    let mut programs = stubs.programs();
    programs.go = go;
    let engine = engine();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut plan = plan_pending(
        &[pending],
        &environment,
        &Inputs {
            budgets: &budgets,
            programs: &programs,
            engine: &engine,
            builder_budget_option: "",
            idle_seconds: 3600,
            now: i64::try_from(now).unwrap() + 86_400,
        },
    );
    plan.entries[0].measured_bytes =
        Some(measure_after(&plan.entries[0], &programs.docker).unwrap());
    bind_programs(&mut plan, &programs);
    // The stub of Go stands for a qualified adapter, so the trim reaches its command past the boundary.
    admit_readers(&mut plan);
    assert!(
        matches!(plan.entries[0].decision, Decision::Trim { .. }),
        "{:?}",
        plan.entries[0].decision
    );
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let tracker = BudgetTracker::new(Budget::default());
    let gate_state = BoundaryState::new();
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::Person,
        &tracker,
        true,
        &gate_state.boundary(),
        &mut |entry| measure_after(entry, &programs.docker),
    )
    .unwrap();
    let outcome = &report.stores[0];
    assert_eq!(outcome.state, TrimState::Freed, "{outcome:?}");
    assert_eq!(outcome.after_bytes, Some(0), "{outcome:?}");
    assert!(!store.exists());
}

/// A marker proves a store's layout only as the entry of the kind that its program writes, beneath directories of the
/// store's own: a level of ccache that links to a tagged directory elsewhere proves nothing, and neither does a file
/// where Go keeps the directory `cache/download`.
#[test]
fn a_marker_proves_the_layout_only_with_its_own_kind_and_directories() {
    use suds_core::development::{Environment, store_layout};
    let temporary = TempDir::new().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let elsewhere = root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(
        elsewhere.join("CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    let ccache = root.join("ccache");
    fs::create_dir_all(&ccache).unwrap();
    std::os::unix::fs::symlink(&elsewhere, ccache.join("0")).unwrap();
    let gomod = root.join("gomod");
    fs::create_dir_all(gomod.join("cache")).unwrap();
    fs::write(gomod.join("cache/download"), "not a directory").unwrap();
    let environment = Environment {
        home: Some(root.clone()),
        variables: [
            ("CCACHE_DIR".to_owned(), ccache.as_os_str().to_owned()),
            ("GOMODCACHE".to_owned(), gomod.as_os_str().to_owned()),
        ]
        .into_iter()
        .collect(),
    };
    let linked = store_layout(&environment, "ccache.cache", &ccache, None);
    assert!(linked.is_err(), "{linked:?}");
    let file = store_layout(&environment, "go.module-cache", &gomod, None);
    assert!(file.is_err(), "{file:?}");
    // The same layouts written by their programs prove the stores.
    fs::remove_file(ccache.join("0")).unwrap();
    fs::create_dir_all(ccache.join("0")).unwrap();
    fs::write(
        ccache.join("0/CACHEDIR.TAG"),
        "Signature: 8a477f597d28d172789f06886806bc55",
    )
    .unwrap();
    assert!(store_layout(&environment, "ccache.cache", &ccache, None).is_ok());
    fs::remove_file(gomod.join("cache/download")).unwrap();
    fs::create_dir_all(gomod.join("cache/download")).unwrap();
    assert!(store_layout(&environment, "go.module-cache", &gomod, None).is_ok());
}

/// A module cache that is itself a checkout keeps a person's `go clean -modcache` from starting, since the program
/// would remove the checkout with the cache.
#[test]
fn a_persons_whole_store_trim_of_a_checkout_starts_no_program() {
    let stubs = Stubs::new();
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let gomod = root.join("gomod");
    fs::create_dir_all(gomod.join("cache/download")).unwrap();
    fs::create_dir(gomod.join(".git")).unwrap();
    let mut scanned = scan(vec![store(
        "go.module-cache",
        Ecosystem::Go,
        11,
        StoreStatus::Present,
    )]);
    scanned.stores[0].path.clone_from(&gomod);
    let plan = plan(&scanned, &stubs.programs(), NOW);
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    let go = outcome(&report, "go.module-cache");
    assert_eq!(go.state, TrimState::Blocked, "{go:?}");
    assert!(
        go.reason
            .as_deref()
            .is_some_and(|reason| reason.contains("lies inside the store")),
        "{go:?}"
    );
    // The scan plans Docker's trims too, and only the program of the module cache stays unstarted.
    let log = stubs.log();
    assert!(log.iter().all(|line| !line.starts_with("go ")), "{log:?}");
}

/// A program that cannot prove that no other process reads what it removes starts nothing, whoever applies the plan,
/// and its store reads as blocked with the reason.
#[test]
fn a_trim_without_reader_exclusion_starts_no_program() {
    let stubs = Stubs::new();
    let scanned = scan(vec![store(
        "ccache.cache",
        Ecosystem::Ccache,
        12,
        StoreStatus::Present,
    )]);
    let mut plan = plan_unbound(&scanned, &stubs.programs(), NOW);
    bind_programs(&mut plan, &stubs.programs());
    let dir = TempDir::new().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal")).unwrap();
    let report = apply(
        &mut journal,
        &plan,
        Authority::Person,
        &mut coordinated().mutation,
        &suds_core::development::Environment::of_process(),
        &mut |_| Ok(0),
    )
    .unwrap();
    let ccache = outcome(&report, "ccache.cache");
    assert_eq!(ccache.state, TrimState::Blocked, "{ccache:?}");
    assert!(
        ccache
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("cannot prove")),
        "{ccache:?}"
    );
    let log = stubs.log();
    assert!(
        log.iter().all(|line| !line.starts_with("ccache ")),
        "{log:?}"
    );
}

/// A plan shows each trim whose program cannot prove that it excludes the store's readers as blocked, before any
/// question to a program.
#[test]
fn a_plan_blocks_each_trim_without_reader_exclusion() {
    let stubs = Stubs::new();
    let mut plan = plan_unbound(&every_store(&stubs), &stubs.programs(), NOW);
    suds_core::stores::block_trims_without_reader_exclusion(&mut plan);
    assert!(
        plan.entries
            .iter()
            .all(|entry| !matches!(entry.decision, Decision::Trim { .. })),
        "{plan:?}"
    );
    assert!(matches!(
        decision(&plan, "ccache.cache"),
        Decision::Blocked { .. }
    ));
}

/// A saved plan reads back as Suds saved it, and a record whose content no longer matches its identifier refuses the
/// whole plan, as does an identifier that the journal does not record.
#[test]
fn a_saved_plan_reads_back_as_saved_and_a_changed_record_refuses() {
    use suds_core::organize::journal::Event;
    let stubs = Stubs::new();
    let mut saved = plan(&every_store(&stubs), &stubs.programs(), NOW);
    suds_core::stores::seal(&mut saved).unwrap();
    let dir = TempDir::new().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal")).unwrap();
    journal
        .append(Event::StoresPlanned {
            plan: saved.clone(),
        })
        .unwrap();
    assert_eq!(
        suds_core::stores::recorded(&journal, &saved.id).unwrap(),
        saved
    );
    assert!(suds_core::stores::recorded(&journal, "stores-none").is_err());

    let mut changed = saved.clone();
    changed.entries[0].budget_bytes = Some(1);
    let other = TempDir::new().unwrap();
    let mut journal = Journal::open(&other.path().join("journal")).unwrap();
    journal
        .append(Event::StoresPlanned { plan: changed })
        .unwrap();
    let refused = suds_core::stores::recorded(&journal, &saved.id);
    assert!(
        refused
            .as_ref()
            .is_err_and(|reason| reason.contains("no longer matches")),
        "{refused:?}"
    );
}

/// A trim that began on a store after Suds saved the plan leaves the plan's measure of that store stale, so the
/// store's entry reads as blocked, and every other entry stays as saved.
#[test]
fn a_trim_after_the_saved_plan_blocks_its_store() {
    use suds_core::organize::journal::Event;
    let stubs = Stubs::new();
    let mut saved = plan(&every_store(&stubs), &stubs.programs(), NOW);
    suds_core::stores::seal(&mut saved).unwrap();
    let dir = TempDir::new().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal")).unwrap();
    journal
        .append(Event::StoresPlanned {
            plan: saved.clone(),
        })
        .unwrap();
    journal
        .append(Event::StoreTrimStarted {
            run: "run-later".to_owned(),
            store: "ccache.cache".to_owned(),
            command: "ccache --cleanup".to_owned(),
        })
        .unwrap();
    let read = suds_core::stores::recorded(&journal, &saved.id).unwrap();
    assert!(
        matches!(decision(&read, "ccache.cache"), Decision::Blocked { reason } if reason.contains("after Suds saved"))
    );
    assert_eq!(decision(&read, "uv.cache"), decision(&saved, "uv.cache"));
}

/// The proof of a store's layout holds for the directory that the plan measured alone, so another directory at the
/// same path refuses it.
#[test]
fn a_layout_proof_holds_for_the_measured_directory_alone() {
    let environment = suds_core::development::Environment::of_process();
    let ccache = fixture_store("ccache.cache");
    let identity = directory_identity(&ccache);
    assert!(
        suds_core::development::store_layout(&environment, "ccache.cache", &ccache, identity)
            .is_ok()
    );
    let other =
        suds_core::development::store_layout(&environment, "ccache.cache", &ccache, Some((0, 0)));
    assert!(
        other
            .as_ref()
            .is_err_and(|reason| reason.contains("another directory stands")),
        "{other:?}"
    );
}

/// An adapter that proves that no other process reads what it removes trims a disposable store under the standing
/// approval, past the same boundary that a person's apply passes.
#[test]
fn a_qualified_adapter_trims_under_the_standing_approval() {
    let dir = TempDir::new().unwrap();
    let (root, state) = root_and_state(&dir);
    let ran = root.join("ran");
    let plan = ccache_trim(&root, &format!("/usr/bin/touch \"{}\"", ran.display()));
    let mut journal = Journal::open(&root.join("journal")).unwrap();
    let tracker = Arc::new(BudgetTracker::new(Budget::default()));
    let environment = suds_core::development::Environment::of_process();
    let report = apply_with_tracker(
        &mut journal,
        &plan,
        Authority::StandingApproval,
        &tracker,
        true,
        &suds_core::stores::Boundary {
            directories: &state,
            environment: &environment,
        },
        &mut |_| Ok(0),
    )
    .unwrap();
    let ccache = outcome(&report, "ccache.cache");
    assert_eq!(ccache.state, TrimState::Freed, "{ccache:?}");
    assert!(ran.exists());
}
