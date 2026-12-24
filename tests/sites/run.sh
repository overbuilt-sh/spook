#!/bin/sh
# Starts a virtual screen, and one of the tools in it, on a Linux machine:
#
#   sh tests/sites/run.sh visit.py --sites wikipedia,github
#   sh tests/sites/run.sh film.py https://overbuilt.sh
#
# See README.md for what they need.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
export PYTHONDONTWRITEBYTECODE=1 DISPLAY=:78 FRAMEBUFFER=/dev/shm/sites-screen/Xvfb_screen0
mkdir -p /dev/shm/sites-screen
Xvfb :78 -screen 0 1600x1100x24 -fbdir /dev/shm/sites-screen -nolisten tcp >/dev/null 2>&1 &
screen=$!
sleep 1
openbox --config-file "$here/../../benchmarks/openbox.xml" >/dev/null 2>&1 &
manager=$!
trap 'kill $manager $screen 2>/dev/null; rm -rf /dev/shm/sites-screen' EXIT INT TERM
sleep 1
script=$1
shift
python3 "$here/$script" "$@"
