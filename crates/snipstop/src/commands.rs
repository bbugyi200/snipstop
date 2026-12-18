//! Implementations of the 15 snipstop CLI verbs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Read};
use std::path::Path;

use clap::CommandFactory;
use clap_complete::generate;
use serde_json::{json, Value};
use snipstop_core::catalog::{
    apply_snippet_args, expand_document_calls, MatchMode, SnippetDiagnostic,
};
use snipstop_core::config::{
    resolve_config_path, resolve_write_target, CaptureTabMode, ConfigFile, ConfigPathSource,
    SnippetDetails, SnippetSpec, CONFIG_SCHEMA_VERSION,
};
use snipstop_core::export::{
    export_json_pretty, export_markdown, export_vscode_with_options, VsCodeExportOptions,
};
use snipstop_core::migrate::{migrate_sase_file, MigrateOptions};
use snipstop_core::session::{plan_rich_snippet_expansion, OffsetEncoding};
use snipstop_core::variables::substitute_snippet_variables;
use snipstop_core::yaml_edit::{
    apply_text_atomically, content_digest, plan_move_file, plan_remove_file, plan_upsert_file,
    render_config_yaml, MoveOptions, RemoveOptions, UpsertOptions,
};

use crate::app::{
    apply_plan, copy_to_clipboard, origin_label, parse_csv_list, parse_match, parse_scope,
    parse_vars, read_body_arg, read_editor_buffer, resolve_expand_trigger, resolve_trigger, App,
    CliError, EXIT_OK, EXIT_USAGE, EXIT_VALIDATION,
};
use crate::cli::{
    AddArgs, CheckArgs, Cli, Commands, CompletionsArgs, EditArgs, ExpandArgs, ExportArgs,
    ExportFormat, GraphArgs, GraphFormat, InitArgs, ListArgs, MigrateArgs, MvArgs, RenderArgs,
    RmArgs, ShowArgs,
};
use crate::docs;

pub fn run(cli: Cli) -> Result<i32, CliError> {
    let app = App::from_cli(&cli);
    let command = cli.command.unwrap_or(Commands::List(ListArgs::default()));
    match command {
        Commands::List(args) => list(&app, args),
        Commands::Show(args) => show(&app, args),
        Commands::Expand(args) => expand(&app, args),
        Commands::Render(args) => render(&app, args),
        Commands::Add(args) => add(&app, args),
        Commands::Edit(args) => edit(&app, args),
        Commands::Rm(args) => rm(&app, args),
        Commands::Mv(args) => mv(&app, args),
        Commands::Check(args) => check(&app, args),
        Commands::Graph(args) => graph(&app, args),
        Commands::Export(args) => export(&app, args),
        Commands::Migrate(args) => migrate(&app, args),
        Commands::Init(args) => init(&app, args),
        Commands::Doctor(_) => doctor(&app),
        Commands::Completions(args) => completions(&app, args),
        Commands::GenerateCliReference => {
            print!("{}", docs::render_cli_reference(Cli::command()));
            Ok(EXIT_OK)
        }
    }
}

