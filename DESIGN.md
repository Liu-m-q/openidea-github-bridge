# GitHub Bridge Design Principles / 设计理念

Before modifying this plugin, read and follow these four core principles. **Do NOT turn GitHub Bridge into a traditional dual-remote Git client.**

修改本插件前，请先遵循以下四条核心原则，**不要用传统「对等双远端 Git 客户端」的思维改动交互**。

## 1. Local + Primary `origin` Is the Single Source of Truth; GitHub Is a Disposable Black-Box Relay
**本地与主仓（`origin`）是唯一核心，GitHub 只是临时私有黑盒中转站。**
- Keep cloud agents on a separate private GitHub copy, even when they can connect to the primary host directly. Starting the task and granting repository access stay with the user.
- Local + `origin` is primary; GitHub is secondary and disposable.
- Never modify `.git/config`, never add a GitHub remote, and never create merge commits when pulling changes back. All bridge refs live strictly under `refs/gh-bridge/*`.
- Refuse to push if `origin` already points to the exact same GitHub `owner/repo`.

## 2. Keep GitHub as Invisible and Effortless as Possible
**GitHub 越黑盒、操作越无脑越好。**
- Confirm the source, branch, destination and history scope before the first send. Remember the mapping only after success, never cache repository visibility. Check private status on every send, even when automatic creation is off.
- Keep API tokens in the plugin secret store. Git uses its own HTTPS login or SSH key. Disconnect must not clear the system Git login.
- Keep long transfers in the background with progress and cancellation. Auto-stash and restore tracked edits during pull.
- The user's mental model should stay focused on just two actions:
  1. **Send current code out** so a Cloud Agent can work on it.
  2. **Review / bring back** what the Cloud Agent produced.

## 3. Guard Against Accidental Loss, Always Favor Local Truth Over Git Dogma
**防误删，但永远以本地为准，不拿传统 Git 教条卡人。**
- When the current branch is already `In sync` with GitHub (identical SHA), disable the send button so there is no redundant click.
- When GitHub has unpulled commits (`behind` or `diverged`), offer an explicit overwrite. Bind the overwrite to the observed remote commit and the send to the selected local commit. If the remote changed, stop and ask the user to refresh.
- Bind each pull to its starting project, branch and HEAD. Require a common ancestor before touching local edits. A missing upstream is not evidence that a commit was never published: preserve local history on divergence.
- Save tracked edits before integration. Restore by stash commit ID, including after Continue or Abort. Never guess by message or stack position. Keep the backup and surface the failure if restoration conflicts.

## 4. Keep the UI Calm, Focused, and Uncluttered
**界面克制舒服，别做成第二个 Git 客户端。**
- Keep information density low and scannable: highlight only the current branch sync state, primary send/pull actions, and incoming cloud updates.
- Avoid redundant warning toasts (if the card already shows uncommitted change counts, don't pop an extra warning balloon on every push), avoid verbose hover tooltips for details nobody inspects, and avoid piling up low-value Git jargon.
