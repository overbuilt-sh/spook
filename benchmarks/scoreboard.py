"""One table of where Spook is ahead of Helium and Ladybird, and where not.

    python3 benchmarks/scoreboard.py ~/bench/board/results.jsonl --revision 1234abcd > benchmarks/results/<date>-scoreboard.md

Takes what `measure.py --pictures ... --rest 10` wrote. See README.md.
"""

import argparse
import json
import pathlib
import statistics

from pictures import differing_part, missing_part

OURS, OTHERS = "spook", ("helium", "ladybird")
# Name, unit, how to read it from a visit, and by how much a difference must be to count.
MEASURES = {
    "first": ("First picture", "ms", lambda line, visit: line[visit]["first"], 1000, 10),
    "largest": ("Largest picture", "ms", lambda line, visit: line[visit]["largest"], 1000, 10),
    "complete": ("Complete", "ms", lambda line, visit: line[visit]["complete"], 1000, 10),
    "processor": ("Processor", "ms", lambda line, visit: line[visit]["processor"], 1000, 10),
    "resting": ("Memory at rest", "MB", lambda line, visit: line.get("resting") if visit == "warm" else None, 1e-6, 1),
    "peak": ("Peak memory", "MB", lambda line, visit: line["memory"] if visit == "warm" else None, 1e-6, 1),
}
VISITS = {"cold": "first", "warm": "second"}
# If more than this part of what Helium shows has nothing in its place, being ahead does not count.
MOST_MISSING = 0.05


def quartiles(values: list) -> tuple[float, float, float] | None:
    good = [v for v in values if v is not None]
    if not good or len(good) * 2 <= len(values):
        return None
    low, middle, high = statistics.quantiles(good, n=4, method="inclusive") if len(good) > 1 else good * 3
    return middle, low, high


def verdict(ours, theirs, least: float) -> str:
    """Whether we are ahead: a tie if the middle halves of the runs overlap."""
    if ours[2] < theirs[1] and theirs[0] - ours[0] >= least:
        return "won"
    if ours[1] > theirs[2] and ours[0] - theirs[0] >= least:
        return "lost"
    return "tie"


def look(folder: pathlib.Path, page: str, network: str, visit: str, browser: str) -> float | None:
    """How much of the page differs from all that Helium showed, in the middle of all runs."""
    pictures = lambda name: sorted(folder.glob(f"{page}-{name}-{network}-{visit}-*.png"))
    theirs, found = pictures("helium"), pictures(browser)
    if browser == "helium":
        # How much Helium differs from its own other runs.
        parts = [differing_part([p for p in theirs if p != one], one) for one in found if len(theirs) > 1]
    else:
        parts = [differing_part(theirs, one) for one in found if theirs]
    return statistics.median(parts) if parts else None


def missing(folder: pathlib.Path, page: str, network: str, visit: str) -> float | None:
    """How much of what Helium shows has nothing in its place, in the middle of our runs."""
    pictures = lambda name: sorted(folder.glob(f"{page}-{name}-{network}-{visit}-*.png"))
    parts = [min(missing_part(their, our) for their in pictures("helium")) for our in pictures(OURS) if pictures("helium")]
    return statistics.median(parts) if parts else None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("results", type=pathlib.Path)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--network", default="home")
    parser.add_argument("--save", type=pathlib.Path, help="the numbers as JSON")
    settings = parser.parse_args()
    lines = [json.loads(line) for line in settings.results.read_text().splitlines()]
    lines = [line for line in lines if line["network"] == settings.network]
    folder, network = settings.results.parent / "pictures", settings.network
    pages = sorted({line["page"] for line in lines})
    score = {other: dict.fromkeys(("won", "tie", "lost", "void"), 0) for other in OTHERS}
    rows, losses, saved = [], [], {}
    for page in pages:
        for visit, visit_name in VISITS.items():
            looks = {b: look(folder, page, network, visit, b) for b in (OURS, *OTHERS)}
            gone = missing(folder, page, network, visit)
            whole = gone is not None and gone <= MOST_MISSING
            cells = [f"{page}, {visit_name}"]
            numbers = saved.setdefault(f"{page}/{visit}", {"differs": looks, "missing": gone})
            for key, (name, _, read, scale, least) in MEASURES.items():
                found = {}
                for browser in (OURS, *OTHERS):
                    values = [read(line, visit) for line in lines if (line["page"], line["browser"]) == (page, browser)]
                    if middle := quartiles([None if v is None else v * scale for v in values]):
                        found[browser] = middle
                numbers[key] = {b: [round(n, 1) for n in v] for b, v in found.items()}
                texts = []
                for browser in (OURS, *OTHERS):
                    if browser not in found:
                        texts.append("–")
                        continue
                    text = f"{found[browser][0]:.0f}"
                    if browser != OURS and OURS in found:
                        result = verdict(found[OURS], found[browser], least)
                        if result == "won" and not whole:
                            result = "void"
                        score[browser][result] += 1
                        text += {"won": " ✓", "lost": " ✗", "tie": " =", "void": " ?"}[result]
                        if browser == "helium" and result == "lost":
                            losses.append((found[OURS][0] / max(found[browser][0], 1), f"{page}, {visit_name}", name))
                    texts.append(text)
                cells.append(" / ".join(texts) if found else "")
            cells.append(" / ".join("–" if looks[b] is None else f"{looks[b]:.1%}" for b in (OURS, "helium", "ladybird")))
            cells.append("–" if gone is None else f"{gone:.1%}")
            rows.append(cells)
    runs = max((line["run"] for line in lines), default=-1) + 1
    print(f"# Spook `{settings.revision}` against Helium and Ladybird\n")
    print("| Against | Ahead | Tie | Behind | Ahead, but incomplete |\n| --- | ---: | ---: | ---: | ---: |")
    for other, counts in score.items():
        print(f"| {other.capitalize()} | " + " | ".join(str(counts[k]) for k in ("won", "tie", "lost", "void")) + " |")
    print(f"\nEach cell is Spook / Helium / Ladybird, medians of {runs} runs; less is better. ✓ Spook is ahead of that browser,")
    print(f"✗ behind, = the middle halves of the runs overlap, ? ahead, but more than {MOST_MISSING:.0%} is missing, so it does not count.")
    print("*Looks different* is the part of the page that differs from Helium, by more than 2 pixels or in color:")
    print("Spook / Helium from its own other runs / Ladybird. *Missing* is what Helium shows where Spook has nothing.\n")
    head = ["Page, visit", *(f"{name}, {unit}" for name, unit, *_ in MEASURES.values()), "Looks different", "Missing"]
    for row in (head, ["---"] + ["---:"] * (len(head) - 1), *rows):
        print("| " + " | ".join(row) + " |")
    print("\n## Furthest behind Helium\n")
    for ratio, where, name in sorted(losses, reverse=True)[:10]:
        print(f"- {where}: {name.lower()}, {ratio:.1f} times")
    if settings.save:
        settings.save.write_text(json.dumps({"revision": settings.revision, "score": score, "pages": saved}, indent=1) + "\n")


if __name__ == "__main__":
    main()
