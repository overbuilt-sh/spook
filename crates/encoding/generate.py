"""Packs the indexes of the Encoding Standard into data/.

usage: generate.py <directory>

The directory has the files that https://encoding.spec.whatwg.org/ links to:
encodings.json and index-*.txt.
"""

import json
import os
import struct
import sys

source = sys.argv[1]
target = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data")


def index(name):
    pairs = {}
    with open(os.path.join(source, f"index-{name}.txt"), encoding="utf-8") as file:
        for line in file:
            if line.strip() and not line.startswith("#"):
                pointer, code = line.split()[:2]
                pairs[int(pointer)] = int(code, 16)
    return pairs


def write(name, data):
    with open(os.path.join(target, name), "wb") as file:
        file.write(data)


def packed(pairs, size, width):
    return b"".join(pairs.get(pointer, 0).to_bytes(width, "little") for pointer in range(size))


with open(os.path.join(source, "encodings.json"), encoding="utf-8") as file:
    groups = json.load(file)

labels, single = "", b""
for group in groups:
    for encoding in group["encodings"]:
        name = encoding["name"]
        labels += " ".join([name, *encoding["labels"]]) + "\n"
        if group["heading"] == "Legacy single-byte encodings":
            single += packed(index(name.lower().removesuffix("-i")), 128, 2)
write("labels.txt", labels.encode())
write("single-byte.bin", single)
for name, width in [("big5", 3), ("euc-kr", 2), ("gb18030", 2), ("jis0208", 2), ("jis0212", 2), ("iso-2022-jp-katakana", 2)]:
    pairs = index(name)
    write(f"{name}.bin", packed(pairs, max(pairs) + 1, width))
write("gb18030-ranges.bin", b"".join(struct.pack("<II", *pair) for pair in sorted(index("gb18030-ranges").items())))
