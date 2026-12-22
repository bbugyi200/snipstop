//! Saving one snippet for a caller that shows the result before and after.
//!
//! [`plan_add`] and [`plan_edit_body`] refuse what would surprise the author, and
//! [`check_entry`] describes what an entry does whether or not it can be saved.
//! [`literal_template`] turns plain text into a template that expands to that text.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::catalog::{
    compose_catalog, uppercase_first_scalar, validate_trigger_for_mode, ComposedCatalog, MatchMode,
    SnippetCallStatus, SnippetDefinition, SnippetScope,
};
use crate::config::{
    apply_capture_profile, collect_active_entries, direct_tab_enabled, resolve_write_target,
    validate_all_scopes, ConfigError, ConfigFile, EntryMetadata, SnippetSpec, WriteTarget,
};
use crate::session::{plan_rich_snippet_expansion, OffsetEncoding, PlannedStop};
use crate::variables::extract_direct_variables;
use crate::yaml_edit::{
    build_mutation_plan, collect_inbound_callers, content_digest, format_scope_name,
    plan_upsert_in_text, read_optional_file, EditError, MutationPlan, UpsertOptions,
};

/// Named scope whose entries only Bob Mac Capture sees.
const CAPTURE_SCOPE: &str = "capture";

/// The catalog as its writable file holds it.
///
/// With chezmoi that is the source file, which can be ahead of the deployed file that
/// expansion reads. Edits must start from it, or they would undo what is waiting there.
#[derive(Debug, Clone)]
pub struct CatalogSource {
    pub target: WriteTarget,
    pub use_chezmoi: bool,
    pub text: String,
    pub config: ConfigFile,
}

impl CatalogSource {
    /// Read the writable catalog behind the deployed `config_path`.
    pub fn read(config_path: &Path) -> Result<Self, EditError> {
        let deployed_text = read_optional_file(config_path)?;
        let deployed = ConfigFile::from_yaml_str(&deployed_text)?;
        let use_chezmoi = deployed.settings.chezmoi;
        let target = resolve_write_target(config_path, use_chezmoi)?;
        let (text, config) = if target.write_path == config_path {
            (deployed_text, deployed)
        } else {
            let text = read_optional_file(&target.write_path)?;
            let config = ConfigFile::from_yaml_str(&text)?;
            (text, config)
        };
        Ok(Self {
            target,
            use_chezmoi,
            text,
            config,
        })
    }

    /// The entry stored under exactly this trigger and scope.
    pub fn entry(&self, scope: &SnippetScope, trigger: &str) -> Option<&SnippetSpec> {
        self.config.section(scope)?.get(trigger)
    }

    /// Digest guarding edits to this text.
    pub fn digest(&self) -> String {
        content_digest(self.text.as_bytes())
    }

