//! Tests of the development profile against a temporary fixture tree.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use suds_core::development::{
    CheckoutKind, DEVELOPMENT_SCHEMA, DevelopmentReport, DevelopmentScan, Ecosystem, Environment,
    Part, StoreClass, StoreStatus, build_report, inspect, inspect_reporting,
};
use suds_core::model::ReportStatus;
use tempfile::TempDir;

fn write(path: &Path, bytes: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// A workspace that holds one repository with a linked checkout, a
/// submodule, and directories whose names alone suggest build state.
struct Fixture {
    _dir: TempDir,
    workspace: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let workspace = root.join("workspace");
        let repo = workspace.join("repo");
        let linked = repo.join(".claude/worktrees/feature");

        // The main checkout, with Cargo's and a package manager's output.
        write(&repo.join(".git/HEAD"), 10);
        write(&repo.join(".git/worktrees/feature/HEAD"), 10);
        write(&repo.join("Cargo.toml"), 20);
        write(&repo.join("src/main.rs"), 100);
        write(&repo.join("target/CACHEDIR.TAG"), 43);
        write(&repo.join("target/debug/app"), 5000);
        write(&repo.join("web/package.json"), 30);
        write(&repo.join("web/node_modules/pkg/index.js"), 700);
        // A package manager's directory at a root without a manifest, with
        // a nested directory that belongs to it.
        write(&repo.join("tools/node_modules/.modules.yaml"), 8);
        write(&repo.join("tools/node_modules/dep/package.json"), 12);
        write(
            &repo.join("tools/node_modules/dep/node_modules/inner/index.js"),
            50,
        );
        // A directory named `target` that Cargo did not write.
        write(&repo.join("docs/target/notes.md"), 60);
        // A submodule, whose `.git` file names a `modules` directory.
        write(&repo.join("vendor/lib/code.c"), 40);
        fs::write(
            repo.join("vendor/lib/.git"),
            "gitdir: ../../.git/modules/lib\n",
        )
        .unwrap();

        // The linked checkout, with its own output and a CMake build.
        fs::create_dir_all(&linked).unwrap();
        fs::write(
            linked.join(".git"),
            format!(
                "gitdir: {}\n",
                repo.join(".git/worktrees/feature").display()
            ),
        )
        .unwrap();
        write(&linked.join("Cargo.toml"), 20);
        write(&linked.join("src/main.rs"), 120);
        write(&linked.join("target/CACHEDIR.TAG"), 43);
        write(&linked.join("target/debug/app"), 9000);
        write(&linked.join("out/CMakeCache.txt"), 15);
        write(&linked.join("out/lib.a"), 300);

        // Build output that no checkout owns.
        write(&workspace.join("scratch/Cargo.toml"), 20);
        write(&workspace.join("scratch/target/CACHEDIR.TAG"), 43);
        write(&workspace.join("scratch/target/debug/app"), 800);

        let home = root.join("home");
        write(&home.join(".cache/go-build/README"), 50);
        write(&home.join(".cache/go-build/00/entry"), 400);
        // A module cache without the entry that Go writes there.
        write(&home.join("go/pkg/mod/stray"), 25);
        write(&home.join(".local/share/mise/installs/go/1.0/bin/go"), 2000);
        Fixture {
            _dir: dir,
            workspace,
            home,
        }
    }

    fn environment(&self) -> Environment {
        // The explicit cache directory keeps the fixture the same on macOS,
        // whose default cache directory differs from Linux's.
        let cache = self.home.join(".cache").into_os_string();
        Environment {
            home: Some(self.home.clone()),
            variables: HashMap::from([("XDG_CACHE_HOME".to_owned(), cache)]),
        }
    }

    fn scan(&self) -> DevelopmentScan {
        inspect(std::slice::from_ref(&self.workspace), &self.environment())
    }
}

