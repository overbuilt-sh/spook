# Compares scrolling with and without the graphics card.
set -eu
python3 benchmarks/scrolling.py target/release/spook-browser 3 --out "$OUT"
