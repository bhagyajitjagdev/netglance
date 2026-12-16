#!/usr/bin/env python3
"""Writes a short trace starting now, for `netglance --check-recorder`:
five one-second samples of steady Wi-Fi traffic, then nothing.

  tools/now-trace.py OUT
"""
import sys, time

t0 = int(time.time() * 1000)
lines = ["boot check-boot", "iface wlp0s20f3 wifi physical 3"]
rx, tx = 1_000_000, 100_000
for k in range(6):
    if k:
        rx += 2_345_678
        tx += 123_456
    lines.append(f"at {k * 1000} {k * 1000} {t0 + k * 1000} wlp0s20f3={rx},{tx}")
open(sys.argv[1], "w").write("\n".join(lines) + "\n")
