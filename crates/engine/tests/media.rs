//! Films and sound in pages. The files are described in
//! `crates/media/tests/README.md`.

use spook_engine::media::{Mixer, RATE};
use spook_engine::{Can, Key, MediaCommand, Modifiers, Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Two seconds of 64 by 48 pixels. After the first of them, it is white and
/// beeps for 200 ms.
const VP9: &[u8] = include_bytes!("../../media/tests/flash-vp9-opus.webm");
const MP3: &[u8] = include_bytes!("../../media/tests/beep-uneven.mp3");
const VP8: &[u8] = include_bytes!("../../media/tests/flash-vp8-vorbis.webm");

/// Serves a page, and films that start wherever they are asked to.
fn serve(page: &'static str) -> Url {
    serve_with_redirect(page, None)
}

fn serve_with_redirect(page: &'static str, redirect: Option<Url>) -> Url {
    serve_counted(page, redirect).0
}

fn serve_counted(page: &'static str, redirect: Option<Url>) -> (Url, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            while !request.ends_with("\r\n\r\n") {
                if reader.read_line(&mut request).unwrap_or(0) == 0 {
                    break;
                }
            }
            let request = request.to_lowercase();
            let path = request.split(' ').nth(1).unwrap_or_default();
            if path.ends_with(".webm") {
                count.fetch_add(1, Ordering::Relaxed);
            }
            if matches!(path, "/late-error.vtt" | "/late-open.vtt" | "/late.webm") {
                let open = path == "/late-open.vtt";
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(350));
                    if open {
                        let body = "WEBVTT\n\n00:00.000 --> 00:01.000\nlate";
                        let _ = write!(
                            reader.get_mut(),
                            "HTTP/1.1 200 OK\r\nContent-Type: text/vtt\r\nAccess-Control-Allow-Origin: *\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        return;
                    }
                    let _ = write!(
                        reader.get_mut(),
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                });
                continue;
            }
            if path == "/redirect.vtt"
                && let Some(place) = &redirect
            {
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 302 Found\r\nLocation: {place}\r\n\
                     Content-Length: 0\r\nConnection: close\r\n\r\n"
                );
                continue;
            }
            if matches!(
                path,
                "/closed.vtt"
                    | "/open.vtt"
                    | "/placed.vtt"
                    | "/region.vtt"
                    | "/styled.vtt"
                    | "/priority.vtt"
                    | "/important.vtt"
                    | "/reference.vtt"
                    | "/plain.vtt"
                    | "/media.vtt"
                    | "/tags.vtt"
            ) {
                let priority;
                let body = if path == "/tags.vtt" {
                    "WEBVTT\n\nSTYLE\n\
                     @media (max-height: 400px) { ::cue(b) { background: lime } }\n\n\
                     00:00.000 --> 00:05.000\n<lang en><b>ABC</b><i>DEF</i></lang>"
                } else if path == "/media.vtt" {
                    "WEBVTT\nNOTE\nNo blank lines before the first cue\nSTYLE\n\
                     ::cue { color: red }\n\
                     @media only screen and (max-height: 1000px) { ::cue { color: green } }\n\
                     @media only screen and (max-height: 400px) { ::cue { background: green } }\n}\n\
                     @media only screen and (max-height: 100px) { ::cue { background: red } }\n\
                     00:00.000 --> 00:05.000\nThis <i>is</i> a <b>test</b> subtitle"
                } else if matches!(path, "/priority.vtt" | "/important.vtt" | "/reference.vtt") {
                    let rules = match path {
                        "/priority.vtt" => "STYLE\n::cue { opacity: .5 }\n::cue { color: green }\n\n",
                        "/important.vtt" => {
                            "STYLE\n::cue { opacity: .5 }\n::cue { color: green !important }\n\n"
                        }
                        _ => "",
                    };
                    let second = if rules.is_empty() { "" } else { "STYLE\n::cue { background: green }\n\n" };
                    priority = format!(
                        "WEBVTT\n\nNOTE\nTwo style blocks\n\n{rules}{second}\
                         00:00.000 --> 00:05.000\n<v One>This <i>is</i> a <b>test</b> subtitle\n\n\
                         00:00.000 --> 00:05.000\n<v Two>Here <i>is</i> a <b>second</b> subtitle"
                    );
                    priority.as_str()
                } else if path == "/styled.vtt" {
                    "WEBVTT\n\nSTYLE\n::cue { color: green }\n\n\
                     00:00.000 --> 00:01.000\nA <i>first</i> <b>cue</b>"
                } else if path == "/plain.vtt" {
                    "WEBVTT\n\n00:00.000 --> 00:01.000\nA <i>second</i> <b>cue</b>"
                } else if path == "/region.vtt" {
                    "WEBVTT\n\nREGION\nid:r width:50% lines:1 regionanchor:0%,0% viewportanchor:50%,0%\n\n\
                     00:00.000 --> 00:01.000 region:r\nHi"
                } else if path == "/placed.vtt" {
                    "WEBVTT\n\n00:00.000 --> 00:01.000 line:0 position:0%,line-left size:50% align:left\nHi"
                } else {
                    "WEBVTT\n\n00:00.000 --> 00:01.000\nspeech"
                };
                let cors = if path == "/open.vtt" { "Access-Control-Allow-Origin: *\r\n" } else { "" };
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: text/vtt\r\n{cors}Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                continue;
            }
            let from = request.split_once("range: bytes=").and_then(|(_, range)| range.split_once('-'));
            let from: Option<usize> = from.and_then(|(from, _)| from.parse().ok());
            let (status, kind, body) = match path {
                "/" => ("200 OK", "text/html", page.as_bytes()),
                "/vp9.webm" | "/stall.webm" => ("206 Partial Content", "video/webm", VP9),
                "/beep.mp3" => ("206 Partial Content", "audio/mpeg", MP3),
                "/vp8.webm" => ("206 Partial Content", "video/webm", VP8),
                // No more than some bytes for each request, and another film from the
                // second on. Those are told apart by where they start.
                "/pieces.webm" | "/changes.webm" | "/moves.webm" => {
                    ("206 Partial Content", "video/webm", VP9)
                }
                "/other.webm" => ("200 OK", "video/webm", &b"This is something else."[..]),
                _ => ("404 Not Found", "text/html", &b"missing"[..]),
            };
            let from = from.filter(|_| status.starts_with("206")).unwrap_or(0).min(body.len());
            let is_later = from > 0;
            let mut end = body.len();
            let mut tag = "\"a\"";
            let mut stream = reader.into_inner();
            if matches!(path, "/pieces.webm" | "/changes.webm" | "/moves.webm") {
                end = end.min(from + 3000);
                // Only the address itself hears what it said before.
                assert_eq!(request.contains("if-range: \"a\""), is_later, "{request}");
            }
            match path {
                "/changes.webm" if is_later => tag = "\"b\"",
                "/moves.webm" if is_later => {
                    let place = format!("http://localhost:{}/vp9.webm", stream.local_addr().unwrap().port());
                    let head = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {place}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.write_all(head.as_bytes());
                    continue;
                }
                "/vp9.webm" => assert!(!request.contains("if-range"), "{request}"),
                _ => {}
            }
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\nETag: {tag}\r\nConnection: close\r\n\r\n",
                end - from,
                end - 1,
                body.len()
            );
            if path == "/stall.webm" {
                let _ = stream.write_all(head.as_bytes());
                // Nothing follows until the other side gives up.
                std::thread::spawn(move || _ = std::io::copy(&mut stream, &mut std::io::sink()));
                continue;
            }
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body[from..end]));
        }
    });
    (url, requests)
}

fn load(url: Url, mixer: Option<Arc<Mixer>>) -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.set_mixer(mixer);
    page.navigate(url);
    page.wait();
    page
}

/// Runs a script until it returns something.
fn run(page: &mut Page, script: &str) -> String {
    page.evaluate(&format!(
        "var result = undefined; (async () => {{ {script} }})().then(it => result = String(it), it => result = 'failed: ' + it)"
    ))
    .unwrap();
    page.run_until(Duration::from_secs(20), &mut |page| page.evaluate("result").unwrap() != "undefined");
    page.evaluate("result").unwrap()
}

#[test]
fn selectors_follow_what_a_film_does() {
    let url = serve(
        "<style>div { color: black } div:has(:playing) { color: lime } div:has(:seeking) { color: blue }
         video:muted { opacity: .5 }</style>
         <div><video preload=none></video></div><p>:</p>",
    );
    let mut page = load(url, None);
    let script = "const v = document.querySelector('video'), p = document.querySelector('p');
        const names = ['playing', 'paused', 'seeking', 'muted', 'buffering', 'stalled', 'volume-locked'];
        const is = it => names.filter(name => it.matches(':' + name)).join('+');
        const color = () => getComputedStyle(v.parentNode).color.replace('rgb', '');
        const log = [is(p) + '.', is(v), color()];
        v.setAttribute('muted', ''); log.push(is(v), getComputedStyle(v).opacity);
        v.muted = false; log.push(is(v)); v.muted = true; v.removeAttribute('muted'); log.push(is(v));
        v.play().catch(() => 0); log.push(is(v), color());
        v.load(); log.push(is(v), color());
        await new Promise(done => { v.oncanplaythrough = done; v.preload = 'auto'; v.src = 'vp9.webm' });
        v.currentTime = 1; log.push(is(v), color());
        await new Promise(done => v.onseeked = done); log.push(is(v));
        await v.play(); log.push(is(v).startsWith('playing+muted'));
        v.src = ''; log.push(is(v));
        return log.join(' ')";
    let wanted = ". paused (0, 0, 0) paused+muted 0.5 paused paused+muted playing+muted (0, 255, 0) \
        paused+muted (0, 0, 0) paused+seeking+muted (0, 0, 255) paused+muted true paused+muted";
    assert_eq!(run(&mut page, script), wanted);
}

#[test]
fn preload_none_waits_for_play_and_resumes_only_once() {
    let (url, requests) = serve_counted("<video muted preload=none src=vp9.webm></video>", None);
    let mut page = load(url, None);
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    let script = "const v = document.querySelector('video'), log = [v.networkState, v.readyState];
        v.onloadstart = () => log.push('reselected');
        await Promise.all([v.play(), v.play()]);
        return [...log, v.paused]";
    assert_eq!(run(&mut page, script), "1,0,false");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn play_from_loadstart_preserves_initial_idle_suspend() {
    let (url, requests) = serve_counted("<video muted preload=none></video>", None);
    let mut page = load(url, None);
    let script = "const v = document.querySelector('video'), log = [];
        const playing = new Promise((resolve, reject) => {
            v.onloadstart = () => {
                log.push('loadstart');
                v.play().then(resolve, reject);
            };
        });
        v.onsuspend = () => {
            log.push('suspend', v.networkState, v.readyState);
            v.onsuspend = null;
        };
        v.onloadedmetadata = () => log.push('metadata');
        v.src = 'vp9.webm';
        await playing;
        return log";
    assert_eq!(run(&mut page, script), "loadstart,suspend,1,0,metadata");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn replacing_a_suspended_source_discards_its_pending_resume() {
    let (url, requests) = serve_counted("<video muted preload=none></video>", None);
    let mut page = load(url, None);
    let script = "const v = document.querySelector('video'), log = [];
        const done = new Promise((resolve, reject) => {
            v.onloadstart = () => {
                v.onloadstart = null;
                v.play().then(() => log.push('stale'), e => log.push(e.name));
            };
            v.onsuspend = () => {
                v.onsuspend = null;
                v.src = 'vp8.webm';
                v.play().then(resolve, reject);
            };
        });
        v.src = 'vp9.webm';
        await done;
        return [...log, v.currentSrc.endsWith('/vp8.webm')]";
    assert_eq!(run(&mut page, script), "AbortError,true");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn immediate_play_wakes_offscreen_lazy_selection_before_its_microtask() {
    let (url, requests) = serve_counted(
        "<video muted loading=lazy preload=none style='position:absolute;top:100000px'></video>",
        None,
    );
    let mut page = load(url, None);
    let script = "const v = document.querySelector('video'), log = [];
        v.onloadstart = () => log.push('loadstart');
        v.src = 'vp9.webm';
        await v.play();
        return [...log, v.paused]";
    assert_eq!(run(&mut page, script), "loadstart,false");
    assert_eq!(requests.load(Ordering::Relaxed), 1);
}

#[test]
fn initial_tracks_settle_before_canplay_and_removal_releases_the_wait() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = r#"
        const v = document.querySelector('video');
        const states = [];
        for (const remove of [false, true]) {
            const t = document.createElement('track');
            t.default = true;
            // The second insertion is after the initial automatic selection.
            if (remove) t.track.mode = 'hidden';
            t.src = 'late-error.vtt';
            v.append(t);
            v.onloadeddata = () => { if (remove) t.remove(); };
            const ready = new Promise(resolve => v.oncanplaythrough = resolve);
            v.src = 'vp9.webm';
            await ready;
            states.push(t.readyState, v.readyState);
            t.remove();
        }
        return states;
    "#;
    assert_eq!(run(&mut page, script), "3,4,0,4");
}

/// The color at a place of the page.
fn pixel(page: &mut Page, [x, y]: [u32; 2]) -> [u8; 3] {
    let mut pixels = vec![0; 200 * 100 * 4];
    page.render(&mut pixels, 200, 100, 1.0);
    let at = ((y * 200 + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

const EVENTS: &str = "const film = document.querySelector('video'), log = [];
    const next = name => new Promise(done => film.addEventListener(name, done, { once: true }));
    for (const name of ['loadstart', 'durationchange', 'resize', 'loadedmetadata', 'loadeddata', 'canplay',
        'canplaythrough', 'play', 'playing', 'pause', 'seeking', 'seeked', 'ended', 'error', 'emptied'])
        film.addEventListener(name, () => {
            // Once more if the file is not as long as it says, at any time until it is all there.
            if (name !== 'durationchange' || !log.includes(name)) log.push(name);
        });";

#[test]
fn load_settles_paused_play_batches_before_pending_replay() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video'), log = [];
        const play = id => v.play().then(() => log.push(id), e => log.push(id + ':' + e.name));
        v.src = 'vp9.webm';
        v.onpause = () => log.push('stale-pause');
        play('a'); play('b'); v.pause();
        play('c'); v.pause();
        play('d'); v.load();
        await Promise.resolve();
        log.push('checkpoint');
        await play('replay');
        return [...log, v.paused]";
    assert_eq!(
        run(&mut page, script),
        "a:AbortError,b:AbortError,c:AbortError,d:AbortError,checkpoint,replay,false"
    );
}

#[test]
fn replacing_src_preserves_queued_success_and_roots_replay_through_allocations() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video'), log = [];
        v.src = 'vp9.webm';
        await new Promise(done => v.oncanplaythrough = done);
        const play = id => v.play().then(() => log.push(id), e => log.push(id + ':' + e.name));
        v.onplaying = () => log.push('playing');
        play('ready');
        v.src = 'vp8.webm';
        play('paused'); v.pause();
        play('pending');
        for (let i = 0; i < 100000; ++i) globalThis.latest = {i};
        v.src = 'vp9.webm';
        const replay = play('replay');
        await Promise.resolve();
        log.push('checkpoint');
        await replay;
        return log";
    assert_eq!(
        run(&mut page, script),
        "ready,paused:AbortError,pending:AbortError,checkpoint,playing,replay"
    );
}

#[test]
fn adopted_video_keeps_parent_callbacks_and_handles_after_its_frame_closes() {
    let mut page = load(serve("<iframe srcdoc='<video muted></video>'></iframe>"), None);
    let script = "const frame = document.querySelector('iframe');
        const v = frame.contentDocument.querySelector('video'), log = [];
        const ready = new Promise(done => v.oncanplaythrough = done);
        v.src = new URL('vp9.webm', location.href).href; await ready;
        const cancelled = v.requestVideoFrameCallback(() => log.push('cancelled'));
        const delivered = new Promise(done => v.requestVideoFrameCallback((now, data) => {
            log.push(data.mediaTime >= 1, data.presentationTime <= now);
            done();
        }));
        document.body.appendChild(document.adoptNode(v));
        frame.remove();
        v.cancelVideoFrameCallback(cancelled);
        for (let i = 0; i < 100000; ++i) globalThis.latest = {i};
        log.push(v.ownerDocument === document, v.readyState >= 2);
        v.currentTime = 1.1;
        await delivered;
        return log";
    assert_eq!(run(&mut page, script), "true,true,true,true");
}

#[test]
fn adoption_into_an_inert_document_suspends_callbacks_until_return() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video'), log = [];
        const inert = document.implementation.createHTMLDocument('');
        const first = new Promise(done => v.requestVideoFrameCallback(() => {
            inert.adoptNode(v);
            requestAnimationFrame(() => done());
        }));
        const second = new Promise(done => v.requestVideoFrameCallback(() => {
            log.push(v.ownerDocument === document); done();
        }));
        v.src = 'vp9.webm';
        await first;
        log.push(v.ownerDocument === inert);
        document.body.appendChild(document.adoptNode(v));
        v.currentTime = 1.1;
        await second;
        return log";
    assert_eq!(run(&mut page, script), "true,true");
}

#[test]
fn removing_the_video_frame_during_dispatch_stops_the_remaining_snapshot() {
    let mut page = load(serve("<iframe srcdoc='<video muted></video>'></iframe>"), None);
    let script = "const frame = document.querySelector('iframe'), log = [];
        const v = frame.contentDocument.querySelector('video');
        const done = new Promise(resolve => v.requestVideoFrameCallback(() => {
            log.push('first'); frame.remove();
            requestAnimationFrame(() => resolve());
        }));
        v.requestVideoFrameCallback(() => log.push('stale'));
        v.src = new URL('vp9.webm', location.href).href;
        await done;
        return log";
    assert_eq!(run(&mut page, script), "first");
}

#[test]
fn closing_a_callback_realm_preserves_other_callbacks_on_a_surviving_video() {
    let url = serve(
        "<video muted></video><iframe srcdoc='<script>function wrap(f){return () => f()}</script>'></iframe>",
    );
    let mut page = load(url, None);
    let script = "const frame = document.querySelector('iframe'), v = document.querySelector('video');
        let hit = false;
        v.requestVideoFrameCallback(frame.contentWindow.wrap(() => hit = true));
        const done = new Promise(resolve => v.requestVideoFrameCallback(resolve));
        frame.remove();
        v.src = 'vp9.webm';
        await done;
        return hit";
    assert_eq!(run(&mut page, script), "false");
}

#[test]
fn video_callback_survives_allocation_pressure_before_loading() {
    let mut page = load(serve("<video muted></video>"), None);
    page.evaluate("const v = document.querySelector('video'); let delivered = false;").unwrap();
    page.evaluate("v.requestVideoFrameCallback(() => delivered = true);").unwrap();
    // Only the element owns the callback. Even a WeakRef would retain it
    // during a young collection.
    page.evaluate("for (let i = 0; i < 100000; i++) globalThis.latest = {i};").unwrap();
    let script = "v.src = 'vp9.webm';
        await new Promise(resolve => v.onloadeddata = resolve);
        await new Promise(resolve => requestAnimationFrame(resolve));
        return delivered;";
    assert_eq!(run(&mut page, script), "true");
}

#[test]
fn video_sources_recheck_the_frame_viewport_only_on_reload() {
    let mut page = load(serve("<iframe width=300 srcdoc='<video muted></video>'></iframe>"), None);
    let script = r#"
        const frame = document.querySelector('iframe');
        const video = frame.contentDocument.querySelector('video');
        const loaded = () => new Promise(resolve => video.onloadeddata = resolve);
        video.getBoundingClientRect();
        const first = loaded();
        video.innerHTML = '<source src="vp9.webm" media="(min-width: 250px)"><source src="vp8.webm">';
        await first;
        const path = () => new URL(video.currentSrc).pathname;
        const log = [path()];
        frame.width = 150;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        log.push(path());
        const second = loaded();
        video.load();
        await second;
        return [...log, path()].join();
    "#;
    assert_eq!(run(&mut page, script), "/vp9.webm,/vp9.webm,/vp8.webm");
}

#[test]
fn video_callbacks_follow_pictures_and_can_cancel_during_dispatch() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = r#"
        const v = document.querySelector('video'), log = [];
        const first = new Promise(resolve => {
            const id = v.requestVideoFrameCallback((now, data) => {
                v.cancelVideoFrameCallback(cancel);
                log.push(data.width, data.height, data.presentedFrames > 0,
                         data.presentationTime <= now, data.expectedDisplayTime >= data.presentationTime);
                requestAnimationFrame(stamp => {
                    log.push(stamp === now);
                    resolve(data);
                });
            });
            const cancel = v.requestVideoFrameCallback(() => log.push('cancelled'));
            log.push(id !== cancel);
        });
        v.src = 'vp9.webm';
        const a = await first;
        const next = new Promise(resolve => v.requestVideoFrameCallback((now, data) => {
            log.push(data.mediaTime > a.mediaTime, data.presentedFrames > a.presentedFrames);
            resolve();
        }));
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        log.push('paused');
        v.currentTime = 1.1;
        await next;
        return log.join();
    "#;
    assert_eq!(run(&mut page, script), "true,64,48,true,true,true,true,paused,true,true");
}

#[test]
fn hidden_video_callbacks_wait_for_the_last_seek_and_keep_cancellation() {
    let mut page = load(serve("<video muted></video>"), None);
    let setup = "const v = document.querySelector('video'), seen = [];
        const sample = (_, data) => seen.push(data.mediaTime >= 1 && data.mediaTime <= 1.25);
        const seekVideo = time => new Promise(done => { v.onseeked = done; v.currentTime = time });";
    page.evaluate(setup).unwrap();
    let script = "const ready = new Promise(done => v.requestVideoFrameCallback(done));
        v.src = 'vp9.webm'; await ready;
        v.requestVideoFrameCallback(sample);
        return v.paused";
    assert_eq!(run(&mut page, script), "true");
    page.set_hidden(true);
    let script = "const id = v.requestVideoFrameCallback(() => seen.push('cancelled'));
        await seekVideo(.5);
        v.cancelVideoFrameCallback(id);
        v.requestVideoFrameCallback(sample);
        await seekVideo(1.25);
        return [seen.length, v.currentTime, v.paused]";
    assert_eq!(run(&mut page, script), "0,1.25,true");
    page.set_hidden(false);
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate("seen.length").unwrap() == "2");
    assert_eq!(page.evaluate("seen.join()").unwrap(), "true,true");
}

