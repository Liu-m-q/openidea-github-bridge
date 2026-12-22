use crate::credentials::redact_sensitive;
use crate::i18n::Lang;
use openidea_plugin::host::Command;
use openidea_plugin::{Error, Project, host};
use serde::Serialize;
use std::collections::BTreeMap;

pub const OUTPUT_CHANNEL: &str = "GitHub Bridge";
pub const BRIDGE_REF_PREFIX: &str = "refs/gh-bridge/";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeBranch {
    pub name: String,
    pub short_sha: String,
    pub full_sha: String,
    pub relative_date: String,
    pub subject: String,
    /// "new" | "behind" | "diverged" | "ahead" | "synced"
    pub status: String,
    pub ahead: u32,
    pub behind: u32,
    pub is_current: bool,
    pub local_exists: bool,
    pub has_cloud_changes: bool,
}

pub fn log_line(msg: &str) {
    let clean = redact_sensitive(msg);
    let _ = host::output_append(OUTPUT_CHANNEL, &format!("{clean}\n"));
}

pub fn run_git_raw(project: &Project, args: &[&str]) -> Result<openidea_plugin::ProcessOutput, Error> {
    let mut full_args: Vec<&str> = Vec::with_capacity(args.len() + 4);
    full_args.push("-c");
    full_args.push("credential.interactive=never");
    full_args.push("-c");
    full_args.push("core.askPass=");
    full_args.extend_from_slice(args);

    log_line(&format!("$ git {}", args.join(" ")));
    let cmd = Command::new("git").args(full_args);
    let out = host::run_command(&cmd, Some(project), None).map_err(|e| {
        let lang = Lang::current();
        match e {
            Error::Denied(cap) => Error::Failed(format!(
                "{} ({cap})",
                lang.text(
                    "Git execution permission denied. Approve process:git in plugin permissions",
                    "未授予 Git 执行权限，请在插件设置中批准 process:git"
                )
            )),
            other => Error::Failed(format!(
                "{}: {}",
                lang.text("Failed to run git", "执行 git 失败"),
                redact_sensitive(&other.to_string())
            )),
        }
    })?;
    if !out.stderr.trim().is_empty() {
        log_line(out.stderr.trim());
    }
    Ok(out)
}

pub fn run_git_checked(project: &Project, args: &[&str]) -> Result<String, Error> {
    let out = run_git_raw(project, args)?;
    if out.status == Some(0) {
        Ok(out.stdout)
    } else {
        let raw_err = if !out.stderr.trim().is_empty() {
            out.stderr.trim()
        } else {
            out.stdout.trim()
        };
        Err(Error::Failed(humanize_git_error(&redact_sensitive(raw_err))))
    }
}

pub fn humanize_git_error(raw: &str) -> String {
    let lang = Lang::current();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("terminal prompts disabled")
        || lower.contains("permission denied (publickey)")
    {
        return format!(
            "{} {raw}",
            lang.text(
                "Git authentication failed. Check your local GitHub HTTPS login or SSH key. The plugin token is for API calls only. Details:",
                "Git 认证失败，请检查本机 GitHub HTTPS 登录或 SSH 密钥。插件 Token 仅用于 API。原始信息："
            )
        );
    }
    if lower.contains("repository not found") {
        return format!(
            "{} {raw}",
            lang.text(
                "GitHub repository not found or your local Git account lacks access. Details:",
                "GitHub 仓库不存在或本机 Git 账号无权访问。原始信息："
            )
        );
    }
    if lower.contains("could not resolve host") || lower.contains("failed to connect") || lower.contains("timed out") {
        return format!(
            "{} {raw}",
            lang.text(
                "Cannot reach github.com. Check network or proxy settings. Details:",
                "无法连接 github.com，请检查网络连接或代理。原始信息："
            )
        );
    }
    if lower.contains("stale info") {
        return lang.text(
            "The cloud branch changed after checking. Nothing was overwritten. Refresh and review before sending again.",
            "检查后云端分支发生了变化，本次未覆盖。请刷新并查看新改动后再发送。",
        ).into();
    }
    if lower.contains("non-fast-forward") || lower.contains("fetch first") {
        return lang
            .text(
                "Remote branch on GitHub has different commits. Pull cloud updates first or confirm overwrite.",
                "GitHub 上该分支存在不同提交，请先收回云端更新或确认覆盖。",
            )
            .into();
    }
    if raw.trim().is_empty() {
        lang.text(
            "Git command failed with no output. Open the Log channel for details.",
            "Git 命令执行失败（无详细输出，请点击「日志」查看）。",
        )
        .into()
    } else {
        raw.to_owned()
    }
}

