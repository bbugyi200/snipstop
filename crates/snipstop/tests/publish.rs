//! `publish` against throwaway repositories: what is committed, what is pushed, what is held.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

const CATALOG: &str = r##"# Kept comment
version: 1
settings:
  chezmoi: true
snippets:
  # keep-sorted start
  cout: "the command output below"
  fu: "follow up"
  mm: "middle"
  zed: "last"
  # keep-sorted end
scopes:
  sase:
    # keep-sorted start
    bd: "the #{project} bead"
    # keep-sorted end
"##;
const IN_REPO: &str = "home/dot_config/snipstop/snippets.yml";

/// Bryan's setup in miniature: a chezmoi clone with a bare remote, and a second clone.
struct Home {
    /// As Git reports it. On macOS the temporary directory is reached through a link.
    path: PathBuf,
    _dir: TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let home = Self {
            path: fs::canonicalize(dir.path()).unwrap(),
            _dir: dir,
        };
        let path = |name: &str| home.path().join(name);
        for dir in ["bin", ".config/snipstop", ".local/share"] {
            fs::create_dir_all(path(dir)).unwrap();
        }
        fs::write(
            path(".gitconfig"),
            "[user]\n name = Test\n email = test@example.com\n[init]\n defaultBranch = master\n",
        )
        .unwrap();
        symlink(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake/chezmoi"),
            path("bin/chezmoi"),
        )
        .unwrap();

        home.git_in(home.path(), &["init", "--quiet", "--bare", "remote.git"]);
        let other = home.other();
        home.git_in(home.path(), &["clone", "--quiet", "remote.git", "other"]);
        fs::create_dir_all(other.join(IN_REPO).parent().unwrap()).unwrap();
        fs::write(other.join(IN_REPO), CATALOG).unwrap();
        fs::write(other.join("bashrc"), "one\n").unwrap();
        fs::write(other.join("vimrc"), "one\n").unwrap();
        home.git_in(&other, &["add", "."]);
        home.git_in(&other, &["commit", "--quiet", "-m", "start"]);
        home.git_in(&other, &["push", "--quiet", "origin", "master"]);
        home.git_in(
            home.path(),
            &["clone", "--quiet", "remote.git", ".local/share/chezmoi"],
        );
        let applied = home
            .command(&path("bin/chezmoi"))
            .args(["apply", "--force"])
            .arg(home.deployed())
            .status()
            .unwrap();
        assert!(applied.success());
        home
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn repo(&self) -> PathBuf {
        self.path().join(".local/share/chezmoi")
    }

    fn other(&self) -> PathBuf {
        self.path().join("other")
    }

    fn deployed(&self) -> PathBuf {
        self.path().join(".config/snipstop/snippets.yml")
    }

    fn source(&self) -> PathBuf {
        self.repo().join(IN_REPO)
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        let path = format!("{}:/usr/bin:/bin", self.path().join("bin").display());
        command
            .env_clear()
            .env("HOME", self.path())
            .env("PATH", path)
            .stdin(Stdio::null());
        command
    }

    fn snipstop(&self) -> Command {
        self.command(Path::new(env!("CARGO_BIN_EXE_snipstop")))
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = self
            .command(Path::new("git"))
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo(), args)
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn remote_head(&self) -> String {
        self.git_in(&self.path().join("remote.git"), &["rev-parse", "master"])
    }

