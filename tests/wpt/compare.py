#!/usr/bin/env python3
"""Compares Web Platform Tests of two commits, for several people in turn.

From a clone of the repository, on a machine that tests/wpt/machine.sh set up:

    python3 tests/wpt/compare.py add <commit> <base> css/css-grid dom/nodes
    python3 tests/wpt/compare.py wait <job> <seconds>
    python3 tests/wpt/compare.py list

`add` prints the name of a job and starts working if nobody does. `wait` ends
with 3 if the job is not finished by then, and otherwise prints what it found.
A job builds both commits, runs the tests with both, and runs what differs
twice more, so that unreliable tests are named as such. `--repeat=20` before the
paths runs everything twenty times instead, and counts. Results stay for a week
in $WPT_WORK, so the same base is only run once for the same tests.

Jobs hold $WPT_WORK/lock, which `night.py --lock` can share: a full run then
goes on between them.
"""

import fcntl
import hashlib
import os
import re
import shutil
import subprocess
import sys
import time
import traceback
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import night

JOBS = night.WORK / "jobs"
LOCK = night.WORK / "lock"
WEEK = 7 * 24 * 3600


def reasons(output):
    found = {}
    for line in (output / "details.txt").read_text(errors="replace").splitlines():
        test, *rest = line.split("\t")
        found.setdefault(test, " ".join(rest)[:200])
    return found


def repeat(runner, commit, base, places, name, times):
    """How often each test passed with both commits."""
    counts = {}
    for attempt in range(1, times + 1):
        for side, which in enumerate((base, commit)):
            output = runner.run(which, f"times-{name}-{attempt}", places)
            if output is None:
                return f"{which[:8]} does not build: see {night.WORK}/build.txt"
            for test, (status, *_) in night.results(output).items():
                counts.setdefault(test, ({}, {}))[side].setdefault(status, []).append(attempt)
    lines = [f"{times} runs each of {commit[:8]} and its base {base[:8]}"]
    for test, sides in sorted(counts.items()):
        lines.append(test)
        for title, side in zip(("base", "commit"), sides):
            lines.append(f"  {title:6} " + ", ".join(f"{len(runs)} {status}" for status, runs in sorted(side.items())))
    if not counts:
        lines.append("NOTHING RAN: do these paths exist?")
    lines.append(f"\nAll results: {night.WORK}/results/<commit>/times-{name}-<n>")
    return "\n".join(lines)


def compare(job, commit, base, places):
    log = open(job / "log.txt", "a", buffering=1)
    runner = night.Runner(LOCK)
    night.say = lambda text: print(time.strftime("%H:%M:%S"), text, file=log)
    times = [int(place.partition("=")[2]) for place in places if place.startswith("--repeat=")]
    places = [place for place in places if not place.startswith("--")]
    name = hashlib.sha256("\n".join([runner.runners.name, *places]).encode()).hexdigest()[:12]
    if times:
        return repeat(runner, commit, base, places, name, min(times[0], 100))
    started = time.monotonic()
    outputs = []
    for which in (base, commit):
        output = runner.run(which, f"dirs-{name}", places)
        if output is None:
            return f"{which[:8]} does not build:\n" + (night.WORK / "build.txt").read_text(errors="replace")[-4000:]
        outputs.append(output)
    old, new = map(night.results, outputs)
    passes = lambda found: {test for test, (status, *_) in found.items() if status == "pass"}
    lost = (passes(old) & new.keys()) - passes(new)
    gained = (passes(new) & old.keys()) - passes(old)
    unsteady = set()
    for attempt in (1, 2):
        if lost - unsteady:
            unsteady |= runner.passing(commit, lost - unsteady, attempt)
        if gained - unsteady:
            unsteady |= runner.passing(base, gained - unsteady, attempt)
    lost, gained = lost - unsteady, gained - unsteady

    lines = [f"{commit[:8]} compared with {base[:8]}: {' '.join(places)}"]
    lines.append(f"ran {len(new)} (base {len(old)}), pass {len(passes(new))} (base {len(passes(old))}), "
                 f"lost {len(lost)}, gained {len(gained)}, unsteady {len(unsteady)}, "
                 f"{(time.monotonic() - started) / 60:.0f} minutes")
    if not new:
        lines.append("NOTHING RAN: do these paths exist?")
    hashes = [night.digest(runner.runners / which) for which in (base, commit) if (runner.runners / which).exists()]
    if len(hashes) == 2 and hashes[0] == hashes[1]:
        lines.append("BOTH RUNNERS ARE THE SAME: nothing that is compiled into them differs.")
    why = reasons(outputs[1])
    lines += [f"\nLOST {len(lost)}"]
    for test in sorted(lost):
        status, passed, total = new[test]
        lines.append(f"  {status} {test} {passed}/{total}  {why.get(test, '')}")
    lines += [f"\nGAINED {len(gained)}", *(f"  {test}" for test in sorted(gained))]
    changed = {test: new[test][1] - old[test][1] for test in new.keys() & old.keys() - lost - gained - unsteady}
    for title, sign in (("FEWER SUBTESTS PASS (run once)", -1), ("MORE SUBTESTS PASS (run once)", 1)):
        some = sorted((test for test, by in changed.items() if by * sign > 0), key=lambda test: -abs(changed[test]))
        lines.append(f"\n{title} {len(some)}")
        for test in some[:60]:
            lines.append(f"  {changed[test]:+} {test} {old[test][1]}/{old[test][2]} -> {new[test][1]}/{new[test][2]}")
    lines += [f"\nUNSTEADY {len(unsteady)}", *(f"  {test}" for test in sorted(unsteady))]
    missing = old.keys() - new.keys()
    if missing:
        lines += [f"\nONLY RAN WITH THE BASE {len(missing)}", *(f"  {test}" for test in sorted(missing)[:40])]
    lines.append(f"\nAll results: {outputs[1]}")
    return "\n".join(lines)


