//! What a session changed, and Keep / Undo for it. Ported from MonoCode
//! (`src-tauri/src/checkpoint.rs`), manifest format included; the store is
//! BenCode's own (`storage::checkpoints_dir`).
//!
//! A session's manifest records, per file, the contents before its first
//! structured edit (`files`) and after its latest one (`after`). Review and
//! Undo use only those snapshots:
//! - a file is reviewed only when its pre-edit state was captured at a tool
//!   start (`prepared`); nothing is guessed from the shared working tree;
//! - Undo refuses a file that changed after the session's last edit, or
//!   that another session in the project also edited;
//! - session ids are `[A-Za-z0-9_-]+` and paths have no `..`, so neither
//!   can leave the store or the project.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use super::diffs::{Blob, FileDiff, MAX_BLOB_BYTES, patch};
use super::{GitFileChange, GitFileStatus, MAX_UNTRACKED_READ_BYTES, run_git};

/// MonoCode `MAX_SNAPSHOT_FILES`.
const MAX_SNAPSHOT_FILES: usize = 500;
/// MonoCode `MAX_TEXT_FILE_BYTES`: larger files are not snapshotted.
const MAX_TEXT_FILE_BYTES: u64 = MAX_UNTRACKED_READ_BYTES;

/// One file a session changed (MonoCode `CheckpointFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointFile {
    pub relative: String,
    /// `added`, `modified` or `deleted`.
    pub status: String,
    pub additions: usize,
    pub deletions: usize,
    /// False when the file changed between this session's own edits, so its
    /// lines cannot be attributed exactly.
    pub exact: bool,
    /// False when restoring could overwrite a change made outside the session.
    pub undoable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointStatus {
    pub files: Vec<CheckpointFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    cwd: String,
    files: BTreeMap<String, SnapshotKind>,
    #[serde(default)]
    touched: BTreeSet<String>,
    #[serde(default)]
    tracked: BTreeSet<String>,
    /// Paths captured before a structured edit started. Only these are safe
    /// candidates for Undo.
    #[serde(default)]
    prepared: BTreeSet<String>,
    /// Worktree contents immediately after the session's latest edit.
    #[serde(default)]
    after: BTreeMap<String, SnapshotKind>,
    /// Stable line counts for the session-owned before/after pair.
    #[serde(default)]
    stats: BTreeMap<String, ChangeStats>,
    /// Paths whose contents changed between two edits by this session.
    #[serde(default)]
    diverged: BTreeSet<String>,
    /// Where the running turn began, for a harness that reports an edit
    /// only once it is on disk (`prepare_from_turn_start`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<TurnBase>,
}