#[test]
fn classifies_checkouts_and_their_build_state_by_layout() {
    let fixture = Fixture::new();
    let scan = fixture.scan();
    let repo = fixture.workspace.join("repo");
    let linked = repo.join(".claude/worktrees/feature");

    assert_eq!(scan.checkouts.len(), 2);
    let main = &scan.checkouts[0];
    assert_eq!(main.path, repo);
    assert_eq!(main.kind, CheckoutKind::Main);
    assert_eq!(main.repository, None);
    let built: Vec<(PathBuf, Ecosystem, u64)> = main
        .build_state
        .iter()
        .map(|state| {
            (
                state.path.clone(),
                state.ecosystem,
                state.measure.logical_bytes,
            )
        })
        .collect();
    assert_eq!(
        built,
        [
            (repo.join("target"), Ecosystem::Cargo, 5043),
            (repo.join("tools/node_modules"), Ecosystem::Node, 70),
            (repo.join("web/node_modules"), Ecosystem::Node, 700),
        ]
    );
    // The checkout's own bytes hold its repository, its sources, the
    // submodule, and the directory that only shares a name with Cargo's.
    assert_eq!(
        main.own.logical_bytes,
        10 + 10 + 20 + 100 + 30 + 60 + 40 + 31
    );

    let feature = &scan.checkouts[1];
    assert_eq!(feature.path, linked);
    assert_eq!(feature.kind, CheckoutKind::Linked);
    assert_eq!(feature.repository.as_deref(), Some(repo.as_path()));
    let ecosystems: Vec<Ecosystem> = feature
        .build_state
        .iter()
        .map(|state| state.ecosystem)
        .collect();
    assert_eq!(ecosystems, [Ecosystem::Cmake, Ecosystem::Cargo]);
    assert_eq!(scan.error_count, 0);
}

#[test]
fn a_reporting_scan_hands_over_each_part_once_and_returns_the_same_scan() {
    let fixture = Fixture::new();
    // A machine inside a checkout, which the walk of that checkout adds as a store.
    let machine = fixture.workspace.join("repo/.colima/_lima/colima");
    write(&machine.join("lima.yaml"), 30);
    write(&machine.join("diffdisk"), 5000);
    // A machine in the workspace itself, which the walk of the workspace adds as a store.
    let loose = fixture.workspace.join(".colima/_lima/colima");
    write(&loose.join("lima.yaml"), 30);
    write(&loose.join("diffdisk"), 700);
    let mut sequence: Vec<PathBuf> = Vec::new();
    let mut parts = DevelopmentScan {
        workspaces: Vec::new(),
        checkouts: Vec::new(),
        stores: Vec::new(),
        ..fixture.scan()
    };
    let reported = inspect_reporting(
        std::slice::from_ref(&fixture.workspace),
        &fixture.environment(),
        &mut |part, errors| {
            parts.error_count = errors;
            match part {
                Part::Workspace(workspace) => {
                    sequence.push(workspace.path.clone());
                    parts.workspaces.push(workspace.clone());
                }
                Part::Checkout(checkout) => {
                    sequence.push(checkout.path.clone());
                    parts.checkouts.push(checkout.clone());
                }
                Part::Store(store) => {
                    sequence.push(store.path.clone());
                    parts.stores.push(store.clone());
                }
            }
        },
    );
    let whole = fixture.scan();
    assert_eq!(reported, whole);
    // Each part arrives with the figures that the whole scan states for it, in its order.
    assert_eq!(parts.workspaces, whole.workspaces);
    assert_eq!(parts.checkouts, whole.checkouts);
    assert_eq!(parts.stores, whole.stores);
    assert!(!parts.checkouts.is_empty() && !parts.stores.is_empty());
    assert_eq!(parts.error_count, whole.error_count);
    // A walk measures a machine before it finishes the tree that holds it, so the machine
    // arrives first.
    let at = |path: &Path| sequence.iter().position(|seen| seen == path).unwrap();
    assert!(
        at(&machine) < at(&fixture.workspace.join("repo")),
        "{sequence:?}"
    );
    assert!(at(&loose) < at(&fixture.workspace), "{sequence:?}");
}

