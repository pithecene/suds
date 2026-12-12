//! The registry of checkouts that clients hold.
//!
//! A client that starts work in a checkout registers it, and a client that
//! ends that work releases it. A registration adds knowledge and no
//! permission: Suds still verifies every fact before it removes anything.
//! The registry is an append-only file with one JSON record on each line.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::inspection::EntryRevision;
use crate::organize::native::NativePath;
use crate::timestamp;

/// The schema tag of every registry record.
pub const REGISTRY_SCHEMA: &str = "suds.registry/v1";

/// One immutable record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: String,
    /// The time of the record, in RFC 3339 form and UTC.
    pub at: String,
    pub checkout: NativePath,
    /// The program that holds or held the checkout, such as `bosun`.
    pub client: String,
    /// The client's own name for the work, such as a workflow's identifier.
    pub attempt: Option<String>,
    pub event: Event,
    /// On a registration, the client's text for who claims the checkout, such
    /// as a session. Suds shows the text and reads nothing from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
    /// On a release, the head that the client reports as landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed: Option<String>,
    /// On a release that states an ended claim, the revision of the checkout's
    /// `.git` entry. A new checkout at the same path has another one. A release
    /// of an earlier version states nothing, so the claim holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_ended: Option<EntryRevision>,
    /// On a release of the build state alone, the revision of the checkout's
    /// `.git` entry, so the release binds the checkout that stands there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_state: Option<EntryRevision>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Registered,
    Released,
    /// The client released the build state beneath the checkout and keeps its
    /// claim on the checkout. A release of Suds that predates this event
    /// cannot read the registry, so it keeps everything.
    BuildStateReleased,
}

/// The claim that one client and attempt made on a checkout, as a plan states
/// it to the person who approves the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub checkout: NativePath,
    pub client: String,
    pub attempt: Option<String>,
    /// The client's latest record for the attempt, and its time.
    pub event: Event,
    pub at: String,
    /// The checkout that the latest record names as one whose claim ended.
    pub ended: Option<EntryRevision>,
    /// The position of the latest record in the registry, which differs after
    /// any later record of the client and attempt, even in the same second.
    pub position: usize,
    /// The text of the latest registration, and that registration's time.
    pub text: Option<String>,
    pub registered_at: Option<String>,
}

impl Claim {
    /// The claim in one line, beside the revision of the `.git` entry that
    /// stands at the claim's path, where the reader knows it.
    pub fn line(&self, standing: Option<&EntryRevision>) -> String {
        let standing = match (self.event, &self.ended) {
            (Event::Registered, _) => "held",
            (Event::Released, None) => "released without an end",
            (Event::Released, Some(ended)) if standing.is_some_and(|now| now != ended) => {
                "ended for another .git revision"
            }
            (Event::Released, Some(_)) => "ended",
            (Event::BuildStateReleased, _) => "build state released",
        };
        let mut line = format!("{standing} since {}, client {:?}", self.at, self.client);
        if let Some(attempt) = &self.attempt {
            line.push_str(&format!(", attempt {attempt:?}"));
        }
        match (&self.registered_at, &self.text) {
            (Some(at), Some(text)) => line.push_str(&format!(", registered {at} as {text:?}")),
            (Some(at), None) => line.push_str(&format!(", registered {at} without a text")),
            (None, _) => line.push_str(", never registered"),
        }
        format!("{line}, on {:?}", self.checkout.display())
    }
}

/// The newest outstanding registration of a checkout, or its latest release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub event: Event,
    pub client: String,
    pub attempt: Option<String>,
    pub at: String,
    /// The head that a release reported as landed.
    pub landed: Option<String>,
    /// The checkout that the latest record of each client and attempt names as
    /// one whose claim ended.
    pub claim_ended: Option<EntryRevision>,
    /// The claim of each client and attempt.
    pub claims: Vec<Claim>,
    /// The latest release of the build state alone by each client and attempt.
    pub build_releases: Vec<BuildRelease>,
}

/// One client's latest release of a checkout's build state alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRelease {
    pub client: String,
    pub attempt: Option<String>,
    /// The position of the release in the registry.
    pub position: usize,
    /// The revision of the checkout's `.git` entry that the release bound.
    pub revision: EntryRevision,
}

/// Whether the build state of `standing`'s checkout may leave while a claim
/// keeps the checkout. Each claim that has not ended for the `.git` revision
/// `current` must have released the build state of `current` after its latest
/// record.
pub fn build_state_released(standing: &Standing, current: Option<&EntryRevision>) -> bool {
    let Some(current) = current else {
        return false;
    };
    let mut open = standing
        .claims
        .iter()
        .filter(|claim| !(claim.event == Event::Released && claim.ended.as_ref() == Some(current)))
        .peekable();
    open.peek().is_some()
        && open.all(|claim| {
            standing.build_releases.iter().any(|release| {
                release.client == claim.client
                    && release.attempt == claim.attempt
                    && release.position > claim.position
                    && release.revision == *current
            })
        })
}

/// The first registration covering `checkout` whose claims have not each
/// released its build state, as `revision` reads each covering checkout's
/// `.git` entry, with the reason when that read fails. Every covering
/// registration counts.
pub fn unreleased_holder<'a>(
    standings: &'a Standings,
    checkout: &Path,
    revision: impl Fn(&Path) -> Result<EntryRevision, String>,
) -> Option<(&'a Path, &'a Standing, Result<(), String>)> {
    covering(standings, checkout)
        .into_iter()
        .find_map(|(path, standing)| unreleased(path, standing, &revision))
}

/// Every registration covering `checkout` that [`unreleased_holder`] would
/// name, in the order of [`covering`], so a reader names each one that holds
/// the build state.
pub fn unreleased_holders<'a>(
    standings: &'a Standings,
    checkout: &Path,
    revision: impl Fn(&Path) -> Result<EntryRevision, String>,
) -> Vec<(&'a Path, &'a Standing, Result<(), String>)> {
    covering(standings, checkout)
        .into_iter()
        .filter_map(|(path, standing)| unreleased(path, standing, &revision))
        .collect()
}

