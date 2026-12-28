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
sed -i 's/Err(_) => Err(Error::Broken("a message makes no sense")),/Err(_) => { eprintln!("DECODE_FAILED"); Err(Error::Broken("a message makes no sense")) },/' crates/ipc/src/wire.rs
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
cp target/release/examples/wpt "$work/base"
git fetch --depth=1 origin 0de4b8a64a9ee264e8cca26435c3f73d4373a46a
git checkout FETCH_HEAD -- crates/remote crates/ipc/src/lib.rs crates/policy
echo "Building candidate" >&3
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
if [[ $SHARD == 1/8 ]]; then
  git restore crates/ipc/src/wire.rs
  cargo +1.101.0 test --release --locked -p spook-net -p spook-ipc -p spook-remote -p spook-policy
  echo "Service tests passed" >&3
fi
echo "Comparing tracked passes" >&3
bash tests/wpt/actions-fonts.sh bash -ec '
  run() {
    local mode=$1
    shift
    unset SPOOK_APART
    if [[ $mode != local* ]]; then export SPOOK_APART=${mode%[12]}; fi
    local binary="$WPT_WORK/base"
    if [[ $mode == new* ]]; then binary=target/release/examples/wpt; fi
    "$binary" "$WPT_WORK/wpt" "$WPT_WORK/$mode" "$@" >"$WPT_WORK/$mode.log" 2>&1
    if [[ $mode != local* ]]; then grep -qx SERVICE_CONNECTED "$WPT_WORK/$mode.log"; fi
  }
  run apart --shard "$SHARD"
  run local --shard "$SHARD"
  run new --shard "$SHARD"
  export LC_ALL=C
  comm -12 <(sort "$WPT_WORK/apart/passing.txt") <(sort "$WPT_WORK/new/passing.txt") >"$WPT_WORK/both"
  mapfile -t paths < <(comm -23 <(sort "$WPT_WORK/local/passing.txt") "$WPT_WORK/both")
  if (( ${#paths[@]} )); then
    for mode in local1 apart1 new1 new2 apart2 local2; do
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
c = read("new")
assert a.keys()==b.keys()==c.keys() and a
print("passes",*(sum(s=="pass" for s in d.values()) for d in (a,b,c)), "new losses",sum(a[p]==b[p]=="pass" and c[p]!="pass" for p in a))
targets = {p for p in a if a[p]=="pass" and (b[p]!="pass" or c[p]!="pass")}
print("paired",len(a),"losses",len(targets))
if targets:
    pairs = {m:[read(m+i) for i in "12"] for m in ("local","apart","new")}
    assert all(d.keys()==targets for pair in pairs.values() for d in pair)
    def passes(m,p):
        return sum(d[p]=="pass" for d in pairs[m])
    stable = [p for p in targets if b[p]!="pass" and passes("local",p)==2 and passes("apart",p)==0]
    remaining = [p for p in targets if c[p]!="pass" and passes("local",p)==2 and passes("new",p)==0]
    print("remaining",len(remaining),"new stable",sum(b[p]=="pass" and passes("apart",p)==2 for p in remaining))
    print("stable",len(stable),"timeouts",sum(b[p]=="timeout" for p in stable),
          "recovered all",sum(passes("new",p)==2 and c[p]=="pass" for p in stable),
          "failed twice",sum(passes("new",p)==0 for p in stable))
    print("decode failures",*((root/(m+".log")).read_bytes().count(b"DECODE_FAILED") for m in ("apart1","new1","new2","apart2")))
    stable = [p for p in stable if passes("new",p)==0]
    details = (root/"apart1/details.txt").read_text(errors="replace").splitlines()
    for label,words in [
        ("test","blob data worker iframe frame navigation window origin cookie storage url timing load history document postmessage srcdoc event cache redirect policy sandbox channel message opener blank object embedder credentialless report".split()),
        ("assertion","expected timeout assert_true assert_false error undefined null rejected promise load url origin message event order report size blocked failed network typeerror response received".split())]:
        texts = [p.lower() if label=="test" else " ".join(l.lower() for l in details if l.startswith(p+"\t")) for p in stable]
        print(label,*(f"{w}={n}" for w in words if (n:=sum(w in t for t in texts))))
PY
