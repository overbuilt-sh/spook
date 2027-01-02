# 16. A compiler from JavaScript to machine code

Other browsers turn scripts that run often into machine code. We interpret all of them. This says what a compiler would
take and what it would give. **Nothing of it is built, and it is not decided.** The advice is at the end.

## What it would give

Milliseconds in Node 24 for the programs of `cargo run --release -p spook-js --example bench`, on a boat.dev machine in
December 2026. V8 can be told to only interpret, to only use its quick compiler, or to do everything.

| | Interpreter | Quick compiler | Everything |
| --- | --- | --- | --- |
| allocation | 20.6 | 15.5 | 9.8 |
| arrays | 4.0 | 3.1 | 1.4 |
| calls | 25.9 | 20.2 | 16.6 |
| classes | 5.7 | 3.4 | 0.39 |
| closures | 4.6 | 3.2 | 1.1 |
| components | 9.5 | 7.8 | 5.6 |
| iteration | 5.8 | 4.9 | 2.3 |
| json | 3.7 | 3.9 | 3.9 |
| loading | 13.2 | 14.9 | 15.5 |
| maps | 1.9 | 1.5 | 0.7 |
| numbers | 7.0 | 5.8 | 0.44 |
| promises | 1.9 | 1.4 | 0.8 |
| properties | 8.8 | 7.8 | 0.49 |
| regexps | 2.3 | 1.3 | 1.1 |
| strings | 1.9 | 1.6 | 0.55 |

- **A quick compiler**, which translates operation by operation, makes most programs 1.1 to 1.8 times as fast. It saves
  finding out what to do next, but not the work itself: looking up shapes, making objects, calling.
- **A compiler that optimizes** is what makes others 1.6 to 18 times as fast. It assumes that types stay what they were,
  and has to be able to go back to the interpreter in the middle of a function when they do not.
- **Loading gets slower**, as code that runs once is not worth compiling. Of the pages we measure, scripts that run are
  20 to 40% of the time until they are loaded, and much of that is making objects and strings, which a compiler does
  not change. A quick compiler would make loading a page a few percent faster at best.

So it is for games, editors, maps and other pages that compute for long, and not for loading.

## Which code generator

| | For | Against |
| --- | --- | --- |
| [Cranelift](https://cranelift.dev) | Used in production by Wasmtime, fuzzed, for ARM and x86, Apache 2.0. Its [own numbers](https://github.com/bytecodealliance/wasmtime/tree/main/cranelift) put its code for WebAssembly close to that of V8 | Slower to compile than a quick compiler has to be. Each month a new version with changes, which needs a recent Rust: 0.139 wants 1.98 |
| Our own templates | Compiles very quickly, small | Two sets of instructions to encode by hand, for ARM and x86, and no optimization |
| LLVM | The fastest code | Far too slow to compile while a page waits, very large, in C++ |

Cranelift is not a part of a browser engine, so [our rules](0001-dependencies.md) allow it. It would serve
[WebAssembly](0008-webassembly.md) as well, where it gains far more: types are known there, and nothing has to be
assumed. That is the place to begin.

## How it would fit

- The register code in `crates/js/src/compiler/lower.rs` is a good start. Operands have places in the frame, jumps are
  resolved, and values take eight bytes. Compiled code can use the same frames, so that functions change over one at a
  time and the collector finds everything where it is now.
- What is rare already leaves the main loop. Compiled code would do the same: call back into the interpreter for
  all that is not a number, a known shape or a plain call.
- Caches of properties stay where they are, beside the code. An optimizing compiler would read them to learn types.
- Counters at the start of functions and at jumps back find what is worth compiling. The same places ask whether to go
  on, so a page can still be stopped. Recursion has to check the native stack, which it does not use today.
- Going back to the interpreter in the middle of a function is the hard part of optimizing, and where other browsers
  had many of their worst holes.

## Unsafe code

`unsafe_code = "deny"` cannot stay for this. Running generated memory is unsafe, and so is everything that the code does:
it reads and writes the heap by address. Our heap consists of vectors that move when they grow, behind handles with
generations. Either compiled code calls Rust for each access, which gives most of the gain away, or it knows how these are
laid out, and their layout becomes a promise that no compiler checks.

It would have to live in a crate of its own with the only exception, and with tests that run every program both ways and
compare, and a fuzzer that does this all the time.

## Memory that can be run

- **macOS** never lets a thread write to memory and run it at once on Apple silicon, for any application.
  [Apple's way](https://developer.apple.com/documentation/apple-silicon/porting-just-in-time-compilers-to-apple-silicon) is
  one region made with `MAP_JIT`, which is made writable for one thread at a time, and clearing the instruction cache
  after writing.
- **Signing.** `apps/browser/macos/bundle.sh` signs without the hardened runtime, so it would work today without any
  change. To give Spook to others, it has to be notarized, and that requires the hardened runtime. Then it needs the
  entitlement `com.apple.security.cs.allow-jit`. Without it, `MAP_JIT` fails.
- `cranelift-jit` protects whole pages after writing them and keeps the memory until the end of the program. Pages come
  and go, so we would take only the code from Cranelift and manage the memory ourselves.
- **Linux and Windows** allow it, unless a sandbox forbids it, as ours is meant to.

## Security

A mistake in the interpreter is a wrong answer or a panic, as it is safe Rust. A mistake in a compiler gives a page the
process: all of its memory, and with one process for all sites, everything of every site.

[Our plan for processes](0015-process-isolation.md) counts on the opposite. It forbids memory that can be run in the
processes of pages, which other browsers cannot. A compiler gives that up, so it has to come after the sandbox and
after sites have their own processes, and there should be a setting to do without, like the Lockdown Mode of Safari.

A page with a frame of another site stays without compiled code. Such a frame is in the process of the page, so a mistake
in the compiler would give it everything of the site around it, and the other way round. The browser lets a frame in, so
it knows when a process gets its first one. From then on that process only interprets, also in its other tabs, until it
ends. This is so until frames of other sites have processes of their own.

## Parsing on other threads

We tried to parse scripts on other threads from when they have arrived until they run, and in eight visits each on
recorded pages the median time until a first visit was complete fell by 4% on YouTube and GitHub and not at all on BBC,
while visits with the same build differed by far more. We dropped it, as that is not worth syntax trees that can go from
one thread to another.

## Advice

1. **Not now.** The interpreter is not as fast as V8's yet, and what is missing are not instructions but objects, strings,
   calls and compiling. That helps loading, all pages, and any compiler later.
2. **Then processes and the sandbox**, as planned.
3. **Then WebAssembly with Cranelift**, which gains the most with the fewest assumptions, and shows whether memory,
   signing and fuzzing work.
4. **Then JavaScript**, and directly one that optimizes for numbers and known shapes, in a crate of its own. A quick compiler
   alone is not worth giving up safe code.

What has to be decided: whether Spook gives up having no generated code at all, which is something that no other
browser can say of itself, for pages that compute much.
