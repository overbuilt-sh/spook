#!/bin/sh
# Builds Spook.app and says where it is. It is signed for this Mac only.
#
#   sh apps/browser/macos/bundle.sh
#
# With `ARCH_TARGET=aarch64-apple-darwin` it is for Apple silicon, wherever this runs.
set -eu
cd "$(dirname "$0")/../../.."

target=${CARGO_TARGET_DIR:-target}
app=$target/Spook.app
icons=$target/Spook.iconset
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

if [ -n "${ARCH_TARGET:-}" ]; then
  built=$target/$ARCH_TARGET/release
  cargo build --release --locked --target "$ARCH_TARGET" -p spook-browser
  # This runs here. It is there already if CI kept it.
  [ -f "$icons/icon_512x512@2x.png" ] || cargo run --locked -q -p spook-browser --example icon -- "$icons"
else
  built=$target/release
  cargo build --release -p spook-browser
  cargo run --release -q -p spook-browser --example icon -- "$icons"
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$built/spook-browser" "$app/Contents/MacOS/Spook"
sed "s/VERSION/$version/" apps/browser/macos/Info.plist > "$app/Contents/Info.plist"
# Which version somebody runs.
plutil -insert SpookCommit -string "$(git rev-parse HEAD)" "$app/Contents/Info.plist"
plutil -insert SpookCLI -integer 1 "$app/Contents/Info.plist"
iconutil -c icns -o "$app/Contents/Resources/Spook.icns" "$icons"
[ -n "${ARCH_TARGET:-}" ] || rm -r "$icons"
plutil -lint -s "$app/Contents/Info.plist"
# With the hardened runtime, pages cannot make new code.
codesign --force --options runtime --sign - "$app"
codesign --verify --strict "$app"

echo "$app"
