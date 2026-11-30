# followup.md

Out-of-scope side tasks, one line each.

## TOC
- [Open](#open)

## Open
- Unifying (C52B) slot names: pairing register `0x2B5` sub-page `0x20+n` not implemented (probe reads Bolt `0x50+n`/`0x60+n` only).
- Options+ swid: read it off the Windows/macOS probe logs (unrelated replies are tagged `swid N`); keep `--swid` default clear of it.
- More than one receiver: probe uses receiver 0 only; grouping is by (pid, serial, interface) and untested with two identical receivers.
- macOS Bluetooth: CoreBluetooth GATT transport (Logitech char `00010001-0000-1000-8000-011f2000046d`) so event 0 arrives next to Options+; first test hidapi BLE with Options+ quit (known.md).
- Host-name repair + Options+ mouse cookies + name-based channel mapping (deferred by review, see docs/architecture.md).
- Mouse-led follow (needs a network peer between hosts).
- Engine caches "produced an event 0" per serial in memory only: after an agent restart a v2 keyboard with `getCapabilities` bit 0 clear (K880-like) gets analytics armed again until its first event 0. Persist it if that arming turns out to bother Options+.
- setCurrentHost ack is matched on devnum + feature + fn + swid only (the PoC ack's params are all zero, no echo to check); one write in flight per follower makes that unambiguous except for an ack arriving after its 3 s window, which is attributed to the next write. Check on hardware whether the ack echoes a non-zero target (ch2/ch3 capture).
- Hotplug paths need hardware runs: receiver replug on Linux (udev group 2), Windows (Col01/Col02 arrive separately), macOS (IOHIDManager callbacks without IOHIDManagerOpen).
- Linux "permission denied" state: point to `70-hostflip.rules` / `./install.sh` in the tray text (the rule itself ships in the tarball since 0.1.0).
- Update test 0.1.0 -> next release (playbooks/release.md section 10): needs an owner tray click ("Update to vX") on the test install; do it with the next real change, not a README-only release.
- About is a submenu (version, "Not affiliated with Logitech", repo link) because the ksni backend has no dialog; native About panel on macOS/Windows if wanted.
- "Last switch" menu line shows channel and outcome only (no local time without a tz crate).
- Idle-mouse latency (known.md "Follow latency"): one departure took 2981 ms against the 3 s success window, so a slower one would show "timed out" although the mouse moved. Confirm with 1 min idle vs. moving-mouse switches, then widen the window (TDD, Codex review).
- A second launch from the GUI (Windows Run key, double-click) exits 3 silently; consider a message box or a "already running" notification.
- AUR `hostflip-bin`: deferred (no AUR account); the GitHub tarball is the Linux channel. If it comes: a packaged `/usr/lib/systemd/user` unit vs the per-user unit `autostart enable` writes.
- Linux tray without an SNI watcher (non-SNI desktops): no automatic fallback to headless; document `hostflip run`.
- Windows tray glyph (white with dark rim) not yet checked on a light Windows 11 taskbar.
- Identification cache is trusted from link-up until the inventory confirms it (~1 s): a firmware update that moved CHANGE_HOST's feature index would be decoded with the old index in that window. Firmware is not readable before the inventory.
