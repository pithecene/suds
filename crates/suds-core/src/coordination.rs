//! The protocol that every removal of development storage follows, whether maintenance, a person's reclaim, or a
//! person's trim of a store makes it. A run of removals holds the maintenance lock throughout, so no maintenance run
//! measures while the removals change what a measure counts. Immediately before each removal, each pass in progress
//! that counted what the removal changes takes the stale mark, and the mark reaches the disk before the removal.

use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::development::outermost;
use crate::registry::{self, CoordinationLock};
use crate::state::{self, Directories, MaintainCursor, MaintainCursorMode};

/// The path of the lock that a maintenance run and every other run of removals take, in `directories`.
pub(crate) fn maintenance_lock(directories: &Directories) -> PathBuf {
    directories.pressure().with_extension("maintain.lock")
}

/// A run of removals outside maintenance, which holds the maintenance lock until it ends. Each removal first marks
/// the observation's pass and the reclaiming pass wherever either one counted what the removal changes.
pub struct Mutation {
    _lock: CoordinationLock,
    observe: ObservationGuard,
    reclaim: ObservationGuard,
}

impl Mutation {
    /// Takes the maintenance lock in `directories`. A maintenance run that holds the lock ends within its own
    /// budget, so the wait for it ends too. A termination signal of the process also ends the wait.
    pub fn begin(directories: &Directories) -> Result<Mutation, String> {
        let lock = registry::lock_bounded(
            &maintenance_lock(directories),
            &AtomicBool::new(false),
            Duration::MAX,
            "a run of removals",
        )?;
        Ok(Mutation {
            _lock: lock,
            observe: ObservationGuard::new(
                directories.maintain_cursor(MaintainCursorMode::Observe),
            ),
            reclaim: ObservationGuard::new(
                directories.maintain_cursor(MaintainCursorMode::Reclaim),
            ),
        })
    }

    /// Runs immediately before a removal from the store `id` at `path`, which the plan bound as the directory
    /// `identity`. A failure refuses the removal.
    pub fn before_store_removal(
        &mut self,
        id: &str,
        path: Option<&Path>,
        identity: Option<(u64, u64)>,
    ) -> Result<(), String> {
        let counted = |pass: &Pass| counted_store(pass, id, path, identity);
        self.observe.before_removal(&counted)?;
        self.reclaim.before_removal(&counted).map(|_| ())
    }

    /// Runs immediately before the removal of `removed`, which changes the checkouts `checkouts`. A failure refuses
    /// the removal.
    pub fn before_checkout_removal(
        &mut self,
        removed: &Path,
        checkouts: &[&Path],
    ) -> Result<(), String> {
        let counted = |pass: &Pass| counted_removal(pass, removed, checkouts);
        self.observe.before_removal(&counted)?;
        self.reclaim.before_removal(&counted).map(|_| ())
    }
}

/// A pass in progress, with the roots that it walks and the paths and the identities of the checkouts that it
/// completed, which one run reads once.
pub(crate) struct Pass {
    cursor: MaintainCursor,
    /// The roots that lie beneath no other root, which alone the pass walks.
    roots: Vec<PathBuf>,
    completed_paths: HashSet<PathBuf>,
    completed: OnceCell<Result<HashSet<(u64, u64)>, String>>,
}

impl Pass {
    pub(crate) fn of(cursor: MaintainCursor) -> Pass {
        Pass {
            roots: outermost(&cursor.roots).into_iter().cloned().collect(),
            completed_paths: cursor.completed_checkouts.iter().cloned().collect(),
            cursor,
            completed: OnceCell::new(),
        }
    }

    /// The device and inode of each checkout that the pass completed and that still stands. A checkout that no longer
    /// stands is no checkout that a removal changes, and a checkout that Suds cannot read refuses the removal.
    fn completed_checkouts(&self) -> Result<&HashSet<(u64, u64)>, String> {
        let completed = self.completed.get_or_init(|| {
            let mut identities = HashSet::new();
            for checkout in &self.cursor.completed_checkouts {
                match directory_identity(checkout) {
                    Ok(identity) => {
                        identities.insert(identity);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        return Err(format!("could not read {}: {err}", checkout.display()));
                    }
                }
            }
            Ok(identities)
        });
        completed.as_ref().map_err(Clone::clone)
    }

