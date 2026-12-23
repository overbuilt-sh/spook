# spook

A web engine written from scratch in Rust, and a small browser on top of it.

```sh
cargo run --release -p spook-browser -- example.com
cargo run --release -p spook-headless -- example.com page.png
cargo test
cargo run --release -p spook-engine --example bench
```

In the browser, use Cmd (Ctrl elsewhere) with `L` for the address bar, `T` and `W` for tabs, `R` to reload,
`[` and `]` for history, and `1` to `9` to switch tabs.

**Not safe for sensitive use.** There is no sandbox or process isolation yet.

## How it fits together

| Crate | Job | Uses |
|---|---|---|
| `dom` | Document tree with generational node handles | |
| `html` | Decoding, tokenizing and tree building, for HTML and XML | `dom` |
| `css` | Syntax, selectors, cascade, computed values | `dom` |
| `text` | Font matching, shaping, glyph outlines | `css` |
| `layout` | Box generation; block, inline, flex, grid and table layout | `dom`, `css`, `text` |
| `graphics` | Display lists and rasterization | `css`, `text` |
| `svg` | SVG shapes, as display list paths | `dom`, `css`, `graphics` |
| `net` | HTTP, HTTPS and file loading | |
| `js` | JavaScript engine | |
| `bindings` | Web APIs: what scripts see of a document and its browser | `dom`, `html`, `css`, `js` |
| `engine` | Pages, navigation, input, rendering: the public API | all of the above |

`apps/` may only use `engine`. Each crate lists what it does not support yet at the top of its `lib.rs`.

The browser keeps cookies and site data in the system's directory for application data, such as
`~/Library/Application Support/Spook` on macOS. `SPOOK_PROFILE` names another directory.

## Works today

HTML parsing with error recovery, XHTML, most selectors, media and feature queries, custom properties, math functions,
block and inline layout, flexbox, grid, tables, columns, floats, positioning and stacking, containment, clipping to shapes, masks, opacity,
transforms, filters, blend modes, shadows, gradients, images, SVG shapes, lists, counters and generated content, borders and rounded corners, white space,
text from right to left, word breaking and letter case, line clamping, text decorations, web fonts and system fonts with their features and colors, links, history and tabs,
scripts and modules, workers, events, forms and text input, frames, dialogs and popovers, `fetch` with CORS, streams, cookies, storage
and 2D canvas.

## Not yet

Animations and transitions, shadow trees on screen, scrolling inside boxes, vertical text.