    fn add(&self, trigger: &str, body: &str) {
        let output = self
            .snipstop()
            .args(["add", trigger, body])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn commit_file(&self, dir: &Path, name: &str, text: &str) {
        fs::write(dir.join(name), text).unwrap();
        self.git_in(dir, &["add", name]);
        self.git_in(dir, &["commit", "--quiet", "-m", &format!("change {name}")]);
    }

    /// Commit `text` over `old` in the catalog of the second clone, and push it.
    fn push_catalog_from_elsewhere(&self, old: &str, text: &str) {
        let path = self.other().join(IN_REPO);
        let before = fs::read_to_string(&path).unwrap();
        assert!(before.contains(old));
        self.commit_file(&self.other(), IN_REPO, &before.replacen(old, text, 1));
        self.git_in(&self.other(), &["push", "--quiet", "origin", "master"]);
    }

    fn hook(&self, name: &str, script: &str) {
        let path = self.repo().join(".git/hooks").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn hide_remote(&self) {
        fs::rename(self.path().join("remote.git"), self.path().join("away")).unwrap();
    }

    fn return_remote(&self) {
        fs::rename(self.path().join("away"), self.path().join("remote.git")).unwrap();
    }

    fn reply(&self, args: &[&str]) -> (i32, Value) {
        parse(
            self.snipstop()
                .args(["--json", "publish"])
                .args(args)
                .output()
                .unwrap(),
        )
    }

    fn published(&self, args: &[&str]) -> Value {
        let (exit, reply) = self.reply(args);
        assert_eq!(
            (exit, &reply["status"], &reply["ok"], &reply["reason"]),
            (0, &json!("published"), &json!(true), &Value::Null),
            "{reply:#}"
        );
        reply
    }

    fn held(&self, args: &[&str], reason: &str) -> Value {
        let (exit, reply) = self.reply(args);
        assert_eq!(
            (exit, &reply["status"], &reply["ok"], &reply["reason"]),
            (1, &json!("held"), &json!(false), &json!(reason)),
            "{reply:#}"
        );
        assert_eq!(reply["pushed"], false);
        reply
    }

    fn nothing_to_do(&self, args: &[&str]) -> Value {
        let (exit, reply) = self.reply(args);
        assert_eq!(
            (exit, &reply["status"]),
            (0, &json!("nothing_to_do")),
            "{reply:#}"
        );
        reply
    }

    fn failed(&self, args: &[&str], kind: &str) {
        let (exit, reply) = self.reply(args);
        assert_eq!(
            (exit, &reply["error"]["kind"]),
            (2, &json!(kind)),
            "{reply:#}"
        );
    }

    /// Everything a refused run has to leave alone.
    fn state(&self) -> (String, String, String, String) {
        (
            self.head(),
            self.git(&["status", "--porcelain", "--branch"]),
            self.git(&["diff", "HEAD"]),
            self.remote_head(),
        )
    }
}

fn parse(output: std::process::Output) -> (i32, Value) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply = serde_json::from_str(&stdout).unwrap_or_else(|error| {
        panic!(
            "{error}\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code().unwrap(), reply)
}

#[test]
fn a_saved_snippet_is_committed_and_pushed_alone() {
    let home = Home::new();
    fs::write(home.repo().join("bashrc"), "staged\n").unwrap();
    home.git(&["add", "bashrc"]);
    fs::write(home.repo().join("vimrc"), "modified\n").unwrap();
    home.add("cpan", "the capture panel");

    let reply = home.published(&["--expect", "cpan"]);
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(reply["pushed"], true);
    assert_eq!(reply["triggers"], json!(["cpan"]));
    assert_eq!(reply["other_triggers"], json!([]));
    assert_eq!(reply["waiting_commit_count"], 0);
    assert_eq!(
        reply["destination"],
        json!(home.path().join("remote").to_str().unwrap())
    );
    assert_eq!(home.remote_head(), home.head());
    assert_eq!(
        home.git(&["log", "-1", "--format=%B"]),
        "chore: Add snippet cpan"
    );
    assert_eq!(
        home.git(&["show", "--format=", "--name-only", "HEAD"]),
        IN_REPO
    );
    assert_eq!(
        home.git(&["status", "--porcelain"]),
        "M  bashrc\n M vimrc",
        "other work is as it was"
    );

    let again = home.nothing_to_do(&["--expect", "cpan"]);
    assert_eq!(again["commit"], reply["commit"]);
    assert_eq!(again["triggers"], json!([]));
}

#[test]
fn the_message_says_what_happened_to_each_snippet() {
    let home = Home::new();
    let run = |args: &[&str]| {
        let output = home.snipstop().args(args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let message = || {
        home.published(&["--no-push"]);
        home.git(&["log", "-1", "--format=%B"])
    };
    run(&["edit", "cout", "--body", "new"]);
    assert_eq!(message(), "chore: Update snippet cout");
    run(&["rm", "cout"]);
    assert_eq!(message(), "chore: Remove snippet cout");
    run(&["mv", "fu", "fup"]);
    assert_eq!(message(), "chore: Add snippet fup; Remove snippet fu");
    run(&["add", "aa", "x"]);
    run(&["add", "bb", "x", "--scope", "sase"]);
    assert_eq!(message(), "chore: Add snippets aa, bb");
    for trigger in ["c1", "c2", "c3"] {
        run(&["add", trigger, "x"]);
    }
    run(&["edit", "aa", "--body", "y"]);
    assert_eq!(
        message(),
        "chore: Update 4 snippets\n\nAdd: c1, c2, c3\nUpdate: aa"
    );
}

#[test]
fn other_edits_in_the_catalog_are_held_until_all_is_given() {
    let home = Home::new();
    home.add("cpan", "x");
    home.add("other", "y");
    let before = home.state();
    let reply = home.held(&["--expect", "cpan"], "other_edits");
    assert_eq!(reply["triggers"], json!(["cpan", "other"]));
    assert_eq!(reply["other_triggers"], json!(["other"]));
    assert_eq!(reply["commit"], Value::Null);
    assert_eq!(home.state(), before);

    let reply = home.published(&["--expect", "cpan", "--expect", "other"]);
    assert_eq!(reply["other_triggers"], json!([]));

    // One of the expected ones is committed already.
    home.add("third", "z");
    home.published(&["--expect", "cpan", "--expect", "third"]);
    assert_eq!(home.remote_head(), home.head());
}

#[test]
fn an_edit_that_is_not_a_snippet_is_never_published_by_itself() {
    let edits = [
        ("# Kept comment", "# My own note"),
        ("version: 1\n", "version: 1\n\n"),
        ("cout: \"the", "cout:   \"the"),
        (
            "  chezmoi: true\n",
            "  chezmoi: true\n  capitalize_aliases: false\n",
        ),
        ("fu: \"follow up\"", "fu: \"follow up\" # why"),
    ];
    for (old, new) in edits {
        for save_too in [false, true] {
            let home = Home::new();
            if save_too {
                home.add("cpan", "x");
            }
            let text = fs::read_to_string(home.source()).unwrap();
            fs::write(home.source(), text.replacen(old, new, 1)).unwrap();
            let before = home.state();
            let expect: &[&str] = if save_too { &["--expect", "cpan"] } else { &[] };
            home.held(expect, "other_edits");
            home.held(&[], "other_edits");
            assert_eq!(home.state(), before, "{new}");

            let reply = home.published(&[expect, &["--all"]].concat());
            assert_eq!(reply["pushed"], true);
            assert_eq!(
                home.git(&["log", "-1", "--format=%s"]),
                "chore: Update snippets.yml"
            );
            assert_eq!(home.git(&["status", "--porcelain"]), "");
        }
    }
}

#[test]
fn waiting_commits_with_other_files_hold_the_push_but_not_the_commit() {
    let home = Home::new();
    home.commit_file(&home.repo(), "bashrc", "two\n");
    home.git(&["commit", "--quiet", "--allow-empty", "-m", "empty"]);
    let remote = home.remote_head();
    let quiet = home.nothing_to_do(&[]);
    assert_eq!(quiet["other_commit_count"], 2, "none of this is snippets");

    home.add("cpan", "x");
    let reply = home.held(&["--expect", "cpan"], "other_commits");
    assert_eq!(reply["other_commit_count"], 2);
    assert_eq!(reply["waiting_commit_count"], 3);
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(home.remote_head(), remote);
    let again = home.held(&["--expect", "cpan"], "other_commits");
    assert_eq!(again["commit"], reply["commit"], "no second commit");

    let reply = home.published(&["--all"]);
    assert_eq!(reply["waiting_commit_count"], 0);
    assert_eq!(home.remote_head(), home.head());
}

#[test]
fn commits_the_remote_got_from_elsewhere_do_not_hold_anything() {
    let home = Home::new();
    home.commit_file(&home.repo(), "bashrc", "two\n");
    let remote = home.path().join("remote.git");
    let repo = home.repo();
    // The remote fetches, because from Git 2.56 a push to its plain path also updates this
    // clone's memory of it.
    home.git_in(
        &remote,
        &["fetch", "--quiet", repo.to_str().unwrap(), "master:master"],
    );
    assert_eq!(home.remote_head(), home.head());
    assert_ne!(home.git(&["rev-parse", "origin/master"]), home.head());
    home.add("cpan", "x");
    assert_eq!(
        home.held(&["--dry-run"], "other_commits")["other_commit_count"],
        1
    );
    home.published(&["--expect", "cpan"]);
}

#[test]
fn all_can_commit_without_pushing_what_else_is_waiting() {
    let home = Home::new();
    home.commit_file(&home.repo(), "bashrc", "two\n");
    home.add("cpan", "x");
    home.add("other", "y");
    let reply = home.published(&["--all", "--no-push"]);
    assert_eq!(reply["pushed"], false);
    assert_eq!(reply["waiting_commit_count"], 2);
    home.held(&[], "other_commits");
}

#[test]
fn a_newer_remote_is_built_upon_and_its_snippets_work_here() {
    let home = Home::new();
    home.push_catalog_from_elsewhere("  zed: \"last\"\n", "  zed: \"last\"\n  zoo: \"far\"\n");
    home.add("cpan", "x");
    fs::write(home.repo().join("untracked"), "mine\n").unwrap();
    let reply = home.published(&["--expect", "cpan"]);
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(reply["apply_error"], Value::Null);
    assert_eq!(home.remote_head(), home.head());
    assert_eq!(
        home.git(&["log", "--format=%s"]),
        format!("chore: Add snippet cpan\nchange {IN_REPO}\nstart")
    );
    let deployed = fs::read_to_string(home.deployed()).unwrap();
    assert!(deployed.contains("zoo") && deployed.contains("cpan"));
}

#[test]
fn a_hand_edited_deployed_file_survives_a_rebase() {
    let home = Home::new();
    home.push_catalog_from_elsewhere("  zed: \"last\"\n", "  zed: \"last\"\n  zoo: \"far\"\n");
    home.add("cpan", "x");
    let edited = fs::read_to_string(home.deployed()).unwrap() + "# mine\n";
    fs::write(home.deployed(), &edited).unwrap();
    let reply = home.published(&["--expect", "cpan"]);
    assert_eq!(reply["pushed"], true);
    let error = reply["apply_error"].as_str().unwrap();
    assert!(error.contains("edited by hand"), "{error}");
    assert_eq!(fs::read_to_string(home.deployed()).unwrap(), edited);
}

#[test]
fn a_newer_remote_waits_while_tracked_files_are_modified() {
    let home = Home::new();
    home.commit_file(&home.other(), "vimrc", "two\n");
    home.git_in(&home.other(), &["push", "--quiet", "origin", "master"]);
    home.add("cpan", "x");
    for staged in [false, true] {
        fs::write(home.repo().join("bashrc"), "mine\n").unwrap();
        if staged {
            home.git(&["add", "bashrc"]);
        }
        let reply = home.held(&["--expect", "cpan"], "remote_ahead");
        assert_eq!(reply["commit"], json!(home.head()));
        assert_eq!(
            fs::read_to_string(home.repo().join("bashrc")).unwrap(),
            "mine\n"
        );
        assert_eq!(home.git(&["stash", "list"]), "");
    }
    home.git(&["checkout", "--quiet", "HEAD", "--", "bashrc"]);
    home.published(&["--expect", "cpan"]);
}

#[test]
fn a_rebase_conflict_leaves_the_repository_as_it_was() {
    let home = Home::new();
    home.push_catalog_from_elsewhere("fu: \"follow up\"", "fu: \"follow through\"");
    let output = home
        .snipstop()
        .args(["edit", "fu", "--body", "follow along"])
        .output()
        .unwrap();
    assert!(output.status.success());
    home.published(&["--no-push"]);
    home.git(&["fetch", "--quiet"]);
    let before = home.state();
    let reply = home.held(&[], "rebase_conflict");
    assert!(reply["git_output"].is_string());
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(home.state(), before);
    assert!(!home.repo().join(".git/rebase-merge").exists());
    assert_eq!(home.git(&["branch", "--show-current"]), "master");
}

#[test]
fn edits_that_combine_into_a_broken_catalog_are_not_pushed() {
    let home = Home::new();
    // The same trigger, far enough apart that Git sees no conflict.
    home.push_catalog_from_elsewhere("  cout:", "  zoo: \"theirs\"\n  cout:");
    home.add("zoo", "mine");
    home.published(&["--no-push"]);
    home.git(&["fetch", "--quiet"]);
    let before = home.state();
    let reply = home.held(&[], "rebase_conflict");
    let output = reply["git_output"].as_str().unwrap();
    assert!(output.contains("zoo"), "{output}");
    assert_eq!(home.state(), before);
}

#[test]
fn a_failing_hook_stops_the_commit_and_its_words_are_kept() {
    let home = Home::new();
    home.hook("pre-commit", "echo 'lint: no' >&2; exit 1");
    home.add("cpan", "x");
    let before = home.state();
    let reply = home.held(&["--expect", "cpan"], "commit_failed");
    assert_eq!(reply["git_output"], "lint: no");
    assert_eq!(reply["commit"], Value::Null);
    assert_eq!(home.state(), before);

    fs::remove_file(home.repo().join(".git/hooks/pre-commit")).unwrap();
    home.published(&["--expect", "cpan"]);
}

#[test]
fn a_file_added_by_a_hook_holds_the_push() {
    let home = Home::new();
    home.hook("pre-commit", "echo two >bashrc; git add bashrc");
    home.add("cpan", "x");
    let remote = home.remote_head();
    let reply = home.held(&["--expect", "cpan"], "hook_added_files");
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(reply["other_commit_count"], 1);
    home.held(&["--expect", "cpan"], "other_commits");
    assert_eq!(home.remote_head(), remote);
}

#[test]
fn a_catalog_that_changes_during_the_commit_is_taken_back() {
    let home = Home::new();
    home.hook(
        "pre-commit",
        &format!("cp ~/next {IN_REPO}; git add {IN_REPO}"),
    );
    home.add("cpan", "x");
    let saved = fs::read_to_string(home.source()).unwrap();
    let next = saved.replace("# Kept comment", "# Slipped in");
    fs::write(home.path().join("next"), &next).unwrap();
    let before = home.head();
    let reply = home.held(&["--expect", "cpan"], "other_edits");
    assert_eq!(reply["commit"], Value::Null);
    assert_eq!(home.head(), before);
    assert_eq!(fs::read_to_string(home.source()).unwrap(), next);

    // One more snippet is as good as any, unless only certain ones were expected.
    fs::write(home.source(), &saved).unwrap();
    let next = saved.replace("  zed: \"last\"\n", "  zed: \"last\"\n  zoo: \"far\"\n");
    fs::write(home.path().join("next"), &next).unwrap();
    let reply = home.held(&["--expect", "cpan"], "other_edits");
    assert_eq!(reply["other_triggers"], json!(["zoo"]));
    assert_eq!(home.head(), before);
    fs::write(home.source(), &saved).unwrap();
    home.published(&[]);
    assert_eq!(home.remote_head(), home.head());
}

#[test]
fn a_backlog_from_an_unreachable_remote_clears_by_itself() {
    let home = Home::new();
    home.hide_remote();
    for (index, trigger) in ["one", "two", "three"].iter().enumerate() {
        home.add(trigger, "x");
        let reply = home.held(&["--expect", trigger], "unreachable");
        assert_eq!(reply["commit"], json!(home.head()));
        assert_eq!(reply["waiting_commit_count"], index + 1);
        assert!(reply["git_output"].is_string());
    }
    home.return_remote();
    let reply = home.published(&[]);
    assert_eq!(reply["triggers"], json!([]));
    assert_eq!(home.remote_head(), home.head());
    assert_eq!(
        home.git(&["rev-list", "--count", "HEAD"]),
        "4",
        "one commit per snippet"
    );
}

#[test]
fn a_push_the_remote_refuses_says_so() {
    let home = Home::new();
    let hook = home.path().join("remote.git/hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho 'branch is protected' >&2\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    home.add("cpan", "x");
    let reply = home.held(&["--expect", "cpan"], "push_rejected");
    let output = reply["git_output"].as_str().unwrap();
    assert!(output.contains("branch is protected"), "{output}");
}

#[test]
fn runs_at_the_same_time_take_turns() {
    let home = Home::new();
    home.hook("pre-commit", "sleep 0.3");
    home.add("cpan", "x");
    let start = || {
        home.snipstop()
            .args(["--json", "publish", "--expect", "cpan"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let runs = [start(), start(), start()];
    let mut statuses: Vec<String> = runs
        .into_iter()
        .map(|run| {
            let (exit, reply) = parse(run.wait_with_output().unwrap());
            assert_eq!(exit, 0, "{reply}");
            reply["status"].as_str().unwrap().to_string()
        })
        .collect();
    statuses.sort();
    assert_eq!(statuses, ["nothing_to_do", "nothing_to_do", "published"]);
    assert_eq!(home.git(&["rev-list", "--count", "HEAD"]), "2");
}

#[test]
fn a_run_that_starts_during_the_rebase_of_another_waits_for_it() {
    let home = Home::new();
    home.commit_file(&home.other(), "vimrc", "two\n");
    home.git_in(&home.other(), &["push", "--quiet", "origin", "master"]);
    home.add("cpan", "x");
    home.hook("post-checkout", "sleep 0.5");
    let mut first = home.snipstop().arg("publish").spawn().unwrap();
    while !home.repo().join(".git/rebase-merge").exists() {
        assert!(first.try_wait().unwrap().is_none(), "it never rebased");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    home.nothing_to_do(&["--expect", "cpan"]);
    assert!(first.wait().unwrap().success());
    assert_eq!(home.remote_head(), home.head());
}

#[test]
fn an_unfinished_operation_or_detached_head_is_left_alone() {
    let home = Home::new();
    home.add("cpan", "x");
    home.git(&["checkout", "--quiet", "--detach"]);
    let before = home.state();
    home.held(&[], "repo_busy");
    home.held(&["--dry-run"], "repo_busy");
    assert_eq!(home.state(), before);
    home.git(&["checkout", "--quiet", "master"]);

    for marker in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "rebase-merge"] {
        let path = home.repo().join(".git").join(marker);
        if marker == "rebase-merge" {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, home.head()).unwrap();
        }
        home.held(&[], "repo_busy");
        let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
    }

    // Another Git command is halfway through writing the index.
    let index_lock = home.repo().join(".git/index.lock");
    fs::write(&index_lock, "").unwrap();
    home.held(&[], "repo_busy");
    fs::remove_file(index_lock).unwrap();
    home.published(&[]);
}

#[test]
fn a_dry_run_changes_and_contacts_nothing() {
    let home = Home::new();
    let git_files = || {
        let mut files: Vec<_> = fs::read_dir(home.repo().join(".git"))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (entry.path(), entry.metadata().unwrap().modified().unwrap())
            })
            .collect();
        files.sort();
        files
    };
    home.hide_remote();
    let before = git_files();
    let reply = home.nothing_to_do(&["--dry-run"]);
    assert_eq!(reply["dry_run"], true);
    assert!(reply["destination"].as_str().unwrap().ends_with("remote"));

    home.add("cpan", "x");
    let reply = home.published(&["--dry-run", "--expect", "cpan"]);
    assert_eq!(reply["commit"], Value::Null);
    assert_eq!(reply["pushed"], false);
    assert_eq!(reply["triggers"], json!(["cpan"]));
    let reply = home.held(&["--dry-run", "--expect", "fu"], "other_edits");
    assert_eq!(reply["other_triggers"], json!(["cpan"]));
    assert_eq!(git_files(), before);
}

#[test]
fn without_a_remote_branch_the_commit_still_happens() {
    let home = Home::new();
    home.git(&["checkout", "--quiet", "-b", "side"]);
    home.add("cpan", "x");
    let reply = home.held(&[], "no_upstream");
    assert_eq!(reply["commit"], json!(home.head()));
    assert_eq!(reply["destination"], Value::Null);
    home.add("two", "x");
    home.published(&["--no-push"]);
    home.git(&["branch", "--quiet", "--set-upstream-to=master"]);
    home.held(&[], "no_upstream");
}

#[test]
fn a_catalog_outside_git_or_never_committed_is_not_published_by_itself() {
    let home = Home::new();
    let plain = home.path().join("plain.yml");
    fs::write(&plain, CATALOG.replace("true", "false")).unwrap();
    home.failed(&["--config", plain.to_str().unwrap()], "not_in_repo");

    let tracked = home.other().join("new.yml");
    fs::write(&tracked, CATALOG.replace("true", "false")).unwrap();
    let args = ["--config", tracked.to_str().unwrap()];
    home.held(&args, "other_edits");
    assert_eq!(
        home.git_in(&home.other(), &["status", "--porcelain"]),
        "?? new.yml"
    );
    home.published(&[&args[..], &["--all"]].concat());
    assert_eq!(
        home.git_in(&home.other(), &["log", "-1", "--format=%s"]),
        "chore: Add new.yml"
    );
}

#[test]
fn ssh_never_prompts_or_leaves_a_connection_behind() {
    let home = Home::new();
    let log = home.path().join("ssh-log");
    let ssh = home.path().join("bin/my ssh");
    fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$GIT_TERMINAL_PROMPT $*\" >>{}\necho 'no route' >&2\nexit 255\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
    home.git(&[
        "remote",
        "set-url",
        "origin",
        "git@github.com:someone/dotfiles.git",
    ]);
    home.git(&[
        "config",
        "core.sshCommand",
        &format!("'{}' -i key", ssh.display()),
    ]);
    home.add("cpan", "x");
    let reply = home.held(&["--expect", "cpan"], "unreachable");
    assert_eq!(reply["destination"], "someone/dotfiles");
    assert_eq!(reply["detail"], "could not reach someone/dotfiles");
    let output = reply["git_output"].as_str().unwrap();
    assert!(output.contains("no route"), "{output}");
    let calls = fs::read_to_string(log).unwrap();
    for part in [
        "0 -i key",
        "BatchMode=yes",
        "ConnectTimeout=",
        "ControlMaster=no",
        "git@github.com",
    ] {
        assert!(calls.contains(part), "{part}: {calls}");
    }
}

#[test]
fn a_run_started_inside_a_git_hook_still_finds_its_own_repository() {
    let home = Home::new();
    home.add("cpan", "x");
    let output = home
        .snipstop()
        .args(["--json", "publish"])
        .env("GIT_DIR", home.other().join(".git"))
        .env("GIT_INDEX_FILE", home.other().join(".git/index"))
        .output()
        .unwrap();
    let (exit, reply) = parse(output);
    assert_eq!((exit, &reply["pushed"]), (0, &json!(true)), "{reply}");
    assert_eq!(home.remote_head(), home.head());
}

#[test]
fn people_get_one_line_and_a_way_out() {
    let home = Home::new();
    home.add("cpan", "x");
    home.add("other", "y");
    let output = home
        .snipstop()
        .args(["publish", "--expect", "cpan"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "held: snippets.yml has other edits: other\n\
         review them, then run `snipstop publish --all` to include them\n"
    );
    let output = home.snipstop().arg("publish").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.starts_with("snippets.yml is committed and pushed to "),
        "{stdout}"
    );
}
