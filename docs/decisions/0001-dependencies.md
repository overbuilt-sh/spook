# 1. Dependencies

We write what makes this a browser engine: HTML, DOM, CSS, layout, JavaScript, web APIs, the security model
and the embedding API. Open source packages are welcome for everything around that.

Not allowed:

- Anything that is not open source.
- Any part of an existing browser engine: Blink, WebKit, Gecko, or Servo's parser, style and selector crates,
  and any existing JavaScript engine.

General-purpose libraries are fine even if a browser also uses them. Two worth knowing about are `tiny-skia`,
a Rust port of part of Skia, and `url`, which the Servo project maintains.

`deny.toml` enforces this in CI.