fn list(app: &App, args: ListArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), args.profile)?;
    let query = args.query.unwrap_or_default();
    let mut entries = Vec::new();
    for (trigger, def) in &loaded.composed.definitions {
        let meta = loaded.metadata.get(trigger);
        let description = meta.and_then(|m| m.description.clone()).unwrap_or_default();
        let aliases: Vec<String> = loaded
            .composed
            .alias_provenance
            .iter()
            .filter(|(_, canonical)| *canonical == trigger)
            .map(|(alias, _)| alias.clone())
            .collect();
        let body = loaded
            .composed
            .templates
            .get(trigger)
            .cloned()
            .unwrap_or_else(|| def.template.clone());
        if !matches_query(
            trigger,
            &body,
            &description,
            &aliases,
            &query,
            args.search_body,
        ) {
            continue;
        }
        entries.push(json!({
            "trigger": trigger,
            "scope": def.scope.name(),
            "match": def.match_mode.to_string(),
            "description": description,
            "aliases": aliases,
            "origin": meta.map(|m| origin_label(&m.origin)).unwrap_or_else(|| "global".into()),
            "body": body,
        }));
    }
    if args.aliases {
        for (alias, canonical) in &loaded.composed.alias_provenance {
            if query.is_empty()
                || alias
                    .to_ascii_lowercase()
                    .contains(&query.to_ascii_lowercase())
            {
                if entries.iter().any(|e| e["trigger"] == *alias) {
                    continue;
                }
                let Some(def) = loaded.composed.definitions.get(canonical) else {
                    continue;
                };
                entries.push(json!({
                    "trigger": alias,
                    "canonical": canonical,
                    "scope": def.scope.name(),
                    "match": def.match_mode.to_string(),
                    "description": format!("alias of {canonical}"),
                    "aliases": [],
                    "origin": "alias",
                    "body": loaded.composed.templates.get(alias),
                }));
            }
        }
    }
    entries.sort_by(|a, b| a["trigger"].as_str().cmp(&b["trigger"].as_str()));

    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "list",
            "config": loaded.config_path,
            "scope": loaded.scope,
            "profile": loaded.profile.map(|_| "capture"),
            "entries": entries,
        }));
    }

    let mut rows = Vec::new();
    for entry in &entries {
        let trigger = entry["trigger"].as_str().unwrap_or_default().to_string();
        let scope = entry["scope"].as_str().unwrap_or_default().to_string();
        let match_mode = entry["match"].as_str().unwrap_or_default().to_string();
        let description = entry["description"].as_str().unwrap_or_default();
        let body = entry["body"].as_str().unwrap_or_default();
        let preview = if description.is_empty() {
            app.style.highlight_template(body, true)
        } else {
            description.to_string()
        };
        let mut row = vec![trigger, scope, match_mode, preview];
        if args.aliases {
            let aliases = entry["aliases"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            row.push(aliases);
        }
        rows.push(row);
    }
    let mut headers = vec!["trigger", "scope", "match", "description"];
    if args.aliases {
        headers.push("aliases");
    }
    app.emit_text(&app.style.table(&headers, &rows));
    Ok(EXIT_OK)
}

fn matches_query(
    trigger: &str,
    body: &str,
    description: &str,
    aliases: &[String],
    query: &str,
    search_body: bool,
) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.to_ascii_lowercase();
    trigger.to_ascii_lowercase().contains(&q)
        || description.to_ascii_lowercase().contains(&q)
        || aliases
            .iter()
            .any(|alias| alias.to_ascii_lowercase().contains(&q))
        || (search_body && body.to_ascii_lowercase().contains(&q))
}

