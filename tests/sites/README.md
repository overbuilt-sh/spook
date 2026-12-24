# Visiting real sites

Opens the sites in `sites.txt` in Helium and in Spook with fresh profiles, does the same in both, and says what differs.
Only on a Linux machine that is not your own, from the repository root:

```sh
sudo apt-get install xvfb openbox python3-pil python3-numpy python3-websocket python3-xlib
cargo build --release -p spook-engine --example visit
export HELIUM=/path/to/helium
sh tests/sites/run.sh visit.py --sites wikipedia,github --out ~/visits
```

- `~/visits/report.md` has the differences: errors and failed requests that only Spook has, missing text, broken pictures,
  things that cannot be clicked, clicks that do nothing.
- `~/visits/<site>/both.jpg` has pictures of every step, Helium on the left. **Look at them**: the report does not see
  what looks wrong.
- `--again` repeats only Spook's part after a fix, and `--url` takes any address.

`film.py` films both browsers in real windows while a page loads and while the wheel turns, for animations. It needs
`cargo build --release -p spook-browser`:

```sh
sh tests/sites/run.sh film.py https://overbuilt.sh --out ~/films
```

## Manners

These are other people's servers. A visit does what an ordinary visitor would: it opens a page, scrolls, opens a menu,
types a word into the search field without sending it, and follows a link. It never signs in, sends a form or buys, and
refuses cookies where a button offers that. If a site asks whether we are a robot, or blocks us, that is the
answer: write it down and go on. Visit few sites, seldom, and one at a time.

Pictures and texts of sites are not ours. **Never commit them.**

## What it cannot tell

- Sites change between two visits: news, ads, tests of new designs. Look before you believe a difference.
- Sites may treat the two browsers differently, by their name or by where the machine is.
- Everything is drawn by the processor, so `film.py` shows which browser is smoother, not how smooth either is on a
  computer with a graphics card.
