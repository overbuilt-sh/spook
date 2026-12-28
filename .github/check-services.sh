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
sed -i '/return harness(first/i\        eprintln!("HARNESS");' crates/engine/examples/wpt/page.rs
sed -i '/let _ = page.evaluate("typeof timeout/i\            eprintln!("NO_REPORT {}", Instant::now() >= end);' crates/engine/examples/wpt/page.rs
sed -i '/if !is_ready {/a\            eprintln!("NOT_READY");' crates/engine/examples/wpt/page.rs
sed -i 's/error => eprintln!("{error}"),/_ => eprintln!("SERVICE_ERROR"),/' crates/engine/examples/wpt/page.rs
sed -i '/let (policies, around) = (request.policies.clone(), request.around.clone());/i\        eprintln!("LOAD");' crates/remote/src/client.rs
sed -i '/Tell::End(id, result) => {/a\                eprintln!("ENDED {}",result.is_err());' crates/remote/src/client.rs
if [[ $SUITE == smoke ]]; then git restore crates/engine/examples/wpt/main.rs; fi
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
  if [[ $SUITE == full ]]; then
    cd "$WPT_WORK"
    LC_ALL=C comm -23 <(LC_ALL=C sort local/passing.txt) <(LC_ALL=C sort apart/passing.txt) >targets
    mapfile -t paths <targets
    cd -
    if (( ${#paths[@]} )); then
      for mode in local1 apart1 apart2 local2; do
        unset SPOOK_APART
        if [[ $mode == apart* ]]; then export SPOOK_APART=1; fi
        target/release/examples/wpt "$WPT_WORK/wpt" "$WPT_WORK/$mode" "${paths[@]}" >"$WPT_WORK/$mode.log" 2>&1
        if [[ $mode == apart* ]]; then grep -qx SERVICE_CONNECTED "$WPT_WORK/$mode.log"; fi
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
assert selected == control
print("Connected marker only in apart; apart-only passes", len(a-b), "local-only passes", len(b-a))
if os.environ["SUITE"] == "smoke":
    assert a == b
elif b-a:
    def load(mode):
        rows = {p:(s,float(t)) for t,s,p in (line.split(" ",2) for line in
                Path(os.environ["WPT_WORK"],mode,"times.txt").read_text().splitlines())}
        assert rows.keys() == b-a
        return rows
    l,x,y,r = map(load, ["local1","apart1","apart2","local2"])
    stable = [p for p in b-a if l[p][0]==r[p][0]=="pass" and "pass" not in (x[p][0],y[p][0])]
    for mode in ("apart1","apart2"):
        counts = Counter(Path(os.environ["WPT_WORK"],mode+".log").read_text(errors="replace").splitlines())
        print(mode, *(f"{k}={counts[k]}" for k in ("HARNESS","NO_REPORT true","NO_REPORT false","NOT_READY","SERVICE_ERROR","LOAD","ENDED true","ENDED false")))
    names = ("worker","socket","fetch","stream","event","cookie","storage","xhr","navigation","iframe","image","font","canvas","css","media","timing","cache","data","blob","script","html","file","audio","video","webmessaging","cors","resource","performance")
    print("feature counts",*(f"{n}={sum(n in p.lower() for p in stable)}" for n in names))
    print("areas",*(f"{n}={v}" for n,v in Counter(p.split("/")[0] for p in stable).items() if v>=3 and n.isascii() and n.replace("-","").isalnum()))
    print("stable",len(stable),"both timeouts",sum(x[p][0]==y[p][0]=="timeout" for p in stable),
          "ordinary unstable",sum(l[p][0]!="pass" or r[p][0]!="pass" for p in b-a),
          "apart recovered twice",sum(x[p][0]==y[p][0]=="pass" for p in b-a),
          "stable seconds",*[round(sum(d[p][1] for p in stable),1) for d in (l,x,y,r)])
PY