#[test]
fn leaves_build_output_without_a_checkout_unclassified() {
    let fixture = Fixture::new();
    let scan = fixture.scan();
    assert!(scan.workspaces[0].measured);
    assert_eq!(scan.workspaces[0].unclassified.logical_bytes, 20 + 43 + 800);
    assert!(
        scan.checkouts
            .iter()
            .all(|checkout| !checkout.path.starts_with(fixture.workspace.join("scratch")))
    );
}

#[test]
fn reports_each_store_with_the_proof_of_its_owner() {
    let fixture = Fixture::new();
    let scan = fixture.scan();
    let status = |id: &str| {
        let store = scan.stores.iter().find(|store| store.id == id).unwrap();
        (store.status, store.class, store.measure.logical_bytes)
    };
    assert_eq!(
        status("go.build-cache"),
        (StoreStatus::Present, StoreClass::SharedStore, 450)
    );
    assert_eq!(
        status("go.module-cache"),
        (StoreStatus::Unrecognized, StoreClass::SharedStore, 25)
    );
    assert_eq!(
        status("mise.installs"),
        (StoreStatus::Present, StoreClass::Toolchain, 2000)
    );
    assert_eq!(
        status("pnpm.store"),
        (StoreStatus::Absent, StoreClass::SharedStore, 0)
    );
}

#[test]
fn finds_each_package_cache_by_its_programs_layout() {
    let fixture = Fixture::new();
    let home = &fixture.home;
    write(&home.join(".conan2/p/cache.sqlite3"), 11);
    write(&home.join(".conan2/p/b/boost1234/b/lib.a"), 300);
    write(&home.join(".cache/uv/CACHEDIR.TAG"), 43);
    write(&home.join(".cache/uv/.lock"), 0);
    write(&home.join(".cache/uv/archive-v0/wheel/file.py"), 70);
    let pip = if cfg!(target_os = "macos") {
        home.join("Library/Caches/pip")
    } else {
        home.join(".cache/pip")
    };
    write(&pip.join("http-v2/0/response"), 90);
    write(&home.join(".npm/_cacache/index-v5/entry"), 30);
    write(&home.join(".cache/bazel/_bazel_tester/install/blob"), 60);
    let mut environment = fixture.environment();
    environment
        .variables
        .insert("USER".to_owned(), "tester".into());
    let scan = inspect(&[], &environment);
    let found = |id: &str| {
        let store = scan.stores.iter().find(|store| store.id == id);
        store.map(|store| {
            (
                store.status,
                store.path.clone(),
                store.measure.logical_bytes,
            )
        })
    };
    let present = StoreStatus::Present;
    assert_eq!(
        found("conan.cache"),
        Some((present, home.join(".conan2"), 311))
    );
    assert_eq!(
        found("uv.cache"),
        Some((present, home.join(".cache/uv"), 113))
    );
    assert_eq!(found("pip.cache"), Some((present, pip, 90)));
    assert_eq!(found("npm.cache"), Some((present, home.join(".npm"), 30)));
    let bazel = found("bazel.output-bases");
    if cfg!(target_os = "linux") {
        assert_eq!(bazel, Some((present, home.join(".cache/bazel"), 60)));
    } else {
        assert_eq!(bazel, None);
    }
}

