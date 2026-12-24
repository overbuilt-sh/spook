# 17. Video and audio

`<video>` and `<audio>` play nothing yet. This says with what they will, in which order we build it, and what stays out.
What is marked as open is not decided.

## What we play

| | Format | Decoder | Licence | Unsafe code |
|---|---|---|---|---|
| Video | VP9 | to be measured, see below | | |
| | AV1 | `av1oxide` | BSD-2-Clause | for SIMD |
| | VP8 | `fabric_vp8` | MIT or Apache-2.0 | none |
| Sound | Opus | `opus-decoder` | MIT or Apache-2.0 | none |
| | Vorbis | `lewton` | MIT or Apache-2.0 | none |
| | MP3 | `nanomp3` | MIT or Apache-2.0 | none |
| | FLAC | `claxon` | Apache-2.0 | little |
| | WAV | ours | | none |
| Both | H.264, AAC | open, see below | | |

Containers are WebM, MP4, Ogg, and the bare files of MP3, FLAC and WAV. We write the readers for WebM and MP4: Media Source
Extensions hand over pieces that end anywhere, with rules of their own about what may be in them, while
`matroska-demuxer` and `re_mp4` read whole files. One reader then serves files and pieces.

All of this is Rust. The files come from strangers, so that matters more here than the last bit of speed.

**VP9** is what YouTube has for nearly everything, and there are several decoders in Rust, all from this year:

| | Licence | Unsafe code | Threads | SIMD |
|---|---|---|---|---|
| `filmcraft-vp9` | MIT or Apache-2.0 | forbidden | tiles and frames | left to the compiler |
| `fabric_vp9` | MIT or Apache-2.0 | none | none | left to the compiler |
| `rusty_vp9` | Apache-2.0 | 215 places | none | AVX2, and part of it for ARM |
| `vp9dec` | MIT | 213 places | tiles | AVX2 |

We measure them on the same films, at 720p60 and 1080p60, and take the safest one that keeps up on a computer with ARM and
one with x86. They are young, so each decoder is behind a trait of ours and can be replaced.

**Not taken.** `rav1d` has only the C interface of dav1d, so calling it is unsafe, and needs `nasm`. Symphonia has most
sound formats, but its licence, MPL-2.0, is not in `deny.toml`, and we do not need it. `libvpx`, `dav1d` and FFmpeg are
C, and stay the way out if nothing in Rust is fast enough.

## Open: H.264 and AAC

Much of the web outside of YouTube is H.264 with AAC. The code is no problem, but patents are, whatever language a decoder
is written in and however free its licence:

- **H.264:** expired in Europe and Japan. For the United States, sources name dates from 2027 to 2030.
- **AAC:** those on the simple form, AAC-LC, seem to have expired everywhere. HE-AAC has some in the United States until late
  2027. Via LA still sells licences for all of them.

This is what we read, not legal advice. The ways are:

1. **The decoders of the system:** VideoToolbox and AudioToolbox on macOS, and FFmpeg on Linux if it is installed. Spook
   ships no decoder, and the graphics card saves power. Apple's are closed-source, but part of the system, like its windows.
2. **Decoders in Rust** inside of Spook. The same everywhere, but we would be the ones who ship them.
3. **Neither.** Films in these formats do not play, as in Chromium without Google's additions.

Ladybird does the first. Until this is decided, `canPlayType` and `isTypeSupported` say no to both.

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

## Rules that pages meet

- Sound needs a click or key press first. Films without sound may start by themselves.
- A `SourceBuffer` holds 150 MB of pictures or 12 MB of sound, then throws away what was played and says
  `QuotaExceededError`. Players are made for these numbers of Chromium.
- We only say yes to what we can play, sizes and profiles included.

## Order

1. `spook-media` with WebM, VP9, Opus, VP8 and Vorbis, and `<video>` and `<audio>` with files.
2. Media Source Extensions for WebM, with throwing away from the start, then YouTube.
3. MP4 with AV1, then MP3, Ogg, FLAC and WAV.
4. Controls, sound and muting for tabs, media keys, full screen.
5. H.264 and AAC, as decided.
6. Web Audio.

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