    /// The lineage of each store whose size the pass recorded, whether as a configured store or as a store that a
    /// workspace held. A store that no longer stands is no store that a removal changes.
    fn completed_store_lineages(&self) -> Result<Vec<Vec<(u64, u64)>>, String> {
        let mut lineages = Vec::new();
        for measure in &self.cursor.store_measures {
            if measure.allocated_bytes.is_none() {
                continue;
            }
            let path = measure.path.as_path();
            match lineage(path) {
                Ok(found) => lineages.push(found),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(format!("could not resolve {}: {err}", path.display())),
            }
        }
        Ok(lineages)
    }
}

/// A pass in progress as one run's removals find it. The maintenance lock keeps every other run from changing the pass, so
/// one reading serves the whole run.
pub(crate) struct ObservationGuard {
    path: PathBuf,
    /// The first reading of the pass, once a removal asked for it: the pass, none where no pass stands, or the
    /// failure that refuses every removal of the run.
    pass: Option<Result<Option<Pass>, String>>,
    /// The pass as it stood before this guard took the stale mark for it, which [`ObservationGuard::settle`] may
    /// restore once the run measured what its removals freed.
    unmarked: Option<MaintainCursor>,
    /// The removals since this guard took the mark that the pass counted, which a settlement must account for whole.
    counted_removals: usize,
}

impl ObservationGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        ObservationGuard {
            path,
            pass: None,
            unmarked: None,
            counted_removals: 0,
        }
    }

    /// Runs immediately before a removal. Where `counted` shows that the observation's pass counted what the removal
    /// changes, the pass takes the stale mark. The state directory then syncs before every removal. No mark, and no
    /// earlier write or retirement of a cursor, can then turn back after a power loss that keeps the removal. A
    /// failure refuses the removal. The result states whether the pass counted what the removal changes.
    pub(crate) fn before_removal(
        &mut self,
        counted: &dyn Fn(&Pass) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let read = self.pass.get_or_insert_with(|| {
            state::read_maintain_cursor_before_removal(&self.path)
                .map(|cursor| cursor.map(Pass::of))
        });
        let pass = match read {
            Err(failure) => return Err(failure.clone()),
            Ok(pass) => pass,
        };
        // A pass that another run marked stays stale whatever this run removes, so only a pass that this guard may settle
        // asks what the removal changes.
        let mut was_counted = false;
        if let Some(pass) = pass
            && (!pass.cursor.measurement_invalidated || self.unmarked.is_some())
            && counted(pass)?
        {
            was_counted = true;
            self.counted_removals += 1;
            if !pass.cursor.measurement_invalidated {
                let stale = MaintainCursor {
                    measurement_invalidated: true,
                    ..pass.cursor.clone()
                };
                state::write_maintain_cursor(&self.path, &stale)?;
                self.unmarked = Some(pass.cursor.clone());
                pass.cursor = stale;
            }
        }
        state::sync_parent(&self.path)?;
        Ok(was_counted)
    }

    /// Lifts the stale mark that this guard took and writes the pass that `settle` makes of it, once the caller measured
    /// `accounted` of the removals that the pass counted. The mark stays where the pass counted a removal that the
    /// caller did not measure, where `settle` makes no pass, and on a pass that this guard did not mark. The mark stood during each removal, so a
    /// power loss before this call leaves the pass stale, never wrong.
    pub(crate) fn settle(
        &mut self,
        accounted: usize,
        settle: &dyn Fn(&MaintainCursor) -> Option<MaintainCursor>,
    ) -> Result<(), String> {
        if accounted != self.counted_removals {
            return Ok(());
        }
        // A settlement that cannot replace what the pass counted leaves the mark.
        let Some(settled) = self.unmarked.as_ref().and_then(settle) else {
            return Ok(());
        };
        self.unmarked = None;
        self.counted_removals = 0;
        state::write_maintain_cursor(&self.path, &settled)?;
        state::sync_parent(&self.path)?;
        if let Some(Ok(Some(pass))) = self.pass.as_mut() {
            pass.cursor = settled;
        }
        Ok(())
    }
}

