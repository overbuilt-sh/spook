#!/bin/sh
# Checks on a screenshot that a window of the browser is not empty: look.sh path/to/spook-browser
set -eu
work=$(mktemp -d)
app=
trap 'test -z "$app" || kill "$app" 2> /dev/null || true; rm -rf "$work"' EXIT
mkdir "$work/profile"
echo '{"knows_risks": true}' > "$work/profile/settings.json"
cat > "$work/page.html" <<'HTML'
<!DOCTYPE html><title>Two colors</title>
<style>body { margin: 0; height: 100vh; background: linear-gradient(90deg, #2288ff 50%, #dd3311 50%) }</style>
HTML
# The second time as a whole, which is what is left if the system has no surfaces.
for whole in 0 1; do
  SPOOK_WHOLE=$whole SPOOK_PROFILE="$work/profile" "$1" "file://$work/page.html" 2> "$work/app.log" &
  app=$!
  found=
  # It is a debug build in CI, and the machine may be busy.
  for _ in $(seq 40); do
    sleep 2
    kill -0 "$app"
    screencapture -x "$work/screen.png"
    sips -s format bmp "$work/screen.png" --out "$work/screen.bmp" > /dev/null
    if python3 "$(dirname "$0")/look.py" "$work/screen.bmp"; then found=yes; break; fi
  done
  if [ -z "$found" ]; then
    cat "$work/app.log"
    echo "The window does not show its page (SPOOK_WHOLE=$whole)."
    exit 1
  fi
  kill "$app"
  wait "$app" || true
  app=
done
