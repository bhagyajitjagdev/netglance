#!/bin/bash
# make failure-drill (task 7.7): the recorder when its history cannot be
# written, inside a private user and mount namespace, with a private bus,
# settings and compositor (tools/headless.sh). Nothing outside is touched.
#
# 1. A full disk: the history on a 512 KiB tmpfs, which a file fills while
#    the recorder runs. The recorder stays up and the speeds keep coming;
#    Health says disk-full and the app shows its notice. When the file goes,
#    Health is ok again and the history holds every byte: none were lost.
# 2. A damaged copy: that history with its pages after the first
#    overwritten. Health says damaged, the file is left exactly as it was,
#    and the app shows the notice. When the file is moved aside, recording
#    starts again in a new one.
#
# Needs APP_ID and SCHEMAS (a compiled schema folder); the Makefile sets
# both. Screenshots of the app in each state go to target/failure-drill/.
# Skipped, not failed, where user namespaces are unavailable.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
recorder=${RECORDER:-$root/target/debug/netglance-recorder}
app=${APP:-$root/target/debug/netglance}
out=$root/target/failure-drill

case "${1:-}" in
"")
    if ! unshare -rm true 2>/dev/null; then
        echo "failure-drill: SKIP: user namespaces are not available here"
        exit 0
    fi
    mkdir -p "$out/disk" "$out/damaged"
    exec unshare -rm "$0" --mounted
    ;;
--mounted)
    mount -t tmpfs -o size=512k tmpfs "$out/disk"
    GSETTINGS_SCHEMA_DIR=$SCHEMAS exec "$root/tools/headless.sh" "$0" --inside
    ;;
--inside) ;;
*) echo "usage: $0" >&2; exit 2 ;;
esac

name=$APP_ID.Recorder
path=/${name//.//}
# The interfaces' names are the same in every build.
interfaces=io.github.bhagyajitjagdev.Netglance
fail() { echo "failure-drill: FAIL: $*" >&2; kill "${pid:-0}" 2>/dev/null || true; exit 1; }
ok() { echo "ok   $*"; }
# A property of the recorder, as plain text.
prop() {
    gdbus call --session --dest "$name" --object-path "$path" \
        --method org.freedesktop.DBus.Properties.Get "$interfaces.$1" "$2" 2>/dev/null |
        sed -e "s/^(<'\{0,1\}//" -e "s/'\{0,1\}>,)$//"
}
# Waits up to $3 seconds for a property to read $4.
wait_for() {
    local i=0
    while [ "$(prop "$1" "$2")" != "$4" ]; do
        i=$((i + 1))
        [ $i -le $(($3 * 2)) ] || return 1
        sleep 0.5
    done
}
recent() {
    gdbus call --session --dest "$name" --object-path "$path" \
        --method "$interfaces.History1.GetRecent" 10 2>/dev/null | grep -c "uint64" || true
}
start() {
    DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent NETGLANCE_DATA_DIR=$1 \
        NETGLANCE_TRACE=$out/trace.txt "$recorder" 2>>"$out/recorder.log" &
    pid=$!
}
stop() {
    kill "$pid"
    wait "$pid" || fail "the recorder exited with status $?"
}

# Settings: a commit every 10 seconds, the shortest allowed.
gsettings set "$APP_ID" commit-interval-s 10
# Wi-Fi moving 50 kB a second for longer than the drill lasts. The recorder
# takes one line at each wake-up, every 5 seconds while no bar is attached,
# and its clock is the trace's: lines 5 seconds apart keep it near real time.
python3 -I - "$out/trace.txt" <<'PY'
import sys, time
t0 = int(time.time() * 1000)
lines = ["boot drill-boot", "iface wlan0 wifi physical 3"]
for k in range(3000):
    lines.append(f"at {k * 5000} {k * 5000} {t0 + k * 5000} wlan0={1_000_000 + 250_000 * k},{100_000 + 25_000 * k}")
open(sys.argv[1], "w").write("\n".join(lines) + "\n")
PY

# 1. A full disk.
start "$out/disk/history"
wait_for History1 Health 15 ok || fail "the recorder did not start"
sleep 11
[ -s "$out/disk/history/history.sqlite3" ] || fail "no history was written"
dd if=/dev/zero of="$out/disk/filler" bs=4k 2>/dev/null || true
wait_for History1 Health 30 disk-full || fail "Health reads '$(prop History1 Health)', not disk-full"
ok "a full disk reads as disk-full"
kill -0 "$pid" 2>/dev/null || fail "the recorder stopped"
notice=$(prop Panel1 Notice)
[ -n "$notice" ] || fail "no notice for the bar and the app"
ok "the notice: $notice"
sleep 6
[ "$(recent)" -gt 0 ] || fail "no speeds while the disk is full"
ok "the speeds keep coming"
"$app" --dump-ui window-recorder-dark "$out/disk-full.png" >/dev/null
rm "$out/disk/filler"
wait_for History1 Health 30 ok || fail "Health still reads '$(prop History1 Health)' with space again"
ok "with space again, Health is ok"
"$app" --dump-ui window-recorder-dark "$out/disk-recovered.png" >/dev/null
stop
python3 -I - "$out/disk/history/history.sqlite3" <<'PY' || fail "bytes were lost"
import sqlite3, sys
db = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
rx, tx = db.execute("SELECT sum(rx), sum(tx) FROM daily").fetchone()
last_rx, last_tx = db.execute("SELECT rx, tx FROM counter_state WHERE name = 'wlan0'").fetchone()
want = (last_rx - 1_000_000, last_tx - 100_000)
print(f"ok   the history holds {rx:,} / {tx:,} bytes; the counters moved {want[0]:,} / {want[1]:,}")
sys.exit(0 if (rx, tx) == want else 1)
PY

# 2. A damaged copy.
cp "$out/disk/history/history.sqlite3" "$out/damaged/history.sqlite3"
size=$(stat -c %s "$out/damaged/history.sqlite3")
python3 -I - "$out/damaged/history.sqlite3" <<'PY'
import sys
with open(sys.argv[1], "r+b") as f:
    f.seek(4096)
    rest = len(f.read())
    f.seek(4096)
    f.write(bytes([0xA5]) * rest)
PY
before=$(sha256sum <"$out/damaged/history.sqlite3")
start "$out/damaged"
wait_for History1 Health 30 damaged || fail "Health reads '$(prop History1 Health)', not damaged"
ok "a damaged file reads as damaged"
ok "the notice: $(prop Panel1 Notice)"
sleep 11
[ "$(sha256sum <"$out/damaged/history.sqlite3")" = "$before" ] || fail "the damaged file was changed"
[ "$(stat -c %s "$out/damaged/history.sqlite3")" = "$size" ] || fail "the damaged file changed size"
ok "the damaged file is left as it was"
"$app" --dump-ui window-recorder-dark "$out/damaged.png" >/dev/null
mkdir -p "$out/damaged/aside"
mv "$out/damaged/history.sqlite3"* "$out/damaged/aside/"
wait_for History1 Health 30 ok || fail "Health still reads '$(prop History1 Health)' with the file moved aside"
sleep 11
[ -s "$out/damaged/history.sqlite3" ] || fail "no new history was started"
ok "with the file moved aside, a new history is recording"
stop
echo "failure-drill: passed; screenshots in $out"
