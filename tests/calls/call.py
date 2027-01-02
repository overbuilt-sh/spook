"""Calls between two browsers on this computer, with simulated devices. See README.md."""

import argparse
import contextlib
import http.server
import itertools
import json
import os
import pathlib
import queue
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.parse

HERE = pathlib.Path(__file__).parent
SIDES = ("a", "b")


class Signals:
    """Gives each side what it is to run and what the other side says."""

    def __init__(self):
        self.waiting = {side: queue.Queue() for side in SIDES}
        self.results, self.news = {}, threading.Condition()
        self.numbers = itertools.count()

    def next(self, side: str) -> list:
        try:
            found = [self.waiting[side].get(timeout=10)]
            while not self.waiting[side].empty():
                found.append(self.waiting[side].get())
            return found
        except queue.Empty:
            return []

    def run(self, side: str, code: str, seconds: float = 40):
        number = next(self.numbers)
        self.waiting[side].put({"id": number, "code": code})
        with self.news:
            if not self.news.wait_for(lambda: number in self.results, seconds):
                raise RuntimeError(f"{side} does not answer: {code}")
            result = self.results.pop(number)
        if "error" in result:
            raise RuntimeError(f"{side}: {result['error']}")
        return result["value"]

    def finish(self, result: dict):
        with self.news:
            self.results[result["id"]] = result
            self.news.notify_all()


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    signals: Signals

    def log_message(self, *_):
        pass

    def answer(self, body: bytes, kind: str = "application/json"):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        # Whoever asked may be gone.
        with contextlib.suppress(OSError):
            self.wfile.write(body)

    def asked(self) -> tuple[str, str]:
        url = urllib.parse.urlsplit(self.path)
        return url.path, urllib.parse.parse_qs(url.query).get("side", [""])[0]

    def do_GET(self):
        path, side = self.asked()
        if path == "/next" and side in SIDES:
            self.answer(json.dumps(self.signals.next(side)).encode())
        elif path == "/call":
            self.answer((HERE / "call.html").read_bytes(), "text/html")
        else:
            self.send_error(404)

    def do_POST(self):
        path, side = self.asked()
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if path == "/signal":
            self.signals.waiting[SIDES[side == "a"]].put({"signal": body})
        elif path == "/result":
            self.signals.finish(body)
        self.answer(b"{}")


FIREFOX = {
    "media.navigator.streams.fake": True,
    "media.navigator.permission.disabled": True,
    "media.autoplay.default": 0,
    "browser.shell.checkDefaultBrowser": False,
    "datareporting.policy.dataSubmissionEnabled": False,
    "toolkit.telemetry.reportingpolicy.firstRun": False,
    "app.update.enabled": False,
    "app.normandy.enabled": False,
}


class Browser:
    """One browser with one side of a call."""

    def __init__(self, name: str, program: str, address: str):
        self.name, self.home = name, tempfile.mkdtemp(prefix="call-")
        command = [program]
        if name == "chrome":
            command += ["--headless=new", f"--user-data-dir={self.home}", "--no-first-run", "--disable-sync"]
            command += ["--disable-background-networking", "--use-fake-device-for-media-stream"]
            command += ["--use-fake-ui-for-media-stream", "--autoplay-policy=no-user-gesture-required", address]
        elif name == "firefox":
            lines = [f"user_pref({json.dumps(key)}, {json.dumps(value)});" for key, value in FIREFOX.items()]
            pathlib.Path(self.home, "user.js").write_text("\n".join(lines))
            command += ["--headless", "--no-remote", "--profile", self.home, address]
        self.log = open(f"{self.home}/log", "w")
        pipe = subprocess.PIPE if name == "spook" else subprocess.DEVNULL
        self.process = subprocess.Popen(
            command, stdin=pipe, stdout=self.log, stderr=self.log, text=True, start_new_session=True
        )
        if name == "spook":
            for step in (["devices"], ["open", address], ["stay", 100000]):
                self.process.stdin.write(json.dumps(step) + "\n")
            self.process.stdin.flush()

    def family(self) -> list[int]:
        """Its process and all that this one started."""
        parents = {}
        for stat in pathlib.Path("/proc").glob("[0-9]*/stat"):
            with contextlib.suppress(OSError):
                parents[int(stat.parent.name)] = int(stat.read_text().rsplit(")", 1)[1].split()[1])
        found = [self.process.pid]
        for pid in found:
            found += [child for child, parent in parents.items() if parent == pid]
        return found

    def costs(self) -> tuple[float, float]:
        """Seconds of work so far, and megabytes that it has now."""
        work, memory = 0, 0
        for pid in self.family():
            with contextlib.suppress(OSError):
                fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
                work += int(fields[11]) + int(fields[12])
                for line in pathlib.Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines():
                    if line.startswith("Pss:"):
                        memory += int(line.split()[1])
        return work / os.sysconf("SC_CLK_TCK"), memory / 1024

    def close(self):
        with contextlib.suppress(OSError):
            os.killpg(self.process.pid, 9)
        self.process.wait()
        self.log.close()
        shutil.rmtree(self.home, ignore_errors=True)