pub fn is_repo_not_found_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("repository not found") || lower.contains("does not appear to be a git repository")
}

pub fn repo_toplevel(project: &Project) -> Result<String, Error> {
    let out = run_git_checked(project, &["rev-parse", "--show-toplevel"])?;
    Ok(out.trim().to_owned())
}

pub fn origin_url(project: &Project) -> Option<String> {
    let out = run_git_raw(project, &["remote", "get-url", "origin"]).ok()?;
    if out.status == Some(0) {
        let trimmed = out.stdout.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

pub fn current_branch(project: &Project) -> Option<String> {
    let out = run_git_raw(project, &["symbolic-ref", "--short", "-q", "HEAD"]).ok()?;
    if out.status == Some(0) {
        let name = out.stdout.trim();
        if !name.is_empty() {
            return Some(name.to_owned());
        }
    }
    None
}

pub fn rev_parse_full(project: &Project, rev: &str) -> Option<String> {
    let out = run_git_raw(project, &["rev-parse", "--verify", "-q", rev]).ok()?;
    if out.status == Some(0) {
        let sha = out.stdout.trim();
        if !sha.is_empty() {
            return Some(sha.to_owned());
        }
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkingTreeSummary {
    pub tracked_count: u32,
    pub untracked_count: u32,
    pub sample_files: Vec<String>,
}

impl WorkingTreeSummary {
    pub fn is_dirty(&self) -> bool {
        self.tracked_count > 0 || self.untracked_count > 0
    }
}

pub fn parse_porcelain_summary(output: &str) -> WorkingTreeSummary {
    let mut summary = WorkingTreeSummary::default();
    for raw in output.lines() {
        let line = raw.trim_end_matches('\r');
        if line.len() < 3 {
            continue;
        }
        let code = &line[..2];
        let path = line[3..].trim();
        if code == "??" {
            summary.untracked_count += 1;
            if summary.sample_files.len() < 6 {
                summary.sample_files.push(format!("? {path}"));
            }
        } else if code != "!!" {
            summary.tracked_count += 1;
            if summary.sample_files.len() < 6 {
                summary.sample_files.push(format!("{} {path}", code.trim()));
            }
        }
    }
    summary
}

pub fn working_tree_summary(project: &Project) -> Result<WorkingTreeSummary, Error> {
    let out = run_git_checked(project, &["status", "--porcelain"])?;
    Ok(parse_porcelain_summary(&out))
}

pub fn working_tree_has_tracked_changes(project: &Project) -> Result<bool, Error> {
    let out = run_git_checked(project, &["status", "--porcelain", "-uno"])?;
    Ok(!out.trim().is_empty())
}

pub fn is_ancestor(project: &Project, ancestor: &str, descendant: &str) -> bool {
    run_git_raw(project, &["merge-base", "--is-ancestor", ancestor, descendant])
        .map(|o| o.status == Some(0))
        .unwrap_or(false)
}

pub fn merge_base(project: &Project, a: &str, b: &str) -> Option<String> {
    let out = run_git_raw(project, &["merge-base", a, b]).ok()?;
    if out.status == Some(0) {
        let sha = out.stdout.trim();
        if !sha.is_empty() {
            return Some(sha.to_owned());
        }
    }
    None
}

pub fn count_ahead_behind(project: &Project, left_ref: &str, right_ref: &str) -> (u32, u32) {
    let spec = format!("{left_ref}...{right_ref}");
    match run_git_raw(project, &["rev-list", "--left-right", "--count", &spec]) {
        Ok(out) if out.status == Some(0) => parse_left_right_count(&out.stdout),
        _ => (0, 0),
    }
}

pub fn count_commits_in_range(project: &Project, from_exclusive: &str, to_inclusive: &str) -> u32 {
    let spec = format!("{from_exclusive}..{to_inclusive}");
    match run_git_raw(project, &["rev-list", "--count", &spec]) {
        Ok(out) if out.status == Some(0) => out.stdout.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

pub fn spawn_git_child(project: &Project, args: &[&str]) -> Result<host::Child, Error> {
    let mut full_args: Vec<&str> = Vec::with_capacity(args.len() + 4);
    full_args.push("-c");
    full_args.push("credential.interactive=never");
    full_args.push("-c");
    full_args.push("core.askPass=");
    full_args.extend_from_slice(args);

    log_line(&format!("$ git {}", args.join(" ")));
    let cmd = Command::new("git").args(full_args);
    let child = host::start(&cmd, Some(project)).map_err(|e| {
        let lang = Lang::current();
        match e {
            Error::Denied(cap) => Error::Failed(format!(
                "{} ({cap})",
                lang.text(
                    "Git execution permission denied. Approve process:git in plugin permissions",
                    "未授予 Git 执行权限，请在插件设置中批准 process:git"
                )
            )),
            other => Error::Failed(format!(
                "{}: {}",
                lang.text("Failed to run git", "执行 git 失败"),
                redact_sensitive(&other.to_string())
            )),
        }
    })?;
    let _ = child.close_stdin();
    Ok(child)
}

pub fn update_local_bridge_ref(project: &Project, branch: &str, sha: &str) {
    let _ = run_git_raw(project, &["update-ref", &format!("{BRIDGE_REF_PREFIX}{branch}"), sha]);
}

pub fn delete_local_bridge_ref(project: &Project, branch: &str) {
    let _ = run_git_raw(project, &["update-ref", "-d", &format!("{BRIDGE_REF_PREFIX}{branch}")]);
}

pub fn extract_latest_progress_line(chunk: &str) -> Option<String> {
    chunk
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .next_back()
        .map(redact_sensitive)
}

pub fn clear_all_bridge_refs(project: &Project) {
    if let Ok(out) = run_git_raw(project, &["for-each-ref", "--format=%(refname)", BRIDGE_REF_PREFIX])
        && out.status == Some(0)
    {
        for line in out.stdout.lines() {
            let r = line.trim();
            if !r.is_empty() {
                let _ = run_git_raw(project, &["update-ref", "-d", r]);
            }
        }
    }
}

pub fn list_bridge_branches(project: &Project, current: Option<&str>) -> Result<Vec<BridgeBranch>, Error> {
    let local_out = run_git_checked(
        project,
        &["for-each-ref", "--format=%(refname:short)\t%(objectname)", "refs/heads/"],
    )?;
    let local_map = parse_local_refs(&local_out);

    let gh_out = run_git_checked(
        project,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:strip=2)\t%(objectname:short)\t%(objectname)\t%(committerdate:relative)\t%(subject)",
            BRIDGE_REF_PREFIX,
        ],
    )?;
    let raw_gh = parse_bridge_refs(&gh_out);

    let mut items = Vec::with_capacity(raw_gh.len());
    for row in raw_gh {
        let local_exists = local_map.contains_key(&row.name);
        let gh_ref = format!("{BRIDGE_REF_PREFIX}{}", row.name);
        let (ahead, behind, status, has_cloud_changes) = if !local_exists {
            // Count commits ahead of current HEAD if possible so user sees how many commits Agent added
            let count = current
                .map(|_| count_commits_in_range(project, "HEAD", &gh_ref))
                .unwrap_or(0);
            (0, count, "new".to_owned(), true)
        } else {
            let local_ref = format!("refs/heads/{}", row.name);
            let (a, b) = count_ahead_behind(project, &local_ref, &gh_ref);
            let st = classify_branch_status(true, a, b);
            (a, b, st.to_owned(), b > 0)
        };
        items.push(BridgeBranch {
            is_current: current == Some(row.name.as_str()),
            name: row.name,
            short_sha: row.short_sha,
            full_sha: row.full_sha,
            relative_date: row.relative_date,
            subject: row.subject,
            status,
            ahead,
            behind,
            local_exists,
            has_cloud_changes,
        });
    }

    // Sort: cloud changes first (new before behind/diverged), then current branch, preserve committerdate order within ties
    items.sort_by_key(|b| {
        let priority = match b.status.as_str() {
            "new" => 0,
            "behind" | "diverged" => 1,
            "ahead" => 2,
            _ => 3,
        };
        (priority, if b.is_current { 0 } else { 1 })
    });
    Ok(items)
}

pub fn delete_github_branch(project: &Project, github_url: &str, branch: &str) -> Result<(), Error> {
    let del_refspec = format!(":refs/heads/{branch}");
    run_git_checked(project, &["push", github_url, &del_refspec])?;
    let _ = run_git_raw(project, &["update-ref", "-d", &format!("{BRIDGE_REF_PREFIX}{branch}")]);
    Ok(())
}

pub fn checkout_new_local_branch(project: &Project, branch: &str) -> Result<(), Error> {
    let gh_ref = format!("{BRIDGE_REF_PREFIX}{branch}");
    run_git_checked(project, &["checkout", "-b", branch, "--no-track", &gh_ref])?;
    Ok(())
}

pub fn diff_stat_summary(project: &Project, branch: &str) -> Result<String, Error> {
    let range = format!("HEAD..{BRIDGE_REF_PREFIX}{branch}");
    run_git_checked(project, &["diff", "--stat", &range])
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawBridgeRef {
    pub name: String,
    pub short_sha: String,
    pub full_sha: String,
    pub relative_date: String,
    pub subject: String,
}

pub fn parse_local_refs(output: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((name, sha)) = trimmed.split_once('\t') {
            map.insert(name.trim().to_owned(), sha.trim().to_owned());
        }
    }
    map
}

pub fn parse_bridge_refs(output: &str) -> Vec<RawBridgeRef> {
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.splitn(5, '\t').collect();
        if parts.len() < 3 {
            continue;
        }
        out.push(RawBridgeRef {
            name: parts[0].trim().to_owned(),
            short_sha: parts[1].trim().to_owned(),
            full_sha: parts[2].trim().to_owned(),
            relative_date: parts.get(3).map(|s| s.trim()).unwrap_or("").to_owned(),
            subject: parts.get(4).map(|s| s.trim()).unwrap_or("").to_owned(),
        });
    }
    out
}

pub fn parse_left_right_count(output: &str) -> (u32, u32) {
    let mut it = output.split_whitespace();
    let left = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let right = it.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    (left, right)
}

pub fn classify_branch_status(local_exists: bool, ahead: u32, behind: u32) -> &'static str {
    if !local_exists {
        return "new";
    }
    match (ahead, behind) {
        (0, 0) => "synced",
        (a, 0) if a > 0 => "ahead",
        (0, b) if b > 0 => "behind",
        _ => "diverged",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_refs_and_counts() {
        let refs = parse_bridge_refs(
            "agent/fix-pay\tabc1234\tabc1234567890\t2 minutes ago\tfix payment timeout\nfeat/v2\tdef5678\tdef5678901234\t1 hour ago\tadd endpoint\n",
        );
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].name, "agent/fix-pay");
        assert_eq!(refs[0].subject, "fix payment timeout");
        assert_eq!(parse_left_right_count("3\t2\n"), (3, 2));
        assert_eq!(classify_branch_status(false, 0, 1), "new");
        assert_eq!(classify_branch_status(true, 0, 0), "synced");
        assert_eq!(classify_branch_status(true, 2, 0), "ahead");
        assert_eq!(classify_branch_status(true, 0, 3), "behind");
        assert_eq!(classify_branch_status(true, 1, 2), "diverged");
    }

    #[test]
    fn parses_working_tree_summary_separating_tracked_and_untracked() {
        let sample = " M src/app.rs\nA  src/new.rs\n?? .openidea/workspace.xml\n?? notes.md\n";
        let s = parse_porcelain_summary(sample);
        assert_eq!(s.tracked_count, 2);
        assert_eq!(s.untracked_count, 2);
        assert!(s.is_dirty());
        assert_eq!(s.sample_files.len(), 4);
        assert_eq!(s.sample_files[0], "M src/app.rs");
        assert_eq!(s.sample_files[2], "? .openidea/workspace.xml");
    }

    #[test]
    fn extracts_latest_progress_line_with_redaction() {
        let chunk = "Counting objects: 10% (10/100)\rCounting objects: 100% (100/100), done.\rWriting objects: 45% (45/100), 12.3 MiB | 1.5 MiB/s   \r";
        assert_eq!(
            extract_latest_progress_line(chunk).as_deref(),
            Some("Writing objects: 45% (45/100), 12.3 MiB | 1.5 MiB/s")
        );
    }

}
