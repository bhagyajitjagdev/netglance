#!/bin/bash
# make test-ns: the recorder against real kernel counters and a real sysfs,
# inside a private user, network and mount namespace (unshare -rnm). Nothing
# outside it is touched: no real interface, bus or history.
#
# 1. Kinds: a dummy, a veth pair, a bridge, a tun and a WireGuard interface
#    come out as the table in network 2.4 says.
# 2. Totals: traffic through a tun interface that is deleted and made again
#    under the same name; the history's totals match the kernel's counters
#    over both lifetimes within 1%. Traffic across the veth pair moves the
#    kernel's counters and leaves no rows: veth is ignored.
#
# Skipped, not failed, where user namespaces are unavailable.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
recorder=${RECORDER:-$root/target/debug/netglance-recorder}
traffic=$root/tools/ns-traffic.py

if [ "${1:-}" != "--inside" ]; then
    if ! unshare -rnm true 2>/dev/null; then
        echo "test-ns: SKIP: user namespaces are not available here"
        exit 0
    fi
    [ -x "$recorder" ] || { echo "test-ns: build the recorder first" >&2; exit 1; }
    scratch=$root/target/test-ns
    rm -rf "$scratch"
    mkdir -p "$scratch"
    exec unshare -rnm "$0" --inside "$scratch"
fi

scratch=$2
fail() { echo "test-ns: FAIL: $*" >&2; exit 1; }
mount -t sysfs sysfs /sys
ip link set lo up

# 1. Kinds.
ip link add d0 type dummy
ip link add v0 type veth peer name v1
ip link add br0 type bridge
ip tuntap add mode tun dev tunk
wireguard=yes
ip link add wg0 type wireguard 2>/dev/null || wireguard=no
for i in d0 v0 v1 br0 tunk; do ip link set "$i" up; done
"$recorder" --print-interfaces 2>/dev/null >"$scratch/interfaces.json"
python3 -I - "$scratch/interfaces.json" "$wireguard" <<'PY' || fail "kinds"
import json, sys
found = {i["name"]: (i["kind"], i["role"]) for i in json.load(open(sys.argv[1]))}
want = {
    "lo": ("loopback", "ignored"), "d0": ("virtual", "ignored"),
    "v0": ("virtual", "ignored"), "v1": ("virtual", "ignored"),
    "br0": ("bridge", "ignored"), "tunk": ("tunnel", "separate"),
}
if sys.argv[2] == "yes":
    want["wg0"] = ("wireguard", "separate")
bad = {n: (found.get(n), w) for n, w in want.items() if found.get(n) != w}
if bad:
    sys.exit(f"wrong kinds: {bad}")
print("test-ns: kinds right for " + ", ".join(sorted(want)))
PY
[ "$wireguard" = no ] && echo "test-ns: note: no WireGuard module here; its kind was not checked"

# 2. Totals.
export NETGLANCE_DATA_DIR=$scratch/data TZ=UTC GSETTINGS_BACKEND=memory \
    XDG_DATA_HOME=$scratch/xdg XDG_DATA_DIRS=$scratch/xdg \
    DBUS_SESSION_BUS_ADDRESS=unix:path=/nonexistent \
    DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent
unset NETGLANCE_FAKE_ROOT NETGLANCE_TRACE JOURNAL_STREAM
"$recorder" 2>"$scratch/recorder.log" &
pid=$!
trap 'kill $pid 2>/dev/null || true' EXIT
sleep 1

# A tunnel's first life. With nothing attached the recorder samples every
# 5 seconds, so wait for a sample before the interface goes.
coproc first { python3 -I "$traffic" tun tun0 3000 2000; }
read -r ready <&"${first[0]}"
sleep 6
echo >&"${first[1]}"
read -r life1 <&"${first[0]}"
wait "$first_PID"

# The same name again: a new interface, counters from zero.
coproc second { python3 -I "$traffic" tun tun0 1500 2500; }
read -r ready <&"${second[0]}"

veth=$(python3 -I "$traffic" veth v0 500)
read -r v1rx < /sys/class/net/v1/statistics/rx_bytes

kill -TERM $pid
wait $pid || fail "the recorder did not stop cleanly: $(cat "$scratch/recorder.log")"
echo >&"${second[1]}"
read -r life2 <&"${second[0]}"
wait "$second_PID"

python3 -I - "$scratch/data/history.sqlite3" "$life1" "$life2" "$veth" "$v1rx" <<'PY' || fail "totals"
import json, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
rows = dict(((n, (rx, tx)) for n, rx, tx in db.execute(
    "SELECT i.name, sum(d.rx), sum(d.tx) FROM daily d JOIN iface i ON i.id = d.iface_id GROUP BY i.name")))
one, two = json.loads(sys.argv[2]), json.loads(sys.argv[3])
kernel = (one["rx"] + two["rx"], one["tx"] + two["tx"])
got = rows.get("tun0", (0, 0))
for label, k, g in (("received", kernel[0], got[0]), ("sent", kernel[1], got[1])):
    off = abs(g - k) / k * 100
    print(f"test-ns: tun0 {label}: kernel {k}, history {g} ({off:.3f}% apart)")
    if off > 1:
        sys.exit(f"tun0 {label} differs by {off:.2f}%")
sent = json.loads(sys.argv[4])["sent"]
if int(sys.argv[5]) < sent:
    sys.exit(f"v1 received {sys.argv[5]} of {sent} frame bytes")
if any(n in rows for n in ("v0", "v1", "d0", "br0", "lo")):
    sys.exit(f"ignored interfaces have rows: {sorted(rows)}")
print(f"test-ns: veth carried {sent} bytes and left no rows; recorded: {sorted(rows)}")
PY
grep -q "recreated" <(python3 -I -c "
import sqlite3, sys
for kind, iface in sqlite3.connect(sys.argv[1]).execute('SELECT kind, iface FROM event'):
    print(kind, iface)" "$scratch/data/history.sqlite3") && echo "test-ns: the new tun0 was taken as made again" || true
echo "test-ns: PASS"
