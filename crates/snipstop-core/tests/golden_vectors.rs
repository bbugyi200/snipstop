use std::collections::BTreeSet;

use serde::Deserialize;
use snipstop_core::catalog::{compose_catalog, MatchMode, SnippetDefinition};
use snipstop_core::session::{
    advance, apply_edit, expand_rich, plan_rich_snippet_expansion, retreat, OffsetEncoding,
    PlannedStop, SnippetSessionState,
};

#[derive(Deserialize)]
struct Vectors {
    schema_version: u32,
    expansion: Vec<ExpansionVector>,
    catalog: Vec<serde_json::Value>,
    #[serde(default)]
    session_traces: Vec<SessionTrace>,
}

#[derive(Deserialize)]
struct ExpansionVector {
    name: String,
    template: String,
    encoding: OffsetEncoding,
    text: String,
    stops: Vec<PlannedStop>,
    exit: usize,
}

#[derive(Deserialize)]
struct SessionTrace {
    name: String,
    steps: Vec<TraceStep>,
}

#[derive(Deserialize)]
struct TraceStep {
    action: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    encoding: Option<OffsetEncoding>,
    #[serde(default)]
    range_start: Option<usize>,
    #[serde(default)]
    range_end: Option<usize>,
    #[serde(default)]
    edit_start: Option<usize>,
    #[serde(default)]
    edit_end: Option<usize>,
    #[serde(default)]
    inserted_len: Option<usize>,
    expect: TraceExpect,
}

#[derive(Deserialize)]
struct TraceExpect {
    cursor: Option<usize>,
    active: bool,
    index: usize,
    current_offset: Option<usize>,
    current_length: Option<usize>,
    stop_count: usize,
}

#[test]
fn every_expansion_vector_matches_the_wire_contract() {
    let vectors: Vectors =
        serde_json::from_str(include_str!("../../../fixtures/golden_vectors.json")).unwrap();
    assert_eq!(vectors.schema_version, 1);
    for vector in vectors.expansion {
        let actual = plan_rich_snippet_expansion(&vector.template, "", false, vector.encoding);
        assert_eq!(actual.text, vector.text, "{}", vector.name);
        assert_eq!(actual.stops, vector.stops, "{}", vector.name);
        assert_eq!(actual.exit, vector.exit, "{}", vector.name);
        assert_eq!(actual.encoding, vector.encoding, "{}", vector.name);
    }
}

#[test]
fn every_session_trace_replays() {
    let vectors: Vectors =
        serde_json::from_str(include_str!("../../../fixtures/golden_vectors.json")).unwrap();
    assert!(
        vectors.session_traces.len() >= 2,
        "expected at least two session traces"
    );
    for trace in vectors.session_traces {
        let mut state = SnippetSessionState::empty();
        for (step_index, step) in trace.steps.iter().enumerate() {
            let context = format!("{} step {step_index} ({})", trace.name, step.action);
            let cursor = match step.action.as_str() {
                "expand_rich" => {
                    let template = step
                        .template
                        .as_ref()
                        .unwrap_or_else(|| panic!("{context}: expand_rich requires template"));
                    let encoding = step.encoding.unwrap_or(OffsetEncoding::Utf16);
                    let plan = plan_rich_snippet_expansion(template, "", false, encoding);
                    let range_start = step
                        .range_start
                        .unwrap_or_else(|| panic!("{context}: expand_rich requires range_start"));
                    let range_end = step
                        .range_end
                        .unwrap_or_else(|| panic!("{context}: expand_rich requires range_end"));
                    state = expand_rich(state, range_start, range_end, &plan);
                    if plan.stops.is_empty() {
                        None
                    } else {
                        state.stops.get(state.index).map(|stop| stop.offset)
                    }
                }
                "advance" => {
                    let (next, target) = advance(state);
                    state = next;
                    target
                }
                "exit" => {
                    let (next, target) = advance(state);
                    assert!(target.is_none(), "{context}: exit must not select a stop");
                    state = next;
                    target
                }
                "retreat" => {
                    let (next, target) = retreat(state);
                    state = next;
                    target
                }
                "cancel" => {
                    state = SnippetSessionState::empty();
                    None
                }
                "apply_edit" => {
                    let edit_start = step
                        .edit_start
                        .unwrap_or_else(|| panic!("{context}: apply_edit requires edit_start"));
                    let edit_end = step
                        .edit_end
                        .unwrap_or_else(|| panic!("{context}: apply_edit requires edit_end"));
                    let inserted_len = step
                        .inserted_len
                        .unwrap_or_else(|| panic!("{context}: apply_edit requires inserted_len"));
                    state = apply_edit(state, edit_start, edit_end, inserted_len);
                    None
                }
                other => panic!("{context}: unknown action {other}"),
            };
            assert_eq!(cursor, step.expect.cursor, "{context}: cursor");
            assert_eq!(state.is_active(), step.expect.active, "{context}: active");
            assert_eq!(
                state.stops.len(),
                step.expect.stop_count,
                "{context}: stop count"
            );
            if step.expect.active {
                assert_eq!(state.index, step.expect.index, "{context}: index");
                let current = state
                    .stops
                    .get(state.index)
                    .unwrap_or_else(|| panic!("{context}: expected a current stop"));
                assert_eq!(
                    Some(current.offset),
                    step.expect.current_offset,
                    "{context}: current offset"
                );
                assert_eq!(
                    Some(current.length),
                    step.expect.current_length,
                    "{context}: current length"
                );
            } else {
                assert_eq!(
                    state,
                    SnippetSessionState::empty(),
                    "{context}: final empty"
                );
                assert_eq!(
                    step.expect.current_offset, None,
                    "{context}: current offset"
                );
                assert_eq!(
                    step.expect.current_length, None,
                    "{context}: current length"
                );
            }
        }
        assert_eq!(
            state,
            SnippetSessionState::empty(),
            "{}: trace must end empty",
            trace.name
        );
    }
}

