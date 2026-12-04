//! A race's git (`races.rs`): the commit and branch its entrants start
//! from, what each entrant's branch changed since, and Keep: the entrant's
//! work committed on its own branch, then merged into the base branch only
//! when the project's checkout is that branch with nothing uncommitted.

use anyhow::{Result, anyhow, bail};

use super::{git_output, git_succeeds, run_git_string};
use crate::races::{Diffstat, keep_blocker, new_file_stat, parse_numstat};

/// The most of a new file read to count its lines.
const NEW_FILE_MAX: u64 = 2 * 1024 * 1024;

/// A commit id as git prints it, before it goes on argv.
fn checked_sha(sha: &str) -> Result<&str> {
    let ok = (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if ok {
        Ok(sha)
    } else {
        bail!("not a commit id: {sha}")
    }
}

fn checked_branch(cwd: &str, branch: &str) -> Result<()> {
    if branch.starts_with('-') {
        bail!("not a branch name: {branch}");
    }
    run_git_string(cwd, &["check-ref-format", "--branch", branch]).map(|_| ())
}

fn current_branch(cwd: &str) -> Option<String> {
    run_git_string(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The commit `base` (HEAD when none) names in `project`, and the branch
/// Keep merges into: `base` itself when it is a local branch, else the
/// branch the project is on when it starts from HEAD.
pub fn resolve_base(project: &str, base: Option<&str>) -> Result<(String, Option<String>)> {
    let base = base.map(str::trim).filter(|b| !b.is_empty());
    let source = base.unwrap_or("HEAD");
    let sha = run_git_string(
        project,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{source}^{{commit}}"),
        ],
    )
    .map_err(|_| anyhow!("{source} is not a commit in this project"))?
    .trim()
    .to_string();
    let branch = match base {
        None | Some("HEAD") => current_branch(project),
        Some(name) => git_succeeds(
            project,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ],
        )
        .then(|| name.to_string()),
    };
    Ok((sha, branch))
}

/// What `worktree` changed since `base`: commits and the working tree,
/// new files included.
pub fn diffstat(worktree: &str, base: &str) -> Result<Diffstat> {
    let base = checked_sha(base)?;
    let text = run_git_string(
        worktree,
        &["diff", "--numstat", "-z", "--no-renames", base, "--"],
    )?;
    let mut files = parse_numstat(&text);
    let untracked = run_git_string(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let remote = crate::remote::is_remote(worktree);
    for path in untracked.split('\0').filter(|p| !p.is_empty()) {
        let bytes = if remote {
            Vec::new()
        } else {
            read_capped(std::path::Path::new(worktree), path)
        };
        files.push(new_file_stat(path, &bytes));
    }
    Ok(Diffstat { files })
}

fn read_capped(worktree: &std::path::Path, relative: &str) -> Vec<u8> {
    use std::io::Read;
    use std::path::Component;
    let rel = std::path::Path::new(relative);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Vec::new();
    }
    let mut current = worktree.to_path_buf();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(seg) = part else {
            continue;
        };
        current.push(seg);
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            return Vec::new();
        };
        if meta.file_type().is_symlink() {
            return Vec::new();
        }
        if parts.peek().is_none() && !meta.is_file() {
            return Vec::new();
        }
    }
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(&current)
        && let Err(err) = file.take(NEW_FILE_MAX).read_to_end(&mut bytes)
    {
        log::debug!("race diffstat: {}: {err}", current.display());
    }
    bytes
}

/// How a Keep went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeepOutcome {
    /// The entrant's uncommitted work was committed on its branch first.
    pub committed: bool,
    /// The base branch moved to the entrant's commit, no merge commit.
    pub fast_forward: bool,
}

