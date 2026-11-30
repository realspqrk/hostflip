# Release

GitHub Releases is the only channel. One release `vX.Y.Z` carries every asset:

| Asset | Built by | Where |
|---|---|---|
| `hostflip-linux-x86_64.tar.gz` | `scripts/package-linux.sh` | Omarchy |
| `Hostflip-win-Setup.exe`, `Hostflip-win-Portable.zip`, `Hostflip-X.Y.Z-full.nupkg`, `releases.win.json` | `scripts/windows-vm.sh` + `scripts/pack-windows.ps1` | Omarchy cross-build, packed and signed in the Windows VM |
| `Hostflip-osx-Setup.pkg`, `Hostflip-osx-Portable.zip`, `Hostflip-X.Y.Z-osx-full.nupkg`, `releases.osx.json` | `scripts/pack-macos.sh` | Mac mini |
| `SHA256SUMS` | `scripts/checksums.sh` | Omarchy, over the draft's assets |

`vpk upload github` adds its own feed files (`RELEASES*`) and, from the second release on, delta packages. The installed apps update through the Velopack feed files of the latest published release (channels `win`, `osx`). Linux has no in-app updater.

Steps marked **Owner** need the owner. Nothing is public before the owner's Go in [9](#9-publish-owner-go).

## TOC
- [1. Prerequisites](#1-prerequisites)
- [2. Version bump](#2-version-bump)
- [3. Gates](#3-gates)
- [4. Linux tarball](#4-linux-tarball)
- [5. Windows](#5-windows)
- [6. macOS](#6-macos)
- [7. GitHub draft](#7-github-draft)
- [8. SHA256SUMS and verification](#8-sha256sums-and-verification)
- [9. Publish (owner Go)](#9-publish-owner-go)
- [10. Update test](#10-update-test)
- [What is where](#what-is-where)

## 1. Prerequisites
- Omarchy: Rust (`rust-version` in `Cargo.toml`), `cargo-xwin`, `vpk` 1.2.0 (`dotnet tool install -g vpk --version 1.2.0`, lands in `~/.dotnet/tools`), `gh` logged in with `repo` scope, `jq`, `shellcheck`.
- GitHub repo `realspqrk/hostflip` exists and is the `origin` remote. The release commit is pushed.
- Windows VM (Omarchy `omarchy windows vm`, driven by `vm.sh` with its guest job runner; share `~/Windows` = guest `\\host.lan\Data`), once per VM: .NET SDK 8 or later and `dotnet tool install -g vpk --version 1.2.0`, Azure CLI (`winget install -e --silent Microsoft.AzureCLI`). vpk brings signtool and the Trusted Signing dlib. `metadata.json` (repo root, no secrets) names the signing account and profile.
- Mac mini (driven by `mac.sh`: job runner in the logged-in GUI session, so the keychain is unlocked): Developer ID Application and Developer ID Installer identities of team `HCJ7D67RFZ` in the login keychain, notarytool profile `spqrk-notarize`, rustup targets `aarch64-apple-darwin` and `x86_64-apple-darwin`, `vpk` 1.2.0.

Shell setup used below (Omarchy, repo root):
```bash
V=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "hostflip") | .version')
T=v$V
REPO=https://github.com/realspqrk/hostflip
VPK=~/.dotnet/tools/vpk
M=<path>/mac.sh          # Mac helper: sync, run, start/wait, push/pull (repo lands in ~/Code/hostflip)
export VM_SH=<path>/vm.sh   # Windows VM helper: up, wait-runner, run, down; also used by scripts/windows-vm.sh
VM=$VM_SH
```

## 2. Version bump
- Set `[workspace.package] version` in `Cargo.toml`. Every crate, `hostflip --version`, the macOS `Info.plist` and the Velopack package version read it.
- `cargo check --workspace` refreshes `Cargo.lock`. Commit as `Bump version to X.Y.Z`.
- Pre-release: `X.Y.Z-beta.N`. Upload it with `--pre` in [7](#7-github-draft). The macOS bundle version drops the suffix (`X.Y.Z`).
- Release from a clean tree: `git status --porcelain` prints nothing (`mac.sh sync` copies untracked files too).

## 3. Gates
```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xwin clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
shellcheck scripts/*.sh packaging/linux/install.sh
gh run list --commit "$(git rev-parse HEAD)"   # CI green on the release commit (Linux, Windows, macOS)
```

## 4. Linux tarball
```bash
scripts/package-linux.sh   # dist/hostflip-linux-x86_64.tar.gz, prints its contents and sha256
d=$(mktemp -d) && tar -xzf dist/hostflip-linux-x86_64.tar.gz -C "$d" && "$d/hostflip-$V/hostflip" --version && rm -rf "$d"
```
The tarball holds `hostflip-X.Y.Z/` with `hostflip`, `install.sh`, `70-hostflip.rules`, `LICENSE`, `README.md`. The binary is built on Omarchy, so its glibc floor is the build host's (2.39 for 0.1.0).

## 5. Windows
1. Seed the previous release for deltas. Skip on the first release.
   ```bash
   rm -rf dist/velopack-win
   VPK_TOKEN=$(gh auth token) $VPK -x download github --repoUrl $REPO --channel win -o dist/velopack-win
   ```
2. Rebuilding a version already in `dist/velopack-win` (test builds): `rm -rf dist/velopack-win` first, vpk refuses it. Cross-build and stage into the VM share (`~/Windows/hostflip` = guest `\\host.lan\Data\hostflip`):
   ```bash
   scripts/windows-vm.sh stage
   ```
3. Start the VM: `$VM up` (owner approves polkit unless the rule is installed), then `$VM wait-runner`. Keep the RDP window open.
4. Check the Azure signing login (it persists in the VM and refreshes itself; only if this check fails, the owner runs `az login` in PowerShell in the RDP session):
   ```bash
   $VM run 'az account get-access-token --resource https://codesigning.azure.net --query expiresOn -o tsv'
   ```
5. Pack and sign (`--unsigned` for a dry run without Azure):
   ```bash
   scripts/windows-vm.sh pack
   ```
   `pack-windows.ps1` runs `vpk pack` (`--packId Hostflip`, channel `win`, per-user install to `%LOCALAPPDATA%\Hostflip`, Start menu shortcut) with `--azureTrustedSignFile metadata.json`, then fails unless `Get-AuthenticodeSignature` is `Valid` for the Setup.exe and every exe in the portable zip.
6. Copy back and stop the VM:
   ```bash
   scripts/windows-vm.sh fetch   # dist/velopack-win/, prints sha256
   $VM down
   rm -rf ~/Windows/hostflip
   ```

## 6. macOS
1. Sync and seed (skip seeding on the first release):
   ```bash
   $M sync "$PWD"                      # lands in ~/Code/hostflip
   $M sh 'rm -rf ~/Code/hostflip/dist/velopack-osx'
   rm -rf dist/velopack-osx
   VPK_TOKEN=$(gh auth token) $VPK -x download github --repoUrl $REPO --channel osx -o dist/velopack-osx
   $M push dist/velopack-osx Code/hostflip/dist/
   ```
2. Build, sign, notarize (two notarizations, a few minutes each; `--unsigned` for a dry run):
   ```bash
   id=$($M start 'cd ~/Code/hostflip && ./scripts/pack-macos.sh')
   $M wait "$id"
   ```
   The script builds `aarch64` + `x86_64`, `lipo`s them, assembles `Hostflip.app` from `packaging/macos/Info.plist`, and runs `vpk pack` with the Developer ID identities (looked up by name), `packaging/macos/hostflip.entitlements` (hardened runtime, no exceptions) and `--notaryProfile spqrk-notarize`. It then checks `codesign --verify --strict`, `spctl` and `stapler validate` on the app and the pkg. A rejected notarization: `xcrun notarytool log <id> --keychain-profile spqrk-notarize` on the Mac.
3. Pull:
   ```bash
   rm -rf dist/velopack-osx && $M pull Code/hostflip/dist/velopack-osx dist/
   ```
4. Install location, once per vpk version (**Owner**, at the Mac): open `Hostflip-osx-Setup.pkg`, choose "Install for me only", and confirm the app lands in `~/Applications/Hostflip.app`. The pkg offers both the user's home and the system domain.

## 7. GitHub draft
The token goes through the environment, never on the command line. Add `--pre` for a pre-release.
```bash
git push origin HEAD
export VPK_TOKEN=$(gh auth token)
c=$(git rev-parse HEAD)
$VPK -x upload github -o dist/velopack-win --channel win --repoUrl $REPO --tag $T --releaseName "Hostflip $V" --targetCommitish $c
$VPK -x upload github -o dist/velopack-osx --channel osx --repoUrl $REPO --tag $T --releaseName "Hostflip $V" --targetCommitish $c --merge
unset VPK_TOKEN
gh release upload $T dist/hostflip-linux-x86_64.tar.gz
gh release view $T --json isDraft,assets -q '.isDraft, .assets[].name'
```
Both uploads stay drafts: `--publish` is not used, because the Linux tarball and `SHA256SUMS` join afterwards and the release goes public in one step ([9](#9-publish-owner-go)). Release notes: `gh release edit $T --notes-file <notes.md>`.

## 8. SHA256SUMS and verification
```bash
rm -rf dist/release && gh release download $T -D dist/release
scripts/checksums.sh dist/release
gh release upload $T dist/release/SHA256SUMS
rm -rf dist/verify && gh release download $T -D dist/verify
scripts/checksums.sh --verify dist/verify dist dist/velopack-win dist/velopack-osx
```
`--verify` runs `sha256sum -c` on the fresh download, then matches each package asset (tarball, Setup, Portable, nupkg) to exactly one local build file. Every line must be `OK`.

## 9. Publish (owner Go)
**Owner:** reviews the draft (assets, notes) and says Go. Then:
```bash
gh release edit $T --draft=false --latest      # pre-release: --draft=false --prerelease
```
Check the README's `releases/latest/download/...` links resolve: `curl -sIL $REPO/releases/latest/download/Hostflip-win-Setup.exe | grep -i '^HTTP'`. Velopack's `GithubSource` only sees published releases, and only on a public repo unless the app is given a token.

## 10. Update test
From the second release on, before announcing it. Use a test account or the VM, never the owner's daily setup.
1. Install the previous version from its GitHub release: Windows `Hostflip-win-Setup.exe`; macOS `Hostflip-osx-Setup.pkg`. Start Hostflip and leave Start at login on.
2. Publish the next version ([9](#9-publish-owner-go)).
3. Tray menu > "Check for updates…": it offers X.Y.Z, downloads, restarts. The tray's About shows X.Y.Z.
4. Start at login still works: Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value `Hostflip` points to the Velopack root stub (`%LOCALAPPDATA%\Hostflip\hostflip.exe`); macOS the login item stays enabled. Log out and in once.
5. Linux: "Download updates…" opens the release page; unpack the new tarball and rerun `./install.sh`.

A broken release: `gh release edit $T --draft=true` stops further updates; fix and ship X.Y.Z+1 (Velopack does not downgrade).

## What is where
| Item | Path |
|---|---|
| Version | `Cargo.toml` `[workspace.package] version` |
| Linux installer, udev rule | `packaging/linux/install.sh`, `packaging/linux/70-hostflip.rules` |
| macOS bundle template, entitlements | `packaging/macos/Info.plist` (`@VERSION@`), `packaging/macos/hostflip.entitlements` |
| Azure Trusted Signing metadata | `metadata.json` |
| Packaging scripts | `scripts/package-linux.sh`, `scripts/windows-vm.sh`, `scripts/pack-windows.ps1`, `scripts/pack-macos.sh`, `scripts/checksums.sh` |
| Local outputs (ignored) | `dist/hostflip-linux-x86_64.tar.gz`, `dist/velopack-win/`, `dist/velopack-osx/`, `dist/release/`, `dist/verify/` |
| CI (gates only, no signing) | `.github/workflows/ci.yml` |