    /// Bring the deployed file up to date with this text, unless it was edited by hand.
    pub(crate) fn deploy(&self) -> Result<(), EditError> {
        let plan = build_mutation_plan(
            &self.target.read_path,
            &self.target.write_path,
            self.target.apply_target.as_deref(),
            self.target.via_chezmoi,
            self.use_chezmoi,
            &self.text,
            self.text.clone(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        plan.apply(None).map(|_| ())
    }

    fn plan_upsert(
        &self,
        project_overlay: Option<&ConfigFile>,
        scope: &SnippetScope,
        trigger: &str,
        spec: &SnippetSpec,
    ) -> Result<MutationPlan, EditError> {
        let planned = plan_upsert_in_text(
            &self.target.read_path,
            &self.target.write_path,
            self.target.apply_target.as_deref(),
            self.target.via_chezmoi,
            self.use_chezmoi,
            &self.text,
            project_overlay,
            scope,
            trigger,
            spec,
            &UpsertOptions {
                force: true,
                strict_missing_targets: false,
            },
        );
        let unreadable = || {
            EditError::ValidationFailed(format!(
                "snippet {trigger:?} holds characters that cannot be stored in YAML"
            ))
        };
        let plan = match planned {
            // The catalog parsed before this entry was added to it.
            Err(EditError::Config(ConfigError::YamlParse(_))) => return Err(unreadable()),
            Err(EditError::ValidationFailed(detail)) => {
                return Err(self
                    .missing_variables(project_overlay, scope, trigger, spec)
                    .unwrap_or(EditError::ValidationFailed(detail)))
            }
            other => other?,
        };
        let stored = ConfigFile::from_yaml_str(&plan.after_text)?;
        let survived = stored
            .section(scope)
            .and_then(|entries| entries.get(trigger))
            .is_some_and(|entry| same_entry(entry, spec));
        if !survived {
            return Err(unreadable());
        }
        Ok(plan)
    }

    /// Explain a failed validation by the variables this global entry needs, if it needs any.
    fn missing_variables(
        &self,
        project_overlay: Option<&ConfigFile>,
        scope: &SnippetScope,
        trigger: &str,
        spec: &SnippetSpec,
    ) -> Option<EditError> {
        if *scope != SnippetScope::Global {
            return None;
        }
        let view = View::with_entry(&self.config, project_overlay, scope, trigger, spec);
        let variables = view.composed.required_vars.get(trigger)?;
        (!variables.is_empty()).then(|| EditError::NeedsVariable {
            trigger: trigger.to_string(),
            variables: variables.iter().cloned().collect(),
        })
    }

    fn unchanged_plan(
        &self,
        project_overlay: Option<&ConfigFile>,
        scope: &SnippetScope,
        trigger: &str,
    ) -> MutationPlan {
        build_mutation_plan(
            &self.target.read_path,
            &self.target.write_path,
            self.target.apply_target.as_deref(),
            self.target.via_chezmoi,
            self.use_chezmoi,
            &self.text,
            self.text.clone(),
            Vec::new(),
            collect_inbound_callers(&self.config, project_overlay, scope, trigger),
            validate_all_scopes(&self.config, project_overlay),
        )
    }

    /// The snippet in the same scope that a new `trigger` would clash with by capital form.
    ///
    /// Other scopes do not count, just as they may hold the same trigger: a named scope
    /// is there to override.
    fn alias_conflict(
        &self,
        scope: &SnippetScope,
        trigger: &str,
        spec: &SnippetSpec,
    ) -> Option<String> {
        if let Some(owner) = alias_owner(&self.config, scope, trigger) {
            return Some(owner.to_string());
        }
        let alias = own_alias(&self.config, trigger, spec)?;
        self.entry(scope, &alias).is_some().then_some(alias)
    }
}

/// Plan a new snippet, or an unchanged plan when the catalog already holds exactly it.
///
/// `force` replaces a different entry under the same trigger and accepts a clash between
/// capital forms. It never accepts blank text.
pub fn plan_add(
    source: &CatalogSource,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
    force: bool,
) -> Result<MutationPlan, EditError> {
    let validation = validate_trigger_for_mode(trigger, spec.match_mode());
    if !validation.valid {
        return Err(EditError::InvalidTrigger {
            trigger: trigger.to_string(),
            reason: validation.reason.unwrap_or_default(),
        });
    }
    refuse_blank(spec.body())?;
    match source.entry(scope, trigger) {
        Some(existing) if same_entry(existing, spec) => {
            return Ok(source.unchanged_plan(project_overlay, scope, trigger));
        }
        Some(_) if !force => {
            return Err(EditError::AlreadyExists {
                trigger: trigger.to_string(),
                scope: format_scope_name(scope),
            });
        }
        Some(_) => {}
        None if !force => {
            if let Some(existing) = source.alias_conflict(scope, trigger, spec) {
                return Err(EditError::AliasConflict {
                    trigger: trigger.to_string(),
                    existing,
                });
            }
        }
        None => {}
    }
    source.plan_upsert(project_overlay, scope, trigger, spec)
}

/// Plan new text for an existing snippet, keeping every other field it has.
pub fn plan_edit_body(
    source: &CatalogSource,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    body: &str,
) -> Result<MutationPlan, EditError> {
    let Some(existing) = source.entry(scope, trigger) else {
        return Err(EditError::NotFound {
            trigger: trigger.to_string(),
            scope: format_scope_name(scope),
        });
    };
    refuse_blank(body)?;
    if existing.body() == body {
        return Ok(source.unchanged_plan(project_overlay, scope, trigger));
    }
    let updated = existing.with_body(body.to_string());
    source.plan_upsert(project_overlay, scope, trigger, &updated)
}

fn refuse_blank(body: &str) -> Result<(), EditError> {
    if body.trim().is_empty() {
        Err(EditError::EmptyBody)
    } else {
        Ok(())
    }
}

/// Whether two specs mean the same entry, however each is written in YAML.
fn same_entry(left: &SnippetSpec, right: &SnippetSpec) -> bool {
    left.body() == right.body()
        && left.match_mode() == right.match_mode()
        && left.capitalize() == right.capitalize()
        && left.description() == right.description()
        && left.direct_tab() == right.direct_tab()
}

/// The capital form `spec` would add for `trigger`, if it adds one.
fn own_alias(config: &ConfigFile, trigger: &str, spec: &SnippetSpec) -> Option<String> {
    if !spec
        .capitalize()
        .unwrap_or(config.settings.capitalize_aliases)
    {
        return None;
    }
    let alias = uppercase_first_scalar(trigger);
    (alias != trigger).then_some(alias)
}

/// The entry of `scope` whose generated capital form is `spelling`.
///
/// An explicit entry with that spelling, in this scope or in the global layer beneath
/// it, stops the capital form from being generated at all.
fn alias_owner<'a>(
    config: &'a ConfigFile,
    scope: &SnippetScope,
    spelling: &str,
) -> Option<&'a str> {
    let entries = config.section(scope)?;
    if entries.contains_key(spelling) || config.snippets.contains_key(spelling) {
        return None;
    }
    entries
        .iter()
        .find(|(trigger, spec)| own_alias(config, trigger, spec).as_deref() == Some(spelling))
        .map(|(trigger, _)| trigger.as_str())
}

