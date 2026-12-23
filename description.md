# GitHub Bridge

**Use GitHub-only cloud coding agents (OpenAI Codex, Claude Code on the web, Cursor Background Agents) with your GitLab, Gitee, Bitbucket, or self-hosted Git repo — without migrating.**

Send your current branch to your own **private** GitHub repository in one click. Once the cloud agent pushes changes, review the diff natively in OpenIDEA and pull it back linearly — **without touching `origin` or `.git/config`.**

## Why use GitHub Bridge?

- You want to delegate bug fixes, refactors, or feature tasks to cloud coding agents (**Codex**, **Claude Code Web**, **Cursor Background Agents**) that only connect to GitHub.
- Your real primary repository lives on company GitLab, Gitee, CodeHub, Bitbucket, or a self-hosted Git server that you cannot migrate to GitHub.
- Managing a second Git remote manually risks pushing to the wrong place, polluting commit history, or fighting uncommitted edits on every pull.

## How it works

```text
Primary Remote (GitLab / Gitee / Bitbucket / Self-hosted)
         ▲
         │  Your normal OpenIDEA Git workflow (untouched)
         ▼
   Local Repository  ──(isolated refs/gh-bridge/*)──▶  Private GitHub Mirror
         ▲                                                      │
         │  Native Diff Review + Linear Pull                    │  Cloud Coding Agents
         │  (Fast-Forward / Rebase / Cherry-Pick)               ▼  (Codex / Claude / Cursor)
         └──────────────────────────────────────────────────────┘
```

## Key Features

- **Zero `.git/config` Pollution**: Never adds a second Git remote or edits `origin`. All fetched cloud refs stay isolated under `refs/gh-bridge/*`.
- **Private-Only Safety Guards**: Confirms your local repo, branch, and destination before the first send, and re-verifies that the target GitHub repository is `private` before every push. Public, internal, or unverifiable repositories are blocked.
- **Local-First Overwrite with Protection**: Alerts you when the cloud branch has unpulled commits, while still letting you intentionally overwrite cloud with local using `--force-with-lease`. Background sync runs non-blocking with live progress and a Cancel button.
- **Native Diff Review & Linear Pull-Back**: Inspect cloud edits in OpenIDEA's native Compare view. Pull back via fast-forward when possible or rebase/cherry-pick when diverged, automatically stashing and restoring your exact tracked edits — or check out cloud commits as a separate branch.
- **Agent-Friendly Shortcuts**: Copy `owner/repo (branch)` in one click, open the exact GitHub branch page directly, and enjoy automatic English / Simplified Chinese UI switching.

## Quick Start

1. Make sure local `git` can access your GitHub account (HTTPS login or SSH key), then paste a GitHub API token in the **GitHub Bridge** sidebar (stored in your OS keychain).
2. Commit locally and click **Send to Cloud** (auto-creates a matching private mirror repo on first send, or customize via **Mapping**). Point Codex / Claude Code Web / Cursor Background Agent at that private repo and branch.
3. After the agent pushes, click **Refresh** → **View Diff** → **Pull** (or **Checkout as Branch**), then push to your primary `origin` whenever you are ready.

> **Note**: Sending uploads the full commit history reachable from the current branch (uncommitted edits stay local). A private GitHub repository is still an external copy — only upload code you are authorized to share. The plugin does not start agents or grant them repository access.
