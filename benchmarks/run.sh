#!/bin/sh
# Compares how fast Spook, Ladybird and Helium load pages. From the repository
# root, on a temporary boat.dev machine (never on your own: it installs
# browsers and changes the network):
#
#   tools/sync.sh bx_... spook
#   boat exec bx_... --detach 'cd ~/spook && sh benchmarks/run.sh > ~/run.log 2>&1'
#
# Arguments go to measure.py. See README.md.
set -eu
work=${BENCH_WORK:-$HOME/bench}
here=$(cd "$(dirname "$0")" && pwd)
helium=0.23.4.1
helium_sha256=05ecfa04c5a3297046156afccb72c3962d2108fa46d9566399e03a763d3fd3fa
mkdir -p "$work/home" "$work/download"
exec 3>&1 >&2

if [ ! -e "$work/installed" ]; then
    sudo wget -qO /etc/apt/keyrings/ladybird.asc https://apt.ladybird.org/ladybird.asc
    gpg --show-keys --with-colons /etc/apt/keyrings/ladybird.asc | grep -q 4F3D5DFE64EBD9BB35D58FBDCF9EF7324C4B27AE
    sudo wget -qO /etc/apt/sources.list.d/ladybird.sources https://apt.ladybird.org/ladybird-noble.sources
    sudo apt-get update -qq
    sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq ladybird xvfb openbox brotli zstd ethtool \
        libnss3-tools libxcb-cursor0 python3-numpy python3-pil python3-xlib build-essential libasound2-dev \
        fontconfig fonts-liberation fonts-dejavu-core fonts-noto-core fonts-noto-color-emoji >/dev/null
    file=helium-$helium-x86_64_linux.tar.xz
    curl -sSfL -o "$work/download/$file" "https://github.com/imputnet/helium-linux/releases/download/$helium/$file"
    echo "$helium_sha256  $work/download/$file" | sha256sum -c -
    sudo mkdir -p /opt/helium
    sudo tar xf "$work/download/$file" -C /opt/helium --strip-components=1
    # The desktop of boat.dev's machines would take processor time.
    sudo systemctl stop lightdm sunshine moonlight-web packagekit 2>/dev/null || true
    touch "$work/installed"
fi
command -v cargo >/dev/null || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
[ -f ~/.cargo/env ] && . ~/.cargo/env

cd "$here/.."
cargo build --release --locked -q -p spook-browser -p spook-headless --features spook-browser/replay,spook-headless/replay
(cd "$here/replay" && go build -o "$work/replay" .)

# The browsers get a network of their own, in which only our server is.
address=10.99.0.1
if ! ip netns list | grep -q '^bench'; then
    sudo ip netns add bench
    sudo ip link add bench0 type veth peer name bench1 netns bench
    sudo ip addr add $address/24 dev bench0
    sudo ip link set bench0 up
    if command -v ufw >/dev/null; then sudo ufw allow in on bench0; fi
    sudo ip -n bench addr add 10.99.0.2/24 dev bench1
    sudo ip -n bench link set lo up
    sudo ip -n bench link set bench1 up
    sudo ip -n bench route add default via $address
    sudo mkdir -p /etc/netns/bench
    echo "nameserver $address" | sudo tee /etc/netns/bench/resolv.conf
    echo "hosts: files dns" | sudo tee /etc/netns/bench/nsswitch.conf
fi

serve() {
    sudo pkill -x replay || true
    sleep 0.5
    sudo setsid "$work/replay" -address $address -dir "$work/pages" -ca "$work/ca" "$@" >>"$work/replay.log" 2>&1 &
    sleep 2
}
serve
sudo chown -R "$(id -u)" "$work/ca" "$work/pages" 2>/dev/null || true
if [ ! -e "$work/trusted" ]; then
    for store in .pki/nssdb .local/share/pki/nssdb; do
        mkdir -p "$work/home/$store"
        certutil -d "sql:$work/home/$store" -N --empty-password
        certutil -d "sql:$work/home/$store" -A -t C,, -n bench -i "$work/ca/ca.pem"
    done
    touch "$work/trusted"
fi

export DISPLAY=:77 FRAMEBUFFER=/dev/shm/bench-screen/Xvfb_screen0
if ! pgrep -f 'Xvfb :77' >/dev/null; then
    mkdir -p /dev/shm/bench-screen
    setsid Xvfb :77 -screen 0 1600x1100x24 -fbdir /dev/shm/bench-screen -nolisten tcp >/dev/null 2>&1 &
    sleep 1
    setsid openbox --config-file "$here/openbox.xml" >/dev/null 2>&1 &
    sleep 1
fi

measure() {
    sudo --preserve-env=DISPLAY,FRAMEBUFFER PYTHONDONTWRITEBYTECODE=1 python3 "$here/measure.py" --work "$work" "$@"
}
if [ ! -e "$work/recorded" ]; then
    serve -record
    # Helium first, as servers know it best; the others add what only they ask for.
    for browser in helium ladybird spook; do
        measure --runs 1 --networks none --quiet 4 --most 25 --browsers $browser --out "$work/recording.jsonl"
    done
    serve
    touch "$work/recorded"
fi
[ -z "${BENCH_ONLY_PREPARE:-}" ] || exit 0
measure "$@"
PYTHONDONTWRITEBYTECODE=1 python3 "$here/report.py" "$work/results.jsonl" --save "$work/results.json" \
    ${BENCH_AGAINST:+--against "$BENCH_AGAINST"} >&3