class Call:
    """Steps of a call in which `a` begins."""

    def __init__(self, signals: Signals, browsers: dict):
        self.signals, self.browsers, self.failed = signals, browsers, 0

    def run(self, side: str, code: str, seconds: float = 40):
        return self.signals.run(side, code, seconds)

    def both(self, code: str):
        return [self.run(side, code) for side in SIDES]

    def step(self, what: str, act):
        start = time.monotonic()
        try:
            found = act()
            print(f"  ok    {what} ({time.monotonic() - start:.1f} s){f': {found}' if found else ''}", flush=True)
        except RuntimeError as error:
            self.failed += 1
            print(f"  FAIL  {what}: {error}", flush=True)
            for side in SIDES:
                with contextlib.suppress(RuntimeError):
                    print(f"        {side}: {self.run(side, 'return state()', 5)}", flush=True)

    def connect(self):
        # Who answers adds its tracks to what it is offered.
        self.run("b", "start(true);" + ("globalThis.ready = media()" if self.has_media else ""))
        self.run("a", "start(false); listen(peer.createDataChannel('talk'));" + ("await media()" if self.has_media else ""))
        self.both("await until('connected', () => peer.connectionState === 'connected')")
        return self.both("const all = [...(await peer.getStats()).values()];"
                         "return all.find(it => it.type === 'transport')?.dtlsState")

    def data(self):
        self.both("await until('a channel', () => channel?.readyState === 'open')")
        for side, other in (SIDES, SIDES[::-1]):
            self.run(side, "heard.length = 0")
            self.run(other, "channel.send('Grüße'); for (let i = 1; i < 41; i++) channel.send(new Uint8Array(i * 1500).fill(i))")
            self.run(side, "await until('all messages', () => heard.length === 41);"
                           "if (heard[0] !== 'Grüße' || heard.slice(1).some((it, at) => it.length !== (at + 1) * 1500"
                           " || it.some(byte => byte !== at + 1))) throw new Error('wrong data')")

    def sound(self):
        self.both("let before; await until('sound', async () => { const { hears } = await numbers();"
                  "const energy = hears.totalAudioEnergy; const grows = before !== undefined && energy > before + 1e-5;"
                  "before ??= energy; return grows && hears.codec === 'audio/opus' })")

    def pictures(self):
        self.both("await until('pictures', async () => { const { sees } = await numbers();"
                  "return sees.framesDecoded > 20 && other.videoWidth > 0 && light()[1] > 40 })")
        return self.both("const { sees } = await numbers(); return [sees.codec, other.videoWidth, other.videoHeight].join(' ')")

    def mute(self):
        for side, other in (SIDES, SIDES[::-1]):
            self.run(side, "stream.getTracks().forEach(track => track.enabled = false)")
            self.run(other, "await until('black', () => light()[1] < 24);"
                            "await until('silence', async () => { const { hears: before } = await numbers(); await pause(0.5);"
                            "return (await numbers()).hears.totalAudioEnergy - before.totalAudioEnergy < 1e-6 })")
            self.run(side, "stream.getTracks().forEach(track => track.enabled = true)")
            self.run(other, "await until('pictures again', () => light()[1] > 40);"
                            "await until('sound again', async () => { const { hears: before } = await numbers(); await pause(0.5);"
                            "return (await numbers()).hears.totalAudioEnergy - before.totalAudioEnergy > 1e-5 })")

    def remove(self):
        """One side stops its camera for good, and adds it again."""
        # Not by `mute`: Chrome sometimes keeps a track muted that it plays.
        comes = "peer.getTransceivers().some(it => it.receiver.track.kind === 'video' && it.currentDirection?.includes('recv'))"
        for side, other in (SIDES, SIDES[::-1]):
            self.run(side, "globalThis.sender = peer.getSenders().find(it => it.track?.kind === 'video'); globalThis.film = sender.track; peer.removeTrack(sender)")
            self.run(other, f"await until('the camera is gone', () => !{comes})")
            self.run(side, "peer.addTrack(film, stream)")
            self.run(other, f"await until('the camera is back', () => {comes});"
                            "const { sees } = await numbers(); await until('more pictures', async () =>"
                            "(await numbers()).sees.framesDecoded > (sees.framesDecoded ?? 0) + 5)")

    def restart(self):
        times = []
        for side in SIDES:
            name = "return peer.localDescription.sdp.match(/a=ice-ufrag:(.*)/)[1].trim()"
            before = self.both(name)
            start = time.monotonic()
            took = lambda: times.append(round(time.monotonic() - start, 1))
            self.run(side, "peer.restartIce()")
            time.sleep(1)
            self.both("await until('connected', () => peer.connectionState === 'connected' && peer.signalingState === 'stable')")
            if any(old == new for old, new in zip(before, self.both(name))):
                raise RuntimeError("the names for ICE are still the same")
            took()
            if self.has_media:
                self.sound()
                took()
            self.data()
            took()
        return times

    def long(self, minutes: float):
        """Stays in the call, and prints what it costs."""
        begin, before = time.monotonic(), {side: self.browsers[side].costs()[0] for side in SIDES}
        last, kept = begin, {side: None for side in SIDES}
        while time.monotonic() - begin < minutes * 60:
            time.sleep(30)
            now = time.monotonic()
            for side in SIDES:
                work, memory = self.browsers[side].costs()
                found = self.run(side, "return await numbers()")
                hears, sees, shows = found["hears"], found["sees"], found["shows"]
                count, delay = hears["jitterBufferEmittedCount"] or 0, hears["jitterBufferDelay"] or 0
                old = kept[side] or (0, 0, 0)
                waits = (delay - old[0]) / max(count - old[1], 1) * 1000
                print(
                    f"    {now - begin:4.0f} s {side} {self.browsers[side].name:7}"
                    f" {(work - before[side]) / (now - last) * 100:4.0f}% {memory:5.0f} MB  sound waits {waits:4.0f} ms,"
                    f" lost {hears['packetsLost']}, made up {hears['concealedSamples']};"
                    f" sees {(sees['framesDecoded'] - old[2]) / (now - last):4.1f}/s {sees['frameWidth']}x{sees['frameHeight']},"
                    f" dropped {sees['framesDropped']}, keys {sees['keyFramesDecoded']}; sends {shows['frameWidth']}x{shows['frameHeight']}"
                    f" at {(shows.get('targetBitrate') or 0) / 1000:.0f} of {(found.get('room') or 0) / 1000:.0f} kbit/s,"
                    f" held back by {shows.get('qualityLimitationReason', 'nobody knows')}",
                    flush=True,
                )
                kept[side], before[side] = (delay, count, sees["framesDecoded"]), work
            last = now
        self.both("if (peer.connectionState !== 'connected') throw new Error(peer.connectionState)")

    def hang_up(self):
        self.run("b", "log.length = 0")
        self.run("a", "peer.close()")
        return self.run("b", "await until('the end', () => channel.readyState === 'closed'"
                             " || ['disconnected', 'failed', 'closed'].includes(peer.connectionState), 40); return log.join('; ')", 60)