#[test]
fn hidden_playback_advances_without_delivering_video_samples() {
    let mut page = load(serve("<video muted></video>"), None);
    page.evaluate("const v = document.querySelector('video'), samples = [];").unwrap();
    let setup = "const first = new Promise(done => v.requestVideoFrameCallback(done));
        v.src = 'vp9.webm'; await first;
        return v.currentTime";
    assert_eq!(run(&mut page, setup), "0");
    page.set_hidden(true);
    let script = "v.requestVideoFrameCallback((_, data) => samples.push(data.mediaTime > 0));
        const advanced = new Promise(done => v.ontimeupdate = () => {
            if (v.currentTime >= .3) done();
        });
        await v.play(); await advanced;
        const playing = !v.paused;
        v.pause();
        return [playing, v.currentTime >= .3, samples.length]";
    assert_eq!(run(&mut page, script), "true,true,0");
    page.set_hidden(false);
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate("samples.length").unwrap() == "1");
    assert_eq!(page.evaluate("samples.join()").unwrap(), "true");
}

#[test]
fn video_callbacks_registered_during_playback_wait_for_the_next_picture() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = r#"
        const v = document.querySelector('video');
        const frames = [];
        const done = new Promise(resolve => {
            function collect(now, data) {
                frames.push(data);
                if (frames.length < 3) v.requestVideoFrameCallback(collect);
                else resolve();
            }
            v.requestVideoFrameCallback(collect);
        });
        v.src = 'vp9.webm';
        await v.play();
        await done;
        v.pause();
        return frames.every((frame, i) => !i ||
            (frame.mediaTime > frames[i-1].mediaTime &&
             frame.presentedFrames > frames[i-1].presentedFrames));
    "#;
    assert_eq!(run(&mut page, script), "true");
}

#[test]
fn video_metadata_tracks_presentations_across_repeated_seeks_and_rate_changes() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video');
        const frame = () => new Promise(done => v.requestVideoFrameCallback((now, data) => {
            done({now, ...data});
        }));
        const seekFrame = async time => {
            const sample = frame(), sought = new Promise(done => v.onseeked = done);
            v.currentTime = time; await sought;
            return sample;
        };
        const loaded = new Promise(done => v.oncanplaythrough = done);
        v.src = 'vp9.webm'; await loaded;
        v.playbackRate = 0;
        const a = await seekFrame(1.1), b = await seekFrame(1.1);
        const c = await seekFrame(.25);
        const next = frame();
        await v.play();
        await new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
        v.playbackRate = 4;
        const d = await next; v.pause();
        const samples = [a, b, c, d];
        return [a.mediaTime === b.mediaTime, c.mediaTime < b.mediaTime, d.mediaTime > c.mediaTime,
            samples.every((s, i) => s.presentationTime <= s.now &&
                s.expectedDisplayTime >= s.presentationTime && (!i ||
                (s.presentedFrames > samples[i-1].presentedFrames &&
                 s.presentationTime >= samples[i-1].presentationTime)))]";
    assert_eq!(run(&mut page, script), "true,true,true,true");
}

#[test]
fn zero_rate_holds_the_timeline_without_pausing_or_blocking_seeks() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = r#"
        const v = document.querySelector('video');
        let pauses = 0;
        v.onpause = () => pauses++;
        v.src = 'vp9.webm';
        await v.play();
        v.playbackRate = 0;
        const held = v.currentTime;
        await new Promise(resolve => setTimeout(resolve, 150));
        const stopped = v.currentTime === held && !v.paused;
        const seek = new Promise(resolve => v.onseeked = resolve);
        v.currentTime = 0.7;
        await seek;
        const after = v.currentTime;
        await new Promise(resolve => setTimeout(resolve, 150));
        const sought = Math.abs(after - 0.7) < 0.001 && v.currentTime === after;
        v.playbackRate = 1;
        await new Promise(resolve => v.ontimeupdate = () => {
            if (v.currentTime > after) resolve();
        });
        return [stopped, sought, pauses, v.paused].join();
    "#;
    assert_eq!(run(&mut page, script), "true,true,0,false");
}

#[test]
fn films_play_to_the_end() {
    for name in ["vp9.webm", "vp8.webm"] {
        let mut page = load(serve("<style>body { margin: 0 } video { display: block }</style><video>"), None);
        let script = format!(
            "{EVENTS} film.src = '{name}'; log.push(film.networkState);
            await next('canplaythrough');
            log.push(film.videoWidth, film.videoHeight, film.duration.toFixed(1), film.readyState, film.paused);
            log.push(film.buffered.length, film.buffered.end(0) === film.duration);
            film.currentTime = 1.1; log.push(film.seeking);
            await next('seeked'); log.push(film.currentTime);
            film.playbackRate = 4;
            const promise = film.play(); await promise; await next('ended');
            log.push(film.ended, film.paused, film.currentTime === film.duration, film.played.length);
            return log.join()"
        );
        assert_eq!(
            run(&mut page, &script),
            "3,loadstart,durationchange,resize,loadedmetadata,loadeddata,canplay,canplaythrough,\
             64,48,2.0,4,true,1,true,true,seeking,seeked,1.1,play,playing,pause,ended,true,true,true,1",
            "{name}"
        );
    }
}

#[test]
fn adopting_a_video_with_a_pending_track_requeues_selection_and_list_changes() {
    let url = serve("<iframe srcdoc='<video><track></video>'></iframe>");
    let mut page = load(url, None);
    let script = "const frame = document.querySelector('iframe'), log = [];
        const v = frame.contentDocument.querySelector('video'), t = v.firstElementChild;
        const list = v.textTracks, track = t.track;
        list.onchange = () => log.push(track.mode);
        t.src = new URL('late-open.vtt', location.href).href;
        track.mode = 'hidden';
        await Promise.resolve();
        log.push(t.readyState);
        const ready = new Promise(done => {
            t.onload = t.onerror = e => done(e.type);
        });
        track.mode = 'showing'; track.mode = 'hidden';
        document.body.appendChild(document.adoptNode(v));
        frame.remove();
        log.push(await ready, list === v.textTracks, list[0] === track, track.cues[0].text);
        const changed = new Promise(done => list.addEventListener('change', done, {once:true}));
        track.mode = 'showing'; await changed;
        return log";
    assert_eq!(run(&mut page, script), "1,hidden,load,true,true,late,showing");
}

#[test]
fn moving_a_loading_track_rechecks_destination_cors_and_preserves_script_cues() {
    let other = serve("");
    let url = serve("<video></video><iframe srcdoc='<video crossorigin=anonymous></video>'></iframe>");
    let mut page = load(url, None);
    let script = "const frame = document.querySelector('iframe'), log = [];
        const from = frame.contentDocument.querySelector('video'), to = document.querySelector('video');
        const t = from.ownerDocument.createElement('track'), track = t.track;
        const next = () => new Promise(done => { t.onload = t.onerror = e => done(e.type) });
        t.src = '$other/late-open.vtt'; track.mode = 'hidden';
        const own = new VTTCue(2, 3, 'own'); track.addCue(own);
        from.append(t); await Promise.resolve();
        log.push(t.readyState);
        const blocked = next();
        to.append(document.adoptNode(t));
        log.push(await blocked, t.readyState, track.cues.length, track.cues[0] === own);
        const allowed = next(); to.crossOrigin = 'anonymous';
        log.push(await allowed, track.cues.length, track.cues[0].text);
        t.remove();
        return [...log, t.readyState, track.cues.length, track.cues[0] === own]";
    let script = script.replace("$other/", other.as_str());
    assert_eq!(run(&mut page, &script), "1,error,3,1,true,load,2,late,0,1,true");
}

#[test]
fn removing_an_adopted_loading_track_does_not_publish_its_response() {
    let mut page = load(serve("<video></video><iframe srcdoc='<video></video>'></iframe>"), None);
    let script = "const frame = document.querySelector('iframe'), log = [];
        const v = document.querySelector('video'), t = document.createElement('track');
        t.src = new URL('late-open.vtt', location.href).href;
        t.track.mode = 'hidden';
        t.onload = t.onerror = e => log.push(e.type);
        v.append(t); await Promise.resolve(); log.push(t.readyState);
        frame.contentDocument.querySelector('video').append(t);
        await Promise.resolve(); log.push(t.readyState);
        t.remove();
        const barrier = document.createElement('track');
        barrier.track.mode = 'hidden'; barrier.src = 'late-error.vtt';
        const done = new Promise(resolve => barrier.onerror = resolve);
        v.append(barrier); await done;
        return [...log, t.readyState, t.track.cues.length]";
    assert_eq!(run(&mut page, script), "1,1,0,0");
}

#[test]
fn track_listeners_can_replace_sources_and_remove_a_pending_replacement() {
    let mut page = load(serve("<video></video>"), None);
    let script = "const v = document.querySelector('video'), el = document.createElement('track');
        const t = el.track, own = new VTTCue(2, 3, 'own'), log = [];
        let errors = 0;
        t.mode = 'hidden'; t.addCue(own);
        await new Promise(done => {
            el.onload = el.onerror = e => {
                log.push(e.type, el.readyState, t.cues.length, t.cues[0].text);
                if (e.type === 'error') {
                    if (++errors > 1) return done();
                    el.src = 'late-open.vtt';
                    log.push(el.readyState);
                    Promise.resolve().then(() => {
                        log.push(el.readyState);
                        el.remove();
                        log.push(el.readyState, t.cues[0] === own);
                        // Queue an error, then cancel it before the task runs.
                        // The same node will already be loading a new generation.
                        el.src = ''; v.append(el);
                        Promise.resolve().then(() => {
                            log.push(el.readyState);
                            el.remove(); el.src = 'plain.vtt'; v.append(el);
                        });
                    });
                } else if (t.cues[0].text === 'speech') {
                    const old = t.cues[0];
                    el.src = '';
                    log.push(el.readyState, old.track === null, t.cues[0] === own);
                } else {
                    el.remove();
                    log.push(el.readyState, t.cues.length, t.cues[0] === own);
                    done();
                }
            };
            el.src = 'closed.vtt'; v.append(el);
        });
        const barrier = document.createElement('track');
        barrier.track.mode = 'hidden'; barrier.src = 'late-error.vtt';
        await new Promise(done => { barrier.onerror = done; v.append(barrier) });
        return [...log, el.readyState, t.mode]";
    assert_eq!(
        run(&mut page, script),
        "load,2,2,speech,0,true,true,error,3,1,own,0,1,0,true,1,\
         load,2,2,A <i>second</i> <b>cue</b>,0,1,true,0,hidden"
    );
}

#[test]
fn track_files_require_same_origin_or_cors_including_after_redirects() {
    let other = serve("");
    let here = serve_with_redirect("<body>", Some(other.join("open.vtt").unwrap()));
    let mut page = load(here, None);
    let script = "const get = (url, cors) => new Promise(resolve => {
            const video = document.createElement('video'), t = document.createElement('track');
            if (cors) video.crossOrigin = cors;
            t.onload = () => resolve(t.track.cues[0].text);
            t.onerror = () => resolve(t.readyState + ':' + t.track.cues.length);
            t.src = url; t.track.mode = 'hidden'; video.append(t);
        });
        const open = '$other/open.vtt', closed = '$other/closed.vtt';
        return Promise.all([get('closed.vtt'), get(closed), get(open), get(closed, 'anonymous'),
            get(open, 'anonymous'), get(open, 'use-credentials'), get('redirect.vtt'),
            get('redirect.vtt', 'anonymous')])";
    let script = script.replace("$other/", other.as_str());
    assert_eq!(run(&mut page, &script), "speech,3:0,3:0,3:0,speech,3:0,3:0,speech");
}

#[test]
fn track_files_obey_media_src() {
    let allowed =
        "<meta http-equiv=Content-Security-Policy content=\"connect-src 'none'; media-src 'self'\">";
    let denied = "<meta http-equiv=Content-Security-Policy content=\"media-src 'none'\">";
    let script = "const node = document.createElement('track'); node.default = true;
        node.src = 'closed.vtt';
        return new Promise(resolve => {
            node.onload = node.onerror = e => resolve([e.type, node.readyState, node.track.cues.length]);
            document.createElement('audio').append(node);
        })";
    for (policy, expected) in [(allowed, "load,2,1"), (denied, "error,3,0")] {
        let mut page = load(serve(policy), None);
        assert_eq!(run(&mut page, script), expected);
    }
}

