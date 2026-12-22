//! Shared catalog loading, JSON output, clipboard, and CLI error mapping.

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::{json, Map, Value};
use snipstop_core::authoring::LiteralError;
use snipstop_core::catalog::{MatchMode, SnippetScope};
use snipstop_core::config::{
    resolve_config_path, ConfigError, HostProfile, LoadOptions, LoadedCatalog,
};
use snipstop_core::lookup::{lookup_trigger, LookupKind};
use snipstop_core::publish::PublishError;
use snipstop_core::yaml_edit::{EditError, MutationPlan};
use thiserror::Error;

use crate::cli::{Cli, ProfileArg};
use crate::style::Style;

pub const EXIT_OK: i32 = 0;
pub const EXIT_VALIDATION: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_CONFLICT: i32 = 3;

/// Per-invocation CLI context.
#[derive(Debug, Clone)]
pub struct App {
    pub config: Option<PathBuf>,
    pub project_dir: Option<PathBuf>,
    pub json: bool,
    pub style: Style,
}

impl App {
    pub fn from_cli(cli: &Cli) -> Self {
        Self {
            config: cli.config.clone(),
            project_dir: cli.project_dir.clone(),
            json: cli.json,
            style: Style::resolve(cli.no_color, cli.json),
        }
    }

    pub fn load(
        &self,
        scope: Option<String>,
        profile: Option<ProfileArg>,
    ) -> Result<LoadedCatalog, CliError> {
        LoadedCatalog::load(&LoadOptions {
            config_path: self.config.clone(),
            project_dir: self.project_dir.clone(),
            scope: match SnippetScope::from_name(scope.as_deref()) {
                SnippetScope::Global => None,
                SnippetScope::Named(name) => Some(name),
            },
            profile: profile.map(HostProfile::from),
        })
        .map_err(CliError::from)
    }

    pub fn resolved_config_path(&self) -> Result<PathBuf, CliError> {
        Ok(resolve_config_path(self.config.as_deref())?.path)
    }

    pub fn emit_json(&self, value: &impl Serialize) -> Result<i32, CliError> {
        let mut text = serde_json::to_string_pretty(value).map_err(CliError::from)?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        print!("{text}");
        Ok(EXIT_OK)
    }

    pub fn emit_text(&self, text: &str) {
        print!("{text}");
        if !text.is_empty() && !text.ends_with('\n') {
            println!();
        }
    }

    pub fn emit_raw(&self, text: &str) {
        print!("{text}");
        let _ = io::stdout().flush();
    }
}

/// CLI failure with a documented exit code.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct CliError {
    pub code: i32,
    pub kind: &'static str,
    pub message: String,
    pub suggestions: Vec<String>,
    /// The one name the reason is about, so a caller can phrase it without parsing English.
    pub detail: Option<String>,
    /// Facts added beside `error` in the JSON reply.
    pub facts: Option<Box<Map<String, Value>>>,
}

