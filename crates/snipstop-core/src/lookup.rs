//! Deterministic trigger lookup with typo suggestions.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::catalog::ComposedCatalog;

const MAX_EDIT_DISTANCE: usize = 2;
const MAX_SUGGESTIONS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LookupKind {
    Exact,
    Alias,
    Prefix,
    Ambiguous,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupResult {
    pub query: String,
    pub kind: LookupKind,
    pub trigger: Option<String>,
    pub candidates: Vec<String>,
    pub suggestions: Vec<String>,
}

/// Resolve a trigger in exact, generated-alias, then prefix order. If those
/// fail, return up to three nearby triggers within edit distance two.
pub fn lookup_trigger(query: &str, catalog: &ComposedCatalog) -> LookupResult {
    if catalog.definitions.contains_key(query) {
        return result(
            query,
            LookupKind::Exact,
            Some(query.to_string()),
            vec![],
            vec![],
        );
    }
    if let Some(canonical) = catalog.alias_provenance.get(query) {
        return result(
            query,
            LookupKind::Alias,
            Some(canonical.clone()),
            vec![],
            vec![],
        );
    }

    let keys = catalog.templates.keys().cloned().collect::<Vec<_>>();
    let prefix = keys
        .iter()
        .filter(|key| key.starts_with(query))
        .cloned()
        .collect::<Vec<_>>();
    if prefix.len() == 1 {
        let matched = prefix[0].clone();
        let canonical = catalog
            .alias_provenance
            .get(&matched)
            .cloned()
            .unwrap_or(matched);
        return result(query, LookupKind::Prefix, Some(canonical), prefix, vec![]);
    }
    if prefix.len() > 1 {
        return result(query, LookupKind::Ambiguous, None, prefix, vec![]);
    }

    let names = catalog.definitions.keys().cloned().collect::<BTreeSet<_>>();
    let mut nearby = names
        .iter()
        .filter_map(|name| {
            let distance = bounded_edit_distance(query, name, MAX_EDIT_DISTANCE)?;
            Some((distance, name.clone()))
        })
        .collect::<Vec<_>>();
    nearby.sort();
    let suggestions = nearby
        .into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(_, name)| name)
        .collect();
    result(query, LookupKind::NotFound, None, vec![], suggestions)
}

fn result(
    query: &str,
    kind: LookupKind,
    trigger: Option<String>,
    candidates: Vec<String>,
    suggestions: Vec<String>,
) -> LookupResult {
    LookupResult {
        query: query.to_string(),
        kind,
        trigger,
        candidates,
        suggestions,
    }
}

fn bounded_edit_distance(left: &str, right: &str, limit: usize) -> Option<usize> {
    let left = left.chars().collect::<Vec<_>>();
    let right = right.chars().collect::<Vec<_>>();
    if left.len().abs_diff(right.len()) > limit {
        return None;
    }
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    let mut current = vec![0; right.len() + 1];
    for (i, a) in left.iter().enumerate() {
        current[0] = i + 1;
        let mut row_min = current[0];
        for (j, b) in right.iter().enumerate() {
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + usize::from(a != b));
            row_min = row_min.min(current[j + 1]);
        }
        if row_min > limit {
            return None;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    (previous[right.len()] <= limit).then_some(previous[right.len()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{compose_catalog, MatchMode, SnippetDefinition, SnippetScope};

    fn catalog() -> ComposedCatalog {
        compose_catalog(
            ["foo", "foobar", "foobaz", "beautiful", "--"]
                .into_iter()
                .map(|trigger| SnippetDefinition {
                    trigger: trigger.into(),
                    template: "text".into(),
                    scope: SnippetScope::Global,
                    match_mode: if trigger == "--" {
                        MatchMode::Suffix
                    } else {
                        MatchMode::Word
                    },
                    capitalize: None,
                }),
            true,
        )
    }

    #[test]
    fn exact_alias_unique_prefix_and_ambiguous_prefix_precedence() {
        let catalog = catalog();
        assert_eq!(lookup_trigger("foo", &catalog).kind, LookupKind::Exact);
        let alias = lookup_trigger("Foo", &catalog);
        assert_eq!(alias.kind, LookupKind::Alias);
        assert_eq!(alias.trigger.as_deref(), Some("foo"));
        let prefix = lookup_trigger("fooba", &catalog);
        assert_eq!(prefix.kind, LookupKind::Ambiguous);
        assert_eq!(prefix.candidates, vec!["foobar", "foobaz"]);
        let unique = lookup_trigger("beauti", &catalog);
        assert_eq!(unique.kind, LookupKind::Prefix);
        assert_eq!(unique.trigger.as_deref(), Some("beautiful"));
    }

    #[test]
    fn not_found_returns_at_most_three_bounded_suggestions() {
        let catalog = catalog();
        let result = lookup_trigger("fooo", &catalog);
        assert_eq!(result.kind, LookupKind::NotFound);
        assert!(result.suggestions.contains(&"foo".to_string()));
        assert!(result.suggestions.len() <= MAX_SUGGESTIONS);
        assert!(lookup_trigger("z".repeat(100).as_str(), &catalog)
            .suggestions
            .is_empty());
    }
}
