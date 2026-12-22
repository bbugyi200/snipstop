//! `add` and `edit` as a GUI calls them: what is written, what is refused, what is said.
//!
//! Set `SNIPSTOP_TEST_CHEZMOI` to a real chezmoi to run every test that does not need a
//! broken one against it.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;

const CATALOG: &str = r##"# Kept comment
version: 1
settings:
  chezmoi: CHEZMOI
snippets:
  # keep-sorted start
  cout: "the command output below"
  fu: "follow up"
  q: { body: "%q:", match: word, capitalize: false, direct_tab: true, description: "d" }
  # keep-sorted end
scopes:
  sase:
    # keep-sorted start
    bd: "the #{project}-$1 bead"
    # keep-sorted end
"##;

struct Home {
    dir: TempDir,
}

impl Home {
    /// A home whose catalog is a plain file.
    fn plain() -> Self {
        let home = Self {
            dir: TempDir::new().unwrap(),
        };
        fs::create_dir_all(home.deployed().parent().unwrap()).unwrap();
        fs::write(home.deployed(), CATALOG.replace("CHEZMOI", "false")).unwrap();
        home
    }

    /// A home whose catalog chezmoi deployed from its source, as on Bryan's machines.
    fn chezmoi() -> Self {
        let home = Self {
            dir: TempDir::new().unwrap(),
        };
        let bin = home.path().join("bin");
        for dir in [
            home.source().parent().unwrap(),
            home.deployed().parent().unwrap(),
            &bin,
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake/chezmoi");
        let real = std::env::var_os("SNIPSTOP_TEST_CHEZMOI").map(PathBuf::from);
        symlink(real.unwrap_or(fake), bin.join("chezmoi")).unwrap();
        let root = home.path().join(".local/share/chezmoi/.chezmoiroot");
        fs::write(root, "home\n").unwrap();
        fs::write(home.source(), CATALOG.replace("CHEZMOI", "true")).unwrap();
        home.deploy();
        home
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn deployed(&self) -> PathBuf {
        self.path().join(".config/snipstop/snippets.yml")
    }

    fn source(&self) -> PathBuf {
        self.path()
            .join(".local/share/chezmoi/home/dot_config/snipstop/snippets.yml")
    }

    fn deploy(&self) {
        let status = self
            .command(&self.path().join("bin/chezmoi"))
            .args(["apply", "--force"])
            .arg(self.deployed())
            .status()
            .unwrap();
        assert!(status.success());
        let _ = fs::remove_file(self.path().join("fake-chezmoi/log"));
    }

    fn chezmoi_calls(&self) -> Vec<String> {
        fs::read_to_string(self.path().join("fake-chezmoi/log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(' ').next().unwrap().to_string())
            .collect()
    }

    /// Make the fake's `apply` fail or do nothing. Returns false with a real chezmoi.
    fn break_apply(&self, how: &str) -> bool {
        if std::env::var_os("SNIPSTOP_TEST_CHEZMOI").is_some() {
            return false;
        }
        fs::write(self.path().join("fake-chezmoi").join(how), "disk full\n").unwrap();
        true
    }

    fn mend_apply(&self, how: &str) {
        fs::remove_file(self.path().join("fake-chezmoi").join(how)).unwrap();
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command.env_clear().env("HOME", self.path()).env(
            "PATH",
            format!("{}:/usr/bin:/bin", self.path().join("bin").display()),
        );
        command
    }

    fn output(&self, args: &[&str], stdin: &str) -> Output {
        let mut child = self
            .command(Path::new(env!("CARGO_BIN_EXE_snipstop")))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// Run with `--json` and return the exit code beside the reply.
    fn json(&self, args: &[&str]) -> (i32, Value) {
        self.json_with_stdin(args, "")
    }

    fn json_with_stdin(&self, args: &[&str], stdin: &str) -> (i32, Value) {
        let output = self.output(&[&["--json"], args].concat(), stdin);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let reply = serde_json::from_str(&stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.code().unwrap(), reply)
    }

    fn expand(&self, args: &[&str]) -> String {
        let output = self.output(&[&["expand"], args].concat(), "");
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap()
    }
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap()
}

/// Run a refused command and prove it wrote nothing. Returns the reply.
fn refused(home: &Home, args: &[&str], code: i32, kind: &str) -> Value {
    let files = || {
        (
            fs::read_to_string(home.source()).ok(),
            fs::read_to_string(home.deployed()).ok(),
        )
    };
    let before = files();
    let (exit, reply) = home.json(args);
    assert_eq!(
        (exit, &reply["error"]["kind"]),
        (code, &json!(kind)),
        "{reply}"
    );
    assert_eq!(reply["ok"], false);
    assert_eq!(files(), before, "{args:?} wrote something");
    reply
}

#[test]
fn add_saves_applies_and_reports_every_fact() {
    let home = Home::chezmoi();
    let (exit, reply) = home.json_with_stdin(&["add", "ctx", "-"], "see $1 for \u{1f600} context");
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["unchanged"], false);
    assert_eq!(
        reply["check"],
        json!({
            "body": "see $1 for \u{1f600} context",
            "text": "see  for \u{1f600} context",
            "stops_utf16": [
                { "index": 1, "location": 4, "length": 0 },
                { "index": 0, "location": 19, "length": 0 },
            ],
            "exit_utf16": 19,
            "field_count": 1,
            "capture": { "eligible": true, "reason": null, "direct_tab": true },
            "existing": [],
            "warnings": [],
        })
    );
    assert_eq!(
        reply["state"],
        json!({
            "source_saved": true,
            "chezmoi_applied": true,
            "apply_target": home.deployed(),
            "apply_error": null,
        })
    );
    assert_eq!(read(home.source()), read(home.deployed()));
    assert!(read(home.source()).contains("# Kept comment"));

    let (_, export) = home.json(&["export", "--format", "json"]);
    assert_eq!(export["authoring"], 1);
    assert_eq!(export["schema_version"], 1);
    let live = format!("sha256:{}", reply["written_digest"].as_str().unwrap());
    assert_eq!(export["revision"], json!(live));
}

#[test]
fn a_dry_run_reports_the_same_facts_and_runs_nothing() {
    let home = Home::chezmoi();
    let before = read(home.source());
    let (exit, dry) = home.json(&["add", "cpan", "the capture panel", "--dry-run"]);
    assert_eq!(exit, 0);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["state"]["source_saved"], false);
    assert_eq!(dry["state"]["chezmoi_applied"], false);
    assert_eq!(read(home.source()), before);
    assert!(home.chezmoi_calls().is_empty());

    let (_, real) = home.json(&["add", "cpan", "the capture panel"]);
    assert_eq!(dry["check"], real["check"]);
    assert_eq!(dry["after_digest"], real["written_digest"]);
}

#[test]
fn without_chezmoi_nothing_is_written() {
    if ["/opt/homebrew/bin/chezmoi", "/usr/local/bin/chezmoi"]
        .iter()
        .any(|bin| Path::new(bin).exists())
    {
        eprintln!("skipped: this machine has a system-wide chezmoi");
        return;
    }
    let home = Home::chezmoi();
    fs::remove_file(home.path().join("bin/chezmoi")).unwrap();
    let reply = refused(&home, &["add", "cpan", "x"], 2, "chezmoi_missing");
    assert_eq!(reply["state"]["source_saved"], false);

    // The usual install locations are searched too, for an app with a bare PATH.
    let nix = home.path().join(".nix-profile/bin");
    fs::create_dir_all(&nix).unwrap();
    symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake/chezmoi"),
        nix.join("chezmoi"),
    )
    .unwrap();
    assert_eq!(home.json(&["add", "cpan", "x"]).0, 0);
}

#[test]
fn a_hand_edited_deployed_file_is_kept_and_nothing_is_written() {
    let home = Home::chezmoi();
    let edited = read(home.deployed()).replace("follow up", "my own edit");
    fs::write(home.deployed(), &edited).unwrap();
    for args in [
        &["add", "cpan", "x"][..],
        &["edit", "cout", "--body", "x"],
        &["rm", "cout"],
        &["mv", "cout", "outc"],
    ] {
        let reply = refused(&home, args, 2, "target_edited");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(home.deployed().to_str().unwrap()),
            "{message}"
        );
        assert!(
            message.contains(home.source().to_str().unwrap()),
            "{message}"
        );
    }

    // The same holds when the source has moved on as well.
    fs::write(home.source(), read(home.source()).replace("%q:", "%Q:")).unwrap();
    refused(&home, &["add", "cpan", "x"], 2, "target_edited");
    assert_eq!(read(home.deployed()), edited);
}

#[test]
fn a_file_chezmoi_has_no_record_of_writing_is_not_overwritten() {
    let home = Home::chezmoi();
    for state in ["fake-chezmoi/record", ".config/chezmoi/chezmoistate.boltdb"] {
        let _ = fs::remove_file(home.path().join(state));
    }
    fs::write(
        home.deployed(),
        read(home.deployed()).replace("follow up", "my own edit"),
    )
    .unwrap();
    refused(&home, &["add", "cpan", "x"], 2, "target_edited");
}

#[test]
fn a_source_that_is_merely_ahead_is_applied_along_with_the_save() {
    let home = Home::chezmoi();
    fs::write(home.source(), read(home.source()).replace("%q:", "%Q:")).unwrap();
    let (exit, reply) = home.json(&["edit", "q", "--body", "%r:"]);
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["check"]["existing"][0]["body"], "%Q:");
    assert_eq!(read(home.source()), read(home.deployed()));
}

