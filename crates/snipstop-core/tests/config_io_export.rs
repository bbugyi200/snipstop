use std::collections::{BTreeMap, BTreeSet};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use snipstop_core::catalog::{MatchMode, SnippetScope};
use snipstop_core::config::{
    config_json_schema_string, run_chezmoi_apply_with_bin, CaptureTabMode, ConfigFile, HostProfile,
    LoadOptions, LoadedCatalog, SnippetDetails, SnippetSpec,
};
use snipstop_core::export::{
    export_json, export_markdown, export_vscode, export_vscode_with_options, VsCodeExportOptions,
};
use snipstop_core::migrate::{migrate_sase_file, MigrateOptions};
use snipstop_core::session::OffsetEncoding;
use snipstop_core::yaml_edit::{
    plan_move_file, plan_remove_file, plan_upsert_file, EditError, MoveOptions, RemoveOptions,
    UpsertOptions,
};
use tempfile::TempDir;

#[test]
fn snippets_schema_json_matches_live_schemars_output_byte_for_byte() {
    let expected = config_json_schema_string().unwrap();
    let checked_in = include_str!("../../../schemas/snippets.schema.json").replace("\r\n", "\n");
    assert_eq!(checked_in, expected);
}

#[test]
fn end_to_end_file_load_edit_conflict_and_export_roundtrip() {
    let temp = TempDir::new().unwrap();
    let config_path = temp.path().join("snippets.yml");
    let initial = r##"# Top comment
version: 1

settings:
  capitalize_aliases: true
  chezmoi: false
  capture:
    tab_mode: all

snippets:
  # keep-sorted start
  "--":
    body: "—"
    match: suffix
    capitalize: false
    description: "Em dash"
  "no": "number"
  "on": "online"
  alpha: "alpha team"
  cb: |-
    ```$1
    $2
    ```
  n: "%i:"
  panel: "#[alpha] panel"
  # keep-sorted end

scopes:
  sase:
    # keep-sorted start
    bd: "the #{project}-$1 item"
    # keep-sorted end
"##;
    fs::write(&config_path, initial).unwrap();

    // Load global + capture profile
    let capture = LoadedCatalog::load(&LoadOptions {
        config_path: Some(config_path.clone()),
        project_dir: None,
        scope: None,
        profile: Some(HostProfile::Capture),
    })
    .unwrap();
    assert!(!capture.composed.definitions.contains_key("cb"));
    assert!(!capture.composed.definitions.contains_key("bd"));
    assert_eq!(capture.composed.templates["no"], "number");
    assert_eq!(capture.composed.templates["on"], "online");
    assert_eq!(capture.composed.templates["n"], "%i:");
    assert_eq!(capture.composed.templates["panel"], "alpha team panel$0");

    let json_doc = export_json(&capture, OffsetEncoding::Utf16, &BTreeMap::new());
    assert_eq!(json_doc.schema_version, 1);
    assert_eq!(json_doc.tab_mode, CaptureTabMode::All);
    let panel_json = json_doc
        .entries
        .iter()
        .find(|e| e.trigger == "panel")
        .unwrap();
    assert_eq!(panel_json.text, "alpha team panel");

    // Load sase scope
    let sase_loaded = LoadedCatalog::load(&LoadOptions {
        config_path: Some(config_path.clone()),
        project_dir: None,
        scope: Some("sase".to_string()),
        profile: None,
    })
    .unwrap();
    assert!(sase_loaded.composed.definitions.contains_key("bd"));

    let vscode = export_vscode(&sase_loaded, &BTreeMap::new()).unwrap();
    assert!(vscode.contains("\"alpha team panel$0\""));
    assert!(!vscode.contains("\"--\""));
    let vscode_with_suffix = export_vscode_with_options(
        &sase_loaded,
        &BTreeMap::new(),
        &VsCodeExportOptions {
            include_suffix: true,
            ..VsCodeExportOptions::default()
        },
    )
    .unwrap();
    assert!(vscode_with_suffix.contains("\"--\""));
    let md = export_markdown(&sase_loaded, &BTreeMap::new());
    assert!(md.contains("| `alpha` |"));

    // Plan and apply upsert
    let upsert_plan = plan_upsert_file(
        &config_path,
        None,
        &SnippetScope::Global,
        "off",
        &SnippetSpec::Detailed(SnippetDetails {
            body: "offline".to_string(),
            match_mode: MatchMode::Word,
            capitalize: None,
            description: Some("Off state".to_string()),
            direct_tab: None,
        }),
        &UpsertOptions::default(),
    )
    .unwrap();
    assert!(
        upsert_plan.unified_diff.contains("+\"off\":")
            || upsert_plan.unified_diff.contains("+  \"off\":")
    );
    let stale_digest = upsert_plan.before_digest.clone();
    let outcome = upsert_plan.apply(None).unwrap();
    assert!(!outcome.via_chezmoi);

    // Plan move renaming `alpha` -> `omega` and rewriting `panel`
    let move_plan = plan_move_file(
        &config_path,
        None,
        &SnippetScope::Global,
        "alpha",
        &SnippetScope::Global,
        "omega",
        &MoveOptions::default(),
    )
    .unwrap();
    assert_eq!(move_plan.rewritten_callers.len(), 1);

    // Stale digest check refuses write
    let conflict = move_plan.apply(Some(&stale_digest)).unwrap_err();
    assert!(matches!(conflict, EditError::Conflict { .. }));

    // Fresh digest succeeds
    move_plan.apply(None).unwrap();
    let updated_text = fs::read_to_string(&config_path).unwrap();
    assert!(updated_text.contains("# Top comment"));
    assert!(updated_text.contains("  panel: \"#[omega] panel\""));

    // Remove `omega` blocked without force because `panel` calls it
    let blocked = plan_remove_file(
        &config_path,
        None,
        &SnippetScope::Global,
        "omega",
        &RemoveOptions { force: false },
    )
    .unwrap_err();
    assert!(matches!(blocked, EditError::HasInboundCallers { .. }));

    let forced_remove = plan_remove_file(
        &config_path,
        None,
        &SnippetScope::Global,
        "omega",
        &RemoveOptions { force: true },
    )
    .unwrap();
    forced_remove.apply(None).unwrap();
    let parsed_after =
        ConfigFile::from_yaml_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
    assert!(!parsed_after.snippets.contains_key("omega"));
}

