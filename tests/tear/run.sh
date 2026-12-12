#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
# Cargo tracks changes to the Ripple modules outside the host crate.
cargo build --locked --manifest-path tests/tear/Cargo.toml
exec bunx @anomaly/tear@0.3.1 test tests/tear "$@"
