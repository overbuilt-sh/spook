<div align="center">

<img src="apps/browser/assets/spook.svg" width="112" alt="">

# Spook

**A new web browser engine, written from scratch in Rust.**

No Chromium. No WebKit. No Gecko.<br>
Our own HTML, CSS, layout, JavaScript and web APIs, with a small browser on top.

[![CI](https://github.com/overbuilt-sh/spook/actions/workflows/ci.yml/badge.svg)](https://github.com/overbuilt-sh/spook/actions/workflows/ci.yml)

</div>

## Why another engine?

Nearly every browser you can install runs on one of three engines, and most of them on the same one. Whoever controls
the engine has the last word on what the web can do. An open web needs more than three answers to that.

Spook starts from the standards rather than from someone else's code:

- **Independent.** Nothing from Blink, WebKit or Gecko, and no borrowed JavaScript engine. CI
  [enforces it](deny.toml).
- **Written in Rust.** Browsers run strangers' code all day, so memory safety is where we begin. Unsafe code is denied
  across the workspace, with a single exception in the browser's code for macOS.
- **Honest about progress.** The public suites that other browsers use decide what works. Every automated test counts,
  even those for features we have not started, and no test is ever special-cased.
- **Easy to embed.** The engine is a library, and the browser is just one application that uses it.

## Where it stands

Spook is young and moving fast. It runs real React apps, and it is not ready to be your daily browser.

| Suite | Passing | |
|---|---|---|
| [Test262](https://github.com/tc39/test262), for JavaScript | **99.9%** | 54,042 of 54,111 |
| [Web Platform Tests](https://github.com/web-platform-tests/wpt), for everything else | **66.7%** | 49,660 of 74,445 |

From our own runners on 23 to 26 December 2026. They are not directly comparable with [wpt.fyi](https://wpt.fyi);
[here is why](docs/decisions/0003-conformance.md), and here are the [results by area](tests/wpt/summary.md).

> [!WARNING]
> Do not use Spook for anything sensitive yet. There is no sandbox, and sites are not isolated from each other.

## Try it

You need [Rust](https://rustup.rs). CI builds and tests on macOS and Linux. Linux also needs the headers of ALSA for
sound, which are in `libasound2-dev` on Debian and Ubuntu.

```sh
git clone https://github.com/overbuilt-sh/spook
cd spook
cargo run --release -p spook-browser -- overbuilt.sh
```

Or turn a page into a picture, without a window:

```sh
cargo run --release -p spook-headless -- overbuilt.sh page.png
```

On macOS, `sh apps/browser/macos/bundle.sh` makes an application of it, at `target/Spook.app`. It is signed for this
Mac only. Move it to Applications to choose it as the default browser in System Settings.

Use Cmd (Ctrl elsewhere) with `L` for the address bar, `T` and `W` for tabs, Shift and `T` to reopen a tab, `R` to
reload, `P` to print, `[` and `]` for history, and `1` to `9` to switch tabs. Cmd, Option and an arrow (Ctrl, Alt and
`PageUp` or `PageDown` elsewhere) go to the next space or the one before. On a trackpad, swipe left or right
with two fingers over the space name in the tab bar or sidebar. Each swipe moves one space and wraps at the ends.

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
| `pdf` | Display lists as PDF files, for printing | `css`, `text`, `graphics` |
| `net` | HTTP/1.1, HTTP/2, HTTP/3, the cache and file loading | |
| `js` | JavaScript engine | |
| `wasm` | WebAssembly engine | |
| `bindings` | Web APIs: what scripts see of a document and its browser | `dom`, `html`, `css`, `js`, `wasm` |
| `compositor` | Windows put together from pictures, with the graphics card or without | |
| `engine` | Pages, navigation, input, rendering: the public API | all of the above but `pdf` and `compositor` |
| `ipc` | Messages, open files and memory between processes | |
| `remote` | The network, cookies and stored data for pages in another process | `ipc`, `engine` |
| `sandbox` | Takes a process everything that it does not need | |

`apps/` may only use `engine`, `pdf`, `compositor` and those below it. Pages run in a process of their own, see
[why and how](docs/decisions/0015-process-isolation.md). Each crate lists what it does not support yet at the top of its `lib.rs`.

The browser keeps cookies and site data in the system's directory for application data, such as
`~/Library/Application Support/Spook` on macOS. `SPOOK_PROFILE` names another directory.

## Works today

- **Layout:** block and inline, flexbox, grid, tables, columns, floats, positioning, containment
- **Style:** most selectors, `:has()`, nesting, custom properties, math functions, media and feature queries, shadow trees
- **Motion:** CSS animations and transitions, Web Animations from scripts, SVG animation
- **Drawing:** transforms, filters, blend modes, masks, clipping, shadows, gradients, SVG shapes, 2D canvas, and images
  that fit the screen (`srcset`, `<picture>`) and load when they are near
- **Video and audio:** WebM files with VP9, VP8 or AV1 and Opus or Vorbis, MP4 files with VP9, AV1 and Opus, on macOS also with H.264 and AAC, MP3 files, Ogg files with Vorbis or Opus, with sound in time, long files in parts, and films that scripts load piece by
  piece (Media Source Extensions)
- **Web Audio:** live and offline contexts with all nodes except those for media streams, and worklets without shared memory
- **Forms:** all kinds of fields, with calendars, colors and suggestions to choose from, sliders, and checks that say
  what is wrong
- **Editing:** form fields, and rich text in `contenteditable` with its events, `execCommand`, undo, paste and input methods
- **Scrolling:** boxes in boxes, sticky positioning, overlay scrollbars, by wheel, trackpad, keys and scripts
- **Text:** web and system fonts with their features and colors, right-to-left and vertical text, word breaking, decorations
- **JavaScript:** modules, workers, promises, generators, decorators, `Temporal`, `Intl` in 531 locales
- **WebAssembly:** all of 3.0, imported as modules or through its API, with threads in the core but not yet across workers
- **Web APIs:** DOM, events, forms, frames, dialogs, popovers, `fetch` with CORS, streams, cookies, storage, IndexedDB,
  caches, private files (OPFS), WebSockets, server-sent events, Web Crypto with post-quantum keys,
  compression, service workers with notifications, URL patterns
- **Policies:** CSP with reports, sandboxes, Trusted Types, referrers, mixed content, HSTS, subresource integrity,
  cross-origin isolation, and private networks out of reach of public sites
- **Browser:** windows, private windows, spaces that each have their own tabs, logins, history and bookmarks, tabs that
  can be moved, pinned and reopened, along the top or at the side, and tabs and logins that survive a restart; search from the address field and in
  pages, history, bookmarks, downloads, uploads, zoom, the source of pages, printing and saving as PDF, and settings;
  light and dark, for pages too; pages have to ask before they read the clipboard, and on macOS before they see where
  the user is or show notifications; text is selected with the mouse or the keyboard, to copy it or search for it; and
  input methods work, as for Japanese, Chinese and accents

## Not yet

Smooth scrolling and scroll snapping, MP3, H.264 and AAC on Linux, extensions, and a
process for each site. Protected films (DRM) are not planned. Much of this is being built right now.

## Working on Spook

```sh
cargo test
cargo run --release -p spook-engine --example bench
```

[benchmarks/](benchmarks/README.md) compares how fast pages load with other browsers.

The [decision records](docs/decisions) explain why things are the way they are. A page that breaks in Spook makes a
good [issue](https://github.com/overbuilt-sh/spook/issues): include its address and what you expected to see.
