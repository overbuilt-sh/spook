#!/bin/bash
set -eo pipefail
exec 3>&1 >"$RUNNER_TEMP/check.log" 2>&1
echo "Preparing pinned source" >&3
git fetch --depth=1 origin "$COMMIT"
git checkout --detach "$COMMIT"
rustup toolchain install 1.101.0 --profile minimal
sudo apt-get update -qq
sudo apt-get install -y -qq fonts-liberation fonts-dejavu-core libasound2-dev
source tests/wpt/prepare.sh
test "$(git -C "$work/wpt" rev-parse HEAD)" = "$revision"
export WPT_WORK="$work"
echo "Building service controls" >&3
sed -i '/let browser = services.browser.clone();/a\
    let near = services.clone();' crates/engine/examples/wpt/page.rs
sed -i '/^    Ok(Services { browser, \.\.far })/i\
    eprintln!("SERVICE_CONNECTED");\
    match std::env::var("SPOOK_APART").as_deref() {\
        Ok("net") => return Ok(Services { network: far.network, ..near }),\
        Ok("storage") => return Ok(Services { network: near.network, browser, ..far }),\
        _ => {}\
    }' crates/engine/examples/wpt/page.rs
sed -i 's/path.starts_with(p.as_str())/path == p/; /let total = queue.len();/i\
    let tracked: std::collections::HashSet<_> = include_str!("../../../../tests/wpt/passing.txt").lines().collect();\
    let queue: Vec<_> = queue.into_iter().filter(|p| tracked.contains(p.as_str())).collect();' crates/engine/examples/wpt/main.rs
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
echo "Comparing tracked passes" >&3
bash tests/wpt/actions-fonts.sh bash -ec '
  run() {
    local mode=$1
    shift
    unset SPOOK_APART
    if [[ $mode != local* ]]; then export SPOOK_APART=${mode%[12]}; fi
    target/release/examples/wpt "$WPT_WORK/wpt" "$WPT_WORK/$mode" "$@" >"$WPT_WORK/$mode.log" 2>&1
    if [[ $mode != local* ]]; then grep -qx SERVICE_CONNECTED "$WPT_WORK/$mode.log"; fi
  }
  run apart --shard "$SHARD"
  run local --shard "$SHARD"
  mapfile -t paths < <(LC_ALL=C comm -23 <(LC_ALL=C sort "$WPT_WORK/local/passing.txt") <(LC_ALL=C sort "$WPT_WORK/apart/passing.txt"))
  if (( ${#paths[@]} )); then
    for mode in local1 apart1 net1 storage1 storage2 net2 apart2 local2; do
      run "$mode" "${paths[@]}"
    done
  fi
'
python3 - >&3 <<'PY'
import os
from pathlib import Path
root = Path(os.environ["WPT_WORK"])
def read(mode):
    return {p:s for _,s,p in (line.split(" ",2) for line in (root/mode/"times.txt").read_text().splitlines())}
a,b = map(read, ("local","apart"))
assert a.keys()==b.keys() and a
targets = {p for p in a if a[p]=="pass" and b[p]!="pass"}
print("paired",len(a),"losses",len(targets))
if targets:
    pairs = {m:[read(m+i) for i in "12"] for m in ("local","apart","net","storage")}
    assert all(d.keys()==targets for pair in pairs.values() for d in pair)
    def passes(m,p):
        return sum(d[p]=="pass" for d in pairs[m])
    stable = [p for p in targets if passes("local",p)==2 and passes("apart",p)==0]
    print("stable",len(stable),"timeouts",sum(b[p]=="timeout" for p in stable),
          "network alone",sum(passes("net",p)==0 for p in stable),
          "storage alone",sum(passes("storage",p)==0 for p in stable))
    details = (root/"apart1/details.txt").read_text(errors="replace").splitlines()
    for label,words in [
        ("test","blob data worker iframe frame navigation window origin cookie storage url timing load history document postmessage srcdoc event cache redirect policy sandbox channel message opener blank object".split()),
        ("assertion","expected timeout assert_true assert_false error undefined null rejected promise load url origin message event order".split())]:
        texts = [p.lower() if label=="test" else " ".join(l.lower() for l in details if l.startswith(p+"\t")) for p in stable]
        print(label,*(f"{w}={n}" for w in words if (n:=sum(w in t for t in texts))))
PY
