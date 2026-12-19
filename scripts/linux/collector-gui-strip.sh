#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Starts the installed MapIO desktop on a private virtual X display (Xvfb), so its first launch connects to the collector
# like a real one, and saves screenshots of its window so the health strip can be read.
#
#   collector-gui-strip.sh start DIR     start the desktop (background), wait until it has drawn, write DIR/gui.pid and DIR/start.png
#   collector-gui-strip.sh shot DIR NAME save DIR/NAME.png of the running desktop
#   collector-gui-strip.sh stop DIR      close it
#
# Needs Xvfb, xdotool and ImageMagick (import). It never touches the real display and never opens a device.
set -eu
cmd=${1:?start|shot|stop}
dir=${2:?directory}
mkdir -p "$dir"
case "$cmd" in
  start)
    Xvfb :97 -screen 0 1700x1000x24 >"$dir/xvfb.log" 2>&1 &
    echo $! >"$dir/xvfb.pid"
    sleep 1
    DISPLAY=:97 GDK_BACKEND=x11 WEBKIT_DISABLE_COMPOSITING_MODE=1 /usr/bin/mapio >"$dir/gui.log" 2>&1 &
    echo $! >"$dir/gui.pid"
    n=0
    until DISPLAY=:97 xdotool search --onlyvisible --name . >/dev/null 2>&1 || [ $n -ge 40 ]; do n=$((n + 1)); sleep 1; done
    sleep 8
    DISPLAY=:97 import -window root "$dir/start.png"
    ;;
  shot)
    DISPLAY=:97 import -window root "$dir/${3:?name}.png"
    ;;
  stop)
    kill "$(cat "$dir/gui.pid")" 2>/dev/null || true
    sleep 1
    kill "$(cat "$dir/xvfb.pid")" 2>/dev/null || true
    ;;
esac
