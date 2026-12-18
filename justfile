default:
    @just --list

fmt:
    cargo fmt --all -- --check

fix:
    cargo fmt --all

lint:
    cargo clippy --workspace --all-targets -- -D warnings

test:
    cargo test --workspace

# Regenerate schemas/snippets.schema.json from the live schemars output.
schema:
    cargo run -q -p snipstop-core --example generate_schema > schemas/snippets.schema.json

# Regenerate docs/cli-reference.md from the clap command tree.
docs-gen:
    cargo run -q -p snipstop -- generate-cli-reference > docs/cli-reference.md

# Assert generated schema and CLI reference are drift-free and doc links resolve.
docs-check:
    #!/usr/bin/env bash
    set -euo pipefail
    tmp_schema="$(mktemp)"
    tmp_cli="$(mktemp)"
    trap 'rm -f "$tmp_schema" "$tmp_cli"' EXIT
    cargo run -q -p snipstop-core --example generate_schema > "$tmp_schema"
    if ! diff -u schemas/snippets.schema.json "$tmp_schema"; then
      echo "schemas/snippets.schema.json is stale; run 'just schema'." >&2
      exit 1
    fi
    cargo run -q -p snipstop -- generate-cli-reference > "$tmp_cli"
    if ! diff -u docs/cli-reference.md "$tmp_cli"; then
      echo "docs/cli-reference.md is stale; run 'just docs-gen'." >&2
      exit 1
    fi
    python3 - <<'PY'
    import pathlib, re, sys
    root = pathlib.Path("docs")
    files = {p.name for p in root.glob("*.md")}
    pattern = re.compile(r"\]\(([^)#:]+\.md)(#[^)]*)?\)")
    failures = []
    for path in sorted(root.glob("*.md")):
        text = path.read_text()
        for match in pattern.finditer(text):
            target = match.group(1)
            if target.startswith("http"):
                continue
            name = pathlib.Path(target).name
            if name not in files:
                failures.append(f"{path.name}: missing link target {target}")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        sys.exit(1)
    PY

deny:
    cargo deny check

check: fmt lint test docs-check deny
