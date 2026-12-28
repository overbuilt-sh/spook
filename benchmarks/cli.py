"""Exercise the release CLI on a local fixture. Only print aggregate measurements."""

import json
import os
import subprocess
import tempfile
from pathlib import Path


def command(line):
    process.stdin.write(line + "\n")
    process.stdin.flush()
    reply = json.loads(process.stdout.readline())
    if not reply["ok"]:
        raise RuntimeError("CLI failed: " + line.split()[0])
    return reply["data"]


def measure(label):
    data = command("metrics")
    stages = data["page_thread"]
    values = [data["interval_ms"], data["page_frames"], data["rss_kib"] / 1024]
    values.extend(stages[key]["ms"] for key in ("script", "style", "layout", "paint"))
    values.append(data["window_draw_ms"])
    rows.append("| " + label + " | " + " | ".join(f"{v:.1f}" for v in values) + " |")


rows = [
    "| Interaction | Wall ms | Frames | RSS MiB | Script ms | Style ms | Layout ms | Paint ms | Window ms |",
    "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
]
with tempfile.TemporaryDirectory() as folder, subprocess.Popen(
    ["tools/spook"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, stderr=subprocess.DEVNULL
) as process:
    try:
        command("open benchmarks/scrolling.html")
        command("until document.querySelectorAll('article').length === 400 && scrollY > 0")
        measure("Startup through first scroll")
        command("wait 2000")
        measure("Scrolling")
        command("eval document.querySelectorAll('article').forEach(e=>e.style.padding='12px')")
        command("until getComputedStyle(document.querySelector('article')).paddingTop === '12px'")
        command("wait 250")
        measure("Restyle while scrolling")
        command(f"screenshot {folder}/frame.png")
        if not Path(folder, "frame.png").read_bytes().startswith(b"\x89PNG"):
            raise RuntimeError("missing screenshot")
        process.stdin.close()
        if process.wait(timeout=10):
            raise RuntimeError("CLI exited unsuccessfully")
    finally:
        if process.poll() is None:
            process.kill()

report = "\n".join(rows)
print(report)
if "GITHUB_STEP_SUMMARY" in os.environ:
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print(report, file=summary)
