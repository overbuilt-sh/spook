#!/usr/bin/env python3
"""Runs all Web Platform Tests, and finds the commits that lost some.

From a clone of the repository with its history, on a Linux machine:

    python3 tests/wpt/night.py > report.md

1. Runs everything with the newest commit, in parts.
2. Runs what no longer passes three times more. What passes once is unreliable.
3. Looks for the commit that lost each of the others, for all of them at once:
   every build it makes halves the commits in question for as many as it can.

It keeps what it has done in $WPT_WORK (~/wpt-work), so that it goes on where it
was when it is started again. `--save` also writes the results into tests/wpt.
`--builds 12` is how many commits it may build for step 3, and `--lock <file>`
names a file to hold while it builds or tests, for machines that are shared.
"""

import argparse
import base64
import contextlib
import fcntl
import gzip
import hashlib
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
WORK = Path(os.environ.get("WPT_WORK", Path.home() / "wpt-work"))
# As many tests as fit on a command line.
AT_ONCE = 500
# How many built runners stay, of 50 MB each.
KEPT = 30
# Takes a third of the time to build, for tests that take hardly longer.
QUICK = {"CARGO_INCREMENTAL": "0", "CARGO_PROFILE_RELEASE_LTO": "off", "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "16"}
# A folder that several machines share, so that each runner is built once. They
# must have the same system, compiler and $WPT_WORK, which is compiled in.
SHARED = os.environ.get("WPT_RUNNERS")


def say(text):
    print(time.strftime("%H:%M:%S"), text, file=sys.stderr, flush=True)


def git(*arguments):
    done = subprocess.run(["git", "-C", ROOT, *arguments], check=True, capture_output=True, text=True)
    return done.stdout.strip()


@contextlib.contextmanager
def turn(lock):
    """Waits until nobody else on this machine does something large."""
    if lock is None:
        yield
        return
    with open(lock, "a") as file:
        fcntl.flock(file, fcntl.LOCK_EX)
        yield
    # Lets others who wait have their turn before this asks again.
    time.sleep(2)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def keep_newest(folder):
    old = sorted((file for file in folder.iterdir() if not file.suffix), key=lambda file: file.stat().st_mtime)
    for file in old[:-KEPT]:
        file.unlink(missing_ok=True)
        file.with_suffix(".sha256").unlink(missing_ok=True)


def fetch(binary):
    """Gets a runner that another machine built, if it is whole."""
    shared = Path(SHARED, binary.name) if SHARED else None
    if shared is None or not shared.exists() or not shared.with_suffix(".sha256").exists():
        return False
    new = binary.with_suffix(".new")
    shutil.copy(shared, new)
    if digest(new) != shared.with_suffix(".sha256").read_text().strip():
        return False
    new.rename(binary)
    return True


def share(binary):
    if SHARED:
        shared = Path(SHARED, binary.name)
        shared.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(binary, shared.with_suffix(".new"))
        shared.with_suffix(".new").rename(shared)
        shared.with_suffix(".sha256").write_text(digest(binary) + "\n")
        keep_newest(shared.parent)


class Runner:
    def __init__(self, lock):
        self.lock = lock
        self.source = WORK / "source"
        # What different compilers built is not compared with each other.
        version = subprocess.run(["rustc", "--version"], check=True, capture_output=True, text=True).stdout.split()[1]
        self.runners = WORK / "runners" / version

    def build(self, commit):
        """The runner as it was at a commit, or None if that does not build."""
        binary = self.runners / commit
        if binary.exists():
            return binary
        binary.parent.mkdir(parents=True, exist_ok=True)
        if fetch(binary):
            return binary
        if not self.source.exists():
            subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", ROOT, self.source], check=True)
        command = "cargo build --release --locked -q -p spook-engine --example wpt".split()
        with turn(self.lock):
            self.check_out(commit)
            say(f"building {commit[:8]}")
            environment = {**os.environ, **QUICK}
            environment["CARGO_TARGET_DIR"] = str(self.source / "target")
            with open(WORK / "build.txt", "w") as log:
                failed = subprocess.run(command, cwd=self.source, env=environment, stdout=log, stderr=log).returncode
            if failed:
                say(f"{commit[:8]} does not build: see {WORK}/build.txt")
                return None
            # Renamed, so that a copy that was cut off is never taken for a runner.
            shutil.copy(self.source / "target/release/examples/wpt", binary.with_suffix(".new"))
            binary.with_suffix(".new").rename(binary)
        keep_newest(binary.parent)
        share(binary)
        return binary

    def check_out(self, commit):
        subprocess.run(["git", "-C", self.source, "checkout", "-q", "-f", commit], check=True)

    def run(self, commit, name, arguments):
        """The directory with the results of a run, which may be an earlier one."""
        output = WORK / "results" / commit / name
        if (output / "summary.md").exists():
            return output
        binary = self.build(commit)
        if binary is None:
            return None
        output.mkdir(parents=True, exist_ok=True)
        with turn(self.lock), open(output / "log.txt", "w") as log:
            # The runner starts the server for handlers from there.
            self.check_out(commit)
            say(f"{commit[:8]}: {name}")
            command = [binary, WORK / "wpt", output, *arguments]
            if subprocess.run(command, stdout=log, stderr=log).returncode:
                (output / "summary.md").unlink(missing_ok=True)
                raise SystemExit(f"the run did not finish: see {output}/log.txt")
        return output

    def passing(self, commit, tests, attempt=1):
        """Those of some tests that pass at a commit, or None if it does not build."""
        tests, found = sorted(tests), set()
        for start in range(0, len(tests), AT_ONCE):
            some = tests[start : start + AT_ONCE]
            name = hashlib.sha256("\n".join(some).encode()).hexdigest()[:12]
            output = self.run(commit, f"{name}-{attempt}", some)
            if output is None:
                return None
            # The runner takes the starts of names, so others can be among them.
            found |= read(output / "passing.txt") & set(some)
        return found


def results(output):
    """Status, passed subtests and all subtests of each test. Names can have spaces."""
    found = {}
    for line in (output / "results.txt").read_text().splitlines():
        status, test, passed, total = re.fullmatch(r"(\S+) (.*?)(?: (\d+)/(\d+))?", line).groups()
        found[test] = (status, int(passed or 0), int(total or 0))
    return found


def read(path):
    return set(path.read_text().splitlines()) if path.exists() else set()


def blame(runner, commits, lost, builds):
    """Finds the commit that lost each test. The first commit is the one of the
    saved results and the last the newest. Returns for each test the places of
    the last commit known to pass it and the first known not to."""
    good = runner.passing(commits[0], lost) or set()
    good |= runner.passing(commits[0], lost - good, 2) or set()
    ranges = {test: (0, len(commits) - 1) for test in good}
    broken = set()
    for _ in range(builds):
        # The commit that says most about all tests together.
        value = {}
        for low, high in ranges.values():
            for place in range(low + 1, high):
                value[place] = value.get(place, 0) + min(place - low, high - place) / (high - low)
        places = [place for place in value if place not in broken]
        if not places:
            break
        place = max(places, key=lambda place: value[place])
        asked = {test for test, (low, high) in ranges.items() if low < place < high}
        passed = runner.passing(commits[place], asked)
        if passed is None:
            broken.add(place)
            continue
        passed |= runner.passing(commits[place], asked - passed, 2)
        for test in asked:
            low, high = ranges[test]
            ranges[test] = (place, high) if test in passed else (low, place)
    return ranges


def save(parts, commit, unreliable, still):
    logs = []
    for part in parts:
        packed = base64.encodebytes(gzip.compress((part / "passing.txt").read_bytes())).decode()
        logs.append(part / "for-update.txt")
        logs[-1].write_text(f"{(part / 'summary.md').read_text()}\n-----passing.txt.gz-----\n{packed}")
    subprocess.run(["sh", HERE / "update.sh", *logs], check=True)
    (HERE / "commit").write_text(commit + "\n")
    (HERE / "unreliable.txt").write_text("".join(f"{test}\n" for test in sorted(unreliable)))
    (HERE / "lost.txt").write_text("".join(f"{test}\t{cause}\n" for test, cause in sorted(still.items())))


def show(title, tests, limit=100):
    print(f"\n### {title}: {len(tests)}\n")
    for test in sorted(tests)[:limit]:
        print(f"- `{test}`")
    if len(tests) > limit:
        print(f"- and {len(tests) - limit} more")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("--parts", type=int, default=24)
    parser.add_argument("--builds", type=int, default=12)
    parser.add_argument("--commit", default="HEAD", help="what to test instead of what is checked out")
    parser.add_argument("--only", nargs="+", default=[], metavar="PATH", help="a few tests, to try all this out")
    parser.add_argument("--lock")
    parser.add_argument("--save", action="store_true")
    options = parser.parse_args()

    started = time.monotonic()
    subprocess.run(["sh", "-eu", "-c", ". tests/wpt/prepare.sh"], cwd=ROOT, check=True)
    runner = Runner(options.lock)
    head = git("rev-parse", options.commit + "^{commit}")
    # The commit of the saved results, or the one that saved them.
    known = HERE / "commit"
    base = known.read_text().strip() if known.exists() else git("log", "-1", "--format=%H", head, "--", HERE / "passing.txt")
    commits = [base, *git("rev-list", "--first-parent", "--reverse", f"{base}..{head}").split()]

    parts = []
    for part in range(1, options.parts + 1):
        shard = f"{part}/{options.parts}"
        name = shard.replace("/", "-of-") + "".join(f"-{path.replace('/', '-')}" for path in options.only)
        parts.append(runner.run(head, name, [*options.only, "--shard", shard]))
        if parts[-1] is None:
            raise SystemExit("the newest commit does not build")
    found = {test: status for part in parts for test, (status, *_) in results(part).items()}
    passing = {test for test, status in found.items() if status == "pass"}
    before, unreliable = read(HERE / "passing.txt"), read(HERE / "unreliable.txt")
    # Losses that somebody decided to accept, such as tests that only passed because nothing was drawn.
    accepted = read(Path(os.environ["WPT_ACCEPTED"])) if "WPT_ACCEPTED" in os.environ else set()
    tested = (time.monotonic() - started) / 60

    given_up = (before & found.keys() & accepted) - passing
    lost = (before & found.keys()) - passing - accepted
    again = set()
    for attempt in range(1, 4):
        # The whole list each time, so that the runs are alike.
        again |= runner.passing(head, lost, attempt)
    real = lost - again
    ranges = blame(runner, commits, real, options.builds) if real else {}

    share = 100 * len(passing) / max(len(found), 1)
    print(f"## Web Platform Tests at {head[:8]}: {share:.1f}%, {len(passing)} of {len(found)}\n")
    print(f"Compared with {base[:8]}, {len(commits) - 1} commits before: {len(passing - before)} gained, "
          f"{len(real)} lost, {len(again)} unreliable.")
    minutes = (time.monotonic() - started) / 60
    print(f"{tested:.0f} minutes for all tests, {minutes:.0f} with the search for commits.")
    # Saved results no longer have what was lost, so that is kept until it passes.
    still = dict(line.split("\t") for line in read(HERE / "lost.txt"))
    still = {test: cause for test, cause in still.items() if test in found and test not in passing | again}
    old = len(still)
    causes = {}
    for test, place in ranges.items():
        causes.setdefault(place, set()).add(test)
    for (low, high), tests in sorted(causes.items(), key=lambda cause: -len(cause[1])):
        if high - low == 1:
            title = git("log", "-1", "--format=%h %s", commits[high])
        else:
            title = f"one of {high - low} commits, {commits[low][:8]}..{commits[high][:8]}"
        show(title, tests)
        still |= dict.fromkeys(tests, commits[high][:8] if high - low == 1 else f"{commits[low][:8]}..{commits[high][:8]}")
    if old:
        print(f"\n{old} lost before still fail: see lost.txt.")
    if given_up:
        show("Lost, but accepted", given_up)
    if real - ranges.keys():
        show("Did not pass at the old commit either", real - ranges.keys())
    show("Unreliable", again - unreliable)
    gone = {test for test in before - found.keys() if test.startswith(tuple(options.only or [""]))}
    if gone:
        show("No longer there", gone)
    if options.save:
        save(parts, head, unreliable | again, still)


if __name__ == "__main__":
    main()
