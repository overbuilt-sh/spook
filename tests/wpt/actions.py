"""Compare privately: SHA-256 of each UTF-8 path without its newline.

To stage a full run's first-pass baseline privately, from the tested checkout:
    target/release/examples/wpt --list /path/to/pinned/wpt > manifest.txt
    python3 tests/wpt/actions.py restore /path/to/unpacked/report manifest.txt private-output
The destination must be new. Never upload the decoded files automatically.
"""

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
RUNNER = "target/release/examples/wpt"
REVISION = (HERE / "revision").read_text().strip()
STATUSES = "pass fail blank crash timeout error".split()


def require(condition):
    if not condition:
        raise ValueError("Incomplete or inconsistent WPT results")


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def fingerprint(ids):
    return digest("\n".join(sorted(ids)))


def metadata():
    return dict(commit=os.environ["COMMIT"], suite=os.environ["SUITE"], wpt=REVISION)


def baseline(suite):
    return {p for p in (HERE / "passing.txt").read_text().splitlines()
            if suite == "full" or p.startswith("url/")}


def read_run(folder):
    ran = set()
    passing = set((folder / "passing.txt").read_text().splitlines())
    for line in (folder / "times.txt").read_text().splitlines():
        _, status, path = line.split(" ", 2)
        require(status in STATUSES and path not in ran and (status == "pass") == (path in passing))
        ran.add(path)
    require(ran and passing <= ran)
    return ran, passing


def retry(work, lost):
    recovered = set()
    paths = sorted(lost)
    # The runner accepts prefixes. Only credit exact matches from this batch.
    for attempt in range(3):
        for start in range(0, len(paths), 500):
            batch = set(paths[start:start + 500])
            folder = work / f"retry-{attempt}-{start}"
            subprocess.run([RUNNER, work / "wpt", folder, *sorted(batch)], check=True)
            ran, passed = read_run(folder)
            require(batch <= ran)
            recovered.update(batch & passed)
    return recovered


def shard():
    work = Path(os.environ["WPT_WORK"])
    suite = os.environ["SUITE"]
    part, count = map(int, os.environ["SHARD"].split("/"))
    paths = subprocess.check_output([RUNNER, "--list", work / "wpt"], text=True).splitlines()
    if suite == "smoke":
        paths = [p for p in paths if p.startswith("url/")]
    ran, passing = read_run(work / "out")
    require(len(paths) == len(set(paths)) and ran == set(paths[part - 1::count]))
    lost = (baseline(suite) & ran) - passing
    # Exercise retries even on a clean smoke run, without counting the control.
    targets = lost or ({min(passing)} if suite == "smoke" else set())
    flaky = retry(work, targets) & lost
    rows = {}
    for line in (work / "out/summary.md").read_text().splitlines()[3:]:
        area, _, *cells, subtests = line.strip("|").split("|")
        values = list(map(int, cells + subtests.split(" of ")))
        require(len(values) == 8 and min(values) >= 0)
        rows[area.strip()] = values
    require(sum(sum(row[:6]) for row in rows.values()) == len(ran))
    require(sum(row[0] for row in rows.values()) == len(passing))
    data = dict(metadata(), part=part, count=count, rows=rows,
                manifest=fingerprint(map(digest, paths)), ran=sorted(map(digest, ran)),
                passing=sorted(map(digest, passing)), flaky=sorted(map(digest, flaky)))
    Path("part.json").write_text(json.dumps(data))


def table(rows, totals):
    lines = ["| Area | Passing | " + " | ".join(STATUSES) + " | subtests |", "|---" * 9 + "|"]
    for area, values in [("**All**", totals), *sorted(rows.items())]:
        share = 100 * values[0] / sum(values[:6])
        cells = " | ".join(map(str, values[:6]))
        lines.append(f"| {area} | {share:.1f}% | {cells} | {values[6]} of {values[7]} |")
    return "\n".join(lines) + "\n"


def aggregate():
    info = metadata()
    count = 2 if info["suite"] == "smoke" else 4
    expected = set(map(digest, baseline(info["suite"])))
    ran, passing, flaky, manifests = set(), set(), set(), set()
    rows = {}
    require(len(list(Path("parts").glob("*/part.json"))) == count)
    for i in range(1, count + 1):
        data = json.loads(Path(f"parts/part-{i}/part.json").read_text())
        require(all(data[k] == v for k, v in dict(info, part=i, count=count).items()))
        ids = set(data["ran"])
        require(ids and ids.isdisjoint(ran) and len(ids) == len(data["ran"]))
        require(set(data["passing"]) <= ids and set(data["flaky"]) <= ids)
        manifests.add(data["manifest"])
        ran.update(ids)
        passing.update(data["passing"])
        flaky.update(data["flaky"])
        for area, values in data["rows"].items():
            previous = rows.setdefault(area, [0] * 8)
            rows[area] = [a + b for a, b in zip(previous, values, strict=True)]

    require(manifests == {fingerprint(ran)} and expected and expected <= ran and passing)
    require(flaky <= expected - passing)
    totals = list(map(sum, zip(*rows.values(), strict=True)))
    require(sum(totals[:6]) == len(ran) and totals[0] == len(passing))
    lost, gained = expected - passing - flaky, passing - expected
    report = Path("report")
    report.mkdir()
    summary = table(rows, totals)
    (report / "summary.md").write_text(summary)
    results = dict(info, manifest=fingerprint(ran), summary_sha256=digest(summary),
                   ran=len(ran), outcomes=dict(zip(STATUSES, totals[:6])),
                   baseline_passes_in_run=len(expected), passing=sorted(passing),
                   gained=sorted(gained), lost=sorted(lost), flaky=sorted(flaky))
    (report / "results.json").write_text(json.dumps(results, indent=2) + "\n")
    (report / "overview.md").write_text(
        f"### WPT {info['suite']} at `{info['commit']}`\n\n"
        f"{len(passing)} of {len(ran)} passed on the first run (baseline: {len(expected)}).\n\n"
        f"{len(gained)} gained, {len(lost)} failed all three retries, "
        f"{len(flaky)} passed on retry.\n")


def restore(report, manifest, destination):
    data = json.loads((report / "results.json").read_text())
    paths = {digest(p): p for p in manifest.read_text().splitlines()}
    summary = (report / "summary.md").read_text()
    require(data["suite"] == "full" and data["wpt"] == REVISION)
    require(data["manifest"] == fingerprint(paths) and digest(summary) == data["summary_sha256"])
    passing = sorted(paths[key] for key in data["passing"])
    require(len(passing) == len(set(passing)) == data["outcomes"]["pass"])
    destination.mkdir(mode=0o700)
    (destination / "passing.txt").write_text("\n".join(passing) + "\n")
    (destination / "summary.md").write_text(summary)


if __name__ == "__main__":
    if sys.argv[1] == "restore":
        restore(*map(Path, sys.argv[2:]))
    else:
        {"shard": shard, "aggregate": aggregate}[sys.argv[1]]()
