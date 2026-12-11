//! Branch listing and switching for the composer's branch picker (MonoCode
//! `BranchPicker.tsx`: checkout, create-and-checkout, and the "Uncommitted
//! changes" stash path when a switch is blocked).

use std::borrow::Cow;
use std::path::Path;

use anyhow::{Result, bail};

use super::worktrees::{Worktree, list_worktrees_fast, remove_clean_worktree};
use super::{run_git, run_git_string};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    /// Local name, or `remote/name` for a remote-tracking branch.
    pub name: String,
    pub remote: bool,
    pub current: bool,
}

impl Branch {
    /// Unambiguous git ref (`refs/heads/<name>` or `refs/remotes/<name>`), so
    /// a tag sharing the branch's short name cannot hijack resolution.
    pub fn full_ref(&self) -> String {
        if self.remote {
            format!("refs/remotes/{}", self.name)
        } else {
            format!("refs/heads/{}", self.name)
        }
    }
}

/// Short label for a full branch ref (`refs/heads/main` → `main`), leaving
/// bare refs such as `HEAD` unchanged.
pub fn display_ref(ref_name: &str) -> &str {
    ref_name
        .strip_prefix("refs/heads/")
        .or_else(|| ref_name.strip_prefix("refs/remotes/"))
        .unwrap_or(ref_name)
}

/// Why a switch did not happen.
#[derive(Debug)]
pub enum SwitchError {
    /// Local changes would be overwritten; stashing first would let it through.
    BlockedByChanges,
    /// Another live worktree already has this branch checked out.
    CheckedOutInWorktree(Worktree),
    Failed(anyhow::Error),
}