fn show(app: &App, args: ShowArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), None)?;
    let canonical = resolve_trigger(&loaded, &args.trigger)?;
    let def = loaded.composed.definitions.get(&canonical).ok_or_else(|| {
        CliError::new(
            EXIT_USAGE,
            "not_found",
            format!("trigger {canonical:?} not found"),
        )
    })?;
    let meta = loaded.metadata.get(&canonical);
    let raw = def.template.clone();
    let composed = loaded
        .composed
        .templates
        .get(&canonical)
        .cloned()
        .unwrap_or_else(|| raw.clone());
    let preview_plan = plan_rich_snippet_expansion(&composed, "", false, OffsetEncoding::Scalar);
    let aliases: Vec<String> = loaded
        .composed
        .alias_provenance
        .iter()
        .filter(|(_, target)| *target == &canonical)
        .map(|(alias, _)| alias.clone())
        .collect();
    let required_vars: Vec<String> = loaded
        .composed
        .required_vars
        .get(&canonical)
        .map(|set| set.iter().cloned().collect())
        .unwrap_or_default();
    let calls: Vec<Value> = loaded
        .composed
        .calls
        .get(&canonical)
        .into_iter()
        .flatten()
        .map(|call| {
            json!({
                "authored": call.authored_target,
                "canonical": call.canonical_target,
                "args": call.positional_args,
                "status": format!("{:?}", call.status).to_ascii_lowercase(),
            })
        })
        .collect();
    let called_by = loaded
        .composed
        .inbound
        .get(&canonical)
        .cloned()
        .unwrap_or_default();
    let outbound = loaded
        .composed
        .outbound
        .get(&canonical)
        .cloned()
        .unwrap_or_default();

    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "show",
            "query": args.trigger,
            "trigger": canonical,
            "scope": def.scope.name(),
            "match": def.match_mode.to_string(),
            "origin": meta.map(|m| origin_label(&m.origin)),
            "description": meta.and_then(|m| m.description.clone()),
            "aliases": aliases,
            "required_vars": required_vars,
            "calls": calls,
            "called_by": called_by,
            "outbound": outbound,
            "raw": raw,
            "composed": composed,
            "preview": preview_plan.text,
            "direct_tab": meta.and_then(|m| m.direct_tab),
        }));
    }

    let mut out = String::new();
    out.push_str(&format!(
        "{}  {}  {}\n",
        app.style.bold(&canonical),
        app.style.dim(def.scope.name()),
        def.match_mode
    ));
    if let Some(meta) = meta {
        out.push_str(&format!("layer: {}\n", origin_label(&meta.origin)));
        if let Some(description) = &meta.description {
            out.push_str(&format!("description: {description}\n"));
        }
    }
    out.push_str(&format!("match: {}\n", def.match_mode));
    out.push_str(&format!(
        "aliases: {}\n",
        if aliases.is_empty() {
            "—".into()
        } else {
            aliases.join(", ")
        }
    ));
    out.push_str(&format!(
        "required_vars: {}\n",
        if required_vars.is_empty() {
            "—".into()
        } else {
            required_vars.join(", ")
        }
    ));
    out.push('\n');
    out.push_str(&format!("{}\n", app.style.dim("CALLS")));
    if outbound.is_empty() {
        out.push_str(&format!("  {}\n", app.style.dim("(none)")));
    } else {
        for target in &outbound {
            out.push_str(&format!("  → {target}\n"));
        }
    }
    out.push('\n');
    out.push_str(&format!("{}\n", app.style.dim("CALLED BY")));
    if called_by.is_empty() {
        out.push_str(&format!("  {}\n", app.style.dim("(none)")));
    } else {
        for caller in &called_by {
            out.push_str(&format!("  ← {caller}\n"));
        }
    }
    out.push('\n');
    out.push_str(&format!("{}\n", app.style.dim("RAW")));
    out.push_str(&app.style.highlight_template(&raw, false));
    out.push('\n');
    out.push('\n');
    out.push_str(&format!("{}\n", app.style.dim("COMPOSED")));
    out.push_str(&app.style.highlight_template(&composed, false));
    out.push('\n');
    out.push('\n');
    out.push_str(&format!("{}\n", app.style.dim("PREVIEW")));
    out.push_str(&app.style.highlight_template(&preview_plan.text, false));
    out.push('\n');
    app.emit_text(&out);
    Ok(EXIT_OK)
}

fn expand(app: &App, args: ExpandArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), None)?;
    let (canonical, matched_spelling) = resolve_expand_trigger(&loaded, &args.trigger)?;
    let template = loaded
        .composed
        .templates
        .get(&matched_spelling)
        .or_else(|| loaded.composed.templates.get(&canonical))
        .cloned()
        .ok_or_else(|| {
            CliError::new(
                EXIT_USAGE,
                "not_found",
                format!("trigger {canonical:?} not found"),
            )
        })?;
    let vars = parse_vars(&args.vars);
    let filled = apply_snippet_args(&template, &args.args);
    let substituted = substitute_snippet_variables(&filled, &vars);
    let plan = plan_rich_snippet_expansion(&substituted, "", false, OffsetEncoding::Scalar);

    if args.copy {
        copy_to_clipboard(&plan.text)?;
    }

    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "expand",
            "trigger": canonical,
            "query": args.trigger,
            "text": plan.text,
            "stops": plan.stops,
            "exit": plan.exit,
            "copied": args.copy,
        }));
    }

    app.emit_raw(&plan.text);
    Ok(EXIT_OK)
}

fn render(app: &App, args: RenderArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), None)?;
    let vars = parse_vars(&args.vars);
    let mut source = String::new();
    if args.files.is_empty() {
        io::stdin().read_to_string(&mut source)?;
    } else {
        for (i, path) in args.files.iter().enumerate() {
            if i > 0 && !source.ends_with('\n') {
                source.push('\n');
            }
            source.push_str(&fs::read_to_string(path).map_err(|source_err| {
                CliError::new(
                    EXIT_USAGE,
                    "io",
                    format!("failed to read {}: {source_err}", path.display()),
                )
            })?);
        }
    }
    let expanded = expand_document_calls(&source, &loaded.composed, &vars);
    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "render",
            "text": expanded,
        }));
    }
    app.emit_raw(&expanded);
    Ok(EXIT_OK)
}

