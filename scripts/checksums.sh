#!/usr/bin/env bash
# SHA256SUMS for a release.
#
#   scripts/checksums.sh <dir>
#       Writes <dir>/SHA256SUMS over every file directly in <dir> (no dotfiles, not SHA256SUMS
#       itself). Use it on a folder holding exactly the release assets, e.g. the draft release
#       downloaded with `gh release download <tag> -D <dir>`.
#   scripts/checksums.sh --verify <dir> <local-dir>...
#       Checks <dir>/SHA256SUMS against the files in <dir>, then checks every package asset in it
#       (*.tar.gz, *-Setup.exe, *-Setup.pkg, *-Portable.zip, *.nupkg) against the local build
#       output: each must be in exactly one <local-dir> with the same hash.
set -euo pipefail

usage() { sed -n '4,11p' "$0" >&2; exit 2; }

write() {
	local dir=$1
	[ -d "$dir" ] || { echo "No such folder: $dir" >&2; exit 1; }
	cd "$dir"
	local files=()
	while IFS= read -r -d '' f; do files+=("${f#./}"); done < <(
		find . -maxdepth 1 -type f ! -name '.*' ! -name SHA256SUMS -print0 | sort -z
	)
	[ "${#files[@]}" -gt 0 ] || { echo "No files in $dir" >&2; exit 1; }
	# Hidden temp file: the dotfile filter above keeps a leftover out of the next manifest.
	tmp=.SHA256SUMS.tmp
	trap 'rm -f -- "$tmp"' EXIT
	sha256sum -- "${files[@]}" >"$tmp"
	mv -f -- "$tmp" SHA256SUMS
	cat SHA256SUMS
}

verify() {
	local dir=$1
	shift
	[ "$#" -gt 0 ] || usage
	(cd "$dir" && sha256sum --check --strict SHA256SUMS)
	local fail=0 hash name hits match d
	while read -r hash name; do
		case "$name" in
		*.tar.gz | *-Setup.exe | *-Setup.pkg | *-Portable.zip | *.nupkg) ;;
		*) continue ;;
		esac
		hits=0 match=""
		for d in "$@"; do
			if [ -f "$d/$name" ]; then
				hits=$((hits + 1))
				[ "$(sha256sum <"$d/$name" | cut -d' ' -f1)" = "$hash" ] && match="$d"
			fi
		done
		if [ "$hits" = 1 ] && [ -n "$match" ]; then
			echo "local OK: $match/$name"
		else
			echo "local FAILED: $name (found $hits time(s), match: ${match:-none})" >&2
			fail=1
		fi
	done <"$dir/SHA256SUMS"
	return "$fail"
}

case "${1:-}" in
"" | -h | --help) usage ;;
--verify)
	shift
	[ "$#" -ge 2 ] || usage
	verify "$@"
	;;
*)
	[ "$#" = 1 ] || usage
	write "$1"
	;;
esac
