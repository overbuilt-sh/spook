#!/usr/bin/env python3
"""Writes tests/wpt/missing.md: what is missing or wrong, by how much it matters.

    python3 tests/wpt/missing.py <commit> <results.txt and details.txt of all parts>...

It compares with the newest results of Chrome on wpt.fyi: only tests count that
pass there, or of which more subtests pass. features.txt says what they are
about.
"""

import collections
import gzip
import json
import re
import sys
import urllib.request
from pathlib import Path

import night

HERE = Path(__file__).resolve().parent
RUNS = "https://wpt.fyi/api/runs?product=chrome&label=stable&label=master&max-count=1"
# A test of drawing has no subtests, so that both have to count.
SUBTESTS = 20


def load(url):
    with urllib.request.urlopen(url, timeout=300) as answer:
        raw = answer.read()
    return json.loads(gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw)


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    commit, *parts = sys.argv[1:]
    run = load(RUNS)[0]
    chrome = {test[1:]: (found["s"], *found["c"]) for test, found in load(run["results_url"]).items()}
    ours, messages = {}, collections.defaultdict(str)
    for part in map(Path, parts):
        for test, (status, passed, _) in night.results(part).items():
            ours[test] = (status == "pass", passed)
        for line in (part / "details.txt").read_text(errors="replace").splitlines():
            test, _, rest = line.partition("\t")
            messages[test] += rest[:300]

    features = [line.split("\t") for line in (HERE / "features.txt").read_text().splitlines() if line[:1] != "#"]
    features.append(["few", "Other", ".", "-"])
    totals = {name: [use, 0, 0, collections.Counter(), collections.Counter()] for use, name, *_ in features}
    for test, (passes, passed) in ours.items():
        if passes or test not in chrome:
            continue
        status, good, count = chrome[test]
        win, more = status in ("O", "P") and good == count, max(0, good - passed)
        if not win and not more:
            continue
        for _, name, path, message in features:
            if (path != "-" and re.search(path, test)) or (message != "-" and re.search(message, messages[test])):
                total = totals[name]
                total[1] += win
                total[2] += more
                total[3][test.rpartition("/")[0]] += 1 + more / SUBTESTS
                cause = re.sub(r"\d+(\.\d+)?", "N", messages[test].split("\t")[-1])[:90]
                if cause:
                    total[4][cause] += 1
                break

    share = 100 * sum(passes for passes, _ in ours.values()) / max(len(ours), 1)
    lines = ["# What is missing", "",
             f"Tests that Chrome {run['browser_version'].split('.')[0]} passes and Spook at {commit[:8]} does not, "
             f"which passes {share:.1f}% of {len(ours)} tests. Written by missing.py after each full run. Within a "
             "table the most tests come first, with 20 subtests counted like one test. How much sites use something "
             "is a judgement."]
    for use, title in (("many", "Used by many sites"), ("few", "Used by few sites yet"), ("none", "Hardly used")):
        lines += ["", f"## {title}", "", "| What | Tests | Subtests | Mostly in | Most common message |",
                  "| --- | --- | --- | --- | --- |"]
        rows = [(name, total) for name, total in totals.items() if total[0] == use and total[1] + total[2]]
        for name, (_, tests, subtests, places, causes) in sorted(rows, key=lambda row: -(row[1][1] + row[1][2] / SUBTESTS)):
            place = places.most_common(1)[0][0]
            cause = causes.most_common(1)[0][0].replace("|", "\\|").replace("`", "'") if causes else ""
            lines.append(f"| {name} | {tests} | {subtests} | {place} | {f'`{cause}`' if cause else ''} |")
    (HERE / "missing.md").write_text("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
