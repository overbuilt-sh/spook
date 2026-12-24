"""Compares pictures of the same page."""

import functools
import pathlib

import numpy as np
from PIL import Image

BLOCK = 16
SOFT, NEAR = 4, 2
# Rows at the edges in which browsers show that they load.
TOP, BOTTOM = 4, 32


def has_detail(path: pathlib.Path):
    """Which blocks of a picture are not of a single color."""
    pixels = np.asarray(Image.open(path).convert("L"), np.int16)
    rows, columns = (n // BLOCK for n in pixels.shape)
    blocks = pixels[: rows * BLOCK, : columns * BLOCK].reshape(rows, BLOCK, columns, BLOCK)
    return blocks.max(axis=(1, 3)) - blocks.min(axis=(1, 3)) > 24


def missing_part(expected: pathlib.Path, found: pathlib.Path) -> float:
    """How much of what one picture shows has nothing around it in the other.

    It says nothing about what is there but looks wrong: look at the pictures.
    """
    theirs, ours = has_detail(expected), has_detail(found)
    near = ours.copy()
    # Text may be a little higher or lower.
    for shift in (-2, -1, 1, 2):
        near |= np.roll(ours, shift, axis=0)
    return float((theirs & ~near).sum() / max(1, theirs.sum()))


@functools.lru_cache(maxsize=32)
def softened(path: pathlib.Path):
    """A picture without its finest detail, so that edges of letters, which
    each browser draws a little differently, do not count."""
    pixels = np.asarray(Image.open(path).convert("RGB"), np.float64)[TOP:-BOTTOM]
    sums = np.pad(pixels, ((1, 0), (1, 0), (0, 0))).cumsum(axis=0).cumsum(axis=1)
    soft = (sums[SOFT:, SOFT:] - sums[:-SOFT, SOFT:] - sums[SOFT:, :-SOFT] + sums[:-SOFT, :-SOFT]) / SOFT**2
    return soft.astype(np.float32)


def differing_part(expected: list[pathlib.Path], found: pathlib.Path) -> float:
    """Which part of a page looks unlike all of the expected pictures.

    Things may be up to 2 pixels away. The part is that of squares of 16
    pixels in which something is different.
    """
    ours = softened(found)
    different = np.ones(ours.shape[:2], bool)
    shifts = sorted((abs(y) + abs(x), y, x) for y in range(-NEAR, NEAR + 1) for x in range(-NEAR, NEAR + 1))
    for path in expected:
        theirs = softened(path)
        for _, down, right in shifts:
            # Only what is still unlike needs another look.
            rows, columns = np.nonzero(different)
            near = theirs[(rows + down) % len(theirs), (columns + right) % theirs.shape[1]]
            different[rows, columns] = np.abs(ours[rows, columns] - near).max(axis=1) > 24
    rows, columns = (n // BLOCK for n in different.shape)
    blocks = different[: rows * BLOCK, : columns * BLOCK].reshape(rows, BLOCK, columns, BLOCK)
    return float((blocks.sum(axis=(1, 3)) >= 4).mean())
