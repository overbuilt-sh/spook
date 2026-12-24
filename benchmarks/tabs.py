"""Opens many tabs in every browser, and writes down what they cost while nobody
does anything: memory, and processor time.

    sudo python3 benchmarks/tabs.py --work ~/bench --tabs 1,10,30

benchmarks/run.sh prepares everything that this needs. The tabs show the pages
in pages.txt in turn. The numbers do not depend on how fast the machine is, but
it needs enough memory for all of them: look at "swapped".
"""

import argparse
import fcntl
import json
import os
import pathlib
import statistics
import time

from measure import GROUP, Browser, ask, calibrate, pages, picture, shape
from screen import Screen

MB = 1 << 20


def memory() -> dict[str, float]:
    """What all processes have for themselves or share with each other, in MB,
    but not the files that the system keeps in memory."""
    stat = dict(line.split() for line in (GROUP / "memory.stat").read_text().splitlines())
    swap = GROUP / "memory.swap.current"
    swapped = int(swap.read_text()) if swap.exists() else 0
    return {"memory": (int(stat["anon"]) + int(stat["shmem"]) + swapped) / MB, "swapped": swapped / MB}


def whole(screen: Screen, path: pathlib.Path):
    height, width = screen.pixels.shape
    picture(screen, (0, 0, width, height), path)


def look(browser: Browser, settings) -> dict[str, float]:
    """The state of a browser that is left alone."""
    browser.settle(3.0, settings.rest)
    before, start = browser.processor(), time.time()
    seen = []
    while time.time() - start < settings.idle:
        seen.append(memory())
        time.sleep(1.0)
    used = (browser.processor() - before) / (time.time() - start)
    count = len((GROUP / "cgroup.procs").read_text().split())
    middle = {name: statistics.median(one[name] for one in seen) for name in seen[0]}
    return middle | {"processor": used * 100, "processes": count}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--work", type=pathlib.Path, required=True)
    parser.add_argument("--browsers", default="spook,ladybird,helium")
    parser.add_argument("--tabs", default="1,10,30", help="after how many tabs to look")
    parser.add_argument("--pages", default="", help="names from pages.txt; all by default")
    parser.add_argument("--rest", type=float, default=30, help="seconds in which a browser may finish its work")
    parser.add_argument("--idle", type=float, default=30, help="seconds of doing nothing to measure")
    parser.add_argument("--out", type=pathlib.Path, help="default: tabs.jsonl in the work directory")
    settings = parser.parse_args()
    work = settings.work.resolve()
    out = settings.out or work / "tabs.jsonl"
    chosen = [(n, *u) for n, u in pages().items() if not settings.pages or n in settings.pages.split(",")]
    steps = sorted({int(count) for count in settings.tabs.split(",")})
    (work / "pictures").mkdir(exist_ok=True)

    lock = open(work / "lock", "w")
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    screen = Screen(os.environ["DISPLAY"], os.environ["FRAMEBUFFER"])
    shape("none")
    for name in settings.browsers.split(","):
        size, area = calibrate(name, work, screen)
        browser = Browser(name, work, screen, {name: size})
        try:
            write(out, name, 0, look(browser, settings))
            for at in range(steps[-1]):
                page, url, most = chosen[at % len(chosen)]
                if at:
                    screen.press("t", "Control_L")
                    time.sleep(1.0)
                ask(f"/page?name={page}")
                browser.open(url)
                # Each may load as if it was the only one, but not forever.
                time.sleep(1.0)
                browser.settle(1.0, most)
                picture(screen, area, work / "pictures" / f"tab-{at + 1}-{name.replace('/', '_')}.png")
                if at + 1 in steps:
                    write(out, name, at + 1, look(browser, settings))
                    # Shows how many there really are.
                    whole(screen, work / "pictures" / f"tabs-{at + 1}-{name.replace('/', '_')}.png")
            # Closes all but the first. The picture shows whether that worked.
            for _ in range(steps[-1] - 1):
                screen.press("w", "Control_L")
                # Browsers that are busy with one do not hear of the next.
                time.sleep(0.5)
                browser.settle(0.5, 5)
            write(out, name, "closed", look(browser, settings))
            whole(screen, work / "pictures" / f"tabs-closed-{name.replace('/', '_')}.png")
        finally:
            browser.close()


def write(out: pathlib.Path, name: str, tabs, found: dict):
    record = {"browser": name, "tabs": tabs} | {key: round(value, 2) for key, value in found.items()}
    with open(out, "a") as file:
        file.write(json.dumps(record) + "\n")
    print(record, flush=True)


if __name__ == "__main__":
    main()
