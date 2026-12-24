"""Runs Speedometer 3.1 in every browser, from a copy of it that is not ours.

    git clone --depth 1 -b release/3.1 https://github.com/WebKit/Speedometer ~/speed/s
    sudo -E python3 benchmarks/speedometer.py check --source ~/speed/s --work ~/bench --out ~/speed/check
    sudo -E python3 benchmarks/speedometer.py run --source ~/speed/s --work ~/bench --out ~/speed/run --runs 5

After benchmarks/run.sh has prepared the machine. `check` runs each suite once
by itself and writes down what the page contains after each step, with a
picture: a suite that does not do its work must not count. `run` leaves the
benchmark alone until it is over.
"""

import argparse
import fcntl
import functools
import http.server
import json
import math
import os
import pathlib
import random
import statistics
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).parent
PORT = 8080
# Loaded before the benchmark, which stays as it is.
HOOK = r"""
{
  const tell = (what) => fetch('/told', { method: 'POST', body: JSON.stringify(what) });
  const checks = CHECKS;
  const text = (e) => String(e?.stack ? `${e.message ?? ''} ${e.stack}` : e).slice(0, 1500);
  const watch = (w, where) => {
    w.addEventListener('error', (e) => tell({ kind: 'error', where, text: text(e.error ?? e.message ?? e.type) }));
    w.addEventListener('unhandledrejection', (e) => tell({ kind: 'error', where, text: text(e.reason) }));
    const old = w.console.error;
    w.console.error = (...all) => { tell({ kind: 'console', where, text: all.map(text).join(' ') }); old.apply(w.console, all); };
  };
  watch(window, 'runner');
  const look = (doc) => {
    const seen = { elements: 0, text: 0, items: 0, checked: 0, svg: 0, canvas: [], tags: {} };
    const visit = (root) => {
      for (const e of root.querySelectorAll('*')) {
        seen.elements++;
        const tag = e.localName;
        seen.tags[tag] = (seen.tags[tag] ?? 0) + 1;
        if (e.namespaceURI.endsWith('svg')) seen.svg++;
        if (tag === 'li' || tag === 'todo-item') seen.items++;
        if (e.checked) seen.checked++;
        if (tag === 'canvas' && e.width && e.height) {
          try {
            const data = e.getContext('2d').getImageData(0, 0, e.width, e.height).data;
            let drawn = 0;
            for (let i = 3; i < data.length; i += 4) drawn += data[i] > 0;
            seen.canvas.push([e.width, e.height, drawn]);
          } catch (error) { seen.canvas.push(text(error)); }
        }
        for (const n of e.childNodes) if (n.nodeType === 3 && tag !== 'script' && tag !== 'style') seen.text += n.data.trim().length;
        if (e.shadowRoot) visit(e.shadowRoot);
      }
    };
    visit(doc);
    seen.height = doc.body.getBoundingClientRect().height;
    return seen;
  };
  addEventListener('DOMContentLoaded', () => {
    const client = globalThis.benchmarkClient;
    if (!client) return tell({ kind: 'error', where: 'runner', text: 'the benchmark did not load' });
    const wrap = (name, before) => {
      const old = client[name];
      client[name] = async function (...all) { await before(...all); return old.apply(this, all); };
    };
    tell({ kind: 'start', width: innerWidth, height: innerHeight, ratio: devicePixelRatio, agent: navigator.userAgent });
    wrap('handleError', (error) => tell({ kind: 'failed', text: text(error) }));
    const over = client.didFinishLastIteration;
    client.didFinishLastIteration = function (metrics) {
      const result = over.call(this, metrics);
      tell({ kind: 'end', values: this._measuredValuesList, score: document.getElementById('result-number').textContent,
        confidence: document.getElementById('confidence-number').textContent });
      return result;
    };
    if (!checks) {
      wrap('didRunSuites', () => { tell({ kind: 'iteration' }); });
      return;
    }
    let watched;
    wrap('willRunTest', (suite, test) => {
      const w = document.querySelector('iframe.test-runner').contentWindow;
      if (w !== watched || !w.isWatched) { watched = w; w.isWatched = true; watch(w, suite.name); }
    });
    wrap('didRunTest', async (suite, test) => {
      await new Promise((done) => setTimeout(done, 300));
      await tell({ kind: 'step', suite: suite.name, test: test.name, seen: look(document.querySelector('iframe.test-runner').contentDocument) });
    });
  });
}
"""

