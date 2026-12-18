//! Deterministic migrator from legacy `sase.yml` (`ace.snippets` + zero-input `macros:`) to `snippets.yml`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::catalog::{
    compose_catalog, validate_trigger_for_mode, MatchMode, SnippetDefinition, SnippetDiagnostic,
    SnippetScope,
};
use crate::config::{
    validate_all_scopes, CaptureSettings, CaptureTabMode, ConfigError, ConfigFile, Settings,
    SnippetDetails, SnippetSpec, CONFIG_SCHEMA_VERSION,
};
use crate::yaml_edit::render_config_yaml;

/// Errors produced when reading or migrating a legacy `sase.yml` file.
#[derive(Debug, Error)]
pub enum MigrateError {
    #[error("failed to read legacy sase config {path}: {source}")]
    ReadFile {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid legacy sase YAML: {0}")]
    YamlParse(#[from] serde_saphyr::Error),
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// Source kind of a migrated snippet entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationSourceKind {
    AceSnippet,
    ZeroInputMacro,
    BuiltInEmDash,
}

/// Options controlling `migrate_sase_yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrateOptions {
    /// Triggers forced into `scopes.sase` regardless of structural classification.
    pub sase_overrides: BTreeSet<String>,
    /// Triggers forced into global `snippets:` regardless of structural classification.
    pub global_overrides: BTreeSet<String>,
    /// Inject the `match: suffix` em-dash trigger (`"--"` -> `"—"`).
    pub add_em_dash: bool,
    /// Promote zero-input `macros:` entries declaring `snippet:` (defaults to `true`).
    pub include_zero_input_macros: bool,
    /// Initial `settings.chezmoi` value written to the migrated config (defaults to `false`).
    pub chezmoi: bool,
}

impl Default for MigrateOptions {
    fn default() -> Self {
        Self {
            sase_overrides: BTreeSet::new(),
            global_overrides: BTreeSet::new(),
            add_em_dash: false,
            include_zero_input_macros: true,
            chezmoi: false,
        }
    }
}

/// One migrated snippet entry in `MigrationReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigratedEntry {
    pub trigger: String,
    pub scope: SnippetScope,
    pub source: MigrationSourceKind,
    pub macro_name: Option<String>,
    pub reason: String,
    pub multiline: bool,
}

/// One macro or invalid entry retained in SASE or skipped during migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedMigrationEntry {
    pub name: String,
    pub trigger: Option<String>,
    pub reason: String,
}

