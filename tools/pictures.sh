#!/bin/sh
# pictures.sh BROWSER FOLDER [WIDTH...]: a picture of each page in FOLDER, beside it, for each width of the window
# (1100 and 420 unless told). BROWSER is a program, such as target/quick/spook-browser.
set -eu
[ $# -ge 2 ] || { sed -n '2,3s/^# //p' "$0"; exit 2; }
SPOOK_BROWSER=$(cd "$(dirname "$1")" && pwd)/$(basename "$1"); export SPOOK_BROWSER
folder=$(cd "$2" && pwd); shift 2
[ $# -gt 0 ] || set -- 1100 420
port=${PORT:-8123}
python3 -I -m http.server "$port" --bind 127.0.0.1 --directory "$folder" > /dev/null 2>&1 & server=$!
trap 'kill $server' EXIT
sleep 1
for width in "$@"; do
  echo "resize $width 760"
  for page in "$folder"/*.html; do
    name=$(basename "$page" .html)
    echo "open http://127.0.0.1:$port/$name.html"
    echo "until document.readyState === 'complete'"
    echo "wait 300"
    echo "screenshot $folder/$name-$width.png"
  done
done | { cat; echo quit; } | sh "$(dirname "$0")/spook" 2>&1 | grep -v '"ok":true' | cut -c1-200 || true
ls "$folder"/*.png
