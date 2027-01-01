"""What tools/build and tools/check share. Not a program of its own."""
import fcntl, json, os, pathlib, shutil, subprocess, sys, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
TARGET = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
# That of CI, so that what is fine here is fine there.
CARGO = ["cargo", "+" + os.environ.get("SPOOK_TOOLCHAIN", "1.101.0")]
# Lines in backtraces are enough for tests, and all else takes gigabytes.
os.environ.setdefault("CARGO_PROFILE_DEV_DEBUG", "line-tables-only")
# What the build files may take before a run, in GB, and what has to be free on the disk of a machine, as others build
# there too.
ROOM = float(os.environ.get("SPOOK_TARGET_GB", 10 if sys.platform == "darwin" else 12))
FREE = 0 if sys.platform == "darwin" else 20


def elsewhere(command):
    """This Mac is somebody's to work with: it does not build for tools unless they say so, and then in the background."""
    if sys.platform != "darwin":
        return
    if not os.environ.get("SPOOK_ON_MAC"):
        sys.exit(f"Not on the Mac: push, then run `{command} --at BRANCH` in the clone of the test machine.\n"
                 "SPOOK_ON_MAC=1 does it here all the same, for a small change, in the background.")
    battery = subprocess.run(["pmset", "-g", "batt"], stdout=subprocess.PIPE, text=True).stdout
    if "Battery Power" in battery and int(battery.split("%")[0].split()[-1]) < 50:
        sys.exit("The battery is below half.")
    CARGO[:0] = ["taskpolicy", "-b", "nice", "-n", "19"]
    os.environ["CARGO_BUILD_JOBS"] = "4"


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()


def go_to(commit):
    """Checks out a commit. Git only writes the files that differ, so all other crates stay built."""
    if git("status", "--porcelain"):
        sys.exit("There are changes here that are not committed: nothing was checked out.")
    git("fetch", "-q", "origin")
    # A branch means what GitHub has of it.
    known = subprocess.run(["git", "rev-parse", "-q", "--verify", f"origin/{commit}^{{commit}}"], cwd=ROOT, stdout=subprocess.PIPE, text=True)
    git("checkout", "-q", "--detach", known.stdout.strip() or commit)
    print("at", git("log", "-1", "--format=%h %s"), flush=True)


def size(folder):
    return sum(entry.stat(follow_symlinks=False).st_blocks * 512 for at, _, files in os.walk(folder) for entry in map(pathlib.Path(at).joinpath, files))


def make_room():
    """Removes the build files that were not used for longest, a whole profile at a time, until the rest fits."""
    profiles = [p.parent for p in TARGET.glob("*/.cargo-lock")]
    sizes = {p: size(p) for p in profiles}
    # Kept programs and logs count, but stay.
    other = size(TARGET) - sum(sizes.values())
    fits = lambda: other + sum(sizes.values()) <= ROOM * 1e9 and shutil.disk_usage(TARGET).free >= FREE * 1e9
    used = lambda p: (p / ".used").stat().st_mtime if (p / ".used").exists() else 0
    for profile in sorted(profiles, key=used):
        if fits():
            return
        # Usually enough, and what others wrote stays built.
        old = profile / "incremental"
        if old.exists():
            sizes[profile] -= size(old)
            shutil.rmtree(old)
            print(f"room: removed {old}", flush=True)
            if fits():
                return
        shutil.rmtree(profile)
        sizes.pop(profile)
        print(f"room: removed {profile}", flush=True)
    if not fits():
        print(f"room: {shutil.disk_usage(TARGET).free / 1e9:.0f} GB are free, and nothing is left here to remove", flush=True)


def alone():
    """One at a time in each target directory, so that nothing is removed under a build that runs."""
    TARGET.mkdir(parents=True, exist_ok=True)
    # Cargo tells crates of a workspace apart by where they are in it, and changes by the time of files: from another
    # checkout it would take what was built of this one, without a word.
    owner = TARGET / ".checkout"
    if owner.exists() and owner.read_text() != str(ROOT):
        sys.exit(f"{TARGET} belongs to {owner.read_text()}: two checkouts must not share it.")
    owner.write_text(str(ROOT))
    lock = open(TARGET / ".spook-lock", "w")
    fcntl.flock(lock, fcntl.LOCK_EX)
    return lock


def mark_used(folder):
    if (TARGET / folder).is_dir():
        (TARGET / folder / ".used").touch()


def run(name, args, **env):
    """Runs cargo with its output in a file. Gives whether it went well, and the file."""
    # Before each, as one run can write more than all before it.
    if args[0] != "fmt":
        make_room()
    log = TARGET / "logs" / name
    log.parent.mkdir(parents=True, exist_ok=True)
    start = time.monotonic()
    with open(log, "w") as out:
        code = subprocess.run(CARGO + args, cwd=ROOT, stdout=out, stderr=subprocess.STDOUT, env={**os.environ, **env}).returncode
    print(f"{name}: {'ok' if code == 0 else 'FAILED'}, {time.monotonic() - start:.0f} s, {log}", flush=True)
    return code == 0, log


def packages():
    """The crates of the workspace: name to (directory, names of those that it uses, for tests too)."""
    told = json.loads(subprocess.run(CARGO + ["metadata", "--locked", "--no-deps", "--format-version", "1"], cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout)
    return {
        p["name"]: (pathlib.Path(p["manifest_path"]).parent.relative_to(ROOT).as_posix(), {d["name"] for d in p["dependencies"] if d.get("path")})
        for p in told["packages"]
    }
