#!/bin/sh
# Lint, test and cross-build bose-bridge for the SoundTouch (ARMv7, static musl).
# Runs inside the container from ./Dockerfile.
set -eu

TARGET=armv7-unknown-linux-musleabi
OUT=dist/bose-bridge-armv7

cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --target "$TARGET"

mkdir -p dist
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/bose-bridge" "$OUT"

echo
file "$OUT"
ls -l "$OUT"
echo "qemu smoke test:"
qemu-arm "$OUT" --version
qemu-arm "$OUT" --check -c config/bose-bridge.yaml
