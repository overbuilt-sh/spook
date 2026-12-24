# 1. Dependencies

We write what makes this a browser engine: HTML, DOM, CSS, layout, JavaScript, web APIs, the security model
and the embedding API. Open source packages are welcome for everything around that.

Not allowed:

- Anything that is not open source.
- Any part of an existing browser engine: Blink, WebKit, Gecko, or Servo's parser, style and selector crates,
  and any existing JavaScript engine.

General-purpose libraries are fine even if a browser also uses them. Two worth knowing about are `tiny-skia`,
a Rust port of part of Skia, and `url`, which the Servo project maintains.

AccessKit, which connects programs to screen readers, is one we do without: its schema and the adapters for macOS and
Linux are derived from Chromium's, as their own headers say. It also lacks what VoiceOver moves through
web pages with: searches by kind of element, and text markers. We write these connections ourselves.

`deny.toml` enforces this in CI.

On macOS `gilrs` reads game controllers through the system HID interfaces, with a safe Rust API for
buttons and sticks. Linux uses the kernel joystick interface directly, avoiding a dependency on libudev.

## Learning from other browsers

Ladybird, Chromium, Firefox and WebKit are open source, and we look at how they solve a problem whenever we are stuck,
slower or unsure: their code, design documents, bug trackers and commit messages. It is often the quickest way to learn
why something is fast, or what sites really depend on.

We take ideas and facts from them, never code. Nothing is copied, translated or closely paraphrased into Spook: read,
write down the idea in your own words, then build it our own way from the standard. Where a browser differs from the
standard, the standard wins unless real sites need otherwise. A decision that rests on what another browser does links
to it.
