# Loading pages, compared with Ladybird and Helium

On a temporary boat.dev machine, from the repository root:

```sh
tools/sync.sh bx_... spook   # a machine you keep; see AGENTS.md
boat exec bx_... --detach 'cd ~/spook && sh benchmarks/run.sh > ~/run.log 2>&1'
```

Everything after `run.sh` goes to `measure.py`. A full run takes hours; `--pages wikipedia,docs --runs 5` takes minutes.
**Never run this on your own computer**: it installs browsers and changes the network.

Newest results: [scoreboard](results/2026-12-24-scoreboard.md) and [all measurements](results/2026-12-24.md) of 24 December 2026.

## Comparing

The other browsers are measured each time, so compare *Spook ÷ other* and not milliseconds: sites change and so do machines.
To see old numbers beside the new ones, put `BENCH_AGAINST=benchmarks/results/<date>.json` before `sh`.

To know what a change does, compare two builds in the same run, on a machine you keep (`tools/sync.sh`):

```sh
sh benchmarks/run.sh --browsers spook,spook@/home/user/before/target/release/spook-browser --pages wikipedia
```

Both need `--features spook-browser/replay`. Recordings stay in `~/bench/pages` on that machine, and results are added to
`~/bench/results.jsonl`: remove that file to start over.

## Scoreboard

One table with wins and losses for each page: times until the first picture, the largest one and the complete page,
processor time, memory at rest, and how much of the page looks different from Helium. With 5 runs about an hour and a half:

```sh
rm -rf ~/bench/board
sh benchmarks/run.sh --networks home --runs 5 --rest 10 --out ~/bench/board/results.jsonl --pictures ~/bench/board/pictures
python3 benchmarks/scoreboard.py ~/bench/board/results.jsonl --revision $(git rev-parse --short HEAD) \
    --save benchmarks/results/$(date +%F)-scoreboard.json > benchmarks/results/$(date +%F)-scoreboard.md
```

Memory at rest is read 10 seconds after the second visit came to rest, and the peak is that of both visits. Being ahead does not count where more than a
twentieth of what Helium shows has nothing in its place.

## Speedometer

`speedometer.py` runs [Speedometer 3.1](https://github.com/WebKit/Speedometer/tree/release/3.1) from a copy on the same
machine, which is not part of this repository. After `run.sh` has prepared the machine:

```sh
git clone --depth 1 -b release/3.1 https://github.com/WebKit/Speedometer ~/speed/s
export DISPLAY=:77 FRAMEBUFFER=/dev/shm/bench-screen/Xvfb_screen0 SPOOK=$PWD/target/release/spook-browser
sudo -E python3 benchmarks/speedometer.py check --source ~/speed/s --work ~/bench --out ~/speed/check
sudo -E python3 benchmarks/speedometer.py run --source ~/speed/s --work ~/bench --out ~/speed/run --runs 5
python3 benchmarks/speedometer.py report --out ~/speed/run
```

`check` runs each suite by itself and counts what the page contains after each step, in `steps.jsonl`, with pictures:
compare those with Helium first, as **a suite that does not do its work must not count**. `run` does not touch the
benchmark while it runs, and `WATCHED=1` tells about errors in the pages of the suites. `--suites`, `--iterations` and
`--browsers` make it shorter; `helium-interpreter` is Helium without machine code.

## Scrolling

    python3 benchmarks/scrolling.py target/release/spook-browser

compares frames with and without the graphics card, in a window with a long page
that scrolls itself.

## On a Mac

`gh workflow run mac-run.yml --ref <branch> -f script=scrolling.sh` builds the
branch on one of GitHub's Macs and runs that script from [mac/](mac). Scripts
start at the top of the repository, and what they write to `$OUT` can be
downloaded for a week. These Macs are virtual, so their times are only good for
comparisons with each other.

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