#[test]
fn a_package_cache_without_its_programs_layout_is_unrecognized() {
    let fixture = Fixture::new();
    let elsewhere = fixture.home.join("elsewhere");
    // Conan 1's cache, a cache directory that another tool tagged, a pip
    // cache of a release before `http-v2`, an npm directory with logs
    // alone, and the output root of another user.
    write(&elsewhere.join("conan/data/zlib/conanfile.py"), 10);
    write(&elsewhere.join("uv/CACHEDIR.TAG"), 43);
    write(&elsewhere.join("pip/http/0/response"), 20);
    write(&elsewhere.join("npm/_logs/debug.log"), 30);
    write(
        &fixture.home.join(".cache/bazel/_bazel_other/install/blob"),
        60,
    );
    let mut environment = fixture.environment();
    for (name, directory) in [
        ("CONAN_HOME", "conan"),
        ("UV_CACHE_DIR", "uv"),
        ("PIP_CACHE_DIR", "pip"),
        ("npm_config_cache", "npm"),
    ] {
        let path = elsewhere.join(directory).into_os_string();
        environment.variables.insert(name.to_owned(), path);
    }
    environment
        .variables
        .insert("USER".to_owned(), "tester".into());
    let scan = inspect(&[], &environment);
    let status = |id: &str| {
        let store = scan.stores.iter().find(|store| store.id == id);
        store.map(|store| (store.status, store.path.clone()))
    };
    let unrecognized = StoreStatus::Unrecognized;
    assert_eq!(
        status("conan.cache"),
        Some((unrecognized, elsewhere.join("conan")))
    );
    assert_eq!(
        status("uv.cache"),
        Some((unrecognized, elsewhere.join("uv")))
    );
    assert_eq!(
        status("pip.cache"),
        Some((unrecognized, elsewhere.join("pip")))
    );
    assert_eq!(
        status("npm.cache"),
        Some((unrecognized, elsewhere.join("npm")))
    );
    if cfg!(target_os = "linux") {
        let bazel = status("bazel.output-bases").map(|(status, _)| status);
        assert_eq!(bazel, Some(unrecognized));
    }

    // Without the user's name, nothing names Bazel's directory, so the
    // profile looks for none.
    environment.variables.remove("USER");
    let scan = inspect(&[], &environment);
    assert!(
        scan.stores
            .iter()
            .all(|store| store.id != "bazel.output-bases")
    );
}

#[test]
fn a_variable_moves_a_store_and_a_relative_value_does_not() {
    let fixture = Fixture::new();
    let elsewhere = fixture.home.join("elsewhere");
    write(&elsewhere.join("README"), 5);
    let mut environment = fixture.environment();
    environment
        .variables
        .insert("GOCACHE".to_owned(), elsewhere.clone().into_os_string());
    environment
        .variables
        .insert("SCCACHE_DIR".to_owned(), "relative/cache".into());
    let scan = inspect(&[], &environment);
    let path = |id: &str| {
        let store = scan.stores.iter().find(|store| store.id == id).unwrap();
        store.path.clone()
    };
    assert_eq!(path("go.build-cache"), elsewhere);
    assert!(path("sccache.cache").is_absolute());
    assert!(scan.checkouts.is_empty());
}

#[test]
fn the_report_sums_each_class_and_round_trips() {
    let fixture = Fixture::new();
    let report = build_report(&fixture.scan(), 0);
    assert_eq!(report.schema, DEVELOPMENT_SCHEMA);
    assert_eq!(report.status, ReportStatus::Complete);
    assert_eq!(report.totals.main_checkouts.count, 1);
    assert_eq!(report.totals.linked_checkouts.count, 1);
    assert_eq!(report.totals.build_state.count, 5);
    assert_eq!(
        report.totals.build_state.logical_bytes,
        5043 + 70 + 700 + 315 + 9043
    );
    assert_eq!(report.totals.shared_stores.count, 2);
    assert_eq!(report.totals.toolchains.logical_bytes, 2000);
    let text = serde_json::to_string(&report).unwrap();
    let parsed: DevelopmentReport = serde_json::from_str(&text).unwrap();
    assert_eq!(parsed, report);
}

#[test]
fn a_workspace_that_does_not_exist_makes_the_report_partial() {
    let fixture = Fixture::new();
    let missing = fixture.workspace.join("missing");
    let scan = inspect(&[missing], &fixture.environment());
    assert!(!scan.workspaces[0].measured);
    assert_eq!(build_report(&scan, 0).status, ReportStatus::Partial);
}

#[test]
fn follows_no_symbolic_link_on_a_store_path_beneath_the_home_directory() {
    let fixture = Fixture::new();
    let outside = fixture.home.parent().unwrap().join("outside");
    write(&outside.join("registry/secret"), 99);
    std::os::unix::fs::symlink(&outside, fixture.home.join(".cargo")).unwrap();

    let scan = inspect(&[], &fixture.environment());
    let registry = scan
        .stores
        .iter()
        .find(|store| store.id == "cargo.registry")
        .unwrap();
    assert_eq!(registry.status, StoreStatus::Unreadable);
    assert_eq!(registry.measure.logical_bytes, 0);
    assert_eq!(scan.error_count, 1);
    assert_eq!(scan.errors[0].path, fixture.home.join(".cargo/registry"));
    assert_eq!(build_report(&scan, 0).status, ReportStatus::Partial);
}