#[test]
fn active_cues_follow_the_media_position_and_track_edits() {
    let mut page = load(serve("<video><track></video>"), None);
    let script = "const film = document.querySelector('video'), result = [];
        const track = film.addTextTrack('metadata'), other = film.textTracks[0];
        const a = new VTTCue(0, 1, 'a'), b = new VTTCue(1, 2, 'b'), c = new VTTCue(0, 2, 'c');
        b.id = 'later'; track.addCue(a); track.addCue(b); track.addCue(c);
        const active = track.activeCues, sample = () => result.push([...active].map(c => c.text).join(''));
        const seek = async time => {
            const done = new Promise(resolve => film.onseeked = resolve);
            film.currentTime = time; await done;
        };
        result.push(active.length); film.src = 'vp9.webm';
        await new Promise(resolve => film.oncanplaythrough = resolve);
        sample(); await seek(1); sample();
        result.push(active.getCueById('later') === b);
        b.startTime = 1.5; sample(); b.startTime = 1; other.mode = 'showing'; other.addCue(b);
        sample(); result.push(other.activeCues[0] === b);
        track.mode = 'disabled'; result.push(track.activeCues === null, active.length);
        track.mode = 'hidden'; await seek(0.5); sample();
        result.push(active === track.activeCues, other.activeCues.length);
        return result.join()";
    assert_eq!(run(&mut page, script), "0,ca,cb,true,c,c,true,true,0,ca,true,0");
}

fn cue_script(script: &str) -> String {
    let mut page = load(serve("<video muted><track></video>"), None);
    let setup = "const film = document.querySelector('video'), element = document.querySelector('track');
        const track = film.addTextTrack('metadata'), log = [];
        const next = (target, type) => new Promise(done => target.addEventListener(type, done, {once:true}));
        const seek = (time, fast = false) => {
            const ready = next(film, 'seeked');
            if (fast) film.fastSeek(time); else film.currentTime = time;
            return ready;
        };
        const add = (t, from, to, text) => {
            const c = new VTTCue(from, to, text);
            c.onenter = () => log.push('+' + text);
            c.onexit = () => log.push('-' + text);
            t.addCue(c);
            return c;
        };
        film.src = 'vp9.webm'; await next(film, 'canplaythrough');";
    run(&mut page, &format!("{setup}\n{script}"))
}

#[test]
fn cue_events_follow_playback_and_pause_on_exit() {
    let script = "const active = track.activeCues, c = add(track, .1, .8, 'a');
        c.pauseOnExit = true;
        c.onenter = function(e) {
            log.push(e.type, this === c && e.target === c, e.isTrusted, e.bubbles, e.cancelable,
                active[0] === c, film.paused);
        };
        c.onexit = e => log.push(e.type, film.paused, active.length);
        film.onpause = () => log.push('pause');
        const done = new Promise(resolve => track.oncuechange = e => {
            log.push(e.target === track ? 'track' : 'other', active.length);
            if (!active.length) resolve();
        });
        await film.play(); await done;
        const onTime = film.currentTime >= .8 && film.currentTime < film.duration;
        return [...log, onTime, active === track.activeCues]";
    assert_eq!(
        cue_script(script),
        "enter,true,true,false,false,true,false,track,1,pause,exit,true,0,track,0,true,true"
    );
}

#[test]
fn cue_events_order_ties_and_instant_cues_across_tracks() {
    let script = "const first = element.track; first.mode = 'showing';
        add(first, 0, .2, 'a'); add(track, 0, .2, 'b');
        add(first, .2, .2, 'point').pauseOnExit = true;
        add(first, .2, .9, 'short'); add(first, .2, 1.1, 'long');
        add(track, .2, .2, 'one'); add(track, .2, .2, 'two'); add(track, .2, .1, 'reverse');
        await next(track, 'cuechange'); log.length = 0;
        first.oncuechange = () => log.push('first');
        element.oncuechange = () => log.push('element');
        track.oncuechange = () => log.push('second');
        const changed = next(track, 'cuechange');
        await film.play(); await changed;
        return [...log, film.paused, first.activeCues.length, track.activeCues.length]";
    assert_eq!(
        cue_script(script),
        "-a,+long,+short,+point,-point,-b,+one,-one,+two,-two,+reverse,-reverse,first,element,second,true,2,0"
    );
}

#[test]
fn playback_reports_missed_cues_but_not_past_insertions() {
    // The player clock cannot sample a position inside this interval.
    let script = "add(track, 0, 0, 'point');
        add(track, 1e-10, 2e-10, 'short').pauseOnExit = true;
        const changed = next(track, 'cuechange');
        await film.play(); await changed; log.push(film.paused, track.activeCues.length);
        await seek(1);
        add(track, .1, .4, 'past').pauseOnExit = true;
        film.playbackRate = 4;
        const stopped = next(film, 'pause');
        await film.play(); await stopped;
        log.push(film.ended);
        add(track, film.duration, film.duration, 'end').pauseOnExit = true;
        await seek(film.duration);
        return log";
    assert_eq!(cue_script(script), "+point,-point,+short,-short,true,0,true");
}

#[test]
fn cue_events_on_seeks_skip_intermediate_cues_and_do_not_pause() {
    let script = "add(track, 0, .5, 'a').pauseOnExit = true;
        add(track, .5, .8, 'skip').pauseOnExit = true;
        add(track, 1, 3, 'b').pauseOnExit = true;
        await next(track, 'cuechange');
        track.oncuechange = () => log.push(track.activeCues[0].text);
        film.onseeked = () => log.push('seeked');
        const playing = film.play();
        await seek(1.2); await playing; log.push(film.paused);
        film.pause(); await seek(.1, true);
        film.currentTime = .6; await seek(.2);
        return log";
    assert_eq!(cue_script(script), "+a,-a,+b,b,seeked,false,+a,-b,a,seeked,seeked");
}

#[test]
fn active_cues_do_not_follow_the_player_clock_ahead_of_a_seek_sample() {
    let script = "const active = track.activeCues;
        const old = add(track, 0, .5, 'old'), dest = add(track, 1, 2, 'dest');
        add(track, .5, 1, 'skip');
        await next(track, 'cuechange'); log.length = 0;
        const snapshot = label => log.push(label, active[0].text, active.length);
        old.onexit = () => snapshot('exit');
        dest.onenter = () => snapshot('enter');
        track.oncuechange = () => snapshot('change');
        film.onseeked = () => snapshot('seeked');
        film.currentTime = .75;
        snapshot('pending');
        const done = seek(1.25);
        snapshot('replaced');
        await done;
        return [...log, active === track.activeCues]";
    assert_eq!(
        cue_script(script),
        "pending,old,1,replaced,old,1,exit,dest,1,enter,dest,1,change,dest,1,seeked,dest,1,true"
    );
}

#[test]
fn disabled_track_reenabled_during_seek_waits_for_the_new_sample() {
    let script = "const active = track.activeCues;
        add(track, 0, 1, 'old'); add(track, 1, 2, 'new');
        await next(track, 'cuechange'); log.length = 0;
        track.oncuechange = () => log.push('change', active.length, active[0].text);
        const done = seek(1.25);
        track.mode = 'disabled';
        log.push(track.activeCues === null, active.length);
        track.mode = 'hidden';
        log.push(track.activeCues === active, active.length);
        await done;
        return [...log, 'seeked', active[0].text]";
    assert_eq!(cue_script(script), "true,0,true,0,+new,change,1,new,seeked,new");
}

#[test]
fn removing_the_only_pending_cue_keeps_its_affected_track_in_document_order() {
    let script = "const first = element.track, disabled = film.addTextTrack('metadata');
        first.mode = 'hidden';
        const active = first.activeCues, retained = disabled.activeCues;
        const victim = add(first, .2, 1, 'removed');
        victim.id = 'victim';
        add(disabled, .3, 1, 'disabled');
        const trigger = add(track, .1, 1, 'trigger');
        trigger.onenter = () => {
            log.push('enter', active.getCueById('victim') === victim, retained.length);
            first.removeCue(victim);
            disabled.mode = 'disabled';
            log.push(active.length, victim.track === null, retained.length, disabled.activeCues === null);
        };
        first.oncuechange = () => log.push('first', first.activeCues === active, active.length);
        element.oncuechange = () => log.push('element', active.length);
        track.oncuechange = () => log.push('track', track.activeCues.length);
        disabled.oncuechange = () => log.push('disabled-change');
        film.onseeked = () => log.push('seeked');
        await seek(.5);
        await seek(1.25);
        return log";
    assert_eq!(
        cue_script(script),
        "enter,true,1,0,true,0,true,first,true,0,element,0,track,1,seeked,-trigger,track,0,seeked"
    );
}

#[test]
fn enabling_a_paused_track_notifies_the_list_before_cue_events() {
    let script = "await seek(.5);
        const list = film.textTracks, t = element.track;
        add(t, 0, 1, 'speech');
        list.onchange = () => log.push('mode', t.mode, t.activeCues.length);
        t.oncuechange = () => log.push('cues', t.activeCues.length);
        const active = next(element, 'cuechange');
        t.mode = 'hidden'; t.mode = 'showing';
        await active;
        const changed = next(list, 'change');
        t.mode = 'hidden'; await changed;
        await seek(1.25);
        return log";
    assert_eq!(cue_script(script), "mode,showing,1,+speech,cues,1,mode,hidden,1,-speech,cues,0");
}

#[test]
fn cue_edits_and_transfers_update_paused_tracks() {
    let script = "await seek(.5);
        const other = film.addTextTrack('subtitles'), active = track.activeCues;
        const c = add(track, 0, 1, 'c'); c.pauseOnExit = true;
        log.push(active[0] === c); await next(track, 'cuechange');
        c.startTime = .75; log.push(active.length); await next(track, 'cuechange');
        c.startTime = .25; await next(track, 'cuechange');
        c.endTime = .5; await next(track, 'cuechange');
        c.endTime = 2; await next(track, 'cuechange');
        other.addCue(c); await next(other, 'cuechange');
        return [...log, active.length, other.activeCues[0] === c, c.track === other]";
    assert_eq!(cue_script(script), "true,+c,0,-c,+c,-c,+c,+c,0,true,true");
}

#[test]
fn retiming_pending_boundaries_keeps_sampled_order_before_cuechange() {
    let script = "const t = element.track;
        t.mode = 'hidden';
        const a = add(t, .1, .7, 'a'), b = add(t, .2, 1.1, 'b');
        add(t, .3, 1, 'c');
        a.onenter = () => { log.push('+a'); b.startTime = .4 };
        a.onexit = () => { log.push('-a'); b.endTime = .8 };
        t.oncuechange = () => log.push('track', [...t.activeCues].map(c => c.text).join(''));
        element.oncuechange = () => log.push('element');
        await seek(.5);
        await seek(1.25);
        return log";
    assert_eq!(cue_script(script), "+a,+b,+c,track,acb,element,-a,-c,-b,track,,element");
}

#[test]
fn handler_edits_resample_after_the_original_notifications_without_reusing_removed_targets() {
    let script = "const a = add(track, .1, 1, 'a'), b = add(track, .2, 1, 'b');
        const c = add(track, .3, 1, 'c');
        a.onenter = () => {
            log.push('+a');
            b.endTime = .4;
            track.removeCue(c); track.addCue(c);
        };
        let changes = 0;
        const done = new Promise(resolve => track.oncuechange = () => {
            log.push('change', [...track.activeCues].map(c => c.text).join(''));
            if (++changes === 2) resolve();
        });
        await seek(.5); await done;
        return log";
    assert_eq!(cue_script(script), "+a,+b,change,ac,+c,-b,change,ac");
}

#[test]
fn cue_removal_and_disabling_cancel_pending_events() {
    let script = "const other = film.addTextTrack('metadata'), retained = other.activeCues;
        const a = add(track, .2, 1, 'a'), b = add(track, .2, 1, 'b');
        add(other, .2, 1, 'disabled');
        a.onenter = () => {
            track.removeCue(b); other.mode = 'disabled';
            log.push('first', b.track, retained.length, other.activeCues === null);
        };
        track.oncuechange = () => log.push('track');
        other.oncuechange = () => log.push('other');
        await seek(.5); track.removeCue(a);
        log.push(track.activeCues.length); other.mode = 'hidden';
        await next(other, 'cuechange'); await seek(1);
        return log";
    assert_eq!(cue_script(script), "first,,0,true,track,0,+disabled,other,-disabled,other");
}

#[test]
fn cue_events_follow_loaded_files_and_track_removal() {
    let script = "const t = element.track;
        element.onload = () => {
            const c = t.cues[0]; log.push('load', c.text);
            c.onenter = () => log.push('enter');
            c.onexit = () => log.push('exit');
        };
        t.oncuechange = () => {
            log.push('track', t.activeCues.length);
            if (!t.activeCues.length) element.remove();
        };
        element.oncuechange = e => log.push('element', e.target === element);
        element.src = 'closed.vtt'; t.mode = 'hidden';
        await next(element, 'cuechange'); await seek(1);
        return [...log, element.readyState, t.cues.length, t.activeCues.length]";
    assert_eq!(cue_script(script), "load,speech,enter,track,1,element,true,exit,track,0,0,0,0");
}

#[test]
fn cue_handlers_can_seek_or_replace_the_resource() {
    let script = "const first = add(track, .25, 1, 'a'), old = add(track, .25, 1, 'old');
        first.onenter = () => { log.push('jump'); film.currentTime = 1.25 };
        first.onexit = old.onexit = null;
        film.onseeked = () => log.push('seeked', film.currentTime);
        await seek(.5);
        first.onenter = () => { log.push('replace'); film.src = 'vp8.webm' };
        const loaded = next(film, 'canplaythrough');
        film.currentTime = .5; await loaded;
        return [...log, film.currentTime, track.activeCues.length]";
    assert_eq!(cue_script(script), "jump,seeked,1.25,replace,0,0");
}

#[test]
fn cue_events_stop_when_the_media_is_detached() {
    let script = "const first = add(track, 0, 1, 'first'); add(track, 0, 1, 'old');
        add(track, 1, 2, 'new');
        first.onenter = () => { film.remove(); log.push(track.activeCues.length) };
        track.oncuechange = () => log.push('change');
        await next(first, 'enter'); await seek(1.2);
        log.push(track.activeCues.length);
        document.body.append(film); await next(track, 'cuechange');
        return [...log, track.activeCues[0].text]";
    assert_eq!(cue_script(script), "0,0,+new,change,new");
}

#[test]
fn terminal_cues_run_before_ended_and_can_restart_playback() {
    let script = "const c = add(track, 0, film.duration, 'last');
        let replay = true;
        c.onexit = () => {
            log.push('exit', film.currentTime === film.duration, film.paused);
            if (replay) {
                replay = false; c.pauseOnExit = true;
                film.currentTime = film.duration - .5;
            }
        };
        film.onpause = () => log.push('pause');
        film.onended = () => log.push('ended');
        film.playbackRate = 4; await film.play(); await next(film, 'ended');
        return [...log, track.activeCues.length]";
    assert_eq!(cue_script(script), "+last,exit,true,false,+last,pause,exit,true,true,ended,0");
}

#[test]
fn played_ranges_start_at_play_and_seek_positions_without_notification_gaps() {
    let mut page = load(serve("<video muted loop></video>"), None);
    let script = r#"
        const v = document.querySelector('video');
        const next = type => new Promise(resolve => v.addEventListener(type, resolve, {once:true}));
        v.src = 'vp9.webm';
        await next('loadedmetadata');
        v.playbackRate = 4;
        await v.play();
        await v.play();
        await next('seeked');
        v.pause();
        const whole = v.played;
        v.loop = false;
        v.load();
        await next('loadeddata');
        v.currentTime = 0.75;
        await next('seeked');
        await v.play();
        await next('ended');
        return [whole.length, whole.start(0), whole.end(0) === v.duration,
                v.played.length, v.played.start(0), v.played.end(0) === v.duration].join();
    "#;
    assert_eq!(run(&mut page, script), "1,0,true,1,0.75,true");
}

#[test]
fn replacement_seeks_complete_only_the_last_destination() {
    let script = "film.onseeking = () => log.push('seeking', film.seeking);
        film.ontimeupdate = () => log.push('time', film.currentTime, film.seeking);
        film.onseeked = () => log.push('seeked', film.currentTime);
        film.onended = () => log.push('ended');
        film.currentTime = film.duration;
        film.currentTime = .5;
        await seek(.5);
        await seek(1);
        return log";
    assert_eq!(
        cue_script(script),
        "seeking,true,seeking,true,seeking,true,time,0.5,false,seeked,0.5,seeking,true,time,1,false,seeked,1"
    );
}

#[test]
fn paused_loop_seek_to_end_completes_at_the_start() {
    let script = "await seek(.5);
        film.loop = true;
        film.onseeking = () => log.push('seeking', film.seeking);
        film.ontimeupdate = () => log.push('time', film.currentTime, film.seeking);
        film.onseeked = () => log.push('seeked', film.currentTime);
        film.onended = () => log.push('ended');
        await seek(film.duration);
        return [...log, film.ended, film.paused]";
    assert_eq!(cue_script(script), "seeking,true,time,0,false,seeked,0,false,true");
}

