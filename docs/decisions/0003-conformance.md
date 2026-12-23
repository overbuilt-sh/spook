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
- Full runs happen on temporary boat.dev machines: see `tests/wpt/run.sh`.