# Loaded before the page of each suite when a run is watched.
INSIDE = r"""
{
  const tell = (kind, text) => fetch('/told', { method: 'POST', body: JSON.stringify({ kind, where: location.pathname, text: String(text).slice(0, 1500), at: performance.now() }) });
  addEventListener('error', (e) => tell('error', e.error?.stack ? `${e.message} ${e.error.stack}` : e.message || `could not load ${e.target.src ?? e.target.href}`), true);
  addEventListener('unhandledrejection', (e) => tell('error', e.reason?.stack ?? e.reason));
  for (const kind of ['DOMContentLoaded', 'load'])
    addEventListener(kind, () => tell('page', `${kind}, unknown elements: ${[...document.querySelectorAll(':not(:defined)')].map((e) => e.localName)}`));
}
"""


class Handler(http.server.SimpleHTTPRequestHandler):
    """Serves the benchmark, and listens to what the hook tells."""

    protocol_version = "HTTP/1.1"
    told: pathlib.Path
    is_watched = "WATCHED" in os.environ
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map, ".mjs": "text/javascript"}

    def log_message(self, *_):
        pass

    def answer(self, body: bytes, kind: str):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.partition("?")[0]
        if path in ("/", "/check"):
            page = (pathlib.Path(self.directory) / "index.html").read_text()
            hook = HOOK.replace("CHECKS", "true" if path == "/check" else "false")
            return self.answer(page.replace("<head>", f"<head><script>{hook}</script>", 1).encode(), "text/html")
        if self.is_watched and path.endswith("/index.html"):
            page = (pathlib.Path(self.directory) / path.lstrip("/")).read_text()
            return self.answer(page.replace("<head>", f"<head><script>{INSIDE}</script>", 1).encode(), "text/html")
        return super().do_GET()

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        picture = Handler.told.parent / "take"
        if body["kind"] == "step":
            # The other process takes a picture, and then the benchmark goes on.
            picture.write_text(f"{body['suite']}-{body['test']}".replace(" ", "_"))
            end = time.time() + 5
            while picture.exists() and time.time() < end:
                time.sleep(0.02)
        with open(Handler.told, "a") as file:
            file.write(json.dumps({**body, "time": time.time()}) + "\n")
        self.answer(b"{}", "application/json")


def serve(source: str, told: str):
    Handler.told = pathlib.Path(told)
    handler = functools.partial(Handler, directory=source)
    http.server.ThreadingHTTPServer(("127.0.0.1", PORT), handler).serve_forever()


def suites(source: pathlib.Path) -> list[str]:
    """The names of those that run without any choice."""
    found = []
    for part in (source / "resources/tests.mjs").read_text().split("Suites.push({")[1:]:
        if "disabled: true" not in part:
            found.append(part.split('name: "', 1)[1].split('"', 1)[0])
    return found


def confidence(values: list[float]) -> float:
    """Half of the 95% interval of the mean, by Student's t."""
    t = [0, 12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228]
    n = len(values)
    return t[min(n - 1, 10)] * statistics.stdev(values) / math.sqrt(n) if n > 1 else math.nan


