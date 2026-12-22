//! Committing the catalog on its own, and pushing it only when nothing else would go along.
//!
//! [`publish`] is safe to repeat. A run that is held or fails leaves the repository so that
//! the next one picks up where it stopped. It never prompts, and every Git call has a time
//! limit.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::authoring::CatalogSource;
use crate::catalog::SnippetScope;
use crate::config::ConfigFile;
use crate::process::{run_limited, LimitedOutput};
use crate::yaml_edit::{listed_triggers, preview_delete_text, preview_upsert_text, EditError};

/// Longest a run may spend on the network, hooks, and rebasing. The rest is quick.
const TOTAL_LIMIT: Duration = Duration::from_secs(75);
const LOCAL_LIMIT: Duration = Duration::from_secs(15);
/// Commits and rebases can run hooks.
const HOOK_LIMIT: Duration = Duration::from_secs(30);
const NETWORK_LIMIT: Duration = Duration::from_secs(25);
const LOCK_WAIT: Duration = Duration::from_secs(30);

/// Added to the configured SSH command. No prompts, no connection that outlives the call,
/// and a stalled one gives up by itself even if nothing is left to stop it.
const SSH_OPTIONS: &str = " -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=5 \
                           -o ServerAliveCountMax=3 -o ControlMaster=no";

/// Variables that would point Git at another repository, as they do inside a Git hook.
const REPOSITORY_ENV: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// Files and directories in a Git directory that mean another operation is unfinished.
const UNFINISHED: [(&str, &str); 6] = [
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase"),
    ("MERGE_HEAD", "a merge"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("BISECT_LOG", "a bisect"),
];

/// What a run may commit and push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishOptions {
    /// When not empty, the only triggers that may have changed since the last commit. One
    /// that is committed already is fine.
    pub expect: Vec<String>,
    /// Commit the catalog as it is, and push every waiting commit.
    pub all: bool,
    pub push: bool,
    /// Report what would happen from local facts, changing and contacting nothing.
    pub dry_run: bool,
}

impl Default for PublishOptions {
    fn default() -> Self {
        Self {
            expect: Vec::new(),
            all: false,
            push: true,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishStatus {
    /// The catalog is committed and, unless pushing was turned off, pushed.
    Published,
    /// Something is waiting, and `reason` says why.
    Held,
    /// This clone knows of no catalog change that still has to be published.
    NothingToDo,
}

/// Why a run stopped early. Every one of them can be cleared and the command repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    /// No branch is checked out, or another Git operation or publish is unfinished.
    RepoBusy,
    /// The catalog has changes besides the expected snippets.
    OtherEdits,
    /// `git commit` failed, usually in a hook.
    CommitFailed,
    /// A hook put more files into the commit.
    HookAddedFiles,
    /// The branch has nowhere to go.
    NoUpstream,
    /// Commits that touch other files are waiting to be pushed too.
    OtherCommits,
    Unreachable,
    /// The remote has newer commits, and the working tree is not clean enough to add them.
    RemoteAhead,
    /// The remote's newer commits do not combine with the waiting ones.
    RebaseConflict,
    /// The remote was reached and refused the push.
    PushRejected,
}

/// What a run did, or for a dry run would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishReport {
    pub status: PublishStatus,
    pub reason: Option<HoldReason>,
    /// One plain sentence.
    pub detail: String,
    /// Git's own words when it failed.
    pub git_output: Option<String>,
    /// Where pushes go: `owner/name` on GitHub.
    pub destination: Option<String>,
    pub repo_path: PathBuf,
    /// Newest commit of the catalog, or `None` while the catalog has uncommitted changes.
    pub commit: Option<String>,
    pub pushed: bool,
    /// Snippets with changes that were not committed when the run started.
    pub triggers: Vec<String>,
    /// Those of `triggers` that were not expected, when `expect` says which are.
    pub other_triggers: Vec<String>,
    /// Commits still waiting to be pushed, as far as this clone knows.
    pub waiting_commit_count: usize,
    /// Those of the waiting commits that hold anything besides the catalog.
    pub other_commit_count: usize,
    /// Why snippets that came from the remote are not in use here yet.
    pub apply_error: Option<String>,
}

/// Failures that repeating the command would not fix.
#[derive(Debug, Error)]
pub enum PublishError {
    #[error(transparent)]
    Catalog(#[from] EditError),
    #[error("{path} is not in a Git repository, so there is nowhere to publish it")]
    NotInRepo { path: PathBuf },
    #[error("git is not installed")]
    GitMissing,
    #[error("git failed: {0}")]
    Git(String),
    #[error(
        "git could not undo a failed rebase in {repo}: {detail}. \
         Run `git rebase --abort` there"
    )]
    RebaseStuck { repo: PathBuf, detail: String },
}

/// Commit the catalog behind the deployed `config_path`, then push it.
pub fn publish(
    config_path: &Path,
    options: &PublishOptions,
) -> Result<PublishReport, PublishError> {
    let source = CatalogSource::read(config_path)?;
    let repo = Repo::containing(&source.target.write_path)?;
    let mut run = Run {
        report: PublishReport {
            status: PublishStatus::NothingToDo,
            reason: None,
            detail: String::new(),
            git_output: None,
            destination: None,
            repo_path: repo.root.clone(),
            commit: None,
            pushed: false,
            triggers: Vec::new(),
            other_triggers: Vec::new(),
            waiting_commit_count: 0,
            other_commit_count: 0,
            apply_error: None,
        },
        repo,
        source,
        config_path,
        options,
        upstream: None,
        waiting: Vec::new(),
        head: String::new(),
        uncommitted: true,
    };
    match run.publish() {
        Ok(()) => {}
        Err(Stop::Fail(error)) => return Err(error),
        Err(Stop::Hold(hold)) => {
            run.report.status = PublishStatus::Held;
            run.report.reason = Some(hold.reason);
            run.report.detail = hold.detail;
            run.report.git_output = hold.git_output;
        }
    }
    if !run.uncommitted {
        run.report.commit = run.repo.newest_catalog_commit()?;
    }
    Ok(run.report)
}

