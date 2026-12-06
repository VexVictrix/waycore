#!/bin/sh
# Build the default policies as standalone WebAssembly components.
set -eu
repo="$(cd "$(dirname "$0")/.." && pwd)"
output="${1:-$repo/target/plugins}"
mkdir -p "$output"
output="$(cd "$output" && pwd)"

if ! command -v wasm-tools >/dev/null; then
    echo 'Missing wasm-tools. Install it with cargo install wasm-tools --locked.' >&2
    exit 1
fi

target="$repo/target/component-build"
stage="$(mktemp -d "$output/.build.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
for pair in floating:floating cascade:cascade deco-basic:decorator keybinds:keybinds; do
    name="${pair%%:*}"
    feature="${pair#*:}"
    "${CARGO:-cargo}" build --locked --release --manifest-path "$repo/Cargo.toml" \
        --target-dir "$target" --target wasm32-unknown-unknown \
        -p waycore-bundled-component --features "$feature"
    wasm-tools component new \
        "$target/wasm32-unknown-unknown/release/waycore_bundled_component.wasm" \
        -o "$stage/$name.wasm"
    wasm-tools validate "$stage/$name.wasm"
done

for name in floating cascade deco-basic keybinds; do
    mv "$stage/$name.wasm" "$output/$name.wasm"
done
