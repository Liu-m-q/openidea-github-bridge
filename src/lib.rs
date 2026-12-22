mod autostash;
mod config;
mod credentials;
mod git_ops;
mod github_api;
mod i18n;
mod mapping;
mod pull;
#[cfg(test)]
mod pull_tests;
mod send;

use config::{
    GlobalConfig, ProjectOverride, clear_global_config, clear_project_override, load_global_config,
    SendHistory, load_project_override,
    save_global_config, save_project_override,
};
use credentials::redact_sensitive;
use git_ops::{
    BRIDGE_REF_PREFIX, BridgeBranch, OUTPUT_CHANNEL, WorkingTreeSummary,
    checkout_new_local_branch, clear_all_bridge_refs, current_branch,
    delete_github_branch, diff_stat_summary, extract_latest_progress_line,
    humanize_git_error, is_repo_not_found_error, list_bridge_branches, log_line, origin_url,
    repo_toplevel, rev_parse_full, spawn_git_child,
    update_local_bridge_ref, working_tree_summary,
};
use github_api::{RepoProbe, fetch_authenticated_login, is_organization, probe_repo};
use pull::{PullDestination, PullOutcome, PullStrategy, Restore, finish_conflict};
use send::{PushMode, Send};
use i18n::Lang;
use mapping::{RepoMapping, is_same_github_repo, resolve_mapping};
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    Context, Error, Event, EventKind, Invocation, NotificationLevel, Plugin, Project, RevisionComparison, host,
    register_plugin,
};
use serde::{Deserialize, Serialize};

const VIEW_ID: &str = "github-bridge";
const TOKEN_SECRET_NAME: &str = "github_token";
const POLL_TIMER_ID: &str = "git-poll";
const POLL_INTERVAL_MS: u32 = 250;

enum JobKind {
    RefreshAll,
    SyncPreFetch(Box<Send>),
    SyncPush(Box<Send>, PushMode),
    PullFetch {
        target_branch: String,
        repo_full: String,
        destination: PullDestination,
    },
    CheckoutFetch {
        target_branch: String,
        repo_full: String,
    },
}

struct ActiveJob {
    kind: JobKind,
    child: host::Child,
    stdout: String,
    stderr: String,
    status_text: String,
    last_logged_line: String,
}