/// Runs `scan` while no one may enter the directory `name` of the fixture's home. The
/// superuser searches every directory, so it returns none for the superuser.
fn without<T>(fixture: &Fixture, name: &str, scan: impl FnOnce() -> T) -> Option<T> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let data = fixture.home.join(name);
    if fs::symlink_metadata(&data).unwrap().uid() == 0 {
        return None;
    }
    fs::set_permissions(&data, fs::Permissions::from_mode(0o000)).unwrap();
    let result = scan();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    Some(result)
}

#[test]
fn reports_a_store_that_it_cannot_examine_as_unreadable() {
    let fixture = Fixture::new();
    let Some(scan) = without(&fixture, ".local", || inspect(&[], &fixture.environment())) else {
        return;
    };

    let mise = scan
        .stores
        .iter()
        .find(|store| store.id == "mise.installs")
        .unwrap();
    assert_eq!(mise.status, StoreStatus::Unreadable);
    assert!(scan.error_count >= 1);
}

#[test]
fn a_reporting_scan_hands_over_its_unread_entries_with_the_part_that_met_them() {
    let fixture = Fixture::new();
    let mut counts: Vec<(String, u64)> = Vec::new();
    // The module cache of Go is the second store that the scan measures.
    let reported = without(&fixture, "go", || {
        inspect_reporting(&[], &fixture.environment(), &mut |part, errors| {
            if let Part::Store(store) = part {
                counts.push((store.id.clone(), errors));
            }
        })
    });
    let Some(scan) = reported else {
        return;
    };

    assert!(scan.error_count >= 1);
    let at = |id: &str| counts.iter().position(|(store, _)| store == id).unwrap();
    let (before, failed) = (at("go.build-cache"), at("go.module-cache"));
    assert_eq!(counts[before].1, 0, "{counts:?}");
    // The count rises on the store that failed and never falls from one store to the next.
    assert!(counts[failed].1 >= 1, "{counts:?}");
    let rising = counts.windows(2).all(|pair| pair[0].1 <= pair[1].1);
    assert!(rising, "{counts:?}");
    assert_eq!(counts.last().unwrap().1, scan.error_count);
}

#[test]
fn inspects_overlapping_roots_once() {
    let fixture = Fixture::new();
    let repo = fixture.workspace.join("repo");
    let once = fixture.scan();
    let twice = inspect(
        &[
            fixture.workspace.clone(),
            repo.clone(),
            fixture.workspace.clone(),
        ],
        &fixture.environment(),
    );
    assert_eq!(twice.workspaces.len(), 1);
    assert_eq!(twice.checkouts, once.checkouts);

    // A checkout that two inner roots reach still counts once.
    let inner = inspect(
        &[repo.clone(), repo.join(".claude/worktrees")],
        &fixture.environment(),
    );
    assert_eq!(inner.checkouts.len(), 2);
}

#[test]
fn locates_the_pnpm_store_beneath_its_home_variable() {
    let fixture = Fixture::new();
    let pnpm = fixture.home.join("pnpm-home");
    write(&pnpm.join("store/v10/index"), 7);
    let mut environment = fixture.environment();
    environment
        .variables
        .insert("PNPM_HOME".to_owned(), pnpm.clone().into_os_string());
    let scan = inspect(&[], &environment);
    let store = scan
        .stores
        .iter()
        .find(|store| store.id == "pnpm.store")
        .unwrap();
    assert_eq!(store.path, pnpm.join("store"));
    assert_eq!(store.status, StoreStatus::Present);
}

