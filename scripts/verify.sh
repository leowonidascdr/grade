#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

run() {
    printf '\n> %s\n' "$*"
    "$@"
}

if ! command -v cargo >/dev/null 2>&1; then
    printf '%s\n' 'Cargo indisponível. Instale a toolchain fixada no rust-toolchain.toml.' >&2
    exit 127
fi

run cargo fmt --all -- --check
run cargo check --workspace --all-targets --locked
run cargo clippy --workspace --all-targets --locked -- -D warnings
run cargo test --workspace --locked
run cargo deny check
