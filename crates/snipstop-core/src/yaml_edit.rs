//! Comment- and `# keep-sorted`-preserving atomic YAML 1.2 editor and graph-aware mutators.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::TextDiff;
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::catalog::{
    compose_catalog, find_snippet_call_name_spans, uppercase_first_scalar,
    validate_trigger_for_mode, SnippetDiagnostic, SnippetScope,
};
use crate::chezmoi::Chezmoi;
use crate::config::{
    resolve_write_target, validate_all_scopes, CaptureTabMode, ConfigError, ConfigFile,
    SnippetSpec, CONFIG_SCHEMA_URL,
};

/// Errors produced during YAML editing, validation, conflict checking, or atomic persistence.
#[derive(Debug, Error)]
pub enum EditError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("snippet {trigger:?} not found in {scope}")]
    NotFound { trigger: String, scope: String },
    #[error("snippet {trigger:?} already exists in {scope}; pass force to overwrite")]
    AlreadyExists { trigger: String, scope: String },
    #[error("invalid trigger {trigger:?}: {reason}")]
    InvalidTrigger { trigger: String, reason: String },
    #[error("snippet text is blank")]
    EmptyBody,
    /// `existing` is the snippet in the way: the one whose generated capital form is
    /// `trigger`, or the one already spelled like the capital form of `trigger`.
    #[error(
        "{}; pass force to save it anyway",
        alias_conflict_message(trigger, existing)
    )]
    AliasConflict { trigger: String, existing: String },
    #[error(
        "global snippet {trigger:?} needs a value for {}, which only a named scope can supply",
        variables.iter().map(|name| format!("#{{{name}}}")).collect::<Vec<_>>().join(", ")
    )]
    NeedsVariable {
        trigger: String,
        variables: Vec<String>,
    },
    #[error("cannot remove {trigger:?}: referenced by {}; pass force to remove anyway", callers.join(", "))]
    HasInboundCallers {
        trigger: String,
        callers: Vec<String>,
    },
    #[error("candidate edit failed validation: {0}")]
    ValidationFailed(String),
    #[error("config file changed on disk before write ({path}); reload and retry (expected {expected}, actual {actual})")]
    Conflict {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("failed to write config atomically to {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn alias_conflict_message(trigger: &str, existing: &str) -> String {
    if uppercase_first_scalar(existing) == trigger {
        format!("{trigger:?} is the capital form of {existing:?}, which already exists")
    } else {
        format!("{existing:?}, the capital form of {trigger:?}, already exists")
    }
}

/// Record of an inbound template whose `#[...]` call sites were rewritten during `plan_move`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewrittenCaller {
    pub trigger: String,
    pub scope: SnippetScope,
    pub replacements: usize,
}

/// Options controlling `plan_upsert`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpsertOptions {
    pub force: bool,
    pub strict_missing_targets: bool,
}

/// Options controlling `plan_remove`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoveOptions {
    pub force: bool,
}

/// Options controlling `plan_move`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MoveOptions {
    pub force: bool,
}

/// A validated, previewable YAML edit plan with unified diff and digest guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationPlan {
    pub read_path: PathBuf,
    pub write_path: PathBuf,
    pub apply_target: Option<PathBuf>,
    pub via_chezmoi: bool,
    pub use_chezmoi: bool,
    pub before_text: String,
    pub after_text: String,
    pub before_digest: String,
    pub after_digest: String,
    pub unified_diff: String,
    pub rewritten_callers: Vec<RewrittenCaller>,
    pub inbound_callers: Vec<String>,
    pub diagnostics: Vec<SnippetDiagnostic>,
}

/// Result of committing a `MutationPlan` to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub read_path: PathBuf,
    pub write_path: PathBuf,
    pub apply_target: Option<PathBuf>,
    pub via_chezmoi: bool,
    pub written_digest: String,
    pub chezmoi_applied: bool,
}

/// What an attempted save left on disk, including when it failed partway.
#[derive(Debug, Default)]
pub struct ApplyAttempt {
    /// The file at `write_path` holds the planned text.
    pub source_saved: bool,
    /// The deployed file holds it too, because chezmoi wrote it there.
    pub chezmoi_applied: bool,
    /// Digest of `write_path`, once it holds the planned text.
    pub written_digest: Option<String>,
    /// Why the save stopped, or `None` when all of it succeeded.
    pub error: Option<EditError>,
}

impl MutationPlan {
    /// Whether the file already holds this plan's result, so there is nothing to write.
    pub fn is_unchanged(&self) -> bool {
        self.before_text == self.after_text
    }

    /// The chezmoi-managed file this plan has to update after its source, if any.
    fn deployed_path(&self) -> Option<&Path> {
        self.apply_target.as_deref().filter(|_| self.via_chezmoi)
    }

    /// Whether every file this plan covers already holds its result.
    pub fn is_deployed(&self) -> bool {
        self.is_unchanged()
            && self
                .deployed_path()
                .is_some_and(|target| file_holds(target, &self.after_text))
    }

    /// Refuse if the file no longer matches `expected_digest` (or `before_digest` without one).
    ///
    /// A plan with nothing to write ignores `expected_digest`. That lets a caller repeat
    /// the exact command that half-saved, whose digest predates its own write.
    pub fn verify_digest(&self, expected_digest: Option<&str>) -> Result<(), EditError> {
        verify_file_digest(&self.write_path, self.digest_guard(expected_digest))
    }

    fn digest_guard<'a>(&'a self, expected_digest: Option<&'a str>) -> &'a str {
        expected_digest
            .filter(|_| !self.is_unchanged())
            .unwrap_or(&self.before_digest)
    }

    /// Apply this plan atomically to disk, checking `expected_digest` if supplied (or `before_digest` otherwise).
    ///
    /// With chezmoi, everything that can be known to stop the apply is checked before the
    /// source is written. See [`Self::attempt`] for what a failure leaves behind.
    pub fn apply(&self, expected_digest: Option<&str>) -> Result<ApplyOutcome, EditError> {
        let attempt = self.attempt(expected_digest);
        if let Some(error) = attempt.error {
            return Err(error);
        }
        Ok(ApplyOutcome {
            read_path: self.read_path.clone(),
            write_path: self.write_path.clone(),
            apply_target: self.apply_target.clone(),
            via_chezmoi: self.via_chezmoi,
            written_digest: attempt.written_digest.unwrap_or_default(),
            chezmoi_applied: attempt.chezmoi_applied,
        })
    }

    /// Like [`Self::apply`], but always report how far the save got.
    pub fn attempt(&self, expected_digest: Option<&str>) -> ApplyAttempt {
        let mut attempt = ApplyAttempt::default();
        attempt.error = self.save(expected_digest, &mut attempt).err();
        attempt
    }

    fn save(
        &self,
        expected_digest: Option<&str>,
        attempt: &mut ApplyAttempt,
    ) -> Result<(), EditError> {
        self.verify_digest(expected_digest)?;
        if self.is_unchanged() {
            attempt.source_saved = true;
            attempt.written_digest = Some(self.after_digest.clone());
            if self.is_deployed() {
                attempt.chezmoi_applied = true;
                return Ok(());
            }
        }

        let deployment = match self.deployed_path() {
            Some(target) => {
                let chezmoi = Chezmoi::locate(target)?;
                if !file_holds(target, &self.before_text) {
                    chezmoi.ensure_not_hand_edited(target, &self.write_path)?;
                }
                Some((chezmoi, target))
            }
            None => None,
        };

        if !self.is_unchanged() {
            let guard = self.digest_guard(expected_digest);
            let digest = apply_text_atomically(&self.write_path, &self.after_text, Some(guard))?;
            attempt.source_saved = true;
            attempt.written_digest = Some(digest);
        }

        if let Some((chezmoi, target)) = deployment {
            chezmoi.force_apply(target)?;
            if !file_holds(target, &self.after_text) {
                return Err(ConfigError::ChezmoiApplyFailed {
                    target: target.to_path_buf(),
                    detail: format!(
                        "chezmoi reported success, but it still differs from {}",
                        self.write_path.display()
                    ),
                }
                .into());
            }
            attempt.chezmoi_applied = true;
        }
        Ok(())
    }
}

