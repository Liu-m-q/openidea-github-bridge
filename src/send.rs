use crate::config::{GlobalConfig, SendBinding, SendHistory};
use crate::git_ops::{
    BRIDGE_REF_PREFIX, count_ahead_behind, current_branch, delete_local_bridge_ref,
    humanize_git_error, is_ancestor, repo_toplevel, rev_parse_full,
};
use crate::github_api::{RepoProbe, create_private_repo, is_organization, probe_repo};
use crate::i18n::Lang;
use crate::mapping::RepoMapping;
use openidea_plugin::{Error, Project, host};

pub struct Send {
    pub root: String,
    pub branch: String,
    pub sha: String,
    pub target: RepoMapping,
    pub created: bool,
    pub history: SendHistory,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PushMode {
    NewBranch,
    FastForward,
    Realign(String),
    Overwrite(String),
}

impl PushMode {
    pub fn args(&self, url: &str, branch: &str, sha: &str) -> Vec<String> {
        let mut args = vec!["push".into(), "--progress".into(), "--no-follow-tags".into()];
        let reference = format!("refs/heads/{branch}");
        match self {
            Self::NewBranch => args.push(format!("--force-with-lease={reference}:")),
            Self::Realign(expected) | Self::Overwrite(expected) => {
                args.push(format!("--force-with-lease={reference}:{expected}"));
            }
            Self::FastForward => {}
        }
        args.extend([url.to_owned(), format!("{sha}:{reference}")]);
        args
    }
}

fn private_target(probe: RepoProbe, auto_create: bool, name: &str, lang: Lang) -> Result<Option<u64>, Error> {
    match probe {
        RepoProbe::Private(id) => Ok(Some(id)),
        RepoProbe::NotFound if auto_create => Ok(None),
        RepoProbe::NotFound => Err(Error::Failed(format!("{name}: {}", lang.text(
            "Repository not found or inaccessible. Check token access or create the private repository first.",
            "仓库不存在或无权访问，请检查 Token 权限或先创建私有仓库。",
        )))),
        RepoProbe::NotPrivate => Err(Error::Failed(format!("{name}: {}", lang.text(
            "Sending is limited to private repositories. Choose a private target.",
            "仅允许发送到私有仓库，请更换目标或将其设为 Private。",
        )))),
    }
}

impl Send {
    pub fn prepare(
        project: &Project,
        cfg: &GlobalConfig,
        target: RepoMapping,
        origin: Option<&str>,
        branch: String,
        lang: Lang,
    ) -> Result<Self, Error> {
        let root = project.root()?;
        let sha = rev_parse_full(project, "HEAD").ok_or_else(|| Error::Failed(
            lang.text("Commit your changes before sending.", "请先创建本地提交再发送。").into(),
        ))?;
        let name = target.full_name();
        let id = private_target(
            probe_repo(&target.owner, &target.repo_name, lang)?,
            cfg.auto_create_private,
            &name,
            lang,
        )?;
        let previous = SendHistory::load(&root)?.filter(|history| {
            id.is_some_and(|id| history.binding == SendBinding::new(origin, &name, id))
        });
        let history = if let Some(history) = previous {
            history
        } else {
            let org = !target.owner.eq_ignore_ascii_case(&cfg.github_login);
            if id.is_none() && org && !is_organization(&target.owner) {
                return Err(Error::Failed(lang.text(
                    "Cannot confirm the target organization. Check the owner or create the repository manually.",
                    "无法确认目标组织，请检查仓库所有者或手动建库。",
                ).into()));
            }
            let source = repo_toplevel(project)?;
            let action = if id.is_some() {
                lang.text(
                    "This private repository already exists. Make sure it is not for another project with the same name.",
                    "目标私有库已存在，请确认它不属于其他同名项目。",
                )
            } else {
                lang.text("A new private repository will be created.", "确认后将新建私有仓库。")
            };
            let details = match lang {
                Lang::Zh => format!(
                    "本地仓库：{source}\n分支：{branch}\nGitHub：{name}\n\n{action}\n\n将上传该分支的提交和全部可达历史，包括历史中已删除的文件。不含未提交的修改。请确认你有权上传这些内容。"
                ),
                Lang::En => format!(
                    "Local repository: {source}\nBranch: {branch}\nGitHub: {name}\n\n{action}\n\nThis sends all history reachable from this branch, including previously deleted files. Uncommitted edits stay local. Confirm you have permission to upload this content."
                ),
            };
            if !host::confirm(lang.text("Confirm GitHub destination", "确认发送到 GitHub"), &details)? {
                return Err(Error::Cancelled);
            }
            let repo_id = match id {
                Some(id) => id,
                None => create_private_repo(&target.owner, org, &target.repo_name, lang)?,
            };
            SendHistory {
                binding: SendBinding::new(origin, &name, repo_id),
                branches: Default::default(),
            }
        };
        Ok(Self { root, branch, sha, target, created: id.is_none(), history })
    }

