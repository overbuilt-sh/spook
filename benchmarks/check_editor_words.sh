#!/usr/bin/env bash
# Run from the clean pinned baseline checkout after saving base and micro-base.
# editor.py is benchmarks/cli_speedometer.py from 8c01c16e.
set -euo pipefail
git apply short.patch
cargo +1.101.0 build --locked --release -p spook-text --example hot_words >micro-change.log 2>&1
cp target/release/examples/hot_words micro-change
for label in base change change base; do
    echo "$label"
    ./micro-"$label"
done
cargo +1.101.0 build --locked --release -p spook-browser >change.log 2>&1
cp target/release/spook-browser change
round=0
for label in base change change base; do
    round=$((round + 1))
    for suite in Editor-TipTap Editor-CodeMirror; do
        log="$round-$label-$suite.log"
        SPOOK_BROWSER="$PWD/$label" python3 benchmarks/editor.py Speedometer "$suite" >"$log" 2>&1
        echo "$label $suite"
        grep -E '^Speedometer|^Page thread|^\| Editor-' "$log"
    done
done