fn file_holds(path: &Path, text: &str) -> bool {
    fs::read(path).is_ok_and(|bytes| bytes == text.as_bytes())
}

/// Compute the lowercase hex SHA-256 digest of raw bytes.
pub fn content_digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Digest of the bytes at `path`, counting a missing file as empty.
fn file_digest(path: &Path) -> Result<String, EditError> {
    match fs::read(path) {
        Ok(bytes) => Ok(content_digest(&bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(content_digest(&[])),
        Err(source) => Err(EditError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn verify_file_digest(path: &Path, expected: &str) -> Result<(), EditError> {
    let actual = file_digest(path)?;
    let expected = expected.strip_prefix("sha256:").unwrap_or(expected);
    if actual != expected {
        return Err(EditError::Conflict {
            path: path.to_path_buf(),
            expected: expected.to_string(),
            actual,
        });
    }
    Ok(())
}

/// Atomically write `new_text` to `path`, verifying `expected_digest` (if provided) right before replacing.
pub fn apply_text_atomically(
    path: &Path,
    new_text: &str,
    expected_digest: Option<&str>,
) -> Result<String, EditError> {
    match expected_digest {
        Some(expected) => verify_file_digest(path, expected)?,
        // Never replace a file that is there but cannot be read.
        None => drop(file_digest(path)?),
    }

    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| EditError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let mut temp = NamedTempFile::new_in(parent).map_err(|source| EditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if let Ok(meta) = fs::metadata(path) {
        let _ = temp.as_file().set_permissions(meta.permissions());
    }
    let payload = new_text.as_bytes();
    temp.write_all(payload).map_err(|source| EditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.flush().map_err(|source| EditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.as_file().sync_all().map_err(|source| EditError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    temp.persist(path).map_err(|err| EditError::Io {
        path: path.to_path_buf(),
        source: err.error,
    })?;
    sync_directory(parent);
    Ok(content_digest(payload))
}

#[cfg(unix)]
fn sync_directory(dir: &Path) {
    if let Ok(handle) = OpenOptions::new().read(true).open(dir) {
        let _ = handle.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) {}

/// Quote a YAML 1.2 / 1.1-safe mapping key when it contains punctuation, numbers, or boolean/null spellings.
pub fn render_yaml_key(key: &str) -> String {
    if needs_yaml_key_quoting(key) {
        serde_json::to_string(key).unwrap_or_else(|_| format!("{key:?}"))
    } else {
        key.to_string()
    }
}

/// Sort key matching `keep-sorted` ordering on rendered entry header lines (`<rendered_key>:`).
pub fn keep_sorted_key(key: &str) -> String {
    format!("{}:", render_yaml_key(key))
}

fn needs_yaml_key_quoting(key: &str) -> bool {
    if key.is_empty() {
        return true;
    }
    if !key
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return true;
    }
    let lower = key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null" | "~"
    ) {
        return true;
    }
    looks_like_yaml_number(&lower)
}

fn looks_like_yaml_number(lower: &str) -> bool {
    if lower.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("0x") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_');
    }
    if let Some(rest) = lower.strip_prefix("0o") {
        return !rest.is_empty() && rest.bytes().all(|b| matches!(b, b'0'..=b'7' | b'_'));
    }
    if let Some(rest) = lower.strip_prefix("0b") {
        return !rest.is_empty() && rest.bytes().all(|b| matches!(b, b'0' | b'1' | b'_'));
    }
    // Scientific float without decimal point, e.g. `1e5`, `2e_3`.
    if let Some((mantissa, exp)) = lower.split_once('e') {
        return !mantissa.is_empty()
            && !exp.is_empty()
            && mantissa.bytes().all(|b| b.is_ascii_digit() || b == b'_')
            && exp.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    }
    false
}

/// Format a complete `ConfigFile` cleanly with `# yaml-language-server` header and `# keep-sorted` markers.
pub fn render_config_yaml(config: &ConfigFile) -> String {
    let mut lines = vec![
        format!("# yaml-language-server: $schema={CONFIG_SCHEMA_URL}"),
        format!("version: {}", config.version),
        String::new(),
        "settings:".to_string(),
        format!(
            "  capitalize_aliases: {}",
            config.settings.capitalize_aliases
        ),
        format!("  chezmoi: {}", config.settings.chezmoi),
        "  capture:".to_string(),
        format!(
            "    tab_mode: {}",
            match config.settings.capture.tab_mode {
                CaptureTabMode::All => "all",
                CaptureTabMode::Allowlist => "allowlist",
                CaptureTabMode::Off => "off",
            }
        ),
    ];
    if !config.settings.capture.allowlist.is_empty() {
        lines.push("    allowlist:".to_string());
        for trigger in &config.settings.capture.allowlist {
            lines.push(format!(
                "      - {}",
                serde_json::to_string(trigger).unwrap_or_else(|_| format!("{trigger:?}"))
            ));
        }
    }

    lines.push(String::new());
    if config.snippets.is_empty() {
        lines.push("snippets: {}".to_string());
    } else {
        lines.push("snippets:".to_string());
        lines.push("  # keep-sorted start".to_string());
        let mut sorted: Vec<(&String, &SnippetSpec)> = config.snippets.iter().collect();
        sorted.sort_by_key(|(a, _)| keep_sorted_key(a));
        for (trigger, spec) in sorted {
            lines.extend(render_snippet_entry_lines(trigger, spec, 2));
        }
        lines.push("  # keep-sorted end".to_string());
    }

    if !config.scopes.is_empty() {
        lines.push(String::new());
        lines.push("scopes:".to_string());
        for (scope_name, entries) in &config.scopes {
            let scope_key = render_yaml_key(scope_name);
            if entries.is_empty() {
                lines.push(format!("  {scope_key}: {{}}"));
            } else {
                lines.push(format!("  {scope_key}:"));
                lines.push("    # keep-sorted start".to_string());
                let mut sorted: Vec<(&String, &SnippetSpec)> = entries.iter().collect();
                sorted.sort_by_key(|(a, _)| keep_sorted_key(a));
                for (trigger, spec) in sorted {
                    lines.extend(render_snippet_entry_lines(trigger, spec, 4));
                }
                lines.push("    # keep-sorted end".to_string());
            }
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Render a single snippet entry as YAML lines at `entry_indent` spaces.
pub fn render_snippet_entry_lines(
    trigger: &str,
    spec: &SnippetSpec,
    entry_indent: usize,
) -> Vec<String> {
    let pad = " ".repeat(entry_indent);
    let key = render_yaml_key(trigger);
    if spec.is_shorthand_equivalent() {
        return render_key_value_scalar(&pad, &key, spec.body(), entry_indent + 2);
    }

    let mut lines = vec![format!("{pad}{key}:")];
    let child_pad = " ".repeat(entry_indent + 2);
    lines.extend(render_key_value_scalar(
        &child_pad,
        "body",
        spec.body(),
        entry_indent + 4,
    ));
    if let SnippetSpec::Detailed(details) = spec {
        if details.match_mode == crate::catalog::MatchMode::Suffix {
            lines.push(format!("{child_pad}match: suffix"));
        }
        if let Some(capitalize) = details.capitalize {
            lines.push(format!("{child_pad}capitalize: {capitalize}"));
        }
        if let Some(description) = &details.description {
            let quoted =
                serde_json::to_string(description).unwrap_or_else(|_| format!("{description:?}"));
            lines.push(format!("{child_pad}description: {quoted}"));
        }
        if let Some(direct_tab) = details.direct_tab {
            lines.push(format!("{child_pad}direct_tab: {direct_tab}"));
        }
    }
    lines
}

fn render_key_value_scalar(pad: &str, key: &str, value: &str, block_indent: usize) -> Vec<String> {
    if can_use_literal_block(value) {
        let block_pad = " ".repeat(block_indent);
        let mut lines = vec![format!("{pad}{key}: |-")];
        for line in value.split('\n') {
            if line.is_empty() {
                lines.push(String::new());
            } else {
                lines.push(format!("{block_pad}{line}"));
            }
        }
        lines
    } else {
        let quoted = serde_json::to_string(value).unwrap_or_else(|_| format!("{value:?}"));
        vec![format!("{pad}{key}: {quoted}")]
    }
}

fn can_use_literal_block(value: &str) -> bool {
    if !value.contains('\n') || value.contains('\r') || value.ends_with('\n') {
        return false;
    }
    if value
        .chars()
        .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        return false;
    }
    // In YAML 1.2 block scalars without explicit indentation indicators, leading spaces on the
    // first non-empty line alter auto-detected indentation; fall back to quoted strings there.
    let first_non_empty = value.split('\n').find(|line| !line.is_empty());
    !first_non_empty.is_some_and(|line| line.starts_with(' '))
}

/// Insert or replace one snippet in `text` while preserving comments, `# keep-sorted`, and formatting.
pub fn preview_upsert_text(
    text: &str,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
) -> String {
    let mut lines = split_lines_preserving_structure(text);
    if lines.is_empty() {
        lines.push(format!(
            "# yaml-language-server: $schema={CONFIG_SCHEMA_URL}"
        ));
        lines.push("version: 1".to_string());
    }

    let updated = match scope {
        SnippetScope::Global => upsert_global_lines(lines, trigger, spec),
        SnippetScope::Named(scope_name) => upsert_scoped_lines(lines, scope_name, trigger, spec),
    };
    join_lines_with_trailing_newline(&updated)
}

/// Remove one snippet from `text` while preserving surrounding comments and `# keep-sorted` markers.
pub fn preview_delete_text(
    text: &str,
    scope: &SnippetScope,
    trigger: &str,
) -> Result<String, EditError> {
    let lines = split_lines_preserving_structure(text);
    let updated = match scope {
        SnippetScope::Global => delete_global_lines(lines, trigger)?,
        SnippetScope::Named(scope_name) => delete_scoped_lines(lines, scope_name, trigger)?,
    };
    Ok(join_lines_with_trailing_newline(&updated))
}

/// Plan a validated upsert (add/update) against `config_path` (or an empty file if absent).
pub fn plan_upsert_file(
    config_path: &Path,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
    options: &UpsertOptions,
) -> Result<MutationPlan, EditError> {
    let before_text = read_optional_file(config_path)?;
    let before_config = ConfigFile::from_yaml_str(&before_text)?;
    let write_target = resolve_write_target(config_path, before_config.settings.chezmoi)?;
    let target_text = if write_target.write_path == config_path {
        before_text
    } else {
        read_optional_file(&write_target.write_path)?
    };
    plan_upsert_in_text(
        config_path,
        &write_target.write_path,
        write_target.apply_target.as_deref(),
        write_target.via_chezmoi,
        before_config.settings.chezmoi,
        &target_text,
        project_overlay,
        scope,
        trigger,
        spec,
        options,
    )
}

/// Plan a validated upsert over explicit in-memory YAML text.
#[allow(clippy::too_many_arguments)]
pub fn plan_upsert_in_text(
    read_path: &Path,
    write_path: &Path,
    apply_target: Option<&Path>,
    via_chezmoi: bool,
    use_chezmoi: bool,
    before_text: &str,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
    options: &UpsertOptions,
) -> Result<MutationPlan, EditError> {
    let validation = validate_trigger_for_mode(trigger, spec.match_mode());
    if !validation.valid {
        return Err(EditError::InvalidTrigger {
            trigger: trigger.to_string(),
            reason: validation
                .reason
                .unwrap_or_else(|| "invalid_characters".to_string()),
        });
    }

    let before_config = ConfigFile::from_yaml_str(before_text)?;
    if !options.force
        && before_config
            .section(scope)
            .is_some_and(|entries| entries.contains_key(trigger))
    {
        return Err(EditError::AlreadyExists {
            trigger: trigger.to_string(),
            scope: format_scope_name(scope),
        });
    }

    let after_text = preview_upsert_text(before_text, scope, trigger, spec);
    let after_config = ConfigFile::from_yaml_str(&after_text)?;
    let diagnostics = validate_all_scopes(&after_config, project_overlay);
    enforce_hard_diagnostics(&diagnostics, options.strict_missing_targets)?;

    let inbound_callers = collect_inbound_callers(&after_config, project_overlay, scope, trigger);
    Ok(build_mutation_plan(
        read_path,
        write_path,
        apply_target,
        via_chezmoi,
        use_chezmoi,
        before_text,
        after_text,
        Vec::new(),
        inbound_callers,
        diagnostics,
    ))
}

/// Plan a validated removal against `config_path`.
pub fn plan_remove_file(
    config_path: &Path,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    options: &RemoveOptions,
) -> Result<MutationPlan, EditError> {
    let before_text = read_optional_file(config_path)?;
    let before_config = ConfigFile::from_yaml_str(&before_text)?;
    let write_target = resolve_write_target(config_path, before_config.settings.chezmoi)?;
    let target_text = if write_target.write_path == config_path {
        before_text
    } else {
        read_optional_file(&write_target.write_path)?
    };
    plan_remove_in_text(
        config_path,
        &write_target.write_path,
        write_target.apply_target.as_deref(),
        write_target.via_chezmoi,
        before_config.settings.chezmoi,
        &target_text,
        project_overlay,
        scope,
        trigger,
        options,
    )
}

/// Plan a validated removal over explicit in-memory YAML text.
#[allow(clippy::too_many_arguments)]
pub fn plan_remove_in_text(
    read_path: &Path,
    write_path: &Path,
    apply_target: Option<&Path>,
    via_chezmoi: bool,
    use_chezmoi: bool,
    before_text: &str,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    options: &RemoveOptions,
) -> Result<MutationPlan, EditError> {
    let before_config = ConfigFile::from_yaml_str(before_text)?;
    if !before_config
        .section(scope)
        .is_some_and(|entries| entries.contains_key(trigger))
    {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: format_scope_name(scope),
        });
    }

    let inbound_callers = collect_inbound_callers(&before_config, project_overlay, scope, trigger);
    if !inbound_callers.is_empty() && !options.force {
        return Err(EditError::HasInboundCallers {
            trigger: trigger.to_string(),
            callers: inbound_callers,
        });
    }

    let after_text = preview_delete_text(before_text, scope, trigger)?;
    let after_config = ConfigFile::from_yaml_str(&after_text)?;
    let diagnostics = validate_all_scopes(&after_config, project_overlay);

    Ok(build_mutation_plan(
        read_path,
        write_path,
        apply_target,
        via_chezmoi,
        use_chezmoi,
        before_text,
        after_text,
        Vec::new(),
        inbound_callers,
        diagnostics,
    ))
}

/// Plan a trigger rename and/or cross-scope move against `config_path`, rewriting all inbound callers.
pub fn plan_move_file(
    config_path: &Path,
    project_overlay: Option<&ConfigFile>,
    from_scope: &SnippetScope,
    old_trigger: &str,
    to_scope: &SnippetScope,
    new_trigger: &str,
    options: &MoveOptions,
) -> Result<MutationPlan, EditError> {
    let before_text = read_optional_file(config_path)?;
    let before_config = ConfigFile::from_yaml_str(&before_text)?;
    let write_target = resolve_write_target(config_path, before_config.settings.chezmoi)?;
    let target_text = if write_target.write_path == config_path {
        before_text
    } else {
        read_optional_file(&write_target.write_path)?
    };
    plan_move_in_text(
        config_path,
        &write_target.write_path,
        write_target.apply_target.as_deref(),
        write_target.via_chezmoi,
        before_config.settings.chezmoi,
        &target_text,
        project_overlay,
        from_scope,
        old_trigger,
        to_scope,
        new_trigger,
        options,
    )
}

/// Plan a trigger rename and/or cross-scope move over explicit in-memory YAML text.
#[allow(clippy::too_many_arguments)]
pub fn plan_move_in_text(
    read_path: &Path,
    write_path: &Path,
    apply_target: Option<&Path>,
    via_chezmoi: bool,
    use_chezmoi: bool,
    before_text: &str,
    project_overlay: Option<&ConfigFile>,
    from_scope: &SnippetScope,
    old_trigger: &str,
    to_scope: &SnippetScope,
    new_trigger: &str,
    options: &MoveOptions,
) -> Result<MutationPlan, EditError> {
    let before_config = ConfigFile::from_yaml_str(before_text)?;
    let Some(source_spec) = before_config
        .section(from_scope)
        .and_then(|entries| entries.get(old_trigger))
        .cloned()
    else {
        return Err(EditError::NotFound {
            trigger: old_trigger.to_string(),
            scope: format_scope_name(from_scope),
        });
    };

    if from_scope == to_scope && old_trigger == new_trigger {
        let diagnostics = validate_all_scopes(&before_config, project_overlay);
        let inbound_callers =
            collect_inbound_callers(&before_config, project_overlay, from_scope, old_trigger);
        return Ok(build_mutation_plan(
            read_path,
            write_path,
            apply_target,
            via_chezmoi,
            use_chezmoi,
            before_text,
            before_text.to_string(),
            Vec::new(),
            inbound_callers,
            diagnostics,
        ));
    }

    let validation = validate_trigger_for_mode(new_trigger, source_spec.match_mode());
    if !validation.valid {
        return Err(EditError::InvalidTrigger {
            trigger: new_trigger.to_string(),
            reason: validation
                .reason
                .unwrap_or_else(|| "invalid_characters".to_string()),
        });
    }

    if !options.force
        && before_config
            .section(to_scope)
            .is_some_and(|entries| entries.contains_key(new_trigger))
    {
        return Err(EditError::AlreadyExists {
            trigger: new_trigger.to_string(),
            scope: format_scope_name(to_scope),
        });
    }

    let mut working_text = before_text.to_string();
    let mut rewritten_callers = Vec::new();
    let mut moved_spec = source_spec;

    if old_trigger != new_trigger {
        let capitalize_enabled = moved_spec
            .capitalize()
            .unwrap_or(before_config.settings.capitalize_aliases);
        let old_alias = if capitalize_enabled {
            let alias = uppercase_first_scalar(old_trigger);
            (alias != old_trigger
                && !before_config
                    .section(from_scope)
                    .is_some_and(|entries| entries.contains_key(&alias)))
            .then_some(alias)
        } else {
            None
        };
        let new_alias = if capitalize_enabled {
            let alias = uppercase_first_scalar(new_trigger);
            (alias != new_trigger).then_some(alias)
        } else {
            None
        };

        // Rewrite inbound call sites across Global and visible scopes.
        let mut candidate_entries: Vec<(SnippetScope, String, SnippetSpec)> = Vec::new();
        for (trig, spec) in &before_config.snippets {
            candidate_entries.push((SnippetScope::Global, trig.clone(), spec.clone()));
        }
        for (scope_name, entries) in &before_config.scopes {
            for (trig, spec) in entries {
                candidate_entries.push((
                    SnippetScope::Named(scope_name.clone()),
                    trig.clone(),
                    spec.clone(),
                ));
            }
        }

        for (entry_scope, entry_trigger, entry_spec) in candidate_entries {
            if !entry_can_reference_source(&before_config, &entry_scope, from_scope, old_trigger) {
                continue;
            }
            let effective_old_alias = old_alias.as_deref().filter(|alias| {
                !(&entry_scope != from_scope
                    && before_config
                        .section(&entry_scope)
                        .is_some_and(|entries| entries.contains_key(*alias)))
            });
            let (rewritten_body, count) = rewrite_call_sites(
                entry_spec.body(),
                old_trigger,
                new_trigger,
                effective_old_alias,
                new_alias.as_deref(),
            );
            if count == 0 {
                continue;
            }
            if &entry_scope == from_scope && entry_trigger == old_trigger {
                moved_spec = moved_spec.with_body(rewritten_body);
            } else {
                let updated_spec = entry_spec.with_body(rewritten_body);
                working_text =
                    preview_upsert_text(&working_text, &entry_scope, &entry_trigger, &updated_spec);
            }
            rewritten_callers.push(RewrittenCaller {
                trigger: entry_trigger,
                scope: entry_scope,
                replacements: count,
            });
        }
    }

    working_text = preview_delete_text(&working_text, from_scope, old_trigger)?;
    working_text = preview_upsert_text(&working_text, to_scope, new_trigger, &moved_spec);

    let after_config = ConfigFile::from_yaml_str(&working_text)?;
    let diagnostics = validate_all_scopes(&after_config, project_overlay);
    enforce_hard_diagnostics(&diagnostics, false)?;

    // Reject cross-scope breakage where moving Global -> Named(s) breaks callers in another scope `t != s`.
    if *from_scope == SnippetScope::Global && *to_scope != SnippetScope::Global {
        let before_missing =
            missing_target_count(&validate_all_scopes(&before_config, project_overlay));
        let after_missing = missing_target_count(&diagnostics);
        if after_missing > before_missing {
            let broken = diagnostics
                .iter()
                .filter(|d| d.code == "missing_target")
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(EditError::ValidationFailed(broken));
        }
    }

    let inbound_callers =
        collect_inbound_callers(&after_config, project_overlay, to_scope, new_trigger);
    Ok(build_mutation_plan(
        read_path,
        write_path,
        apply_target,
        via_chezmoi,
        use_chezmoi,
        before_text,
        working_text,
        rewritten_callers,
        inbound_callers,
        diagnostics,
    ))
}

fn entry_can_reference_source(
    config: &ConfigFile,
    caller_scope: &SnippetScope,
    target_scope: &SnippetScope,
    target_trigger: &str,
) -> bool {
    match target_scope {
        SnippetScope::Global => match caller_scope {
            SnippetScope::Global => true,
            SnippetScope::Named(_) => !config
                .section(caller_scope)
                .is_some_and(|entries| entries.contains_key(target_trigger)),
        },
        SnippetScope::Named(_) => caller_scope == target_scope,
    }
}

fn rewrite_call_sites(
    template: &str,
    old_trigger: &str,
    new_trigger: &str,
    old_alias: Option<&str>,
    new_alias: Option<&str>,
) -> (String, usize) {
    let spans = find_snippet_call_name_spans(template);
    if spans.is_empty() {
        return (template.to_string(), 0);
    }
    let mut out = String::with_capacity(template.len());
    let mut cursor = 0usize;
    let mut replacements = 0usize;
    for span in spans {
        let replacement = if span.name == old_trigger {
            Some(new_trigger)
        } else if old_alias == Some(span.name.as_str()) {
            Some(new_alias.unwrap_or(new_trigger))
        } else {
            None
        };
        if let Some(next_name) = replacement {
            out.push_str(&template[cursor..span.name_start]);
            out.push_str(next_name);
            cursor = span.name_end;
            replacements += 1;
        }
    }
    if replacements == 0 {
        return (template.to_string(), 0);
    }
    out.push_str(&template[cursor..]);
    (out, replacements)
}

pub(crate) fn collect_inbound_callers(
    config: &ConfigFile,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
) -> Vec<String> {
    let mut callers = BTreeSet::new();
    match scope {
        SnippetScope::Global => {
            // Check Global callers and every scope where `trigger` is not shadowed.
            let mut global_defs = Vec::new();
            for (k, spec) in &config.snippets {
                global_defs.push(crate::catalog::SnippetDefinition {
                    trigger: k.clone(),
                    template: spec.body().to_string(),
                    scope: SnippetScope::Global,
                    match_mode: spec.match_mode(),
                    capitalize: spec.capitalize(),
                });
            }
            if let Some(overlay) = project_overlay {
                for (k, spec) in &overlay.snippets {
                    global_defs.push(crate::catalog::SnippetDefinition {
                        trigger: k.clone(),
                        template: spec.body().to_string(),
                        scope: SnippetScope::Global,
                        match_mode: spec.match_mode(),
                        capitalize: spec.capitalize(),
                    });
                }
            }
            let global_composed = compose_catalog(global_defs, config.settings.capitalize_aliases);
            if let Some(list) = global_composed.inbound.get(trigger) {
                callers.extend(list.iter().cloned());
            }
            for (scope_name, entries) in &config.scopes {
                if entries.contains_key(trigger) {
                    continue;
                }
                let mut defs = BTreeMap::new();
                for (k, spec) in &config.snippets {
                    defs.insert(
                        k.clone(),
                        crate::catalog::SnippetDefinition {
                            trigger: k.clone(),
                            template: spec.body().to_string(),
                            scope: SnippetScope::Global,
                            match_mode: spec.match_mode(),
                            capitalize: spec.capitalize(),
                        },
                    );
                }
                for (k, spec) in entries {
                    defs.insert(
                        k.clone(),
                        crate::catalog::SnippetDefinition {
                            trigger: k.clone(),
                            template: spec.body().to_string(),
                            scope: SnippetScope::Named(scope_name.clone()),
                            match_mode: spec.match_mode(),
                            capitalize: spec.capitalize(),
                        },
                    );
                }
                let composed =
                    compose_catalog(defs.into_values(), config.settings.capitalize_aliases);
                if let Some(list) = composed.inbound.get(trigger) {
                    callers.extend(list.iter().cloned());
                }
            }
        }
        SnippetScope::Named(scope_name) => {
            let mut defs = BTreeMap::new();
            for (k, spec) in &config.snippets {
                defs.insert(
                    k.clone(),
                    crate::catalog::SnippetDefinition {
                        trigger: k.clone(),
                        template: spec.body().to_string(),
                        scope: SnippetScope::Global,
                        match_mode: spec.match_mode(),
                        capitalize: spec.capitalize(),
                    },
                );
            }
            if let Some(entries) = config.scopes.get(scope_name) {
                for (k, spec) in entries {
                    defs.insert(
                        k.clone(),
                        crate::catalog::SnippetDefinition {
                            trigger: k.clone(),
                            template: spec.body().to_string(),
                            scope: SnippetScope::Named(scope_name.clone()),
                            match_mode: spec.match_mode(),
                            capitalize: spec.capitalize(),
                        },
                    );
                }
            }
            let composed = compose_catalog(defs.into_values(), config.settings.capitalize_aliases);
            if let Some(list) = composed.inbound.get(trigger) {
                callers.extend(list.iter().cloned());
            }
        }
    }
    callers.into_iter().collect()
}

fn enforce_hard_diagnostics(
    diagnostics: &[SnippetDiagnostic],
    strict_missing_targets: bool,
) -> Result<(), EditError> {
    let blocking: Vec<&str> = diagnostics
        .iter()
        .filter(|diag| {
            matches!(
                diag.code.as_str(),
                "invalid_trigger"
                    | "scope_violation"
                    | "direct_cycle"
                    | "indirect_cycle"
                    | "unguarded_variable"
            ) || (strict_missing_targets && diag.code == "missing_target")
        })
        .map(|diag| diag.message.as_str())
        .collect();
    if blocking.is_empty() {
        Ok(())
    } else {
        Err(EditError::ValidationFailed(blocking.join("; ")))
    }
}

fn missing_target_count(diagnostics: &[SnippetDiagnostic]) -> usize {
    diagnostics
        .iter()
        .filter(|d| d.code == "missing_target")
        .count()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_mutation_plan(
    read_path: &Path,
    write_path: &Path,
    apply_target: Option<&Path>,
    via_chezmoi: bool,
    use_chezmoi: bool,
    before_text: &str,
    after_text: String,
    rewritten_callers: Vec<RewrittenCaller>,
    inbound_callers: Vec<String>,
    diagnostics: Vec<SnippetDiagnostic>,
) -> MutationPlan {
    let display = write_path.display().to_string();
    let unified_diff = TextDiff::from_lines(before_text, &after_text)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{display}"), &format!("b/{display}"))
        .to_string();
    MutationPlan {
        read_path: read_path.to_path_buf(),
        write_path: write_path.to_path_buf(),
        apply_target: apply_target.map(Path::to_path_buf),
        via_chezmoi,
        use_chezmoi,
        before_text: before_text.to_string(),
        before_digest: content_digest(before_text.as_bytes()),
        after_digest: content_digest(after_text.as_bytes()),
        after_text,
        unified_diff,
        rewritten_callers,
        inbound_callers,
        diagnostics,
    }
}

pub(crate) fn read_optional_file(path: &Path) -> Result<String, EditError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(EditError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

pub(crate) fn format_scope_name(scope: &SnippetScope) -> String {
    match scope {
        SnippetScope::Global => "global".to_string(),
        SnippetScope::Named(name) => format!("scopes.{name}"),
    }
}

#[derive(Debug, Clone)]
struct SectionSpan {
    key_index: usize,
    start: usize,
    end: usize,
    is_empty_mapping: bool,
}

#[derive(Debug, Clone)]
struct EntryBlock {
    name: String,
    start: usize,
    end: usize,
}

fn upsert_global_lines(mut lines: Vec<String>, trigger: &str, spec: &SnippetSpec) -> Vec<String> {
    let Some(section) = find_top_level_section(&lines, "snippets") else {
        let entry_lines = render_snippet_entry_lines(trigger, spec, 2);
        let insert_at = find_top_level_section(&lines, "scopes")
            .map(|scopes| scopes.key_index)
            .unwrap_or(lines.len());
        let mut block = Vec::new();
        if insert_at > 0 && !lines[insert_at - 1].trim().is_empty() {
            block.push(String::new());
        }
        block.push("snippets:".to_string());
        block.push("  # keep-sorted start".to_string());
        block.extend(entry_lines);
        block.push("  # keep-sorted end".to_string());
        if insert_at < lines.len() && !lines[insert_at].trim().is_empty() {
            block.push(String::new());
        }
        lines.splice(insert_at..insert_at, block);
        return lines;
    };

    if section.is_empty_mapping {
        lines[section.key_index] = "snippets:".to_string();
    }

    let entry_indent = detect_entry_indent(&lines, section.start, section.end, 2);
    let entry_lines = render_snippet_entry_lines(trigger, spec, entry_indent);
    upsert_into_section(lines, &section, entry_indent, trigger, entry_lines)
}

fn upsert_scoped_lines(
    mut lines: Vec<String>,
    scope_name: &str,
    trigger: &str,
    spec: &SnippetSpec,
) -> Vec<String> {
    let Some(scopes_section) = find_top_level_section(&lines, "scopes") else {
        while lines.last().is_some_and(|line| line.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push("scopes:".to_string());
        lines.push(format!("  {}:", render_yaml_key(scope_name)));
        lines.push("    # keep-sorted start".to_string());
        lines.extend(render_snippet_entry_lines(trigger, spec, 4));
        lines.push("    # keep-sorted end".to_string());
        return lines;
    };

    if scopes_section.is_empty_mapping {
        lines[scopes_section.key_index] = "scopes:".to_string();
    }

    let scope_indent = detect_entry_indent(&lines, scopes_section.start, scopes_section.end, 2);
    let Some(sub) = find_subsection(
        &lines,
        scopes_section.start,
        scopes_section.end,
        scope_indent,
        scope_name,
    ) else {
        let entry_indent = scope_indent + 2;
        let pad = " ".repeat(scope_indent);
        let marker_pad = " ".repeat(entry_indent);
        let mut new_sub = vec![
            format!("{pad}{}:", render_yaml_key(scope_name)),
            format!("{marker_pad}# keep-sorted start"),
        ];
        new_sub.extend(render_snippet_entry_lines(trigger, spec, entry_indent));
        new_sub.push(format!("{marker_pad}# keep-sorted end"));

        let scope_blocks = parse_entry_blocks(
            &lines,
            scopes_section.start,
            scopes_section.end,
            scope_indent,
        );
        let insert_at = if scope_blocks.is_empty() {
            content_insert_index(&lines, scopes_section.start, scopes_section.end)
        } else {
            let before_idx = insert_index_for_new_entry(scope_name, &scope_blocks);
            match before_idx {
                Some(idx) => scope_blocks[idx].start,
                None => scope_blocks[scope_blocks.len() - 1].end,
            }
        };
        lines.splice(insert_at..insert_at, new_sub);
        return lines;
    };

    if sub.is_empty_mapping {
        let pad = " ".repeat(scope_indent);
        lines[sub.key_index] = format!("{pad}{}:", render_yaml_key(scope_name));
    }

    let entry_indent = detect_entry_indent(&lines, sub.start, sub.end, scope_indent + 2);
    let entry_lines = render_snippet_entry_lines(trigger, spec, entry_indent);
    upsert_into_section(lines, &sub, entry_indent, trigger, entry_lines)
}

fn upsert_into_section(
    mut lines: Vec<String>,
    section: &SectionSpan,
    entry_indent: usize,
    trigger: &str,
    entry_lines: Vec<String>,
) -> Vec<String> {
    let all_blocks = parse_entry_blocks(&lines, section.start, section.end, entry_indent);
    if let Some(existing) = all_blocks.iter().find(|block| block.name == trigger) {
        lines.splice(existing.start..existing.end, entry_lines);
        return lines;
    }

    if let Some((ks_start, ks_end)) = find_keep_sorted_span(&lines, section.start, section.end) {
        let inner_blocks = parse_entry_blocks(&lines, ks_start + 1, ks_end, entry_indent);
        if inner_blocks.is_empty() {
            let insert_at = ks_start + 1;
            lines.splice(insert_at..insert_at, entry_lines);
            return lines;
        }
        let insert_before = insert_index_for_new_entry(trigger, &inner_blocks);
        return insert_entry_lines(
            lines,
            ks_start + 1,
            &inner_blocks,
            insert_before,
            entry_lines,
        );
    }

    if all_blocks.is_empty() {
        let insert_at = content_insert_index(&lines, section.start, section.end);
        lines.splice(insert_at..insert_at, entry_lines);
        return lines;
    }

    let insert_before = insert_index_for_new_entry(trigger, &all_blocks);
    insert_entry_lines(
        lines,
        section.start,
        &all_blocks,
        insert_before,
        entry_lines,
    )
}

fn delete_global_lines(lines: Vec<String>, trigger: &str) -> Result<Vec<String>, EditError> {
    let Some(section) = find_top_level_section(&lines, "snippets") else {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: "global".to_string(),
        });
    };
    if section.is_empty_mapping {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: "global".to_string(),
        });
    }
    let entry_indent = detect_entry_indent(&lines, section.start, section.end, 2);
    delete_from_section(lines, &section, entry_indent, trigger, "global")
}

fn delete_scoped_lines(
    lines: Vec<String>,
    scope_name: &str,
    trigger: &str,
) -> Result<Vec<String>, EditError> {
    let scope_label = format!("scopes.{scope_name}");
    let Some(scopes_section) = find_top_level_section(&lines, "scopes") else {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: scope_label,
        });
    };
    if scopes_section.is_empty_mapping {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: scope_label,
        });
    }
    let scope_indent = detect_entry_indent(&lines, scopes_section.start, scopes_section.end, 2);
    let Some(sub) = find_subsection(
        &lines,
        scopes_section.start,
        scopes_section.end,
        scope_indent,
        scope_name,
    ) else {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: scope_label,
        });
    };
    if sub.is_empty_mapping {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: scope_label,
        });
    }
    let entry_indent = detect_entry_indent(&lines, sub.start, sub.end, scope_indent + 2);
    delete_from_section(lines, &sub, entry_indent, trigger, &scope_label)
}