#[test]
fn paused_seek_to_duration_reports_end_without_playing_the_gap() {
    let script = "film.onpause = () => log.push('pause');
        film.onended = () => log.push('ended', film.paused, film.ended);
        const ended = next(film, 'ended');
        await seek(film.duration); await ended;
        film.loop = true;
        log.push(film.ended, film.currentTime === film.duration);
        film.loop = false;
        log.push(film.ended);
        await seek(.5);
        return [...log, film.ended, film.played.length]";
    assert_eq!(cue_script(script), "ended,true,true,false,true,true,false,0");
}

#[test]
fn enabling_loop_in_terminal_timeupdate_preserves_the_unplayed_gap() {
    let script = "await seek(1.5);
        film.ontimeupdate = () => {
            if (film.ended) {
                film.loop = true;
                log.push('loop', film.ended);
            }
        };
        const boundary = Promise.race([next(film, 'seeked'), next(film, 'ended')]);
        await film.play();
        const event = await boundary;
        log.push(event.type, film.paused);
        if (film.paused) return log;
        film.loop = false;
        await next(film, 'timeupdate');
        film.pause();
        const ranges = film.played;
        return [...log, ranges.length, ranges.start(0), ranges.end(0) === film.currentTime,
                ranges.start(1), ranges.end(1) === film.duration, film.ended]";
    assert_eq!(cue_script(script), "loop,false,seeked,false,2,0,true,1.5,true,false");
}

#[test]
fn enabling_loop_in_terminal_pause_rewinds_without_resuming() {
    let script = "await seek(1.5);
        film.onpause = () => { log.push('pause', film.ended); film.loop = true };
        const boundary = Promise.race([next(film, 'seeked'), next(film, 'ended')]);
        await film.play();
        const event = await boundary;
        return [...log, event.type, film.paused, film.ended, film.currentTime,
                film.played.length, film.played.start(0), film.played.end(0) === film.duration]";
    assert_eq!(cue_script(script), "pause,true,seeked,true,false,0,1,1.5,true");
}

#[test]
fn terminal_pause_on_exit_rewinds_a_loop_without_resuming_or_ending() {
    let script = "const whole = add(track, 0, film.duration, 'whole');
        whole.pauseOnExit = true;
        film.loop = true; film.playbackRate = 4;
        await next(track, 'cuechange'); log.length = 0;
        film.onpause = () => log.push('pause', film.ended);
        whole.onexit = () => log.push('exit', film.paused, film.ended);
        track.oncuechange = () => log.push('change', track.activeCues.length);
        const boundary = Promise.race([next(film, 'seeked'), next(film, 'ended')]);
        await film.play();
        const event = await boundary;
        log.push(event.type, film.currentTime, film.paused, film.ended);
        return [...log, track.activeCues[0] === whole]";
    assert_eq!(
        cue_script(script),
        "pause,false,exit,true,false,change,0,+whole,change,1,seeked,0,true,false,true"
    );
}

#[test]
fn removed_and_seek_skipped_cues_do_not_pause_before_a_naturally_missed_cue() {
    let script = "const removed = add(track, 0, .75, 'removed');
        removed.pauseOnExit = true;
        add(track, .1, .2, 'skipped').pauseOnExit = true;
        const tiny = add(track, .8000000001, .8000000002, 'tiny');
        tiny.pauseOnExit = true;
        await next(track, 'cuechange');
        film.onpause = () => log.push('pause');
        const playing = film.play();
        await seek(.5); await playing;
        log.push(track.activeCues[0] === removed, film.paused);
        if (film.paused) return log;
        track.removeCue(removed);
        log.push(track.activeCues.length, removed.track === null);
        await next(track, 'cuechange');
        return [...log, film.paused, track.activeCues.length]";
    assert_eq!(cue_script(script), "+removed,true,false,0,true,pause,+tiny,-tiny,true,0");
}

#[test]
fn looping_resamples_cues_from_the_beginning() {
    let script = "add(track, 0, film.duration, 'whole');
        film.loop = true; film.playbackRate = 4;
        film.onended = () => log.push('ended');
        const looped = next(film, 'seeked');
        await film.play(); await looped;
        log.push(film.paused, track.activeCues.length); film.pause();
        return log";
    assert_eq!(cue_script(script), "+whole,-whole,+whole,false,1");
}

#[test]
fn cue_batches_keep_order_and_revalidate_targets() {
    let script = "const all = [];
        for (let i = 0; i < 135; ++i) all.push(add(track, .2, 1, i));
        all[0].onenter = () => {
            log.push('+0'); track.removeCue(all[100]);
            all[130].startTime = .1;
        };
        track.oncuechange = () => log.push('change');
        await seek(.5);
        const expected = all.filter(c => c.track).map(c => '+' + c.text);
        return [log.join() === [...expected, 'change'].join(), log.length, track.activeCues.length]";
    assert_eq!(cue_script(script), "true,135,134");
}

#[test]
fn films_come_in_parts_of_one_file() {
    let mut page = load(serve("<video>"), None);
    let script = format!(
        "{EVENTS} film.src = 'pieces.webm'; await next('canplaythrough');
        const seeked = next('seeked'); film.currentTime = 1.1; await seeked;
        film.playbackRate = 4; film.play(); await next('ended');
        const all = [film.error, film.currentTime === film.duration];
        for (const name of ['changes', 'moves']) {{
            film.src = name + '.webm'; film.play().catch(() => 0);
            await next('error'); all.push(film.error.code);
        }}
        return all.map(String).join()"
    );
    let result = run(&mut page, &script);
    // Whether it had begun to play by then or not.
    assert!(result.starts_with("null,true,"), "{result}");
    assert!(result[10..].split(',').all(|code| code == "2" || code == "4"), "{result}");
}

#[test]
fn wav_pcm_plays_from_a_typed_audio_source() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<audio></audio>", Some(Url::parse("https://wav.test/").unwrap()));
    page.wait();
    // One second of 16-bit stereo PCM, entirely in memory.
    let script = r#"const audio = document.querySelector('audio'), source = document.createElement('source');
        const short = n => new Uint8Array([n, n >> 8]);
        const word = n => new Uint8Array([n, n >> 8, n >> 16, n >> 24]);
        const pcm = new Uint8Array(44100 * 4);
        const blob = new Blob(['RIFF', word(36 + pcm.length), 'WAVEfmt ', word(16), short(1), short(2),
            word(44100), word(44100 * 4), short(4), short(16), 'data', word(pcm.length), pcm],
            {type: 'audio/wav'});
        source.type = 'audio/x-wav; codecs="1"';
        source.src = URL.createObjectURL(blob);
        const next = name => new Promise((resolve, reject) => {
            audio.addEventListener(name, resolve, {once: true});
            source.onerror = audio.onerror = reject;
        });
        const ready = next('canplaythrough');
        audio.append(source); await ready;
        const all = [audio.canPlayType('audio/wav'), audio.canPlayType(source.type),
            MediaSource.isTypeSupported('audio/wav'), audio.currentSrc === source.src,
            audio.duration, audio.buffered.length, audio.buffered.start(0), audio.buffered.end(0)];
        const track = audio.addTextTrack('metadata');
        track.addCue(new VTTCue(.25, .75, 'middle'));
        const sought = next('seeked');
        audio.currentTime = .5; await sought;
        all.push(audio.currentTime, track.activeCues.length);
        audio.playbackRate = 4;
        const ended = next('ended');
        await audio.play(); await ended;
        URL.revokeObjectURL(source.src);
        return [...all, audio.playbackRate, audio.ended, audio.paused,
            audio.currentTime === audio.duration, track.activeCues.length]"#;
    assert_eq!(run(&mut page, script), "maybe,probably,false,true,1,1,0,1,0.5,1,4,true,true,true,0");
}

/// A page with ten seconds of silence, which plays.
fn song() -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<audio loop></audio>", Some(Url::parse("https://song.test/a/").unwrap()));
    page.wait();
    let script = r#"globalThis.audio = document.querySelector('audio');
        const short = n => new Uint8Array([n, n >> 8]);
        const word = n => new Uint8Array([n, n >> 8, n >> 16, n >> 24]);
        const pcm = new Uint8Array(8000 * 2 * 10);
        audio.src = URL.createObjectURL(new Blob(['RIFF', word(36 + pcm.length), 'WAVEfmt ', word(16), short(1),
            short(1), word(8000), word(16000), short(2), short(16), 'data', word(pcm.length), pcm],
            {type: 'audio/wav'}));
        await audio.play();
        return audio.duration"#;
    assert_eq!(run(&mut page, script), "10");
    page
}

#[test]
fn media_keys_work_without_scripts() {
    let mut page = song();
    let now = page.now_playing().unwrap();
    assert!(now.is_playing && now.title.is_empty());
    assert_eq!((now.duration, now.rate), (Some(10.0), 1.0));
    assert_eq!(
        now.can,
        Can { go_back: false, go_on: false, seek_backward: true, seek_forward: true, seek_to: true }
    );
    page.media_command(MediaCommand::Toggle);
    assert!(!page.now_playing().unwrap().is_playing);
    page.media_command(MediaCommand::To(4.0));
    assert_eq!(run(&mut page, "return [audio.paused, audio.currentTime]"), "true,4");
    page.media_command(MediaCommand::Forward(Some(2.0)));
    assert_eq!(run(&mut page, "return audio.currentTime"), "6");
    page.media_command(MediaCommand::Play);
    assert_eq!(run(&mut page, "return audio.paused"), "false");
    // What nobody hears needs no keys.
    run(&mut page, "audio.muted = true; return 1");
    assert_eq!(page.now_playing(), None);
    run(&mut page, "audio.muted = false; return 1");
    assert!(page.now_playing().is_some());
    page.load_html("<p>", None);
    page.wait();
    assert_eq!(page.now_playing(), None);
}

#[test]
fn pages_say_what_plays_and_take_the_media_keys() {
    let mut page = song();
    let script = r#"const session = navigator.mediaSession, heard = globalThis.heard = [];
        const metadata = new MediaMetadata({title: 'A song', artist: 'Someone', album: 'Songs',
            artwork: [{src: '../b.png', sizes: '96x96', type: 'image/png'}]});
        session.metadata = metadata;
        for (const action of ['pause', 'nexttrack', 'seekto', 'seekbackward'])
            session.setActionHandler(action, event =>
                heard.push([event.action, event.seekTime, event.seekOffset, navigator.userActivation.isActive]));
        session.setPositionState({duration: 200, playbackRate: 2, position: 50});
        const fails = f => { try { f(); return 'fine' } catch (error) { return error.name } };
        return [session === navigator.mediaSession, session.metadata === metadata, session.playbackState,
            metadata.artwork[0].src, Object.isFrozen(metadata.artwork), metadata.artwork === metadata.artwork,
            fails(() => session.setActionHandler('dance', null)), fails(() => session.metadata = {}),
            fails(() => session.setPositionState({position: 1})),
            fails(() => session.setPositionState({duration: 1, position: 2})),
            fails(() => session.setPositionState({duration: 1, playbackRate: 0})),
            fails(() => new MediaMetadata({artwork: [{src: 'https://['}]}))]"#;
    assert_eq!(
        run(&mut page, script),
        "true,true,none,https://song.test/b.png,true,true,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
    let now = page.now_playing().unwrap();
    assert_eq!([&*now.title, &*now.artist, &*now.album], ["A song", "Someone", "Songs"]);
    assert_eq!(now.artwork, [["https://song.test/b.png", "96x96", "image/png"].map(str::to_owned)]);
    assert_eq!((now.duration, now.position, now.rate), (Some(200.0), 50.0, 2.0));
    assert_eq!(now.position_at(now.since + Duration::from_secs(5)), 60.0);
    assert_eq!(now.position_at(now.since + Duration::from_secs(500)), 200.0);
    let can = Can { go_on: true, seek_backward: true, seek_to: true, ..Can::default() };
    assert_eq!(now.can, can);
    for command in [
        MediaCommand::Toggle,
        MediaCommand::Next,
        MediaCommand::To(7.5),
        MediaCommand::Backward(None),
        // Nobody listens to this one.
        MediaCommand::Previous,
    ] {
        page.media_command(command);
    }
    let heard = "pause,,,true|nexttrack,,,true|seekto,7.5,,true|seekbackward,,,true";
    // The page did nothing about it.
    assert_eq!(run(&mut page, "return heard.map(String).join('|') + audio.paused"), format!("{heard}false"));
    run(
        &mut page,
        "navigator.mediaSession.playbackState = 'paused'; navigator.mediaSession.metadata = null; return 1",
    );
    let now = page.now_playing().unwrap();
    assert!(!now.is_playing && now.title.is_empty());
}

#[test]
fn mp3_plays_from_files_and_scripts() {
    let mut page = load(serve("<video>"), None);
    let script = format!(
        "{EVENTS} film.src = 'beep.mp3'; await next('canplaythrough');
        const all = [film.duration, film.videoWidth, film.canPlayType('audio/mpeg')];
        film.currentTime = 1.5; film.playbackRate = 4; film.play(); await next('ended');
        const bytes = await (await fetch('beep.mp3')).arrayBuffer();
        const source = new MediaSource; film.src = URL.createObjectURL(source);
        await new Promise(done => source.onsourceopen = done);
        const buffer = source.addSourceBuffer('audio/mpeg');
        all.push(buffer.mode);
        try {{ buffer.mode = 'segments' }} catch (error) {{ all.push(error.name) }}
        for (const piece of [bytes.slice(0, 1000), bytes.slice(1000)]) {{
            buffer.appendBuffer(piece);
            buffer.updating && await new Promise(done => buffer.onupdateend = done);
        }}
        all.push(buffer.buffered.length);
        return all.join()"
    );
    assert_eq!(run(&mut page, &script), "2,0,maybe,sequence,TypeError,1");
}

#[test]
fn controls_are_for_the_user() {
    const PAGE: &str = "<style>body { margin: 0; background: #00f } video { display: block; width: 200px; height: 90px }</style>
        <video controls src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let ready = "window.film = document.querySelector('video'); window.log = [];
        for (const name of ['mousedown', 'click', 'play', 'pause', 'volumechange'])
            film.addEventListener(name, () => log.push(name));
        if (film.readyState < 4) await new Promise(done => film.oncanplaythrough = done);
        return film.paused";
    let heard = |page: &mut Page, name: &str| {
        let wait = "while (!log.includes(name)) await new Promise(done => setTimeout(done, 5));";
        run(
            page,
            &format!("const name = '{name}'; {wait} const all = log.join(); log.length = 0; return all"),
        )
    };
    let rests = |page: &mut Page| {
        let wait =
            "while (film.seeking) await new Promise(done => setTimeout(done, 5)); return film.currentTime";
        assert_eq!(run(page, wait), "0");
    };
    assert_eq!(run(&mut page, ready), "true");
    // A white knob at the start of the line, on the dark bar.
    assert!(pixel(&mut page, [50, 70]).iter().all(|value| *value > 200));
    // The page only hears what comes of using them.
    page.click(24.0, 70.0);
    assert_eq!(heard(&mut page, "play"), "play");
    page.click(24.0, 70.0);
    assert_eq!(heard(&mut page, "pause"), "pause");
    page.mouse_pressed(60.0, 70.0, 0, Modifiers::default());
    page.mouse_moved(199.0, 20.0, Modifiers::default());
    page.mouse_released(199.0, 20.0, 0, Modifiers::default());
    assert_eq!(run(&mut page, "return film.currentTime === film.duration"), "true");
    assert_eq!(
        run(
            &mut page,
            "log.length = 0; film.currentTime = 0; await 0; return document.activeElement === film"
        ),
        "true"
    );
    rests(&mut page);
    // The picture itself is a part of the page.
    page.click(100.0, 20.0);
    assert_eq!(heard(&mut page, "play"), "mousedown,click,play");
    page.key_pressed(&Key { key: " ".into(), ..Key::default() });
    assert_eq!(heard(&mut page, "pause"), "pause");
    page.key_pressed(&Key { key: "ArrowDown".into(), ..Key::default() });
    assert_eq!(heard(&mut page, "volumechange"), "volumechange");
    assert_eq!(run(&mut page, "return film.volume.toFixed(1)"), "0.9");
    // Without them, there is nothing to see or use.
    assert_eq!(
        run(&mut page, "film.removeAttribute('controls'); film.currentTime = 0; return film.paused"),
        "true"
    );
    rests(&mut page);
    page.poll();
    assert_eq!(pixel(&mut page, [50, 70]), [0; 3]);
    page.click(100.0, 20.0);
    assert_eq!(heard(&mut page, "click"), "mousedown,click");
    let sizes = "const sound = document.body.appendChild(document.createElement('audio'));
        const before = sound.offsetHeight; sound.controls = true;
        return [before, sound.offsetWidth, sound.offsetHeight].join()";
    assert_eq!(run(&mut page, sizes), "0,300,40");
}

#[test]
fn pictures_of_films_are_drawn() {
    const PAGE: &str =
        "<style>body { margin: 0; background: #00f } video { display: block; width: 128px }</style>
        <video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    assert_eq!(run(&mut page, "return document.querySelector('video').offsetHeight"), "96");
    assert_eq!(pixel(&mut page, [100, 90]), [0; 3]);
    assert_eq!(pixel(&mut page, [150, 90]), [0, 0, 255]);
    let seek = "const film = document.querySelector('video');
        film.currentTime = 1.1;
        await new Promise(done => film.onseeked = done);
        const canvas = new OffscreenCanvas(10, 10).getContext('2d');
        canvas.drawImage(film, 0, 0);
        return canvas.getImageData(5, 5, 1, 1).data[1] > 250";
    assert_eq!(run(&mut page, seek), "true");
    assert!(pixel(&mut page, [100, 90]).iter().all(|value| *value > 250));
}

/// Detect green and blue within a centered half-width cue over black video.
fn cue_channels(page: &mut Page, edit: &str) -> [bool; 2] {
    let script = format!(
        "{edit}; await new Promise(done => setTimeout(done, 0));
        return document.elementFromPoint(64, 88) === v"
    );
    assert_eq!(run(page, &script), "true");
    rendered_cue_channels(page)
}

fn rendered_cue_channels(page: &mut Page) -> [bool; 2] {
    let mut pixels = vec![0; 200 * 100 * 4];
    page.render(&mut pixels, 200, 100, 1.0);
    let mut seen = [false; 2];
    for y in 0..96 {
        for x in 0..128 {
            let at = 4 * (y * 200 + x);
            if pixels[at + 1] > 64 || pixels[at + 2] > 64 {
                assert!((32..96).contains(&x));
                seen[0] |= pixels[at + 1] > 64;
                seen[1] |= pixels[at + 2] > 64;
            }
        }
    }
    seen
}

#[test]
fn tag_backgrounds_follow_page_line_height_and_track_media_at_fixed_video_size() {
    const PAGE: &str = "<style>
        body { margin: 0 } video { display: block; width: 320px; height: 240px }
        ::cue { color: transparent; background: transparent; font-family: monospace;
                font-size: 14px; line-height: 2 }
        ::cue(b) { background: red }
        @media (max-height: 350px) { ::cue { line-height: 20px } }
        </style><video src=vp9.webm><track default src=tags.vtt></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 500.0);
    let setup = "const v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        await new Promise(done => setTimeout(done, 0));
        return v.textTracks[0].activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let mut rows = |height: usize| {
        page.resize(400.0, height as f32);
        let mut pixels = vec![0; 400 * height * 4];
        page.render(&mut pixels, 400, height as u32, 1.0);
        let mut counts = [0, 0];
        // Only sample the 320px video; the frame's white margin has both channels.
        for row in pixels.as_chunks::<{ 400 * 4 }>().0.iter().take(240) {
            for (channel, count) in counts.iter_mut().enumerate() {
                if row.as_chunks::<4>().0[..320]
                    .iter()
                    .any(|p| p[channel] > 200 && p[1 - channel] < 32 && p[2] < 32)
                {
                    *count += 1;
                }
            }
        }
        counts
    };
    assert_eq!(rows(500), [28, 0]);
    assert_eq!(rows(400), [0, 28]);
    assert_eq!(rows(300), [0, 20]);
    assert_eq!(rows(500), [28, 0]);
}

