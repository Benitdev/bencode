#!/usr/bin/env bash
# Builds BenCode for Windows and packages it as target/bundle/
# BenCode-x86_64.windows.zip: a `BenCode` folder with bencode.exe and a
# VERSION file, which is also the update the app installs (src/updater.rs).
# Runs on Windows, in Git Bash (the GitHub runner's `bash`).
#
#   packaging/windows/package.sh
#
# Environment (all optional):
#   BENCODE_UPDATE_PUBKEY   The release key's public half (minisign). Built
#                           into the app, which then updates itself. The
#                           archive is signed with the secret half where
#                           latest.json is written (release.yml's publish job).
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"
out=target/bundle
target=x86_64-pc-windows-msvc
arch=x86_64

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"

cargo build --release --locked --target "$target" --bin bencode

rm -rf "$out/windows"
mkdir -p "$out/windows/BenCode"
cp "target/$target/release/bencode.exe" "$out/windows/BenCode/"
printf '%s\n' "$version" >"$out/windows/BenCode/VERSION"

archive="BenCode-$arch.windows.zip"
rm -f "$out/$archive"
# 7-Zip ships on GitHub's Windows images; the zip holds the BenCode folder.
(cd "$out/windows" && 7z a -tzip -mx=9 "../$archive" BenCode >/dev/null)
(cd "$out" && sha256sum "$archive" >"$archive.sha256")
echo "Built $out/$archive ($version)"