/// A reason to end the run before its last step.
enum Stop {
    Hold(Box<Hold>),
    Fail(PublishError),
}

struct Hold {
    reason: HoldReason,
    detail: String,
    git_output: Option<String>,
}

impl Stop {
    fn hold(reason: HoldReason, detail: impl Into<String>) -> Self {
        Self::Hold(Box::new(Hold {
            reason,
            detail: detail.into(),
            git_output: None,
        }))
    }

    fn hold_with(reason: HoldReason, detail: impl Into<String>, failure: &GitFailure) -> Self {
        Self::Hold(Box::new(Hold {
            reason,
            detail: detail.into(),
            git_output: Some(failure.to_string()),
        }))
    }
}

impl<E: Into<PublishError>> From<E> for Stop {
    fn from(error: E) -> Self {
        Self::Fail(error.into())
    }
}

struct Run<'a> {
    repo: Repo,
    source: CatalogSource,
    config_path: &'a Path,
    options: &'a PublishOptions,
    upstream: Option<Upstream>,
    /// The commits between the remote branch and `head`, which is what a push would send.
    waiting: Vec<WaitingCommit>,
    head: String,
    uncommitted: bool,
    report: PublishReport,
}

impl Run<'_> {
    fn publish(&mut self) -> Result<(), Stop> {
        let _lock = if self.options.dry_run {
            None
        } else {
            let lock = self.repo.lock()?;
            // The run that had the lock can have changed the file.
            self.source = CatalogSource::read(self.config_path)?;
            Some(lock)
        };
        let branch = self.repo.branch()?;
        if let Some(branch) = &branch {
            self.upstream = self.repo.upstream(branch)?;
        }
        if let Some(upstream) = &self.upstream {
            self.report.destination = Some(upstream.destination.clone());
        }
        self.count_waiting()?;
        if let Some(operation) = self.repo.unfinished_operation() {
            return Err(Stop::hold(
                HoldReason::RepoBusy,
                format!("{operation} is unfinished in {}", self.repo.root.display()),
            ));
        }
        if branch.is_none() {
            return Err(Stop::hold(
                HoldReason::RepoBusy,
                format!("no branch is checked out in {}", self.repo.root.display()),
            ));
        }

        let edit = self.uncommitted_edit()?;
        self.uncommitted = edit.is_some();
        if let (Some(edit), false) = (&edit, self.options.dry_run) {
            self.commit(edit)?;
            self.uncommitted = false;
            self.count_waiting()?;
        }

        let to_push = if self.options.all {
            !self.waiting.is_empty()
        } else {
            self.waiting.iter().any(|commit| commit.has_catalog)
        };
        if self.options.push && (edit.is_some() || to_push || self.upstream.is_none()) {
            return self.push();
        }
        if edit.is_some() {
            self.succeed(if self.options.dry_run {
                format!("{} would be committed", self.repo.file_name())
            } else {
                format!("{} is committed and not pushed", self.repo.file_name())
            });
        } else {
            self.report.detail = if to_push {
                format!("{} is already committed", self.repo.file_name())
            } else {
                format!("{} has nothing new to publish", self.repo.file_name())
            };
        }
        Ok(())
    }

    fn succeed(&mut self, detail: String) {
        self.report.status = PublishStatus::Published;
        self.report.detail = detail;
    }

    fn count_waiting(&mut self) -> Result<(), PublishError> {
        self.head = self.repo.resolve("HEAD")?.unwrap_or_default();
        self.waiting = match &self.upstream {
            Some(upstream) if self.repo.resolve(&upstream.tracking)?.is_some() => self
                .repo
                .commits(&format!("{}..{}", upstream.tracking, self.head))?,
            _ => Vec::new(),
        };
        self.report.waiting_commit_count = self.waiting.len();
        self.report.other_commit_count = self
            .waiting
            .iter()
            .filter(|commit| !commit.is_catalog_only())
            .count();
        Ok(())
    }

    /// The change to commit, or `None` when the last commit has the catalog as it is.
    fn uncommitted_edit(&mut self) -> Result<Option<Edit>, Stop> {
        let committed = self.repo.committed_catalog("HEAD")?;
        if committed.as_deref() == Some(&self.source.text) {
            return Ok(None);
        }
        let change = CatalogChange::between(committed.as_deref().unwrap_or(""), &self.source.text);
        self.report.triggers = change.triggers();
        self.report.other_triggers = self.unexpected(&change);
        if committed.is_none() && !self.options.all {
            return Err(Stop::hold(
                HoldReason::OtherEdits,
                format!("{} was never committed", self.repo.file_name()),
            ));
        }
        self.require_only_expected(&change)?;
        let file = self.repo.file_name();
        Ok(Some(Edit {
            is_new_file: committed.is_none(),
            message: match committed {
                Some(_) => change.commit_message(&file),
                None => format!("chore: Add {file}"),
            },
        }))
    }

    /// Changed triggers that were not expected. Without expectations, none is a surprise.
    fn unexpected(&self, change: &CatalogChange) -> Vec<String> {
        let mut triggers = change.triggers();
        triggers
            .retain(|name| !self.options.expect.is_empty() && !self.options.expect.contains(name));
        triggers
    }

    fn require_only_expected(&self, change: &CatalogChange) -> Result<(), Stop> {
        if self.options.all {
            return Ok(());
        }
        let file = self.repo.file_name();
        let others = self.unexpected(change);
        if !others.is_empty() {
            return Err(Stop::hold(
                HoldReason::OtherEdits,
                format!("{file} has other edits: {}", others.join(", ")),
            ));
        }
        if !change.is_exact {
            return Err(Stop::hold(
                HoldReason::OtherEdits,
                format!("{file} has edits besides its snippets"),
            ));
        }
        Ok(())
    }

    fn commit(&mut self, edit: &Edit) -> Result<(), Stop> {
        let before = self.repo.resolve("HEAD")?;
        let pathspec = self.repo.pathspec();
        if edit.is_new_file {
            self.repo
                .read(["add", "--intent-to-add", "--", &pathspec])?;
        }
        let committed = self.repo.run(
            [
                "commit",
                "--quiet",
                "--only",
                "--message",
                &edit.message,
                "--",
                &pathspec,
            ],
            self.repo.within_total(HOOK_LIMIT),
        )?;
        if let Err(failure) = committed {
            if edit.is_new_file {
                let _ = self
                    .repo
                    .run(["reset", "--quiet", "--", &pathspec], LOCAL_LIMIT)?;
            }
            return Err(if self.repo.git_dir.join("index.lock").exists() {
                Stop::hold_with(
                    HoldReason::RepoBusy,
                    format!("another Git command is using {}", self.repo.root.display()),
                    &failure,
                )
            } else {
                Stop::hold_with(HoldReason::CommitFailed, "git commit failed", &failure)
            });
        }

        let Some(before) = before else {
            return Ok(());
        };
        let made = self.repo.commits(&format!("{before}..HEAD"))?;
        if made.iter().any(|commit| !commit.is_catalog_only()) {
            self.uncommitted = false;
            self.count_waiting()?;
            return Err(Stop::hold(
                HoldReason::HookAddedFiles,
                "a Git hook added other files to the commit",
            ));
        }
        self.require_the_commit_examined(&before)
    }

    /// Take the commit back if the file changed between the check and the commit.
    fn require_the_commit_examined(&mut self, before: &str) -> Result<(), Stop> {
        let committed = self.repo.committed_catalog("HEAD")?.unwrap_or_default();
        if committed == self.source.text {
            return Ok(());
        }
        let parent = self.repo.committed_catalog(before)?.unwrap_or_default();
        let change = CatalogChange::between(&parent, &committed);
        let Err(stop) = self.require_only_expected(&change) else {
            return Ok(());
        };
        self.report.triggers = change.triggers();
        self.report.other_triggers = self.unexpected(&change);
        let after = self.repo.resolve("HEAD")?.unwrap_or_default();
        // Only the branch moves, and only from the commit made above. The files stay.
        self.repo.read([
            "update-ref",
            "-m",
            "snipstop publish: undo",
            "HEAD",
            before,
            &after,
        ])?;
        Err(stop)
    }

    fn push(&mut self) -> Result<(), Stop> {
        let no_upstream = |branch_state: &str| {
            Stop::hold(
                HoldReason::NoUpstream,
                format!("the checked-out branch {branch_state}"),
            )
        };
        let Some(upstream) = self.upstream.clone() else {
            return Err(no_upstream("has no remote branch to push to"));
        };
        let is_known = |run: &Self| run.repo.resolve(&upstream.tracking);
        let mut fetch_failure = None;
        if !self.options.dry_run && (is_known(self)?.is_none() || self.has_other_commits()) {
            // What this clone remembers of the remote can be out of date.
            fetch_failure = self.repo.fetch(&upstream)?.err();
            self.count_waiting()?;
        }
        if is_known(self)?.is_none() {
            return Err(match fetch_failure {
                Some(failure) => upstream.hold_unreachable(&failure),
                None => no_upstream("is not known to exist on the remote"),
            });
        }
        self.require_no_other_commits()?;
        if self.options.dry_run {
            self.succeed(format!(
                "{} would be published to {}",
                self.repo.file_name(),
                upstream.destination
            ));
            return Ok(());
        }

        let mut rebased = false;
        while !self.waiting.is_empty() {
            let Err(failure) = self.repo.push(&upstream, &self.head)? else {
                self.waiting.clear();
                break;
            };
            if failure.timed_out {
                return Err(upstream.hold_unreachable(&failure));
            }
            if let Err(failure) = self.repo.fetch(&upstream)? {
                return Err(upstream.hold_unreachable(&failure));
            }
            if self.repo.commits_behind(&upstream)? == 0 {
                return Err(Stop::hold_with(
                    HoldReason::PushRejected,
                    format!("{} refused the push", upstream.destination),
                    &failure,
                ));
            }
            if rebased {
                return Err(Stop::hold(
                    HoldReason::RemoteAhead,
                    format!("{} changed again just now", upstream.destination),
                ));
            }
            self.rebase(&upstream)?;
            rebased = true;
            self.count_waiting()?;
            self.require_no_other_commits()?;
        }
        self.report.pushed = true;
        self.report.waiting_commit_count = 0;
        self.report.other_commit_count = 0;
        self.succeed(format!(
            "{} is committed and pushed to {}",
            self.repo.file_name(),
            upstream.destination
        ));
        Ok(())
    }

    fn has_other_commits(&self) -> bool {
        !self.options.all && self.report.other_commit_count > 0
    }

    fn require_no_other_commits(&self) -> Result<(), Stop> {
        if !self.has_other_commits() {
            return Ok(());
        }
        let (count, noun, verb) = match self.report.other_commit_count {
            1 => (1, "commit", "is"),
            count => (count, "commits", "are"),
        };
        Err(Stop::hold(
            HoldReason::OtherCommits,
            format!("{count} other {noun} {verb} waiting to be pushed"),
        ))
    }

    /// Move the waiting commits onto the remote's newer ones, or leave everything as it was.
    fn rebase(&mut self, upstream: &Upstream) -> Result<(), Stop> {
        let ahead = |but: &str| {
            Stop::hold(
                HoldReason::RemoteAhead,
                format!("{} has newer commits, and {but}", upstream.destination),
            )
        };
        if self.waiting.iter().any(|commit| commit.is_merge) {
            return Err(ahead("a merge commit is waiting here"));
        }
        if self.repo.has_modified_files()? {
            return Err(ahead("there are uncommitted changes here"));
        }

        let conflict = format!(
            "could not combine the commits waiting here with newer ones on {}",
            upstream.destination
        );
        let rebased = self.repo.run(
            ["rebase", "--quiet", "--no-autostash", &upstream.tracking],
            self.repo.within_total(HOOK_LIMIT),
        )?;
        if let Err(failure) = rebased {
            self.repo.abort_rebase(&self.head)?;
            return Err(Stop::hold_with(
                HoldReason::RebaseConflict,
                conflict,
                &failure,
            ));
        }

        // Two clean edits can still combine into a broken file, such as one trigger twice.
        match CatalogSource::read(self.config_path) {
            Ok(source) => {
                if source.text != self.source.text {
                    self.report.apply_error = source.deploy().err().map(|error| error.to_string());
                }
                self.source = source;
                Ok(())
            }
            Err(error) => {
                // `--keep` refuses rather than lose a change made since the check above.
                self.repo.read(["reset", "--quiet", "--keep", &self.head])?;
                Err(Stop::Hold(Box::new(Hold {
                    reason: HoldReason::RebaseConflict,
                    detail: conflict,
                    git_output: Some(error.to_string()),
                })))
            }
        }
    }
}

