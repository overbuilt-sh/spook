"""Loads every page in every browser, many times, and writes down how long it took.

    sudo python3 benchmarks/measure.py --work ~/bench --runs 15

Runs as root, for network namespaces and control groups; the browsers do not.
benchmarks/run.sh prepares everything that this needs.
"""

import argparse
import fcntl
import json
import os
import pathlib
import pwd
import random
import shutil
import signal
import subprocess
import threading
import time
import urllib.request

import numpy as np
from PIL import Image

import browsers
from screen import Recording, Screen, milestones

HERE = pathlib.Path(__file__).parent
VIEWPORT = (1280, 800)
CONTROL = "http://127.0.0.1:9099"
GROUP = pathlib.Path("/sys/fs/cgroup/spook-benchmarks")
# Round trip in ms, and Mbit/s towards and from the browser.
NETWORKS = {"none": None, "home": (30, 50, 10)}


def pages() -> dict[str, tuple[str, float]]:
    """The address of each page, and after how many seconds to stop."""
    found = {}
    for line in (HERE / "pages.txt").read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            name, url, *most = line.split()
            found[name] = (url, float(most[0]) if most else 14.0)
    return found


def run(*command: str, check: bool = True):
    subprocess.run(command, check=check, stdout=subprocess.DEVNULL, stderr=None if check else subprocess.DEVNULL)


def shape(network: str):
    """Makes the link between the browsers and the server as slow as wanted."""
    inside = ["ip", "netns", "exec", "bench"]
    run("tc", "qdisc", "del", "dev", "bench0", "root", check=False)
    run(*inside, "tc", "qdisc", "del", "dev", "bench1", "root", check=False)
    settings = NETWORKS[network]
    # Whole packets, or a "packet" of 64 KB would arrive at once.
    offload = "off" if settings else "on"
    for prefix, device in ([], "bench0"), (inside, "bench1"):
        run(*prefix, "ethtool", "-K", device, "tso", offload, "gso", offload, "gro", offload)
    if settings:
        trip, down, up = settings
        for prefix, device, rate in ([], "bench0", down), (inside, "bench1", up):
            run(*prefix, "tc", "qdisc", "add", "dev", device, "root", "netem", "limit", "2000",
                "delay", f"{trip / 2}ms", "rate", f"{rate}mbit")


def ask(path: str):
    with urllib.request.urlopen(CONTROL + path) as answer:
        return answer.read()


