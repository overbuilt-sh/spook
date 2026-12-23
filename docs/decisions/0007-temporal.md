# 7. Temporal

`Temporal` is a large part of ECMAScript: eight kinds of objects, calendars, time zones and exact arithmetic. It shares
its hardest parts with `Intl`, which we already have.

## Why it is ours

[temporal_rs](https://github.com/boa-dev/temporal) implements the same specification, is written in Rust and has a
licence we accept. We looked at it in December 2026 and did not take it:

- Version 1.0.0 is deprecated in favour of the crate `temporal`, which needs Rust 1.95 and `icu_calendar` 2.4. We
  promise Rust 1.89, and [stay on ICU4X 2.2](0006-intl.md) for Unicode 17.
- It would bring a second reader for the rules of time zones. `Date`, `Intl` and `Temporal` have to agree on them.

If we move to a newer ICU4X, this is worth another look, though there is little left to gain.

## How it is made

- `src/temporal` has the arithmetic, without anything of JavaScript in it. Moments and lengths of time are whole
  nanoseconds in 128 bits, so nothing is rounded that the specification does not round.
- `src/builtins/temporal` has the objects. They read what scripts give them, in the order that scripts can observe, and
  turn errors into exceptions.
- Calendars come from `icu_calendar`, and the rules of time zones from the reader in `src/intl`, which can now also
  search for the next and the previous change of an offset.
- `DateTimeFormat` makes a format for each kind of object when it first gets one.

## What it costs

`Temporal` has more than 200 functions, for which each realm, and so each frame, would need 0.3 MB. It is therefore only
made when something first reads the global variable. Until then its slot is empty, like that of the `prototype` of a
function that was not used as a constructor. The binary grows by 0.4 MB.
