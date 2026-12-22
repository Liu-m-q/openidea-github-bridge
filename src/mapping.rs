use crate::config::{GlobalConfig, ProjectOverride};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoMapping {
    pub service_name: String,
    pub owner: String,
    pub owner_is_org: bool,
    pub repo_name: String,
    pub is_override: bool,
    pub git_url: String,
    pub web_url: String,
}

impl RepoMapping {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.repo_name)
    }

    pub fn branch_web_url(&self, branch: &str) -> String {
        let encoded = encode_url_path_segments(branch.trim());
        format!("{}/tree/{encoded}", self.web_url)
    }
}

/// Percent-encode each path segment of a Git branch name so `/` stays intact while special characters are safe.
pub fn encode_url_path_segments(branch: &str) -> String {
    branch
        .split('/')
        .map(|seg| {
            let mut out = String::with_capacity(seg.len());
            for b in seg.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                    out.push(b as char);
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Extracts `(owner, repo)` if `raw_url` points to `github.com` (HTTPS or SSH).
pub fn parse_github_owner_repo(raw_url: &str) -> Option<(String, String)> {
    let mut s = raw_url.trim().replace('\\', "/");
    if s.is_empty() {
        return None;
    }
    if let Some(idx) = s.find(['?', '#']) {
        s.truncate(idx);
    }
    while s.ends_with('/') {
        s.pop();
    }

    let path_part = if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("ssh://"))
    {
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        let host = host_port.split(':').next().unwrap_or(host_port);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else if let Some((left, path)) = s.split_once(':') {
        let host = left.rsplit('@').next().unwrap_or(left);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        return None;
    };

    let mut segs = path_part.trim_start_matches('/').split('/');
    let owner = segs.next()?.trim();
    let mut repo = segs.next()?.trim().to_owned();
    if owner.is_empty() || repo.is_empty() || segs.next().is_some() {
        return None;
    }
    if repo.len() > 4 && repo.to_ascii_lowercase().ends_with(".git") {
        repo.truncate(repo.len() - 4);
    }
    if repo.is_empty() {
        return None;
    }
    Some((owner.to_owned(), repo))
}

/// Returns true when the project's `origin` already points to the exact same GitHub `owner/repo`.
pub fn is_same_github_repo(origin_url: Option<&str>, target_owner: &str, target_repo: &str) -> bool {
    let Some(url) = origin_url else {
        return false;
    };
    let Some((orig_owner, orig_repo)) = parse_github_owner_repo(url) else {
        return false;
    };
    orig_owner.eq_ignore_ascii_case(target_owner.trim())
        && orig_repo.eq_ignore_ascii_case(target_repo.trim())
}

/// Extract raw repository name from an origin URL (HTTPS, SSH, local path, or bundle).
pub fn parse_repo_name_from_url(raw_url: &str) -> Option<String> {
    let mut s = raw_url.trim().replace('\\', "/");
    if s.is_empty() {
        return None;
    }
    while s.ends_with('/') {
        s.pop();
    }
    if let Some(idx) = s.find(['?', '#']) {
        s.truncate(idx);
    }
    while s.ends_with('/') {
        s.pop();
    }

    // Handle SCP-like SSH syntax: git@host:group/sub/repo.git
    let last_segment = if !s.contains("://")
        && let Some((_, after_colon)) = s.rsplit_once(':')
    {
        after_colon.rsplit('/').next().unwrap_or(after_colon)
    } else {
        s.rsplit('/').next().unwrap_or(&s)
    };

    let mut name = last_segment.trim().to_owned();
    for suffix in [".git", ".bundle"] {
        if name.len() > suffix.len() && name.to_ascii_lowercase().ends_with(suffix) {
            name.truncate(name.len() - suffix.len());
            break;
        }
    }
    let cleaned = sanitize_repo_name(&name);
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

/// Fallback: extract folder name from project root path.
pub fn parse_folder_name(root_path: &str) -> String {
    let s = root_path.trim().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    let seg = trimmed.rsplit('/').next().unwrap_or("repo");
    let cleaned = sanitize_repo_name(seg);
    if cleaned.is_empty() {
        "repo".to_owned()
    } else {
        cleaned
    }
}

/// Keep only GitHub-safe repository name characters `[A-Za-z0-9._-]`.
pub fn sanitize_repo_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let mut collapsed = String::with_capacity(out.len());
    let mut prev_dash = false;
    for ch in out.chars() {
        if ch == '-' {
            if !prev_dash {
                collapsed.push('-');
            }
            prev_dash = true;
        } else {
            collapsed.push(ch);
            prev_dash = false;
        }
    }
    collapsed.trim_matches(|c| c == '-' || c == '.').to_owned()
}

pub fn resolve_mapping(
    global: &GlobalConfig,
    project_override: Option<&ProjectOverride>,
    origin_url: Option<&str>,
    project_root: &str,
) -> Option<RepoMapping> {
    let service_name = origin_url
        .and_then(parse_repo_name_from_url)
        .unwrap_or_else(|| parse_folder_name(project_root));

    let (owner, repo_name, is_override) = match project_override {
        Some(ov) if !ov.owner.trim().is_empty() && !ov.repo.trim().is_empty() => {
            (ov.owner.trim().to_owned(), sanitize_repo_name(&ov.repo), true)
        }
        _ => {
            let owner = global.effective_owner().to_owned();
            if owner.is_empty() {
                return None;
            }
            let prefix = global.repo_prefix.trim();
            let combined = format!("{prefix}{service_name}");
            let repo = sanitize_repo_name(&combined);
            (owner, if repo.is_empty() { "repo".to_owned() } else { repo }, false)
        }
    };

    if owner.is_empty() || repo_name.is_empty() {
        return None;
    }

    let owner_is_org = if is_override {
        global.owner_is_org && owner == global.owner.trim()
    } else {
        global.owner_is_org
    };

    let git_url = build_github_git_url(&owner, &repo_name, &global.protocol);
    let web_url = format!("https://github.com/{owner}/{repo_name}");

    Some(RepoMapping {
        service_name,
        owner,
        owner_is_org,
        repo_name,
        is_override,
        git_url,
        web_url,
    })
}

pub fn build_github_git_url(owner: &str, repo: &str, protocol: &str) -> String {
    if protocol.eq_ignore_ascii_case("ssh") {
        format!("git@github.com:{owner}/{repo}.git")
    } else {
        format!("https://github.com/{owner}/{repo}.git")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_various_git_remote_urls() {
        assert_eq!(
            parse_repo_name_from_url("https://gitlab.example.com/org/sub/order-service.git"),
            Some("order-service".into())
        );
        assert_eq!(
            parse_repo_name_from_url("https://gitee.com/group/pay-core/"),
            Some("pay-core".into())
        );
        assert_eq!(
            parse_repo_name_from_url("git@git.company.internal:org/svc-api.git"),
            Some("svc-api".into())
        );
        assert_eq!(
            parse_repo_name_from_url(r"C:\Users\dev\bundles\demo-app.bundle"),
            Some("demo-app".into())
        );
    }

    #[test]
    fn detects_same_github_origin_safely() {
        assert!(is_same_github_repo(
            Some("https://github.com/Alice/my-repo.git"),
            "alice",
            "my-repo"
        ));
        assert!(is_same_github_repo(
            Some("git@github.com:alice/my-repo.git"),
            "alice",
            "my-repo"
        ));
        assert!(is_same_github_repo(
            Some("ssh://git@github.com/alice/my-repo"),
            "alice",
            "my-repo"
        ));
        assert!(!is_same_github_repo(
            Some("https://github.com/upstream/my-repo.git"),
            "alice",
            "my-repo"
        ));
        assert!(!is_same_github_repo(
            Some("https://gitlab.com/alice/my-repo.git"),
            "alice",
            "my-repo"
        ));
    }

    #[test]
    fn encodes_branch_web_url() {
        assert_eq!(
            encode_url_path_segments("feat/fix #123"),
            "feat/fix%20%23123"
        );
    }

    #[test]
    fn falls_back_to_folder_and_sanitizes() {
        assert_eq!(parse_folder_name("/Users/dev/code/my service@2026/"), "my-service-2026");
        assert_eq!(sanitize_repo_name("..foo/bar baz.."), "foo-bar-baz");
    }

    #[test]
    fn override_wins_over_auto_mapping() {
        let global = GlobalConfig {
            github_login: "alice".into(),
            owner: "alice".into(),
            repo_prefix: "mirror-".into(),
            protocol: "https".into(),
            ..Default::default()
        };
        let auto = resolve_mapping(
            &global,
            None,
            Some("git@gitlab.example.com:team/order-service.git"),
            "/Users/alice/code/order-service",
        )
        .unwrap();
        assert_eq!(auto.repo_name, "mirror-order-service");
        assert_eq!(auto.git_url, "https://github.com/alice/mirror-order-service.git");
        assert!(!auto.is_override);

        let ov = ProjectOverride {
            owner: "acme-org".into(),
            repo: "custom-order".into(),
        };
        let manual = resolve_mapping(
            &global,
            Some(&ov),
            Some("git@gitlab.example.com:team/order-service.git"),
            "/Users/alice/code/order-service",
        )
        .unwrap();
        assert_eq!(manual.full_name(), "acme-org/custom-order");
        assert_eq!(
            manual.branch_web_url("feat/agent-1"),
            "https://github.com/acme-org/custom-order/tree/feat/agent-1"
        );
        assert!(manual.is_override);
    }
}
