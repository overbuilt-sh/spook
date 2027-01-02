# 25. Calls between pages

[WebRTC](https://w3c.github.io/webrtc-pc/) lets two pages send each other data, sound and pictures without a server in
between. Cameras, microphones and streams are there already. This says what we take from others for the connections,
what we write, and what has to hold so that a page learns and reaches no more than before.

## What we take

**[`str0m`](https://github.com/algesten/str0m) 0.26** does ICE, DTLS, SCTP, SRTP, RTP and the estimate of how much a
connection can carry. It opens no sockets, starts no threads and has no clock: it is given packets and the time, and
says what to send and when to ask again. That is why it fits: each packet goes through our own rules, and tests need
no network.

| | Licence | Lines | `unsafe` | Upkeep |
|---|---|---|---|---|
| `str0m`, with `is` (ICE) and `str0m-proto` | MIT or Apache-2.0 | 95 000 | forbidden in `str0m`, none in the others | since 2020, 40 releases since 2023, several authors |
| `dimpl` 0.9 (DTLS) | MIT or Apache-2.0 | 38 000 | forbidden | same main author, since 2025 |
| `sctp-proto` 0.10 | MIT or Apache-2.0 | 27 000 | forbidden | since 2023 |
| `str0m-aws-lc-rs` | MIT or Apache-2.0 | 600 | none | with `str0m` |

Lines are those of `src`, with the tests in there. Those of `dimpl` are from 0.10. The lock file gets 19 new crates
with it, and second versions of six more. Apart from those above, they are small ones for random numbers, checksums
and certificates. The cryptography is `aws-lc-rs`, which we have.

`str0m` can make offers and answers itself, but only its own kind. Its direct interface leaves these out, and we use
that one, with RTP packets that we number ourselves. Two things follow:

- **It says that wrong use of this interface can panic.** What comes from scripts and from the other side is checked
  before it gets there. A panic is caught all the same, and ends that one connection and not the page.
- **Header extensions are fixed when it is made.** So it is made with the first answer, not with the
  `RTCPeerConnection`. Names and passwords for ICE are ours and exist before.

**Opus:** we only have a decoder. `rusty-opus` and `opus-pure` both encode, are BSD-3-Clause, and have no dependencies
and no C. Both are a few months old and have `unsafe` code for vector instructions (197 and 132 places). Encoding
speech takes less than 1% of a core of the build machine with either, and our decoder reads both. We take `opus-pure`,
which has less `unsafe` code and more users.

**VP8:** `fabric_vp8` decodes already. [`vp8-encoder`](https://github.com/AlakazamLabs/vp8) 0.1.3 encodes: 2300 lines
without `unsafe`, MIT or Apache-2.0 and BSD-3-Clause. Its authors say that they wrote it from the RFC, without reading
`libvpx`. It has one author and is two months old, so it stays behind an interface of ours. On the build machine, a
picture of 640 × 360 takes 11 ms (at worst 22) and one of 1280 × 720 takes 30 ms (at worst 62), and `fabric_vp8` reads
them. It brings `vp8-decoder` of the same author (5600 lines), which we do not use for what others send, and which has
`unsafe` code for vector instructions in two modules. 360p at 30 pictures a second is easy, and 720p needs a whole core:
we start at 360p and only send more when there is time for it.

**H.264:** only on macOS, through VideoToolbox, as for films. Elsewhere offers do not name it. The standard ([RFC
7742](https://www.rfc-editor.org/rfc/rfc7742)) wants both, but VP8 is enough to talk to any other browser. So VP8 comes
first on macOS too, unless the other side prefers H.264. Nobody has tried the encoder on a real Mac yet.

### Not taken

- **`libwebrtc`**, and crates that bind it, are the code that Chromium uses, in C++, and as large as all of ours.
- **`webrtc`** (webrtc-rs) opens its own sockets and needs Tokio in the middle of everything.
- **`rtc`**, its successor, is built like `str0m`, and has all of the API with offers and answers. It is an alpha
  version, and we would still have to write what pages see ourselves. It is what to look at if `str0m` is given up.
- **`libdatachannel`** is C++.
- **`aec3` and `sonora`** remove echo. They are ports of a part of `libwebrtc`, with `unsafe` code. That is too close
  to an existing browser engine, for the same reason as [AccessKit](0001-dependencies.md).

## What is ours

- **`spook-calls`**, a new crate without sockets, threads or scripts: the text of offers and answers (SDP), the state
  machine of [JSEP](https://www.rfc-editor.org/rfc/rfc9429) with transceivers and rollback, and one `str0m` for each
  connection.
- **`peer` in `spook-bindings`**: `RTCPeerConnection` and everything that hangs on it.
- **Ports in `spook-net`**: UDP sockets, gathering of candidates, and a client for STUN and TURN, also over TCP and
  TLS.
- **Names for local addresses** (mDNS).

**Scripts can edit own descriptions** before they set them, which the standard refuses with `InvalidModificationError`.
Other browsers take that, and pages choose codecs, stereo and qualities this way. It must still be the same connection
with the same sections, and only name codecs and directions that were there before.

All sound, pictures and data of a connection share one transport (`BUNDLE`, `rtcp-mux`). Who cannot do that cannot
talk to us. All browsers can.

## Threads

- One thread for all connections of a process. It sleeps until a packet comes, a timer ends, or a page wants
  something. It talks to pages with `Post`, like other threads do.
- Sockets are on the threads of `spook-net`.
- Opus is encoded in the thread of the connections, as it takes next to nothing. Each picture that is sent has a
  thread of its own, which leaves out pictures when it is late. Decoding is that of live streams in `spook-media`.

## Pictures

- **One quality for each track.** There are four sizes, from 320 × 180 to 1280 × 720. Which one is used follows from
  how long encoding takes and how much the connection carries, which `str0m` estimates. Larger ones are tried after 6
  seconds at the earliest, and one that took too long not again for a minute.
- **The newest picture counts.** One that was not encoded yet when the next one comes is left out.
- **What comes waits for lost packets**, which are asked for again. If they do not come in time, a picture that needs
  no other is asked for. The same happens if decoding fails or takes too long.
- A track that is turned off sends black pictures, like silence for sound.
- Decoders are those that films have: `fabric_vp8`, and VideoToolbox for H.264.

## Dangers

### Who this is

Pages must not find out addresses of the local network, which tell people apart and help to attack what is there. We
follow [RFC 8828](https://www.rfc-editor.org/rfc/rfc8828):

- **Without permission for a camera or microphone**, a local candidate has a random name such as `5f0c….local` instead
  of its address, new for each connection. The same goes for everything else that could say it: `a=rport`, `raddr`,
  statistics, errors, and the line `c=`.
- **With that permission**, pages see the address, as this is somebody who wants to talk, and many networks between
  offices need it.
- Only the address that leads to the internet is ever used, not each network that there is. So a page does not learn
  of a second one next to a VPN.
- The public address is no secret from servers, but is told to scripts here. That is so in every browser. It goes
  through the same route as all else, so it is never another one than web servers see.
- Without `iceServers`, nothing is sent to anybody before the other side is known.

### What it reaches

A page could use this to send packets to whatever is in the network. The rules are where the sockets are, not where
the page is:

- **Nobody gets more than a question until they answer.** To an address that has not answered yet, only STUN binding
  requests go out, at most 50 a second for each connection. Only after a right answer to one of them may anything else
  follow. Without an answer for 30 seconds, this ends again ([RFC 7675](https://www.rfc-editor.org/rfc/rfc7675)).
- **Local addresses follow the rules for loading**: a public page may not reach one that is written as a number, or
  this computer itself. Names ending in `.local` are only looked up if they are random ones as above. Nobody can guess
  these, so whoever has one wants to be found. Others, like `printer.local`, are ignored.
- **No error says which of these it was.** A candidate that we do not try looks like one that does not answer.
- **Ports that `fetch` refuses** are refused for STUN and TURN servers too. Their names are looked up like all others,
  and `turns:` checks certificates like HTTPS.
- **`webrtc 'block'`** in a Content Security Policy turns all of it off.
- Should Spook get proxies, UDP must not go around them. Then only TURN over TCP through the proxy is left.

### How much

| | At most |
|---|---|
| Connections | 256 for a page, 1024 in all |
| Sockets | 2 for a connection (IPv4, IPv6), and one for each TURN server over TCP |
| STUN and TURN servers | 16 for a connection |
| Candidates of the other side | 100 for a connection |
| Offer or answer | 1 MB, 512 sections |
| Data channels | 1024 for a connection |
| One message | 256 KB to us, which is what we tell others, and 64 KB from us |
| Data that waits to be sent | 16 MB for a channel. Then `send()` throws |
| Packets that wait to be read | 1 MB for a socket. More are lost, as UDP may |

Everything closes with the document. Pages with a connection are not kept for going back.

What comes from others is read by safe Rust only: SDP by ours, packets by `str0m`, sound and pictures by decoders that
already read files of strangers. SDP and STUN get tests with random input.

## Across the border of processes

With `--separate-pages`, a page has no sockets ([decision 15](0015-process-isolation.md)). This is cut where that one
cuts the network:

- **`str0m`, offers, answers and codecs are in the process of the page.** They read what strangers send, and belong
  where little can go wrong. Keys of a connection are there too, and are worth nothing elsewhere.
- **Sockets, the rules above, STUN, TURN and names are in the browser**, later in the network process. `spook-net` has
  a trait for it like `Loads`, and `spook-remote` can bring it to the other side: open a port with these servers,
  send, close; and back: a candidate, a packet, closed.
- **The page does not get addresses that it may not know, not even its process.** It gets a made-up address from
  `240.0.0.0/4`, which nobody has, for each local one and each name. The browser puts in the real one. `str0m` only
  needs them to tell candidates apart.
- One way around this is left: who sees this computer under a local address says so in answers that only `str0m`
  reads, and that cannot be changed on the way, as they are signed. Scripts do not see them, but a process that was
  taken over does.
- **The browser does not believe the page.** It checks itself whether the camera is allowed, which space the page is
  in, and whether a packet may go out. A process that breaks the limits is ended.
- Each packet crosses twice. At 2 Mbit/s that is about 200 small messages a second, in groups. If that is too slow,
  shared memory as for frames is the way out.

The page also says by itself where it is from and whether it may see local addresses. The browser takes the nearest place
that it loaded a page from for that process, and asks whether a site that one of its tabs shows may use a camera or
microphone. With more than one site in a process, one of them can still get what only another may. What a page has not
read counts as unread in the browser, so that packets do not pile up there either.

## Echo

What the loudspeakers play must not go back to the others. On macOS the system can take it out
(`kAudioUnitSubType_VoiceProcessingIO`). Microphones then open through that unit instead of AVFoundation
(`platform/voice.rs`, with `coreaudio-rs`, which `cpal` brings already). It is told which loudspeakers are in use and
takes out what they play, whoever plays it, so the output of pages stays as it is. Chromium does the same. It starts
again when the loudspeakers change, and is told to leave other sound as loud as it can (macOS 14 and later).

The unit takes out echo and noise and evens out how loud somebody is, all with one channel. So a microphone has two
ways to open, with all three or with none, and pages that do not say what they want get the first.

Nobody tried this on a real Mac yet, as that turns on a microphone. Until then it is only there with `SPOOK_VOICE=1`,
and `echoCancellation` says `false` otherwise. Linux and Windows have nothing for it yet.

## Sharing the screen

`getDisplayMedia()` shows the picker of macOS (`SCContentSharingPicker` of ScreenCaptureKit), so people choose a
screen or a window outside of anything that a page or we draw. It is there from **macOS 14**. Before
that, and on other systems, pages get `NotSupportedError`.

- **What the system asks for.** The picker hands over only what was chosen, and that choice is the permission. Without
  it, a program needs the permission to record the screen, and we never ask for that list of all windows. Chromium uses
  the picker from macOS 15 and skips the permission there. Whether macOS 14 still asks for it once is not tried yet. No
  entitlement is needed.
- **Nothing is remembered.** Each time needs a click of its own in a tab that is seen and has the keys, and the picker
  asks each time. The policy `display-capture` counts for frames.
- **The browser checks that itself**, as for cameras: the click, that the tab is seen, and which site it shows. The
  tab has a sign for as long as anything is shared. It ends with the page, when the tab shows another site, with
  the menu of macOS, or when the page stops it.
- **Loaded when needed.** Spook starts on macOS 11, which has no ScreenCaptureKit. So nothing links to it: it is loaded
  before the first use and called by name, and there is no crate for it.
- **Still pictures are repeated.** macOS only gives a picture when something changes. Four times a second the last one
  comes again, as calls get sharper over time and somebody who joins later needs one too.
- Pictures have at most 2560 × 1600 pixels. Smaller ones that a page wants are made in its own process.
- There is no sound with it, as the picker does not say that sound would be shared. The page hears nothing about what
  was chosen but whether it is a screen or a window, and its size.

## Recording

`MediaRecorder` keeps what a camera, microphone, screen, canvas or call gives. It needed no new crate: the encoders are
those for calls, and we write WebM ourselves. Each recording has a thread that encodes, and ends with the page.

- **Only WebM with VP8 and Opus**, as that is what we encode everywhere. Pages that ask for VP9, H.264 or MP4 first
  hear that there is none, and most then take this. Chrome writes it too, Safari prefers MP4.
- **At most 1280 × 720 and 30 pictures a second.** That takes most of a core. If the computer is slower, pictures are
  left out, and sound stays whole.
- All sound is mixed into one track. A second track with pictures is refused, and so is a change of the tracks.
- Parts that nobody asked for stay in memory. At 512 MB, half an hour with what is usual, the page gets an error and
  what there is.
- Files do not say how long they are, as they are passed on while they are written. Chrome's do not either.

## Known gaps

- Names of local addresses are only known inside this browser at first. Two computers in one network then meet through
  their public address or TURN. Asking the network also makes macOS 15 and later ask the user, so it should wait for a
  page that needs it.
- TURN over TCP and TLS works, but not over DTLS, and servers only give addresses for UDP. MD5 is there for their
  passwords alone, as they want it (`md-5`, one new crate).
- No identity providers, no connections without `BUNDLE`, no AV1, VP9 or H.265 to send.
- Sound and pictures of one call are each played when they come, and not held back for each other.
- `getStats()` does not say what the other side reports, nor how long packets take to come back.
- What numbers of header extensions mean is fixed with the first answer. If that only has data, and the other side
  then offers pictures with other numbers, as Firefox does, those are left out. It then sends smaller pictures than it
  could.
- New STUN and TURN servers do not count for a connection that has looked for candidates once.
- Canvases can give their pictures to a call, and audio graphs their sound, but `<video>` and `<audio>` cannot.
- What is shared cannot be changed while it is, and `CaptureController` is not there. What a page would rather have, a
  window or a screen, is not passed on to the picker.
- Simulcast and DTMF come after plain calls.
- Empty messages are not sent. `sctp-proto` counts them without sending them, and all that follow would be stuck.
- Messages to others are 64 KB at most, even if they take more: the direct interface of `str0m` cannot be told so.
  Pages see this in `maxMessageSize`.

## Steps

Offer and answer, then ICE with STUN and TURN, DTLS and data channels, then sound, then pictures, then echo. About 7000
lines of ours with tests. Each step is useful by itself, and the web platform tests in `webrtc/` measure it: 27 of 2355
before the first, 1049 with data, 1792 of 2430 with sound, 1867 with pictures, and 1917 after calls with Chrome and
Firefox. `screen-capture/` has 114 of 191, where 51 of the others want `CaptureController`, and
`mediacapture-record/` has 734 of 757. Many of the others want DTMF, several qualities at once, candidates for TCP, or sections that do not share a
transport.
