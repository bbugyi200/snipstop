//! YAML 1.2 configuration loading, XDG path resolution, host profiles, and chezmoi redirection.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::catalog::{
    compose_catalog, ComposedCatalog, MatchMode, SnippetDefinition, SnippetDiagnostic, SnippetScope,
};

/// Current configuration file schema version.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Environment variable overriding the default XDG snippet config path.
pub const CONFIG_ENV_VAR: &str = "SNIPSTOP_CONFIG";

/// Opt-in project overlay filename, loaded only when `project_dir` is explicitly given.
pub const PROJECT_OVERLAY_FILENAME: &str = ".snipstop.yml";

/// Canonical JSON Schema URL embedded in generated configuration headers.
pub const CONFIG_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/bbugyi200/snipstop/main/schemas/snippets.schema.json";

/// How the active configuration path was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigPathSource {
    Explicit,
    EnvVar,
    XdgConfigHome,
    DefaultHome,
}

/// Resolved configuration path and its precedence source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConfigPath {
    pub path: PathBuf,
    pub source: ConfigPathSource,
}

/// Built-in consumer profile filtering rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostProfile {
    Capture,
}

/// Default direct-`Tab` activation mode for Bob Mac Capture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTabMode {
    /// Enable prose-guarded direct `Tab` for eligible multi-char and suffix triggers.
    #[default]
    All,
    /// Enable direct `Tab` only for `match: suffix` triggers and entries in `allowlist`.
    Allowlist,
    /// Disable direct `Tab` expansion in Capture (finder card only).
    Off,
}

/// Bob Mac Capture export and direct-`Tab` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureSettings {
    /// Direct-`Tab` expansion mode (`all`, `allowlist`, or `off`).
    #[serde(default)]
    pub tab_mode: CaptureTabMode,
    /// Triggers explicitly allowlisted for direct `Tab` expansion in Capture.
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allowlist: BTreeSet<String>,
}

/// Global configuration settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Generate initial-capital runtime aliases (for example `Fe` from `fe`).
    #[serde(default = "default_true")]
    pub capitalize_aliases: bool,
    /// Redirect writes under `$HOME` to a plain chezmoi source file and apply it.
    #[serde(default)]
    pub chezmoi: bool,
    /// Bob Mac Capture export and direct-`Tab` policy.
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub capture: CaptureSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            capitalize_aliases: true,
            chezmoi: false,
            capture: CaptureSettings::default(),
        }
    }
}

/// Detailed snippet object form allowing match mode, capitalization, and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SnippetDetails {
    /// Snippet template body (`$1`, `${1:default}`, `#[call]`, `#{var}`).
    pub body: String,
    /// Trigger matching rule (`word` or `suffix`).
    #[serde(default, rename = "match")]
    pub match_mode: MatchMode,
    /// Optional per-entry override for runtime initial-capital alias generation.
    #[serde(default)]
    pub capitalize: Option<bool>,
    /// Human-readable description shown in pickers and exports.
    #[serde(default)]
    pub description: Option<String>,
    /// Optional per-entry override for direct `Tab` expansion in Capture.
    #[serde(default)]
    pub direct_tab: Option<bool>,
}

/// A snippet entry in YAML, supporting both shorthand string and detailed object syntax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SnippetSpec {
    /// Compact string template shorthand (`fe: "for example"`).
    Short(String),
    /// Full object form with matching and metadata options.
    Detailed(SnippetDetails),
}

impl SnippetSpec {
    /// Return the snippet template body.
    pub fn body(&self) -> &str {
        match self {
            Self::Short(body) => body,
            Self::Detailed(details) => &details.body,
        }
    }

    /// Return the trigger matching policy.
    pub fn match_mode(&self) -> MatchMode {
        match self {
            Self::Short(_) => MatchMode::Word,
            Self::Detailed(details) => details.match_mode,
        }
    }

    /// Return the optional per-entry capitalization override.
    pub fn capitalize(&self) -> Option<bool> {
        match self {
            Self::Short(_) => None,
            Self::Detailed(details) => details.capitalize,
        }
    }

    /// Return the optional human-readable description.
    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Short(_) => None,
            Self::Detailed(details) => details.description.as_deref(),
        }
    }

    /// Return the optional Capture direct-`Tab` override.
    pub fn direct_tab(&self) -> Option<bool> {
        match self {
            Self::Short(_) => None,
            Self::Detailed(details) => details.direct_tab,
        }
    }

    /// Whether this specification has no metadata beyond `body` and can render as shorthand.
    pub fn is_shorthand_equivalent(&self) -> bool {
        match self {
            Self::Short(_) => true,
            Self::Detailed(details) => {
                details.match_mode == MatchMode::Word
                    && details.capitalize.is_none()
                    && details.description.is_none()
                    && details.direct_tab.is_none()
            }
        }
    }

    /// Return a new spec preserving metadata while replacing the template body.
    pub fn with_body(&self, body: String) -> Self {
        match self {
            Self::Short(_) => Self::Short(body),
            Self::Detailed(details) => {
                let mut updated = details.clone();
                updated.body = body;
                Self::Detailed(updated)
            }
        }
    }
}

