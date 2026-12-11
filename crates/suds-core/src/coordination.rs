//! The protocol that every removal of development storage follows, whether maintenance, a person's reclaim, or a
//! person's trim of a store makes it. A run of removals holds the maintenance lock throughout, so no maintenance run
//! measures while the removals change what a measure counts. Immediately before each removal, each pass in progress
//! that counted what the removal changes takes the stale mark, and the mark reaches the disk before the removal.

use std::path::{Path, PathBuf};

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
    /// budget, so the wait for it ends too.
    pub fn begin(directories: &Directories) -> Result<Mutation, String> {
        let lock = registry::lock(&maintenance_lock(directories))?;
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
        let counted = |cursor: &MaintainCursor| counted_store(cursor, id, path, identity);
        self.observe.before_removal(&counted)?;
        self.reclaim.before_removal(&counted)
    }

    /// Runs immediately before a removal from the checkout at `checkout`, the checkout itself included. A failure
    /// refuses the removal.
    pub fn before_checkout_removal(&mut self, checkout: &Path) -> Result<(), String> {
        let counted = |cursor: &MaintainCursor| counted_checkout(cursor, checkout);
        self.observe.before_removal(&counted)?;
        self.reclaim.before_removal(&counted)
    }
}

/// A pass in progress as one run's removals find it. The maintenance lock keeps every other run from changing the pass, so
/// one reading serves the whole run.
pub(crate) struct ObservationGuard {
    path: PathBuf,
    /// The first reading of the pass, once a removal asked for it: the pass, none where no pass stands, or the
    /// failure that refuses every removal of the run.
    pass: Option<Result<Option<MaintainCursor>, String>>,
}

impl ObservationGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        ObservationGuard { path, pass: None }
    }

    /// Runs immediately before a removal. Where `counted` shows that the observation's pass counted what the removal
    /// changes, the pass takes the stale mark. The state directory then syncs before every removal. No mark, and no
    /// earlier write or retirement of a cursor, can then turn back after a power loss that keeps the removal. A
    /// failure refuses the removal.
    pub(crate) fn before_removal(
        &mut self,
        counted: &dyn Fn(&MaintainCursor) -> Result<bool, String>,
    ) -> Result<(), String> {
        let pass = self
            .pass
            .get_or_insert_with(|| state::read_maintain_cursor_before_removal(&self.path));
        let cursor = match pass {
            Err(failure) => return Err(failure.clone()),
            Ok(cursor) => cursor,
        };
        if let Some(cursor) = cursor
            && !cursor.measurement_invalidated
            && counted(cursor)?
        {
            let stale = MaintainCursor {
                measurement_invalidated: true,
                ..cursor.clone()
            };
            state::write_maintain_cursor(&self.path, &stale)?;
            *cursor = stale;
        }
        state::sync_parent(&self.path)
    }
}

/// Whether the pass of `cursor` counted the checkout at `checkout`. A pass counts a checkout's bytes, its build state
/// and its stores included, once it completes the checkout. The pass may name the checkout by another path, so the
/// check also compares device and inode. A failure to read a checkout refuses the removal and names it.
pub(crate) fn counted_checkout(cursor: &MaintainCursor, checkout: &Path) -> Result<bool, String> {
    if cursor
        .completed_checkouts
        .iter()
        .any(|completed| completed == checkout)
    {
        return Ok(true);
    }
    if cursor.completed_checkouts.is_empty() {
        return Ok(false);
    }
    let identity = directory_identity(checkout)
        .map_err(|err| format!("could not read {}: {err}", checkout.display()))?;
    for completed in &cursor.completed_checkouts {
        match directory_identity(completed) {
            Ok(other) if other == identity => return Ok(true),
            Ok(_) => {}
            // A checkout that no longer stands is no checkout that stands at `checkout`.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("could not read {}: {err}", completed.display())),
        }
    }
    Ok(false)
}

/// The device and inode of the directory that `path` names. The comparison asks which directory each path names, so
/// the reading follows a link on purpose.
fn directory_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

