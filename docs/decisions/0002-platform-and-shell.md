# 2. Platforms and the browser window

The engine draws into a pixel buffer and knows nothing about windows, so it is portable by construction. CI
runs on Linux and macOS.

The browser must be cross-platform, so it is not written in Swift. It is a `winit` window, and its interface is
HTML drawn by the engine. Each part of the interface is a page of its own without scripts or an address, and it
shares nothing with web pages: neither the thread, nor cookies, nor pictures. So sites cannot reach it, and only the
parts that change are drawn again.

All web pages run on one thread, away from the window. The window sends orders and gets news, frames included. A page
that takes long or breaks the engine cannot stop the interface or other tabs from being shown. This is not a sandbox;
that needs processes.

A C API waits too: every host we have is written in Rust.
