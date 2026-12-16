#!/bin/sh
# Run a command against a private headless GNOME compositor, so windows it
# opens never appear on the desktop.
#
#   tools/headless.sh COMMAND [ARGS...]
#
# Starts a private D-Bus session (dbus-broker with no service folders, so
# nothing can be auto-started on it) and `mutter --headless` with one
# virtual monitor, runs COMMAND with WAYLAND_DISPLAY pointing at it, then
# stops both. Settings are in memory and the config folder is empty, so
# renders do not depend on the user's own GNOME or GTK settings.
#
# HEADLESS_MONITOR sets the virtual monitor size (default 1280x720).
# HEADLESS_SHELL_EXTENSION=DIR runs GNOME Shell with the extension in DIR
# enabled, instead of plain Mutter (keeps the shell log in the run folder).

set -eu

[ $# -gt 0 ] || { echo "usage: $0 COMMAND [ARGS...]" >&2; exit 2; }
for tool in mutter dbus-broker-launch systemd-socket-activate; do
    command -v "$tool" >/dev/null || { echo "$0: $tool is not installed" >&2; exit 1; }
done

runtime=${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR is not set}
dir=$(mktemp -d "$runtime/netglance-headless.XXXXXX")
display="netglance-headless-$$"
broker=""
compositor=""

# Guard: the session's own display variables must be the same afterwards.
session_env() { systemctl --user show-environment 2>/dev/null | grep -E '^(WAYLAND_DISPLAY|DISPLAY)=' || true; }
env_before=$(session_env)

cleanup() {
    env_after=$(session_env)
    if [ "$env_before" != "$env_after" ]; then
        echo "$0: the session environment changed; restoring it" >&2
        printf '%s\n' "$env_before" | while IFS= read -r line; do
            [ -n "$line" ] && systemctl --user set-environment "$line"
        done
    fi
    [ -n "$compositor" ] && kill "$compositor" 2>/dev/null && wait "$compositor" 2>/dev/null
    [ -n "$broker" ] && kill "$broker" 2>/dev/null && wait "$broker" 2>/dev/null
    rm -rf "$dir"
    rm -f "$runtime/$display" "$runtime/$display.lock"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

cat > "$dir/bus.conf" <<'CONF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
    <!-- mutter sends its WAYLAND_DISPLAY here, and dbus-broker-launch would
         forward it to the user's real systemd manager, breaking every app
         the session starts afterwards. -->
    <deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus"
          send_member="UpdateActivationEnvironment"/>
  </policy>
</busconfig>
CONF

# systemd-socket-activate clears the environment; the launcher needs
# XDG_RUNTIME_DIR to start.
systemd-socket-activate -E XDG_RUNTIME_DIR -l "$dir/bus.sock" \
    dbus-broker-launch --scope user --config-file "$dir/bus.conf" \
    >"$dir/broker.log" 2>&1 &
broker=$!

export DBUS_SESSION_BUS_ADDRESS="unix:path=$dir/bus.sock"
export GSETTINGS_BACKEND=memory
export XDG_CONFIG_HOME="$dir/config"
mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
# GNOME's default title bar layout (close button only), as on a real session.
printf '[Settings]\ngtk-decoration-layout=appmenu:close\n' >"$XDG_CONFIG_HOME/gtk-4.0/settings.ini"
# The private bus has no accessibility bus to offer.
export GTK_A11Y=none
unset DISPLAY

if [ -n "${HEADLESS_SHELL_EXTENSION:-}" ]; then
    # GNOME Shell instead of plain Mutter, with this extension installed
    # and enabled in the private folders only (for testing the Netglance
    # Shell extension without logging out).
    uuid=$(sed -n 's/.*"uuid": *"\([^"]*\)".*/\1/p' "$HEADLESS_SHELL_EXTENSION/metadata.json")
    export XDG_DATA_HOME="$dir/data"
    mkdir -p "$XDG_DATA_HOME/gnome-shell/extensions/$uuid" "$XDG_CONFIG_HOME/glib-2.0/settings"
    cp "$HEADLESS_SHELL_EXTENSION"/* "$XDG_DATA_HOME/gnome-shell/extensions/$uuid/"
    export GSETTINGS_BACKEND=keyfile
    printf "[org/gnome/shell]\nenabled-extensions=['%s']\n" "$uuid" \
        >"$XDG_CONFIG_HOME/glib-2.0/settings/keyfile"
    gnome-shell --headless --wayland --no-x11 \
        --virtual-monitor "${HEADLESS_MONITOR:-1280x720}" \
        --wayland-display "$display" >"$dir/mutter.log" 2>&1 &
else
    mutter --headless --wayland --no-x11 \
        --virtual-monitor "${HEADLESS_MONITOR:-1280x720}" \
        --wayland-display "$display" >"$dir/mutter.log" 2>&1 &
fi
compositor=$!

i=0
until [ -S "$runtime/$display" ]; do
    i=$((i + 1))
    if [ $i -gt 100 ] || ! kill -0 "$compositor" 2>/dev/null; then
        echo "$0: headless compositor did not start:" >&2
        cat "$dir/mutter.log" "$dir/broker.log" >&2
        exit 1
    fi
    sleep 0.05
done

WAYLAND_DISPLAY="$display" GDK_BACKEND=wayland "$@"
