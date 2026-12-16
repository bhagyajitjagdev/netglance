#!/usr/bin/env python3
"""Traffic for `make test-ns`, run inside the private network namespace.

  ns-traffic.py tun NAME OUT IN   makes tun interface NAME, sends OUT UDP
                                  datagrams out through it and writes IN
                                  packets into it, prints "ready", and when
                                  a line comes on stdin prints the kernel's
                                  byte counters for the interface's whole
                                  life as JSON and lets it go (it is not
                                  persistent).
  ns-traffic.py veth FROM N       sends N raw Ethernet frames out of FROM
                                  (they arrive on its peer) and prints the
                                  frame bytes sent.

Standard library only.
"""

import fcntl
import json
import os
import socket
import struct
import subprocess
import sys

TUNSETIFF = 0x400454CA
IFF_TUN = 0x0001
IFF_NO_PI = 0x1000
PAYLOAD = b"n" * 1400


def counters(name):
    base = f"/sys/class/net/{name}/statistics/"
    with open(base + "rx_bytes") as rx, open(base + "tx_bytes") as tx:
        return int(rx.read()), int(tx.read())


def checksum(data):
    if len(data) % 2:
        data += b"\0"
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while total >> 16:
        total = (total & 0xFFFF) + (total >> 16)
    return ~total & 0xFFFF


def udp_packet(src, dst, payload):
    udp = struct.pack("!HHHH", 9, 9, 8 + len(payload), 0) + payload
    header = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 20 + len(udp), 0, 0, 64, 17, 0,
        socket.inet_aton(src), socket.inet_aton(dst),
    )
    header = header[:10] + struct.pack("!H", checksum(header)) + header[12:]
    return header + udp


def tun(name, out_count, in_count):
    fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
    fcntl.ioctl(fd, TUNSETIFF, struct.pack("16sH", name.encode(), IFF_TUN | IFF_NO_PI))
    subprocess.run(["ip", "addr", "add", "10.99.0.1/24", "dev", name], check=True)
    subprocess.run(["ip", "link", "set", name, "up"], check=True)
    sender = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    for _ in range(out_count):
        sender.sendto(PAYLOAD, ("10.99.0.2", 9))
        # Read what the kernel sent, so the device's queue never overflows.
        try:
            while os.read(fd, 65536):
                pass
        except BlockingIOError:
            pass
    packet = udp_packet("10.99.0.2", "10.99.0.1", PAYLOAD)
    for _ in range(in_count):
        os.write(fd, packet)
    print("ready", flush=True)
    # Hold the interface until told to let it go.
    sys.stdin.readline()
    rx, tx = counters(name)
    os.close(fd)
    print(json.dumps({"rx": rx, "tx": tx}), flush=True)


def veth(name, count):
    sock = socket.socket(socket.AF_PACKET, socket.SOCK_RAW)
    sock.bind((name, 0))
    frame = b"\xff" * 6 + b"\x02\x00\x00\x00\x00\x01" + b"\x88\xb5" + PAYLOAD
    for _ in range(count):
        sock.send(frame)
    print(json.dumps({"sent": len(frame) * count}), flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "tun":
        tun(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]))
    elif sys.argv[1] == "veth":
        veth(sys.argv[2], int(sys.argv[3]))
    else:
        sys.exit(f"unknown mode {sys.argv[1]}")
