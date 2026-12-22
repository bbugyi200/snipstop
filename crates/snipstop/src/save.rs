//! `add` and `edit`: saving one snippet, with the same facts in every JSON reply.

use std::io::{self, IsTerminal};

use serde_json::{json, Map, Value};
use snipstop_core::authoring::{
    check_entry, literal_template, plan_add, plan_edit_body, CatalogSource, EntryCheck,
};
use snipstop_core::catalog::{MatchMode, SnippetScope};
use snipstop_core::config::{ConfigFile, SnippetDetails, SnippetSpec};
use snipstop_core::yaml_edit::{ApplyAttempt, MutationPlan};

use crate::app::{
    parse_match, parse_scope, read_body_arg, read_editor_buffer, App, CliError, EXIT_OK,
    EXIT_VALIDATION,
};
use crate::cli::{AddArgs, EditArgs};

/// How often a rejected body reopens in the editor before giving up.
const EDITOR_ATTEMPTS: usize = 5;

pub fn add(app: &App, args: AddArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let overlay = app.load(None, None)?.project_overlay;
    let source = CatalogSource::read(&path)?;
    let text = read_body_arg(args.body.as_deref())?;
    let scope = parse_scope(args.scope.as_deref());
    // Refused plain text is still checked, as the template it would be without --literal.
    let (body, literal) = match args.literal.then(|| literal_template(&text)) {
        Some(Ok(template)) => (template, Ok(())),
        Some(Err(error)) => (text, Err(error)),
        None => (text, Ok(())),
    };
    let spec = build_spec(
        body,
        parse_match(args.match_mode),
        args.no_capitalize,
        args.description,
    );
    let planned = literal.map_err(CliError::from).and_then(|()| {
        Ok(plan_add(
            &source,
            overlay.as_ref(),
            &scope,
            &args.trigger,
            &spec,
            args.force,
        )?)
    });
    Save {
        app,
        command: "add",
        source: &source,
        overlay: overlay.as_ref(),
        scope: &scope,
        trigger: &args.trigger,
        dry_run: args.dry_run,
        expected_digest: args.expected_digest.as_deref(),
    }
    .finish(&spec, planned)
}

fn build_spec(
    body: String,
    match_mode: MatchMode,
    no_capitalize: bool,
    description: Option<String>,
) -> SnippetSpec {
    if match_mode == MatchMode::Word && !no_capitalize && description.is_none() {
        SnippetSpec::Short(body)
    } else {
        SnippetSpec::Detailed(SnippetDetails {
            body,
            match_mode,
            capitalize: no_capitalize.then_some(false),
            description,
            direct_tab: None,
        })
    }
}

pub fn edit(app: &App, args: EditArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let scope = parse_scope(args.scope.as_deref());
    let given = args
        .body
        .as_deref()
        .map(|body| read_body_arg(Some(body)))
        .transpose()?;
    let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
    let mut attempts_left = if interactive { EDITOR_ATTEMPTS } else { 1 };
    let mut rejected: Option<CliError> = None;
    loop {
        let overlay = app.load(None, None)?.project_overlay;
        let source = CatalogSource::read(&path)?;
        let save = Save {
            app,
            command: "edit",
            source: &source,
            overlay: overlay.as_ref(),
            scope: &scope,
            trigger: &args.trigger,
            dry_run: args.dry_run,
            expected_digest: args.expected_digest.as_deref(),
        };
        let existing = source.entry(&scope, &args.trigger);
        let plan = |body: &str| {
            plan_edit_body(&source, overlay.as_ref(), &scope, &args.trigger, body)
                .map_err(CliError::from)
        };

        if let Some(body) = &given {
            let spec = match existing {
                Some(entry) => entry.with_body(body.clone()),
                None => SnippetSpec::Short(body.clone()),
            };
            return save.finish(&spec, plan(body));
        }

        let Some(entry) = existing else {
            return Err(plan("").expect_err("an entry that is not stored cannot be edited"));
        };
        if let Some(error) = rejected.take() {
            eprintln!("validation failed: {}", error.message);
            eprintln!("re-opening editor; fix the template and save");
        }
        attempts_left -= 1;
        let body = read_editor_buffer(entry.body())?;
        let spec = entry.with_body(body.clone());
        match plan(&body) {
            Err(error) if error.code == EXIT_VALIDATION && attempts_left > 0 => {
                rejected = Some(error);
            }
            planned => return save.finish(&spec, planned),
        }
    }
}