/// The checkout as a turn began: HEAD, and every file that differed from
/// it (kept under `turn/`). A file in neither was HEAD's, or absent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct TurnBase {
    head: Option<String>,
    dirty: BTreeMap<String, SnapshotKind>,
    /// Ignored paths and untracked folders Git listed whole at turn start.
    /// An empty entry covers a project inside one of those folders.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unknown: BTreeSet<String>,
    /// Files this session had already edited whose worktree contents no
    /// longer matched `after` when this turn began.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    diverged_before_turn: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ChangeStats {
    status: String,
    additions: i64,
    deletions: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum SnapshotKind {
    Contents,
    Missing,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileState {
    Contents(Vec<u8>),
    Missing,
    /// Regular file exceeding `MAX_TEXT_FILE_BYTES`.
    TooLarge,
    /// Symlink, non-regular file (FIFO/dir/socket), or unreadable entry.
    Skipped,
}

#[derive(Clone)]
pub struct CheckpointStore {
    root: PathBuf,
    gate: Arc<Mutex<()>>,
}

impl CheckpointStore {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            gate: Arc::new(Mutex::new(())),
        }
    }

    /// BenCode's own store, or a local folder when `$HOME` is unknown.
    pub fn default_dir() -> PathBuf {
        crate::storage::checkpoints_dir().unwrap_or_else(|| PathBuf::from(".bencode/checkpoints"))
    }

    /// One operation at a time, as MonoCode's `exclusive`.
    fn exclusive<T>(
        &self,
        session_id: &str,
        operation: impl FnOnce(&Self) -> Result<T, String>,
    ) -> Result<T, String> {
        validate_id(session_id)?;
        let _guard = self
            .gate
            .lock()
            .map_err(|_| "Checkpoint store lock poisoned".to_string())?;
        operation(self)
    }

    fn session_dir(&self, session_id: &str) -> PathBuf {
        self.root.join(session_id)
    }

    /// Before a turn: snapshots the files that are already dirty, so they
    /// are not mistaken for the session's work. With `turn_base`, also
    /// where this turn begins, for `prepare_from_turn_start`.
    pub fn ensure(&self, session_id: &str, cwd: &str, turn_base: bool) -> Result<(), String> {
        self.exclusive(session_id, |store| {
            let root = project_root(cwd)?;
            let dir = store.session_dir(session_id);
            let (mut manifest, fresh) = match read_manifest(&dir)? {
                Some(manifest) if same_cwd(&manifest.cwd, cwd) => (manifest, false),
                stale => {
                    if stale.is_some()
                        && let Err(err) = std::fs::remove_dir_all(&dir)
                    {
                        log::warn!("could not reset checkpoint {}: {err}", dir.display());
                    }
                    (baseline(&dir, &root)?, true)
                }
            };
            // A declined or failed edit from an earlier turn left `prepared`
            // set without `touched`; drop it so a later turn captures the
            // user's edits made in between instead of restoring a stale copy.
            let prepared_before = manifest.prepared.len();
            manifest
                .prepared
                .retain(|path| manifest.touched.contains(path));
            let pruned = manifest.prepared.len() != prepared_before;
            // A turn without a base must not keep the last one's.
            let mut turn = turn_base.then(|| read_turn_base(&dir, &root)).flatten();
            if let Some(turn) = turn.as_mut() {
                for relative in manifest.touched.intersection(&manifest.prepared) {
                    if !after_matches_worktree(&dir, &root, &manifest, relative) {
                        turn.diverged_before_turn.insert(relative.clone());
                    }
                }
            }
            if !fresh && !pruned && turn.is_none() && manifest.turn.is_none() {
                return Ok(());
            }
            // Copies of the user's uncommitted files are kept no longer
            // than the turn that needs them.
            if turn.is_none()
                && let Err(err) = std::fs::remove_dir_all(dir.join("turn"))
                && err.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("could not clear the turn snapshot: {err}");
            }
            manifest.turn = turn;
            write_manifest(&dir, &manifest)
        })
    }

    /// A structured edit of `paths` is starting: keeps their contents.
    pub fn prepare(&self, session_id: &str, cwd: &str, paths: &[String]) -> Result<(), String> {
        self.prepare_with(session_id, cwd, paths, false, |dir, root, _, relative| {
            snapshot_file(dir, root, relative).map(Some)
        })
    }

    /// A structured edit of `paths` was reported once it was on disk (Codex,
    /// OpenCode): keeps what they held as the turn began, from `ensure`'s
    /// turn base. A path whose start is unknown (no base, or a file Git
    /// ignores and did not list) is left to `capture`, not undoable.
    pub fn prepare_from_turn_start(
        &self,
        session_id: &str,
        cwd: &str,
        paths: &[String],
    ) -> Result<(), String> {
        self.prepare_with(
            session_id,
            cwd,
            paths,
            true,
            |dir, root, manifest, relative| match &manifest.turn {
                Some(turn) => turn_start_file(dir, root, turn, relative),
                None => Ok(None),
            },
        )
    }

    /// `prepare`, keeping as each path's pre-edit state what `before`
    /// snapshots under `files/`; `None` leaves the path unprepared.
    fn prepare_with(
        &self,
        session_id: &str,
        cwd: &str,
        paths: &[String],
        from_turn_start: bool,
        before: impl Fn(&Path, &Path, &Manifest, &str) -> Result<Option<SnapshotKind>, String>,
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        if paths.len() > MAX_SNAPSHOT_FILES {
            return Err("Too many paths".into());
        }
        self.exclusive(session_id, |store| {
            let root = project_root(cwd)?;
            let dir = store.session_dir(session_id);
            let mut manifest = match read_manifest(&dir)? {
                Some(manifest) if same_cwd(&manifest.cwd, cwd) => manifest,
                _ => return Ok(()),
            };

            let mut dirty = false;
            for path in paths {
                let Ok(relative) = relative_to_root(&root, path) else {
                    continue;
                };
                // Keep the original pre-edit snapshot across later edits by
                // this session. The first tool-start event owns the safe
                // undo boundary.
                if manifest.touched.contains(&relative) && manifest.prepared.contains(&relative) {
                    // When the edit is already on disk, the worktree holds the
                    // new edit rather than the pre-edit state, so divergence
                    // was checked at the turn's start instead.
                    let diverged = if from_turn_start {
                        manifest
                            .turn
                            .as_ref()
                            .is_none_or(|turn| turn.diverged_before_turn.contains(&relative))
                    } else {
                        !after_matches_worktree(&dir, &root, &manifest, &relative)
                    };
                    if diverged && manifest.diverged.insert(relative) {
                        dirty = true;
                    }
                    continue;
                }
                if manifest.prepared.contains(&relative) {
                    continue;
                }
                let Some(state) = before(&dir, &root, &manifest, &relative)? else {
                    continue;
                };
                if manifest.touched.contains(&relative) {
                    // Upgrade a completion-only claim by dropping its
                    // untrusted state and starting at this tool boundary.
                    release_path(&mut manifest, &relative);
                    dirty = true;
                }
                if manifest.files.insert(relative.clone(), state) != Some(state) {
                    dirty = true;
                }
                if manifest.prepared.insert(relative.clone()) {
                    dirty = true;
                }
                if in_head(&root, &relative) && manifest.tracked.insert(relative) {
                    dirty = true;
                }
            }
            if dirty {
                write_manifest(&dir, &manifest)?;
            }
            Ok(())
        })
    }

    /// A structured edit of `paths` finished: keeps what they hold now.
    pub fn capture(&self, session_id: &str, cwd: &str, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        if paths.len() > MAX_SNAPSHOT_FILES {
            return Err("Too many paths".into());
        }
        self.exclusive(session_id, |store| {
            let root = project_root(cwd)?;
            let dir = store.session_dir(session_id);
            let mut manifest = match read_manifest(&dir)? {
                Some(manifest) if same_cwd(&manifest.cwd, cwd) => manifest,
                _ => return Ok(()),
            };

            let mut dirty = false;
            for path in paths {
                let Ok(relative) = relative_to_root(&root, path) else {
                    continue;
                };
                if !manifest.touched.contains(&relative)
                    && manifest.touched.len() >= MAX_SNAPSHOT_FILES
                {
                    continue;
                }
                manifest.touched.insert(relative.clone());
                let tracked_in_head = in_head(&root, &relative);
                if tracked_in_head {
                    manifest.tracked.insert(relative.clone());
                }
                if !manifest.files.contains_key(&relative)
                    && !root.join(&relative).exists()
                    && !tracked_in_head
                {
                    // A completion without a matching prepare event is kept
                    // for review but is deliberately not undoable.
                    manifest
                        .files
                        .insert(relative.clone(), snapshot_file(&dir, &root, &relative)?);
                }
                let after = snapshot_after_file(&dir, &root, &relative)?;
                manifest.after.insert(relative.clone(), after);
                if let Some(stats) = calculate_session_stats(&dir, &manifest, &relative) {
                    manifest.stats.insert(relative, stats);
                }
                dirty = true;
            }
            if dirty {
                write_manifest(&dir, &manifest)?;
            }
            Ok(())
        })
    }

    /// The files this session changed and that still differ.
    pub fn status(&self, session_id: &str, cwd: &str) -> Result<CheckpointStatus, String> {
        self.exclusive(session_id, |store| store.status_locked(session_id, cwd))
    }

    fn status_locked(&self, session_id: &str, cwd: &str) -> Result<CheckpointStatus, String> {
        let Some(manifest) = self.load_matching(session_id, cwd)? else {
            return Ok(CheckpointStatus::default());
        };
        let root = project_root(cwd)?;
        let foreign_touched = self.foreign_touched_paths(cwd, session_id);
        Ok(diff_from_manifest(
            &self.session_dir(session_id),
            &root,
            &manifest,
            &foreign_touched,
        ))
    }

    /// Drops everything recorded for a session (its thread was deleted).
    pub fn forget(&self, session_id: &str) -> Result<(), String> {
        self.exclusive(session_id, |store| {
            let dir = store.session_dir(session_id);
            if dir.exists() {
                std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    /// The session's before → after change of one file, with full context
    /// (MonoCode `session_checkpoint_file_diff`, diffed here instead of in
    /// the view).
    pub fn file_diff(
        &self,
        session_id: &str,
        cwd: &str,
        relative: &str,
    ) -> Result<FileDiff, String> {
        self.exclusive(session_id, |store| {
            let (dir, relative, original, current) = store.snapshots(session_id, cwd, relative)?;
            if matches!(original, FileState::Skipped | FileState::TooLarge)
                || matches!(current, FileState::Skipped | FileState::TooLarge)
            {
                return Ok(FileDiff {
                    too_large: true,
                    ..FileDiff::default()
                });
            }
            if state_is_binary(&original) || state_is_binary(&current) {
                return Ok(FileDiff {
                    binary: true,
                    ..FileDiff::default()
                });
            }
            let before_path = state_blob_path(&dir.join("files"), &relative)?;
            let after_path = state_blob_path(&dir.join("after"), &relative)?;
            let text = diff_blobs(&before_path, &after_path, &["-U2147483647"])
                .ok_or_else(|| "Could not diff the session's snapshots".to_string())?;
            Ok(patch(&text))
        })
    }

    /// The session's before and after of one file as bytes, for a binary
    /// file's two versions (a picture).
    pub fn file_blobs(
        &self,
        session_id: &str,
        cwd: &str,
        relative: &str,
    ) -> Result<(Blob, Blob), String> {
        self.exclusive(session_id, |store| {
            let (_, _, original, current) = store.snapshots(session_id, cwd, relative)?;
            let blob = |state: FileState| match state {
                FileState::Contents(bytes) if bytes.len() as u64 > MAX_BLOB_BYTES => Blob::TooLarge,
                FileState::Contents(bytes) => Blob::Bytes(bytes),
                FileState::Missing => Blob::Absent,
                FileState::Skipped | FileState::TooLarge => Blob::TooLarge,
            };
            Ok((blob(original), blob(current)))
        })
    }

    /// The session's folder, the file's checked path, and what it held
    /// before and after the session.
    fn snapshots(
        &self,
        session_id: &str,
        cwd: &str,
        relative: &str,
    ) -> Result<(PathBuf, String, FileState, FileState), String> {
        let Some(manifest) = self.load_matching(session_id, cwd)? else {
            return Err("Session changes are no longer available".into());
        };
        let root = project_root(cwd)?;
        let relative = resolve_repo_path(&root, relative)?;
        if !manifest.touched.contains(&relative) || !manifest.prepared.contains(&relative) {
            return Err("This file was not changed by the session".into());
        }
        if manifest.diverged.contains(&relative) {
            return Err(
                "Exact lines are unavailable because the file changed between this session's edits"
                    .into(),
            );
        }
        let dir = self.session_dir(session_id);
        let before = manifest
            .files
            .get(&relative)
            .copied()
            .ok_or_else(|| "Session baseline is unavailable".to_string())?;
        let after = manifest
            .after
            .get(&relative)
            .copied()
            .ok_or_else(|| "Session result is unavailable".to_string())?;
        let original = read_snapshot(&dir, &relative, before);
        let current = read_after_snapshot(&dir, &relative, after);
        Ok((dir, relative, original, current))
    }

    /// Restores one file, or every file, to what it held before the session.
    pub fn undo(
        &self,
        session_id: &str,
        cwd: &str,
        relative: Option<&str>,
    ) -> Result<CheckpointStatus, String> {
        self.exclusive(session_id, |store| {
            let Some(mut manifest) = store.load_matching(session_id, cwd)? else {
                return Ok(CheckpointStatus::default());
            };
            let root = project_root(cwd)?;
            let dir = store.session_dir(session_id);
            let foreign_touched = store.foreign_touched_paths(cwd, session_id);
            let changed = diff_from_manifest(&dir, &root, &manifest, &foreign_touched);
            if let Some(relative) = relative {
                let relative = resolve_repo_path(&root, relative)?;
                let Some(file) = changed.files.iter().find(|file| file.relative == relative) else {
                    return store.status_locked(session_id, cwd);
                };
                if !file.undoable {
                    return Err(undo_blocked_message(&root, &relative, false));
                }
                restore_one(&dir, &root, &manifest, &relative)?;
                release_path(&mut manifest, &relative);
                write_manifest(&dir, &manifest)?;
                return store.status_locked(session_id, cwd);
            }
            if let Some(blocked) = changed.files.iter().find(|file| !file.undoable) {
                return Err(undo_blocked_message(&root, &blocked.relative, true));
            }
            for file in &changed.files {
                restore_one(&dir, &root, &manifest, &file.relative)?;
            }
            if let Err(err) = std::fs::remove_dir_all(&dir) {
                log::warn!("could not clear checkpoint {}: {err}", dir.display());
            }
            Ok(CheckpointStatus::default())
        })
    }

    /// Accepts one file's change, or all of them, and stops reviewing it.
    pub fn keep(
        &self,
        session_id: &str,
        cwd: &str,
        relative: Option<&str>,
    ) -> Result<CheckpointStatus, String> {
        self.exclusive(session_id, |store| {
            let Some(mut manifest) = store.load_matching(session_id, cwd)? else {
                return Ok(CheckpointStatus::default());
            };
            let root = project_root(cwd)?;
            let dir = store.session_dir(session_id);
            let Some(relative) = relative else {
                if let Err(err) = std::fs::remove_dir_all(&dir) {
                    log::warn!("could not clear checkpoint {}: {err}", dir.display());
                }
                return Ok(CheckpointStatus::default());
            };
            let relative = resolve_repo_path(&root, relative)?;
            release_path(&mut manifest, &relative);
            write_manifest(&dir, &manifest)?;
            store.status_locked(session_id, cwd)
        })
    }

    fn load_matching(&self, session_id: &str, cwd: &str) -> Result<Option<Manifest>, String> {
        let dir = self.session_dir(session_id);
        let Some(manifest) = read_manifest(&dir)? else {
            return Ok(None);
        };
        if !same_cwd(&manifest.cwd, cwd) {
            return Ok(None);
        }
        Ok(Some(manifest))
    }

    /// Paths already claimed by another session in the same project.
    fn foreign_touched_paths(&self, cwd: &str, except_session_id: &str) -> HashSet<String> {
        let mut paths = HashSet::new();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return paths;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy() == except_session_id {
                continue;
            }
            let Ok(Some(manifest)) = read_manifest(&entry.path()) else {
                continue;
            };
            if !same_cwd(&manifest.cwd, cwd) {
                continue;
            }
            paths.extend(manifest.touched.intersection(&manifest.prepared).cloned());
        }
        paths
    }
}

/// A new session's manifest: the files already dirty, snapshotted so they
/// are not mistaken for its work.
fn baseline(dir: &Path, root: &Path) -> Result<Manifest, String> {
    std::fs::create_dir_all(dir.join("files")).map_err(|e| e.to_string())?;
    let mut files = BTreeMap::new();
    let mut tracked = BTreeSet::new();
    for file in dirty_files(root) {
        if files.len() >= MAX_SNAPSHOT_FILES {
            break;
        }
        let Ok(relative) = resolve_repo_path(root, &file.path) else {
            continue;
        };
        if in_head(root, &relative) {
            tracked.insert(relative.clone());
        }
        files.insert(relative.clone(), snapshot_file(dir, root, &relative)?);
    }
    Ok(Manifest {
        cwd: root.to_string_lossy().into_owned(),
        files,
        touched: BTreeSet::new(),
        tracked,
        prepared: BTreeSet::new(),
        after: BTreeMap::new(),
        stats: BTreeMap::new(),
        diverged: BTreeSet::new(),
        turn: None,
    })
}

/// HEAD and the files that differ from it, kept under `turn/`; `None` when
/// Git cannot say or too many differ, so no start is guessed.
fn read_turn_base(dir: &Path, root: &Path) -> Option<TurnBase> {
    let blob_root = dir.join("turn");
    if let Err(err) = std::fs::remove_dir_all(&blob_root)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("could not clear the turn snapshot: {err}");
        return None;
    }
    let cwd = root.to_string_lossy();
    // Status names paths from the top of the checkout; the session's folder
    // may sit below it, and its paths are relative to that folder.
    let prefix = run_git(&cwd, &["rev-parse", "--show-prefix"])
        .map_err(|err| log::debug!("no turn base for {cwd}: {err:#}"))
        .ok()?;
    let prefix = String::from_utf8_lossy(&prefix)
        .trim_end_matches('\n')
        .to_string();
    // Without renames, a moved file is its old path deleted and its new
    // one added: both are dirty, neither is taken from HEAD.
    let status = run_git(
        &cwd,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "-uall",
            "--no-renames",
            "--ignored=matching",
            "--",
            ".",
        ],
    )
    .map_err(|err| log::debug!("no turn base for {cwd}: {err:#}"))
    .ok()?;
    let head = run_git(&cwd, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .ok()
        .map(|out| String::from_utf8_lossy(&out).trim().to_string())
        .filter(|head| !head.is_empty());
    let mut paths = Vec::new();
    let mut unknown = BTreeSet::new();
    for entry in status.split(|byte| *byte == 0) {
        let Some(path) = entry.get(3..) else {
            continue;
        };
        let path = String::from_utf8_lossy(path);
        if path.ends_with('/') && prefix.starts_with(path.as_ref()) {
            unknown.insert(String::new());
        } else if let Some(relative) = path.strip_prefix(&prefix) {
            if entry.starts_with(b"!! ") || relative.ends_with('/') {
                unknown.insert(relative.trim_end_matches('/').to_string());
            } else {
                paths.push(relative.to_string());
            }
        }
    }
    if paths.len() > MAX_SNAPSHOT_FILES {
        return None;
    }
    let mut dirty = BTreeMap::new();
    for path in paths {
        let Ok(relative) = resolve_repo_path(root, &path) else {
            log::debug!("turn base skips {path:?}");
            continue;
        };
        // An unreadable file is known to be dirty, not what it held.
        let kind = snapshot_file_at(&blob_root, root, &relative).unwrap_or_else(|err| {
            log::warn!("could not snapshot {relative}: {err}");
            SnapshotKind::Skipped
        });
        dirty.insert(relative, kind);
    }
    Some(TurnBase {
        head,
        dirty,
        unknown,
        diverged_before_turn: BTreeSet::new(),
    })
}

/// What `relative` held as the turn began, kept under `files/`; `None`
/// when that is unknown: a file Git ignores is in neither HEAD nor the
/// dirty list, yet may have been there.
fn turn_start_file(
    dir: &Path,
    root: &Path,
    turn: &TurnBase,
    relative: &str,
) -> Result<Option<SnapshotKind>, String> {
    let files = dir.join("files");
    if let Some(&kind) = turn.dirty.get(relative) {
        if kind != SnapshotKind::Skipped {
            let from = state_blob_path(&dir.join("turn"), relative)?;
            let to = state_blob_path(&files, relative)?;
            write_blob(&to, &std::fs::read(&from).map_err(|e| e.to_string())?)?;
            set_file_mode(&to, file_mode(&from))?;
        }
        return Ok(Some(kind));
    }
    let cwd = root.to_string_lossy();
    if let Some(head) = &turn.head {
        let listed = run_git(&cwd, &["ls-tree", "-z", head, "--", relative])
            .map_err(|err| format!("{err:#}"))?;
        // `<mode> <type> <object>\t<path>`
        let entry = String::from_utf8_lossy(&listed);
        let mut fields = entry.split(['\t', ' ']);
        if let (Some(mode), Some(_), Some(object)) = (fields.next(), fields.next(), fields.next())
            && !mode.is_empty()
        {
            if !matches!(mode, "100644" | "100755") {
                return Ok(Some(SnapshotKind::Skipped));
            }
            let size = run_git(&cwd, &["cat-file", "-s", object]).map_err(|e| format!("{e:#}"))?;
            let size: u64 = String::from_utf8_lossy(&size)
                .trim()
                .parse()
                .unwrap_or(u64::MAX);
            if size > MAX_TEXT_FILE_BYTES {
                return Ok(Some(SnapshotKind::Skipped));
            }
            let Some(bytes) = checkout_blob(root, head, relative)? else {
                return Ok(Some(SnapshotKind::Skipped));
            };
            let to = state_blob_path(&files, relative)?;
            write_blob(&to, &bytes)?;
            set_file_mode(&to, Some(if mode == "100755" { 0o755 } else { 0o644 }))?;
            return Ok(Some(SnapshotKind::Contents));
        }
    }
    let mut path = Path::new(relative);
    loop {
        if path
            .to_str()
            .is_some_and(|path| turn.unknown.contains(path))
        {
            return Ok(None);
        }
        let Some(parent) = path.parent() else {
            break;
        };
        path = parent;
    }
    if !is_definitely_not_ignored(root, relative) {
        return Ok(None);
    }
    write_blob(&state_blob_path(&files, relative)?, &[])?;
    Ok(Some(SnapshotKind::Missing))
}

/// Reads the HEAD blob as Git would check it out, including line endings.
/// A checkout filter can expand a small blob beyond the snapshot limit.
fn checkout_blob(root: &Path, head: &str, relative: &str) -> Result<Option<Vec<u8>>, String> {
    let object = format!("{head}:./{relative}");
    let mut child = super::git_base_command()
        .current_dir(root)
        .args(["cat-file", "--filters", &object])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;
    let stdout = child.stdout.take().expect("piped git stdout");
    let mut bytes = Vec::new();
    let read = stdout.take(MAX_TEXT_FILE_BYTES + 1).read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > MAX_TEXT_FILE_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        read.map_err(|err| err.to_string())?;
        return Ok(None);
    }
    let status = child.wait().map_err(|err| err.to_string())?;
    if !status.success() {
        return Err(format!(
            "Could not read checkout contents for {relative}: {status}"
        ));
    }
    Ok(Some(bytes))
}