/// A catalog change that is ready to be committed.
struct Edit {
    message: String,
    is_new_file: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ChangeKind {
    Add,
    Update,
    Remove,
}

#[derive(Debug, PartialEq, Eq)]
struct EntryChange {
    kind: ChangeKind,
    scope: SnippetScope,
    trigger: String,
}

/// How one version of the catalog became another.
#[derive(Debug, PartialEq, Eq)]
struct CatalogChange {
    entries: Vec<EntryChange>,
    /// Making the same changes with snipstop's own editor gives the same bytes, so
    /// `entries` is all there is.
    is_exact: bool,
}

impl CatalogChange {
    fn between(before: &str, after: &str) -> Self {
        let (Ok(old), Ok(new)) = (
            ConfigFile::from_yaml_str(before),
            ConfigFile::from_yaml_str(after),
        ) else {
            return Self {
                entries: Vec::new(),
                is_exact: false,
            };
        };

        let names: BTreeSet<&String> = old.scopes.keys().chain(new.scopes.keys()).collect();
        let scopes = std::iter::once(SnippetScope::Global)
            .chain(names.into_iter().cloned().map(SnippetScope::Named));
        let mut removed = Vec::new();
        let mut written = Vec::new();
        for scope in scopes {
            let stored = |config: &ConfigFile, trigger: &str| {
                config
                    .section(&scope)
                    .and_then(|all| all.get(trigger))
                    .cloned()
            };
            let change = |kind, trigger: &String| EntryChange {
                kind,
                scope: scope.clone(),
                trigger: trigger.clone(),
            };
            for trigger in old.section(&scope).into_iter().flat_map(|all| all.keys()) {
                if stored(&new, trigger).is_none() {
                    removed.push(change(ChangeKind::Remove, trigger));
                }
            }
            // An unsorted section gets new entries at its end, so their order matters.
            let listed = listed_triggers(after, &scope);
            let mut triggers: Vec<&String> = new
                .section(&scope)
                .into_iter()
                .flat_map(|all| all.keys())
                .filter(|trigger| stored(&old, trigger) != stored(&new, trigger))
                .collect();
            triggers.sort_by_key(|trigger| listed.iter().position(|name| name == *trigger));
            for trigger in triggers {
                let is_new = stored(&old, trigger).is_none();
                let kind = if is_new {
                    ChangeKind::Add
                } else {
                    ChangeKind::Update
                };
                written.push(change(kind, trigger));
            }
        }

        let replay = |changes: [&[EntryChange]; 2]| {
            let mut text = before.to_string();
            for change in changes.into_iter().flatten() {
                let EntryChange { scope, trigger, .. } = change;
                text = match new.section(scope).and_then(|all| all.get(trigger)) {
                    Some(spec) => preview_upsert_text(&text, scope, trigger, spec),
                    None => preview_delete_text(&text, scope, trigger).ok()?,
                };
            }
            Some(text)
        };
        // Blank lines around an entry can depend on which came first.
        let is_exact = [[&removed[..], &written], [&written, &removed]]
            .into_iter()
            .any(|order| replay(order).as_deref() == Some(after));
        removed.append(&mut written);
        Self {
            entries: removed,
            is_exact,
        }
    }