fn delete_from_section(
    mut lines: Vec<String>,
    section: &SectionSpan,
    entry_indent: usize,
    trigger: &str,
    scope_label: &str,
) -> Result<Vec<String>, EditError> {
    let blocks = parse_entry_blocks(&lines, section.start, section.end, entry_indent);
    let Some(idx) = blocks.iter().position(|block| block.name == trigger) else {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: scope_label.to_string(),
        });
    };
    let mut start = blocks[idx].start;
    let mut end = blocks[idx].end;

    if idx + 1 < blocks.len()
        && lines[end..blocks[idx + 1].start]
            .iter()
            .all(|line| line.trim().is_empty())
    {
        end = blocks[idx + 1].start;
    } else if idx > 0
        && lines[blocks[idx - 1].end..start]
            .iter()
            .all(|line| line.trim().is_empty())
    {
        start = blocks[idx - 1].end;
    }

    lines.drain(start..end);
    Ok(lines)
}

fn find_top_level_section(lines: &[String], key: &str) -> Option<SectionSpan> {
    for (idx, line) in lines.iter().enumerate() {
        let Some((parsed_key, rest)) = parse_mapping_key_and_rest_at_indent(line, 0) else {
            continue;
        };
        if parsed_key != key {
            continue;
        }
        let section_start = idx + 1;
        let mut section_end = lines.len();
        for (j, candidate) in lines.iter().enumerate().skip(section_start) {
            if is_top_level_key_line(candidate) {
                section_end = j;
                break;
            }
        }
        return Some(SectionSpan {
            key_index: idx,
            start: section_start,
            end: section_end,
            is_empty_mapping: strip_inline_comment(rest).trim() == "{}",
        });
    }
    None
}