/// The registration of `path` when its claims have not each released the
/// build state, or when `revision` cannot read the checkout's `.git` entry.
fn unreleased<'a>(
    path: &'a Path,
    standing: &'a Standing,
    revision: &impl Fn(&Path) -> Result<EntryRevision, String>,
) -> Option<(&'a Path, &'a Standing, Result<(), String>)> {
    match revision(path) {
        Err(reason) => Some((path, standing, Err(reason))),
        Ok(current) => {
            (!build_state_released(standing, Some(&current))).then_some((path, standing, Ok(())))
        }
    }
}

/// Every registration that covers `checkout`, its own or one above it, in a
/// stable order so every reading visits them alike.
pub fn covering<'a>(standings: &'a Standings, checkout: &Path) -> Vec<(&'a Path, &'a Standing)> {
    let mut covering: Vec<(&'a Path, &'a Standing)> = standings
        .iter()
        .filter(|(_, standing)| standing.event == Event::Registered)
        .map(|(path, standing)| (path.as_path(), standing))
        .filter(|(path, _)| checkout.starts_with(path))
        .collect();
    covering.sort_by(|a, b| a.0.cmp(b.0));
    covering
}

/// The latest standing of each checkout that the registry names.
pub type Standings = HashMap<PathBuf, Standing>;

/// The standings, or the reason that Suds could not read the registry. A
/// registry that Suds cannot read protects nothing, so a removal treats the
/// failure as a fact that it could not verify.
pub type Reading = Result<Standings, String>;

/// Reads the registry at `path` and returns each checkout's standing.
pub fn reading(path: &Path) -> Reading {
    read(path).map(|records| standings(&records))
}

/// The registration that holds `checkout`: its own, or that of a checkout
/// above it, because a registration covers everything beneath its checkout.
pub fn holder<'a>(standings: &'a Standings, checkout: &Path) -> Option<(&'a Path, &'a Standing)> {
    standings
        .iter()
        .filter(|(_, standing)| standing.event == Event::Registered)
        .map(|(path, standing)| (path.as_path(), standing))
        .find(|(path, _)| checkout.starts_with(path))
}

/// The registration of `path` or of a path beneath it. A client that holds
/// a directory inside a candidate holds the candidate too.
pub fn held_beneath<'a>(standings: &'a Standings, path: &Path) -> Option<(&'a Path, &'a Standing)> {
    standings
        .iter()
        .filter(|(_, standing)| standing.event == Event::Registered)
        .map(|(held, standing)| (held.as_path(), standing))
        .find(|(held, _)| held.starts_with(path))
}

/// The claims that name `checkout`, a checkout above it, or a path that `path`
/// contains, in a stable order.
pub fn claims(standings: &Standings, checkout: &Path, path: &Path) -> Vec<Claim> {
    let mut claims: Vec<Claim> = standings
        .iter()
        .filter(|(held, _)| checkout.starts_with(held) || held.starts_with(path))
        .flat_map(|(_, standing)| standing.claims.iter().cloned())
        .collect();
    claims.sort_by(|a, b| {
        let key = |claim: &Claim| {
            (
                claim.checkout.as_path().to_path_buf(),
                claim.client.clone(),
                claim.attempt.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    claims
}

/// Appends a registration of `checkout` whose client states `claim` as the
/// text for who claims it.
pub fn append_claim(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    claim: &str,
    now: i64,
) -> Result<Record, String> {
    let claim = claim.trim();
    if claim.is_empty() {
        return Err("the text of a claim is empty".to_owned());
    }
    if claim.chars().any(char::is_control) {
        return Err("the text of a claim holds a control character".to_owned());
    }
    let record = Record {
        schema: REGISTRY_SCHEMA.to_owned(),
        at: timestamp::format_utc(now),
        checkout: NativePath::new(checkout.to_path_buf()),
        client: client.to_owned(),
        attempt: attempt.map(str::to_owned),
        event: Event::Registered,
        claim: Some(claim.to_owned()),
        landed: None,
        claim_ended: None,
        build_state: None,
    };
    write(path, record)
}

/// Appends one record to the registry at `path`, and creates the file and
/// its directory when they do not exist. The file opens without following a
/// symbolic link, and one write holds the whole line.
pub fn append(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    event: Event,
    now: i64,
) -> Result<Record, String> {
    if event == Event::BuildStateReleased {
        return Err(
            "a release of the build state goes through append_build_state_released".to_owned(),
        );
    }
    let record = Record {
        schema: REGISTRY_SCHEMA.to_owned(),
        at: timestamp::format_utc(now),
        checkout: NativePath::new(checkout.to_path_buf()),
        client: client.to_owned(),
        attempt: attempt.map(str::to_owned),
        event,
        claim: None,
        landed: None,
        claim_ended: None,
        build_state: None,
    };
    write(path, record)
}

/// Appends a release of `checkout` that reports the commit `landed` at its
/// head as landed. The commit is a full object name in lowercase
/// hexadecimal digits.
pub fn append_landed(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    landed: &str,
    now: i64,
) -> Result<Record, String> {
    release(path, checkout, client, attempt, Some(landed), None, now)
}

/// Appends a release of `checkout` that states that the claim ended, with the
/// head that landed, if any.
pub fn append_ended(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    landed: Option<&str>,
    now: i64,
) -> Result<Record, String> {
    let git = checkout.join(".git");
    let meta = fs::symlink_metadata(&git)
        .map_err(|err| format!("could not read {}: {err}", git.display()))?;
    let ended = Some(EntryRevision::from_metadata(&meta));
    release(path, checkout, client, attempt, landed, ended, now)
}

/// The revision of the `.git` entry that a client checked and holds open until
/// the release returns, written `DEVICE:INODE:SIZE:SECONDS:NANOSECONDS`. A
/// rewrite of a linked worktree's `.git` file keeps its inode and changes its
/// size or time, so a release binds the checked revision or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedEntry {
    pub device: u64,
    pub inode: u64,
    pub logical_size: u64,
    pub modified_seconds: i64,
    pub modified_nanoseconds: i64,
}

impl ExpectedEntry {
    fn matches(&self, revision: &EntryRevision) -> bool {
        self.device == revision.device
            && self.inode == revision.inode
            && self.logical_size == revision.logical_size
            && self.modified_seconds == revision.modified_seconds
            && self.modified_nanoseconds == revision.modified_nanoseconds
    }
}

impl std::fmt::Display for ExpectedEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}:{}:{}:{}:{}",
            self.device,
            self.inode,
            self.logical_size,
            self.modified_seconds,
            self.modified_nanoseconds
        )
    }
}