#[test]
fn repeating_a_save_finishes_what_an_older_version_left_half_done() {
    let home = Home::chezmoi();
    // snipstop 0.1.0 wrote the source first, then failed to apply it.
    let half_saved = read(home.source()).replace(
        "  fu: \"follow up\"\n",
        "  cpan: 'the capture panel'\n  fu: \"follow up\"\n",
    );
    fs::write(home.source(), &half_saved).unwrap();

    let (exit, reply) = home.json(&["add", "cpan", "the capture panel"]);
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["unchanged"], true);
    assert_eq!(reply["state"]["chezmoi_applied"], true);
    assert_eq!(read(home.source()), half_saved, "quoting was left alone");
    assert_eq!(read(home.deployed()), half_saved);
    assert_eq!(home.expand(&["cpan"]), "the capture panel");

    let calls = home.chezmoi_calls();
    let (exit, again) = home.json(&["add", "cpan", "the capture panel"]);
    assert_eq!((exit, &again["unchanged"]), (0, &json!(true)));
    assert_eq!(again["state"], reply["state"]);
    assert_eq!(home.chezmoi_calls(), calls, "a finished save runs nothing");
}

#[test]
fn a_failed_apply_says_what_was_saved_and_the_same_command_finishes_it() {
    let home = Home::chezmoi();
    if !home.break_apply("fail") {
        return;
    }
    let (_, dry) = home.json(&["edit", "cout", "--body", "new", "--dry-run"]);
    let digest = dry["before_digest"].as_str().unwrap();
    let save = ["edit", "cout", "--body", "new", "--expected-digest", digest];
    let (exit, reply) = home.json(&save);
    assert_eq!((exit, &reply["error"]["kind"]), (2, &json!("apply_failed")));
    assert_eq!(reply["state"]["source_saved"], true);
    assert_eq!(reply["state"]["chezmoi_applied"], false);
    let reason = reply["state"]["apply_error"].as_str().unwrap();
    assert!(reason.contains("disk full"), "{reason}");

    home.mend_apply("fail");
    // The digest is from before the half-save, and still must not block the retry.
    let (exit, reply) = home.json(&save);
    assert_eq!((exit, &reply["unchanged"]), (0, &json!(true)), "{reply}");
    assert_eq!(home.expand(&["cout"]), "new");
}

