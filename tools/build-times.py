#!/usr/bin/env python3
"""Measures how long the browser takes to build: from nothing, with no change, and with one line more in a crate.

    tools/build-times.py [--keep] PROFILE...

PROFILE is one of Cargo.toml, such as "quick" or "release". What was built with it is deleted first, unless there is
--keep. The files that get a line are restored. Settings to compare can come from the environment, as in
CARGO_PROFILE_QUICK_OPT_LEVEL=1. For each build it tells the crates that took the longest, from `cargo --timings`.
"""
import json, os, pathlib, re, shutil, subprocess, sys, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
TOOLCHAIN = os.environ.get("SPOOK_TOOLCHAIN", "1.101.0")
# Somewhere in the middle of what each has.
PLACES = {
    "js": "crates/js/src/vm/property.rs",
    "css": "crates/css/src/cascade/custom.rs",
    "bindings": "crates/bindings/src/world.rs",
    "engine": "crates/engine/src/lib.rs",
    "browser ui": "apps/browser/src/ui/menu.rs",
}


def build(profile, name):
    start = time.monotonic()
    done = subprocess.run(
        ["cargo", f"+{TOOLCHAIN}", "build", "--locked", "--profile", profile, "--timings", "-p", "spook-browser"],
        cwd=ROOT, stderr=subprocess.PIPE, text=True)
    took = time.monotonic() - start
    if done.returncode:
        sys.exit("\n".join(re.findall(r"^error.*(?:\n .*)*", done.stderr, re.M)[:5]) or done.stderr[-2000:])
    page = (TARGET / "cargo-timings/cargo-timing.html").read_text()
    units = json.loads(re.search(r"UNIT_DATA = (\[.*?\]);\n", page, re.S)[1])
    units.sort(key=lambda unit: -unit["duration"])
    slow = ", ".join(f"{u['name'].removeprefix('spook-')}{u['target'].strip() and ' ' + u['target'].strip()} {u['duration']:.0f}"
                     for u in units[:9] if u["duration"] >= 1)
    print(f"{profile:8} {name:12} {took:6.1f} s  {len(units):3} units  {slow}", flush=True)


def main():
    keep = "--keep" in sys.argv
    if subprocess.run(["git", "diff", "--quiet", "HEAD"], cwd=ROOT).returncode:
        sys.exit("Commit first: this changes files and restores them.")
    for profile in [a for a in sys.argv[1:] if a != "--keep"]:
        if not keep:
            shutil.rmtree(TARGET / ("debug" if profile == "dev" else profile), ignore_errors=True)
            build(profile, "from nothing")
        build(profile, "no change")
        for name, place in PLACES.items():
            file = ROOT / place
            old = file.read_text()
            # A line in the first function also moves all that comes after it, as most changes do.
            new = re.sub(r"^( *)((?:pub(?:\(\w+\))? )?fn [^\n;]*\{)$", r"\1\2\n\1    std::hint::black_box(1);", old, count=1, flags=re.M)
            if new == old:
                sys.exit(f"{place} has no function for the line")
            try:
                file.write_text(new)
                build(profile, name)
            finally:
                file.write_text(old)
            subprocess.run(["cargo", f"+{TOOLCHAIN}", "build", "-q", "--locked", "--profile", profile, "-p", "spook-browser"], cwd=ROOT, check=True)
        subprocess.run(["du", "-sh", TARGET], check=True)


main()
