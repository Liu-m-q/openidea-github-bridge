use openidea_plugin::{Error, host};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

const GLOBAL_CONFIG_KEY: &str = "global_config_v1";
const OVERRIDE_PREFIX: &str = "project_override_v1:";
const SEND_PREFIX: &str = "confirmed_send_v2:";

fn default_protocol() -> String {
    "https".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalConfig {
    #[serde(default)]
    pub github_login: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub owner_is_org: bool,
    #[serde(default)]
    pub repo_prefix: String,
    #[serde(default = "default_protocol")]
    pub protocol: String, // "https" | "ssh"
    #[serde(default = "default_true")]
    pub auto_create_private: bool,
    #[serde(default = "default_true")]
    pub auto_check_on_open: bool,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            github_login: String::new(),
            owner: String::new(),
            owner_is_org: false,
            repo_prefix: String::new(),
            protocol: default_protocol(),
            auto_create_private: true,
            auto_check_on_open: true,
        }
    }
}

impl GlobalConfig {
    pub fn effective_owner(&self) -> &str {
        let o = self.owner.trim();
        if !o.is_empty() {
            o
        } else {
            self.github_login.trim()
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.effective_owner().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverride {
    pub owner: String,
    pub repo: String,
}

pub fn normalize_root_key(root: &str) -> String {
    let trimmed = root.trim().replace('\\', "/");
    if trimmed.len() > 1 {
        trimmed.trim_end_matches('/').to_owned()
    } else {
        trimmed
    }
}

pub fn load_global_config() -> Result<GlobalConfig, Error> {
    match host::storage::get(GLOBAL_CONFIG_KEY)? {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| Error::Failed(format!("读取全局配置失败: {e}"))),
        None => Ok(GlobalConfig::default()),
    }
}

pub fn save_global_config(cfg: &GlobalConfig) -> Result<(), Error> {
    let json = serde_json::to_string(cfg).map_err(|e| Error::Failed(e.to_string()))?;
    host::storage::set(GLOBAL_CONFIG_KEY, &json)
}

pub fn clear_global_config() -> Result<(), Error> {
    host::storage::delete(GLOBAL_CONFIG_KEY)
}

pub fn load_project_override(root: &str) -> Result<Option<ProjectOverride>, Error> {
    let key = format!("{OVERRIDE_PREFIX}{}", normalize_root_key(root));
    match host::storage::get(&key)? {
        Some(raw) => {
            let parsed: ProjectOverride =
                serde_json::from_str(&raw).map_err(|e| Error::Failed(format!("读取项目映射失败: {e}")))?;
            Ok(Some(parsed))
        }
        None => Ok(None),
    }
}

pub fn save_project_override(root: &str, ov: &ProjectOverride) -> Result<(), Error> {
    let key = format!("{OVERRIDE_PREFIX}{}", normalize_root_key(root));
    let json = serde_json::to_string(ov).map_err(|e| Error::Failed(e.to_string()))?;
    host::storage::set(&key, &json)
}

pub fn clear_project_override(root: &str) -> Result<(), Error> {
    let key = format!("{OVERRIDE_PREFIX}{}", normalize_root_key(root));
    host::storage::delete(&key)
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
pub struct SendBinding {
    source: u64,
    target: String,
    pub repo_id: u64,
}

impl SendBinding {
    pub fn new(origin: Option<&str>, target: &str, repo_id: u64) -> Self {
        // A change detector only: never persist a remote URL that may contain credentials.
        let mut source = DefaultHasher::new();
        origin.hash(&mut source);
        Self { source: source.finish(), target: target.to_ascii_lowercase(), repo_id }
    }
}

#[derive(Serialize, Deserialize)]
pub struct SendHistory {
    pub binding: SendBinding,
    pub branches: BTreeMap<String, String>,
}

impl SendHistory {
    pub fn load(root: &str) -> Result<Option<Self>, Error> {
        let key = format!("{SEND_PREFIX}{}", normalize_root_key(root));
        host::storage::get(&key)?
            .map(|raw| serde_json::from_str(&raw).map_err(|e| Error::Failed(e.to_string())))
            .transpose()
    }

    pub fn save(&self, root: &str) -> Result<(), Error> {
        let key = format!("{SEND_PREFIX}{}", normalize_root_key(root));
        let json = serde_json::to_string(self).map_err(|e| Error::Failed(e.to_string()))?;
        host::storage::set(&key, &json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_binding_distinguishes_same_named_projects_and_recreated_targets() {
        let origin = Some("git@example.org:team/api.git");
        let first = SendBinding::new(origin, "Alice/api", 42);
        assert_eq!(first, SendBinding::new(origin, "alice/api", 42));
        assert_ne!(first, SendBinding::new(Some("git@example.org:other/api.git"), "Alice/api", 42));
        assert_ne!(first, SendBinding::new(origin, "Alice/api", 43));
        assert_ne!(first, SendBinding::new(origin, "Alice/renamed", 42));
        assert!(!serde_json::to_string(&first).unwrap().contains("example.org"));
    }
}
