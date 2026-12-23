"""Makes tables of the results of measure.py.

    python3 benchmarks/report.py results.jsonl [--save new.json] [--against benchmarks/results/old.json]
"""

import argparse
import json
import pathlib
import statistics

from pictures import missing_part

COLUMNS = {
    "first": ("First paint", "ms"),
    "largest": ("Largest paint", "ms"),
    "complete": ("Looks complete", "ms"),
    "processor": ("Processor time", "ms"),
    "memory": ("Peak memory", "MB"),
}
NAMES = {
    "none": "No network delay",
    "home": "Home connection: 30 ms round trip, 50 Mbit/s down, 10 Mbit/s up",
}
# A page counts as drawn if at most this part of what Helium shows is not there.
MOST_MISSING = 0.1


def summarize(lines: list[dict]) -> dict:
    """Median and quartiles by network, visit, page, browser and measure."""
    groups: dict = {}
    for line in lines:
        for visit in "cold", "warm":
            key = "/".join((line["network"], visit, line["page"], line["browser"]))
            group = groups.setdefault(key, {})
            values = {k: line[visit][k] for k in ("first", "largest", "complete", "processor")}
            for name, value in values.items():
                group.setdefault(name, []).append(None if value is None else value * 1000)
            if visit == "cold":
                group.setdefault("memory", []).append(line["memory"] / 1e6)
    summary = {}
    for key, group in groups.items():
        summary[key] = {}
        for name, values in group.items():
            good = [v for v in values if v is not None]
            if len(good) * 2 <= len(values):
                continue
            quartiles = statistics.quantiles(good, n=4, method="inclusive") if len(good) > 1 else good * 3
            summary[key][name] = [round(q, 1) for q in (quartiles[1], quartiles[0], quartiles[2])] + [len(good)]
    return summary


def table(summary: dict, network: str, visit: str, measure: str, verdicts: dict, against: dict | None) -> str:
    cells: dict = {}
    for key, values in summary.items():
        n, v, page, browser = key.split("/", 3)
        if (n, v) == (network, visit) and measure in values:
            cells.setdefault(page, {})[browser] = values[measure]
    browsers = sorted({b for row in cells.values() for b in row}, key=lambda b: (not b.startswith("spook"), b))
    if not cells:
        return ""
    others = [b for b in browsers if b != "spook"]
    title, unit = COLUMNS[measure]
    head = ["Page", *browsers, *(f"spook ÷ {b}" for b in others)]
    if against:
        head.append("before")
    rows = [head, ["---"] + ["---:"] * (len(head) - 1)]
    for page, row in cells.items():
        texts = [page]
        for browser in browsers:
            text = "–"
            if browser in row:
                middle, low, high, _ = row[browser]
                text = f"{middle:.0f} ({low:.0f}–{high:.0f})"
            texts.append(text)
        for other in others:
            if "spook" not in row or other not in row:
                texts.append("–")
            elif verdicts.get(page, 0) > MOST_MISSING and not other.startswith("spook"):
                texts.append("not comparable")
            else:
                texts.append(f"{row['spook'][0] / max(row[other][0], 0.1):.2f}")
        if against:
            old = against.get(f"{network}/{visit}/{page}/spook", {}).get(measure)
            texts.append(f"{old[0]:.0f}" if old else "–")
        rows.append(texts)
    lines = ["| " + " | ".join(row) + " |" for row in rows]
    return f"#### {title}, {unit}\n\n" + "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("results", type=pathlib.Path)
    parser.add_argument("--save", type=pathlib.Path)
    parser.add_argument("--against", type=pathlib.Path)
    settings = parser.parse_args()
    lines = [json.loads(line) for line in settings.results.read_text().splitlines()]
    summary = summarize(lines)
    folder = settings.results.parent / "pictures"
    verdicts = {}
    for page in dict.fromkeys(line["page"] for line in lines):
        ours, theirs = (folder / f"{page}-{b}-none-cold.png" for b in ("spook", "helium"))
        if ours.exists() and theirs.exists():
            verdicts[page] = round(missing_part(theirs, ours), 3)
    old = json.loads(settings.against.read_text())["summary"] if settings.against else None
    runs = max((line["run"] for line in lines), default=-1) + 1
    print(f"Medians of {runs} runs, with quartiles in brackets.\n")
    print("Part of what Helium shows that Spook leaves blank:",
          ", ".join(f"{page} {part:.0%}" for page, part in verdicts.items()), "\n")
    for network, name in NAMES.items():
        for visit, text in ("cold", "first visit, new profile"), ("warm", "second visit"):
            tables = [table(summary, network, visit, m, verdicts, old) for m in COLUMNS]
            if any(tables):
                print(f"### {name}; {text}\n")
                print("\n".join(filter(None, tables)))
    if settings.save:
        settings.save.write_text(json.dumps({"missing": verdicts, "summary": summary}, indent=1) + "\n")


if __name__ == "__main__":
    main()
