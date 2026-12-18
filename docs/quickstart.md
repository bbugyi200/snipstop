# Quickstart

This tutorial takes a fresh catalog from zero to a verified Capture export.
It uses only synthetic triggers (`fe`, `eg`, `greet`, `ie`, `--`).

## 1. Create the catalog

```bash
snipstop init
snipstop list
```

`init` writes `${XDG_CONFIG_HOME:-~/.config}/snipstop/snippets.yml` with a
small synthetic starter (`--` → `—`, `eg` → `#[fe]`, `fe`, `greet`, `ie`).
Pass `--force` to overwrite, or `--path PATH` to write elsewhere.

## 2. Add and inspect entries

```bash
snipstop add deploy "deploy $1 to $2"
snipstop add docs --scope sase --match word "team docs"
snipstop list docs
snipstop show deploy
snipstop show docs -s sase
```

Bodies accept `-` for stdin. `add` preserves comments and `# keep-sorted`
blocks, quotes YAML-ambiguous keys (`"--"`, `"no"`, `"yes"`), and prints a
unified diff with `--dry-run`. Concurrent edits are guarded by a SHA-256
digest: pass `--expected-digest SHA` and a mismatch exits `3`.

## 3. Expand and render

```bash
snipstop expand greet -- "Ada"
snipstop expand deploy -- staging east
snipstop render <<<"ship #[deploy(staging, east)] today"
snipstop expand greet -- "Ada" --var TEAM=core
```

`expand` prints raw text with no trailing newline. `--var KEY=VAL`
substitutes `#{KEY}`. `--copy` copies via the platform clipboard utility.

## 4. Validate and graph

```bash
snipstop check
snipstop check --profile capture
snipstop graph deploy
snipstop graph --format mermaid
```

`check` reports `invalid_trigger`, `missing_target`, direct/indirect cycles,
scope violations (global calling a named scope), and unguarded variables.
`--strict` treats every diagnostic as a failure. `graph` prints ASCII by
default, or `mermaid` / `json`.

## 5. Export

```bash
snipstop export --format json --offsets utf16 -o capture.json
snipstop export --profile capture --format json --offsets utf16 -o capture.json
snipstop export --format vscode -o snippets.code-snippets
snipstop export --format markdown -o snippets.md
```

See [Wire contract](wire-contract.md) for the `schema_version: 1` JSON
layout and [Scopes and profiles](scopes-and-profiles.md) for Capture
filtering.

## 6. Migrate and diagnose

```bash
snipstop migrate --from-sase /path/to/sase.yml --dry-run
snipstop doctor
snipstop completions bash >> ~/.bash_completion
```

`doctor` checks the resolved config path, schema version, content digest,
chezmoi redirection, and Capture settings. `completions` supports `bash`,
`zsh`, `fish`, `elvish`, and `powershell`. Every verb also accepts
`--json` and `--no-color`; see [CLI reference](cli-reference.md).
