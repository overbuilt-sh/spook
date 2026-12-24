"""Looks at a virtual screen from the outside, the same way for every browser."""

import mmap
import struct
import threading
import time

import numpy as np
from Xlib import XK, X, display
from Xlib.ext import xtest

# Browsers draw over the edges of pages while they load: Spook a line at the
# top, Chromium a bubble at the bottom. These rows do not count.
TOP, BOTTOM = 4, 32
# Every third pixel in both directions is kept of each picture.
STEP = 3


class Screen:
    def __init__(self, name: str, framebuffer: str):
        self.display = display.Display(name)
        with open(framebuffer, "rb") as file:
            self.memory = mmap.mmap(file.fileno(), 0, prot=mmap.PROT_READ)
        # https://gitlab.freedesktop.org/xorg/proto/xorgproto/-/blob/master/include/X11/XWDFile.h
        fields = struct.unpack(">25I", self.memory[:100])
        size, width, height, stride, colors = fields[0], fields[4], fields[5], fields[12], fields[19]
        self.pixels = np.frombuffer(
            self.memory, np.uint32, stride // 4 * height, size + colors * 12
        ).reshape(height, stride // 4)[:, :width]

    def windows(self) -> list:
        """The windows that a window manager looks after."""
        root = self.display.screen().root
        atom = self.display.intern_atom("_NET_CLIENT_LIST")
        found = root.get_full_property(atom, X.AnyPropertyType)
        return [self.display.create_resource_object("window", n) for n in (found.value if found else [])]

    def place(self, window, width: int, height: int):
        window.configure(x=0, y=0, width=width, height=height)
        self.display.sync()

    def press(self, key: str, *modifiers: str) -> float:
        """Presses a key and returns when that was."""
        codes = [self.display.keysym_to_keycode(XK.string_to_keysym(k)) for k in (*modifiers, key)]
        for code in codes:
            xtest.fake_input(self.display, X.KeyPress, code)
        self.display.sync()
        now = time.time()
        for code in reversed(codes):
            xtest.fake_input(self.display, X.KeyRelease, code)
        self.display.sync()
        return now

    def type(self, text: str):
        names = {":": ("colon", True), "/": ("slash", False), ".": ("period", False), "-": ("minus", False),
                 "_": ("underscore", True), "?": ("question", True), "=": ("equal", False),
                 "&": ("ampersand", True), ",": ("comma", False)}
        for c in text:
            name, shifted = names.get(c, (c, c.isupper()))
            self.press(name, *(["Shift_L"] if shifted else []))
            time.sleep(0.004)


class Recording:
    """Takes a picture whenever the page looks different."""

    def __init__(self, screen: Screen, area: tuple[int, int, int, int]):
        x, y, width, height = area
        self.view = screen.pixels[y + TOP : y + height - BOTTOM, x : x + width]
        self.pictures = [(time.time(), self.small())]
        self.changed = time.time()
        self.stopped = False
        self.thread = threading.Thread(target=self.watch, daemon=True)
        self.thread.start()

    def small(self):
        return self.view[::STEP, ::STEP].copy()

    def watch(self):
        last = self.view.copy()
        while not self.stopped:
            now = time.time()
            if not np.array_equal(self.view, last):
                np.copyto(last, self.view)
                self.changed = now
                self.pictures.append((now, last[::STEP, ::STEP].copy()))
            time.sleep(max(0.0, 0.005 - (time.time() - now)))

    def stop(self):
        self.stopped = True
        self.thread.join()
        return self.pictures


def differs(a, b):
    """Which pixels are visibly different."""
    a, b = (p.view(np.uint8).reshape(*p.shape, 4)[..., :3] for p in (a, b))
    return (np.maximum(a, b) - np.minimum(a, b)).max(axis=2) > 24


def milestones(pictures: list, start: float, has_rested: bool) -> dict:
    """When the page first showed something, when most of it came, and when it
    looked complete, in seconds.

    Progress is how many of the pixels that the load changed look as they do
    in the end. The page looks complete once this stays above 98%. If the page
    never rests, parts that still change towards the end, such as animations,
    are left out, and so is where an address bar showed suggestions over the page.
    """
    blank, final = pictures[0][1], pictures[-1][1]
    end = pictures[-1][0]
    moving, typing = np.zeros(final.shape, bool), np.zeros(final.shape, bool)
    for time_, picture in pictures:
        if time_ <= start:
            typing |= differs(picture, blank)
        elif not has_rested and time_ > start + 0.7 * (end - start):
            moving |= differs(picture, final)
    counted = differs(blank, final) & ~moving & ~typing
    total = int(counted.sum())
    if total == 0 or end <= start:
        return {"first": None, "largest": None, "complete": None, "changed": 0.0}
    first = complete = largest = None
    before = step = 0.0
    for time_, picture in pictures[1:]:
        if time_ <= start:
            continue
        if first is None and (differs(blank, picture) & ~typing).any():
            first = time_
        done = 1 - (differs(picture, final) & counted).sum() / total
        if done - before > step:
            step, largest = done - before, time_
        if done < 0.98:
            complete = None
        elif complete is None:
            complete = time_
        before = done
    return {
        "first": first - start,
        "largest": largest - start,
        "complete": complete - start,
        "changed": total / final.size,
        "typing": float(typing.mean()),
        "moving": float(moving.mean()),
    }