/// What an entry does, and what is already there, as shown beside an authoring form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryCheck {
    /// Template text, as stored.
    pub body: String,
    /// What the trigger inserts, with calls expanded and tabstops removed.
    pub text: String,
    pub stops_utf16: Vec<PlannedStop>,
    pub exit_utf16: usize,
    /// Numbered tabstops, not counting the final exit.
    pub field_count: usize,
    pub capture: CaptureFacts,
    /// Stored entries this trigger meets, the ones in its own scope first.
    pub existing: Vec<ExistingEntry>,
    /// Things worth saying that do not stop a save.
    pub warnings: Vec<EntryWarning>,
}

/// How Bob Mac Capture treats an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureFacts {
    /// Whether the entry is in the capture export at all.
    pub eligible: bool,
    /// Why it is not: `scoped`, `shadowed`, or a profile omission such as `multiline`.
    pub reason: Option<String>,
    /// Whether Tab expands it straight from a draft.
    pub direct_tab: bool,
}

/// How a stored entry meets the trigger being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExistingVia {
    /// It is stored under the same trigger.
    Trigger,
    /// The trigger is its generated capital form.
    Alias,
    /// It is stored under the capital form the trigger would generate.
    Capital,
}

/// A stored entry that already answers to the trigger, or to its capital form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistingEntry {
    /// The spelling in question.
    pub trigger: String,
    /// The trigger to edit, which differs from `trigger` only for a generated capital form.
    pub canonical: String,
    pub scope: String,
    pub via: ExistingVia,
    /// Template text of `canonical`.
    pub body: String,
    /// What `trigger` inserts today.
    pub text: String,
}

/// A caution that does not stop a save.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryWarning {
    /// `missing_target`: `detail` names a snippet the text calls that does not exist.
    pub code: String,
    pub detail: String,
}