fn find_subsection(
    lines: &[String],
    parent_start: usize,
    parent_end: usize,
    expected_indent: usize,
    key: &str,
) -> Option<SectionSpan> {
    for idx in parent_start..parent_end {
        let Some((parsed_key, rest)) =
            parse_mapping_key_and_rest_at_indent(&lines[idx], expected_indent)
        else {
            continue;
        };
        if parsed_key != key {
            continue;
        }
        let sub_start = idx + 1;
        let mut sub_end = parent_end;
        for (j, candidate) in lines.iter().enumerate().take(parent_end).skip(sub_start) {
            if !candidate.trim().is_empty() && indent_width(candidate) <= expected_indent {
                sub_end = j;
                break;
            }
        }
        return Some(SectionSpan {
            key_index: idx,
            start: sub_start,
            end: sub_end,
            is_empty_mapping: strip_inline_comment(rest).trim() == "{}",
        });
    }
    None
}

fn detect_entry_indent(lines: &[String], start: usize, end: usize, default_indent: usize) -> usize {
    for line in &lines[start..end] {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = indent_width(line);
        if indent > 0 && parse_mapping_key_and_rest_at_indent(line, indent).is_some() {
            return indent;
        }
    }
    default_indent
}

/// Triggers of `scope` in the order `text` lists them.
pub(crate) fn listed_triggers(text: &str, scope: &SnippetScope) -> Vec<String> {
    let lines = split_lines_preserving_structure(text);
    let section = match scope {
        SnippetScope::Global => find_top_level_section(&lines, "snippets"),
        SnippetScope::Named(name) => find_top_level_section(&lines, "scopes").and_then(|scopes| {
            let indent = detect_entry_indent(&lines, scopes.start, scopes.end, 2);
            find_subsection(&lines, scopes.start, scopes.end, indent, name)
        }),
    };
    let Some(section) = section else {
        return Vec::new();
    };
    let indent = detect_entry_indent(&lines, section.start, section.end, 2);
    parse_entry_blocks(&lines, section.start, section.end, indent)
        .into_iter()
        .map(|block| block.name)
        .collect()
}

