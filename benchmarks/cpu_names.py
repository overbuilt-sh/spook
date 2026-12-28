"""Summarize 64-bit gperftools stacks on Linux without merging Rust methods."""
import bisect
import collections
import pathlib
import re
import struct
import subprocess
import sys

binary, profile = sys.argv[1:]
raw = pathlib.Path(profile).read_bytes()
i = 40
stacks = []
while True:
    count, depth = struct.unpack_from("<QQ", raw, i)
    i += 16
    stack = struct.unpack_from(f"<{depth}Q", raw, i)
    i += 8 * depth
    if count == 0 and stack == (0,):
        break
    stacks.append((count, stack))

maps = raw[i:].decode(errors="replace").splitlines()
mapping = next(line.split() for line in maps if "r-x" in line and "/spook-browser" in line)
start, end = (int(v, 16) for v in mapping[0].split("-"))
headers = subprocess.check_output(["readelf", "-lW", binary], text=True)
segment = next(s.split() for s in headers.splitlines() if "LOAD" in s and " R E " in s)
bias = start - int(mapping[2], 16) - int(segment[2], 16) + int(segment[1], 16)
symbols = {}
for line in subprocess.check_output(["nm", "-nC", binary], text=True).splitlines():
    fields = line.split(None, 2)
    if len(fields) == 3 and fields[1] in ("t", "T"):
        symbols[int(fields[0], 16)] = re.sub(r"::h[0-9a-f]{16}$", "", fields[2])
keys = sorted(symbols)

def name(pc):
    if start <= pc < end:
        return symbols[keys[bisect.bisect_right(keys, pc - bias) - 1]]
    return "external"

flat, inclusive, edges = (collections.Counter() for _ in range(3))
for count, stack in stacks:
    names = list(map(name, stack))
    flat[names[0]] += count
    for fn in set(names):
        inclusive[fn] += count
    for edge in set(zip(names[1:], names)):
        edges[edge] += count
total = flat.total()
print("Samples", total)
for fn, n in flat.most_common(10):
    print(f"self {n/total:.1%} incl {inclusive[fn]/total:.1%} {fn[:140]}")
seen = collections.Counter()
for (caller, callee), n in edges.most_common():
    if "spook_" not in callee or "spook_" not in caller:
        continue
    group = re.search(r"spook_\w+", callee)[0]
    seen[group] += 1
    if seen[group] <= 4 and n >= total * .025:
        print(f"edge {n/total:.1%} {caller[:100]} -> {callee[:100]}")
assert any("spook_" in fn for fn in flat)
