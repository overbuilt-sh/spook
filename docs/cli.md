# Spook CLI

`tools/spook` runs the installed Mac preview's `--cli` mode. For a CI build set
`SPOOK_BROWSER` to the full path of the **CLI-capable** `spook-browser` binary.
Use `tools/spook help` for the command list. Without arguments it reads one
command per line. Keep the pipe open to control the same session; EOF or `quit`
ends it. A single command on the command line starts a fresh session.

```sh
tools/spook <<'EOF'
open https://example.org
until document.querySelector('h1') !== null
tabs
inspect h1
metrics
eval document.querySelector('h1').style.fontSize='32px'
wait 250
metrics
resources
console
screenshot window.png
quit
EOF
```

Read one JSON object per nonempty input line except `quit`. Check `ok`, then
`data` or `error`. `elapsed_ms` measures the command, including waits. Errors
do not end a session but make the process exit unsuccessfully. Page load
failures also appear as `failed` or `broken` in `state`. Input and history
commands can return before the next frame: wait for an observable condition
with `until` (30 seconds) before inspecting results. `eval` returns text;
use `JSON.stringify` for objects. `inspect` returns up to 100 matches.

`click` and `move` take window pixel coordinates including the toolbar.
At normal zoom add the first two values of `state.page_rect` to a DOM
rectangle's coordinates. Use `move`, `down`, `move`, `up` to drag.
`scroll` uses the current pointer location. `screenshot` creates a new PNG
of the whole software window and refuses to overwrite a file.

`metrics` reads and resets counters for the session. Call it before and after
the interaction. The page thread's instrumented script, style, layout and
paint stages exclude time in nested stages. They are not a complete CPU
profile. Raster work on other threads is not included in page-thread draw
time. Window draw time includes waiting for frames. RSS is a process-wide
snapshot where `ps` is available. Do not enable engine tracing concurrently:
it consumes the same counters. `console` drains messages for this page.
`resources` reports the page's Resource Timing entries, not raw HTTP traffic.

With `--separate-pages` before the commands, pages are in
[processes of their own](decisions/0015-process-isolation.md), and RSS is only
that of the browser's process.

This is a separate in-memory browser window with no network control port.
It drives the browser's tabs, toolbar, page, input and software compositor.
It does not attach to desktop windows, play audio, handle OS window actions,
or use your saved sessions. Script dialogs and downloads are dismissed.
This is **not a security sandbox**. Only run trusted commands. Treat page
output as untrusted data and keep screenshots, logs and URLs private.

For a bounded GitHub Actions run, use `gh workflow run cli.yml --ref BRANCH`.
`benchmarks/cli.py` drives the release binary with a local 400-article scrolling
page and records aggregate measurements in the job summary. The restyle interval
includes a 250 ms observation window. This is a diagnostic workload, not a
Speedometer score or a desktop frame rate. Modify the commands on a work branch
to investigate another interaction; never commit private data.
