#!/usr/bin/env python3
"""PoC: enable HID++ 1B04 analytics key events on the Easy-Switch keys and log
everything the receiver reports. Optional --follow: on a Host Switch press,
send the mouse to the same channel (CHANGE_HOST 0x1814 setCurrentHost).

Volatile only (no persist bit): the device drops the setting on reconnect.
usage: akey_probe.py /dev/hidrawN KBD_DEV KBD_REPROG_IDX SECONDS [--follow MOUSE_DEV MOUSE_CHG_IDX]
"""
import os
import select
import sys
import time

path, kbd, reprog, secs = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), float(sys.argv[4])
follow = None
if "--follow" in sys.argv:
    i = sys.argv.index("--follow")
    follow = (int(sys.argv[i + 1]), int(sys.argv[i + 2]))

SW = 0x0B
HOST_KEYS = {0x00D1: 1, 0x00D2: 2, 0x00D3: 3}
fd = os.open(path, os.O_RDWR)
t0 = time.monotonic()


def ts():
    return f"{time.monotonic() - t0:8.3f}"


def send(dev, feat, func, params):
    body = bytes([feat, (func << 4) | SW]) + bytes(params)
    os.write(fd, bytes([0x11, dev]) + body.ljust(18, b"\0"))


def read(timeout):
    r, _, _ = select.select([fd], [], [], timeout)
    return os.read(fd, 32) if r else None


def reply(dev, feat, timeout=1.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        d = read(end - time.monotonic())
        if not d or d[1] != dev:
            continue
        if d[2] == 0xFF and d[3] == feat and d[4] & 0x0F == SW:
            return ("ERR", d[5])
        if d[2] == feat and d[3] & 0x0F == SW:
            return ("OK", d[4:])
    return ("TIMEOUT", None)


for cid in HOST_KEYS:
    send(kbd, reprog, 3, [cid >> 8, cid & 0xFF, 0x00, 0x00, 0x00, 0x03])  # akey=1 avalid=1
    st, data = reply(kbd, reprog)
    print(ts(), f"setCidReporting 0x{cid:04X}:", st, data.hex(" ") if isinstance(data, bytes) else data)
    send(kbd, reprog, 2, [cid >> 8, cid & 0xFF])
    st, data = reply(kbd, reprog)
    print(ts(), f"getCidReporting 0x{cid:04X}:", st, data.hex(" ") if isinstance(data, bytes) else data)

print(ts(), f"listening {secs:.0f}s, follow={follow}", flush=True)
pressed = set()
while time.monotonic() - t0 < secs:
    d = read(0.5)
    if not d:
        continue
    note = ""
    if d[2] == 0x41:
        note = f"CONNECTION dev{d[1]} link={'DOWN' if d[4] & 0x40 else 'up'}"
    elif d[1] == kbd and d[2] == reprog and d[3] == 0x20:  # event 2, swid 0 = device notification
        note = "ANALYTICS"
        # payload: up to N (cid, event) pairs
        p = d[4:]
        evs = [(p[i] << 8 | p[i + 1], p[i + 2]) for i in range(0, 15, 3) if p[i] or p[i + 1]]
        note += " " + ", ".join(f"cid=0x{c:04X} ev={e}" for c, e in evs)
        for c, e in evs:
            if c in HOST_KEYS and e == 1 and follow and c not in pressed:
                pressed.add(c)
                ch = HOST_KEYS[c]
                send(follow[0], follow[1], 1, [ch - 1])
                note += f"  -> mouse CHANGE_HOST {ch}"
        if not evs:
            pressed.clear()
    print(ts(), d[:12].hex(" "), note, flush=True)