#[test]
fn embedded_style_media_queries_follow_frame_resize_with_a_fixed_video() {
    const PAGE: &str = "<style>body { margin:0 } video { display:block; width:320px; height:240px }</style>
        <video src=vp9.webm><track default src=media.vtt></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 500.0);
    let setup = "const v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        await new Promise(done => setTimeout(done, 0));
        return v.textTracks[0].activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let mut green = |height: usize| {
        page.resize(400.0, height as f32);
        let mut pixels = vec![0; 400 * height * 4];
        page.render(&mut pixels, 400, height as u32, 1.0);
        pixels.as_chunks::<4>().0.iter().filter(|p| p[1] > 64 && p[0] < 32 && p[2] < 32).count()
    };
    let text = green(500);
    assert!(text > 0);
    assert!(green(300) > text);
    assert_eq!(green(500), text);
}

#[test]
fn embedded_style_cascade_priority_and_layer_match_green_document_reference() {
    let mut page = load(
        serve(
            "<style>body { margin:0 } video { display:block; width:320px; height:180px }
             ::cue { background:black; color:green; opacity:1; font:9px monospace }</style>
             <style id=author></style><video src=vp9.webm><track></video>",
        ),
        None,
    );
    page.resize(320.0, 180.0);
    let setup = "window.v = document.querySelector('video'); window.t = v.querySelector('track');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        return true";
    assert_eq!(run(&mut page, setup), "true");
    let mut render = |name: &str, css: &str| {
        let edit = format!(
            "document.getElementById('author').textContent = '{css}';
             await new Promise(done => {{ t.onload = done; t.src = '{name}.vtt'; t.track.mode = 'showing' }});
             await new Promise(done => setTimeout(done, 0)); return t.track.activeCues.length"
        );
        assert_eq!(run(&mut page, &edit), "2");
        let mut pixels = vec![0; 320 * 180 * 4];
        page.render(&mut pixels, 320, 180, 1.0);
        pixels
    };
    let reference = render("reference", "::cue { color:green; background:green; opacity:.5 }");
    assert!(reference.as_chunks::<4>().0.iter().any(|p| p[0] < 5 && (62..=66).contains(&p[1]) && p[2] < 5));
    // Embedded and document CSS now supply identical group opacity.
    for (name, css) in
        [("priority", "::cue { color:red }"), ("important", "@layer { ::cue { color:red !important } }")]
    {
        let actual = render(name, css);
        assert!(actual == reference, "{name}");
    }
}

#[test]
fn embedded_style_multiple_tracks_matches_document_voice_reference() {
    // As in the pinned WPT, the first track alone supplies a green ::cue.
    // Compare on the same paused frame, then replace the styled resource.
    const PAGE: &str = "<style>body { margin: 0 } video { display:block; width:128px }
        video::cue { font: 12px/15px sans-serif }</style>
        <video src=vp9.webm><track src=styled.vtt><track src=plain.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        window.a = v.querySelector('track'); window.b = v.lastElementChild;
        const show = el => new Promise(done => {
            el.onload = done; el.track.mode = 'showing';
            if (el.readyState === 2) done();
        });
        await Promise.all([show(a), show(b)]);
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        await new Promise(done => setTimeout(done, 0));
        return a.track.activeCues.length + b.track.activeCues.length";
    assert_eq!(run(&mut page, setup), "2");
    let render = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        pixels
    };
    let embedded = render(&mut page);
    let green = |pixels: &[u8]| pixels.as_chunks::<4>().0.iter().any(|p| p[1] > 64 && p[0] < 32 && p[2] < 32);
    assert!(green(&embedded));
    let replace = "await new Promise(done => { a.onload = done; a.src = 'plain.vtt' });
        await new Promise(done => setTimeout(done, 0)); return a.track.activeCues.length";
    assert_eq!(run(&mut page, replace), "1");
    assert!(!green(&render(&mut page)));
    let reference = "document.querySelector('style').textContent += '::cue(v[voice=First]) { color:green }';
        a.track.cues[0].text = '<v First>A <i>first</i> <b>cue</b>';
        await new Promise(done => setTimeout(done, 0)); return b.track.activeCues.length";
    assert_eq!(run(&mut page, reference), "1");
    assert!(embedded == render(&mut page));
}

#[test]
fn live_cue_white_space_changes_restore_original_spaces_without_resampling() {
    const PAGE: &str = "<style>
        body { margin: 0 } video { display:block; width:320px; height:240px }
        ::cue { color:transparent; background:red; font-family:monospace;
                font-size:16px; line-height:24px }
        video.join::cue { white-space:normal }
        video.keep::cue { white-space:pre }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 300.0);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 5, 'A    B\\nC');
        t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let mut bounds = |class: &str| {
        let edit = format!("v.className = '{class}'; return t.activeCues[0] === c");
        assert_eq!(run(&mut page, &edit), "true");
        let mut pixels = vec![0; 400 * 300 * 4];
        page.render(&mut pixels, 400, 300, 1.0);
        let widths = pixels
            .as_chunks::<{ 400 * 4 }>()
            .0
            .iter()
            .take(240)
            .map(|row| row.as_chunks::<4>().0.iter().filter(|p| p[0] > 200 && p[1] < 32).count());
        let widest = widths.clone().max().unwrap();
        (widest, widths.filter(|&w| w > 0).count())
    };
    let initial = bounds("");
    assert_eq!(initial.1, 48);
    assert_eq!(bounds("join").1, 24);
    let kept = bounds("keep");
    assert_eq!(kept.1, 48);
    assert!(kept.0 > initial.0);
    assert_eq!(bounds(""), initial);
}

#[test]
fn horizontal_ruby_paints_above_the_base_without_intercepting_hits() {
    const PAGE: &str = "<style>
        body { margin: 0 } video { display:block; width:320px; height:240px }
        ::cue { color: transparent; background: transparent; font-size: 20px; line-height: 28px }
        video.kept::cue { white-space: pre; opacity: .5 }
        ::cue(ruby) { background: red }
        ::cue(rt) { background: lime }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 300.0);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const track = v.addTextTrack('captions');
        const cue = new VTTCue(0, 5, '<ruby>A<rt>  reading  </rt></ruby>');
        cue.line = 0; cue.size = 50; track.addCue(cue); track.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return track.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let mut pixels = vec![0; 400 * 300 * 4];
    page.render(&mut pixels, 400, 300, 1.0);
    let mut rows = [Vec::new(), Vec::new()];
    for (y, row) in pixels.as_chunks::<{ 400 * 4 }>().0.iter().take(240).enumerate() {
        for (x, pixel) in row.as_chunks::<4>().0.iter().take(320).enumerate() {
            if pixel[0] > 200 || pixel[1] > 200 {
                assert!((80..240).contains(&x) && y < 56);
            }
            if x == 160 {
                for (channel, painted) in rows.iter_mut().enumerate() {
                    if pixel[channel] > 200 {
                        painted.push(y);
                    }
                }
            }
        }
    }
    assert_eq!(rows[0].len(), 28);
    assert_eq!(rows[1].len(), 14);
    assert!(rows[1][13] < rows[0][0]);
    let hits = "return [14, 35].every(y => document.elementFromPoint(160, y) === v)";
    assert_eq!(run(&mut page, hits), "true");
    // Restyle the same active cue. The padded reading widens while both
    // layers fade together, with the same clip and hit target.
    let reading_width = |pixels: &[u8]| {
        pixels[14 * 400 * 4..15 * 400 * 4].as_chunks::<4>().0.iter().filter(|p| p[1] > 64).count()
    };
    let original = reading_width(&pixels);
    assert_eq!(run(&mut page, "v.className = 'kept'; return true"), "true");
    page.render(&mut pixels, 400, 300, 1.0);
    assert!(reading_width(&pixels) > original);
    for (y, channel) in [(14, 1), (35, 0)] {
        assert!((120..=136).contains(&pixels[(y * 400 + 160) * 4 + channel]));
    }
    assert_eq!(run(&mut page, hits), "true");
}

#[test]
fn overlapping_file_regions_reanchor_on_resize_and_reveal_the_surviving_track() {
    const PAGE: &str = "<style>
        body { margin:0 } video { display:block; width:100vw; height:100vh }
        ::cue { background:transparent; color:transparent; font:16px/36px monospace }
        ::cue(b) { background:red } ::cue(i) { background:lime }
        </style><video src=vp9.webm><track src=region.vtt><track src=region.vtt></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 300.0);
    let setup = "window.v = document.querySelector('video');
        const tracks = Array.from(v.querySelectorAll('track'));
        await Promise.all(tracks.map(el => new Promise(done => {
            el.onload = done; el.track.mode = 'showing'; if (el.readyState === 2) done();
        })));
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        for (const [i, el] of tracks.entries()) {
            const c = el.track.activeCues[0], r = c.region;
            r.regionAnchorX = r.regionAnchorY = r.viewportAnchorX = r.viewportAnchorY = 50;
            c.text = i ? '<i>MMMM</i>' : '<b>MMMM</b>';
        }
        await new Promise(done => setTimeout(done, 0)); return v.textTracks.length";
    assert_eq!(run(&mut page, setup), "2");
    let check = |page: &mut Page, w: usize, h: usize, channel: usize| {
        page.resize(w as f32, h as f32);
        let mut pixels = vec![0; w * h * 4];
        page.render(&mut pixels, w as u32, h as u32, 1.0);
        let rows: Vec<_> = (0..h).filter(|&y| pixels[(y * w + w / 2) * 4 + channel] > 200).collect();
        let half = h * 3 / 100;
        assert_eq!(rows, (h / 2 - half..h / 2 + half).collect::<Vec<_>>());
    };
    check(&mut page, 400, 300, 1);
    check(&mut page, 800, 600, 1);
    let remove = "v.lastElementChild.remove(); await new Promise(done => setTimeout(done, 0));
        return [v.textTracks.length, document.elementFromPoint(400, 300) === v]";
    assert_eq!(run(&mut page, remove), "1,true");
    check(&mut page, 800, 600, 0);
    check(&mut page, 400, 300, 0);
}

#[test]
fn paused_captions_follow_the_contained_picture_through_fullscreen_and_resize() {
    const PAGE: &str = "<style>body { margin:0; background:black }
        video { display:block; width:320px; height:180px; object-fit:contain }
        ::cue { color:transparent; background:lime; white-space:pre; font:20px/1 monospace }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(320.0, 400.0);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        v.onclick = () => v.requestFullscreen();
        const t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 3, 'M'.repeat(64));
        t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0));
        return [v.videoWidth, v.videoHeight, v.paused]";
    assert_eq!(run(&mut page, setup), "64,48,true");
    let check = |page: &mut Page, height: u32, left: usize, right: usize, bottom: usize| {
        let mut pixels = vec![0; 320 * height as usize * 4];
        page.render(&mut pixels, 320, height, 1.0);
        for (i, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % 320, i / 320);
            let inside = (left..right).contains(&x) && (bottom - 20..bottom).contains(&y);
            assert_eq!(p[1] > 200 && p[0] < 30 && p[2] < 30, inside, "at {x},{y} bottom={bottom}");
        }
    };
    // Pillarboxes are outside the caption clip, including on a retained redraw.
    check(&mut page, 400, 40, 280, 180);
    page.evaluate("c.size = 50").unwrap();
    check(&mut page, 400, 100, 220, 180);
    page.evaluate("c.size = 100; v.style.objectPosition = 'right center'").unwrap();
    check(&mut page, 400, 80, 320, 180);
    page.evaluate("v.style.objectPosition = 'center'").unwrap();
    page.click(160.0, 60.0);
    page.run_until(Duration::from_secs(10), &mut |page| page.fullscreen_element().is_some());
    assert!(page.fullscreen_element().is_some());
    check(&mut page, 400, 0, 320, 320);
    // The bar fits below the picture, then overlaps its last 20 pixels.
    page.evaluate("v.controls = true").unwrap();
    check(&mut page, 400, 0, 320, 320);
    page.resize(320.0, 280.0);
    check(&mut page, 280, 0, 320, 240);
    // No event-loop turn between the attribute change and paint. With
    // pillarboxes the full 40px bar overlaps the picture.
    page.evaluate("v.removeAttribute('controls')").unwrap();
    page.resize(320.0, 180.0);
    check(&mut page, 180, 40, 280, 180);
    page.evaluate("v.setAttribute('controls', '')").unwrap();
    check(&mut page, 180, 40, 280, 140);
    page.resize(320.0, 280.0);
    check(&mut page, 280, 0, 320, 240);
    page.exit_fullscreen();
    assert!(page.fullscreen_element().is_none());
    check(&mut page, 280, 40, 280, 140);
    assert_eq!(page.evaluate("v.paused && v.currentTime === 0").unwrap(), "true");
}

#[test]
fn paused_control_toggles_keep_region_and_ordinary_captions_visible() {
    const PAGE: &str = "<style>body { margin:0; background:black }
        video { display:block; width:400px; height:300px }
        ::cue { color:transparent; background:transparent; font:20px/1 monospace }
        ::cue(.region) { background-color:lime }
        ::cue(.plain) { background-color:red }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    page.resize(400.0, 300.0);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions'), r = new VTTRegion();
        r.lines = 1; r.width = 100; r.regionAnchorY = r.viewportAnchorY = 100;
        const a = new VTTCue(0, 2, '<c.region>MMMM</c>'); a.region = r;
        t.addCue(a); t.addCue(new VTTCue(0, 2, '<c.plain>MMMM</c>'));
        t.mode = 'showing'; await new Promise(done => setTimeout(done, 0));
        return [v.paused, t.activeCues.length]";
    assert_eq!(run(&mut page, setup), "true,2");
    let mut pixels = vec![0; 400 * 300 * 4];
    for controls in [true, false, true, false] {
        let script = format!(
            "v.controls = {controls}; await new Promise(done => setTimeout(done, 0));
             return [v.paused, v.textTracks[0].activeCues.length]"
        );
        assert_eq!(run(&mut page, &script), "true,2");
        page.render(&mut pixels, 400, 300, 1.0);
        let end = if controls { 260 } else { 300 };
        for y in 0..300 {
            let i = (y * 400 + 200) * 4;
            let [red, green] = [pixels[i], pixels[i + 1]];
            assert_eq!(green > 200 && red < 30, (end - 18..end).contains(&y), "green at {y}");
            assert_eq!(red > 200 && green < 30, (220..240).contains(&y), "red at {y}");
        }
    }
}

