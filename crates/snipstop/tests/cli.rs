use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

struct Harness {
    home: TempDir,
    bin: &'static str,
}

impl Harness {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        fs::create_dir_all(home.path().join(".config").join("snipstop")).unwrap();
        Self {
            home,
            bin: env!("CARGO_BIN_EXE_snipstop"),
        }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(self.bin);
        cmd.env("HOME", self.home.path());
        cmd.env("XDG_CONFIG_HOME", self.home.path().join(".config"));
        cmd.env_remove("SNIPSTOP_CONFIG");
        cmd.env_remove("CLICOLOR_FORCE");
        cmd.env_remove("VISUAL");
        cmd.env_remove("EDITOR");
        cmd.env("NO_COLOR", "1");
        cmd.env("TERM", "dumb");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    fn run_ok(&self, args: &[&str]) -> Output {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "command {args:?} failed: {}",
            format_output(&output)
        );
        output
    }

    fn stdout(&self, args: &[&str]) -> String {
        String::from_utf8(self.run_ok(args).stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let stdout = self.stdout(args);
        serde_json::from_str(&stdout).unwrap_or_else(|err| {
            panic!("invalid JSON for {args:?}: {err}\n{stdout}");
        })
    }

    fn config_path(&self) -> PathBuf {
        self.home
            .path()
            .join(".config")
            .join("snipstop")
            .join("snippets.yml")
    }

    fn init(&self) {
        self.run_ok(&["init"]);
    }
}