    fn triggers(&self) -> Vec<String> {
        let names: BTreeSet<&String> = self.entries.iter().map(|entry| &entry.trigger).collect();
        names.into_iter().cloned().collect()
    }

    fn commit_message(&self, file: &str) -> String {
        if !self.is_exact || self.entries.is_empty() {
            return format!("chore: Update {file}");
        }
        let groups: Vec<(&str, Vec<&str>)> = [
            (ChangeKind::Add, "Add"),
            (ChangeKind::Update, "Update"),
            (ChangeKind::Remove, "Remove"),
        ]
        .into_iter()
        .filter_map(|(kind, verb)| {
            let names: BTreeSet<&str> = self
                .entries
                .iter()
                .filter(|entry| entry.kind == kind)
                .map(|entry| entry.trigger.as_str())
                .collect();
            (!names.is_empty()).then(|| (verb, names.into_iter().collect()))
        })
        .collect();

        let count: usize = groups.iter().map(|(_, names)| names.len()).sum();
        if count > 3 {
            let verb = if let [(verb, _)] = &groups[..] {
                verb
            } else {
                "Update"
            };
            let lists: Vec<String> = groups
                .iter()
                .map(|(verb, names)| format!("{verb}: {}", names.join(", ")))
                .collect();
            return format!("chore: {verb} {count} snippets\n\n{}", lists.join("\n"));
        }
        let parts: Vec<String> = groups
            .iter()
            .map(|(verb, names)| {
                let noun = if names.len() == 1 {
                    "snippet"
                } else {
                    "snippets"
                };
                format!("{verb} {noun} {}", names.join(", "))
            })
            .collect();
        format!("chore: {}", parts.join("; "))
    }
}

/// A commit the remote branch does not have, as far as this clone knows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WaitingCommit {
    is_merge: bool,
    has_catalog: bool,
    has_other_files: bool,
}