/// Whether `pass` counted what the removal of `removed` changes in the checkouts `checkouts`. A pass counts a
/// completed checkout under any path. A root of the pass inside one of the checkouts found no checkout, so the pass
/// counted what lies beneath it as workspace bytes. A completed store counts wherever the removal overlaps it.
pub(crate) fn counted_removal(
    pass: &Pass,
    removed: &Path,
    checkouts: &[&Path],
) -> Result<bool, String> {
    let completed = pass.completed_checkouts()?;
    let mut checkout_identities = Vec::new();
    for checkout in checkouts {
        if pass.completed_paths.contains(*checkout) {
            return Ok(true);
        }
        let identity = directory_identity(checkout)
            .map_err(|err| format!("could not read {}: {err}", checkout.display()))?;
        if completed.contains(&identity) {
            return Ok(true);
        }
        checkout_identities.push(identity);
    }
    let removed_lineage = lineage(removed)
        .map_err(|err| format!("could not resolve {}: {err}", removed.display()))?;
    if pass.cursor.workspaces_counted {
        for root in &pass.roots {
            let root_lineage = match lineage(root) {
                Ok(root_lineage) => root_lineage,
                // A root that no longer stands may have moved, with the bytes that the pass counted beneath it.
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
                Err(err) => return Err(format!("could not resolve {}: {err}", root.display())),
            };
            let inside_a_checkout = root_lineage[1..]
                .iter()
                .any(|ancestor| checkout_identities.contains(ancestor));
            if inside_a_checkout && overlap(&removed_lineage, &root_lineage) {
                return Ok(true);
            }
        }
    }
    let stores = pass.completed_store_lineages()?;
    Ok(stores.iter().any(|store| overlap(&removed_lineage, store)))
}

/// Whether `pass` counted the store `id` at `path`, bound by the plan as the directory `identity`. A completed store
/// counts, as does a store that overlaps a root once the pass counted the workspaces, a store inside a completed
/// checkout, and a store that overlaps a completed store. A failure to settle the overlap refuses the removal.
pub(crate) fn counted_store(
    pass: &Pass,
    id: &str,
    path: Option<&Path>,
    identity: Option<(u64, u64)>,
) -> Result<bool, String> {
    if pass
        .cursor
        .completed_stores
        .iter()
        .any(|completed| completed == id)
    {
        return Ok(true);
    }
    let Some(path) = path else {
        return Ok(false);
    };
    let store_lineage = bound_lineage(path, identity)?;
    if pass.cursor.workspaces_counted && overlaps_a_root(&store_lineage, &pass.roots)? {
        return Ok(true);
    }
    let completed = pass.completed_checkouts()?;
    if store_lineage
        .iter()
        .any(|ancestor| completed.contains(ancestor))
    {
        return Ok(true);
    }
    let stores = pass.completed_store_lineages()?;
    Ok(stores.iter().any(|store| overlap(&store_lineage, store)))
}

/// Whether two lineages overlap, either one beneath the other.
fn overlap(one: &[(u64, u64)], other: &[(u64, u64)]) -> bool {
    one.contains(&other[0]) || other.contains(&one[0])
}

/// The device and inode of the directory that `path` names. The comparison asks which directory each path names, so
/// the reading follows a link on purpose.
fn directory_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

/// The lineage of the store at `store`, which must still be the directory `bound` that the plan bound.
fn bound_lineage(store: &Path, bound: Option<(u64, u64)>) -> Result<Vec<(u64, u64)>, String> {
    let store_lineage =
        lineage(store).map_err(|err| format!("could not resolve {}: {err}", store.display()))?;
    if bound != Some(store_lineage[0]) {
        return Err(format!(
            "{} is no longer the directory that the plan bound",
            store.display()
        ));
    }
    Ok(store_lineage)
}

