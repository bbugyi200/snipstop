# Scopes and profiles

The catalog has one global layer plus named scope overlays. Profiles
filter the composed catalog for a specific consumer.

## Layers: `snippets` vs `scopes`

```yaml
version: 1
settings:
  capitalize_aliases: true
  chezmoi: false
  capture:
    tab_mode: all
    allowlist: []
snippets:
  fe: "for example"
scopes:
  sase:
    docs: "team docs"
```

- `snippets:` holds global entries shared across hosts.
- `scopes.<name>:` holds overlays such as `scopes.sase`.
- References only point downward: `Global` entries may never call a
  `Named(scope)` entry, directly or through an alias. `check` reports
  violations as `scope_violation`.
- `settings.capitalize_aliases` defaults to `true`.
- `settings.chezmoi` defaults to `false`; see below.
- `settings.capture.tab_mode` is `all`, `allowlist`, or `off`.

## Lookup and `--scope`

`--scope global` means the global layer for every verb, the same as leaving
`--scope` out.

`list`, `show`, `expand`, `render`, `graph`, and `export` accept
`-s/--scope SCOPE`. Lookup order is exact match, then generated alias,
then unique prefix, then up to three edit-distance suggestions.

`mv --from-scope A --to-scope B` moves an entry across scopes after
checking downward-only invariants; it rewrites inbound `#[old]` /
`#[Old]` call sites across global and scoped templates, preserving
arguments and casing.

## The Capture profile: `--profile capture`

`--profile capture` loads `snippets:` plus `scopes.capture` (when
present) and enforces consumer rules, returning a structured report of
every omitted entry and its reason:

- `single_line: true` — multiline templates are omitted.
- Entries with non-empty transitive `required_vars` are omitted.
- Single-letter `word` triggers default to `direct_tab: false` unless
  explicitly allowlisted; multi-character word and `suffix` triggers
  follow `settings.capture.tab_mode`.
- `tab_mode: all` enables prose-guarded direct Tab for eligible
  triggers; `allowlist` restricts it to suffix and allowlisted entries;
  `off` disables direct Tab (finder card only).

`check --profile capture` prints the Capture profile inclusion/omission
report (naming each omitted entry and reason) and exits `0` when the
filtered catalog has no validation errors (exiting `1` only on catalog
validation errors).

For design background on separating authoring scopes from surface
filtering, see the
[scoped YAML catalog study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#scoped-yaml-catalog-and-host-profiles).

## Project overlays: `--project-dir`

`.snipstop.yml` overlays load only when `--project-dir ROOT` is passed
explicitly. The CLI never auto-discovers project files from the working
directory.

## Chezmoi redirection: `settings.chezmoi`

When `settings.chezmoi` is `true` and the resolved config lives under
`$HOME` with a plain source file at
`~/.local/share/chezmoi/home/dot_config/...`, writes go to that source
file and run `chezmoi apply --force` on that one target. `.tmpl` sources are
refused with a clear error.

Nothing is written until the apply can succeed. First, snipstop:

- finds `chezmoi` on `PATH`, then in `/opt/homebrew/bin`, `/usr/local/bin`,
  `~/.local/bin`, and `~/.nix-profile/bin`, or stops with
  `chezmoi_missing`;
- compares the deployed file with the source. If they differ because the
  deployed file was edited by hand, or because chezmoi has no record of
  writing it, it stops with `target_edited`, so `--force` never discards
  somebody's edit. If the source is merely ahead, it goes on.

Each chezmoi call has no stdin and is killed after 10 seconds. Afterwards
the deployed file must equal the source. If the apply fails anyway, the
error is `apply_failed`, the source keeps the change, and running the same
command again finishes the job.