#[derive(Default)]
struct GithubBridgePlugin {
    last_message: Option<String>,
    repo_not_initialized: bool,
    last_checked_remote: bool,
    active_job: Option<ActiveJob>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatePayload {
    #[serde(rename = "type")]
    kind: &'static str,
    lang: &'static str,
    configured: bool,
    has_token: bool,
    global_config: GlobalConfig,
    is_git_repo: bool,
    project_root: String,
    current_branch: Option<String>,
    dirty: bool,
    tracked_dirty_count: u32,
    untracked_count: u32,
    dirty_files: Vec<String>,
    conflict_op: Option<String>,
    mapping: Option<RepoMapping>,
    origin_same_as_target: bool,
    repo_not_initialized: bool,
    branches: Vec<BridgeBranch>,
    cloud_change_count: usize,
    busy: bool,
    busy_label: String,
    last_message: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum UiMessage {
    Ready,
    Refresh {
        fetch: bool,
    },
    CancelJob,
    SaveSettings {
        token: Option<String>,
        owner: String,
        repo_prefix: String,
        protocol: String,
        auto_create_private: bool,
        auto_check_on_open: bool,
    },
    ClearCredentials,
    TestConnection,
    SaveOverride {
        owner: String,
        repo: String,
    },
    ResetOverride,
    SyncToCloud,
    PullBranch {
        branch: String,
    },
    CheckoutBranch {
        branch: String,
    },
    DiffBranch {
        branch: String,
    },
    DeleteBranch {
        branch: String,
    },
    ContinueConflict,
    AbortConflict,
    OpenWeb,
    OpenBranchWeb {
        branch: String,
    },
    OpenTokenPage,
    RevealLog,
    CopyText {
        text: String,
        label: String,
    },
}

impl Plugin for GithubBridgePlugin {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        let _ = host::subscribe(EventKind::VcsChanged);
        Ok(())
    }

    fn run_command(&mut self, id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        let lang = Lang::current();
        match id {
            "open-panel" => {
                host::reveal_view(VIEW_ID)?;
                Ok(None)
            }
            "sync-to-cloud" => {
                let project = require_project(ctx, lang)?;
                let result = self.start_sync_to_cloud(&project, lang);
                self.push_state(ctx, None);
                if !matches!(result, Err(Error::Cancelled)) {
                    result?;
                }
                Ok(None)
            }
            "refresh" => {
                if let Ok(project) = require_project(ctx, lang) {
                    if let Err(err) = self.start_refresh_all(&project, lang) {
                        self.push_state(ctx, Some(err.to_string()));
                        return Ok(None);
                    }
                }
                self.push_state(ctx, None);
                Ok(None)
            }
            _ => Err(Error::NotFound(format!("unknown command: {id}"))),
        }
    }

    fn handle_events(&mut self, events: &[Event], ctx: &Invocation) {
        let mut saw_timer = false;
        let mut saw_vcs = false;
        for ev in events {
            match ev {
                Event::Timer(id) if id == POLL_TIMER_ID => saw_timer = true,
                Event::VcsChanged(_) => saw_vcs = true,
                _ => {}
            }
        }
        if saw_timer {
            self.poll_active_job(ctx);
        } else if saw_vcs && self.active_job.is_none() {
            self.push_state(ctx, None);
        }
    }
}

impl Views for GithubBridgePlugin {
    fn render(&mut self, _view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        Ok(View::message("GitHub Bridge"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if view != VIEW_ID {
            return Ok(());
        }
        let ViewEvent::Message(raw) = event else {
            return Ok(());
        };
        let lang = Lang::current();
        let msg: UiMessage = serde_json::from_str(&raw)
            .map_err(|e| Error::Invalid(format!("invalid message from view: {e}")))?;

        match msg {
            UiMessage::Ready => {
                let global = load_global_config().unwrap_or_default();
                let should_fetch = self.active_job.is_none()
                    && global.is_configured()
                    && host::secret_is_set(TOKEN_SECRET_NAME)
                    && global.auto_check_on_open
                    && !self.last_checked_remote;
                if should_fetch && let Ok(project) = require_project(ctx, lang) {
                    let _ = self.start_refresh_all(&project, lang);
                }
                self.push_state(ctx, None);
            }
            UiMessage::Refresh { fetch } => {
                if fetch {
                    match require_project(ctx, lang).and_then(|p| self.start_refresh_all(&p, lang)) {
                        Ok(()) => self.push_state(ctx, None),
                        Err(err) => self.push_state(ctx, Some(err.to_string())),
                    }
                } else {
                    self.push_state(ctx, None);
                }
            }
            UiMessage::CancelJob => {
                self.cancel_active_job(lang);
                self.push_state(ctx, None);
            }
            UiMessage::SaveSettings {
                token,
                owner,
                repo_prefix,
                protocol,
                auto_create_private,
                auto_check_on_open,
            } => {
                let project = ctx.project().or_else(host::invoking_project);
                match self.do_save_settings(
                    token.as_deref(),
                    &owner,
                    &repo_prefix,
                    &protocol,
                    auto_create_private,
                    auto_check_on_open,
                    lang,
                ) {
                    Ok(info) => {
                        self.last_message = Some(info.clone());
                        let _ = push_json(
                            VIEW_ID,
                            &serde_json::json!({ "type": "settingsResult", "ok": true, "message": info }),
                        );
                        if let Some(ref p) = project {
                            let _ = self.start_refresh_all(p, lang);
                        }
                        self.push_state(ctx, None);
                    }
                    Err(err) => {
                        let _ = push_json(
                            VIEW_ID,
                            &serde_json::json!({ "type": "settingsResult", "ok": false, "error": err.to_string() }),
                        );
                    }
                }
            }
            UiMessage::ClearCredentials => {
                if !host::confirm(
                    lang.text("Clear GitHub Credentials?", "清除 GitHub 凭据？"),
                    lang.text(
                        "Clear this plugin's API token and global settings only? Your Git logins and SSH keys will not be removed.",
                        "仅清除本插件的 API Token 和全局设置。不会清除本机 Git 登录或 SSH 密钥。确认继续？",
                    ),
                )? {
                    return Ok(());
                }
                self.cancel_active_job(lang);
                host::secret_delete(TOKEN_SECRET_NAME)?;
                clear_global_config()?;
                self.last_message = Some(lang.text("GitHub credentials cleared", "已清除 GitHub 凭据").into());
                self.repo_not_initialized = false;
                self.last_checked_remote = false;
                let _ = host::set_view_badge(VIEW_ID, None);
                self.push_state(ctx, None);
            }
            UiMessage::TestConnection => {
                let task = host::begin_task(lang.text("Testing GitHub Connection", "测试 GitHub 连接"), true);
                task.report(
                    0,
                    None,
                    Some(lang.text("Verifying GitHub account…", "正在验证 GitHub 账号…")),
                );
                match self.do_test_connection(ctx, lang) {
                    Ok(msg_text) => {
                        self.last_message = Some(msg_text.clone());
                        host::notify(
                            NotificationLevel::Info,
                            lang.text("GitHub Connected", "GitHub 连接正常"),
                            &msg_text,
                        );
                        self.push_state(ctx, None);
                    }
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("GitHub Connection Failed", "GitHub 连接测试失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            UiMessage::SaveOverride { owner, repo } => {
                let project = match require_project(ctx, lang) {
                    Ok(p) => p,
                    Err(e) => {
                        self.push_state(ctx, Some(e.to_string()));
                        return Ok(());
                    }
                };
                let root = project.root()?;
                save_project_override(
                    &root,
                    &ProjectOverride {
                        owner: owner.trim().to_owned(),
                        repo: repo.trim().to_owned(),
                    },
                )?;
                self.last_message = Some(format!(
                    "{} {}/{}",
                    lang.text("Updated project bridge target to", "已更新当前项目映射到"),
                    owner.trim(),
                    repo.trim()
                ));
                let _ = self.start_refresh_all(&project, lang);
                self.push_state(ctx, None);
            }
            UiMessage::ResetOverride => {
                if let Ok(project) = require_project(ctx, lang) {
                    if let Ok(root) = project.root() {
                        let _ = clear_project_override(&root);
                        self.last_message = Some(
                            lang.text("Restored automatic repository mapping", "已恢复自动仓库映射")
                                .into(),
                        );
                    }
                    let _ = self.start_refresh_all(&project, lang);
                }
                self.push_state(ctx, None);
            }
            UiMessage::SyncToCloud => match require_project(ctx, lang).and_then(|p| self.start_sync_to_cloud(&p, lang)) {
                Ok(()) => self.push_state(ctx, None),
                Err(Error::Cancelled) => self.push_state(ctx, None),
                Err(err) => {
                    host::notify(
                        NotificationLevel::Error,
                        lang.text("Failed to Send to Cloud", "发给云端失败"),
                        &err.to_string(),
                    );
                    self.push_state(ctx, Some(err.to_string()));
                }
            },
            UiMessage::PullBranch { branch } => {
                match require_project(ctx, lang).and_then(|p| self.start_pull_branch(&p, &branch, lang)) {
                    Ok(()) => self.push_state(ctx, None),
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("Failed to Pull Cloud Changes", "收回云端改动失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            UiMessage::CheckoutBranch { branch } => {
                match require_project(ctx, lang).and_then(|p| self.start_checkout_branch(&p, &branch, lang)) {
                    Ok(()) => self.push_state(ctx, None),
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("Failed to Checkout Branch", "切出新分支失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            UiMessage::DiffBranch { branch } => {
                if let Err(err) = require_project(ctx, lang).and_then(|p| self.do_diff_branch(&p, &branch, lang)) {
                    self.push_state(ctx, Some(err.to_string()));
                }
            }
            UiMessage::DeleteBranch { branch } => {
                match require_project(ctx, lang).and_then(|p| self.do_delete_branch(&p, &branch, lang)) {
                    Ok(Some(summary)) => {
                        self.last_message = Some(summary);
                        self.push_state(ctx, None);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("Failed to Clean Up Cloud Branch", "清理云端分支失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            UiMessage::ContinueConflict | UiMessage::AbortConflict => {
                let abort = matches!(msg, UiMessage::AbortConflict);
                if abort && !host::confirm(
                    lang.text("Abort Pull and Roll Back?", "放弃当前拉取并回滚？"),
                    lang.text(
                        "Restores the repository to its state before pulling cloud changes. Any unresolved conflict edits will be discarded.",
                        "将恢复到拉取云端改动之前的状态，当前未完成的冲突解决会被撤销。",
                    ),
                )? {
                    return Ok(());
                }
                match require_project(ctx, lang).and_then(|p| {
                    let op = detect_conflict_op(&p).ok_or_else(|| {
                        Error::Failed(lang.text("No conflict resolution in progress", "当前没有进行中的冲突操作").into())
                    })?;
                    let restore = finish_conflict(&p, &op, abort)?;
                    let action = if abort {
                        lang.text("Aborted and rolled back", "已放弃并回滚")
                    } else {
                        lang.text("Completed", "已完成")
                    };
                    Ok(notify_pull_result("GitHub Bridge", format!("{action} {op}"), restore, lang))
                }) {
                    Ok(msg_text) => {
                        self.last_message = Some(msg_text);
                        self.push_state(ctx, None);
                    }
                    Err(err) => {
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            UiMessage::OpenWeb => {
                if let Ok(project) = require_project(ctx, lang)
                    && let Ok((Some(map), _)) = resolve_project_mapping(&project)
                {
                    let url = current_branch(&project)
                        .filter(|b| rev_parse_full(&project, &format!("{BRIDGE_REF_PREFIX}{b}")).is_some())
                        .map(|b| map.branch_web_url(&b))
                        .unwrap_or(map.web_url);
                    let _ = host::open_url(&url);
                }
            }
            UiMessage::OpenBranchWeb { branch } => {
                if let Ok(project) = require_project(ctx, lang)
                    && let Ok((Some(map), _)) = resolve_project_mapping(&project)
                {
                    let _ = host::open_url(&map.branch_web_url(&branch));
                }
            }
            UiMessage::OpenTokenPage => {
                let _ = host::open_url(
                    "https://github.com/settings/tokens/new?scopes=repo&description=OpenIDEA%20GitHub%20Bridge",
                );
            }
            UiMessage::RevealLog => {
                let _ = host::output_reveal(OUTPUT_CHANNEL);
            }
            UiMessage::CopyText { text, label } => match host::copy_to_clipboard(&text) {
                Ok(()) => {
                    self.last_message = Some(format!("{} {label}: {text}", lang.text("Copied", "已复制")));
                    self.push_state(ctx, None);
                }
                Err(err) => {
                    self.push_state(ctx, Some(format!("{}: {err}", lang.text("Copy failed", "复制失败"))));
                }
            },
        }
        Ok(())
    }
}

impl GithubBridgePlugin {
    fn ensure_not_busy(&self, lang: Lang) -> Result<(), Error> {
        if self.active_job.is_some() {
            return Err(Error::Failed(
                lang.text(
                    "Another GitHub Bridge task is already running. Cancel it or wait for it to finish.",
                    "当前已有正在进行的同步任务，请等待完成或先点击取消。",
                )
                .into(),
            ));
        }
        Ok(())
    }

    fn cancel_active_job(&mut self, lang: Lang) {
        host::cancel_schedule(POLL_TIMER_ID);
        if let Some(job) = self.active_job.take() {
            let _ = job.child.kill();
            log_line(lang.text("Task cancelled by user.", "用户已取消任务。"));
            self.last_message = Some(lang.text("Operation cancelled", "已取消当前操作").into());
        }
    }

    fn spawn_job(
        &mut self,
        project: &Project,
        args: &[&str],
        kind: JobKind,
        status_text: String,
    ) -> Result<(), Error> {
        let child = spawn_git_child(project, args)?;
        self.active_job = Some(ActiveJob {
            kind,
            child,
            stdout: String::new(),
            stderr: String::new(),
            status_text: status_text.clone(),
            last_logged_line: String::new(),
        });
        push_progress(&status_text);
        let _ = host::schedule(POLL_TIMER_ID, POLL_INTERVAL_MS);
        Ok(())
    }

    fn start_refresh_all(&mut self, project: &Project, lang: Lang) -> Result<(), Error> {
        if self.active_job.is_some() {
            return Ok(());
        }
        let cfg = load_global_config()?;
        if !cfg.is_configured() || !host::secret_is_set(TOKEN_SECRET_NAME) {
            return Ok(());
        }
        let (map_opt, origin) = resolve_project_mapping(project)?;
        let Some(map) = map_opt else {
            return Ok(());
        };
        if is_same_github_repo(origin.as_deref(), &map.owner, &map.repo_name) {
            return Ok(());
        }
        let status = format!("{} {}…", lang.text("Checking", "正在检查"), map.full_name());
        self.spawn_job(
            project,
            &["fetch", "--no-tags", "--progress", "--prune", &map.git_url, "+refs/heads/*:refs/gh-bridge/*"],
            JobKind::RefreshAll,
            status,
        )
    }

    fn start_sync_to_cloud(&mut self, project: &Project, lang: Lang) -> Result<(), Error> {
        self.ensure_not_busy(lang)?;
        let cfg = load_global_config()?;
        if !cfg.is_configured() || !host::secret_is_set(TOKEN_SECRET_NAME) {
            return Err(Error::Failed(
                lang.text(
                    "Please configure your GitHub Token in Settings first",
                    "请先在右上角设置中配置 GitHub Token",
                )
                .into(),
            ));
        }
        if let Some(op) = detect_conflict_op(project) {
            return Err(Error::Failed(format!(
                "{} ({op}). {}",
                lang.text("Conflict resolution in progress", "当前正处于冲突状态"),
                lang.text("Finish or abort it before sending to cloud.", "请先完成或放弃后再发给云端。")
            )));
        }
        let branch = current_branch(project).ok_or_else(|| {
            Error::Failed(
                lang.text(
                    "HEAD is detached. Switch to a local branch first.",
                    "当前处于游离 HEAD 状态，请先切换到具体分支。",
                )
                .into(),
            )
        })?;
        let (map_opt, origin) = resolve_project_mapping(project)?;
        let map = map_opt.ok_or_else(|| {
            Error::Failed(
                lang.text(
                    "Cannot derive target GitHub repository. Check your account settings.",
                    "无法推导目标 GitHub 仓库，请先配置账号。",
                )
                .into(),
            )
        })?;
        if is_same_github_repo(origin.as_deref(), &map.owner, &map.repo_name) {
            return Err(Error::Failed(format!(
                "{} {}. {}",
                lang.text("Origin already points to", "当前项目的 origin 已经是"),
                map.full_name(),
                lang.text(
                    "Use native Git directly, or set a repo prefix / mapping override to bridge into a separate mirror repo.",
                    "无需中转；如需独立镜像，请设置仓库前缀或修改当前项目映射。"
                )
            )));
        }
        push_progress(lang.text("Checking private GitHub repository…", "正在校验 GitHub 私有仓库…"));
        let send = Box::new(Send::prepare(project, &cfg, map, origin.as_deref(), branch, lang)?);
        self.repo_not_initialized = false;
        if send.created {
            self.start_sync_push_job(project, send, PushMode::NewBranch, lang)
        } else {
            let branch = &send.branch;
            let url = send.target.git_url.clone();
            let refspec = format!("+refs/heads/{branch}:refs/gh-bridge/{branch}");
            let status = format!(
                "{} `{branch}`…",
                lang.text("Checking cloud branch", "正在检查云端分支")
            );
            self.spawn_job(
                project,
                &["fetch", "--no-tags", "--progress", &url, &refspec],
                JobKind::SyncPreFetch(send),
                status,
            )
        }
    }

    fn start_sync_push_job(
        &mut self,
        project: &Project,
        send: Box<Send>,
        mode: PushMode,
        lang: Lang,
    ) -> Result<(), Error> {
        send.verify_before_push(project, lang)?;
        let args = mode.args(&send.target.git_url, &send.branch, &send.sha);
        let status = format!("{} `{}`…", lang.text("Pushing", "正在推送"), send.branch);
        self.spawn_job(
            project,
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            JobKind::SyncPush(send, mode),
            status,
        )
    }

    fn start_pull_branch(&mut self, project: &Project, target_branch: &str, lang: Lang) -> Result<(), Error> {
        self.ensure_not_busy(lang)?;
        if let Some(op) = detect_conflict_op(project) {
            return Err(Error::Failed(format!(
                "{} ({op})",
                lang.text("Conflict resolution in progress; finish or abort first", "当前正处于冲突状态，请先完成或放弃")
            )));
        }
        let destination = PullDestination::capture(project, lang)?;
        let (map_opt, _) = resolve_project_mapping(project)?;
        let map = map_opt.ok_or_else(|| {
            Error::Failed(lang.text("Please configure your GitHub account first", "请先配置 GitHub 账号").into())
        })?;
        let refspec = format!("+refs/heads/{target_branch}:refs/gh-bridge/{target_branch}");
        let status = format!(
            "{} `{target_branch}`…",
            lang.text("Fetching", "正在拉取")
        );
        self.spawn_job(
            project,
            &["fetch", "--no-tags", "--progress", &map.git_url, &refspec],
            JobKind::PullFetch {
                target_branch: target_branch.to_owned(),
                repo_full: map.full_name(),
                destination,
            },
            status,
        )
    }

    fn start_checkout_branch(&mut self, project: &Project, target_branch: &str, lang: Lang) -> Result<(), Error> {
        self.ensure_not_busy(lang)?;
        if let Some(op) = detect_conflict_op(project) {
            return Err(Error::Failed(format!(
                "{} ({op})",
                lang.text("Conflict resolution in progress; finish or abort first", "当前正处于冲突状态，请先完成或放弃")
            )));
        }
        let (map_opt, _) = resolve_project_mapping(project)?;
        let map = map_opt.ok_or_else(|| {
            Error::Failed(lang.text("Please configure your GitHub account first", "请先配置 GitHub 账号").into())
        })?;
        let refspec = format!("+refs/heads/{target_branch}:refs/gh-bridge/{target_branch}");
        let status = format!(
            "{} `{target_branch}`…",
            lang.text("Fetching", "正在拉取")
        );
        self.spawn_job(
            project,
            &["fetch", "--no-tags", "--progress", &map.git_url, &refspec],
            JobKind::CheckoutFetch {
                target_branch: target_branch.to_owned(),
                repo_full: map.full_name(),
            },
            status,
        )
    }

    fn poll_active_job(&mut self, ctx: &Invocation) {
        let lang = Lang::current();
        let Some(mut job) = self.active_job.take() else {
            return;
        };

        let chunk = match job.child.poll(65536) {
            Ok(c) => c,
            Err(err) => {
                let _ = job.child.kill();
                let msg = redact_sensitive(&err.to_string());
                log_line(&format!("Process poll failed: {msg}"));
                self.push_state(ctx, Some(msg));
                return;
            }
        };

        if !chunk.stdout.is_empty() {
            job.stdout.push_str(&chunk.stdout);
        }
        if !chunk.stderr.is_empty() {
            job.stderr.push_str(&chunk.stderr);
            if let Some(line) = extract_latest_progress_line(&chunk.stderr) {
                if line != job.last_logged_line {
                    log_line(&line);
                    job.last_logged_line = line.clone();
                }
                job.status_text = line.clone();
                push_progress(&line);
            }
        }

        if chunk.status.is_none() {
            self.active_job = Some(job);
            let _ = host::schedule(POLL_TIMER_ID, POLL_INTERVAL_MS);
            return;
        }

        // Job finished: handle completion by stage
        let exit_code = chunk.status;
        let detail = redact_sensitive(if !job.stderr.trim().is_empty() {
            job.stderr.trim()
        } else {
            job.stdout.trim()
        });

        let project = match require_project(ctx, lang) {
            Ok(p) => p,
            Err(e) => {
                self.push_state(ctx, Some(e.to_string()));
                return;
            }
        };

        match job.kind {
            JobKind::RefreshAll => {
                if exit_code == Some(0) {
                    self.repo_not_initialized = false;
                    self.last_checked_remote = true;
                    self.push_state(ctx, None);
                } else if is_repo_not_found_error(&detail) {
                    clear_all_bridge_refs(&project);
                    self.repo_not_initialized = true;
                    self.last_checked_remote = true;
                    self.push_state(ctx, None);
                } else {
                    self.push_state(ctx, Some(humanize_git_error(&detail)));
                }
            }
            JobKind::SyncPreFetch(send) => {
                let result = send
                    .after_fetch(&project, exit_code == Some(0), &detail, lang)
                    .and_then(|mode| self.start_sync_push_job(&project, send, mode, lang));
                if let Err(err) = result && !matches!(err, Error::Cancelled) {
                    host::notify(
                        NotificationLevel::Error,
                        lang.text("Failed to Send to Cloud", "发给云端失败"),
                        &err.to_string(),
                    );
                    self.push_state(ctx, Some(err.to_string()));
                } else {
                    self.push_state(ctx, None);
                }
            }
            JobKind::SyncPush(mut send, mode) => {
                if exit_code != Some(0) {
                    let err_msg = humanize_git_error(&detail);
                    host::notify(
                        NotificationLevel::Error,
                        lang.text("Failed to Send to Cloud", "发给云端失败"),
                        &err_msg,
                    );
                    self.push_state(ctx, Some(err_msg));
                    return;
                }
                let branch = &send.branch;
                let repo_full = send.target.full_name();
                if project.root().as_ref().ok() == Some(&send.root) {
                    update_local_bridge_ref(&project, branch, &send.sha);
                }
                send.history.branches.insert(branch.clone(), send.sha.clone());
                let history_error = send.history.save(&send.root).err().map(|err| format!(
                    "{}: {err}", lang.text("Sent, but could not save the binding", "已发送，但未能保存关联记录")
                ));
                let summary = if send.created {
                    format!(
                        "{} `{branch}` → {repo_full}",
                        lang.text("Created private repo & pushed", "已创建私有库并发送")
                    )
                } else if matches!(mode, PushMode::Realign(_)) {
                    format!("{} `{branch}` → {repo_full}", lang.text("Realigned", "已重新对齐"))
                } else if matches!(mode, PushMode::Overwrite(_)) {
                    format!("{} `{branch}` → {repo_full}", lang.text("Force-pushed", "已覆盖发送"))
                } else {
                    format!("{} `{branch}` → {repo_full}", lang.text("Sent", "已发送"))
                };
                self.last_message = Some(summary.clone());
                host::notify(NotificationLevel::Info, lang.text("Sent to Cloud", "已发给云端"), &summary);
                self.push_state(ctx, history_error);
            }
            JobKind::PullFetch {
                target_branch,
                repo_full,
                destination,
            } => {
                if exit_code != Some(0) {
                    let err_msg = if is_repo_not_found_error(&detail) {
                        format!(
                            "{repo_full} {}",
                            lang.text("does not exist on GitHub yet", "在 GitHub 上尚不存在")
                        )
                    } else {
                        humanize_git_error(&detail)
                    };
                    host::notify(
                        NotificationLevel::Error,
                        lang.text("Failed to Pull Cloud Changes", "收回云端改动失败"),
                        &err_msg,
                    );
                    self.push_state(ctx, Some(err_msg));
                    return;
                }
                match self.finish_pull_linear(&project, &destination, &target_branch, lang) {
                    Ok(summary) => {
                        self.last_message = Some(summary);
                        self.push_state(ctx, None);
                    }
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("Failed to Pull Cloud Changes", "收回云端改动失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
            JobKind::CheckoutFetch {
                target_branch,
                repo_full,
            } => {
                if exit_code != Some(0) {
                    let err_msg = if is_repo_not_found_error(&detail) {
                        format!(
                            "{repo_full} {}",
                            lang.text("does not exist on GitHub yet", "在 GitHub 上尚不存在")
                        )
                    } else {
                        humanize_git_error(&detail)
                    };
                    host::notify(
                        NotificationLevel::Error,
                        lang.text("Failed to Checkout Branch", "切出新分支失败"),
                        &err_msg,
                    );
                    self.push_state(ctx, Some(err_msg));
                    return;
                }
                match checkout_new_local_branch(&project, &target_branch) {
                    Ok(()) => {
                        let msg = match lang {
                            Lang::En => format!(
                                "Checked out local branch `{target_branch}` (no GitHub upstream bound; ready to push to origin)"
                            ),
                            Lang::Zh => format!("已切出本地分支 `{target_branch}`（未绑定 GitHub upstream，可直接推送到原 origin）"),
                        };
                        self.last_message = Some(msg.clone());
                        host::notify(NotificationLevel::Info, lang.text("Branch Checked Out", "已切出新分支"), &msg);
                        self.push_state(ctx, None);
                    }
                    Err(err) => {
                        host::notify(
                            NotificationLevel::Error,
                            lang.text("Failed to Checkout Branch", "切出新分支失败"),
                            &err.to_string(),
                        );
                        self.push_state(ctx, Some(err.to_string()));
                    }
                }
            }
        }
    }

    fn finish_pull_linear(
        &self,
        project: &Project,
        destination: &PullDestination,
        target_branch: &str,
        lang: Lang,
    ) -> Result<String, Error> {
        let current = &destination.branch;
        match destination.integrate(project, target_branch, lang)? {
            PullOutcome::AlreadyUpToDate => {
                let msg = match lang {
                    Lang::En => format!("`{current}` already contains all commits from `{target_branch}`"),
                    Lang::Zh => format!("当前分支 `{current}` 已包含 `{target_branch}` 的全部改动"),
                };
                host::notify(NotificationLevel::Info, lang.text("Already Up to Date", "无需拉取"), &msg);
                Ok(msg)
            }
            PullOutcome::Integrated { strategy, count, restore } => {
                let method = match strategy {
                    PullStrategy::FastForward => lang.text("fast-forward", "快进"),
                    PullStrategy::Rebase => lang.text("rebase", "自动 Rebase"),
                    PullStrategy::CherryPick => lang.text("cherry-pick", "保留本地提交历史"),
                };
                let message = match lang {
                    Lang::En => format!("Pulled {count} commit(s) from `{target_branch}` into `{current}` ({method})"),
                    Lang::Zh => format!("已收回 `{target_branch}` 的 {count} 个提交到 `{current}`（{method}）"),
                };
                Ok(notify_pull_result(lang.text("Cloud Changes Pulled", "已收回云端改动"), message, restore, lang))
            }
            PullOutcome::Conflict { op, detail, stashed } => {
                let mut msg = match lang {
                    Lang::En => format!(
                        "{op} conflict while pulling `{target_branch}`. Resolve it in OpenIDEA's native Git conflict tool, then click Continue."
                    ),
                    Lang::Zh => format!(
                        "拉取 `{target_branch}` 时出现 {op} 冲突，请在 OpenIDEA 原生 Git 冲突面板中解决后点击「继续完成」"
                    ),
                };
                if stashed {
                    msg.push_str(lang.text(
                        " Your uncommitted edits are safely stashed and will auto-restore after Continue/Abort.",
                        " 本地未提交修改已自动暂存，完成或放弃后会自动还原。",
                    ));
                }
                log_line(&detail);
                host::notify(NotificationLevel::Warning, lang.text("Pull Conflict", "拉取出现冲突"), &msg);
                Ok(msg)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn do_save_settings(
        &mut self,
        new_token: Option<&str>,
        owner_input: &str,
        repo_prefix: &str,
        protocol: &str,
        auto_create_private: bool,
        auto_check_on_open: bool,
        lang: Lang,
    ) -> Result<String, Error> {
        let task = host::begin_task(lang.text("Saving GitHub Settings", "保存 GitHub 配置"), true);
        let mut cfg = load_global_config().unwrap_or_default();
        let trimmed_token = new_token.map(str::trim).filter(|s| !s.is_empty());

        if let Some(tok) = trimmed_token {
            task.report(
                0,
                Some(3),
                Some(lang.text("Verifying GitHub Token…", "正在验证 GitHub Token…")),
            );
            host::secret_set(TOKEN_SECRET_NAME, tok)?;
            match fetch_authenticated_login(lang) {
                Ok(login) => {
                    cfg.github_login = login;
                }
                Err(err) => {
                    let _ = host::secret_delete(TOKEN_SECRET_NAME);
                    return Err(err);
                }
            }
        } else if !host::secret_is_set(TOKEN_SECRET_NAME) {
            return Err(Error::Failed(
                lang.text("Please paste your GitHub Personal Access Token first", "请先粘贴 GitHub Personal Access Token")
                    .into(),
            ));
        } else if cfg.github_login.is_empty() {
            task.report(
                0,
                Some(3),
                Some(lang.text("Verifying saved Token…", "正在验证已有 Token…")),
            );
            cfg.github_login = fetch_authenticated_login(lang)?;
        }

        let target_owner = if owner_input.trim().is_empty() {
            cfg.github_login.clone()
        } else {
            owner_input.trim().to_owned()
        };
        task.report(
            1,
            Some(3),
            Some(lang.text("Checking account type…", "正在识别账号类型…")),
        );
        let owner_is_org = if target_owner.eq_ignore_ascii_case(&cfg.github_login) {
            false
        } else {
            is_organization(&target_owner)
        };

        cfg.owner = target_owner;
        cfg.owner_is_org = owner_is_org;
        cfg.repo_prefix = repo_prefix.trim().to_owned();
        cfg.protocol = if protocol.eq_ignore_ascii_case("ssh") {
            "ssh".into()
        } else {
            "https".into()
        };
        cfg.auto_create_private = auto_create_private;
        cfg.auto_check_on_open = auto_check_on_open;

        save_global_config(&cfg)?;
        self.last_checked_remote = false;
        Ok(format!(
            "{} @{}",
            lang.text("Connected GitHub account", "已连接 GitHub 账号"),
            cfg.github_login
        ))
    }

    fn do_test_connection(&self, ctx: &Invocation, lang: Lang) -> Result<String, Error> {
        if !host::secret_is_set(TOKEN_SECRET_NAME) {
            return Err(Error::Failed(
                lang.text("GitHub Token is not configured yet", "尚未配置 GitHub Token").into(),
            ));
        }
        let login = fetch_authenticated_login(lang)?;
        let mut msg = format!("@{} {}", login, lang.text("authenticated", "验证通过"));
        if let Ok(project) = require_project(ctx, lang) {
            if let Ok((Some(map), _)) = resolve_project_mapping(&project) {
                match probe_repo(&map.owner, &map.repo_name, lang)? {
                    RepoProbe::Private(_) => {
                        msg.push_str(&format!(
                            " · {} {}",
                            map.full_name(),
                            lang.text("(private repo ready)", "私有库已就绪")
                        ));
                    }
                    RepoProbe::NotPrivate => {
                        return Err(Error::Failed(format!("{}: {}", map.full_name(),
                            lang.text("Not private. Sending blocked.", "非私有仓库，已禁止发送。"))));
                    }
                    RepoProbe::NotFound => {
                        msg.push_str(&format!(
                            " · {} {}",
                            map.full_name(),
                            if load_global_config()?.auto_create_private {
                                lang.text("(not found; will try to create on first send)", "未找到，首次发送将尝试建库")
                            } else {
                                lang.text("(not found or inaccessible; auto-create disabled)", "未找到或无权访问，自动建库已关闭")
                            }
                        ));
                    }
                }
            }
        }
        Ok(msg)
    }

    fn do_diff_branch(&self, project: &Project, target_branch: &str, lang: Lang) -> Result<(), Error> {
        let gh_ref = format!("{BRIDGE_REF_PREFIX}{target_branch}");
        let left = rev_parse_full(project, "HEAD").ok_or_else(|| {
            Error::Failed(lang.text("Cannot resolve local HEAD commit", "无法获取本地 HEAD 提交").into())
        })?;
        let right = rev_parse_full(project, &gh_ref).ok_or_else(|| {
            Error::Failed(format!(
                "{} `{target_branch}`",
                lang.text("Cloud branch ref not found; refresh first:", "未找到云端分支引用，请先刷新：")
            ))
        })?;
        let repo = repo_toplevel(project)?;

        let cmp = RevisionComparison {
            repository: repo,
            left,
            right,
            left_label: Some(lang.text("Local HEAD", "本地当前").into()),
            right_label: Some(format!("GitHub: {target_branch}")),
        };
        if host::open_revision_comparison(&cmp).is_err() {
            let stat = diff_stat_summary(project, target_branch)?;
            log_line(&format!("=== Diff HEAD..{target_branch} ===\n{stat}"));
            let _ = host::output_reveal(OUTPUT_CHANNEL);
        }
        Ok(())
    }

    fn do_delete_branch(&mut self, project: &Project, target_branch: &str, lang: Lang) -> Result<Option<String>, Error> {
        self.ensure_not_busy(lang)?;
        let (map_opt, _) = resolve_project_mapping(project)?;
        let map = map_opt.ok_or_else(|| {
            Error::Failed(lang.text("Please configure your GitHub account first", "请先配置 GitHub 账号").into())
        })?;
        let is_default_like = matches!(target_branch, "main" | "master" | "develop");
        let warning = match (lang, is_default_like) {
            (Lang::En, true) => format!(
                "Caution: `{target_branch}` looks like a primary branch!\n\nDelete `{target_branch}` from GitHub bridge repo {}? (Never affects local or your primary origin.)",
                map.full_name()
            ),
            (Lang::En, false) => format!(
                "Delete branch `{target_branch}` from GitHub bridge repo {}?\n\nOnly removes the branch on the GitHub copy; never affects local or your primary origin.",
                map.full_name()
            ),
            (Lang::Zh, true) => format!(
                "注意：`{target_branch}` 看起来像主干分支！\n\n确认从 GitHub 中转库 {} 删除分支 `{target_branch}` 吗？（绝不会影响本地或原 origin 仓库）",
                map.full_name()
            ),
            (Lang::Zh, false) => format!(
                "确认从 GitHub 中转库 {} 清理分支 `{target_branch}`？\n\n仅删除 GitHub 副本上的该分支，绝不会影响本地或原 origin 仓库。",
                map.full_name()
            ),
        };
        if !host::confirm(lang.text("Delete GitHub Branch", "清理 GitHub 分支"), &warning)? {
            return Ok(None);
        }
        let task = host::begin_task(lang.text("Deleting Cloud Branch", "清理云端分支"), true);
        task.report(
            0,
            None,
            Some(&format!(
                "{} `{target_branch}`…",
                lang.text("Deleting GitHub branch", "正在删除 GitHub 分支")
            )),
        );
        delete_github_branch(project, &map.git_url, target_branch)?;
        if let Ok(root) = project.root()
            && let Ok(Some(mut history)) = SendHistory::load(&root)
            && history.branches.remove(target_branch).is_some()
        {
            let _ = history.save(&root);
        }
        let msg = format!(
            "{} `{target_branch}`",
            lang.text("Deleted GitHub branch", "已清理 GitHub 分支")
        );
        host::notify(NotificationLevel::Info, lang.text("Cloud Branch Deleted", "已清理云端分支"), &msg);
        Ok(Some(msg))
    }

    fn push_state(&mut self, ctx: &Invocation, explicit_error: Option<String>) {
        let lang = Lang::current();
        let global = load_global_config().unwrap_or_default();
        let has_token = host::secret_is_set(TOKEN_SECRET_NAME);
        let configured = global.is_configured() && has_token;

        let project = ctx.project().or_else(host::invoking_project);
        let mut is_git_repo = false;
        let mut project_root = String::new();
        let mut cur_branch = None;
        let mut wt_summary = WorkingTreeSummary::default();
        let mut conflict_op = None;
        let mut mapping = None;
        let mut origin_same_as_target = false;
        let mut branches = Vec::new();

        if let Some(p) = project {
            if let Ok(root) = p.root() {
                project_root = root;
            }
            if repo_toplevel(&p).is_ok() {
                is_git_repo = true;
                cur_branch = current_branch(&p);
                wt_summary = working_tree_summary(&p).unwrap_or_default();
                conflict_op = detect_conflict_op(&p);
                if let Ok((map_opt, origin)) = resolve_project_mapping(&p) {
                    if let Some(ref m) = map_opt {
                        origin_same_as_target = is_same_github_repo(origin.as_deref(), &m.owner, &m.repo_name);
                    }
                    mapping = map_opt;
                }
                if configured && !origin_same_as_target && mapping.is_some() {
                    if let Ok(list) = list_bridge_branches(&p, cur_branch.as_deref()) {
                        branches = list;
                    }
                }
            }
        }

        let cloud_change_count = branches.iter().filter(|b| b.has_cloud_changes).count();
        let badge = if cloud_change_count > 0 {
            Some(cloud_change_count.to_string())
        } else {
            None
        };
        let _ = host::set_view_badge(VIEW_ID, badge.as_deref());

        let (busy, busy_label) = match &self.active_job {
            Some(job) => (true, job.status_text.clone()),
            None => (false, String::new()),
        };

        let payload = StatePayload {
            kind: "state",
            lang: lang.code(),
            configured,
            has_token,
            global_config: global,
            is_git_repo,
            project_root,
            current_branch: cur_branch,
            dirty: wt_summary.is_dirty(),
            tracked_dirty_count: wt_summary.tracked_count,
            untracked_count: wt_summary.untracked_count,
            dirty_files: wt_summary.sample_files,
            conflict_op,
            mapping,
            origin_same_as_target,
            repo_not_initialized: self.repo_not_initialized,
            branches,
            cloud_change_count,
            busy,
            busy_label,
            last_message: self.last_message.clone(),
            error: explicit_error,
        };
        let _ = push_json(VIEW_ID, &payload);
    }
}

fn require_project(ctx: &Invocation, lang: Lang) -> Result<Project, Error> {
    ctx.project()
        .or_else(host::invoking_project)
        .ok_or_else(|| Error::Failed(lang.text("No open project", "当前没有打开的工程").into()))
}

fn resolve_project_mapping(project: &Project) -> Result<(Option<RepoMapping>, Option<String>), Error> {
    let global = load_global_config()?;
    let root = project.root()?;
    let ov = load_project_override(&root)?;
    let origin = project
        .vcs_remotes()
        .ok()
        .and_then(|list| list.into_iter().find(|(name, _)| name == "origin").map(|(_, url)| url))
        .or_else(|| origin_url(project));
    let map = resolve_mapping(&global, ov.as_ref(), origin.as_deref(), &root);
    Ok((map, origin))
}

fn detect_conflict_op(project: &Project) -> Option<String> {
    if let Ok(Some(st)) = project.vcs_status()
        && let Some(op) = st.operation
    {
        let trimmed = op.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn notify_pull_result(title: &str, mut msg: String, restore: Restore, lang: Lang) -> String {
    let level = match restore {
        Restore::NotNeeded => NotificationLevel::Info,
        Restore::Restored => {
            msg.push_str(lang.text(" · Local uncommitted edits restored.", " · 本地未提交修改已自动还原。"));
            NotificationLevel::Info
        }
        Restore::Incomplete(detail) => {
            log_line(&detail);
            msg.push_str(&format!(" · {detail}"));
            NotificationLevel::Warning
        }
    };
    host::notify(level, title, &msg);
    msg
}

fn push_json<T: Serialize>(view: &str, value: &T) -> Result<(), Error> {
    let text = serde_json::to_string(value).map_err(|e| Error::Failed(e.to_string()))?;
    host::post_view_message(view, &text)
}

fn push_progress(text: &str) {
    let _ = push_json(
        VIEW_ID,
        &serde_json::json!({
            "type": "progress",
            "text": text,
        }),
    );
}

register_plugin!(GithubBridgePlugin, views);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_frontend_camel_case_messages() {
        let save: UiMessage = serde_json::from_str(
            r#"{"type":"saveSettings","token":"ghp_xxx","owner":"alice","repoPrefix":"p-","protocol":"https","autoCreatePrivate":true,"autoCheckOnOpen":true}"#,
        )
        .unwrap();
        assert!(matches!(save, UiMessage::SaveSettings { owner, .. } if owner == "alice"));

        let pull: UiMessage = serde_json::from_str(r#"{"type":"pullBranch","branch":"agent/fix"}"#).unwrap();
        assert!(matches!(pull, UiMessage::PullBranch { branch } if branch == "agent/fix"));

        let open_br: UiMessage = serde_json::from_str(r#"{"type":"openBranchWeb","branch":"feat/a"}"#).unwrap();
        assert!(matches!(open_br, UiMessage::OpenBranchWeb { branch } if branch == "feat/a"));

        let cancel: UiMessage = serde_json::from_str(r#"{"type":"cancelJob"}"#).unwrap();
        assert!(matches!(cancel, UiMessage::CancelJob));

        let copy: UiMessage = serde_json::from_str(r#"{"type":"copyText","text":"a/b","label":"repo"}"#).unwrap();
        assert!(matches!(copy, UiMessage::CopyText { text, label } if text == "a/b" && label == "repo"));
    }
}