fn add(app: &App, args: AddArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let loaded = app.load(None, None)?;
    let body = read_body_arg(args.body.as_deref())?;
    let scope = parse_scope(args.scope.as_deref());
    let match_mode = parse_match(args.match_mode);
    let spec = build_spec(
        body,
        match_mode,
        args.no_capitalize,
        args.description.clone(),
    );
    let plan = plan_upsert_file(
        &path,
        loaded.project_overlay.as_ref(),
        &scope,
        &args.trigger,
        &spec,
        &UpsertOptions {
            force: args.force,
            strict_missing_targets: false,
        },
    )?;
    apply_plan(
        app,
        &plan,
        args.dry_run,
        args.expected_digest.as_deref(),
        json!({"command": "add", "trigger": args.trigger, "scope": scope.name()}),
    )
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

fn edit(app: &App, args: EditArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let scope = parse_scope(args.scope.as_deref());
    let mut last_error: Option<String> = None;
    for _ in 0..5 {
        let loaded = app.load(None, None)?;
        let spec = loaded
            .config
            .section(&scope)
            .and_then(|entries| entries.get(&args.trigger))
            .cloned()
            .ok_or_else(|| {
                CliError::new(
                    EXIT_USAGE,
                    "not_found",
                    format!("snippet {:?} not found in {scope}", args.trigger),
                )
            })?;
        if let Some(err) = &last_error {
            if io::stdin().is_terminal() && io::stderr().is_terminal() {
                eprintln!("validation failed: {err}");
                eprintln!("re-opening editor; fix the template and save");
            } else {
                return Err(CliError::new(EXIT_VALIDATION, "validation", err.clone()));
            }
        }
        let edited = read_editor_buffer(spec.body())?;
        let updated = spec.with_body(edited);
        match plan_upsert_file(
            &path,
            loaded.project_overlay.as_ref(),
            &scope,
            &args.trigger,
            &updated,
            &UpsertOptions {
                force: true,
                strict_missing_targets: false,
            },
        ) {
            Ok(plan) => {
                return apply_plan(
                    app,
                    &plan,
                    args.dry_run,
                    None,
                    json!({"command": "edit", "trigger": args.trigger, "scope": scope.name()}),
                );
            }
            Err(err) => last_error = Some(err.to_string()),
        }
    }
    Err(CliError::new(
        EXIT_VALIDATION,
        "validation",
        last_error.unwrap_or_else(|| "edit validation failed".into()),
    ))
}

fn rm(app: &App, args: RmArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let loaded = app.load(None, None)?;
    let scope = parse_scope(args.scope.as_deref());
    let plan = plan_remove_file(
        &path,
        loaded.project_overlay.as_ref(),
        &scope,
        &args.trigger,
        &RemoveOptions { force: args.force },
    )?;
    apply_plan(
        app,
        &plan,
        args.dry_run,
        None,
        json!({"command": "rm", "trigger": args.trigger, "scope": scope.name()}),
    )
}

fn mv(app: &App, args: MvArgs) -> Result<i32, CliError> {
    let path = app.resolved_config_path()?;
    let loaded = app.load(None, None)?;
    let from_scope = parse_scope(args.from_scope.as_deref());
    let to_scope = parse_scope(args.to_scope.as_deref());
    let plan = plan_move_file(
        &path,
        loaded.project_overlay.as_ref(),
        &from_scope,
        &args.old,
        &to_scope,
        &args.new,
        &MoveOptions { force: false },
    )?;
    apply_plan(
        app,
        &plan,
        args.dry_run,
        None,
        json!({
            "command": "mv",
            "old": args.old,
            "new": args.new,
            "from_scope": from_scope.name(),
            "to_scope": to_scope.name(),
        }),
    )
}

fn check(app: &App, args: CheckArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), args.profile)?;
    let diagnostics = if args.scope.is_none() && args.profile.is_none() {
        loaded.all_diagnostics.clone()
    } else {
        loaded.composed.diagnostics.clone()
    };
    let (errors, warnings) = partition_diagnostics(&diagnostics, args.strict);
    let omitted = loaded
        .profile_report
        .as_ref()
        .map(|report| {
            report
                .omitted
                .iter()
                .map(|entry| {
                    json!({
                        "trigger": entry.trigger,
                        "scope": entry.scope.name(),
                        "reason": format!("{:?}", entry.reason).to_ascii_lowercase(),
                        "detail": entry.detail,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let ok = errors.is_empty();
    let exit = if ok { EXIT_OK } else { EXIT_VALIDATION };

    if app.json {
        let payload = json!({
            "ok": ok,
            "command": "check",
            "strict": args.strict,
            "errors": diagnostics_json(&errors),
            "warnings": diagnostics_json(&warnings),
            "profile_report": loaded.profile_report,
            "omitted": omitted,
        });
        app.emit_json(&payload)?;
        return Ok(exit);
    }

    if let Some(report) = &loaded.profile_report {
        println!(
            "profile capture: {} included, {} omitted (of {} candidates)",
            report.included_count,
            report.omitted.len(),
            report.total_candidates
        );
        for entry in &report.omitted {
            println!(
                "  {}  {}  {}",
                app.style.bold(&entry.trigger),
                app.style
                    .dim(&format!("{:?}", entry.reason).to_ascii_lowercase()),
                entry.detail
            );
        }
    }
    if errors.is_empty() && warnings.is_empty() {
        println!("ok");
    } else {
        for diag in &errors {
            eprintln!("error: {} ({})", diag.message, diag.code);
        }
        for diag in &warnings {
            eprintln!("warning: {} ({})", diag.message, diag.code);
        }
    }
    Ok(exit)
}

fn partition_diagnostics(
    diagnostics: &[SnippetDiagnostic],
    strict: bool,
) -> (Vec<SnippetDiagnostic>, Vec<SnippetDiagnostic>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for diag in diagnostics {
        let is_error = matches!(
            diag.code.as_str(),
            "invalid_trigger" | "scope_violation" | "direct_cycle" | "indirect_cycle"
        ) || (strict && diag.code == "missing_target")
            || (strict && diag.code == "unguarded_variable");
        if is_error {
            errors.push(diag.clone());
        } else {
            warnings.push(diag.clone());
        }
    }
    (errors, warnings)
}

fn diagnostics_json(diagnostics: &[SnippetDiagnostic]) -> Vec<Value> {
    diagnostics
        .iter()
        .map(|diag| {
            json!({
                "code": diag.code,
                "message": diag.message,
                "trigger": diag.trigger,
                "target": diag.target,
                "cycle": diag.cycle,
            })
        })
        .collect()
}

fn graph(app: &App, args: GraphArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), None)?;
    let mut nodes: BTreeSet<String> = loaded.composed.definitions.keys().cloned().collect();
    let mut edges: Vec<(String, String)> = Vec::new();
    for (source, targets) in &loaded.composed.outbound {
        for target in targets {
            edges.push((source.clone(), target.clone()));
            nodes.insert(source.clone());
            nodes.insert(target.clone());
        }
    }
    edges.sort();
    edges.dedup();

    if let Some(query) = &args.trigger {
        let canonical = resolve_trigger(&loaded, query)?;
        let mut keep = BTreeSet::from([canonical.clone()]);
        keep.extend(
            loaded
                .composed
                .outbound
                .get(&canonical)
                .into_iter()
                .flatten()
                .cloned(),
        );
        keep.extend(
            loaded
                .composed
                .inbound
                .get(&canonical)
                .into_iter()
                .flatten()
                .cloned(),
        );
        nodes.retain(|node| keep.contains(node));
        edges.retain(|(from, to)| keep.contains(from) && keep.contains(to));
    }

    let json_doc = json!({
        "ok": true,
        "command": "graph",
        "nodes": nodes.iter().cloned().collect::<Vec<_>>(),
        "edges": edges.iter().map(|(from, to)| json!({"from": from, "to": to})).collect::<Vec<_>>(),
    });

    if app.json || args.format == GraphFormat::Json {
        return app.emit_json(&json_doc);
    }

    match args.format {
        GraphFormat::Ascii => {
            app.emit_text(&render_ascii_graph(&nodes, &edges, app));
        }
        GraphFormat::Mermaid => {
            app.emit_text(&render_mermaid_graph(&nodes, &edges));
        }
        GraphFormat::Json => unreachable!(),
    }
    Ok(EXIT_OK)
}

fn render_ascii_graph(nodes: &BTreeSet<String>, edges: &[(String, String)], app: &App) -> String {
    let mut out = String::new();
    let mut by_source: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (from, to) in edges {
        by_source.entry(from.clone()).or_default().push(to.clone());
    }
    for node in nodes {
        out.push_str(&app.style.bold(node));
        out.push('\n');
        if let Some(targets) = by_source.get(node) {
            for (i, target) in targets.iter().enumerate() {
                let branch = if i + 1 == targets.len() {
                    "└─"
                } else {
                    "├─"
                };
                out.push_str(&format!("  {branch} {target}\n"));
            }
        }
    }
    if out.is_empty() {
        out.push_str("(none)\n");
    }
    out
}

fn render_mermaid_graph(nodes: &BTreeSet<String>, edges: &[(String, String)]) -> String {
    let mut ids = BTreeMap::new();
    let mut out = String::from("flowchart LR\n");
    for (i, node) in nodes.iter().enumerate() {
        let id = format!("n{i}");
        ids.insert(node.clone(), id.clone());
        let label = node.replace('"', "#quot;");
        out.push_str(&format!("  {id}[\"{label}\"]\n"));
    }
    for (from, to) in edges {
        if let (Some(a), Some(b)) = (ids.get(from), ids.get(to)) {
            out.push_str(&format!("  {a} --> {b}\n"));
        }
    }
    out
}

fn export(app: &App, args: ExportArgs) -> Result<i32, CliError> {
    let loaded = app.load(args.scope.clone(), args.profile)?;
    let vars = BTreeMap::new();
    let text = match args.format {
        ExportFormat::Json => export_json_pretty(&loaded, args.offsets.into(), &vars)?,
        ExportFormat::Vscode => {
            let options = VsCodeExportOptions {
                scope: args.vscode_scope.clone(),
                exclude: parse_csv_list(&args.exclude).into_iter().collect(),
                include_suffix: args.include_suffix,
            };
            export_vscode_with_options(&loaded, &vars, &options)?
        }
        ExportFormat::Markdown => {
            let mut md = export_markdown(&loaded, &vars);
            if !md.ends_with('\n') {
                md.push('\n');
            }
            md
        }
    };

    if let Some(path) = &args.output {
        write_text_atomic(path, &text)?;
        if app.json {
            return app.emit_json(&json!({
                "ok": true,
                "command": "export",
                "format": format!("{:?}", args.format).to_ascii_lowercase(),
                "output": path,
                "bytes": text.len(),
            }));
        }
        eprintln!("wrote {}", path.display());
        return Ok(EXIT_OK);
    }

    if app.json && args.format != ExportFormat::Json && args.format != ExportFormat::Vscode {
        return app.emit_json(&json!({
            "ok": true,
            "command": "export",
            "format": "markdown",
            "markdown": text,
        }));
    }
    if app.json && args.format == ExportFormat::Json {
        // Already pretty JSON from the exporter.
        print!("{text}");
        return Ok(EXIT_OK);
    }
    app.emit_raw(&text);
    Ok(EXIT_OK)
}

fn migrate(app: &App, args: MigrateArgs) -> Result<i32, CliError> {
    let options = MigrateOptions {
        sase_overrides: parse_csv_list(&args.sase).into_iter().collect(),
        global_overrides: parse_csv_list(&args.global).into_iter().collect(),
        add_em_dash: args.add_em_dash,
        include_zero_input_macros: args.include_zero_input_macros,
        chezmoi: false,
    };
    let report = migrate_sase_file(&args.from_sase, &options)
        .map_err(|err| CliError::new(EXIT_USAGE, "migrate", err.to_string()))?;
    let dest = match &args.output {
        Some(path) => path.clone(),
        None => app.resolved_config_path()?,
    };

    if app.json {
        let payload = json!({
            "ok": true,
            "command": "migrate",
            "dry_run": args.dry_run,
            "output": dest,
            "global_count": report.global_entries.len(),
            "scoped_count": report.scoped_entries.len(),
            "skipped": report.skipped_entries,
            "global_entries": report.global_entries,
            "scoped_entries": report.scoped_entries,
            "diagnostics": report.diagnostics,
            "yaml": report.yaml_text,
        });
        if args.dry_run {
            return app.emit_json(&payload);
        }
        write_text_atomic(&dest, &report.yaml_text)?;
        return app.emit_json(&payload);
    }

    if args.dry_run {
        app.emit_raw(&report.yaml_text);
        eprintln!(
            "migrate dry-run: {} global, {} scoped, {} skipped",
            report.global_entries.len(),
            report.scoped_entries.len(),
            report.skipped_entries.len()
        );
        return Ok(EXIT_OK);
    }
    write_text_atomic(&dest, &report.yaml_text)?;
    eprintln!(
        "wrote {} ({} global, {} scoped, {} skipped)",
        dest.display(),
        report.global_entries.len(),
        report.scoped_entries.len(),
        report.skipped_entries.len()
    );
    Ok(EXIT_OK)
}

fn init(app: &App, args: InitArgs) -> Result<i32, CliError> {
    let path = match args.path {
        Some(path) => path,
        None => app.resolved_config_path()?,
    };
    if path.exists() && !args.force {
        return Err(CliError::new(
            EXIT_VALIDATION,
            "exists",
            format!(
                "{} already exists; pass --force to overwrite",
                path.display()
            ),
        ));
    }
    let yaml = render_config_yaml(&starter_config());
    write_text_atomic(&path, &yaml)?;
    let digest = content_digest(yaml.as_bytes());
    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "init",
            "path": path,
            "digest": digest,
        }));
    }
    eprintln!("wrote {}", path.display());
    Ok(EXIT_OK)
}