#[test]
fn an_apply_that_changes_nothing_is_not_called_a_success() {
    let home = Home::chezmoi();
    if !home.break_apply("noop") {
        return;
    }
    let (exit, reply) = home.json(&["add", "cpan", "x"]);
    assert_eq!((exit, &reply["error"]["kind"]), (2, &json!("apply_failed")));
    assert_eq!(reply["state"]["source_saved"], true);
}

#[test]
fn edit_body_keeps_every_other_field() {
    let home = Home::plain();
    let yaml = |home: &Home| read(home.deployed());
    let (exit, reply) = home.json_with_stdin(&["edit", "q", "--body", "-"], "- new: $1\n");
    assert_eq!(exit, 0, "{reply}");
    assert_eq!(reply["check"]["body"], "- new: $1");
    for field in [
        "direct_tab: true",
        "capitalize: false",
        "description: \"d\"",
    ] {
        assert!(
            yaml(&home).contains(field),
            "{field} was lost:\n{}",
            yaml(&home)
        );
    }

    let suffix = [
        "add",
        "--match",
        "suffix",
        "--no-capitalize",
        "--",
        "->",
        "→",
    ];
    assert_eq!(home.json(&suffix).0, 0);
    assert_eq!(home.json(&["edit", "--body", "-- ->", "--", "->"]).0, 0);
    assert!(yaml(&home).contains("body: \"-- ->\"\n    match: suffix\n    capitalize: false"));

    let (exit, reply) = home.json(&["edit", "bd", "--scope", "sase", "--body", "#{project} $1"]);
    assert_eq!((exit, &reply["scope"]), (0, &json!("sase")), "{reply}");
    refused(&home, &["edit", "bd", "--body", "x"], 2, "not_found");
    refused(&home, &["edit", "cout", "--body", " \n"], 1, "empty_body");
}

