#!/usr/bin/env python3
"""Compares two builds of the browser with whole runs of Speedometer, in turns.

    tools/pairs.py SPEEDOMETER PAIRS OLD NEW

SPEEDOMETER is a copy of its source. OLD and NEW are programs, or names that tools/build gave them. Each pair changes
which goes first, so that a machine that gets slower with time is no advantage for one of them.
"""
import functools, http.server, json, math, os, pathlib, statistics, subprocess, sys, tempfile, threading

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "benchmarks"))
import cli_speedometer
from speedometer import Handler


class Quiet(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        """A browser that ends leaves connections open."""


def run(program, source):
    handler = functools.partial(Handler, directory=str(source))
    with tempfile.TemporaryDirectory() as folder, Quiet(("127.0.0.1", 0), handler) as server:
        Handler.told = pathlib.Path(folder) / "events"
        Handler.told.touch()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        browser = subprocess.Popen(["sh", str(ROOT / "tools/spook")], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.DEVNULL, text=True, env={**os.environ, "SPOOK_BROWSER": program})
        out, sys.stdout = sys.stdout, open(os.devnull, "w")
        try:
            return cli_speedometer.measure(browser, f"http://127.0.0.1:{server.server_port}", Handler.told)
        finally:
            sys.stdout = out
            browser.kill()
            browser.wait()
            server.shutdown()


def main():
    if len(sys.argv) != 5:
        sys.exit(__doc__)
    source, pairs, names = pathlib.Path(sys.argv[1]).resolve(), int(sys.argv[2]), sys.argv[3:]
    kept = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "builds"
    programs = [str(pathlib.Path(name).resolve()) if "/" in name else str(kept / name) for name in names]
    for program in programs:
        if not os.access(program, os.X_OK):
            sys.exit(f"There is no program {program}")
    got = []
    for pair in range(pairs):
        both = {}
        for i in (0, 1) if pair % 2 == 0 else (1, 0):
            try:
                values, metrics = run(programs[i], source)
            except Exception as error:
                print(names[i], "failed:", error, flush=True)
                continue
            both[i] = values
            thread = {stage: round(data["ms"]) for stage, data in metrics["page_thread"].items() if data["ms"] > 1}
            print(f"{names[i]:12} {statistics.mean(v['score'] for v in values):6.2f}  rss {metrics['rss_kib'] // 1024} MiB  {thread}", flush=True)
        # A run without its other half says nothing.
        if len(both) == 2:
            got.append((both[0], both[1]))
    if not got:
        sys.exit(1)

    middle = lambda values, test: statistics.median(v["tests"][test]["total"] for v in values)
    logs = []
    print(f"\n{'ms, less is better':44}{'old':>8}{'new':>8}  new/old, then each pair")
    for test in got[0][0][0]["tests"]:
        ratios = [middle(new, test) / middle(old, test) for old, new in got]
        logs.append(statistics.mean(map(math.log, ratios)))
        old, new = (statistics.median(middle(pair[i], test) for pair in got) for i in (0, 1))
        print(f"{test:44}{old:8.1f}{new:8.1f}  {math.exp(logs[-1]):.2f}  " + " ".join(f"{r:.2f}" for r in ratios))
    print("geometric mean new/old", round(math.exp(statistics.mean(logs)), 3))


main()