/// True only when Git confirmed `relative` is not ignored (exit code 1).
/// Exit 0 means ignored; exit 128 (such as a path inside a submodule) or a
/// spawn failure leaves the path unknown so Undo never deletes it.
fn is_definitely_not_ignored(root: &Path, relative: &str) -> bool {
    super::git_base_command()
        .current_dir(root)
        .args(["check-ignore", "-q", "--", relative])
        .output()
        .is_ok_and(|out| out.status.code() == Some(1))
}

/// Writes a snapshot blob, replacing one an earlier snapshot of a
/// read-only (0o444) file left read-only.
fn write_blob(blob: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = blob.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if blob.exists() {
        let _ = std::fs::remove_file(blob);
    }
    std::fs::write(blob, bytes).map_err(|e| e.to_string())
}

/// Files that differ from HEAD, untracked ones included, by their path
/// below `root`: Git names them from the top of the checkout, which a
/// project folder may sit below.
fn dirty_files(root: &Path) -> Vec<GitFileChange> {
    let cwd = root.to_string_lossy();
    let changes = super::status_pass::read_changes(&cwd);
    let prefix = match run_git(&cwd, &["rev-parse", "--show-prefix"]) {
        Ok(out) => String::from_utf8_lossy(&out)
            .trim_end_matches('\n')
            .to_string(),
        Err(_) => return changes,
    };
    if prefix.is_empty() {
        return changes;
    }
    changes
        .into_iter()
        .filter_map(|mut change| {
            change.path = change.path.strip_prefix(prefix.as_str())?.to_string();
            Some(change)
        })
        .collect()
}