impl WaitingCommit {
    fn is_catalog_only(&self) -> bool {
        self.has_catalog && !self.has_other_files && !self.is_merge
    }
}

/// The remote branch that the checked-out branch follows.
#[derive(Debug, Clone)]
struct Upstream {
    remote: String,
    /// Its name on the remote, such as `refs/heads/main`.
    branch: String,
    /// This clone's memory of it, such as `refs/remotes/origin/main`.
    tracking: String,
    destination: String,
}

impl Upstream {
    fn hold_unreachable(&self, failure: &GitFailure) -> Stop {
        let detail = format!("could not reach {}", self.destination);
        Stop::hold_with(HoldReason::Unreachable, detail, failure)
    }
}

/// A Git call that ran and failed, or was stopped.
#[derive(Debug)]
struct GitFailure {
    detail: String,
    timed_out: bool,
}

impl std::fmt::Display for GitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl From<GitFailure> for PublishError {
    fn from(failure: GitFailure) -> Self {
        Self::Git(failure.detail)
    }
}

/// The repository that holds the catalog.
#[derive(Debug)]
struct Repo {
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    /// The catalog, relative to `root`, with forward slashes.
    catalog: String,
    deadline: Instant,
}

impl Repo {
    fn containing(catalog: &Path) -> Result<Self, PublishError> {
        // A linked catalog belongs to the repository its link points into.
        let catalog = fs::canonicalize(catalog).map_err(|source| EditError::Io {
            path: catalog.to_path_buf(),
            source,
        })?;
        let not_in_repo = || PublishError::NotInRepo {
            path: catalog.clone(),
        };
        let (Some(dir), Some(name)) = (catalog.parent(), catalog.file_name()) else {
            return Err(not_in_repo());
        };
        if !dir.ancestors().any(|dir| dir.join(".git").exists()) {
            return Err(not_in_repo());
        }
        let mut repo = Self {
            root: dir.to_path_buf(),
            git_dir: PathBuf::new(),
            common_dir: PathBuf::new(),
            catalog: String::new(),
            deadline: Instant::now() + TOTAL_LIMIT,
        };
        let found = repo.read([
            "rev-parse",
            "--show-toplevel",
            "--show-prefix",
            "--absolute-git-dir",
            "--git-common-dir",
        ])?;
        let mut lines = found.lines();
        let mut next = || {
            lines
                .next()
                .ok_or_else(|| PublishError::Git("rev-parse gave no answer".into()))
        };
        let (root, prefix, git_dir, common_dir) = (next()?, next()?, next()?, next()?);
        repo.root = PathBuf::from(root);
        repo.git_dir = PathBuf::from(git_dir);
        repo.common_dir = dir.join(common_dir);
        repo.catalog = format!("{prefix}{}", name.to_string_lossy());
        Ok(repo)
    }

    fn file_name(&self) -> String {
        let name = self.catalog.rsplit('/').next();
        name.unwrap_or(&self.catalog).to_string()
    }

    /// Exactly the catalog, even if its path has characters that Git would expand.
    fn pathspec(&self) -> String {
        format!(":(top,literal){}", self.catalog)
    }

