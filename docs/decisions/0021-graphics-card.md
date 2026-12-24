# 21. The graphics card

Everything was drawn by the processor, and each frame of a window was copied as a whole several times before the system
had it. On a display with two pixels for each point, these copies alone take longer than a frame may. The graphics
card can put pictures together, move them and blur them at next to no cost.

This is a plan as well. What is there so far is under [Steps](#steps).

## What we use

[wgpu](https://github.com/gfx-rs/wgpu) 31, under the MIT or Apache 2.0 licence. It speaks Metal on macOS and Vulkan on
Linux, and has an interface without `unsafe` for all that we need, windows included. Its shaders are in WGSL, which is
a standard. No part of it comes from a browser engine; Firefox and Servo use it for WebGPU, which
[0001](0001-dependencies.md) allows for general libraries. We leave out its OpenGL part.

We looked at:

- **Metal and Vulkan themselves.** Nothing in between, but two of everything, and every call is `unsafe`.
- **vello** draws paths on the card with the same library. It would replace the rasterizer, so all pages would look
  slightly different at once, and it does not help with what is only moved. It stays an option for drawing.
- **WebRender and Skia** are parts of Firefox and Chromium, so they are out.

## Who does what

`crates/compositor` is the only crate that knows the card. It runs in the browser's own process.

- **The window's thread** says what is in the window: pictures, boxes and shadows, from the back to the front. It sends
  a picture to the card only if that is new.
- **A thread for each window** waits until the system has room for a frame and has the card draw the newest one. So
  nobody else waits for the screen, and frames that come too late are left out instead of piling up.
- **The software** does the same as before if there is no card, if it is only a driver that uses the processor, or if
  it fails later on. Both are behind one interface, `Canvas`, and a test compares them. Pictures without a window are
  always drawn in software, so they stay the same to the last bit.

Colors are blended as they are stored, not in linear light, as in our software and in other browsers.

## What a page is made of

For the third step below, a painter hands over plain data without pointers or handles of the card, so it can go
through shared memory as well:

- **Pictures:** make one of a size, write a part of it, drop it.
- **A list of layers with groups.** A layer is a picture and its place. A group has a clip, a transform, an opacity,
  filters and a way to blend, all optional, and layers and other groups in it. It has to be one, as things that
  overlap are mixed before they fade together, and as animated boxes are inside of others. The card only draws it
  apart from the rest if that makes a difference.
- **Looks.** A group can have a number, under which an animation or the wheel changes its look without a new list.
- Transforms have 4x4 numbers from the start, as `perspective` needs them.

If the card cannot do something in a group yet, the painter draws that group in software, as one layer. A layer that
grows is painted for the largest size that it gets. Nothing is drawn before the next change of a track is due, nor for
windows that nobody can see.

## Pages do not get near it

Drivers are large, and not made for input from strangers. Processes of pages, see [0015](0015-process-isolation.md),
only paint into shared memory and send plain data: which parts of pictures are new, and a list of layers and groups. The browser
trusts none of it:

- It checks the numbers of the message itself, and never anything that it reads from shared memory, as the page can
  still change that. Memory goes back to the page only after its pixels were copied.
- Numbers of pictures belong to one process. Nobody can show or replace those of another.
- Rectangles are checked without overflow. Transforms, clips, opacity and blurs have to be finite.
- There are limits for layers, groups and how deep these are, clips, parts, the radius of a blur, and the memory of each process on the card.
- Each layer is clipped to the place of its page, whatever the message says. A blur of what is behind something only
  sees layers of the same page.
- Whoever breaks a rule is ended. What is only late, as after a new size, is left out.

The application needs no entitlement for generated code, as shaders are compiled by the system.

## Steps

1. **Windows** are put together on the card. A new frame of a page is still sent as a whole. *Done, behind the setting
   `graphics_card`, which is off.*
2. **Only what changed** is sent, once pages say what that is.
3. **Layers.** The painter splits pages where something moves by itself: what scrolls, what stays, what is animated.
   Each layer is cut into tiles, which are painted in software and stay on the card. Scrolling, transforms and opacity
   only change where they are drawn, on the window's thread or the one for its screen, also while the page is busy.
   Clicks have to use the same offsets as the frame that the user saw.
4. **Effects.** Blurs, shadows, gradients, round clips and pictures are drawn by the card.
5. **Text** from an atlas of glyphs.

The setting goes on by default once this is better on real machines, and not before.

Chromium has the same split between [painting and compositing](https://chromium.googlesource.com/chromium/src/+/main/docs/how_cc_works.md),
with tiles that are rasterized ahead of scrolling. We take the idea and none of the code.

## Trying it

`SPOOK_CARD=1` uses the card and `SPOOK_CARD=0` does not, whatever the setting says. With `SPOOK_TRACE=file`, each
frame notes how long the window's thread was busy with it (`window`, also without the card), how much was sent to the
card, how much memory pictures have there, and how long it took until the card had
the frame (`presented`).
Tests of the card are skipped where there is none, unless `SPOOK_NEEDS_CARD` is set, as in CI on Linux, where Mesa's
lavapipe stands in for one.
