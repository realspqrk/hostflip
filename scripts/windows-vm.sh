#!/usr/bin/env bash
# Windows release from Omarchy: cross-build hostflip.exe, pack + sign it in the Omarchy Windows VM
# (driven by vm.sh and its guest job runner; share ~/Windows = guest \\host.lan\Data), bring the result back.
#
#   scripts/windows-vm.sh stage [--no-build]  cargo xwin build, copy exe + pack script to the share
#   scripts/windows-vm.sh pack [--unsigned]   run scripts/pack-windows.ps1 in the VM (runner up)
#   scripts/windows-vm.sh fetch               share -> dist/velopack-win/
#
# The share folder holds hostflip.exe, VERSION, metadata.json, hostflip.ico, pack-windows.ps1 and velopack-win/
# (seeded from dist/velopack-win/ for deltas). The guest packs on a local copy (C:\hostflip-pack),
# never from the UNC path. Env: VM_SH = path to vm.sh (default: vm.sh on PATH).
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
share_name=hostflip
share="$HOME/Windows/$share_name"
vm_sh=${VM_SH:-$(command -v vm.sh || true)}
target=x86_64-pc-windows-msvc

usage() { sed -n '5,7p' "$0" >&2; exit 2; }

stage() {
	cd "$root"
	[ "${1:-}" = --no-build ] || cargo xwin build --release --locked -p hostflip --target "$target"
	local version target_dir exe
	version=$(awk '
		/^\[/ { section = $0; next }
		section == "[workspace.package]" && $1 == "version" { gsub(/"/, "", $3); print $3; exit }
	' Cargo.toml)
	[ -n "$version" ] || { echo "No [workspace.package] version in Cargo.toml." >&2; exit 1; }
	target_dir=$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
	exe="$target_dir/$target/release/hostflip.exe"
	file "$exe" | grep -q 'PE32+ executable.*x86-64' || { echo "Not a Windows x64 exe: $exe" >&2; exit 1; }

	rm -rf "$share"
	mkdir -p "$share"
	cp "$exe" scripts/pack-windows.ps1 metadata.json packaging/icon/hostflip.ico "$share/"
	printf '%s\n' "$version" >"$share/VERSION"
	if [ -d dist/velopack-win ]; then cp -a dist/velopack-win "$share/velopack-win"; fi
	echo "Staged Hostflip $version in $share:"
	ls -la "$share"
}

pack() {
	local flag=""
	case "${1:-}" in "") ;; --unsigned) flag=" -Unsigned" ;; *) usage ;; esac
	[ -f "$share/hostflip.exe" ] || { echo "Nothing staged: scripts/windows-vm.sh stage" >&2; exit 1; }
	[ -x "$vm_sh" ] || { echo "Set VM_SH to the Windows VM helper (vm.sh)." >&2; exit 1; }
	# One runner job (ASCII only). Exit code = pack-windows.ps1's.
	"$vm_sh" run "\$src = '\\\\host.lan\\Data\\$share_name'; \$dst = 'C:\\hostflip-pack'
if (Test-Path \$dst) { Remove-Item \$dst -Recurse -Force }
Copy-Item \$src \$dst -Recurse
& powershell -NoProfile -ExecutionPolicy Bypass -File \"\$dst\\pack-windows.ps1\"$flag
\$c = \$LASTEXITCODE
if (\$c -eq 0) {
  if (Test-Path \"\$src\\velopack-win\") { Remove-Item \"\$src\\velopack-win\" -Recurse -Force }
  Copy-Item \"\$dst\\velopack-win\" \"\$src\\velopack-win\" -Recurse
}
exit \$c"
	# Only a successful pack marks the share; fetch refuses stale (seeded) output.
	touch "$share/.packed"
}

fetch() {
	[ -f "$share/.packed" ] || { echo "No successful pack since the last stage: run pack (a version already in dist/velopack-win is refused by vpk)." >&2; exit 1; }
	mkdir -p "$root/dist/velopack-win"
	cp -a "$share/velopack-win/." "$root/dist/velopack-win/"
	(cd "$root/dist/velopack-win" && sha256sum Hostflip-win-Setup.exe Hostflip-win-Portable.zip)
}

cmd=${1:-}
shift || true
case "$cmd" in
stage) stage "$@" ;;
pack) pack "$@" ;;
fetch) fetch ;;
*) usage ;;
esac