    /// Keep other runs out until the returned file is dropped.
    fn lock(&self) -> Result<File, Stop> {
        let path = self.common_dir.join("snipstop-publish.lock");
        let failed = |source: io::Error| {
            Stop::from(EditError::Io {
                path: path.clone(),
                source,
            })
        };
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(failed)?;
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::Error(error)) => return Err(failed(error)),
                Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(Stop::hold(
                        HoldReason::RepoBusy,
                        "another snipstop publish is still running",
                    ))
                }
            }
        }
    }

    /// Run Git. The outer error means it never ran.
    fn run<S: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = S>,
        limit: Duration,
    ) -> Result<Result<LimitedOutput, GitFailure>, PublishError> {
        self.run_command(self.command(args), limit)
    }

    /// Cut `limit` down to what is left of [`TOTAL_LIMIT`].
    fn within_total(&self, limit: Duration) -> Duration {
        limit.min(self.deadline.saturating_duration_since(Instant::now()))
    }

    fn command<S: AsRef<OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command {
        let mut command = Command::new("git");
        for name in REPOSITORY_ENV {
            command.env_remove(name);
        }
        command
            // Never ask anything, in a terminal or a window.
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_OPTIONAL_LOCKS", "0")
            // Its advice is about a state that is cleaned up by the time anyone reads it.
            .env("GIT_ADVICE", "0")
            .arg("-C")
            .arg(&self.root)
            // Never leave upkeep running, move other branches, or change `git log` output.
            .args(["-c", "gc.auto=0", "-c", "maintenance.auto=false"])
            .args(["-c", "rebase.updateRefs=false"])
            .args(["-c", "log.showSignature=false"])
            .args(args);
        command
    }

    fn run_command(
        &self,
        mut command: Command,
        limit: Duration,
    ) -> Result<Result<LimitedOutput, GitFailure>, PublishError> {
        match run_limited(&mut command, limit) {
            Ok(output) if output.status.success() => Ok(Ok(output)),
            Ok(output) => Ok(Err(GitFailure {
                detail: last_part(&output.failure_detail()),
                timed_out: false,
            })),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(Err(GitFailure {
                detail: error.to_string(),
                timed_out: true,
            })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(PublishError::GitMissing),
            Err(error) => Err(PublishError::Git(error.to_string())),
        }
    }

    /// Output of a quick local call that has no reason to fail.
    fn read<S: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = S>,
    ) -> Result<String, PublishError> {
        Ok(self.run(args, LOCAL_LIMIT)??.stdout)
    }

    /// The commit `name` stands for, if there is one.
    fn resolve(&self, name: &str) -> Result<Option<String>, PublishError> {
        let name = format!("{name}^{{commit}}");
        let found = self.run(["rev-parse", "--verify", "--quiet", &name], LOCAL_LIMIT)?;
        Ok(found.ok().map(|output| output.stdout.trim().to_string()))
    }

    /// The checked-out branch, such as `refs/heads/main`, or `None` when HEAD is detached.
    fn branch(&self) -> Result<Option<String>, PublishError> {
        let found = self.run(["symbolic-ref", "--quiet", "HEAD"], LOCAL_LIMIT)?;
        Ok(found.ok().map(|output| output.stdout.trim().to_string()))
    }

    fn unfinished_operation(&self) -> Option<&'static str> {
        UNFINISHED
            .iter()
            .find(|(name, _)| self.git_dir.join(name).exists())
            .map(|(_, operation)| *operation)
    }

    fn upstream(&self, branch: &str) -> Result<Option<Upstream>, PublishError> {
        let found = self.read([
            "for-each-ref",
            "--format=%(refname)%09%(upstream:remotename)%09%(upstream:remoteref)%09%(upstream)",
            branch,
        ])?;
        let fields = found
            .lines()
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .find(|fields| fields[0] == branch);
        let Some([_, remote, remote_branch, tracking]) = fields.as_deref() else {
            return Ok(None);
        };
        // A branch that follows another local branch has the remote ".".
        if remote.is_empty() || *remote == "." || remote_branch.is_empty() || tracking.is_empty() {
            return Ok(None);
        }
        let url = self.read(["remote", "get-url", "--push", remote])?;
        Ok(Some(Upstream {
            remote: remote.to_string(),
            branch: remote_branch.to_string(),
            tracking: tracking.to_string(),
            destination: destination(url.lines().next().unwrap_or_default()),
        }))
    }

    /// The catalog's text in `commit`, as a checkout would write it.
    fn committed_catalog(&self, commit: &str) -> Result<Option<String>, PublishError> {
        let object = format!("{commit}:{}", self.catalog);
        let exists = self.run(["cat-file", "-e", &object], LOCAL_LIMIT)?;
        if exists.is_err_and(|failure| !failure.timed_out) {
            return Ok(None);
        }
        self.read(["cat-file", "--filters", &object]).map(Some)
    }

    fn newest_catalog_commit(&self) -> Result<Option<String>, PublishError> {
        if self.resolve("HEAD")?.is_none() {
            return Ok(None);
        }
        let found = self.read(["log", "-1", "--format=%H", "--", &self.pathspec()])?;
        Ok(found.lines().next().map(str::to_string))
    }

    fn commits(&self, range: &str) -> Result<Vec<WaitingCommit>, PublishError> {
        let log = self.read([
            "log",
            "-z",
            "--name-only",
            "--no-renames",
            "--no-relative",
            "--ignore-submodules=none",
            "--format=%x01%P",
            range,
            "--",
        ])?;
        Ok(parse_commits(&log, &self.catalog))
    }

    fn commits_behind(&self, upstream: &Upstream) -> Result<usize, PublishError> {
        let range = format!("HEAD..{}", upstream.tracking);
        let count = self.read(["rev-list", "--count", &range, "--"])?;
        count
            .trim()
            .parse()
            .map_err(|_| PublishError::Git(format!("rev-list gave no count: {count:?}")))
    }

    fn has_modified_files(&self) -> Result<bool, PublishError> {
        let status = self.read(["status", "--porcelain", "--untracked-files=no"])?;
        Ok(!status.trim().is_empty())
    }

    fn push(
        &self,
        upstream: &Upstream,
        head: &str,
    ) -> Result<Result<(), GitFailure>, PublishError> {
        // Naming the commit leaves out any that arrive after they were counted.
        let refspec = format!("{head}:{}", upstream.branch);
        self.run_on_network([
            "push",
            "--quiet",
            "--no-follow-tags",
            "--recurse-submodules=no",
            &upstream.remote,
            &refspec,
        ])
    }

    fn fetch(&self, upstream: &Upstream) -> Result<Result<(), GitFailure>, PublishError> {
        self.run_on_network([
            "fetch",
            "--quiet",
            "--no-tags",
            "--recurse-submodules=no",
            &upstream.remote,
            &upstream.branch,
        ])
    }

    fn run_on_network<S: AsRef<OsStr>>(
        &self,
        args: impl IntoIterator<Item = S>,
    ) -> Result<Result<(), GitFailure>, PublishError> {
        let configured = self.run(["config", "--get", "core.sshCommand"], LOCAL_LIMIT)?;
        let ssh = ssh_command(
            std::env::var_os("GIT_SSH_COMMAND"),
            configured.ok().map(|output| output.stdout),
            std::env::var_os("GIT_SSH"),
        );
        let mut command = self.command(args);
        command.env("GIT_SSH_COMMAND", ssh);
        let done = self.run_command(command, self.within_total(NETWORK_LIMIT))?;
        Ok(done.map(|_| ()))
    }

    /// Return to `head` after a rebase that failed, however far it got.
    fn abort_rebase(&self, head: &str) -> Result<(), PublishError> {
        // This runs even when the time for everything else is used up. It fails when the
        // rebase never started, so what counts is where the branch is now.
        let aborted = self.run(["rebase", "--abort"], LOCAL_LIMIT)?;
        if self.unfinished_operation().is_none()
            && self.branch()?.is_some()
            && self.resolve("HEAD")?.as_deref() == Some(head)
        {
            return Ok(());
        }
        Err(PublishError::RebaseStuck {
            repo: self.root.clone(),
            detail: aborted
                .err()
                .map_or_else(|| "it moved the branch".into(), |failure| failure.detail),
        })
    }
}