def call(names: list[str], programs: dict, minutes: float, has_media: bool) -> int:
    signals = Signals()
    handler = type("Own", (Handler,), {"signals": signals})
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(f"{names[0]} calls {names[1]}{'' if has_media else ', only with data'}", flush=True)
    browsers = {}
    try:
        for side, name in zip(SIDES, names):
            browsers[side] = Browser(name, programs[name], f"http://127.0.0.1:{server.server_port}/call?side={side}")
        it = Call(signals, browsers)
        it.has_media = has_media
        it.step("connect", it.connect)
        if it.failed:
            print(f"  a offers: {it.run('a', 'return peer.localDescription?.sdp')}\n  b answers: {it.run('b', 'return peer.localDescription?.sdp')}")
            return it.failed
        it.step("data", it.data)
        if has_media:
            for what, act in (("sound", it.sound), ("pictures", it.pictures), ("mute", it.mute), ("remove", it.remove)):
                it.step(what, act)
        it.step("ICE restart", it.restart)
        if minutes:
            it.step(f"{minutes:g} minutes", lambda: it.long(minutes))
        it.step("hang up", it.hang_up)
        for side in SIDES:
            with contextlib.suppress(RuntimeError):
                errors = it.run(side, "return log.filter(it => /error|rejection|negotiation|signal|play/.test(it)).join('; ')", 10)
                if errors:
                    print(f"  {side} says: {errors}")
        return it.failed
    finally:
        for browser in browsers.values():
            browser.close()
        server.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pairs", nargs="+", help="who calls whom, such as spook-chrome")
    parser.add_argument("--spook", default="target/release/examples/visit")
    parser.add_argument("--chrome", default="google-chrome")
    parser.add_argument("--firefox", default="firefox")
    parser.add_argument("--minutes", type=float, default=0)
    parser.add_argument("--data", action="store_true", help="without camera and microphone")
    given = parser.parse_args()
    programs = {name: getattr(given, name) for name in ("spook", "chrome", "firefox")}
    failed = sum(call(pair.split("-"), programs, given.minutes, not given.data) for pair in given.pairs)
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()
