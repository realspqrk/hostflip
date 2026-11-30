# Hostflip: implementation stack and build/sign/distribute pipeline

Research 2026-11-30. Claims marked **[unverified]** were not confirmed against a first-party source in this pass; **[local]** = read from this machine or the owner's repos.

## TOC
1. [Decision table](#1-decision-table)
2. [Rust vs Go](#2-rust-vs-go)
3. [Tauri: not needed](#3-tauri-not-needed)
4. [Velopack vs portable](#4-velopack-vs-portable)
5. [Autostart per OS](#5-autostart-per-os)
6. [Linux / Omarchy](#6-linux--omarchy)
7. [Pipeline per OS](#7-pipeline-per-os)
8. [Comparable projects](#8-comparable-projects)
9. [README and agent setup](#9-readme-and-agent-setup)
10. [Open items to verify before M1](#10-open-items)

## 1. Decision table

| Topic | Pick | Why | Source |
|---|---|---|---|
| Language | Rust | First-party Velopack crate; HID, tray, autostart crates all current; no cgo; existing cargo-xwin pipeline | crates.io hidapi 2.6.7 (2026-08-27), tray-icon 0.27.0 (2026-11-25), velopack 1.3.39 (2026-10-17); docs.velopack.io (C# and Rust are the only "Ready" SDKs) |
| HID | `hidapi` crate, feature `linux-static-hidraw` (default), `windows-native` on Windows | hidraw backend = no libusb, no root with udev uaccess | https://crates.io/crates/hidapi |
| Tray | `tray-icon` (+ `muda` menu), `ksni` feature on Linux | ksni = StatusNotifierItem over D-Bus, own thread, no GTK/AppIndicator; matches what PhraseVault-RS already does on Omarchy | https://github.com/tauri-apps/tray-icon ; PhraseVault `docs/architecture.md` [local] |
| Event loop | `tao` (or winit) on Win/mac only | tray-icon needs an event loop on the owning thread (main thread on macOS) | tray-icon README |
| GUI | none (native menu + `rfd` dialogs); no Tauri | no window needed | section 3 |
| Windows packaging | Velopack, per-user install, Azure signing via `--azureTrustedSignFile` | proven in PhraseVault + Electron apps | https://docs.velopack.io/packaging/signing ; internal build notes |
| macOS packaging | Velopack `.app` (own plist, `LSUIElement`), `--signAppIdentity/--notaryProfile`; ship Velopack `.pkg` or zip | proven `pack-macos.mjs` | https://docs.velopack.io/packaging/operating-systems/macos |
| Linux packaging | Native: AUR `hostflip-bin` (from the GitHub release tarball) + own udev rule. No Velopack on Linux | Velopack Linux = AppImage only, no udev/rule integration, no pacman fit | https://docs.velopack.io/packaging/operating-systems/linux |
| Update feed | GitHub Releases, Rust `GithubSource` (win/mac); pacman/AUR owns Linux | `vpk upload github` creates the release and feed | docs.rs/velopack `sources::GithubSource` (crate 1.2.161 docs list GithubSource, HttpSource, FileSource, AutoSource, NoneSource) |
| Signing host | Local (Windows VM / Mac mini), not CI | creds are interactive (`az login`) / on the Mac keychain; one maintainer | `electron-workspace/playbooks/release.md` [local] |
| Windows autostart | HKCU `Run` value pointing at the Velopack root stub, repaired on startup and by hook | Velopack has no autostart feature | section 5 |
| macOS autostart | `SMAppService.mainApp` login item | what PhraseVault-RS already proved with Velopack `.app` | internal build notes; https://developer.apple.com/documentation/servicemanagement/smappservice/mainapp |
| Linux autostart | systemd user unit shipped by the package (`graphical-session.target`), with an XDG fallback entry only for non-systemd setups | Omarchy runs under uwsm | https://github.com/Vladimir-csp/uwsm |
| Linux tray | Yes, SNI tray; Omarchy's bar renders it | `/usr/share/omarchy/shell/plugins/bar/widgets/Tray.qml` imports `Quickshell.Services.SystemTray` [local]; PhraseVault-RS ksni tray already works there | local |
| Checksums | `SHA256SUMS` asset per release (+ optional minisign/GPG sig) | cheap; Deskflow ships `sums.txt` | https://api.github.com/repos/deskflow/deskflow/releases/latest |
| Provenance/SBOM | Skip at first; add `cargo-cyclonedx` SBOM and a CI-built Linux artifact attestation later | locally signed artifacts cannot carry GitHub OIDC attestations **[unverified detail]** | section 8 |

## 2. Rust vs Go

Recommendation: **Rust**. Decisive reasons:

1. **Velopack.** Only C# and Rust have first-party SDKs (docs.velopack.io home page language table). Go has a community wrapper only (`quaadgras/velopack-go`, https://gh.r-mj.com/quaadgras/velopack-go; maintenance status unknown). The Rust crate (`velopack` 1.3.39 on crates.io, docs 1.2.161) has `VelopackApp`, `UpdateManager`, `GithubSource`. Go would mean shelling out or an unofficial binding for the one thing that makes Windows/macOS updates "no compromise".
2. **HID without a C toolchain per target.** Every Go HID library is cgo (karalabe/hid, bearsh/hid, sstallion/go-hid wrap hidapi; the only cgo-less fork returns empty enumeration with CGO_ENABLED=0). Cross-building Windows from Linux therefore needs mingw/zig plus `CGO_ENABLED=1`. The `hidapi` Rust crate builds hidapi itself via `cc`, has `windows-native` (no C at all on Windows) and `linux-static-hidraw`, and fits the existing `cargo xwin` flow (internal build notes). Sources: https://crates.io/api/v1/crates/hidapi, https://pkg.go.dev/github.com/bearsh/hid, https://github.com/sstallion/go-hid.
3. **Tray on Linux.** Go's `fyne.io/systray` and getlantern need cgo/AppIndicator (README: "requires cgo"); only the young pure-Go `gogpu/systray` does SNI (https://dev.to/kolkov/we-built-a-pure-go-system-tray-library-because-every-alternative-requires-cgo-gogpu-may-2026-3h2i). Rust `tray-icon` has a first-class `ksni` backend: no GTK, no libappindicator, own worker thread (tray-icon README).
4. **Reuse.** PhraseVault-RS already solved pack scripts (`pack-windows.mjs`, `pack-macos.mjs`), vpk quirks (`vpk "[win]"` first arg on Linux, `known.md`), the ksni tray on Omarchy, and Velopack hooks before app setup. The HID++ probe for Hostflip is planned in Rust (`known.md` mentions "the Rust probe") [local].
5. **Size/ops.** Expect a few MB for a tray+hidapi Rust binary (PhraseVault Windows Setup is 16 MB but includes a webview app; **[unverified]** estimate 2-4 MB for Hostflip). Go would be roughly 6-10 MB **[unverified]**. Not decisive.

Where Go would be better: simpler goroutine concurrency and a trivially cross-compiled pure-Go binary if HID were not cgo. HID is cgo, so the advantage disappears. Not clearly better, so no challenge to the lean.

macOS caveat for either language: opening HID devices through IOKit can fail with `kIOReturnNotPermitted` without Input Monitoring permission when the open touches keyboard/mouse collections (Apple forums 744577, 804793; Wine bug above). The Logitech HID++ collection is vendor-defined (usage page 0xFF00), which may avoid the prompt, but this is **[unverified]**: test on the Mac mini with a signed app before promising "no permissions" in the README. Open only the vendor collections (filter by usage page), never enumerate-and-open everything.

## 3. Tauri: not needed

No window. Use `tray-icon` + `muda` menu: items "Status: <host>", "Start at login" (checkbox), "Check for updates", "About Hostflip" (native `rfd` message dialog with version, licence, "not affiliated" line), "Open config file", "Quit". Config is a TOML file. If a settings UI ever appears, use a second tiny `egui`/webview process later; do not pull Tauri/WebKitGTK/WebView2 in for a tray menu. Cost avoided: WebKitGTK dependency and the GPU issues documented in PhraseVault `known.md` line 72 [local].

## 4. Velopack vs portable

Velopack facts (first-party docs):
- Rust: `VelopackApp::build().run()` first in `main()`, `UpdateManager::new(source, None, None)`, `check_for_updates()`, `download_updates()`, `apply_updates_and_restart()`. https://docs.velopack.io/getting-started/rust
- Hosting: any static host or GitHub/GitLab releases ("for free ... if your project is open source"); `vpk download github` before pack (needed for deltas) then `vpk pack` then `vpk upload github --repoUrl ... --publish --releaseName ... --tag v<ver>`; token via `--token`/`VPK_TOKEN`; `--pre` for prereleases; workflow needs `contents: write`. https://docs.velopack.io/distributing/github-actions ; https://docs.velopack.io/distributing/overview
- Unauthenticated GitHub API for the in-app check is rate limited (60/hr per IP, from the JS GithubSource docs; same API in Rust **[unverified for Rust]**). Fine for a click-only or daily check.
- Windows: per-user install `%LocalAppData%\<packId>\current`, `Update.exe`, root stub exe for stable shortcut path; whole `current` dir replaced on update; Setup.exe is one-click. https://docs.velopack.io/packaging/operating-systems/windows
- macOS: pass a ready `.app` to `--packDir` (copied as is) or let vpk build one (needs `.icns`); `--plist` for a custom Info.plist (so `LSUIElement=true` is yours to set; the docs never mention LSUIElement); output is a signed `.pkg` (choice `/Applications` or `~/Applications`) plus a portable zip; update replaces the bundle; **if the app lives in `/Applications` the updater requests elevation via AppleScript**. https://docs.velopack.io/packaging/operating-systems/macos
- Signing: `--azureTrustedSignFile <metadata.json>` (Endpoint, CodeSigningAccountName, CertificateProfileName); from Velopack 1.3 signs without signtool and works on Linux/macOS hosts too; `--signAppIdentity`, `--signInstallIdentity`, `--notaryProfile`, `--keychain`, `--signEntitlements`, `--signDisableDeep`; App Sandbox unsupported. https://docs.velopack.io/packaging/signing ; https://docs.velopack.io/reference/cli/content/vpk-osx
- Hooks: `--veloapp-install|obsolete|updated|uninstall <ver>` (30/15/15/30 s limits, no UI); `VELOPACK_FIRSTRUN`, `VELOPACK_RESTART` env hooks; fast callbacks are Windows-only per the C# docs (Rust `VelopackApp` has equivalent `on_*` callbacks **[unverified]**). https://docs.velopack.io/integrating/hooks
- Linux: AppImage only; updater may call `pkexec`. https://docs.velopack.io/packaging/operating-systems/linux
- vpk versions: 1.2.161 stable (2026-09-29), 1.3.39 prerelease (2026-10-17); the owner pins 1.2.0 locally (`known.md`). `--azureTrustedSignFile` is already used with 1.2.x in the Electron pipeline [local]; the "signs directly without signtool" behaviour is described for 1.3. Pin one vpk version for both OSes and matching crate major.

Honest comparison for a tray-only HID app:

| Aspect | Velopack | Portable (zip/exe + self-update) |
|---|---|---|
| Install UX | Setup.exe / pkg, Start-menu entry, uninstall entry, stable stub path | Unzip anywhere; no uninstall entry |
| Updates | Delta, atomic dir swap, restart handling, GitHub feed | Must build: download, verify signature, replace running exe (Windows locks it), rollback |
| Signing | vpk signs exe, Setup, stub in one command | Same signing, but you own the verify-before-replace logic |
| Autostart path stability | Stub path stable across versions | Path changes if user moves it |
| Moving parts | vpk (.NET SDK 8) on the build host | None beyond Rust |
| Risk | Windows: killed/restarted by updater, fine for a tray app | Self-replace bugs, no deltas (binary is small, so deltas hardly matter) |

Verdict: **Velopack on Windows and macOS, no portable mode as primary.** The binary is small, so delta is irrelevant; the value is the installer, uninstall entry, stable path, and a tested updater. Compromises Velopack forces:
1. Windows installs only per user into `%LocalAppData%\Hostflip` (the MSI per-machine path exists but needs elevation). Acceptable.
2. macOS: update from `/Applications` triggers an admin prompt (AppleScript elevation). Mitigation: recommend `~/Applications` (offered by the `.pkg`) or accept one prompt per update.
3. Hooks must exit fast and show no UI; autostart cleanup on uninstall is on us.
4. Needs .NET SDK 8 + vpk on build hosts (already present).
5. No Linux story: Linux is native packaging (AUR), so the update channel differs per OS.
6. Velopack on GitHub Releases: the feed files (`releases.win.json`, `RELEASES`, `*.nupkg`) sit among other release assets; keep CLI users' asset names clear in the README. Winget/Homebrew point at the Setup.exe / zip instead.
Optional extra: also publish the Windows portable zip that Velopack emits (`*-Portable.zip`, **[unverified]** for win naming) for users who refuse installers; self-update there is unsupported (PhraseVault answers `unsupported` for portable, internal build notes).

## 5. Autostart per OS

**Windows.** Options: HKCU `Software\Microsoft\Windows\CurrentVersion\Run` value, Startup-folder shortcut, Velopack hook. Velopack has no autostart API; it only gives hooks. Pick HKCU `Run` (what the `auto-launch` crate 0.6.0 does for current user, https://docs.rs/auto-launch/latest/auto_launch/; note its default tries HKLM first, so set user mode explicitly or write the value yourself with `winreg`). Value: quoted path of the root stub `%LOCALAPPDATA%\Hostflip\Hostflip.exe` plus `--hidden`; (PhraseVault uses `current\PhraseVault.exe` and repairs stale paths at startup, internal build notes; the stub is the documented stable path). Enable via menu toggle; write in `--veloapp-install`/`--veloapp-updated` only to repair; remove in `--veloapp-uninstall`. Never rewrite `StartupApproved` (Task Manager's choice). Default: off on first run, ask once via the menu (HID tools that start unasked look hostile).

**macOS.** `SMAppService.mainApp.register()` (macOS 13+) is the supported login item for the main app; no helper bundle. https://developer.apple.com/documentation/servicemanagement/smappservice/mainapp ; DTS note: re-registering at every launch overrides the user's disabling, so register only from the toggle and repair only if the saved preference says enabled (https://developer.apple.com/forums/thread/760186). Proven with a Velopack `.app` and in-place update in PhraseVault-RS (path stable, no re-registration needed) [local]. LaunchAgent plist (the `auto-launch` default on macOS) works but is invisible-ish in System Settings and writes outside the bundle; use it only as a fallback. Bridge to SMAppService from Rust via `objc2-service-management` or a tiny Swift/ObjC shim **[unverified crate name]**; PhraseVault has working code to copy [local]. Login launch carries no args on macOS; detect via launch event or just always start hidden (the app has no window anyway). Info.plist: `LSUIElement=true` (no Dock icon), `CFBundleIdentifier=at.spqrk.hostflip` or similar, supply via `--plist`.

**Linux / Omarchy.** Omarchy runs Hyprland under uwsm (`uwsm 0.27.1` installed [local]). uwsm turns XDG autostart entries into `app-*@autostart.service` units in `app-graphical.slice` and stops them before the compositor (uwsm README). A systemd user unit is the cleaner fit: `WantedBy=graphical-session.target`, `After=graphical-session.target`, `Restart=on-failure`, ships in the package as `/usr/lib/systemd/user/hostflip.service`; user runs `systemctl --user enable --now hostflip`. XDG autostart `.desktop` stays as the fallback for non-systemd desktops (GNOME/KDE also read it) but must not be enabled together with the unit (double start; use a single-instance lock anyway). Tray apps need `graphical-session.target` ordering so the SNI watcher (the shell) is up; ksni retries registration, so tolerate a late watcher.

## 6. Linux / Omarchy distribution

- **Packaging:** `hostflip-bin` on the AUR, a `PKGBUILD` that downloads the GitHub release tarball (binary, `.desktop`, icon, udev rule, systemd unit, LICENSE) and verifies `sha256sums` from the `SHA256SUMS` asset. Also keep a `hostflip` (build-from-source, `cargo build --release --locked`) PKGBUILD for the purists. For the owner's own machines PhraseVault uses a signed own pacman repo, no AUR (`release.md` line 145 [local]); for a public OSS tool the AUR is the discoverable channel. Updates: `yay`/`omarchy update` (Omarchy owns it); the app's in-app updater answers "managed by package manager" on Linux, as PhraseVault does.
- **udev / hidraw access:** Solaar ships `/usr/lib/udev/rules.d/42-logitech-unify-permissions.rules` in the Arch `solaar 1.1.20-2` package (file list https://archlinux.org/packages/extra/any/solaar/files/). Content (https://github.com/pwr-Solaar/Solaar/blob/master/rules.d/42-logitech-unify-permissions.rules): for `SUBSYSTEM=="hidraw"`, vendor `046d` (USB), Lenovo nano `17ef:6042`, and Bluetooth `KERNELS=="0005:046D:*"`, apply `TAG+="uaccess"`; the `uinput` line there is Solaar's own. **Do not depend on Solaar**: it is an optional install, GPL-2.0-or-later (do not copy the file text verbatim into a differently licensed repo; writing an equivalent 8-line rule is fine) and its filename could change. Ship `/usr/lib/udev/rules.d/70-hostflip.rules`:
  ```
  ACTION=="remove", GOTO="hostflip_end"
  SUBSYSTEM!="hidraw", GOTO="hostflip_end"
  ATTRS{idVendor}=="046d", TAG+="uaccess"
  KERNELS=="0005:046D:*", TAG+="uaccess"
  LABEL="hostflip_end"
  ```
  `uaccess` is applied by logind to the seated session user; duplicate tagging with Solaar's rule is harmless. Post-install: `udevadm control --reload && udevadm trigger --subsystem-match=hidraw --action=change` (pacman hook or `.install` script) so no replug is needed **[unverified hook detail]**. Narrow to the receiver product IDs only if reviewers object to "every 046d hidraw node" (mice/keyboards over USB would also be exposed to the logged-in user; Solaar does the same). Document that hidraw write access lets a user process send arbitrary HID++ (including DFU), the same warning Solaar's rule carries.
- **Coexistence with Solaar:** hidraw nodes can be opened by several processes; both will see reports. Known.md already documents that Solaar re-sends `setCidReporting` after keyboard reconnect, so Hostflip re-arms after the burst [local].
- **Tray vs headless:** Recommend **tray by default plus the same binary runnable headless** (`hostflip --no-tray` or automatic fallback when no SNI watcher appears after N seconds, log a line, keep working). Reasons: the Omarchy bar (Quickshell `SystemTray`, `shell.json` entry `omarchy.tray` [local]) renders SNI icons, so the tray is visible on the target distro; the daemon logic is independent of the tray; headless users get `systemctl --user` status/journal. Do not use `libappindicator`/GTK; use the `ksni` feature (tray-icon README).
- **Flatpak/AppImage:** skip (hidraw/udev from inside a sandbox is a support burden).

## 7. Pipeline per OS

Common: version in `Cargo.toml` (`[workspace.package]`), tag `vX.Y.Z`, `cargo build --release --locked`, `cargo deny`/`cargo audit` in CI, release notes file passed to vpk `--releaseNotes`, one `SHA256SUMS` file over every asset.

| | Windows x64 | macOS arm64 (+x64 later) | Linux x86_64 |
|---|---|---|---|
| Build host | Omarchy: `cargo xwin build --release --target x86_64-pc-windows-msvc` (as PhraseVault) | LAN Mac mini via `mac-remote` skill (GUI-session runner, unlocked keychain) | Omarchy (or CI `ubuntu`/Arch container) |
| Binary prep | Verify identity string; optional `--print-identity` check via Wine | Assemble `Hostflip.app` (own plist: `LSUIElement`, bundle id, min OS, icon `.icns`); universal via `lipo` of two cargo targets if x64 wanted | strip; tarball `hostflip-<ver>-x86_64-linux.tar.gz` |
| Sign | `vpk "[win]" pack ... --azureTrustedSignFile <metadata.json>` (owner `az login` in the Windows VM; or from Linux with vpk 1.3+ **[unverified in this pipeline]**). Metadata file never read by agents (`release.md`) | `vpk pack ... --signAppIdentity "Developer ID Application: <name>" --signInstallIdentity "Developer ID Installer: <name>" --notaryProfile spqrk-notarize` (omit team id in identity strings per docs; add `--signEntitlements` only if needed, hardened runtime is default). Verify with `codesign --verify --deep --strict`, `spctl -a -vv -t exec`, `stapler validate` | none for the binary; GPG/minisign signature over `SHA256SUMS` (optional) |
| Package | `Hostflip-win-Setup.exe`, `*-full.nupkg`, delta nupkg, `releases.win.json`, portable zip | `.pkg` (`~/Applications` or `/Applications`), portable zip, `releases.osx.json`; optional notarized DMG as in `dmg.cjs` | tarball + AUR PKGBUILD (`hostflip-bin`) + udev rule + systemd unit + `.desktop` |
| Update channel | GitHub Releases through Velopack `GithubSource` (`vpk download github` before pack, `vpk upload github --publish` after) | same feed, channel `osx` | AUR/pacman; in-app says "managed by package manager" |
| Autostart | HKCU Run to stub, toggle in menu, hooks repair/remove | `SMAppService.mainApp` | systemd user unit (+ XDG fallback) |
| Distribution extras | winget manifest (`manifests/` via `wingetcreate`, **[unverified]** that Velopack Setup.exe passes winget's silent-switch validation: it supports `--silent`, per Velopack Windows docs) | Homebrew cask in own tap `realspqrk/homebrew-tap` pointing at the notarized zip/DMG | AUR |

Run order for a release (one maintainer, local):
1. Tag on `main` after CI (lint, tests, `cargo deny`) is green.
2. Windows VM job: build, vpk pack with Azure signing, pull `Releases/win` back.
3. Mac mini job: build, bundle, vpk pack + notarize, `spctl`/`stapler` checks, pull `Releases/osx`.
4. Omarchy: build Linux tarball, generate `SHA256SUMS`, assemble all into one dir; upload with `vpk upload github` for each channel (or one GitHub release created by `gh release create` and vpk's feed files attached; `vpk upload github` creates a release per call, so run it once per channel with the same `--tag` and `--releaseName`: **[unverified that a second call appends to the existing release rather than failing]**; fallback: `gh release create` + `gh release upload`, which is fully under your control). Keep feed files exactly as vpk names them.
5. Update the AUR PKGBUILD (`updpkgsums`, `makepkg --printsrcinfo`), push.
6. Winget/Homebrew PRs after one real user has installed from the release.

CI (GitHub Actions) is for checks only at first: `cargo fmt/clippy/test` on ubuntu/windows/macos runners, a `cargo build` smoke on each, and a Linux build of the release tarball. Reason: signing creds are not in the cloud and the owner's proven path is the VM/Mac. A later upgrade is OIDC-federated Azure signing and a Developer-ID cert in a CI keychain (LinearMouse does the latter: base64 `.p12` + temp keychain + notarization password secrets on `macos-26`, `softprops/action-gh-release`, draft release; see section 8). Not worth it for one maintainer unless releases become frequent.

## 8. Comparable projects

Observed (first-party repos, checked 2026-11-30):

- **Deskflow** (keyboard/mouse sharing; https://github.com/deskflow/deskflow). v1.27.0 release: 24 assets: arch `.pkg.tar.zst`, debs/rpms per distro, flatpak, macOS arm64/x86_64 `.dmg`, Windows `.msi` + `-portable.zip` (x64/arm64), and one `sums.txt`. Workflows: CI, CodeQL, SonarCloud, valgrind. Worth copying: **a single checksum file, portable zip next to the installer, Arch package as a release asset**. Not worth copying: per-distro matrix of 10 deb/rpm.
- **LinearMouse** (macOS menu-bar mouse tool; https://github.com/linearmouse/linearmouse). One `build.yml` on `macos-26`: tag push builds, signs with a temp keychain from base64 `.p12` secret, notarizes in `make prepublish`, uploads DMG + dSYM zip as a draft release via `softprops/action-gh-release`, prerelease when the tag contains `-`. Worth copying: draft-then-publish, prerelease by `-` in tag, dSYM/debug-symbols asset. Their README lists Homebrew cask install (not verified here).
- **Solaar** (https://github.com/pwr-Solaar/Solaar). Workflows only `checks`, `tests`, `gh-pages`; releases are source tags; distribution is by distro packages (Arch extra, Debian, Fedora) plus Flatpak/PyPI. Worth copying: the udev rule as the single documented permission step, a `docs/` site on gh-pages, lean CI.
- **Lunifier** (https://github.com/silviuk/Lunifier; Logitech Easy-Switch host switching; MIT; small). Workflows: `publish-apt.yml` (not readable) and `publish-store-and-winget.yml`, manual `workflow_dispatch` that downloads the already-built release `.exe`/`.msix` and submits to winget through `wingetcreate` (secret `WINGET_TOKEN`) and Microsoft Store via Partner Center API. It builds and signs nothing in CI: assets are attached by hand. Repo has `manifests/winget`, `packaging/msix`, `CHANGELOG.md`, `PRIVACY.md`. Worth copying: **publish-to-winget as a separate manual workflow that consumes existing release assets**, `CHANGELOG.md`, and a short `PRIVACY.md` (Hostflip sends nothing off-device except the update check; say so). Closest functional neighbour, so check its README wording for Logitech disclaimers.
- **Mac Mouse Fix** (https://github.com/noah-nuebling/mac-mouse-fix; Sparkle appcast, DMG): not inspected in this pass, **[unverified]**; skip as a reference since Hostflip uses Velopack.

Best practice distilled for one maintainer:
- Releases: draft, then publish after checking assets; tag `vX.Y.Z`; prerelease when `-` in tag; `SHA256SUMS`; changelog in `CHANGELOG.md`.
- Channels in this order: GitHub Release (all), AUR (Linux), winget (Windows), Homebrew tap cask (macOS). Each by a small script/manual workflow reading release assets, never rebuilding.
- Provenance: `actions/attest-build-provenance` produces SLSA attestations for artifacts built in the workflow **[unverified action version/behavior; check docs.github.com/actions/security-guides/using-artifact-attestations]**. Because Windows/macOS artifacts are built locally, attest only the Linux tarball built in CI, and say so. SBOM: `cargo cyclonedx` JSON as a release asset; cheap and honest. Skip cosign/Sigstore initially.
- Reproducibility note for the README: release binaries are signed with Azure Artifact Signing (Windows) and Developer ID + notarization (macOS); publisher name shown in SmartScreen/Gatekeeper is the owner's.

## 9. README and agent setup

Order (short README, details in `docs/`):
1. Title, one-line pitch ("Flip your Logitech keyboard and mouse to the other computer with one key"), screenshot/GIF of the tray menu.
2. Badges (max 5): release, license, CI, platforms, AUR/winget/brew version. No vanity badges.
3. **Disclaimer directly under the pitch, one sentence** (visible without scrolling), and the full legal block at the bottom: "Hostflip is an independent open-source project. It is not affiliated with, endorsed by, or sponsored by Logitech. Logitech, Logi, Easy-Switch, Bolt, Unifying and MX are trademarks of Logitech Europe S.A. and/or its affiliates; used only to describe compatibility." Also say it talks to your devices locally using the documented-by-reverse-engineering HID++ protocol, can change device settings, use at own risk, no warranty (licence link). Keep trademarks nominative; do not use Logitech logos.
4. Requirements and supported devices table (tested: MX Mechanical, MX Master 3S, Bolt; others unknown).
5. Install per OS: Windows (winget / Setup.exe, SmartScreen note: signed), macOS (brew cask / pkg; Input Monitoring note only if the test shows it is needed), Arch/Omarchy (`yay -S hostflip-bin`, then `systemctl --user enable --now hostflip`; udev rule installed by the package, replug or `udevadm trigger`). Verify checksums line.
6. Usage, config file location, autostart toggle, "how it works" in 5 lines, FAQ (Solaar/Logi Options+ coexistence, privacy: no telemetry).
7. Build from source, contributing, security policy, licence.

Agent setup (conventions):
- `AGENTS.md` at repo root is the cross-tool standard (OpenAI Aug 2025, now stewarded by the Linux Foundation's Agentic AI Foundation; read by Codex, Copilot, Cursor, Gemini CLI, Jules; spec https://agents.md, repo https://github.com/agentsmd/agents.md). Tools with their own instruction file get a one-line import of `AGENTS.md` (source: https://dev.to/dublecc/agentsmd-inside-the-open-standard-for-briefing-coding-agents-4fag; secondary, **[unverified]** against primary docs). Hand-written beats generated (ETH Zurich Feb 2026 study cited by the same sources, **[unverified]**).
- README section "Set up with an AI agent": 5 lines: "Point your coding agent at `AGENTS.md`. It contains build/test commands, the HID++ protocol facts (`known.md`), the release playbooks, and the safety rules (never write to a device without the `--allow-write` flag; never run the DFU feature)". Include the exact prompt to paste: "Read AGENTS.md and docs/ then install Hostflip for my OS and enable autostart".
- `llms.txt`: no first-party spec confirmed in this research (**[unverified]**); the convention (https://llmstxt.org) targets websites; for a repo, AGENTS.md plus a clear docs index is enough. Add `llms.txt` only if a docs site exists.
- Keep AGENTS.md short: commands, layout, traps (point to `known.md`), do/don't list.

## 10. Open items

1. macOS: does a signed hidapi build open the Logitech receiver (vendor collection) without Input Monitoring? Test on the Mac mini; if it prompts, add the `NSInputMonitoringUsageDescription` string and a README note.
2. Windows: hidapi `windows-native` vs the C backend with Logitech receivers (the receiver exposes several interfaces; HID++ long/short/DJ collections need usage-page filtering). Needs a real test, not research.
3. vpk version: stay on 1.2.x for parity with PhraseVault, or move both to 1.3 stable when it leaves prerelease (managed Azure signing on all hosts).
4. Confirm `vpk upload github` behaviour when called once per OS channel for the same tag (append vs fail); otherwise use `gh release create/upload`.
5. Verify Velopack Rust `VelopackApp` fast hook callbacks and `GithubSource::new(repo_url, token, prerelease)` signature against docs.rs for the pinned crate version.
6. winget acceptance of a Velopack `Setup.exe` (silent switches, `InstallerType: exe`).
7. Decide bundle id / packId (`Hostflip`) and the Windows publisher string before the first signed release; these are hard to change later (autostart value names, Velopack package id, feed URLs).

## Sources
- Velopack docs: https://docs.velopack.io/ (getting-started/rust, packaging/signing, packaging/operating-systems/{windows,macos,linux}, integrating/hooks, distributing/{overview,github-actions}, reference/cli/content/vpk-osx); releases https://github.com/velopack/velopack/releases ; crate https://crates.io/crates/velopack ; sources https://docs.rs/velopack/latest/velopack/sources/index.html
- tray-icon https://github.com/tauri-apps/tray-icon ; hidapi crate https://crates.io/crates/hidapi ; auto-launch https://docs.rs/auto-launch/latest/auto_launch/
- Solaar rule https://github.com/pwr-Solaar/Solaar/tree/master/rules.d ; Arch package https://archlinux.org/packages/extra/any/solaar/files/
- uwsm https://github.com/Vladimir-csp/uwsm ; Apple SMAppService https://developer.apple.com/documentation/servicemanagement/smappservice/mainapp
- Go HID/tray: https://github.com/sstallion/go-hid , https://pkg.go.dev/github.com/bearsh/hid , https://github.com/fyne-io/systray
- Comparables: Deskflow, LinearMouse, Solaar, Lunifier repos (above); AGENTS.md https://agents.md
- Local: build and release notes of earlier in-house projects; `known.md`; `/usr/share/omarchy/shell/plugins/bar/widgets/Tray.qml`
