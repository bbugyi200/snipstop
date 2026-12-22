//! Exporters for Bob Mac Capture JSON (`schema_version: 1`), VS Code `.code-snippets`, and Markdown.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::catalog::{MatchMode, SnippetScope};
use crate::config::{CaptureTabMode, HostProfile, LoadedCatalog};
use crate::session::{plan_rich_snippet_expansion, OffsetEncoding, PlannedStop, RichExpansionPlan};
use crate::variables::substitute_snippet_variables;

/// Schema version of the Capture / wire JSON export format.
pub const EXPORT_SCHEMA_VERSION: u32 = 1;

/// Version of the authoring replies this build gives (`add`, `edit --body`, and `escape`).
///
/// Consumers read it from the export they already run to learn whether they can save.
pub const EXPORT_AUTHORING_VERSION: u32 = 1;

/// Encoded tabstop arrays and exit offset named according to `OffsetEncoding`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EncodedStops {
    Utf16 {
        stops_utf16: Vec<PlannedStop>,
        exit_utf16: usize,
    },
    Utf8 {
        stops_utf8: Vec<PlannedStop>,
        exit_utf8: usize,
    },
    Scalar {
        stops_scalar: Vec<PlannedStop>,
        exit_scalar: usize,
    },
}

impl EncodedStops {
    /// Construct encoded stop fields from a `RichExpansionPlan`.
    pub fn from_plan(plan: &RichExpansionPlan) -> Self {
        match plan.encoding {
            OffsetEncoding::Utf16 => Self::Utf16 {
                stops_utf16: plan.stops.clone(),
                exit_utf16: plan.exit,
            },
            OffsetEncoding::Utf8 => Self::Utf8 {
                stops_utf8: plan.stops.clone(),
                exit_utf8: plan.exit,
            },
            OffsetEncoding::Scalar => Self::Scalar {
                stops_scalar: plan.stops.clone(),
                exit_scalar: plan.exit,
            },
        }
    }

    /// Return the planned stops slice regardless of encoding.
    pub fn stops(&self) -> &[PlannedStop] {
        match self {
            Self::Utf16 { stops_utf16, .. } => stops_utf16,
            Self::Utf8 { stops_utf8, .. } => stops_utf8,
            Self::Scalar { stops_scalar, .. } => stops_scalar,
        }
    }

    /// Return the exit offset regardless of encoding.
    pub fn exit(&self) -> usize {
        match self {
            Self::Utf16 { exit_utf16, .. } => *exit_utf16,
            Self::Utf8 { exit_utf8, .. } => *exit_utf8,
            Self::Scalar { exit_scalar, .. } => *exit_scalar,
        }
    }
}

/// One trigger spelling in the versioned JSON export document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonExportEntry {
    pub trigger: String,
    pub canonical: String,
    #[serde(rename = "match")]
    pub match_mode: MatchMode,
    pub text: String,
    #[serde(flatten)]
    pub stops: EncodedStops,
    pub direct_tab: bool,
    pub description: Option<String>,
}

/// Versioned (`schema_version: 1`) JSON export document for Bob Mac Capture and consumers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonExportDocument {
    pub schema_version: u32,
    /// [`EXPORT_AUTHORING_VERSION`], or `0` in documents from before it existed.
    #[serde(default)]
    pub authoring: u32,
    pub profile: String,
    pub revision: String,
    pub tab_mode: CaptureTabMode,
    pub entries: Vec<JsonExportEntry>,
}