/// Root YAML 1.2 configuration document (`snippets.yml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigFile {
    /// Configuration schema version (must be `1`).
    #[serde(default = "default_config_version")]
    pub version: u32,
    /// Global behavior, Capture profile, and chezmoi settings.
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub settings: Settings,
    /// Global snippets shared across hosts unless filtered by a host profile.
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub snippets: BTreeMap<String, SnippetSpec>,
    /// Named scope overlays (`scopes.sase`, `scopes.capture`, ...).
    #[serde(default, deserialize_with = "deserialize_scope_map")]
    pub scopes: BTreeMap<String, BTreeMap<String, SnippetSpec>>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            version: CONFIG_SCHEMA_VERSION,
            settings: Settings::default(),
            snippets: BTreeMap::new(),
            scopes: BTreeMap::new(),
        }
    }
}

impl ConfigFile {
    /// Parse a configuration document strictly as YAML 1.2.
    pub fn from_yaml_str(text: &str) -> Result<Self, ConfigError> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let options = serde_saphyr::options! {
            strict_booleans: true,
        };
        let parsed: Option<ConfigFile> =
            serde_saphyr::from_str_with_options(text, options).map_err(ConfigError::YamlParse)?;
        let config = parsed.unwrap_or_default();
        if config.version != CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::UnsupportedVersion {
                found: config.version,
                expected: CONFIG_SCHEMA_VERSION,
            });
        }
        Ok(config)
    }

    /// Return the map of snippets in a given scope.
    pub fn section(&self, scope: &SnippetScope) -> Option<&BTreeMap<String, SnippetSpec>> {
        match scope {
            SnippetScope::Global => Some(&self.snippets),
            SnippetScope::Named(name) => self.scopes.get(name),
        }
    }
}

/// Errors produced when locating, parsing, validating, or redirecting configuration files.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not determine HOME directory for config path resolution")]
    HomeDirUnavailable,
    #[error("failed to read config file {path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid YAML 1.2 configuration: {0}")]
    YamlParse(#[from] serde_saphyr::Error),
    #[error("unsupported config version {found} (expected {expected})")]
    UnsupportedVersion { found: u32, expected: u32 },
    #[error("cannot combine --scope {scope:?} with --profile capture")]
    IncompatibleScopeAndProfile { scope: String },
    #[error("chezmoi target {target} is backed by template {template_path}; refusing automated edit of .tmpl files")]
    ChezmoiTemplateUnsupported {
        target: PathBuf,
        template_path: PathBuf,
    },
    #[error("failed to run `chezmoi apply` for {target}: {detail}")]
    ChezmoiApplyFailed { target: PathBuf, detail: String },
    #[error("chezmoi is not installed, so {target} cannot be updated; nothing was written")]
    ChezmoiMissing { target: PathBuf },
    #[error(
        "{target} was edited by hand, so it no longer matches {source_path}; nothing was written. \
         Copy the edit into {source_path} or undo it, then try again"
    )]
    ChezmoiTargetEdited {
        target: PathBuf,
        source_path: PathBuf,
    },
    #[error("failed to serialize JSON schema: {0}")]
    SchemaSerialize(#[from] serde_json::Error),
}

/// Generate the canonical JSON Schema for `ConfigFile`.
pub fn config_json_schema() -> schemars::Schema {
    schemars::schema_for!(ConfigFile)
}

/// Serialize the canonical JSON Schema for `ConfigFile` with deterministic formatting.
pub fn config_json_schema_string() -> Result<String, ConfigError> {
    let schema = config_json_schema();
    let mut json = serde_json::to_string_pretty(&schema)?;
    json.push('\n');
    Ok(json)
}

/// Resolve the active configuration path using process environment variables.
///
/// Order: explicit `--config` -> `$SNIPSTOP_CONFIG` -> `${XDG_CONFIG_HOME:-~/.config}/snipstop/snippets.yml`.
pub fn resolve_config_path(explicit: Option<&Path>) -> Result<ResolvedConfigPath, ConfigError> {
    let env_config = std::env::var_os(CONFIG_ENV_VAR);
    let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME");
    let home = env_home_dir();
    resolve_config_path_with_env(
        explicit,
        env_config.as_deref(),
        xdg_config_home.as_deref(),
        home.as_deref(),
    )
}

/// Resolve the configuration path from explicitly supplied environment values.
pub fn resolve_config_path_with_env(
    explicit: Option<&Path>,
    env_config: Option<&std::ffi::OsStr>,
    xdg_config_home: Option<&std::ffi::OsStr>,
    home_dir: Option<&Path>,
) -> Result<ResolvedConfigPath, ConfigError> {
    if let Some(path) = explicit {
        return Ok(ResolvedConfigPath {
            path: expand_tilde(path, home_dir)?,
            source: ConfigPathSource::Explicit,
        });
    }
    if let Some(raw) = env_config.filter(|value| !value.is_empty()) {
        return Ok(ResolvedConfigPath {
            path: expand_tilde(Path::new(raw), home_dir)?,
            source: ConfigPathSource::EnvVar,
        });
    }
    if let Some(xdg) = xdg_config_home.filter(|value| !value.is_empty()) {
        let base = expand_tilde(Path::new(xdg), home_dir)?;
        return Ok(ResolvedConfigPath {
            path: base.join("snipstop").join("snippets.yml"),
            source: ConfigPathSource::XdgConfigHome,
        });
    }
    let home = home_dir.ok_or(ConfigError::HomeDirUnavailable)?;
    Ok(ResolvedConfigPath {
        path: home.join(".config").join("snipstop").join("snippets.yml"),
        source: ConfigPathSource::DefaultHome,
    })
}

/// Resolved destination for mutating a configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTarget {
    pub read_path: PathBuf,
    pub write_path: PathBuf,
    pub apply_target: Option<PathBuf>,
    pub via_chezmoi: bool,
}

