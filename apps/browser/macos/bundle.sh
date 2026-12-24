#!/bin/sh
# Builds Spook.app and says where it is. It is signed for this Mac only.
#
#   sh apps/browser/macos/bundle.sh
set -eu
cd "$(dirname "$0")/../../.."

target=${CARGO_TARGET_DIR:-target}
app=$target/Spook.app
icons=$target/Spook.iconset
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

cargo build --release -p spook-browser
cargo run --release -q -p spook-browser --example icon -- "$icons"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$target/release/spook-browser" "$app/Contents/MacOS/Spook"
sed "s/VERSION/$version/" apps/browser/macos/Info.plist > "$app/Contents/Info.plist"
# Which version somebody runs.
plutil -insert SpookCommit -string "$(git rev-parse HEAD)" "$app/Contents/Info.plist"
iconutil -c icns -o "$app/Contents/Resources/Spook.icns" "$icons"
rm -r "$icons"
plutil -lint -s "$app/Contents/Info.plist"
# With the hardened runtime, pages cannot make new code.
codesign --force --options runtime --sign - "$app"
codesign --verify --strict "$app"

echo "$app"
