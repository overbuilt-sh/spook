# Checks the decoders of macOS, and finds out why pictures are lost.
set -u
work=$(mktemp -d); app=$PWD/target/release/spook-browser
brew install --quiet ffmpeg 2>&1 | tail -1
cp crates/media/tests/*.mp4 "$work"; cd "$work"
ffmpeg -loglevel error -f lavfi -i sine=frequency=440:sample_rate=44100:duration=2,volume=4 -ac 2 tone.wav
afconvert -f m4af -d aac -b 96000 tone.wav aac.m4a
afconvert -f m4af -d aach -b 48000 tone.wav he.m4a
afconvert -f m4af -d aacp -b 32000 tone.wav he2.m4a
film() { ffmpeg -loglevel error -y -f lavfi -i testsrc2=size=$1:rate=60:duration=40 -f lavfi -i sine=frequency=440:duration=40 -ac 2 "${@:2}"; }
film 1280x720 -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -b:v 2M -c:a libopus vp9-720.webm
film 1280x720 -c:v libx264 -preset veryfast -bf 3 -pix_fmt yuv420p -c:a aac h264-720.mp4
film 1920x1080 -c:v libx264 -preset veryfast -bf 3 -pix_fmt yuv420p -c:a aac h264-1080.mp4
ffmpeg -loglevel error -i h264-720.mp4 -c copy -movflags +frag_keyframe+empty_moov+default_base_moof stream.mp4
ls -l | awk '{print $5, $9}'
cd - > /dev/null
export FILES="$work/aac.m4a $work/he.m4a $work/he2.m4a $work/h264-720.mp4 $work/h264-1080.mp4"
cargo test --release --locked -p spook-media -- --include-ignored --nocapture --test-threads=1 > "$OUT/tests.txt" 2>&1
echo "tests: $?"; grep -E "RESULT|FAILED|panicked|left:|right:|test result|^error|SIG" "$OUT/tests.txt" | cut -c1-400 | head -40
cat > "$work/index.html" <<'H'
<!DOCTYPE html><title>film</title><style>body{margin:0}video{width:100vw;height:100vh}</style><video></video><script>
const film = document.querySelector("video"), start = performance.now(), name = location.search.slice(1);
const tell = what => fetch("/tell?" + encodeURIComponent(what));
film.onerror = () => tell("error " + film.error.message);
const kind = 'video/mp4; codecs="avc1.64001F, mp4a.40.2"';
if (name == "stream.mp4") {
  const source = new MediaSource();
  film.src = URL.createObjectURL(source);
  source.onsourceopen = async () => {
    const all = await (await fetch(name)).arrayBuffer(), buffer = source.addSourceBuffer(kind);
    for (let at = 0; at < all.byteLength; at += 300000) {
      buffer.appendBuffer(all.slice(at, at + 300000));
      await new Promise(done => buffer.onupdateend = done);
    }
    source.endOfStream();
    tell("streamed, buffered until " + film.buffered.end(0));
  };
} else film.src = name;
tell(name + " can play: " + film.canPlayType(kind) + ", " + MediaSource.isTypeSupported(kind));
onclick = () => film.play().then(() => tell("plays"), error => tell(error));
setInterval(() => { const q = film.getVideoPlaybackQuality();
  tell(`${film.videoWidth}x${film.videoHeight} at ${film.currentTime.toFixed(2)} lost ${q.droppedVideoFrames} of ${q.totalVideoFrames}`); }, 7000);
</script>
H
cat > "$work/click.swift" <<'S'
import CoreGraphics
import Foundation
let place = CGPoint(x: 500, y: 450)
for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
    CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: place, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(80000)
}
S
swiftc -O -o "$work/click" "$work/click.swift"
python3 -u -m http.server 8124 --bind 127.0.0.1 --directory "$work" 2> "$work/server.log" &
numbers() { awk -v kind="$1" '$2 == kind {print $3}' "$work/trace" | sort -n | awk -v kind="$1" '{all[NR] = $1} END {if (NR) print kind ": " NR " times, ms median " all[int((NR + 1) / 2)] ", 95% " all[int(NR * 0.95)] ", most " all[NR]}'; }
grep -E "Resolution|Refresh|Chipset" "$OUT/mac.txt"
for name in stream.mp4 vp9-720.webm h264-720.mp4 h264-1080.mp4 stream.mp4; do
    : > "$work/server.log"
    SPOOK_TRACE=$work/trace SPOOK_PROFILE=$work/profile-$name "$app" "http://127.0.0.1:8124/?$name" 2> "$work/err" &
    sleep 9; "$work/click"; sleep 24
    echo "FOUND == $name, processor and memory: $(ps -o %cpu=,rss= -p "$(pgrep -x spook-browser | head -1)"), load $(sysctl -n vm.loadavg)"
    killall spook-browser; wait $! 2> /dev/null; sleep 2
    python3 -c 'import re, sys, urllib.parse
for line in open(sys.argv[1]):
    if "/tell" in line: print("page:", urllib.parse.unquote(re.search(r"/tell\?(\S*)", line)[1]))' "$work/server.log"
    grep FILM "$work/err"; grep -v FILM "$work/err" | head -5
    grep " card" "$work/trace" | head -1 | cut -d" " -f2-; numbers draw; numbers presented; numbers window
    awk '$2 == "window" { if (last) print "x gap", ($1 - last); last = $1 }' "$work/trace" > "$work/gaps"; head -2 "$work/trace"
    cp "$work/trace" "$work/old"; cp "$work/gaps" "$work/trace"; numbers gap
done
exit 0