    pub fn after_fetch(&self, project: &Project, success: bool, detail: &str, lang: Lang) -> Result<PushMode, Error> {
        if project.root()? != self.root {
            return Err(Error::Failed(lang.text(
                "Project changed during the fetch. Send again.",
                "检查云端时工程已切换，请重新发送。",
            ).into()));
        }
        let branch = &self.branch;
        if !success {
            if detail.to_ascii_lowercase().contains("couldn't find remote ref") || detail.contains("无法找到远程引用") {
                delete_local_bridge_ref(project, branch);
                return Ok(PushMode::NewBranch);
            }
            return Err(Error::Failed(humanize_git_error(detail)));
        }
        let reference = format!("{BRIDGE_REF_PREFIX}{branch}");
        let remote = rev_parse_full(project, &reference).ok_or_else(|| Error::Failed(
            lang.text("Cannot verify cloud commit. Refresh and retry.", "无法确认云端提交，请刷新后重试。").into(),
        ))?;
        if is_ancestor(project, &remote, &self.sha) {
            return Ok(PushMode::FastForward);
        }
        if self.history.branches.get(branch) == Some(&remote) {
            return Ok(PushMode::Realign(remote));
        }
        let (_, behind) = count_ahead_behind(project, &self.sha, &remote);
        let name = self.target.full_name();
        let message = match lang {
            Lang::Zh => format!(
                "{name} 的分支 {branch} 有 {behind} 个尚未收回的提交。\n\n确认用本地提交覆盖这些云端改动？取消后可先收回。原 origin 不会改变。"
            ),
            Lang::En => format!(
                "{name} branch {branch} has {behind} unpulled commit(s).\n\nOverwrite these changes with the local commit? Cancel to pull first. Your origin stays unchanged."
            ),
        };
        if !host::confirm(lang.text("Overwrite cloud changes?", "覆盖云端改动？"), &message)? {
            return Err(Error::Cancelled);
        }
        Ok(PushMode::Overwrite(remote))
    }

    pub fn verify_before_push(&self, project: &Project, lang: Lang) -> Result<(), Error> {
        let (target, origin) = crate::resolve_project_mapping(project)?;
        if target.as_ref() != Some(&self.target)
            || SendBinding::new(origin.as_deref(), &self.target.full_name(), self.history.binding.repo_id)
                != self.history.binding
        {
            return Err(Error::Failed(lang.text(
                "Source or destination changed. Check the mapping and send again.",
                "源仓库或目标映射已变化，请核对后重新发送。",
            ).into()));
        }
        if project.root()? != self.root
            || current_branch(project).as_ref() != Some(&self.branch)
            || rev_parse_full(project, "HEAD").as_ref() != Some(&self.sha)
        {
            return Err(Error::Failed(lang.text(
                "Local branch or commit changed. Send again.",
                "本地分支或提交已变化，请重新发送。",
            ).into()));
        }
        if !self.created {
            let target = &self.target;
            let probe = probe_repo(&target.owner, &target.repo_name, lang)?;
            if private_target(probe, false, &target.full_name(), lang)? != Some(self.history.binding.repo_id) {
                return Err(Error::Failed(lang.text(
                    "Target repository changed. Send again to confirm the new target.",
                    "目标仓库已变更，请重新发送并确认目标。",
                ).into()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_create_only_controls_missing_repositories() {
        for auto_create in [true, false] {
            assert!(private_target(RepoProbe::NotPrivate, auto_create, "me/app", Lang::Zh).is_err());
            assert_eq!(private_target(RepoProbe::Private(3), auto_create, "me/app", Lang::En).unwrap(), Some(3));
        }
        assert!(private_target(RepoProbe::NotFound, false, "me/app", Lang::En).is_err());
        assert_eq!(private_target(RepoProbe::NotFound, true, "me/app", Lang::Zh).unwrap(), None);
    }

    #[test]
    fn overwrites_require_the_exact_observed_commit() {
        for mode in [PushMode::Overwrite("abc".into()), PushMode::Realign("abc".into())] {
            let args = mode.args("url", "feat/a", "def");
            assert!(args.contains(&"--force-with-lease=refs/heads/feat/a:abc".into()));
            assert!(!args.contains(&"--force".into()));
            assert_eq!(args.last().unwrap(), "def:refs/heads/feat/a");
        }
        assert!(PushMode::NewBranch.args("url", "main", "def").contains(&"--force-with-lease=refs/heads/main:".into()));
        assert!(!PushMode::FastForward.args("url", "main", "def").iter().any(|s| s.starts_with("--force")));
    }
}
