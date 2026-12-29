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
  "authoring": 1,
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
- `authoring` is the version of the [authoring replies](#authoring-replies)
  this snipstop gives. It is absent before snipstop could give them.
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
[UTF-16 golden vectors study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#cross-language-utf-16-golden-vectors).

## `direct_tab` fallback rules

- `match: suffix` entries (such as `--`) are direct-Tab eligible.
- Multi-character global word triggers are eligible when
  `tab_mode: all`, unless explicitly disabled per entry.
- Single-letter word triggers default to `direct_tab: false` unless the
  trigger appears in `settings.capture.allowlist`.
- Entries omitted by `--profile capture` (multiline, or non-empty
  transitive `required_vars`) never appear, so Capture needs no
  secondary filter. `check --profile capture` names each omission.

## Authoring replies

A form that saves snippets calls three commands with `--json`. It should
send text on stdin (`-`), so the text never shows in a process list.

| Command | Does |
| ------- | ---- |
| `escape -` | Converts plain text. Replies with `body`, the template, and `text`. Reads no catalog. |
| `add TRIGGER -` | Saves a new entry. `--dry-run` only checks it. |
| `edit TRIGGER --body -` | Replaces the text and keeps the other fields. `--dry-run` only checks it. |

Every reply to `add` and `edit --body`, dry or real, saved or refused, has
these fields:

```json
{
  "ok": true,
  "command": "add",
  "trigger": "price",
  "scope": "global",
  "dry_run": false,
  "read_path": "…",
  "write_path": "…",
  "via_chezmoi": true,
  "before_digest": "<hex>",
  "check": {
    "body": "pay \\$10",
    "text": "pay $10",
    "stops_utf16": [],
    "exit_utf16": 7,
    "field_count": 0,
    "capture": { "eligible": true, "reason": null, "direct_tab": true },
    "existing": [],
    "warnings": []
  },
  "state": {
    "source_saved": true,
    "chezmoi_applied": true,
    "apply_target": "…",
    "apply_error": null
  }
}
```

A reply is only this complete once the catalog and the text could be read.
Before that, for example on invalid YAML, it holds just `ok` and `error`.

- `before_digest` identifies the catalog the check ran against. Pass it to
  `--expected-digest` to save only if nothing has changed since.
- `check` describes the entry as if it were stored, even when it is
  refused. After a `literal_*` refusal it reads the text as a template.
  - `field_count` counts numbered stops, not the final exit.
  - `capture.reason` is `scoped`, `shadowed`, `multiline`, `required_vars`,
    `invalid_trigger`, `scope_violation`, or `cycle`.
  - `existing` lists stored entries that meet this trigger, its own scope
    first. Each has `trigger`, `canonical` (the one to edit), `scope`,
    `body`, `text`, and `via`: `trigger` for the same trigger, `alias` when
    the trigger is the capital form of `canonical`, and `capital` when the
    trigger's own capital form is already stored. An edit lists the entry
    itself as it was.
  - `warnings` never stop a save. `missing_target` names in `detail` a
    snippet the text calls that does not exist.
- `state` describes the files now. `source_saved` means the file at
  `write_path` holds the entry. `chezmoi_applied` means the deployed file
  does too. `apply_error` says why a saved source is not deployed.

A success adds `unchanged`, `after_digest`, and `diff`, and a real save adds
`written_digest`. `unchanged` is `true` when the entry was already stored,
in which case `--expected-digest` is not checked and only a missing apply is
finished. Once a save is live, the export's `revision` is `sha256:` plus
`written_digest`.

A refusal adds `error` with `kind`, a readable `message`, and, where one
name is at issue, `detail`:

| `error.kind` | Exit | `detail` |
| ------------ | ---- | -------- |
| `already_exists` | 1 | the trigger |
| `alias_conflict` | 1 | the trigger in the way |
| `empty_body` | 1 | |
| `invalid_trigger` | 1 | the trigger |
| `literal_call` | 1 | the call, such as `#[fu]` |
| `literal_unrepresentable` | 1 | |
| `literal_variable` | 1 | the variable, such as `#{project}` |
| `needs_variable` | 1 | variable names, comma-separated |
| `validation` | 1 | |
| `apply_failed` | 2 | |
| `chezmoi_missing` | 2 | |
| `not_found` | 2 | |
| `target_edited` | 2 | the deployed file |
| `conflict` | 3 | |

## Publishing replies

`publish --json` commits the catalog and pushes it, as
[Integrations](integrations.md#git-publishing-the-catalog) describes. It
replies with:

```json
{
  "ok": false,
  "command": "publish",
  "dry_run": false,
  "status": "held",
  "reason": "other_commits",
  "detail": "3 other commits are waiting to be pushed",
  "git_output": null,
  "destination": "someone/dotfiles",
  "repo_path": "…",
  "commit": "<hex>",
  "pushed": false,
  "triggers": ["price"],
  "other_triggers": [],
  "waiting_commit_count": 4,
  "other_commit_count": 3,
  "apply_error": null
}
```

- `status` is `published`, `held`, or `nothing_to_do`. Held exits `1`, and
  the other two exit `0`.
  - `published` with `--no-push` means committed, so `pushed` is `false`.
  - `nothing_to_do` means this machine knows of no catalog change that is
    not published yet.
- `reason` is `null` unless the run was held. `detail` is always one plain
  sentence, and `git_output` holds Git's own words after a failure.
- `destination` is `owner/name` on GitHub, and otherwise the host and path or
  a local path. It never holds credentials. It is `null` when the branch has
  no remote branch.
- `commit` is the newest commit of the catalog. It is `null` while the
  catalog has uncommitted changes, so it tells whether a held save is
  committed.
- `triggers` names the snippets that had uncommitted changes when the run
  started. With `--expect`, `other_triggers` names those of them that were
  not expected.
- `waiting_commit_count` counts the commits not pushed yet.
  `other_commit_count` counts those among them that hold anything besides
  the catalog.
- `apply_error` says why snippets that came from the remote are not in use on
  this machine yet. It does not change `status`.

| `reason` | Meaning |
| -------- | ------- |
| `repo_busy` | No branch is checked out, or another Git operation is unfinished. |
| `other_edits` | The catalog has changes besides the expected snippets. |
| `commit_failed` | `git commit` failed, usually in a hook. |
| `hook_added_files` | A hook put more files into the commit. |
| `no_upstream` | The branch has no remote branch. |
| `other_commits` | Commits that touch other files are waiting too. |
| `unreachable` | The remote could not be reached, or did not answer in time. |
| `remote_ahead` | The remote has newer commits, and files here are modified. |
| `rebase_conflict` | The waiting commits do not combine with the remote's newer ones. |
| `push_rejected` | The remote was reached and refused the push. |

A form that saves snippets can use it like this:

1. When the form opens, run `publish --dry-run` for `destination`. If
   `triggers` is not empty or the run is held, a save would not be published
   by itself.
2. After each save, run `publish --expect TRIGGER`, naming every snippet
   saved so far that is not published. Naming one that is committed already
   is fine.
3. To include more, name it to the user first. `--all --no-push` commits all
   edits in the catalog file and pushes nothing. `--all` also pushes every
   waiting commit.

Errors exit `2` with `ok` and `error` only. `error.kind` is `not_in_repo`,
`git_missing`, `git_failed`, `rebase_stuck`, or a kind that describes an
unreadable catalog.

## Schema and config versions

- `snippets.yml` carries `version: 1` (`CONFIG_SCHEMA_VERSION`).
  Mismatches fail loads with a clear expected/found error.
- `schemas/snippets.schema.json` is generated from the live
  `schemars` output. `just schema` regenerates it; `just docs-check`
  (and CI) fails on drift.
- Session payloads carry their own `SNIPPET_SESSION_SCHEMA_VERSION`
  for editor handoff; it is independent of this wire version.