/// The end of a long message, where the reason for a failure is.
fn last_part(text: &str) -> String {
    const LONGEST: usize = 4000;
    let skipped = text.chars().count().saturating_sub(LONGEST);
    text.chars().skip(skipped).collect()
}

/// Read `git log -z --name-only --format=%x01%P`.
fn parse_commits(log: &str, catalog: &str) -> Vec<WaitingCommit> {
    let mut commits: Vec<WaitingCommit> = Vec::new();
    for field in log.split('\0') {
        if let Some(parents) = field.strip_prefix('\u{1}') {
            commits.push(WaitingCommit {
                is_merge: parents.split_whitespace().count() > 1,
                has_catalog: false,
                has_other_files: false,
            });
            continue;
        }
        let path = field.strip_prefix('\n').unwrap_or(field);
        if let (Some(commit), false) = (commits.last_mut(), path.is_empty()) {
            if path == catalog {
                commit.has_catalog = true;
            } else {
                commit.has_other_files = true;
            }
        }
    }
    commits
}

/// The SSH command Git would have used, with [`SSH_OPTIONS`] added.
fn ssh_command(
    from_env: Option<OsString>,
    configured: Option<String>,
    program: Option<OsString>,
) -> OsString {
    let is_set = |value: &OsString| !value.is_empty();
    let mut command = from_env
        .filter(is_set)
        .or_else(|| configured.map(|text| OsString::from(text.trim())))
        .filter(is_set)
        .or_else(|| {
            // Unlike the others, this one is a path that no shell reads.
            let program = program.filter(is_set)?;
            let quoted = program.to_string_lossy().replace('\'', r"'\''");
            Some(OsString::from(format!("'{quoted}'")))
        })
        .unwrap_or_else(|| "ssh".into());
    command.push(SSH_OPTIONS);
    command
}

