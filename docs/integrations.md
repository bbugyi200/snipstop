# Integrations

`snipstop` is the shared source of truth; each consumer reads it in its
own format without changing the engine.

## SASE and `snipstop-core`

The Rust library `snipstop-core` exposes `authoring`, `catalog`, `chezmoi`,
`session`, `variables`, `lookup`, `config`, `yaml_edit`, `export`,
`publish`, and `migrate` modules. Downstream Rust code depends on `snipstop-core` for composition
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
[shared engine and transport split study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#shared-engine-and-transport-split).

Capture can also save snippets. The export's `authoring` field says whether
the installed snipstop supports that, and
[Authoring replies](wire-contract.md#authoring-replies) describes the
commands and their JSON.

## Git: publishing the catalog

If the catalog lives in a Git repository, such as your chezmoi source, one
command commits and pushes it:

```bash
snipstop add ctx "see $1 for context" && snipstop publish
```

It commits only the catalog file, as `chore: Add snippet ctx`. Your other
staged and unstaged work stays as it is. It pushes only if every waiting
commit touches nothing but the catalog, and it never forces a push.

When something else would go along, `publish` holds instead, exits `1`, and
says why. Nothing is lost, and running it again is always safe: it picks up
commits that are still waiting.

| Option | Does |
| ------ | ---- |
| `--dry-run` | Says what would happen, without changing files or using the network. |
| `--no-push` | Stops after the commit. |
| `--expect TRIGGER` | Holds if any other snippet has uncommitted changes. Repeat it for more. |
| `--all` | Commits every edit in the catalog file and pushes every waiting commit. |

- **What counts as a snippet edit.** `publish` makes the same changes to the
  last committed catalog with snipstop's own editor. If the result is not
  the same file byte for byte, such as after a new comment, it holds.
- **Newer commits on the remote.** With no tracked file modified, `publish`
  rebases the waiting commits onto them and pushes once more. On a conflict
  it undoes the rebase and holds. If the rebase brought new snippets,
  chezmoi applies the catalog again so they work here too.
- **Hooks** always run. If one adds other files to the commit, the push is
  held.
- **No prompts.** A missing password or key is a failure, not a question,
  and every Git call has a time limit.

A program can call `publish --json`. See
[Publishing replies](wire-contract.md#publishing-replies).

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
[VS Code export study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#vs-code-export-for-luasnip).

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
