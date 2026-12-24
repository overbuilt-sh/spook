#!/usr/bin/env python3
"""What single calls into the DOM cost, in Spook and in Helium.

    cargo build --release -p spook-engine --example calls
    python3 benchmarks/calls/measure.py target/release/examples/calls --helium /opt/helium/helium

Instructions do not depend on what else a machine does, so compare builds of
Spook with those: give several, separated by spaces. Needs `perf` on Linux.
"""

import argparse
import http.server
import json
import pathlib
import re
import subprocess
import tempfile
import threading

PAGE = pathlib.Path(__file__).with_name("calls.html")
NO_MACHINE_CODE = "--no-opt --no-maglev --no-sparkplug"


def instructions(program: str, name: str, count: int) -> int:
    command = ["perf", "stat", "-x,", "-e", "instructions:u", program, str(PAGE), name, str(count)]
    out = subprocess.run(command, capture_output=True, text=True, timeout=300)
    found = re.search(r"^(\d+),,instructions", out.stderr, re.M)
    if out.returncode or not found:
        raise SystemExit(f"{name}: {out.stderr[-500:]}")
    return int(found[1])


def per_call(program: str, name: str, nanoseconds: float) -> float:
    """From the difference of two runs, so that loading the page does not count."""
    count = max(4, min(20_000, int(20e6 / max(nanoseconds, 1))))
    return (instructions(program, name, 3 * count) - instructions(program, name, count)) / (2 * count)


def helium(program: str, flags: str) -> dict:
    """Runs the page without a window, and waits until it sends what it measured."""
    results, done = {}, threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(PAGE.read_bytes())

        def do_POST(self):
            results.update(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            self.send_response(204)
            self.end_headers()
            done.set()

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
        url = f"http://127.0.0.1:{server.server_port}/#measure"
        browser = subprocess.Popen(
            [program, "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--window-size=1280,800",
             f"--user-data-dir={profile}", f"--js-flags={flags}", url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        finished = done.wait(600)
        browser.terminate()
        browser.wait(20)
    server.shutdown()
    if not finished:
        raise SystemExit("Helium sent no results")
    return results


def without_loop(results: dict) -> dict:
    return {name: value - results["empty loop"] for name, value in results.items()}


def show(value: float | None) -> str:
    if value is None:
        return "–"
    return f"{value:,.0f}" if abs(value) >= 10 else f"{value:.1f}"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("spook", nargs="+", help="builds of the example `calls`")
    parser.add_argument("--helium", help="where Helium is, if it takes part")
    parser.add_argument("--cases", help="only those whose names have this in them, as a regular expression")
    parser.add_argument("--save", help="writes the numbers to this file")
    parser.add_argument("--with-helium", help="takes the numbers of Helium from such a file")
    options = parser.parse_args()

    columns = {}
    for program in options.spook:
        out = subprocess.run([program, str(PAGE)], capture_output=True, text=True, timeout=900, check=True)
        columns[f"{pathlib.Path(program).name}, ns"] = without_loop(json.loads(out.stdout))
    names = list(next(iter(columns.values())))[1:]
    if options.cases:
        names = [name for name in names if re.search(options.cases, name)]
    for program in options.spook:
        times = columns[f"{pathlib.Path(program).name}, ns"]
        empty = per_call(program, "empty loop", 50)
        counted = {name: per_call(program, name, times[name]) - empty for name in names}
        columns[f"{pathlib.Path(program).name}, instructions"] = counted
    if options.helium:
        columns["Helium, ns"] = without_loop(helium(options.helium, ""))
        columns["Helium without machine code, ns"] = without_loop(helium(options.helium, NO_MACHINE_CODE))
    if options.with_helium:
        known = json.loads(pathlib.Path(options.with_helium).read_text())
        columns |= {name: values for name, values in known.items() if name.startswith("Helium")}
    if options.save:
        pathlib.Path(options.save).write_text(json.dumps(columns, indent=1))

    print("| Call | " + " | ".join(columns) + " |")
    print("| --- |" + " ---: |" * len(columns))
    for name in names:
        print(f"| {name} | " + " | ".join(show(values.get(name)) for values in columns.values()) + " |")


if __name__ == "__main__":
    main()
