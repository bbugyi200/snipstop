# CLI reference

Generated from the `snipstop` clap command tree. Do not edit by hand.

## Exit codes

| Code | Meaning |
| ---- | ------- |
| `0` | Success |
| `1` | Check, validation, or refused-delete failure, or a held publish |
| `2` | Usage, not-found, I/O, or parse error |
| `3` | Concurrent-write SHA-256 digest conflict |

## `snipstop`

Compose and expand text snippets from the terminal

```
Usage: snipstop [OPTIONS] [COMMAND]
```

| Argument | Description |
| -------- | ----------- |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop add`

Add or overwrite a snippet

```
Usage: snipstop add [OPTIONS] <TRIGGER> [BODY]
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `body` | Snippet body; '-' reads stdin |
| `--scope <SCOPE>` | Named scope to add to ('global' or omitted for the shared catalog) |
| `--match <MATCH_MODE>` |  |
| `--no-capitalize` |  |
| `--description <DESCRIPTION>` |  |
| `--literal` | Treat BODY as plain text: escape it so it expands to exactly itself |
| `--force` | Replace a different entry, or accept a clash with another trigger's capital form |
| `--dry-run` | Check and preview without writing |
| `--expected-digest <SHA>` | Refuse (exit 3) unless the catalog still has this digest |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop check`

Validate the catalog

```
Usage: snipstop check [OPTIONS]
```

| Argument | Description |
| -------- | ----------- |
| `-s, --scope <SCOPE>` |  |
| `-p, --profile <PROFILE>` |  |
| `--strict` | Treat every diagnostic (including missing_target) as a failure |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop completions`

Generate shell completions

```
Usage: snipstop completions [OPTIONS] <SHELL>
```

| Argument | Description |
| -------- | ----------- |
| `shell` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop doctor`

Diagnose config, schema, and host integration

```
Usage: snipstop doctor [OPTIONS]
```

| Argument | Description |
| -------- | ----------- |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop edit`

Edit a snippet body in $VISUAL or $EDITOR, or replace it with --body

```
Usage: snipstop edit [OPTIONS] <TRIGGER>
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `--body <TEXT>` | New body, saved without opening an editor; '-' reads stdin |
| `--scope <SCOPE>` | Named scope to edit in ('global' or omitted for the shared catalog) |
| `--dry-run` | Check and preview without writing |
| `--expected-digest <SHA>` | Refuse (exit 3) unless the catalog still has this digest |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop escape`

Turn plain text into a template that expands to exactly that text

```
Usage: snipstop escape [OPTIONS] [TEXT]
```

| Argument | Description |
| -------- | ----------- |
| `text` | Plain text to convert; '-' or omitted reads stdin |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop expand`

Expand a trigger to stdout (no trailing newline)

```
Usage: snipstop expand [OPTIONS] <TRIGGER> [ARGS]...
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `args` | Positional arguments applied to $1, $2, … |
| `-s, --scope <SCOPE>` |  |
| `--var <KEY=VAL>` | Substitute #{KEY} with VAL |
| `--copy` | Copy expanded text to the clipboard |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop export`

Export Capture JSON, VS Code snippets, or Markdown

```
Usage: snipstop export [OPTIONS]
```

| Argument | Description |
| -------- | ----------- |
| `--format <FORMAT>` |  |
| `-s, --scope <SCOPE>` |  |
| `-p, --profile <PROFILE>` |  |
| `--offsets <OFFSETS>` |  |
| `-o, --output <PATH>` |  |
| `--vscode-scope <LANGS>` | Comma-separated language scopes emitted on VS Code `.code-snippets` entries |
| `--exclude <TRIGGERS>` | Triggers omitted from VS Code export (comma-separated or repeatable) |
| `--include-suffix` | Include `match: suffix` triggers in VS Code export |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop graph`

Print the snippet call graph

```
Usage: snipstop graph [OPTIONS] [TRIGGER]
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `-s, --scope <SCOPE>` |  |
| `--format <FORMAT>` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop help`

Print this message or the help of the given subcommand(s)

```
Usage: snipstop help [COMMAND]
```

#### `snipstop help add`

Add or overwrite a snippet

```
Usage: snipstop help add
```

#### `snipstop help check`

Validate the catalog

```
Usage: snipstop help check
```

#### `snipstop help completions`

Generate shell completions

```
Usage: snipstop help completions
```

#### `snipstop help doctor`

Diagnose config, schema, and host integration

```
Usage: snipstop help doctor
```

#### `snipstop help edit`

Edit a snippet body in $VISUAL or $EDITOR, or replace it with --body

```
Usage: snipstop help edit
```

#### `snipstop help escape`

Turn plain text into a template that expands to exactly that text