/// Build the structured `schema_version: 1` JSON export document from a loaded catalog.
pub fn export_json(
    loaded: &LoadedCatalog,
    encoding: OffsetEncoding,
    variables: &BTreeMap<String, String>,
) -> JsonExportDocument {
    let profile = match loaded.profile {
        Some(HostProfile::Capture) => "capture".to_string(),
        None => loaded.scope.clone().unwrap_or_else(|| "global".to_string()),
    };

    let mut entries = Vec::with_capacity(loaded.composed.templates.len());
    for (spelling, composed_template) in &loaded.composed.templates {
        let canonical = loaded
            .composed
            .alias_provenance
            .get(spelling)
            .map(String::as_str)
            .unwrap_or(spelling.as_str());
        let meta = loaded.metadata.get(canonical);
        let match_mode = meta.map(|m| m.match_mode).unwrap_or(MatchMode::Word);
        let description = meta.and_then(|m| m.description.clone());
        let substituted = substitute_snippet_variables(composed_template, variables);
        let plan = plan_rich_snippet_expansion(&substituted, "", false, encoding);
        let direct_tab = loaded.direct_tab_for_spelling(spelling, canonical);

        entries.push(JsonExportEntry {
            trigger: spelling.clone(),
            canonical: canonical.to_string(),
            match_mode,
            text: plan.text.clone(),
            stops: EncodedStops::from_plan(&plan),
            direct_tab,
            description,
        });
    }
    entries.sort_by(|a, b| a.trigger.cmp(&b.trigger));

    JsonExportDocument {
        schema_version: EXPORT_SCHEMA_VERSION,
        authoring: EXPORT_AUTHORING_VERSION,
        profile,
        revision: format!("sha256:{}", loaded.revision_digest),
        tab_mode: loaded.config.settings.capture.tab_mode,
        entries,
    }
}

/// Serialize `export_json` as deterministic pretty JSON with a trailing newline.
pub fn export_json_pretty(
    loaded: &LoadedCatalog,
    encoding: OffsetEncoding,
    variables: &BTreeMap<String, String>,
) -> Result<String, serde_json::Error> {
    let doc = export_json(loaded, encoding, variables);
    let mut out = serde_json::to_string_pretty(&doc)?;
    out.push('\n');
    Ok(out)
}

/// A single entry inside a VS Code `.code-snippets` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VsCodeSnippet {
    pub prefix: Vec<String>,
    pub body: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// Filters and metadata applied when building a VS Code `.code-snippets` map.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VsCodeExportOptions {
    pub scope: Option<String>,
    pub exclude: BTreeSet<String>,
    pub include_suffix: bool,
}

/// Build the VS Code / LuaSnip `.code-snippets` map for a resolved catalog.
pub fn export_vscode_map(
    loaded: &LoadedCatalog,
    variables: &BTreeMap<String, String>,
) -> BTreeMap<String, VsCodeSnippet> {
    export_vscode_map_with_options(loaded, variables, &VsCodeExportOptions::default())
}

/// Build the VS Code / LuaSnip `.code-snippets` map with scope, exclusion, and suffix filters.
pub fn export_vscode_map_with_options(
    loaded: &LoadedCatalog,
    variables: &BTreeMap<String, String>,
    options: &VsCodeExportOptions,
) -> BTreeMap<String, VsCodeSnippet> {
    let mut aliases_by_canonical = BTreeMap::<String, Vec<String>>::new();
    for (alias, canonical) in &loaded.composed.alias_provenance {
        aliases_by_canonical
            .entry(canonical.clone())
            .or_default()
            .push(alias.clone());
    }
    for aliases in aliases_by_canonical.values_mut() {
        aliases.sort();
    }

    let scope = normalize_vscode_scope(options.scope.as_deref());
    let mut snippets = BTreeMap::new();
    for (canonical, def) in &loaded.composed.definitions {
        if def.match_mode == MatchMode::Suffix && !options.include_suffix {
            continue;
        }
        if options.exclude.contains(canonical) {
            continue;
        }
        let Some(composed_template) = loaded.composed.templates.get(canonical) else {
            continue;
        };
        let substituted = substitute_snippet_variables(composed_template, variables);
        let vscode_body = to_vscode_snippet_body(&substituted);
        let body_lines: Vec<String> = vscode_body.split('\n').map(str::to_string).collect();

        let mut prefixes = vec![canonical.clone()];
        if let Some(aliases) = aliases_by_canonical.get(canonical) {
            prefixes.extend(aliases.iter().cloned());
        }
        prefixes.retain(|prefix| !options.exclude.contains(prefix));
        if prefixes.is_empty() {
            continue;
        }

        let description = loaded
            .metadata
            .get(canonical)
            .and_then(|meta| meta.description.clone());
        snippets.insert(
            canonical.clone(),
            VsCodeSnippet {
                prefix: prefixes,
                body: body_lines,
                description,
                scope: scope.clone(),
            },
        );
    }
    snippets
}

