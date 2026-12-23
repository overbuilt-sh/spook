# 2. Platforms and the browser window

The engine draws into a pixel buffer and knows nothing about windows, so it is portable by construction. CI
runs on Linux and macOS.

The browser must be cross-platform, so it is not written in Swift. For now it is a plain `winit` window whose
toolbar is HTML drawn by the engine. The real interface, in the style of Rex, needs a UI toolkit (GPUI is one
candidate). That choice waits until the engine is further along.

A C API waits too: every host we have is written in Rust.