```
Usage: snipstop help escape
```

#### `snipstop help expand`

Expand a trigger to stdout (no trailing newline)

```
Usage: snipstop help expand
```

#### `snipstop help export`

Export Capture JSON, VS Code snippets, or Markdown

```
Usage: snipstop help export
```

#### `snipstop help graph`

Print the snippet call graph

```
Usage: snipstop help graph
```

#### `snipstop help help`

Print this message or the help of the given subcommand(s)

```
Usage: snipstop help help
```

#### `snipstop help init`

Write a synthetic starter catalog

```
Usage: snipstop help init
```

#### `snipstop help list`

List snippets, optionally filtered by query

```
Usage: snipstop help list
```

#### `snipstop help migrate`

Migrate a legacy sase.yml catalog

```
Usage: snipstop help migrate
```

#### `snipstop help mv`

Rename a trigger or move it across scopes

```
Usage: snipstop help mv
```

#### `snipstop help publish`

Commit the catalog file, and push it when nothing else would go along

```
Usage: snipstop help publish
```

#### `snipstop help render`

Expand inline #[trigger] / #[trigger(args)] calls

```
Usage: snipstop help render
```

#### `snipstop help rm`

Remove a snippet

```
Usage: snipstop help rm
```

#### `snipstop help show`

Show one snippet's raw, composed, and graph metadata

```
Usage: snipstop help show
```

### `snipstop init`

Write a synthetic starter catalog

```
Usage: snipstop init [OPTIONS]
```

| Argument | Description |
| -------- | ----------- |
| `--force` |  |
| `--path <PATH>` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop list`

List snippets, optionally filtered by query

```
Usage: snipstop list [OPTIONS] [QUERY]
```

| Argument | Description |
| -------- | ----------- |
| `query` | Substring matched against triggers (and aliases) |
| `-s, --scope <SCOPE>` | Named scope overlay to include |
| `-p, --profile <PROFILE>` | Host profile filter |
| `-d, --search-body` | Also match QUERY against snippet bodies |
| `--aliases` | Include generated initial-capital aliases |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop migrate`

Migrate a legacy sase.yml catalog

```
Usage: snipstop migrate [OPTIONS] --from-sase <PATH>
```

| Argument | Description |
| -------- | ----------- |
| `--from-sase <PATH>` | Path to a legacy sase.yml file |
| `--sase <TRIGGERS>` | Comma-separated triggers forced into scopes.sase |
| `--global <TRIGGERS>` | Comma-separated triggers forced into global snippets |
| `--add-em-dash` | Inject the `--` → `—` suffix trigger |
| `--include-zero-input-macros <INCLUDE_ZERO_INPUT_MACROS>` | Promote zero-input macros with snippet: (default true) |
| `-o, --output <PATH>` |  |
| `--dry-run` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop mv`

Rename a trigger or move it across scopes

```
Usage: snipstop mv [OPTIONS] <OLD> <NEW>
```

| Argument | Description |
| -------- | ----------- |
| `old` |  |
| `new` |  |
| `--from-scope <FROM_SCOPE>` |  |
| `--to-scope <TO_SCOPE>` |  |
| `--dry-run` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop publish`

Commit the catalog file, and push it when nothing else would go along

```
Usage: snipstop publish [OPTIONS]
```

| Argument | Description |
| -------- | ----------- |
| `--expect <TRIGGER>` | Hold if any other snippet has uncommitted changes (repeatable) |
| `--all` | Commit every edit in the catalog file and push every waiting commit |
| `--no-push` | Stop after the commit |
| `--dry-run` | Say what would happen, using only what this machine already knows |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop render`

Expand inline #[trigger] / #[trigger(args)] calls

```
Usage: snipstop render [OPTIONS] [FILES]...
```

| Argument | Description |
| -------- | ----------- |
| `files` | Files to expand (stdin when omitted) |
| `-s, --scope <SCOPE>` |  |
| `--var <KEY=VAL>` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop rm`

Remove a snippet

```
Usage: snipstop rm [OPTIONS] <TRIGGER>
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `--scope <SCOPE>` |  |
| `--force` |  |
| `--dry-run` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

### `snipstop show`

Show one snippet's raw, composed, and graph metadata

```
Usage: snipstop show [OPTIONS] <TRIGGER>
```

| Argument | Description |
| -------- | ----------- |
| `trigger` |  |
| `-s, --scope <SCOPE>` |  |
| `-c, --config <PATH>` | Path to snippets.yml (overrides $SNIPSTOP_CONFIG and XDG) |
| `--project-dir <ROOT>` | Opt-in project overlay root containing .snipstop.yml |
| `--no-color` | Disable ANSI color even on a TTY |
| `--json` | Emit machine-readable JSON |

