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

## Pages that are busy

Pages draw nothing themselves. They hand a `Scene` to a thread that draws: the display list, how far everything has
moved, and what is on canvases, all as they were at that moment. So a script and a drawing do not wait for each other.

That alone does not scroll a page whose script runs for a second. So a scene comes with an `Ahead`, which has the areas
for hit testing, the tree of what moves and the gesture so far. The wheel goes to the page and to the painter. If the page
does not answer within 20 ms, the painter does the same as the page would, with the same code for choosing what scrolls
and for sticky boxes, and draws the last scene with other offsets.

This is a guess, and the page has the last word. Each scene says up to which turn of the wheel the page knows, and the
painter adds only later ones. If the page did something else, its next scene shows that. A page that keeps up is never
drawn twice.

The painter does not guess

- if any listener for the wheel may call `preventDefault`. Those of the whole page may not, unless they ask for it.
- for a document inside of the page, as its scrolling is not in the scene.
- if a scene has more than 4 MB of canvases. Keeping it would make the page copy them before each change.

Scrollbars stay where they were during a guess. A script that moves things when the page scrolls does so late, as in other
browsers.

## Scrollbars

They lie over the page, as on macOS, and take no room. `scrollbar-gutter` has no effect then, as its specification says.
They are only there if the program around the engine asks for them, so pictures without a window have none.

## What was drawn already

A buffer that comes back from the window still has an earlier frame on it. If the page scrolled since then, most of that
frame moves by whole pixels. `graphics/src/damage.rs` finds what has to be drawn again: what came into view, what does
not move just like the page, such as sticky and fixed boxes and the content of boxes that scroll by themselves, canvases
that changed, and scrollbars. Everything else stays.

Pages also change while they scroll, and then have a new display list. `contents.rs` gives each thing in a list a number
for how it looks and for the groups around it. The things that both lists have in the same order stay, and the others
are drawn again, where they were and where they are. This is exact, since what is left is drawn in the same order as
before. The numbers are kept with the list, so each is only worked out once.

Each part is drawn into a small picture of its own, so clips and layers are only as large as that part. If more than 70%
is new, the whole frame is drawn.

A list that is put together from several documents is kept for as long as none of them changes, so pages with frames
inside gain as well.

In windows, what has to be drawn is cut into bands, which several threads draw. A cut never goes through something that
filters what is behind it. Up to half of the processors do this, and at most six, as scripts and the system need some
too. Headless pictures are drawn by one thread.

A curve that the edge of a band or of the window cut looks very slightly different from the same curve drawn whole.
Nobody sees that, but frames in windows are not equal to the last bit.

## Blurry headers

What a header with `backdrop-filter: blur()` lies on changes with every step, so it is blurred again for each frame.

- Several rows or columns are blurred at once, which processors do much faster than one after another. The result is
  the same to the last bit. Shadows use the same code.
- A backdrop with a blur of 10 pixels of the display or more is blurred at a smaller size and made larger again. The
  difference is at most 3 of 255 and nearly always 1. Windows and headless pictures share this code, so they agree.
  `filter: blur()` stays exact.
- Shapes that end up outside of the part that is drawn are left out before their outlines are made.

We do not keep the part of a blur that only moved, nor blur only some rows: headers are rarely much higher than the
blur reaches, so nearly all of it is new each time.

## Pictures

A decoded picture takes four bytes for each pixel, often a hundred times as much
as its file. So all pictures together have a budget of 128 MB, and can be decoded
again from their files, which stay in memory:

- Those drawn smaller only keep a copy of that size, two seconds after the
  original was last needed.
- Those that no window shows go after a minute, such as those of hidden tabs.
- If there is still too much, those go that were not drawn for the longest time.

Decoding takes 10 to 15 ms for a large photo, which is too long while a page
scrolls. So a thread of its own (`keeper.rs`) makes what is up to two windows away
from the visible part, nearest first, in the size it will have. These pictures are
never forgotten, even if they take more than the budget. The thread that draws
only tells it which pictures there are, after each frame is on its way. If a
page scrolls faster than pictures can be decoded, a frame waits for its own.

Headless pages never forget pictures. Frames and display lists belong to a window
and not to a tab, so hidden tabs have none.

## Scrolling that takes a moment

Keys, `scroll-behavior` and scripts that ask for it scroll bit by bit (`engine/src/glide.rs`). It moves like something
on a spring that never swings past its end. Another key gives it another end but keeps its speed, so a key that is
held down moves the page evenly. If the system asks for less movement, all of this happens at once, and pages can see
that in `prefers-reduced-motion`. Pages without a window scroll at once for keys.

## Where scrolling ends

The tree of what moves also knows the boxes with `scroll-snap-align` (`engine/src/snaps.rs`). Scripts and keys go to the
right place directly. The wheel can go anywhere, and what it scrolled glides to a place once it rests. After a layout,
a box stays with what it was at. If that was several things, the one with the focus counts first.

If nothing snaps, `engine/src/anchor.rs` finds what is seen first in the old layout, and scrolls by as much as that has
moved in the new one. It does nothing at the start of a page, or if the style of the box or of one around it asked for
the change.

## Known gaps

- A wheel with notches scrolls at once.
- `scroll-snap-stop` does not hold the wheel. Boxes that only scroll in one direction do not pass places for the other
  one on. Changes of `scroll-snap-align` move the page at once, even with `scroll-behavior: smooth`.
- Only boxes of elements are anchors, not lines of text.
- Text areas follow the caret but not the wheel. Pages in vertical text do not scroll to the left. Grids in vertical
  text do not scroll to tracks that nothing is in.