impl std::str::FromStr for ExpectedEntry {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let refusal = || format!("{text} is not DEVICE:INODE:SIZE:SECONDS:NANOSECONDS in decimal");
        let parts: Vec<&str> = text.split(':').collect();
        let [device, inode, size, seconds, nanoseconds] = parts[..] else {
            return Err(refusal());
        };
        // The standard parsers accept a leading `+`, which no client writes,
        // so each field must be digits with at most a minus.
        let unsigned = |part: &str| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u64>().ok()
        };
        let signed = |part: &str| {
            let digits = part.strip_prefix('-').unwrap_or(part);
            if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<i64>().ok()
        };
        let nanoseconds = unsigned(nanoseconds)
            .filter(|value| *value <= 999_999_999)
            .map(|value| value as i64);
        match (
            unsigned(device),
            unsigned(inode),
            unsigned(size),
            signed(seconds),
            nanoseconds,
        ) {
            (
                Some(device),
                Some(inode),
                Some(logical_size),
                Some(modified_seconds),
                Some(modified_nanoseconds),
            ) => Ok(ExpectedEntry {
                device,
                inode,
                logical_size,
                modified_seconds,
                modified_nanoseconds,
            }),
            _ => Err(refusal()),
        }
    }
}

/// What a client checked of a checkout's `.git` entry before it releases the
/// build state: the entry's revision and, for a linked worktree, the pointer
/// that its `.git` file held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected<'a> {
    pub entry: ExpectedEntry,
    pub gitdir: Option<&'a [u8]>,
}

/// Appends a release of the build state beneath `checkout` alone. The claim
/// stays, and a later record of the same client and attempt protects the build
/// state again. Suds refuses a release whose `expected` revision or pointer
/// differs from the `.git` entry at the path.
pub fn append_build_state_released(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    expected: Option<Expected<'_>>,
    now: i64,
) -> Result<Record, String> {
    // A link in the path would bind another checkout than the one that the
    // registry names, so the path must already be the checkout's own.
    let real = fs::canonicalize(checkout)
        .map_err(|err| format!("could not resolve {}: {err}", checkout.display()))?;
    if real != checkout {
        return Err(format!(
            "{} reaches the checkout {} through a link",
            checkout.display(),
            real.display()
        ));
    }
    let git = checkout.join(".git");
    let revision = match expected {
        Some(Expected {
            entry,
            gitdir: Some(pointer),
        }) => checked_gitfile(&git, &entry, pointer)?,
        Some(Expected {
            entry,
            gitdir: None,
        }) => {
            let meta = fs::symlink_metadata(&git)
                .map_err(|err| format!("could not read {}: {err}", git.display()))?;
            let revision = EntryRevision::from_metadata(&meta);
            refuse_another_revision(&git, &entry, &revision)?;
            revision
        }
        None => {
            let meta = fs::symlink_metadata(&git)
                .map_err(|err| format!("could not read {}: {err}", git.display()))?;
            EntryRevision::from_metadata(&meta)
        }
    };
    let record = Record {
        schema: REGISTRY_SCHEMA.to_owned(),
        at: timestamp::format_utc(now),
        checkout: NativePath::new(checkout.to_path_buf()),
        client: client.to_owned(),
        attempt: attempt.map(str::to_owned),
        event: Event::BuildStateReleased,
        claim: None,
        landed: None,
        claim_ended: None,
        build_state: Some(revision),
    };
    write(path, record)
}

fn refuse_another_revision(
    git: &Path,
    expected: &ExpectedEntry,
    revision: &EntryRevision,
) -> Result<(), String> {
    if expected.matches(revision) {
        return Ok(());
    }
    Err(format!(
        "{} holds the revision {}:{}:{}:{}:{}, not the expected {expected}, so the checkout changed after its check",
        git.display(),
        revision.device,
        revision.inode,
        revision.logical_size,
        revision.modified_seconds,
        revision.modified_nanoseconds
    ))
}

/// The revision of the `.git` file at `git`, when the file holds `pointer` and
/// the expected revision before and after Suds reads it. A size and a time
/// cannot prove which pointer the file holds.
fn checked_gitfile(
    git: &Path,
    expected: &ExpectedEntry,
    pointer: &[u8],
) -> Result<EntryRevision, String> {
    let unreadable = |err: io::Error| format!("could not read {}: {err}", git.display());
    let mut file = OpenOptions::new()
        .read(true)
        // A FIFO in the checkout's place must not hold the release open.
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed())
        .open(git)
        .map_err(unreadable)?;
    let meta = file.metadata().map_err(unreadable)?;
    let before = EntryRevision::from_metadata(&meta);
    if !meta.is_file() {
        return Err(format!("{} is not a linked worktree's file", git.display()));
    }
    refuse_another_revision(git, expected, &before)?;
    let mut content = Vec::new();
    (&mut file)
        .take(crate::development::POINTER_LIMIT + 1)
        .read_to_end(&mut content)
        .map_err(unreadable)?;
    let after = EntryRevision::from_metadata(&file.metadata().map_err(unreadable)?);
    if after != before {
        return Err(format!(
            "{} changed while Suds read it, so the checkout changed after its check",
            git.display()
        ));
    }
    if content.len() as u64 > crate::development::POINTER_LIMIT {
        return Err(format!(
            "{} is longer than a linked worktree's file",
            git.display()
        ));
    }
    match gitfile_pointer(&content) {
        Some(held) if held == pointer => Ok(before),
        Some(_) => Err(format!(
            "{} names another worktree than the expected \"{}\", so the checkout changed after its check",
            git.display(),
            pointer.escape_ascii()
        )),
        None => Err(format!(
            "{} is not one line that starts with `gitdir: `",
            git.display()
        )),
    }
}