#[test]
fn reports_each_virtual_machine_with_the_checkout_that_holds_it() {
    let fixture = Fixture::new();
    let repo = fixture.workspace.join("repo");
    // A checkout that runs a container engine of its own, as Colima lays
    // one out, and the same layout at Colima's own location.
    let own = repo.join(".colima/_lima/colima");
    write(&own.join("lima.yaml"), 30);
    write(&own.join("diffdisk"), 5000);
    write(&repo.join(".colima/_lima/_disks/colima/datadisk"), 7000);
    write(&fixture.home.join(".colima/_lima/colima/lima.yaml"), 30);
    write(&fixture.home.join(".colima/_lima/colima/diffdisk"), 900);
    // A file named for a disk proves no machine without its configuration.
    write(&repo.join("notes/diffdisk"), 10);

    let scan = fixture.scan();
    let held: Vec<_> = scan
        .stores
        .iter()
        .filter(|store| store.id == "lima.machine")
        .collect();
    assert_eq!(held.len(), 2);
    for machine in &held {
        assert_eq!(machine.class, StoreClass::Machine);
        assert_eq!(machine.owner.as_deref(), Some(repo.as_path()));
    }
    assert!(held.iter().any(|machine| machine.path == own));
    let shared = scan
        .stores
        .iter()
        .find(|store| store.id == "colima.machines")
        .unwrap();
    assert_eq!(shared.status, StoreStatus::Present);
    assert_eq!(shared.owner, None);
    assert_eq!(shared.measure.logical_bytes, 930);

    // A machines directory inside a workspace counts once: each machine in
    // it stands in the report, and the directory as a whole does not.
    let inside = fixture.workspace.join("engines");
    write(&inside.join("_lima/colima/lima.yaml"), 30);
    write(&inside.join("_lima/colima/diffdisk"), 600);
    let mut environment = fixture.environment();
    environment
        .variables
        .insert("COLIMA_HOME".to_owned(), inside.clone().into_os_string());
    let moved = inspect(std::slice::from_ref(&fixture.workspace), &environment);
    assert!(
        moved
            .stores
            .iter()
            .all(|store| store.id != "colima.machines")
    );
    let counted: u64 = moved
        .stores
        .iter()
        .filter(|store| store.path.starts_with(&inside))
        .map(|store| store.measure.logical_bytes)
        .sum();
    assert_eq!(counted, 630);

    // The checkout's own size leaves its machines out, and the report sums
    // them in a class of their own.
    let main = scan.checkouts.iter().find(|c| c.path == repo).unwrap();
    assert!(main.own.logical_bytes < 5000);
    let report = build_report(&scan, 0);
    assert_eq!(report.totals.machines.count, 3);
    assert_eq!(report.totals.machines.logical_bytes, 30 + 5000 + 7000 + 930);
}

#[test]
fn a_marker_that_is_a_symbolic_link_proves_no_store() {
    let fixture = Fixture::new();
    let elsewhere = fixture.home.join("elsewhere");
    write(&elsewhere.join("real-http/0/response"), 20);
    let pip = elsewhere.join("pip");
    fs::create_dir_all(&pip).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("real-http"), pip.join("http-v2")).unwrap();
    let mut environment = fixture.environment();
    environment
        .variables
        .insert("PIP_CACHE_DIR".to_owned(), pip.clone().into_os_string());
    let scan = inspect(&[], &environment);
    let store = scan.stores.iter().find(|store| store.id == "pip.cache");
    assert_eq!(
        store.map(|store| (store.status, store.path.clone())),
        Some((StoreStatus::Unrecognized, pip))
    );
}

#[test]
fn a_uv_cache_without_a_lock_is_found_by_its_archives() {
    let fixture = Fixture::new();
    let home = &fixture.home;
    // An older uv writes no lock at the cache's root.
    write(&home.join(".cache/uv/CACHEDIR.TAG"), 43);
    write(&home.join(".cache/uv/archive-v0/wheel/file.py"), 70);
    let scan = inspect(&[], &fixture.environment());
    let store = scan.stores.iter().find(|store| store.id == "uv.cache");
    assert_eq!(
        store.map(|store| (store.status, store.path.clone())),
        Some((StoreStatus::Present, home.join(".cache/uv")))
    );
}
