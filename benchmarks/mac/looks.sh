# Compares windows that get parts with windows that get everything.
set -u
uname -m
swiftc -O benchmarks/mac/act.swift -o /tmp/act || exit 1
clang -fobjc-arc -framework Cocoa benchmarks/mac/virtual.m -o /tmp/virtual || exit 1
sh apps/browser/macos/look.sh target/release/spook-browser; echo "look.sh ended with $?"
python3 benchmarks/looks.py target/release/spook-browser "$OUT"; code=$?
rm -f "$OUT/screen.png"
cargo test --release --locked -p spook-browser surfaces 2>&1 | grep "^test \|panicked\|^error" -A3
exit $code
