# GitHub Bridge

**公司或自建项目托管在 GitLab / Gitee / Bitbucket / CodeHub / 内网 Git，却想用只支持 GitHub 的云端编程 Agent（OpenAI Codex、Claude Code Web、Cursor Background Agent）？**

**GitHub Bridge** 帮你把当前分支一键中转到你自己的 GitHub **私有库**；云端 Agent 改完代码后，直接在 OpenIDEA 原生 Diff 视图审阅并线性收回本地——**全程不改 `origin`、不碰 `.git/config`，主仓工作流完全不变。**

## 解决什么痛点

- 想把修 Bug、写单测、做重构交给云端异步编程 Agent（**Codex**、**Claude Code Web**、**Cursor Background Agent**），但它们只能绑定 GitHub 仓库；
- 真实项目主仓在公司 GitLab、Gitee、CodeHub 或自建 Git 服务器，不可能为了用 Agent 把主仓迁到 GitHub；
- 手动配第二个 Git remote 容易误推、污染提交历史，每次收回还得手动处理本地未提交改动和冲突。

## 工作方式

```text
主仓 (GitLab / Gitee / Bitbucket / 自建 Git)
         ▲
         │  原有 OpenIDEA Git 流程完全不变
         ▼
   本地仓库  ──(独立 refs/gh-bridge/*，不改 .git/config)──▶  你的 GitHub 私有中转库
         ▲                                                          │
         │  OpenIDEA 原生看 Diff + 线性收回                           │  云端 Agent 干活
         │  (Fast-Forward / Rebase / Cherry-Pick)                   ▼  (Codex / Claude / Cursor)
         └──────────────────────────────────────────────────────────┘
```

## 核心特点

- **零污染**：绝不添加第二个 remote，不修改 `.git/config` 和 `origin`，所有云端引用隔离在 `refs/gh-bridge/*`。
- **仅限私有库，防误传公网**：首次发送强制确认源仓库、分支与目标地址；每次推送前都会校验目标仓库为 `private`，公开、内部或无法确认隐私状态的仓库直接拦截。
- **防误盖，但以本地为准**：云端有未收回改动时会明确提醒，同时支持带 `--force-with-lease` 安全校验地以本地覆盖云端；后台异步推送带实时进度条和取消按钮，不卡界面。
- **原生看 Diff + 线性收回**：直接在 OpenIDEA 原生对比窗口审查 Agent 改动；收回时优先快进，历史分叉时自动线性整理并精准暂存/恢复本次本地修改，也支持把云端改动切为独立分支。
- **开箱顺手**：一键复制 `owner/repo (branch)` 贴给云端 Agent，一键直达 GitHub 对应分支页，支持中英双语自动切换。

## 三步上手

1. 确保本机 `git` 已配好 GitHub 登录（HTTPS 凭据或 SSH 密钥），在右侧栏 **GitHub Bridge** 填入 GitHub API Token（加密存入系统钥匙串）。
2. 本地提交代码后点 **「发给云端」**（首次可自动创建同名私有中转库，也可用「改映射」指定名称），在 Codex / Claude Code Web / Cursor 选中该私有库与分支创建任务。
3. 云端 Agent 推送后，点 **「检查更新」→「看改动」→「线性收回」**（或 **「切为新分支」**），审完再按平时习惯推回公司主仓。

> **说明**：发送包含当前分支可达的全部提交历史（未提交改动仅保留在本地）。私有库仍是外部副本，请仅上传有权共享的代码；插件不会代为启动 Agent 或给 Agent 授权仓库访问。