/// A short name for a remote: `owner/name` on GitHub, and never the credentials in its URL.
fn destination(url: &str) -> String {
    let (host, path) = match url.split_once("://") {
        Some(("file", path)) => (None, path),
        Some((_, rest)) => {
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            (Some(authority), path)
        }
        None => match url.split_once(':') {
            Some((host, path)) if !host.contains('/') => (Some(host), path),
            _ => (None, url),
        },
    };
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let Some(host) = host else {
        return path.to_string();
    };
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    let path = path.trim_start_matches('/');
    match host {
        "github.com" | "ssh.github.com" | "www.github.com" => path.to_string(),
        _ => format!("{host}/{path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SnippetSpec;
    use crate::yaml_edit::{plan_move_in_text, MoveOptions};

    #[test]
    fn destinations_are_short_and_hold_no_credentials() {
        for (url, expected) in [
            (
                "git@github.com:bbugyi200/dotfiles.git",
                "bbugyi200/dotfiles",
            ),
            (
                "https://github.com/bbugyi200/dotfiles",
                "bbugyi200/dotfiles",
            ),
            ("https://me:token@github.com/a/b.git/", "a/b"),
            ("ssh://git@ssh.github.com:443/a/b.git", "a/b"),
            (
                "git@gitlab.example.org:group/sub/b.git",
                "gitlab.example.org/group/sub/b",
            ),
            (
                "https://token@git.example.org:8443/a/b",
                "git.example.org/a/b",
            ),
            ("/srv/git/dotfiles.git", "/srv/git/dotfiles"),
            ("file:///srv/git/dotfiles.git", "/srv/git/dotfiles"),
            ("../a:b/dotfiles", "../a:b/dotfiles"),
        ] {
            assert_eq!(destination(url), expected, "{url}");
        }
    }

    #[test]
    fn ssh_options_are_added_to_the_command_git_would_have_used() {
        let command = |env: Option<&str>, config: Option<&str>, program: Option<&str>| {
            let found = ssh_command(
                env.map(OsString::from),
                config.map(str::to_string),
                program.map(OsString::from),
            );
            let found = found.into_string().unwrap();
            found.strip_suffix(SSH_OPTIONS).unwrap().to_string()
        };
        assert_eq!(command(None, None, None), "ssh");
        assert_eq!(command(None, None, Some("/my ssh's")), r"'/my ssh'\''s'");
        assert_eq!(command(None, Some("ssh -i k\n"), Some("x")), "ssh -i k");
        assert_eq!(command(Some("ssh -v"), Some("ssh -i k"), None), "ssh -v");
        assert_eq!(command(Some(""), Some("\n"), Some("")), "ssh");
    }

    #[test]
    fn a_waiting_commit_is_only_the_catalog_when_it_is_nothing_else() {
        let log = "\u{1}p1\0\na/snippets.yml\0\u{1}p1\0\na/snippets.yml\0b c\0\
                   \u{1}p1\0\u{1}p1 p2\0\na/snippets.yml\0\u{1}\0\nsnippets.yml\0";
        let commits = parse_commits(log, "a/snippets.yml");
        let only: Vec<bool> = commits.iter().map(WaitingCommit::is_catalog_only).collect();
        assert_eq!(only, [true, false, false, false, false]);
        assert!(parse_commits("", "a/snippets.yml").is_empty());
    }

    /// Any one change, and any run of adds and edits, has to be recognized as just that.
    ///
    /// Adding an entry and removing it again can leave a trace that belongs to no entry,
    /// such as a missing blank line. Such a file is held, which is the safe way to be wrong.
    #[test]
    fn every_change_made_by_the_editor_is_recognized() {
        let sorted = "version: 1\n\n# Mine\nsnippets:\n  # keep-sorted start\n  b1: \"x\"\n\n  \
                      # About d1\n  d1: { body: \"y\", direct_tab: true }\n\n  f1: |-\n    two\n    \
                      lines\n  # keep-sorted end\n\nscopes:\n  sase:\n    # keep-sorted start\n    \
                      c1: \"#[b1]\"\n    # keep-sorted end\n";
        let unsorted =
            "version: 1\nsnippets:\n  f1: \"x\"\n  b1: \"#[f1] and #[d1]\"\n  # Last\n  \
                        d1: 'z'\nscopes: {}\n";
        let empty = "version: 1\nsnippets: {}\n";
        let bodies = [
            "plain",
            "two\n\n  lines",
            "pay \\$10 # not a comment",
            "#[b1] $1",
        ];
        let triggers = ["a1", "b1", "c1", "d1", "e1", "f1", "no", "--", "Z9"];
        let scopes = [
            SnippetScope::Global,
            SnippetScope::Global,
            SnippetScope::Named("sase".into()),
            SnippetScope::Named("other".into()),
        ];
        let mut state = 7_u64;
        let mut pick = |count: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) as usize % count
        };
        let mut checked = 0;
        for round in 0..1500 {
            let start = [sorted, unsorted, empty][round % 3];
            let mut text = start.to_string();
            let steps = 1 + pick(3);
            let mut has_removal = false;
            for _ in 0..steps {
                let scope = &scopes[pick(4)];
                let trigger = triggers[pick(9)];
                let body = bodies[pick(4)].to_string();
                let config = ConfigFile::from_yaml_str(&text).unwrap();
                let stored = config
                    .section(scope)
                    .and_then(|entries| entries.get(trigger));
                let action = pick(4);
                has_removal |= stored.is_some() && action < 2;
                let next = match (stored, action) {
                    (Some(_), 0) => preview_delete_text(&text, scope, trigger).ok(),
                    (Some(_), 1) => plan_move_in_text(
                        Path::new("a"),
                        Path::new("a"),
                        None,
                        false,
                        false,
                        &text,
                        None,
                        scope,
                        trigger,
                        &scopes[pick(4)],
                        triggers[pick(9)],
                        &MoveOptions::default(),
                    )
                    .ok()
                    .map(|plan| plan.after_text),
                    (Some(spec), _) => Some(preview_upsert_text(
                        &text,
                        scope,
                        trigger,
                        &spec.with_body(body),
                    )),
                    (None, _) => Some(preview_upsert_text(
                        &text,
                        scope,
                        trigger,
                        &SnippetSpec::Short(body),
                    )),
                };
                text = next.unwrap_or(text);
            }
            if text == start || (has_removal && steps > 1) {
                continue;
            }
            checked += 1;
            let change = CatalogChange::between(start, &text);
            assert!(
                change.is_exact,
                "{change:?}
--- before
{start}--- after
{text}"
            );
        }
        assert!(checked > 700, "{checked}");
    }
}
