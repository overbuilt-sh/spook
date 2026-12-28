# 3. Conformance

Three public test suites decide what Spook supports:

| Suite | Covers |
|---|---|
| [Web Platform Tests](https://github.com/web-platform-tests/wpt) | HTML, CSS, DOM and web APIs |
| [Test262](https://github.com/tc39/test262) | JavaScript |
| [WebAssembly spec tests](https://github.com/WebAssembly/spec/tree/main/test) | WebAssembly |

The goal is to pass them. No browser passes all of Web Platform Tests, so what we hold ourselves to is:

- The headline number counts every automated test. Skipped tests, tests that need something we lack, and pages
  that draw nothing are not passes.
- A test that passed must keep passing. The list of passing tests is kept in the repository to check this.
- Suites are pinned to a revision, so numbers can be compared. They are never copied into the repository.
- Full runs happen on temporary boat.dev machines: see `tests/wpt/run.sh`. The WebAssembly tests only take seconds:
  `sh tests/wasm/run.sh` gets and runs them anywhere.

Reference tests compare a page with its reference, so ignoring a feature in both can pass by accident: the first
baseline has 264 WOFF2 passes without any support for web fonts. We count these, as WPT itself does, but a pass rate
in an area we have not built means nothing. Such tests may also stop passing once work on the area begins. That is the
one good reason to accept a lost pass, and the commit should say so.

## Where we are aiming

Being first on [wpt.fyi](https://wpt.fyi/results/?label=experimental&label=master&aligned). Share of 130,238 test files
passed completely, from the published runs of 18 to 23 December 2026:

| Chrome | Edge | Firefox | Safari | Ladybird | Servo | Flow |
|---|---|---|---|---|---|---|
| 93.2% | 92.9% | 85.4% | 84.1% | 82.7% | 71.6% | 59.3% |

- `third_party`, which is where WPT keeps its copy of Test262, is 41% of all files. CSS is 29% and HTML 9%.
- Our own numbers count the pages and variants that WPT generates from a file one by one, as wpt.fyi does, and a script
  test only passes if all of its subtests do. They are still not comparable: `tests/wpt/run.sh` leaves out
  `third_party`, and tests are judged by a runner of our own. Tests for HTTPS use a certificate made for the run, the
  only one that runner trusts. Comparing needs WPT's own runner to drive Spook.
- Tests that need a user get real mouse, wheel and keyboard input from the runner. Those that need touch, a pen or a
  choice of files fail.
- We get there by implementing the standards. Recognizing a test and treating it specially is never acceptable.
