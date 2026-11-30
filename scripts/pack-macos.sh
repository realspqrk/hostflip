#!/usr/bin/env bash
# macOS release: universal Hostflip.app, packed by Velopack (vpk 1.2.0) into dist/velopack-osx/:
# Hostflip-osx-Setup.pkg, Hostflip-osx-Portable.zip, Hostflip-<version>-osx-full.nupkg, releases.osx.json.
# Signs with the Developer ID Application/Installer identities in the login keychain (looked up by
# name), hardened runtime, notarizes with the notarytool keychain profile.
#
# Usage (on the Mac, in its GUI session so the keychain is unlocked):
#   scripts/pack-macos.sh             signed + notarized
#   scripts/pack-macos.sh --unsigned  dry run: same build and pack, no signing, no notarization
#
# Env: APPLE_TEAM_ID (default HCJ7D67RFZ), APPLE_KEYCHAIN_PROFILE (default spqrk-notarize),
#      VPK (default: vpk on PATH, else ~/.dotnet/tools/vpk).
# dist/velopack-osx/ is the Velopack output and local feed: earlier releases in it (vpk download
# github) give delta packages. The script never deletes it.
set -euo pipefail

unsigned=""
case "${1:-}" in
"") ;;
--unsigned) unsigned=1 ;;
*)
	sed -n '7,9p' "$0" >&2
	exit 2
	;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
[ "$(uname -s)" = Darwin ] || { echo "Run on macOS." >&2; exit 1; }

team=${APPLE_TEAM_ID:-HCJ7D67RFZ}
notary=${APPLE_KEYCHAIN_PROFILE:-spqrk-notarize}
vpk=${VPK:-$(command -v vpk || echo "$HOME/.dotnet/tools/vpk")}
case $("$vpk" -h 2>&1) in *"Velopack CLI 1.2.0"*) ;; *) echo "Need vpk 1.2.0 ($vpk)." >&2; exit 1 ;; esac

version=$(awk '
	/^\[/ { section = $0; next }
	section == "[workspace.package]" && $1 == "version" { gsub(/"/, "", $3); print $3; exit }
' Cargo.toml)
[ -n "$version" ] || { echo "No [workspace.package] version in Cargo.toml." >&2; exit 1; }
bundle_version=${version%%-*} # CFBundle*Version must be numeric

identity() { # $1 = "Developer ID Application" | "Developer ID Installer", $2 = find-identity policy args
	local kind=$1 found count
	shift
	found=$(security find-identity -v "$@" | sed -n "s/.*\"\\($kind: .*($team)\\)\".*/\\1/p" | sort -u)
	count=$(printf '%s' "$found" | grep -c . || true)
	[ "$count" = 1 ] || { echo "Expected one '$kind: ... ($team)' identity, found $count." >&2; return 1; }
	printf '%s\n' "$found"
}
sign_args=()
if [ -z "$unsigned" ]; then
	app_identity=$(identity "Developer ID Application" -p codesigning)
	installer_identity=$(identity "Developer ID Installer")
	sign_args=(--signAppIdentity "$app_identity" --signInstallIdentity "$installer_identity"
		--signEntitlements packaging/macos/hostflip.entitlements --notaryProfile "$notary")
	echo "Signing as: $app_identity / $installer_identity, notary profile $notary"
fi

# Universal binary. The deployment target matches LSMinimumSystemVersion (also for hidapi's C code).
export MACOSX_DEPLOYMENT_TARGET=13.0
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=~"
target_dir=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
for t in aarch64-apple-darwin x86_64-apple-darwin; do
	cargo build --release --locked -p hostflip --target "$t"
done

stage=$(mktemp -d "${TMPDIR:-/tmp}/hostflip-pack.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Hostflip.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" # vpk writes Resources/sq.version
lipo -create -output "$app/Contents/MacOS/hostflip" \
	"$target_dir/aarch64-apple-darwin/release/hostflip" "$target_dir/x86_64-apple-darwin/release/hostflip"
archs=$(lipo -archs "$app/Contents/MacOS/hostflip")
[ "$archs" = "x86_64 arm64" ] || { echo "Unexpected architectures: $archs" >&2; exit 1; }
sed "s/@VERSION@/$bundle_version/g" packaging/macos/Info.plist >"$app/Contents/Info.plist"
cp packaging/icon/hostflip.icns "$app/Contents/Resources/hostflip.icns"
plutil -lint "$app/Contents/Info.plist" >/dev/null
reported=$("$app/Contents/MacOS/hostflip" --version)
[ "$reported" = "hostflip $version" ] || { echo "Binary says '$reported', Cargo.toml says $version." >&2; exit 1; }
if strings "$app/Contents/MacOS/hostflip" | grep -qF "$HOME"; then echo "Warning: the binary contains $HOME." >&2; fi

out="$root/dist/velopack-osx"
mkdir -p "$out"
"$vpk" -x pack --packId Hostflip --packVersion "$version" --packTitle Hostflip \
	--packAuthors "SPQRK IT-Services" --packDir "$app" --mainExe hostflip --icon packaging/icon/hostflip.icns \
	--channel osx -o "$out" ${sign_args[@]+"${sign_args[@]}"}

pkg="$out/Hostflip-osx-Setup.pkg"
zip="$out/Hostflip-osx-Portable.zip"
check="$stage/check"
mkdir -p "$check"
ditto -x -k "$zip" "$check"
packed="$check/Hostflip.app"
for key in CFBundleIdentifier CFBundleExecutable CFBundleShortVersionString LSUIElement LSMinimumSystemVersion; do
	printf '%s = %s\n' "$key" "$(plutil -extract "$key" raw -o - "$packed/Contents/Info.plist")"
done
plutil -extract NSInputMonitoringUsageDescription raw -o - "$packed/Contents/Info.plist" >/dev/null
[ "$(plutil -extract CFBundleShortVersionString raw -o - "$packed/Contents/Info.plist")" = "$bundle_version" ] ||
	{ echo "Packed app has the wrong version." >&2; exit 1; }

if [ -z "$unsigned" ]; then
	codesign --verify --deep --strict --verbose=2 "$packed"
	# Captured first: `codesign | grep -q` fails under pipefail when grep exits early.
	sig=$(codesign -dvv "$packed" 2>&1)
	printf '%s\n' "$sig" | grep -E '^(Authority=Developer ID Application|TeamIdentifier|Timestamp|CodeDirectory)'
	case $sig in
	*"flags="*"(runtime)"*) ;;
	*) echo "No hardened runtime." >&2; exit 1 ;;
	esac
	spctl -a -vv -t exec "$packed"
	xcrun stapler validate "$packed"
	pkgutil --check-signature "$pkg"
	spctl -a -vv -t install "$pkg"
	xcrun stapler validate "$pkg"
fi

echo "Packed Hostflip $version (osx${unsigned:+, unsigned}) in $out:"
(cd "$out" && shasum -a 256 Hostflip-osx-Setup.pkg Hostflip-osx-Portable.zip "Hostflip-$version-osx-full.nupkg")
