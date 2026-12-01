//! Checks the contents that Git would remove with a landed checkout.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::development::{self, Ecosystem};
use crate::model::{EntryKind, Measure};
use crate::reclaim::git::Git;
use crate::reclaim::plan::Kept;
use crate::scan::{self, SharedScan};

pub(super) struct Accounted {
    pub(super) measure: Measure,
    pub(super) go_caches: Vec<PathBuf>,
}

/// One condition that keeps a checkout, with the fact that establishes it.
pub(super) type Problem = (Kept, String);

/// Accounts for every entry of `checkout` against the tree of `commit`. A
/// failure names each condition that the traversal found, in a fixed order,
/// so a judgment of the first reason reads the first of them. The account of
/// each entry runs only after a traversal that found none, since such a
/// traversal may have missed entries.
pub(super) fn survey(git: &Git, checkout: &Path, commit: &str) -> Result<Accounted, Vec<Problem>> {
    let unreadable = |path: &Path, reason: &str| {
        (
            Kept::Unverified,
            format!("Suds could not read {}: {reason}", path.display()),
        )
    };
    let mount = |path: &Path| {
        (
            Kept::HoldsMountPoint,
            format!("a mount point stands at {}", path.display()),
        )
    };
    match scan::mount_at(checkout) {
        Ok(false) => {}
        Ok(true) => return Err(vec![mount(checkout)]),
        Err(err) => return Err(vec![unreadable(checkout, &err.to_string())]),
    }
    let mut scan = SharedScan::for_removal();
    let mut entries = Vec::new();
    let (measure, _, repositories) =
        development::survey_tree_with(checkout, &mut scan, &mut |path, kind| {
            entries.push((path.to_path_buf(), kind));
        });
    let mut problems = Vec::new();
    // Each entry that the traversal could not read stays in the result. The
    // traversal keeps a sample of their paths and counts the rest.
    for error in scan.errors() {
        problems.push(unreadable(&error.path, &error.message));
    }
    let unnamed = scan
        .error_count()
        .saturating_sub(scan.errors().len() as u64);
    if unnamed > 0 {
        problems.push((
            Kept::Unverified,
            format!(
                "Suds could not read {unnamed} further entries beneath {}",
                checkout.display()
            ),
        ));
    }
    if let Some(path) = scan.first_mount() {
        problems.push(mount(path));
    }
    if let Some(path) = scan.first_foreign_directory() {
        problems.push((
            Kept::OwnedByAnotherUser,
            format!("another user owns {}", path.display()),
        ));
    }
    if let Some(nested) = repositories.first() {
        problems.push((
            Kept::HoldsCheckout,
            format!("the checkout {} lies beneath it", nested.display()),
        ));
    }
    if !problems.is_empty() {
        return Err(problems);
    }

    let tracked = git
        .tracked_at(checkout, commit)
        .map_err(|reason| vec![(Kept::Unverified, reason)])?;
    let mut derived = HashSet::new();
    let mut go_caches = Vec::new();
    let git_pointer = checkout.join(".git");
    for (path, kind) in entries {
        let relative = path
            .strip_prefix(checkout)
            .expect("the survey stays beneath the checkout");
        if (path == git_pointer && kind == EntryKind::File)
            || tracked.get(relative) == Some(&kind)
            || path
                .ancestors()
                .skip(1)
                .any(|parent| derived.contains(parent))
        {
            continue;
        }
        if kind == EntryKind::Directory
            && let Some(ecosystem) = development::build_state_at(&path)
            && git
                .ignores_all_entries(checkout, &path)
                .map_err(|reason| vec![(Kept::Unverified, reason)])?
        {
            if ecosystem == Ecosystem::Go {
                go_caches.push(path.clone());
            }
            derived.insert(path);
            continue;
        }
        return Err(vec![(
            Kept::UnaccountedContent,
            format!("Suds could not account for {}", path.display()),
        )]);
    }
    Ok(Accounted { measure, go_caches })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::Command;

    use super::survey;
    use crate::reclaim::git::Git;
    use crate::reclaim::plan::Kept;

    /// A checkout that holds two unreadable directories and a repository of
    /// its own: the survey names each unreadable directory and the
    /// repository, in that order, before it accounts for any entry.
    #[test]
    fn the_survey_names_each_condition_that_its_traversal_found() {
        let dir = tempfile::TempDir::new().unwrap();
        let checkout = fs::canonicalize(dir.path()).unwrap();
        let initialized = Command::new("git")
            .args(["init", "-q", "--template="])
            .arg(checkout.join("nested"))
            .status()
            .unwrap();
        assert!(initialized.success());
        let locked = [checkout.join("locked-a"), checkout.join("locked-b")];
        for directory in &locked {
            fs::create_dir(directory).unwrap();
            // The superuser reads every directory, so the test holds only for
            // an ordinary user.
            if fs::symlink_metadata(directory).unwrap().uid() == 0 {
                return;
            }
            fs::set_permissions(directory, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let problems = survey(&Git::default(), &checkout, "HEAD").err();
        for directory in &locked {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let problems = problems.expect("the survey finds each condition");
        let reasons: Vec<Kept> = problems.iter().map(|(kept, _)| *kept).collect();
        assert_eq!(
            reasons,
            [Kept::Unverified, Kept::Unverified, Kept::HoldsCheckout],
            "{problems:?}"
        );
        for directory in &locked {
            let named = problems
                .iter()
                .any(|(_, fact)| fact.contains(&*directory.to_string_lossy()));
            assert!(named, "{} in {problems:?}", directory.display());
        }
    }
}
