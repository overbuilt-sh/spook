#!/bin/sh
# Makes a Debian or Ubuntu machine ready for Web Platform Tests, such as with
# tests/wpt/run.sh. From the repository root; it can run again at any time.
#
# Drawing tests depend on the fonts, so this gives the machine exactly those of
# fonts.txt, and REMOVES ALL OTHERS. Use it only on a machine for tests.
set -eu
export LC_ALL=C
sudo apt-get update -qq
sudo NEEDRESTART_MODE=l DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
    build-essential pkg-config python3 fontconfig libasound2-dev >/dev/null

here=$(pwd)/tests/wpt
work=${WPT_WORK:-$HOME/wpt-work}
mkdir -p "$work/packages"
cd "$work/packages"
rm -rf unpacked && mkdir unpacked
grep -v '^#' "$here/fonts.txt" | while read -r sum path; do
    file=$(basename "$path")
    [ -f "$file" ] || curl -sSf -o "$file" "http://archive.ubuntu.com/ubuntu/$path"
    echo "$sum  $file" | sha256sum -c --quiet
    dpkg-deb -x "$file" unpacked
done
sudo mkdir -p /usr/share/fonts
sudo find /usr/share/fonts /usr/local/share/fonts -mindepth 1 -delete
sudo cp -r unpacked/usr/share/fonts/. /usr/share/fonts/
rm -rf unpacked ~/.local/share/fonts
cd - >/dev/null
. tests/wpt/prepare.sh
fc-cache -f
# The version that CI has. night.py keeps what each version built apart.
rust=1.100.1
rustup toolchain install $rust --profile minimal -c clippy -c rustfmt >/dev/null 2>&1
rustup default $rust 2>/dev/null
echo "$(fc-list | wc -l) fonts, tests at $(git -C "$work/wpt" rev-parse --short HEAD), $(cargo --version)"