#[test]
fn every_catalog_vector_matches_composition_and_diagnostics() {
    let vectors: Vectors =
        serde_json::from_str(include_str!("../../../fixtures/golden_vectors.json")).unwrap();
    for vector in vectors.catalog {
        let name = vector["name"].as_str().unwrap();
        let definitions: Vec<SnippetDefinition> =
            serde_json::from_value(vector["definitions"].clone()).unwrap();
        let composed =
            compose_catalog(definitions, vector["capitalize_aliases"].as_bool().unwrap());
        let diagnostic_codes = composed
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect::<BTreeSet<_>>();
        let expected = vector["expected_diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(diagnostic_codes, expected, "{name}");
        if let Some(template) = vector
            .get("expected_template")
            .and_then(|value| value.as_str())
        {
            assert_eq!(composed.templates["outer"], template, "{name}");
        }
        if let Some(valid) = vector.get("suffix_valid").and_then(|value| value.as_bool()) {
            assert_eq!(composed.triggers["--"].valid, valid, "{name}");
            assert_eq!(
                composed.triggers["--"].valid,
                MatchMode::Suffix == composed.definitions["--"].match_mode
            );
            assert_eq!(
                composed.required_vars["global"]
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                vec!["project"]
            );
        }
    }
}

#[test]
fn scalar_compatibility_planner_keeps_legacy_offsets() {
    let plan = snipstop_core::session::plan_snippet_expansion("α $1", "", true);
    assert_eq!(plan.text, "α ");
    assert_eq!(plan.tabstop_offsets, vec![2, 2]);
}

#[test]
fn nested_sessions_navigate_and_keep_placeholder_selection_lengths() {
    let outer = plan_rich_snippet_expansion(
        "left ${1:outer} ${2:end}",
        "",
        false,
        OffsetEncoding::Scalar,
    );
    let state = expand_rich(
        SnippetSessionState::empty(),
        0,
        outer.text.chars().count(),
        &outer,
    );
    assert_eq!(state.stops[0].offset, 5);
    assert_eq!(state.stops[0].length, 5);

    let inner = plan_rich_snippet_expansion("x${1:inner}", "", false, OffsetEncoding::Scalar);
    let state = expand_rich(state, 5, 10, &inner);
    assert_eq!(state.stops.len(), 3);
    assert_eq!(state.stops[state.index].session, 1);
    let state = apply_edit(state, 8, 8, 2);
    assert_eq!(state.stops[state.index].offset, 6);
    assert_eq!(state.stops[state.index].length, 7);

    let (state, target) = retreat(state);
    assert_eq!(target, Some(5));
    let (state, target) = advance(state);
    assert_eq!(target, Some(6));
    let (state, target) = advance(state);
    assert_eq!(target, Some(13));
    let (state, target) = advance(state);
    assert_eq!(target, None);
    assert_eq!(state, SnippetSessionState::empty());
}

#[test]
fn unicode_offset_property_holds_for_deterministic_fuzz_inputs() {
    let alphabet = ["a", "α", "🧭", "👩‍💻", "e\u{301}", "🚀", " "];
    let encodings = [
        OffsetEncoding::Scalar,
        OffsetEncoding::Utf8,
        OffsetEncoding::Utf16,
    ];
    let mut state = 0x5eed_u64;
    for _ in 0..256 {
        let mut template = String::new();
        for _ in 0..24 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            template.push_str(alphabet[(state as usize) % alphabet.len()]);
        }
        template.push_str("${1:選択}$2");
        for encoding in encodings {
            let plan = plan_rich_snippet_expansion(&template, "", false, encoding);
            let limit = match encoding {
                OffsetEncoding::Scalar => plan.text.chars().count(),
                OffsetEncoding::Utf8 => plan.text.len(),
                OffsetEncoding::Utf16 => plan.text.encode_utf16().count(),
            };
            assert!(plan.exit <= limit);
            assert!(plan
                .stops
                .iter()
                .all(|stop| stop.location + stop.length <= limit));
        }
    }
}

#[test]
fn composition_caps_deep_and_amplifying_expansions() {
    use snipstop_core::catalog::compose_snippet_catalog;
    use std::collections::BTreeMap;

    let mut deep = BTreeMap::new();
    deep.insert("n0".to_string(), "end".to_string());
    for index in 1..=40 {
        deep.insert(format!("n{index}"), format!("#[n{}]", index - 1));
    }
    let deep_result = compose_snippet_catalog(&deep);
    assert!(deep_result.templates["n40"].len() <= 64 * 1024);

    let mut amplified = BTreeMap::new();
    amplified.insert("leaf".to_string(), "x".repeat(4096));
    let mut previous = "leaf".to_string();
    for index in 0..8 {
        let current = format!("level{index}");
        amplified.insert(current.clone(), format!("#[{previous}]#[{previous}]"));
        previous = current;
    }
    let amplified_result = compose_snippet_catalog(&amplified);
    assert!(amplified_result.templates[&previous].len() <= 64 * 1024);
}
