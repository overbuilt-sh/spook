#!/usr/bin/env python3
"""Compares scrolling with and without the graphics card, in a real window.

    python3 benchmarks/scrolling.py target/release/spook-browser [rounds]

Needs a screen, which `xvfb-run` can stand in for on Linux. The page scrolls
itself, so nothing has to send input to the window. `--card 0` or `--card 1`
measures only one of the two. `--out` names a directory for the traces, and for
samples of the stacks and a picture of the screen on a Mac.
"""

import argparse
import json
import os
import pathlib
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

PAGE = pathlib.Path(__file__).with_name("scrolling.html").resolve().as_uri()
WARM_UP, SECONDS = 8, 12


def processor_time(pid):
    """Seconds that all threads of a process took so far."""
    if sys.platform == "linux":
        fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rpartition(")")[2].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    text = subprocess.check_output(["ps", "-o", "time=", "-p", str(pid)], text=True).strip()
    seconds = 0.0
    for part in text.replace("-", ":").split(":"):
        seconds = seconds * 60 + float(part)
    return seconds


def look(process, out, name):
    """Notes where the time goes, after it was measured, as that slows it down."""
    if sys.platform != "darwin":
        return
    for command in (
        ["sample", str(process.pid), "5", "-file", str(out / f"{name}.sample.txt")],
        ["screencapture", "-x", str(out / f"{name}.png")],
    ):
        subprocess.run(command, stdout=subprocess.DEVNULL, check=False)


def measure(browser, card, out, name):
    with tempfile.TemporaryDirectory() as directory:
        profile, trace = pathlib.Path(directory, "profile"), pathlib.Path(directory, "trace")
        profile.mkdir()
        (profile / "settings.json").write_text(json.dumps({"knows_risks": True}))
        environment = os.environ | {
            "SPOOK_CARD": card, "SPOOK_TRACE": str(trace), "SPOOK_PROFILE": str(profile)}
        process = subprocess.Popen([browser, PAGE], env=environment)
        try:
            time.sleep(WARM_UP)
            start, before = time.time(), processor_time(process.pid)
            time.sleep(SECONDS)
            end, after = time.time(), processor_time(process.pid)
            if out:
                look(process, out, name)
        finally:
            process.terminate()
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        if out:
            shutil.copy(trace, out / f"{name}.trace.txt")
        lines = [line.split() for line in trace.read_text().splitlines()]
    found = next((" ".join(line[2:]) for line in lines if line[1:2] == ["card"] and line[2] != "uploaded"), "-")
    lines = [line for line in lines if len(line) > 2 and start <= float(line[0]) <= end]
    values = lambda what: [float(line[2]) for line in lines if line[1] == what]
    # Older browsers do not note when the window is done, only when the page is.
    last = "window" if values("window") else "draw"
    ends = [float(line[0]) for line in lines if line[1] == last]
    gaps = [(late - early) * 1000 for early, late in zip(ends, ends[1:])]
    return {
        "name": found,
        "frames": len(ends) / (end - start),
        "window": values("window"),
        "draw": values("draw"),
        "shown": values("presented"),
        "gap": gaps,
        "processor": (after - before) / (end - start) * 100,
        "memory": max((int(line[5]) for line in lines if line[1:3] == ["card", "uploaded"]), default=0) / 1e6,
    }


def times(values):
    if len(values) < 2:
        return "-"
    return f"{statistics.median(values):.1f} / {statistics.quantiles(values, n=20)[-1]:.1f}"


def main():
    parser = argparse.ArgumentParser(description=__doc__.partition("\n")[0])
    parser.add_argument("browser")
    parser.add_argument("rounds", nargs="?", type=int, default=3)
    parser.add_argument("--card", choices=("0", "1"))
    parser.add_argument("--out", type=pathlib.Path)
    options = parser.parse_args()
    print("Milliseconds are the median / 95th percentile.\n")
    print("| Card | Frames/s | Window's thread | Painter | Handed over until shown | Between frames "
          "| Processor | On the card |")
    print("|---|---|---|---|---|---|---|---|")
    for index in range(options.rounds):
        # In turns, so that whatever else the machine does hits both.
        for card in [options.card] if options.card else ["0", "1"]:
            found = measure(options.browser, card, options.out, f"card-{card}-{index + 1}")
            columns = [times(found[what]) for what in ("window", "draw", "shown", "gap")]
            print(f"| {found['name']} | {found['frames']:.1f} | {' | '.join(columns)} "
                  f"| {found['processor']:.0f}% | {found['memory']:.1f} MB |", flush=True)


if __name__ == "__main__":
    main()