#[test]
fn a_catalog_that_moved_on_is_a_conflict_even_in_a_dry_run() {
    let home = Home::plain();
    let (_, taken) = home.json(&["add", "cout", "mine"]);
    let digest = taken["before_digest"].as_str().unwrap().to_string();
    assert_eq!(home.json(&["add", "other", "x"]).0, 0);
    let save = [
        "edit",
        "cout",
        "--body",
        "mine",
        "--expected-digest",
        &digest,
    ];
    let reply = refused(&home, &save, 3, "conflict");
    assert_eq!(reply["state"]["source_saved"], false);
    refused(&home, &[&save[..], &["--dry-run"]].concat(), 3, "conflict");
}

#[test]
fn a_taken_trigger_is_refused_and_shows_what_it_does() {
    let home = Home::plain();
    let reply = refused(&home, &["add", "cout", "mine"], 1, "already_exists");
    assert_eq!(
        reply["check"]["existing"],
        json!([{
            "trigger": "cout",
            "canonical": "cout",
            "scope": "global",
            "via": "trigger",
            "body": "the command output below",
            "text": "the command output below",
        }])
    );
    assert_eq!(home.json(&["add", "cout", "mine", "--force"]).0, 0);

    // The other scope's entry is reported, not refused.
    let (exit, reply) = home.json(&["add", "bd", "bead"]);
    assert_eq!(exit, 0);
    assert_eq!(reply["check"]["existing"][0]["scope"], "sase");
}

#[test]
fn capital_forms_clash_in_both_directions_until_forced() {
    let home = Home::plain();
    let reply = refused(&home, &["add", "Fu", "x"], 1, "alias_conflict");
    assert_eq!(reply["error"]["detail"], "fu");
    let existing = &reply["check"]["existing"][0];
    assert_eq!(existing["via"], "alias");
    assert_eq!(existing["canonical"], "fu");
    assert_eq!(existing["body"], "follow up");
    assert_eq!(existing["text"], "Follow up");

    assert_eq!(home.json(&["add", "Abc", "upper"]).0, 0);
    let reply = refused(&home, &["add", "abc", "lower"], 1, "alias_conflict");
    assert_eq!(reply["error"]["detail"], "Abc");
    assert_eq!(reply["check"]["existing"][0]["via"], "capital");

    // No capital form, no clash. Another scope may override, as with equal triggers.
    assert_eq!(home.json(&["add", "Q", "x"]).0, 0);
    assert_eq!(home.json(&["add", "abc", "x", "--no-capitalize"]).0, 0);
    assert_eq!(home.json(&["add", "Fu", "x", "--scope", "sase"]).0, 0);
    assert_eq!(home.json(&["add", "Fu", "x", "--force"]).0, 0);
}

#[test]
fn unusable_entries_are_refused_by_name() {
    let home = Home::plain();
    refused(&home, &["add", "a b", "x"], 1, "invalid_trigger");
    refused(&home, &["add", "", "x"], 1, "invalid_trigger");
    refused(&home, &["add", "blank", " \n "], 1, "empty_body");
    refused(&home, &["add", "blank", "", "--force"], 1, "empty_body");
    let reply = refused(&home, &["add", "pj", "in #{project}"], 1, "needs_variable");
    assert_eq!(reply["error"]["detail"], "project");
    assert_eq!(reply["check"]["capture"]["reason"], "required_vars");
    refused(&home, &["add", "loop", "#[loop]"], 1, "validation");
    let reply = refused(&home, &["add", "del", "a\u{7f}b"], 1, "validation");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("cannot be stored in YAML"), "{message}");
    assert_eq!(
        home.json(&["add", "pj", "in #{project}", "--scope", "sase"])
            .0,
        0
    );
}

#[test]
fn a_call_with_no_target_saves_with_a_warning() {
    let home = Home::plain();
    let (exit, reply) = home.json(&["add", "x1", "#[nope] #[fu] #[nope]"]);
    assert_eq!(exit, 0);
    assert_eq!(
        reply["check"]["warnings"],
        json!([{ "code": "missing_target", "detail": "nope" }])
    );
    let output = home.output(&["add", "x2", "#[nope]"], "");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no snippet called \"nope\""), "{stderr}");
}