/// Keeps the entrant on `branch` (checked out at `worktree`): its work is
/// committed there with `message`, then merged into `base_branch` in
/// `project`. Refused before anything changes when the project is not on
/// `base_branch` or has uncommitted changes; a merge that conflicts is
/// aborted, leaving the project as it was.
pub fn keep(
    project: &str,
    worktree: &str,
    branch: &str,
    base_branch: Option<&str>,
    message: &str,
) -> Result<KeepOutcome> {
    checked_branch(project, branch)?;
    let project_branch = current_branch(project);
    let dirty = !run_git_string(project, &["status", "--porcelain", "--untracked-files=no"])?
        .trim()
        .is_empty();
    let merging = git_succeeds(project, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]);
    if let Some(why) = keep_blocker(base_branch, project_branch.as_deref(), dirty, merging) {
        bail!(why);
    }
    if current_branch(worktree).as_deref() != Some(branch) {
        bail!("The entrant's worktree is no longer on {branch}");
    }
    let committed = !run_git_string(worktree, &["status", "--porcelain"])?
        .trim()
        .is_empty();
    if committed {
        run_git_string(worktree, &["add", "-A"])?;
        run_git_string(worktree, &["commit", "-q", "-m", message])?;
    }
    let target = format!("refs/heads/{branch}");
    if git_succeeds(project, &["merge", "--ff-only", "-q", &target]) {
        return Ok(KeepOutcome {
            committed,
            fast_forward: true,
        });
    }
    let title = format!("Keep {branch}");
    let merged = git_output(
        project,
        &["merge", "--no-ff", "--no-edit", "-m", &title, &target],
    )?;
    if merged.status.success() {
        return Ok(KeepOutcome {
            committed,
            fast_forward: false,
        });
    }
    let said = String::from_utf8_lossy(&merged.stderr).trim().to_string();
    if git_succeeds(project, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        && let Err(err) = run_git_string(project, &["merge", "--abort"])
    {
        log::error!("race keep: could not abort the merge of {branch}: {err:#}");
    }
    bail!(
        "{branch} does not merge cleanly into {}; nothing was changed. Merge it by hand. {said}",
        base_branch.unwrap_or("the base")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A repository with one commit on main, deleted on drop.
    struct Repo(PathBuf);

    impl Repo {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "bencode-race-test-{}-{name}-{}",
                std::process::id(),
                crate::app::now_ms()
            ));
            std::fs::create_dir_all(&root).unwrap();
            let repo = Self(root);
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["config", "user.name", "BenCode Test"],
                &["config", "user.email", "test@example.invalid"],
                &["config", "commit.gpgsign", "false"],
                &["config", "core.hooksPath", ".git/no-hooks"],
            ] {
                repo.git(args);
            }
            repo.write("a.txt", "one\n");
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-q", "-m", "first"]);
            repo
        }

        fn cwd(&self) -> &str {
            self.0.to_str().unwrap()
        }

        fn git(&self, args: &[&str]) -> String {
            run_git_string(self.cwd(), args).unwrap()
        }

        fn write(&self, rel: &str, text: &str) {
            std::fs::write(self.0.join(rel), text).unwrap();
        }

        /// A worktree on a new branch from HEAD, beside the repository.
        fn worktree(&self, branch: &str) -> String {
            let path = format!("{}-{branch}", self.cwd());
            self.git(&["worktree", "add", "-q", "-b", branch, &path, "HEAD"]);
            path
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            for entry in std::fs::read_dir(std::env::temp_dir())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = entry.path();
                if path.to_string_lossy().starts_with(self.cwd()) {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
    }

    #[test]
    fn an_entrant_is_counted_and_kept_on_the_base_branch() {
        let repo = Repo::new("keep");
        let (base, branch) = resolve_base(repo.cwd(), None).unwrap();
        assert_eq!(branch.as_deref(), Some("main"));
        assert_eq!(
            resolve_base(repo.cwd(), Some("main")).unwrap().1.as_deref(),
            Some("main")
        );
        assert!(resolve_base(repo.cwd(), Some("nope")).is_err());

        let tree = repo.worktree("race-a");
        std::fs::write(format!("{tree}/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(format!("{tree}/new.txt"), "x\ny\nz").unwrap();
        let stat = diffstat(&tree, &base).unwrap();
        assert_eq!(stat.files.len(), 2);
        assert_eq!((stat.added(), stat.removed()), (4, 0));

        // Changes of the project's own block it, and are left alone.
        repo.write("a.txt", "mine\n");
        let err = keep(repo.cwd(), &tree, "race-a", Some("main"), "race").unwrap_err();
        assert!(format!("{err}").contains("uncommitted"));
        repo.git(&["checkout", "-q", "--", "a.txt"]);

        let outcome = keep(repo.cwd(), &tree, "race-a", Some("main"), "race: a").unwrap();
        assert_eq!(
            outcome,
            KeepOutcome {
                committed: true,
                fast_forward: true
            }
        );
        assert_eq!(
            std::fs::read_to_string(repo.0.join("new.txt")).unwrap(),
            "x\ny\nz"
        );
        assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "race: a");
    }

    #[test]
    fn a_conflicting_entrant_leaves_the_project_as_it_was() {
        let repo = Repo::new("conflict");
        let tree = repo.worktree("race-b");
        std::fs::write(format!("{tree}/a.txt"), "theirs\n").unwrap();
        repo.write("a.txt", "ours\n");
        repo.git(&["commit", "-q", "-am", "ours"]);
        let head = repo.git(&["rev-parse", "HEAD"]);
        let err = keep(repo.cwd(), &tree, "race-b", Some("main"), "race: b").unwrap_err();
        assert!(format!("{err}").contains("does not merge cleanly"));
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert!(repo.git(&["status", "--porcelain"]).trim().is_empty());
        assert!(!git_succeeds(
            repo.cwd(),
            &["rev-parse", "-q", "--verify", "MERGE_HEAD"]
        ));
    }

    #[test]
    fn only_commit_ids_reach_argv() {
        assert!(checked_sha("abc1234").is_ok());
        assert!(checked_sha("--output=x").is_err());
        assert!(checked_sha("abc").is_err());
    }
}
