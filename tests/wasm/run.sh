#!/bin/sh
# Runs the tests of the WebAssembly specification, and that of the proposal for
# threads that needs only one. Arguments are options and
# filters for crates/wasm/examples/spec.rs.
set -eu
work=${WASM_WORK:-target/wasm-spec}
revision=$(cat tests/wasm/revision)
if [ "$(git -C "$work" rev-parse -q --verify HEAD 2>/dev/null)" != "$revision" ]; then
    mkdir -p "$work"
    git -C "$work" init -q
    git -C "$work" fetch -q --depth 1 https://github.com/WebAssembly/spec.git "$revision"
    git -C "$work" checkout -q -f FETCH_HEAD
fi
# Atomic operations are not in the specification yet.
threads=cc535ada1aa21cfaa3cabf3ac73b89acef78a0a0
mkdir -p "$work/test/threads"
[ -f "$work/test/threads/atomic.wast" ] || curl -sSfL -o "$work/test/threads/atomic.wast" \
    "https://raw.githubusercontent.com/WebAssembly/threads/$threads/test/core/threads/atomic.wast"
cargo run --release --locked -q -p spook-wasm --example spec -- "$work/test" "$@"
