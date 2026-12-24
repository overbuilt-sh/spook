#!/bin/bash
# decay.sh: Apple's allocator, jemalloc, and jemalloc that keeps nothing. Scores
# in turns first, then memory, for as long as there is time.
export CARGO_PROFILE_RELEASE_DEBUG=false
cargo build --release --locked -p spook-engine --example fast_sys --example fast_je --example mem_je || exit 1
B=$PWD/target/release/examples; SECONDS=0
limit() { perl -e 'alarm shift; exec @ARGV' "$@"; }
S=$(mktemp -d); git clone -q https://github.com/WebKit/Speedometer "$S"; git -C "$S" checkout -q 1386415be8fef2f6b6bbdbe1828872471c5d802a
python3 -m http.server 8181 --bind 127.0.0.1 --directory "$S" >/dev/null 2>&1 & server=$!; trap 'kill $server' EXIT; sleep 2
K=muzzy_decay_ms:0; Y=https://www.youtube.com/
score() { ( TIMEFORMAT="cpu %U %S"; time limit 300 "$B/$1" "http://127.0.0.1:8181/?startAutomatically&iterationCount=5" "until=document.querySelector('#result-number')?.textContent" 2>&1 | tail -n 1 ) 2>&1 | tr '\n' ' '; }
for order in "sys keeps none" "none keeps sys" "keeps sys none" "none sys keeps" "sys none keeps"; do
  [ $SECONDS -gt 900 ] && break
  for k in $order; do case $k in
    sys) r=$(score fast_sys);;
    keeps) r=$(_RJEM_MALLOC_CONF=dirty_decay_ms:1000,$K score fast_je);;
    none) r=$(_RJEM_MALLOC_CONF=dirty_decay_ms:0,$K score fast_je);; esac
    echo "score $k $r"; done; done
for d in 0 1000; do echo "== decay $d"; _RJEM_MALLOC_CONF=dirty_decay_ms:$d,$K limit 150 "$B/mem_je" $Y idle=5 again=2 idle=5 close rest=1 rest=19 | tail -n 7; done
echo finished
