# 20. WebGL

Maps and games often choose how to draw by asking a canvas for a context once. Keep
returning `null` until ordinary pages can compile their shaders, draw and see the result.
Start with WebGL 1. WebGL 2 can share the drawing code but needs its own language
version, formats and validation rules before we offer it.

`spook-webgl` runs in software in the site process, including in headless tests.
Allocate it only for a canvas that asks. Keep the drawing buffer in GL row order for
readback and publish a snapshot in canvas order when presenting. The compositor can
handle that like any other canvas. Clear discarded buffers before reuse. Reject
uploads from images the origin may not read.

Parse GLSL ES ourselves into typed instructions that we can interpret without a
driver or executable memory. Reject unsupported constructs at compile time. Bound
source, nesting, instructions and loop iterations, and charge the whole draw for
work across all vertices and fragments. Check attribute ranges against current
buffer lengths on each draw, including indices read from element buffers. Limit
both object counts and bytes across a page, and initialize every allocation.

Only the browser may use the graphics card (see [process isolation](0015-process-isolation.md)).
Later it can accept batches of commands, independently check sizes, ownership,
shader instructions and work limits, and draw into a texture it owns. Scope names
to the sending process and context. A compromised sender must never choose a driver
handle, supply native shader code or read back another canvas.