#[test]
fn migrated_sase_file_loads_and_exports_across_profiles() {
    let temp = TempDir::new().unwrap();
    let sase_path = temp.path().join("sase.yml");
    fs::write(
        &sase_path,
        r#"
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
    epic: "the #{project}-$1 epic"
    outer_epic: "check #[epic] first"
    n: "%i:"
    work: "do $1 #plan %m:@xlarge"
macros:
  prose_only:
    snippet: true
    content: "Keep it crisp."
  param_input:
    snippet: true
    input: { a: word }
    content: "Hi {{ a }}"
  param_inputs:
    snippet: true
    inputs: [{ name: b, type: line }]
    content: "Yo {{ b }}"
"#,
    )
    .unwrap();

    let report = migrate_sase_file(
        &sase_path,
        &MigrateOptions {
            add_em_dash: true,
            ..MigrateOptions::default()
        },
    )
    .unwrap();
    assert!(report.diagnostics.is_empty());

    let capture = LoadedCatalog::from_config(
        report.config.clone(),
        None,
        None,
        Some(HostProfile::Capture),
    )
    .unwrap();
    assert!(capture.composed.definitions.contains_key("--"));
    assert!(capture.composed.definitions.contains_key("fe"));
    assert!(capture.composed.definitions.contains_key("dir"));
    assert!(capture.composed.definitions.contains_key("tx"));
    assert!(capture.composed.definitions.contains_key("prose_only"));
    assert!(!capture.composed.definitions.contains_key("cb"));
    assert!(!capture.composed.definitions.contains_key("outer_epic"));
    assert!(!capture.composed.definitions.contains_key("work"));
}