/// The bytes after `gitdir: ` on a `.git` file's only line. Both Suds and its
/// client compare these bytes, so one final line feed and a carriage return
/// before it leave, and Suds trims nothing else.
fn gitfile_pointer(content: &[u8]) -> Option<&[u8]> {
    let rest = content.strip_prefix(b"gitdir: ")?;
    let rest = match rest.strip_suffix(b"\n") {
        Some(line) => line.strip_suffix(b"\r").unwrap_or(line),
        None => rest,
    };
    if rest.contains(&b'\n') {
        return None;
    }
    Some(rest)
}

fn release(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    landed: Option<&str>,
    claim_ended: Option<EntryRevision>,
    now: i64,
) -> Result<Record, String> {
    if let Some(landed) = landed {
        let full = matches!(landed.len(), 40 | 64)
            && landed
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
        if !full {
            return Err(format!("{landed} is no full commit name"));
        }
    }
    let record = Record {
        schema: REGISTRY_SCHEMA.to_owned(),
        at: timestamp::format_utc(now),
        checkout: NativePath::new(checkout.to_path_buf()),
        client: client.to_owned(),
        attempt: attempt.map(str::to_owned),
        event: Event::Released,
        claim: None,
        landed: landed.map(str::to_owned),
        claim_ended,
        build_state: None,
    };
    write(path, record)
}

/// Exclusive lock shared by registry writes and reclaim removals so a
/// registration and a removal never interleave past ownership verification.
pub struct CoordinationLock {
    _file: fs::File,
}

/// Acquires the exclusive coordination lock beside the registry at `path`.
pub fn lock(path: &Path) -> Result<CoordinationLock, String> {
    let lock_path = path.with_extension("lock");
    let file = open_lock_file(&lock_path)?;
    file.lock()
        .map_err(|err| format!("could not lock {}: {err}", lock_path.display()))?;
    Ok(CoordinationLock { _file: file })
}

/// Acquires the exclusive coordination lock beside the registry at `path`
/// while observing `cancel` and `timeout` for `operation`. A timeout beyond
/// the clock's range sets no deadline. A termination signal of the process
/// ends the wait like `cancel`.
pub fn lock_bounded(
    path: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
    operation: &str,
) -> Result<CoordinationLock, String> {
    lock_bounded_wait(path, cancel, timeout, operation).map_err(LockWait::into_reason)
}

/// Why a bounded wait for the coordination lock ended without it.
#[derive(Debug)]
pub enum LockWait {
    /// The caller's flag or the process's cancellation ended the wait.
    Cancelled(String),
    /// The wait timed out, or Suds could not open or lock the file.
    Failed(String),
}

impl LockWait {
    pub fn into_reason(self) -> String {
        match self {
            LockWait::Cancelled(reason) | LockWait::Failed(reason) => reason,
        }
    }
}

/// As `lock_bounded`, with the cause of a refusal stated, so a caller tells a cancellation from a failure without
/// reading the flags again after the wait.
pub fn lock_bounded_wait(
    path: &Path,
    cancel: &AtomicBool,
    timeout: Duration,
    operation: &str,
) -> Result<CoordinationLock, LockWait> {
    let lock_path = path.with_extension("lock");
    let file = open_lock_file(&lock_path).map_err(LockWait::Failed)?;
    let deadline = Instant::now().checked_add(timeout);
    loop {
        if cancel.load(Ordering::Acquire) || crate::helper::is_globally_cancelled() {
            return Err(LockWait::Cancelled(format!(
                "cancelled waiting for coordination lock {} for {operation}",
                lock_path.display()
            )));
        }
        match file.try_lock() {
            Ok(()) => return Ok(CoordinationLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) => {
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    return Err(LockWait::Failed(format!(
                        "timed out waiting for coordination lock {} for {operation}",
                        lock_path.display()
                    )));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(fs::TryLockError::Error(err)) => {
                return Err(LockWait::Failed(format!(
                    "could not lock {} for {operation}: {err}",
                    lock_path.display()
                )));
            }
        }
    }
}

fn open_lock_file(lock_path: &Path) -> Result<fs::File, String> {
    let failed = |err: io::Error| format!("could not lock {}: {err}", lock_path.display());
    if let Some(directory) = lock_path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(failed)?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(lock_path)
        .map_err(failed)
}

/// Registers an existing `checkout` under the coordination lock, validating
/// that the directory still exists before acknowledging protection.
pub fn register(
    path: &Path,
    checkout: &Path,
    client: &str,
    attempt: Option<&str>,
    claim: Option<&str>,
    now: i64,
) -> Result<Record, String> {
    let claim = match claim {
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err("the text of a claim is empty".to_owned());
            }
            if trimmed.chars().any(char::is_control) {
                return Err("the text of a claim holds a control character".to_owned());
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let _coord = lock(path)?;
    match fs::symlink_metadata(checkout) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => {
            return Err(format!("{} is no checkout directory", checkout.display()));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(format!("{} no longer exists", checkout.display()));
        }
        Err(err) => {
            return Err(format!("could not read {}: {err}", checkout.display()));
        }
    }
    let record = Record {
        schema: REGISTRY_SCHEMA.to_owned(),
        at: timestamp::format_utc(now),
        checkout: NativePath::new(checkout.to_path_buf()),
        client: client.to_owned(),
        attempt: attempt.map(str::to_owned),
        event: Event::Registered,
        claim,
        landed: None,
        claim_ended: None,
        build_state: None,
    };
    write_locked(path, record)
}

/// Writes `record` as the registry's next line, and creates the file and
/// its directory when they do not exist.
fn write(path: &Path, record: Record) -> Result<Record, String> {
    let _coord = lock(path)?;
    write_locked(path, record)
}

fn write_locked(path: &Path, record: Record) -> Result<Record, String> {
    let failed = |err: io::Error| format!("could not write {}: {err}", path.display());
    if let Some(directory) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(failed)?;
    }
    let mut line = serde_json::to_vec(&record).map_err(|err| failed(err.into()))?;
    line.push(b'\n');
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)
        .map_err(failed)?;
    // Two clients can register simultaneously, so each append holds the file's
    // lock from its check of the tail to its write.
    file.lock().map_err(failed)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(failed)?;
    let committed = committed_length(&bytes);
    if committed < bytes.len() {
        // An interrupted append left a part of a line. The next record
        // must start a line of its own, or the two would form one line
        // that no reader accepts.
        let length = u64::try_from(committed).unwrap_or(u64::MAX);
        file.set_len(length).map_err(failed)?;
    }
    file.write_all(&line)
        .and_then(|()| file.sync_data())
        .map_err(failed)?;
    Ok(record)
}

