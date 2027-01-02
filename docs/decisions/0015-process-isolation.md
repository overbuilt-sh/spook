# 15. A process for each site

All pages run in one process, and the pages of one tab with everything in them, whatever their origin, share one
JavaScript runtime. What keeps them apart are checks in our own code and safe Rust. This says how each site gets a
process of its own that can do next to nothing by itself, and what has to change first. The first three of the
steps below are done for macOS and Linux, but **only for those who start Spook with `--separate-pages`**: pages are then
no longer in the browser's process, and have neither files nor connections of their own. Sites still share a process
with each other. Without that argument, all is as it was: pages are in the browser's process, on a thread of their own.

## Why checks are not enough

- **One forgotten check is enough.** Objects of other origins are in the same heap. The proxies in
  `html/cross_origin.rs` give nothing away today, and a test calls every getter of a page on a foreign window to keep
  it so, but each new interface can break that.
- **Not everything is safe Rust.** Cryptography is partly C and assembly, some dependencies have `unsafe` code, and
  the drivers and fonts of the system are not ours at all.
- **Processors leak.** Code can learn what is elsewhere in its own process by measuring time
  ([Spectre](https://www.w3.org/TR/post-spectre-webdev/)). No check helps against that, only not having the data
  there. That is why `SharedArrayBuffer`, which makes for a very precise clock, is only there for pages that are
  isolated.
- **A page that uses up memory** or gets the engine to abort takes all tabs with it. Panics are caught, those are not.

We have one advantage: Spook does not generate machine code. Its processes never need memory that can be both written
and run, so the system may forbid that altogether, which other browsers cannot do for pages. A
compiler for [WebAssembly](0008-webassembly.md) would end that, so it should come after the sandbox, if at all.

## What we want

| Process | How many | Has | May |
|---|---|---|---|
| Browser | one | windows, tabs, history, permissions, which page may be where | show windows, start the others |
| Network | one, and one for private windows | cookies, connections, HSTS | use the network, write its own files |
| Storage | one, and one for private windows | databases, caches, `localStorage` | write its own files |
| Site | one for each site in each group of windows | documents, scripts, layout, drawing | compute, and talk to the three above |

A *site* is a scheme and registrable domain, as in `spook_net::site`. Documents of one site that know each other's
windows have to share a process, as their scripts can use each other's objects. Everything else may be apart:

- Documents with an opaque origin, such as those in a sandbox, get a process of their own, not that of the site that
  made them.
- Pages with `Cross-Origin-Opener-Policy` that asks for it are in a group of their own. `separate` in
  `html/navigable.rs` and `Tabs::enter` in the engine already replace the window then.
- Isolated pages get a process for their *origin*, as they have `SharedArrayBuffer`.
- Files get a process each, as they do not trust each other.
- Workers are in the process of the site that started them. Shared workers and service workers may have to start one.

**The process does not say who it is; the browser knows.** When it starts a site process, it notes the site. The
network and storage processes get that note from the browser, and compare every request with it. A site process that
was taken over can lie about everything, but cookies, storage and answers of other sites are not given to it. This is
the most important rule here, as a sandbox without it only protects files.

## What each system offers

| | macOS | Linux | Windows |
|---|---|---|---|
| Main means | a Seatbelt profile that denies by default | Landlock without any folder but those of fonts, and a `seccomp` filter that only knows some calls | AppContainer with the least privileges, a restricted token and a job object |
| No generated code | the profile, and the hardened runtime without entitlements for it | `seccomp` on `mmap` and `mprotect` | arbitrary code guard |
| No windows or drivers | no access to the window server and IOKit | no sockets to the display server | no `win32k` system calls |
| If it is missing | does not happen | Linux before 5.13 does not have Landlock: pages do not open there | does not happen |

- On macOS, the browser starts the process with `sandbox-exec`, which comes with the system. Like the function
  `sandbox_init` that other browsers call, it is marked as deprecated, but that one is C and would need `unsafe`. App
  Sandbox is for whole applications, and too coarse for this.
- The application should be signed for the hardened runtime. It must not have the entitlements `allow-jit`,
  `allow-unsigned-executable-memory` or `disable-executable-page-protection`, as each would allow new code in the
  processes of pages.
- Namespaces on Linux would also hide that a file exists and how large it is, which Landlock does not. Some
  distributions forbid them, and Rust has no safe way to enter one in a process that is running.
- If the sandbox cannot be set up, the process has to stop, and Spook says so and loads no page. It never goes on
  without one by itself. Only `--separate-pages --no-sandbox` does, for developers, with a warning in the terminal.
- Processes apply the sandbox before they get any content, and get nothing of the environment but where the home folder
  is. They can read the folders of fonts, as handing over each font would make text wait. Everything else from outside
  is given to them as open files or shared memory.

## What must change first

1. **`Session` is shared memory.** `crates/engine/src/network.rs` hands cookies, storage and stores to pages as `Arc`
   and `Rc`. They have to become clients of an interface with messages. `Loader`, `Embedder::request` and `Post`
   already look like that; `request_now`, cookies, `localStorage` and `Stores` answer at once and need a call that
   waits.
2. **Policies must be checked where a page cannot reach.** They are in `crates/policy` and enforced in `spook-net`,
   which is right, but the `Policies` that a request brings along come from the page. The network process has to keep
   those of each document itself, from the response that it saw. The same goes for `client`, `is_by_user`, `place` and
   the address space of the server.
3. **Frames of other sites need another way to be there.** `World` has all windows of a page in one runtime and one
   arena. A frame elsewhere has to be only a `Navigable` without a window, as `Navigable::for_tab` already makes for
   other tabs: messages, navigation and closing work without looking inside. Still missing are `length`, named frames,
   `focus`, and the order of `load` events.
4. **Drawing has to be put together.** Each process draws its documents into shared memory, and the browser puts these
   together. The page around a frame has to say where it is, how it is clipped and transformed, and clicks have to
   find their way back in. Filters and blending over foreign frames need layers for that, not only finished pixels.
5. **Answers that a page may not read must not get to its process.** `net/src/types.rs` hides the obvious ones: HTML,
   JSON and private files of other origins. Before a process counts as a border, this has to become all of [Opaque
   Response Blocking](https://github.com/annevk/orb), with pictures decoded somewhere else or at least recognized.
6. **What crosses a border must not be trusted.** Messages need a format with limits and versions, and readers that
   are fuzzed. We have none.
7. **`unsafe_code` is denied everywhere.** Sandboxes need system calls. They are all in one small crate,
   `spook-sandbox`, which gets by without an exception so far, thanks to `landlock` and `seccompiler`.

## Steps

Each of these is useful by itself. The sandbox comes before pages are split up any further, as what it protects, the
files and the system of the user, is worth the most.

1. **Messages.** Everything in `Session` gets an interface that could be answered by another process, but is still
   answered by the same one. Nothing changes for anyone, and tests can use a stand-in.
2. **One process for all pages**, without a sandbox at first. `apps/browser/src/pages.rs` talks to them only with
   `Order` and `News` already, and they are all on one thread, so that is where to cut. Frames go through shared
   memory. Cookies, storage and the network stay in the browser. If the engine breaks badly, the window stays, and
   opens the tabs again.
3. **The sandbox**, first on macOS, then on Linux. From here on, a page that takes over its process has the web, but
   neither files nor the system. Windows comes after we support it at all, but nothing before this may assume Unix.
4. **Network and storage in processes of their own**, as what reads answers of servers should not have the rights of
   the browser either.
5. **A process for each site at the top.** Tabs that know each other stay together if they are of the same site. The
   network process begins to compare who asks with what the browser noted. Tabs of different sites are now safe from
   each other, but frames are not.
6. **Frames of other sites in their own process.** This is the largest step by far, and needs points 3 and 4 above.
   Only then do we say that sites are isolated, and may extensions be recommended, see
   [Browser extensions](0004-extensions.md).
7. **Harder limits.** Opaque Response Blocking in full, processes by origin for sites that ask with
   `Origin-Agent-Cluster`, and decoding pictures and fonts apart from pages.

A process for each tab is not a step. Tabs share `localStorage`, channels, shared workers and windows that know each
other, so nearly all of the work would be that of step 5, and two tabs of one site would have to be together anyway.

## How the process of the pages works

All of this is only so with `--separate-pages`. `Pages` in `apps/browser/src/pages.rs` has two sides, and the rest of the
browser does not know which one is used: `Here` is the thread as it always was, and `Apart` (`apart.rs`) brings the same
`Order`s to processes. `SPOOK_APART=1 cargo test -p spook-browser` runs the tests of the browser with processes.

The browser starts its own program again, with one end of a socket pair as its input. `apps/browser/src/process.rs` has
both ends.

- **`spook-ipc`** sends messages with limits and open files over such a pair, and has memory that both sides see and
  neither can resize. Everything in it is safe Rust, with the system calls in `rustix` and `vm-memory`.
- **`spook-remote`** is `Services` for pages in another process, with a channel of its own. The browser never waits for
  a process that does not read, and whoever reads files and streams has to say so before more comes.
- **What the user allowed is checked by the browser**, for each place that a page wants to know and each notification
  that it wants to show. A page only hears of it to tell its scripts.
- **What only the user may do cannot be said there**: cookies that scripts do not see, data of sites, and signing in.
  Names and passwords go from the window to the network, and pages only hear that they can try again.
- **The browser makes the memory for frames** and gives it away along with the size of a pane. The painter draws into
  memory of its own and copies the result, as a slice that others may write to would not be safe. The browser copies it
  out again, so that the window shows the same kind of frame in both ways. These two copies are only made here.
- **The names of the user's files stay in the browser.** Pages get what is in them, and for files that are dragged over
  a page a name that says no more than the kind. The process gets a
  number for each and asks for the parts that a page reads. What it sends from them is put together in the browser.
- **What is in the clipboard** is only told if the user just pressed the keys to paste.
- **Whoever breaks the rules is ended.** That goes for messages that make no sense, numbers of others, sizes that do
  not fit, or files that come too fast. Tabs then say that their page broke. A new process only starts when the user
  loads one of them again, so a page that breaks each time does not do so forever.
- **Times** are counted from the same moment in both processes.
- **The browser plays the sound.** A process cannot reach the sound card. The browser asks it for the next moments
  whenever the card needs more, 80 ms ahead, and says when they will be heard, as films go by that. More than it asked
  for is against the rules.
- **Films and sound that the system decodes** go to a third process, see below.
- **A process writes everything before it ends**, for which it has two seconds.

Until there is a process per site, a page process can still act as any site with the same logins, and the part of the
sandbox against new code is not verified on macOS 26 yet.

### Decoding H.264 and AAC

On macOS, VideoToolbox and AudioToolbox decode these. What they need was measured on macOS 27 with a small program and
one rule at a time, and is the same with and without the hardware:

| | H.264 | AAC |
|---|---|---|
| Services | `com.apple.coremedia.videodecoder`, which does the decoding in a process of the system | `com.apple.audio.AudioComponentRegistrar` |
| Drivers | `IOSurfaceRootUserClient`, for the memory that pictures come in | none |
| Files | `/System/Library/Video/Plug-Ins`, and that the application exists | `/System/Library/Components/AudioCodecs.component` |

There were three ways:

| | Opens | |
|---|---|---|
| All of this in the profile of pages | two services and a driver of the kernel, to every script that breaks the engine, whether a page has films or not | no |
| A process that only decodes | the same, but only to someone who breaks the engine and then, through frames of films, this process too. It has no scripts, files or connections, and knows neither sites nor the browser | **yes** |
| Decoding in the browser's process | nothing in any sandbox, but AAC from the web would be decoded where the files and passwords of the user are | no |

- `spook-decode` has both ends. The browser starts the process when a page first needs it, one for each process of pages,
  and gives each an end of a channel. It never sees what goes through that.
- Each track has a channel and a thread of its own. The process takes frames apart again with the code that the pages
  have for it, as they may have been taken over. Pages check that pictures have the size that they say.
- If it ends, as a broken file could make it, films go on at the next frame that decoding can start with. It starts at
  most ten times in a minute.
- A picture takes 0.4 ms to get there at 1080p and 1.7 ms at 4K, on an M4 Pro. With the buffers that macOS gives sockets by
  itself it was 2.2 and 9 ms.
- Tests let it and the pages decode both in their sandboxes, and show that the pages reach none of 29 services and 15
  drivers, and this process only the registrar and the driver above.
- Our own decoders, as for VP9 and AV1, still run in the process of the pages. They need nothing from the system.

### Cameras and microphones

Only the browser opens them, and passes on what they give over a channel for each device. What a process says about them
counts for nothing:

- The browser opens a device only for a tab that a window shows, and only if the user lets the site that this tab shows
  use that kind, and knows by itself which device is of which kind. The system asks the user as well.
- It closes a device by itself if the user takes that back, if the tab shows another site or is closed, or if the process
  lets go of the channel. That does not wait for the page.
- The sign in the tab shows what is open, and not what the page says.
- A process hears how many devices there are and how large their pictures are. It hears their names, which often have that
  of the user in them, once the site may use them, and never what the system calls them.
- Pictures are left out if the process does not read them in time, so that they do not pile up in the browser.
- The process can still say that it shows another site, as long as all sites share one, see above.

### Who shares a process

A process never serves two logins, and never both files of the user and the web:

- Every site has a process of its own in each [space](0019-spaces.md), and others for private windows, each only with
  the cookies and stored data of that site. Windows that a page opens stay with it. What the user allowed counts by the space that a tab was
  opened in, also for private tabs, and a process only hears of the spaces that its tabs are from.
- The files of a space are only deleted once its processes have ended.
- **Files are only given to the process that shows files.** When a tab goes from a file to the web or back, the browser
  takes it to the other process, as it does between sites. Of what else is in the history, a process only knows that
  there is something. One that says it shows a file or another site is ended. Links from the web to files lead nowhere.
- What a file shows of the web in frames and scripts is in the process for files, so a page that somebody saved and
  opens can get to other files if it breaks the engine. Stored data of such frames is apart from that of the web.

`SPOOK_APART=1 sh tests/wpt/run.sh` runs Web Platform Tests with the network and stored data at the other end of such a
channel.

## A process for each site: the design

This is step 5 above, planned and not built yet. The compiler for scripts waits for it, see
[0016](0016-script-compiler.md).

**What a site is.** What `spook_net::site` says: the scheme and the registrable domain by the public suffix list, without
the port. `http` and `https` are two sites, and so are two addresses or names without a suffix.

| Page at the top | Process |
|---|---|
| `http:`, `https:` | That of the site |
| `file:` | The one for files of the space, as now |
| `blob:`, `view-source:` | That of the address inside |
| `about:blank`, `about:srcdoc` | That of the page that made it. A new tab has none until it goes somewhere |
| `data:`, which only the user can open | One for that tab alone |
| A page of a site with an opaque origin, by a `sandbox` policy | That of the site in this step. Its requests say so, but its memory is not apart |

**One process for each site in each space, not for each tab.** All private tabs count as one space, as now. Every storage
key has the site at the top in it. So everything that goes by these keys stays within one process and works as it
does: `localStorage`, databases, locks, channels, shared workers and service workers. Workers stay with whoever
started them.

**Going to another site.** The page that is shown stays until the next one is there, as the answer may be a file to save
or nothing at all.

1. The page says that it leaves, as with files now. The browser opens the tab a second time, unseen, in the process of
   the other site, and that one sends the request. Its service workers can answer.
2. The browser follows redirects. If the last address is of yet another site, the process does not get the answer.
   The browser keeps it, opens the tab in the right process, and gives it the same answer. Nothing is sent twice, which
   matters for forms.
3. Once the new page is there, the tab is that one. If it was a file or nothing, the old page was never gone.

**Going back.** The process that a tab left keeps its pages asleep, with what was typed and the state of scripts, within
the limits that there are for this now. Going back wakes them. If they are gone, the page loads again. The browser has
the whole history of a tab, and a process only hears of the entries of its own site, and how many others there are.

**Windows that know each other.** Scripts cannot look into other tabs even now, only send messages, lead them elsewhere,
close and focus them. All of this can go through the browser, so an opener of another site needs no exception. Signing
in with a window of another site depends on it. The browser says which origin a message is from, as far as it knows, see
frames below. Copied values have a form as bytes already, for databases. Ports that move along need a relay in the
browser. Pictures, canvases and streams that move to another site are not in the first version, and lead to
`messageerror`.

**Limits.** Sites never share a process because there are many, as the promise would then depend on how many tabs are
open. Beyond a number that goes by the memory of the computer, now four for each GB and at least twelve, processes that
only have sleeping pages end first, then pages of hidden tabs. They load again when they are shown. If that is not
enough, there are more processes. When the system says that memory is short, all sleeping pages go, and then one hidden
tab at a time for as long as it says so.

A hidden tab only goes if nobody saw it for 30 minutes. It stays if it is pinned, was the last one seen in a window,
knows a window that it opened or that opened it, saves a file, or its page

- has a control that is not as the page made it, or the user typed or pasted anything into it,
- listens to `beforeunload`,
- has a `WebSocket`, an `EventSource`, a request on its way, a call or a worker,
- plays or can go on playing, or has ever used a camera or microphone.

The process of the page looks at this and lets go of the page at once, so nothing can begin in between. What is in
`sessionStorage` goes to the browser with that, as it does when a page falls asleep, and is there again in the next
process.

One process costs about 23 MB more than none on Linux. If each costs that, 30
sites take about 700 MB more than now. This is a guess from one number, and has to be measured.

### What a process may ask for

The browser notes the site when it starts the process, and compares everything with that. What a process says of itself
can only make it get less.

| | Rule |
|---|---|
| Where a document is | The site at the top is always that of the process. Whoever is of another site is a frame, whatever it says |
| Cookies | Those of the site. For frames of others, only what they get inside of this site: `SameSite=None` |
| Stored data | Only keys with this site at the top. Lists, sizes and clearing for the user are done by the browser |
| Going to a page | The answer only goes to the process of its site. Who sent the user there is the site of the process or nobody |
| Frames | Whether an answer may be in a frame here (`frame-ancestors`, `X-Frame-Options`) is checked before the process gets it |
| Local addresses, ports | By where the browser loaded pages of this site from, as with calls now |
| What the address bar shows | An address of the site, or the page is ended |
| Permissions, zoom, history | It only hears of its own |
| Files | Those that the user gave to this process |

### What stays exposed

**Frames of other sites stay in the process of the page around them in this step.** A page that takes over its process, or
reads its memory through the processor, can then:

- read what is in frames of other sites, and put any site there that allows it, with the `SameSite=None` cookies of the
  user and what that site stored inside of this one,
- read answers that a page may use but not see, such as pictures, until all of Opaque Response Blocking is there.

It can **not** get the other cookies of another site, what that stores as a page of its own, its pages in other tabs, or
pages that refuse to be in frames. Pages of one site are not apart from each other.

So this is not yet all that the compiler needs. Frames in their own processes are possible, as they can be windows that
nobody looks into, like those in other tabs. But drawing, clicks, focus, sizes and the order of `load` have to cross the
border too, which is more work than all of this step. Until then, the compiler could stay off in processes that have a
frame of another site.

### How it is built

1. The rules above in `spook-remote`, with the site as a part of `Rules`, and tests with a process that lies.
2. `Group` gets the site, and tabs can be in two processes at once: shown in one, loading or asleep in others.
3. Answers that go on to another process.
4. Messages between tabs, and ports.
5. Limits, then measuring again.

## Before it can be the default

Everything that differs with `--separate-pages`, by what was read in the code and run. Tests without a file are in
`apps/browser/src/browser/tests.rs` and run both ways with the same expectations.

| | State | Tested by |
|---|---|---|
| Calls | Work, but see H.264 below | `packets_go_from_one_process_to_another` and others in `crates/remote/tests/pages.rs` |
| Cameras and microphones | Work with made-up ones. Real ones were not tried yet, nor one without echo | `tabs_show_who_films_until_the_user_has_enough` |
| Films and sound, H.264 and AAC too | Work | `apps/browser/src/process/tests.rs`, and the check on a Mac |
| Downloads | Work | `files_are_downloaded_*`, `downloads_are_there_after_a_restart` |
| Printing | Works | `pages_are_printed_and_saved`, `pages_ask_to_be_printed_once` |
| Clipboard | Works | `clipboard_shortcuts_finish_before_later_keys`, `sites_read_the_clipboard_only_if_the_user_agrees` |
| Files that are chosen or dropped, folders | Work. The browser keeps them, and pages ask for parts | `files_go_to_the_page_they_are_dropped_on`, `folders_and_large_files_go_to_pages` |
| Dragging out of a page | Exists neither way | |
| Names and passwords for servers | Work | `servers_get_a_name_and_a_password` |
| Keeping passwords, filling in forms | Exist neither way | |
| Permissions and notifications | Work | `sites_ask_one_thing_after_the_other` |
| Workers of all three kinds, stored data, WebAssembly, gamepads | Work | `pages_can_use_everything` |
| WebGL | In no normal build yet. It draws in software in the process of the page, so nothing about it has to cross | |
| Windows that pages open, `opener` | Messages and closing work. Neither way can a page look into a window in another tab, even of its own site, see above | `pop_ups_wait_to_be_allowed`, `pages_can_use_everything` |
| Going back to a page as it was | Works, also between sites | `sites_never_share_a_process` |
| End of a process | Each of its tabs says so, and loads again when the user wants | `tabs_say_that_their_process_ended_and_can_be_loaded_again` |
| Many tabs | Work, all of a site in one process | `tabs_say_that_their_process_ended_and_can_be_loaded_again` has two, and 30 were open to measure them |
| Zoom | Works | `zoom_belongs_to_sites` |
| Finding words | Works | `words_are_found_in_pages` |
| Screen readers | The tree and what they do cross. VoiceOver itself was not tried | `screen_readers_hear_of_pages_and_use_them` |
| Menus of the system | The same entries. There are none of services or for sharing either way | `edit_menu_replays_page_edits_without_sending_keys` |
| Standards | Of 6987 Web Platform Tests, one is lost and 11 more pass | `SPOOK_APART=1 sh tests/wpt/run.sh` |

Open:

- **H.264 in calls.** It needs the encoder of the system as well, and its decoder in the process above. Until then,
  pages in a process of their own offer only VP8, which all browsers have to know.
- Frames without the two copies.
- The application signed for the hardened runtime, see above. `bundle.sh` signs it as before for now.
- Messages between tabs of different sites.
- A limit to how many processes there are.

## What it costs

Measured on January 2, 2027 on Linux with 4 processors, with the same program both ways, built without optimizing across
crates. All sites were from one server, and all tabs of one space:

| | Without | With `--separate-pages` |
|---|---:|---:|
| Memory with 1 tab | 79 MB | 102 MB |
| Memory with 10 tabs | 444 MB | 471 MB |
| Memory with 30 tabs | 1195 MB | 1221 MB |
| From the start of the program to a picture, median of 6 | 168 ms | 179 ms |
| From opening a page to its picture, median of 120 | 133 ms | 135 ms |
| Speedometer 3.1, 3 pairs of 10 rounds | 5.46, 5.32, 5.02 | 5.37, 5.33, 4.92 |

The picture counts once the page has painted it, before it is copied to the window. A process for each site will cost more.

What to expect of that:

- **Memory.** Every process has a runtime, caches and fonts. Fonts and the interface's data should be shared,
  read-only. With many tabs, those of the same site share a process, but different sites never do, however little
  memory is left. Instead, tabs that nobody looks at are put away.
- **Time.** Starting a process should not be felt. One without a site can wait, ready to be used.
- **Synchronous interfaces** such as `localStorage` and `document.cookie` would wait for another process each time.
  The process keeps a copy of what its own site has, and hears of changes.

## How to know that it works

- A test program takes the place of a site process and tries everything: opening files and sockets, starting programs,
  reading cookies and storage of other sites, sending broken messages. It runs in CI on each system that has a
  sandbox.
- Web Platform Tests run with processes on, as `Cross-Origin-Opener-Policy`, `postMessage` and frames should not
  notice.

## What we decided against

- **More checks in one process.** They stay as a second line, but do not help against timing or against memory errors
  in what we depend on.
- **A runtime for each origin in one process.** Most of the work of step 6, without the protection.
- **WebAssembly as the sandbox** for the engine itself. It costs speed everywhere and does nothing about reading
  memory by timing.
- **The multi-process parts of another browser.** They are large, in C++, and made around that browser's idea of a
  page.
