# Wire contract

The Capture JSON export is the versioned wire format between `snipstop`
and Bob Mac Capture. It is `schema_version: 1` and content-addressed by
a revision digest. Offsets are encoded per the requested `--offsets`
value.

## Document shape

`--offsets utf16` (the default for Capture) emits only the UTF-16 pair:

```json
{
  "schema_version": 1,
  "profile": "capture",
  "revision": "sha256:<hex>",
  "tab_mode": "all",
  "entries": [
    {
      "trigger": "fe",
      "canonical": "fe",
      "match": "word",
      "text": "for example",
      "stops_utf16": [],
      "exit_utf16": 11,
      "direct_tab": true,
      "description": null
    }
  ]
}
```

- `schema_version` is always `1`. Consumers must reject other versions.
- `profile` names the export profile (`capture` or the full catalog).
- `revision` is `sha256:<hex>` over the resolved catalog bytes.
- `tab_mode` echoes `settings.capture.tab_mode`.
- `entries` is sorted by trigger for deterministic diffs.
- Each entry emits only the field pair matching `--offsets`:
  `stops_utf16` + `exit_utf16` for `--offsets utf16`,
  `stops_utf8` + `exit_utf8` for `--offsets utf8`,
  `stops_scalar` + `exit_scalar` for `--offsets scalar`.
- Each stop is a `PlannedStop` object:
  `{ "index": 1, "location": 3, "length": 0 }`.
- `description` is nullable (`string | null`); omitted values serialize
  as `null`.

## Offset guarantees

UTF-16 offsets are scalar-verified against supplementary planes and ZWJ
sequences:

- `0 <= stop.location` for every stop.
- `stop.location + stop.length <= text.encode_utf16().count()`.
- `0 <= exit <= text.encode_utf16().count()`.
- Continuation-line indentation updates all three encodings identically.

`fixtures/golden_vectors.json` pins the encodings, including the
compass/arrow vector that distinguishes scalar `[2, 5, 6]`, UTF-16
`[3, 6, 7]`, and UTF-8 offsets, the ZWJ vector (`👩‍💻 $1 → $2.`), and
`session_traces` replay vectors.

For design background on UTF-16 alignment and session trace contracts,
see the
[UTF-16 golden vectors study](https://github.com/bbugyi200/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#cross-language-utf-16-golden-vectors).

## `direct_tab` fallback rules

- `match: suffix` entries (such as `--`) are direct-Tab eligible.
- Multi-character global word triggers are eligible when
  `tab_mode: all`, unless explicitly disabled per entry.
- Single-letter word triggers default to `direct_tab: false` unless the
  trigger appears in `settings.capture.allowlist`.
- Entries omitted by `--profile capture` (multiline, or non-empty
  transitive `required_vars`) never appear, so Capture needs no
  secondary filter. `check --profile capture` names each omission.

## Schema and config versions

- `snippets.yml` carries `version: 1` (`CONFIG_SCHEMA_VERSION`).
  Mismatches fail loads with a clear expected/found error.
- `schemas/snippets.schema.json` is generated from the live
  `schemars` output. `just schema` regenerates it; `just docs-check`
  (and CI) fails on drift.
- Session payloads carry their own `SNIPPET_SESSION_SCHEMA_VERSION`
  for editor handoff; it is independent of this wire version.