#[test]
fn live_file_regions_move_and_clip_without_intercepting_video_hits() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { color: lime; background: transparent }
        </style><video src=vp9.webm><track default kind=captions src=region.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        await new Promise(done => setTimeout(done, 0));
        window.c = v.textTracks[0].activeCues[0]; window.r = c.region; return r.id";
    assert_eq!(run(&mut page, setup), "r");
    let frames = "v.getVideoPlaybackQuality().totalVideoFrames";
    let before = page.evaluate(frames).unwrap();
    let listen = "window.changes = 0; c.track.oncuechange = c.onenter = c.onexit = () => changes++";
    page.evaluate(listen).unwrap();
    let check = |page: &mut Page, edit: &str, expected: Option<[usize; 4]>| {
        // Paint immediately, before a timer or media task can refresh the region.
        page.evaluate(edit).unwrap();
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        let mut seen = false;
        for y in 0..96 {
            for x in 0..128 {
                if pixels[(y * 200 + x) * 4 + 1] > 64 {
                    let [left, top, right, bottom] = expected.expect("hidden region painted");
                    assert!((left..right).contains(&x) && (top..bottom).contains(&y));
                    seen = true;
                }
            }
        }
        assert_eq!(seen, expected.is_some());
        assert_eq!(page.evaluate("document.elementFromPoint(96, 8) === v").unwrap(), "true");
    };
    check(&mut page, "", Some([64, 0, 128, 32]));
    check(&mut page, "r.regionAnchorX = 100; r.viewportAnchorY = 50", Some([0, 48, 64, 80]));
    check(&mut page, "r.lines = 0", None);
    check(&mut page, "r.lines = 1; r.width = 25", Some([32, 48, 64, 80]));
    let assign = "window.live = new VTTRegion(); live.lines = 1; live.width = 50;
        live.regionAnchorY = 0; live.viewportAnchorY = 0; c.region = live";
    check(&mut page, assign, Some([0, 0, 64, 32]));
    check(&mut page, "live.viewportAnchorX = 25; live.viewportAnchorX = 50", Some([64, 0, 128, 32]));
    check(&mut page, "live.width = 25", Some([64, 0, 96, 32]));
    check(&mut page, "live.lines = 0", None);
    check(&mut page, "live.lines = 1; live.viewportAnchorY = 50", Some([64, 48, 96, 80]));
    check(&mut page, "c.region = null", Some([0, 64, 128, 96]));
    check(&mut page, "live.lines = 0; r.lines = 0", Some([0, 64, 128, 96]));
    let flush = "await new Promise(done => setTimeout(done, 0)); return [changes, v.paused, v.currentTime]";
    assert_eq!(run(&mut page, flush), "0,true,0");
    assert_eq!(page.evaluate(frames).unwrap(), before);
}

#[test]
fn paused_region_swaps_only_redraw_the_current_track() {
    const PAGE: &str = "<style>body { margin: 0; background: black }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif; color: lime }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.pair = [v.addTextTrack('captions'), v.addTextTrack('captions')];
        window.regions = Array.from({length: 8}, () => new VTTRegion());
        for (const t of pair) t.addCue(new VTTCue(0, 2, 'Hi'));
        window.swap = i => {
            const t = pair[i % 2], r = regions[i % 8];
            pair[1 - i % 2].mode = 'hidden';
            r.lines = 1; t.cues[0].region = r; t.mode = 'showing';
        };
        return v.getVideoPlaybackQuality().totalVideoFrames";
    let before = run(&mut page, setup);
    let mut pixels = vec![0; 128 * 96 * 4];
    let mut painted = |page: &mut Page| {
        page.render(&mut pixels, 128, 96, 1.0);
        pixels.as_chunks::<4>().0.iter().any(|p| p[1] > 64)
    };
    for i in 0..32 {
        page.evaluate(&format!("swap({i})")).unwrap();
        assert!(painted(&mut page));
        page.evaluate(&format!("regions[{}].lines = 2", (i + 7) % 8)).unwrap();
        assert!(painted(&mut page));
        page.evaluate(&format!("regions[{}].lines = 0", i % 8)).unwrap();
        assert!(!painted(&mut page));
    }
    assert_eq!(page.evaluate("v.getVideoPlaybackQuality().totalVideoFrames").unwrap(), before);
}

#[test]
fn timestamp_styles_follow_playback_seeks_and_edits_without_cue_events() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { color: transparent; background: transparent }
        video::cue(:past) { color: lime }
        video::cue(:future) { color: blue }
        </style><video muted src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 1, 'Hi<00:00.250><b>Jo</b>');
        const ready = new Promise(done => t.oncuechange = done);
        c.size = 50; t.addCue(c); t.mode = 'showing'; await ready;
        window.changes = 0; t.oncuechange = c.onenter = c.onexit = () => changes++;
        window.seek = time => new Promise(done => { v.onseeked = done; v.currentTime = time });
        return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    assert_eq!(cue_channels(&mut page, ""), [false, true]);
    let play = "await v.play();
        while (v.currentTime < 0.35 && !v.ended) await new Promise(done => setTimeout(done, 10));
        v.pause()";
    assert_eq!(cue_channels(&mut page, play), [true, false]);
    assert_eq!(cue_channels(&mut page, "await seek(0.25)"), [false, false]);
    assert_eq!(cue_channels(&mut page, "await seek(0.125)"), [false, true]);
    assert_eq!(cue_channels(&mut page, "c.text = 'Hi<00:00.100>Jo'"), [true, false]);
    assert_eq!(cue_channels(&mut page, "c.text = 'Hi Jo'"), [false, false]);
    assert_eq!(run(&mut page, "return changes"), "0");
}

#[test]
fn voice_styles_follow_live_speaker_and_selector_edits_inside_the_cue_clip() {
    const PAGE: &str = r#"<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { color: transparent; background: transparent }
        video.live::cue(v[voice="A & B"]) { color: lime; font-weight: bold; text-decoration: underline }
        video.live::cue(v[voice=Bob]) { color: transparent; background: blue }
        </style><video class=live src=vp9.webm></video>"#;
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 1, '<v A &amp; B><i>Hi</i></v>Hi');
        c.size = 50; t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    assert_eq!(cue_channels(&mut page, ""), [true, false]);
    let nested = "c.text = '<v A &amp; B><v Bob>Hi</v><c.child>Hi</c></v>'";
    assert_eq!(cue_channels(&mut page, nested), [true, true]);
    assert_eq!(cue_channels(&mut page, "c.text = '<v Bob>Hi</v>Hi'"), [false, true]);
    assert_eq!(cue_channels(&mut page, "c.text = '<v bob>Hi</v>Hi'"), [false, false]);
    let edit = "document.querySelector('style').textContent +=
        'video.live::cue(v[voice=bob]) { color: lime }'";
    assert_eq!(cue_channels(&mut page, edit), [true, false]);
    assert_eq!(cue_channels(&mut page, "v.className = ''"), [false, false]);
}

#[test]
fn replacing_a_paused_file_then_removing_its_pending_track_clears_each_overlay() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { background: transparent; color: lime }
        video::cue(.own) { color: blue }
        </style><video src=vp9.webm><track default kind=captions src=closed.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video'); window.el = v.querySelector('track');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = el.track; t.cues[0].size = 50;
        window.own = new VTTCue(0, 1, '<c.own>Hi</c>'); own.size = 50; t.addCue(own);
        await new Promise(done => setTimeout(done, 0));
        window.eventsSeen = 0; el.onload = el.onerror = () => eventsSeen++;
        return v.getVideoPlaybackQuality().totalVideoFrames";
    let before = run(&mut page, setup);
    assert_eq!(rendered_cue_channels(&mut page), [true, true]);
    page.evaluate("el.src = 'late-open.vtt'").unwrap();
    assert_eq!(rendered_cue_channels(&mut page), [false, true]);
    assert_eq!(page.evaluate("el.readyState").unwrap(), "1");
    page.evaluate("el.remove()").unwrap();
    assert_eq!(rendered_cue_channels(&mut page), [false, false]);
    let barrier = "const b = document.createElement('track');
        b.track.mode = 'hidden'; b.src = 'late-error.vtt';
        await new Promise(done => { b.onerror = done; v.append(b) });
        return [eventsSeen, el.readyState, t.cues.length, t.cues[0] === own, v.paused]";
    assert_eq!(run(&mut page, barrier), "0,0,1,true,true");
    assert_eq!(page.evaluate("v.getVideoPlaybackQuality().totalVideoFrames").unwrap(), before);
}

#[test]
fn paused_track_metadata_repaints_without_reselecting_or_advancing_video() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { background: transparent; color: transparent }
        video::cue(:lang(en)) { color: lime }
        video::cue(:lang(fr)) { color: blue }
        </style><video src=vp9.webm>
        <track default kind=captions srclang=en src=closed.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video'); window.el = v.querySelector('track');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = el.track; t.mode = 'showing'; window.c = t.activeCues[0]; c.size = 50;
        await new Promise(done => setTimeout(done, 0));
        window.changes = 0; v.textTracks.onchange = t.oncuechange = el.onload = () => changes++;
        return v.getVideoPlaybackQuality().totalVideoFrames";
    let before = run(&mut page, setup);
    assert_eq!(rendered_cue_channels(&mut page), [true, false]);
    let mut check = |edit: &str, expected: [bool; 2]| {
        page.evaluate(edit).unwrap();
        // No timer or media task between the mutation and this paint.
        assert_eq!(rendered_cue_channels(&mut page), expected);
    };
    check("el.srclang = 'fr-CA'", [false, true]);
    check("el.label = 'French'", [false, true]);
    check("el.kind = 'metadata'", [false, false]);
    check("el.srclang = 'en'", [false, false]);
    check("el.kind = 'subtitles'", [true, false]);
    let state = "await new Promise(done => setTimeout(done, 0));
        return [v.paused, t === el.track, t.activeCues[0] === c,
            t.mode, t.kind, t.label, t.language, changes]";
    assert_eq!(run(&mut page, state), "true,true,true,showing,subtitles,French,en,0");
    for mode in ["hidden", "disabled"] {
        let edit = format!(
            "t.mode = '{mode}'; el.kind = 'metadata'; el.label = ''; el.srclang = 'fr';
            el.kind = 'captions'; await new Promise(done => setTimeout(done, 0)); return t.mode"
        );
        assert_eq!(run(&mut page, &edit), mode);
        assert_eq!(rendered_cue_channels(&mut page), [false, false]);
    }
    assert_eq!(page.evaluate("v.getVideoPlaybackQuality().totalVideoFrames").unwrap(), before);
}

#[test]
fn cue_language_follows_the_track_nested_markup_and_live_edits() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { background: transparent; color: transparent }
        video::cue(:lang(en)) { color: lime }
        video::cue(:lang(fr)) { color: blue }
        </style><video lang=fr src=vp9.webm>
        <track default kind=captions srclang=EN-US src=closed.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video'); window.el = v.querySelector('track');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.c = el.track.activeCues[0]; c.size = 50; return c.text";
    assert_eq!(run(&mut page, setup), "speech");
    let paint = cue_channels;
    assert_eq!(paint(&mut page, ""), [true, false]);
    assert_eq!(paint(&mut page, "el.srclang = 'fr-CA'"), [false, true]);
    assert_eq!(paint(&mut page, "el.removeAttribute('srclang')"), [false, false]);
    let nested = "c.text = '<lang en><b>A</b><lang fr>B</lang>C</lang>D'";
    assert_eq!(paint(&mut page, nested), [true, true]);
    assert_eq!(paint(&mut page, "c.text = '<lang FR>ABCD</lang>'"), [false, true]);
    let change = "document.querySelector('style').textContent +=
        'video::cue(:lang(fr)) { color: lime }'";
    assert_eq!(paint(&mut page, change), [true, false]);
    assert_eq!(paint(&mut page, "c.text = 'ABCD'"), [false, false]);
    let script = "el.track.mode = 'hidden';
        const t = v.addTextTrack('captions', 'test', 'en-GB');
        const next = new VTTCue(0, 1, 'Hi'); next.size = 50;
        t.addCue(next); t.mode = 'showing'";
    assert_eq!(paint(&mut page, script), [true, false]);
}

#[test]
fn scoped_cue_classes_follow_live_video_and_cue_edits() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }
        video::cue { color: transparent; background: transparent }
        video.live::cue(.hot) { color: lime; font-weight: bold; text-decoration: underline }
        video.live::cue(.cold) { background: blue; font-style: italic }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 1, '<c.hot><i>Hi</i></c><c.cold>Hi</c>');
        c.size = 50; t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let paint = cue_channels;
    assert_eq!(paint(&mut page, "v.className = ''"), [false, false]);
    assert_eq!(paint(&mut page, "v.className = 'live'"), [true, true]);
    assert_eq!(paint(&mut page, "c.text = '<c.Hot>Hi</c><c.cold>Hi</c>'"), [false, true]);
    assert_eq!(paint(&mut page, "c.text = '<c.hot>Hi</c>Hi'"), [true, false]);
    let replace = "document.querySelector('style').textContent +=
        'video.live::cue(.hot) { color: blue !important }'";
    assert_eq!(paint(&mut page, replace), [false, true]);
    assert_eq!(paint(&mut page, "v.className = ''"), [false, false]);
}

#[test]
fn live_cue_styles_repaint_inside_the_same_caption_box() {
    const PAGE: &str = "<style>
        body { margin: 0 }
        video { display: block; width: 128px; font-size: 32px }
        video::cue { font: 12px/15px sans-serif }
        video.ink::cue { color: lime; background: transparent }
        video.faded::cue { color: rgba(0, 255, 0, .5); background: transparent }
        video.tint::cue { color: transparent; background-color: rgba(255, 0, 0, .5) }
        video.half::cue { color: red; background: red; opacity: .5 }
        video.hidden::cue { color: red; background: red; opacity: 0 }
        video.tall::cue { color: transparent; background: red; font-size: 12px; line-height: 2 }
        video.fixed::cue { color: transparent; background: red; font-size: 12px; line-height: 24px }
        video.clear::cue { color: transparent; background: transparent }
        video.shadow::cue { color: transparent; background: transparent;
            text-shadow: 1px 0 lime, 1px 0 red, 90px 0 blue }
        video.shadow.off::cue { text-shadow: none }
        video.emphasis::cue { font-weight: bold; font-style: italic; text-decoration: none }
        video.none::cue { text-decoration: none }
        video.lines::cue { color: transparent; background: transparent;
            text-decoration: overline line-through solid lime 2px }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions');
        const c = new VTTCue(0, 1, '<u>Wide</u>');
        c.size = 50; t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let paint = |page: &mut Page, class: &str| {
        let edit = format!("v.className = '{class}'; return document.elementFromPoint(64, 88) === v");
        assert_eq!(run(page, &edit), "true");
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        let mut visible = Vec::new();
        for y in 0..96 {
            for x in 0..128 {
                let i = (y * 200 + x) * 4;
                let rgb = [pixels[i], pixels[i + 1], pixels[i + 2]];
                if rgb.iter().any(|&v| v > 20) {
                    assert!((32..96).contains(&x));
                    visible.push((i, rgb));
                }
            }
        }
        visible
    };
    let plain = paint(&mut page, "");
    assert!(!plain.is_empty());
    let ink = paint(&mut page, "ink");
    // Letters stay in place. macOS makes brighter ones a little thicker, which can
    // add or drop pixels that they hardly touch, but none that they clearly cover.
    let covers = |all: &[(usize, [u8; 3])], part: &[(usize, [u8; 3])]| {
        let mut clear = part.iter().filter(|(_, rgb)| rgb.iter().any(|&v| v > 60)).peekable();
        clear.peek().is_some() && clear.all(|(at, _)| all.binary_search_by_key(at, |p| p.0).is_ok())
    };
    assert!(covers(&ink, &plain) && covers(&plain, &ink));
    assert!(ink.iter().all(|&(_, [r, g, b])| r < 10 && g > 20 && b < 10));
    let faded = paint(&mut page, "faded");
    assert!(faded.iter().any(|&(_, [r, g, b])| r < 10 && (120..=136).contains(&g) && b < 10));
    assert!(faded.iter().all(|&(_, [_, g, _])| g < 210));
    let tint = paint(&mut page, "tint");
    let half = paint(&mut page, "half");
    assert!(!half.is_empty());
    assert!(half.iter().all(|&(_, [r, g, b])| r <= 136 && g < 10 && b < 10));
    assert!(paint(&mut page, "hidden").is_empty());
    let tall = paint(&mut page, "tall");
    assert!(tall.len() > tint.len());
    assert_eq!(paint(&mut page, "fixed"), tall);
    assert_eq!(paint(&mut page, "tint"), tint);
    assert!(tint.len() > ink.len());
    assert!(tint.iter().any(|&(_, [r, g, b])| (120..=136).contains(&r) && g < 10 && b < 10));
    assert!(tint.iter().all(|&(_, [_, g, b])| g < 10 && b < 10));
    assert!(paint(&mut page, "clear").is_empty());
    let shadow = paint(&mut page, "shadow");
    assert!(shadow.iter().any(|&(_, [r, g, b])| g > 150 && g > r && b < 10));
    assert!(shadow.iter().all(|&(_, [_, _, b])| b < 10));
    assert!(paint(&mut page, "shadow off").is_empty());
    let lines = paint(&mut page, "lines");
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|&(_, [r, g, b])| r < 10 && g > 20 && b < 10));
    assert_eq!(paint(&mut page, "none"), plain);
    let emphasis = paint(&mut page, "emphasis");
    assert!(!emphasis.is_empty());
    assert_eq!(paint(&mut page, ""), plain);
    let inline = "v.textTracks[0].activeCues[0].text = '<b><i><u>Wide</u></i></b>';
        await new Promise(done => setTimeout(done, 0)); return v.textTracks[0].activeCues.length";
    assert_eq!(run(&mut page, inline), "1");
    // Repeating the same emphasis inline must not paint it a second time.
    assert_eq!(paint(&mut page, "emphasis"), emphasis);
}

