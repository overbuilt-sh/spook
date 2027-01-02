# 17. Video and audio

`<video>` and `<audio>` play WebM, and MP4 with VP9 and Opus, and on macOS with H.264 and AAC, from files and piece by piece from scripts. This says with what, in which order we build
the rest, and what stays out.

## What we play

| | Format | Decoder | Licence | Unsafe code |
|---|---|---|---|---|
| Video | VP9 | `rusty_vp9`, see below | Apache-2.0 | 215 places |
| | AV1 | `av1oxide` | BSD-2-Clause | for SIMD |
| | VP8 | `fabric_vp8` | MIT or Apache-2.0 | none |
| Sound | Opus | `fabric_opus` | MIT or Apache-2.0 | none |
| | Vorbis | `lewton` | MIT or Apache-2.0 | none |
| | MP3 | `nanomp3` | MIT or Apache-2.0 | none |
| | FLAC | `claxon` | Apache-2.0 | little |
| | WAV | ours | | none |
| Both | H.264, AAC | those of macOS, see below | | |

Containers are WebM, MP4, Ogg, and the bare files of MP3, FLAC and WAV. We write the readers. For WebM and MP4 that is
because Media Source Extensions hand over pieces that end anywhere, with rules of their own about what may be in them,
while `matroska-demuxer` and `re_mp4` read whole files. One reader then serves files and pieces.

All of this is Rust. The files come from strangers, so that matters more here than the last bit of speed.

**VP9** is what YouTube has for nearly everything, and there are several decoders in Rust, all from this year. This is how
long a frame takes them, of films with 60 pictures a second made by libvpx, and how many of the 314 test films of libvpx
they get right to the last bit:

| | Licence | Unsafe code | 720p, 1 thread | 1080p, 1 thread | 1080p, 4 threads | Right |
|---|---|---|---:|---:|---:|---:|
| `rusty_vp9` 0.4.0 | Apache-2.0 | 215 places | 1.7 ms | 3.8 ms | | 313 |
| `vp9dec` 0.2.0 | MIT | 166 places | 2.5 ms | 5.0 ms | 2.7 ms | 313 |
| the same without SIMD | | | 18.6 ms | 37.0 ms | 15.5 ms | |
| `vp9-mt` 0.1.1 | | | 2.7 ms | 7.5 ms | 5.4 ms | 312 |
| `filmcraft-vp9` 0.9.0 | MIT or Apache-2.0 | none | 5.0 ms | 12.9 ms | 8.3 ms | 311 |
| `fabric_vp9` 0.1.3 | MIT or Apache-2.0 | none | 11.9 ms | 25.4 ms | | 311 |

A picture is due every 16.7 ms at 60 a second. This was measured on a server with an AMD EPYC, on one core, while nothing else ran. The
one film that all of them miss may be our own mistake in taking it out of its file.

We take `rusty_vp9`. Those without unsafe code are too slow for 1080p60, or have little left on slower computers.
`vp9dec` was written without looking at others, has limits of its own and would be the safer one, but is fast only with
AVX2, which no computer with ARM has. `rusty_vp9` has code for ARM at least for moving blocks. libvpx is not needed: it is up to twice
as fast, but C.

On a Mac with ARM that was busy with other things, `rusty_vp9` takes 6.4 ms a frame at 1080p and 3.1 ms at 720p, and
gets the same pictures. The slowest frame took 30 ms, which the 4 pictures that wait make up for. With such frames, none
came too late in 1080p60, even after 40 jumps and on half a processor. Two things are slow:

- **Jumps** decode everything since the last frame that needs no other. That can be 4 seconds of film, and then takes a second.
- **4K60** needs about 4 times as long as 1080p60, so 26 ms a frame on that Mac. It needs a thread for each column of
  tiles, of which films of that size can have up to 16, and NEON for the transforms and the loop filter.

What else we know of it and the others:

- **What it is made of:** `rusty_vp9` has no dependencies, build scripts or macros, and the published source is that of its repository. Parts of it
  follow libvpx, but it does not come with its licence, so [we add that](../../crates/media/NOTICE.md).
- **Fuzzing** with the address sanitizer found no access outside of memory in any of them. A few bytes could make
  `lewton` take gigabytes for the code books of Vorbis, so we look at their sizes first. It found additions that overflow in
  the inverse transform with broken films, which wrap in a release build, as in C.
- **Limits:** no pictures larger than 4096x2304, which is checked for every frame before the decoder sees it. A film fails if
  a frame takes longer than 5 seconds. Files stop loading after 150 MB if their server cannot send parts of them.

`rusty_vp9` is young, as all of them are, so each decoder is behind a trait of ours and can be replaced.

**Not taken.** `rav1d` has only the C interface of dav1d, so calling it is unsafe, and needs `nasm`. Symphonia has most
sound formats, but its licence, MPL-2.0, is not in `deny.toml`, and we do not need it. `libvpx`, `dav1d` and FFmpeg are
C, and stay the way out if nothing in Rust is fast enough.