/// Resolve where edits to `read_path` should be written, honoring `settings.chezmoi`.
pub fn resolve_write_target(
    read_path: &Path,
    use_chezmoi: bool,
) -> Result<WriteTarget, ConfigError> {
    if !use_chezmoi {
        return Ok(WriteTarget {
            read_path: read_path.to_path_buf(),
            write_path: read_path.to_path_buf(),
            apply_target: None,
            via_chezmoi: false,
        });
    }
    let home = env_home_dir().ok_or(ConfigError::HomeDirUnavailable)?;
    let source_root = home
        .join(".local")
        .join("share")
        .join("chezmoi")
        .join("home");
    resolve_write_target_with_roots(read_path, true, &home, &source_root)
}

/// Resolve chezmoi write redirection using explicit home and chezmoi source roots.
pub fn resolve_write_target_with_roots(
    read_path: &Path,
    use_chezmoi: bool,
    home_root: &Path,
    chezmoi_source_root: &Path,
) -> Result<WriteTarget, ConfigError> {
    let direct = WriteTarget {
        read_path: read_path.to_path_buf(),
        write_path: read_path.to_path_buf(),
        apply_target: None,
        via_chezmoi: false,
    };
    if !use_chezmoi {
        return Ok(direct);
    }

    let read_expanded = expand_tilde(read_path, Some(home_root))?;
    let read_resolved = normalize_with_existing_ancestor(&read_expanded);
    let home_resolved = normalize_with_existing_ancestor(home_root);
    let source_resolved = normalize_with_existing_ancestor(chezmoi_source_root);

    let Ok(relative) = read_resolved.strip_prefix(&home_resolved) else {
        return Ok(direct);
    };
    if read_resolved.starts_with(&source_resolved) {
        return Ok(direct);
    }

    let mut source_path = chezmoi_source_root.to_path_buf();
    for component in relative.components() {
        if let Component::Normal(part) = component {
            let text = part.to_string_lossy();
            if let Some(stripped) = text.strip_prefix('.') {
                source_path.push(format!("dot_{stripped}"));
            } else {
                source_path.push(part);
            }
        }
    }

    let mut tmpl_os = OsString::from(source_path.as_os_str());
    tmpl_os.push(".tmpl");
    let tmpl_path = PathBuf::from(tmpl_os);
    if tmpl_path.exists() {
        return Err(ConfigError::ChezmoiTemplateUnsupported {
            target: read_path.to_path_buf(),
            template_path: tmpl_path,
        });
    }
    if source_path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(".tmpl"))
    {
        return Err(ConfigError::ChezmoiTemplateUnsupported {
            target: read_path.to_path_buf(),
            template_path: source_path,
        });
    }
    if !source_path.is_file() {
        return Ok(direct);
    }

    Ok(WriteTarget {
        read_path: read_path.to_path_buf(),
        write_path: source_path,
        apply_target: Some(read_expanded),
        via_chezmoi: true,
    })
}

/// Apply one chezmoi-managed target file after updating its source file.
pub fn run_chezmoi_apply(target: &Path) -> Result<(), ConfigError> {
    run_chezmoi_apply_with_bin(Path::new("chezmoi"), target)
}

/// Apply one chezmoi-managed target file using an explicit `chezmoi` executable path.
pub fn run_chezmoi_apply_with_bin(bin: &Path, target: &Path) -> Result<(), ConfigError> {
    let output = Command::new(bin)
        .arg("apply")
        .arg(target)
        .output()
        .map_err(|err| ConfigError::ChezmoiApplyFailed {
            target: target.to_path_buf(),
            detail: err.to_string(),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exited with status {}", output.status)
        } else {
            stderr
        };
        return Err(ConfigError::ChezmoiApplyFailed {
            target: target.to_path_buf(),
            detail,
        });
    }
    Ok(())
}

/// Provenance layer of an active snippet entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerOrigin {
    Global,
    Scope(String),
    ProjectGlobal,
    ProjectScope(String),
}

/// Metadata retained alongside composed catalog definitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryMetadata {
    pub trigger: String,
    pub scope: SnippetScope,
    pub origin: LayerOrigin,
    pub match_mode: MatchMode,
    pub capitalize: Option<bool>,
    pub description: Option<String>,
    pub direct_tab: Option<bool>,
    pub source_path: Option<PathBuf>,
}

/// Reason a global or capture-scoped entry was excluded from `HostProfile::Capture`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileOmissionReason {
    Multiline,
    RequiredVars,
    InvalidTrigger,
    ScopeViolation,
    Cycle,
}

impl ProfileOmissionReason {
    /// The reason as JSON spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Multiline => "multiline",
            Self::RequiredVars => "required_vars",
            Self::InvalidTrigger => "invalid_trigger",
            Self::ScopeViolation => "scope_violation",
            Self::Cycle => "cycle",
        }
    }
}

/// One entry excluded by a host profile filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedProfileEntry {
    pub trigger: String,
    pub scope: SnippetScope,
    pub reason: ProfileOmissionReason,
    pub detail: String,
}

/// Structured summary of host-profile filtering (`--profile capture`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFilterReport {
    pub profile: String,
    pub total_candidates: usize,
    pub included_count: usize,
    pub omitted: Vec<OmittedProfileEntry>,
}

/// Options controlling catalog loading and resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadOptions {
    pub config_path: Option<PathBuf>,
    pub project_dir: Option<PathBuf>,
    pub scope: Option<String>,
    pub profile: Option<HostProfile>,
}

