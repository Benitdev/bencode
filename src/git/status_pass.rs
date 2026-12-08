//! One `git status` read shared by a workspace refresh: the state
//! fingerprint, the staged/unstaged split and the combined changes all come
//! from the same `--porcelain=v2 -b` output, which also carries the branch,
//! its upstream counts and whether `HEAD` exists.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use super::{
    DEFAULT_BRANCH, GitDetailedStatus, GitFileChange, GitFileStatus, StatusEntry, combined_status,
    current_branch, diff_numstat, empty_tree, index_side_status, lossy, make_change, run_git,
    with_untracked, worktree_side_status,
};

/// `git status --porcelain=v2 -b -z -uall`, parsed once.
pub struct StatusPass {
    raw: Vec<u8>,
    entries: Vec<StatusEntry>,
    branch: BranchHeader,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchHeader {
    /// `# branch.head`: `None` when detached.
    pub head: Option<String>,
    /// `# branch.oid`: commit SHA, `None` when unborn.
    pub oid: Option<String>,
    /// `# branch.oid` was `(initial)`: no commit yet.
    pub unborn: bool,
    /// `# branch.upstream`: tracked upstream ref name.
    pub upstream: Option<String>,
    /// `# branch.ab +N -M`: ahead/behind counts when upstream exists.
    pub ab: Option<(usize, usize)>,
}

impl StatusPass {
    /// `None` outside a repository or for a missing folder.
    pub fn read(cwd: &str) -> Option<Self> {
        if crate::remote::missing_here(cwd) {
            return None;
        }
        let raw = match run_git(cwd, &["status", "--porcelain=v2", "-b", "-z", "-uall"]) {
            Ok(raw) => raw,
            Err(err) => {
                // Expected for folders that are not git repositories.
                log::debug!("no git status for {cwd}: {err:#}");
                return None;
            }
        };
        let (branch, entries) = parse_porcelain_v2(&raw);
        Some(Self {
            raw,
            entries,
            branch,
        })
    }

    pub fn branch(&self) -> &BranchHeader {
        &self.branch
    }

    /// See `super::state_fingerprint`.
    pub fn fingerprint(&self, cwd: &str) -> StateFingerprint {
        // Branches, tags and remote refs moved outside BenCode show here only.
        let refs = run_git(cwd, &["for-each-ref", "--format=%(objectname) %(refname)"])
            .unwrap_or_default();
        self.fingerprint_with_refs(cwd, &refs)
    }

    /// Same as [`fingerprint`], reusing `for-each-ref` bytes already read.
    pub fn fingerprint_with_refs(&self, cwd: &str, refs: &[u8]) -> StateFingerprint {
        // Only tracked unstaged edits show in `git diff`: with none, it prints nothing.
        let unstaged = self
            .entries
            .iter()
            .any(|e| !e.is_ignored() && !e.is_untracked() && e.worktree != ' ');
        let shortstat = if unstaged {
            run_git(cwd, &["diff", "--no-ext-diff", "--shortstat"]).unwrap_or_default()
        } else {
            Vec::new()
        };
        fingerprint_parts(&self.raw, &self.entries, refs, &shortstat)
    }

    fn has_staged(&self) -> bool {
        self.visible()
            .any(|e| !e.is_unmerged() && index_side_status(e.index).is_some())
    }

    fn has_tracked_unstaged(&self) -> bool {
        self.visible()
            .any(|e| !e.is_untracked() && (e.is_unmerged() || e.worktree != ' '))
    }

    fn has_tracked_any(&self) -> bool {
        self.visible().any(|e| !e.is_untracked())
    }

    /// `HEAD`, or the empty tree in a repository with no commits yet.
    fn diff_base(&self, cwd: &str) -> String {
        if self.branch.unborn {
            empty_tree(cwd)
        } else {
            "HEAD".to_string()
        }
    }

    fn branch_name(&self, cwd: &str) -> String {
        match &self.branch.head {
            Some(name) if !name.is_empty() => name.clone(),
            // Detached: the short hash, as `current_branch` shows it.
            _ if self.branch.unborn => DEFAULT_BRANCH.to_string(),
            _ => current_branch(cwd),
        }
    }

    fn visible(&self) -> impl Iterator<Item = &StatusEntry> {
        self.entries.iter().filter(|e| !e.is_ignored())
    }

    fn untracked_paths(&self) -> impl Iterator<Item = &str> {
        self.visible()
            .filter(|e| e.is_untracked())
            .map(|e| e.path.as_str())
    }

