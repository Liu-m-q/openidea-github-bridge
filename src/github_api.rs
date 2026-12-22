use crate::i18n::Lang;
use openidea_plugin::{Error, HttpRequest, host};
use serde::{Deserialize, Serialize};

const API_BASE: &str = "https://api.github.com";
const USER_AGENT: &str = "openidea-github-bridge";
const API_VERSION: &str = "2022-11-28";
const SECRET_AUTH_HEADER: &str = "Bearer {{secret:github_token}}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoProbe {
    Private(u64),
    NotPrivate,
    NotFound,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateRepoPayload {
    pub name: String,
    pub private: bool,
    pub auto_init: bool,
    pub description: String,
}

#[derive(Deserialize)]
struct UserResp {
    login: String,
}

#[derive(Deserialize)]
struct RepoResp {
    id: u64,
    full_name: String,
    private: bool,
    visibility: String,
}

fn api_get(path: &str) -> HttpRequest {
    HttpRequest::get(&format!("{API_BASE}{path}"))
        .header("Authorization", SECRET_AUTH_HEADER)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", USER_AGENT)
        .header("X-GitHub-Api-Version", API_VERSION)
}

fn api_post(path: &str, body: Vec<u8>) -> HttpRequest {
    HttpRequest::post(&format!("{API_BASE}{path}"), body)
        .header("Authorization", SECRET_AUTH_HEADER)
        .header("Accept", "application/vnd.github+json")
        .header("Content-Type", "application/json")
        .header("User-Agent", USER_AGENT)
        .header("X-GitHub-Api-Version", API_VERSION)
}

pub fn create_private_repo_payload(repo_name: &str) -> CreateRepoPayload {
    CreateRepoPayload {
        name: repo_name.to_owned(),
        private: true,
        auto_init: false,
        description: "Private bridge repo managed by OpenIDEA GitHub Bridge".to_owned(),
    }
}

pub fn create_repo_endpoint(owner: &str, owner_is_org: bool) -> String {
    if owner_is_org {
        format!("/orgs/{owner}/repos")
    } else {
        "/user/repos".to_owned()
    }
}

fn classify_repo_probe(status: u16, body: &str, expected: &str, lang: Lang) -> Result<RepoProbe, String> {
    match status {
        200 | 201 => {
            let parsed: RepoResp = serde_json::from_str(body).map_err(|e| {
                format!(
                    "{}: {e}",
                    lang.text("Failed to parse GitHub repository response", "解析 GitHub 仓库信息失败")
                )
            })?;
            if !parsed.full_name.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "{}: {expected} → {}",
                    lang.text("GitHub repository mismatch. Check the mapping", "GitHub 返回的仓库与映射不一致，请检查目标"),
                    parsed.full_name
                ));
            }
            if parsed.private && parsed.visibility == "private" {
                Ok(RepoProbe::Private(parsed.id))
            } else {
                Ok(RepoProbe::NotPrivate)
            }
        }
        404 => Ok(RepoProbe::NotFound),
        401 => Err(lang
            .text(
                "GitHub Token is invalid or expired. Please reconfigure it in Settings.",
                "GitHub Token 无效或已过期，请在设置中重新配置。",
            )
            .into()),
        403 => Err(lang
            .text(
                "GitHub Token lacks permissions (needs `repo` scope or Contents/Administration read & write).",
                "GitHub Token 权限不足（需要 repo 或 Contents/Administration 读写权限）。",
            )
            .into()),
        other => Err(format!(
            "{} (HTTP {other})",
            lang.text("Failed to query GitHub repository", "查询 GitHub 仓库失败")
        )),
    }
}

pub fn fetch_authenticated_login(lang: Lang) -> Result<String, Error> {
    let resp = host::fetch(&api_get("/user")).map_err(|e| {
        map_net_error(
            lang.text("Failed to connect to GitHub API", "连接 GitHub API 失败"),
            e,
            lang,
        )
    })?;
    match resp.status {
        200 => {
            let user: UserResp = serde_json::from_str(&resp.text()).map_err(|e| {
                Error::Failed(format!(
                    "{}: {e}",
                    lang.text("Failed to parse GitHub user info", "解析 GitHub 用户信息失败")
                ))
            })?;
            if user.login.trim().is_empty() {
                return Err(Error::Failed(
                    lang.text("GitHub returned an empty username", "GitHub 返回空用户名").into(),
                ));
            }
            Ok(user.login)
        }
        401 => Err(Error::Failed(
            lang.text("GitHub Token is invalid or expired", "GitHub Token 无效或已过期，请检查后重试")
                .into(),
        )),
        403 => Err(Error::Failed(
            lang.text("GitHub API access forbidden or insufficient token scope", "GitHub API 访问受限或 Token 权限不足")
                .into(),
        )),
        other => Err(Error::Failed(format!(
            "{} (HTTP {other})",
            lang.text("Failed to verify GitHub account", "验证 GitHub 账号失败")
        ))),
    }
}