fn find_keep_sorted_span(lines: &[String], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut open = None;
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        let trimmed = line.trim();
        if trimmed.starts_with("# keep-sorted start") {
            open = Some(idx);
        } else if trimmed.starts_with("# keep-sorted end") {
            if let Some(start_idx) = open {
                return Some((start_idx, idx));
            }
        }
    }
    None
}

fn parse_entry_blocks(
    lines: &[String],
    start: usize,
    end: usize,
    entry_indent: usize,
) -> Vec<EntryBlock> {
    let mut blocks = Vec::new();
    let mut i = start;
    while i < end {
        let Some((name, _)) = parse_mapping_key_and_rest_at_indent(&lines[i], entry_indent) else {
            i += 1;
            continue;
        };
        let block_start = i;
        i += 1;
        while i < end {
            let line = &lines[i];
            if !line.trim().is_empty() && indent_width(line) <= entry_indent {
                break;
            }
            i += 1;
        }
        let mut block_end = i;
        while block_end > block_start + 1 && lines[block_end - 1].trim().is_empty() {
            block_end -= 1;
        }
        blocks.push(EntryBlock {
            name,
            start: block_start,
            end: block_end,
        });
    }
    blocks
}

fn insert_index_for_new_entry(name: &str, blocks: &[EntryBlock]) -> Option<usize> {
    if blocks.is_empty() {
        return None;
    }
    let rendered_keys: Vec<String> = blocks.iter().map(|b| keep_sorted_key(&b.name)).collect();
    if is_sorted(&rendered_keys) {
        let target = keep_sorted_key(name);
        return rendered_keys.iter().position(|existing| *existing > target);
    }
    let plain_keys: Vec<&str> = blocks.iter().map(|b| b.name.as_str()).collect();
    if is_sorted(&plain_keys) {
        return plain_keys.iter().position(|existing| *existing > name);
    }
    None
}

