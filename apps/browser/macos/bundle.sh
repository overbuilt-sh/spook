#!/bin/sh
# Builds Spook.app and says where it is. It is signed for this Mac only.
#
#   sh apps/browser/macos/bundle.sh
#
# With `ARCH_TARGET=aarch64-apple-darwin` it is for Apple silicon, wherever this runs. With `TRIAL=1` it is marked as a
# build to try, which is no release, and `PROFILE` can then be another one than `release`.
set -eu
cd "$(dirname "$0")/../../.."

target=${CARGO_TARGET_DIR:-target}
app=$target/Spook.app
icons=$target/Spook.iconset
profile=${PROFILE:-release}
if [ "$profile" != release ] && [ -z "${TRIAL:-}" ]; then
  echo "Only a build to try can have the profile $profile: add TRIAL=1." >&2
  exit 1
fi
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

if [ -n "${ARCH_TARGET:-}" ]; then
  built=$target/$ARCH_TARGET/$profile
  cargo build --profile "$profile" --locked --target "$ARCH_TARGET" -p spook-browser
  # This runs here. It is there already if CI kept it.
  [ -f "$icons/icon_512x512@2x.png" ] || cargo run --locked -q -p spook-browser --example icon -- "$icons"
else
  built=$target/$profile
  cargo build --profile "$profile" --locked -p spook-browser
  # Links the whole engine once more, so they stay as long as what they are made from. CI looks after that itself.
  drawn=$(cat apps/browser/assets/spook.svg apps/browser/examples/icon.rs | shasum)
  [ -z "${CI:-}" ] || [ ! -d "$icons" ] || echo "$drawn" > "$icons.from"
  if [ ! -f "$icons/icon_512x512@2x.png" ] || [ "$(cat "$icons.from" 2> /dev/null)" != "$drawn" ]; then
    cargo run --profile "$profile" --locked -q -p spook-browser --example icon -- "$icons"
    echo "$drawn" > "$icons.from"
  fi
fi

# A program with the feature "live-styles" takes its looks from a folder of whoever built it.
if grep -q "styles are read from " "$built/spook-browser"; then
  echo "This program reads its style sheets from the source, which is only for developing." >&2
  exit 1
fi

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$built/spook-browser" "$app/Contents/MacOS/Spook"
sed "s/VERSION/$version/" apps/browser/macos/Info.plist > "$app/Contents/Info.plist"
# Which version somebody runs.
plutil -insert SpookCommit -string "$(git rev-parse HEAD)" "$app/Contents/Info.plist"
plutil -insert SpookProfile -string "$profile" "$app/Contents/Info.plist"
[ -z "${TRIAL:-}" ] || plutil -insert SpookTrial -bool true "$app/Contents/Info.plist"
plutil -insert SpookCLI -integer 1 "$app/Contents/Info.plist"
iconutil -c icns -o "$app/Contents/Resources/Spook.icns" "$icons"
plutil -lint -s "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"

echo "$app"