/// Loaded configuration layers, composed catalog, and optional profile filter report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedCatalog {
    pub config: ConfigFile,
    pub project_overlay: Option<ConfigFile>,
    pub config_path: Option<PathBuf>,
    pub project_overlay_path: Option<PathBuf>,
    pub revision_digest: String,
    pub scope: Option<String>,
    pub profile: Option<HostProfile>,
    pub composed: ComposedCatalog,
    pub metadata: BTreeMap<String, EntryMetadata>,
    pub profile_report: Option<ProfileFilterReport>,
    pub all_diagnostics: Vec<SnippetDiagnostic>,
}

impl LoadedCatalog {
    /// Load and resolve a catalog from disk using `options`.
    ///
    /// Note: `.snipstop.yml` is loaded ONLY when `options.project_dir` is `Some(...)`
    /// and `options.profile` is not `Some(HostProfile::Capture)`.
    pub fn load(options: &LoadOptions) -> Result<Self, ConfigError> {
        let resolved = resolve_config_path(options.config_path.as_deref())?;
        let (config, primary_bytes) = if resolved.path.exists() {
            let bytes = fs::read(&resolved.path).map_err(|source| ConfigError::ReadFile {
                path: resolved.path.clone(),
                source,
            })?;
            let text = String::from_utf8(bytes.clone()).map_err(|err| ConfigError::ReadFile {
                path: resolved.path.clone(),
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            })?;
            (ConfigFile::from_yaml_str(&text)?, bytes)
        } else {
            (ConfigFile::default(), Vec::new())
        };

        let mut project_overlay = None;
        let mut project_overlay_path = None;
        let mut overlay_bytes = Vec::new();
        if options.profile != Some(HostProfile::Capture) {
            if let Some(project_dir) = options.project_dir.as_deref() {
                let candidate = project_dir.join(PROJECT_OVERLAY_FILENAME);
                if candidate.is_file() {
                    let bytes = fs::read(&candidate).map_err(|source| ConfigError::ReadFile {
                        path: candidate.clone(),
                        source,
                    })?;
                    let text =
                        String::from_utf8(bytes.clone()).map_err(|err| ConfigError::ReadFile {
                            path: candidate.clone(),
                            source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
                        })?;
                    project_overlay = Some(ConfigFile::from_yaml_str(&text)?);
                    project_overlay_path = Some(candidate);
                    overlay_bytes = bytes;
                }
            }
        }

        let revision_digest = compute_revision_digest(&primary_bytes, &overlay_bytes);
        Self::from_parsed(
            config,
            project_overlay,
            Some(resolved.path),
            project_overlay_path,
            revision_digest,
            options.scope.as_deref(),
            options.profile,
        )
    }

    /// Resolve an in-memory `ConfigFile` (and optional project overlay) without disk IO.
    pub fn from_config(
        config: ConfigFile,
        project_overlay: Option<ConfigFile>,
        scope: Option<&str>,
        profile: Option<HostProfile>,
    ) -> Result<Self, ConfigError> {
        let primary_bytes = serde_json::to_vec(&config)?;
        let overlay_bytes = match project_overlay.as_ref() {
            Some(overlay) => serde_json::to_vec(overlay)?,
            None => Vec::new(),
        };
        let revision_digest = compute_revision_digest(&primary_bytes, &overlay_bytes);
        Self::from_parsed(
            config,
            project_overlay,
            None,
            None,
            revision_digest,
            scope,
            profile,
        )
    }

    fn from_parsed(
        config: ConfigFile,
        project_overlay: Option<ConfigFile>,
        config_path: Option<PathBuf>,
        project_overlay_path: Option<PathBuf>,
        revision_digest: String,
        scope: Option<&str>,
        profile: Option<HostProfile>,
    ) -> Result<Self, ConfigError> {
        if profile == Some(HostProfile::Capture) {
            if let Some(requested_scope) = scope.filter(|s| *s != "capture") {
                return Err(ConfigError::IncompatibleScopeAndProfile {
                    scope: requested_scope.to_string(),
                });
            }
        }

        let active_scope = match profile {
            Some(HostProfile::Capture) => Some("capture"),
            None => scope,
        };
        let active_overlay = if profile == Some(HostProfile::Capture) {
            None
        } else {
            project_overlay.as_ref()
        };

        let (definitions, metadata) = collect_active_entries(
            &config,
            active_overlay,
            config_path.as_deref(),
            project_overlay_path.as_deref(),
            active_scope,
        );
        let composed = compose_catalog(definitions, config.settings.capitalize_aliases);
        let all_diagnostics = validate_all_scopes(&config, active_overlay);

        if profile == Some(HostProfile::Capture) {
            let (filtered, filtered_meta, report) =
                apply_capture_profile(&composed, &metadata, config.settings.capitalize_aliases);
            return Ok(Self {
                config,
                project_overlay,
                config_path,
                project_overlay_path,
                revision_digest,
                scope: active_scope.map(str::to_string),
                profile,
                composed: filtered,
                metadata: filtered_meta,
                profile_report: Some(report),
                all_diagnostics,
            });
        }

        Ok(Self {
            config,
            project_overlay,
            config_path,
            project_overlay_path,
            revision_digest,
            scope: active_scope.map(str::to_string),
            profile,
            composed,
            metadata,
            profile_report: None,
            all_diagnostics,
        })
    }