#[test]
fn showing_captions_paint_above_the_film_without_becoming_hit_targets() {
    const PAGE: &str = "<style>body { margin: 0 } video { display: block; width: 128px }
        video::cue { font: 12px/15px sans-serif }</style>
        <video src=vp9.webm><track default kind=captions src=closed.vtt></video>";
    let mut page = load(serve(PAGE), None);
    // The first second is black. Count bright glyph pixels rather than
    // depending on the platform's exact font metrics or antialiasing.
    let ink = |page: &mut Page, rows: std::ops::Range<usize>| {
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        rows.flat_map(|y| (0..128).map(move |x| (y * 200 + x) * 4)).filter(|&i| pixels[i] > 100).count()
    };
    let setup = "window.v = document.querySelector('video'); window.t = v.textTracks[0];
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.c = t.cues[0];
        return [t.mode, t.activeCues[0] === c, document.elementFromPoint(64, 83) === v]";
    assert_eq!(run(&mut page, setup), "showing,true,true");
    assert!(ink(&mut page, 70..96) > 0);
    let edit = |page: &mut Page, code: &str| {
        let script =
            format!("{code}; await new Promise(done => setTimeout(done, 0)); return t.activeCues.length");
        assert_eq!(run(page, &script), "1");
    };
    // Render before any queued media task can correct a stale overlay.
    let frames = "v.getVideoPlaybackQuality().totalVideoFrames";
    let before = page.evaluate(frames).unwrap();
    page.evaluate("window.modes = []; v.textTracks.onchange = () => modes.push(t.mode)").unwrap();
    page.evaluate("t.mode = 'hidden'; t.mode = 'showing'; t.mode = 'hidden'").unwrap();
    assert_eq!(ink(&mut page, 0..96), 0);
    assert_eq!(page.evaluate("t.activeCues[0] === c && modes.length === 0").unwrap(), "true");
    let flush = "await new Promise(done => setTimeout(done, 0)); return modes.join()";
    assert_eq!(run(&mut page, flush), "hidden");
    page.evaluate("t.mode = 'showing'").unwrap();
    assert!(ink(&mut page, 70..96) > 0);
    page.evaluate("t.mode = 'disabled'").unwrap();
    assert_eq!(ink(&mut page, 0..96), 0);
    page.evaluate("t.mode = 'showing'").unwrap();
    assert!(ink(&mut page, 70..96) > 0);
    assert_eq!(run(&mut page, flush), "hidden,showing");
    assert_eq!(page.evaluate(frames).unwrap(), before);
    edit(&mut page, "v.controls = true");
    assert!(ink(&mut page, 30..55) > 0);
    edit(&mut page, "v.controls = false");
    assert!(ink(&mut page, 30..55) > 0);
    assert_eq!(ink(&mut page, 70..96), 0);
    // Equal decoded text with different markup must invalidate cached rows.
    edit(&mut page, "c.text = 'I&nbsp;&nbsp;&nbsp;&nbsp;I'");
    let plain = ink(&mut page, 70..96);
    edit(&mut page, "c.text = '<u>I&nbsp;&nbsp;&nbsp;&nbsp;I</u>'");
    assert!(ink(&mut page, 70..96) > plain);
    edit(&mut page, "c.text = 'I&nbsp;&nbsp;&nbsp;&nbsp;I'");
    assert_eq!(ink(&mut page, 70..96), plain);
    edit(&mut page, "c.text = '<00:00.100><b></b>'");
    assert_eq!(ink(&mut page, 0..96), 0);
    edit(&mut page, "c.text = '<v A>First &amp; second\\n字幕</v>'");
    assert!(ink(&mut page, 50..75) > 0);
    let isolated = "const ctx = new OffscreenCanvas(128, 96).getContext('2d');
        ctx.drawImage(v, 0, 0, 128, 96);
        const data = ctx.getImageData(0, 0, 128, 96).data;
        return data.some((value, i) => i % 4 === 0 && value > 100)";
    assert_eq!(run(&mut page, isolated), "false");
    // A too-tall half-width cue stays active, but no prefix should appear.
    edit(&mut page, "c.size = 50; c.text = 'A long caption with several words. '.repeat(30)");
    assert_eq!(ink(&mut page, 0..96), 0);
    edit(&mut page, "c.text = 'prefix' + ' '.repeat(5000)");
    assert_eq!(ink(&mut page, 0..96), 0);
    edit(&mut page, "c.text = 'short'");
    assert!(ink(&mut page, 70..96) > 0);
    page.evaluate("t.removeCue(c)").unwrap();
    assert_eq!(ink(&mut page, 0..96), 0);
    assert_eq!(page.evaluate("t.activeCues.length === 0 && c.track === null").unwrap(), "true");
    edit(&mut page, "t.addCue(c)");
    assert!(ink(&mut page, 70..96) > 0);
    page.evaluate("window.other = v.addTextTrack('captions'); other.addCue(c)").unwrap();
    assert_eq!(ink(&mut page, 0..96), 0);
    page.evaluate("other.mode = 'showing'").unwrap();
    assert!(ink(&mut page, 0..96) > 0);
    page.evaluate("other.removeCue(c)").unwrap();
    assert_eq!(ink(&mut page, 0..96), 0);
    assert_eq!(page.evaluate(frames).unwrap(), before);
    assert_eq!(page.evaluate("v.paused && v.currentTime === 0").unwrap(), "true");
    edit(&mut page, "t.addCue(c)");
    let metadata = "const m = v.addTextTrack('metadata'); m.mode = 'showing';
        m.addCue(new VTTCue(0, 2, 'private')); t.mode = 'disabled';
        await new Promise(done => setTimeout(done, 0)); return m.activeCues.length";
    assert_eq!(run(&mut page, metadata), "1");
    assert_eq!(ink(&mut page, 0..96), 0);
}

#[test]
fn paused_vertical_cues_paint_ordered_columns_inside_the_video_and_controls_clip() {
    const PAGE: &str = "<style>body { margin:0; background:black }
        video { display:block; width:128px; height:96px }
        ::cue { color:transparent; background:transparent; white-space:pre; font:16px/1 monospace }
        ::cue(.first) { background-color:lime }
        ::cue(.second) { background-color:red }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions'), line = 'M'.repeat(20);
        window.c = new VTTCue(0, 2, '<c.first>' + line + '</c>\\n<c.second>' + line + '</c>');
        c.vertical = 'rl'; c.line = 0; c.align = 'left'; c.position = 0; c.positionAlign = 'line-left';
        t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let check = |page: &mut Page, first: usize, second: usize, bottom: usize| {
        let mut pixels = vec![0; 128 * 96 * 4];
        page.render(&mut pixels, 128, 96, 1.0);
        for (i, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % 128, i / 128);
            let green = p[1] > 200 && p[0] < 30;
            let red = p[0] > 200 && p[1] < 30;
            assert_eq!(green, y < bottom && (first..first + 16).contains(&x), "green at {x},{y}");
            assert_eq!(red, y < bottom && (second..second + 16).contains(&x), "red at {x},{y}");
        }
    };
    check(&mut page, 112, 96, 96);
    page.evaluate("c.vertical = 'lr'").unwrap();
    check(&mut page, 0, 16, 96);
    page.evaluate("c.snapToLines = false; c.line = 50; c.lineAlign = 'center'; c.size = 50").unwrap();
    check(&mut page, 48, 64, 48);
    let controls = "v.controls = true; c.vertical = 'rl'; c.size = 100;
        await new Promise(done => setTimeout(done, 0)); return v.paused";
    assert_eq!(run(&mut page, controls), "true");
    check(&mut page, 64, 48, 56);
}

#[test]
fn multiline_shadows_cross_rows_but_stop_at_video_edges_and_controls() {
    const PAGE: &str = "<style>body { margin:8px; background:#555 }
        video { display:block; width:128px; height:96px }
        ::cue { font:20px/1 monospace; white-space:pre; color:lime; background:red;
            text-shadow:0 20px blue, 0 -20px blue, -8px 0 4px red, 8px 0 4px red }
        ::cue(.clear) { color:transparent; background-color:red }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = v.addTextTrack('captions');
        const line = 'MMMMMMMMMMMMMMMM';
        const c = new VTTCue(0, 2, line + '\\n<c.clear>' + line + '</c>');
        c.align = 'left'; t.addCue(c); return v.paused";
    assert_eq!(run(&mut page, setup), "true");
    let render = |page: &mut Page, script: &str| {
        page.evaluate(script).unwrap();
        let mut pixels = vec![0; 144 * 112 * 4];
        page.render(&mut pixels, 144, 112, 1.0);
        pixels
    };
    for (controls, bottom) in [(false, 104), (true, 64)] {
        let hide = format!(
            "t.mode = 'hidden'; v.controls = {controls};
             await new Promise(done => setTimeout(done, 0)); return t.mode"
        );
        assert_eq!(run(&mut page, &hide), "hidden");
        let plain = render(&mut page, "");
        let painted = render(&mut page, "t.mode = 'showing'");
        let mut green = false;
        let mut blue = false;
        for (i, (p, old)) in painted.as_chunks::<4>().0.iter().zip(plain.as_chunks::<4>().0).enumerate() {
            let (x, y) = (i % 144, i / 144);
            if !(8..136).contains(&x) || !(bottom - 40..bottom).contains(&y) {
                assert_eq!(p, old, "outside cue at {x},{y}, controls={controls}");
            } else if y < bottom - 20 {
                // The second line's upward shadow must stay behind the first line.
                green |= p[1] > 200;
            } else {
                // The first line's downward shadow must cover the second background.
                blue |= p[2] > 200;
            }
        }
        assert!(green && blue, "controls={controls}, green={green}, blue={blue}");
    }
}

#[test]
fn multiline_span_backgrounds_preserve_ancestor_color_and_clip_each_row() {
    const PAGE: &str = "<style>body { margin:0; background:black }
        video { display:block; width:128px }
        ::cue { font:16px/1 monospace; color:transparent; background:transparent; white-space:pre }
        ::cue(.base) { background-color:rgba(255,0,0,.5) }
        ::cue(.clear) { background-color:transparent }
        ::cue(.tint) { background-color:rgba(0,0,255,.5) }
        </style><video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "const v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        const t = v.addTextTrack('captions');
        window.c = new VTTCue(0, 2, '<c.base>A<c.clear>   </c><b>   B</b></c>\\n\\n\
            <c.base><c.tint>CCCCCCCC</c></c>');
        c.line = 0; c.position = 25; c.positionAlign = 'line-left'; c.align = 'left'; c.size = 25;
        t.addCue(c); t.mode = 'showing';
        await new Promise(done => setTimeout(done, 0)); return t.activeCues.length";
    assert_eq!(run(&mut page, setup), "1");
    let mut pixels = vec![0; 128 * 96 * 4];
    page.render(&mut pixels, 128, 96, 1.0);
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i % 128, i / 128);
        let expected = match (x, y) {
            (32..64, 0..16) => [128_u8, 0, 0],
            (32..64, 32..48) => [64, 0, 128],
            _ => [0, 0, 0],
        };
        assert!(pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3), "{x},{y}: {pixel:?}");
    }
    // Adjacent spans and preserved spaces should cover exactly the same
    // pixels as a single run, including fractional shaping boundaries.
    page.evaluate("c.text = '<c.base>A      B</c>\\n\\n<c.base><c.tint>CCCCCCCC</c></c>'").unwrap();
    let mut reference = vec![0; pixels.len()];
    page.render(&mut reference, 128, 96, 1.0);
    assert!(pixels == reference);
    let collapse = "document.querySelector('style').textContent += '::cue { white-space: pre-line }';
        c.text = '<c.base>  A  </c>\\n   \\n<c.base>  B  </c>'";
    page.evaluate(collapse).unwrap();
    page.render(&mut pixels, 128, 96, 1.0);
    page.evaluate("c.text = '<c.base>A</c>\\n\\n<c.base>B</c>'").unwrap();
    page.render(&mut reference, 128, 96, 1.0);
    assert!(pixels == reference);
}

#[test]
fn authored_cue_geometry_and_live_edits_move_only_the_overlay() {
    const PAGE: &str = "<style>body { margin: 0 } video { display: block; width: 128px }
        ::cue { font: 12px/15px sans-serif }</style>
        <video src=vp9.webm><track default kind=subtitles src=placed.vtt></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        await new Promise(done => setTimeout(done, 0));
        window.t = v.textTracks[0]; window.c = t.activeCues[0];
        window.changes = 0; t.oncuechange = () => changes++;
        return [c.line, c.position, c.size, c.align]";
    assert_eq!(run(&mut page, setup), "0,0,50,left");
    // Locate white text on the black film without assuming a particular font.
    let bounds = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        let mut bounds = [128usize, 96, 0, 0];
        for y in 0..96 {
            for x in 0..128 {
                if pixels[4 * (200 * y + x)] > 100 {
                    bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
                }
            }
        }
        assert!(bounds[0] <= bounds[2]);
        bounds
    };
    let edit = |page: &mut Page, code: &str| {
        let script = format!("{code}; await new Promise(done => setTimeout(done, 0)); return changes");
        assert_eq!(run(page, &script), "0");
    };
    let [_, _, right, bottom] = bounds(&mut page);
    assert!(right < 32 && bottom < 24);
    // Render directly after script, without pumping timers or media tasks.
    let frames = "v.getVideoPlaybackQuality().totalVideoFrames";
    let before = page.evaluate(frames).unwrap();
    page.evaluate("c.text = ''; c.text = 'MMMM'").unwrap();
    assert!(bounds(&mut page)[2] > right);
    page.evaluate("c.line = 3; c.line = 5").unwrap();
    assert!(bounds(&mut page)[1] > bottom);
    page.evaluate("c.position = 50").unwrap();
    assert!(bounds(&mut page)[0] >= 64);
    page.evaluate("c.text = 'Hi'; c.position = 0; c.line = 0").unwrap();
    assert_eq!(bounds(&mut page)[2..], [right, bottom]);
    assert_eq!(page.evaluate(frames).unwrap(), before);
    assert_eq!(page.evaluate("v.paused && v.currentTime === 0 && changes === 0").unwrap(), "true");
    edit(&mut page, "c.align = 'right'");
    let [left, _, right, _] = bounds(&mut page);
    assert!(left >= 32 && right < 64);
    edit(&mut page, "c.position = 100; c.positionAlign = 'line-right'; c.size = 25; c.align = 'left'");
    assert!(bounds(&mut page)[0] >= 96);
    edit(&mut page, "c.snapToLines = false; c.line = 50; c.lineAlign = 'end'");
    let [_, top, _, bottom] = bounds(&mut page);
    assert!(top >= 24 && bottom < 48);
    edit(&mut page, "c.lineAlign = 'start'");
    assert!(bounds(&mut page)[1] >= 48);
    assert_eq!(run(&mut page, "return document.elementFromPoint(100, 52) === v"), "true");
    // A single glyph wider than the clamped box still paints through its
    // clip. Opaque background makes both edges independent of glyph ink.
    edit(
        &mut page,
        "document.querySelector('style').textContent +=
            '::cue { background:white; color:transparent; font:20px/1 monospace }';
         c.text = 'W'; c.size = 100; c.align = 'center'; c.positionAlign = 'auto'; c.position = 1.5625",
    );
    assert_eq!(bounds(&mut page), [0, 48, 3, 67]);
    edit(&mut page, "c.position = 98.4375");
    assert_eq!(bounds(&mut page), [124, 48, 127, 67]);
    edit(&mut page, "c.positionAlign = 'line-left'");
    assert_eq!(bounds(&mut page), [126, 48, 127, 67]);
    edit(&mut page, "c.position = 1.5625; c.positionAlign = 'line-right'");
    assert_eq!(bounds(&mut page), [0, 48, 1, 67]);
    assert_eq!(run(&mut page, "return document.elementFromPoint(1, 52) === v"), "true");
}

#[test]
fn script_subtitles_wrap_and_clear_at_seek_boundaries() {
    const PAGE: &str = "<style>body { margin: 0 } video { display: block; width: 128px }
        ::cue { font: 12px/15px sans-serif }</style>
        <video src=vp9.webm></video>";
    let mut page = load(serve(PAGE), None);
    let setup = "window.v = document.querySelector('video');
        if (v.readyState < 4) await new Promise(done => v.oncanplaythrough = done);
        window.t = v.addTextTrack('subtitles'); t.mode = 'showing';
        t.addCue(new VTTCue(1, 1.125, 'words that should wrap across several caption lines'));
        window.seek = time => new Promise(done => { v.onseeked = () => done(t.activeCues.length);
            v.currentTime = time });
        return seek(1.1)";
    assert_eq!(run(&mut page, setup), "1");
    // Stay inside the fixture's 200 ms white flash for all three seeks.
    let dark_rows = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        page.render(&mut pixels, 200, 100, 1.0);
        (0..96).filter(|&y| (0..128).any(|x| pixels[(y * 200 + x) * 4] < 150)).count()
    };
    assert!(dark_rows(&mut page) > 20);
    assert_eq!(run(&mut page, "return seek(1.125)"), "0");
    assert_eq!(dark_rows(&mut page), 0);
    assert_eq!(run(&mut page, "return seek(1.0625)"), "1");
    assert!(dark_rows(&mut page) > 20);
}

