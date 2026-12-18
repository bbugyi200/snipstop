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

check: fmt lint test
