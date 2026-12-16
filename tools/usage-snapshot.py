#!/usr/bin/env python3
"""Owner checks 7.1, 7.2 and 7.4: the kernel's byte counters beside the
recorder's totals, before and after a suspend, an unplug or a download.

  tools/usage-snapshot.py save FILE      before
  tools/usage-snapshot.py compare FILE   after: what each moved, per interface

The recorder is asked over D-Bus (History1.GetTotals, which includes bytes
not written yet); the history file is never opened. Both readings cover the
same fixed window, starting a day before the first snapshot, so the
difference is what was recorded between them. Each end can miss up to one
sample (1 second) of traffic, so compare over minutes, not seconds.
NETGLANCE_DEVEL=1 asks the development recorder instead of the daily build's.
"""
import json
import os
import subprocess
import sys
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

APP_ID = "io.github.bhagyajitjagdev.Netglance" + (".Devel" if os.environ.get("NETGLANCE_DEVEL") else "")
BUS_NAME = APP_ID + ".Recorder"
PATH = "/" + BUS_NAME.replace(".", "/")
HISTORY = "io.github.bhagyajitjagdev.Netglance.History1"


def kernel():
    links = json.loads(subprocess.run(["ip", "-s", "-j", "link"], capture_output=True, check=True, text=True).stdout)
    return {l["ifname"]: [l["stats64"]["rx"]["bytes"], l["stats64"]["tx"]["bytes"]] for l in links if l["ifname"] != "lo"}


def recorded(bus, names, start):
    out = {}
    for name in names:
        try:
            reply = bus.call_sync(BUS_NAME, PATH, HISTORY, "GetTotals",
                                  GLib.Variant("(sxx)", (f"iface:{name}", start, start + 40 * 86400)),
                                  GLib.VariantType("(tt)"), Gio.DBusCallFlags.NO_AUTO_START, 5000, None)
            out[name] = list(reply.unpack())
        except GLib.Error:
            pass  # not an interface the recorder counts
    return out


def snapshot(start):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    k = kernel()
    return {"at": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "t": time.time(), "start": start,
            "boot": open("/proc/sys/kernel/random/boot_id").read().strip(),
            "kernel": k, "recorder": recorded(bus, k.keys(), start)}


def mb(n):
    return f"{n / 1e6:,.3f} MB"


def main():
    if len(sys.argv) != 3 or sys.argv[1] not in ("save", "compare"):
        sys.exit(__doc__)
    if sys.argv[1] == "save":
        start = int(time.time()) - 86400
        with open(sys.argv[2], "w") as f:
            json.dump(snapshot(start), f, indent=1)
        print(f"saved {sys.argv[2]}")
        return
    before = json.load(open(sys.argv[2]))
    after = snapshot(before["start"])
    print(f"{before['at']} to {after['at']} ({after['t'] - before['t']:.0f} s)")
    if before["boot"] != after["boot"]:
        print("a reboot came between: the kernel's counters started again; compare the recorder alone")
    for name in sorted(set(before["recorder"]) | set(after["recorder"])):
        r0, r1 = before["recorder"].get(name), after["recorder"].get(name)
        k0, k1 = before["kernel"].get(name), after["kernel"].get(name)
        if not (r0 and r1):
            print(f"{name}: recorded only {'before' if r0 else 'after'}")
            continue
        drx, dtx = r1[0] - r0[0], r1[1] - r0[1]
        line = f"{name}: recorder {mb(drx)} down, {mb(dtx)} up"
        if k0 and k1 and before["boot"] == after["boot"]:
            krx, ktx = k1[0] - k0[0], k1[1] - k0[1]
            pct = lambda r, k: f"{(r - k) / k * 100:+.3f}%" if k else "n/a"
            line += f"; kernel {mb(krx)} down, {mb(ktx)} up; difference {pct(drx, krx)} down, {pct(dtx, ktx)} up"
        elif k0 and not k1:
            line += f"; the interface is gone (kernel last read {mb(k0[0])} down, {mb(k0[1])} up at the first snapshot)"
        print(line)


if __name__ == "__main__":
    main()
