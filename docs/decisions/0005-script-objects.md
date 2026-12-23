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

## Interfaces are tables

Every interface is a constant table of its members, written like the specification's IDL. One installer makes the
prototypes from it, with the property descriptors, brand checks and argument counts that Web IDL asks for. An
implementation is a plain function that gets the runtime, the world and the arguments.

## The engine's side

The engine implements the `Embedder` trait: loading, layout, navigation, storage. It must not call back into scripts
from there, so scripts only run when the engine gives them a turn. Every turn has a time limit, after which the script
is stopped; waiting for a synchronous request has a limit of its own. A page that needed stopping five times gets no more turns.