/// One `add` or `edit` of one snippet, from its plan to its reply.
struct Save<'a> {
    app: &'a App,
    command: &'static str,
    source: &'a CatalogSource,
    overlay: Option<&'a ConfigFile>,
    scope: &'a SnippetScope,
    trigger: &'a str,
    dry_run: bool,
    expected_digest: Option<&'a str>,
}

impl Save<'_> {
    fn finish(
        &self,
        spec: &SnippetSpec,
        planned: Result<MutationPlan, CliError>,
    ) -> Result<i32, CliError> {
        let check = check_entry(self.source, self.overlay, self.scope, self.trigger, spec);
        let mut facts = self.facts(&check);
        let plan = match planned {
            Ok(plan) => plan,
            Err(error) => {
                facts.insert("state".into(), self.state(&ApplyAttempt::default()));
                return Err(error.with_facts(facts));
            }
        };

        if !self.app.json {
            if !plan.unified_diff.trim().is_empty() {
                self.app
                    .emit_text(&self.app.style.paint_diff(&plan.unified_diff));
            }
            for warning in &check.warnings {
                eprintln!("warning: there is no snippet called {:?}", warning.detail);
            }
        }

        let mut attempt = if self.dry_run {
            ApplyAttempt {
                source_saved: plan.is_unchanged(),
                chezmoi_applied: plan.is_deployed(),
                written_digest: None,
                error: plan.verify_digest(self.expected_digest).err(),
            }
        } else {
            plan.attempt(self.expected_digest)
        };
        facts.insert("unchanged".into(), json!(plan.is_unchanged()));
        facts.insert("state".into(), self.state(&attempt));
        if let Some(error) = attempt.error.take() {
            let mut error = CliError::from(error);
            if attempt.source_saved && !plan.is_unchanged() {
                error.message.push_str(&format!(
                    "; {} is saved, so run the same command again to finish",
                    plan.write_path.display()
                ));
            }
            return Err(error.with_facts(facts));
        }

        if self.app.json {
            let mut reply = Map::from_iter([("ok".to_string(), json!(true))]);
            reply.extend(facts);
            reply.insert("after_digest".into(), json!(plan.after_digest));
            reply.insert("diff".into(), json!(plan.unified_diff));
            reply.insert("rewritten_callers".into(), json!(plan.rewritten_callers));
            reply.insert("inbound_callers".into(), json!(plan.inbound_callers));
            if let Some(digest) = &attempt.written_digest {
                reply.insert("written_digest".into(), json!(digest));
                reply.insert("chezmoi_applied".into(), json!(attempt.chezmoi_applied));
            }
            return self.app.emit_json(&reply);
        }

        if plan.is_unchanged() {
            eprintln!("{} is already saved as given", self.trigger);
        } else if let (true, Some(target)) = (attempt.chezmoi_applied, &plan.apply_target) {
            eprintln!(
                "wrote {} (chezmoi apply {})",
                plan.write_path.display(),
                target.display()
            );
        }
        Ok(EXIT_OK)
    }

    /// The fields every reply has, whatever happens next.
    fn facts(&self, check: &EntryCheck) -> Map<String, Value> {
        let facts = json!({
            "command": self.command,
            "trigger": self.trigger,
            "scope": self.scope.name(),
            "dry_run": self.dry_run,
            "read_path": self.source.target.read_path,
            "write_path": self.source.target.write_path,
            "via_chezmoi": self.source.target.via_chezmoi,
            "before_digest": self.source.digest(),
            "check": check,
        });
        match facts {
            Value::Object(facts) => facts,
            _ => unreachable!("the literal above is an object"),
        }
    }

    fn state(&self, attempt: &ApplyAttempt) -> Value {
        json!({
            "source_saved": attempt.source_saved,
            "chezmoi_applied": attempt.chezmoi_applied,
            "apply_target": self.source.target.apply_target,
            "apply_error": attempt
                .error
                .as_ref()
                .filter(|_| attempt.source_saved)
                .map(ToString::to_string),
        })
    }
}
