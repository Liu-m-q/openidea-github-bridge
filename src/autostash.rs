use crate::git_ops::{
    current_branch, log_line, rev_parse_full, run_git_checked, working_tree_has_tracked_changes,
};
use crate::i18n::Lang;
use openidea_plugin::{Error, Project, host};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct AutoStash {
    branch: String,
    sha: String,
}

impl AutoStash {
    pub fn save(project: &Project, branch: &str, head: &str) -> Result<Option<Self>, Error> {
        if !working_tree_has_tracked_changes(project)? {
            return Ok(None);
        }
        let before = rev_parse_full(project, "refs/stash").unwrap_or_default();
        let marker = format!("github-bridge-autostash {head} {branch} {before}");
        let marker = marker.trim_end();
        run_git_checked(project, &["stash", "push", "--quiet", "-m", marker])?;
        let top = run_git_checked(project, &["stash", "list", "-1", "--format=%H%x09%gs"])?;
        let Some((sha, _)) = top.trim_end().split_once('\t')
            .filter(|(sha, msg)| !sha.is_empty() && *sha != before && msg.ends_with(marker))
        else {
            return Err(Error::Failed(Lang::current().text(
                "Cannot identify this pull's stash. Pull stopped. Check git stash list before retrying.",
                "无法确认本次暂存记录，已停止收回。请先检查 git stash list。",
            ).into()));
        };
        log_line(&format!("Saved local edits on {branch} in stash {sha}"));
        Ok(Some(Self { branch: branch.to_owned(), sha: sha.to_owned() }))
    }

    /// Apply the exact object, not the current stack top. Only drop its verified reflog entry.
    pub fn restore(&self, project: &Project) -> Result<(), Error> {
        let lang = Lang::current();
        if current_branch(project).as_ref() != Some(&self.branch) {
            return Err(Error::Failed(format!("{}: {} ({})", lang.text(
                "Branch changed. Restore this stash manually on the original branch",
                "当前分支已变化，请切回原分支后手动恢复暂存",
            ), self.branch, self.sha)));
        }
        let entries = run_git_checked(project, &["stash", "list", "--format=%H"])?;
        let Some(index) = entries.lines().position(|id| id.trim() == self.sha) else {
            return Err(Error::Failed(format!("{}: {}", lang.text(
                "Original stash not found. No other stash was applied",
                "未找到原暂存记录，未还原其他暂存，请核对本地修改",
            ), self.sha)));
        };
        run_git_checked(project, &["stash", "apply", "--quiet", "--index", &self.sha])
            .map_err(|err| Error::Failed(format!("{} {}: {err}", lang.text(
                "Could not fully restore local changes. Backup retained in stash",
                "本地修改未能完整还原，请检查 Git 面板。原暂存已保留",
            ), self.sha)))?;

        let entry = format!("stash@{{{index}}}");
        if rev_parse_full(project, &entry).as_ref() == Some(&self.sha) {
            if let Err(err) = run_git_checked(project, &["stash", "drop", "--quiet", &entry]) {
                log_line(&format!("Edits restored; stash {} not dropped: {err}", self.sha));
            }
        } else {
            log_line(&format!("Stash order changed; retained backup {}", self.sha));
        }
        Ok(())
    }
}

/// Only resume the backup associated with the interrupted operation in this worktree.
#[derive(Serialize, Deserialize)]
pub struct PendingRestore {
    stash: AutoStash,
    stopped_at: String,
    operation: String,
    head: String,
}

impl PendingRestore {
    pub fn stopped_commit(project: &Project, operation: &str) -> Option<String> {
        match operation {
            "rebase" => rev_parse_full(project, "REBASE_HEAD"),
            "cherry-pick" => rev_parse_full(project, "CHERRY_PICK_HEAD"),
            _ => None,
        }
    }

    pub fn remember(project: &Project, stash: AutoStash, operation: &str, stopped_at: String) -> Result<(), Error> {
        let key = format!("pending_restore_v1:{}", project.root()?);
        let head = run_git_checked(project, &["rev-parse", "--verify", "HEAD"])?;
        let pending = Self { stash, stopped_at, operation: operation.to_owned(), head: head.trim().to_owned() };
        let json = serde_json::to_string(&pending).map_err(|e| Error::Failed(e.to_string()))?;
        host::storage::set(&key, &json).map_err(|err| Error::Failed(format!(
            "{} {}: {err}", Lang::current().text(
                "Conflict: could not save recovery state. Restore the stash manually after resolving",
                "发生冲突，无法记录恢复状态。解决冲突后请手动恢复暂存",
            ), pending.stash.sha
        )))
    }

    pub fn clear(project: &Project) -> Result<(), Error> {
        host::storage::delete(&format!("pending_restore_v1:{}", project.root()?))
    }

    pub fn take(project: &Project, operation: &str) -> Result<Option<AutoStash>, Error> {
        let key = format!("pending_restore_v1:{}", project.root()?);
        let Some(raw) = host::storage::get(&key)? else {
            return Ok(None);
        };
        let pending: Self = serde_json::from_str(&raw).map_err(|e| Error::Failed(e.to_string()))?;
        if pending.operation != operation
            || Self::stopped_commit(project, operation).as_ref() != Some(&pending.stopped_at)
            || rev_parse_full(project, "HEAD").as_ref() != Some(&pending.head)
        {
            log_line(&format!("Different Git operation; leaving stash {} untouched", pending.stash.sha));
            return Ok(None);
        }
        host::storage::delete(&key)?;
        Ok(Some(pending.stash))
    }
}