    /// Compute whether `direct_tab` should be enabled for `spelling` (canonical or alias).
    pub fn direct_tab_for_spelling(&self, spelling: &str, canonical: &str) -> bool {
        let Some(meta) = self.metadata.get(canonical) else {
            return false;
        };
        direct_tab_enabled(
            spelling,
            canonical,
            meta.match_mode,
            meta.direct_tab,
            &self.config.settings.capture,
        )
    }
}

/// Evaluate whether direct `Tab` expansion is enabled for a Capture spelling.
pub fn direct_tab_enabled(
    spelling: &str,
    canonical: &str,
    match_mode: MatchMode,
    entry_override: Option<bool>,
    capture: &CaptureSettings,
) -> bool {
    let allowlisted = capture.allowlist.contains(spelling) || capture.allowlist.contains(canonical);
    match capture.tab_mode {
        CaptureTabMode::Off => false,
        CaptureTabMode::Allowlist => {
            if entry_override == Some(false) {
                false
            } else {
                match_mode == MatchMode::Suffix || entry_override == Some(true) || allowlisted
            }
        }
        CaptureTabMode::All => {
            if let Some(explicit) = entry_override {
                explicit
            } else if match_mode == MatchMode::Suffix || allowlisted {
                true
            } else {
                canonical.chars().count() > 1
            }
        }
    }
}

/// Validate the full configuration (Global plus every declared scope).
pub fn validate_all_scopes(
    config: &ConfigFile,
    project_overlay: Option<&ConfigFile>,
) -> Vec<SnippetDiagnostic> {
    let mut diagnostics = Vec::new();

    // 1. Validate Global entries together with non-shadowed scope entries so any
    //    `Global -> Named(scope)` edge is reported as `scope_violation` rather than `missing_target`.
    let mut global_and_foreign = Vec::new();
    let mut global_triggers = BTreeSet::new();
    for (trigger, spec) in &config.snippets {
        global_triggers.insert(trigger.clone());
        global_and_foreign.push(to_definition(trigger, spec, SnippetScope::Global));
    }
    if let Some(overlay) = project_overlay {
        for (trigger, spec) in &overlay.snippets {
            global_triggers.insert(trigger.clone());
            global_and_foreign.push(to_definition(trigger, spec, SnippetScope::Global));
        }
    }
    let mut scope_names: BTreeSet<&str> = config.scopes.keys().map(String::as_str).collect();
    if let Some(overlay) = project_overlay {
        scope_names.extend(overlay.scopes.keys().map(String::as_str));
    }
    for scope_name in &scope_names {
        if let Some(entries) = config.scopes.get(*scope_name) {
            for (trigger, spec) in entries {
                if !global_triggers.contains(trigger) {
                    global_and_foreign.push(to_definition(
                        trigger,
                        spec,
                        SnippetScope::Named((*scope_name).to_string()),
                    ));
                }
            }
        }
        if let Some(entries) = project_overlay.and_then(|ov| ov.scopes.get(*scope_name)) {
            for (trigger, spec) in entries {
                if !global_triggers.contains(trigger) {
                    global_and_foreign.push(to_definition(
                        trigger,
                        spec,
                        SnippetScope::Named((*scope_name).to_string()),
                    ));
                }
            }
        }
    }
    let global_composed = compose_catalog(global_and_foreign, config.settings.capitalize_aliases);
    for diag in global_composed.diagnostics {
        let is_global_trigger = global_triggers.contains(&diag.trigger);
        if is_global_trigger {
            diagnostics.push(diag);
        }
    }

    // 2. Validate each named scope individually (`Global` overlaid by `scopes.<name>`).
    for scope_name in scope_names {
        let (defs, _) =
            collect_active_entries(config, project_overlay, None, None, Some(scope_name));
        let composed = compose_catalog(defs, config.settings.capitalize_aliases);
        for diag in composed.diagnostics {
            diagnostics.push(diag);
        }
    }

    diagnostics.sort_by(|a, b| {
        (
            a.trigger.as_str(),
            a.code.as_str(),
            a.target.as_deref().unwrap_or(""),
            a.message.as_str(),
        )
            .cmp(&(
                b.trigger.as_str(),
                b.code.as_str(),
                b.target.as_deref().unwrap_or(""),
                b.message.as_str(),
            ))
    });
    diagnostics.dedup();
    diagnostics
}

pub(crate) fn collect_active_entries(
    config: &ConfigFile,
    project_overlay: Option<&ConfigFile>,
    config_path: Option<&Path>,
    project_overlay_path: Option<&Path>,
    scope: Option<&str>,
) -> (Vec<SnippetDefinition>, BTreeMap<String, EntryMetadata>) {
    let mut defs = BTreeMap::<String, SnippetDefinition>::new();
    let mut meta = BTreeMap::<String, EntryMetadata>::new();

    for (trigger, spec) in &config.snippets {
        defs.insert(
            trigger.clone(),
            to_definition(trigger, spec, SnippetScope::Global),
        );
        meta.insert(
            trigger.clone(),
            to_metadata(
                trigger,
                spec,
                SnippetScope::Global,
                LayerOrigin::Global,
                config_path,
            ),
        );
    }

    if let Some(overlay) = project_overlay {
        for (trigger, spec) in &overlay.snippets {
            defs.insert(
                trigger.clone(),
                to_definition(trigger, spec, SnippetScope::Global),
            );
            meta.insert(
                trigger.clone(),
                to_metadata(
                    trigger,
                    spec,
                    SnippetScope::Global,
                    LayerOrigin::ProjectGlobal,
                    project_overlay_path,
                ),
            );
        }
    }

    if let Some(scope_name) = scope {
        let sn_scope = SnippetScope::Named(scope_name.to_string());
        if let Some(entries) = config.scopes.get(scope_name) {
            for (trigger, spec) in entries {
                defs.insert(
                    trigger.clone(),
                    to_definition(trigger, spec, sn_scope.clone()),
                );
                meta.insert(
                    trigger.clone(),
                    to_metadata(
                        trigger,
                        spec,
                        sn_scope.clone(),
                        LayerOrigin::Scope(scope_name.to_string()),
                        config_path,
                    ),
                );
            }
        }
        if let Some(entries) = project_overlay.and_then(|ov| ov.scopes.get(scope_name)) {
            for (trigger, spec) in entries {
                defs.insert(
                    trigger.clone(),
                    to_definition(trigger, spec, sn_scope.clone()),
                );
                meta.insert(
                    trigger.clone(),
                    to_metadata(
                        trigger,
                        spec,
                        sn_scope.clone(),
                        LayerOrigin::ProjectScope(scope_name.to_string()),
                        project_overlay_path,
                    ),
                );
            }
        }
    }

    (defs.into_values().collect(), meta)
}

