# Measures scrolling without the graphics card.
set -eu
python3 benchmarks/scrolling.py target/release/spook-browser 3 --card 0 --out "$OUT"
