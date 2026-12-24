# Loading pages, compared with Ladybird and Helium

On a temporary boat.dev machine, from the repository root:

```sh
boat run --no-env --type default --push . 'sh benchmarks/run.sh' > run.log
```

Everything after `run.sh` goes to `measure.py`. A full run takes hours; `--pages wikipedia,docs --runs 5` takes minutes.
**Never run this on your own computer**: it installs browsers and changes the network.

Newest results: [24 December 2026](results/2026-12-24.md).

## Comparing

The other browsers are measured each time, so compare *Spook ÷ other* and not milliseconds: sites change and so do machines.
To see old numbers beside the new ones, put `BENCH_AGAINST=benchmarks/results/<date>.json` before `sh`.

To know what a change does, compare two builds in the same run, on a machine you keep (`boat new`, `boat push`):

```sh
sh benchmarks/run.sh --browsers spook,spook@/home/user/before/target/release/spook-browser --pages wikipedia
```

Both need `--features spook-browser/replay`. Recordings stay in `~/bench/pages` on that machine, and results are added to
`~/bench/results.jsonl`: remove that file to start over.

## How it works

- `replay/` is a server that answers for every host, with a certificate authority that only the browsers on that machine
  trust. The first time, it gets the pages in `pages.txt` from the real servers, for each of the browsers. After that it
  plays them back: same headers, HTTP/2 or HTTP/1.1 and the compression that the site used, or gzip for browsers that do
  not take that. The recordings are other people's work, so they are **never committed**.
- The browsers run in a network namespace in which there is only that server. `home` has a 30 ms round trip, 50 Mbit/s
  down and 10 up; `none` shows what is the browser's own work.
- `measure.py` types an address into a real window on a virtual screen, once with a new profile (cold) and again after an
  empty page (warm). It reads the screen from the outside about every 5 ms, which is the same for all of them. All pages
  get an area of 1280 by 800, all drawing is done by the processor, and content blockers are off.
- *First paint*: anything of the page shows. *Largest paint*: the change that brought most of the final picture. *Looks
  complete*: from here on, 98% of what the load changed looks as it does in the end. *Processor time*: of all processes,
  until nothing happens anymore. *Peak memory*: of all processes, shared memory once, without cached files.

## What it cannot tell

- Real servers take time to answer. Ours does not, so real loads are longer, by the same time for everybody.
- HTTP/3 is not offered to anybody.
- Only what is in the window counts. Something missing further down does not show.
- **Doing less is not being faster.** `report.py` says "not comparable" when more than a tenth of what Helium shows has
  nothing in its place in Spook. That does not notice everything: look at the pictures in `~/bench/pictures` before you
  claim anything.

## Single calls into the DOM

`calls/calls.html` calls one thing at a time, from `createElement` to `getComputedStyle`, in any browser. On a Linux
machine with `perf`:

```sh
cargo build --release -p spook-engine --example calls
python3 benchmarks/calls/measure.py target/release/examples/calls --helium /opt/helium/helium
```

It writes a table of nanoseconds per call for each browser, without those of an empty loop, and of instructions for
Spook. Compare builds of Spook by their instructions, as those hardly depend on what else the machine does. To see
where they go: `perf record target/release/examples/calls benchmarks/calls/calls.html 'createElement' 300000`.

A call that is cheap here can still make later work expensive: *write style, read offsetWidth* is there for that.