fn starter_config() -> ConfigFile {
    let mut snippets = BTreeMap::new();
    snippets.insert(
        "--".into(),
        SnippetSpec::Detailed(SnippetDetails {
            body: "—".into(),
            match_mode: MatchMode::Suffix,
            capitalize: Some(false),
            description: Some("Em dash".into()),
            direct_tab: None,
        }),
    );
    snippets.insert("eg".into(), SnippetSpec::Short("#[fe]".into()));
    snippets.insert("fe".into(), SnippetSpec::Short("for example".into()));
    snippets.insert("greet".into(), SnippetSpec::Short("hello $1".into()));
    snippets.insert("ie".into(), SnippetSpec::Short("that is".into()));
    ConfigFile {
        version: CONFIG_SCHEMA_VERSION,
        settings: Default::default(),
        snippets,
        scopes: BTreeMap::new(),
    }
}

fn doctor(app: &App) -> Result<i32, CliError> {
    let resolved = resolve_config_path(app.config.as_deref())?;
    let exists = resolved.path.is_file();
    let mut checks = Vec::new();
    let mut ok = true;

    checks.push(json!({
        "name": "config_path",
        "ok": true,
        "path": resolved.path,
        "source": format!("{:?}", resolved.source).to_ascii_lowercase(),
    }));
    if exists {
        match fs::read_to_string(&resolved.path) {
            Ok(text) => match ConfigFile::from_yaml_str(&text) {
                Ok(config) => {
                    let version_ok = config.version == CONFIG_SCHEMA_VERSION;
                    ok &= version_ok;
                    checks.push(json!({
                        "name": "schema_version",
                        "ok": version_ok,
                        "version": config.version,
                        "expected": CONFIG_SCHEMA_VERSION,
                    }));
                    let digest = content_digest(text.as_bytes());
                    checks.push(json!({
                        "name": "digest",
                        "ok": true,
                        "digest": digest,
                    }));
                    match resolve_write_target(&resolved.path, config.settings.chezmoi) {
                        Ok(target) => {
                            checks.push(json!({
                                "name": "chezmoi",
                                "ok": true,
                                "enabled": config.settings.chezmoi,
                                "via_chezmoi": target.via_chezmoi,
                                "write_path": target.write_path,
                                "apply_target": target.apply_target,
                            }));
                        }
                        Err(err) => {
                            ok = false;
                            checks.push(json!({
                                "name": "chezmoi",
                                "ok": false,
                                "detail": err.to_string(),
                            }));
                        }
                    }
                    let tab_mode = match config.settings.capture.tab_mode {
                        CaptureTabMode::All => "all",
                        CaptureTabMode::Allowlist => "allowlist",
                        CaptureTabMode::Off => "off",
                    };
                    checks.push(json!({
                        "name": "capture",
                        "ok": true,
                        "tab_mode": tab_mode,
                    }));
                    match app.load(None, None) {
                        Ok(loaded) => {
                            let (errors, warnings) =
                                partition_diagnostics(&loaded.all_diagnostics, false);
                            ok &= errors.is_empty();
                            checks.push(json!({
                                "name": "diagnostics",
                                "ok": errors.is_empty(),
                                "errors": errors.len(),
                                "warnings": warnings.len(),
                            }));
                        }
                        Err(err) => {
                            ok = false;
                            checks.push(json!({
                                "name": "load",
                                "ok": false,
                                "detail": err.to_string(),
                            }));
                        }
                    }
                }
                Err(err) => {
                    ok = false;
                    checks.push(json!({
                        "name": "parse",
                        "ok": false,
                        "detail": err.to_string(),
                    }));
                }
            },
            Err(err) => {
                ok = false;
                checks.push(json!({
                    "name": "read",
                    "ok": false,
                    "detail": err.to_string(),
                }));
            }
        }
    } else {
        ok = false;
        checks.push(json!({
            "name": "exists",
            "ok": false,
            "detail": "config file is missing; run snipstop init",
        }));
    }

    let chezmoi_bin = which("chezmoi");
    let bob_bin = which("bob");
    checks.push(json!({
        "name": "host_chezmoi",
        "ok": true,
        "present": chezmoi_bin.is_some(),
        "path": chezmoi_bin,
    }));
    checks.push(json!({
        "name": "host_bob",
        "ok": true,
        "present": bob_bin.is_some(),
        "path": bob_bin,
    }));

    let source_name = match resolved.source {
        ConfigPathSource::Explicit => "explicit",
        ConfigPathSource::EnvVar => "env",
        ConfigPathSource::XdgConfigHome => "xdg",
        ConfigPathSource::DefaultHome => "home",
    };

    if app.json {
        let payload = json!({
            "ok": ok,
            "command": "doctor",
            "version": env!("CARGO_PKG_VERSION"),
            "config_path": resolved.path,
            "config_source": source_name,
            "exists": exists,
            "checks": checks,
        });
        app.emit_json(&payload)?;
        return Ok(if ok { EXIT_OK } else { EXIT_VALIDATION });
    }

    println!("snipstop {}", env!("CARGO_PKG_VERSION"));
    println!("config: {} ({source_name})", resolved.path.display());
    for check in &checks {
        let name = check["name"].as_str().unwrap_or("check");
        let check_ok = check["ok"].as_bool().unwrap_or(false);
        let mark = if check_ok { "ok" } else { "FAIL" };
        println!("  {mark}  {name}  {}", summarize_check(check));
    }
    Ok(if ok { EXIT_OK } else { EXIT_VALIDATION })
}

