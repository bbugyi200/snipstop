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
    repo_root = pathlib.Path(".").resolve()
    pages = [pathlib.Path("README.md"), *sorted(pathlib.Path("docs").glob("*.md"))]
    pattern = re.compile(r"\]\(([^)\s#]+)(#[^)]*)?\)")
    failures = []
    for path in pages:
        text = path.read_text()
        for match in pattern.finditer(text):
            target = match.group(1)
            if not target or target.startswith("#"):
                continue
            if target.startswith(("http://", "https://", "mailto:", "/")) or "://" in target:
                continue
            resolved = (path.parent / target).resolve()
            try:
                resolved.relative_to(repo_root)
            except ValueError:
                failures.append(f"{path}: link target {target} escapes the repo root")
                continue
            if not resolved.exists():
                failures.append(f"{path}: missing link target {target}")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        sys.exit(1)
    PY

deny:
    cargo deny check

check: fmt lint test docs-check deny
