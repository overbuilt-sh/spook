# 23. Web Audio

[Web Audio](https://webaudio.github.io/web-audio-api/) lets pages make sound from a graph of nodes. We render it with
code of our own and no new dependencies.

## Parts

- **`spook-webaudio`** holds the graph, the parameters and what each node does. It knows no scripts, threads or sound
  cards, and renders one quantum at a time, of 128 frames unless a page asks for another size.
- **`webaudio` in `spook-bindings`** has the objects that scripts see. They hold their nodes by handles. The graph is
  behind a lock, which the page always gets before the thread that renders.
- **`OfflineAudioContext`** renders in the threads for jobs, 20 ms at a time. In between, the page hears of sources that
  ended, answers script processors and changes the graph where it asked to stop. The result does not depend on how long
  any of that takes.
- **`AudioContext`** has one thread, which starts with the first sound. It fills a buffer of 20 to 200 ms, depending on
  `latencyHint`, that the [mixer](0017-video-and-audio.md) takes from without waiting. Without a sound card, the clock on
  the wall empties it.
- **`decodeAudioData`** reads whole files with `spook-media`, so it knows the same kinds as `<audio>`.

## Sound of `<audio>` and `<video>`

`createMediaElementSource()` takes the sound of an element away from the mixer for good. The thread of the context then
asks the clock of the player for samples, as the mixer did before, and says when they will be heard. The pictures follow
that clock, so they stay with the sound however far ahead the graph renders. Volume, muting, speed and seeking are done
before the graph, by the player.

- While the context is suspended or closed, the element plays on without sound. It does not wait.
- What another origin sent without CORS is silent in the graph. The thread that loads the file says so before the player
  has the first byte.
- The element keeps its node and context. While neither plays, all three can be collected.
- The player mixes sound with more than two channels down to two before the graph has it.

## Scripts that make sound

`AudioWorklet` gives a context a thread with a runtime of its own, built like that of a worker, once the first module is
added. It has no timers, `fetch` or `self`, only what the standards expose everywhere.

- Whoever renders sends that thread each quantum and lets go of the graph until the answer comes. Offline contexts give
  back their job thread in the meantime. So a processor that is slow, or never ends, holds up its own context and
  nothing else: the page, the graph and other contexts go on.
- There is no time limit for `process()`, as there is none for workers. Closing the context or its document stops the
  script wherever it is.
- Messages and quanta come in the order in which they were sent. Promises go on between two quanta.
- A processor that throws is silent for good. Its node gets `processorerror`, and the console the error.
- Scripts get the same arrays again until the number of channels changes or they send the memory away.
- A node stays without references while its script is called: while something plays into it, or `process()` returns true.
- The thread sleeps when there is no quantum or message, and stays after an offline context is done, for its ports. It
  counts as one of the workers that a page may have.

## Nothing plays, nothing runs

A second after the last sound, the thread sleeps and the mixer no longer asks this context. `currentTime` goes on by the
clock: whoever asks moves the graph there. The thread only wakes up for a change, or half a second before a source
starts. A suspended context has no timers at all.

Nodes go when no script can reach them and nobody will hear them. Contexts stay without references while something plays
or will.

## Rules that pages meet

- A context waits for a click or key press like other sound, and then starts by itself unless a script suspended it.
- In a hidden frame whose policy forbids media there, it is `interrupted`, and goes on when the frame is shown.
- When its document goes, it is closed.

## Limits

| What | Most |
| --- | --- |
| Channels | 32 |
| Samples in a buffer or an offline result, all channels together | 2²⁸ (1 GiB) |
| Nodes in a graph, fewer with quanta of more than 128 frames | 32,768 |
| Connections in a graph | 262,144 |
| Events of a parameter | 65,536 |
| Delay lines, curves, impulse responses and events of a graph | 1 GiB |
| Inputs and outputs of all nodes | 1 GiB |
| Samples mixed in one quantum | 2²⁴ |
| Open contexts in a page | 100 |

What would go beyond them fails with `NotSupportedError`. What only shows while rendering is silent instead.

## Missing

The nodes for media streams, as there are no media streams yet, `setSinkId()` and `playbackStats`. None of them is there
for scripts, so pages can tell. Worklets cannot share memory with the page: there is no `SharedArrayBuffer`, and no
shared WebAssembly memory. Sound with more than two channels is mixed down to two for the sound card.
