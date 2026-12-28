#!/bin/bash
set -eo pipefail
exec 3>&1 >"$RUNNER_TEMP/check.log" 2>&1
echo "Preparing pinned WPT" >&3
rustup toolchain install 1.101.0 --profile minimal
sudo apt-get update -qq
sudo apt-get install -y -qq age fonts-liberation fonts-dejavu-core libasound2-dev
source tests/wpt/prepare.sh
test "$(git -C "$work/wpt" rev-parse HEAD)" = "$revision"
export WPT_WORK="$work"
grep -qx 'pub const VERSION: u32 = 3;' crates/ipc/src/lib.rs
echo "Building both peers in one executable" >&3
sed -i '/^    Ok(Services { browser, \.\.far })/i\
    eprintln!("SERVICE_CONNECTED");' crates/engine/examples/wpt/page.rs
sed -i 's/path.starts_with(p.as_str())/path == p/' crates/engine/examples/wpt/main.rs
cargo +1.101.0 build --release --locked -p spook-engine --example wpt
if [[ $SHARD == 1/16 ]]; then
  cargo +1.101.0 test --release --locked -p spook-net -p spook-ipc -p spook-remote -p spook-policy
  echo "Service tests passed" >&3
fi
echo "Comparing" >&3
bash tests/wpt/actions-fonts.sh python3 .github/service-pairs.py >&3