def waiting():
    return sorted((job for job in JOBS.iterdir() if not job.suffix and not (job / "report.txt").exists()),
                  key=lambda job: (job / "job.txt").stat().st_mtime)


def work():
    """Does all jobs, oldest first. Ends when there are none, or if somebody else does them."""
    with open(night.WORK / "worker", "a") as own:
        try:
            fcntl.flock(own, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        if jobs := waiting():
            commit, base, *places = (jobs[0] / "job.txt").read_text().split("\n")
            try:
                report = compare(jobs[0], commit, base, places)
            except (Exception, SystemExit):
                report = "THE COMPARISON FAILED\n" + traceback.format_exc()
            (jobs[0] / "report.new").write_text(report + "\n")
            (jobs[0] / "report.new").rename(jobs[0] / "report.txt")
            # The next one with a new process, in case this file changed.
            os.execv(sys.executable, [sys.executable, __file__, "work"])
        limit = time.time() - WEEK
        for old in [*JOBS.iterdir(), *night.WORK.glob("results/*/*")]:
            if old.stat().st_mtime < limit:
                shutil.rmtree(old)


def start():
    log = open(night.WORK / "worker.txt", "a")
    subprocess.Popen([sys.executable, __file__, "work"], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                     start_new_session=True)


def main():
    os.environ.setdefault("LC_ALL", "C")
    JOBS.mkdir(parents=True, exist_ok=True)
    command, *arguments = sys.argv[1:] or ["help"]
    if command == "add" and len(arguments) >= 3:
        commit, base = (night.git("rev-parse", "--verify", f"{name}^{{commit}}") for name in arguments[:2])
        text = "\n".join([commit, base, *sorted({place.strip("/") for place in arguments[2:]})])
        job = JOBS / hashlib.sha256(text.encode()).hexdigest()[:10]
        report = job / "report.txt"
        # A job that failed can be tried again.
        if report.exists() and re.match("THE COMPARISON FAILED|.* does not build", report.read_text()):
            report.unlink()
        if not job.exists():
            partial = job.with_suffix(".new")
            partial.mkdir(exist_ok=True)
            (partial / "job.txt").write_text(text)
            partial.rename(job)
        print(job.name)
        start()
    elif command == "wait" and len(arguments) == 2:
        job, end = JOBS / arguments[0], time.monotonic() + float(arguments[1])
        # In case the machine was started again since.
        start()
        while not (job / "report.txt").exists():
            if time.monotonic() > end:
                before = [other.name for other in waiting()]
                place = before.index(job.name) if job.name in before else 0
                last = (job / "log.txt").read_text().splitlines()[-1:] if (job / "log.txt").exists() else []
                print(f"{place} jobs before this one" if place else " ".join(last) or "starts soon")
                sys.exit(3)
            time.sleep(1)
        print((job / "report.txt").read_text(), end="")
    elif command == "list":
        for job in waiting():
            commit, base, *places = (job / "job.txt").read_text().split("\n")
            print(job.name, commit[:8], base[:8], " ".join(places)[:150])
    elif command == "work":
        work()
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