#[cfg(unix)]
#[test]
fn chezmoi_apply_runs_with_mock_binary_and_reports_nonzero_exit() {
    let temp = TempDir::new().unwrap();
    let log_file = temp.path().join("invoked.txt");
    let ok_bin = temp.path().join("mock_chezmoi_ok");
    fs::write(
        &ok_bin,
        format!("#!/bin/sh\necho \"$@\" > \"{}\"\n", log_file.display()),
    )
    .unwrap();
    fs::set_permissions(&ok_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let target = temp.path().join("snippets.yml");
    run_chezmoi_apply_with_bin(&ok_bin, &target).unwrap();
    let recorded = fs::read_to_string(&log_file).unwrap();
    assert_eq!(recorded.trim(), format!("apply {}", target.display()));

    let fail_bin = temp.path().join("mock_chezmoi_fail");
    fs::write(&fail_bin, "#!/bin/sh\necho \"boom\" >&2\nexit 1\n").unwrap();
    fs::set_permissions(&fail_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let err = run_chezmoi_apply_with_bin(&fail_bin, &target).unwrap_err();
    assert!(err.to_string().contains("boom"));
}

#[test]
fn vscode_export_options_roundtrip_from_loaded_catalog() {
    let temp = TempDir::new().unwrap();
    let config_path = temp.path().join("snippets.yml");
    fs::write(
        &config_path,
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
    let loaded = LoadedCatalog::load(&LoadOptions {
        config_path: Some(config_path),
        project_dir: None,
        scope: None,
        profile: None,
    })
    .unwrap();
    let vars = BTreeMap::new();

    let default_json = export_vscode(&loaded, &vars).unwrap();
    assert!(!default_json.contains("\"--\""));
    assert!(default_json.contains("\"greet\""));
    assert!(default_json.contains("${1:first} / second / "));
    assert!(!default_json.contains("\"scope\""));

    let scoped = export_vscode_with_options(
        &loaded,
        &vars,
        &VsCodeExportOptions {
            scope: Some(" markdown, ,yaml ".into()),
            exclude: BTreeSet::from(["Greet".into()]),
            include_suffix: false,
        },
    )
    .unwrap();
    assert!(scoped.contains("\"scope\": \"markdown,yaml\""));
    assert!(scoped.contains("\"prefix\": [\n      \"greet\"\n    ]"));

    let empty = export_vscode_with_options(
        &loaded,
        &vars,
        &VsCodeExportOptions {
            exclude: BTreeSet::from(["demo".into(), "greet".into()]),
            ..VsCodeExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(empty, "{}\n");
}

#[test]
fn vscode_export_separates_bare_tabstops_from_numeric_repeats() {
    let temp = TempDir::new().unwrap();
    let config_path = temp.path().join("snippets.yml");
    fs::write(
        &config_path,
        r#"
version: 1
snippets:
  num_pair: "$1${1:2} $2!"
  num_year: "$1$1${1:2026}"
  num_exit: "$0${0:5}"
  num_cross: "$1$2${1:9}"
  num_empty_default: "$1${1:}5"
  num_multi_digit: "$12${12:3}"
"#,
    )
    .unwrap();
    let loaded = LoadedCatalog::load(&LoadOptions {
        config_path: Some(config_path),
        project_dir: None,
        scope: None,
        profile: None,
    })
    .unwrap();
    let json = export_vscode(&loaded, &BTreeMap::new()).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed["num_pair"]["body"][0], "${1}2 $2!");
    assert_eq!(parsed["num_year"]["body"][0], "${1}2026");
    assert_eq!(parsed["num_exit"]["body"][0], "${0}5");
    assert_eq!(parsed["num_cross"]["body"][0], "$1${2}9");
    assert_eq!(parsed["num_empty_default"]["body"][0], "${1}5");
    assert_eq!(parsed["num_multi_digit"]["body"][0], "${12}3");
}
