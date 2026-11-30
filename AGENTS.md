# AGENTS.md

Build, test and safety rules for contributors and coding agents. Protocol facts live in `known.md`. Design lives in `docs/architecture.md`. Operator steps live in `playbooks/`. Install steps for a machine are below and in `README.md`.

## Commands

Rust 1.92, edition 2024. From the repo root:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked
cargo xwin build --release --locked --target x86_64-pc-windows-msvc
```

`cargo test` covers `crates/hidpp` and the engine. It does not open hardware.

## Layout

| Path | Role |
|---|---|
| `crates/hidpp` | HID++ framing, session, features. No device I/O. |
| `crates/hostflip` | Binary. |
| `crates/hostflip/src/engine` | State machine. Decides every device write. |
| `crates/hostflip/src/main.rs` | CLI: tray (default), `run`, `status`, `probe`, `autostart enable\|disable\|status`. |
| `known.md` | Verified traps. Read before protocol, probe or packaging changes. |
| `docs/architecture.md` | Signal model and engine rules. |
| `playbooks/e2e-three-hosts.md` | Three-host hardware test. |

A second agent exits 3 (single-instance lock). Config is optional TOML, `[[map]] follower = "<serial>"` and 1-based `slots`, path in `dirs.rs`.

## Safety

- Never send DFU or firmware-update features. Do not add a path that can.
- Writes to devices go only through the engine. `status` is read-only. `probe --follow` is the diagnostic write and still must not touch firmware.
- Software id is `0x0C`. Leave `0x0B` (Solaar), `0x0D` (G HUB / Options+), `0x0A`, `0x07` and `0x0F` (firmware) alone.
- Never `setCurrentHost` a keyboard. Never open a HID handle exclusive.
- Resolve feature indexes with ROOT `getFeature`. Do not hardcode them.
- Do not copy code from GPL projects (Solaar, CleverSwitch). Behaviour notes are in `docs/research/prior-art.md`.

## Setup

Install on every computer the owner switches from. Pair channels in the same order on the keyboard and the mouse. Icon, updates, config, logs and troubleshooting are in `README.md`.

| OS | Steps |
|---|---|
| Windows 10/11 x64 | Run signed `Hostflip-win-Setup.exe`. Per user: `%LOCALAPPDATA%\Hostflip`, Start menu shortcut. Hostflip starts. The first launch turns on Start at login. CLI: `%LOCALAPPDATA%\Hostflip\current\hostflip.exe`. Uninstall: Settings > Apps > Hostflip (removes the login entry). |
| macOS 13 or newer | Run signed, notarized `Hostflip-osx-Setup.pkg`. Installs Hostflip.app. The first launch turns on Start at login. If the menu shows **Start at login — approve in System Settings…**, that item opens Login Items; the owner approves it there. Bolt and Unifying receivers need no permission. Bluetooth is unsupported. CLI: `Hostflip.app/Contents/MacOS/hostflip`. Uninstall: untick Start at login, Quit, delete Hostflip.app. |
| Linux x86_64, glibc 2.39+ (Arch, Omarchy, Ubuntu 24.04+) | Unpack `hostflip-linux-x86_64.tar.gz` and, as the normal user, run `./install.sh` from `hostflip-<version>/`. Binary to `~/.local/bin`, udev rule via sudo once, app-launcher entry, start at login via a systemd user unit. It starts Hostflip. `./install.sh --no-autostart` is the same install without start at login. `./install.sh --uninstall` removes the install and keeps settings, log and cache. Update: new tarball, then `./install.sh` again (restarts Hostflip). |

Source builds: macOS Start at login needs the installed app. Linux needs the udev rule from `packaging/linux/install.sh` (in the release tarball that script sits beside the binary as `./install.sh`). `cargo build` does not install the rule.

A config file is only for a follower whose channel order differs from the keyboard. Same `config.toml` on every computer. Semantics and paths are in `README.md`. After an edit, Quit and start Hostflip again. Linux: `systemctl --user restart hostflip`.

Done when all three are true:

- `hostflip status` shows the agent running plus the expected keyboard and mouse
- `hostflip autostart status` is enabled
- the owner confirms one Easy-Switch round where the mouse follows

## Three-host test

Follow `playbooks/e2e-three-hosts.md`. The owner presses Easy-Switch. You build, deploy and read the logs. Do not `pkill -f hostflip` (the pattern matches the shell that launched it). Pass: each `switch to chN` is followed by the follower leaving within 1 s, and the owner confirms the mouse moved.

Linux hidraw needs the udev rule that `install.sh` installs (`70-hostflip.rules`, `uaccess`, seated session). `cargo build` does not install it.
