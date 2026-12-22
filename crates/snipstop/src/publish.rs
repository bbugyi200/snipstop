//! `publish`: committing and pushing the catalog without taking anything else along.

use serde_json::{json, Map, Value};
use snipstop_core::publish::{HoldReason, PublishOptions, PublishReport, PublishStatus};

use crate::app::{App, CliError, EXIT_OK, EXIT_VALIDATION};
use crate::cli::PublishArgs;

pub fn publish(app: &App, args: PublishArgs) -> Result<i32, CliError> {
    let options = PublishOptions {
        expect: args.expect,
        all: args.all,
        push: !args.no_push,
        dry_run: args.dry_run,
    };
    let report = snipstop_core::publish::publish(&app.resolved_config_path()?, &options)?;
    let held = report.status == PublishStatus::Held;
    if app.json {
        let mut reply = Map::from_iter([
            ("ok".to_string(), json!(!held)),
            ("command".to_string(), json!("publish")),
            ("dry_run".to_string(), json!(options.dry_run)),
        ]);
        if let Value::Object(facts) = serde_json::to_value(&report)? {
            reply.extend(facts);
        }
        app.emit_json(&reply)?;
    } else {
        print_report(&report);
    }
    Ok(if held { EXIT_VALIDATION } else { EXIT_OK })
}

fn print_report(report: &PublishReport) {
    if let Some(error) = &report.apply_error {
        eprintln!("warning: snippets from the remote are not in use here yet: {error}");
    }
    let Some(reason) = report.reason else {
        println!("{}", report.detail);
        return;
    };
    eprintln!("held: {}", report.detail);
    if let Some(output) = &report.git_output {
        for line in output.lines() {
            eprintln!("  {line}");
        }
    }
    if matches!(reason, HoldReason::OtherEdits | HoldReason::OtherCommits) {
        eprintln!("review them, then run `snipstop publish --all` to include them");
    }
}