#[test]
fn capture_facts_say_where_tab_works() {
    let home = Home::plain();
    let capture = |args: &[&str]| {
        let (_, reply) = home.json(&[&["add"], args, &["--dry-run"]].concat());
        reply["check"]["capture"].clone()
    };
    let facts = |eligible: bool, reason: Option<&str>, direct_tab: bool| json!({ "eligible": eligible, "reason": reason, "direct_tab": direct_tab });
    assert_eq!(capture(&["zz", "x"]), facts(true, None, true));
    assert_eq!(capture(&["z", "x"]), facts(true, None, false));
    assert_eq!(
        capture(&["zz", "a\nb"]),
        facts(false, Some("multiline"), false)
    );
    assert_eq!(
        capture(&["zz", "x", "--scope", "sase"]),
        facts(false, Some("scoped"), false)
    );
}

#[test]
fn global_names_the_shared_catalog_for_every_verb() {
    let home = Home::plain();
    let global = ["--scope", "global"];
    let run = |args: &[&str]| {
        let (exit, reply) = home.json(&[args, &global].concat());
        assert_eq!(exit, 0, "{args:?}: {reply}");
        reply
    };
    assert_eq!(run(&["add", "cpan", "x"])["scope"], "global");
    assert_eq!(run(&["edit", "cpan", "--body", "y"])["scope"], "global");
    assert_eq!(run(&["show", "cpan"])["origin"], "global");
    assert_eq!(run(&["expand", "cpan"])["text"], "y");
    assert_eq!(run(&["export"])["profile"], "global");
    for args in [&["list"][..], &["graph"], &["check"]] {
        run(args);
    }
    let moved = [
        "mv",
        "cpan",
        "cpan",
        "--from-scope",
        "global",
        "--to-scope",
        "sase",
    ];
    assert_eq!(home.json(&moved).0, 0);
    let back = [
        "mv",
        "cpan",
        "cpan",
        "--from-scope",
        "sase",
        "--to-scope",
        "global",
    ];
    assert_eq!(home.json(&back).0, 0);
    run(&["rm", "cpan"]);
    assert!(!read(home.deployed()).contains("global:"));
}

#[test]
fn literal_text_round_trips_through_the_stored_catalog() {
    let home = Home::plain();
    let texts = [
        "pay $10",
        "$10",
        r"\$",
        r"\\$1",
        r"C:\$HOME",
        r"C:\dir\ends\",
        "${1:x} $0 $$ $",
        "\u{1f469}\u{200d}\u{1f4bb} costs $5",
        "{{ x }} {% y %}",
        "#[] #{} # [fu] a#[fu] #{a b}",
        "line one\n\n  indented $1\n\ttabbed",
        "  leading and trailing  ",
        "quotes \" ' ` and : # - ",
        "\u{85}\u{2028}\u{feff}\u{7} odd",
        "crlf\r\nline",
    ];
    for (index, text) in texts.iter().enumerate() {
        let trigger = format!("lit{index}");
        let (exit, reply) = home.json_with_stdin(&["add", &trigger, "-", "--literal"], text);
        assert_eq!(exit, 0, "{text:?}: {reply}");
        assert_eq!(reply["check"]["text"], json!(text));
        assert_eq!(home.expand(&[&trigger]), *text, "{text:?}");

        let (exit, escaped) = home.json_with_stdin(&["escape", "-"], text);
        assert_eq!(exit, 0);
        assert_eq!(escaped["body"], reply["check"]["body"]);
        assert_eq!(escaped["text"], json!(text));
    }
}

#[test]
fn text_with_a_call_or_variable_has_no_literal_form() {
    let home = Home::plain();
    let reply = refused(&home, &["escape", "see #[fu] now"], 1, "literal_call");
    assert_eq!(reply["error"]["detail"], "#[fu]");
    let reply = refused(&home, &["escape", "in #{project}"], 1, "literal_variable");
    assert_eq!(reply["error"]["detail"], "#{project}");
    let reply = refused(
        &home,
        &["add", "x1", "#[fu]", "--literal"],
        1,
        "literal_call",
    );
    assert_eq!(reply["check"]["text"], "follow up");

    let output = home.output(&["escape", "pay $10"], "");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), r"pay \$10");
}