impl CliError {
    pub fn new(code: i32, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            kind,
            message: message.into(),
            suggestions: Vec::new(),
            detail: None,
            facts: None,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn with_facts(mut self, facts: Map<String, Value>) -> Self {
        self.facts = Some(Box::new(facts));
        self
    }

    pub fn with_suggestions(mut self, suggestions: Vec<String>) -> Self {
        self.suggestions = suggestions;
        self
    }

    pub fn emit(&self, json: bool) {
        if json {
            let mut error = json!({
                "kind": self.kind,
                "message": self.message,
            });
            if !self.suggestions.is_empty() {
                error["suggestions"] = json!(self.suggestions);
            }
            if let Some(detail) = &self.detail {
                error["detail"] = json!(detail);
            }
            let mut payload = json!({
                "ok": false,
                "error": error,
            });
            if let (Some(root), Some(facts)) = (payload.as_object_mut(), &self.facts) {
                root.extend(facts.as_ref().clone());
            }
            if let Ok(mut text) = serde_json::to_string_pretty(&payload) {
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                print!("{text}");
            }
        } else {
            eprintln!("error: {}", self.message);
            if !self.suggestions.is_empty() {
                eprintln!("did you mean: {}", self.suggestions.join(", "));
            }
        }
    }
}

impl From<ConfigError> for CliError {
    fn from(err: ConfigError) -> Self {
        Self::new(EXIT_USAGE, "config", err.to_string())
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::new(EXIT_USAGE, "json", err.to_string())
    }
}

impl From<std::io::Error> for CliError {
    fn from(err: std::io::Error) -> Self {
        Self::new(EXIT_USAGE, "io", err.to_string())
    }
}

impl From<EditError> for CliError {
    fn from(err: EditError) -> Self {
        let message = err.to_string();
        match err {
            EditError::Conflict { .. } => Self::new(EXIT_CONFLICT, "conflict", message),
            EditError::AlreadyExists { trigger, .. } => {
                Self::new(EXIT_VALIDATION, "already_exists", message).with_detail(trigger)
            }
            EditError::AliasConflict { existing, .. } => {
                Self::new(EXIT_VALIDATION, "alias_conflict", message).with_detail(existing)
            }
            EditError::NeedsVariable { variables, .. } => {
                Self::new(EXIT_VALIDATION, "needs_variable", message)
                    .with_detail(variables.join(", "))
            }
            EditError::InvalidTrigger { trigger, .. } => {
                Self::new(EXIT_VALIDATION, "invalid_trigger", message).with_detail(trigger)
            }
            EditError::EmptyBody => Self::new(EXIT_VALIDATION, "empty_body", message),
            EditError::HasInboundCallers { .. } | EditError::ValidationFailed(_) => {
                Self::new(EXIT_VALIDATION, "validation", message)
            }
            EditError::NotFound { .. } => Self::new(EXIT_USAGE, "not_found", message),
            EditError::Config(ConfigError::ChezmoiMissing { .. }) => {
                Self::new(EXIT_USAGE, "chezmoi_missing", message)
            }
            EditError::Config(ConfigError::ChezmoiTargetEdited { target, .. }) => {
                Self::new(EXIT_USAGE, "target_edited", message)
                    .with_detail(target.display().to_string())
            }
            EditError::Config(ConfigError::ChezmoiApplyFailed { .. }) => {
                Self::new(EXIT_USAGE, "apply_failed", message)
            }
            EditError::Io { .. } | EditError::Config(_) => Self::new(EXIT_USAGE, "io", message),
        }
    }
}

impl From<PublishError> for CliError {
    fn from(err: PublishError) -> Self {
        let message = err.to_string();
        let kind = match err {
            PublishError::Catalog(err) => return err.into(),
            PublishError::NotInRepo { .. } => "not_in_repo",
            PublishError::GitMissing => "git_missing",
            PublishError::Git(_) => "git_failed",
            PublishError::RebaseStuck { .. } => "rebase_stuck",
        };
        Self::new(EXIT_USAGE, kind, message)
    }
}

impl From<LiteralError> for CliError {
    fn from(err: LiteralError) -> Self {
        let message = err.to_string();
        match err {
            LiteralError::Call { call } => {
                Self::new(EXIT_VALIDATION, "literal_call", message).with_detail(call)
            }
            LiteralError::Variable { variable } => {
                Self::new(EXIT_VALIDATION, "literal_variable", message).with_detail(variable)
            }
            LiteralError::Unrepresentable => {
                Self::new(EXIT_VALIDATION, "literal_unrepresentable", message)
            }
        }
    }
}

pub fn parse_scope(scope: Option<&str>) -> SnippetScope {
    SnippetScope::from_name(scope)
}

pub fn parse_match(value: Option<crate::cli::MatchArg>) -> MatchMode {
    match value.unwrap_or(crate::cli::MatchArg::Word) {
        crate::cli::MatchArg::Word => MatchMode::Word,
        crate::cli::MatchArg::Suffix => MatchMode::Suffix,
    }
}

pub fn parse_vars(pairs: &[(String, String)]) -> BTreeMap<String, String> {
    pairs.iter().cloned().collect()
}

pub fn parse_csv_list(raw: &[String]) -> Vec<String> {
    raw.iter()
        .flat_map(|item| item.split(','))
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn resolve_trigger(loaded: &LoadedCatalog, query: &str) -> Result<String, CliError> {
    let result = lookup_trigger(query, &loaded.composed);
    match result.kind {
        LookupKind::Exact | LookupKind::Alias | LookupKind::Prefix => {
            result.trigger.ok_or_else(|| {
                CliError::new(
                    EXIT_USAGE,
                    "not_found",
                    format!("trigger {query:?} not found"),
                )
            })
        }
        LookupKind::Ambiguous => Err(CliError::new(
            EXIT_USAGE,
            "ambiguous",
            format!(
                "ambiguous trigger {query:?}: {}",
                result.candidates.join(", ")
            ),
        )
        .with_suggestions(result.candidates)),
        LookupKind::NotFound => Err(CliError::new(
            EXIT_USAGE,
            "not_found",
            format!("trigger {query:?} not found"),
        )
        .with_suggestions(result.suggestions)),
    }
}

pub fn resolve_expand_trigger(
    loaded: &LoadedCatalog,
    query: &str,
) -> Result<(String, String), CliError> {
    let result = lookup_trigger(query, &loaded.composed);
    match result.kind {
        LookupKind::Exact => {
            let canonical = result.trigger.ok_or_else(|| {
                CliError::new(
                    EXIT_USAGE,
                    "not_found",
                    format!("trigger {query:?} not found"),
                )
            })?;
            Ok((canonical.clone(), canonical))
        }
        LookupKind::Alias => {
            let canonical = result.trigger.ok_or_else(|| {
                CliError::new(
                    EXIT_USAGE,
                    "not_found",
                    format!("trigger {query:?} not found"),
                )
            })?;
            Ok((canonical, query.to_string()))
        }
        LookupKind::Prefix => {
            let canonical = result.trigger.ok_or_else(|| {
                CliError::new(
                    EXIT_USAGE,
                    "not_found",
                    format!("trigger {query:?} not found"),
                )
            })?;
            let matched = result.candidates.first().cloned().unwrap_or_default();
            Ok((canonical, matched))
        }
        LookupKind::Ambiguous => Err(CliError::new(
            EXIT_USAGE,
            "ambiguous",
            format!(
                "ambiguous trigger {query:?}: {}",
                result.candidates.join(", ")
            ),
        )
        .with_suggestions(result.candidates)),
        LookupKind::NotFound => Err(CliError::new(
            EXIT_USAGE,
            "not_found",
            format!("trigger {query:?} not found"),
        )
        .with_suggestions(result.suggestions)),
    }
}

pub fn apply_plan(
    app: &App,
    plan: &MutationPlan,
    dry_run: bool,
    expected_digest: Option<&str>,
    extra: Value,
) -> Result<i32, CliError> {
    if app.json {
        let mut payload = json!({
            "ok": true,
            "dry_run": dry_run,
            "read_path": plan.read_path,
            "write_path": plan.write_path,
            "via_chezmoi": plan.via_chezmoi,
            "before_digest": plan.before_digest,
            "after_digest": plan.after_digest,
            "diff": plan.unified_diff,
            "rewritten_callers": plan.rewritten_callers,
            "inbound_callers": plan.inbound_callers,
        });
        if let Value::Object(map) = extra {
            if let Value::Object(root) = &mut payload {
                root.extend(map);
            }
        }
        if dry_run {
            return app.emit_json(&payload);
        }
        let outcome = plan.apply(expected_digest)?;
        payload["written_digest"] = json!(outcome.written_digest);
        payload["chezmoi_applied"] = json!(outcome.chezmoi_applied);
        return app.emit_json(&payload);
    }

    if !plan.unified_diff.trim().is_empty() {
        app.emit_text(&app.style.paint_diff(&plan.unified_diff));
    }
    if dry_run {
        return Ok(EXIT_OK);
    }
    let outcome = plan.apply(expected_digest)?;
    if outcome.via_chezmoi {
        eprintln!(
            "wrote {} (chezmoi apply {})",
            outcome.write_path.display(),
            outcome
                .apply_target
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
    }
    Ok(EXIT_OK)
}

pub fn copy_to_clipboard(text: &str) -> Result<(), CliError> {
    let candidates: &[(&str, &[&str])] = {
        #[cfg(target_os = "macos")]
        {
            &[("pbcopy", &[])]
        }
        #[cfg(target_os = "windows")]
        {
            &[("clip", &[])]
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            &[
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ]
        }
    };
    let mut last_err = None;
    for (bin, args) in candidates {
        match Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes())?;
                }
                let status = child.wait()?;
                if status.success() {
                    return Ok(());
                }
                last_err = Some(format!("{bin} exited with {status}"));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => last_err = Some(err.to_string()),
        }
    }
    Err(CliError::new(
        EXIT_USAGE,
        "clipboard",
        last_err
            .unwrap_or_else(|| "no clipboard utility found (wl-copy, xclip, xsel, pbcopy)".into()),
    ))
}

