# 20. Animations that cost little

Transitions and animations are the
[Web Animations model](https://drafts.csswg.org/web-animations/) in `spook-animation`, which knows nothing of boxes.
Styles are worked out with their effects as one more level of the cascade. This says how what moves is drawn without
the work of a whole frame each time, and without the page.

## Looks that change

Transforms, opacity and filters change where and how a box shows, but not the layout. A display list has a `Live` look
for each box that changes these. The first change draws the page again to put it there. All later ones only set the
look (`engine/src/turning.rs`): there is no layout, and the list stays the same. It makes no difference whether an
animation or a script changes them.

- The boxes keep their older style. That only matters for how far things scroll, so `View::settled` lays them out again
  for whoever asks for that.
- The map for the mouse has the same looks, so clicks go to what is drawn.
- If something in the box scrolls or sticks, and in a few rarer cases, the page is drawn anew as for any other change.
- As the specification says, a box with such an animation is as if it had `will-change`. Otherwise it would stop being a
  stacking context whenever its opacity is 1 on the way.

A `Moment` of a scene has a copy of all looks, by number. Nothing else has to be known about a step, so this
also works as a message to [another process](0015-process-isolation.md).

## Tracks

For animations that only do this, the page works out the looks ahead, 60 for each second (`engine/src/playing.rs`). If
all animations of a box repeat forever, that is one round of them, of up to 10 seconds. Otherwise it is up to 2
seconds, and the page makes the next piece before they are over. The painter plays these tracks by itself. It goes to
where things are at the time, however late it is, and does not wait for the page. So:

- The page sleeps until something ends, or a script hears of iterations. An endless animation never wakes it.
- A busy script stops nothing that moves.
- Nothing is drawn while a track stays the same, as between two steps.

What the painter shows is then further than what the page knows. `Page::catch_up` brings the page to the same time, and
has to come before any input. Whenever something else wakes the page, it does so by itself.
A click that a busy page hears of late still goes to what showed
when the user pressed (`Page::pointed_at`).

Only `Page::played_scene` starts this. Whoever calls `Page::scene`, such as tests and the headless browser, gets every
frame from the page.

There are no tracks for scenes with many pixels of their own, such as large canvases, as the painter does not keep
those.

## What nobody sees

What is surely out of view has no track and wakes nobody. If it may come into view by itself, as with a transform that
moves it, it counts as seen. The painter does not draw a frame that looks like the last one.
Tabs that are not shown have no tracks.

## Known gaps

- The painter goes on in windows that are covered or minimised.
- An animation that changes anything else, such as a color, needs the page for each frame, and so do all others of the
  same element.
- Observers of intersections hear of what moves alone only when something else wakes the page.
