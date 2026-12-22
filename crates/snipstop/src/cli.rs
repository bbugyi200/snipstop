//! Clap command surface for the snipstop CLI.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use snipstop_core::config::HostProfile;
use snipstop_core::session::OffsetEncoding;

pub fn parse_key_val(raw: &str) -> Result<(String, String), String> {
    let (key, value) = raw
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VAL, got {raw:?}"))?;
    if key.is_empty() {
        return Err("variable name is empty".to_string());
    }
    Ok((key.to_string(), value.to_string()))
}

#[derive(Parser, Debug)]
#[command(
    name = "snipstop",
    version,
    about = "Compose and expand text snippets from the terminal",
    after_help = "Exit codes:\n  0  success\n  1  check/validation/refused-delete failure, or a held publish\n  2  usage/not-found/IO/parse error\n  3  concurrent-write SHA-256 digest conflict",
    propagate_version = true
)]
pub struct Cli {
    /// Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG)
    #[arg(short = 'c', long = "config", global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Opt-in project overlay root containing .snipstop.yml
    #[arg(long = "project-dir", global = true, value_name = "ROOT")]
    pub project_dir: Option<PathBuf>,

    /// Disable ANSI color even on a TTY
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    /// Emit machine-readable JSON
    #[arg(long = "json", global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// List snippets, optionally filtered by query
    List(ListArgs),
    /// Show one snippet's raw, composed, and graph metadata
    Show(ShowArgs),
    /// Expand a trigger to stdout (no trailing newline)
    Expand(ExpandArgs),
    /// Expand inline #[trigger] / #[trigger(args)] calls
    Render(RenderArgs),
    /// Add or overwrite a snippet
    Add(AddArgs),
    /// Edit a snippet body in $VISUAL or $EDITOR, or replace it with --body
    Edit(EditArgs),
    /// Turn plain text into a template that expands to exactly that text
    Escape(EscapeArgs),
    /// Remove a snippet
    Rm(RmArgs),
    /// Rename a trigger or move it across scopes
    Mv(MvArgs),
    /// Commit the catalog file, and push it when nothing else would go along
    Publish(PublishArgs),
    /// Validate the catalog
    Check(CheckArgs),
    /// Print the snippet call graph
    Graph(GraphArgs),
    /// Export Capture JSON, VS Code snippets, or Markdown
    Export(ExportArgs),
    /// Migrate a legacy sase.yml catalog
    Migrate(MigrateArgs),
    /// Write a synthetic starter catalog
    Init(InitArgs),
    /// Diagnose config, schema, and host integration
    Doctor(DoctorArgs),
    /// Generate shell completions
    Completions(CompletionsArgs),
    /// Write the clap CLI-reference Markdown (Phase 5)
    #[command(hide = true)]
    GenerateCliReference,
}

#[derive(Args, Debug, Default)]
pub struct ListArgs {
    /// Substring matched against triggers (and aliases)
    pub query: Option<String>,
    /// Named scope overlay to include
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    /// Host profile filter
    #[arg(short = 'p', long = "profile")]
    pub profile: Option<ProfileArg>,
    /// Also match QUERY against snippet bodies
    #[arg(short = 'd', long = "search-body")]
    pub search_body: bool,
    /// Include generated initial-capital aliases
    #[arg(long)]
    pub aliases: bool,
}

#[derive(Args, Debug)]
pub struct ShowArgs {
    pub trigger: String,
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
}

#[derive(Args, Debug)]
pub struct ExpandArgs {
    pub trigger: String,
    /// Positional arguments applied to $1, $2, …
    pub args: Vec<String>,
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    /// Substitute #{KEY} with VAL
    #[arg(long = "var", value_name = "KEY=VAL", value_parser = parse_key_val)]
    pub vars: Vec<(String, String)>,
    /// Copy expanded text to the clipboard
    #[arg(long)]
    pub copy: bool,
}

#[derive(Args, Debug)]
pub struct RenderArgs {
    /// Files to expand (stdin when omitted)
    pub files: Vec<PathBuf>,
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    #[arg(long = "var", value_name = "KEY=VAL", value_parser = parse_key_val)]
    pub vars: Vec<(String, String)>,
}

#[derive(Args, Debug)]
pub struct AddArgs {
    pub trigger: String,
    /// Snippet body; '-' reads stdin
    pub body: Option<String>,
    /// Named scope to add to ('global' or omitted for the shared catalog)
    #[arg(long = "scope")]
    pub scope: Option<String>,
    #[arg(long = "match")]
    pub match_mode: Option<MatchArg>,
    #[arg(long = "no-capitalize")]
    pub no_capitalize: bool,
    #[arg(long = "description")]
    pub description: Option<String>,
    /// Treat BODY as plain text: escape it so it expands to exactly itself
    #[arg(long)]
    pub literal: bool,
    /// Replace a different entry, or accept a clash with another trigger's capital form
    #[arg(long)]
    pub force: bool,
    /// Check and preview without writing
    #[arg(long)]
    pub dry_run: bool,
    /// Refuse (exit 3) unless the catalog still has this digest
    #[arg(long = "expected-digest", value_name = "SHA")]
    pub expected_digest: Option<String>,
}

