#!/bin/sh
# Runs Web Platform Tests on Linux and compares with the tests that passed
# before. From the repository root, on a temporary boat.dev machine:
#
#   boat run --no-env --type default --push . 'sh tests/wpt/run.sh' > run.log
#
# Arguments limit the run to paths that start with them. A run of everything
# takes hours on one machine, so share it: `--shard 1/4` to `--shard 4/4` on
# four of them. It says how far it is each minute, and stops after
# `--minutes 180`. The end of the output is the new passing.txt, compressed:
# tests/wpt/update.sh run1.log run2.log ... saves it. A run that did not finish
# has none.
set -eu
export LC_ALL=C
work=${WPT_WORK:-$HOME/wpt-work}
mkdir -p "$work/wpt" ~/.fonts

command -v cc >/dev/null || (sudo apt-get update -qq && sudo apt-get install -y -qq build-essential) >&2
command -v cargo >/dev/null || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >&2
command -v python3 >/dev/null || (sudo apt-get update -qq && sudo apt-get install -y -qq python3) >&2
[ -f ~/.cargo/env ] && . ~/.cargo/env
fc-list 2>/dev/null | grep -q Liberation || (sudo apt-get update -qq && sudo apt-get install -y -qq fontconfig fonts-liberation fonts-dejavu-core) >&2

git -C "$work/wpt" init -q
git -C "$work/wpt" fetch -q --depth 1 https://github.com/web-platform-tests/wpt.git "$(cat tests/wpt/revision)"
git -C "$work/wpt" checkout -q -f FETCH_HEAD
# Tests expect this font, in which every glyph is a square, to be installed.
cp "$work/wpt/fonts/Ahem.ttf" ~/.fonts/

cargo run --release --locked -q -p spook-engine --example wpt -- "$work/wpt" "$work/out" "$@"
echo "No longer passing:"
# Only those that this run was for.
cut -d' ' -f3 "$work/out/times.txt" | sort > "$work/out/ran.txt"
sort tests/wpt/passing.txt | comm -12 - "$work/out/ran.txt" | comm -23 - "$work/out/passing.txt" | head -50
echo "Slowest, in seconds, and how long each outcome took in all:"
head -20 "$work/out/times.txt"
awk '{ time[$2] += $1; count[$2]++ } END { for (s in time) print time[s], s, count[s] }' "$work/out/times.txt"
echo "Most common failures:"
awk -F'\t' '{ print substr($4 == "" ? $3 : $4, 1, 120) }' "$work/out/details.txt" | sort | uniq -c | sort -rn | head -60
echo "-----passing.txt.gz-----"
gzip -9c "$work/out/passing.txt" | base64
