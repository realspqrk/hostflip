<div align="center">

<img src="packaging/icon/hostflip-256.png" width="104" alt="Hostflip icon">

# Hostflip

### Press Easy-Switch on your Logitech keyboard. The mouse follows to the same computer.

A local alternative to Logitech Flow for MX Keys, MX Mechanical, MX Master and any Logitech device with Easy-Switch, on a Logi Bolt or Unifying receiver. Windows · macOS · Linux.

[![License: MIT](https://img.shields.io/github/license/realspqrk/hostflip)](LICENSE)
[![Release](https://img.shields.io/github/v/release/realspqrk/hostflip)](https://github.com/realspqrk/hostflip/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/realspqrk/hostflip/ci.yml?label=CI)](https://github.com/realspqrk/hostflip/actions)
[![Downloads](https://img.shields.io/github/downloads/realspqrk/hostflip/total)](https://github.com/realspqrk/hostflip/releases)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-blue)](https://github.com/realspqrk/hostflip/releases/latest)
[![Sponsor](https://img.shields.io/badge/sponsor-a%20beer-ea4aaa)](#support)

**[Download](#install)** · [How it works](#how-it-works) · [Troubleshooting](#troubleshooting)

</div>

> [!WARNING]
> **Not affiliated with Logitech or Logi.** Hostflip is an independent project, not made, endorsed or supported by Logitech.<br>
> **100% free and open source (MIT). No support, no warranty, no liability.** Use at your own risk.

<p align="center"><img src="docs/images/hero.svg" width="100%" alt="One tap. The mouse follows: pressing Easy-Switch key 3 on the keyboard moves the mouse to channel 3 too."></p>

Runs next to Logi Options+ and Solaar. No cloud, no account, no telemetry; the only network traffic is the update check against GitHub Releases (Windows, macOS).

## Install

Install Hostflip on every computer you switch from (in practice, all of them). Pair channels in the same order on the keyboard and the mouse.

| OS | Download |
|---|---|
| Windows 10/11 x64 | [Hostflip-win-Setup.exe](https://github.com/realspqrk/hostflip/releases/latest/download/Hostflip-win-Setup.exe) |
| macOS 13 or newer | [Hostflip-osx-Setup.pkg](https://github.com/realspqrk/hostflip/releases/latest/download/Hostflip-osx-Setup.pkg) |
| Linux x86_64, glibc 2.39+ | [hostflip-linux-x86_64.tar.gz](https://github.com/realspqrk/hostflip/releases/latest/download/hostflip-linux-x86_64.tar.gz) |

Linux builds target Arch, Omarchy and Ubuntu 24.04 or newer.

### Windows

Signed installer. Per user, in `%LOCALAPPDATA%\Hostflip`, with a Start menu shortcut. Hostflip starts after install. The first launch turns on Start at login.

CLI: `%LOCALAPPDATA%\Hostflip\current\hostflip.exe`

Uninstall: Settings > Apps > Hostflip. That removes the login entry.

### macOS

Signed and notarized. Installs Hostflip.app. The first launch turns on Start at login. macOS may ask you to approve it. The menu item **Start at login — approve in System Settings…** opens Login Items.

Bolt and Unifying receivers need no permission. Bluetooth is unsupported on macOS.

CLI: `Hostflip.app/Contents/MacOS/hostflip`

Uninstall: untick Start at login, Quit, delete Hostflip.app.

### Linux

Unpack the tarball (`hostflip-<version>/`) and run `./install.sh` as your normal user:

```bash
tar -xzf hostflip-linux-x86_64.tar.gz
cd hostflip-*/
./install.sh
```

That puts the binary in `~/.local/bin`, installs a udev rule (sudo once), adds an app-launcher entry, and turns on start at login with a systemd user unit. It starts Hostflip.

| Command | |
|---|---|
| `./install.sh --no-autostart` | Same install, without start at login |
| `./install.sh --uninstall` | Removes the install. Keeps settings, log and cache |

CLI: `hostflip`

### From source

`cargo build --release` (Rust 1.92). macOS Start at login needs the installed app. Linux needs the udev rule from `packaging/linux/install.sh`. See [AGENTS.md](AGENTS.md).

## Find it

Hostflip has no window. Look for a ⇄ icon in the tray or the menu bar.

| Where | |
|---|---|
| Windows | It may sit in the `^` overflow area. |
| Omarchy | Click `<` in the bar's tray. |

A warning-triangle icon means something blocks switching. The menu names the cause and the next step. Examples: no receiver access on Linux (run `install.sh`), two keyboards online, a config error.

The menu shows: status line, keyboard, followers, last switch, Pause / Resume, Start at login, the update item, Open log, About, Quit.

## Updates

| OS | |
|---|---|
| Windows, macOS | A quiet check runs about 30 s after start, then daily. **Check for updates…** checks now. When an update exists the item reads **Update to vX — restart**. Click it. Hostflip installs the update and restarts (same options). |
| Linux | **Download updates…** opens the [GitHub releases](https://github.com/realspqrk/hostflip/releases/latest) page. Download the new tarball and run `./install.sh` again. That restarts Hostflip. |

## Configure

Use a config file only when the keyboard and the mouse use different channel orders. Put the same file on every computer.

| OS | File |
|---|---|
| Linux | `~/.config/hostflip/config.toml` |
| macOS | `~/Library/Application Support/hostflip/config.toml` |
| Windows | `%APPDATA%\hostflip\config.toml` |

```toml
[[map]]
follower = "<serial from hostflip status>"
slots = [2, 1, 3]
```

Position is the keyboard channel. The value is that mouse's channel. Here keyboard 1 → mouse 2, 2 → 1, 3 → 3.

Restart Hostflip after editing: Quit, then start it again. On Linux: `systemctl --user restart hostflip`.

A typo shows the warning-triangle icon and **Config error — see log**. Switching stays off until the file is fixed.

## Logi Options+

Keep Logi Options+ if you use it. Turn off its Logitech Flow on computers running Hostflip, so only one tool moves the mouse.

## Commands

| Command | |
|---|---|
| `hostflip` | Tray or menu bar |
| `hostflip run` | Headless agent |
| `hostflip status` | Agent, receivers, paired devices |
| `hostflip autostart enable\|disable\|status` | Start at login |
| `hostflip probe` | Active diagnostic for bug reports. Arms keyboard reporting. |

Use the CLI path in [Install](#install) on Windows and macOS.

## How it works

The keyboard announces the host change (HID++ CHANGE_HOST) about 40 ms before it leaves. Hostflip on that computer sends the mouse to the same channel (about 0.65 s).

```
Easy-Switch on the keyboard
        |
        |  CHANGE_HOST  (~40 ms before the keyboard leaves)
        v
Hostflip on this computer
        |
        |  same channel (~0.65 s)
        v
mouse arrives with the keyboard
```

## Tested

MX Mechanical and MX Master 3S on one Logi Bolt receiver per computer, Logi Options+ running on Windows and macOS.

| OS | Version |
|---|---|
| Windows | 11 25H2 |
| macOS | 26.6 Tahoe |
| Linux | Omarchy 4.5 (Arch) |

Bluetooth is experimental on Windows and Linux. macOS Bluetooth is unsupported in this version (Options+ takes the events over GATT).

## Limits

The mouse's own Easy-Switch button cannot lead: it leaves without an announcement. A keyboard woken from sleep by an Easy-Switch press may not announce.

## Logs

Menu: **Open log**.

| OS | File |
|---|---|
| Linux | `~/.local/state/hostflip/hostflip.log` |
| macOS | `~/Library/Logs/hostflip/hostflip.log` |
| Windows | `%LOCALAPPDATA%\at.spqrk.hostflip\logs\hostflip.log` |

## Troubleshooting

On the computer you are leaving:

1. Hostflip is not paused.
2. `hostflip status` shows the agent running, one keyboard, and the mouse online.
3. **Open log**. Look for `switch to` lines and their result.
4. Check channel order, or the `[[map]]` entry.
5. Found a bug? Open an issue at <https://github.com/realspqrk/hostflip/issues> (no support or response time promised) with the `hostflip status` output and the log lines around the switch.

`hostflip probe` is an active diagnostic (it arms keyboard reporting). Use it for bug reports only.

## Set up with an AI agent

Point the agent at [AGENTS.md](AGENTS.md). Paste:

```
Read AGENTS.md and install Hostflip for this OS. Done only when `hostflip status` shows the agent running plus the expected keyboard and mouse, `hostflip autostart status` is enabled, and the owner confirms one Easy-Switch round where the mouse follows. Follow the safety rules in AGENTS.md.
```

## Credits

Protocol reference: [Solaar](https://github.com/pwr-Solaar/Solaar). The CHANGE_HOST approach follows [CleverSwitch](https://github.com/MikalaiBarysevich/CleverSwitch) and [OpenLogi](https://github.com/AprilNEA/OpenLogi). See also [logitech-flow-kvm](https://github.com/coddingtonbear/logitech-flow-kvm) and [Lunifier](https://github.com/silviuk/Lunifier). Hostflip contains no code from those projects. GPL sources were read for behaviour only.

## Support

Hostflip saves you a reach for the mouse button, many times a day. Building and maintaining it takes time, even in the age of AI. If it helps you, consider sponsoring a beer, or try [PhraseVault](https://phrasevault.app), our text expander. You may enjoy it too.

[GitHub Sponsors](https://github.com/sponsors/realspqrk) · [Ko-fi](https://ko-fi.com/spqrk) · [PayPal](https://paypal.me/realSPQRK) · [Star the repo](https://github.com/realspqrk/hostflip)

## License

[MIT](LICENSE). Made by [Gerhard Petermeir, SPQRK IT-Services](https://github.com/realspqrk).

Logitech, Logi, MX, Easy-Switch, Logi Bolt and Options+ are trademarks of Logitech. Hostflip is independent and not affiliated with or endorsed by Logitech.

**Legal:** provided as is, without warranty of any kind; no liability for device settings it changes. Imprint: SPQRK IT-Services · Gerhard Petermeir, BA MSc · Haag 8, 8344 Bad Gleichenberg, Austria · office@spqrk.net · VAT ATU69739438.