/// Describe `spec` as if it were stored under `trigger`, even when it could not be.
pub fn check_entry(
    source: &CatalogSource,
    project_overlay: Option<&ConfigFile>,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
) -> EntryCheck {
    let config = &source.config;
    let view = View::with_entry(config, project_overlay, scope, trigger, spec);
    let expansion = view.expand(trigger);
    let mut missing: Vec<&str> = Vec::new();
    for call in view.composed.calls.get(trigger).into_iter().flatten() {
        let target = call.authored_target.as_str();
        if call.status == SnippetCallStatus::Missing && !missing.contains(&target) {
            missing.push(target);
        }
    }
    EntryCheck {
        body: spec.body().to_string(),
        field_count: expansion
            .stops
            .iter()
            .filter(|stop| stop.index >= 1)
            .count(),
        text: expansion.text,
        stops_utf16: expansion.stops,
        exit_utf16: expansion.exit,
        capture: capture_facts(config, scope, trigger, spec),
        existing: existing_entries(config, scope, trigger, spec),
        warnings: missing
            .into_iter()
            .map(|target| EntryWarning {
                code: "missing_target".into(),
                detail: target.to_string(),
            })
            .collect(),
    }
}

/// One composed catalog: the global layer, plus a named scope when there is one.
struct View {
    composed: ComposedCatalog,
    metadata: BTreeMap<String, EntryMetadata>,
}

impl View {
    fn new(
        config: &ConfigFile,
        project_overlay: Option<&ConfigFile>,
        scope: &SnippetScope,
    ) -> Self {
        let scope_name = match scope {
            SnippetScope::Global => None,
            SnippetScope::Named(name) => Some(name.as_str()),
        };
        let (definitions, metadata) =
            collect_active_entries(config, project_overlay, None, None, scope_name);
        Self {
            composed: compose_catalog(definitions, config.settings.capitalize_aliases),
            metadata,
        }
    }

    /// Compose the catalog with `spec` stored under `trigger`, hiding any project overlay's.
    fn with_entry(
        config: &ConfigFile,
        project_overlay: Option<&ConfigFile>,
        scope: &SnippetScope,
        trigger: &str,
        spec: &SnippetSpec,
    ) -> Self {
        let mut config = config.clone();
        section_mut(&mut config, scope).insert(trigger.to_string(), spec.clone());
        let overlay = project_overlay.cloned().map(|mut overlay| {
            section_mut(&mut overlay, scope).remove(trigger);
            overlay
        });
        Self::new(&config, overlay.as_ref(), scope)
    }

    fn expand(&self, spelling: &str) -> crate::session::RichExpansionPlan {
        let template = self
            .composed
            .templates
            .get(spelling)
            .map(String::as_str)
            .unwrap_or_default();
        plan_rich_snippet_expansion(template, "", false, OffsetEncoding::Utf16)
    }
}

fn section_mut<'a>(
    config: &'a mut ConfigFile,
    scope: &SnippetScope,
) -> &'a mut BTreeMap<String, SnippetSpec> {
    match scope {
        SnippetScope::Global => &mut config.snippets,
        SnippetScope::Named(name) => config.scopes.entry(name.clone()).or_default(),
    }
}

fn capture_facts(
    config: &ConfigFile,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
) -> CaptureFacts {
    let omitted = |reason: String| CaptureFacts {
        eligible: false,
        reason: Some(reason),
        direct_tab: false,
    };
    let capture_scope = SnippetScope::Named(CAPTURE_SCOPE.to_string());
    if *scope != SnippetScope::Global && *scope != capture_scope {
        return omitted("scoped".into());
    }
    if *scope == SnippetScope::Global
        && config
            .section(&capture_scope)
            .is_some_and(|entries| entries.contains_key(trigger))
    {
        return omitted("shadowed".into());
    }

    let mut config = config.clone();
    section_mut(&mut config, scope).insert(trigger.to_string(), spec.clone());
    let view = View::new(&config, None, &capture_scope);
    let (_, included, report) = apply_capture_profile(
        &view.composed,
        &view.metadata,
        config.settings.capitalize_aliases,
    );
    match included.get(trigger) {
        Some(entry) => CaptureFacts {
            eligible: true,
            reason: None,
            direct_tab: direct_tab_enabled(
                trigger,
                trigger,
                entry.match_mode,
                entry.direct_tab,
                &config.settings.capture,
            ),
        },
        None => omitted(
            report
                .omitted
                .iter()
                .find(|entry| entry.trigger == trigger)
                .map(|entry| entry.reason.as_str())
                .unwrap_or("invalid_trigger")
                .to_string(),
        ),
    }
}