/// Serialize `export_vscode_map` as pretty JSON with a trailing newline.
pub fn export_vscode(
    loaded: &LoadedCatalog,
    variables: &BTreeMap<String, String>,
) -> Result<String, serde_json::Error> {
    export_vscode_with_options(loaded, variables, &VsCodeExportOptions::default())
}

/// Serialize `export_vscode_map_with_options` as pretty JSON with a trailing newline.
///
/// An empty filtered catalog serializes as deterministic `{}\n` so LuaSnip reloads
/// clear deleted triggers.
pub fn export_vscode_with_options(
    loaded: &LoadedCatalog,
    variables: &BTreeMap<String, String>,
    options: &VsCodeExportOptions,
) -> Result<String, serde_json::Error> {
    let map = export_vscode_map_with_options(loaded, variables, options);
    if map.is_empty() {
        return Ok("{}\n".to_string());
    }
    let mut out = serde_json::to_string_pretty(&map)?;
    out.push('\n');
    Ok(out)
}

fn normalize_vscode_scope(scope: Option<&str>) -> Option<String> {
    let raw = scope?;
    let tokens: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(","))
    }
}

/// Convert a snipstop template into VS Code snippet body syntax, escaping literal `$` tokens.
///
/// Repeated placeholder indices are single-visit: the first `$N` / `${N:default}` stays a
/// VS Code tabstop, and later copies become escaped literal text.
pub fn to_vscode_snippet_body(template: &str) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut cursor = 0usize;
    let mut seen_stops = BTreeSet::new();
    let mut pending_bare_stop: Option<usize> = None;

    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            let start = cursor;
            while cursor < bytes.len() && bytes[cursor] == b'\\' {
                cursor += 1;
            }
            let slash_count = cursor - start;
            if cursor < bytes.len() && bytes[cursor] == b'$' {
                let pairs = slash_count / 2;
                if pairs > 0 {
                    flush_pending_bare_stop(&mut pending_bare_stop, "\\\\", &mut out);
                    out.extend(std::iter::repeat_n("\\\\", pairs));
                }
                if slash_count % 2 == 1 {
                    push_vscode_fragment(&mut pending_bare_stop, "\\$", &mut out);
                    cursor += 1;
                    continue;
                }
                // Even backslash count leaves an active `$` token below.
            } else {
                push_vscode_fragment(&mut pending_bare_stop, &template[start..cursor], &mut out);
                continue;
            }
        }

        if cursor < bytes.len() && bytes[cursor] == b'$' {
            if let Some((end, index, default)) = parse_vscode_placeholder(template, cursor) {
                if seen_stops.insert(index) {
                    match default {
                        Some(text) => {
                            let escaped = escape_vscode_snippet_text(&text);
                            let token = format!("${{{index}:{escaped}}}");
                            push_vscode_fragment(&mut pending_bare_stop, &token, &mut out);
                        }
                        None => {
                            // Defer bare `$N` until the next nonempty fragment so leading digits
                            // from flattened repeats cannot merge into the tabstop number.
                            flush_pending_bare_stop(&mut pending_bare_stop, "$", &mut out);
                            pending_bare_stop = Some(index);
                        }
                    }
                } else if let Some(text) = default {
                    let escaped = escape_vscode_snippet_text(&text);
                    push_vscode_fragment(&mut pending_bare_stop, &escaped, &mut out);
                }
                cursor = end;
                continue;
            }
            push_vscode_fragment(&mut pending_bare_stop, "\\$", &mut out);
            cursor += 1;
            continue;
        }

        let ch = template[cursor..]
            .chars()
            .next()
            .expect("valid UTF-8 boundary");
        let ch_len = ch.len_utf8();
        push_vscode_fragment(
            &mut pending_bare_stop,
            &template[cursor..cursor + ch_len],
            &mut out,
        );
        cursor += ch_len;
    }

    if let Some(index) = pending_bare_stop.take() {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("${index}"));
    }

    out
}

fn flush_pending_bare_stop(
    pending_bare_stop: &mut Option<usize>,
    next_fragment: &str,
    out: &mut String,
) {
    if next_fragment.is_empty() {
        return;
    }
    if let Some(index) = pending_bare_stop.take() {
        if next_fragment.as_bytes()[0].is_ascii_digit() {
            let _ = std::fmt::Write::write_fmt(out, format_args!("${{{index}}}"));
        } else {
            let _ = std::fmt::Write::write_fmt(out, format_args!("${index}"));
        }
    }
}

