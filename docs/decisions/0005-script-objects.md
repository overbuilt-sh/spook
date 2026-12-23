# 5. Objects that scripts see

Nodes live in the document's arena (`spook-dom`), JavaScript objects in the runtime's heap (`spook-js`).
`spook-bindings` connects them. The question is who keeps what alive.

## Nodes and their objects

A node gets an object the first time a script asks for it. As long as anything can reach the node, that object stays
the same, with everything a script put on it. So:

- **A tree lives as a whole.** From one node a script can get to every other in its tree, through shadow roots and
  template contents as well. The collector therefore marks the objects of a whole tree once it finds one of them.
  Documents that a window shows are always marked.
- **Nothing refers to script values behind the collector's back.** Listeners, cached objects and callbacks are in data
  that belongs to a JavaScript object or to the page's `World`, and both are traced. A listener that refers to its own
  element is an ordinary cycle, which the collector sees and frees.
- **Loose trees go with their last object.** After a collection, trees that nothing marked are removed from the arena.
  An algorithm may be holding a node it has just made, so a tree only goes when two collections in a row found no use
  for it, and longer algorithms can name nodes they need.
- **Watchers stay while they have something to watch.** Media query lists stay while they have listeners, resize and
  intersection observers while one of their targets is in the document.

We decided against reference counts between the two sides, as they cannot free cycles, and against keeping nodes in
the JavaScript heap, as pages without scripts should not need a runtime.

## Windows inside of windows

All windows of a page share one runtime, one `World` and one arena, as scripts of the same origin use each other's
objects freely. Each window has its own realm, document, parser, tasks and requests, and the engine has a view for it.

- **A `Navigable` is the place, a `Window` what is shown there.** The place stays when it goes to another document. The
  old window closes: its tasks and requests are dropped, and the rest lives as long as a script can reach it.
- **Another origin only gets a proxy.** The few members that the specification allows are in `html/cross_origin.rs`;
  everything else throws there. No function may hand out a window's real object without asking for the origin, which
  is what `Navigable::value` does.
- **No separate processes.** Pages of other origins are kept apart by these checks and by safe Rust, not by the
  system. That is weaker than what big browsers do, and may change.

## Interfaces are tables

Every interface is a constant table of its members, written like the specification's IDL. One installer makes the
prototypes from it, with the property descriptors, brand checks and argument counts that Web IDL asks for. An
implementation is a plain function that gets the runtime, the world and the arguments.

## The engine's side

The engine implements the `Embedder` trait: loading, layout, navigation, storage. It must not call back into scripts
from there, so scripts only run when the engine gives them a turn. Every turn has a time limit, after which the script
is stopped; waiting for a synchronous request has a limit of its own. A page that needed stopping five times gets no more turns.
