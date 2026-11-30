# known.md

Source of truth for traps that cost time. Check before protocol, probe or packaging work.

## TOC
- [HID++ protocol facts (verified)](#hid-protocol-facts-verified)
- [Probing traps](#probing-traps)
- [Rust / hidapi traps](#rust--hidapi-traps)
- [Hosts](#hosts)

## HID++ protocol facts (verified)
- Easy-Switch keys on MX Mechanical (CIDs `0x00D1..0x00D3`, REPROG_CONTROLS_V4 `0x1B04` v5) are **not divertable**, only flag `analytics_key_events`. Diverting is impossible; analytics reporting works.
- Enable: `setCidReporting` (fn 3), params `CID_hi CID_lo flags_lo remap_hi remap_lo flags_hi`; `flags_hi = 0x03` (akey + avalid). Needs the 6th byte, which Solaar 1.1.20 never sends (TODO in `hidpp20.py` `_setCidReporting`). Read back via `getCidReporting` (fn 2): byte 5 = `0x01`.
- Event: feature 0x1B04, function/event 2 with **swid 0** (`11 dd ff 20 ...`), payload `CID_hi CID_lo state` (1 = press, 0 = release). Replies to our own fn-2 requests look similar (`ff 2B`): match `byte3 == 0x20` exactly, never `>>4 == 2`.
- Timing (2026-11-30, Bolt, Linux): press → release 140 ms → CHANGE_HOST event (`0x1814`, event 0) 8 ms → link down 35 ms. The leaving host learns the target channel **before** the keyboard leaves.
- Mouse follow: `CHANGE_HOST` (`0x1814`) fn 1 `setCurrentHost`, param 0-based channel. Ack took ~1 s (mouse idle), then mouse link down. Works.
- Analytics flag is volatile: gone after the keyboard reconnects. Re-arm on every `0x41` link-up of the keyboard.
- On keyboard reconnect Solaar re-sends `setCidReporting` for ~40 CIDs (without the 6th byte); coexist by re-arming after the burst.
- MX Master 3S bottom Easy-Switch button: **no** advance notice. Link just drops (no 0x1814 event, button not in its 1B04 list). Mouse-led follow needs a network peer (arriving host tells source host). v0.1 = keyboard-led only.
- Keyboard sleep: requests to a sleeping keyboard time out (no reply). On wake it reconnects (`0x41` link up) and the analytics flag is gone → re-arm on every link-up covers sleep too. Open: a sleeping keyboard woken *by* an Easy-Switch press — does the old host get the event? Test on the Rust probe.
- Feature indexes differ per device/firmware: resolve via ROOT `getFeature` (fn 0) every time, never hardcode (here: kbd 1B04=8, 1814=9; mouse 1814=10).
- Solaar uses a **fixed swid `0x0B`** (`SOLAAR_SOFTWARE_ID` in `logitech_receiver/base.py`); the PoC used `0x0B` too, so its replies were indistinguishable from Solaar's. Hostflip uses `0x0C`. Taken: `0x07` OpenRGB, `0x0A` LGSTrayEx, `0x0D` G HUB, `0x0F` firmware. Options+ swid unknown.
- Error reply layout: `FF` (2.0) / `8F` (1.0), then the **request's** `sub` (byte 3), `addr` (byte 4), code (byte 5). Easy to shift by one.
- Receiver answers for absent devices with HID++1.0 errors: `0x04` connect fail = paired, link down (other host); ping to an empty slot = `0x09`; Bolt pairing register on an empty slot = `0x08`.
- Bolt pairing info works while the device is on another host: read long register `0x2B5` = short `10 ff 83 b5 5N` (wpid LE at params 2-3, kind = params[1] & 0x0F), codename `10 ff 83 b5 6N 01` (len params[2], chars from params[3]; e.g. `MX MCHNCL`). N = devnum.
- Keyboard CHANGE_HOST event 0 = `[from, to]` 0-based: `11 02 09 00 02 00` = ch3 → ch1 (matches OpenLogi/Solaar PR #3339; Options+ relies on it). Sent ~8 ms after key release, before link down, **without** any arming. Gated by 0x1814 v2+ `getCapabilities` (fn 4) bit 0. Primary signal; analytics = fallback for keyboards that don't announce.
- This keyboard stores host 3's name as `"Logitech Bolt receiver"` (reset on reconnect): Options+ hosts match the mouse by HOSTS_INFO name, so rewrite our own slot name on connect (Solaar PR #3338). See `docs/research/prior-art.md`.

- macOS BLE (2026-11-30, Options+ 2.x running): opening the keyboard/mouse IOHIDDevice (`FF43/0202` inside it) fails `0xE00002E2` until **Input Monitoring** is granted to the responsible app; then it opens shared **without root**. HID++ requests work, but CHANGE_HOST event 0 **never arrives** on the hidapi handle (keyboard just disappears). Matches CleverSwitch: Options+ arms over GATT `00010001-0000-1000-8000-011f2000046d`. → macOS BLE cut from v0.1; v0.2 needs a CoreBluetooth GATT transport. Untested: same without Options+.
- macOS Bolt receiver vendor collection opens and reads **without** Input Monitoring (verified, both before and after the grant).
- TCC test harness: wrap the binary in a Developer-ID-signed `.app` (`LSUIElement`), launch with `open -n -W --stdout F --stderr F App.app --args …` from the runner; `IOHIDRequestAccess(1)` adds it to Input Monitoring (off); owner toggles it on once.

- Receiver setup (Bolt, Linux, 2026-11-30): register 0x00 already reads `0x000900` with Solaar running (wireless + software present), so read-modify-write sends nothing. `10 ff 80 02 02` (fake arrivals) is answered within ~15 ms by one `0x41` per paired slot, devices on another host flagged link-down (`0x40`), then the echo `10 ff 80 02 00 00 00`.
- HID++ 1.0 register **errors do not echo the selector**: `10 ff 8f 83 b5 08 00` for every empty 0x2B5 sub-page. Parallel pairing reads on one receiver steal each other's errors: serialize receiver-register requests per link and flush buffered input first. A lock alone is not enough when replies are fanned out by another thread: the driver may hand the previous holder's error to the next holder after that one sent its request. Workers drop reports timestamped before their own latest request.
- ROOT `getFeature` replies carry index/type/version only, no feature id: two clients with the same swid asking for different features accept each other's replies. Hence `hostflip status` never talks HID++ while an agent runs; it prints the agent's `hostflip-status.json` (next to the lock).
- `setCurrentHost` ack has no usable target echo (captured acks are all-zero params): with two writes to one follower in flight, an ack cannot say which. Engine keeps one in flight per follower and queues a newer switch behind it.
- `10 ff 8f 80 03 02 00` (twice) follows `0x41` events on this host: someone's register-0x03 write rejected. Not ours (also in the PoC logs).

- Windows + Options+ 2.9 (2026-11-30): Options+ talks with **swid 0xD**; on device arrival it re-inits for ~2 s, arms analytics (`setCidReporting … flags_hi 03`) on many CIDs itself and writes HOSTS_INFO names (fn 3). swid 0xB also appears on Windows (no Solaar there), so 0xB is not Solaar-only. Our swid 0xC stayed clear. Follow worked (mouse moved ch1→ch3).

- Windows follow **confirmed Hostflip** (control 2026-11-30: Options+ alone, no Hostflip → mouse did not follow): 44.334 event 0 (0→2) + our setCurrentHost; 45.175 Options+ (swid D) CHANGE_HOST fn 2 to the mouse; 45.193 mouse link down; our ack never came (`docs/poc-windows-follow.log`). Options+'s fn 2 call is a read, not a switch. The missing ack is normal: success = ack or follower link-down within 3 s. Options+ also rewrote JARVIS's own slot-1 name to "Logitech Bolt receiver".

- macOS App Nap (2026-11-30, signed `Hostflip.app`, `LSUIElement`, launched via `open`): the agent's settle timer fired only after the owner clicked on the Mac, so the keyboard linked up 6 times in 64 s without an inventory and its event 0 was not decoded. Headless `run` from a shell never showed it. Fix: `NSProcessInfo beginActivityWithOptions:reason:` (`UserInitiatedAllowingIdleSystemSleep | LatencyCritical`), token held for the process lifetime (`appnap.rs`), plus the persisted identification cache.
- macOS Bolt (2026-11-30, Options+ running): event 0 `[1,2]` (ch2→ch3) at 30.669, our setCurrentHost same ms, keyboard down 30.706, mouse down 31.408, no ack (mouse leaves before acking). Receiver path needs no Input Monitoring. **All three OSes verified on Bolt.**
- Follow latency on 0.1.0 (2026-11-30, 15 switches over 3 hosts, all Ok): 12 acked or left in 18–50 ms. The slow ones were the first switch after the mouse sat untouched: link up 11 s → 909 ms, 20 s → 2981 ms (no ack, link-down just inside the 3 s window), 56 s → 1065 ms; quick repeats (1–3 s) took 20–150 ms. Likely the idle mouse polls its radio less often (unconfirmed).

## Probing traps
- `pkill -f <name>` from a Bash tool call matches the tool's own shell command line and kills it (exit 144). Use `pgrep -f 'python -I akey'` / kill by PID.
- Background probes must have a long window (≥5 min): the owner needs time to reach the keyboard.

## Rust / hidapi traps
- hidapi (Linux hidraw backend) lists the Bolt HID++ interface **twice** (`FF00/0001` and `FF00/0002`, same `/dev/hidraw2`). Dedupe by path or every report arrives twice. On Windows the two are separate paths (`&col01`/`&col02`): route writes by report id.
- macOS non-exclusive open: hidapi crate feature `macos-shared-device` (calls `hid_darwin_set_open_exclusive(0)` in `HidApi::new`), plus explicit `HidApi::set_open_exclusive(false)`; probe checks `HidDevice::is_open_exclusive()` and refuses an exclusive handle.
- Windows: hidapi's default C backend (`hid.c`) builds under `cargo xwin`; `windows-native` not needed. Both open `FILE_SHARE_READ|FILE_SHARE_WRITE`.
- macOS can't be built here (hidapi's build.rs runs `cc -arch arm64`), but type-checks with a stub C compiler that only creates the `-o`/`-Fo` file: `CC_aarch64_apple_darwin=<stub> AR_aarch64_apple_darwin=ar cargo check --target aarch64-apple-darwin` (separate `CARGO_TARGET_DIR`).
- `HidDevice` is `Send`, not `Sync`: one reader thread per handle owns it and also performs the writes routed to it (10 ms poll).
- Mixed links (receivers + BT devices, each with its own devnum space, BT = `0xFF`): one Session per link, all reader threads feed one hub; a link's transport parks other links' reports in their inboxes, so a 1 s follow request on one link neither loses nor re-times the others. Timestamp at the reader thread, not at parse time.
- BT direct devices: no `0x41`; presence = enumeration (rescan every 3 s) and read errors on the open handle. Hold off reopening a just-died path (stale enumeration entries).
- Edition 2024 reserves `gen` (use `generation`). `File::try_lock` (single-instance lock) needs Rust 1.89: workspace `rust-version` is 1.89.
- `tray-icon` 0.27 / `muda` 0.22 need Rust 1.92 (workspace `rust-version`). `default-features = false, features = ["ksni"]`: no GTK; ksni brings zbus with its own async-io executor thread.
- tray-icon queues every `TrayIconEvent` (Windows: each hover `Move`) in an unbounded channel unless a handler is set: set a no-op `TrayIconEvent::set_event_handler`.
- Windows: thread messages (`PostThreadMessageW`) are dropped while a menu's modal loop runs; wake the UI thread with `PostMessageW` to a message-only window instead.
- Windows binary is GUI subsystem (no console window at login); CLI subcommands `AttachConsole(ATTACH_PARENT_PROCESS)` only when no std handle is set (redirection keeps working). In cmd the prompt returns before the output.
- Linux autostart from the tray: plain `systemctl --user enable/disable`. `--now` would start a second agent (lock, exit 3) or stop the tray itself. The unit has `RestartPreventExitStatus=3` so a lock clash does not restart-loop.
- `ksni` menu verification without screenshots: `busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems`, then `busctl --user --json=short call <name> /MenuBar com.canonical.dbusmenu GetLayout iias -- 0 -1 0` and click with `Event isvu <id> clicked s "" 0`.
- Driver backlog: a report read at 6 s but handled at 8.5 s must not let the 8 s retry timer fire first. `Engine::handle` advances timers only to a report's receipt time; the driver drains the channel, sorts by receipt time, then ticks once to wall time.
- `hostflip status` without an agent takes the instance lock while it inventories (a few seconds): an agent started meanwhile exits 3 (systemd does not restart it, `RestartPreventExitStatus=3`).
- A source file restored with its old mtime (e.g. by a parallel reviewer reverting a temporary test) leaves cargo's test binary "Fresh" and stale: `cargo clean -p <crate>`.
- `/tmp` here is a 7.8 GB tmpfs: put the macOS stub-check `CARGO_TARGET_DIR` under `target/mac-stub`, not in a temp dir.
- This Linux host binds the Bolt receiver with `hid-generic` (no `hid-logitech-dj`): no per-device hidraw nodes, only `hidraw0..2` for the receiver.
- Windows: Velopack installs to `%LOCALAPPDATA%\<packId>` (`Hostflip`), case-insensitively the same folder as a `hostflip` data dir, and removes it on uninstall. Local state lives in `%LOCALAPPDATA%\at.spqrk.hostflip` (2026-11-30).
- `set -o pipefail` + `cmd | grep -q`: grep exits at the first match, `cmd` gets SIGPIPE, the pipeline fails although it matched (`pack-macos.sh` reported "No hardened runtime" on a correctly signed app). Capture first, then match.

## Hosts
| channel | host | receiver | Logi software |
|---|---|---|---|
| 1 | JARVIS (Win11 26200) | Bolt `046D:C548` | Options+ 2.9, Logi Bolt app |
| 2 | Mac mini (macOS 26.6.2) | Bolt (`idProduct` 50504 = 0xC548), paired 2026-11-30 (was BLE) | Options+ |
| 3 | omarchy (Linux 7.2) | Bolt `046D:C548`, `/dev/hidraw2` = HID++ iface | Solaar 1.1.20 |
