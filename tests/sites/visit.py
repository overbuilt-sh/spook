"""Visits real sites in Helium and Spook, and tells what differs. See README.md."""

import argparse
import json
import pathlib
import time
import traceback

import report
from browsers import SIZE, Gone, Helium, Spook

HERE = pathlib.Path(__file__).parent
PROBE = (HERE / "probe.js").read_text()
MIDDLE = (SIZE[0] / 2, SIZE[1] / 2)


class Visit:
    """One browser on one site. `labels` is what the first browser used there."""

    def __init__(self, browser, site, out: pathlib.Path, labels: dict | None):
        self.browser, self.site, self.out = browser, site, out
        self.known, self.labels = labels, {}
        self.found = {"browser": browser.name, "pictures": {}, "facts": {}, "clicks": []}

    def ask(self, call: str):
        self.browser.run(PROBE)
        return json.loads(self.browser.run(f"JSON.stringify(__visit.{call})"))

    def look(self, name: str):
        path = self.out / f"{name}-{self.browser.name}.png"
        self.browser.picture(path)
        self.found["pictures"][name] = path.name
        self.found["facts"][name] = self.ask("facts()")

    def targets(self, kind: str, count: int) -> list:
        """What to click: the same as the first browser did, if there was one."""
        if self.known is None:
            chosen = [t for t in self.ask(f"find({json.dumps(kind)})") if t["hit"]][:count]
            self.labels[kind] = [t["label"] for t in chosen]
            return chosen
        chosen = []
        for label in self.known.get(kind, []):
            found = self.ask(f"find({json.dumps(kind)}, {json.dumps(label)})")
            chosen.append(found[0] if found else {"label": label, "at": None, "hit": False})
        return chosen

    def click(self, kind: str, target: dict, seconds: float, text: str = "") -> bool:
        note = {"kind": kind, "label": target["label"], "hit": target["hit"], "there": target["at"] is not None}
        self.found["clicks"].append(note)
        if target["at"] is None:
            return False
        note["before"] = self.ask("state()")
        self.browser.click(*target["at"])
        if text:
            self.browser.wait(0.5)
            self.browser.type(text)
        self.browser.wait(seconds)
        note["after"] = self.ask("state()")
        name = f"{kind}{sum(c['kind'] == kind for c in self.found['clicks'])}"
        note["picture"] = name
        self.look(name)
        return True

    def run(self):
        address = self.site["url"]
        self.browser.open(address)
        self.browser.wait(12)
        self.look("top")
        for target in self.targets("refuse", 1):
            self.click("refuse", target, 3)
        for _ in range(3):
            self.browser.wheel(*MIDDLE, 600)
            self.browser.wait(1.5)
        self.look("scrolled")
        if self.site["still"]:
            return
        self.browser.run("scrollTo(0, 0)")
        self.browser.wait(1)
        for kind, count in (("menu", 2), ("tab", 1)):
            for target in self.targets(kind, count):
                if self.click(kind, target, 2):
                    self.browser.key("Escape")
                    self.browser.wait(0.7)
        for target in self.targets("search", 1):
            # Typed, but never sent.
            if self.click("search", target, 2.5, text="music"):
                self.browser.key("Escape")
                self.browser.wait(0.7)
        for target in self.targets("link", 1):
            if self.click("link", target, 8):
                self.browser.back()
                self.browser.wait(5)
                self.look("back")


def visit(make, site, out, labels):
    browser = make()
    one = Visit(browser, site, out, labels)
    start = time.time()
    try:
        one.run()
    except Gone as error:
        one.found["broken"] = str(error)
    except Exception:
        one.found["broken"] = "the visit stopped: " + traceback.format_exc()[-1500:]
    finally:
        browser.close()
    one.found |= {"messages": browser.messages, "failed": browser.failed, "url": browser.url,
                  "seconds": round(time.time() - start, 1)}
    (out / f"{browser.name}.json").write_text(json.dumps(one.found | {"labels": one.labels}, indent=1))
    return one


def read_sites(names: str) -> list:
    sites = []
    for line in (HERE / "sites.txt").read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            name, url, *flags = line.split()
            sites.append({"name": name, "url": url, "still": "still" in flags})
    wanted = names.split(",") if names else []
    return [s for s in sites if not wanted or s["name"] in wanted]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sites", default="", help="names from sites.txt, separated by commas")
    parser.add_argument("--url", help="visit this address instead")
    parser.add_argument("--out", default="visits", type=pathlib.Path)
    parser.add_argument("--again", action="store_true", help="only Spook, compared with Helium's last visit")
    args = parser.parse_args()
    sites = [{"name": "page", "url": args.url, "still": False}] if args.url else read_sites(args.sites)
    for site in sites:
        out = args.out / site["name"]
        out.mkdir(parents=True, exist_ok=True)
        if args.again and (out / "helium.json").exists():
            labels = json.loads((out / "helium.json").read_text())["labels"]
        else:
            labels = visit(Helium, site, out, None).labels
        visit(Spook, site, out, labels)
        print(report.of_site(out), flush=True)
    report.save(args.out)


if __name__ == "__main__":
    main()