## H.264 and AAC come from the system

Much of the web outside of YouTube is MP4 with H.264 and AAC. **On macOS, the system decodes both**, with VideoToolbox and
AudioToolbox. Spook ships no decoder for them, and the graphics card saves power. Apple's are closed-source, but part of the
system, like its windows. **On Linux, `canPlayType` and `isTypeSupported` say no**, until there is a way there as well.

We ship none because of patents, which apply whatever language a decoder is written in and however free its licence. Those on
H.264 expired in Europe and Japan, and sources name dates from 2027 to 2030 for the United States. Those on the simple form of
AAC seem to have expired everywhere, but Via LA still sells licences. This is what we read, not legal advice.

These decoders are written in C and C++, get data from strangers, and had faults that were used for attacks. So:

- **Our reader checks everything first**, in `mpeg.rs`: the sizes of boxes and frames, that each unit lies within its frame,
  and what the parameters say. Only 8 bits, the usual colors and the size limit of all others pass. Of a frame, the system
  gets the slices and nothing else, and never a file.
- **`unsafe` stays in one module**, `system.rs`, as both have only a C interface. It gives one frame to the system and waits
  for it, copies the picture, and decides nothing. Each call says why it is right. The bindings are those of `objc2`
  (Zlib, Apache-2.0 or MIT), which the window uses as well.
- **Pages must not reach them.** They are behind the same traits as the other decoders. Once pages have processes of their
  own ([0015](0015-process-isolation.md)), the sandbox of those allows neither framework, and frames go to a process that
  only decodes. That is so with `--separate-pages`. Without it, they run in the process of the browser, like all decoders.

## No protected films

Encrypted Media Extensions need a module such as Widevine, which is closed-source. Netflix and others like it stay out of
reach.

## Threads

```text
network or SourceBuffer -> reader -> decoder of pictures -> at most 4 pictures -> painter
                                  -> decoder of sound    -> 0.2 s of sound     -> sound card
```

- **The page** has the state that scripts see, and sends orders. It never decodes, and never waits for who does.
- **Each player has a thread** that reads and decodes sound, and one for pictures if it has any. The decoders may use
  more for tiles.
- **The clock is the sound card:** how much it has played, less its delay. Without sound, or without a sound card, it is
  that of the system. Pictures follow, and those that come too late are dropped and counted.
- **The painter takes the picture** whose time has come, just as it takes the offsets of [scrolling](0009-scrolling.md). A
  new picture needs no script, style, layout or display list, and only its place is drawn again.
- **Pictures stay in YUV** until they are drawn, which takes less than half the memory of RGBA.
- **Nobody looks, nobody decodes.** In a hidden tab only the sound goes on. Players that are paused for a while give
  their decoder back and keep the picture that they show.

All of it is a new crate, `spook-media`, which knows no documents, scripts, sockets or sound cards. It gets bytes and
orders, and gives pictures, sound and news. So it can move into the sandbox of [0015](0015-process-isolation.md) as a whole. Sound goes
to whoever embeds the engine: a sandbox must not open devices, and tests must be silent. The browser plays it with `cpal`
(Apache-2.0), which needs `libasound` on Linux. It also mixes the tabs, so muting one does not depend on its page.

A decoder that panics ends its player with `MEDIA_ERR_DECODE`, and nothing else. Sizes have a limit before anything is
allocated.

## Long files come in parts

If a server answers `Range` with 206 and says how long the file is, the player decides which part it needs, as only it
knows the lists of frames and what it has: `plan` in `player.rs`. Files of up to 4 MB still come as a whole.

- MP4 files that have their lists at the end start with those. WebM files only need their index for jumps.
- A film keeps 64 MB, and 16 MB in a tab that nobody sees. What a server sends beyond that is thrown away as it
  comes, even if the page has no time to stop it. Lists of frames, of 32 MB at most, are not counted.
- Some files have all their pictures before all their sound. While they play, they may have 150 MB.
- All parts have to be of one file: each says where it starts, and origin, kind of answer, length, `ETag` and
  `Last-Modified` stay the same. Otherwise the film ends with an error. `If-Range` asks for that, too, but never goes along
  to where a redirect leads, as it would tell one server what another one has.
- The network code hands on `Content-Range` and `ETag` in `Response::part`, which scripts never see, as servers of
  other origins do not allow that by themselves.

With a film of 330 seconds and 191 MB over 40 Mbit/s, the most memory went from 272 to 187 MB. With the lists at its end, the
first picture came after 0.2 seconds; before, all 191 MB had to come first.

**Missing:** the index of films in fragments (`sidx`), and jumps in WebM files without an index, which read all in between.

## Ogg

We read files with one stream of Vorbis or Opus, and Skeleton next to it, which is passed. `canPlayType` says yes to
`audio/ogg` with one of these two, and no to FLAC, Speex and Theora, and to `video/ogg` and `application/ogg`. Scripts
cannot append Ogg. Files with several streams, at once or after each other, are refused. If any part of the file can be
had, that is known before it plays. Otherwise it fails where the second stream begins.