/// Complete result and audit trail from migrating a legacy `sase.yml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    #[serde(skip)]
    pub config: ConfigFile,
    pub yaml_text: String,
    pub global_entries: Vec<MigratedEntry>,
    pub scoped_entries: Vec<MigratedEntry>,
    pub skipped_entries: Vec<SkippedMigrationEntry>,
    pub diagnostics: Vec<SnippetDiagnostic>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacySaseConfig {
    #[serde(default)]
    ace: Option<LegacyAceSection>,
    #[serde(default)]
    macros: Option<BTreeMap<String, LegacyMacroValue>>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyAceSection {
    #[serde(default)]
    snippets: Option<BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LegacyMacroValue {
    Mapping(Box<LegacyMacroObject>),
    #[allow(dead_code)]
    Other(serde::de::IgnoredAny),
}

#[derive(Debug, Default, Deserialize)]
struct LegacyMacroObject {
    #[serde(default)]
    snippet: Option<LegacySnippetFlag>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
    #[serde(default)]
    inputs: Option<serde_json::Value>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum LegacySnippetFlag {
    Bool(bool),
    Trigger(String),
}

#[derive(Debug, Clone)]
struct CandidateEntry {
    trigger: String,
    spec: SnippetSpec,
    source: MigrationSourceKind,
    macro_name: Option<String>,
}

/// Migrate a legacy `sase.yml` file on disk.
pub fn migrate_sase_file(
    path: &Path,
    options: &MigrateOptions,
) -> Result<MigrationReport, MigrateError> {
    let text = fs::read_to_string(path).map_err(|source| MigrateError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;
    migrate_sase_yaml(&text, options)
}

/// Migrate legacy `sase.yml` YAML text into a scoped `ConfigFile` and structured `MigrationReport`.
pub fn migrate_sase_yaml(
    sase_yaml: &str,
    options: &MigrateOptions,
) -> Result<MigrationReport, MigrateError> {
    let yaml_opts = serde_saphyr::options! {
        strict_booleans: true,
    };
    let legacy: LegacySaseConfig =
        serde_saphyr::from_str_with_options::<Option<LegacySaseConfig>>(sase_yaml, yaml_opts)?
            .unwrap_or_default();

    let mut candidates = BTreeMap::<String, CandidateEntry>::new();
    let mut skipped_entries = Vec::new();

    if let Some(snippets) = legacy.ace.and_then(|ace| ace.snippets) {
        for (trigger, value) in snippets {
            let Some(body) = value.as_str() else {
                skipped_entries.push(SkippedMigrationEntry {
                    name: trigger.clone(),
                    trigger: Some(trigger),
                    reason: "non_string_ace_snippet".to_string(),
                });
                continue;
            };
            candidates.insert(
                trigger.clone(),
                CandidateEntry {
                    trigger,
                    spec: SnippetSpec::Short(body.to_string()),
                    source: MigrationSourceKind::AceSnippet,
                    macro_name: None,
                },
            );
        }
    }

    if let Some(macros) = legacy.macros {
        for (macro_name, raw_value) in macros {
            let LegacyMacroValue::Mapping(macro_obj) = raw_value else {
                continue;
            };
            let Some(snippet_flag) = macro_obj.snippet else {
                continue;
            };
            let trigger = match snippet_flag {
                LegacySnippetFlag::Bool(false) => {
                    skipped_entries.push(SkippedMigrationEntry {
                        name: macro_name,
                        trigger: None,
                        reason: "snippet_disabled".to_string(),
                    });
                    continue;
                }
                LegacySnippetFlag::Bool(true) => macro_name
                    .rsplit('/')
                    .next()
                    .unwrap_or(&macro_name)
                    .to_string(),
                LegacySnippetFlag::Trigger(custom) => custom,
            };

            if has_nonempty_inputs(macro_obj.input.as_ref())
                || has_nonempty_inputs(macro_obj.inputs.as_ref())
            {
                skipped_entries.push(SkippedMigrationEntry {
                    name: macro_name,
                    trigger: Some(trigger),
                    reason: "parameterized_macro_overlay".to_string(),
                });
                continue;
            }

            if !options.include_zero_input_macros {
                skipped_entries.push(SkippedMigrationEntry {
                    name: macro_name,
                    trigger: Some(trigger),
                    reason: "retained_macro_overlay".to_string(),
                });
                continue;
            }

            if !validate_trigger_for_mode(&trigger, MatchMode::Word).valid {
                skipped_entries.push(SkippedMigrationEntry {
                    name: macro_name,
                    trigger: Some(trigger),
                    reason: "invalid_macro_snippet_trigger".to_string(),
                });
                continue;
            }

            let Some(body) = macro_obj.content else {
                skipped_entries.push(SkippedMigrationEntry {
                    name: macro_name,
                    trigger: Some(trigger),
                    reason: "missing_macro_content".to_string(),
                });
                continue;
            };

            if candidates.contains_key(&trigger) {
                skipped_entries.push(SkippedMigrationEntry {
                    name: macro_name,
                    trigger: Some(trigger),
                    reason: "shadowed_by_ace_snippet".to_string(),
                });
                continue;
            }

            let spec = if let Some(desc) = macro_obj.description {
                SnippetSpec::Detailed(SnippetDetails {
                    body,
                    match_mode: MatchMode::Word,
                    capitalize: None,
                    description: Some(desc),
                    direct_tab: None,
                })
            } else {
                SnippetSpec::Short(body)
            };

            candidates.insert(
                trigger.clone(),
                CandidateEntry {
                    trigger,
                    spec,
                    source: MigrationSourceKind::ZeroInputMacro,
                    macro_name: Some(macro_name),
                },
            );
        }
    }

    if options.add_em_dash && !candidates.contains_key("--") {
        candidates.insert(
            "--".to_string(),
            CandidateEntry {
                trigger: "--".to_string(),
                spec: SnippetSpec::Detailed(SnippetDetails {
                    body: "—".to_string(),
                    match_mode: MatchMode::Suffix,
                    capitalize: Some(false),
                    description: Some("Em dash".to_string()),
                    direct_tab: None,
                }),
                source: MigrationSourceKind::BuiltInEmDash,
                macro_name: None,
            },
        );
    }

    // Compose the full candidate pool once to inherit transitive `required_vars` and call edges.
    let defs: Vec<SnippetDefinition> = candidates
        .values()
        .map(|cand| SnippetDefinition {
            trigger: cand.trigger.clone(),
            template: cand.spec.body().to_string(),
            scope: SnippetScope::Global,
            match_mode: cand.spec.match_mode(),
            capitalize: cand.spec.capitalize(),
        })
        .collect();
    let composed = compose_catalog(defs, true);

    let mut is_sase = BTreeMap::<String, bool>::new();
    let mut reasons = BTreeMap::<String, String>::new();

    for (trigger, cand) in &candidates {
        if options.sase_overrides.contains(trigger) {
            is_sase.insert(trigger.clone(), true);
            reasons.insert(trigger.clone(), "explicit_sase_override".to_string());
        } else if options.global_overrides.contains(trigger) {
            is_sase.insert(trigger.clone(), false);
            reasons.insert(trigger.clone(), "explicit_global_override".to_string());
        } else if composed
            .required_vars
            .get(trigger)
            .is_some_and(|vars| !vars.is_empty())
        {
            is_sase.insert(trigger.clone(), true);
            reasons.insert(trigger.clone(), "requires_template_variables".to_string());
        } else if contains_jinja_syntax(cand.spec.body()) {
            is_sase.insert(trigger.clone(), true);
            reasons.insert(trigger.clone(), "jinja_template_syntax".to_string());
        } else if contains_sase_directive_or_macro_outside_backticks(cand.spec.body()) {
            is_sase.insert(trigger.clone(), true);
            reasons.insert(trigger.clone(), "sase_directive_or_macro".to_string());
        } else {
            let reason = match cand.source {
                MigrationSourceKind::BuiltInEmDash => "built_in_em_dash",
                MigrationSourceKind::ZeroInputMacro => "zero_input_prose_macro",
                MigrationSourceKind::AceSnippet => "portable_snippet",
            };
            is_sase.insert(trigger.clone(), false);
            reasons.insert(trigger.clone(), reason.to_string());
        }
    }

    // Propagate `scopes.sase` upward to callers (unless explicitly overridden to `--global`)
    // so downward-only scope invariants hold after migration.
    loop {
        let mut changed = false;
        let triggers: Vec<String> = candidates.keys().cloned().collect();
        for trigger in triggers {
            if is_sase[&trigger] || options.global_overrides.contains(&trigger) {
                continue;
            }
            let calls_sase = composed
                .outbound
                .get(&trigger)
                .into_iter()
                .flatten()
                .any(|target| is_sase.get(target).copied().unwrap_or(false));
            if calls_sase {
                is_sase.insert(trigger.clone(), true);
                reasons.insert(trigger, "calls_sase_scoped_snippet".to_string());
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut global_map = BTreeMap::new();
    let mut sase_map = BTreeMap::new();
    let mut global_entries = Vec::new();
    let mut scoped_entries = Vec::new();

    for (trigger, cand) in candidates {
        let body = cand.spec.body();
        let multiline = body.contains('\n') || body.contains('\r');
        let reason = reasons.remove(&trigger).unwrap_or_default();
        if is_sase.get(&trigger).copied().unwrap_or(false) {
            sase_map.insert(trigger.clone(), cand.spec);
            scoped_entries.push(MigratedEntry {
                trigger,
                scope: SnippetScope::Named("sase".to_string()),
                source: cand.source,
                macro_name: cand.macro_name,
                reason,
                multiline,
            });
        } else {
            global_map.insert(trigger.clone(), cand.spec);
            global_entries.push(MigratedEntry {
                trigger,
                scope: SnippetScope::Global,
                source: cand.source,
                macro_name: cand.macro_name,
                reason,
                multiline,
            });
        }
    }

    let mut scopes = BTreeMap::new();
    if !sase_map.is_empty() {
        scopes.insert("sase".to_string(), sase_map);
    }

    let config = ConfigFile {
        version: CONFIG_SCHEMA_VERSION,
        settings: Settings {
            capitalize_aliases: true,
            chezmoi: options.chezmoi,
            capture: CaptureSettings {
                tab_mode: CaptureTabMode::All,
                allowlist: BTreeSet::new(),
            },
        },
        snippets: global_map,
        scopes,
    };

    let yaml_text = render_config_yaml(&config);
    // Verify the generated YAML parses cleanly with YAML 1.2 strict booleans.
    let reparsed = ConfigFile::from_yaml_str(&yaml_text)?;
    let diagnostics = validate_all_scopes(&reparsed, None);

    Ok(MigrationReport {
        config: reparsed,
        yaml_text,
        global_entries,
        scoped_entries,
        skipped_entries,
        diagnostics,
    })
}

fn has_nonempty_inputs(value: Option<&serde_json::Value>) -> bool {
    match value {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Array(items)) => !items.is_empty(),
        Some(serde_json::Value::Object(map)) => !map.is_empty(),
        Some(_) => true,
    }
}

fn contains_jinja_syntax(template: &str) -> bool {
    template.contains("{{") || template.contains("{%")
}

/// Detect SASE `%directive` or standalone `#macro` tokens outside inline/fenced backticks.
///
/// Snippet composition calls (`#[...]`), template variables (`#{...}`), Markdown headings
/// (`# Heading`), and numeric references (`#123`) are NOT flagged as SASE directives/macros.
pub fn contains_sase_directive_or_macro_outside_backticks(template: &str) -> bool {
    let bytes = template.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - run_start;
            if let Some(close_rel) = find_closing_backticks(&template[i..], tick_len) {
                i += close_rel + tick_len;
                continue;
            }
            continue;
        }

        if bytes[i] == b'%' && has_token_left_boundary(template, i) {
            if let Some(&next) = bytes.get(i + 1) {
                if next.is_ascii_alphabetic() || next == b'$' {
                    return true;
                }
            }
        }

        if bytes[i] == b'#' && has_token_left_boundary(template, i) {
            if let Some(&next) = bytes.get(i + 1) {
                if !matches!(next, b'[' | b'{' | b'#')
                    && (next.is_ascii_alphabetic() || next == b'_')
                {
                    return true;
                }
            }
        }

        i += template[i..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(1);
    }
    false
}

fn find_closing_backticks(rest: &str, tick_len: usize) -> Option<usize> {
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if i - start == tick_len {
                return Some(start);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn has_token_left_boundary(template: &str, index: usize) -> bool {
    if index == 0 {
        return true;
    }
    template[..index].chars().next_back().is_some_and(|ch| {
        ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '"' | '\'' | ',' | ';')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_synthetic_sase_config_honoring_input_and_inputs_and_structural_scopes() {
        let sase_yml = r#"
model: default
ace:
  snippets:
    fe: "for example"
    dir: "the `%$1` directive"
    tx: "the `#$1` macro"
    cb: |-
      ```$1
      $2
      ```
    bd: "the #{project}-$1 item"
    review_epic: "review #[bd:42] first"
    n: "%i:"
    q: "%q:"
    work: "finish $1 #plan %m:@xlarge"
    loop_tpl: |-
      {% for item in items -%}
      - {{ item }}
      {% endfor %}
    local_override_demo: "plain prose"
macros:
  prose_macro:
    snippet: true
    description: "Zero-input prose macro"
    content: "Lead with clarity."
  named_macro:
    snippet: "custom_alias"
    content: "Use #plan here."
  empty_inputs_macro:
    snippet: true
    inputs: []
    content: "Empty inputs list still promotes."
  singular_input_macro:
    snippet: true
    input:
      arg_a: word
    content: "Hello {{ arg_a }}"
  plural_inputs_macro:
    snippet: true
    inputs:
      - name: arg_b
        type: line
    content: "Hi {{ arg_b }}"
  shadowed_macro:
    snippet: "fe"
    content: "Macro version of fe"
"#;

        let report = migrate_sase_yaml(
            sase_yml,
            &MigrateOptions {
                sase_overrides: BTreeSet::from(["local_override_demo".to_string()]),
                global_overrides: BTreeSet::new(),
                add_em_dash: true,
                include_zero_input_macros: true,
                chezmoi: false,
            },
        )
        .unwrap();

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);

        // Global portable entries + cb + em-dash + zero-input macros without SASE syntax
        assert!(report.config.snippets.contains_key("--"));
        assert_eq!(report.config.snippets["--"].match_mode(), MatchMode::Suffix);
        assert!(report.config.snippets.contains_key("fe"));
        assert_eq!(report.config.snippets["fe"].body(), "for example");
        assert!(report.config.snippets.contains_key("dir"));
        assert!(report.config.snippets.contains_key("tx"));
        assert!(report.config.snippets.contains_key("cb"));
        assert!(report.config.snippets.contains_key("prose_macro"));
        assert!(report.config.snippets.contains_key("empty_inputs_macro"));

        // SASE-scoped entries (direct/transitive vars, directives, macros, Jinja, override)
        let sase = &report.config.scopes["sase"];
        assert!(sase.contains_key("bd"));
        assert!(sase.contains_key("review_epic"));
        assert!(sase.contains_key("n"));
        assert!(sase.contains_key("q"));
        assert!(sase.contains_key("work"));
        assert!(sase.contains_key("loop_tpl"));
        assert!(sase.contains_key("custom_alias"));
        assert!(sase.contains_key("local_override_demo"));

        // Skipped parameterized & shadowed macros
        let skipped: BTreeMap<_, _> = report
            .skipped_entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.reason.as_str()))
            .collect();
        assert_eq!(
            skipped["singular_input_macro"],
            "parameterized_macro_overlay"
        );
        assert_eq!(
            skipped["plural_inputs_macro"],
            "parameterized_macro_overlay"
        );
        assert_eq!(skipped["shadowed_macro"], "shadowed_by_ace_snippet");

        // Verify generated YAML preserves schema header, keep-sorted markers, and YAML 1.2 keys
        assert!(report
            .yaml_text
            .starts_with("# yaml-language-server: $schema="));
        assert!(report.yaml_text.contains("  # keep-sorted start"));
        assert!(report.yaml_text.contains("    \"n\": \"%i:\""));
        assert!(report.yaml_text.contains("tab_mode: all"));
    }

    #[test]
    fn macro_promotion_can_be_disabled() {
        let sase_yml = r#"
macros:
  prose_macro:
    snippet: true
    content: "Lead with clarity."
"#;
        let report = migrate_sase_yaml(
            sase_yml,
            &MigrateOptions {
                include_zero_input_macros: false,
                ..MigrateOptions::default()
            },
        )
        .unwrap();
        assert!(report.config.snippets.is_empty());
        assert_eq!(report.skipped_entries.len(), 1);
        assert_eq!(report.skipped_entries[0].reason, "retained_macro_overlay");
    }

    #[test]
    fn propagates_sase_scope_upward_to_callers_of_sase_triggers() {
        let sase_yml = r#"
ace:
  snippets:
    leaf_sase: "%w"
    wrapper: "prefix #[leaf_sase]"
"#;
        let report = migrate_sase_yaml(sase_yml, &MigrateOptions::default()).unwrap();
        assert!(!report.config.snippets.contains_key("wrapper"));
        assert!(report.config.scopes["sase"].contains_key("wrapper"));
        assert!(report.diagnostics.is_empty());
    }
}
