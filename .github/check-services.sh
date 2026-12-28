#!/bin/bash
set -eo pipefail
exec 3>&1 >"$RUNNER_TEMP/check.log" 2>&1
echo "Preparing pinned source" >&3
git fetch --depth=1 origin "$COMMIT"
git checkout --detach "$COMMIT"
test "$(git rev-parse HEAD)" = "$COMMIT"
rustup toolchain install 1.101.0 --profile minimal
sudo apt-get update -qq
sudo apt-get install -y -qq fonts-liberation fonts-dejavu-core libasound2-dev
source tests/wpt/prepare.sh
test "$(git -C "$work/wpt" rev-parse HEAD)" = "$revision"
export WPT_WORK="$work"

# Emit one fixed marker per worker after connect succeeds. No engine changes.
echo "Building instrumented WPT example" >&3
sed -i '/^    Ok(Services { browser, \.\.far })/i\
    static CONNECTED: std::sync::Once = std::sync::Once::new();\
    CONNECTED.call_once(|| eprintln!("SERVICE_CONNECTED"));' crates/engine/examples/wpt/page.rs
cargo +1.101.0 build --release --locked -p spook-engine --example wpt

case "$SUITE" in
  smoke) set -- --minutes 10 url/ webstorage/ ;;
  full) set -- --minutes 148 ;;
  *) exit 1 ;;
esac
echo "Running paired $SUITE $SHARD" >&3
# sudo inside the font wrapper resets the environment. Select the mode here.
bash tests/wpt/actions-fonts.sh bash -ec '
  export SPOOK_APART=1
  target/release/examples/wpt "$WPT_WORK/wpt" "$WPT_WORK/apart" --shard "$SHARD" "$@" >"$WPT_WORK/apart.log" 2>&1
  grep -qx SERVICE_CONNECTED "$WPT_WORK/apart.log"
  unset SPOOK_APART
  target/release/examples/wpt "$WPT_WORK/wpt" "$WPT_WORK/local" --shard "$SHARD" "$@" >"$WPT_WORK/local.log" 2>&1
  if grep -qx SERVICE_CONNECTED "$WPT_WORK/local.log"; then exit 1; fi
' wpt "$@"

python3 - >&3 <<'PY'
import os
from pathlib import Path
from collections import Counter

def outcomes(mode):
    log = Path(os.environ["WPT_WORK"], mode, "times.txt")
    rows = {path: status for _, status, path in
            (line.split(" ", 2) for line in log.read_text().splitlines())}
    counts = Counter(rows.values())
    assert counts["pass"] > 0
    print(mode, len(rows), *(f"{s}={counts[s]}" for s in
          ("pass", "fail", "blank", "crash", "timeout", "error")))
    return {p for p in rows if rows[p] == "pass"}, rows.keys()

a, selected = outcomes("apart")
b, control = outcomes("local")
assert selected == control
print("Connected marker only in apart; apart-only passes", len(a-b), "local-only passes", len(b-a))
if os.environ["SUITE"] == "smoke":
    assert a == b
PY
