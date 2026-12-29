# snipstop

One composable snippet engine for the terminal,
[Neovim](https://sase.sh/reference/integrations/editor/#language-server "sase-macro-lsp"),
[Bob Mac Capture](https://bobs-org.github.io/reference/mac-capture/capture-panel/#snippets),
and [SASE](https://sase.sh/reference/tui/snippets/#snippets-1).

`snipstop` stores short text templates in a scoped YAML 1.2 catalog
(`snippets.yml`), expands `#[call]` composition, `$1` tabstops, and `#{var}`
variables deterministically, and exports the same catalog to Capture JSON,
VS Code `.code-snippets`, and Markdown. The library crate `snipstop-core`
holds the engine; the binary crate `snipstop` is the CLI.

```mermaid
flowchart LR
    Catalog["snippets.yml\n(version 1)"] --> Core["snipstop-core\ncatalog + session + lookup"]
    Core --> CLI["snipstop CLI\n16 verbs"]
    Core --> Capture["export --profile capture\nschema_version 1 JSON"]
    Core --> VSCode["export --format vscode\n.code-snippets"]
    Capture --> Bob["Bob Mac Capture"]
    VSCode --> Nvim["Neovim LuaSnip / VS Code"]
    SASE["legacy sase.yml"] --> Migrate["migrate --from-sase"]
    Migrate --> Catalog
```

## Install in 60 seconds

```bash
# Homebrew (once the tap formula lands)
brew install bbugyi200/homebrew-tap/snipstop

# Prebuilt binaries (also via cargo-binstall)
cargo binstall snipstop

# From source
cargo install snipstop

# Or download the archive for your platform from GitHub Releases.
```

## Quickstart

```bash
snipstop init
snipstop add greet "hello $1"
snipstop list
snipstop show greet
snipstop expand greet -- "Ada"
snipstop check
snipstop export --format json --offsets utf16 | head -c 400
```

Config resolution is explicit: `--config PATH`, then `$SNIPSTOP_CONFIG`,
then `${XDG_CONFIG_HOME:-~/.config}/snipstop/snippets.yml`.
`.snipstop.yml` project overlays load only with `--project-dir ROOT`.

Exit codes: `0` ok, `1` check/validation/refused-delete failure,
`2` usage/not-found/IO/parse error, `3` concurrent-write SHA-256 conflict.

## Docs

- [Quickstart](docs/quickstart.md)
- [Snippet syntax](docs/syntax.md)
- [Scopes and profiles](docs/scopes-and-profiles.md)
- [CLI reference](docs/cli-reference.md) (generated; do not edit by hand)
- [Integrations](docs/integrations.md)
- [Wire contract](docs/wire-contract.md)
- [Config schema](schemas/snippets.schema.json)
- [Golden vectors](fixtures/golden_vectors.json)
- Public background: the [Snipstop collection in the research index](https://github.com/bugyi-life/dev--research/blob/main/202612/public_repositories.md#bbugyi200snipstop) and the [shared snippet engine design study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md)

## Development

```bash
just check        # fmt + clippy + tests + docs-check + deny
just schema       # regenerate schemas/snippets.schema.json
just docs-gen     # regenerate docs/cli-reference.md
just docs-check   # assert generated files are drift-free
cargo package --list -p snipstop-core
cargo package --list -p snipstop
```