/// Reads the registry at `path`. A missing file holds no record. Bytes after
/// the last line feed remain from an append that did not finish, and the
/// reader sets them aside.
pub fn read(path: &Path) -> Result<Vec<Record>, String> {
    let mut bytes = Vec::new();
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(path);
    match opened {
        Ok(mut file) => file
            .read_to_end(&mut bytes)
            .map_err(|err| format!("could not read {}: {err}", path.display()))?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("could not read {}: {err}", path.display())),
    };
    let committed = committed_length(&bytes);
    bytes[..committed]
        .split_inclusive(|byte| *byte == b'\n')
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_slice::<Record>(line)
                .ok()
                .filter(|record| record.schema == REGISTRY_SCHEMA)
                .filter(well_formed)
                .ok_or_else(|| {
                    format!(
                        "line {} of {} is not a record that this release reads",
                        index + 1,
                        path.display()
                    )
                })
        })
        .collect()
}

/// Whether a record's fields fit its event. A release of the build state alone
/// binds a revision and states nothing else, and no other event binds one.
fn well_formed(record: &Record) -> bool {
    match record.event {
        Event::BuildStateReleased => {
            record.build_state.is_some()
                && record.claim.is_none()
                && record.landed.is_none()
                && record.claim_ended.is_none()
        }
        Event::Registered | Event::Released => record.build_state.is_none(),
    }
}

/// The length of the complete lines at the start of `bytes`.
fn committed_length(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |last| last + 1)
}