/// Makes sources that say when they fail.
const SOURCES: &str = "const log = [], tail = v => v.currentSrc.split('/').pop();
    const make = (name, src) => {
        const source = document.createElement('source');
        if (src) source.src = src;
        source.onerror = () => log.push(name);
        return source;
    };
    const next = (target, type) => new Promise(done => target.addEventListener(type, done, {once: true}));\n";

#[test]
fn waiting_for_a_source_never_goes_back_to_those_before_it() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video');
        const a = make('a'), c = make('c'), text = document.createTextNode('x');
        let failed = next(a, 'error');
        v.append(a); await failed; log.push(v.networkState);
        v.prepend(make('before', 'vp8.webm'));
        await Promise.resolve(); log.push(v.networkState);
        // Any node moves the position, not only a source.
        v.append(text);
        await Promise.resolve(); log.push(v.networkState);
        v.insertBefore(make('middle', 'vp8.webm'), text);
        failed = next(c, 'error');
        v.append(c); log.push(v.networkState);
        await failed;
        c.remove(); v.moveBefore(text, v.firstChild);
        await Promise.resolve(); log.push(v.networkState, v.currentSrc === '');
        const ready = next(v, 'canplaythrough');
        v.append(make('d', 'vp9.webm'));
        await Promise.resolve(); log.push(v.networkState);
        await ready;
        return [...log, tail(v), v.error === null]";
    let script = format!("{SOURCES}{script}");
    assert_eq!(run(&mut page, &script), "a,3,3,3,3,c,3,true,2,vp9.webm,true");
}

#[test]
fn sources_taken_out_while_they_load_fail_silently_and_keep_play_pending() {
    let mut page = load(serve("<body>"), None);
    let script = "for (const how of ['remove', 'append', 'moveBefore']) {
            const v = document.createElement('video'), first = make('first', 'late.webm');
            v.muted = true; document.body.append(v);
            v.append(first, make('second', 'other.webm'), make('third', 'vp9.webm'));
            const playing = v.play();
            await Promise.resolve(); log.push(tail(v), v.networkState);
            if (how === 'remove') first.remove();
            else if (how === 'append') document.body.append(first);
            else document.body.moveBefore(first, null);
            await playing; log.push(tail(v), v.paused);
            v.remove();
        }
        return log";
    let once = "late.webm,2,second,vp9.webm,false";
    assert_eq!(run(&mut page, &format!("{SOURCES}{script}")), [once; 3].join(","));
}

#[test]
fn loading_again_when_a_source_fails_starts_over_and_aborts_play() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video'), a = make('a');
        a.addEventListener('error', () => v.load(), {once: true});
        v.onerror = () => log.push('video');
        const ready = next(v, 'canplaythrough');
        v.append(a, make('b', 'vp9.webm'));
        v.play().catch(error => log.push(error.name));
        await ready;
        return [...log, tail(v), v.paused, v.error === null]";
    let script = format!("{SOURCES}{script}");
    assert_eq!(run(&mut page, &script), "a,AbortError,a,vp9.webm,true,true");
}

#[test]
fn a_failure_rejects_play_after_its_event_but_not_that_of_a_replacement() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video');
        let replacement;
        v.addEventListener('error', () => {
            log.push('first', v.error.code, v.networkState, v.readyState);
            v.src = 'vp9.webm'; replacement = v.play();
        });
        // Between two listeners there is a microtask checkpoint.
        v.addEventListener('error', () => log.push('second', v.error === null));
        v.src = 'missing.webm';
        await v.play().catch(error => log.push(error.name));
        await replacement;
        return [...log, tail(v), v.paused, v.error === null]";
    let script = format!("{SOURCES}{script}");
    let expected = "first,4,3,0,second,true,NotSupportedError,vp9.webm,false,true";
    assert_eq!(run(&mut page, &script), expected);
}

#[test]
fn a_stalled_file_says_so_once_and_can_be_replaced() {
    let mut page = load(serve("<video muted></video>"), None);
    let script = "const v = document.querySelector('video');
        v.onstalled = () => log.push('stalled', v.networkState, v.readyState);
        for (const type of ['abort', 'emptied', 'error']) v.addEventListener(type, () => log.push(type));
        const stalled = next(v, 'stalled'), begun = performance.now();
        v.src = 'stall.webm';
        v.play().catch(error => log.push(error.name));
        await stalled;
        // The clock of scripts is coarse.
        log.push(performance.now() - begun > 2990, v.error === null, v.paused);
        const ready = next(v, 'canplaythrough');
        v.src = 'vp9.webm'; await ready;
        return [...log, tail(v), v.error === null]";
    let script = format!("{SOURCES}{script}");
    let expected = "stalled,2,0,true,true,false,AbortError,abort,emptied,vp9.webm,true";
    assert_eq!(run(&mut page, &script), expected);
}

#[test]
fn others_are_tried_if_a_film_cannot_be_played() {
    let mut page = load(serve("<video></video>"), None);
    let script = "const film = document.querySelector('video'), failed = [];
        for (const [name, type] of [['a.mp4', 'video/mp4; codecs=\"none\"'], ['missing.webm', ''],
            ['other.webm', 'video/webm'], ['vp9.webm', 'video/webm']]) {
            const source = document.createElement('source');
            source.src = name; source.type = type;
            source.onerror = () => failed.push(name);
            film.append(source);
        }
        await new Promise(done => film.onloadeddata = done);
        const found = film.currentSrc.split('/').pop();
        film.src = 'missing.webm';
        await new Promise(done => film.onerror = done);
        const why = await film.play().catch(error => error.name);
        return [...failed, found, film.error.code, film.networkState, why].join()";
    assert_eq!(run(&mut page, script), "a.mp4,missing.webm,other.webm,vp9.webm,4,3,NotSupportedError");
}

#[test]
fn default_mute_rechecks_autoplay_and_removing_it_cannot_enable_sound() {
    let mixer = Arc::new(Mixer::new(|| ()));
    let mut page = load(serve("<video autoplay></video>"), Some(mixer.clone()));
    let script = "const v = document.querySelector('video'), log = [];
        const ready = new Promise(done => v.oncanplaythrough = done);
        v.src = 'vp9.webm'; await ready;
        log.push(v.paused);
        v.defaultMuted = true;
        log.push(v.muted, v.paused);
        v.removeAttribute('muted');
        log.push(v.muted, v.paused);
        const denied = await v.play().catch(e => e.name);
        v.defaultMuted = true;
        return [...log, denied, v.paused]";
    assert_eq!(run(&mut page, script), "true,true,false,false,true,NotAllowedError,true");
    assert!(mixer.is_silent());
}

#[test]
fn explicit_mute_overrides_default_and_pause_consumes_autoplay() {
    let mixer = Arc::new(Mixer::new(|| ()));
    let mut page = load(serve("<video></video>"), Some(mixer.clone()));
    let script = "const v = document.querySelector('video'), log = [];
        v.muted = false;
        const ready = new Promise(done => v.oncanplaythrough = done);
        v.src = 'vp9.webm'; await ready;
        v.defaultMuted = true; v.autoplay = true;
        log.push(v.muted, v.paused);
        v.muted = true; v.defaultMuted = false;
        log.push(v.muted, v.paused);
        v.pause(); v.autoplay = false; v.autoplay = true;
        return [...log, v.paused]";
    assert_eq!(run(&mut page, script), "false,true,true,false,true");
    assert!(mixer.is_silent());
}

#[test]
fn visibility_restores_only_still_eligible_autoplay_without_activation() {
    let mixer = Arc::new(Mixer::new(|| ()));
    let url = serve("<video muted autoplay></video><video muted></video><video></video>");
    let mut page = load(url, Some(mixer.clone()));
    page.set_hidden(true);
    let script = "const videos = [...document.querySelectorAll('video')];
        await Promise.all(videos.map(v => new Promise(done => {
            v.oncanplaythrough = done; v.src = 'vp9.webm';
        })));
        videos[1].autoplay = videos[2].autoplay = true;
        window.resumeLog = [];
        document.addEventListener('visibilitychange', () => {
            if (!document.hidden) {
                videos[1].autoplay = false;
                videos[1].autoplay = true;
                resumeLog.push(videos[1].paused);
                videos[1].autoplay = false;
                resumeLog.push(videos[1].autoplay);
            }
        });
        return videos.map(v => v.paused)";
    assert_eq!(run(&mut page, script), "true,true,true");
    page.set_hidden(false);
    let script = "const [first, removed, audible] = document.querySelectorAll('video');
        if (first.paused) await new Promise(done => first.onplay = done);
        const denied = await audible.play().catch(e => e.name);
        return [first.paused, removed.paused, audible.paused, denied, ...resumeLog]";
    assert_eq!(run(&mut page, script), "false,true,true,NotAllowedError,true,false");
    assert!(mixer.is_silent());
}

/// Makes frames with a film in them that may not play while they are hidden,
/// unless `allow` says otherwise.
const FRAMES: &str = "const RULE = \"media-playback-while-not-visible 'none'\";
    const film = new URL('vp9.webm', location.href).href;
    const next = (target, type) => new Promise(done => target.addEventListener(type, done, {once: true}));
    const turn = () => new Promise(done => requestAnimationFrame(done));
    const frames = async () => { for (let i = 0; i < 3; ++i) await turn(); };
    const why = promise => promise.then(() => 'plays', error => error.name);
    const fill = async (frame, allow = RULE) => {
        frame.allow = allow;
        const loaded = next(frame, 'load');
        frame.srcdoc = '<video muted loop></video>'; await loaded;
        return frame.contentDocument.querySelector('video');
    };
    const log = [];\n";

#[test]
fn films_in_hidden_frames_pause_if_the_page_around_them_wants_that() {
    let mut page = load(serve("<body>"), None);
    let script = "const ways = [{display: 'none'}, {visibility: 'hidden'}, {width: '0', height: '0'}];
        for (const nested of [false, true]) for (const way of ways) {
            const outer = document.createElement('iframe');
            let inner = outer;
            if (nested) {
                outer.srcdoc = '<iframe></iframe>';
                const loaded = next(outer, 'load');
                document.body.append(outer); await loaded;
                inner = outer.contentDocument.querySelector('iframe');
            } else document.body.append(outer);
            const v = await fill(inner);
            v.src = film; await v.play();
            const paused = next(v, 'pause');
            Object.assign(outer.style, way); await paused;
            log.push(v.paused, await why(v.play()), v.paused);
            // It is up to scripts to go on.
            outer.removeAttribute('style'); await frames();
            log.push(v.paused, await why(v.play()), v.paused);
            outer.remove();
        }
        return log";
    let once = "true,NotAllowedError,true,true,plays,false";
    assert_eq!(run(&mut page, &format!("{FRAMES}{script}")), [once; 6].join(","));
}

#[test]
fn films_go_on_in_frames_that_are_only_scrolled_away_or_not_restricted() {
    let mut page = load(serve("<iframe></iframe><iframe></iframe>"), None);
    let script = "const [away, free] = document.querySelectorAll('iframe');
        const films = [await fill(away), await fill(free, '')];
        for (const v of films) { v.src = film; await v.play(); v.onpause = () => log.push('pause'); }
        away.style = 'position: absolute; top: 9999px';
        free.style.display = 'none';
        await frames();
        return [...log, ...films.map(v => v.paused), await why(films[1].play())]";
    assert_eq!(run(&mut page, &format!("{FRAMES}{script}")), "false,false,plays");
}

#[test]
fn frames_that_start_hidden_refuse_to_play_before_looking_at_the_file() {
    let mut page = load(serve("<iframe style='display: none'></iframe>"), None);
    let script = "const frame = document.querySelector('iframe'), v = await fill(frame);
        const ready = next(v, 'canplaythrough');
        v.autoplay = true; v.src = film; await ready;
        log.push(v.paused, await why(v.play()));
        const failed = next(v, 'error');
        v.src = new URL('missing.webm', film).href; await failed;
        log.push(await why(v.play()));
        frame.style.display = 'block';
        return [...log, await why(v.play())]";
    let expected = "true,NotAllowedError,NotAllowedError,NotSupportedError";
    assert_eq!(run(&mut page, &format!("{FRAMES}{script}")), expected);
}

#[test]
fn sound_is_heard_when_its_picture_shows() {
    let mixer = Arc::new(Mixer::new(|| ()));
    let mut page = load(serve("<video src=vp9.webm autoplay></video>"), Some(mixer.clone()));
    // Nobody asked for any sound.
    let refused = "const film = document.querySelector('video');
        const why = await film.play().catch(error => error.name);
        return why + film.paused";
    assert_eq!(run(&mut page, refused), "NotAllowedErrortrue");
    assert!(mixer.is_silent());
    page.click(150.0, 90.0);
    assert_eq!(run(&mut page, "await document.querySelector('video').play(); return 'plays'"), "plays");
    // A sound card that takes 10 ms each time, and needs 30 ms to be heard.
    let mut at = Instant::now() + Duration::from_millis(30);
    let mut heard = None;
    let start = Instant::now();
    while heard.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10), "nothing was heard");
        let mut out = [[0.0; 2]; RATE as usize / 100];
        mixer.mix_into(&mut out, at);
        if let Some(first) = out.iter().position(|moment| moment[0].abs() > 0.05) {
            heard = Some(at + Duration::from_secs_f64(first as f64 / f64::from(RATE)));
        }
        at += Duration::from_millis(10);
        page.run_until(Duration::from_millis(5), &mut |_| false);
        std::thread::sleep(at.saturating_duration_since(Instant::now() + Duration::from_millis(30)));
    }
    std::thread::sleep(heard.unwrap().saturating_duration_since(Instant::now()));
    let time: f64 = page.evaluate("document.querySelector('video').currentTime").unwrap().parse().unwrap();
    // Opus spreads what starts suddenly by a few milliseconds.
    assert!((0.99..1.1).contains(&time), "the sound came at {time}");
    page.evaluate("document.querySelector('video').muted = true").unwrap();
    assert!(mixer.is_silent());
    assert_eq!(run(&mut page, "return document.querySelector('video').paused"), "false");
}

/// Gives the film of a page its data piece by piece.
const PIECES: &str = "const film = document.querySelector('video'), source = new MediaSource, log = [];
    const next = (target, name) => new Promise(done => target.addEventListener(name, done, { once: true }));
    const bytes = await (await fetch('vp9.webm')).arrayBuffer();
    film.src = URL.createObjectURL(source);
    await next(source, 'sourceopen');
    const buffer = source.addSourceBuffer('video/webm; codecs=\"vp9, opus\"');
    const add = async data => { buffer.appendBuffer(data); await next(buffer, 'updateend'); };";

#[test]
fn scripts_can_give_films_piece_by_piece() {
    let mut page = load(serve("<video></video>"), None);
    let script = format!(
        "{PIECES}
        for (const name of ['updatestart', 'update', 'updateend'])
            buffer.addEventListener(name, () => log.push(name));
        log.push(source.readyState, source.duration, film.readyState);
        // Pieces end anywhere.
        const half = bytes.byteLength >> 1;
        buffer.appendBuffer(bytes.slice(0, half)); log.push(buffer.updating);
        try {{ buffer.appendBuffer(bytes) }} catch (error) {{ log.push(error.name) }}
        await next(buffer, 'updateend');
        log.push(source.activeSourceBuffers.length, source.duration.toFixed(1));
        await add(new Uint8Array(bytes, half));
        log.push(buffer.buffered.length, buffer.buffered.end(0).toFixed(1));
        source.endOfStream(); log.push(source.readyState, film.buffered.end(0) === film.duration);
        film.playbackRate = 4;
        await film.play(); await next(film, 'ended');
        log.push(film.currentTime === film.duration);
        film.removeAttribute('src'); film.load(); log.push(source.readyState, source.sourceBuffers.length);
        return log.join()"
    );
    assert_eq!(
        run(&mut page, &script),
        "open,NaN,0,true,InvalidStateError,updatestart,update,updateend,1,2.0,updatestart,update,updateend,\
         1,2.0,ended,true,true,closed,0"
    );
}

#[test]
fn scripts_say_where_pieces_go() {
    let mut page = load(serve("<video></video>"), None);
    let script = format!(
        "{PIECES}
        const show = () => log.push([...Array(buffer.buffered.length).keys()].map(index =>
            buffer.buffered.start(index).toFixed(1) + '-' + buffer.buffered.end(index).toFixed(1)).join('+'));
        buffer.timestampOffset = 4; await add(bytes); show();
        log.push(source.duration.toFixed(1));
        buffer.timestampOffset = 0; await add(bytes); show();
        film.currentTime = 5.1; await next(film, 'seeked');
        const canvas = new OffscreenCanvas(10, 10).getContext('2d');
        canvas.drawImage(film, 0, 0);
        log.push(canvas.getImageData(5, 5, 1, 1).data[1] > 250);
        // It waits where nothing is.
        film.currentTime = 3; await next(film, 'waiting').catch(() => 0, film.play().catch(() => 0));
        log.push(film.seeking, film.readyState);
        buffer.remove(0, 10); await next(buffer, 'updateend'); show();
        buffer.appendBuffer(new TextEncoder().encode('This is something else.'));
        await next(film, 'error');
        log.push(film.error.code, source.readyState);
        return log.join()"
    );
    assert_eq!(run(&mut page, &script), "4.0-6.0,6.0,0.0-2.0+4.0-6.0,true,true,1,,3,ended");
}