fn existing_entries(
    config: &ConfigFile,
    scope: &SnippetScope,
    trigger: &str,
    spec: &SnippetSpec,
) -> Vec<ExistingEntry> {
    let mut scopes = vec![SnippetScope::Global];
    scopes.extend(config.scopes.keys().cloned().map(SnippetScope::Named));
    scopes.sort_by_key(|candidate| candidate != scope);

    let capital = own_alias(config, trigger, spec);
    let mut found = Vec::new();
    for layer in &scopes {
        let Some(entries) = config.section(layer) else {
            continue;
        };
        let view = OnceCell::new();
        let mut push = |spelling: &str, canonical: &str, via: ExistingVia| {
            let Some(entry) = entries.get(canonical) else {
                return;
            };
            let view = view.get_or_init(|| View::new(config, None, layer));
            found.push(ExistingEntry {
                trigger: spelling.to_string(),
                canonical: canonical.to_string(),
                scope: layer.name().to_string(),
                via,
                body: entry.body().to_string(),
                text: view.expand(spelling).text,
            });
        };
        push(trigger, trigger, ExistingVia::Trigger);
        if let Some(owner) = alias_owner(config, layer, trigger) {
            push(trigger, owner, ExistingVia::Alias);
        }
        if let Some(capital) = &capital {
            push(capital, capital, ExistingVia::Capital);
        }
    }
    found
}

/// Why plain text has no template that expands to it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LiteralError {
    #[error("{call} would insert another snippet, and there is no way to write it literally")]
    Call { call: String },
    #[error("{variable} is a snippet variable, and there is no way to write it literally")]
    Variable { variable: String },
    #[error("this text cannot be stored so that it expands to itself")]
    Unrepresentable,
}

/// Turn plain text into a template that expands to exactly that text.
///
/// Only `$` can be escaped, so text holding a snippet call or a variable is refused. The
/// result is expanded and compared with `text` before it is returned.
pub fn literal_template(text: &str) -> Result<String, LiteralError> {
    let template = escape_dollars(text);
    for candidate in [text, template.as_str()] {
        if let Some(call) = first_call(candidate) {
            return Err(LiteralError::Call { call });
        }
        if let Some(name) = extract_direct_variables(candidate).first() {
            return Err(LiteralError::Variable {
                variable: format!("#{{{name}}}"),
            });
        }
    }
    let composed = compose_alone(&template);
    let expansion = plan_rich_snippet_expansion(
        &composed.templates[ALONE],
        "",
        false,
        OffsetEncoding::Scalar,
    );
    if expansion.text == text && expansion.stops.is_empty() {
        Ok(template)
    } else {
        Err(LiteralError::Unrepresentable)
    }
}

/// Escape every `$`, doubling the backslashes that touch it so they survive the escape.
fn escape_dollars(text: &str) -> String {
    let mut template = String::with_capacity(text.len());
    let mut backslashes = 0usize;
    for ch in text.chars() {
        if ch == '$' {
            template.extend(std::iter::repeat_n('\\', backslashes + 1));
        }
        backslashes = if ch == '\\' { backslashes + 1 } else { 0 };
        template.push(ch);
    }
    template
}

const ALONE: &str = "literal";

fn compose_alone(template: &str) -> ComposedCatalog {
    compose_catalog(
        [SnippetDefinition {
            trigger: ALONE.to_string(),
            template: template.to_string(),
            scope: SnippetScope::Global,
            match_mode: MatchMode::Word,
            capitalize: Some(false),
        }],
        false,
    )
}

fn first_call(template: &str) -> Option<String> {
    let composed = compose_alone(template);
    let span = composed.calls.get(ALONE)?.first()?.span;
    Some(template[span.start..span.end].to_string())
}