/// Whether the pass of `cursor` counted the store `id` at `path`, which the plan bound as the directory `identity`. A configured store counts once the pass completes it. A
/// store that overlaps a root outside every checkout also counts in the workspace's own bytes, once the pass counted
/// the workspaces. A failure to settle the overlap refuses the removal and names its cause.
pub(crate) fn counted_store(
    cursor: &MaintainCursor,
    id: &str,
    path: Option<&Path>,
    identity: Option<(u64, u64)>,
) -> Result<bool, String> {
    if cursor
        .completed_stores
        .iter()
        .any(|completed| completed == id)
    {
        return Ok(true);
    }
    match path {
        Some(path) if cursor.workspaces_counted => overlaps_a_root(path, identity, &cursor.roots),
        _ => Ok(false),
    }
}

/// Whether the store at `store` and one of `roots` overlap, either one beneath the other. The store must still be
/// the directory `bound` that the plan bound. The check compares device and inode along each side's ancestry, so a
/// linked parent or a firmlink cannot hide an overlap. A missing root counts as an overlap, since it may have moved
/// with what the pass counted.
fn overlaps_a_root(
    store: &Path,
    bound: Option<(u64, u64)>,
    roots: &[PathBuf],
) -> Result<bool, String> {
    let store_lineage =
        lineage(store).map_err(|err| format!("could not resolve {}: {err}", store.display()))?;
    let store_identity = store_lineage[0];
    if bound != Some(store_identity) {
        return Err(format!(
            "{} is no longer the directory that the plan bound",
            store.display()
        ));
    }
    for root in roots {
        let root_lineage = match lineage(root) {
            Ok(root_lineage) => root_lineage,
            // A root that no longer stands may have moved, with the bytes that the pass counted beneath it.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(err) => return Err(format!("could not resolve {}: {err}", root.display())),
        };
        if store_lineage.contains(&root_lineage[0]) || root_lineage.contains(&store_identity) {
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
        let overlaps = |store: &Path, roots: &[PathBuf]| overlaps_a_root(store, bound, roots);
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
            overlaps_a_root(&cache, identity_of(&cache), &[through_data]),
            Ok(true)
        );
    }

    /// A store whose path now names another directory than the one the plan bound, as after a linked parent changed,
    /// refuses the removal rather than settle the overlap for the wrong directory.
    #[test]
    fn a_store_that_moved_since_the_plan_refuses_the_removal() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let counted = base.join("workspace").join("go-build");
        let other = base.join("elsewhere").join("go-build");
        std::fs::create_dir_all(&counted).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(base.join("elsewhere"), &alias).unwrap();
        let result = overlaps_a_root(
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
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let cache = base.join("go-build");
        let sealed = base.join("sealed");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(sealed.join("workspace")).unwrap();
        if std::fs::symlink_metadata(&base).unwrap().uid() == 0 {
            return;
        }
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = overlaps_a_root(&cache, identity_of(&cache), &[sealed.join("workspace")]);
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.as_ref().is_err_and(
                |failure| failure.contains("could not resolve") && failure.contains("sealed")
            ),
            "{result:?}"
        );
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

    /// A pass counts a checkout that it completed under the same path or under a linked one, and no other. A
    /// completed checkout that no longer stands is no checkout of the removal.
    #[test]
    fn a_pass_counts_a_checkout_that_it_completed_under_any_path() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let checkout = base.join("workspace").join("repo");
        let other = base.join("workspace").join("other");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let alias = base.join("alias");
        std::os::unix::fs::symlink(base.join("workspace"), &alias).unwrap();
        let counted = |paths: Vec<PathBuf>| counted_checkout(&completed(paths), &checkout);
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
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::TempDir::new().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let checkout = base.join("repo");
        let sealed = base.join("sealed");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(sealed.join("repo")).unwrap();
        if std::fs::symlink_metadata(&base).unwrap().uid() == 0 {
            return;
        }
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = counted_checkout(&completed(vec![sealed.join("repo")]), &checkout);
        std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            result.as_ref().is_err_and(
                |failure| failure.contains("could not read") && failure.contains("sealed")
            ),
            "{result:?}"
        );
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
}
