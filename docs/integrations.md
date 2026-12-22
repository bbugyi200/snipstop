# Integrations

`snipstop` is the shared source of truth; each consumer reads it in its
own format without changing the engine.

## SASE and `snipstop-core`

The Rust library `snipstop-core` exposes `authoring`, `catalog`, `chezmoi`,
`session`, `variables`, `lookup`, `config`, `yaml_edit`, `export`, and
`migrate` modules. Downstream Rust code depends on `snipstop-core` for composition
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

For why Capture consumes an out-of-process warm snapshot instead of
C-ABI linkage, see the
[shared engine and transport split study](https://github.com/bbugyi200/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#shared-engine-and-transport-split).

Capture can also save snippets. The export's `authoring` field says whether
the installed snipstop supports that, and
[Authoring replies](wire-contract.md#authoring-replies) describes the
commands and their JSON.

## Neovim LuaSnip and VS Code `.code-snippets`

```bash
snipstop export --format vscode \
  --vscode-scope markdown,yaml \
  --exclude greet \
  --output snippets.code-snippets
```

The VS Code exporter converts `$N` / `${N:default}`, escapes literal
`$` as `\$`, and emits valid `.code-snippets` JSON ready for VS Code
and Neovim `LuaSnip` (`from_vscode` / `load_standalone`). Each entry
may carry a `scope` string from `--vscode-scope` (comma-separated
tokens are trimmed; a blank value omits the field). `match: suffix`
triggers such as `--` → `—` are omitted unless `--include-suffix` is
set. `--exclude` drops a canonical trigger and its generated aliases,
or drops individual alias prefixes when those spellings are listed
alone. Repeated `$N` / `${N:default}` placeholders are single-visit:
the first copy stays a tabstop and later copies become escaped literal
text. An empty filtered catalog writes deterministic `{}` so a reload
clears deleted triggers. `--output` writes through an atomic
temp-file rename (parent directory created, sibling temp file, fsync,
rename, parent fsync) for every export format.

For design background on single-visit placeholders, scope metadata, and
atomic reloads, see the
[VS Code export study](https://github.com/bbugyi200/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#vs-code-export-for-luasnip).

## Shell completions

```bash
snipstop completions bash
snipstop completions zsh
snipstop completions fish
snipstop completions elvish
snipstop completions powershell
```

Package installs (Homebrew and distro packages) register a Zsh autoload
file, so Tab completion works after `compinit` with no extra setup.

For a binary-only install (`cargo install`, `~/.cargo/bin/snipstop`),
source the generated script after completion initialization:

```zsh
# ~/.zshrc, after `compinit`
if (( $+commands[snipstop] && ! $+_comps[snipstop] )); then
  source <(command snipstop completions zsh 2>/dev/null)
fi
```

The `$+_comps[snipstop]` guard skips regeneration when a package or
user handler is already bound.

Verify in a fresh shell:

```zsh
zsh -f
autoload -Uz compinit && compinit
source <(command snipstop completions zsh)
# Then type: snipstop <Tab>
```

## Terminal styling contract

Human output uses editorial hairline tables with semantic highlighting
(bold triggers, dim scope pills, warm amber `$1` tabstops, cyan
`#[call]` splices, magenta `#{var}` tokens, `↵` newline glyphs).
`--json` emits machine-readable JSON, `--no-color` and `NO_COLOR` strip
ANSI escapes, and piped non-TTY output stays plain. `expand` prints raw
text with no trailing newline.
