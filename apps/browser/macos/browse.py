"""Exercise the bundled executable's browser session with an isolated profile."""

import json
import os
import subprocess
import sys
import tempfile
import threading
import time
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


def check(process, root, url):
    def command(line):
        print(line, file=process.stdin, flush=True)
        reply = json.loads(process.stdout.readline())
        if not reply["ok"]:
            raise RuntimeError((line, reply))
        return reply["data"]

    def evaluate(expression):
        return command("eval " + expression)

    command("open " + url)
    command("until document.readyState === 'complete' && !!document.querySelector('input')")
    evaluate("document.querySelector('input').focus()")
    command("type cafe")
    command("key Backspace")
    command("type é")
    assert evaluate("document.activeElement.value") == "café"
    evaluate("document.activeElement.setSelectionRange(0, 1)")
    command("type C")
    assert evaluate("document.activeElement.value") == "Café"
    command("key Tab")
    assert evaluate("document.activeElement.id") == "article"
    command("key Enter")
    command("until document.title === 'Article'")
    command("back")
    command("until document.title === 'Draft' && document.readyState === 'complete'")
    assert evaluate("document.querySelector('input').value") == "Café"
    print("PASS keyboard editing, selection, link activation and Back with draft", flush=True)

    command("open " + url + "film.html")
    command("until !!document.querySelector('video')")
    evaluate("v.muted = true; v.play(); true")
    command("until v.currentTime > 0.1 && v.videoWidth === 64")
    # The repository's two-second VP9 fixture flashes white at 1.0–1.19s.
    # Sample more frequently than one loop to detect a stalled player.
    start = time.monotonic()
    previous = float(evaluate("v.currentTime"))
    loops = 0
    while time.monotonic() - start < 120:
        command("wait 500")
        state = json.loads(evaluate(
            "JSON.stringify({error:v.error && v.error.code,paused:v.paused,"
            "ended:v.ended,time:v.currentTime,seeking:v.seeking,ready:v.readyState})"
        ))
        assert state["error"] is None and not state["paused"] and not state["ended"], state
        current = state["time"]
        loops += current < previous
        previous = current
    assert loops >= 45, loops
    print(f"PASS 120 seconds of muted VP9 playback, {loops} observed loops", flush=True)

    evaluate("v.pause(); true")
    paused = evaluate("v.currentTime")
    command("wait 500")
    assert evaluate("v.currentTime") == paused
    frames = []
    for index, target in enumerate([1.08, 0.32]):
        evaluate(f"v.currentTime = {target}; true")
        command(f"until !v.seeking && Math.abs(v.currentTime - {target}) < 0.05")
        command("wait 250")
        image = root / f"frame-{index}.png"
        command(f"screenshot {image}")
        frames.append(image.read_bytes())
    assert frames[0] != frames[1], "the flash and dark frames rendered identically"
    evaluate("v.play(); true")
    command("until !v.paused && v.currentTime > 0.6")
    print("PASS pause, seek to flash and dark frames, resume", flush=True)


def main():
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        site = root / "site"
        site.mkdir()
        (site / "index.html").write_text(
            '<!doctype html><title>Draft</title><input name="draft">'
            '<a id="article" href="article.html">Read article</a>'
        )
        (site / "article.html").write_text("<!doctype html><title>Article</title><p>Article</p>")
        (site / "film.html").write_text(
            '<!doctype html><title>Film</title><video id="v" muted loop src="clip.webm"></video>'
        )
        (site / "clip.webm").write_bytes(Path("crates/media/tests/flash-vp9-opus.webm").read_bytes())
        handler = partial(SimpleHTTPRequestHandler, directory=site)
        with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            with subprocess.Popen(
                [sys.argv[1], "--cli"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                text=True, encoding="utf-8", env=dict(os.environ, SPOOK_PROFILE=str(root / "profile")),
            ) as process:
                try:
                    check(process, root, f"http://127.0.0.1:{server.server_port}/")
                    print("quit", file=process.stdin, flush=True)
                    assert process.wait(timeout=10) == 0
                finally:
                    if process.poll() is None:
                        process.kill()
                    server.shutdown()


if __name__ == "__main__":
    main()
