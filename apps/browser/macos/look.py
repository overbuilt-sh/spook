"""Says whether a picture of the screen has both colors of the page of look.sh."""

import struct
import sys

COLORS = [(0x22, 0x88, 0xFF), (0xDD, 0x33, 0x11)]

data = open(sys.argv[1], "rb").read()
start, = struct.unpack_from("<I", data, 10)
width, height = struct.unpack_from("<ii", data, 18)
size = struct.unpack_from("<H", data, 28)[0] // 8
stride = (width * size + 3) // 4 * 4
counts = [0] * len(COLORS)
seen = 0
for y in range(0, abs(height), 8):
    for x in range(0, width, 8):
        blue, green, red = data[start + y * stride + x * size:][:3]
        seen += 1
        for index, color in enumerate(COLORS):
            # The colors of the screen are not quite the same.
            counts[index] += all(abs(a - b) < 40 for a, b in zip((red, green, blue), color))
shares = [count / seen for count in counts]
print("shares of the screen:", ", ".join(f"{share:.1%}" for share in shares))
sys.exit(min(shares) < 0.05)