fn ref_names(cwd: &str, args: &[&str]) -> Vec<String> {
    run_git_string(cwd, args)
        .map(|out| {
            out.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Local branches, then remote ones that have no local branch of the same
/// name (MonoCode lists both). Reads full `%(refname)` values via
/// `for-each-ref` so a tag sharing a branch's name never turns a local branch
/// into `heads/<name>`.
pub fn list_branches(cwd: &str) -> Vec<Branch> {
    let current = run_git_string(cwd, &["symbolic-ref", "--quiet", "HEAD"])
        .ok()
        .and_then(|s| s.trim().strip_prefix("refs/heads/").map(str::to_string))
        .unwrap_or_default();
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for refname in ref_names(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    ) {
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            local.push(name.to_string());
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            remote.push(name.to_string());
        }
    }
    list_branches_from_refs(
        (!current.is_empty()).then_some(current.as_str()),
        &local,
        &remote,
    )
}

/// Builds the branch picker list from refs already enumerated by `for-each-ref`.
pub fn list_branches_from_refs(
    current: Option<&str>,
    local: &[String],
    remote: &[String],
) -> Vec<Branch> {
    let current = current.unwrap_or("");
    let mut branches: Vec<Branch> = local
        .iter()
        .map(|name| Branch {
            current: name == current,
            name: name.clone(),
            remote: false,
        })
        .collect();
    let untracked_remote = |name: &String| {
        !name.ends_with("/HEAD")
            && local_name(name).is_some_and(|short| !local.iter().any(|l| l == short))
    };
    branches.extend(
        remote
            .iter()
            .filter(|name| untracked_remote(name))
            .map(|name| Branch {
                name: name.clone(),
                remote: true,
                current: false,
            }),
    );
    branches
}

/// `origin/feature` → `feature`.
fn local_name(remote: &str) -> Option<&str> {
    remote.split_once('/').map(|(_, name)| name)
}

/// Rejects names git would read as options or refuse as branch names.
fn validate_branch_name(cwd: &str, name: &str) -> Result<()> {
    let refused = name.is_empty()
        || name.starts_with('-')
        || run_git(cwd, &["check-ref-format", "--branch", name]).is_err();
    if refused {
        bail!("not a valid branch name: {name}");
    }
    Ok(())
}

fn classify(err: anyhow::Error) -> SwitchError {
    let text = format!("{err:#}");
    let blocked =
        text.contains("would be overwritten") || text.contains("commit your changes or stash them");
    if blocked {
        SwitchError::BlockedByChanges
    } else {
        SwitchError::Failed(err)
    }
}

/// Parses the blocking worktree path from git's error when another worktree
/// holds the target branch (`already checked out at '...'` on Git < 2.43,
/// `already used by worktree at '...'` on Git >= 2.43).
fn checked_out_worktree_path(text: &str) -> Option<&str> {
    for marker in ["already checked out at '", "already used by worktree at '"] {
        if let Some((_, rest)) = text.split_once(marker)
            && let Some((path, _)) = rest.split_once('\'')
            && !path.is_empty()
        {
            return Some(path);
        }
    }
    None
}

fn host_worktree_path(path: &str) -> Cow<'_, str> {
    bencode_core::remote::path::parse(path)
        .map_or(Cow::Borrowed(path), |parsed| Cow::Owned(parsed.host_path))
}

fn same_worktree_path(tree_path: &str, err_path: &str) -> bool {
    let host_path = host_worktree_path(tree_path);
    let a = Path::new(host_path.as_ref());
    let b = Path::new(err_path);
    if a == b {
        return true;
    }
    let a = a.canonicalize().unwrap_or_else(|_| a.to_path_buf());
    let b = b.canonicalize().unwrap_or_else(|_| b.to_path_buf());
    a == b
}

fn blocking_worktree(cwd: &str, branch: &str, err_path: &str) -> Option<Worktree> {
    let trees = list_worktrees_fast(cwd).ok()?;
    trees
        .iter()
        .find(|tree| same_worktree_path(&tree.path, err_path))
        .or_else(|| {
            trees
                .iter()
                .find(|tree| tree.branch.as_deref() == Some(branch))
        })
        .cloned()
}

/// Drops a worktree whose folder is gone from git's list; the others stay
/// as they are (`git worktree prune` would drop every missing one).
fn prune_missing_worktree(cwd: &str, tree: &Worktree) -> bool {
    let host_path = host_worktree_path(&tree.path);
    remove_clean_worktree(cwd, &host_path).is_ok()
}

fn run_switch(cwd: &str, branch: &Branch) -> Result<String> {
    if branch.remote {
        run_git(cwd, &["switch", "--track", &branch.name])?;
        let local = local_name(&branch.name).unwrap_or(&branch.name);
        return Ok(local.to_string());
    }
    run_git(cwd, &["switch", &branch.name])?;
    Ok(branch.name.clone())
}

/// Switches to `branch`; a remote branch gets a local tracking branch.
/// Returns the local branch name now checked out.
///
/// If a vanished worktree holds `branch`, it is pruned automatically and the
/// switch is retried once. If a live worktree holds it, returns
/// `SwitchError::CheckedOutInWorktree` so the UI can jump there instead.
pub fn switch_branch(cwd: &str, branch: &Branch) -> Result<String, SwitchError> {
    validate_branch_name(cwd, &branch.name).map_err(SwitchError::Failed)?;
    let err = match run_switch(cwd, branch) {
        Ok(name) => return Ok(name),
        Err(err) => err,
    };
    let text = format!("{err:#}");
    let Some(err_path) = checked_out_worktree_path(&text) else {
        return Err(classify(err));
    };
    let target = if branch.remote {
        local_name(&branch.name).unwrap_or(&branch.name)
    } else {
        branch.name.as_str()
    };
    let Some(tree) = blocking_worktree(cwd, target, err_path) else {
        return Err(SwitchError::Failed(err));
    };
    if tree.missing && !tree.is_main && !tree.locked && prune_missing_worktree(cwd, &tree) {
        return run_switch(cwd, branch).map_err(classify);
    }
    if !tree.missing {
        return Err(SwitchError::CheckedOutInWorktree(tree));
    }
    Err(SwitchError::Failed(err))
}

/// Creates `name` from the current commit and switches to it.
pub fn create_branch(cwd: &str, name: &str) -> Result<String, SwitchError> {
    validate_branch_name(cwd, name).map_err(SwitchError::Failed)?;
    run_git(cwd, &["switch", "-c", name]).map_err(classify)?;
    Ok(name.to_string())
}

/// Stashes every local change, untracked files included.
pub fn stash_changes(cwd: &str, message: &str) -> Result<()> {
    run_git(
        cwd,
        &["stash", "push", "--include-untracked", "-m", message],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_checked_out_worktree_path_across_git_versions() {
        assert_eq!(
            checked_out_worktree_path(
                "fatal: 'mc/task-1' is already checked out at '/Users/me/repo-worktrees/mc-task-1'"
            ),
            Some("/Users/me/repo-worktrees/mc-task-1")
        );
        assert_eq!(
            checked_out_worktree_path(
                "fatal: 'main' is already used by worktree at '/Users/me/repo'"
            ),
            Some("/Users/me/repo")
        );
        assert_eq!(
            checked_out_worktree_path("error: Your local changes would be overwritten"),
            None
        );
    }
}