    /// The Changes panel's combined HEAD → work tree list.
    pub fn changes(&self, cwd: &str) -> Vec<GitFileChange> {
        let head_stats = if self.has_tracked_any() {
            diff_numstat(cwd, &[self.diff_base(cwd).as_str()])
        } else {
            HashMap::new()
        };
        let stats = with_untracked(cwd, head_stats, self.untracked_paths());
        self.build_changes(&stats)
    }

    fn build_changes(&self, stats: &super::NumstatMap) -> Vec<GitFileChange> {
        self.visible()
            .map(|e| make_change(&e.path, combined_status(e), stats))
            .collect()
    }

    /// Branch, upstream counts and the staged / unstaged split.
    pub fn detailed_status(&self, cwd: &str) -> GitDetailedStatus {
        let base = self.diff_base(cwd);
        let staged_stats = if self.has_staged() {
            diff_numstat(cwd, &["--cached", base.as_str()])
        } else {
            HashMap::new()
        };
        let tracked_unstaged = if self.has_tracked_unstaged() {
            diff_numstat(cwd, &[])
        } else {
            HashMap::new()
        };
        let unstaged_stats = with_untracked(cwd, tracked_unstaged, self.untracked_paths());
        self.build_detailed_status(cwd, &staged_stats, &unstaged_stats)
    }

    fn build_detailed_status(
        &self,
        cwd: &str,
        staged_stats: &super::NumstatMap,
        unstaged_stats: &super::NumstatMap,
    ) -> GitDetailedStatus {
        let staged = self
            .visible()
            .filter(|e| !e.is_unmerged())
            .filter_map(|e| {
                index_side_status(e.index).map(|s| make_change(&e.path, s, staged_stats))
            })
            .collect();
        let unstaged = self
            .visible()
            .filter_map(|e| {
                let status = if e.is_unmerged() {
                    Some(GitFileStatus::Modified)
                } else {
                    worktree_side_status(e.worktree)
                };
                status.map(|s| make_change(&e.path, s, unstaged_stats))
            })
            .collect();
        GitDetailedStatus {
            branch: self.branch_name(cwd),
            staged,
            unstaged,
        }
    }
}

/// What a poll compares to decide how much to reload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateFingerprint {
    /// HEAD, branch and upstream (`# branch.*` headers) plus every ref.
    pub refs: u64,
    /// Which paths are added, deleted, renamed, copied or untracked.
    pub paths: u64,
    /// Everything `git status` and `git diff --shortstat` report.
    pub tree: u64,
}

fn fingerprint_parts(
    raw: &[u8],
    entries: &[StatusEntry],
    refs: &[u8],
    shortstat: &[u8],
) -> StateFingerprint {
    let hasher = std::collections::hash_map::DefaultHasher::new;
    let mut refs_hash = hasher();
    for header in raw
        .split(|b| *b == 0)
        .filter(|rec| rec.first() == Some(&b'#'))
    {
        header.hash(&mut refs_hash);
    }
    refs.hash(&mut refs_hash);

    // The entries that add a file to the project or take one away.
    let mut moved: Vec<(&str, Option<&str>)> = entries
        .iter()
        .filter(|e| !e.is_ignored())
        .filter(|e| {
            e.is_untracked()
                || [e.index, e.worktree]
                    .iter()
                    .any(|side| matches!(side, 'A' | 'D' | 'R' | 'C'))
        })
        .map(|e| (e.path.as_str(), e.orig_path.as_deref()))
        .collect();
    moved.sort_unstable();
    let mut paths_hash = hasher();
    moved.hash(&mut paths_hash);

    let mut tree_hash = hasher();
    raw.hash(&mut tree_hash);
    shortstat.hash(&mut tree_hash);
    StateFingerprint {
        refs: refs_hash.finish(),
        paths: paths_hash.finish(),
        tree: tree_hash.finish(),
    }
}

/// What a workspace refresh reads from `git status`.
#[derive(Default)]
pub struct LocalState {
    pub fingerprint: Option<StateFingerprint>,
    pub status: GitDetailedStatus,
    pub changes: Vec<GitFileChange>,
}

/// One status read, then its line counts side by side (each is its own
/// `git diff` process).
/// The files that differ from HEAD, with line counts; empty outside a
/// repository.
pub fn read_changes(cwd: &str) -> Vec<GitFileChange> {
    StatusPass::read(cwd).map_or_else(Vec::new, |pass| pass.changes(cwd))
}

pub fn read_local_state(cwd: &str) -> LocalState {
    let Some(pass) = StatusPass::read(cwd) else {
        return LocalState {
            status: super::get_detailed_status(cwd),
            ..Default::default()
        };
    };
    read_local_state_with(cwd, &pass, None)
}

