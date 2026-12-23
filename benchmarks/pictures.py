"""Compares pictures of the same page."""

import pathlib

import numpy as np
from PIL import Image

BLOCK = 16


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
