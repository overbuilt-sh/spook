"""Publish counts only. Keep test names, diagnostics and crash details off Actions."""

import json
import os
from collections import Counter
from pathlib import Path

out = Path(os.environ["WPT_WORK"]) / "out"
baseline = set(Path("tests/wpt/passing.txt").read_text().splitlines())
passing = set((out / "passing.txt").read_text().splitlines())
ran = set()
counts = Counter()
for line in (out / "times.txt").read_text().splitlines():
    _, status, path = line.split(" ", 2)
    if status not in {"pass", "fail", "blank", "crash", "timeout", "error"}:
        raise ValueError("Unexpected outcome")
    if path in ran or (status == "pass") != (path in passing):
        raise ValueError("Inconsistent results")
    ran.add(path)
    counts[status] += 1

expected = baseline & ran
if not expected or not passing or not passing <= ran:
    raise ValueError("No comparable results")

results = {
    "commit": os.environ["COMMIT"],
    "suite": os.environ["SUITE"],
    "shard": os.environ["SHARD"],
    "wpt": Path("tests/wpt/revision").read_text().strip(),
    "ran": len(ran),
    "outcomes": counts,
    "baseline_passes_in_run": len(expected),
    "lost": len(expected - passing),
    "gained": len(passing - expected),
}
report = Path("report")
report.mkdir()
(report / "results.json").write_text(json.dumps(results, indent=2) + "\n")
(report / "summary.md").write_text(
    f"### WPT {results['suite']} {results['shard']} at `{results['commit']}`\n\n"
    f"{len(passing)} of {len(ran)} passed. Among the same tests, "
    f"{len(expected)} passed in `tests/wpt/passing.txt`.\n\n"
    f"{results['lost']} lost, {results['gained']} gained (single run, no retries).\n"
)