pub fn read_local_state_with(cwd: &str, pass: &StatusPass, refs: Option<&[u8]>) -> LocalState {
    let staged_dirty = pass.has_staged();
    let unstaged_dirty = pass.has_tracked_unstaged();
    std::thread::scope(|scope| {
        let fingerprint = scope.spawn(|| match refs {
            Some(refs) => pass.fingerprint_with_refs(cwd, refs),
            None => pass.fingerprint(cwd),
        });
        let (status, changes) = match (staged_dirty, unstaged_dirty) {
            (false, false) => {
                let empty = HashMap::new();
                let unstaged = with_untracked(cwd, empty.clone(), pass.untracked_paths());
                (
                    pass.build_detailed_status(cwd, &empty, &unstaged),
                    pass.build_changes(&unstaged),
                )
            }
            (true, false) => {
                let base = pass.diff_base(cwd);
                let staged = diff_numstat(cwd, &["--cached", base.as_str()]);
                let empty = HashMap::new();
                let untracked = with_untracked(cwd, empty, pass.untracked_paths());
                let mut combined = staged.clone();
                combined.extend(untracked.iter().map(|(k, v)| (k.clone(), *v)));
                (
                    pass.build_detailed_status(cwd, &staged, &untracked),
                    pass.build_changes(&combined),
                )
            }
            (false, true) => {
                let unstaged = with_untracked(cwd, diff_numstat(cwd, &[]), pass.untracked_paths());
                let empty = HashMap::new();
                (
                    pass.build_detailed_status(cwd, &empty, &unstaged),
                    pass.build_changes(&unstaged),
                )
            }
            (true, true) => {
                let status = scope.spawn(|| pass.detailed_status(cwd));
                let changes = pass.changes(cwd);
                (
                    status.join().unwrap_or_else(|_| {
                        log::error!("reading git status for {cwd} panicked");
                        GitDetailedStatus::default()
                    }),
                    changes,
                )
            }
        };
        LocalState {
            fingerprint: fingerprint.join().ok(),
            status,
            changes,
        }
    })
}

/// v2's `.` (unchanged) is v1's space, so the v1 helpers apply unchanged.
fn status_char(byte: u8) -> char {
    if byte == b'.' { ' ' } else { byte as char }
}

/// Parses `git status --porcelain=v2 -b -z`. Ordinary entries are
/// `1 XY sub mH mI mW hH hI path`, renames `2 XY … Xscore path\0orig`,
/// conflicts `u XY sub m1 m2 m3 mW h1 h2 h3 path`, then `? path`, `! path`.
fn parse_porcelain_v2(raw: &[u8]) -> (BranchHeader, Vec<StatusEntry>) {
    let mut branch = BranchHeader::default();
    let mut entries = Vec::new();
    let mut records = raw.split(|b| *b == 0);
    while let Some(rec) = records.next() {
        let Some((&kind, rest)) = rec.split_first() else {
            continue;
        };
        match kind {
            b'#' => read_header(&lossy(rest), &mut branch),
            b'?' | b'!' => {
                let mark = kind as char;
                if let Some(path) = rest.strip_prefix(b" ") {
                    entries.push(StatusEntry {
                        index: mark,
                        worktree: mark,
                        path: lossy(path),
                        orig_path: None,
                    });
                }
            }
            b'1' | b'2' | b'u' => {
                // Tokens before the path: 8 for `1`, 9 for `2`, 10 for `u`.
                let fields = match kind {
                    b'1' => 8,
                    b'2' => 9,
                    _ => 10,
                };
                let mut parts = rec.splitn(fields + 1, |b| *b == b' ');
                let xy = parts.nth(1).unwrap_or_default();
                let Some(path) = parts.nth(fields - 2) else {
                    continue;
                };
                if xy.len() != 2 {
                    continue;
                }
                let orig_path = (kind == b'2').then(|| records.next().map(lossy)).flatten();
                entries.push(StatusEntry {
                    index: status_char(xy[0]),
                    worktree: status_char(xy[1]),
                    path: lossy(path),
                    orig_path,
                });
            }
            _ => {}
        }
    }
    (branch, entries)
}

