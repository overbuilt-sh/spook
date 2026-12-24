"""Prints how Core Text shows some text, for like_mac.rs.

Each line of the input is a font, a size in pixels, how bright the text is and
the text. "system" is the font of the system. A line of the output is how wide
the text is, then how many pixels it covers when drawn as usual and without
smoothing. Nothing appears on the screen.
"""

import ctypes
import sys
from ctypes import POINTER, Structure, byref, c_bool, c_char_p, c_double, c_long, c_size_t, c_uint32, c_void_p

FRAMEWORKS = "/System/Library/Frameworks/{0}.framework/{0}"
foundation, graphics, text = (
    ctypes.CDLL(FRAMEWORKS.format(name)) for name in ("CoreFoundation", "CoreGraphics", "CoreText")
)
UTF8 = 0x08000100
SYSTEM_FONT = 2


class Rect(Structure):
    _fields_ = [(side, c_double) for side in ("x", "y", "width", "height")]


def function(library, name, result, *arguments):
    found = getattr(library, name)
    found.restype, found.argtypes = result, arguments
    return found


new_string = function(foundation, "CFStringCreateWithCString", c_void_p, c_void_p, c_char_p, c_uint32)
new_map = function(
    foundation, "CFDictionaryCreate", c_void_p, c_void_p, POINTER(c_void_p), POINTER(c_void_p), c_long, c_void_p, c_void_p
)
new_styled = function(foundation, "CFAttributedStringCreate", c_void_p, c_void_p, c_void_p, c_void_p)
new_colors = function(graphics, "CGColorSpaceCreateDeviceRGB", c_void_p)
new_bitmap = function(
    graphics, "CGBitmapContextCreate", c_void_p, c_void_p, c_size_t, c_size_t, c_size_t, c_size_t, c_void_p, c_uint32
)
set_fill = function(graphics, "CGContextSetRGBFillColor", None, c_void_p, *[c_double] * 4)
fill = function(graphics, "CGContextFillRect", None, c_void_p, Rect)
smooth = function(graphics, "CGContextSetShouldSmoothFonts", None, c_void_p, c_bool)
place = function(graphics, "CGContextSetTextPosition", None, c_void_p, c_double, c_double)
named_font = function(text, "CTFontCreateWithName", c_void_p, c_void_p, c_double, c_void_p)
system_font = function(text, "CTFontCreateUIFontForLanguage", c_void_p, c_uint32, c_double, c_void_p)
new_line = function(text, "CTLineCreateWithAttributedString", c_void_p, c_void_p)
width_of = function(text, "CTLineGetTypographicBounds", c_double, c_void_p, *[c_void_p] * 3)
draw = function(text, "CTLineDraw", None, c_void_p, c_void_p)


def constant(library, name):
    return c_void_p.in_dll(library, name).value


def string(value):
    return new_string(None, value.encode(), UTF8)


def covered(line, width, size, light, is_smooth, has_colors):
    """The color of letters is as far from the background as it can be. Pictures have colors of their own, so there is
    no background for them."""
    behind = 0.0 if light > 0.5 else 1.0
    columns, rows = int(width) + 20, int(size * 2) + 20
    pixels = (ctypes.c_ubyte * (columns * rows * 4))()
    # Blue comes first and then the rest, as on screens.
    context = new_bitmap(pixels, columns, rows, 8, columns * 4, new_colors(), 2 | 2 << 12)
    if not has_colors:
        set_fill(context, behind, behind, behind, 1.0)
        fill(context, Rect(0, 0, columns, rows))
    smooth(context, is_smooth)
    set_fill(context, light, light, light, 1.0)
    place(context, 10, 10 + int(size / 2))
    draw(line, context)
    if has_colors:
        return sum(pixels[3::4]) / 255
    return sum(value / 255 - behind for value in pixels[1::4]) / (light - behind)


for request in sys.stdin.read().splitlines():
    family, size, light, words = request.split("\t")
    size, light = float(size), float(light)
    font = system_font(SYSTEM_FONT, size, None) if family == "system" else named_font(string(family), size, None)
    keys = (constant(text, "kCTFontAttributeName"), constant(text, "kCTForegroundColorFromContextAttributeName"))
    values = (font, constant(foundation, "kCFBooleanTrue"))
    count = len(keys)
    callbacks = [
        byref(ctypes.c_char.in_dll(foundation, f"kCFTypeDictionary{kind}CallBacks")) for kind in ("Key", "Value")
    ]
    style = new_map(None, (c_void_p * count)(*keys), (c_void_p * count)(*values), count, *callbacks)
    line = new_line(new_styled(None, string(words), style))
    width = width_of(line, None, None, None)
    print(width, *(covered(line, width, size, light, is_smooth, words == "🍪") for is_smooth in (True, False)))