fn status_name(status: &GitFileStatus) -> &'static str {
    match status {
        GitFileStatus::Added | GitFileStatus::Untracked => "added",
        GitFileStatus::Deleted => "deleted",
        GitFileStatus::Modified | GitFileStatus::Renamed => "modified",
    }
}

fn git_checked(root: &Path, args: &[&str]) -> Result<(), String> {
    run_git(&root.to_string_lossy(), args)
        .map(|_| ())
        .map_err(|err| format!("{err:#}"))
}

fn diff_from_manifest(
    dir: &Path,
    root: &Path,
    manifest: &Manifest,
    foreign_touched: &HashSet<String>,
) -> CheckpointStatus {
    let index = dirty_files(root);
    let by_relative: BTreeMap<&str, &GitFileChange> = index
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let git_dirty: HashSet<&str> = by_relative.keys().copied().collect();
    let mut files = Vec::new();

    for relative in &manifest.touched {
        // Without a tool-start snapshot there is no trustworthy session
        // boundary. Never guess from the shared working tree.
        if !manifest.prepared.contains(relative) {
            continue;
        }
        if session_snapshot_differs(dir, manifest, relative) == Some(false) {
            continue;
        }
        if !file_differs(dir, root, manifest, relative, &git_dirty) {
            continue;
        }
        // Review is scoped to this session's captured before/after
        // snapshots. A foreign claim can make restoring the file unsafe, but
        // it does not make this session's recorded diff or counts inexact.
        let exact = !manifest.diverged.contains(relative);
        let undoable = exact
            && !foreign_touched.contains(relative)
            && after_matches_worktree(dir, root, manifest, relative);
        files.push(describe_change(
            root,
            relative,
            by_relative.get(relative.as_str()).copied(),
            exact,
            undoable,
            manifest.stats.get(relative),
        ));
    }

    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    CheckpointStatus { files }
}

fn session_snapshot_differs(dir: &Path, manifest: &Manifest, relative: &str) -> Option<bool> {
    let before = manifest.files.get(relative).copied()?;
    let after = manifest.after.get(relative).copied()?;
    Some(read_snapshot(dir, relative, before) != read_after_snapshot(dir, relative, after))
}

fn file_differs(
    dir: &Path,
    root: &Path,
    manifest: &Manifest,
    relative: &str,
    git_dirty: &HashSet<&str>,
) -> bool {
    // Once a tracked path is clean against HEAD, its session change was
    // committed (or otherwise resolved) and no longer needs review.
    if !git_dirty.contains(relative)
        && (manifest.tracked.contains(relative) || in_head(root, relative))
    {
        return false;
    }
    match manifest.files.get(relative) {
        Some(SnapshotKind::Skipped) => false,
        Some(kind) => read_worktree(root, relative) != read_snapshot(dir, relative, *kind),
        None => {
            git_dirty.contains(relative)
                || (root.join(relative).is_file() && !in_head(root, relative))
        }
    }
}

fn describe_change(
    root: &Path,
    relative: &str,
    git: Option<&GitFileChange>,
    exact: bool,
    undoable: bool,
    session: Option<&ChangeStats>,
) -> CheckpointFile {
    let count = |n: i64| usize::try_from(n).unwrap_or(0);
    let (status, additions, deletions) = match (session, git) {
        (Some(stats), _) if exact => (
            stats.status.clone(),
            count(stats.additions),
            count(stats.deletions),
        ),
        (Some(stats), _) => (stats.status.clone(), 0, 0),
        (None, Some(file)) => (
            status_name(&file.status).to_string(),
            file.additions,
            file.deletions,
        ),
        (None, None) => {
            let status = if root.join(relative).exists() {
                "modified"
            } else {
                "deleted"
            };
            (status.to_string(), 0, 0)
        }
    };
    CheckpointFile {
        relative: relative.to_string(),
        status,
        additions,
        deletions,
        exact,
        undoable,
    }
}

fn calculate_session_stats(dir: &Path, manifest: &Manifest, relative: &str) -> Option<ChangeStats> {
    let before = manifest.files.get(relative).copied()?;
    let after = manifest.after.get(relative).copied()?;
    if before == SnapshotKind::Skipped || after == SnapshotKind::Skipped {
        return None;
    }
    let before_path = state_blob_path(&dir.join("files"), relative).ok()?;
    let after_path = state_blob_path(&dir.join("after"), relative).ok()?;
    let text = diff_blobs(&before_path, &after_path, &["--numstat"])?;
    let mut fields = text.lines().next().unwrap_or("0\t0").split('\t');
    let additions = fields.next()?.parse().unwrap_or(0);
    let deletions = fields.next()?.parse().unwrap_or(0);
    let status = match (before, after) {
        (SnapshotKind::Missing, SnapshotKind::Missing) => "modified",
        (SnapshotKind::Missing, _) => "added",
        (_, SnapshotKind::Missing) => "deleted",
        _ => "modified",
    };
    Some(ChangeStats {
        status: status.into(),
        additions,
        deletions,
    })
}