fn is_sorted<T: Ord>(items: &[T]) -> bool {
    items.windows(2).all(|pair| pair[0] <= pair[1])
}

fn insert_entry_lines(
    mut lines: Vec<String>,
    section_start: usize,
    blocks: &[EntryBlock],
    insert_before_block: Option<usize>,
    entry_lines: Vec<String>,
) -> Vec<String> {
    if blocks.is_empty() {
        lines.splice(section_start..section_start, entry_lines);
        return lines;
    }
    let gap = canonical_gap(blocks, &lines);
    let mut inserted = Vec::with_capacity(entry_lines.len() + gap);
    let insert_at = match insert_before_block {
        None => {
            inserted.extend(std::iter::repeat_n(String::new(), gap));
            inserted.extend(entry_lines);
            blocks[blocks.len() - 1].end
        }
        Some(idx) => {
            inserted.extend(entry_lines);
            inserted.extend(std::iter::repeat_n(String::new(), gap));
            blocks[idx].start
        }
    };
    lines.splice(insert_at..insert_at, inserted);
    lines
}

fn canonical_gap(blocks: &[EntryBlock], lines: &[String]) -> usize {
    let mut counts = BTreeMap::<usize, usize>::new();
    let mut first_order = Vec::new();
    for pair in blocks.windows(2) {
        let gap_lines = &lines[pair[0].end..pair[1].start];
        if gap_lines.iter().all(|line| line.trim().is_empty()) {
            let len = gap_lines.len();
            if !counts.contains_key(&len) {
                first_order.push(len);
            }
            *counts.entry(len).or_default() += 1;
        }
    }
    first_order
        .into_iter()
        .max_by_key(|len| counts[len])
        .unwrap_or(0)
}