fn push_vscode_fragment(pending_bare_stop: &mut Option<usize>, fragment: &str, out: &mut String) {
    if fragment.is_empty() {
        return;
    }
    flush_pending_bare_stop(pending_bare_stop, fragment, out);
    out.push_str(fragment);
}

fn escape_vscode_snippet_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('$', "\\$")
        .replace('}', "\\}")
}

fn parse_vscode_placeholder(text: &str, start: usize) -> Option<(usize, usize, Option<String>)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'$') {
        return None;
    }
    let mut cursor = start + 1;
    if bytes.get(cursor) == Some(&b'{') {
        cursor += 1;
        let digits_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if digits_start == cursor || bytes.get(cursor) != Some(&b':') {
            return None;
        }
        let index = text[digits_start..cursor].parse().ok()?;
        cursor += 1;
        let mut default = String::new();
        while cursor < bytes.len() {
            if bytes[cursor] == b'}' {
                return Some((cursor + 1, index, Some(default)));
            }
            if bytes[cursor] == b'\\' && cursor + 1 < bytes.len() {
                let next = bytes[cursor + 1];
                if matches!(next, b'\\' | b'}' | b'$') {
                    default.push(next as char);
                    cursor += 2;
                    continue;
                }
                default.push('\\');
                cursor += 1;
                continue;
            }
            let ch = text[cursor..].chars().next()?;
            default.push(ch);
            cursor += ch.len_utf8();
        }
        None
    } else {
        let digits_start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if digits_start == cursor {
            return None;
        }
        Some((cursor, text[digits_start..cursor].parse().ok()?, None))
    }
}