fn summarize_check(check: &Value) -> String {
    if let Some(detail) = check["detail"].as_str() {
        return detail.to_string();
    }
    if let Some(path) = check["path"].as_str() {
        return path.to_string();
    }
    if let Some(version) = check["version"].as_u64() {
        return format!("version {version}");
    }
    if let Some(digest) = check["digest"].as_str() {
        return digest.to_string();
    }
    if let Some(tab_mode) = check["tab_mode"].as_str() {
        return format!("tab_mode={tab_mode}");
    }
    if check["enabled"].is_boolean() {
        return format!("enabled={} via={}", check["enabled"], check["via_chezmoi"]);
    }
    if let (Some(errors), Some(warnings)) = (check["errors"].as_u64(), check["warnings"].as_u64()) {
        return format!("{errors} errors, {warnings} warnings");
    }
    if let Some(present) = check["present"].as_bool() {
        return if present {
            "present".into()
        } else {
            "absent".into()
        };
    }
    String::new()
}

fn which(bin: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file().then(|| candidate.display().to_string())
    })
}

fn completions(app: &App, args: CompletionsArgs) -> Result<i32, CliError> {
    let mut cmd = Cli::command();
    let mut buf = Vec::new();
    generate(args.shell, &mut cmd, "snipstop", &mut buf);
    let script = String::from_utf8_lossy(&buf).into_owned();
    if app.json {
        return app.emit_json(&json!({
            "ok": true,
            "command": "completions",
            "shell": format!("{:?}", args.shell).to_ascii_lowercase(),
            "script": script,
        }));
    }
    print!("{script}");
    Ok(EXIT_OK)
}

fn write_text_atomic(path: &Path, text: &str) -> Result<(), CliError> {
    apply_text_atomically(path, text, None)
        .map(|_| ())
        .map_err(CliError::from)
}
