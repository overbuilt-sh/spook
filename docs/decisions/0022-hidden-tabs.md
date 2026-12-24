# 22. Tabs that nobody looks at

Most tabs are not shown most of the time. They should cost little memory and next to no processor time, and nobody
should notice when they come back. There are three steps, and only the last one can lose anything.

**Proposed, not agreed:** the third step waits for a decision about when tabs go to sleep. Nothing of it is built.

## 1. Hidden: what can be made again is let go

A tab that is not shown keeps its document, its scripts and all that these can see, and goes on running, only less
often. What the engine made out of that is let go: the list of what to draw, boxes, decoded pictures, and the
pixels of the last frames. Scripts that ask where something is get the right answer, as boxes are made again for
them.

Going to and fro between two tabs must not cost anything, so this happens after a moment, and what takes longest to
make again goes last. How long is up to measurements, not to this record.

## 2. Left: pages to go back to have one limit

All tabs together keep 8 documents and 192 MB for going back and forward, for 10 minutes. The one that was left
first goes first. The last one may be larger by itself, as that is the one people go back to. A document that was
let go loads again, from the cache if it is there, and gets back how far it and the boxes in it were scrolled, and
what was filled in. Passwords and fields with `autocomplete=off` are not remembered, and nothing of it is written
to disk.

## 3. Asleep: the page itself is let go

Only this gives back the scripts and the document. The tab stays where it is, with its title, icon and history.
Once somebody looks at it, the page loads again as in step 2.

What scripts had in memory is lost, so the question is when that is nothing. We cannot know in general, so there
are reasons to stay awake, and any one of them is enough:

| Reason | Because |
|---|---|
| Something was typed, chosen or edited that was not sent | it would be lost, or only come back in part |
| The page may object to being left (`beforeunload`) | it says that it has something to lose |
| It plays sound, or did in the last minutes; a film is in a window of its own | people hear it |
| It uses the camera, the microphone or the place of the user, or shares the screen | there is a call |
| Files are coming down or going up | they would stop |
| A `WebSocket`, `EventSource` or `WebTransport` is open, or a request is under way | somebody may be about to write |
| It may show notifications | the user wants to hear from it |
| It changed its title or icon while hidden | it tells the user something |
| It has a window that it opened, or that opened it | they can talk to each other |
| It is the answer to a form that was sent (`POST`) | loading it again would send that twice |
| It is private, a local file, or came from memory (`blob:`, `data:`) | it may not be there anymore |
| There is no connection to the network | it could not come back |
| A server said not to keep it (`no-store`) and it is not in the cache | it may be another page by then |
| The user pinned it | it should always be there |

A tab that does not come to rest, or that we are not sure about, stays awake. The user can also say that a site
never sleeps, and put any tab to sleep by hand. Tabs of a space that is not shown follow the same rules.

### When

This is what the user should decide. The proposal is the second one, with a setting for the others:

1. **Only when memory gets short.** The system says so, or Spook uses more than a quarter of the memory. Nobody
   notices until then, but thirty tabs still cost as much as they do.
2. **After two hours without being shown, and earlier when memory gets short**, but never in the first ten minutes.
   The tab that was shown longest ago goes first. A tab that somebody comes back to within the same piece of work
   is still there.
3. **After ten minutes.** Saves the most, but people notice: a page loads each time they come back from something
   else.

Whether a sleeping tab looks different is another question for the user. The proposal is no: it only shows while it
loads.

## How others do it

- [Firefox](https://source.firefox.dev/docs/browser/components/tabbrowser/docs/tab-unloading.html) only does it
  when memory is short, those that were used longest ago first, and never with sound or calls.
- Chrome does it after a time, which the user chooses from three, and
  [keeps](https://support.google.com/chrome/answer/12929150) pinned tabs, forms that were begun, sound, downloads,
  and pages that may show notifications.
- Chrome also tried to stop scripts in hidden tabs altogether, and [gave that
  up](https://groups.google.com/a/chromium.org/g/blink-dev/c/DK189tnM8l4), as it broke many sites. Letting go of
  what can be made again, while pages go on slowly, broke nothing. That is why the first step comes first here.

## What we decided against

- **Writing the memory of scripts to disk.** Connections, timers and what servers know do not come back that way,
  so pages would wake up in a world that went on without them.
- **Telling pages that they are about to sleep and trusting them.** Few listen. They do get `visibilitychange` and
  `pagehide` as always, so those that save something then can.
