# 8. WebAssembly

The engine is ours, like the rest: `crates/wasm` decodes, validates and runs modules, and knows nothing about
JavaScript. `crates/bindings/src/wasm` makes the `WebAssembly` namespace on top of it.

## An interpreter first

There is no unsafe code in the engine, and so no machine code that it makes and jumps to. What we do to be fast without:

- Validation and compilation are one pass. The result is an internal code whose operations name the slots of the
  function's frame that they read and write. Most of what WebAssembly does with its operand stack disappears.
- All operations take 8 bytes. Small constants are part of them, and so are comparisons in branches. What often comes
  together is one operation: adding a shifted index, or a product.
  Merging the step and the test at the end of loops as well made programs slower.
- The loop that runs them has the first memory at hand and leaves only for what is rare: another instance, a call to
  the host, larger operations. Rust checks the bounds of slots away where it can, since every frame is seen through a
  window of 65,536 slots, which is what 16 bits can name.

## The engine never calls the host

`Store::call` returns an `Outcome`: done, a trap, or something to do first, such as calling a function of the host. The
host does that and tells the store to go on. This has three effects:

- Nothing of the store is borrowed while a script runs, so scripts can call back in, grow memory or drop an instance.
- Waiting for a promise is cheap. `Store::suspend` takes the frames of a call off the stack, and `Store::restore` puts
  them back, wherever the stack then ends. `WebAssembly.promising` needs no second stack or thread.
- Calls between two modules stay in the engine. The host's stack does not grow with them.

## One garbage collection for two heaps

A script can hold an instance whose table holds a function of the script that holds the instance. Reference counts, or
handles from one heap into the other, would never free that. So there is only one collection, and JavaScript's leads:

- While it marks, every object for something in the store passes the marking on to the store. The store reports the
  values of scripts it reaches, and those are marked in turn. What nothing marked is then swept on both sides.
- Slots do not say whether they hold a reference. References have a pattern in their upper half that is rare in
  numbers, and the collector believes what looks like one. A number can so keep garbage alive for a while, but never
  do harm: references are checked when they are used, and nothing moves.
- When the store has allocated much, it stops with `Outcome::Collect`, at a point where everything is in slots.

## Limits

Modules may have what [all browsers agreed on](https://webassembly.github.io/spec/js-api/#limits). Beyond that, a page
gets 4 GiB for its memories and tables, 1 GiB for an array, 40,000 calls within each other and a stack of 8 MiB.
Running code asks the host now and then whether to go on, so a page can always be stopped.

## What is in and what is not

All of WebAssembly 3.0, with threads, the older exceptions that browsers keep, wide arithmetic, string builtins, type
reflection, modules in `import` and waiting for promises. `sh tests/wasm/run.sh` runs the official tests at a pinned
revision.

- A shared memory cannot be sent to a worker yet, like any shared buffer: pages are not isolated by origin, which
  browsers ask for first. When they are, the store can hold the lock of a shared memory while its code runs, and let go
  at atomic operations, calls to the host and interruptions. Threads then take turns. Running at the same time needs
  memory made of atomics, whose cost for modules without threads has to be measured.
- A module that mixes the older exceptions with the new ones is refused.
- Custom descriptors are not in, as they are still a proposal.

## A compiler later

Compilers in other browsers are many times faster than any interpreter. One can be added without
changing what is above it:

- The internal code is a good start. Operands are in named slots, jumps are resolved, and types were checked. A first
  compiler could translate operation by operation, keep slots in memory, and already avoid most of the cost, which is
  finding out what to do next.
- Functions can change over one at a time, as frames have the same layout for both. Compiled code would return to the
  loop for anything rare, just as the loop returns to the host now. That also keeps suspending and collecting as is.
- It has to live in a crate of its own, the only one here that may use unsafe code and executable memory, and needs a
  review of its own. Before that, pages should run in separate processes with fewer rights, as a mistake in a compiler
  gives a page the process.
- Bounds checks can stay comparisons at first. Reserving 8 GiB of addresses for each memory to have the hardware check
  is a later step.

## Speed

Milliseconds for the programs of `cargo run --release -p spook-wasm --example bench`, on a boat.dev machine with an AMD
EPYC processor in December 2026. The others are V8's compilers in Node 24: the quick one, and both together. Each is the best
of many runs that took turns, as such machines are not always equally fast.

| | Spook | V8, quick | V8 |
| --- | --- | --- | --- |
| calls | 109 | 34 | 11 |
| integers | 344 | 66 | 38 |
| sieve | 134 | 18 | 11 |
| matrix | 107 | 21 | 5 |
| mandelbrot | 59 | 15 | 8 |
| indirect | 289 | 72 | 19 |
| vectors | 130 | 10 | 3 |
| trees | 96 | 27 | 25 |