fn format_output(output: &Output) -> String {
    format!(
        "status={:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn contains_ansi(text: &str) -> bool {
    text.contains('\u{1b}')
}

#[test]
fn version_matches_package() {
    let harness = Harness::new();
    assert_eq!(
        harness.stdout(&["--version"]).trim_end(),
        concat!("snipstop ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_builtin_options() {
    let harness = Harness::new();
    let help = harness.stdout(&["--help"]);
    assert!(help.contains("Usage: snipstop"));
    assert!(help.contains("--help"));
    assert!(help.contains("--version"));
    assert!(help.contains("list"));
    assert!(help.contains("expand"));
    assert!(help.contains("migrate"));
}

#[test]
fn default_action_is_list() {
    let harness = Harness::new();
    harness.init();
    let listed = harness.stdout(&[]);
    assert!(listed.contains("fe"));
}

#[test]
fn init_add_list_show_expand_render_smoke() {
    let harness = Harness::new();
    harness.init();
    harness.run_ok(&["add", "alpha", "alpha team"]);
    harness.run_ok(&["add", "panel", "#[alpha] panel"]);

    let listed = harness.stdout(&["list"]);
    assert!(listed.contains("alpha"));
    assert!(listed.contains("fe"));

    let show = harness.stdout(&["show", "panel"]);
    assert!(show.contains("alpha team panel") || show.contains("#[alpha]"));
    assert!(show.contains("CALLS"));
    assert!(show.contains("CALLED BY") || show.contains("alpha"));

    let expanded = harness.run_ok(&["expand", "fe"]);
    let text = String::from_utf8(expanded.stdout).unwrap();
    assert_eq!(text, "for example");
    assert!(!text.ends_with('\n'));

    let greeted = harness.run_ok(&["expand", "greet", "world"]);
    assert_eq!(String::from_utf8(greeted.stdout).unwrap(), "hello world");

    let input_path = harness.home.path().join("note.txt");
    fs::write(&input_path, "see #[fe] please\n").unwrap();
    let rendered = harness.stdout(&["render", input_path.to_str().unwrap()]);
    assert_eq!(rendered, "see for example please\n");
}

#[test]
fn expand_has_no_trailing_newline() {
    let harness = Harness::new();
    harness.init();
    let output = harness.run_ok(&["expand", "ie"]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout, "that is");
    assert!(!stdout.ends_with('\n'));
}

#[test]
fn edit_with_fake_editor() {
    let harness = Harness::new();
    harness.init();
    let editor_dir = harness.home.path().join("bin");
    fs::create_dir_all(&editor_dir).unwrap();
    let body_src = editor_dir.join("new_body.txt");
    fs::write(&body_src, "edited body").unwrap();
    let script = editor_dir.join("editor.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ncp '{}' \"$1\"\n", body_src.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }

    let output = harness
        .cmd()
        .env("EDITOR", &script)
        .env("VISUAL", &script)
        .args(["edit", "fe"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", format_output(&output));
    let show = harness.stdout(&["show", "fe"]);
    assert!(show.contains("edited body"));
}

#[test]
fn mv_rewrites_inbound_callers() {
    let harness = Harness::new();
    harness.init();
    harness.run_ok(&["add", "alpha", "alpha team"]);
    harness.run_ok(&["add", "panel", "#[alpha] panel"]);
    harness.run_ok(&["mv", "alpha", "omega"]);
    let yaml = fs::read_to_string(harness.config_path()).unwrap();
    assert!(yaml.contains("omega:"));
    assert!(yaml.contains("#[omega]"));
    assert!(!yaml.contains("\nalpha:"));
    let composed = harness.stdout(&["expand", "panel"]);
    assert_eq!(composed, "alpha team panel");
}

#[test]
fn rm_blocked_without_force_and_succeeds_with_force() {
    let harness = Harness::new();
    harness.init();
    harness.run_ok(&["add", "alpha", "alpha team"]);
    harness.run_ok(&["add", "panel", "#[alpha] panel"]);
    let blocked = harness.run(&["rm", "alpha"]);
    assert_eq!(
        blocked.status.code(),
        Some(1),
        "{}",
        format_output(&blocked)
    );
    harness.run_ok(&["rm", "alpha", "--force"]);
    let yaml = fs::read_to_string(harness.config_path()).unwrap();
    assert!(!yaml.contains("alpha:"));
}

#[test]
fn check_graph_export_doctor_completions() {
    let harness = Harness::new();
    harness.init();
    let check = harness.json(&["--json", "check"]);
    assert_eq!(check["ok"], true);

    let graph = harness.stdout(&["graph"]);
    assert!(graph.contains("eg"));
    assert!(graph.contains("fe"));
    let mermaid = harness.stdout(&["graph", "--format", "mermaid"]);
    assert!(mermaid.contains("flowchart LR"));

    let exported = harness.json(&["export", "--format", "json", "--offsets", "utf16"]);
    assert_eq!(exported["schema_version"], 1);
    assert!(exported["entries"].as_array().unwrap().len() >= 5);

    let md = harness.stdout(&["export", "--format", "markdown"]);
    assert!(md.contains("|"));

    let doctor = harness.json(&["--json", "doctor"]);
    assert_eq!(doctor["ok"], true);
    assert_eq!(doctor["exists"], true);

    let completions = harness.stdout(&["completions", "bash"]);
    assert!(completions.contains("snipstop"));
}

#[test]
fn vscode_export_cli_scope_exclude_suffix_atomic_output_and_json_metadata() {
    let harness = Harness::new();
    fs::write(
        harness.config_path(),
        r#"
version: 1
snippets:
  "--":
    body: "—"
    match: suffix
    capitalize: false
  demo: "${1:first} / ${1:second} / $1"
  greet: "hello $1"
"#,
    )
    .unwrap();

    let out_dir = harness.home.path().join("nested").join("export");
    let out_path = out_dir.join("snippets.code-snippets");
    let out = out_path.to_str().unwrap();

    let first = harness.json(&[
        "--json",
        "export",
        "--format",
        "vscode",
        "--vscode-scope",
        "markdown, yaml",
        "--exclude",
        "Greet",
        "--output",
        out,
    ]);
    assert_eq!(first["ok"], true);
    assert_eq!(first["command"], "export");
    assert_eq!(first["format"], "vscode");
    assert_eq!(first["output"], out);
    assert!(first["bytes"].as_u64().unwrap() > 0);

    let body = fs::read_to_string(&out_path).unwrap();
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["demo"]["scope"], "markdown,yaml");
    assert_eq!(parsed["demo"]["body"][0], "${1:first} / second / ");
    assert_eq!(parsed["greet"]["prefix"][0], "greet");
    assert_eq!(parsed["greet"]["prefix"].as_array().unwrap().len(), 1);
    assert!(parsed.get("--").is_none());

    harness.run_ok(&[
        "export",
        "--format",
        "vscode",
        "--include-suffix",
        "--exclude",
        "demo,greet",
        "--output",
        out,
    ]);
    let with_suffix: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert!(with_suffix.get("--").is_some());
    assert!(with_suffix.get("demo").is_none());
    assert!(with_suffix.get("greet").is_none());

    harness.run_ok(&[
        "export",
        "--format",
        "vscode",
        "--exclude",
        "demo",
        "--exclude",
        "greet",
        "--output",
        out,
    ]);
    let empty = fs::read_to_string(&out_path).unwrap();
    assert_eq!(empty, "{}\n");

    let entries: Vec<_> = fs::read_dir(&out_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], "snippets.code-snippets");
}

#[test]
fn vscode_export_cli_separates_bare_tabstops_from_numeric_repeats() {
    let harness = Harness::new();
    fs::write(
        harness.config_path(),
        r#"
version: 1
snippets:
  num_pair: "$1${1:2} $2!"
  num_year: "$1$1${1:2026}"
  num_exit: "$0${0:5}"
  num_cross: "$1$2${1:9}"
  num_empty_default: "$1${1:}5"
  num_multi_digit: "$12${12:3}"
  num_real_twelve: "$12"
"#,
    )
    .unwrap();

    let out_path = harness.home.path().join("snippets.code-snippets");
    harness.run_ok(&[
        "export",
        "--format",
        "vscode",
        "--output",
        out_path.to_str().unwrap(),
    ]);
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&out_path).unwrap()).unwrap();
    assert_eq!(parsed["num_pair"]["body"][0], "${1}2 $2!");
    assert_eq!(parsed["num_year"]["body"][0], "${1}2026");
    assert_eq!(parsed["num_exit"]["body"][0], "${0}5");
    assert_eq!(parsed["num_cross"]["body"][0], "$1${2}9");
    assert_eq!(parsed["num_empty_default"]["body"][0], "${1}5");
    assert_eq!(parsed["num_multi_digit"]["body"][0], "${12}3");
    assert_eq!(parsed["num_real_twelve"]["body"][0], "$12");
}

#[test]
fn migrate_from_synthetic_sase_yaml() {
    let harness = Harness::new();
    let sase = harness.home.path().join("sase.yml");
    fs::write(
        &sase,
        r#"
ace:
  snippets:
    fe: "for example"
    bd: "the #{project}-$1 item"
    cb: |-
      ```$1
      $2
      ```
macros:
  prose_only:
    snippet: true
    content: "hello prose"
  diff/compare:
    snippet: compare
    input:
      left: a
    content: "compare $left"
"#,
    )
    .unwrap();
    let out = harness.home.path().join("snippets.yml");
    let report = harness.json(&[
        "--json",
        "migrate",
        "--from-sase",
        sase.to_str().unwrap(),
        "--add-em-dash",
        "-o",
        out.to_str().unwrap(),
    ]);
    assert_eq!(report["ok"], true);
    let yaml = fs::read_to_string(&out).unwrap();
    assert!(yaml.contains("fe:"));
    assert!(yaml.contains("scopes:"));
    assert!(yaml.contains("sase:"));
    assert!(yaml.contains("bd:"));
    assert!(yaml.contains("\"--\":") || yaml.contains("--:"));
    let skipped = report["skipped"].as_array().unwrap();
    assert!(skipped.iter().any(|entry| {
        entry["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("parameterized_macro_overlay"))
    }));
}

#[test]
fn concurrent_write_digest_conflict_exits_3() {
    let harness = Harness::new();
    harness.init();
    let empty_digest = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let output = harness.run(&["add", "zz", "later", "--expected-digest", empty_digest]);
    assert_eq!(output.status.code(), Some(3), "{}", format_output(&output));
}

#[test]
fn no_color_and_non_tty_have_zero_ansi() {
    let harness = Harness::new();
    harness.init();
    let list = harness.stdout(&["list"]);
    assert!(!contains_ansi(&list), "{list:?}");
    let show = harness.stdout(&["show", "fe"]);
    assert!(!contains_ansi(&show), "{show:?}");
    let diff =
        String::from_utf8(harness.run_ok(&["add", "zz", "later", "--dry-run"]).stdout).unwrap();
    assert!(!contains_ansi(&diff), "{diff:?}");

    let without_no_color = harness
        .cmd()
        .env_remove("NO_COLOR")
        .args(["list"])
        .output()
        .unwrap();
    assert!(without_no_color.status.success());
    let piped = String::from_utf8(without_no_color.stdout).unwrap();
    assert!(!contains_ansi(&piped), "{piped:?}");
}

#[test]
fn json_contract_every_verb() {
    let harness = Harness::new();
    let init = harness.json(&["--json", "init"]);
    assert_eq!(init["ok"], true);

    let add = harness.json(&["--json", "add", "alpha", "alpha team"]);
    assert_eq!(add["ok"], true);
    harness.run_ok(&["add", "panel", "#[alpha] panel"]);

    let list = harness.json(&["--json", "list"]);
    assert_eq!(list["ok"], true);
    assert!(list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["trigger"] == "alpha"));

    let show = harness.json(&["--json", "show", "panel"]);
    assert_eq!(show["ok"], true);
    assert_eq!(show["trigger"], "panel");

    let expand = harness.json(&["--json", "expand", "fe"]);
    assert_eq!(expand["ok"], true);
    assert_eq!(expand["text"], "for example");

    let note = harness.home.path().join("note.txt");
    fs::write(&note, "#[fe]").unwrap();
    let render = harness.json(&["--json", "render", note.to_str().unwrap()]);
    assert_eq!(render["ok"], true);
    assert_eq!(render["text"], "for example");

    let editor_dir = harness.home.path().join("bin");
    fs::create_dir_all(&editor_dir).unwrap();
    let body_src = editor_dir.join("body.txt");
    fs::write(&body_src, "json edited").unwrap();
    let script = editor_dir.join("editor.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\ncp '{}' \"$1\"\n", body_src.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();
    }
    let edit = harness
        .cmd()
        .env("EDITOR", &script)
        .env("VISUAL", &script)
        .args(["--json", "edit", "ie"])
        .output()
        .unwrap();
    assert!(edit.status.success(), "{}", format_output(&edit));
    let edit_json: Value = serde_json::from_slice(&edit.stdout).unwrap();
    assert_eq!(edit_json["ok"], true);

    let mv = harness.json(&["--json", "mv", "alpha", "omega"]);
    assert_eq!(mv["ok"], true);

    let rm = harness.json(&["--json", "rm", "omega", "--force"]);
    assert_eq!(rm["ok"], true);

    let check = harness.json(&["--json", "check"]);
    assert_eq!(check["ok"], true);

    let graph = harness.json(&["--json", "graph"]);
    assert_eq!(graph["ok"], true);

    let export = harness.json(&["--json", "export", "--format", "json"]);
    assert_eq!(export["schema_version"], 1);

    let sase = harness.home.path().join("sase.yml");
    fs::write(&sase, "ace:\n  snippets:\n    zz: \"later\"\n").unwrap();
    let migrated = harness.home.path().join("migrated.yml");
    let migrate = harness.json(&[
        "--json",
        "migrate",
        "--from-sase",
        sase.to_str().unwrap(),
        "-o",
        migrated.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(migrate["ok"], true);

    let doctor = harness.json(&["--json", "doctor"]);
    assert_eq!(doctor["ok"], true);

    let completions = harness.json(&["--json", "completions", "zsh"]);
    assert_eq!(completions["ok"], true);
    assert!(completions["script"].as_str().unwrap().contains("snipstop"));
}

#[test]
fn generate_cli_reference_is_deterministic_markdown() {
    let harness = Harness::new();
    let docs = harness.stdout(&["generate-cli-reference"]);
    assert!(docs.contains("# CLI reference"));
    assert!(docs.contains("`snipstop list`"));
    assert!(docs.contains("`snipstop expand`"));
    assert!(!docs.contains("generate-cli-reference"));
}

#[test]
fn list_search_body_and_scope_profile_flags() {
    let harness = Harness::new();
    harness.init();
    harness.run_ok(&["add", "bd", "the #{project}-$1 item", "--scope", "sase"]);
    let body_hits = harness.stdout(&["list", "example", "--search-body"]);
    assert!(body_hits.contains("fe"));
    let scoped = harness.json(&["--json", "list", "-s", "sase"]);
    assert!(scoped["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["trigger"] == "bd"));
    let capture = harness.json(&["--json", "check", "--profile", "capture"]);
    assert_eq!(capture["ok"], true);
}

#[test]
fn expand_alias_preserves_capitalization() {
    let harness = Harness::new();
    harness.init();
    let output = harness.run_ok(&["expand", "Fe"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text, "For example");
    assert!(!text.ends_with('\n'));

    let aliased = harness.json(&["--json", "expand", "Fe"]);
    assert_eq!(aliased["ok"], true);
    assert_eq!(aliased["trigger"], "fe");
    assert_eq!(aliased["query"], "Fe");
    assert_eq!(aliased["text"], "For example");
}

#[test]
fn doctor_fails_on_catalog_validation_errors() {
    let harness = Harness::new();
    harness.init();
    fs::write(
        harness.config_path(),
        "version: 1\nsnippets:\n  cyclea: \"#[cycleb]\"\n  cycleb: \"#[cyclea]\"\n",
    )
    .unwrap();

    let output = harness.run(&["doctor"]);
    assert_eq!(output.status.code(), Some(1), "{}", format_output(&output));

    let json_output = harness.cmd().args(["--json", "doctor"]).output().unwrap();
    assert_eq!(
        json_output.status.code(),
        Some(1),
        "{}",
        format_output(&json_output)
    );
    let payload: Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(payload["ok"], false);
}
