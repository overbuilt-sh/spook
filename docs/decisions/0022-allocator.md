# 22. The allocator

Memory that a page gave back stayed with our process: 20 seconds after closing YouTube, Spook held 330 to 413 MB on
Linux with 91 in use. glibc only returns what lies at the end of its heap, and nothing in Spook asked for more.

## What we use

On Linux, [jemalloc](https://github.com/jemalloc/jemalloc) 5.4 through
[tikv-jemallocator](https://github.com/tikv/jemallocator) 0.8, for `spook-browser` and `spook-headless`. The crate is
under the MIT or Apache 2.0 licence, and jemalloc itself under the 2-clause BSD licence. It is a general library and no
part of a browser engine, though Firefox has a fork of it. We need no `unsafe` code for it.

A thread of its own returns memory that was not used for a second, which `.cargo/config.toml` sets. It sleeps when
there is nothing to return.

It costs 0.9 MB of program size (1.3%) and 14 seconds in the first build, as it is written in C.

## Measured on Linux

MB held 20 seconds after closing a page, two runs each, and Speedometer 3.1 as the mean of six runs in turns, on
24 December 2026:

| | In use | glibc | mimalloc 3.3 | jemalloc |
|---|---|---|---|---|
| YouTube | 91 | 330, 413 | 232, 232 | 114, 114 |
| React's documentation | 18 | 187, 181 | 247, 252 | 35, 34 |
| Wikipedia, a long article | 61 | 243, 261 | 295, 298 | 73, 73 |
| Speedometer, score | | 3.96 | 5.05 | 5.39 |
| Speedometer, processor time | | 52.7 s | 40.0 s | 37.8 s |

glibc returns much of it when asked with `malloc_trim` (158 to 184 MB are left of YouTube), but that is `unsafe`, a
pause of 10 to 26 ms, and no faster otherwise.

## Open: macOS

Programs for macOS keep the system's allocator for now. On GitHub's Mac, as footprint in MB, two runs each, and
Speedometer as the mean of three:

| | In use | Apple | mimalloc 3.3 | jemalloc |
|---|---|---|---|---|
| YouTube open | 396 to 408 | 513, 512 | 508, 477 | 392, 404 |
| 20 s after closing it | 107 | 154, 471 | 259, 239 | 262, 257 |
| The same, once asked to return memory | 107 | 154, 471 | 211, 204 | 144, 150 |
| At most during Speedometer | | 614 | 514 | 376 |
| Speedometer, score | | 4.94 | 4.99 | 4.87 |

- jemalloc needs less there too, but is no faster.
- It has no thread for returning memory on macOS, so something has to ask it, and the crates only offer that as
  `unsafe`. Asking Apple's allocator (`malloc_zone_pressure_relief`) changed nothing.
- Without asking, jemalloc can return everything at once when it is freed (`dirty_decay_ms:0`). What that costs in
  speed is being measured. If it is little, macOS gets jemalloc as well.