pub(crate) fn apply_capture_profile(
    composed: &ComposedCatalog,
    metadata: &BTreeMap<String, EntryMetadata>,
    capitalize_aliases: bool,
) -> (
    ComposedCatalog,
    BTreeMap<String, EntryMetadata>,
    ProfileFilterReport,
) {
    let mut omitted = Vec::new();
    let mut included_defs = Vec::new();
    let mut included_meta = BTreeMap::new();

    for (trigger, def) in &composed.definitions {
        let invalid = composed
            .triggers
            .get(trigger)
            .is_some_and(|validation| !validation.valid);
        let scope_violation = composed
            .diagnostics
            .iter()
            .any(|diag| diag.trigger == *trigger && diag.code == "scope_violation");
        let cycle = composed.diagnostics.iter().any(|diag| {
            diag.trigger == *trigger
                && matches!(diag.code.as_str(), "direct_cycle" | "indirect_cycle")
        });
        let vars = composed.required_vars.get(trigger);
        let has_vars = vars.is_some_and(|set| !set.is_empty());
        let multiline = composed
            .templates
            .get(trigger)
            .is_some_and(|template| template.contains('\n') || template.contains('\r'));

        let omission = if invalid {
            Some((
                ProfileOmissionReason::InvalidTrigger,
                format!("trigger {trigger:?} fails validation"),
            ))
        } else if scope_violation {
            Some((
                ProfileOmissionReason::ScopeViolation,
                format!("trigger {trigger:?} violates downward-only scope rules"),
            ))
        } else if cycle {
            Some((
                ProfileOmissionReason::Cycle,
                format!("trigger {trigger:?} has a cyclic snippet call"),
            ))
        } else if has_vars {
            let names = vars
                .map(|set| set.iter().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            Some((
                ProfileOmissionReason::RequiredVars,
                format!("requires template variables: {names}"),
            ))
        } else if multiline {
            Some((
                ProfileOmissionReason::Multiline,
                "multiline template is excluded by capture profile (single_line: true)".to_string(),
            ))
        } else {
            None
        };

        if let Some((reason, detail)) = omission {
            omitted.push(OmittedProfileEntry {
                trigger: trigger.clone(),
                scope: def.scope.clone(),
                reason,
                detail,
            });
        } else {
            included_defs.push(def.clone());
            if let Some(entry_meta) = metadata.get(trigger) {
                included_meta.insert(trigger.clone(), entry_meta.clone());
            }
        }
    }

    let filtered_composed = compose_catalog(included_defs, capitalize_aliases);
    let report = ProfileFilterReport {
        profile: "capture".to_string(),
        total_candidates: composed.definitions.len(),
        included_count: filtered_composed.definitions.len(),
        omitted,
    };
    (filtered_composed, included_meta, report)
}

fn to_definition(trigger: &str, spec: &SnippetSpec, scope: SnippetScope) -> SnippetDefinition {
    SnippetDefinition {
        trigger: trigger.to_string(),
        template: spec.body().to_string(),
        scope,
        match_mode: spec.match_mode(),
        capitalize: spec.capitalize(),
    }
}

fn to_metadata(
    trigger: &str,
    spec: &SnippetSpec,
    scope: SnippetScope,
    origin: LayerOrigin,
    source_path: Option<&Path>,
) -> EntryMetadata {
    EntryMetadata {
        trigger: trigger.to_string(),
        scope,
        origin,
        match_mode: spec.match_mode(),
        capitalize: spec.capitalize(),
        description: spec.description().map(str::to_string),
        direct_tab: spec.direct_tab(),
        source_path: source_path.map(Path::to_path_buf),
    }
}

fn compute_revision_digest(primary: &[u8], overlay: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(primary);
    if !overlay.is_empty() {
        hasher.update(b"\n--overlay--\n");
        hasher.update(overlay);
    }
    hex::encode(hasher.finalize())
}

pub(crate) fn env_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
}

fn expand_tilde(path: &Path, home_dir: Option<&Path>) -> Result<PathBuf, ConfigError> {
    let Some(raw) = path.to_str() else {
        return Ok(path.to_path_buf());
    };
    if raw == "~" {
        let home = home_dir.ok_or(ConfigError::HomeDirUnavailable)?;
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = home_dir.ok_or(ConfigError::HomeDirUnavailable)?;
        return Ok(home.join(rest));
    }
    Ok(path.to_path_buf())
}

