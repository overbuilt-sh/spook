#!/bin/bash
# allocators.sh [directory of the programs]: memory in use and held after closing
# pages and after Speedometer, for each allocator. PARTS picks what to measure,
# PRE is put before each program.
B=$1; PARTS=${PARTS:-pages memory score}
if [ -z "$B" ]; then
  export CARGO_TARGET_DIR=$PWD/target/allocators CARGO_PROFILE_RELEASE_LTO=off
  cargo build --release --locked -p spook-engine --examples || exit 1
  B=$CARGO_TARGET_DIR/release/examples
fi
[ -n "$OUT" ] && exec > >(tee "$OUT/allocators.log") 2>&1
sw_vers 2>/dev/null; uname -m; sysctl -n hw.memsize hw.ncpu 2>/dev/null
export _RJEM_MALLOC_CONF=dirty_decay_ms:1000,muzzy_decay_ms:0
[ "$(uname)" = Linux ] && _RJEM_MALLOC_CONF+=,background_thread:true
limit() { perl -e 'alarm shift; exec @ARGV' "$@"; }
END="close rest=1 rest=4 rest=15 relief rest=1"
R="document.querySelector('#result-number')?.textContent"
if [[ $PARTS == *pages* ]]; then for r in 1 2; do for p in ${PAGES:-https://www.youtube.com/ https://react.dev/reference/react/useState}; do for k in sys mi je; do
  echo "== $r $k $p"; limit 150 $PRE $B/mem_$k $p idle=5 again=2 idle=5 $END 2>&1 | tail -n 12
done; done; done; fi
S=${SPEEDOMETER:-}; if [ -z "$S" ]; then S=$(mktemp -d); git clone -q https://github.com/WebKit/Speedometer "$S"; git -C "$S" checkout -q 1386415be8fef2f6b6bbdbe1828872471c5d802a; fi
python3 -m http.server 8181 --bind 127.0.0.1 --directory "$S" >/dev/null 2>&1 & server=$!; trap 'kill $server' EXIT; sleep 2
U="http://127.0.0.1:8181/?startAutomatically&iterationCount"
[[ $PARTS == *memory* ]] && for k in sys mi je; do echo "== $k Speedometer, memory"; limit 900 $B/mem_$k "$U=5" "until=$R" idle=20 relief idle=1 $END 2>&1 | tail -n 12; done
[[ $PARTS == *score* ]] && for r in 1 2 3; do for k in sys mi je; do echo "== $r $k Speedometer, score"; ( TIMEFORMAT="cpu %U+%S"; time limit 900 $B/fast_$k "$U=5" "until=$R" 2>&1 | tail -n 1 ); done; done
echo finished
