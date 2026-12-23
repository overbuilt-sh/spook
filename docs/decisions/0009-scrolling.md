# 9. Scrolling

Scrolling happens more often than anything else on a page, and people feel every frame that comes late. So it must not
depend on how large or how complicated a page is.

## Offsets that are looked up

A display list has the pushes `PushShift` and `PushUnshift`, which hold a shared offset instead of numbers. Whoever
scrolls changes the offset, and the next drawing reads it. Style, layout and the display list stay as they are.

After each layout, `engine/src/scroll.rs` makes a tree of all that moves: boxes that scroll, and sticky boxes. Drawing,
hit testing, `getBoundingClientRect` and `IntersectionObserver` take their offsets from there, so they cannot disagree.
Sticky boxes get their place from the same tree, again without layout. Offsets are rounded to whole pixels of the
display when they are drawn, or text would tremble.

We looked at two other ways:

- **Making the display list again.** That is simple, but takes milliseconds on a long page, and scripts that measure
  would have to wait for it as well.
- **A table of offsets beside the list.** Documents inside of others would need their entries renumbered whenever the
  lists are joined.

## Scrollbars

They lie over the page, as on macOS, and take no room. `scrollbar-gutter` has no effect then, as its specification says.
They are only there if the program around the engine asks for them, so pictures without a window have none.

## What it costs

A frame of scrolling is now nearly all drawing, since every frame still draws the whole window from nothing on the
processor. Keeping what has been drawn, and only adding what comes into view, is the next step.

## Known gaps

`scroll-behavior`, scroll snapping and `overflow-anchor` do nothing, so `CSS.supports` denies them. Text areas follow
the caret but not the wheel. Pages in vertical text do not scroll to the left. Grids in
vertical text do not scroll to tracks that nothing is in.
