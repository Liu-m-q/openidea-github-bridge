# GitHub Bridge for OpenIDEA

**Use GitHub-only cloud coding agents (OpenAI Codex, Claude Code on the web, Cursor Background Agents) without moving your project to GitHub.** Send a committed branch to your own private GitHub relay, review the agent's diff natively in OpenIDEA, and pull changes back linearly — while keeping GitLab, Gitee, CodeHub, Bitbucket, or self-hosted Git as `origin`.

**主仓在 GitLab / Gitee / CodeHub / 内网 Git，也能用只认 GitHub 的云端编程 Agent（Codex / Claude Code Web / Cursor Background Agent）。** 一键把当前分支中转到 GitHub 私有库，在 OpenIDEA 原生看 Diff、线性收回改动，全程不改动 `origin` 和 `.git/config`。

## Quick start / 快速上手

1. Configure GitHub HTTPS access or SSH on your computer. In GitHub Bridge, enter a GitHub API token that can read the destination's metadata. Automatic creation also requires permission to create private repositories. To limit access, create the private repository yourself and turn off auto-create.
   先配好本机 Git 的 GitHub HTTPS 登录或 SSH 密钥。插件 Token 仅用于 API，需能读取目标库元数据。自动建库还需创建私有库的权限；也可预先建库并关闭自动创建。
2. Commit locally and select **Send to Cloud**. Verify the local repository, branch and destination. The default name comes from `origin` or the project folder. Use **Edit mapping** for same-named projects.
   本地提交后点「发给云端」，首次核对源仓库、分支和目标。默认按 `origin` 仓库名或工程目录名映射，同名项目请先「改映射」。
3. Grant your agent access to the private repository and start the task in the agent's own app. The plugin does not start agents or grant them access.
   在 Agent 平台授权该私有库，选择发送的分支并创建任务。插件不代为授权或启动 Agent。
4. After the agent pushes, check for updates and review the diff. Pull into your current branch or check out a separate branch. Pushing to `origin` stays manual.
   Agent 推送后，点「检查更新」和「看改动」，确认后「线性收回」或「切为新分支」。推回主仓仍由你决定。

> Sending includes **all history reachable from the branch**, including previously deleted files. Uncommitted edits are excluded. A private repository is still an external copy. Only upload code you are authorized to share.
>
> 发送包含**当前分支可达的全部提交历史**，包括后来已删除的文件，不含未提交改动。私有库仍是外部副本，请先确认有权上传。

---

## How It Works / 工作原理

```text
Primary Remote (GitLab / Gitee / Self-hosted)
         ▲
         │  Normal OpenIDEA Git workflow (untouched)
         ▼
   Local Repository  ──(isolated refs/gh-bridge/*)──▶  Private GitHub Mirror
         ▲                                                      │
         │  Native Diff Review + Linear Pull                    │  Cloud Coding Agents
         │  (Fast-Forward / Rebase / Cherry-Pick)               ▼  (Codex / Claude / Cursor)
         └──────────────────────────────────────────────────────┘
```

### Key Features / 核心特性

- **Zero Pollution (`.git/config` untouched)**: Never adds a second Git remote. All fetched cloud refs live strictly in the isolated `refs/gh-bridge/*` namespace.
- **Privacy & Safety Guards**:
  - Confirms the first send before creating or using a private repository. Rechecks the destination on each send, even when automatic creation is disabled. Public, internal or unverifiable destinations are blocked.
  - Detects when `origin` is already the target GitHub repo and blocks accidental overwrites.
  - Requires confirmation before overwriting unseen changes. Rewrites use `--force-with-lease` against the observed commit, including automatic realignment when the branch still matches the last send.
- **Linear Pull-Back**: Fast-forward when possible. For diverged branches, use cherry-pick if the upstream is missing or its history would be rewritten. Stop if the destination changes during fetch or no common ancestor can be established. Tracked edits are restored from this pull's exact stash, including after Continue or Abort.
  能快进就快进；历史分叉且缺少上游或会改写已知上游历史时，保留本地提交并拣选云端改动。拉取期间工程、分支或提交变化，或无法确认共同祖先时停止收回。只恢复本次暂存的修改，恢复冲突时保留备份并提示。
- **Native Diff Review & One-Click Branch Links**: Inspect cloud agent changes directly in OpenIDEA's Compare tool window, jump straight to `github.com/<owner>/<repo>/tree/<branch>`, or copy `owner/repo (branch)` to your clipboard in one click.
- **Bilingual UI**: Automatically switches between English and Simplified Chinese based on OpenIDEA's UI language.

---

## Permissions & Security / 权限与安全说明

| Capability | Type | Why It Is Needed |
| --- | --- | --- |
| `project.read` | Required | Read open project paths to derive default repository names and store per-project mapping overrides. |
| `vcs.read` | Required | Read current branch, `origin` remote URL, active rebase/cherry-pick conflict state, and open OpenIDEA's native revision diff viewer. |
| `storage` | Required | Persist settings, project overrides, a source fingerprint, the confirmed GitHub repository name and ID, and last-sent commits. No tokens. |
| `secrets` | Required | Store your GitHub Personal Access Token inside the OS keychain via OpenIDEA's secret store and inject it through `{{secret:github_token}}` headers. |
| `net:api.github.com` | Required | Call GitHub REST API (`/user`, `/orgs/*`, `/repos/*`) to verify your login, verify repository visibility (`private`), and optionally create a private mirror repo. |
| `process:git` | Required | Fetch, push or delete bridge branches and run local Git operations including checkout, stash, fast-forward, rebase and cherry-pick. Git uses your existing login. Disconnecting the plugin does not remove Git credentials, revoke the token on GitHub or delete remote copies. |
| `events` | Optional | Subscribe to `vcs-changed` events so sync status and sidebar badge refresh automatically. |
| `clipboard` | Optional | Copy `owner/repo (branch)` to clipboard for pasting into Cloud Agents. |

> 升级说明：断开连接只清除本插件 Token 和全局设置，不会删除旧版曾写入 Git 凭据助手的记录，也不会撤销 GitHub Token 或删除云端仓库。

---

## Build from Source / 从源码构建

```bash
rustup target add wasm32-wasip2
cargo test
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/github_bridge_openidea.wasm dist/plugin.wasm
```

## License

[MIT](./LICENSE)
