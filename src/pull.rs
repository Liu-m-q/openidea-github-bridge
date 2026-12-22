use crate::autostash::{AutoStash, PendingRestore};
use crate::git_ops::{
    BRIDGE_REF_PREFIX, count_commits_in_range, current_branch, is_ancestor, log_line, merge_base,
    rev_parse_full, run_git_checked,
};
use crate::i18n::Lang;
use openidea_plugin::{Error, Project};

#[derive(Debug, PartialEq, Eq)]
pub struct PullDestination {
    root: String,
    pub branch: String,
    head: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PullStrategy {
    FastForward,
    Rebase,
    CherryPick,
}

#[derive(Debug)]
pub enum PullOutcome {
    AlreadyUpToDate,
    Integrated { strategy: PullStrategy, count: u32, restore: Restore },
    Conflict { op: String, detail: String, stashed: bool },
}

#[derive(Debug)]
pub enum Restore {
    NotNeeded,
    Restored,
    Incomplete(String),
}

impl Restore {
    fn finish(project: &Project, stash: Option<AutoStash>) -> Self {
        match stash {
            None => Self::NotNeeded,
            Some(saved) => match saved.restore(project) {
                Ok(()) => Self::Restored,
                Err(err) => Self::Incomplete(err.to_string()),
            },
        }
    }
}

impl PullDestination {
    pub fn capture(project: &Project, lang: Lang) -> Result<Self, Error> {
        let branch = current_branch(project).ok_or_else(|| Error::Failed(lang.text(
            "HEAD is detached. Switch to a local branch first.",
            "当前处于游离 HEAD 状态，请先切换到具体分支。",
        ).into()))?;
        let head = rev_parse_full(project, "HEAD").ok_or_else(|| Error::Failed(lang.text(
            "The local branch needs an initial commit before pulling.",
            "本地分支还没有提交，无法收回云端改动。",
        ).into()))?;
        Ok(Self { root: project.root()?, branch, head })
    }

    fn require_unchanged(&self, project: &Project, lang: Lang) -> Result<(), Error> {
        if Self::capture(project, lang)? != *self || crate::detect_conflict_op(project).is_some() {
            return Err(Error::Failed(lang.text(
                "The project, branch, commit or Git operation changed while fetching. Pull stopped. Check the destination and retry.",
                "拉取期间工程、分支、提交或 Git 操作已变化，已停止收回。请核对当前分支后重试。",
            ).into()));
        }
        Ok(())
    }

    /// With no trustworthy upstream, preserve local commits instead of replaying them.
    fn may_rebase(&self, project: &Project, base: &str) -> bool {
        let Some(upstream) = rev_parse_full(project, "@{upstream}") else {
            return false;
        };
        if !is_ancestor(project, &upstream, base) {
            return false;
        }
        let origin = format!("refs/remotes/origin/{}", self.branch);
        match rev_parse_full(project, &origin) {
            Some(sha) if sha != upstream => is_ancestor(project, &sha, base),
            _ => true,
        }
    }