pub fn is_organization(owner: &str) -> bool {
    let trimmed = owner.trim();
    if trimmed.is_empty() {
        return false;
    }
    match host::fetch(&api_get(&format!("/orgs/{trimmed}"))) {
        Ok(resp) => resp.status == 200,
        Err(_) => false,
    }
}

pub fn probe_repo(owner: &str, repo: &str, lang: Lang) -> Result<RepoProbe, Error> {
    let resp = host::fetch(&api_get(&format!("/repos/{owner}/{repo}"))).map_err(|e| {
        map_net_error(
            lang.text("Failed to query GitHub repository status", "查询 GitHub 仓库状态失败"),
            e,
            lang,
        )
    })?;
    classify_repo_probe(resp.status, &resp.text(), &format!("{owner}/{repo}"), lang).map_err(Error::Failed)
}

pub fn create_private_repo(owner: &str, owner_is_org: bool, repo: &str, lang: Lang) -> Result<u64, Error> {
    let payload = create_private_repo_payload(repo);
    assert!(payload.private, "auto-created repo must ALWAYS be private");
    let body = serde_json::to_vec(&payload).map_err(|e| Error::Failed(e.to_string()))?;
    let endpoint = create_repo_endpoint(owner, owner_is_org);
    let resp = host::fetch(&api_post(&endpoint, body)).map_err(|e| {
        map_net_error(
            lang.text("Failed to auto-create private GitHub repository", "自动创建 GitHub 私有仓库失败"),
            e,
            lang,
        )
    })?;
    match resp.status {
        201 => match classify_repo_probe(201, &resp.text(), &format!("{owner}/{repo}"), lang) {
            Ok(RepoProbe::Private(id)) => Ok(id),
            Ok(_) => Err(Error::Failed(lang.text(
                "Created repository is not private. Send cancelled.",
                "新建仓库不是私有库，已停止发送。",
            ).into())),
            Err(message) => Err(Error::Failed(message)),
        },
        401 => Err(Error::Failed(
            lang.text("GitHub Token is invalid or expired", "GitHub Token 无效或已过期").into(),
        )),
        403 => Err(Error::Failed(
            lang.text(
                "Token cannot create repositories: personal accounts require a Classic PAT with `repo` scope; Fine-grained PATs can only create repos under an organization.",
                "Token 缺少建库权限：GitHub 限制个人账号下自动建库必须使用 Classic PAT（勾选 repo）；Fine-grained PAT 仅支持在组织下建库。",
            )
            .into(),
        )),
        422 => Err(Error::Failed(format!(
            "{owner}/{repo} {}",
            lang.text("already exists or has an invalid name", "已存在或名称不合法")
        ))),
        other => Err(Error::Failed(format!(
            "{} (HTTP {other})",
            lang.text("Failed to create private repository", "自动创建私有仓库失败")
        ))),
    }
}

fn map_net_error(prefix: &str, err: Error, lang: Lang) -> Error {
    match err {
        Error::Denied(cap) => Error::Failed(format!(
            "{prefix}: {} ({cap})",
            lang.text("network permission denied", "未授予网络权限")
        )),
        other => Error::Failed(format!("{prefix}: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_create_payload_is_always_private_and_empty() {
        let p = create_private_repo_payload("order-service");
        assert!(p.private);
        assert!(!p.auto_init);
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains(r#""private":true"#));
        assert!(json.contains(r#""auto_init":false"#));
    }

    #[test]
    fn distinguishes_personal_and_org_endpoints() {
        assert_eq!(create_repo_endpoint("alice", false), "/user/repos");
        assert_eq!(create_repo_endpoint("acme", true), "/orgs/acme/repos");
    }

    #[test]
    fn requires_exact_private_target_for_lookup_and_creation() {
        let body = r#"{"id":72,"full_name":"Alice/demo","private":true,"visibility":"private"}"#;
        let probe = |status, raw: &str| classify_repo_probe(status, raw, "alice/demo", Lang::En);
        for status in [200, 201] {
            assert_eq!(probe(status, body).unwrap(), RepoProbe::Private(72));
            for visibility in ["public", "internal"] {
                assert_eq!(probe(status, &body.replace(":\"private\"", &format!(":\"{visibility}\""))).unwrap(), RepoProbe::NotPrivate);
            }
            assert_eq!(probe(status, &body.replace("true", "false")).unwrap(), RepoProbe::NotPrivate);
            assert!(probe(status, &body.replace("Alice", "Bob")).is_err());
            assert!(probe(status, r#"{"private":true}"#).is_err());
        }
        assert_eq!(probe(404, "{}").unwrap(), RepoProbe::NotFound);
        assert!(probe(401, "{}").is_err());
    }
}
