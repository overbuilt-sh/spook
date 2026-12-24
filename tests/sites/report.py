"""Says what differs between two visits, in words and in pictures side by side."""

import json
import pathlib
import re

from PIL import Image

MOST = 12


def normal(text: str) -> str:
    """The first line of a message, without what changes from visit to visit."""
    return re.sub(r"\d+", "0", text.split("\n")[0])[:200]


def errors(visit: dict) -> dict:
    found = {}
    for level, text in visit["messages"]:
        if level in ("error", "assert"):
            found.setdefault(normal(text), text)
    return found


def address(url: str) -> str:
    return re.sub(r"\d+", "0", url.split("?")[0])[:160]


def reacted(click: dict) -> bool:
    return click.get("before") != click.get("after")


def missing_lines(theirs: dict, ours: dict) -> list:
    there = set(ours["lines"])
    return [line for line in dict.fromkeys(theirs["lines"]) if line not in there]


def differences(theirs: dict, ours: dict) -> list:
    out = []
    for visit in (theirs, ours):
        if visit.get("broken"):
            out.append(f"**{visit['browser']} stopped**: {visit['broken'].strip()}")
    known = errors(theirs)
    for key, text in list((k, t) for k, t in errors(ours).items() if k not in known)[:MOST]:
        out.append("error: " + " ⏎ ".join(line.strip() for line in text.split("\n")[:4])[:500])
    known = {address(url) for _, url, _ in theirs["failed"]}
    new = {address(url): (kind, url, why) for kind, url, why in ours["failed"] if address(url) not in known}
    for kind, url, why in list(new.values())[:MOST]:
        out.append(f"failed: {kind} {url[:200]}: {why}")
    for name, facts in theirs["facts"].items():
        own = ours["facts"].get(name)
        if not own:
            out.append(f"{name}: never got there")
            continue
        numbers = [f"{key} {own[key]} instead of {facts[key]}"
                   for key in ("elements", "height", "width", "scrolled", "images", "usable")
                   if abs(own[key] - facts[key]) > 0.1 * max(facts[key], 20)]
        if numbers:
            out.append(f"{name}: " + ", ".join(numbers))
        missing = missing_lines(facts, own)
        if len(missing) > 0.1 * len(facts["lines"]):
            out.append(f"{name}: {len(missing)} of {len(facts['lines'])} lines missing: " + " / ".join(missing[:8])[:400])
        if len(own["broken"]) > len(facts["broken"]):
            out.append(f"{name}: {len(own['broken'])} broken images: " + " ".join(own["broken"][:3]))
        covered = [c for c in own["covered"] if c not in facts["covered"]]
        if covered:
            out.append(f"{name}: cannot be clicked: " + " / ".join(covered[:6]))
    for one, other in zip(theirs["clicks"], ours["clicks"]):
        what = f"{one['kind']} “{one['label']}”"
        if not other["there"]:
            out.append(f"{what}: not there")
        elif "after" not in one or "after" not in other:
            out.append(f"{what}: the visit ended here")
        elif reacted(one) and not reacted(other):
            out.append(f"{what}: nothing happened")
        elif address(one["after"]["url"]) != address(other["after"]["url"]):
            out.append(f"{what}: led to {other['after']['url']} instead of {one['after']['url']}")
    return out


def side_by_side(folder: pathlib.Path, theirs: dict, ours: dict):
    """One picture for the whole site: Helium on the left, Spook on the right."""
    rows = []
    for name in theirs["pictures"]:
        pair = [folder / visit["pictures"][name] if name in visit["pictures"] else None for visit in (theirs, ours)]
        rows.append([Image.open(path).convert("RGB") if path else None for path in pair])
    if not rows:
        return
    width, height = next(i.size for row in rows for i in row if i)
    sheet = Image.new("RGB", (2 * width + 10, len(rows) * (height + 10)), "magenta")
    for row, pair in enumerate(rows):
        for column, picture in enumerate(pair):
            if picture:
                sheet.paste(picture, (column * (width + 10), row * (height + 10)))
    sheet.save(folder / "both.jpg", quality=80)


def of_site(folder: pathlib.Path) -> str:
    theirs, ours = (json.loads((folder / f"{name}.json").read_text()) for name in ("helium", "spook"))
    side_by_side(folder, theirs, ours)
    lines = [f"- {line}" for line in differences(theirs, ours)] or ["- no differences found: look at both.jpg"]
    return f"## {folder.name}\n\n" + "\n".join(lines) + "\n"


def save(folder: pathlib.Path):
    sites = [path.parent for path in sorted(folder.glob("*/spook.json"))]
    (folder / "report.md").write_text("\n".join(map(of_site, sites)))
