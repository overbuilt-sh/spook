# 24. Style sheets in the body

Status: proposed, nothing is built. What a `<link rel=stylesheet>` inside `<body>` holds up differs between browsers.
As of 31 December 2026:

- **The standard** lets it hold up scripts of the parser that come after it, but neither the parser nor the first
  frame: only what comes before `<body>` can
  [block rendering](https://html.spec.whatwg.org/multipage/dom.html#block-rendering), and `blocking=render` does not
  change that. Having the parser wait is [under discussion](https://github.com/whatwg/html/issues/1349).
- **Chrome** stops the parser at such a link until the sheet is there, and shows what comes before it. **Firefox** goes
  on and shows what follows without the sheet. **Safari** does not stop the parser either; a first try to do so made
  its benchmarks slower, perhaps because it also waited for sheets in the head.
- **Spook** follows the standard for scripts and the parser. Before a page is first seen, the page before it stays for a
  limited time while any sheet loads, wherever that is. Later, content that follows such a link can show without its
  style and then change.

## The safest way

Do what Chrome does, and only that: treat the link like a script that the parser waits for, at the place in `parse()`
that already stops for those. Nothing in the tree builder changes, and what is there goes on being laid out and shown.
Holding back only the painting of what follows would be worse: scripts would measure boxes that nobody sees.

- Only links that the parser made count, inside `<body>`, whose media fit and which are loading. Never those of scripts,
  `innerHTML`, `alternate` or `disabled` ones, or sheets in the head.
- The parser goes on when the sheet is there, fails, is removed or turned off, when its media no longer fit, and after a
  few seconds in any case. A server that never answers must not keep the rest of a page away.
- `look_ahead` has to run while it waits, as for scripts, or else pages load one thing after the other.
- `DOMContentLoaded` comes later on such pages. That is the main risk, and the reason to wait until the standard has
  decided or a real page needs it.

## Tests that it needs

- Content before the link shows while the sheet loads, and content after it is not in the document until then.
- Each way to go on from above, also in a tab that is hidden and in a frame.
- Links in the head, of scripts, and with other media do not stop the parser.
- What follows the link is asked for before the sheet arrives.
- `document.write()` of such a link, `document.close()`, `stop()`, and leaving the page while it waits.
- `DOMContentLoaded` and `load` come once and in order; scripts after the link still see its styles.
- The tests of the Web Platform for `html/semantics/document-metadata/the-link-element` and `resource-timing`, before
  and after.