class Browser:
    """A running browser with a profile of its own."""

    # Where only our server is.
    network = ["ip", "netns", "exec", "bench"]

    def __init__(self, name: str, work: pathlib.Path, screen: Screen, sizes: dict):
        self.screen, self.work = screen, work
        self.user = pwd.getpwnam(os.environ.get("SUDO_USER", "user"))
        self.home = pathlib.Path("/dev/shm/bench-home")
        shutil.rmtree(self.home, ignore_errors=True)
        # Certificates for Chromium are kept by user, not by profile.
        shutil.copytree(work / "home", self.home, symlinks=True)
        browsers.prepare(name, self.home / "profile")
        run("chown", "-R", f"{self.user.pw_uid}:{self.user.pw_gid}", str(self.home))
        GROUP.mkdir(exist_ok=True)
        command, more = browsers.command(name, self.home / "profile", work / "ca", "https://blank.test/")
        environment = {
            "HOME": str(self.home), "PATH": os.environ["PATH"], "DISPLAY": screen.display.get_display_name(),
            "LANG": "en_US.UTF-8", "TZ": "UTC", "USER": self.user.pw_name, "XDG_RUNTIME_DIR": str(self.home), **more,
        }
        join = lambda: (GROUP / "cgroup.procs").write_text(str(os.getpid()))
        self.log = open(work / "browser.log", "wb")
        self.process = subprocess.Popen(
            [*self.network, "setpriv", f"--reuid={self.user.pw_uid}",
             f"--regid={self.user.pw_gid}", "--init-groups", *command],
            env=environment, cwd=self.home, preexec_fn=join, stdout=self.log, stderr=self.log,
        )
        self.peak = self.memory = 0
        self.watcher = threading.Thread(target=self.watch, daemon=True)
        self.watcher.start()
        end = time.time() + 30
        while not (found := screen.windows()):
            if time.time() > end or self.process.poll() is not None:
                raise RuntimeError(f"{name} did not open a window")
            time.sleep(0.05)
        self.window = found[-1]
        time.sleep(0.3)
        self.resize(*sizes.get(name, (VIEWPORT[0] + 40, VIEWPORT[1] + 120)))
        self.settle(1.0, 15)

    def resize(self, width: int, height: int):
        self.screen.place(self.window, width, height)

    def settle(self, quiet: float, most: float):
        """Waits until the browser has stopped working."""
        end, since, before = time.time() + most, time.time(), self.processor()
        while time.time() < end and time.time() - since < quiet:
            time.sleep(0.1)
            now = self.processor()
            if now - before > 0.01:
                since = time.time()
            before = now

    def watch(self):
        """Memory of all processes: their own and what they share, once, but
        not the files that the system keeps in memory."""
        while (GROUP / "memory.stat").exists():
            try:
                stat = dict(line.split() for line in (GROUP / "memory.stat").read_text().splitlines())
            except OSError:
                return
            self.memory = int(stat["anon"]) + int(stat["shmem"])
            self.peak = max(self.peak, self.memory)
            time.sleep(0.05)

    def processor(self) -> float:
        """Seconds that all its processes have used."""
        return int((GROUP / "cpu.stat").read_text().split()[1]) / 1e6

    def open(self, url: str) -> float:
        self.screen.press("l", "Control_L")
        time.sleep(0.15)
        self.screen.type(url)
        time.sleep(0.15)
        # Removes what the address bar may have added.
        self.screen.press("Delete")
        time.sleep(0.25)
        return self.screen.press("Return")

    def close(self):
        for _ in range(100):
            try:
                (GROUP / "cgroup.kill").write_text("1")
                self.process.wait(timeout=1)
                GROUP.rmdir()
                break
            except (OSError, subprocess.TimeoutExpired):
                time.sleep(0.05)
        self.watcher.join()
        self.log.close()
        while self.screen.windows():
            time.sleep(0.02)


def find_area(screen: Screen) -> tuple[int, int, int, int]:
    """Where the page is, from one that is all magenta."""
    is_page = (screen.pixels & 0xFFFFFF) == 0xFF00FF
    rows, columns = (np.flatnonzero(is_page.sum(axis=axis) > 200) for axis in (1, 0))
    if not rows.size or not columns.size:
        raise RuntimeError("the page is not on the screen")
    return int(columns[0]), int(rows[0]), int(columns[-1] - columns[0] + 1), int(rows[-1] - rows[0] + 1)


def calibrate(name: str, work: pathlib.Path, screen: Screen) -> tuple[tuple, tuple]:
    """The size a window needs for a page area of VIEWPORT, and where that is."""
    size = (VIEWPORT[0] + 40, VIEWPORT[1] + 120)
    browser = Browser(name, work, screen, {name: size})
    try:
        browser.open("https://color.test/")
        for _ in range(4):
            browser.settle(1.0, 10)
            area = find_area(screen)
            # The page leaves a hundredth of its height white, to prove itself.
            missing = (VIEWPORT[0] - area[2], round(VIEWPORT[1] * 0.99) - area[3])
            if missing == (0, 0):
                break
            size = (size[0] + missing[0], size[1] + missing[1])
            browser.resize(*size)
        return size, (area[0], area[1], *VIEWPORT)
    finally:
        browser.close()


def load(browser: Browser, page: str, url: str, most: float, area: tuple, settings) -> dict:
    ask(f"/page?name={page}")
    recording = Recording(browser.screen, area)
    before = browser.processor()
    start = browser.open(url)
    end = start + (settings.most or most)
    used, last_used, busy = before, start, 0.0
    while time.time() < end:
        time.sleep(0.05)
        now = time.time()
        busy = browser.processor()
        # Idle browsers still use a little.
        if busy - used > 0.1 * 0.05:
            last_used = now
        used = busy
        if now - max(recording.changed, last_used, start + 0.5) > settings.quiet:
            break
    has_rested = time.time() < end
    pictures = recording.stop()
    requests = json.loads(ask("/log"))
    result = milestones(pictures, start, has_rested)
    result |= {
        "processor": busy - before,
        "rested": has_rested,
        "settled": last_used - start,
        "requests": len(requests),
        "missing": sum(r["match"] == "missing" for r in requests),
        "bytes": sum(r["bytes"] for r in requests),
        "first_request": min((r["start"] for r in requests), default=start) - start,
        "last_response": max((r["end"] for r in requests), default=start) - start,
    }
    return result


