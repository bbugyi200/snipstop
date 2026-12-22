//! Literal text conversion, and staying clear of the API SASE links.

use snipstop_core::authoring::{literal_template, LiteralError};
use snipstop_core::catalog::SnippetScope;
use snipstop_core::config::SnippetSpec;
use snipstop_core::yaml_edit::{plan_upsert_in_text, UpsertOptions};
use std::path::Path;

#[test]
fn literal_templates_escape_dollars_and_only_the_backslashes_before_them() {
    for (text, template) in [
        ("plain text", "plain text"),
        ("$10", r"\$10"),
        ("$HOME", r"\$HOME"),
        (r"\$", r"\\\$"),
        (r"\\$", r"\\\\\$"),
        (r"C:\$HOME", r"C:\\\$HOME"),
        (r"a\b\\c", r"a\b\\c"),
        ("$$", r"\$\$"),
        (r"$\$", r"\$\\\$"),
        ("{{ x }}", "{{ x }}"),
        ("", ""),
    ] {
        assert_eq!(literal_template(text).as_deref(), Ok(template), "{text:?}");
    }
}

#[test]
fn literal_templates_refuse_what_cannot_be_escaped() {
    let call = |call: &str| Err(LiteralError::Call { call: call.into() });
    assert_eq!(literal_template("(#[a_b(1, 2)])"), call("#[a_b(1, 2)]"));
    assert_eq!(literal_template("#[test]\nfn x() {}"), call("#[test]"));
    assert_eq!(
        literal_template("a#{name}"),
        Err(LiteralError::Variable {
            variable: "#{name}".into()
        })
    );
    // Expansion stops at 64 KiB, so longer text cannot come back whole.
    assert_eq!(
        literal_template(&"x".repeat(70_000)),
        Err(LiteralError::Unrepresentable)
    );
}

#[test]
fn the_upsert_sase_links_still_accepts_capital_clashes_and_blank_text() {
    let text = "version: 1\nsnippets:\n  fu: \"follow up\"\n";
    for (trigger, body) in [("Fu", "x"), ("blank", "")] {
        plan_upsert_in_text(
            Path::new("snippets.yml"),
            Path::new("snippets.yml"),
            None,
            false,
            false,
            text,
            None,
            &SnippetScope::Global,
            trigger,
            &SnippetSpec::Short(body.into()),
            &UpsertOptions {
                force: false,
                strict_missing_targets: false,
            },
        )
        .unwrap();
    }
}
