# Prior art and platform research

Research date: 2026-11-30. Scope: projects that make Logitech devices follow an Easy-Switch press, HID++ access per OS next to Logi Options+, device-arrival detection, and vendor risk.
Source code was read from shallow clones of each repo at its default branch on this date. "Unverified" means that no source was found or that sources contradict each other.

## TOC
- [1. Prior art](#1-prior-art)
  - [1.1 Projects that use the leaving host's HID++ signal](#11-projects-that-use-the-leaving-hosts-hid-signal)
  - [1.2 Logitech's own feature: Enhanced Easy-Switch](#12-logitechs-own-feature-enhanced-easy-switch)
  - [1.3 Solaar work in progress](#13-solaar-work-in-progress)
  - [1.4 Projects that use other triggers](#14-projects-that-use-other-triggers)
  - [1.5 Lunifier: exact mechanism](#15-lunifier-exact-mechanism)
  - [1.6 Not prior art for following](#16-not-prior-art-for-following)
- [2. HID++ access per OS with Options+ running](#2-hid-access-per-os-with-options-running)
  - [2.1 Windows](#21-windows)
  - [2.2 macOS](#22-macos)
  - [2.3 Bluetooth (no receiver)](#23-bluetooth-no-receiver)
- [3. Device detection without polling](#3-device-detection-without-polling)
- [4. Firmware and Options+ changes, legal and ToS](#4-firmware-and-options-changes-legal-and-tos)
- [5. Implications for Hostflip](#5-implications-for-hostflip)

---

## 1. Prior art

### 1.1 Projects that use the leaving host's HID++ signal

| Project | License | Activity | Language | OS | Trigger | Transport |
|---|---|---|---|---|---|---|
| [CleverSwitch](https://github.com/MikalaiBarysevich/CleverSwitch) | GPL-3.0-or-later | created 2026-02, last push 2026-11-28, 132 stars, AUR and Homebrew packages | Python + ctypes hidapi | Linux, macOS, Windows | 0x1B04 analytics (byte 9 = `0x03`), divert fallback, x1814 event 0 | Bolt, Unifying, BT (macOS BT also over GATT) |
| [OpenLogi](https://github.com/AprilNEA/OpenLogi) | MIT OR Apache-2.0 (app); HID++ crate `openlogi-hidpp` 0BSD | last push 2026-11-30, ~26k stars | Rust (async-hid) | Linux, macOS, Windows | x1814 event 0, divert, analytics | receiver + BT |
| [Solaar PR #3339](https://github.com/pwr-Solaar/Solaar/pull/3339) / [#3338](https://github.com/pwr-Solaar/Solaar/pull/3338) (f1n3d) | GPL-2.0 | open, not merged | Python | Linux | x1814 event 0 | Bolt, BT |
| [Solaar PR #3259](https://github.com/pwr-Solaar/Solaar/pull/3259) (dafik) | GPL-2.0 | open | Python | Linux | x1814 event 0 mapped to "Host Switch Channel N" keys for rules | Bolt |
| [slaycio/logitech-easyswitch-sync](https://github.com/slaycio/logitech-easyswitch-sync) | none stated | 2026-10 | PowerShell P/Invoke | Windows | x1814 event 0 via blocking `ReadFile` | BT only |
| [LeeHoffka/SwiGi](https://github.com/LeeHoffka/SwiGi) | MIT | 2026-03 | Python hidapi | macOS, Windows, Linux | x1814 notification; pings the keyboard about every 250 ms | BT only |
| [axle-h/software-kvm](https://github.com/axle-h/software-kvm) | MIT | 2026-10 | Python | Linux | HID++ 1.0 `0x41` link-down after recent input (a heuristic) | Bolt/Unifying |
| [burakatmaca/logi-switch-sync](https://github.com/burakatmaca/logi-switch-sync) | MIT | 2026-11 | Python/PS | macOS, Windows | receiver `0x41` disconnect notification (a heuristic) | Bolt only |
| [aguessous/Logitech-MX-Auto-Switch](https://github.com/aguessous/Logitech-MX-Auto-Switch) | MIT | 2025-12 | PowerShell + hidapitester | Windows | "hardware polling" for keyboard disconnect | Bolt/Unifying |
| [omar16100/logi_mx_auto_switch](https://github.com/omar16100/logi_mx_auto_switch) | MIT | 2026-09 | Python + hidapitester | macOS | polls HID enumeration every 1 s; keyboard gone twice = switch | BT only |
| [DrOeti/MouseFollow](https://github.com/DrOeti/MouseFollow) | MIT | 2026-11 | Python hidapi | Windows (others untested) | polls device list every 0.25 s | BT only |
| [coddingtonbear/logitech-flow-kvm](https://github.com/coddingtonbear/logitech-flow-kvm) | MIT | already analysed | Python | Linux | arriving host reports over the network | receiver |

Details that matter:

**CleverSwitch: the closest match, nearly the same design as Hostflip.**
- It enables analytics with `setCidReporting` byte 9 = `0x03` ("avalid + analyticsKeyEvt, hardware-confirmed"). That is the 6th parameter byte Hostflip uses. Source: [`hidpp/constants.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/hidpp/constants.py), [`set_report_flag_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/set_report_flag_subscriber.py).
- It falls back to diverting when analytics is "silently rejected": the K850 echoes `setCidReporting` but ignores it ([`analytics_rejection_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/analytics_rejection_subscriber.py)).
- **It detects another app's `setCidReporting` that clears analytics or divert on the Easy-Switch CIDs, and re-arms them.** It can do this because it sees other apps' replies on its own handle ([`parser.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/parser/parser.py) `ExternalUnsetFlagEvent`, [`external_unset_flag_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/external_unset_flag_subscriber.py)).
- It also handles x1814 event 0 (`payload[0]` = departing host, `payload[1]` = target, both 0-based) for keyboards that ack analytics but never send it, such as the MX Keys S ([`change_host_notification_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/change_host_notification_subscriber.py); bug [#102](https://github.com/MikalaiBarysevich/CleverSwitch/issues/102)).
- It sends the **same channel index** to every device with 0x1814. It does not match host names ([`host_change_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/host_change_subscriber.py)).
- Its code says: "Peer apps (e.g. Logi Options+) reuse our sw_ids, so only a reply to the call just sent is ours" ([`info_task.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/task/info_task.py)).
- Its README says it "runs alongside Logi Options+ and Solaar" ([README](https://github.com/MikalaiBarysevich/CleverSwitch#features)).
- Issue [#113](https://github.com/MikalaiBarysevich/CleverSwitch/issues/113): an MX Keys S on firmware RBK 81.01 over Bolt sent **no** announcement at all, only `0x41`. After a firmware update it sends x1814 event 0. The maintainer's conclusion: "No Logitech mouse announces a press of its own Easy-Switch button", and guessing from the disconnect caught RF dropouts (152 spurious fires in 3.5 days, [PR #112](https://github.com/MikalaiBarysevich/CleverSwitch/pull/112)).

**OpenLogi: Rust, permissive licenses, implements all three signals plus Options+ cookie interop.**
- From the [`session/host_switch.rs`](https://github.com/AprilNEA/OpenLogi/blob/main/crates/openlogi-device/src/session/host_switch.rs) module doc:
  - "Announcement: … Logi Options+ relies on this alone for a keyboard with version 2 or later that reports `ANNOUNCES_HOST_CHANGE` … When the keyboard reports the capability, the session leaves the reporting of its host keys alone."
  - "After an announcement or an analytics report the keyboard is already leaving … does not write to the keyboard again: such a write waits for a keyboard that is gone (#1623)."
- [`openlogi-hidpp/src/feature/change_host.rs`](https://github.com/AprilNEA/OpenLogi/blob/main/crates/openlogi-hidpp/src/feature/change_host.rs) has two items it marks REVERSE-ENGINEERED from Options+ 2.8:
  - x1814 **v2 `getCapabilities` (fn 4), bit 0 = "announces host change"**;
  - event 0 `{from, to}`.
  - It also decodes `getHostInfo` capability bit 0 = `ENHANCED_HOST_SWITCH`.
- Config `host_switch_targets` ([CONFIGURATION.md](https://github.com/AprilNEA/OpenLogi/blob/main/docs/CONFIGURATION.md)): a linked device moves "to its slot whose host name (HID++ 0x1815) matches the keyboard's new slot, and otherwise to the slot with the same number". The agent also writes the mouse's 0x1814 cookies, "so that Logi Options+ on the keyboard's other hosts moves the same devices".
- Its README says: "Quit Logi Options+ … first. Only one application can own a receiver at a time." This is OpenLogi's policy, because it reconfigures devices. CleverSwitch shows that a pure listener-forwarder can coexist.

### 1.2 Logitech's own feature: Enhanced Easy-Switch
- Logi Options+ feature on Windows and macOS only. It needs Options+ "installed and running on **all computers**" and Bolt or BT; Unifying is not supported. Channel numbers do not have to match. The link is set up on one computer, with at most 2 mice per keyboard. Mouse-button presses move only the mouse, and a mouse in deep sleep stays behind ([Logitech support](https://support.logi.com/hc/en-us/articles/38848802088855-Enhanced-Easy-Switch-Feature-Guide-Support)). It arrived in Options+ 2.3.875545 ([Neowin](https://www.neowin.net/news/logitech-is-making-switching-mice-and-keybaords-between-computers-much-easier/)).
- The mechanism was reverse-engineered in [Solaar #3228](https://github.com/pwr-Solaar/Solaar/issues/3228):
  - **Link stored on the mouse.** The mouse's x1814 fn 2 `getCookies` returns 1 byte per host. Each byte is a hash of the keyboard's unit ID: `h = rotl3(h ^ b)` over the ASCII **decimal** string of the unit ID (javispedro). fn 3 sets the cookie (`<host index> <value>`).
  - **The keyboard announces**: x1814 event 0 `[current, target]`, about 38–40 ms before it drops the link (f1n3d, MX Mechanical Mini, firmware RBK 72.03, x1814 **V2**; javispedro, MX Keys S). f1n3d adds: "Options+ 2.5 added the MX Mechanical family to Enhanced Easy-Switch."
  - **Options+ on the leaving host sends the mouse `getCookies → getHostInfo → setCurrentHost(channel whose x1815 name equals the keyboard's target-channel name)`.** It matches by host name only, with no index fallback.
  - **Name reset trap.** Some devices (MX Mechanical Mini B367, M750) reset the x1815 name of their *current* slot to `Logitech Bolt receiver` on every reconnect. Options+ rewrites the computer name on every connection; Solaar writes it only once per process. So after the first reconnect, an Options+ host can no longer find the Linux host by name ([PR #3338](https://github.com/pwr-Solaar/Solaar/pull/3338)).
  - Options+ device catalog flags `leadCoupledEasySwitch` (MX Keys S) and `followCoupledEasySwitch` (MX Master 3S) in `/Library/Application Support/Logi/LogiOptionsPlus/devices.json` ([CleverSwitch #102 comment](https://github.com/MikalaiBarysevich/CleverSwitch/issues/102)).

### 1.3 Solaar work in progress
- Issue [#3228](https://github.com/pwr-Solaar/Solaar/issues/3228) (open) is the feature request.
  - pfps (maintainer): "The Host Switch keys can produce 'analytics' events … Extending Solaar to use this capability seems possible." Nobody has implemented the analytics path in Solaar.
  - javispedro: the MX Keys S Host Switch keys are "not as reprogrammable nor divertable", but the x1814 notification arrives.
- [PR #3339](https://github.com/pwr-Solaar/Solaar/pull/3339) (open, draft) adds a new `easy_switch.py`:
  - on x1814 event 0 it sends each linked device `getHostInfo`, `getCookies`, `setCurrentHost` (name match);
  - "Nothing is ever sent to the departing keyboard … no retry … not switched later than 3 s";
  - Linux→Mac 5/5; setCurrentHost went out 0.6–1.0 s after the event, "most of that time the mouse needed to answer the first request".
- [PR #3338](https://github.com/pwr-Solaar/Solaar/pull/3338) (open) rewrites this computer's name into the current x1815 slot on every connection. It also fixes:
  - reply matching: "Solaar matches replies only by feature index, function and software ID, so a reply to another program's request can be taken instead";
  - a UTF-8 split across the 14-byte name chunks (real crash on 1.1.20, `’s Mac mini`).
- Issue [#3367](https://github.com/pwr-Solaar/Solaar/issues/3367) (open), MX Mechanical B366 + MX Anywhere 3S **over Bluetooth**:
  - the keyboard sends the CHANGE HOST notification "about 150 ms before it drops the Bluetooth link";
  - a Solaar rule on `Feature: CHANGE HOST` + `TestBytes` runs an external `mx-push-mouse` script;
  - the event is lost if it arrives during Solaar's ~6 s re-initialisation after a reconnect (133 requests at ~45 ms each over BT).
- Solaar is GPL-2.0, repo created 2012-09-11, ~9.6k stars (`gh repo view pwr-Solaar/Solaar`). The [Solaar docs](https://pwr-solaar.github.io/Solaar/capabilities) say notifications are only sent for diverted actions. That statement predates the analytics findings.

### 1.4 Projects that use other triggers
These are not "follow the keyboard" projects. They switch everything on an edge, hotkey or IPC call.
- [Lunifier](https://github.com/silviuk/Lunifier) (MIT): screen edge, hotkey or tray. See 1.5.
- [jenkasia/tagalong](https://github.com/jenkasia/tagalong) (MIT, BT only): watches the F-key layer, because "pressing one tells the computer nothing before the keyboard leaves" ([TECHNICAL.md](https://github.com/jenkasia/tagalong/blob/main/docs/TECHNICAL.md)). The analytics and x1814 findings contradict that statement. On Windows it uses `RegisterHotKey`, because "Windows keeps keyboard reports to itself".
- [saimanish1/logitech-ipc-protocol](https://github.com/saimanish1/logitech-ipc-protocol) (MIT): drives `ChangeHost` through the Options+ agent IPC (Unix socket on macOS, named pipe on Windows).
  - Options+ 2.7 added a client code-signing check on the Windows pipe; the workaround uses the UI's Chrome DevTools relay.
  - Fragile, and it depends on reverse-engineering Logitech software (see section 4).
- Others, all with a manual or edge trigger: [KonradFoit/logi-kvm](https://github.com/KonradFoit/logi-kvm), [TwoAyEm/LogiSwitch](https://github.com/TwoAyEm/LogiSwitch), [marcocosta97/mxswitch](https://github.com/marcocosta97/mxswitch), [casab/AutoSwitchKVM](https://github.com/casab/AutoSwitchKVM), [dion-labs/deskmux](https://github.com/dion-labs/deskmux), [SeanTMill/SoftKVM](https://github.com/SeanTMill/SoftKVM), [AeyeOps/aeo-kvm](https://github.com/AeyeOps/aeo-kvm).
- [PixlOne/logiops](https://github.com/PixlOne/logiops) (GPL-3.0, Linux) has a `ChangeHost` action for gestures and buttons. It has no follow feature and no analytics: `gh search issues` for "analytics" and "host switch" returns only [#195](https://github.com/PixlOne/logiops/issues/195) and Flow request [#23](https://github.com/PixlOne/logiops/issues/23).
- No Hacker News or Reddit threads turned up in web search (unverified: the search engine coverage of Reddit is poor).

### 1.5 Lunifier: exact mechanism
Source: `master` (Python, [`lunifier/hidpp.py`](https://github.com/silviuk/Lunifier/blob/master/lunifier/hidpp.py)) and branch `2.0` (native C#, `src/windows/Lunifier.Windows/Core/HidppEngine.cs`).
- **It never listens for a keyboard press.** The trigger is the cursor at a screen edge, a hotkey or the tray. It then sends `setCurrentHost` to all devices, keyboard included, in parallel threads.
- Python path: cython `hid` (hidapi) `enumerate(0x046D)`. Receivers are grouped as:
  - `(0xFF00, 0x0001)` or path contains `col01` → short path;
  - `(0xFF00, 0x0002)` or `col02` → long path.
  - Long writes `11 <slot> <feat> 0x10 <ch>` go to the long (Col02) handle. A short fallback `10 <slot> <feat> 0x1E <ch>` goes to the Col01 handle.
- BT: `(0xFF43, 0x0202)`, device index `0xFF`. It resolves 0x1814 through ROOT.
- **Anti-pattern:** when resolution fails, it blind-writes fn 1 to the guessed feature indices `0x09, 0x08, 0x0A, 0x0B, 0x07`. That sends function 1 to unrelated features.
- Linux: direct `/dev/hidraw`, with a `solaar config … change-host` CLI fallback.
- C# 2.0 path:
  - enumerates with SetupDi + `HidD_GetPreparsedData`/`HidP_GetCaps` (usage page, usage);
  - opens with `CreateFile(GENERIC_READ|GENERIC_WRITE, FILE_SHARE_READ|FILE_SHARE_WRITE, FILE_FLAG_OVERLAPPED)`;
  - writes with overlapped `WriteFile`, falling back to `HidD_SetOutputReport` and then `HidD_SetFeature`.
- The optional BT P2P link (RFCOMM channel 4, JSON) carries only the cursor position and clipboard, not the switch itself (`src/common/protocol_spec.md`).

### 1.6 Not prior art for following
[abd3lraouf-studios/logitech-layout-auto-switcher](https://github.com/abd3lraouf-studios/logitech-layout-auto-switcher) is an event-driven HID++ 0x4531 agent for Windows and macOS. It is useful only as another example of a coexisting HID++ agent.

---

## 2. HID++ access per OS with Options+ running

### 2.1 Windows
- **Shared open works.**
  - hidapi's `open_device` always uses `FILE_SHARE_READ|FILE_SHARE_WRITE` ([hidapi `windows/hid.c`](https://github.com/libusb/hidapi/blob/master/windows/hid.c), line ~375).
  - The Rust crate's `windows-native` backend does the same ([hidapi-rs `src/windows_native/mod.rs`](https://github.com/ruabmbua/hidapi-rs/blob/master/src/windows_native/mod.rs)).
  - CleverSwitch and Lunifier open the receiver while Options+ runs.
- **Separate collections.**
  - The receiver's HID++ interface (Bolt/Unifying `MI_02`) appears as `…&Col01` = `(0xFF00, 0x0001)` short report `0x10` (7 bytes) and `…&Col02` = `(0xFF00, 0x0002)` long report `0x11` (20 bytes). Unifying adds `Col03`, the DJ collection, as seen in the log in [CleverSwitch #59](https://github.com/MikalaiBarysevich/CleverSwitch/issues/59).
  - **Each collection accepts only its own report ID.** CleverSwitch's `ReportIdWriteRouter`: "Windows exposes the short and long HID++ reports as separate collections, and each one accepts only its own report ID" ([`write_router.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/gateway/write_router.py)).
  - hidapi pads a write up to the collection's `OutputReportByteLength` (`hid.c` ~1114–1132).
  - **Reads:** short notifications (`0x41` link, HID++ 1.0 `0x8F` errors, register replies) arrive on Col01. 2.0 events and replies arrive on Col02. Read **both** handles; CleverSwitch runs "one reader thread per HID collection" ([device-lifecycle.md](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/docs/architecture/device-lifecycle.md)).
  - CleverSwitch waits until both collections have been listed before it treats a Windows receiver as present. They arrive as separate hotplug events.
- **Every handle sees every input report, including other apps' replies.**
  - Evidence: CleverSwitch parses Options+'s `setCidReporting` echoes and must filter replies to its sw_id plus feature plus function, "because peer apps (e.g. Logi Options+) reuse our sw_ids" (see 1.1).
  - Microsoft's docs describe a ring buffer per top-level collection (default 32 reports, [HidD_SetNumInputBuffers](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/hidsdi/nf-hidsdi-hidd_setnuminputbuffers)). They do not say explicitly that each file handle has its own buffer (unverified in docs, confirmed in practice by CleverSwitch).
- **Conflicts with Options+.**
  - Options+ issues its own `setCidReporting` on reconnect. CleverSwitch built `ExternalUnsetFlagSubscriber` to re-arm when a peer clears analytics or divert on `0x00D1..D3` (1.1). The source does not name which peer did it (unverified).
  - CleverSwitch #113 notes the Options+ agent "runs its own competing HID++ polling on every reconnect".
  - No report of Options+ swallowing notifications on Windows was found.

### 2.2 macOS
- **hidapi opens exclusively by default.**
  - `hidapi_darwin.h`: "By default on Darwin platform all devices opened by HIDAPI … are opened in exclusive mode (see kIOHIDOptionsTypeSeizeDevice)", and "During the initialisation by hid_init - this property is set to 1". Available since 0.12.0 ([hidapi_darwin.h](https://github.com/libusb/hidapi/blob/master/mac/hidapi_darwin.h)).
  - `mac/hid.c` maps 0 to `kIOHIDOptionsTypeNone` and 1 to `kIOHIDOptionsTypeSeizeDevice`.
  - CleverSwitch: `hid_init()` first, then `hid_darwin_set_open_exclusive(0)` before the first open ([`transport.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/hidpp/transport.py)).
- **Rust `hidapi` crate (2.6.7).**
  - Feature `macos-shared-device` calls `hid_darwin_set_open_exclusive(0)` right after `hid_init` inside `HidApi::new()`. Docs: "For backward compatibility this is an opt-in" ([hidapi-rs lib.rs](https://github.com/ruabmbua/hidapi-rs/blob/master/src/lib.rs)).
  - `HidApi::set_open_exclusive(bool)` and `HidDevice::is_open_exclusive()` are also available at runtime (`src/macos.rs`).
- **Input Monitoring (TCC `kTCCServiceListenEvent`).**
  - CleverSwitch requires it on macOS for every transport ([README "Supported setups"](https://github.com/MikalaiBarysevich/CleverSwitch#supported-setups), [troubleshooting](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/docs/troubleshooting.md)).
  - CleverSwitch's IOHIDManager *hotplug* manager "is never opened, so it needs no Input Monitoring permission". Only device opens need it.
  - TCC is triggered by keyboard usages ([SDL hidapi patch](https://discourse.libsdl.org/t/sdl-hidapi-mac-only-enumerate-iohiddevices-that-are-likely-to-be-joysticks/43964), [Apple forum 804793](https://developer.apple.com/forums/thread/804793): a vendor-page device opens and SetReport works, but **input reads fail** without the grant).
  - **Unverified:** whether opening only the Bolt receiver's vendor-page interface needs the grant. Assume yes: Hostflip needs input reports, and all prior art requires the grant.
  - Grants attach to the *responsible* binary. A rebuilt unsigned binary loses its grant ([SwiGi README](https://github.com/LeeHoffka/SwiGi)). Under tmux the tmux server is responsible ([omar16100 troubleshooting](https://github.com/omar16100/logi_mx_auto_switch/blob/main/docs/troubleshooting.md)).
- **BLE HID on macOS 26.**
  - Opening a BLE HID device that exposes keyboard usages (MX Keys **and** MX Master 3) needs Input Monitoring **and** a root client. Log signature: `IOHIDLibUserClient … privilegedClient : No`; error `0xE00002C1`. Source: [omar16100 troubleshooting](https://github.com/omar16100/logi_mx_auto_switch/blob/main/docs/troubleshooting.md), verified on macOS 26.
  - [saimanish1](https://github.com/saimanish1/logitech-ipc-protocol/blob/master/logi-options-ipc-reverse-engineering.md) claims "no combination of permissions … sudo" works. That contradicts omar16100 (root works) and CleverSwitch (works next to Options+ through GATT). **Unverified;** the three are probably different macOS versions or open modes.
- **macOS BLE + Options+: the reporting channel problem.**
  - CleverSwitch: "HID++ reporting is bound to the transport channel that armed it … Logi Options+ … arms over GATT … a hardware test with GATT disabled and Logi Options+ running received no Easy-Switch press at all."
  - So it subscribes to the Logitech GATT characteristic `00010001-0000-1000-8000-011f2000046d`. It prepends `11 FF` to the 18-byte payloads and writes with `response=True`, because write-without-response was silently dropped ([macos-ble.md](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/docs/architecture/macos-ble.md)).
  - CoreBluetooth needs the Bluetooth TCC permission instead of root (CleverSwitch #109 user: "had to give permission to Terminal to monitor inputs and bluetooth").
  - macOS 27 made BLE requests slow; re-arming took 8–10 s ([CleverSwitch #121](https://github.com/MikalaiBarysevich/CleverSwitch/issues/121)).
- Mac tools named in the brief:
  - LinearMouse, Mac Mouse Fix: no Easy-Switch or HID++ follow code found; not examined further.
  - hidapitester: a plain hidapi CLI, so exclusive by default on mac. omar16100 runs it as root.
  - Solaar has no supported macOS build (not checked further).

### 2.3 Bluetooth (no receiver)
- **Collection.** Usage page `0xFF43`, usage `0x0202`, long report `0x11` only, device index `0xFF`. Same on Windows, macOS and Linux ([tagalong TECHNICAL.md](https://github.com/jenkasia/tagalong/blob/main/docs/TECHNICAL.md); Lunifier `USAGE_PAGE_BLUETOOTH`; CleverSwitch `HIDPP_BT_USAGE_LONG = 0x0202`).
  - Linux: the whole device is one hidraw node under `hid-logitech-hidpp`.
  - Windows: a separate `0xFF43/0x0202` collection. Lunifier writes with `WriteFile`, then falls back to `HidD_SetOutputReport`.
- **The leaving host does get the announcement over BT.**
  - Linux, MX Mechanical: CHANGE HOST notification ~150 ms before the link drops ([Solaar #3367](https://github.com/pwr-Solaar/Solaar/issues/3367)).
  - Windows, MX Keys S: x1814 notification "roughly half a second before the keyboard's own disconnect" ([slaycio](https://github.com/slaycio/logitech-easyswitch-sync)).
  - macOS: works through GATT (CleverSwitch).
- **Sending CHANGE_HOST to a BT mouse works from the leaving host:** omar16100 (macOS, root), DrOeti (Windows), Solaar #3367 (Linux).
  - A device that gets `setCurrentHost` "leaves at once without replying" ([tagalong](https://github.com/jenkasia/tagalong/blob/main/docs/TECHNICAL.md)). Success = the mouse disappears from enumeration (omar16100).
  - BT devices drop off enumeration when idle and come back under new registry IDs (omar16100). Re-enumerate before each send.
- **Windows BT presence:** "a switched-away BT device's interfaces are removed, so no extra Bluetooth signal is needed" (CleverSwitch device-lifecycle.md).

---

## 3. Device detection without polling
| Path | Mechanism | Source |
|---|---|---|
| Receiver, any OS | Enable receiver notifications with HID++ 1.0 register `0x00` write `10 FF 80 00 00 09 00` (wireless + software present; Solaar shows `0x000900`). Ask for fake arrivals of all paired devices with `10 FF 80 02 02 00 00`. Then HID++ `0x41` (`10 <slot> 41 <proto> <flags> <wpid>`) per link up and down. | CleverSwitch [`receiver_arming_subscriber.py`](https://github.com/MikalaiBarysevich/CleverSwitch/blob/main/src/cleverswitch/subscriber/receiver_arming_subscriber.py); Solaar `show` output in [#3228](https://github.com/pwr-Solaar/Solaar/issues/3228); axle-h `kvm.py` |
| Linux | udev netlink monitor (group 2 = after rules, so the uaccess ACL is applied) for hidraw add/remove | CleverSwitch device-lifecycle.md |
| macOS | `IOHIDManager` matching VID 046D with matching and removal callbacks on its own CFRunLoop thread, **never opened** (no TCC). Read only ProductID in the callbacks; `IOHIDDeviceRef` values get reused. | CleverSwitch device-lifecycle.md; [IOHIDManager.h](https://opensource.apple.com/source/IOKitUser/IOKitUser-1445.1.3/hid.subproj/IOHIDManager.h.auto.html) (`IOHIDManagerRegisterDeviceMatchingCallback` / `…RemovalCallback`) |
| Windows | `CM_Register_Notification` for `GUID_DEVINTERFACE_HID`. Parse the PID from the symbolic link (USB `VID_046D&PID_xxxx`, BLE `VID&02046D_PID&xxxx`). Callbacks run on the system thread pool; never call `CM_Unregister_Notification` from inside a callback, because it waits for callbacks in flight. | CleverSwitch device-lifecycle.md; [CM_Register_Notification](https://learn.microsoft.com/en-us/windows/win32/api/cfgmgr32/nf-cfgmgr32-cm_register_notification) |
| BT, any OS | The OS arrival API is the only signal (no receiver `0x41`). | CleverSwitch |

The OS APIs cover receiver plug/unplug and BT presence. `0x41` covers devices behind a receiver, whose OS node stays put. On Windows the receiver's Col01 and Col02 arrive as two events.

---

## 4. Firmware and Options+ changes, legal and ToS
- **Firmware changes alter behaviour in both directions.**
  - MX Keys S firmware RBK 81.01 announced nothing; after an update it sends x1814 event 0 ([CleverSwitch #113](https://github.com/MikalaiBarysevich/CleverSwitch/issues/113)). logitech-ipc-protocol names "MX Keys S firmware 81.2.17+" as the Enhanced Easy-Switch minimum ([README](https://github.com/saimanish1/logitech-ipc-protocol)).
  - x1814 is **V2** on MX Mechanical Mini firmware RBK 72.03 (Solaar #3228).
  - The MX Keys S acks analytics on 0x1B04 but never sends analytics events (CleverSwitch #102).
  - Bolt firmware has anti-rollback, so no downgrade is possible ([Logitech](https://support.logi.com/hc/articles/4404724352663)).
- **Options+ changes:**
  - 2.7 code-signed its agent IPC pipe, which broke third-party IPC clients ([logitech-ipc-protocol](https://github.com/saimanish1/logitech-ipc-protocol)).
  - No report was found of an Options+ release blocking third-party raw HID++ (unverified: absence of evidence).
  - Options+ rewrites the host name on every connection and re-sends reporting settings on reconnect (sections 1.2 and 2.1).
- **Logitech publishes HID++ documentation:**
  - [Logitech/cpg-docs](https://github.com/Logitech/cpg-docs): "public documentation for the protocols used to interact with some Logitech devices", plus a public Google Drive folder that includes x1814/x1815 (pfps in #3228). The x1814 spec "stops before" fn 4 and event 0 ([OpenLogi change_host.rs](https://github.com/AprilNEA/OpenLogi/blob/main/crates/openlogi-hidpp/src/feature/change_host.rs)).
  - The kernel drivers `hid-logitech-dj.c` and `hid-logitech-hidpp.c` carry "Copyright (c) 2011 Logitech" ([kernel.org](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/plain/drivers/hid/hid-logitech-hidpp.c)).
  - Solaar has existed since 2012 and OpenLogi has ~26k stars. No takedown or legal action against third-party HID++ tools was found (unverified: absence of evidence).
- **ToS:** Logitech's software license forbids decompiling or reverse-engineering *Logitech software* ([Logitech software license agreement](https://www.logitech.com/en-us/tos/software-license-agreement)). That covers analysing the Options+ binary or IPC (OpenLogi's "reverse-engineered from Options+ 2.8" notes; logitech-ipc-protocol). It does not cover talking HID++ to hardware you own. Not legal advice.

---

## 5. Implications for Hostflip

**Contradictions and gaps in the current approach:**
1. **Analytics is not the main signal; x1814 event 0 is.**
   - Options+ uses only the announcement for keyboards with x1814 ≥ v2 and `getCapabilities` (fn 4) bit 0 set (OpenLogi, Solaar PR #3339).
   - `known.md` already logs this event 8 ms after the release on our MX Mechanical.
   - Analytics is the fallback for keyboards without the capability; CleverSwitch does both.
   - Some keyboards (MX Keys S) ack analytics but never send it. Old firmware sends neither (CleverSwitch #102, #113).
2. **Index-only following breaks interop with Options+ hosts.**
   - Options+ matches the mouse slot by **x1815 host name** (Solaar #3228, PR #3338).
   - If Hostflip runs on Linux and Options+ with Enhanced Easy-Switch on Windows/macOS, the Options+ hosts move the mouse *to* the Linux host only when the keyboard's slot name for Linux is right. Some keyboards reset it to `Logitech Bolt receiver` on every reconnect.
   - Our setup has Options+ on JARVIS and the Mac mini, so this applies directly.
3. **macOS Bluetooth is not plain hidapi.**
   - With Options+ running, presses can arrive only over GATT (CleverSwitch).
   - Opening BLE HID devices with keyboard usages may need root on macOS 26 (omar16100).
   - The Bolt path on macOS is the easy case: non-exclusive hidapi plus Input Monitoring.
4. **Mouse-initiated switches cannot be followed from HID++.** No mouse announces its own button (CleverSwitch #113, known.md). A disconnect heuristic gave 152 false fires in 3.5 days (CleverSwitch PR #112). Do not add one.

**Copy:**
- Detection order (OpenLogi):
  - resolve x1814; if its version is ≥ 2, call fn 4; if bit 0 is set, rely on event 0 and **leave 0x1B04 reporting alone**, so we do not fight Options+ over CID reporting;
  - otherwise arm analytics (`flags_hi = 0x03`);
  - verify the echo; if analytics is rejected, mark the device unsupported (our keys are not divertable).
- Listen to x1814 event 0 on **every** keyboard anyway (OpenLogi found a K880 that announces without the capability bit).
- Re-arm analytics:
  - on every keyboard `0x41` link-up;
  - and when another app's `setCidReporting` echo clears avalid/akey on `0x00D1..D3`. Parse the reply bytes, as CleverSwitch's `ExternalUnsetFlagEvent` does.
- After the event, **never write to the keyboard** (OpenLogi #1623, Solaar PR #3339).
  - Send the mouse `getHostInfo` (x1815) and cache it.
  - Pick the mouse slot whose name equals the keyboard's target slot name. If no name matches, fall back to the same index; that is OpenLogi's choice, while Options+ has no fallback. Expose the fallback as a setting.
  - Then send `setCurrentHost` once, with no retry, under a 3 s deadline. Expect about 1 s of mouse wake latency.
- Keep this computer's name in the current x1815 slot of keyboard and mouse on every connection, written only when it differs (Solaar PR #3338). This keeps Options+ hosts on other channels able to follow us.
- Optional interop: write the mouse's x1814 cookies = `rotl3`-XOR hash of the keyboard unit ID (decimal ASCII). Options+ hosts that have no Hostflip then also move the mouse (OpenLogi `host_switch_targets`; Solaar #3228).
- Windows: one handle per collection (Col01 short, Col02 long), one reader per handle. Route each write by report ID. Treat a receiver as present only when both collections are listed.
- Reply matching: match device index, feature index, function, **sw_id and echoed parameters** (x1815 host index and offset). Options+ reuses sw_ids. Use a distinctive sw_id anyway (range 0x1–0xF).
- macOS: enable the `hidapi` crate feature `macos-shared-device` (or call `set_open_exclusive(false)` before opening). Run a never-opened IOHIDManager for hotplug. Document the Input Monitoring grant per signed binary; sign the build so the grant survives updates.
- Reuse candidate: `openlogi-hidpp` (0BSD), which has x1814 v2 caps and event decode, x1815 and 0x1B04 analytics. Alternatively keep `crates/hidpp` and port its x1814 v2 and cookie logic. CleverSwitch is GPL-3.0: read it for behaviour, do not copy code into an MIT crate.

**Avoid:**
- Blind writes to guessed feature indices (Lunifier).
- Disconnect-based guessing (axle-h, burakatmaca, aguessous, omar16100 polling, CleverSwitch PR #112).
- Pinging the keyboard every 250 ms (SwiGi): it costs battery and floods requests to a keyboard that is leaving.
- Long re-initialisation after a reconnect that blocks the event path. Solaar loses events for ~6 s over BT (#3367). Handle event 0 and analytics before any settings work.
- The Options+ IPC route (code-signing checks, ToS).
- Assuming "Only one application can own a receiver" (OpenLogi). That is a policy choice, not an OS limit.

**Open (verify on hardware):**
- Does our MX Mechanical report x1814 ≥ v2 with fn 4 bit 0? Does event 0 arrive with analytics **not** armed?
- macOS Bolt: does opening the `0xFF00` interface prompt for Input Monitoring?
- Windows: does Options+ 2.9 clear our analytics flag on reconnect, and how quickly?
- Does the MX Master 3S reset its x1815 current-slot name on reconnect?