#[derive(Args, Debug)]
pub struct EditArgs {
    pub trigger: String,
    /// New body, saved without opening an editor; '-' reads stdin
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    pub body: Option<String>,
    /// Named scope to edit in ('global' or omitted for the shared catalog)
    #[arg(long = "scope")]
    pub scope: Option<String>,
    /// Check and preview without writing
    #[arg(long)]
    pub dry_run: bool,
    /// Refuse (exit 3) unless the catalog still has this digest
    #[arg(long = "expected-digest", value_name = "SHA")]
    pub expected_digest: Option<String>,
}

#[derive(Args, Debug)]
pub struct EscapeArgs {
    /// Plain text to convert; '-' or omitted reads stdin
    pub text: Option<String>,
}

#[derive(Args, Debug)]
pub struct RmArgs {
    pub trigger: String,
    #[arg(long = "scope")]
    pub scope: Option<String>,
    #[arg(long)]
    pub force: bool,
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct MvArgs {
    pub old: String,
    pub new: String,
    #[arg(long = "from-scope")]
    pub from_scope: Option<String>,
    #[arg(long = "to-scope")]
    pub to_scope: Option<String>,
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct PublishArgs {
    /// Hold if any other snippet has uncommitted changes (repeatable)
    #[arg(long, value_name = "TRIGGER", allow_hyphen_values = true)]
    pub expect: Vec<String>,
    /// Commit every edit in the catalog file and push every waiting commit
    #[arg(long)]
    pub all: bool,
    /// Stop after the commit
    #[arg(long = "no-push")]
    pub no_push: bool,
    /// Say what would happen, using only what this machine already knows
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug, Default)]
pub struct CheckArgs {
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    #[arg(short = 'p', long = "profile")]
    pub profile: Option<ProfileArg>,
    /// Treat every diagnostic (including missing_target) as a failure
    #[arg(long)]
    pub strict: bool,
}

#[derive(Args, Debug, Default)]
pub struct GraphArgs {
    pub trigger: Option<String>,
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    #[arg(long = "format", value_enum, default_value_t = GraphFormat::Ascii)]
    pub format: GraphFormat,
}

#[derive(Args, Debug)]
pub struct ExportArgs {
    #[arg(long = "format", value_enum, default_value_t = ExportFormat::Json)]
    pub format: ExportFormat,
    #[arg(short = 's', long = "scope")]
    pub scope: Option<String>,
    #[arg(short = 'p', long = "profile")]
    pub profile: Option<ProfileArg>,
    #[arg(long = "offsets", value_enum, default_value_t = OffsetsArg::Utf16)]
    pub offsets: OffsetsArg,
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Comma-separated language scopes emitted on VS Code `.code-snippets` entries
    #[arg(long = "vscode-scope", value_name = "LANGS")]
    pub vscode_scope: Option<String>,
    /// Triggers omitted from VS Code export (comma-separated or repeatable)
    #[arg(long = "exclude", value_name = "TRIGGERS")]
    pub exclude: Vec<String>,
    /// Include `match: suffix` triggers in VS Code export
    #[arg(long = "include-suffix")]
    pub include_suffix: bool,
}

#[derive(Args, Debug)]
pub struct MigrateArgs {
    /// Path to a legacy sase.yml file
    #[arg(long = "from-sase", required = true, value_name = "PATH")]
    pub from_sase: PathBuf,
    /// Comma-separated triggers forced into scopes.sase
    #[arg(long = "sase", value_name = "TRIGGERS")]
    pub sase: Vec<String>,
    /// Comma-separated triggers forced into global snippets
    #[arg(long = "global", value_name = "TRIGGERS")]
    pub global: Vec<String>,
    /// Inject the `--` → `—` suffix trigger
    #[arg(long = "add-em-dash")]
    pub add_em_dash: bool,
    /// Promote zero-input macros with snippet: (default true)
    #[arg(
        long = "include-zero-input-macros",
        default_value_t = true,
        action = clap::ArgAction::Set,
        num_args = 0..=1,
        default_missing_value = "true"
    )]
    pub include_zero_input_macros: bool,
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    pub output: Option<PathBuf>,
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug, Default)]
pub struct InitArgs {
    #[arg(long)]
    pub force: bool,
    #[arg(long = "path", value_name = "PATH")]
    pub path: Option<PathBuf>,
}

#[derive(Args, Debug, Default)]
pub struct DoctorArgs {}

#[derive(Args, Debug)]
pub struct CompletionsArgs {
    pub shell: clap_complete::Shell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum ProfileArg {
    Capture,
}

impl From<ProfileArg> for HostProfile {
    fn from(value: ProfileArg) -> Self {
        match value {
            ProfileArg::Capture => HostProfile::Capture,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum MatchArg {
    #[default]
    Word,
    Suffix,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum GraphFormat {
    #[default]
    Ascii,
    Mermaid,
    Json,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum ExportFormat {
    #[default]
    Json,
    Vscode,
    Markdown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum OffsetsArg {
    #[default]
    Utf16,
    Utf8,
    Scalar,
}

impl From<OffsetsArg> for OffsetEncoding {
    fn from(value: OffsetsArg) -> Self {
        match value {
            OffsetsArg::Utf16 => OffsetEncoding::Utf16,
            OffsetsArg::Utf8 => OffsetEncoding::Utf8,
            OffsetsArg::Scalar => OffsetEncoding::Scalar,
        }
    }
}