    pub fn integrate(&self, project: &Project, target: &str, lang: Lang) -> Result<PullOutcome, Error> {
        self.require_unchanged(project, lang)?;
        let remote = rev_parse_full(project, &format!("{BRIDGE_REF_PREFIX}{target}")).ok_or_else(|| {
            Error::Failed(format!("{} `{target}`", lang.text("Cloud branch not found:", "找不到云端分支：")))
        })?;
        let base = merge_base(project, &self.head, &remote).ok_or_else(|| Error::Failed(lang.text(
            "Cannot establish a common ancestor. Check the mapping or check out a separate branch.",
            "无法确认共同祖先，已停止收回。请核对仓库映射，或使用「切为新分支」查看云端代码。",
        ).into()))?;
        if base == remote {
            return Ok(PullOutcome::AlreadyUpToDate);
        }
        let commits;
        let (strategy, args, count) = if base == self.head {
            (PullStrategy::FastForward, vec!["merge", "--ff-only", remote.as_str()],
             count_commits_in_range(project, &base, &remote))
        } else if self.may_rebase(project, &base) {
            (PullStrategy::Rebase, vec!["rebase", remote.as_str()],
             count_commits_in_range(project, &base, &remote))
        } else {
            let range = format!("{}...{remote}", self.head);
            commits = run_git_checked(project, &[
                "rev-list", "--right-only", "--cherry-pick", "--no-merges", "--reverse", &range,
            ])?;
            let mut args = vec!["cherry-pick"];
            args.extend(commits.split_whitespace());
            let count = (args.len() - 1) as u32;
            if count == 0 {
                return Ok(PullOutcome::AlreadyUpToDate);
            }
            (PullStrategy::CherryPick, args, count)
        };

        log_line(&format!("Pull `{target}` into `{}`: {strategy:?}", self.branch));
        self.require_unchanged(project, lang)?;
        PendingRestore::clear(project)?;
        let stash = AutoStash::save(project, &self.branch, &self.head)?;
        let result = self.require_unchanged(project, lang)
            .and_then(|()| run_git_checked(project, &args));
        if let Err(err) = result {
            let op = args[0];
            if let Some(stopped_at) = PendingRestore::stopped_commit(project, op) {
                let stashed = stash.is_some();
                if let Some(saved) = stash {
                    PendingRestore::remember(project, saved, op, stopped_at)?;
                }
                return Ok(PullOutcome::Conflict { op: op.into(), detail: err.to_string(), stashed });
            }
            if let Restore::Incomplete(detail) = Restore::finish(project, stash) {
                return Err(Error::Failed(format!("{err}\n{detail}")));
            }
            return Err(err);
        }
        Ok(PullOutcome::Integrated { strategy, count, restore: Restore::finish(project, stash) })
    }
}

fn run_conflict_step(project: &Project, op: &str, abort: bool) -> Result<(), Error> {
    if abort {
        run_git_checked(project, &[op, "--abort"])?;
        return Ok(());
    }
    match run_git_checked(project, &["-c", "core.editor=true", op, "--continue"]) {
        Ok(_) => Ok(()),
        Err(err) if is_editor_blocked(&err.to_string()) => {
            // GIT_EDITOR env overrides core.editor; commit resolved changes with --no-edit first,
            // then continue only if the sequence still has pending steps.
            run_git_checked(project, &["commit", "--no-edit"])?;
            if PendingRestore::stopped_commit(project, op).is_some()
                || crate::detect_conflict_op(project).is_some()
            {
                run_git_checked(project, &["-c", "core.editor=true", op, "--continue"])?;
            }
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn is_editor_blocked(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("problem with the editor") || lower.contains("supply the message")
}

pub fn finish_conflict(project: &Project, operation: &str, abort: bool) -> Result<Restore, Error> {
    let name = operation.to_ascii_lowercase();
    let op = if name.contains("cherry") {
        "cherry-pick"
    } else if name.contains("rebas") {
        "rebase"
    } else {
        return Err(Error::Failed(Lang::current().text(
            "Use the Git panel to finish this operation.",
            "请在 Git 面板中处理当前操作。",
        ).into()));
    };
    let stash = PendingRestore::take(project, op)?;
    if let Err(err) = run_conflict_step(project, op, abort) {
        if let Some(saved) = stash {
            if let Some(stopped_at) = PendingRestore::stopped_commit(project, op) {
                PendingRestore::remember(project, saved, op, stopped_at)?;
            } else {
                return Err(Error::Failed(format!("{err}\n{}", Lang::current().text(
                    "Check git stash list for your local changes.",
                    "本地修改仍在暂存中，请检查 git stash list。",
                ))));
            }
        }
        return Err(err);
    }
    Ok(Restore::finish(project, stash))
}
