# Listens to Spook: plays a film with a tone after a real click, and then a film
# on YouTube, and records both from a sound card that only exists in software.
set -u
app=$PWD/target/release/spook-browser
work=$(mktemp -d)
export SPOOK_PROFILE=$work/profile

brew install --quiet ffmpeg switchaudio-osx 2>&1 | tail -2
brew install --quiet --cask blackhole-2ch 2>&1 | tail -2
sudo killall coreaudiod
sleep 5
SwitchAudioSource -a
SwitchAudioSource -t output -s "BlackHole 2ch"
SwitchAudioSource -t input -s "BlackHole 2ch"

mkdir "$work/site"
ffmpeg -loglevel error -f lavfi -i testsrc2=size=1280x720:rate=60:duration=40 \
    -f lavfi -i sine=frequency=440:duration=40 -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -b:v 2M \
    -c:a libopus -ac 2 "$work/site/film.webm"
cat > "$work/site/index.html" <<'H'
<!DOCTYPE html><title>film</title><style>body{margin:0}video{width:100vw;height:100vh}</style>
<video src="film.webm"></video><script>
const film = document.querySelector("video"), start = performance.now();
const tell = what => fetch("/tell?" + encodeURIComponent(what));
film.play().then(() => tell("played without a click"), error => tell("before a click: " + error.name));
onclick = () => film.play().then(() => tell("plays"), error => tell(error));
setInterval(() => {
  const {droppedVideoFrames: lost, totalVideoFrames: all} = film.getVideoPlaybackQuality();
  tell(`after ${Math.round(performance.now() - start)} ms at ${film.currentTime.toFixed(3)} lost ${lost} of ${all}`);
}, 2000);
</script>
H
python3 -u -m http.server 8124 --bind 127.0.0.1 --directory "$work/site" 2> "$work/server.log" &

cat > "$work/click.swift" <<'S'
import CoreGraphics
import Foundation
let place = CGPoint(x: Double(CommandLine.arguments[1])!, y: Double(CommandLine.arguments[2])!)
for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
    CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: place, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(80000)
}
S
swiftc -O -o "$work/click" "$work/click.swift"

# record <name> <seconds>: how loud it is, and how much of that is a tone of 440.
record() {
    ffmpeg -loglevel error -y -f avfoundation -i ":BlackHole 2ch" -t "$2" -ac 1 -ar 48000 "$OUT/$1.wav" < /dev/null &
    local own=$!
    ( sleep $(($2 + 20)); kill -9 $own 2> /dev/null ) &
    wait $own
    python3 - "$OUT/$1.wav" "$1" <<'P'
import array, cmath, math, sys, wave
with wave.open(sys.argv[1]) as file:
    sound = array.array("h", file.readframes(file.getnframes()))
rate, step = 48000, 4800
print(f"{sys.argv[2]}: {len(sound) / rate:.1f} s recorded")
shares, silent = [], 0
for at in range(0, len(sound) - step, step):
    part = [value / 32768 for value in sound[at : at + step]]
    power = sum(value * value for value in part) / step
    if power < 1e-7:
        silent += 1
        continue
    tone = abs(sum(v * cmath.exp(-2j * math.pi * 440 * i / rate) for i, v in enumerate(part))) / step
    shares.append(2 * tone * tone / power)
print(f"  silent: {silent} tenths of a second, heard: {len(shares)}, of that a tone of 440: "
      f"{sum(shares) / max(1, len(shares)):.3f}, worst {min(shares, default=0):.3f}")
P
}

"$app" http://127.0.0.1:8124/ 2> "$OUT/film.err" &
sleep 12
record before 3
"$work/click" 500 450
sleep 3
record tone 12
screencapture -x "$OUT/film.png"
sleep 5
python3 -c 'import re, sys, urllib.parse
for line in open(sys.argv[1]):
    if "/tell" in line: print("  page:", urllib.parse.unquote(re.search(r"/tell\?(\S*)", line)[1]))' "$work/server.log"
ps -o %cpu,rss,command -p "$(pgrep -x spook-browser | head -1)" | cut -c1-90
killall spook-browser; sleep 3
cat "$OUT/film.err"

"$app" 'https://www.youtube.com/watch?v=aqz-KE-bpKQ' 2> "$OUT/youtube.err" &
sleep 20
screencapture -x "$OUT/youtube-1.png"
record youtube-1 5
"$work/click" 400 400
sleep 8
screencapture -x "$OUT/youtube-2.png"
record youtube-2 10
screencapture -x "$OUT/youtube-3.png"
cat "$OUT/youtube.err"
killall spook-browser
exit 0