/// One client can release only its own registration for an attempt.
pub fn standings(records: &[Record]) -> Standings {
    // A release of the build state alone neither claims nor releases the
    // checkout, so it stays apart from the checkout's own records.
    let mut build_releases: HashMap<(&Path, &str, Option<&str>), BuildRelease> = HashMap::new();
    for (position, record) in records.iter().enumerate() {
        if record.event == Event::BuildStateReleased
            && let Some(revision) = record.build_state
        {
            let key = (
                record.checkout.as_path(),
                record.client.as_str(),
                record.attempt.as_deref(),
            );
            build_releases.insert(
                key,
                BuildRelease {
                    client: record.client.clone(),
                    attempt: record.attempt.clone(),
                    position,
                    revision,
                },
            );
        }
    }
    let checkout_records = || {
        records
            .iter()
            .enumerate()
            .filter(|(_, record)| record.event != Event::BuildStateReleased)
    };
    // A release states no text, so it keeps that of its registration.
    let mut claims = BTreeMap::new();
    for (position, record) in checkout_records() {
        let attempt = record.attempt.as_deref();
        let key = (record.checkout.as_path(), record.client.as_str(), attempt);
        let claim = claims.entry(key).or_insert_with(|| Claim {
            checkout: record.checkout.clone(),
            client: record.client.clone(),
            attempt: record.attempt.clone(),
            event: record.event,
            at: record.at.clone(),
            ended: None,
            position,
            text: None,
            registered_at: None,
        });
        (claim.event, claim.at) = (record.event, record.at.clone());
        claim.ended = match record.event {
            Event::Registered | Event::BuildStateReleased => None,
            Event::Released => record.claim_ended,
        };
        claim.position = position;
        if record.event == Event::Registered {
            claim.text.clone_from(&record.claim);
            claim.registered_at = Some(record.at.clone());
        }
    }
    let mut seen = HashSet::new();
    let mut standings = Standings::new();
    for (_, record) in checkout_records().rev() {
        let path = record.checkout.as_path();
        if !seen.insert((path, record.client.as_str(), record.attempt.as_deref())) {
            continue;
        }
        let ended = record.claim_ended.as_ref();
        let ended = ended.filter(|_| record.event == Event::Released);
        if let Some(current) = standings.get_mut(path)
            && current.claim_ended.as_ref() != ended
        {
            current.claim_ended = None;
        }
        let claim_ended = match standings.get(path) {
            Some(current) => current.claim_ended,
            None => ended.cloned(),
        };
        if let Some(current) = standings.get(path)
            && (current.event == Event::Registered || record.event == Event::Released)
        {
            continue;
        }
        standings.insert(
            path.to_path_buf(),
            Standing {
                event: record.event,
                client: record.client.clone(),
                attempt: record.attempt.clone(),
                at: record.at.clone(),
                landed: record.landed.clone(),
                claim_ended,
                claims: Vec::new(),
                build_releases: Vec::new(),
            },
        );
    }
    for ((path, _, _), claim) in claims {
        if let Some(standing) = standings.get_mut(path) {
            standing.claims.push(claim);
        }
    }
    for ((path, _, _), release) in build_releases {
        if let Some(standing) = standings.get_mut(path) {
            standing.build_releases.push(release);
        }
    }
    standings
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{
        Event, Expected, ExpectedEntry, append, append_build_state_released, append_claim,
        build_state_released, holder, read, reading, standings,
    };

    /// A checkout whose `.git` entry is a file, as in a linked worktree, and its revision.
    fn linked(dir: &TempDir) -> (std::path::PathBuf, Option<super::EntryRevision>) {
        let checkout = fs::canonicalize(dir.path()).unwrap().join("work/a");
        fs::create_dir_all(&checkout).unwrap();
        fs::write(checkout.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let meta = fs::symlink_metadata(checkout.join(".git")).unwrap();
        (checkout, Some(super::EntryRevision::from_metadata(&meta)))
    }

    #[test]
    fn a_build_state_release_leaves_the_checkout_claimed() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        append_claim(&path, &checkout, "bosun", Some("wf-1"), "session s", 10).unwrap();
        append_build_state_released(&path, &checkout, "bosun", Some("wf-1"), None, 20).unwrap();
        let standings = standings(&read(&path).unwrap());
        assert_eq!(standings[&checkout].event, Event::Registered);
        assert!(build_state_released(
            &standings[&checkout],
            revision.as_ref()
        ));
        assert!(holder(&standings, &checkout).is_some());
    }

    #[test]
    fn a_later_registration_protects_the_build_state_again() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        append_claim(&path, &checkout, "bosun", Some("wf-1"), "session s", 10).unwrap();
        append_build_state_released(&path, &checkout, "bosun", Some("wf-1"), None, 20).unwrap();
        append_claim(&path, &checkout, "bosun", Some("wf-1"), "session s", 30).unwrap();
        let standings = standings(&read(&path).unwrap());
        assert!(!build_state_released(
            &standings[&checkout],
            revision.as_ref()
        ));
    }

    #[test]
    fn another_claimant_keeps_the_build_state() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        append_claim(&path, &checkout, "bosun", Some("wf-1"), "session s", 10).unwrap();
        append_claim(&path, &checkout, "lab", None, "session t", 15).unwrap();
        append_build_state_released(&path, &checkout, "bosun", Some("wf-1"), None, 20).unwrap();
        let standings = standings(&read(&path).unwrap());
        assert!(!build_state_released(
            &standings[&checkout],
            revision.as_ref()
        ));
    }

    #[test]
    fn a_release_binds_the_checkout_that_stood_at_the_time() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, _) = linked(&dir);
        append_claim(&path, &checkout, "bosun", Some("wf-1"), "session s", 10).unwrap();
        append_build_state_released(&path, &checkout, "bosun", Some("wf-1"), None, 20).unwrap();
        // Another checkout replaces the first at the same path.
        fs::remove_file(checkout.join(".git")).unwrap();
        fs::create_dir(checkout.join(".git")).unwrap();
        let meta = fs::symlink_metadata(checkout.join(".git")).unwrap();
        let replaced = Some(super::EntryRevision::from_metadata(&meta));
        let standings = standings(&read(&path).unwrap());
        assert!(!build_state_released(
            &standings[&checkout],
            replaced.as_ref()
        ));
    }

    fn expected_of(revision: &super::EntryRevision) -> ExpectedEntry {
        ExpectedEntry {
            device: revision.device,
            inode: revision.inode,
            logical_size: revision.logical_size,
            modified_seconds: revision.modified_seconds,
            modified_nanoseconds: revision.modified_nanoseconds,
        }
    }

    fn revision_at(path: &std::path::Path) -> super::EntryRevision {
        super::EntryRevision::from_metadata(&fs::symlink_metadata(path).unwrap())
    }

    #[test]
    fn a_release_that_expects_another_entry_binds_nothing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        let expected = expected_of(&revision.unwrap());
        // Another checkout replaces the verified one at the same path. Both
        // entries exist simultaneously, so the replacement cannot reuse the inode.
        fs::write(checkout.join(".git.next"), "gitdir: /other\n").unwrap();
        fs::rename(checkout.join(".git.next"), checkout.join(".git")).unwrap();
        let refused = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(Expected {
                entry: expected,
                gitdir: None,
            }),
            20,
        );
        assert!(refused.unwrap_err().contains("changed after its check"));
        assert!(
            read(&path).unwrap().is_empty(),
            "a refused release appends nothing"
        );
        let current = revision_at(&checkout.join(".git"));
        let released = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(Expected {
                entry: expected_of(&current),
                gitdir: None,
            }),
            30,
        )
        .unwrap();
        assert_eq!(released.build_state, Some(current));
        assert_eq!(read(&path).unwrap().len(), 1);
    }

    #[test]
    fn a_gitfile_rewritten_in_place_binds_nothing() {
        use std::io::Write;

        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        let checked = revision.unwrap();
        let git = checkout.join(".git");
        // A rewrite through the open file keeps the device and the inode while
        // the pointer comes to name another worktree.
        let mut file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&git)
            .unwrap();
        file.write_all(b"gitdir: /another/worktree\n").unwrap();
        let longer = revision_at(&git);
        assert_eq!(
            (longer.device, longer.inode),
            (checked.device, checked.inode)
        );
        let refused = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(Expected {
                entry: expected_of(&checked),
                gitdir: None,
            }),
            20,
        );
        assert!(refused.unwrap_err().contains("changed after its check"));
        // A pointer of the same length differs in its modification time alone.
        // The test sets that time, because a coarse filesystem clock can give
        // two quick writes the same one.
        fs::write(&git, "gitdir: /elsewhere\n").unwrap();
        let same_length = fs::OpenOptions::new().write(true).open(&git).unwrap();
        same_length
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
        let rewritten = revision_at(&git);
        assert_eq!(rewritten.logical_size, checked.logical_size);
        assert_ne!(rewritten.modified_seconds, checked.modified_seconds);
        let refused = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(Expected {
                entry: expected_of(&checked),
                gitdir: None,
            }),
            30,
        );
        assert!(refused.unwrap_err().contains("changed after its check"));
        assert!(
            read(&path).unwrap().is_empty(),
            "a refused release appends nothing"
        );
    }

    #[test]
    fn an_expected_entry_is_five_decimal_fields() {
        assert_eq!(
            "16777232:12345:19:-5:999999999".parse::<ExpectedEntry>(),
            Ok(ExpectedEntry {
                device: 16777232,
                inode: 12345,
                logical_size: 19,
                modified_seconds: -5,
                modified_nanoseconds: 999_999_999,
            })
        );
        let written = "1:2:3:1765400000:42";
        assert_eq!(
            written.parse::<ExpectedEntry>().unwrap().to_string(),
            written
        );
        for text in [
            "",
            "1",
            "1:2",
            "1:2:3:4",
            "1:2:3:4:5:6",
            "1:2:3:4:",
            ":2:3:4:5",
            "a:2:3:4:5",
            "-1:2:3:4:5",
            "1:-2:3:4:5",
            "1:2:-3:4:5",
            "1:2:3:4:-5",
            "1:2:3:4:1000000000",
            "+1:2:3:4:5",
            "1:2:3:+4:5",
            "1:2:3:-:5",
        ] {
            assert!(text.parse::<ExpectedEntry>().is_err(), "{text}");
        }
    }

    #[test]
    fn a_release_refuses_a_difference_in_any_one_field() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        let checked = expected_of(&revision.unwrap());
        let variants = [
            ExpectedEntry {
                device: checked.device + 1,
                ..checked
            },
            ExpectedEntry {
                inode: checked.inode + 1,
                ..checked
            },
            ExpectedEntry {
                logical_size: checked.logical_size + 1,
                ..checked
            },
            ExpectedEntry {
                modified_seconds: checked.modified_seconds + 1,
                ..checked
            },
            ExpectedEntry {
                modified_nanoseconds: (checked.modified_nanoseconds + 1) % 1_000_000_000,
                ..checked
            },
        ];
        for variant in variants {
            for gitdir in [None, Some("/elsewhere".as_bytes())] {
                let expected = Expected {
                    entry: variant,
                    gitdir,
                };
                let refused = append_build_state_released(
                    &path,
                    &checkout,
                    "bosun",
                    None,
                    Some(expected),
                    20,
                );
                assert!(
                    refused.unwrap_err().contains("changed after its check"),
                    "{variant:?} {gitdir:?}"
                );
            }
        }
        assert!(
            read(&path).unwrap().is_empty(),
            "a refused release appends nothing"
        );
    }

    #[test]
    fn a_release_binds_the_pointer_that_the_client_checked() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        let checked = revision.unwrap();
        let git = checkout.join(".git");
        let expected = |gitdir: &'static str| Expected {
            entry: expected_of(&checked),
            gitdir: Some(gitdir.as_bytes()),
        };
        // A same-length rewrite keeps all five fields once the test sets
        // its time back, so only the pointer can tell the two worktrees apart.
        fs::write(&git, "gitdir: /elsewherf\n").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&git).unwrap();
        let checked_time = std::time::UNIX_EPOCH
            + std::time::Duration::new(
                checked.modified_seconds as u64,
                checked.modified_nanoseconds as u32,
            );
        file.set_modified(checked_time).unwrap();
        assert_eq!(revision_at(&git), checked);
        let refused = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(expected("/elsewhere")),
            20,
        );
        assert!(refused.unwrap_err().contains("names another worktree"));
        assert!(read(&path).unwrap().is_empty());
        let released = append_build_state_released(
            &path,
            &checkout,
            "bosun",
            None,
            Some(expected("/elsewherf")),
            30,
        )
        .unwrap();
        assert_eq!(released.build_state, Some(checked));
    }

    #[test]
    fn a_release_refuses_a_directory_where_it_expects_a_pointer() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let checkout = fs::canonicalize(dir.path()).unwrap().join("work/main");
        fs::create_dir_all(checkout.join(".git")).unwrap();
        let expected = Expected {
            entry: expected_of(&revision_at(&checkout.join(".git"))),
            gitdir: Some("/elsewhere".as_bytes()),
        };
        let refused =
            append_build_state_released(&path, &checkout, "bosun", None, Some(expected), 20);
        assert!(
            refused
                .unwrap_err()
                .contains("is not a linked worktree's file")
        );
        assert!(read(&path).unwrap().is_empty());
    }

    #[test]
    fn a_pointer_is_the_one_line_after_its_prefix() {
        use super::gitfile_pointer;

        let cases: [(&[u8], Option<&[u8]>); 9] = [
            (b"gitdir: /a/b\n", Some(b"/a/b")),
            (b"gitdir: /a/b", Some(b"/a/b")),
            (b"gitdir: /a/b\r\n", Some(b"/a/b")),
            (b"gitdir: /a/b \n", Some(b"/a/b ")),
            (b"gitdir: /a/b\r", Some(b"/a/b\r")),
            (b"gitdir:  /a/b\n", Some(b" /a/b")),
            (b"gitdir:/a/b\n", None),
            (b"gitdir: /a/b\n\n", None),
            (b"gitdir: /a/b\nmore\n", None),
        ];
        for (content, pointer) in cases {
            assert_eq!(
                gitfile_pointer(content),
                pointer,
                "{}",
                String::from_utf8_lossy(content)
            );
        }
    }

    #[test]
    fn a_pointer_file_past_the_limit_is_refused() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, _) = linked(&dir);
        let git = checkout.join(".git");
        let long = "a".repeat(crate::development::POINTER_LIMIT as usize);
        fs::write(&git, format!("gitdir: /{long}\n")).unwrap();
        let pointer = format!("/{long}");
        let expected = Expected {
            entry: expected_of(&revision_at(&git)),
            gitdir: Some(pointer.as_bytes()),
        };
        let refused =
            append_build_state_released(&path, &checkout, "bosun", None, Some(expected), 20);
        assert!(refused.unwrap_err().contains("is longer than"));
        assert!(read(&path).unwrap().is_empty());
    }

    // The Linux checks alone run this test: rustix offers `mknodat` there
    // only, and the workspace writes no unsafe call to `mkfifo`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_fifo_in_place_of_the_gitfile_is_refused_without_waiting() {
        use rustix::fs::{CWD, FileType, Mode, mknodat};

        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, revision) = linked(&dir);
        let git = checkout.join(".git");
        fs::remove_file(&git).unwrap();
        mknodat(CWD, &git, FileType::Fifo, Mode::from_raw_mode(0o600), 0).unwrap();
        let expected = Expected {
            entry: expected_of(&revision.unwrap()),
            gitdir: Some("/elsewhere".as_bytes()),
        };
        // A blocking open would wait for a writer that never comes, so the
        // release runs on a thread and the test fails at a deadline.
        let (sender, receiver) = std::sync::mpsc::channel();
        let (registry, worktree) = (path.clone(), checkout.clone());
        std::thread::spawn(move || {
            let refused = append_build_state_released(
                &registry,
                &worktree,
                "bosun",
                None,
                Some(expected),
                20,
            );
            sender.send(refused).unwrap();
        });
        let refused = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the release waited on the FIFO");
        assert!(
            refused
                .unwrap_err()
                .contains("is not a linked worktree's file")
        );
        assert!(read(&path).unwrap().is_empty());
    }

    #[test]
    fn a_release_through_a_link_or_the_generic_writer_is_refused() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, _) = linked(&dir);
        // On macOS, /tmp is a link to /private/tmp.
        if cfg!(target_os = "macos") {
            let fresh = tempfile::Builder::new().tempdir_in("/private/tmp").unwrap();
            let real = fresh.path().join("a");
            fs::create_dir_all(&real).unwrap();
            fs::write(real.join(".git"), "gitdir: /elsewhere\n").unwrap();
            let alias = Path::new("/tmp").join(real.strip_prefix("/private/tmp").unwrap());
            assert!(append_build_state_released(&path, &alias, "bosun", None, None, 20).is_err());
            assert!(
                read(&path).unwrap().is_empty(),
                "a refused release appends nothing"
            );
            assert!(append_build_state_released(&path, &real, "bosun", None, None, 20).is_ok());
        }
        assert!(
            append(
                &path,
                &checkout,
                "bosun",
                None,
                Event::BuildStateReleased,
                20
            )
            .is_err()
        );
        assert!(
            read(&path)
                .unwrap()
                .iter()
                .all(|record| record.checkout.as_path() != checkout)
        );
    }

    #[test]
    fn a_build_state_record_that_states_more_makes_the_registry_unreadable() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let (checkout, _) = linked(&dir);
        let record =
            append_build_state_released(&path, &checkout, "bosun", None, None, 20).unwrap();
        let mut value = serde_json::to_value(&record).unwrap();
        value["event"] = serde_json::json!("registered");
        fs::write(&path, format!("{value}\n")).unwrap();
        assert!(read(&path).is_err());
    }

    #[test]
    fn the_latest_record_of_a_checkout_decides_its_standing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state/registry.jsonl");
        assert!(read(&path).unwrap().is_empty());
        let (first, second) = (Path::new("/work/a"), Path::new("/work/b"));
        append(&path, first, "bosun", Some("wf-1"), Event::Registered, 10).unwrap();
        append(&path, second, "hook", None, Event::Registered, 20).unwrap();
        append(&path, first, "bosun", Some("wf-1"), Event::Released, 30).unwrap();

        let records = read(&path).unwrap();
        assert_eq!(records.len(), 3);
        let standings = standings(&records);
        assert_eq!(standings[first].event, Event::Released);
        assert_eq!(standings[first].attempt.as_deref(), Some("wf-1"));
        assert_eq!(standings[second].event, Event::Registered);
        assert_eq!(standings[second].client, "hook");
    }

    #[test]
    fn sets_aside_a_cut_line_and_refuses_a_link_and_a_damaged_line() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        append(
            &path,
            Path::new("/work/a"),
            "bosun",
            None,
            Event::Registered,
            10,
        )
        .unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"{\"schema\":");
        fs::write(&path, &bytes).unwrap();
        assert_eq!(read(&path).unwrap().len(), 1);

        // The next append removes the cut line, so every record stays
        // readable.
        append(
            &path,
            Path::new("/work/b"),
            "bosun",
            None,
            Event::Registered,
            20,
        )
        .unwrap();
        let records = read(&path).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].checkout.as_path(), Path::new("/work/b"));

        fs::write(&path, b"{\"schema\":\"other\"}\n").unwrap();
        assert!(read(&path).is_err());

        let link = dir.path().join("link.jsonl");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(append(&link, Path::new("/work/a"), "x", None, Event::Released, 1).is_err());
    }

    #[test]
    fn a_registration_holds_every_checkout_beneath_its_own() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        append(
            &path,
            Path::new("/work/repo"),
            "bosun",
            None,
            Event::Registered,
            10,
        )
        .unwrap();
        append(
            &path,
            Path::new("/work/old"),
            "bosun",
            None,
            Event::Released,
            20,
        )
        .unwrap();
        let standings = reading(&path).unwrap();
        let nested = Path::new("/work/repo/.worktrees/feature");
        assert_eq!(
            holder(&standings, nested).unwrap().0,
            Path::new("/work/repo")
        );
        assert!(holder(&standings, Path::new("/work/repository")).is_none());
        assert!(holder(&standings, Path::new("/work/old/x")).is_none());

        fs::write(&path, b"damaged\n").unwrap();
        assert!(reading(&path).is_err());
    }

    /// A bounded wait for the lock states its cause: the caller's cancellation reads as one, and a timeout as a
    /// failure, so the caller reads no flag again after the wait.
    #[test]
    fn a_bounded_lock_wait_states_whether_a_cancellation_ended_it() {
        use std::sync::atomic::AtomicBool;
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("registry.jsonl");
        let cancelled = super::lock_bounded_wait(
            &path,
            &AtomicBool::new(true),
            std::time::Duration::from_secs(1),
            "a test",
        );
        assert!(matches!(cancelled, Err(super::LockWait::Cancelled(_))));
        let held = super::lock(&path).unwrap();
        let timed_out = super::lock_bounded_wait(
            &path,
            &AtomicBool::new(false),
            std::time::Duration::from_millis(50),
            "a test",
        );
        assert!(matches!(timed_out, Err(super::LockWait::Failed(_))));
        drop(held);
    }
}