/// Render a clean Markdown table documenting the resolved catalog.
pub fn export_markdown(loaded: &LoadedCatalog, variables: &BTreeMap<String, String>) -> String {
    let mut aliases_by_canonical = BTreeMap::<String, Vec<String>>::new();
    for (alias, canonical) in &loaded.composed.alias_provenance {
        aliases_by_canonical
            .entry(canonical.clone())
            .or_default()
            .push(alias.clone());
    }
    for aliases in aliases_by_canonical.values_mut() {
        aliases.sort();
    }

    let mut lines = vec![
        "| Trigger | Aliases | Scope | Match | Expansion | Description |".to_string(),
        "| --- | --- | --- | --- | --- | --- |".to_string(),
    ];

    for (canonical, def) in &loaded.composed.definitions {
        let aliases = aliases_by_canonical
            .get(canonical)
            .map(|list| {
                list.iter()
                    .map(|a| format!("`{}`", escape_markdown_code(a)))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "—".to_string());
        let scope = match &def.scope {
            SnippetScope::Global => "global".to_string(),
            SnippetScope::Named(name) => escape_markdown_cell(name),
        };
        let match_mode = match def.match_mode {
            MatchMode::Word => "word",
            MatchMode::Suffix => "suffix",
        };
        let composed = loaded
            .composed
            .templates
            .get(canonical)
            .map(String::as_str)
            .unwrap_or(&def.template);
        let substituted = substitute_snippet_variables(composed, variables);
        let expansion = escape_markdown_multiline_cell(&substituted);
        let description = loaded
            .metadata
            .get(canonical)
            .and_then(|m| m.description.as_deref())
            .map(escape_markdown_cell)
            .unwrap_or_else(|| "—".to_string());

        lines.push(format!(
            "| `{}` | {} | {} | {} | {} | {} |",
            escape_markdown_code(canonical),
            aliases,
            scope,
            match_mode,
            expansion,
            description
        ));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn escape_markdown_cell(value: &str) -> String {
    value
        .replace('|', "\\|")
        .replace('\r', "")
        .replace('\n', "<br>")
}

fn escape_markdown_code(value: &str) -> String {
    value.replace('|', "\\|").replace('`', "\\`")
}

fn escape_markdown_multiline_cell(value: &str) -> String {
    let cleaned = value.replace('\r', "");
    if cleaned.contains('\n') {
        cleaned
            .split('\n')
            .map(|line| format!("`{}`", escape_markdown_code(line)))
            .collect::<Vec<_>>()
            .join("<br>")
    } else {
        format!("`{}`", escape_markdown_code(&cleaned))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigFile;

    #[test]
    fn json_export_matches_schema_v1_and_utf16_bounds() {
        let yaml = r#"
version: 1
settings:
  capture:
    tab_mode: all
snippets:
  "--":
    body: "—"
    match: suffix
    capitalize: false
    description: "Em dash"
  emoji: "🧭 ${1:go} → $2."
  tab_hint: 'the "${1:main}" tab'
  h: "single"
  cb: |-
    ```$1
    $2
    ```
"#;
        let config = ConfigFile::from_yaml_str(yaml).unwrap();
        let loaded =
            LoadedCatalog::from_config(config, None, None, Some(HostProfile::Capture)).unwrap();
        let doc = export_json(&loaded, OffsetEncoding::Utf16, &BTreeMap::new());

        assert_eq!(doc.schema_version, 1);
        assert_eq!(doc.profile, "capture");
        assert!(doc.revision.starts_with("sha256:"));
        assert_eq!(doc.tab_mode, CaptureTabMode::All);

        // 4 included canonical entries (cb omitted): "--" (1 spelling) + emoji, tab_hint, h (2 spellings each) = 7 entries
        assert_eq!(doc.entries.len(), 7);
        for entry in &doc.entries {
            let utf16_len = entry.text.encode_utf16().count();
            assert!(entry.stops.exit() <= utf16_len);
            for stop in entry.stops.stops() {
                assert!(stop.location + stop.length <= utf16_len);
            }
        }

        let em = doc.entries.iter().find(|e| e.trigger == "--").unwrap();
        assert_eq!(em.match_mode, MatchMode::Suffix);
        assert!(em.direct_tab);
        assert_eq!(em.description.as_deref(), Some("Em dash"));

        let emoji = doc.entries.iter().find(|e| e.trigger == "emoji").unwrap();
        assert_eq!(emoji.text, "🧭 go → .");
        assert_eq!(emoji.stops.stops()[0].location, 3);
        assert_eq!(emoji.stops.stops()[0].length, 2);
        assert_eq!(emoji.stops.exit(), 9);

        let single_h = doc.entries.iter().find(|e| e.trigger == "h").unwrap();
        assert!(!single_h.direct_tab);

        let raw_json =
            export_json_pretty(&loaded, OffsetEncoding::Utf16, &BTreeMap::new()).unwrap();
        assert!(raw_json.contains("\"stops_utf16\""));
        assert!(raw_json.contains("\"exit_utf16\""));
        assert!(raw_json.contains("\"description\": null"));
    }

    #[test]
    fn json_export_supports_utf8_and_scalar_field_names() {
        let config = ConfigFile::from_yaml_str("version: 1\nsnippets:\n  e: \"🧭 $1\"\n").unwrap();
        let loaded = LoadedCatalog::from_config(config, None, None, None).unwrap();

        let utf8 = export_json_pretty(&loaded, OffsetEncoding::Utf8, &BTreeMap::new()).unwrap();
        assert!(utf8.contains("\"stops_utf8\""));
        assert!(utf8.contains("\"exit_utf8\""));

        let scalar = export_json_pretty(&loaded, OffsetEncoding::Scalar, &BTreeMap::new()).unwrap();
        assert!(scalar.contains("\"stops_scalar\""));
        assert!(scalar.contains("\"exit_scalar\""));
    }

    fn load_export_catalog(yaml: &str) -> LoadedCatalog {
        let config = ConfigFile::from_yaml_str(yaml).unwrap();
        LoadedCatalog::from_config(config, None, None, None).unwrap()
    }

    fn assert_single_visit_stops(plan: &RichExpansionPlan) {
        let mut seen = BTreeSet::new();
        for stop in &plan.stops {
            assert!(
                seen.insert(stop.index),
                "planner recorded linked stop {}",
                stop.index
            );
        }
    }

    #[test]
    fn vscode_export_escapes_literal_dollars_and_preserves_placeholders() {
        let yaml = r#"
version: 1
snippets:
  cost: "Price is \\$5 for ${1:item\\}name} in $HOME$0"
  cb: |-
    ```$1
    $2
    ```
"#;
        let loaded = load_export_catalog(yaml);
        let map = export_vscode_map(&loaded, &BTreeMap::new());

        assert_eq!(map["cost"].prefix, vec!["cost", "Cost"]);
        assert_eq!(
            map["cost"].body,
            vec!["Price is \\$5 for ${1:item\\}name} in \\$HOME$0"]
        );
        assert_eq!(map["cb"].body, vec!["```$1", "$2", "```"]);
        assert_eq!(map["cost"].scope, None);
    }

    #[test]
    fn vscode_scope_is_trimmed_and_omitted_when_blank() {
        let loaded = load_export_catalog(
            r#"
version: 1
snippets:
  greet: "hello $1"
"#,
        );
        let vars = BTreeMap::new();

        let omitted = export_vscode_map_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                scope: Some("  , , ".into()),
                ..VsCodeExportOptions::default()
            },
        );
        assert_eq!(omitted["greet"].scope, None);
        let json_omitted = export_vscode_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                scope: None,
                ..VsCodeExportOptions::default()
            },
        )
        .unwrap();
        assert!(!json_omitted.contains("\"scope\""));

        let trimmed = export_vscode_map_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                scope: Some(" markdown, ,codecompanion, yaml ".into()),
                ..VsCodeExportOptions::default()
            },
        );
        assert_eq!(
            trimmed["greet"].scope.as_deref(),
            Some("markdown,codecompanion,yaml")
        );
        let json_scoped = export_vscode_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                scope: Some("markdown,yaml".into()),
                ..VsCodeExportOptions::default()
            },
        )
        .unwrap();
        assert!(json_scoped.contains("\"scope\": \"markdown,yaml\""));
    }

    #[test]
    fn vscode_export_omits_suffix_matches_unless_opted_in() {
        let loaded = load_export_catalog(
            r#"
version: 1
snippets:
  "--":
    body: "—"
    match: suffix
    capitalize: false
  greet: "hello $1"
"#,
        );
        let vars = BTreeMap::new();
        let default_map = export_vscode_map(&loaded, &vars);
        assert!(default_map.contains_key("greet"));
        assert!(!default_map.contains_key("--"));

        let included = export_vscode_map_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                include_suffix: true,
                ..VsCodeExportOptions::default()
            },
        );
        assert!(included.contains_key("--"));
        assert_eq!(included["--"].body, vec!["—"]);
    }

    #[test]
    fn vscode_export_exclude_drops_canonical_aliases_and_empty_catalog() {
        let loaded = load_export_catalog(
            r#"
version: 1
snippets:
  greet: "hello $1"
  demo: "demo $1"
"#,
        );
        let vars = BTreeMap::new();

        let drop_canonical = export_vscode_map_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                exclude: BTreeSet::from(["greet".into()]),
                ..VsCodeExportOptions::default()
            },
        );
        assert!(!drop_canonical.contains_key("greet"));
        assert!(drop_canonical.contains_key("demo"));

        let drop_alias = export_vscode_map_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                exclude: BTreeSet::from(["Greet".into()]),
                ..VsCodeExportOptions::default()
            },
        );
        assert_eq!(drop_alias["greet"].prefix, vec!["greet"]);

        let empty = export_vscode_with_options(
            &loaded,
            &vars,
            &VsCodeExportOptions {
                exclude: BTreeSet::from(["greet".into(), "demo".into()]),
                ..VsCodeExportOptions::default()
            },
        )
        .unwrap();
        assert_eq!(empty, "{}\n");
    }

    #[test]
    fn vscode_body_normalizes_repeated_placeholders_to_single_visit() {
        let cases = [
            ("$1 / $1", "$1 / "),
            ("${1:first} / ${1:second} / $1", "${1:first} / second / "),
            ("$1 and ${1:$5\\}}", "$1 and \\$5\\}"),
            ("a$0b$0c", "a$0bc"),
            ("a${0:end}b${0:tail}", "a${0:end}btail"),
        ];
        for (template, expected_body) in cases {
            assert_eq!(
                to_vscode_snippet_body(template),
                expected_body,
                "vscode body for {template:?}"
            );
            let plan = plan_rich_snippet_expansion(template, "", false, OffsetEncoding::Scalar);
            assert_single_visit_stops(&plan);
        }

        let repeated_default = plan_rich_snippet_expansion(
            "${1:first} / ${1:second} / $1",
            "",
            false,
            OffsetEncoding::Scalar,
        );
        assert_eq!(repeated_default.text, "first / second / ");
        assert_eq!(repeated_default.stops[0].index, 1);
        assert_eq!(repeated_default.stops[0].location, 0);
        assert_eq!(repeated_default.stops[0].length, 5);

        let escaped_repeat =
            plan_rich_snippet_expansion("$1 and ${1:$5\\}}", "", false, OffsetEncoding::Scalar);
        assert_eq!(escaped_repeat.text, " and $5}");

        let exit_repeat = plan_rich_snippet_expansion("a$0b$0c", "", false, OffsetEncoding::Scalar);
        assert_eq!(exit_repeat.text, "abc");
        assert_eq!(exit_repeat.stops[0].index, 0);
        assert_eq!(exit_repeat.stops[0].location, 1);

        let exit_defaults =
            plan_rich_snippet_expansion("a${0:end}b${0:tail}", "", false, OffsetEncoding::Scalar);
        assert_eq!(exit_defaults.text, "aendbtail");
    }

    #[test]
    fn vscode_body_separates_bare_tabstops_from_adjacent_digits() {
        let cases = [
            ("$1${1:2} $2!", "${1}2 $2!", "2 !"),
            ("$1$1${1:2026}", "${1}2026", "2026"),
            ("$0${0:5}", "${0}5", "5"),
            ("$1${1:}5", "${1}5", "5"),
            ("$1$1${1:}5", "${1}5", "5"),
            ("$1${1:}", "$1", ""),
            ("$1$1", "$1", ""),
            ("$1$2${1:9}", "$1${2}9", "9"),
            ("${2:a}$1${2:9}", "${2:a}${1}9", "a9"),
            ("$2x$1${2:9}", "$2x${1}9", "x9"),
            ("$12${12:3}", "${12}3", "3"),
            ("$10$10${10:99}", "${10}99", "99"),
            ("$10${10:a}", "$10a", "a"),
            ("${1:}5", "${1:}5", "5"),
            ("$1${1:}$1${1:4}", "${1}4", "4"),
            ("$12", "$12", ""),
            ("$1$12", "$1$12", ""),
            ("$1${1:a}", "$1a", "a"),
            ("$1\\$5", "$1\\$5", "$5"),
            ("$1\\\\${1:5}", "$1\\\\5", "\\5"),
            ("$1${2:5}", "$1${2:5}", "5"),
        ];

        for (template, expected_body, expected_text) in cases {
            assert_eq!(
                to_vscode_snippet_body(template),
                expected_body,
                "vscode body for {template:?}"
            );
            let plan = plan_rich_snippet_expansion(template, "", false, OffsetEncoding::Scalar);
            assert_single_visit_stops(&plan);
            assert_eq!(plan.text, expected_text, "planned text for {template:?}");
        }

        let two_stops =
            plan_rich_snippet_expansion("$1${1:2} $2!", "", false, OffsetEncoding::Scalar);
        assert_eq!(
            two_stops.stops,
            vec![
                PlannedStop {
                    index: 1,
                    location: 0,
                    length: 0,
                },
                PlannedStop {
                    index: 2,
                    location: 2,
                    length: 0,
                },
                PlannedStop {
                    index: 0,
                    location: 3,
                    length: 0,
                },
            ]
        );

        let exit_zero = plan_rich_snippet_expansion("$0${0:5}", "", false, OffsetEncoding::Scalar);
        assert_eq!(exit_zero.exit, 0);
        assert_eq!(
            exit_zero.stops,
            vec![PlannedStop {
                index: 0,
                location: 0,
                length: 0,
            }]
        );
    }

    #[test]
    fn markdown_export_escapes_pipes_and_renders_clean_table() {
        let yaml = r#"
version: 1
snippets:
  fe:
    body: "a | b"
    description: "pipe | test"
  cb: |-
    line1
    line2
"#;
        let config = ConfigFile::from_yaml_str(yaml).unwrap();
        let loaded = LoadedCatalog::from_config(config, None, None, None).unwrap();
        let md = export_markdown(&loaded, &BTreeMap::new());
        assert!(md.contains("| Trigger | Aliases | Scope | Match | Expansion | Description |"));
        assert!(md.contains("`a \\| b`"));
        assert!(md.contains("pipe \\| test"));
        assert!(md.contains("`line1`<br>`line2`"));
    }
}