The checksum, the number, the stream and the time of each page have to be right, or the file fails there. Only what is cut
off at the end is left out. A packet can have 1 MiB, and comments 16 MiB, which are counted but not kept.

There is no index. The last page tells how long the file is, and jumps guess a place, look at the time of the page there,
and guess again. Times are counted back from the end of each page, so they are the same after a jump. For Vorbis that
needs the length of each packet, which the modes at the end of its setup header tell.

## MP3

We read the files, and [`nanomp3-core`](https://github.com/robbie01/nanomp3) 0.2.0 decodes the frames (MIT or Apache-2.0,
no unsafe code, and no dependencies without its features). It is a port of minimp3. In the test files of that, which
have those of the standard among them, it is off by no more than what 16 bits round, and `fabric_mp3` is as good. Damaged
files (190,000 of them) made neither of them fail. Ten minutes take it 0.5 seconds.

- **Times:** a frame does not say when it is heard. If all are as long as each other, that follows from the place, and
  jumps are exact. For others, only reading from the start is. After a jump to what has not come yet, times are estimated
  with the index that most files have: in an hour, they are off by up to 14 seconds, and by that the length changes, too, at the
  end. As two counts cannot be there at once, what was loaded before such a jump is thrown away (`Event::Anew`).
- **Length:** what Xing, LAME, FFmpeg and Fraunhofer's encoder write into the first frame, and otherwise the size of the
  file, which is corrected while it loads. What LAME and FFmpeg added at both ends is not played.
- **Tags** are passed over without keeping them, however large their pictures are.
- **Media Source Extensions** take `audio/mpeg`, always in sequence, as the specification says.

An hour with 192 kbit/s (86 MB) takes 36 MB of memory in a hidden tab and 92 MB otherwise, 15 MB of which are Spook with an empty
page.

## Rules that pages meet

- Sound needs a click or key press first. Films without sound may start by themselves.
- A `SourceBuffer` holds 150 MB of pictures or 12 MB of sound, then throws away what was played and says
  `QuotaExceededError`. Players are made for these numbers of Chromium.
- We only say yes to what we can play, sizes and profiles included.

## Order

1. `spook-media` with WebM, VP9, Opus, VP8 and Vorbis, and `<video>` and `<audio>` with files. Done.
2. Media Source Extensions for WebM, with throwing away from the start. Done, except in workers. Then YouTube.
3. MP4 with VP9 and Opus, and on macOS with H.264 and AAC. Done.
4. Simple controls, painted with the element: `deck.rs` in the engine. Done.
5. AV1 in WebM and MP4. Done for files. Media Source Extensions say no to it: YouTube then takes it in place of VP9, and
   with 1080p and 60 pictures a second we lost 9% of them, and 0.6% with VP9 (4 processors, no graphics card).
6. Loading long files in parts, and MP3. Done, see below. Then WAV, and Ogg with Vorbis or Opus. Done. FLAC is next.
7. Sound and muting for tabs, full screen. Media keys are done on macOS, with `navigator.mediaSession`: the app shows what
   plays in the control center, without pictures so far. Linux needs MPRIS for it, and Windows its own.

[Web Audio](0023-web-audio.md) is built next to this and uses the same way to the sound card.

## What others taught us

- **[Ladybird](https://github.com/LadybirdBrowser/ladybird/pull/8655)** got YouTube to play with only WebM, VP9 and Opus, and
  added [MP4, H.264, AV1 and AAC](https://github.com/LadybirdBrowser/ladybird/pull/11251) later, for Twitch, old videos and
  8K. YouTube needs correct `buffered` ranges, `abort()` for seeking, and
  [`ended`](https://github.com/LadybirdBrowser/ladybird/pull/12496) to change at once when a script seeks, or it skips
  videos after advertisements. It turned Media Source Extensions on only once
  [buffers had limits](https://github.com/LadybirdBrowser/ladybird/pull/9673).
- **[Its pipeline](https://github.com/LadybirdBrowser/ladybird/blob/master/Documentation/MediaPipelineDesign.md)** is pulled
  by the end, with a thread for each decoder, and idle decoders are dropped. It first ran with the page and moved to a
  [process of its own](https://github.com/LadybirdBrowser/ladybird/pull/12181) half a year later. We draw that line at once.
- **[Chromium](https://chromium.googlesource.com/chromium/src/+/main/media/README.md)** lets the compositor ask for pictures
  and the sound card for sound, and takes the time from the sound. It
  [keeps sound devices out of the sandbox](https://chromium.googlesource.com/chromium/src/+/main/media/audio/README.md). It
  [chooses pictures](https://chromium.googlesource.com/chromium/src/+/main/media/filters/video_renderer_algorithm.h) by the
  time until the next refresh, so that each is shown equally long. Films with 24 pictures a second tremble otherwise.
