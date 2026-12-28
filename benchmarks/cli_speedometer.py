"""Measure Spook on a hosted runner. Reuse the existing Speedometer result hook."""

import functools
import http.server
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import threading
import time

from speedometer import Handler, suites

SUITE = sys.argv[2]
ROUNDS = 3 if SUITE == "all" else 10


def measure(process, url, told):
    def command(line):
        process.stdin.write(line + "\n")
        process.stdin.flush()
        response = json.loads(process.stdout.readline())
        if not response["ok"]:
            raise RuntimeError("command failed: " + line.split()[0])
        return response["data"]

    # Match the page size in the earlier comparison regardless of toolbar size.
    _, _, w, h = command("state")["page_rect"]
    command(f"resize {2560 - w} {1692 - h}")
    query = "" if SUITE == "all" else f"&suites={SUITE}"
    command(f"open {url}/?startAutomatically&iterationCount={ROUNDS}{query}")
    deadline = time.monotonic() + 540
    with told.open() as stream:
        while time.monotonic() < deadline:
            line = stream.readline()
            if not line:
                if process.poll() is not None:
                    raise RuntimeError("browser exited before completing the benchmark")
                time.sleep(0.25)
                continue
            event = json.loads(line)
            kind = event["kind"]
            if kind == "start":
                print("Viewport:", event["width"], event["height"], flush=True)
            elif kind in ("error", "failed"):
                raise RuntimeError("benchmark reported an error; discarding incomplete results")
            elif kind == "iteration":
                print("Iteration completed", flush=True)
            elif kind == "end":
                return event["values"], command("metrics")
    raise RuntimeError("benchmark exceeded nine minutes")


def report(values, metrics, expected):
    if not expected or len(values) != ROUNDS:
        raise ValueError("unexpected suite or iteration count")
    for result in values:
        if set(result["tests"]) != set(expected):
            raise ValueError("suite coverage mismatch")
        for value in [result["score"], *(t["total"] for t in result["tests"].values())]:
            if not math.isfinite(value) or value <= 0:
                raise ValueError("invalid measurement")
    scores = [v["score"] for v in values]
    lines = [
        f"Speedometer 3.1 hosted Linux, {ROUNDS} rounds: {statistics.mean(scores):.2f} "
        f"(range {min(scores):.2f}–{max(scores):.2f}). End RSS {metrics['rss_kib']/1024:.0f} MiB.",
        "", "Page thread (ms): " + ", ".join(
            f"{stage} {data['ms']:.0f}" for stage, data in metrics["page_thread"].items()
        ), "", "| Suite | Mean ms |", "|---|---:|",
    ]
    for name in expected:
        avg = statistics.mean(v["tests"][name]["total"] for v in values)
        lines.append(f"| {name} | {avg:.2f} |")
    text = "\n".join(lines)
    print("CPU", SUITE, ROUNDS, lines[2], *lines[5:], flush=True)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
            print(text, file=summary)


if __name__ == "__main__":
    source = Path(sys.argv[1]).resolve()
    handler = functools.partial(Handler, directory=str(source))
    with tempfile.TemporaryDirectory() as folder, http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        Handler.told = Path(folder) / "events"
        Handler.told.touch()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = dict(os.environ, LD_PRELOAD="libprofiler.so.0", CPUPROFILE_FREQUENCY="199",
                   CPUPROFILE=f"{os.environ['RUNNER_TEMP']}/{SUITE}.prof")
        with subprocess.Popen([os.environ["SPOOK_BROWSER"], "--cli"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True) as browser:
            try:
                results, counters = measure(browser, f"http://127.0.0.1:{server.server_port}", Handler.told)
                browser.stdin.close()
                if browser.wait(timeout=10):
                    raise RuntimeError("CLI failed")
            finally:
                if browser.poll() is None:
                    browser.kill()
        report(results, counters, suites(source) if SUITE == "all" else [SUITE])
