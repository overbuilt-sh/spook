"""Films a page in real windows of Helium and Spook: while it loads, and while
the wheel turns. Makes one sheet of pictures from both, and counts how often
the screen changed. See README.md.

    python3 tests/sites/film.py https://rtylr.com --out films
"""

import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import threading
import time

import numpy as np
from PIL import Image, ImageDraw

sys.path.append(str(pathlib.Path(__file__).parents[2] / "benchmarks"))
from screen import X, Screen, xtest  # noqa: E402

from browsers import HELIUM, PREFERENCES  # noqa: E402

BROWSER = os.environ.get("SPOOK_BROWSER", "target/release/spook-browser")
VIEWPORT = (1280, 800)
SCALE = 3


def command(name: str, profile: pathlib.Path, url: str):
    if name == "spook":
        return [os.path.abspath(BROWSER), url], {"SPOOK_PROFILE": str(profile)}
    (profile / "Default").mkdir(parents=True)
    (profile / "Default/Preferences").write_text(json.dumps(PREFERENCES))
    return [HELIUM, f"--user-data-dir={profile}", "--no-first-run", "--no-default-browser-check",
            "--password-store=basic", "--disable-gpu", "--new-window", url], {}


class Film:
    """Notes when a part of the screen changes, and keeps small pictures."""

    def __init__(self, screen: Screen, area, every: float):
        x, y, width, height = area
        self.view, self.every = screen.pixels[y : y + height, x : x + width], every
        self.start = time.time()
        self.changes, self.pictures, self.stopped = [], [], False
        self.thread = threading.Thread(target=self.watch, daemon=True)
        self.thread.start()

    def watch(self):
        last, due = self.view.copy(), 0.0
        while not self.stopped:
            now = time.time() - self.start
            if not np.array_equal(self.view, last):
                np.copyto(last, self.view)
                self.changes.append(now)
            if now >= due:
                self.pictures.append((now, last[::SCALE, ::SCALE].copy()))
                due += self.every
            time.sleep(max(0.0, 0.004 - (time.time() - self.start - now)))

    def stop(self) -> dict:
        self.stopped = True
        self.thread.join()
        return {"changes": self.changes, "pictures": self.pictures, "seconds": time.time() - self.start}


def find_area(screen: Screen):
    """Where the page is, from one that is all magenta."""
    is_page = (screen.pixels & 0xFFFFFF) == 0xFF00FF
    rows, columns = (np.flatnonzero(is_page.sum(axis=axis) > 200) for axis in (1, 0))
    if not rows.size or not columns.size:
        return None
    return int(columns[0]), int(rows[0]), int(columns[-1] - columns[0] + 1), int(rows[-1] - rows[0] + 1)


def film(name: str, url: str, screen: Screen, seconds: float) -> dict:
    home = pathlib.Path(tempfile.mkdtemp(prefix="film-"))
    blank = home / "blank.html"
    blank.write_text("<!doctype html><title>blank</title><style>html{background:#f0f}</style>")
    line, more = command(name, home / "profile", blank.as_uri())
    log = open(home / "log", "w+")
    process = subprocess.Popen(line, env=os.environ | more, stdout=log, stderr=log, start_new_session=True)
    try:
        end = time.time() + 40
        while not (windows := screen.windows()):
            if time.time() > end or process.poll() is not None:
                log.seek(0)
                raise RuntimeError(f"{name} did not open a window: {log.read()[-800:]}")
            time.sleep(0.1)
        size = [VIEWPORT[0] + 40, VIEWPORT[1] + 120]
        for _ in range(4):
            screen.place(windows[-1], *size)
            time.sleep(1.5)
            area = find_area(screen)
            if area is None:
                continue
            missing = [VIEWPORT[0] - area[2], VIEWPORT[1] - area[3]]
            if missing == [0, 0]:
                break
            size = [size[0] + missing[0], size[1] + missing[1]]
        if area is None:
            raise RuntimeError(f"{name} does not show the page")
        screen.press("l", "Control_L")
        time.sleep(0.2)
        screen.type(url)
        time.sleep(0.2)
        screen.press("Delete")
        time.sleep(0.3)
        screen.press("Return")
        loading = Film(screen, area, 0.5)
        time.sleep(seconds)
        found = {"loading": loading.stop()}
        # Over the page, but not where the pointer may start something.
        xtest.fake_input(screen.display, X.MotionNotify, x=area[0] + area[2] - 60, y=area[1] + area[3] // 2)
        screen.display.sync()
        scrolling = Film(screen, area, 0.3)
        for _ in range(60):
            for kind in (X.ButtonPress, X.ButtonRelease):
                xtest.fake_input(screen.display, kind, 5)
            screen.display.sync()
            time.sleep(0.1)
        time.sleep(1)
        found["scrolling"] = scrolling.stop()
        log.seek(0)
        found["log"] = log.read()[-2000:]
        return found
    finally:
        os.killpg(process.pid, 9)
        process.wait()
        while screen.windows():
            time.sleep(0.05)
        shutil.rmtree(home, ignore_errors=True)


def smoothness(part: dict) -> str:
    """How often the screen changed each second, and the longest waits."""
    counts = np.histogram(part["changes"], bins=np.arange(0, part["seconds"] + 1))[0]
    gaps = sorted(zip(np.diff(part["changes"]), part["changes"]), reverse=True)[:4]
    longest = ", ".join(f"{gap * 1000:.0f} ms at {at:.1f} s" for gap, at in gaps)
    return f"{len(part['changes'])} changes; each second {' '.join(map(str, counts))}; longest waits {longest}"


def sheet(parts: dict, path: pathlib.Path, columns: int = 5):
    """Pictures of the same moments, each browser's in a row."""
    names, count = list(parts), min(len(part["pictures"]) for part in parts.values())
    height, width = next(iter(parts.values()))["pictures"][0][1].shape
    blocks = (count + columns - 1) // columns
    out = Image.new("RGB", (columns * (width + 4), blocks * len(names) * (height + 4)), "magenta")
    for column, name in enumerate(names):
        for index, (when, pixels) in enumerate(parts[name]["pictures"][:count]):
            rgb = pixels.view(np.uint8).reshape(height, width, 4)[..., 2::-1]
            picture = Image.fromarray(rgb.copy())
            ImageDraw.Draw(picture).text((4, height - 14), f"{name} {when:.1f} s", fill="red")
            block, place = divmod(index, columns)
            out.paste(picture, (place * (width + 4), (block * len(names) + column) * (height + 4)))
    out.save(path, quality=85)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("url")
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--browsers", default="helium,spook")
    parser.add_argument("--out", type=pathlib.Path, default=pathlib.Path("films"))
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    screen = Screen(os.environ["DISPLAY"], os.environ["FRAMEBUFFER"])
    films = {name: film(name, args.url, screen, args.seconds) for name in args.browsers.split(",")}
    for part in ("loading", "scrolling"):
        for name, found in films.items():
            print(f"{part}, {name}: {smoothness(found[part])}")
        sheet({name: found[part] for name, found in films.items()}, args.out / f"{part}.jpg")
    if films.get("spook", {}).get("log"):
        print("spook wrote:", films["spook"]["log"])


if __name__ == "__main__":
    main()