def picture(screen: Screen, area: tuple, path: pathlib.Path):
    x, y, width, height = area
    pixels = screen.pixels[y : y + height, x : x + width].copy()
    rgb = pixels.view(np.uint8).reshape(height, width, 4)[..., 2::-1]
    Image.fromarray(rgb).save(path)


def stolen() -> int:
    return int(open("/proc/stat").readline().split()[8])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--work", type=pathlib.Path, required=True)
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--start", type=int, default=0, help="number of the first run, to go on later")
    parser.add_argument("--browsers", default="spook,ladybird,helium")
    parser.add_argument("--pages", default="", help="names from pages.txt; all by default")
    parser.add_argument("--networks", default="none,home")
    parser.add_argument("--quiet", type=float, default=1.5, help="seconds without change that end a load")
    parser.add_argument("--most", type=float, help="seconds after which any load ends anyway")
    parser.add_argument("--out", type=pathlib.Path, help="default: results.jsonl in the work directory")
    parser.add_argument("--pictures", type=pathlib.Path, help="keep the pictures of every run here")
    parser.add_argument("--rest", type=float, default=0.0, help="seconds to wait before memory at rest is read")
    settings = parser.parse_args()
    work = settings.work.resolve()
    out = settings.out or work / "results.jsonl"
    pictures = settings.pictures or work / "pictures"
    pictures.mkdir(parents=True, exist_ok=True)
    chosen = {n: u for n, u in pages().items() if not settings.pages or n in settings.pages.split(",")}
    names = settings.browsers.split(",")

    # Two at once would spoil each other's numbers.
    lock = open(work / "lock", "w")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    if GROUP.exists():
        (GROUP / "cgroup.kill").write_text("1")
        time.sleep(0.5)
        GROUP.rmdir()
    signal.signal(signal.SIGTERM, lambda *_: exit(1))
    screen = Screen(os.environ["DISPLAY"], os.environ["FRAMEBUFFER"])
    # Away from the pages, which could react to the pointer.
    screen.display.screen().root.warp_pointer(1599, 1099)
    screen.display.sync()
    shape("none")
    sizes, areas = {}, {}
    for name in names:
        sizes[name], areas[name] = calibrate(name, work, screen)
        print(name, "window", sizes[name], "page at", areas[name], flush=True)

    todo = [(r, n, p, b) for r in range(settings.start, settings.start + settings.runs) for n in settings.networks.split(",") for p in chosen for b in names]
    # Shuffled within each round, so that slow phases of the machine hit all.
    random.shuffle(todo)
    todo.sort(key=lambda item: item[0])
    for count, (number, network, page, name) in enumerate(todo):
        shape(network)
        before = stolen()
        try:
            browser = Browser(name, work, screen, sizes)
        except RuntimeError as error:
            print(error, flush=True)
            continue
        record = {"run": number, "network": network, "page": page, "browser": name}
        try:
            record["start_processor"] = browser.processor()
            for visit in "cold", "warm":
                record[visit] = load(browser, page, *chosen[page], areas[name], settings)
                if visit == "warm" and settings.rest:
                    time.sleep(settings.rest)
                    record["resting"] = browser.memory
                label = f"{page}-{name.replace('/', '_')}-{network}-{visit}"
                picture(screen, areas[name], pictures / f"{label}{f'-{number}' if settings.pictures else ''}.png")
                record[visit]["crashed"] = browser.process.poll() is not None
                if visit == "cold":
                    browser.open("https://blank.test/")
                    browser.settle(1.0, 5)
            record["memory"] = browser.peak
        finally:
            browser.close()
        record["stolen"] = stolen() - before
        with open(out, "a") as file:
            file.write(json.dumps(record) + "\n")
        brief = {v: {k: round(record[v][k] or 0, 3) for k in ("first", "complete", "processor")} for v in ("cold", "warm")}
        print(f"{count + 1}/{len(todo)}", network, page, name, brief, flush=True)


if __name__ == "__main__":
    main()
