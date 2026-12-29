# Snippet syntax

Templates compose from four pieces: literal text, `#[call]` splices,
`$N` tabstops, and `#{var}` variables. Triggers match in either `word`
or `suffix` mode.

## Calls: `#[trigger]`, `#[trigger(args)]`, `#[trigger:values]`

```text
eg      -> #[fe]
fe      -> for example
deploy  -> deploy $1 to $2
ship    -> ship #[deploy(staging, east)] today
```

Composition resolves recursively with a depth cap of 32 and a 64 KiB
output cap. Cycles are diagnostics, not hangs. Arguments bind to `$1`,
`$2`, … in the callee. `#[trigger:val]` passes one value.

Literal double underscores stay literal: `#[a__b]` resolves trigger
`a__b` and never rewrites `__` to `/`. Quoting and nested brackets are
preserved by the parser.

## Tabstops: `$N`, `${N:default}`, `$0`

```text
greet   -> hello $1
deploy  -> deploy ${1:host} to ${2:region}
done    -> finished $0
```

- `$N` and `${N:default}` mark editable stops; `\$` is a literal dollar.
- Inside `${N:…}`, escape `\\`, `\}`, and `\$`.
- A repeated `$1` is visited once per expansion pass. `export --format
  vscode` keeps the first `$N` / `${N:default}` as a VS Code tabstop
  and writes later copies as escaped literal text (`demo` →
  `${1:first} / ${1:second} / $1` exports as `${1:first} / second / `),
  matching Snipstop's single-visit stop order.
- `$0` is the exit stop. When no explicit `$0` precedes the end and the
  last numbered stop already ends at the exit, the trailing stop is
  coalesced away so Tab finishes cleanly with no dead keypress.
- Offsets are tracked per encoding (`scalar`, `utf8`, `utf16`); see
  [Wire contract](wire-contract.md). Emoji and ZWJ sequences keep
  `stops_utf16` inside the text bounds.

## Variables: `#{name}`

```text
report -> #{project} status $1
```

`#{name}` matches `[A-Za-z_][A-Za-z0-9_]*`. Substituted values escape
`$` so injected text never creates phantom tabstops. The catalog tracks
transitive `required_vars` across `#[call]` edges; `check` flags global
entries with non-empty requirements as `unguarded_variable`.

## Literal text

`add --literal` and `snipstop escape` turn plain text into a template that
expands to exactly that text. They escape each `$` and double the
backslashes directly before it, then expand the result and compare:

```text
pay $10     -> pay \$10
C:\$HOME    -> C:\\\$HOME
C:\dir      -> C:\dir
```

Calls and variables have no escape, so text holding one is refused instead
of stored as something else: `#[fu]` as `literal_call`, `#{project}` as
`literal_variable`. Text that only looks similar, such as `a#[fu]` or
`#{a b}`, is fine.

## Match modes

- `word`: the trigger matches `[A-Za-z0-9_]+` word tokens.
- `suffix`: the trigger matches non-empty non-whitespace punctuation
  (for example `--` → `—`). Control characters are rejected.

`--` ships in the starter catalog as a `suffix` entry with
`capitalize: false`.

## Capitalized aliases

Global `capitalize_aliases: true` generates an initial-capital alias for
letter-led triggers (`fe` also matches `Fe`). Per-entry
`capitalize: false` opts out; non-letter triggers such as `--` never get
aliases.

A stored `Fe` always wins over the alias of `fe`. So that neither
disappears by surprise, `add` refuses `Fe` while `fe` generates it, and
`fe` while `Fe` is stored, as `alias_conflict`. `--force` or
`--no-capitalize` gets past it. Only the same scope counts: a named scope
may override the global layer.

## Differences from VS Code snippets

- Composition is by trigger reference (`#[fe]`), not by snippet file.
- `$0` coalescing removes the redundant trailing stop.
- Variables are `#{name}` with transitive tracking, not VS Code
  `${name}` environment bindings.
- `export --format vscode` converts `$N` / `${N:default}` and escapes
  literal `$` as `\$` for LuaSnip and VS Code; see
  [Integrations](integrations.md).

For design background on visit-order `$0` coalescing and single-visit
exports, see the
[shared snippet engine design study](https://github.com/bugyi-life/dev--research/blob/main/202612/snipstop_shared_snippet_engine/snipstop_public_design.md#cross-language-utf-16-golden-vectors).
