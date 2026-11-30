#!/usr/bin/env bash
# Linux x86_64 release tarball: dist/hostflip-linux-x86_64.tar.gz.
# Contents, under hostflip-<version>/: hostflip, install.sh, 70-hostflip.rules, hostflip.png, LICENSE, README.md.
# Usage: scripts/package-linux.sh   (from anywhere; run on the x86_64 Linux build host)
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

[ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || { echo "Run on Linux x86_64." >&2; exit 1; }

version=$(awk '
	/^\[/ { section = $0; next }
	section == "[workspace.package]" && $1 == "version" { gsub(/"/, "", $3); print $3; exit }
' Cargo.toml)
[ -n "$version" ] || { echo "No [workspace.package] version in Cargo.toml." >&2; exit 1; }

# No builder paths in the binary. CARGO_ENCODED_RUSTFLAGS keeps a HOME with spaces intact.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"
cargo build --release --locked -p hostflip

target_dir=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
bin="$target_dir/release/hostflip"
reported=$("$bin" --version)
[ "$reported" = "hostflip $version" ] || { echo "Binary says '$reported', Cargo.toml says $version." >&2; exit 1; }
if strings "$bin" | grep -qF "$HOME"; then echo "Warning: the binary contains $HOME." >&2; fi

dist="$root/dist"
name="hostflip-$version"
stage="$dist/.stage-linux"
out="$dist/hostflip-linux-x86_64.tar.gz"
rm -rf "$stage"
mkdir -p "$stage/$name"
trap 'rm -rf "$stage"' EXIT

install -m755 "$bin" "$stage/$name/hostflip"
install -m755 packaging/linux/install.sh "$stage/$name/install.sh"
install -m644 packaging/linux/70-hostflip.rules "$stage/$name/70-hostflip.rules"
install -m644 packaging/icon/hostflip-256.png "$stage/$name/hostflip.png"
install -m644 LICENSE README.md "$stage/$name/"

# Reproducible archive: fixed order, owner and mtime (last commit time).
epoch=$(git log -1 --format=%ct 2>/dev/null || date +%s)
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" \
	-C "$stage" -cf - "$name" | gzip -9n >"$out.tmp"
mv "$out.tmp" "$out"

echo "$out"
tar -tvzf "$out"
(cd "$dist" && sha256sum "$(basename "$out")")
