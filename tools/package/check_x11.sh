#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Invoked by check_project.py with a verified AppRun and a fresh HOME.
set -eu
xvfb-run -a -s '-nolisten tcp -screen 0 1440x920x24' timeout -k 5 60 bash -eu -s -- "$1" <<'X11'
"$1" "$HOME/probe.nota" &
app=$!
trap 'kill "$app" 2>/dev/null || true' EXIT

window=$(timeout 20 xdotool search --sync --onlyvisible --name '^NDMS.*probe$')
xprop -id "$window" WM_CLASS | grep -F '"ndms.desktop"'
xdotool windowfocus "$window"

wait_title() {
    for _ in {1..80}; do
        if [[ $(xdotool getwindowname "$window") == "$1" ]]; then
            return
        fi
        sleep 0.1
    done
    echo "Timed out waiting for $1" >&2
    exit 1
}

# Dismiss the first-launch release notes and rename the selected track.
sleep 1
xdotool key Escape
sleep 0.4
xdotool key F2
sleep 0.4
xdotool key ctrl+a
xdotool type Renamed
xdotool key Return
wait_title 'NDMS — probe *'
xdotool key ctrl+z
wait_title 'NDMS — probe'
xdotool key ctrl+shift+z
wait_title 'NDMS — probe *'
xdotool key ctrl+shift+s
dialog=$(timeout 15 xdotool search --sync --onlyvisible --name '^Save project as$')
xdotool windowfocus "$dialog"
sleep 0.5
xdotool mousemove --window "$dialog" 76 484 click 1
wait_title 'NDMS — probe copy'
xdotool windowfocus "$window" key ctrl+q
wait "$app"
trap - EXIT
X11