/// Whether the store of lineage `store_lineage` and one of `roots` overlap, either one beneath the other. The check
/// compares device and inode along each side's ancestry, so a linked parent or a firmlink cannot hide an overlap. A
/// missing root counts as an overlap, since it may have moved with what the pass counted.
fn overlaps_a_root(store_lineage: &[(u64, u64)], roots: &[PathBuf]) -> Result<bool, String> {
    for root in roots {
        let root_lineage = match lineage(root) {
            Ok(root_lineage) => root_lineage,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(err) => return Err(format!("could not resolve {}: {err}", root.display())),
        };
        if overlap(store_lineage, &root_lineage) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The device and inode of `dir` and of each directory above it, up to the filesystem's root. The path resolves
/// first, so reading each component's metadata follows no link.
fn lineage(dir: &Path) -> std::io::Result<Vec<(u64, u64)>> {
    use std::os::unix::fs::MetadataExt;
    let resolved = std::fs::canonicalize(dir)?;
    resolved
        .ancestors()
        .map(|ancestor| std::fs::symlink_metadata(ancestor).map(|meta| (meta.dev(), meta.ino())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state directory under a mode that lets a writer create and rename its files but not open the directory to
    /// sync it. The superuser opens every directory, so a test holds only for an ordinary user.
    fn unsyncable(state: &Path) -> bool {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if std::fs::symlink_metadata(state).unwrap().uid() == 0 {
            return false;
        }
        std::fs::set_permissions(state, std::fs::Permissions::from_mode(0o300)).unwrap();
        true
    }

    /// Every removal syncs the state directory, although an earlier removal of the run synced it already, so a cursor
    /// that the run wrote or retired between two removals reaches the disk before the second.
    #[test]
    fn every_removal_syncs_the_state_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::TempDir::new().unwrap();
        let mut guard = ObservationGuard::new(dir.path().join("maintain-cursor-observe.json"));
        guard.before_removal(&|_| Ok(true)).unwrap();
        if !unsyncable(dir.path()) {
            return;
        }
        let second = guard.before_removal(&|_| Ok(true));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            second
                .as_ref()
                .is_err_and(|failure| failure.contains("could not sync")),
            "{second:?}"
        );
    }

    /// A failed reading of the observation refuses every later removal of the run, even once the cursor reads.
    #[test]
    fn a_failed_reading_of_the_observation_holds_for_the_run() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("maintain-cursor-observe.json");
        std::os::unix::fs::symlink(dir.path().join("elsewhere.json"), &path).unwrap();
        let mut guard = ObservationGuard::new(path.clone());
        let first = guard.before_removal(&|_| Ok(true));
        std::fs::remove_file(&path).unwrap();
        let second = guard.before_removal(&|_| Ok(true));
        assert!(first.is_err(), "{first:?}");
        assert_eq!(second, first);
    }

    /// Whether the store at `store`, bound as `bound`, overlaps one of `roots`.
    fn store_overlaps_a_root(
        store: &Path,
        bound: Option<(u64, u64)>,
        roots: &[PathBuf],
    ) -> Result<bool, String> {
        overlaps_a_root(&bound_lineage(store, bound)?, roots)
    }

    /// The resolved base of `dir`, with each directory of `paths` beneath it, and a link named `alias` to `target`.
    fn beside_a_link(dir: &tempfile::TempDir, paths: &[&str], target: &str) -> (PathBuf, PathBuf) {
        let base = std::fs::canonicalize(dir.path()).unwrap();
        for path in paths {
            std::fs::create_dir_all(base.join(path)).unwrap();
        }
        let alias = base.join("alias");
        std::os::unix::fs::symlink(base.join(target), &alias).unwrap();
        (base, alias)
    }

    /// Runs `judge` with a directory `sealed` beside `base`, holding `inner`, which no one may read, and checks that
    /// the judgment fails with `cause` and names the sealed directory. The superuser reads every directory, so the
    /// check holds only for an ordinary user.
    fn refused_beside_a_sealed_directory(
        cause: &str,
        judge: &dyn Fn(&Path, &Path) -> Result<bool, String>,
    ) {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let sealed = base.join("sealed");
        std::fs::create_dir_all(sealed.join("inner")).unwrap();
        if std::fs::symlink_metadata(&base).unwrap().uid() == 0 {
            return;
        }
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = judge(&base, &sealed);
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result
                .as_ref()
                .is_err_and(|failure| failure.contains(cause) && failure.contains("sealed")),
            "{result:?}"
        );
    }

    /// The device and inode of `dir`.
    fn identity_of(dir: &Path) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(dir).unwrap();
        Some((meta.dev(), meta.ino()))
    }

    /// A store and a root overlap in either orientation, and through a linked spelling of either one. A root that no
    /// longer stands overlaps, since it may have moved with what the pass counted.
    #[test]
    fn a_store_overlaps_a_root_beneath_above_or_through_a_link() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let workspace = base.join("workspace");
        let cache = workspace.join("go-build");
        let shard = cache.join("00");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&shard).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(&workspace, &alias).unwrap();
        let bound = identity_of(&cache);
        let overlaps = |store: &Path, roots: &[PathBuf]| store_overlaps_a_root(store, bound, roots);
        assert_eq!(overlaps(&cache, std::slice::from_ref(&workspace)), Ok(true));
        assert_eq!(overlaps(&cache, std::slice::from_ref(&shard)), Ok(true));
        assert_eq!(
            overlaps(&alias.join("go-build"), std::slice::from_ref(&workspace)),
            Ok(true)
        );
        assert_eq!(overlaps(&cache, &[alias]), Ok(true));
        assert_eq!(overlaps(&cache, &[elsewhere]), Ok(false));
        assert_eq!(overlaps(&cache, &[base.join("gone")]), Ok(true));
    }

    /// On macOS a firmlink names a directory of the data volume by a second path that resolves to itself. A root
    /// spelled through the data volume still overlaps the store that its usual path holds.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_store_overlaps_a_root_spelled_through_the_data_volume() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let cache = base.join("go-build");
        std::fs::create_dir_all(&cache).unwrap();
        let through_data = Path::new("/System/Volumes/Data").join(base.strip_prefix("/").unwrap());
        if !through_data.is_dir() {
            return;
        }
        assert_ne!(std::fs::canonicalize(&through_data).unwrap(), base);
        assert_eq!(
            store_overlaps_a_root(&cache, identity_of(&cache), &[through_data]),
            Ok(true)
        );
    }

    /// A store whose path now names another directory than the one the plan bound, as after a linked parent changed,
    /// refuses the removal rather than settle the overlap for the wrong directory.
    #[test]
    fn a_store_that_moved_since_the_plan_refuses_the_removal() {
        let dir = tempfile::TempDir::new().unwrap();
        let (base, alias) = beside_a_link(
            &dir,
            &["workspace/go-build", "elsewhere/go-build"],
            "elsewhere",
        );
        let counted = base.join("workspace").join("go-build");
        let result = store_overlaps_a_root(
            &alias.join("go-build"),
            identity_of(&counted),
            &[base.join("workspace")],
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|failure| failure.contains("no longer the directory")),
            "{result:?}"
        );
    }

    /// A root that Suds cannot resolve refuses the removal and names its cause, since its bytes may hold the store.
    #[test]
    fn an_unresolvable_root_refuses_the_removal_and_names_it() {
        refused_beside_a_sealed_directory("could not resolve", &|base, sealed| {
            let cache = base.join("go-build");
            std::fs::create_dir_all(&cache).unwrap();
            store_overlaps_a_root(&cache, identity_of(&cache), &[sealed.join("inner")])
        });
    }

    /// A pass that completed `completed` and nothing else.
    fn completed(completed: Vec<PathBuf>) -> MaintainCursor {
        MaintainCursor {
            schema: state::MAINTAIN_CURSOR_SCHEMA.to_owned(),
            mode: MaintainCursorMode::Observe,
            roots: Vec::new(),
            completed_checkouts: completed,
            pending_checkouts: Vec::new(),
            completed_stores: Vec::new(),
            discovered_machine_paths: Vec::new(),
            accumulated_usage_bytes: 1,
            workspaces_counted: true,
            had_errors: false,
            measurement_invalidated: false,
            dedup: state::CursorDedup::default(),
            updated_at: "2096-10-02T07:06:40Z".to_owned(),
            store_measures: Vec::new(),
        }
    }

    /// The guard settles the pass that it marked only once the caller accounted for every removal that the pass
    /// counted. Until then the mark stands, and the settlement then writes the pass that the caller makes of it, unmarked.
    #[test]
    fn a_settlement_needs_every_counted_removal() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("maintain-cursor-observe.json");
        state::write_maintain_cursor(&path, &completed(Vec::new())).unwrap();
        let mut guard = ObservationGuard::new(path.clone());
        assert!(guard.before_removal(&|_| Ok(true)).unwrap());
        assert!(guard.before_removal(&|_| Ok(true)).unwrap());
        let lowered = |cursor: &MaintainCursor| {
            Some(MaintainCursor {
                accumulated_usage_bytes: 0,
                ..cursor.clone()
            })
        };
        guard.settle(1, &lowered).unwrap();
        assert!(
            state::read_maintain_cursor(&path)
                .unwrap()
                .measurement_invalidated
        );
        guard.settle(2, &lowered).unwrap();
        let settled = state::read_maintain_cursor(&path).unwrap();
        assert!(!settled.measurement_invalidated);
        assert_eq!(settled.accumulated_usage_bytes, 0);
        // A later counted removal marks the settled pass again.
        assert!(guard.before_removal(&|_| Ok(true)).unwrap());
        assert!(
            state::read_maintain_cursor(&path)
                .unwrap()
                .measurement_invalidated
        );
    }

    /// A pass counts a checkout that it completed under the same path or under a linked one, and no other. A
    /// completed checkout that no longer stands is no checkout of the removal.
    #[test]
    fn a_pass_counts_a_checkout_that_it_completed_under_any_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let (base, alias) = beside_a_link(
            &dir,
            &["workspace/repo/target", "workspace/other"],
            "workspace",
        );
        let checkout = base.join("workspace").join("repo");
        let other = base.join("workspace").join("other");
        let target = checkout.join("target");
        let counted = |paths: Vec<PathBuf>| {
            counted_removal(&Pass::of(completed(paths)), &target, &[&checkout])
        };
        assert_eq!(counted(vec![checkout.clone()]), Ok(true));
        assert_eq!(counted(vec![alias.join("repo")]), Ok(true));
        assert_eq!(counted(vec![other.clone()]), Ok(false));
        assert_eq!(counted(vec![base.join("gone"), other]), Ok(false));
        assert_eq!(counted(Vec::new()), Ok(false));
    }

    /// A completed checkout that Suds cannot read may be the checkout of the removal, so the removal stops and names
    /// it.
    #[test]
    fn an_unreadable_completed_checkout_refuses_the_removal_and_names_it() {
        refused_beside_a_sealed_directory("could not read", &|base, sealed| {
            let checkout = base.join("repo");
            std::fs::create_dir_all(&checkout).unwrap();
            counted_removal(
                &Pass::of(completed(vec![sealed.join("inner")])),
                &checkout,
                &[&checkout],
            )
        });
    }

    /// A run of removals waits while a maintenance run holds the lock, and begins once that run ends.
    #[test]
    fn a_run_of_removals_waits_for_a_maintenance_run() {
        let dir = tempfile::TempDir::new().unwrap();
        let directories = Directories {
            state: dir.path().to_path_buf(),
            config: dir.path().to_path_buf(),
        };
        let held = registry::lock(&maintenance_lock(&directories)).unwrap();
        let (began, waited) = std::sync::mpsc::channel();
        let waiting = directories.clone();
        let removals = std::thread::spawn(move || {
            let mutation = Mutation::begin(&waiting);
            began.send(()).unwrap();
            mutation.map(|_| ())
        });
        assert!(
            waited
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err()
        );
        drop(held);
        waited
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(removals.join().unwrap(), Ok(()));
    }

    /// A pass that completed the stores `stores`, each measured at its path.
    fn completed_stores(stores: &[(&str, &Path)]) -> MaintainCursor {
        MaintainCursor {
            completed_stores: stores.iter().map(|(id, _)| (*id).to_owned()).collect(),
            store_measures: stores
                .iter()
                .map(|(id, path)| state::StoreMeasure {
                    id: (*id).to_owned(),
                    path: crate::organize::native::NativePath::new(path.to_path_buf()),
                    allocated_bytes: Some(1),
                    unmeasured_reason: None,
                    budget_bytes: None,
                    measured_at: "2096-10-02T07:06:40Z".to_owned(),
                })
                .collect(),
            workspaces_counted: false,
            ..completed(Vec::new())
        }
    }

    /// Git removes a linked checkout's own record from its main checkout too, so the removal counts in a pass that
    /// completed the main checkout.
    #[test]
    fn the_removal_of_a_linked_checkout_counts_where_the_pass_completed_its_main_checkout() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let main = base.join("repo");
        let linked = base.join("repo").join(".worktrees").join("feature");
        std::fs::create_dir_all(&linked).unwrap();
        let pass = Pass::of(completed(vec![main.clone()]));
        assert_eq!(counted_removal(&pass, &linked, &[&linked, &main]), Ok(true));
        assert_eq!(counted_removal(&pass, &linked, &[&linked]), Ok(false));
    }

    /// A pass whose root lies inside a checkout found no checkout there, and it counted what lies beneath the root as
    /// the workspace's own bytes. A pass whose root holds the checkout found the checkout instead.
    #[test]
    fn a_removal_beneath_a_root_inside_its_checkout_counts_in_the_workspace() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let repo = base.join("repo");
        let packages = repo.join("packages");
        let target = packages.join("app").join("target");
        std::fs::create_dir_all(&target).unwrap();
        let rooted = |root: &Path| {
            Pass::of(MaintainCursor {
                roots: vec![root.to_path_buf()],
                ..completed(Vec::new())
            })
        };
        assert_eq!(
            counted_removal(&rooted(&packages), &target, &[&repo]),
            Ok(true)
        );
        assert_eq!(
            counted_removal(&rooted(&base), &target, &[&repo]),
            Ok(false)
        );
        // The pass walks only the outer of two nested roots, and it finds the checkout there, so the inner root counts
        // nothing as workspace bytes.
        let nested = Pass::of(MaintainCursor {
            roots: vec![base.clone(), packages.clone()],
            ..completed(Vec::new())
        });
        assert_eq!(counted_removal(&nested, &target, &[&repo]), Ok(false));
    }

    /// A pass records the size of a store that a workspace held when it completes the workspace, though the store is
    /// no configured store of the pass, so a removal within it counts. A store that the pass could not measure holds
    /// nothing that it counted.
    #[test]
    fn a_removal_within_a_store_that_a_workspace_held_counts() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let toolchain = base.join("vcpkg");
        let checkout = toolchain.join("ports").join("tool");
        let target = checkout.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let measured = |allocated_bytes: Option<u64>| {
            let mut cursor = completed_stores(&[("vcpkg.checkout", &toolchain)]);
            cursor.completed_stores.clear();
            cursor.store_measures[0].allocated_bytes = allocated_bytes;
            Pass::of(cursor)
        };
        assert_eq!(
            counted_removal(&measured(Some(1)), &target, &[&checkout]),
            Ok(true)
        );
        assert_eq!(
            counted_removal(&measured(None), &target, &[&checkout]),
            Ok(false)
        );
    }

    /// A store that the pass completed holds what it measured, so a trim or a removal that overlaps it counts, whatever
    /// the store's own identifier.
    #[test]
    fn a_change_within_a_completed_store_counts() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let registry = base.join("cargo").join("registry");
        let pip = registry.join("pip");
        let elsewhere = base.join("elsewhere");
        std::fs::create_dir_all(&pip).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let pass = Pass::of(completed_stores(&[("cargo.registry", &registry)]));
        assert_eq!(
            counted_store(&pass, "pip.cache", Some(&pip), identity_of(&pip)),
            Ok(true)
        );
        assert_eq!(
            counted_store(&pass, "uv.cache", Some(&elsewhere), identity_of(&elsewhere)),
            Ok(false)
        );
        let checkout = base.join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        assert_eq!(counted_removal(&pass, &pip, &[&checkout]), Ok(true));
    }

    /// A store inside a checkout that the pass completed counts with the checkout's bytes.
    #[test]
    fn a_store_inside_a_completed_checkout_counts() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let checkout = base.join("repo");
        let cache = checkout.join(".cache").join("uv");
        std::fs::create_dir_all(&cache).unwrap();
        let pass = Pass::of(MaintainCursor {
            workspaces_counted: false,
            ..completed(vec![checkout])
        });
        assert_eq!(
            counted_store(&pass, "uv.cache", Some(&cache), identity_of(&cache)),
            Ok(true)
        );
    }
}