fn read_header(line: &str, branch: &mut BranchHeader) {
    let line = line.trim_start();
    if let Some(oid) = line.strip_prefix("branch.oid ") {
        if oid == "(initial)" {
            branch.unborn = true;
            branch.oid = None;
        } else {
            branch.unborn = false;
            branch.oid = Some(oid.to_string());
        }
    } else if let Some(head) = line.strip_prefix("branch.head ") {
        branch.head = (head != "(detached)").then(|| head.to_string());
    } else if let Some(upstream) = line.strip_prefix("branch.upstream ") {
        branch.upstream = (!upstream.is_empty()).then(|| upstream.to_string());
    } else if let Some(ab) = line.strip_prefix("branch.ab ") {
        let mut parts = ab.split_whitespace();
        let ahead = parts
            .next()
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.parse::<usize>().ok());
        let behind = parts
            .next()
            .and_then(|s| s.strip_prefix('-'))
            .and_then(|s| s.parse::<usize>().ok());
        if let (Some(a), Some(b)) = (ahead, behind) {
            branch.ab = Some((a, b));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &[u8] = b"# branch.oid 0123abcd\0# branch.head main\0";

    fn parts(raw: &[u8], refs: &[u8], shortstat: &[u8]) -> StateFingerprint {
        let (_, entries) = parse_porcelain_v2(raw);
        fingerprint_parts(raw, &entries, refs, shortstat)
    }

    fn status(entries: &[u8]) -> Vec<u8> {
        [HEAD, entries].concat()
    }

    #[test]
    fn content_only_change_moves_tree_only() {
        let raw = status(b"1 .M N... 100644 100644 100644 aaaa bbbb file.txt\0");
        let before = parts(&raw, b"r", b" 1 file changed, 1 insertion(+)");
        let after = parts(&raw, b"r", b" 1 file changed, 2 insertions(+)");
        assert_eq!(before.refs, after.refs);
        assert_eq!(before.paths, after.paths);
        assert_ne!(before.tree, after.tree);
    }

    #[test]
    fn new_untracked_file_moves_paths() {
        let before = parts(&status(b""), b"r", b"");
        let after = parts(&status(b"? new.txt\0"), b"r", b"");
        assert_eq!(before.refs, after.refs);
        assert_ne!(before.paths, after.paths);
        assert_ne!(before.tree, after.tree);
    }

    #[test]
    fn modified_entry_does_not_move_paths() {
        let unstaged = status(b"1 .M N... 100644 100644 100644 aaaa bbbb file.txt\0");
        let staged = status(b"1 M. N... 100644 100644 100644 aaaa bbbb file.txt\0");
        assert_eq!(
            parts(&unstaged, b"r", b"").paths,
            parts(&staged, b"r", b"").paths
        );
        assert_eq!(
            parts(&unstaged, b"r", b"").paths,
            parts(&status(b""), b"r", b"").paths
        );
    }

    #[test]
    fn head_or_ref_change_moves_refs() {
        let raw = status(b"");
        let was = parts(&raw, b"aaaa refs/heads/main", b"");
        let moved_head = parts(
            b"# branch.oid ffff0000\0# branch.head main\0",
            b"aaaa refs/heads/main",
            b"",
        );
        assert_ne!(was.refs, moved_head.refs);
        let new_branch = parts(&raw, b"aaaa refs/heads/main\naaaa refs/heads/topic", b"");
        assert_ne!(was.refs, new_branch.refs);
        assert_eq!(was.paths, new_branch.paths);
        assert_eq!(was.tree, new_branch.tree);
    }

    #[test]
    fn parses_branch_header_and_every_entry_kind() {
        let raw = b"# branch.oid 0123abcd\0# branch.head main\0# branch.upstream origin/main\0\
# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaaa bbbb mod file.txt\0\
2 R. N... 100644 100644 100644 aaaa bbbb R100 new name.txt\0old name.txt\0\
u UU N... 100644 100644 100644 100644 aaaa bbbb cccc both.txt\0\
? new.txt\0! ignored.log\0";

        let (branch, entries) = parse_porcelain_v2(raw);

        assert_eq!(
            branch,
            BranchHeader {
                head: Some("main".into()),
                oid: Some("0123abcd".into()),
                unborn: false,
                upstream: Some("origin/main".into()),
                ab: Some((2, 1)),
            }
        );
        let summary: Vec<(char, char, &str, Option<&str>)> = entries
            .iter()
            .map(|e| (e.index, e.worktree, e.path.as_str(), e.orig_path.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                (' ', 'M', "mod file.txt", None),
                ('R', ' ', "new name.txt", Some("old name.txt")),
                ('U', 'U', "both.txt", None),
                ('?', '?', "new.txt", None),
                ('!', '!', "ignored.log", None),
            ]
        );
        assert!(entries[2].is_unmerged());
        assert!(entries[3].is_untracked());
        assert!(entries[4].is_ignored());
    }

    #[test]
    fn detached_and_unborn_heads() {
        let (detached, _) = parse_porcelain_v2(b"# branch.oid 0123\0# branch.head (detached)\0");
        assert_eq!(detached.head, None);
        assert!(!detached.unborn);

        let (unborn, _) = parse_porcelain_v2(b"# branch.oid (initial)\0# branch.head main\0");
        assert!(unborn.unborn);
    }
}
