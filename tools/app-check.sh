#!/bin/sh
# Task 4.1, run inside tools/headless.sh (a private session bus): one
# instance of the app, which gapplication can reach and a second launch
# reuses. Needs APP_ID and BIN. Starting it by D-Bus activation from
# nothing is left to the real session: this private bus has no service
# folders, and dbus-broker would start services through the real systemd.
set -eu
path="/$(echo "$APP_ID" | tr . /)"
windows() {
    gdbus introspect --session --dest "$APP_ID" --object-path "$path/window" 2>/dev/null | grep -c "node /" || true
}
"$BIN" >/dev/null 2>&1 &
first=$!
i=0
until [ "$(windows)" -ge 1 ]; do
    i=$((i + 1)); [ $i -lt 100 ] || { echo "app-check: FAIL: no window"; kill $first; exit 1; }
    sleep 0.1
done
gapplication action "$APP_ID" show-history
gapplication launch "$APP_ID"
start=$(date +%s%N)
timeout 5 "$BIN" >/dev/null 2>&1 || { echo "app-check: FAIL: a second launch did not hand over"; kill $first; exit 1; }
took=$(( ($(date +%s%N) - start) / 1000000 ))
sleep 0.3
n=$(windows)
kill -0 $first 2>/dev/null || { echo "app-check: FAIL: the first instance went away"; exit 1; }
kill $first; wait $first 2>/dev/null || true
[ "$n" = 1 ] || { echo "app-check: FAIL: $n windows after launch, action and a second start"; exit 1; }
echo "app-check: one instance and one window after gapplication action, gapplication launch and a second start (it handed over in ${took} ms)"