def report(out: pathlib.Path):
    """Tables of the runs, each of which counts once."""
    runs = [json.loads(line) for line in (out / "runs.jsonl").read_text().splitlines()]
    names = list(dict.fromkeys(r["browser"] for r in runs))
    names.sort(key=lambda n: (not n.startswith("spook"), n))
    totals: dict = {}
    for r in runs:
        if r.get("values"):
            for suite in r["values"][0]["tests"]:
                each = [v["tests"][suite]["total"] for v in r["values"]]
                totals.setdefault(suite, {}).setdefault(r["browser"], []).append(statistics.mean(each))
    print("| | " + " | ".join(names) + " |\n| --- |" + " ---: |" * len(names))
    scores = {n: [statistics.mean(v["score"] for v in r["values"]) for r in runs if r["browser"] == n and r.get("values")] for n in names}
    print("| Runs | " + " | ".join(str(len(scores[n])) for n in names) + " |")
    print("| Score | " + " | ".join(f"{statistics.mean(scores[n]):.3g} ± {confidence(scores[n]):.2g}" if scores[n] else "–" for n in names) + " |")
    print("\n| Suite, ms | " + " | ".join(names) + " | " + " | ".join(f"{n} ÷ helium" for n in names if n != "helium") + " |")
    print("| --- |" + " ---: |" * (2 * len(names) - 1))
    for suite, by in totals.items():
        cells = [f"{statistics.mean(by[n]):.1f} ± {confidence(by[n]):.1f}" if n in by else "–" for n in names]
        cells += [f"{statistics.mean(by[n]) / statistics.mean(by['helium']):.1f}" if n in by and "helium" in by else "–" for n in names if n != "helium"]
        print(f"| {suite} | " + " | ".join(cells) + " |")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("what", choices=["check", "run", "report", "serve"])
    parser.add_argument("--source", type=pathlib.Path)
    parser.add_argument("--work", type=pathlib.Path)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    parser.add_argument("--browsers", default="spook,ladybird,helium,helium-interpreter")
    parser.add_argument("--suites", default="", help="names; all of the benchmark by default")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--iterations", type=int, default=10)
    parser.add_argument("--rest", type=float, default=0.5, help="seconds to wait before memory is read again at the end")
    parser.add_argument("--patience", type=float, default=90, help="seconds without progress that end a run")
    settings = parser.parse_args()
    if settings.what == "serve":
        return serve(str(settings.source), str(settings.out))
    if settings.what == "report":
        return report(settings.out)

    import measure
    from screen import Screen

    out, work, source = (p.resolve() for p in (settings.out, settings.work, settings.source))
    out.mkdir(parents=True, exist_ok=True)
    told = out / "told.jsonl"
    lock = open(work / "lock", "w")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    measure.shape("none")
    server = subprocess.Popen(["ip", "netns", "exec", "bench", sys.executable, __file__, "serve", "--source", source, "--out", told])
    screen = Screen(os.environ["DISPLAY"], os.environ["FRAMEBUFFER"])
    screen.display.screen().root.warp_pointer(1599, 1099)
    screen.display.sync()
    names = settings.browsers.split(",")
    sizes, areas = {}, {}
    chosen = settings.suites.split(",") if settings.suites else suites(source)
    if settings.what == "check":
        todo = [(n, s, 1) for s in chosen for n in names]
        random.shuffle(todo)
    else:
        rounds = [random.sample(names, len(names)) for _ in range(settings.runs)]
        todo = [(n, settings.suites, settings.iterations) for r in rounds for n in r]
    try:
        for name in names:
            sizes[name], areas[name] = measure.calibrate(name, work, screen)
        for count, (name, suite, iterations) in enumerate(todo):
            told.write_text("")
            (out / "take").unlink(missing_ok=True)
            browser = measure.Browser(name, work, screen, sizes)
            record = {"browser": name, "suite": suite, "steps": [], "errors": [], "state": "stuck"}
            label = name.partition("@")[0]
            try:
                query = f"?startAutomatically&iterationCount={iterations}" + (f"&suites={suite}" if suite else "")
                address = f"http://localhost:{PORT}/{'check' if settings.what == 'check' else ''}{query}"
                started = last = time.time()
                browser.open(address)
                at = 0
                while time.time() - last < settings.patience and record["state"] == "stuck":
                    time.sleep(0.02)
                    if (out / "take").exists():
                        try:
                            measure.picture(screen, areas[name], out / f"{(out / 'take').read_text()}-{label}.png")
                        finally:
                            (out / "take").unlink()
                    lines = told.read_text().splitlines()
                    for line in map(json.loads, lines[at:]):
                        last = time.time()
                        kind = line.pop("kind")
                        if kind == "step":
                            record["steps"].append(line)
                        elif kind == "page":
                            record.setdefault("pages", []).append(line)
                        elif kind in ("error", "console"):
                            record["errors"].append(line)
                        elif kind == "start":
                            record["window"] = line
                        elif kind == "iteration":
                            record.setdefault("rounds", []).append(browser.memory)
                        elif kind == "end":
                            record |= {"state": "done", **line}
                        elif kind == "failed":
                            record["errors"].append(line)
                            record["state"] = "failed"
                    at = len(lines)
                    if browser.process.poll() is not None:
                        record["state"] = "crashed"
                record |= {"seconds": time.time() - started, "memory": browser.peak}
                time.sleep(max(settings.rest, 0.5))
                record["memory_after"] = browser.memory
                try:
                    measure.picture(screen, areas[name], out / f"end-{suite or count}-{label}.png")
                except ValueError:
                    record["errors"].append({"where": "window", "text": "it does not have its size"})
                if record["state"] != "done":
                    record["log"] = (work / "browser.log").read_text(errors="replace")[-3000:]
            finally:
                browser.close()
            with open(out / ("steps.jsonl" if settings.what == "check" else "runs.jsonl"), "a") as file:
                file.write(json.dumps(record) + "\n")
            print(f"{count + 1}/{len(todo)}", name, suite, record["state"], f"{record['seconds']:.0f} s", record.get("score", ""),
                  record.get("confidence", ""), len(record["steps"]), "steps", len(record["errors"]), "errors", flush=True)
    finally:
        server.kill()


if __name__ == "__main__":
    main()
