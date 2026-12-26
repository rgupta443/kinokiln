#!/bin/bash
# Build the archive that install.sh downloads: the program, the engines, presets and skills.
# Packages the last commit, and prints where the archive and its checksum are.
set -euo pipefail
cd "$(dirname "$0")/.."

if [ -n "$(git status --porcelain)" ]; then
  echo "Commit or stash your changes first: the archive is made from the last commit." >&2
  exit 1
fi

# Keep this Mac's folder names out of the program.
export RUSTFLAGS="--remap-path-prefix=$PWD=/kinokiln --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo"
export MACOSX_DEPLOYMENT_TARGET=14.0
target=aarch64-apple-darwin
cargo build --release --locked --target "$target" --target-dir target/package >&2

name=kinokiln-macos-arm64
out=target/package/$name
rm -rf "$out" && mkdir -p "$out/bin"
cp "target/package/$target/release/kinokiln" "$out/bin/"
git archive HEAD README.md install.sh presets engines .claude/skills ':!engines/tests' | tar x -C "$out"
[ ! -f LICENSE ] || cp LICENSE "$out/"

if grep -aqF "$HOME" "$out/bin/kinokiln"; then
  echo "The program contains the path of your home folder." >&2
  exit 1
fi
tar czf "$out.tar.gz" -C target/package "$name"
(cd target/package && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
echo "$PWD/$out.tar.gz"
