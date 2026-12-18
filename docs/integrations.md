# Integrations

`snipstop` is the shared source of truth; each consumer reads it in its
own format without changing the engine.

## SASE and `snipstop-core`

The Rust library `snipstop-core` exposes `catalog`, `session`,
`variables`, `lookup`, `config`, `yaml_edit`, `export`, and `migrate`
modules. Downstream Rust code depends on `snipstop-core` for composition
(`compose_catalog`), expansion planning (`plan_rich_snippet_expansion`
with `OffsetEncoding::{Scalar, Utf8, Utf16}`), and atomic edits
(`plan_upsert_file`, `plan_remove_file`, `plan_move_file` with
SHA-256 digest guards).

`snipstop migrate --from-sase sase.yml` deterministically converts a
legacy catalog:

- Parses `ace.snippets` plus zero-input `macros:` entries with
  `snippet:` (checking both `input:` and `inputs:`; parameterized macros
  are skipped as `parameterized_macro_overlay`).
- Classifies by structure only: transitive `required_vars`, Jinja
  `{%` / `{{`, SASE `%directive` or standalone `#macro` go to
  `scopes.sase`; plain entries stay global.
- `--sase TRIGGERS` / `--global TRIGGERS` force placement;
  `--add-em-dash` injects the `--` → `—` suffix trigger.
- Emits `snippets.yml` with the `$schema` header and `# keep-sorted`
  markers plus a structured `MigrationReport`.

## Bob Mac Capture: warm UTF-16 JSON snapshot

```bash
snipstop export --profile capture --format json --offsets utf16 -o capture.json
```

The export is a versioned `schema_version: 1` document with sorted
entries, `stops_utf16` / `exit_utf16` bounds, `direct_tab` flags, and a
`revision` digest (`sha256:<hex>`). Capture keeps a warm snapshot so the
macOS host stays pure Swift with no Rust FFI. See
[Wire contract](wire-contract.md) for field guarantees and fallback
rules.

## Neovim LuaSnip and VS Code `.code-snippets`

```bash
snipstop export --format vscode -o snippets.code-snippets
```

The VS Code exporter converts `$N` / `${N:default}`, escapes literal
`$` as `\$`, and emits valid `.code-snippets` JSON ready for VS Code
and Neovim `LuaSnip` (`from_vscode` loader).

## Shell completions

```bash
snipstop completions bash
snipstop completions zsh
snipstop completions fish
snipstop completions elvish
snipstop completions powershell
```

## Terminal styling contract

Human output uses editorial hairline tables with semantic highlighting
(bold triggers, dim scope pills, warm amber `$1` tabstops, cyan
`#[call]` splices, magenta `#{var}` tokens, `↵` newline glyphs).
`--json` emits machine-readable JSON, `--no-color` and `NO_COLOR` strip
ANSI escapes, and piped non-TTY output stays plain. `expand` prints raw
text with no trailing newline.