/// `git diff --no-index` of two stored blobs; exit status 1 means they differ.
fn diff_blobs(before: &Path, after: &Path, flags: &[&str]) -> Option<String> {
    let output = super::git_base_command()
        .args(["diff", "--no-index", "--no-ext-diff", "--no-color"])
        .args(flags)
        .arg("--")
        .arg(before)
        .arg(after)
        .output()
        .ok()?;
    if !output.status.success() && output.status.code() != Some(1) {
        log::warn!(
            "git diff --no-index failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn undo_blocked_message(root: &Path, relative: &str, all: bool) -> String {
    let prefix = if all {
        "Cannot safely undo all".to_string()
    } else {
        format!("Cannot safely undo {relative}")
    };
    if path_contains_symlink(root, relative) {
        return format!("{prefix}: {relative} crosses a symbolic link");
    }
    if matches!(read_worktree(root, relative), FileState::Skipped) {
        return format!("{prefix}: {relative} is not a readable regular file");
    }
    if all {
        format!("{prefix}: one or more files changed outside this session")
    } else {
        format!("{prefix}: it changed outside this session")
    }
}

fn after_matches_worktree(dir: &Path, root: &Path, manifest: &Manifest, relative: &str) -> bool {
    let Some(kind) = manifest.after.get(relative).copied() else {
        return false;
    };
    if path_contains_symlink(root, relative) {
        return false;
    }
    let current = read_worktree(root, relative);
    let after = read_after_snapshot(dir, relative, kind);
    if matches!(current, FileState::Skipped) {
        return false;
    }
    if manifest.files.get(relative) == Some(&SnapshotKind::Contents)
        && !matches!(
            read_snapshot(dir, relative, SnapshotKind::Contents),
            FileState::Contents(_)
        )
    {
        return false;
    }
    // Never confuse a lost `after` blob (which `read_snapshot_at` reports as
    // `Missing`) with a file that was legitimately absent after the turn, while
    // still allowing Undo of a large regular file (`> MAX_TEXT_FILE_BYTES`)
    // that the session created or grew.
    match (kind, &after, &current) {
        (SnapshotKind::Contents, FileState::Contents(a), FileState::Contents(c)) => a == c,
        (SnapshotKind::Missing, FileState::Missing, FileState::Missing) => true,
        (SnapshotKind::Skipped, FileState::Skipped, FileState::TooLarge) => true,
        _ => false,
    }
}

fn release_path(manifest: &mut Manifest, relative: &str) {
    manifest.files.remove(relative);
    manifest.touched.remove(relative);
    manifest.tracked.remove(relative);
    manifest.prepared.remove(relative);
    manifest.after.remove(relative);
    manifest.stats.remove(relative);
    manifest.diverged.remove(relative);
}

fn restore_one(dir: &Path, root: &Path, manifest: &Manifest, relative: &str) -> Result<(), String> {
    let relative = resolve_repo_path(root, relative)?;
    if path_contains_symlink(root, &relative) {
        return Err(format!("Cannot restore through symbolic link {relative}"));
    }
    match manifest.files.get(&relative) {
        Some(SnapshotKind::Skipped) => Ok(()),
        Some(kind) => restore_snapshot(dir, root, &relative, *kind),
        None => revert_new_change(root, &relative),
    }
}

/// Unstages `relative`; a path git does not know is not an error.
fn unstage(root: &Path, relative: &str) {
    if let Err(err) = git_checked(root, &["reset", "-q", "HEAD", "--", relative]) {
        log::debug!("unstaging {relative}: {err}");
    }
}

fn restore_snapshot(
    dir: &Path,
    root: &Path,
    relative: &str,
    kind: SnapshotKind,
) -> Result<(), String> {
    match kind {
        SnapshotKind::Skipped => Ok(()),
        SnapshotKind::Missing => {
            unstage(root, relative);
            remove_worktree(root, relative)
        }
        SnapshotKind::Contents => {
            let FileState::Contents(bytes) = read_snapshot(dir, relative, kind) else {
                return Err(format!(
                    "Missing saved checkpoint snapshot for {relative}; refusing to mark Undo complete."
                ));
            };
            write_worktree(root, relative, &bytes)?;
            let path = root.join(relative);
            set_file_mode(&path, snapshot_mode(&dir.join("files"), relative, kind))?;
            unstage(root, relative);
            Ok(())
        }
    }
}

fn revert_new_change(root: &Path, relative: &str) -> Result<(), String> {
    if in_head(root, relative) {
        return git_checked(
            root,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                relative,
            ],
        );
    }
    unstage(root, relative);
    remove_worktree(root, relative)
}

/// `./` reads `relative` from `root`, not from the top of the checkout.
fn in_head(root: &Path, relative: &str) -> bool {
    git_checked(root, &["cat-file", "-e", &format!("HEAD:./{relative}")]).is_ok()
}

fn path_contains_symlink(root: &Path, relative: &str) -> bool {
    let mut current = root.to_path_buf();
    for part in relative.split('/') {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        }
    }
    false
}

/// True when any parent directory of `relative` under `root` is a symbolic link.
fn parent_contains_symlink(root: &Path, relative: &str) -> bool {
    let mut current = root.to_path_buf();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        }
    }
    false
}

fn snapshot_file(dir: &Path, root: &Path, relative: &str) -> Result<SnapshotKind, String> {
    snapshot_file_at(&dir.join("files"), root, relative)
}

fn snapshot_after_file(dir: &Path, root: &Path, relative: &str) -> Result<SnapshotKind, String> {
    snapshot_file_at(&dir.join("after"), root, relative)
}

fn snapshot_file_at(blob_root: &Path, root: &Path, relative: &str) -> Result<SnapshotKind, String> {
    if path_contains_symlink(root, relative) {
        return Ok(SnapshotKind::Skipped);
    }
    let abs = root.join(relative);
    let blob = state_blob_path(blob_root, relative)?;
    let write_blob = |bytes: &[u8]| write_blob(&blob, bytes);
    let meta = match std::fs::symlink_metadata(&abs) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_blob(&[])?;
            return Ok(SnapshotKind::Missing);
        }
        Err(error) => return Err(error.to_string()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_TEXT_FILE_BYTES {
        return Ok(SnapshotKind::Skipped);
    }
    let bytes = std::fs::read(&abs).map_err(|e| e.to_string())?;
    write_blob(&bytes)?;
    set_file_mode(&blob, file_mode(&abs))?;
    Ok(SnapshotKind::Contents)
}

#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && !meta.file_type().is_symlink())
        .map(|meta| meta.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn file_mode(_path: &Path) -> Option<u32> {
    None
}

#[cfg(unix)]
fn set_file_mode(path: &Path, mode: Option<u32>) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(mode) = mode {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_file_mode(_path: &Path, _mode: Option<u32>) -> Result<(), String> {
    Ok(())
}

fn snapshot_mode(blob_root: &Path, relative: &str, kind: SnapshotKind) -> Option<u32> {
    if kind != SnapshotKind::Contents {
        return None;
    }
    state_blob_path(blob_root, relative)
        .ok()
        .and_then(|path| file_mode(&path))
}

fn read_snapshot(dir: &Path, relative: &str, kind: SnapshotKind) -> FileState {
    read_snapshot_at(&dir.join("files"), relative, kind)
}

fn read_after_snapshot(dir: &Path, relative: &str, kind: SnapshotKind) -> FileState {
    read_snapshot_at(&dir.join("after"), relative, kind)
}

fn read_snapshot_at(blob_root: &Path, relative: &str, kind: SnapshotKind) -> FileState {
    match kind {
        SnapshotKind::Missing => FileState::Missing,
        SnapshotKind::Skipped => FileState::Skipped,
        SnapshotKind::Contents => match state_blob_path(blob_root, relative)
            .ok()
            .and_then(|path| std::fs::read(path).ok())
        {
            Some(bytes) => FileState::Contents(bytes),
            None => FileState::Missing,
        },
    }
}

fn read_worktree(root: &Path, relative: &str) -> FileState {
    if path_contains_symlink(root, relative) {
        return FileState::Skipped;
    }
    let abs = root.join(relative);
    let meta = match std::fs::symlink_metadata(&abs) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FileState::Missing,
        Err(_) => return FileState::Skipped,
    };
    if !meta.is_file() || meta.file_type().is_symlink() {
        return FileState::Skipped;
    }
    if meta.len() > MAX_TEXT_FILE_BYTES {
        return FileState::TooLarge;
    }
    match std::fs::read(&abs) {
        Ok(bytes) => FileState::Contents(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => FileState::Missing,
        Err(_) => FileState::Skipped,
    }
}

fn state_is_binary(state: &FileState) -> bool {
    matches!(state, FileState::Contents(bytes) if bytes.contains(&0))
}

fn write_worktree(root: &Path, relative: &str, bytes: &[u8]) -> Result<(), String> {
    if path_contains_symlink(root, relative) {
        return Err(format!("{relative} crosses a symbolic link"));
    }
    let path = root.join(relative);
    if path.is_dir() {
        return Err(format!("{} is a directory", path.display()));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    // If the target file is read-only (0o444), make it owner-writable before
    // restoring its pre-edit bytes (the caller restores its original mode).
    #[cfg(unix)]
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && meta.is_file()
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o200 == 0 {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o200));
        }
    }
    std::fs::write(&path, bytes).map_err(|e| e.to_string())
}

