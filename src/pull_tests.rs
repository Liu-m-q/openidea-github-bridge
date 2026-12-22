use crate::git_ops::run_git_checked;
use crate::i18n::Lang;
use crate::pull::{PullDestination, PullOutcome, PullStrategy, Restore, finish_conflict};
use openidea_plugin::{ProcessOutput, Project, mock::MockHost};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Repo {
    root: PathBuf,
    project: Project,
    _host: MockHost,
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Repo {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "github-bridge-pull-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let mock = MockHost::install().with_capabilities(&["project.read", "vcs.read", "storage", "process:git"]);
        mock.set_project_root(root.to_str());
        let cwd = root.clone();
        mock.on_process("git", move |args, _| {
            let out = Command::new("git")
                .current_dir(&cwd)
                .env("GIT_CONFIG_GLOBAL", cwd.join("no-global-config"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("LC_ALL", "C")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .args(["-c", "user.name=Bridge Test", "-c", "user.email=test@example.org"])
                .args(args)
                .output().unwrap();
            Ok(ProcessOutput {
                status: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            })
        });
        let repo = Self { root, project: mock.invocation().project().unwrap(), _host: mock };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.write("notes", "initial");
        repo.write("other", "initial");
        repo.commit("base");
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        run_git_checked(&self.project, args).unwrap().trim().to_owned()
    }

    fn write(&self, file: &str, text: &str) {
        fs::write(self.root.join(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.root.join(file)).unwrap()
    }

    fn commit(&self, name: &str) {
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", name]);
    }

    fn cloud(&self) {
        self.git(&["switch", "-qc", "agent"]);
        self.write("code", "cloud");
        self.commit("from agent");
        self.git(&["update-ref", "refs/gh-bridge/agent", "HEAD"]);
        self.git(&["switch", "-q", "main"]);
    }

    fn set_upstream(&self) {
        self.git(&["remote", "add", "origin", "./unused"]);
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        self.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    }

    fn destination(&self) -> PullDestination {
        PullDestination::capture(&self.project, Lang::En).unwrap()
    }

    fn pull(&self) -> PullOutcome {
        self.destination().integrate(&self.project, "agent", Lang::En).unwrap()
    }
}

#[test]
fn missing_upstream_preserves_published_commit_and_repeat_pull_skips_it() {
    let repo = Repo::new();
    repo.cloud();
    repo.write("local", "published");
    repo.commit("published without -u");
    let published = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", &published]);
    assert!(matches!(repo.pull(), PullOutcome::Integrated { strategy: PullStrategy::CherryPick, .. }));
    assert_eq!(repo.git(&["rev-parse", "HEAD^"]), published);
    assert_eq!(repo.read("code"), "cloud");
    assert!(matches!(repo.pull(), PullOutcome::AlreadyUpToDate));
}

#[test]
fn only_rebase_unpublished_work_with_known_upstream() {
    let repo = Repo::new();
    repo.set_upstream();
    repo.cloud();
    repo.write("local", "edit");
    repo.commit("unpublished");
    assert!(matches!(repo.pull(), PullOutcome::Integrated { strategy: PullStrategy::Rebase, .. }));
    assert_eq!(repo.git(&["rev-parse", "HEAD^"]), repo.git(&["rev-parse", "agent"]));
    assert_eq!(repo.read("local"), "edit");
}

#[test]
fn unrelated_history_stops_before_stash_or_integration() {
    let repo = Repo::new();
    repo.git(&["switch", "--orphan", "unrelated"]);
    repo.write("elsewhere", "other repo");
    repo.commit("unrelated");
    repo.git(&["update-ref", "refs/gh-bridge/agent", "HEAD"]);
    repo.git(&["switch", "main"]);
    let dest = repo.destination();
    repo.write("notes", "mine");
    let err = dest.integrate(&repo.project, "agent", Lang::En).unwrap_err();
    assert!(err.to_string().contains("common ancestor"));
    assert_eq!(dest, repo.destination());
    assert_eq!(repo.read("notes"), "mine");
    assert_eq!(repo.git(&["stash", "list"]), "");
    assert!(!repo.root.join("elsewhere").exists());
}

#[test]
fn changing_branch_even_at_same_commit_or_advancing_head_stops_pull() {
    let repo = Repo::new();
    repo.cloud();
    let dest = repo.destination();
    repo.git(&["switch", "-c", "other"]);
    repo.write("notes", "new");
    assert!(dest.integrate(&repo.project, "agent", Lang::En).is_err());
    repo.git(&["switch", "main"]);
    repo.commit("changed during fetch");
    assert!(dest.integrate(&repo.project, "agent", Lang::En).is_err());
    assert!(!repo.root.join("code").exists());
    assert_eq!(repo.git(&["stash", "list"]), "");
}

#[test]
fn fast_forward_restores_index_and_worktree_without_popping_an_old_backup() {
    let repo = Repo::new();
    repo.cloud();
    repo.write("notes", "old");
    repo.git(&["stash", "push", "-m", "github-bridge-autostash"]);
    let old = repo.git(&["rev-parse", "refs/stash"]);
    repo.write("notes", "staged");
    repo.git(&["add", "notes"]);
    repo.write("notes", "unstaged");
    assert!(matches!(repo.pull(), PullOutcome::Integrated {
        strategy: PullStrategy::FastForward, restore: Restore::Restored, ..
    }));
    assert_eq!(repo.read("notes"), "unstaged");
    assert_eq!(repo.git(&["show", ":notes"]), "staged");
    assert_eq!(repo.git(&["stash", "list", "--format=%H"]), old);
}

#[test]
fn abort_restores_only_the_recorded_stash_even_if_another_entry_is_newer() {
    let repo = Repo::new();
    repo.cloud();
    repo.write("other", "unrelated edits");
    let extra = repo.git(&["stash", "create"]);
    repo.write("other", "initial");
    repo.write("code", "local");
    repo.commit("conflicting change");
    repo.write("notes", "my edit");
    assert!(matches!(repo.pull(), PullOutcome::Conflict { stashed: true, .. }));
    let backup = repo.git(&["rev-parse", "refs/stash"]);
    repo.git(&["stash", "store", "-m", "github-bridge-autostash", &extra]);
    let other = repo.git(&["rev-parse", "refs/stash"]);
    assert_ne!(backup, other);
    assert!(matches!(finish_conflict(&repo.project, "cherry-pick", true).unwrap(), Restore::Restored));
    assert_eq!(repo.read("notes"), "my edit");
    assert_eq!(repo.read("code"), "local");
    assert_eq!(repo.read("other"), "initial");
    assert_eq!(repo.git(&["stash", "list", "--format=%H"]), other);
}

#[test]
fn rebase_continue_restores_only_after_success() {
    let repo = Repo::new();
    repo.set_upstream();
    repo.cloud();
    repo.write("code", "local");
    repo.commit("conflicting change");
    repo.write("notes", "mine");
    assert!(matches!(repo.pull(), PullOutcome::Conflict { stashed: true, .. }));
    assert!(finish_conflict(&repo.project, "rebase", false).is_err());
    assert_eq!(repo.read("notes"), "initial");
    repo.write("code", "resolved");
    repo.git(&["add", "code"]);
    assert!(matches!(finish_conflict(&repo.project, "rebase", false).unwrap(), Restore::Restored));
    assert_eq!(repo.read("notes"), "mine");
    assert_eq!(repo.read("code"), "resolved");
    assert_eq!(repo.git(&["stash", "list"]), "");
}

#[test]
fn missing_backup_never_falls_back_to_the_top_stash() {
    let repo = Repo::new();
    repo.cloud();
    repo.write("other", "do not apply");
    repo.git(&["stash", "push", "-m", "github-bridge-autostash"]);
    let old = repo.git(&["rev-parse", "refs/stash"]);
    repo.write("code", "local");
    repo.commit("conflicting change");
    repo.write("notes", "mine");
    assert!(matches!(repo.pull(), PullOutcome::Conflict { stashed: true, .. }));
    repo.git(&["stash", "drop"]);
    assert!(matches!(finish_conflict(&repo.project, "cherry-pick", true).unwrap(), Restore::Incomplete(_)));
    assert_eq!(repo.read("other"), "initial");
    assert_eq!(repo.git(&["rev-parse", "refs/stash"]), old);
}

#[test]
fn blocked_fast_forward_restores_edits_and_does_not_overwrite_untracked_files() {
    let repo = Repo::new();
    repo.cloud();
    let dest = repo.destination();
    repo.write("notes", "local tracked");
    repo.write("code", "untracked file in the way");
    assert!(dest.integrate(&repo.project, "agent", Lang::En).is_err());
    assert_eq!(dest, repo.destination());
    assert_eq!(repo.read("notes"), "local tracked");
    assert_eq!(repo.read("code"), "untracked file in the way");
    assert_eq!(repo.git(&["stash", "list"]), "");
}

#[test]
fn restore_conflict_reports_incomplete_and_keeps_the_original_backup() {
    let repo = Repo::new();
    repo.git(&["switch", "-c", "agent"]);
    repo.write("notes", "agent changed the same line");
    repo.commit("conflicting edits");
    repo.git(&["update-ref", "refs/gh-bridge/agent", "HEAD"]);
    repo.git(&["switch", "main"]);
    repo.write("notes", "my work");
    assert!(matches!(repo.pull(), PullOutcome::Integrated {
        strategy: PullStrategy::FastForward, restore: Restore::Incomplete(_), ..
    }));
    assert_eq!(repo.git(&["show", "refs/stash:notes"]), "my work");
    assert_eq!(repo.git(&["show", "HEAD:notes"]), "agent changed the same line");
}
