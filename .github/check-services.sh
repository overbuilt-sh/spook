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
sed -i 's/path.starts_with(p.as_str())/path == p/' crates/engine/examples/wpt/main.rs
if [[ $SUITE == smoke ]]; then git restore crates/engine/examples/wpt/main.rs; fi
sed -i 's/let bytes = encode(message)?;/let bytes = encode(message).inspect_err(|_| eprintln!("ENCODE_FAILED"))?;/' crates/ipc/src/channel.rs
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
cp target/release/examples/wpt "$work/base"
git fetch --depth=1 origin f2568c591182e8132184d8099ba4fc9fe718583c
git checkout FETCH_HEAD -- crates/net/src/wire.rs
echo "Building candidate" >&3
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
if [[ $SUITE == smoke ]]; then
  echo "Checking remote services" >&3
  cargo +1.101.0 test --release --locked -p spook-remote -p spook-ipc -p spook-net
  echo "Service tests passed" >&3
fi

case "$SUITE" in
  smoke) set -- --minutes 10 url/ webstorage/ ;;
  full) set -- --minutes 148 ;;
  *) exit 1 ;;
esac
echo "Running paired $SUITE $SHARD" >&3
# sudo inside the font wrapper resets the environment. Select the mode here.
bash tests/wpt/actions-fonts.sh bash -ec '
  export SPOOK_APART=1
  "$WPT_WORK/base" "$WPT_WORK/wpt" "$WPT_WORK/apart" --shard "$SHARD" "$@" >"$WPT_WORK/apart.log" 2>&1
  grep -qx SERVICE_CONNECTED "$WPT_WORK/apart.log"
  unset SPOOK_APART
  "$WPT_WORK/base" "$WPT_WORK/wpt" "$WPT_WORK/local" --shard "$SHARD" "$@" >"$WPT_WORK/local.log" 2>&1
  if grep -qx SERVICE_CONNECTED "$WPT_WORK/local.log"; then exit 1; fi
  export SPOOK_APART=1
  target/release/examples/wpt "$WPT_WORK/wpt" "$WPT_WORK/new" --shard "$SHARD" "$@" >"$WPT_WORK/new.log" 2>&1
  grep -qx SERVICE_CONNECTED "$WPT_WORK/new.log"
  if [[ $SUITE == full ]]; then
    cd "$WPT_WORK"
    LC_ALL=C comm -23 <(LC_ALL=C sort local/passing.txt) <(LC_ALL=C sort apart/passing.txt) >targets
    mapfile -t paths <targets
    cd -
    if (( ${#paths[@]} )); then
      for mode in local1 apart1 new1 new2 apart2 local2; do
        unset SPOOK_APART
        binary="$WPT_WORK/base"
        if [[ $mode == new* ]]; then binary=target/release/examples/wpt; fi
        if [[ $mode != local* ]]; then export SPOOK_APART=1; fi
        "$binary" "$WPT_WORK/wpt" "$WPT_WORK/$mode" "${paths[@]}" >"$WPT_WORK/$mode.log" 2>&1
        if [[ $mode != local* ]]; then grep -qx SERVICE_CONNECTED "$WPT_WORK/$mode.log"; fi
      done
    fi
  fi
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
c, candidate = outcomes("new")
assert selected == control == candidate
print("candidate only",len(c-b),"ordinary only",len(b-c),"new losses",len((a&b)-c))
print("Connected marker only in apart; apart-only passes", len(a-b), "local-only passes", len(b-a))
if os.environ["SUITE"] == "smoke":
    assert a == b == c
elif b-a:
    def load(mode):
        rows = {p:(s,float(t)) for t,s,p in (line.split(" ",2) for line in
                Path(os.environ["WPT_WORK"],mode,"times.txt").read_text().splitlines())}
        assert rows.keys() == b-a
        return rows
    l,x,y,r = map(load, ["local1","apart1","apart2","local2"])
    stable = [p for p in b-a if l[p][0]==r[p][0]=="pass" and "pass" not in (x[p][0],y[p][0])]
    u,v = map(load, ["new1","new2"])
    remaining = [p for p in stable if u[p][0] != "pass" and v[p][0] != "pass"]
    print("remaining",len(remaining),"timeouts",sum(u[p][0]==v[p][0]=="timeout" for p in remaining))
    print("encode failures",*[Path(os.environ["WPT_WORK"],m+".log").read_bytes().count(b"ENCODE_FAILED") for m in ("apart1","new1","new2","apart2")])
    names = ("worker","fetch","stream","event","iframe","media","timing","data","resource","script","html","css","performance")
    print("remaining features",*(f"{n}={sum(n in p.lower() for p in remaining)}" for n in names))
    print("stable recovered twice",sum(u[p][0]==v[p][0]=="pass" for p in stable),
          "all three",sum(p in c and u[p][0]==v[p][0]=="pass" for p in stable),
          "candidate seconds",*[round(sum(d[p][1] for p in stable),1) for d in (u,v)])
    print("stable",len(stable),"both timeouts",sum(x[p][0]==y[p][0]=="timeout" for p in stable),
          "ordinary unstable",sum(l[p][0]!="pass" or r[p][0]!="pass" for p in b-a),
          "apart recovered twice",sum(x[p][0]==y[p][0]=="pass" for p in b-a),
          "stable seconds",*[round(sum(d[p][1] for p in stable),1) for d in (l,x,y,r)])
PY