fn remove_worktree(root: &Path, relative: &str) -> Result<(), String> {
    if parent_contains_symlink(root, relative) {
        return Err(format!("{relative} crosses a symbolic link"));
    }
    let abs = root.join(relative);
    match std::fs::symlink_metadata(&abs) {
        Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {
            std::fs::remove_file(&abs).map_err(|e| e.to_string())
        }
        Ok(meta) if meta.is_dir() => Err(format!("{relative} is a directory")),
        Ok(_) => Err(format!("{relative} is not a regular file")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

fn state_blob_path(blob_root: &Path, relative: &str) -> Result<PathBuf, String> {
    if relative.is_empty()
        || relative.starts_with('/')
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("Invalid path".into());
    }
    Ok(blob_root.join(relative))
}

fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("manifest.json");
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join("manifest.json");
    let tmp = dir.join("manifest.json.tmp");
    let bytes = serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(tmp, dest).map_err(|e| e.to_string())
}

fn expand_home(path: &str) -> PathBuf {
    let home = || bencode_core::paths::home_os().map(PathBuf::from);
    if path == "~" {
        return home().unwrap_or_else(|| PathBuf::from(path));
    }
    match (path.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(path),
    }
}

fn project_root(cwd: &str) -> Result<PathBuf, String> {
    let trimmed = cwd.trim();
    if trimmed.is_empty() || trimmed == "~" {
        return Err("cwd is required".into());
    }
    let root = expand_home(trimmed);
    if !root.is_dir() {
        return Err(format!("{}: Not a directory", root.display()));
    }
    Ok(root)
}

fn same_cwd(saved: &str, cwd: &str) -> bool {
    match (project_root(saved), project_root(cwd)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// A project-relative path with only normal components.
fn resolve_repo_path(root: &Path, relative: &str) -> Result<String, String> {
    let relative = relative.trim();
    if relative.is_empty()
        || relative.starts_with('/')
        || relative
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err("Invalid path".into());
    }
    if !root.join(relative).starts_with(root) {
        return Err("Invalid path".into());
    }
    Ok(relative.to_string())
}

fn relative_to_root(root: &Path, path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Invalid path".into());
    }
    let expanded = expand_home(trimmed);
    if expanded.is_absolute() {
        let relative = expanded
            .strip_prefix(root)
            .map_err(|_| "Path is outside the project".to_string())?;
        return resolve_repo_path(root, &relative.to_string_lossy());
    }
    resolve_repo_path(root, trimmed.trim_start_matches("./"))
}

fn validate_id(value: &str) -> Result<(), String> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("Invalid session id".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::DiffLineKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        base: PathBuf,
        repo: PathBuf,
        store: CheckpointStore,
    }

    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "bencode-checkpoint-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            let repo = base.join("repo");
            std::fs::create_dir_all(&repo).unwrap();
            let fixture = Self {
                store: CheckpointStore::new(base.join("store")),
                repo,
                base,
            };
            fixture.git(&["init", "-q", "-b", "main"]);
            fixture.git(&["config", "user.name", "BenCode Test"]);
            fixture.git(&["config", "user.email", "test@example.invalid"]);
            fixture.git(&["config", "commit.gpgsign", "false"]);
            fixture.write("a.txt", "one\ntwo\n");
            fixture.git(&["add", "."]);
            fixture.git(&["commit", "-q", "-m", "init"]);
            fixture
        }

        fn cwd(&self) -> &str {
            self.repo.to_str().unwrap()
        }

        fn git(&self, args: &[&str]) {
            run_git(self.cwd(), args).expect("test git command");
        }

        fn write(&self, relative: &str, text: &str) {
            std::fs::write(self.repo.join(relative), text).unwrap();
        }

        fn read(&self, relative: &str) -> String {
            std::fs::read_to_string(self.repo.join(relative)).unwrap()
        }

        /// One structured edit by `session`: prepare, write, capture.
        fn edit(&self, session: &str, relative: &str, text: &str) {
            let paths = [relative.to_string()];
            self.store.prepare(session, self.cwd(), &paths).unwrap();
            self.write(relative, text);
            self.store.capture(session, self.cwd(), &paths).unwrap();
        }

        fn files(&self, session: &str) -> Vec<CheckpointFile> {
            self.store.status(session, self.cwd()).unwrap().files
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn a_session_edit_is_reviewed_and_undone() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "one\nTWO\nthree\n");
        fx.edit("s1", "new.txt", "hello\n");

        let files = fx.files("s1");
        assert_eq!(files.len(), 2);
        assert_eq!(
            (
                files[0].relative.as_str(),
                files[0].status.as_str(),
                files[0].additions,
                files[0].deletions
            ),
            ("a.txt", "modified", 2, 1)
        );
        assert_eq!((files[1].status.as_str(), files[1].additions), ("added", 1));
        assert!(files.iter().all(|f| f.exact && f.undoable));

        let diff = fx.store.file_diff("s1", fx.cwd(), "a.txt").unwrap();
        assert!(diff.lines.contains(&DiffLineKind::Context("one".into())));
        assert!(diff.lines.contains(&DiffLineKind::Deletion("two".into())));
        assert!(diff.lines.contains(&DiffLineKind::Addition("three".into())));

        assert!(
            fx.store
                .undo("s1", fx.cwd(), None)
                .unwrap()
                .files
                .is_empty()
        );
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
        assert!(!fx.repo.join("new.txt").exists());
    }

    #[test]
    fn earlier_dirty_work_is_not_the_sessions() {
        let fx = Fixture::new();
        fx.write("a.txt", "mine\n");
        fx.write("other.txt", "untouched\n");
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        assert!(fx.files("s1").is_empty());

        // The session edits the already dirty file; Undo returns to the
        // user's version, not HEAD.
        fx.edit("s1", "a.txt", "agent\n");
        assert_eq!(fx.files("s1").len(), 1);
        fx.store.undo("s1", fx.cwd(), Some("a.txt")).unwrap();
        assert_eq!(fx.read("a.txt"), "mine\n");
        assert_eq!(fx.read("other.txt"), "untouched\n");
    }

    #[test]
    fn a_later_outside_edit_blocks_undo() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "agent\n");
        fx.write("a.txt", "agent\nand me\n");

        let files = fx.files("s1");
        assert!(files[0].exact && !files[0].undoable);
        assert!(fx.store.undo("s1", fx.cwd(), None).is_err());
        assert_eq!(fx.read("a.txt"), "agent\nand me\n");

        // Between two of the session's own edits it is no longer exact.
        fx.edit("s1", "a.txt", "agent again\n");
        let files = fx.files("s1");
        assert!(!files[0].exact && !files[0].undoable);
        assert!(fx.store.file_diff("s1", fx.cwd(), "a.txt").is_err());
    }

    #[test]
    fn another_sessions_claim_blocks_undo() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.store.ensure("s2", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "first\n");
        fx.edit("s2", "a.txt", "second\n");
        assert!(!fx.files("s1")[0].undoable);
        assert!(!fx.files("s2")[0].undoable);
    }

    #[test]
    fn keep_and_commit_end_the_review() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "agent\n");
        fx.edit("s1", "b.txt", "new\n");
        let left = fx.store.keep("s1", fx.cwd(), Some("b.txt")).unwrap();
        assert_eq!(left.files.len(), 1);
        assert_eq!(fx.read("b.txt"), "new\n");

        fx.git(&["commit", "-qam", "agent work"]);
        assert!(fx.files("s1").is_empty());

        fx.edit("s1", "a.txt", "more\n");
        assert_eq!(fx.files("s1").len(), 1);
        assert!(
            fx.store
                .keep("s1", fx.cwd(), None)
                .unwrap()
                .files
                .is_empty()
        );
        assert_eq!(fx.read("a.txt"), "more\n");
    }

    #[test]
    fn a_change_without_a_tool_start_is_not_claimed() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.write("a.txt", "shell edit\n");
        fx.store
            .capture("s1", fx.cwd(), &["a.txt".to_string()])
            .unwrap();
        assert!(fx.files("s1").is_empty());
    }

    #[test]
    fn ids_and_paths_cannot_escape() {
        let fx = Fixture::new();
        assert!(fx.store.ensure("../x", fx.cwd(), false).is_err());
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        let outside = ["../outside.txt".to_string(), "/etc/hosts".to_string()];
        fx.store.prepare("s1", fx.cwd(), &outside).unwrap();
        fx.store.capture("s1", fx.cwd(), &outside).unwrap();
        assert!(fx.files("s1").is_empty());
        assert!(resolve_repo_path(&fx.repo, "a/../b").is_err());
        assert_eq!(
            relative_to_root(&fx.repo, &format!("{}/src/a.rs", fx.cwd())).unwrap(),
            "src/a.rs"
        );
    }

    #[test]
    fn a_deleted_file_comes_back() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        let paths = ["a.txt".to_string()];
        fx.store.prepare("s1", fx.cwd(), &paths).unwrap();
        std::fs::remove_file(fx.repo.join("a.txt")).unwrap();
        fx.store.capture("s1", fx.cwd(), &paths).unwrap();
        let files = fx.files("s1");
        assert_eq!(
            (files[0].status.as_str(), files[0].deletions),
            ("deleted", 2)
        );
        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
    }

    #[cfg(unix)]
    #[test]
    fn readonly_file_snapshots_and_undoes() {
        use std::os::unix::fs::PermissionsExt;
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        let target = fx.repo.join("ro.txt");
        std::fs::write(&target, "v1\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();

        let paths = ["ro.txt".to_string()];
        fx.store.prepare("s1", fx.cwd(), &paths).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&target, "v2\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
        fx.store.capture("s1", fx.cwd(), &paths).unwrap();

        // A second capture overwrites the read-only `after` blob without EACCES.
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&target, "v3\n").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
        fx.store.capture("s1", fx.cwd(), &paths).unwrap();

        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("ro.txt"), "v1\n");
    }

    #[test]
    fn missing_snapshot_blob_fails_undo() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "changed\n");
        let blob = state_blob_path(&fx.store.root.join("s1").join("files"), "a.txt").unwrap();
        std::fs::remove_file(&blob).unwrap();
        assert!(fx.store.undo("s1", fx.cwd(), None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_parent_is_skipped() {
        let fx = Fixture::new();
        let outside = fx.repo.parent().unwrap().join("outside-dir");
        std::fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("secret.txt");
        std::fs::write(&secret, "keep\n").unwrap();
        std::os::unix::fs::symlink(&outside, fx.repo.join("linkdir")).unwrap();

        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        let paths = ["linkdir/secret.txt".to_string()];
        fx.store.prepare("s1", fx.cwd(), &paths).unwrap();
        assert!(write_worktree(&fx.repo, "linkdir/secret.txt", b"pwned").is_err());
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "keep\n");
    }

    #[cfg(unix)]
    #[test]
    fn undo_all_preflight_blocks_before_restoring_when_later_file_is_symlink() {
        let fx = Fixture::new();
        fx.write("b.txt", "orig-b\n");
        fx.git(&["add", "b.txt"]);
        fx.git(&["commit", "-qm", "add b"]);
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "edited-a\n");

        // Prepare b.txt while it is a regular file, then replace it with a symlink
        // before capture so both `after` and `current` resolve to `Skipped`.
        let b_paths = ["b.txt".to_string()];
        fx.store.prepare("s1", fx.cwd(), &b_paths).unwrap();
        let outside = fx.repo.parent().unwrap().join("outside-target.txt");
        std::fs::write(&outside, "outside\n").unwrap();
        std::fs::remove_file(fx.repo.join("b.txt")).unwrap();
        std::os::unix::fs::symlink(&outside, fx.repo.join("b.txt")).unwrap();
        fx.store.capture("s1", fx.cwd(), &b_paths).unwrap();

        assert!(fx.store.undo("s1", fx.cwd(), None).is_err());
        // Preflight must fail before restoring a.txt so Undo All is atomic.
        assert_eq!(fx.read("a.txt"), "edited-a\n");
    }

    #[test]
    fn missing_after_blob_blocks_undo_when_user_deleted_file() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "agent-edit\n");

        // Lose the saved `after` blob, then the user deletes a.txt outside the session.
        let after_blob = state_blob_path(&fx.store.root.join("s1").join("after"), "a.txt").unwrap();
        std::fs::remove_file(&after_blob).unwrap();
        std::fs::remove_file(fx.repo.join("a.txt")).unwrap();

        // Preflight must NOT treat Missing (lost blob) == Missing (user deletion)
        // as safe to recreate the deleted file.
        assert!(fx.store.undo("s1", fx.cwd(), None).is_err());
        assert!(!fx.repo.join("a.txt").exists());
    }

    #[test]
    fn undo_all_still_restores_large_regular_file_created_in_session() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        fx.edit("s1", "a.txt", "edited-a\n");

        let big_paths = ["big.lock".to_string()];
        fx.store.prepare("s1", fx.cwd(), &big_paths).unwrap();
        std::fs::write(
            fx.repo.join("big.lock"),
            vec![b'x'; MAX_TEXT_FILE_BYTES as usize + 16],
        )
        .unwrap();
        fx.store.capture("s1", fx.cwd(), &big_paths).unwrap();

        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
        assert!(!fx.repo.join("big.lock").exists());
    }

    /// One edit reported once it is on disk (Codex, OpenCode): write, then
    /// prepare from the turn's start and capture.
    fn edit_reported_after(fx: &Fixture, session: &str, relative: &str, text: &str) {
        let paths = [relative.to_string()];
        fx.write(relative, text);
        fx.store
            .prepare_from_turn_start(session, fx.cwd(), &paths)
            .unwrap();
        fx.store.capture(session, fx.cwd(), &paths).unwrap();
    }

    #[test]
    fn an_edit_reported_after_it_landed_diffs_from_the_turn_start() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "one\nTWO\n");
        edit_reported_after(&fx, "s1", "new.txt", "hello\n");

        let files = fx.files("s1");
        let summary: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.relative.as_str(),
                    f.status.as_str(),
                    f.additions,
                    f.deletions,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [("a.txt", "modified", 1, 1), ("new.txt", "added", 1, 0)]
        );
        assert!(files.iter().all(|f| f.exact && f.undoable));

        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
        assert!(!fx.repo.join("new.txt").exists());
    }

    #[test]
    fn a_file_dirty_as_the_turn_began_undoes_to_that_state() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        // Between turns the user edits the file; the next turn starts there.
        fx.write("a.txt", "mine\n");
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "agent\n");

        assert_eq!(fx.files("s1").len(), 1);
        fx.store.undo("s1", fx.cwd(), Some("a.txt")).unwrap();
        assert_eq!(fx.read("a.txt"), "mine\n");
    }

    #[test]
    fn an_ignored_file_s_start_is_not_guessed() {
        let fx = Fixture::new();
        fx.write(".gitignore", "*.log\n");
        fx.git(&["add", ".gitignore"]);
        fx.git(&["commit", "-q", "-m", "ignore"]);
        fx.write("run.log", "old\n");
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "run.log", "new\n");

        // Neither HEAD nor the dirty list knew it: never deleted by Undo.
        assert!(fx.files("s1").iter().all(|f| !f.undoable));
        // Whatever Undo answers, the file is neither deleted nor rewound.
        let _ = fx.store.undo("s1", fx.cwd(), Some("run.log"));
        assert_eq!(fx.read("run.log"), "new\n");
    }

    #[test]
    fn removing_ignore_rules_during_a_turn_does_not_make_old_files_new() {
        let fx = Fixture::new();
        fx.write(".gitignore", "*.log\ncache/\n");
        fx.git(&["add", ".gitignore"]);
        fx.git(&["commit", "-q", "-m", "ignore"]);
        std::fs::create_dir(fx.repo.join("cache")).unwrap();
        fx.write("run.log", "old\n");
        fx.write("cache/state.txt", "old\n");
        fx.store.ensure("s1", fx.cwd(), true).unwrap();

        edit_reported_after(&fx, "s1", ".gitignore", "");
        edit_reported_after(&fx, "s1", "run.log", "updated\n");
        edit_reported_after(&fx, "s1", "cache/state.txt", "updated\n");
        edit_reported_after(&fx, "s1", "new.txt", "created\n");

        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read(".gitignore"), "*.log\ncache/\n");
        assert_eq!(fx.read("run.log"), "updated\n");
        assert_eq!(fx.read("cache/state.txt"), "updated\n");
        assert!(!fx.repo.join("new.txt").exists());
    }

    #[test]
    fn a_clean_tracked_file_restores_its_checkout_line_endings() {
        let fx = Fixture::new();
        fx.write(".gitattributes", "*.txt text eol=crlf\n");
        fx.write("a.txt", "one\r\ntwo\r\n");
        fx.git(&["add", ".gitattributes", "a.txt"]);
        fx.git(&["commit", "-q", "-m", "configure line endings"]);
        assert!(
            run_git(fx.cwd(), &["status", "--porcelain"])
                .unwrap()
                .is_empty()
        );
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "one\r\nchanged\r\n");

        assert_eq!(
            fx.store.file_blobs("s1", fx.cwd(), "a.txt").unwrap().0,
            Blob::Bytes(b"one\r\ntwo\r\n".to_vec())
        );
        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\r\ntwo\r\n");
    }

    #[test]
    fn undo_a_move_restores_the_source_and_removes_the_new_destination() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        std::fs::rename(fx.repo.join("a.txt"), fx.repo.join("moved.txt")).unwrap();
        let paths = ["a.txt".to_string(), "moved.txt".to_string()];
        fx.store
            .prepare_from_turn_start("s1", fx.cwd(), &paths)
            .unwrap();
        fx.store.capture("s1", fx.cwd(), &paths).unwrap();

        assert_eq!(fx.files("s1").len(), 2);
        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
        assert!(!fx.repo.join("moved.txt").exists());
    }

    #[test]
    fn a_turn_without_a_base_drops_the_last_one() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "changed\n");
        // No start is known, so nothing is undoable.
        assert!(fx.files("s1").iter().all(|f| !f.undoable));
    }

    #[test]
    fn a_session_in_a_subfolder_keeps_the_users_work() {
        let fx = Fixture::new();
        std::fs::create_dir_all(fx.repo.join("app")).unwrap();
        fx.write("app/b.txt", "committed\n");
        fx.git(&["add", "."]);
        fx.git(&["commit", "-q", "-m", "app"]);
        // Uncommitted work the user had before the turn.
        fx.write("app/b.txt", "mine\n");
        fx.write("app/notes.txt", "untracked\n");
        let app = fx.repo.join("app");
        let cwd = app.to_str().unwrap();
        fx.store.ensure("s1", cwd, true).unwrap();
        for (path, text) in [("b.txt", "agent\n"), ("notes.txt", "agent\n")] {
            std::fs::write(app.join(path), text).unwrap();
            let paths = [path.to_string()];
            fx.store.prepare_from_turn_start("s1", cwd, &paths).unwrap();
            fx.store.capture("s1", cwd, &paths).unwrap();
        }

        fx.store.undo("s1", cwd, None).unwrap();
        assert_eq!(fx.read("app/b.txt"), "mine\n");
        assert_eq!(fx.read("app/notes.txt"), "untracked\n");
    }

    #[test]
    fn an_untracked_repository_inside_leaves_the_rest_of_the_base() {
        let fx = Fixture::new();
        let nested = fx.repo.join("vendor/lib");
        std::fs::create_dir_all(&nested).unwrap();
        run_git(nested.to_str().unwrap(), &["init", "-q"]).unwrap();
        std::fs::write(nested.join("x.txt"), "theirs\n").unwrap();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "agent\n");
        edit_reported_after(&fx, "s1", "vendor/lib/x.txt", "agent\n");

        let files = fx.files("s1");
        let undoable = |path: &str| files.iter().any(|f| f.relative == path && f.undoable);
        assert!(undoable("a.txt"));
        assert!(!undoable("vendor/lib/x.txt"));
    }

    #[test]
    fn a_turn_without_a_base_clears_the_last_ones_copies() {
        let fx = Fixture::new();
        fx.write("a.txt", "secret\n");
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        let copies = fx.base.join("store/s1/turn");
        assert!(copies.exists());
        fx.store.ensure("s1", fx.cwd(), false).unwrap();
        assert!(!copies.exists());
    }

    #[test]
    fn editing_the_same_file_twice_after_applying_stays_exact_and_undoable() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "one\nTWO\n");
        edit_reported_after(&fx, "s1", "a.txt", "one\nTWO\nthree\n");

        let files = fx.files("s1");
        assert_eq!(files.len(), 1);
        assert!(files[0].exact && files[0].undoable);
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        assert!(fx.store.file_diff("s1", fx.cwd(), "a.txt").is_ok());

        // A follow-up turn edits the same file again with no outside edit in between.
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "one\nTWO\nthree\nfour\n");

        let files = fx.files("s1");
        assert_eq!(files.len(), 1);
        assert!(files[0].exact && files[0].undoable);
        assert_eq!((files[0].additions, files[0].deletions), (3, 1));
        assert!(fx.store.file_diff("s1", fx.cwd(), "a.txt").is_ok());

        fx.store.undo("s1", fx.cwd(), None).unwrap();
        assert_eq!(fx.read("a.txt"), "one\ntwo\n");
    }

    #[test]
    fn an_outside_edit_between_turns_marks_later_after_edit_diverged() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "agent1\n");

        // User modifies the file between turns.
        fx.write("a.txt", "user\n");
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        let before_edit = fx.files("s1");
        assert_eq!(before_edit.len(), 1);
        assert!(before_edit[0].exact);
        assert!(!before_edit[0].undoable);

        // Next edit in the session overwrites the user's change: now diverged.
        edit_reported_after(&fx, "s1", "a.txt", "agent2\n");
        let after_edit = fx.files("s1");
        assert_eq!(after_edit.len(), 1);
        assert!(!after_edit[0].exact);
        assert!(!after_edit[0].undoable);
        assert!(fx.store.undo("s1", fx.cwd(), Some("a.txt")).is_err());
        assert_eq!(fx.read("a.txt"), "agent2\n");
    }

    #[test]
    fn a_file_inside_a_submodule_is_never_deleted_by_undo() {
        let fx = Fixture::new();
        let sub_src = fx.base.join("sub-src");
        std::fs::create_dir_all(&sub_src).unwrap();
        let sub_cwd = sub_src.to_str().unwrap();
        run_git(sub_cwd, &["init", "-q"]).unwrap();
        run_git(sub_cwd, &["config", "user.email", "test@bencode.local"]).unwrap();
        run_git(sub_cwd, &["config", "user.name", "BenCode Test"]).unwrap();
        std::fs::write(sub_src.join("s.txt"), "keep\n").unwrap();
        run_git(sub_cwd, &["add", "."]).unwrap();
        run_git(sub_cwd, &["commit", "-q", "-m", "sub"]).unwrap();

        fx.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub_cwd,
            "vendor/sub",
        ]);
        fx.git(&["commit", "-q", "-m", "add submodule"]);

        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "vendor/sub/s.txt", "changed\n");

        assert!(fx.files("s1").iter().all(|f| !f.undoable));
        let _ = fx.store.undo("s1", fx.cwd(), Some("vendor/sub/s.txt"));
        assert_eq!(fx.read("vendor/sub/s.txt"), "changed\n");
    }

    #[test]
    fn a_declined_edit_does_not_pin_a_stale_snapshot_across_turns() {
        let fx = Fixture::new();
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        // Turn 1 proposes an edit, then the user declines it (no capture).
        fx.store
            .prepare_from_turn_start("s1", fx.cwd(), &["a.txt".to_string()])
            .unwrap();

        // Between turns the user edits the file manually.
        fx.write("a.txt", "my-work\n");

        // Turn 2 edits the file and the user approves it.
        fx.store.ensure("s1", fx.cwd(), true).unwrap();
        edit_reported_after(&fx, "s1", "a.txt", "agent\n");

        let files = fx.files("s1");
        assert_eq!(files.len(), 1);
        assert!(files[0].exact && files[0].undoable);
        assert_eq!((files[0].additions, files[0].deletions), (1, 1));

        fx.store.undo("s1", fx.cwd(), Some("a.txt")).unwrap();
        assert_eq!(fx.read("a.txt"), "my-work\n");
    }
}
