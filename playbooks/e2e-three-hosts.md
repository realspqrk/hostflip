# E2E: full Easy-Switch round on three hosts

Goal: prove the mouse follows the keyboard on Linux, Windows and macOS with the current build. Owner presses keys; agent runs everything else. ~10 min.

Hosts: channel 1 = Windows, 2 = macOS, 3 = Linux (this host). `$P` and `$M` are the maintainer's remote-run helpers (SSH to the Windows box / the Mac's GUI-session runner; not part of this repo): `$P run|push <host>` runs PowerShell / copies a file, `$M sync|run|sh` mirrors the repo and runs in the Mac GUI session. `$WIN` is the Windows host alias, `$WD` a writable folder there. All on Bolt receivers. Options+ stays running on Windows/macOS (coexistence is part of the test).

## 1. Build and deploy
```bash
cd ~/Work/hostflip
export CARGO_BUILD_JOBS=2
nice -n 19 ionice -c 3 cargo build --release
nice -n 19 ionice -c 3 cargo xwin build --release --target x86_64-pc-windows-msvc
$P push $WIN target/x86_64-pc-windows-msvc/release/hostflip.exe "$WD/hostflip.exe"
$M sync ~/Work/hostflip && $M run 'cd ~/Code/hostflip && cargo build --release'
```

## 2. Start the three agents (each as a tracked background job, 10 min)
```bash
S=<scratchpad>
timeout 600 ./target/release/hostflip run --log-file $S/e2e-linux.log
$P run $WIN '$p=Start-Process -PassThru -NoNewWindow -FilePath "<WD>\hostflip.exe" -ArgumentList "run","--log-file","<WD>\e2e.log"; if(-not $p.WaitForExit(600000)){$p.Kill()}'
$M run 'cd ~/Code/hostflip; ./target/release/hostflip run --log-file /tmp/hf-e2e.log & p=$!; sleep 600; kill $p; wait $p'
```
Check each log tail shows `state: ready` on the host holding the devices and `waiting for keyboard` elsewhere. Windows stdout only arrives at exit; read its log file instead.

## 3. Owner round
From wherever the devices are: Easy-Switch to the next host, wait 3 s, repeat until all three switches happened. Ask: "did the mouse follow every time?"

## 4. Verdict
```bash
grep -E 'switch to|left after|timed out|NotFollowed' $S/e2e-linux.log
$P run $WIN 'Select-String "<WD>\e2e.log" -Pattern "switch to|left after|timed out"'
$M sh "grep -E 'switch to|left after|timed out' /tmp/hf-e2e.log"
```
Pass = every `switch to chN` followed by `Ok … left after <1000 ms` on the leaving host, and the owner confirms. Copy the Linux log to `docs/e2e-<milestone>-linux.log` when committing.

## Traps
- `pkill -f hostflip` from a tool call kills the tool's own shell (known.md). Use `timeout`/PIDs.
- The Mac receiver must hold the devices on channel 2 (re-paired from BLE 2026-11-30); a BLE channel gives no event next to Options+.