fn content_insert_index(lines: &[String], start: usize, end: usize) -> usize {
    let mut insert_at = start;
    for (idx, line) in lines.iter().enumerate().take(end).skip(start) {
        if !line.trim().is_empty() {
            insert_at = idx + 1;
        }
    }
    insert_at
}

fn is_top_level_key_line(line: &str) -> bool {
    !line.is_empty()
        && !line.starts_with(char::is_whitespace)
        && !line.starts_with('#')
        && !line.starts_with("---")
        && !line.starts_with("...")
}

fn indent_width(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn strip_inline_comment(rest: &str) -> &str {
    let bytes = rest.as_bytes();
    for (idx, byte) in bytes.iter().enumerate() {
        if *byte == b'#' && (idx == 0 || bytes[idx - 1].is_ascii_whitespace()) {
            return &rest[..idx];
        }
    }
    rest
}

fn parse_mapping_key_and_rest_at_indent(
    line: &str,
    expected_indent: usize,
) -> Option<(String, &str)> {
    let bytes = line.as_bytes();
    if bytes.len() <= expected_indent {
        return None;
    }
    if !bytes[..expected_indent].iter().all(|b| *b == b' ') {
        return None;
    }
    let rest = &line[expected_indent..];
    if rest.starts_with(' ') || rest.starts_with('\t') || rest.starts_with('#') {
        return None;
    }

    if rest.starts_with('"') {
        return parse_double_quoted_key(rest);
    }
    if rest.starts_with('\'') {
        return parse_single_quoted_key(rest);
    }

    // Reject YAML indicator characters that cannot start a plain mapping key.
    if let Some(first) = rest.chars().next() {
        if matches!(
            first,
            '-' | '?'
                | ':'
                | '['
                | ']'
                | '{'
                | '}'
                | ','
                | '&'
                | '*'
                | '!'
                | '|'
                | '>'
                | '%'
                | '@'
                | '`'
        ) {
            return None;
        }
    }

    let rbytes = rest.as_bytes();
    for (idx, byte) in rbytes.iter().enumerate() {
        if *byte == b':'
            && (idx + 1 == rbytes.len() || matches!(rbytes[idx + 1], b' ' | b'\t' | b'#'))
        {
            let key = rest[..idx].trim_end_matches([' ', '\t']);
            if key.is_empty() {
                return None;
            }
            return Some((key.to_string(), &rest[idx + 1..]));
        }
    }
    None
}

fn parse_double_quoted_key(rest: &str) -> Option<(String, &str)> {
    let mut chars = rest.char_indices().skip(1);
    let mut key = String::new();
    let mut close_end = None;
    while let Some((idx, ch)) = chars.next() {
        if ch == '"' {
            close_end = Some(idx + ch.len_utf8());
            break;
        }
        if ch == '\\' {
            let (_, escaped) = chars.next()?;
            match escaped {
                '"' => key.push('"'),
                '\\' => key.push('\\'),
                '/' => key.push('/'),
                'b' => key.push('\u{0008}'),
                'f' => key.push('\u{000C}'),
                'n' => key.push('\n'),
                'r' => key.push('\r'),
                't' => key.push('\t'),
                '0' => key.push('\0'),
                ' ' => key.push(' '),
                'u' => {
                    let mut hex = String::with_capacity(4);
                    for _ in 0..4 {
                        hex.push(chars.next()?.1);
                    }
                    let code = u32::from_str_radix(&hex, 16).ok()?;
                    key.push(char::from_u32(code)?);
                }
                other => key.push(other),
            }
        } else {
            key.push(ch);
        }
    }
    let after = rest[close_end?..].trim_start_matches([' ', '\t']);
    let colon_rest = after.strip_prefix(':')?;
    if colon_rest.is_empty() || colon_rest.starts_with([' ', '\t', '#']) {
        Some((key, colon_rest))
    } else {
        None
    }
}

fn parse_single_quoted_key(rest: &str) -> Option<(String, &str)> {
    let bytes = rest.as_bytes();
    let mut idx = 1usize;
    let mut key = String::new();
    let mut close_end = None;
    while idx < bytes.len() {
        let ch = rest[idx..].chars().next()?;
        if ch == '\'' {
            if bytes.get(idx + 1) == Some(&b'\'') {
                key.push('\'');
                idx += 2;
                continue;
            }
            close_end = Some(idx + 1);
            break;
        }
        key.push(ch);
        idx += ch.len_utf8();
    }
    let after = rest[close_end?..].trim_start_matches([' ', '\t']);
    let colon_rest = after.strip_prefix(':')?;
    if colon_rest.is_empty() || colon_rest.starts_with([' ', '\t', '#']) {
        Some((key, colon_rest))
    } else {
        None
    }
}

fn split_lines_preserving_structure(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let normalized = text.strip_suffix('\n').unwrap_or(text);
    normalized
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

fn join_lines_with_trailing_newline(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::catalog::MatchMode;
    use crate::config::SnippetDetails;

    #[test]
    fn quotes_ambiguous_yaml_keys_and_preserves_roundtrip() {
        let mut config = ConfigFile::default();
        for key in [
            "--", "no", "on", "off", "yes", "true", "false", "null", "123", "fe",
        ] {
            config
                .snippets
                .insert(key.to_string(), SnippetSpec::Short(format!("val:{key}")));
        }
        let rendered = render_config_yaml(&config);
        assert!(rendered.contains("\"--\":"));
        assert!(rendered.contains("\"no\":"));
        assert!(rendered.contains("\"on\":"));
        assert!(rendered.contains("\"off\":"));
        assert!(rendered.contains("\"yes\":"));
        assert!(rendered.contains("\"true\":"));
        assert!(rendered.contains("\"false\":"));
        assert!(rendered.contains("\"null\":"));
        assert!(rendered.contains("\"123\":"));
        assert!(rendered.contains("\n  fe:"));

        let parsed = ConfigFile::from_yaml_str(&rendered).unwrap();
        assert_eq!(parsed.snippets.len(), 10);
        assert_eq!(parsed.snippets["no"].body(), "val:no");
        assert_eq!(parsed.snippets["--"].body(), "val:--");
    }

    #[test]
    fn keep_sorted_and_comments_survive_upsert_and_delete() {
        let original = r#"# header comment
version: 1

snippets:
  # keep-sorted start
  "--":
    body: "—"
    match: suffix
    capitalize: false
    description: "Em dash"

  alpha: "alpha team"

  item: "the $1 item"
  # keep-sorted end
  # trailing note outside keep-sorted

scopes:
  sase:
    # keep-sorted start
    bd: "the #{project}-$1 bead"
    # keep-sorted end
"#;
        let upserted = preview_upsert_text(
            original,
            &SnippetScope::Global,
            "fe",
            &SnippetSpec::Short("for example".to_string()),
        );
        assert!(upserted.contains("# header comment"));
        assert!(upserted.contains("# trailing note outside keep-sorted"));
        assert!(upserted.contains("  alpha: \"alpha team\"\n\n  fe: \"for example\"\n\n  item:"));

        let multiline = preview_upsert_text(
            &upserted,
            &SnippetScope::Global,
            "cb",
            &SnippetSpec::Short("```$1\n$2\n```".to_string()),
        );
        assert!(multiline.contains("  cb: |-\n    ```$1\n    $2\n    ```"));
        let parsed = ConfigFile::from_yaml_str(&multiline).unwrap();
        assert_eq!(parsed.snippets["cb"].body(), "```$1\n$2\n```");

        let deleted = preview_delete_text(&multiline, &SnippetScope::Global, "fe").unwrap();
        assert!(!deleted.contains("fe:"));
        assert!(deleted.contains("# trailing note outside keep-sorted"));
        assert!(deleted.contains("  # keep-sorted start"));
        assert!(deleted.contains("  # keep-sorted end"));
    }

    #[test]
    fn sha256_conflict_guard_rejects_stale_writes_and_persists_atomically() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("snippets.yml");
        let initial = "version: 1\nsnippets:\n  fe: \"for example\"\n";
        let digest = apply_text_atomically(&path, initial, None).unwrap();

        let err = apply_text_atomically(
            &path,
            "version: 1\nsnippets:\n  fe: \"stale\"\n",
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
        )
        .unwrap_err();
        assert!(matches!(err, EditError::Conflict { .. }));
        assert_eq!(fs::read_to_string(&path).unwrap(), initial);

        let updated = "version: 1\nsnippets:\n  fe: \"updated\"\n";
        let next_digest = apply_text_atomically(&path, updated, Some(&digest)).unwrap();
        assert_ne!(next_digest, digest);
        assert_eq!(fs::read_to_string(&path).unwrap(), updated);
    }

    #[test]
    fn plan_upsert_blocks_scope_violations_cycles_and_unguarded_vars() {
        let base = "version: 1\nsnippets:\n  a: \"#[b]\"\n  b: \"leaf\"\nscopes:\n  sase:\n    sec: \"secret\"\n";
        let path = Path::new("/tmp/snippets.yml");

        let cycle_err = plan_upsert_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "b",
            &SnippetSpec::Short("#[a]".to_string()),
            &UpsertOptions {
                force: true,
                strict_missing_targets: false,
            },
        )
        .unwrap_err();
        assert!(matches!(cycle_err, EditError::ValidationFailed(_)));

        let scope_err = plan_upsert_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "bad_global",
            &SnippetSpec::Short("#[sec]".to_string()),
            &UpsertOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(scope_err, EditError::ValidationFailed(_)));

        let var_err = plan_upsert_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "bad_var",
            &SnippetSpec::Short("#{project}".to_string()),
            &UpsertOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(var_err, EditError::ValidationFailed(_)));
    }

    #[test]
    fn plan_remove_requires_force_when_inbound_callers_exist() {
        let base = "version: 1\nsnippets:\n  alpha: \"alpha team\"\n  panel: \"#[alpha] panel\"\n";
        let path = Path::new("/tmp/snippets.yml");

        let blocked = plan_remove_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "alpha",
            &RemoveOptions { force: false },
        )
        .unwrap_err();
        assert!(matches!(blocked, EditError::HasInboundCallers { .. }));

        let forced = plan_remove_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "alpha",
            &RemoveOptions { force: true },
        )
        .unwrap();
        assert!(!forced.after_text.contains("alpha:"));
        assert!(forced.unified_diff.contains("-  alpha:"));
    }

    #[test]
    fn plan_move_rewrites_inbound_call_sites_preserving_args_and_casing_and_checks_scopes() {
        let base = r##"version: 1
snippets:
  # keep-sorted start
  alpha: "alpha team"
  panel: "#[alpha] #[Alpha] panel"
  wrap: "#[alpha(one, two)] and #[Alpha:three]"
  # keep-sorted end
scopes:
  sase:
    # keep-sorted start
    scoped_note: "review items"
    sase_caller: "use #[alpha] and #[Alpha] here"
    # keep-sorted end
"##;
        let path = Path::new("/tmp/snippets.yml");
        let plan = plan_move_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "alpha",
            &SnippetScope::Global,
            "team",
            &MoveOptions::default(),
        )
        .unwrap();

        let after = ConfigFile::from_yaml_str(&plan.after_text).unwrap();
        assert!(!after.snippets.contains_key("alpha"));
        assert_eq!(after.snippets["team"].body(), "alpha team");
        assert_eq!(after.snippets["panel"].body(), "#[team] #[Team] panel");
        assert_eq!(
            after.snippets["wrap"].body(),
            "#[team(one, two)] and #[Team:three]"
        );
        assert_eq!(
            after.scopes["sase"]["sase_caller"].body(),
            "use #[team] and #[Team] here"
        );
        assert_eq!(plan.rewritten_callers.len(), 3);

        // Moving `scoped_note` from scopes.sase to global succeeds cleanly.
        let promote = plan_move_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Named("sase".to_string()),
            "scoped_note",
            &SnippetScope::Global,
            "scoped_note",
            &MoveOptions::default(),
        )
        .unwrap();
        let promoted = ConfigFile::from_yaml_str(&promote.after_text).unwrap();
        assert!(promoted.snippets.contains_key("scoped_note"));
        assert!(!promoted.scopes["sase"].contains_key("scoped_note"));

        // Moving `alpha` (called by global `panel`) into scopes.sase fails downward-only scope check.
        let demote_err = plan_move_in_text(
            path,
            path,
            None,
            false,
            false,
            base,
            None,
            &SnippetScope::Global,
            "alpha",
            &SnippetScope::Named("sase".to_string()),
            "alpha",
            &MoveOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(demote_err, EditError::ValidationFailed(_)));
    }

    #[test]
    fn detailed_entry_roundtrips_through_yaml_edit() {
        let yaml = preview_upsert_text(
            "",
            &SnippetScope::Global,
            "--",
            &SnippetSpec::Detailed(SnippetDetails {
                body: "—".to_string(),
                match_mode: MatchMode::Suffix,
                capitalize: Some(false),
                description: Some("Em dash".to_string()),
                direct_tab: Some(true),
            }),
        );
        let parsed = ConfigFile::from_yaml_str(&yaml).unwrap();
        let spec = &parsed.snippets["--"];
        assert_eq!(spec.body(), "—");
        assert_eq!(spec.match_mode(), MatchMode::Suffix);
        assert_eq!(spec.capitalize(), Some(false));
        assert_eq!(spec.description(), Some("Em dash"));
        assert_eq!(spec.direct_tab(), Some(true));
    }
}
