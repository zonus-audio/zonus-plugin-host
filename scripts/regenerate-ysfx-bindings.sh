#!/usr/bin/env bash
# Regenerates the committed ysfx bindings (crates/zonus-ysfx-sys/src/bindings.rs) with bindgen 0.73.
# Needs libclang (Xcode command-line tools on macOS; LIBCLANG_PATH overrides the lookup).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
if [[ -z "${LIBCLANG_PATH:-}" && "$(uname)" == Darwin ]]; then
    export LIBCLANG_PATH="$(dirname "$(xcrun --find clang)")/../lib"
fi
cargo run --quiet --manifest-path "$root/tools/regen-ysfx-bindings/Cargo.toml" -- "$root"
rustfmt --edition 2024 "$root/crates/zonus-ysfx-sys/src/bindings.rs"
