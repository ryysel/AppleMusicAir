#!/usr/bin/env bash
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TASK=build
TARGET=armv7-unknown-linux-musleabihf
while [ "$#" -gt 0 ]; do
  case "$1" in
    --zig) TASK=zigbuild ;;
    *) echo 'Usage: bash rust/build.sh [--zig]' >&2; exit 2 ;;
  esac
  shift
done
remap() {
  local from=$1
  if [ -d "$from" ]; then from=$(cd "$from" && pwd -P); fi
  export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$from=$2"
  export CFLAGS="${CFLAGS:-} -ffile-prefix-map=$from=$2"
}
remap "$HOME" /build/home
remap "$PWD" /build/workspace
remap "${CARGO_HOME:-$HOME/.cargo}" /build/cargo
remap "${RUSTUP_HOME:-$HOME/.rustup}" /build/rustup
remap "$ROOT" /build/app
exec cargo "$TASK" --locked --release --package applemusicair --target "$TARGET" --manifest-path "$ROOT/rust/Cargo.toml"
