#!/bin/sh
# Starts a virtual screen, and one of the tools in it, on a Linux machine:
#
#   sh tests/sites/run.sh visit.py --sites wikipedia,github
#   sh tests/sites/run.sh film.py https://overbuilt.sh
#
# See README.md for what they need.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
own=$(mktemp -d /dev/shm/sites-XXXXXX)
export PYTHONDONTWRITEBYTECODE=1 FRAMEBUFFER="$own/Xvfb_screen0"
# It chooses a number that nobody uses, and writes that once it is ready.
Xvfb -displayfd 3 -screen 0 1600x1100x24 -fbdir "$own" -nolisten tcp 3>"$own/number" >/dev/null 2>&1 &
screen=$!
trap 'kill $manager $screen 2>/dev/null; rm -rf "$own"' EXIT INT TERM
manager=
for _ in 1 2 3 4 5 6 7 8 9 10; do [ -s "$own/number" ] && break; sleep 1; done
export DISPLAY=":$(cat "$own/number")"
openbox --config-file "$here/../../benchmarks/openbox.xml" >/dev/null 2>&1 &
manager=$!
sleep 1
script=$1
shift
python3 "$here/$script" "$@"