pub fn read_body_arg(body: Option<&str>) -> Result<String, CliError> {
    match body {
        Some("-") => read_stdin_body(),
        Some(value) => Ok(value.to_string()),
        None if !io::stdin().is_terminal() => read_stdin_body(),
        None => Err(CliError::new(
            EXIT_USAGE,
            "usage",
            "body is required (pass a string, '-', or pipe stdin)",
        )),
    }
}

fn read_stdin_body() -> Result<String, CliError> {
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf)?;
    if buf.ends_with('\n') {
        buf.pop();
        if buf.ends_with('\r') {
            buf.pop();
        }
    }
    Ok(buf)
}

pub fn read_editor_buffer(initial: &str) -> Result<String, CliError> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .map_err(|_| {
            CliError::new(
                EXIT_USAGE,
                "usage",
                "set $VISUAL or $EDITOR to edit a snippet",
            )
        })?;
    let mut temp = tempfile::Builder::new()
        .prefix("snipstop-")
        .suffix(".txt")
        .tempfile()
        .map_err(CliError::from)?;
    temp.write_all(initial.as_bytes())?;
    temp.flush()?;
    let path = temp.path().to_path_buf();
    let status = Command::new(&editor)
        .arg(&path)
        .status()
        .map_err(|err| CliError::new(EXIT_USAGE, "io", format!("failed to run {editor}: {err}")))?;
    if !status.success() {
        return Err(CliError::new(
            EXIT_USAGE,
            "io",
            format!("{editor} exited with {status}"),
        ));
    }
    let mut text = std::fs::read_to_string(&path)?;
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Ok(text)
}

pub fn origin_label(origin: &snipstop_core::config::LayerOrigin) -> String {
    match origin {
        snipstop_core::config::LayerOrigin::Global => "global".into(),
        snipstop_core::config::LayerOrigin::Scope(name) => format!("scopes.{name}"),
        snipstop_core::config::LayerOrigin::ProjectGlobal => "project".into(),
        snipstop_core::config::LayerOrigin::ProjectScope(name) => format!("project.scopes.{name}"),
    }
}
