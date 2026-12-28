import base64
import os
from pathlib import Path
import subprocess

root = Path(os.environ["WPT_WORK"])
binary = "target/release/examples/wpt"
part, count = map(int, os.environ["SHARD"].split("/"))
paths = subprocess.check_output([binary, "--list", root/"wpt"], text=True).splitlines()
assert len(set(paths)) == len(paths) == 74445
expected = set(paths[part-1::count])


def run(mode, retry="", targets=None):
    out = root/(mode + retry)
    env = os.environ.copy()
    env.pop("SPOOK_APART", None)
    if mode == "apart":
        env["SPOOK_APART"] = "1"
    args = sorted(targets) if targets else ["--shard", os.environ["SHARD"]]
    log = out.with_suffix(".log")
    with log.open("wb") as f:
        subprocess.run([binary, root/"wpt", out, *args], env=env, check=True,
                       stdout=f, stderr=subprocess.STDOUT)
    assert (b"SERVICE_CONNECTED" in log.read_bytes()) == (mode == "apart")
    results = {p:s for _,s,p in (line.split(" ", 2) for line in
               (out/"times.txt").read_text().splitlines())}
    assert results.keys() == (targets or expected)
    print(mode + retry, len(results), "passes", list(results.values()).count("pass"),
          "crashes", list(results.values()).count("crash"), flush=True)
    return results


local = [run("local")]
apart = [run("apart")]
diff = {p for p in expected if local[0][p] != apart[0][p]}
print("paired", len(expected), "differences", len(diff), flush=True)
if diff:
    apart.append(run("apart", "1", diff))
    local.append(run("local", "1", diff))
    local.append(run("local", "2", diff))
    apart.append(run("apart", "2", diff))
    losses = [p for p in diff if all(d[p] == "pass" for d in local)
              and all(d[p] != "pass" for d in apart)]
    gains = [p for p in diff if all(d[p] != "pass" for d in local)
             and all(d[p] == "pass" for d in apart)]
    print("stable losses", len(losses), "stable gains", len(gains))
    # Only public WPT identifiers, sealed for the reviewer. No diagnostics.
    rows = "\n".join(sorted(losses))
    sealed = subprocess.check_output(
        ["age", "-r", "age1fcsdvq3qhxyrspl68mg95ns96savgg5vjjl28lflskvd3svevvgqx86gzw"],
        input=rows.encode())
    print("indices", base64.b64encode(sealed).decode())
