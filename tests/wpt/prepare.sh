# Installs what the runner needs on a Linux machine, and gets the tests into
# $work/wpt. For run.sh and night.py, from the repository root.
export LC_ALL=C
work=${WPT_WORK:-$HOME/wpt-work}
mkdir -p "$work/wpt" ~/.fonts

command -v cc >/dev/null || (sudo apt-get update -qq && sudo apt-get install -y -qq build-essential) >&2
command -v cargo >/dev/null || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >&2
command -v python3 >/dev/null || (sudo apt-get update -qq && sudo apt-get install -y -qq python3) >&2
[ -f ~/.cargo/env ] && . ~/.cargo/env
fc-list 2>/dev/null | grep -q Liberation || (sudo apt-get update -qq && sudo apt-get install -y -qq fontconfig fonts-liberation fonts-dejavu-core) >&2

revision=$(cat tests/wpt/revision)
if [ "$(git -C "$work/wpt" rev-parse -q --verify HEAD 2>/dev/null)" != "$revision" ]; then
    git -C "$work/wpt" init -q
    git -C "$work/wpt" fetch -q --depth 1 https://github.com/web-platform-tests/wpt.git "$revision"
    git -C "$work/wpt" checkout -q -f FETCH_HEAD
fi
# Tests expect this font, in which every glyph is a square, to be installed.
cp "$work/wpt/fonts/Ahem.ttf" ~/.fonts/
