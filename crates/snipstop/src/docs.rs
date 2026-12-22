//! Deterministic Markdown renderer over the clap command tree.

use clap::Command;

/// Render a CLI-reference Markdown document from a clap command tree.
pub fn render_cli_reference(mut cmd: Command) -> String {
    cmd.build();
    let mut out = String::new();
    out.push_str("# CLI reference\n\n");
    out.push_str("Generated from the `snipstop` clap command tree. Do not edit by hand.\n\n");
    out.push_str("## Exit codes\n\n");
    out.push_str("| Code | Meaning |\n");
    out.push_str("| ---- | ------- |\n");
    out.push_str("| `0` | Success |\n");
    out.push_str("| `1` | Check, validation, or refused-delete failure, or a held publish |\n");
    out.push_str("| `2` | Usage, not-found, I/O, or parse error |\n");
    out.push_str("| `3` | Concurrent-write SHA-256 digest conflict |\n\n");
    render_command(&cmd, &mut out, 2, "snipstop");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn render_command(cmd: &Command, out: &mut String, heading: usize, path: &str) {
    let hashes = "#".repeat(heading.min(6));
    out.push_str(&format!("{hashes} `{path}`\n\n"));
    if let Some(about) = cmd.get_about() {
        out.push_str(&format!("{about}\n\n"));
    }
    let usage = {
        let mut cloned = cmd.clone();
        cloned.render_usage().to_string()
    };
    if !usage.is_empty() {
        out.push_str("```\n");
        out.push_str(&usage);
        out.push_str("\n```\n\n");
    }

    let args: Vec<&clap::Arg> = cmd
        .get_arguments()
        .filter(|arg| !arg.is_hide_set() && arg.get_id() != "version" && arg.get_id() != "help")
        .collect();
    if !args.is_empty() {
        out.push_str("| Argument | Description |\n");
        out.push_str("| -------- | ----------- |\n");
        for arg in args {
            let name = format_arg(arg);
            let help = arg
                .get_help()
                .map(|h| h.to_string().replace('|', "\\|"))
                .unwrap_or_default();
            out.push_str(&format!("| `{name}` | {help} |\n"));
        }
        out.push('\n');
    }

    let mut subcommands: Vec<&Command> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .collect();
    subcommands.sort_by_key(|sub| sub.get_name());
    for sub in subcommands {
        let child_path = format!("{path} {}", sub.get_name());
        render_command(sub, out, heading + 1, &child_path);
    }
}

fn format_arg(arg: &clap::Arg) -> String {
    let mut parts = Vec::new();
    if let Some(short) = arg.get_short() {
        parts.push(format!("-{short}"));
    }
    if let Some(long) = arg.get_long() {
        parts.push(format!("--{long}"));
    }
    if parts.is_empty() {
        return arg.get_id().as_str().to_string();
    }
    let joined = parts.join(", ");
    if arg.get_action().takes_values() {
        let value = arg
            .get_value_names()
            .and_then(|names| names.first())
            .map(|name| name.as_str())
            .unwrap_or("VALUE");
        format!("{joined} <{value}>")
    } else {
        joined
    }
}
