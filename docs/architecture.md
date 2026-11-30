# Hostflip architecture (v0.1 draft, for review)

Press Easy-Switch on a Logitech keyboard; every other Logitech device on this host follows to the same computer. Windows, macOS, Linux (Omarchy first). Bolt, Unifying, Bluetooth LE. Coexists with Logi Options+ and Solaar. No network apart from the update check (GitHub Releases, Windows and macOS).

Evidence: [`known.md`](../known.md) (verified on our hardware), [`research/prior-art.md`](research/prior-art.md), [`research/stack-and-release.md`](research/stack-and-release.md).

## TOC
- [Signal model](#signal-model)
- [Components](#components)
- [Engine rules](#engine-rules)
- [Per-OS transport and hotplug](#per-os-transport-and-hotplug)
- [App shell](#app-shell)
- [Packaging and release](#packaging-and-release)
- [Out of scope for v0.1](#out-of-scope-for-v01)
- [Rejected alternatives](#rejected-alternatives)

## Signal model
The **leaving** host acts. It still holds the followers when the keyboard announces its switch.

| Signal | When | Use |
|---|---|---|
| CHANGE_HOST `0x1814` event 0 `[from, to]` (swid 0) | ~8 ms after key release, before link down | **Primary trigger.** Needs 0x1814 v2+ with `getCapabilities` bit 0. No arming. Options+ uses the same event. |
| REPROG_CONTROLS_V4 `0x1B04` analytics event, CID `0x00D1..D3` press | at key press | **Fallback** for keyboards without the announce capability. Volatile, re-armed on every keyboard link-up. |
| Receiver `0x41` link up/down, OS device add/remove | connect, sleep/wake, hotplug | Re-arm, host-name repair, follower bookkeeping. |

Mouse-led switching is impossible without a peer: the mouse leaves silently (verified).

## Components
```
crates/hidpp     pure protocol: framing, Session (swid 0x0C, reply match on devnum+feature+fn+swid+echoed params, timeout), features, receiver registers, event decode. No deps. Fake-transport tests.
crates/hostflip  binary: tray (default, `tray`), `run` (headless agent), `status` (the agent's published snapshot; read-only inventory of its own only when no agent runs, under the lock), `probe` (field diagnostic), `autostart enable|disable|status`
  hid.rs         hidapi links: scan/dedupe, reader thread per handle (timestamps input, dispatches writes, drops stale ones), Hub for the single-threaded tools
  engine/        pure state machine: inventory cache keyed by (link, devnum) + connection generation, roles, the rules below; scenario tests on a fake clock
  driver.rs      driver thread: links, per-(link, slot) worker threads for blocking Session jobs, engine I/O (queued input drained in receipt-time order before timers reach wall time), rescan/reconcile, status snapshot (`hostflip-status.json` next to the lock)
  discovery.rs   blocking jobs: receiver setup, inventory, analytics arming (shared with `status`)
  hotplug/       per-OS device add/remove (udev netlink | CM_Register_Notification | IOHIDManager callbacks)
  config.rs, logfile.rs, dirs.rs, instance.rs   optional TOML slot maps; size-rotated log; per-OS paths; single-instance lock
  devcache.rs    identification cache on disk (`devices.json`, versioned JSON)
  updates.rs     Velopack (Windows/macOS): fast hooks first in `main`, first run enables Start at login, pending update applied only after the lock, check/apply via `GithubSource`
  appnap.rs      macOS: activity assertion against App Nap (tray and `run`)
  tray/          tray-icon + muda menu (status, Pause/Resume, Start at login, Check for updates… (Linux: Download updates…), Open log, About, Quit); glyphs (ready, paused, warning) drawn in code
  autostart.rs   start at login per OS (HKCU Run | SMAppService.mainApp | systemd user unit)
```
One reader thread per HID handle and one worker per (link, slot), all feeding the driver thread over one channel; the driver alone talks to the engine. No async runtime.

## Engine rules
Revised after two independent design reviews (2026-11-30, both "sound with changes").

1. **Roles.** Exactly one leader: the keyboard with 0x1814 (DEVICE_NAME type 0, Host Switch CIDs, or Bolt pairing kind keyboard). Followers: other 0x1814 devices **positively** identified as non-keyboards (device type, or Bolt pairing kind). Unknown type → neither (logged, never written). A keyboard identity, once read, survives later partial inventories (per serial, per run). Never `setCurrentHost` a keyboard. Two leaders online → tray warning, no follow (no guessing).
2. **Inventory first.** On start and on every link (re)appearance: enable receiver notifications (register `0x00`), ask paired slots to announce, resolve feature indexes, read and **cache** each device's current host, host count and names. The switch path never queries the leader. The identification (serial + firmware, name, type and pairing kind, feature indexes and versions incl. CHANGE_HOST caps, 1B04, Easy-Switch CIDs, HOSTS_INFO) is also **persisted** per serial with the link id, slot and wireless PID it was seen at. A link-up in that slot with that PID takes the entry at once, so event 0 decodes before settle + inventory; the inventory still runs, and a different serial or firmware replaces the entry. An event-0-shaped report from a device still unidentified is logged as `missed switch: device not identified yet (<reason>)`.
3. **Trigger.** Always honor CHANGE_HOST event 0 `[from, to]` (0-based, swid 0), whatever `getCapabilities` says (a K880 announces with the bit clear). Arm analytics only on keyboards with 0x1814 < v2, or with `getCapabilities` bit 0 clear that never produced an event 0 (cached per serial). An announcing keyboard (v2+, bit set) is never armed. An analytics press waits 200 ms for event 0, and a press of the current channel is ignored. `from == to` is ignored.
4. **Follow.** Target = same index `to`, unless config maps that follower's slots. Skip followers whose cached host already is `to`; a link-up makes the cached host unknown until re-inventory (unknown is never "already on target"). Send `setCurrentHost` once; success = ack **or** follower link-down within 3 s (BLE often leaves without an ack); one retry only while the follower link is still up, revoked if the ack arrives before it is dispatched. **One `setCurrentHost` in flight per follower:** the ack carries no target, so a newer switch waits until the write in flight resolves (ack, error, link-down, dropped, or 3 s) and an ack counts only for the write in flight; an ack or link-down for an older target never reports the newer one done. Never write to the departing leader.
5. **Nonblocking engine.** The engine is a state machine with timers; reader threads timestamp at receipt; a report advances timers only to its receipt time, and the driver feeds all queued input (sorted by receipt time) before it ticks to wall time. Writes carry a deadline and a transition generation and are dropped at dispatch when stale or revoked. A pending analytics press keeps its leader's identity, so a direct (BLE) keyboard leaving right after the press still triggers. A sleeping mouse never delays another device, Pause or the UI.
6. **Debounce per transition** (leader serial + link generation + `to`), not a global window. A newer transition cancels unsent work.
7. **Coexistence.** Never open exclusive. swid `0x0C` (Solaar 0x0B, G HUB 0x0D, firmware 0x0F). Match replies on feature-specific echoed params. Options+ "Enhanced Easy-Switch" may also move the mouse: same index → harmless duplicate; docs tell users to turn it off where Hostflip runs. On the analytics fallback, arm after settle and read the flag back once.
8. **Settle** is an engine timer (Bolt re-init ~0.8 s, BLE up to ~6 s). An event 0 during settle still triggers.
9. **States** shown in the tray: discovering, ready, unarmed/unsupported, permission denied, paused, last switch (ok / timed out / why). Pause cancels queued writes; already-sent commands and device flags persist.
10. **Known limits (documented, not hidden).** A sleeping keyboard woken *by* an Easy-Switch press may not announce to the old host (test pending). Follow is index-based: pair channels in the same order on every device, or map them. Mouse-led follow is impossible without a network peer.

Deferred (followup): host-name repair (fights Options+, UTF-8 chunk traps), Options+ mouse cookies, name-based mapping.

## Per-OS transport and hotplug
| OS | Receiver | Bluetooth | Hotplug | Permission |
|---|---|---|---|---|
| Windows | 2 collections (short Col01 incl. `0x41`, long Col02), shared; open only when both are listed | 0xFF43 collection | `CM_Register_Notification` (HID interface GUID) | none |
| macOS | 1 IOHIDDevice, `macos-shared-device`; opens and reads **without** Input Monitoring (verified) | inside the keyboard/mouse IOHIDDevice: open = `0xE00002E2` until Input Monitoring is granted (verified); events next to Options+ unverified | IOHIDManager matching/removal callbacks | Input Monitoring for BLE (`IOHIDRequestAccess`), `NSInputMonitoringUsageDescription` |
| Linux | hidraw iface 2 (dedupe hidapi's double listing) | hidraw of the BT device | udev netlink (group 2, after `uaccess`), subsystem hidraw | udev `uaccess` rule (ours, `70-hostflip.rules`); needs a seated session |

## App shell
`hostflip` (no subcommand) = agent + tray; `hostflip run` = headless agent for servers. Both take the same single-instance lock (a second agent exits with code 3).

| OS | Tray backend | Main thread | Wake from agent threads |
|---|---|---|---|
| Linux | `tray-icon` `ksni` (StatusNotifierItem + dbusmenu over zbus, own thread; no GTK). Omarchy's Quickshell bar renders it | blocks on the UI channel | none needed |
| Windows | `tray-icon` hidden window | plain Win32 `GetMessageW` loop | `PostMessageW` to a message-only window (survives the menu's modal loop) |
| macOS | `NSStatusItem`, template image, `NSApplicationActivationPolicyAccessory` (menu bar only) | `NSApplication.run` | `dispatch_async_f` on the main queue |

No `tao`/`winit`: the tray needs only a message loop, not windows. The agent runs on its own threads; the driver reports `Output::Status` through a callback, menu clicks arrive through muda's handler, both into one channel drained on the main thread. Quit sends `Command::Shutdown`, waits for the driver to finish, then exits.

Start at login (`autostart.rs`, menu checkbox and `hostflip autostart enable|disable|status`): Windows HKCU `Run` value `Hostflip` = quoted launch path (M3: the Velopack root stub); macOS `SMAppService.mainApp` (signed `.app` only, otherwise "requires the installed app"; `RequiresApproval` opens Login Items settings); Linux `~/.config/systemd/user/hostflip.service` (`WantedBy=graphical-session.target`, `Restart=on-failure`, `RestartPreventExitStatus=3`). The menu only toggles the login entry; the CLI also starts/stops the Linux unit (`--now`).

## Packaging and release
| OS | Build host | Sign | Package | Updates |
|---|---|---|---|---|
| Windows | Omarchy `cargo xwin` → pack in Windows VM | Azure Trusted Signing (vpk) | Velopack per-user Setup.exe | Velopack `GithubSource` |
| macOS | Mac mini, universal | Developer ID + notarize `spqrk-notarize` | Velopack `.pkg` + zip (`LSUIElement`, macOS 13+), "Install for me only" → `~/Applications`; no DMG | Velopack `GithubSource` |
| Linux | Omarchy, x86_64 | n/a (SHA256SUMS) | GitHub tarball: binary, `70-hostflip.rules`, `install.sh` (binary to `~/.local/bin`, udev rule via sudo, user unit via `autostart enable`; `--uninstall`) | "Download updates…" opens the release page |
GitHub Actions: fmt, clippy, tests, cross-build checks. Signing stays local. Release assets: SHA256SUMS (SBOM later). GitHub Releases is the only channel for now (no AUR, winget or Homebrew). `VelopackApp::build().run()` runs first in `main`, before HID or tray; Windows Run key points at the Velopack root stub.

## Out of scope for v0.1
Mouse-led follow (needs a network peer), clipboard, edge switching, Options+ mouse cookies, more than one leader.

## Rejected alternatives
- **Network coordinator** (logitech-flow-kvm): needs a server, pairing and TLS; unnecessary because the leaving host is told in advance.
- **Diverting Easy-Switch keys**: not divertable on MX Mechanical.
- **Polling the keyboard**: OS hotplug + HID++ notifications are the signals. A 60 s enumeration-only reconcile (no HID++ traffic) is kept as insurance against missed OS events.
- **Go**: cgo for HID and tray, no first-party Velopack SDK.
- **Tauri**: no window needed.