fn normalize_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut cursor = Some(path);
    let mut missing = Vec::new();
    while let Some(candidate) = cursor {
        if candidate.exists() {
            if let Ok(resolved) = fs::canonicalize(candidate) {
                let mut out = resolved;
                for part in missing.into_iter().rev() {
                    push_normalized_component(&mut out, part);
                }
                return out;
            }
        }
        if let Some(name) = candidate.file_name() {
            missing.push(name.to_os_string());
        }
        cursor = candidate.parent();
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn push_normalized_component(base: &mut PathBuf, part: OsString) {
    let text = part.to_string_lossy();
    if text == "." {
        return;
    }
    if text == ".." {
        base.pop();
        return;
    }
    base.push(part);
}

fn default_config_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

type ScopeMap = BTreeMap<String, BTreeMap<String, SnippetSpec>>;

fn deserialize_scope_map<'de, D>(deserializer: D) -> Result<ScopeMap, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<BTreeMap<String, Option<BTreeMap<String, SnippetSpec>>>> =
        Option::deserialize(deserializer)?;
    let Some(map) = raw else {
        return Ok(BTreeMap::new());
    };
    Ok(map
        .into_iter()
        .map(|(scope, entries)| (scope, entries.unwrap_or_default()))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn resolves_config_path_in_xdg_precedence_order() {
        let home = Path::new("/home/tester");
        let explicit = Path::new("/tmp/custom.yml");
        assert_eq!(
            resolve_config_path_with_env(
                Some(explicit),
                Some(OsStr::new("/tmp/env.yml")),
                Some(OsStr::new("/tmp/xdg")),
                Some(home),
            )
            .unwrap(),
            ResolvedConfigPath {
                path: explicit.to_path_buf(),
                source: ConfigPathSource::Explicit,
            }
        );

        assert_eq!(
            resolve_config_path_with_env(
                None,
                Some(OsStr::new("~/env_snippets.yml")),
                Some(OsStr::new("/tmp/xdg")),
                Some(home),
            )
            .unwrap(),
            ResolvedConfigPath {
                path: PathBuf::from("/home/tester/env_snippets.yml"),
                source: ConfigPathSource::EnvVar,
            }
        );

        assert_eq!(
            resolve_config_path_with_env(None, None, Some(OsStr::new("/tmp/xdg")), Some(home))
                .unwrap(),
            ResolvedConfigPath {
                path: PathBuf::from("/tmp/xdg/snipstop/snippets.yml"),
                source: ConfigPathSource::XdgConfigHome,
            }
        );

        assert_eq!(
            resolve_config_path_with_env(None, None, Some(OsStr::new("")), Some(home)).unwrap(),
            ResolvedConfigPath {
                path: PathBuf::from("/home/tester/.config/snipstop/snippets.yml"),
                source: ConfigPathSource::DefaultHome,
            }
        );
    }

    #[test]
    fn yaml12_keeps_boolean_like_keys_and_values_as_strings() {
        let yaml = r#"
version: 1
settings:
  capitalize_aliases: true
  chezmoi: false
  capture:
    tab_mode: all
snippets:
  n: "%i:"
  no: "number"
  on: "online"
  off: "offline"
  yes: "affirmative"
  y: "why"
  fe: on
  "--":
    body: "—"
    match: suffix
    capitalize: false
    description: "Em dash"
scopes:
  sase:
    no: "scoped no"
"#;
        let parsed = ConfigFile::from_yaml_str(yaml).unwrap();
        assert_eq!(parsed.snippets["n"].body(), "%i:");
        assert_eq!(parsed.snippets["no"].body(), "number");
        assert_eq!(parsed.snippets["on"].body(), "online");
        assert_eq!(parsed.snippets["off"].body(), "offline");
        assert_eq!(parsed.snippets["yes"].body(), "affirmative");
        assert_eq!(parsed.snippets["y"].body(), "why");
        assert_eq!(parsed.snippets["fe"].body(), "on");
        assert_eq!(parsed.snippets["--"].match_mode(), MatchMode::Suffix);
        assert_eq!(parsed.snippets["--"].capitalize(), Some(false));
        assert_eq!(parsed.scopes["sase"]["no"].body(), "scoped no");
    }

    #[test]
    fn empty_or_null_sections_parse_cleanly() {
        let yaml = "version: 1\nsettings:\nsnippets:\nscopes:\n  sase:\n";
        let parsed = ConfigFile::from_yaml_str(yaml).unwrap();
        assert!(parsed.snippets.is_empty());
        assert_eq!(parsed.scopes.len(), 1);
        assert!(parsed.scopes["sase"].is_empty());
        assert!(ConfigFile::from_yaml_str("").unwrap().snippets.is_empty());
    }

    #[test]
    fn capture_profile_filters_multiline_and_required_vars_and_marks_single_letters() {
        let yaml = r#"
version: 1
settings:
  capture:
    tab_mode: all
    allowlist: ["k"]
snippets:
  fe: "for example"
  h: "single letter"
  k: "allowlisted single letter"
  "--":
    body: "—"
    match: suffix
    capitalize: false
  cb: |-
    ```$1
    $2
    ```
  epic: "the #{project}-$1 epic bead"
  review_epic: "review #[epic]"
scopes:
  sase:
    w: "%w"
  capture:
    cap: "capture-only"
"#;
        let config = ConfigFile::from_yaml_str(yaml).unwrap();
        let loaded =
            LoadedCatalog::from_config(config, None, None, Some(HostProfile::Capture)).unwrap();

        assert!(loaded.composed.definitions.contains_key("fe"));
        assert!(loaded.composed.definitions.contains_key("h"));
        assert!(loaded.composed.definitions.contains_key("k"));
        assert!(loaded.composed.definitions.contains_key("--"));
        assert!(loaded.composed.definitions.contains_key("cap"));
        assert!(!loaded.composed.definitions.contains_key("cb"));
        assert!(!loaded.composed.definitions.contains_key("epic"));
        assert!(!loaded.composed.definitions.contains_key("review_epic"));
        assert!(!loaded.composed.definitions.contains_key("w"));

        assert!(loaded.direct_tab_for_spelling("fe", "fe"));
        assert!(loaded.direct_tab_for_spelling("Fe", "fe"));
        assert!(!loaded.direct_tab_for_spelling("h", "h"));
        assert!(!loaded.direct_tab_for_spelling("H", "h"));
        assert!(loaded.direct_tab_for_spelling("k", "k"));
        assert!(loaded.direct_tab_for_spelling("--", "--"));

        let report = loaded.profile_report.as_ref().unwrap();
        assert_eq!(report.omitted.len(), 3);
        let reasons: BTreeMap<_, _> = report
            .omitted
            .iter()
            .map(|entry| (entry.trigger.as_str(), &entry.reason))
            .collect();
        assert_eq!(reasons["cb"], &ProfileOmissionReason::Multiline);
        assert_eq!(reasons["epic"], &ProfileOmissionReason::RequiredVars);
        assert_eq!(reasons["review_epic"], &ProfileOmissionReason::RequiredVars);
    }

    #[test]
    fn capture_tab_mode_allowlist_and_off_are_honored() {
        let mut capture = CaptureSettings {
            tab_mode: CaptureTabMode::Allowlist,
            allowlist: BTreeSet::from(["fe".to_string()]),
        };
        assert!(direct_tab_enabled(
            "fe",
            "fe",
            MatchMode::Word,
            None,
            &capture
        ));
        assert!(!direct_tab_enabled(
            "gh",
            "gh",
            MatchMode::Word,
            None,
            &capture
        ));
        assert!(direct_tab_enabled(
            "--",
            "--",
            MatchMode::Suffix,
            None,
            &capture
        ));

        capture.tab_mode = CaptureTabMode::Off;
        assert!(!direct_tab_enabled(
            "fe",
            "fe",
            MatchMode::Word,
            Some(true),
            &capture
        ));
        assert!(!direct_tab_enabled(
            "--",
            "--",
            MatchMode::Suffix,
            None,
            &capture
        ));
    }

    #[test]
    fn project_overlay_loads_only_when_explicitly_passed() {
        let temp = TempDir::new().unwrap();
        let config_path = temp.path().join("snippets.yml");
        fs::write(
            &config_path,
            "version: 1\nsnippets:\n  fe: \"for example\"\n",
        )
        .unwrap();

        let project_dir = temp.path().join("repo");
        fs::create_dir_all(&project_dir).unwrap();
        fs::write(
            project_dir.join(PROJECT_OVERLAY_FILENAME),
            "version: 1\nsnippets:\n  fe: \"project override\"\n  local_only: \"yes\"\n",
        )
        .unwrap();

        let without_project = LoadedCatalog::load(&LoadOptions {
            config_path: Some(config_path.clone()),
            project_dir: None,
            scope: None,
            profile: None,
        })
        .unwrap();
        assert_eq!(without_project.composed.templates["fe"], "for example");
        assert!(!without_project
            .composed
            .definitions
            .contains_key("local_only"));

        let with_project = LoadedCatalog::load(&LoadOptions {
            config_path: Some(config_path),
            project_dir: Some(project_dir),
            scope: None,
            profile: None,
        })
        .unwrap();
        assert_eq!(with_project.composed.templates["fe"], "project override");
        assert_eq!(with_project.composed.templates["local_only"], "yes");
    }

    #[test]
    fn chezmoi_redirection_handles_plain_files_missing_files_and_refuses_tmpl() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let chezmoi_home = temp.path().join("chezmoi/home");
        let target = home.join(".config/snipstop/snippets.yml");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, "version: 1\n").unwrap();

        // Missing source file: writes directly to target
        let direct = resolve_write_target_with_roots(&target, true, &home, &chezmoi_home).unwrap();
        assert!(!direct.via_chezmoi);
        assert_eq!(direct.write_path, target);

        // Plain chezmoi source exists: redirects write_path
        let plain_source = chezmoi_home.join("dot_config/snipstop/snippets.yml");
        fs::create_dir_all(plain_source.parent().unwrap()).unwrap();
        fs::write(&plain_source, "version: 1\n").unwrap();
        let redirected =
            resolve_write_target_with_roots(&target, true, &home, &chezmoi_home).unwrap();
        assert!(redirected.via_chezmoi);
        assert_eq!(redirected.write_path, plain_source);
        assert_eq!(redirected.apply_target.as_deref(), Some(target.as_path()));

        // Template `.tmpl` alongside or replacing plain source: refused cleanly
        let tmpl_source = chezmoi_home.join("dot_config/snipstop/snippets.yml.tmpl");
        fs::write(&tmpl_source, "version: 1\n").unwrap();
        let err = resolve_write_target_with_roots(&target, true, &home, &chezmoi_home).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::ChezmoiTemplateUnsupported { .. }
        ));
    }
}
