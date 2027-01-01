//! Pages that arrive slowly.

use spook_engine::{Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The paths that were asked for, in order.
type Seen = Arc<Mutex<Vec<String>>>;

struct Server {
    url: Url,
    seen: Seen,
    /// Sends the next part of the page, whose end an empty one is.
    page: Sender<&'static str>,
}

/// A style sheet whose own rules look wrong until what it imports is there.
const OUTER: &str = "@layer own, theme; @import url(/slow.css) layer(theme);
    @layer own { body { background: red; color: blue; transition: background-color 100s } }";

/// Starts a server whose page comes in parts, and everything else at once.
fn serve(headers: &'static str) -> Server {
    serve_as("text/html;charset=utf-8", headers)
}

fn serve_as(kind: &'static str, headers: &'static str) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (page, parts) = channel::<&'static str>();
    let parts = Arc::new(Mutex::new(parts));
    let seen = Seen::default();
    let noted = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (noted, parts) = (noted.clone(), parts.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    if reader.read_line(&mut request).unwrap_or(0) == 0 {
                        return;
                    }
                }
                let path = request.split(' ').nth(1).unwrap().to_owned();
                noted.lock().unwrap().push(path.clone());
                let mut stream = reader.into_inner();
                let mut send =
                    |text: &str| _ = stream.write_all(text.as_bytes()).and_then(|()| stream.flush());
                let end = "Connection: close\r\n\r\n";
                match path.as_str() {
                    "/redirect" => send(&format!("HTTP/1.1 302 Found\r\nLocation: /\r\n{end}")),
                    "/redirect-image" => {
                        send(&format!("HTTP/1.1 302 Found\r\nLocation: /pixel.gif\r\n{end}"))
                    }
                    "/retry" => {
                        let length = GIF_SCREEN.len() + GIF_FRAME.len();
                        send(&format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/gif\r\nContent-Length: {length}\r\n\
                             Cache-Control: no-store\r\n{end}"
                        ));
                        let parts = parts.lock().unwrap();
                        if let Ok(header) = parts.recv() {
                            send(header);
                            // Closing early leaves the declared body incomplete.
                            if parts.recv() == Ok("finish") {
                                let _ = stream.write_all(GIF_FRAME);
                            }
                        }
                    }
                    "/raster" => {
                        send(&format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{headers}{end}"));
                        let mut png = Vec::new();
                        {
                            let mut encoder = png::Encoder::new(&mut png, 40, 20);
                            encoder.set_color(png::ColorType::Grayscale);
                            encoder.set_depth(png::BitDepth::Eight);
                            let mut writer = encoder.write_header().unwrap();
                            writer.write_image_data(&[0; 800]).unwrap();
                            writer.finish().unwrap();
                        }
                        let parts = parts.lock().unwrap();
                        for chunk in [&png[..13], &png[13..32], &png[32..33], &png[33..]] {
                            if parts.recv() != Ok("next") || stream.write_all(chunk).is_err() {
                                break;
                            }
                        }
                    }
                    "/" | "/pixel.gif" | "/truncated.gif" | "/photo" | "/photo.png" | "/photo.svg" => {
                        let mime =
                            if kind.is_empty() { String::new() } else { format!("Content-Type: {kind}\r\n") };
                        send(&format!("HTTP/1.1 200 OK\r\n{mime}{headers}{end}"));
                        let parts: &Receiver<&str> = &parts.lock().unwrap();
                        while let Some(part) = parts.recv().ok().filter(|part| !part.is_empty()) {
                            send(part);
                        }
                        if matches!(path.as_str(), "/pixel.gif" | "/photo" | "/photo.png" | "/photo.svg") {
                            let _ = stream.write_all(GIF_FRAME);
                        }
                    }
                    path if path.ends_with(".css") => {
                        if path.starts_with("/slow") {
                            std::thread::sleep(Duration::from_millis(1500));
                        }
                        if path.starts_with("/never") {
                            std::thread::sleep(Duration::from_secs(60));
                        }
                        let rules = match path {
                            "/outer.css" => OUTER,
                            _ => "body{background:#0f0}",
                        };
                        send(&format!("HTTP/1.1 200 OK\r\nContent-Type: text/css\r\n{end}{rules}"));
                    }
                    path if path.starts_with("/slow") => {
                        std::thread::sleep(Duration::from_millis(1500));
                        send(&format!("HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\n{end}"));
                    }
                    _ => send(&format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\n{end}window.ran = (window.ran || 0) + 1"
                    )),
                }
            });
        }
    });
    Server { url, seen, page }
}

impl Server {
    fn has_seen(&self, path: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|seen| seen == path)
    }

    /// Waits for requests while the page's own thread does nothing, so that it
    /// cannot be the one that asks.
    #[track_caller]
    fn wait_for_early(&self, paths: &[&str]) {
        let start = std::time::Instant::now();
        while !paths.iter().all(|path| self.has_seen(path)) {
            assert!(start.elapsed() < Duration::from_secs(5), "only {:?}", self.seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn run(page: &mut Page, script: &str) -> String {
    page.evaluate(script).unwrap_or_default()
}

#[track_caller]
fn wait_for(page: &mut Page, is_done: impl Fn(&mut Page) -> bool) {
    let mut done = false;
    page.run_until(Duration::from_secs(5), &mut |page| {
        done = is_done(page);
        done
    });
    let state = "document.readyState + ' ' + document.documentElement.outerHTML";
    assert!(done, "this did not happen in time: {:?}", page.evaluate(state));
}

fn with_frame(server: &Server, src: &str, attributes: &str) -> Page {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<body><script>window.loads = 0; window.finished = false;
         onload = () => finished = true;
         window.f = document.createElement('iframe');
         f.onload = () => loads++;
         {attributes}
         f.src = '{src}'; document.body.append(f)</script>"
    );
    page.load_html(&html, Some(server.url.join("parent").unwrap()));
    page
}

const SMALL_IMAGE: &str =
    "data:image/svg+xml,<svg%20xmlns='http://www.w3.org/2000/svg'%20width='20'%20height='10'/>";
const LARGE_IMAGE: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'/>";
const GIF_SCREEN: &str = "GIF89a\x28\0\x14\0\0\0\0";
// One black pixel with a local color table on the logical screen.
const GIF_FRAME: &[u8] = b",\0\0\0\0\x01\0\x01\0\x80\0\0\0\xff\xff\xff\x02\x02\x44\x01\0;";

fn responsive_page(server: &Server, markup: &str) -> Page {
    let mut page = Page::new(200.0, 100.0);
    let html = format!(
        "<!doctype html>{markup}<script>
         const log = [];
         photo.onload = photo.onerror = e => log.push(e.type + ':' + photo.naturalWidth);
         const decode = name => photo.decode().then(
             () => log.push(name + ':ok'), e => log.push(name + ':' + e.name));
         </script>"
    );
    page.load_html(&html, Some(server.url.join("feed").unwrap()));
    page
}

#[test]
fn progressive_image_metadata_shares_one_request_and_one_completed_timing() {
    for (path, mime) in [
        ("/photo", "image/gif; version=89a"),
        ("/photo.png", "application/octet-stream"),
        ("/photo.svg", "image/gif"),
        ("/photo", ""),
    ] {
        let server = serve_as(mime, "");
        let mut page = responsive_page(&server, &format!("<img id=photo src='{path}'>"));
        wait_for(&mut page, |page| server.has_seen(path) && run(page, "typeof decode") == "function");
        page.evaluate(
            "const peer = new Image(); peer.src = photo.src;
             const timings = () => performance.getEntriesByType('resource').filter(e => e.name === photo.src);
             decode('done'); 0",
        )
        .unwrap();
        server.page.send(GIF_SCREEN).unwrap();
        let state = "[photo.naturalWidth,peer.naturalHeight,peer.complete,
                      timings().length,log.length].join()";
        wait_for(&mut page, |page| run(page, state) == "40,20,false,0,0");
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "peer.complete && log.sort().join()") == "done:ok,load:40");
        let timing = "timings().map(e => [e.initiatorType, e.decodedBodySize,
                      e.responseEnd >= e.responseStart].join()).join()";
        let expected = format!("img,{},true", GIF_SCREEN.len() + GIF_FRAME.len());
        wait_for(&mut page, |page| run(page, timing) == expected);
        assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == path).count(), 1);
    }
}

#[test]
fn an_image_consumes_its_preload_without_a_second_request_or_timing() {
    let server = serve_as("image/gif", "");
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<link rel=preload as=image href=/photo><script></script>",
        Some(server.url.join("feed").unwrap()),
    );
    wait_for(&mut page, |_| server.has_seen("/photo"));
    server.page.send(GIF_SCREEN).unwrap();
    // Let the preload receive the header before the element exists.
    page.run_until(Duration::from_millis(100), &mut |_| false);
    page.evaluate("const photo = new Image(); photo.src = '/photo'; 0").unwrap();
    wait_for(&mut page, |page| run(page, "[photo.naturalWidth,photo.complete].join()") == "40,false");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "photo.complete && photo.naturalWidth") == "40");
    let timing = "performance.getEntriesByType('resource').filter(e => e.name === photo.src)
                  .map(e => e.initiatorType).join()";
    wait_for(&mut page, |page| run(page, timing) == "link");
    assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/photo").count(), 1);
}

#[test]
fn a_gif_suffix_cannot_override_conflicting_mime_or_nosniff_for_partial_sizes() {
    for (mime, headers) in
        [("image/png", ""), ("application/octet-stream", "X-Content-Type-Options: nosniff\r\n")]
    {
        let server = serve_as(mime, headers);
        let mut page = responsive_page(&server, "<img id=photo src='/pixel.gif'>");
        wait_for(&mut page, |_| server.has_seen("/pixel.gif"));
        server.page.send(GIF_SCREEN).unwrap();
        page.run_until(Duration::from_millis(100), &mut |_| false);
        assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "0,false");
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), "load:40");
    }
}

#[test]
fn split_png_dimensions_wait_for_the_crc_and_decode_waits_for_pixels() {
    let server = serve_as("image/png", "");
    let mut page = responsive_page(&server, "<img id=photo src='/raster'>");
    wait_for(&mut page, |page| server.has_seen("/raster") && run(page, "typeof decode") == "function");
    page.evaluate("decode('png'); 0").unwrap();
    let state = "[photo.naturalWidth,photo.naturalHeight,photo.complete,log.length].join()";
    for _ in 0..2 {
        server.page.send("next").unwrap();
        page.run_until(Duration::from_millis(100), &mut |_| false);
        assert_eq!(run(&mut page, state), "0,0,false,0");
    }
    server.page.send("next").unwrap();
    wait_for(&mut page, |page| run(page, state) == "40,20,false,0");
    assert_eq!(run(&mut page, "[photo.offsetWidth,photo.offsetHeight].join()"), "40,20");
    server.page.send("next").unwrap();
    page.wait();
    assert_eq!(run(&mut page, state), "40,20,true,2");
    assert_eq!(run(&mut page, "log.sort().join()"), "load:40,png:ok");
}

#[test]
fn cross_origin_png_dimensions_wait_for_completion() {
    let server = serve_as("text/html", "");
    let foreign = serve_as("image/png", "");
    let mut page = responsive_page(&server, &format!("<img id=photo src='{}raster'>", foreign.url));
    wait_for(&mut page, |_| foreign.has_seen("/raster"));
    for _ in 0..3 {
        foreign.page.send("next").unwrap();
    }
    page.run_until(Duration::from_millis(100), &mut |_| false);
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "0,false");
    foreign.page.send("next").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40");
}

#[test]
fn a_gif_header_gives_dimensions_without_completing_the_image() {
    for path in ["/pixel.gif", "/truncated.gif"] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(&server, &format!("<img id=photo src='{path}'>"));
        wait_for(&mut page, |page| server.has_seen(path) && run(page, "typeof decode") == "function");
        page.evaluate("decode('image'); 0").unwrap();
        server.page.send(&GIF_SCREEN[..10]).unwrap();
        page.poll();
        assert_eq!(run(&mut page, "photo.naturalWidth"), "0");
        server.page.send(&GIF_SCREEN[10..]).unwrap();
        let state = "[photo.naturalWidth,photo.naturalHeight,photo.offsetWidth,photo.offsetHeight,
                      photo.complete,log.length].join()";
        wait_for(&mut page, |page| run(page, state) == "40,20,40,20,false,0");
        server.page.send("").unwrap();
        page.wait();
        let expected = if path == "/pixel.gif" { "image:ok,load:40" } else { "error:0,image:EncodingError" };
        assert_eq!(run(&mut page, "log.sort().join()"), expected);
    }
}

#[test]
fn a_retry_in_an_error_listener_cannot_take_over_the_failed_images_decodes() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo src='/retry'>");
    wait_for(&mut page, |page| server.has_seen("/retry") && run(page, "typeof decode") == "function");
    page.evaluate(
        "const retry = new Image();
         photo.onerror = () => {
             log.push('error');
             retry.onload = () => log.push('load');
             retry.src = photo.src;
             retry.decode().then(() => log.push('retry'), e => log.push(e.name));
         };
         decode('first'); 0",
    )
    .unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate("decode('second'); 0").unwrap();
    assert_eq!(run(&mut page, "log.length"), "0");
    server.page.send("abort").unwrap();
    let rejected = "error,first:EncodingError,second:EncodingError";
    wait_for(&mut page, |page| {
        server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/retry").count() == 2
            && run(page, "log.join()") == rejected
    });
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "retry.naturalWidth") == "40");
    assert_eq!(run(&mut page, "log.join()"), rejected);
    server.page.send("finish").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), format!("{rejected},load,retry"));
}

#[test]
fn partial_image_decodes_follow_the_selection_even_on_a_round_trip() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo src='/pixel.gif'>");
    wait_for(&mut page, |page| server.has_seen("/pixel.gif") && run(page, "typeof decode") == "function");
    page.evaluate("decode('before'); 0").unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    assert_eq!(run(&mut page, "log.length"), "0");
    page.evaluate(
        "decode('partial');
         photo.src = '/skipped.gif';
         decode('skipped');
         photo.src = '/pixel.gif';
         decode('current'); decode('last');
         Promise.resolve().then(() => log.push('marker')); 0",
    )
    .unwrap();
    let stale = "marker,before:EncodingError,partial:EncodingError,skipped:EncodingError";
    wait_for(&mut page, |page| run(page, "log.join()") == stale);
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "40,false");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), format!("{stale},load:40,current:ok,last:ok"));
}

#[test]
fn equivalent_responsive_writes_preserve_partial_sizes_and_pending_decodes() {
    let server = serve_as("image/gif", "");
    let mut page =
        responsive_page(&server, "<img id=photo src='/unused' srcset='/pixel.gif 200w' sizes='100vw'>");
    wait_for(&mut page, |page| server.has_seen("/pixel.gif") && run(page, "typeof decode") == "function");
    page.evaluate("decode('before'); 0").unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    let state = run(
        &mut page,
        "photo.srcset = './pixel.gif 200w, /other 400w';
         photo.sizes = '200px'; photo.sizes = photo.sizes;
         photo.src = '/fallback'; photo.removeAttribute('src');
         decode('after'); [photo.naturalWidth,photo.complete,log.length].join()",
    );
    assert_eq!(state, "40,false,0");
    // Same bytes, but the descriptor now represents twice the density.
    assert_eq!(run(&mut page, "photo.sizes = '100px'; photo.naturalWidth"), "20");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:20,before:ok,after:ok");
    page.evaluate("photo.srcset = photo.srcset; 0").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:20,before:ok,after:ok,load:20");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/pixel.gif"]);
}

#[test]
fn equivalent_lazy_responsive_writes_leave_the_decode_deferred() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div style='height:5000px'></div>
         <img id=photo loading=lazy width=200 height=100 sizes='200px' srcset='/ 200w' src='/unused'>",
    );
    page.wait();
    page.evaluate(
        "decode('lazy'); photo.sizes = 'auto, 200px';
         photo.srcset = './ 200w'; photo.src = '/other'; 0",
    )
    .unwrap();
    page.poll();
    assert!(server.seen.lock().unwrap().is_empty());
    assert_eq!(run(&mut page, "log.length"), "0");
    page.evaluate("photo.loading = 'eager'; 0").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40,lazy:ok");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn editing_an_unused_picture_fallback_preserves_the_selected_error() {
    let server = serve_as("image/gif", "");
    let mut page =
        responsive_page(&server, "<picture><source srcset='/retry'><img id=photo src='/unused'></picture>");
    wait_for(&mut page, |page| server.has_seen("/retry") && run(page, "typeof decode") == "function");
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate(
        "decode('selected'); photo.src = '/fallback'; photo.srcset = '/ignored 1x';
         photo.removeAttribute('src'); photo.src = '/unused'; 0",
    )
    .unwrap();
    page.poll();
    assert_eq!(run(&mut page, "[photo.naturalWidth,log.length].join()"), "40,0");
    server.page.send("abort").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "error:0,selected:EncodingError");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/retry"]);
}

#[test]
fn a_sizes_write_that_selects_another_candidate_supersedes_the_partial_decode() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(
        &server,
        &format!("<img id=photo sizes='200px' srcset=\"{SMALL_IMAGE} 100w, /pixel.gif 200w\">"),
    );
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate("decode('old'); photo.sizes = '100px'; decode('new'); 0").unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "load:20,new:ok,old:EncodingError");
}

#[test]
fn responsive_reuse_does_not_cross_request_policy_changes() {
    for change in ["photo.crossOrigin = 'anonymous'", "photo.referrerPolicy = 'no-referrer'"] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(&server, "<img id=photo srcset='/retry 1x'>");
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
        page.evaluate(&format!("decode('old'); {change}; decode('new'); photo.srcset = './retry 1x'; 0"))
            .unwrap();
        server.page.send("finish").unwrap();
        wait_for(&mut page, |_| server.seen.lock().unwrap().len() == 2);
        server.page.send("GIF89a\x14\0\x0a\0\0\0\0").unwrap();
        server.page.send("finish").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.sort().join()"), "load:20,new:ok,old:EncodingError");
        assert_eq!(server.seen.lock().unwrap().as_slice(), ["/retry", "/retry"]);
    }
}

#[test]
fn equivalent_src_writes_share_pending_decodes_and_one_terminal_event() {
    for (end, expected) in [
        ("finish", "load:40,before:ok,partial:ok,after:ok"),
        ("abort", "error:0,before:EncodingError,partial:EncodingError,after:EncodingError"),
    ] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(&server, "<img id=photo src='/retry'>");
        wait_for(&mut page, |page| server.has_seen("/retry") && run(page, "typeof decode") == "function");
        page.evaluate("decode('before'); photo.src = photo.src; 0").unwrap();
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
        let state = run(
            &mut page,
            "decode('partial'); photo.setAttribute('src', './retry'); photo.src = './retry';
             decode('after'); [photo.naturalWidth,photo.complete,log.length].join()",
        );
        assert_eq!(state, "40,false,0");
        server.page.send(end).unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), expected);
        assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/retry").count(), 1);
    }
}

#[test]
fn a_same_task_src_write_keeps_the_decode_before_fetch_starts() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo>");
    page.wait();
    page.evaluate(
        "photo.src = '/pixel.gif'; decode('first');
         photo.src = photo.src; decode('second'); 0",
    )
    .unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    assert_eq!(run(&mut page, "log.length"), "0");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40,first:ok,second:ok");
    assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/pixel.gif").count(), 1);
}

#[test]
fn reassigning_a_complete_image_queues_a_load_without_refetching() {
    let server = serve_as("image/gif", "Cache-Control: no-store\r\n");
    let mut page = responsive_page(&server, "<img id=photo src='/pixel.gif'>");
    server.page.send(GIF_SCREEN).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40");
    let state = run(
        &mut page,
        "photo.src = photo.src; decode('again');
         Promise.resolve().then(() => log.push('marker'));
         [photo.complete,photo.naturalWidth,log.length].join()",
    );
    assert_eq!(state, "true,40,1");
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40,marker,load:40,again:ok");
    page.evaluate("photo.setAttribute('src', photo.getAttribute('src')); 0").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40,marker,load:40,again:ok,load:40");
    assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/pixel.gif").count(), 1);
}

#[test]
fn an_aborted_image_loses_its_header_before_a_same_url_retry() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo src='/retry'>");
    wait_for(&mut page, |page| server.has_seen("/retry") && run(page, "typeof decode") == "function");
    page.evaluate("decode('first'); 0").unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    let state = "[photo.naturalWidth,photo.naturalHeight,photo.complete].join()";
    wait_for(&mut page, |page| run(page, state) == "40,20,false");
    server.page.send("abort").unwrap();
    wait_for(&mut page, |page| run(page, "log.sort().join()") == "error:0,first:EncodingError");
    assert_eq!(run(&mut page, state), "0,0,true");
    page.evaluate("log.length = 0; photo.src = photo.src; 0").unwrap();
    wait_for(&mut page, |_| {
        server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/retry").count() == 2
    });
    assert_eq!(run(&mut page, state), "0,0,false");
    server.page.send("GIF89a\x14\0\x0a\0\0\0\0").unwrap();
    wait_for(&mut page, |page| run(page, state) == "20,10,false");
    server.page.send("finish").unwrap();
    page.wait();
    assert_eq!(run(&mut page, state), "20,10,true");
    assert_eq!(run(&mut page, "log.join()"), "load:20");
}

#[test]
fn retrying_a_cached_decode_failure_starts_without_the_old_header() {
    let server = serve_as("image/gif", "Cache-Control: no-store\r\n");
    let mut page = responsive_page(&server, "<img id=photo src='/truncated.gif'>");
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "error:0");
    page.evaluate("photo.src = photo.src; 0").unwrap();
    wait_for(&mut page, |_| {
        server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/truncated.gif").count() == 2
    });
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "0,false");
    server.page.send("not a picture").unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "error:0,error:0");
}

#[test]
fn redirected_image_dimensions_wait_for_completion() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo src='/redirect-image'>");
    wait_for(&mut page, |_| server.has_seen("/pixel.gif"));
    server.page.send(GIF_SCREEN).unwrap();
    page.run_until(Duration::from_millis(100), &mut |_| false);
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "0,false");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40");
}

#[test]
fn rapid_source_changes_leave_partial_dimensions_only_on_the_remaining_consumer() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, "<img id=photo src='/pixel.gif'><img id=peer src='/pixel.gif'>");
    wait_for(&mut page, |page| server.has_seen("/pixel.gif") && run(page, "typeof decode") == "function");
    page.evaluate("decode('old'); 0").unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth + peer.naturalWidth") == "80");
    page.evaluate(&format!(
        "photo.removeAttribute('src'); photo.src = '/pixel.gif'; photo.src = \"{SMALL_IMAGE}\"; 0"
    ))
    .unwrap();
    wait_for(&mut page, |page| run(page, "log.sort().join()") == "load:20,old:EncodingError");
    let sizes = "[photo.naturalWidth,photo.offsetWidth,peer.naturalWidth,peer.complete].join()";
    assert_eq!(run(&mut page, sizes), "20,20,40,false");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, sizes), "20,20,40,true");
    assert_eq!(run(&mut page, "log.sort().join()"), "load:20,old:EncodingError");
}

#[test]
fn a_shared_partial_gif_does_not_replace_the_displayed_size() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(&server, &format!("<img id=photo src=\"{SMALL_IMAGE}\">"));
    page.wait();
    assert_eq!(run(&mut page, "photo.offsetWidth"), "20");
    page.evaluate(
        "log.length = 0; photo.src = '/pixel.gif';
         const fresh = new Image(); fresh.src = photo.src; document.body.append(fresh); 0",
    )
    .unwrap();
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "fresh.naturalWidth") == "40");
    let state = "[photo.naturalWidth,photo.offsetWidth,photo.complete,log.length].join()";
    assert_eq!(run(&mut page, state), "20,20,false,0");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, state), "40,40,true,1");
}

#[test]
fn a_cross_origin_gif_does_not_publish_a_partial_size() {
    let server = serve_as("image/gif", "");
    let foreign = serve_as("image/gif", "");
    let mut page = responsive_page(&server, &format!("<img id=photo src='{}pixel.gif'>", foreign.url));
    wait_for(&mut page, |_| foreign.has_seen("/pixel.gif"));
    foreign.page.send(GIF_SCREEN).unwrap();
    page.run_until(Duration::from_millis(100), &mut |_| false);
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.complete].join()"), "0,false");
    foreign.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40");
}

#[test]
fn adoption_cancels_a_transferred_image_event_and_releases_the_load_delay() {
    let initial = serve_as("image/svg+xml", "");
    let next = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &initial,
        &format!("<img id=photo sizes='100vw' srcset='/ 200w, {} 400w'>", next.url),
    );
    wait_for(&mut page, |page| initial.has_seen("/") && run(page, "document.readyState") == "interactive");
    page.evaluate("window.onload = () => log.push('window'); decode('old'); 0").unwrap();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| next.has_seen("/"));
    page.poll();
    assert_eq!(run(&mut page, "document.readyState"), "interactive");
    page.evaluate(
        "const held = photo;
         held.onload = held.onerror = e => log.push(e.type);
         decode('next'); document.implementation.createHTMLDocument().adoptNode(held); 0",
    )
    .unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    for server in [&initial, &next] {
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
    }
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "next:EncodingError,old:EncodingError,window");
}

#[test]
fn adopting_a_pending_image_releases_the_old_document_but_detaching_does_not() {
    for adopt in [false, true] {
        let server = serve_as("image/svg+xml", "");
        let mut page = responsive_page(&server, "<img id=photo src='/'>");
        wait_for(&mut page, |page| server.has_seen("/") && run(page, "document.readyState") == "interactive");
        page.evaluate(
            "const held = photo;
             held.onload = held.onerror = e => log.push(e.type + ':' + held.naturalWidth);
             window.onload = () => log.push('window');
             decode('old'); held.remove(); 0",
        )
        .unwrap();
        page.poll();
        assert_eq!(run(&mut page, "document.readyState"), "interactive");
        if adopt {
            page.evaluate("document.implementation.createHTMLDocument().adoptNode(held); 0").unwrap();
            wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
        }
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        if adopt {
            assert_eq!(run(&mut page, "log.sort().join()"), "old:EncodingError,window");
        } else {
            assert_eq!(run(&mut page, "log.filter(x => x !== 'old:ok').join()"), "load:40,window");
            assert_eq!(run(&mut page, "log.length"), "3");
        }
    }
}

#[test]
fn an_in_flight_eager_image_keeps_its_delay_until_completion_or_replacement() {
    for replace in [false, true] {
        let server = serve_as("image/svg+xml", "");
        let mut page = responsive_page(&server, "<img id=photo src='/'>");
        wait_for(&mut page, |page| server.has_seen("/") && run(page, "document.readyState") == "interactive");
        page.evaluate("window.onload = () => log.push('window'); photo.loading = 'lazy'").unwrap();
        page.poll();
        assert_eq!(run(&mut page, "document.readyState"), "interactive");
        if replace {
            page.evaluate("photo.style.cssText = 'display:block;margin-top:5000px'; photo.src = '/deferred'")
                .unwrap();
            wait_for(&mut page, |page| run(page, "log.join()") == "window");
        }
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        let expected = if replace { "window" } else { "load:40,window" };
        assert_eq!(run(&mut page, "log.join()"), expected);
        assert!(!server.has_seen("/deferred"));
    }
}

#[test]
fn promoting_a_parser_created_lazy_image_does_not_delay_window_load() {
    for height in [0, 10000] {
        let server = serve_as("image/svg+xml", "");
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<!doctype html><script>
             const log = [];
             window.addEventListener('load', () => log.push('window'));
             </script>
             <div style='height:{height}px'></div>
             <img id=photo src='/' loading=lazy onload=\"log.push('image')\">
             <script>
             log.push(document.readyState);
             document.getElementById('photo').loading = 'eager';
             </script>"
        );
        page.load_html(&html, Some(server.url.join("feed").unwrap()));
        wait_for(&mut page, |page| server.has_seen("/") && run(page, "log.join()") == "loading,window");
        assert_eq!(run(&mut page, "photo.complete"), "false");
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), "loading,window,image", "spacer: {height}");
        assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/").count(), 1);
    }
}

#[test]
fn parser_images_keep_the_delay_of_the_request_that_actually_started() {
    for (initial, change) in [
        ("src='/' loading=eager", "photo.loading = 'lazy'"),
        ("src='/old' loading=lazy", "photo.loading = 'eager'; photo.src = '/'"),
    ] {
        let server = serve_as("image/svg+xml", "");
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<!doctype html><div style='height:10000px'></div><img id=photo {initial}>
             <script>
             const log = [];
             window.onload = () => log.push('window');
             photo.onload = photo.onerror = e => log.push(e.type);
             {change};
             </script>"
        );
        page.load_html(&html, Some(server.url.join("feed").unwrap()));
        wait_for(&mut page, |page| server.has_seen("/") && run(page, "document.readyState") == "interactive");
        assert_eq!(run(&mut page, "log.length"), "0");
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), "load,window", "{change}");
    }
}

#[test]
fn eager_before_selection_blocks_load_but_resuming_a_deferred_image_does_not() {
    for (deferred, adopt) in [(false, false), (true, false), (false, true)] {
        let server = serve_as("image/svg+xml", "");
        let mut page = Page::new(200.0, 100.0);
        let promote = if adopt {
            // The first selection's job runs before promotion, but belongs
            // to the old request. The adopted request starts after promotion.
            "document.implementation.createHTMLDocument().adoptNode(photo);
             Promise.resolve().then(() => photo.loading = 'eager');
             document.adoptNode(photo)"
        } else if deferred {
            "Promise.resolve().then(() => photo.loading = 'eager')"
        } else {
            "photo.loading = 'eager'"
        };
        let html = format!(
            "<!doctype html><script>
             const log = [], photo = new Image();
             window.onload = () => log.push('window');
             photo.onload = () => log.push('image');
             document.addEventListener('DOMContentLoaded', () => {{
                 photo.loading = 'lazy'; photo.src = '/'; {promote};
             }});
             </script>"
        );
        page.load_html(&html, Some(server.url.join("feed").unwrap()));
        wait_for(&mut page, |_| server.has_seen("/"));
        if deferred {
            wait_for(&mut page, |page| run(page, "log.join()") == "window");
        } else {
            assert_eq!(run(&mut page, "document.readyState"), "interactive");
        }
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        let expected = if deferred { "window,image" } else { "image,window" };
        assert_eq!(run(&mut page, "log.join()"), expected);
    }
}

#[test]
fn early_auto_resizes_wait_for_visibility_then_report_same_url_density_once() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div style='height:5000px'></div>
         <img id=photo loading=lazy style='width:50vw;height:20px' sizes='auto, 100px'
              srcset='/small 100w, / 200w'>",
    );
    wait_for(&mut page, |page| run(page, "typeof decode") == "function");
    assert_eq!(run(&mut page, "photo.naturalWidth"), "0");
    page.resize(400.0, 100.0);
    page.wait();
    page.resize(320.0, 100.0);
    page.wait();
    assert_eq!(run(&mut page, "[photo.complete,photo.naturalWidth,log.length].join()"), "false,0,0");
    assert!(!server.has_seen("/small") && !server.has_seen("/"));
    page.evaluate("scrollTo(0, 4500)").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "load:32");
    page.evaluate("const shown = photo.currentSrc; 0").unwrap();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |page| run(page, "log.join()") == "load:32,load:40");
    page.resize(400.0, 150.0);
    page.wait();
    assert_eq!(run(&mut page, "photo.currentSrc === shown && log.join()"), "load:32,load:40");
    assert!(!server.has_seen("/small"));
    assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/").count(), 1);
}

#[test]
fn lazy_resize_rejects_the_old_decode_without_requesting_either_candidate() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div style='height:5000px'></div>
         <img id=photo loading=lazy width=40 height=20 sizes='100vw' srcset='/old 200w, / 400w'>",
    );
    page.wait();
    page.evaluate("decode('old'); 0").unwrap();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |page| run(page, "log.join()") == "old:EncodingError");
    assert_eq!(run(&mut page, "photo.complete"), "false");
    assert!(!server.has_seen("/old") && !server.has_seen("/"));
    page.evaluate("decode('new'); photo.loading = 'eager'; 0").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "load:40,new:ok,old:EncodingError");
    assert!(!server.has_seen("/old"));
}

#[test]
fn moving_a_lazy_picture_out_of_a_clipped_slot_resumes_its_decode() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div id=host hidden><img id=photo loading=lazy width=40 height=20 src='/'></div>
         <script>host.attachShadow({mode:'open'}).innerHTML =
           `<div style='height:40px;overflow:clip'><div style='height:100px'></div><slot></slot></div>`;
           host.hidden = false;
         </script>",
    );
    // The image is inside the viewport margin but completely clipped by
    // the slot's parent. The light DOM alone has no clipping ancestor.
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    page.evaluate("decode('moved'); 0").unwrap();
    page.poll();
    assert_eq!(run(&mut page, "[photo.complete,log.length].join()"), "false,0");
    assert!(!server.has_seen("/"));
    page.evaluate("document.body.append(photo)").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "load:40,moved:ok");
}

#[test]
fn lazy_source_replacement_survives_a_move_and_only_loads_the_eager_selection() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div style='height:5000px'></div><div id=target></div>
         <img id=photo loading=lazy width=40 height=20 src='/old'>",
    );
    page.wait();
    page.evaluate("decode('old'); photo.src = '/'; target.append(photo); decode('new'); 0").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "old:EncodingError");
    assert!(!server.has_seen("/old") && !server.has_seen("/"));
    page.evaluate("photo.loading = 'eager'; document.body.prepend(photo); 0").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "load:40,new:ok,old:EncodingError");
    assert!(!server.has_seen("/old"));
    assert_eq!(server.seen.lock().unwrap().iter().filter(|p| p.as_str() == "/").count(), 1);
}

#[test]
fn repeated_responsive_reads_promote_a_finished_replacement_without_another_resize() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!("<img id=photo sizes='100vw' srcset=\"{SMALL_IMAGE} 200w, / 400w\">"),
    );
    page.wait();
    let shown = run(&mut page, "photo.currentSrc");
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/"));
    for _ in 0..16 {
        assert_eq!(run(&mut page, "photo.currentSrc"), shown);
        assert_eq!(run(&mut page, "[photo.naturalWidth,photo.offsetWidth].join()"), "20,20");
    }
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "load:20,load:40");
    assert_eq!(run(&mut page, "photo.currentSrc"), server.url.as_str());
    assert_eq!(run(&mut page, "[photo.naturalWidth,photo.offsetWidth].join()"), "40,40");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn resizing_back_to_the_displayed_image_discards_the_pending_load_event() {
    for markup in [
        format!(
            "<picture><source media='(min-width:300px)' srcset='/'>
             <img id=photo src=\"{SMALL_IMAGE}\"></picture>"
        ),
        format!("<img id=photo sizes='100vw' srcset=\"{SMALL_IMAGE} 200w, / 400w\">"),
    ] {
        let server = serve_as("image/svg+xml", "");
        let mut page = responsive_page(&server, &markup);
        page.wait();
        assert_eq!(run(&mut page, "log.length"), "1");
        page.resize(400.0, 100.0);
        wait_for(&mut page, |_| server.has_seen("/"));
        page.poll();
        run(&mut page, "log.length = 0; decode('shown')");
        wait_for(&mut page, |page| run(page, "log.join()") == "shown:ok");
        let shown = run(&mut page, "photo.currentSrc");
        page.resize(200.0, 100.0);
        page.poll();
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "photo.currentSrc"), shown);
        assert_eq!(run(&mut page, "log.join()"), "shown:ok");
    }
}

#[test]
fn matching_edits_after_a_failed_resize_keep_only_the_displayed_picture_until_removal() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<picture><source id=offer media='(min-width:300px)' srcset='/broken'>
             <source media='(max-width:250px)' srcset=\"{SMALL_IMAGE}\"><img id=photo></picture>"
        ),
    );
    page.wait();
    let shown = run(&mut page, "photo.currentSrc");
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/broken"));
    page.wait();
    page.evaluate("decode('shown'); offer.media = '(min-width:350px)'; offer.type = 'image/svg+xml'; 0")
        .unwrap();
    page.wait();
    assert_eq!(run(&mut page, "photo.currentSrc"), shown);
    assert_eq!(run(&mut page, "log.join()"), "load:20,shown:ok");
    page.evaluate("offer.remove(); decode('removed'); 0").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "[photo.currentSrc,photo.naturalWidth,photo.naturalHeight].join()"), ",0,0");
    assert_eq!(run(&mut page, "log.join()"), "load:20,shown:ok,removed:EncodingError");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/broken"]);
}

#[test]
fn a_failed_cors_replacement_keeps_the_fallback_until_request_policy_changes() {
    let server = serve_as("image/svg+xml", "");
    let foreign = serve_as("image/svg+xml", "Cache-Control: no-store\r\n");
    let mut page = responsive_page(
        &server,
        &format!(
            "<picture><source id=offer media='(min-width:300px)' srcset='{}'>
             <img id=photo crossorigin=anonymous src='/'></picture>",
            foreign.url
        ),
    );
    server.page.send("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'/>").unwrap();
    server.page.send("").unwrap();
    page.wait();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| foreign.has_seen("/"));
    foreign.page.send(LARGE_IMAGE).unwrap();
    foreign.page.send("").unwrap();
    page.wait();
    page.evaluate("offer.type = 'image/svg+xml'; decode('shown'); 0").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:20,shown:ok");
    assert_eq!(foreign.seen.lock().unwrap().as_slice(), ["/"]);
    page.evaluate("photo.removeAttribute('crossorigin'); decode('foreign'); 0").unwrap();
    wait_for(&mut page, |_| foreign.seen.lock().unwrap().len() == 2);
    foreign.page.send(LARGE_IMAGE).unwrap();
    foreign.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:20,shown:ok,load:40,foreign:ok");
    let read = "const ctx = document.createElement('canvas').getContext('2d');
        ctx.drawImage(photo,0,0);
        try { ctx.getImageData(0,0,1,1); 'readable' } catch (e) { e.name }";
    assert_eq!(run(&mut page, read), "SecurityError");
    assert_eq!(foreign.seen.lock().unwrap().as_slice(), ["/", "/"]);
}

#[test]
fn matching_offer_edits_in_a_resize_listener_keep_the_displayed_decode() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<picture><source id=offer media='(min-width:300px)' srcset='/'>
             <img id=photo src=\"{SMALL_IMAGE}\"></picture>"
        ),
    );
    page.wait();
    let shown = run(&mut page, "photo.currentSrc");
    page.evaluate(
        "log.length = 0;
         window.addEventListener('resize', () => {
             // Force selection before the resize machinery registers the replacement.
             log.push('before:' + photo.naturalWidth);
             decode('shown');
             offer.media = '(min-width:350px)';
             offer.type = 'image/svg+xml';
             log.push('after:' + photo.naturalWidth);
         }, {once:true}); 0",
    )
    .unwrap();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |page| {
        server.has_seen("/") && run(page, "log.join()") == "before:20,after:20,shown:ok"
    });
    assert_eq!(run(&mut page, "photo.currentSrc"), shown);
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "before:20,after:20,shown:ok,load:40");
    assert_eq!(run(&mut page, "photo.currentSrc"), server.url.as_str());
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn matching_media_and_type_edits_keep_the_displayed_picture_until_resize_replacement_loads() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<picture><source id=offer media='(min-width:300px)' srcset='/'>
             <img id=photo src=\"{SMALL_IMAGE}\"></picture>"
        ),
    );
    page.wait();
    let shown = run(&mut page, "photo.currentSrc");
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/"));
    page.poll();
    page.evaluate(
        "log.length = 0; decode('shown');
         offer.media = '(min-width:350px)'; offer.type = 'image/svg+xml'; 0",
    )
    .unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "shown:ok");
    assert_eq!(run(&mut page, "photo.currentSrc"), shown);
    assert_eq!(run(&mut page, "photo.naturalWidth"), "20");
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "shown:ok,load:40");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn detached_responsive_microtasks_keep_decodes_for_the_same_pending_request() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(
        &server,
        "<picture id=art><source type='image/unsupported' srcset='/ignored'>
         <img id=photo srcset='/pixel.gif 1x'></picture>",
    );
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate(
        "const img = photo;
         const watch = name => img.decode().then(() => log.push(name), e => log.push(name + ':' + e.name));
         watch('before');
         queueMicrotask(() => {
             img.remove();
             watch('detached');
             img.srcset = './pixel.gif 2x';
             queueMicrotask(() => {
                 art.append(img);
                 watch('after');
                 log.push(img.naturalWidth);
             });
         }); 0",
    )
    .unwrap();
    page.poll();
    assert_eq!(run(&mut page, "log.join()"), "20");
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "20,load:20,before,detached,after");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/pixel.gif"]);
}

#[test]
fn a_detached_cached_decode_survives_equivalent_source_list_edits() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(
        &server,
        "<picture id=art><source id=offer srcset='/pixel.gif 1x'><img id=photo></picture>",
    );
    server.page.send(GIF_SCREEN).unwrap();
    server.page.send("").unwrap();
    page.wait();
    page.evaluate(
        "const picture = art, candidate = offer, img = photo;
         log.length = 0;
         picture.remove();
         img.decode().then(() => log.push('first'), e => log.push(e.name));
         queueMicrotask(() => {
             candidate.srcset = './pixel.gif 2x';
             img.decode().then(() => log.push('second'), e => log.push(e.name));
             queueMicrotask(() => document.body.append(picture));
         }); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:20,first,second");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/pixel.gif"]);
}

#[test]
fn detached_source_round_trip_rejects_each_superseded_decode_once() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<picture id=art><source id=offer srcset='/pixel.gif'>
             <img id=photo src=\"{SMALL_IMAGE}\"></picture>"
        ),
    );
    server.page.send(GIF_SCREEN).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40");
    page.evaluate(
        "const picture = art, candidate = offer, img = photo;
         log.length = 0;
         const watch = name => img.decode().then(() => log.push(name), e => log.push(name + ':' + e.name));
         watch('old');
         queueMicrotask(() => {
             picture.remove();
             candidate.media = '(min-width: 900px)';
             watch('middle');
             queueMicrotask(() => {
                 candidate.media = 'all';
                 document.body.append(picture);
                 watch('current');
             });
         }); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "load:40,old:EncodingError,middle:EncodingError,current");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/pixel.gif"]);
}

#[test]
fn reordering_a_pending_source_past_an_ignored_offer_preserves_its_decode() {
    for method in ["insertBefore", "moveBefore"] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(
            &server,
            "<picture id=art><source id=offer srcset='/pixel.gif 2x'>
             <source type='image/unsupported' srcset='/ignored'><img id=photo src='/unused'></picture>",
        );
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "20");
        page.evaluate(&format!("decode('old'); art.{method}(offer, photo); decode('new'); 0")).unwrap();
        page.poll();
        assert_eq!(run(&mut page, "[photo.naturalWidth,log.length].join()"), "20,0");
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), "load:20,old:ok,new:ok");
        assert_eq!(server.seen.lock().unwrap().as_slice(), ["/pixel.gif"]);
    }
}

#[test]
fn changing_picture_priority_drops_the_old_error_and_updates_density() {
    for method in ["insertBefore", "moveBefore"] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(
            &server,
            &format!(
                "<picture id=art><source id=first srcset='/retry'>
                 <source id=second srcset=\"{SMALL_IMAGE} 2x\"><img id=photo></picture>"
            ),
        );
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
        page.evaluate(&format!("decode('old'); art.{method}(first, photo); decode('new'); 0")).unwrap();
        server.page.send("abort").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.sort().join()"), "load:10,new:ok,old:EncodingError");
        assert_eq!(run(&mut page, "photo.naturalHeight"), "5");
    }
}

#[test]
fn deferred_picture_reorder_keeps_cors_when_a_type_change_selects_a_foreign_offer() {
    let server = serve_as("image/svg+xml", "");
    let foreign = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<div style='height:5000px'></div><picture id=art><source id=first srcset='/'>
             <source id=other type='image/unsupported' srcset='{}'>
             <img id=photo loading=lazy crossorigin=anonymous src='/unused'></picture>",
            foreign.url
        ),
    );
    page.wait();
    page.evaluate("decode('old'); art.insertBefore(first, photo); 0").unwrap();
    page.poll();
    assert_eq!(run(&mut page, "log.length"), "0");
    page.evaluate("other.type = 'image/svg+xml'; decode('new'); 0").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "old:EncodingError");
    assert!(!foreign.has_seen("/"));
    page.evaluate("photo.loading = 'eager'; 0").unwrap();
    wait_for(&mut page, |_| foreign.has_seen("/"));
    foreign.page.send(LARGE_IMAGE).unwrap();
    foreign.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "old:EncodingError,error:0,new:EncodingError");
    assert!(server.seen.lock().unwrap().is_empty());
}

#[test]
fn unsupported_picture_sources_leave_a_pending_fallback_decode_alone() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(&server, "<picture id=art><img id=photo src='/'></picture>");
    wait_for(&mut page, |page| server.has_seen("/") && run(page, "typeof decode") == "function");
    page.evaluate(
        "decode('fallback');
         const offer = document.createElement('source');
         offer.type = 'image/unsupported'; offer.srcset = '/unused';
         art.insertBefore(offer, photo);
         offer.type = 'text/plain';
         offer.remove(); 0",
    )
    .unwrap();
    page.poll();
    assert_eq!(run(&mut page, "log.length"), "0");
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "fallback:ok,load:40");
    assert!(!server.has_seen("/unused"));
}

#[test]
fn an_ignored_source_preserves_the_lazy_fallback_and_its_decode() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<div style='height:5000px'></div><picture id=art><img id=photo loading=lazy src='/'></picture>",
    );
    page.wait();
    page.evaluate(
        "decode('lazy'); const candidate = document.createElement('source');
         candidate.media = '(min-width:500px)'; candidate.srcset = '/unused';
         art.insertBefore(candidate, photo); 0",
    )
    .unwrap();
    page.poll();
    assert!(!server.has_seen("/") && !server.has_seen("/unused"));
    page.evaluate("photo.loading = 'eager'").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "lazy:ok,load:40");
}

#[test]
fn inserting_or_removing_the_selected_picture_source_replaces_the_decode() {
    for insert in [true, false] {
        let server = serve_as("image/svg+xml", "");
        let markup = if insert {
            "<picture id=art><img id=photo src='/'></picture>".to_owned()
        } else {
            format!("<picture><source id=offer srcset='/'><img id=photo src=\"{SMALL_IMAGE}\"></picture>")
        };
        let mut page = responsive_page(&server, &markup);
        wait_for(&mut page, |page| server.has_seen("/") && run(page, "typeof decode") == "function");
        let change = if insert {
            format!(
                "const candidate = document.createElement('source');
                 candidate.type = 'image/svg+xml'; candidate.srcset = \"{SMALL_IMAGE}\";
                 art.insertBefore(candidate, photo)"
            )
        } else {
            "offer.remove()".to_owned()
        };
        page.evaluate(&format!("decode('old'); {change}; decode('new'); 0")).unwrap();
        server.page.send(LARGE_IMAGE).unwrap();
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.sort().join()"), "load:20,new:ok,old:EncodingError");
        assert_eq!(run(&mut page, "photo.naturalHeight"), "10");
    }
}

#[test]
fn a_picture_source_inserted_during_decode_keeps_the_images_cors_mode() {
    let server = serve_as("image/svg+xml", "");
    let foreign = serve_as("image/svg+xml", "");
    let mut page =
        responsive_page(&server, "<picture id=art><img id=photo crossorigin=anonymous src='/'></picture>");
    wait_for(&mut page, |page| server.has_seen("/") && run(page, "typeof decode") == "function");
    page.evaluate(&format!(
        "decode('old'); const candidate = document.createElement('source');
         candidate.srcset = '{}'; art.insertBefore(candidate, photo); decode('new'); 0",
        foreign.url
    ))
    .unwrap();
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |_| foreign.has_seen("/"));
    foreign.page.send(LARGE_IMAGE).unwrap();
    foreign.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "error:0,new:EncodingError,old:EncodingError");
    assert_eq!(run(&mut page, "photo.naturalWidth"), "0");
}

#[test]
fn an_active_lazy_picture_follows_source_loss_without_waiting_for_visibility_again() {
    for change in ["offer.remove()", "offer.media = 'print'", "offer.type = 'image/unsupported'", "resize"] {
        let server = serve_as("image/gif", "");
        let mut page = responsive_page(
            &server,
            "<div id=spacer></div><picture>
             <source id=offer media='(max-width:250px)' srcset='/retry'>
             <img id=photo loading=lazy width=40 height=20 src='/pixel.gif'></picture>",
        );
        wait_for(&mut page, |_| server.has_seen("/retry"));
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
        page.evaluate("decode('old'); spacer.style.height = '5000px'; 0").unwrap();
        assert_eq!(run(&mut page, "photo.getBoundingClientRect().top > 4000"), "true");
        if change == "resize" {
            page.resize(400.0, 100.0);
        } else {
            page.evaluate(&format!("{change}; 0")).unwrap();
        }
        page.evaluate("decode('fallback'); 0").unwrap();
        wait_for(&mut page, |page| {
            server.has_seen("/pixel.gif") && run(page, "log.join()") == "old:EncodingError"
        });
        // Finish the obsolete transfer with an error while the fallback loads.
        server.page.send("abort").unwrap();
        server.page.send("GIF89a\x14\0\x0a\0\0\0\0").unwrap();
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "photo.complete && photo.naturalWidth") == "20");
        page.evaluate("spacer.style.height = '0px'; photo.loading = 'eager'; 0").unwrap();
        page.wait();
        assert_eq!(run(&mut page, "log.join()"), "old:EncodingError,load:20,fallback:ok", "{change}");
        assert_eq!(server.seen.lock().unwrap().as_slice(), ["/retry", "/pixel.gif"]);
    }
}

#[test]
fn active_lazy_source_edits_skip_intermediate_offers_and_keep_fallback_cors() {
    let server = serve_as("image/gif", "");
    let foreign = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        &format!(
            "<div id=spacer></div><picture>
             <source id=offer srcset='/retry'><source id=intermediate srcset='/obsolete'>
             <img id=photo loading=lazy crossorigin=anonymous width=40 height=20 src='{}'></picture>",
            foreign.url
        ),
    );
    wait_for(&mut page, |_| server.has_seen("/retry"));
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate(
        "decode('old'); spacer.style.height = '5000px'; offer.remove();
         intermediate.type = 'image/unsupported'; decode('fallback'); 0",
    )
    .unwrap();
    wait_for(&mut page, |_| foreign.has_seen("/"));
    foreign.page.send(LARGE_IMAGE).unwrap();
    foreign.page.send("").unwrap();
    server.page.send("finish").unwrap();
    wait_for(&mut page, |page| run(page, "log.length") == "3");
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "error:0,fallback:EncodingError,old:EncodingError");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/retry"]);
    assert_eq!(foreign.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn losing_the_only_active_lazy_source_drops_its_partial_size_and_event() {
    let server = serve_as("image/gif", "");
    let mut page = responsive_page(
        &server,
        "<picture><source id=offer srcset='/retry'><img id=photo loading=lazy width=40 height=20></picture>",
    );
    wait_for(&mut page, |_| server.has_seen("/retry"));
    server.page.send(GIF_SCREEN).unwrap();
    wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
    page.evaluate("decode('old'); offer.remove(); 0").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "old:EncodingError");
    server.page.send("finish").unwrap();
    wait_for(&mut page, |page| {
        run(page, "performance.getEntriesByType('resource').some(e => e.name.endsWith('/retry'))") == "true"
    });
    page.wait();
    assert_eq!(run(&mut page, "[photo.complete,photo.naturalWidth,log].join()"), "true,0,old:EncodingError");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/retry"]);
}

#[test]
fn changing_source_media_during_decode_only_completes_the_matching_picture() {
    let server = serve_as("image/svg+xml", "");
    let markup = format!(
        "<picture><source id=offer media='(min-width:100px)' srcset='/'>
         <img id=photo src=\"{SMALL_IMAGE}\"></picture>"
    );
    let mut page = responsive_page(&server, &markup);
    wait_for(&mut page, |page| server.has_seen("/") && run(page, "typeof decode") == "function");
    page.evaluate("decode('old'); offer.media = '(min-width:500px)'; decode('new'); 0").unwrap();
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "load:20,new:ok,old:EncodingError");
    assert_eq!(run(&mut page, "photo.naturalHeight"), "10");
}

#[test]
fn a_picture_can_gain_its_first_matching_source_after_resize() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<picture><source media='(min-width:300px)' srcset='/'><img id=photo></picture>",
    );
    page.wait();
    run(&mut page, "log.length = 0");
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/"));
    run(&mut page, "decode('first')");
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "first:ok,load:40");
}

#[test]
fn resizing_a_broken_picture_only_notifies_when_it_recovers() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(
        &server,
        "<picture><source media='(min-width:500px)' srcset='/'>
         <source media='(min-width:300px)' srcset='/second-broken'>
         <img id=photo src='/first-broken'></picture>",
    );
    wait_for(&mut page, |page| run(page, "log.join()") == "error:0");
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/second-broken"));
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "error:0");
    page.resize(600.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.join()"), "error:0,load:40");
}

#[test]
fn resizing_without_a_loaded_fallback_reports_failure_and_rejects_the_old_decode() {
    let server = serve_as("image/svg+xml", "");
    let mut page = responsive_page(&server, "<img id=photo sizes='100vw' srcset='/ 200w, /broken 400w'>");
    wait_for(&mut page, |page| server.has_seen("/") && run(page, "typeof decode") == "function");
    page.poll();
    page.evaluate("decode('old'); 0").unwrap();
    page.resize(400.0, 100.0);
    wait_for(&mut page, |_| server.has_seen("/broken"));
    server.page.send(LARGE_IMAGE).unwrap();
    server.page.send("").unwrap();
    page.wait();
    assert_eq!(run(&mut page, "log.sort().join()"), "error:0,old:EncodingError");
    assert_eq!(run(&mut page, "[photo.complete,photo.naturalWidth].join()"), "true,0");
    page.resize(200.0, 100.0);
    run(&mut page, "decode('retry')");
    page.wait();
    assert_eq!(run(&mut page, "log.slice(2).sort().join()"), "load:40,retry:ok");
}

#[test]
fn a_foreign_named_anchor_does_not_consume_a_pending_fragment() {
    for action in ["none", "host", "script"] {
        let server = serve("");
        let mut page = Page::new(400.0, 200.0);
        page.navigate(server.url.join("#late%20part").unwrap());
        server
            .page
            .send(
                "<!doctype html><body style='height:2500px'>
                 <svg><a name='late part'><text>early</text></a></svg><div id=ready>ready</div>",
            )
            .unwrap();
        wait_for(&mut page, |page| run(page, "document.getElementById('ready') !== null") == "true");
        match action {
            "host" => assert!(page.scroll_to(350.0)),
            "script" => assert_eq!(run(&mut page, "scrollTo(0,350); scrollY"), "350"),
            _ => {}
        }
        server
            .page
            .send("<div id='late part' style='position:absolute;top:1400px'>destination</div>")
            .unwrap();
        server.page.send("").unwrap();
        page.wait();
        assert_eq!(page.scroll(), if action == "none" { 1400.0 } else { 350.0 });
    }
}

#[test]
fn a_redirected_frame_exposes_text_before_load_and_extends_the_same_node() {
    let server = serve("");
    let mut page = with_frame(&server, "/redirect#here", "");
    server.page.send("<script>parent.child = document</script><body><div id=here>first").unwrap();
    wait_for(&mut page, |page| run(page, "child.getElementById('here').textContent") == "first");
    let state = "[loads, finished, child.readyState, child.location.pathname, child.location.hash].join()";
    assert_eq!(run(&mut page, state), "0,false,loading,/,#here");
    let timing = "performance.getEntriesByType('resource').filter(e => e.initiatorType === 'iframe')";
    assert_eq!(run(&mut page, &format!("{timing}.length")), "0");
    page.evaluate(
        "window.target = child.getElementById('here'); window.first = target.firstChild;
         window.changes = [];
         new MutationObserver(rs => changes.push(...rs)).observe(target,
            {childList:true, subtree:true, characterData:true, characterDataOldValue:true}); 0",
    )
    .unwrap();
    server.page.send(" second</div>").unwrap();
    wait_for(&mut page, |page| run(page, "first.data") == "first second");
    assert_eq!(run(&mut page, state), "0,false,loading,/,#here");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, state) == "1,true,complete,/,#here");
    assert_eq!(run(&mut page, "target.childNodes.length + ':' + (target.firstChild === first)"), "1:true");
    assert_eq!(run(&mut page, "changes.map(r => r.type + ':' + r.oldValue).join()"), "characterData:first");
    assert_eq!(run(&mut page, &format!("{timing}.length")), "1");
}

#[test]
fn a_plain_frame_inherits_encoding_and_never_parses_the_response_as_tags() {
    let server = serve_as("text/plain", "");
    let mut page = with_frame(&server, "/", "");
    server.page.send("café &<scr").unwrap();
    let text = "f.contentDocument.querySelector('pre').firstChild";
    wait_for(&mut page, |page| run(page, &format!("{text}.data")) == "café &<scr");
    assert_eq!(run(&mut page, "f.contentDocument.contentType + ':' + loads"), "text/plain:0");
    page.evaluate(&format!(
        "window.first = {text}; window.changes = [];
         new MutationObserver(rs => changes.push(...rs)).observe(first.parentNode,
            {{childList:true, subtree:true, characterData:true, characterDataOldValue:true}}); 0"
    ))
    .unwrap();
    server.page.send("ipt>parent.ran = true</script>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "loads") == "1");
    assert_eq!(run(&mut page, "first.data"), "café &<script>parent.ran = true</script>");
    assert_eq!(run(&mut page, &format!("{text} === first && !first.nextSibling && !self.ran")), "true");
    let records = "changes.map(r => r.type + ':' + r.oldValue).join()";
    assert_eq!(run(&mut page, records), "characterData:café &<scr");
}

#[test]
fn stopping_a_frame_keeps_the_prefix_and_releases_the_parent() {
    let server = serve("");
    let mut page = with_frame(&server, "/", "");
    server.page.send("<body><p>before").unwrap();
    wait_for(&mut page, |page| run(page, "f.contentDocument.body.textContent") == "before");
    page.evaluate("window.kept = f.contentDocument; f.contentWindow.stop(); 0").unwrap();
    wait_for(&mut page, |page| run(page, "finished && kept.readyState") == "complete");
    server.page.send(" after<script>parent.ran = true</script>").unwrap();
    server.page.send("").unwrap();
    page.evaluate("setTimeout(() => window.tick = true, 0)").unwrap();
    wait_for(&mut page, |page| run(page, "self.tick") == "true");
    assert_eq!(run(&mut page, "[kept.body.textContent, !!self.ran, loads].join()"), "before,false,0");
}

#[test]
fn replacing_a_frame_while_waiting_for_the_charset_discards_the_navigation() {
    let server = serve_as("text/html", "");
    let mut page = with_frame(&server, "/", "");
    server.page.send("<meta char").unwrap();
    wait_for(&mut page, |_| server.has_seen("/"));
    page.evaluate("f.srcdoc = '<body>replacement'; 0").unwrap();
    wait_for(&mut page, |page| run(page, "finished && loads") == "1");
    server.page.send("set=utf-8><script>parent.ran = true</script>").unwrap();
    server.page.send("").unwrap();
    assert_eq!(run(&mut page, "f.contentDocument.body.textContent"), "replacement");
    assert_eq!(run(&mut page, "!!self.ran"), "false");
}

#[test]
fn replacing_a_streaming_child_drops_its_parser_and_late_events() {
    let server = serve("");
    let mut page = with_frame(&server, "/", "");
    server.page.send("<body>old").unwrap();
    wait_for(&mut page, |page| run(page, "f.contentDocument.body.textContent") == "old");
    page.evaluate("window.oldDoc = f.contentDocument; f.srcdoc = '<body>new'; 0").unwrap();
    wait_for(&mut page, |page| run(page, "f.contentDocument.body.textContent") == "new");
    server.page.send(" late<script>parent.ran = true</script>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "finished && loads") == "1");
    assert_eq!(run(&mut page, "[oldDoc.body.textContent, !!self.ran].join()"), "old,false");
}

#[test]
fn a_disallowed_frame_cannot_run_a_script_from_the_first_chunk() {
    for header in ["Content-Security-Policy: frame-ancestors 'none'\r\n", "X-Frame-Options: DENY\r\n"] {
        let server = serve(header);
        let mut page = with_frame(&server, "/", "");
        server.page.send("<script>parent.ran = true</script>").unwrap();
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "finished && loads") == "1");
        assert_eq!(run(&mut page, "!!self.ran"), "false");
    }
}

#[test]
fn a_streamed_child_obeys_script_policy_and_sandbox_origin() {
    let server = serve("Content-Security-Policy: script-src 'none'\r\n");
    let mut page = with_frame(&server, "/", "");
    server.page.send("<script>parent.ran = true</script><body>visible").unwrap();
    wait_for(&mut page, |page| run(page, "f.contentDocument.body.textContent") == "visible");
    assert_eq!(run(&mut page, "!!self.ran"), "false");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "loads") == "1");

    let server = serve("");
    let mut page = with_frame(
        &server,
        "/",
        "f.sandbox = 'allow-scripts'; onmessage = e => window.heard = e.origin + ':' + e.data;",
    );
    server.page.send("<script>parent.postMessage('early', '*')</script>").unwrap();
    wait_for(&mut page, |page| run(page, "self.heard") == "null:early");
    assert_eq!(run(&mut page, "f.contentDocument === null && loads === 0"), "true");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "loads") == "1");
}

#[test]
fn plain_text_is_visible_and_inert_before_eof() {
    let server = serve_as("text/plain", "");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send("a").unwrap();
    let text = "document.querySelector('pre').textContent";
    wait_for(&mut page, |page| run(page, text) == "a");
    assert_eq!(run(&mut page, "document.contentType"), "text/plain");
    server.page.send("&amp;<scr").unwrap();
    wait_for(&mut page, |page| run(page, text) == "a&amp;<scr");
    server.page.send("ipt src=/evil.js></script>").unwrap();
    let expected = "a&amp;<script src=/evil.js></script>";
    wait_for(&mut page, |page| run(page, text) == expected);
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(run(&mut page, text), expected);
    assert!(!server.has_seen("/evil.js"));
}

#[test]
fn a_short_html_prefix_can_declare_its_encoding_before_eof() {
    let server = serve_as("text/html", "");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send("<meta charset=utf-8><body>café").unwrap();
    wait_for(&mut page, |page| run(page, "document.body.textContent") == "café");
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
}

#[test]
fn a_page_without_an_encoding_shows_before_its_head_ends() {
    let server = serve_as("text/html", "");
    let start: &str = Box::leak(format!("<script>ran = 1</script>{}", " ".repeat(1024)).into_boxed_str());
    let end = "<meta charset=utf-8><body><a href='?é'>café</a>";
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send(start).unwrap();
    // Nothing else comes until this ran.
    wait_for(&mut page, |page| run(page, "self.ran") == "1");
    assert_eq!(run(&mut page, "document.characterSet"), "windows-1252");
    server.page.send(end).unwrap();
    let text = "document.body && document.body.textContent";
    wait_for(&mut page, |page| run(page, text) == "café");
    assert_eq!(run(&mut page, "document.characterSet + document.links[0].search"), "UTF-8?%C3%A9");
    server.page.send("").unwrap();

    let server = serve_as("text/html", "");
    let mut page = with_frame(&server, "/", "");
    server.page.send(start).unwrap();
    wait_for(&mut page, |page| run(page, "f.contentWindow.ran") == "1");
    // Without anything else, it has the encoding of the page around it.
    assert_eq!(run(&mut page, "f.contentDocument.characterSet"), "UTF-8");
    server.page.send("<meta charset=koi8-r><body><a href='?é'>é</a>").unwrap();
    let text = "f.contentDocument.body && f.contentDocument.body.textContent";
    wait_for(&mut page, |page| run(page, text) == "ц╘");
    let state = "f.contentDocument.characterSet + f.contentDocument.links[0].search";
    assert_eq!(run(&mut page, state), "KOI8-R?%C3%A9");
}

/// Nothing is asked for twice because of an encoding, and nothing starts over that
/// the user sees already.
#[test]
fn guessing_an_encoding_never_loads_a_page_again() {
    let server = serve_as("text/html", "");
    let start: &str = Box::leak(
        format!(
            "<script>runs = (self.runs || 0) + 1</script><form method=post><input id=t name=a></form>{}",
            " ".repeat(1024)
        )
        .into_boxed_str(),
    );
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let count = |server: &Server| server.seen.lock().unwrap().iter().filter(|path| *path == "/").count();
    for loads in 1..=2 {
        server.page.send(start).unwrap();
        wait_for(&mut page, |page| run(page, "document.readyState + self.runs + !!self.t") == "loading1true");
        run(&mut page, "t.value = 'typed'; t.focus(); mark = 1");
        server.page.send("<p>caf\u{e9}</p>").unwrap();
        wait_for(&mut page, |page| run(page, "document.querySelector('p') !== null") == "true");
        // This is too late.
        server.page.send("<meta charset=utf-8><i>\u{1f600}</i>").unwrap();
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
        let state = "[t.value, document.activeElement === t, mark, runs, document.characterSet].join()";
        assert_eq!(run(&mut page, state), "typed,true,1,1,windows-1252");
        assert_eq!(count(&server), loads);
        // The second time it is the answer to a form.
        if loads == 1 {
            run(&mut page, "document.forms[0].submit()");
        }
    }
}

#[test]
fn stopping_the_parser_discards_buffered_and_future_markup() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<body><b>kept</b><script>window.stop(); document.open(); document.write('lost');\
             window.afterStop = document.readyState</script><i>buffered</i>",
        )
        .unwrap();
    wait_for(&mut page, |page| run(page, "self.afterStop") == "complete");
    server.page.send("<i>later</i>").unwrap();
    server.page.send("").unwrap();
    run(&mut page, "setTimeout(() => window.tick = true, 0)");
    wait_for(&mut page, |page| run(page, "self.tick") == "true");
    assert_eq!(run(&mut page, "document.querySelector('b').textContent"), "kept");
    assert_eq!(run(&mut page, "document.querySelectorAll('i').length"), "0");
    assert_eq!(run(&mut page, "document.body.lastChild.localName"), "script");
}

#[test]
fn pages_that_are_stopped_before_they_are_loaded_never_say_that_they_are() {
    for (handler, expected) in [
        ("window.stop()", "stopped,complete"),
        ("setTimeout(() => window.stop())", "stopped,complete"),
        ("0", "stopped,interactive"),
    ] {
        let server = serve("");
        let mut page = Page::new(100.0, 100.0);
        page.navigate(server.url.clone());
        let markup = format!(
            "<body><script>
                 var log = [];
                 onload = onpageshow = e => log.push(e.type);
                 document.addEventListener('DOMContentLoaded', () => {{
                     const other = document.createElement('iframe');
                     other.src = '/slow'; document.body.append(other);
                     {handler};
                     setTimeout(() => log.push('stopped', document.readyState), 50);
                 }});
             </script>"
        );
        server.page.send(markup.leak()).unwrap();
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "log.length > 1") == "true");
        assert_eq!(run(&mut page, "log.join()"), expected, "{handler}");
    }
}

#[test]
fn a_page_shows_before_it_is_complete() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send("<!doctype html><p id=a>first</p><script>var seen = document.querySelector('#a').textContent</script>")
        .unwrap();
    wait_for(&mut page, |page| run(page, "self.seen") == "first");
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    // Parts end anywhere, also in a tag or a character.
    server.page.send("<p id=\"b").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    server.page.send("c\">sec").unwrap();
    server.page.send("ond</p>").unwrap();
    wait_for(&mut page, |page| run(page, "document.querySelector('#bc')?.textContent") == "second");
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
}

/// Without waiting for what comes before it, as long as the rule is complete.
#[test]
fn what_a_style_imports_is_asked_for_ahead_of_scripts() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let send = |text: &'static str| server.page.send(text).unwrap();
    send("<!doctype html><script src=/slow.js></script><script>self.ended = true</script>");
    send("<style type=text/less>@import '/less.css';</style><style>p {} @import '/late.css';</style>");
    send("<template><style>@import '/template.css';</style></template><style>@import url(/hal");
    server.wait_for_early(&["/slow.js"]);
    send("f.css); @import '/other.css' print;</style><p>");
    server.wait_for_early(&["/half.css", "/other.css"]);
    assert_eq!(run(&mut page, "String(self.ended)"), "undefined");
    send("");
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    let color = "getComputedStyle(document.body).backgroundColor";
    assert_eq!(run(&mut page, color), "rgb(0, 255, 0)");
    let mut seen = server.seen.lock().unwrap().clone();
    seen.retain(|path| path.ends_with(".css"));
    seen.sort();
    assert_eq!(seen, ["/half.css", "/other.css"]);
}

#[test]
fn a_slow_page_without_scripts_shows_too() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send("<!doctype html><title>slow</title><p>first</p>").unwrap();
    wait_for(&mut page, |page| page.title() == "slow");
    server.page.send("<title></title><p id=b></p>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| {
        run(page, "document.readyState + !!document.querySelector('#b')") == "completetrue"
    });
}

#[test]
fn what_a_page_needs_is_asked_for_ahead() {
    let server = serve("Link: </header.css>; rel=preload; as=style\r\n");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    // Nobody lets the page itself go on here.
    server
        .page
        .send(
            "<!doctype html><script src=a.js></script><link rel=preload as=script href=b.js>\
        <noscript><img src=pixel.gif></noscript><img src=late.png loading=lazy><img src=c.png>",
        )
        .unwrap();
    let wanted = ["/header.css", "/a.js", "/b.js", "/c.png"];
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(20));
        if wanted.iter().all(|path| server.has_seen(path)) {
            break;
        }
    }
    for path in wanted {
        assert!(server.has_seen(path), "{path}");
    }
    assert!(!server.has_seen("/pixel.gif") && !server.has_seen("/late.png"));
    server.page.send("<script src=b.js></script>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(run(&mut page, "ran"), "2");
    // Each was asked for once.
    for path in ["/a.js", "/b.js", "/c.png"] {
        assert_eq!(server.seen.lock().unwrap().iter().filter(|seen| *seen == path).count(), 1, "{path}");
    }
}

#[track_caller]
fn assert_seen_once(server: &Server, paths: &[&str]) {
    let seen = server.seen.lock().unwrap();
    for path in paths {
        assert_eq!(seen.iter().filter(|seen| seen == path).count(), 1, "{path} in {seen:?}");
    }
}

#[test]
fn what_scripts_write_is_asked_for_ahead() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    let html = r#"<!doctype html><script>document.write(`<script src=/slow.js><\/script>
        <script src=/a.js><\/script><link rel=stylesheet href=/b.css><img src=/c.png>
        <svg><image href=/d.png /><script href=/e.js><\/script><script src=/no-1.js><\/script></svg>
        <video poster=/f.png></video><template><img src=/no-2.png></template>
        <noscript><img src=/no-3.png></noscript>`)</script><p>end"#;
    page.load_html(html, Some(server.url.join("parent").unwrap()));
    let wanted = ["/a.js", "/b.css", "/c.png", "/d.png", "/e.js", "/f.png"];
    wait_for(&mut page, |_| wanted.iter().all(|path| server.has_seen(path)));
    // The parser still waits for the first script.
    assert_eq!(run(&mut page, "String(document.querySelector('p'))"), "null");
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(run(&mut page, "ran"), "2");
    assert_seen_once(&server, &wanted);
    assert!(!["/no-1.js", "/no-2.png", "/no-3.png"].iter().any(|path| server.has_seen(path)));
}

#[test]
fn frames_do_not_get_what_the_page_asked_for_ahead() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    // What comes after the markup of the second script is only text.
    let html = r#"<!doctype html><script>document.write(`<script src=/slow.js><\/script>
        <script>document.write('<plaintext>')<\/script><script src=/a.js><\/script>`)</script>"#;
    page.load_html(html, Some(server.url.join("parent").unwrap()));
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(run(&mut page, "String(window.ran)"), "undefined");
    assert_seen_once(&server, &["/a.js"]);
    run(
        &mut page,
        "window.f = document.createElement('iframe'); f.onload = () => f.ready = true;
         f.srcdoc = '<script src=/a.js></script>'; document.body.append(f); 0",
    );
    wait_for(&mut page, |page| run(page, "String(f.ready && f.contentWindow.ran)") == "1");
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|path| *path == "/a.js").count(), 2, "{seen:?}");
}

#[test]
fn what_scripts_write_is_not_asked_for_against_a_policy() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    let html = r#"<!doctype html><meta http-equiv=Content-Security-Policy content="img-src 'none'">
        <script>document.write(`<script src=/slow.js><\/script><img src=/a.png><script src=/b.js><\/script>`)
        </script><p>end"#;
    page.load_html(html, Some(server.url.join("parent").unwrap()));
    wait_for(&mut page, |_| server.has_seen("/b.js"));
    assert_eq!(run(&mut page, "String(document.querySelector('p'))"), "null");
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_seen_once(&server, &["/slow.js", "/b.js"]);
    assert!(!server.has_seen("/a.png"));
}

#[test]
fn what_a_frame_needs_is_asked_for_ahead() {
    let server = serve("");
    let mut page = with_frame(&server, "/", "");
    server
        .page
        .send(
            "<!doctype html><base href=/deep/><script src=/slow.js></script><script src=a.js></script>\
             <div><template shadowrootmode=open><img src=b.png></template></div>\
             <template><img src=no.png></template>",
        )
        .unwrap();
    wait_for(&mut page, |_| server.has_seen("/deep/a.js") && server.has_seen("/deep/b.png"));
    assert_eq!(run(&mut page, "String(f.contentDocument.querySelector('div'))"), "null");
    server.page.send("<script src=c.js></script>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "loads") == "1");
    assert_eq!(run(&mut page, "f.contentWindow.ran"), "2");
    assert_seen_once(&server, &["/slow.js", "/deep/a.js", "/deep/b.png", "/deep/c.js"]);
    assert!(!server.has_seen("/deep/no.png"));
}

#[test]
fn policies_in_the_markup_hold_while_it_arrives() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><meta http-equiv=Content-Security-Policy content=\"default-src 'none'\">\
        <link rel=stylesheet href=a.css><img src=a.png><script src=a.js></script><p>text",
        )
        .unwrap();
    wait_for(&mut page, |page| run(page, "document.querySelector('p')?.textContent") == "text");
    page.run_until(Duration::from_millis(200), &mut |_| false);
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/"]);
}

#[test]
fn preloads_tell_when_they_are_there() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send("<!doctype html><link rel=preload as=script href=a.js onload=\"document.title = 'there'\">")
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| page.title() == "there");
    page.evaluate("const s = document.createElement('script'); s.src = 'a.js'; document.head.append(s)")
        .unwrap();
    wait_for(&mut page, |page| run(page, "self.ran") == "1");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/", "/a.js"]);
}

#[test]
fn a_link_under_the_mouse_is_connected_to() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("<body style=margin:0><a href='http://{address}/x'>a long link to it</a>"), None);
    let wait = |page: &mut Page, time| page.run_until(Duration::from_millis(time), &mut |_| false);
    // Only passing over it does nothing.
    page.mouse_moved(10.0, 10.0, Default::default());
    page.mouse_moved(10.0, 90.0, Default::default());
    wait(&mut page, 200);
    assert!(listener.accept().is_err());
    page.mouse_moved(10.0, 10.0, Default::default());
    let mut stream = None;
    page.run_until(Duration::from_secs(10), &mut |_| {
        stream = stream.take().or_else(|| listener.accept().ok());
        stream.is_some()
    });
    let (mut stream, _) = stream.unwrap();
    // Nothing is asked for.
    stream.set_nonblocking(true).unwrap();
    assert!(std::io::Read::read(&mut stream, &mut [0; 10]).is_err());
}

#[test]
fn a_page_can_have_the_next_one_loaded_ahead() {
    let server = serve("");
    let mut page = Page::new(200.0, 100.0);
    page.navigate(server.url.clone());
    let rules = r#"<script type=speculationrules>{"prefetch": [
        {"urls": ["/now.js", "http://127.0.0.1:1/elsewhere"]},
        {"where": {"and": [{"href_matches": "/*"}, {"not": {"href_matches": "/logout*"}}]}, "eagerness": "moderate"},
        {"urls": ["/unknown.js"], "limits": 1}, {"urls": ["/hint.js"], "expects_no_vary_search": 0}]}</script>
        <body style=margin:0><a href=/next.js>next page</a><div style=height:30px></div><a href=/logout>logout</a>"#;
    server.page.send(rules).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |_| server.has_seen("/now.js"));
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    let rest = |page: &mut Page| page.run_until(Duration::from_millis(300), &mut |_| false);
    page.mouse_moved(10.0, 60.0, Default::default());
    assert_eq!(page.link_at(10.0, 60.0).unwrap().path(), "/logout");
    rest(&mut page);
    assert!(!server.has_seen("/logout") && !server.has_seen("/unknown.js") && !server.has_seen("/next.js"));
    assert!(!server.has_seen("/hint.js"));
    page.mouse_moved(10.0, 5.0, Default::default());
    wait_for(&mut page, |_| server.has_seen("/next.js"));
    // Going there does not ask again.
    assert!(page.click(10.0, 5.0));
    wait_for(&mut page, |page| page.url().is_some_and(|url| url.path() == "/next.js"));
    assert_eq!(server.seen.lock().unwrap().iter().filter(|path| *path == "/next.js").count(), 1);
}

#[test]
fn rules_can_load_links_as_soon_as_they_show() {
    let server = serve("");
    let mut page = Page::new(200.0, 100.0);
    page.navigate(server.url.clone());
    let rules = r#"<script id=text type=text/plain>{"prefetch": [
        {"source": "document", "where": {"href_matches": "/a*"}, "eagerness": "immediate"},
        {"where": {"href_matches": "c*"}, "eagerness": "immediate", "requires": ["anonymous-client-ip-when-cross-origin"]},
        {"source": "document", "urls": ["/wrong"], "eagerness": "immediate"},
        {"source": "list", "where": {"href_matches": "/wrong"}, "eagerness": "immediate"}]}</script>
        <a href=/a1#part>one</a><a href=/b1>other</a><a href=/wrong>wrong</a><a href=/a2 target=_blank>new</a>
        <p id=shut style=display:none><a href=/a3>three</a><p id=host><a href=/a4>in no slot</a></p>
        <a href=/deep/c1>deep</a><script>
        const add = (href, to = document.body) => {
            const link = document.createElement('a');
            to.append(Object.assign(link, {href, textContent: href}));
        };
        const inner = host.attachShadow({mode: 'open'}), rules = document.createElement('script');
        rules.type = 'speculationrules';
        rules.text = document.getElementById('text').text;
        document.body.append(rules)</script>"#;
    server.page.send(rules).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |_| server.has_seen("/a1"));
    let mut expected = vec!["/", "/a1"];
    let mut check = |page: &mut Page, script: &str, path: Option<&'static str>| {
        page.evaluate(script).unwrap();
        expected.extend(path);
        page.run_until(Duration::from_secs(5), &mut |_| {
            path.is_some_and(|path| server.has_seen(path)) || path.is_none()
        });
        page.run_until(Duration::from_millis(200), &mut |_| false);
        assert_eq!(*server.seen.lock().unwrap(), expected, "{script}");
    };
    check(&mut page, "", None);
    check(&mut page, "shut.style.display = 'block'", Some("/a3"));
    check(&mut page, "add('/a5', inner)", Some("/a5"));
    // The same rules mean others now.
    check(&mut page, "history.pushState('', '', '/deep/')", Some("/deep/c1"));
    // They only count while they are there.
    check(&mut page, "rules.remove(); add('/a6')", None);
    check(&mut page, "document.body.append(rules)", Some("/a6"));
}

#[test]
fn a_page_that_was_blank_at_first_comes_to_rest() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send("<script>1</script>").unwrap();
    wait_for(&mut page, |page| page.url().is_some());
    server.page.send("text").unwrap();
    server.page.send("").unwrap();
    let start = std::time::Instant::now();
    wait_for(&mut page, |page| page.is_at_rest());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn dictionaries_wait_until_the_page_is_there() {
    let server = serve("Link: </from-header>; rel=compression-dictionary\r\n");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><link rel=compression-dictionary href=/from-markup as=image imagesrcset='/no 1x'
             integrity=sha256-YQ== type=no/type onload=\"log.push('dictionary')\" onerror=\"log.push('error')\">
             <script>var log = []; addEventListener('load', () => log.push('page'))</script>
             <script src=/slow.js></script><script src=/a.js></script>",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "page,dictionary");
    wait_for(&mut page, |_| server.has_seen("/from-header"));
    let seen = server.seen.lock().unwrap().clone();
    let place = |path: &str| seen.iter().position(|seen| seen == path).unwrap();
    assert!(
        place("/from-markup").min(place("/from-header")) > place("/slow.js").max(place("/a.js")),
        "{seen:?}"
    );
    assert_eq!(seen.len(), 5, "{seen:?}");
    // What comes later does not wait, and other credentials are another request.
    let add = "var link = document.createElement('link'); link.rel = 'compression-dictionary';
        link.href = '/later'; link.onload = () => log.push('later'); document.head.append(link)";
    page.evaluate(add).unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "page,dictionary,later");
    page.evaluate("link.crossOrigin = 'use-credentials'").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "page,dictionary,later,later");
    assert_eq!(server.seen.lock().unwrap().iter().filter(|seen| *seen == "/later").count(), 2);
    assert_eq!(run(&mut page, "link.relList.supports('compression-dictionary')"), "true");
}

#[test]
fn pages_hear_once_of_what_they_preload() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><link rel=preload as=script href=/a.js><link rel=preload as=style href=/b.css>\
             <script src=/a.js></script><script src=/c.js></script>",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    let list = "performance.getEntriesByType('resource').map(entry => new URL(entry.name).pathname + ' ' + \
                entry.initiatorType + ' ' + (entry.startTime <= entry.requestStart)).sort().join()";
    wait_for(&mut page, |page| run(page, list) == "/a.js link true,/b.css link true,/c.js script true");
}

#[test]
fn pages_know_how_they_were_loaded() {
    let server = serve("Server-Timing: db;dur=5.5;desc=\"a, b\"\r\n");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send("<!doctype html><script>const [entry] = performance.getEntriesByType('navigation')")
        .unwrap();
    server.page.send("; const early = [entry.responseEnd, entry.duration].join()</script>").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "loading");
    page.run_until(Duration::from_millis(100), &mut |_| false);
    server.page.send("text").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    assert_eq!(run(&mut page, "early"), "0,0");
    let steps = "const steps = ['startTime', 'fetchStart', 'requestStart', 'responseStart', 'responseEnd',
        'domInteractive', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd', 'duration'];
        const times = steps.map(step => entry[step]);
        const timing = steps.slice(1, -1).map(step => performance.timing[step] - performance.timing.navigationStart);
        [times.every((time, i) => !i || time > 0 && time >= times[i - 1]),
         timing.every((time, i) => Math.abs(time - times[i + 1]) <= 1),
         performance.now() >= entry.duration && entry.responseEnd - entry.responseStart > 90].join()";
    assert_eq!(run(&mut page, steps), "true,true,true");
    let rest = "[entry.type, entry.redirectCount, performance.navigation.type, entry.transferSize > 100,
        entry.serverTiming.map(metric => [metric.name, metric.duration, metric.description].join('|'))].join()";
    assert_eq!(run(&mut page, rest), "navigate,0,0,true,db|5.5|a, b");
}

#[test]
fn a_style_in_the_markup_does_not_delay_loading() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<style>b{color:red}</style><script>onload = () => document.title = 'done'</script>",
        None,
    );
    let start = std::time::Instant::now();
    page.run_until(Duration::from_secs(10), &mut |page| page.title() == "done");
    assert!(start.elapsed() < Duration::from_secs(5), "it only went on once something else happened");
}

#[test]
fn frames_wait_for_what_a_page_expects() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><link rel=expect href='#second' blocking=render>\
             <script>requestAnimationFrame(() => self.framed = document.body.children.length)</script>\
             <body><p id=first>text</p><script>self.ready = 'yes'</script>",
        )
        .unwrap();
    wait_for(&mut page, |page| run(page, "self.ready") == "yes");
    page.run_until(Duration::from_millis(200), &mut |_| false);
    assert_eq!(run(&mut page, "[self.framed, performance.getEntriesByType('paint').length].join()"), ",0");
    // It has to be there as a whole.
    server.page.send("<p id=second>").unwrap();
    page.run_until(Duration::from_millis(200), &mut |_| false);
    assert_eq!(run(&mut page, "document.body.lastChild.id + self.framed"), "secondundefined");
    server.page.send("text</p><p>").unwrap();
    wait_for(&mut page, |page| run(page, "self.framed") == "4");
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    server.page.send("").unwrap();
}

#[test]
fn frames_do_not_wait_for_what_is_asked_for_in_the_body() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><link id=a rel=expect href='#last'><link id=b rel=expect href='' blocking=render>\
             <script>requestAnimationFrame(() => self.framed = 'yes')</script><body>text\
             <script>a.blocking = 'render'; b.href = '#last'</script>",
        )
        .unwrap();
    wait_for(&mut page, |page| run(page, "self.framed") == "yes");
    assert_eq!(run(&mut page, "document.readyState"), "loading");
    server.page.send("").unwrap();
}

#[test]
fn frames_wait_for_modules_that_ask_for_it() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><script type=module async blocking=render>import '/slow-a.js'; self.ran = 'yes'</script>\
             <script>requestAnimationFrame(() => self.framed = String(self.ran))</script><body>text",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| !matches!(run(page, "self.framed").as_str(), "" | "undefined"));
    assert_eq!(run(&mut page, "self.framed"), "yes");
}

#[test]
fn frames_do_not_wait_for_scripts_that_the_parser_goes_past() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><script async src=/slow-a.js></script><script defer src=/slow-b.js></script>\
             <script type=module src=/slow-c.js></script><script>\
             document.head.append(Object.assign(document.createElement('script'), { src: '/slow-d.js' }));\
             requestAnimationFrame(() => self.framed = performance.getEntriesByType('resource').length)\
             </script><body>text",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| !matches!(run(page, "self.framed").as_str(), "" | "undefined"));
    assert_eq!(run(&mut page, "self.framed"), "0", "something slow came first");
}

#[test]
fn frames_wait_for_the_styles_in_the_head() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><script>requestAnimationFrame(() => \
             self.framed = getComputedStyle(document.body).backgroundColor)</script>\
             <link rel=stylesheet href=/slow.css><link rel=stylesheet href=/print.css media=print>\
             <script async src=/a.js></script><body>text<link rel=stylesheet href=/b.css>",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    wait_for(&mut page, |page| run(page, "self.framed") == "rgb(0, 255, 0)");
    let list = "performance.getEntriesByType('resource').map(entry => new URL(entry.name).pathname + ' ' + \
                entry.renderBlockingStatus).sort().join()";
    let expected = "/a.js non-blocking,/b.css non-blocking,/print.css non-blocking,/slow.css blocking";
    wait_for(&mut page, |page| run(page, list) == expected);
    let paints = "performance.getEntriesByType('paint').map(entry => entry.name).sort().join()";
    wait_for(&mut page, |page| run(page, paints) == "first-contentful-paint,first-paint");
}

/// Whether a page shows a color in a corner.
fn shows(page: &mut Page, color: [u8; 3]) -> bool {
    let mut pixels = vec![0; 100 * 100 * 4];
    page.render(&mut pixels, 100, 100, 1.0);
    // The order of the channels does not matter to these.
    let last = &pixels[pixels.len() - 4..];
    last[1] == color[1] && last[0].max(last[2]) == color[0].max(color[2])
}

/// Neither the order of layers nor transitions may show that something was
/// missing, even if a script made the page work out its styles before.
#[test]
fn nobody_sees_the_styles_in_the_head_without_what_they_import() {
    let inline = format!("<style>{OUTER}</style>");
    for style in [&*inline, "<link rel=stylesheet href=/outer.css>"] {
        let server = serve("");
        let mut page = Page::new(100.0, 100.0);
        page.navigate(server.url.clone());
        let look = "(style => style.backgroundColor + style.color)(getComputedStyle(document.body))";
        let markup = format!(
            "<!doctype html><script>looks = 0; look = () => {look};\
             setInterval(() => document.body && look() && looks++, 5);\
             requestAnimationFrame(() => framed = look())</script>{style}<body><p>text</p>\
             <script>ran = look()</script>"
        );
        server.page.send(markup.leak()).unwrap();
        server.page.send("").unwrap();
        let mut has_flashed = false;
        page.run_until(Duration::from_secs(5), &mut |page| {
            has_flashed |= shows(page, [255, 0, 0]);
            shows(page, [0, 255, 0])
        });
        assert!(!has_flashed, "{style}");
        assert!(shows(&mut page, [0, 255, 0]), "{style}");
        wait_for(&mut page, |page| run(page, "document.readyState + (looks > 5)") == "completetrue");
        // Neither a frame nor a script after it came first.
        let seen = run(&mut page, "[framed, ran, look(), document.getAnimations().length].join('; ')");
        let whole = "rgb(0, 255, 0)rgb(0, 0, 255)";
        assert_eq!(seen, format!("{whole}; {whole}; {whole}; 0"), "{style}");
    }
}

/// A document in another one waits like that as well, but not for ever.
#[test]
fn nobody_sees_a_frame_without_the_styles_in_its_head() {
    let place = "f.style = 'position: fixed; inset: 0; border: 0; width: 100%; height: 100%';";
    let markup = |sheet: &str| {
        let own = "<style>body { background: red; transition: background-color 100s }</style>";
        format!("<!doctype html>{own}<link rel=stylesheet href={sheet}><body><p>text</p>").leak()
    };
    let server = serve("");
    let mut page = with_frame(&server, "/", place);
    server.page.send(markup("/slow.css")).unwrap();
    server.page.send("").unwrap();
    let mut has_flashed = false;
    page.run_until(Duration::from_secs(5), &mut |page| {
        has_flashed |= shows(page, [255, 0, 0]);
        shows(page, [0, 255, 0])
    });
    assert!(!has_flashed);
    assert!(shows(&mut page, [0, 255, 0]));
    assert_eq!(run(&mut page, "f.contentDocument.getAnimations().length"), "0");

    let server = serve("");
    let mut page = with_frame(&server, "/", place);
    server.page.send(markup("/never.css")).unwrap();
    server.page.send("").unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| shows(page, [255, 0, 0]));
    assert!(!shows(&mut page, [255, 0, 0]));
    page.run_until(Duration::from_secs(10), &mut |page| shows(page, [255, 0, 0]));
    assert!(shows(&mut page, [255, 0, 0]));
}

#[test]
fn imports_that_are_missing_hold_nothing_back() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let start = std::time::Instant::now();
    // Nobody listens there.
    let markup = "<!doctype html><style>@import url(http://127.0.0.1:1/a.css); body{background:#0f0}</style>\
                  <body><script>self.ran = 'yes'</script>";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| shows(page, [0, 255, 0]));
    wait_for(&mut page, |page| run(page, "self.ran + document.readyState") == "yescomplete");
    assert!(start.elapsed() < Duration::from_secs(4), "it waited as if the import were to come");
}

/// The document is not complete then, but there is something to look at.
#[test]
fn imports_that_never_answer_only_hold_the_page_back_for_a_while() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let markup = "<!doctype html><script>requestAnimationFrame(() => self.framed = 'yes')</script>\
                  <style>@import url(/never.css); body{background:#0f0}</style><body>text";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| shows(page, [0, 255, 0]));
    assert!(!shows(&mut page, [0, 255, 0]));
    page.run_until(Duration::from_secs(10), &mut |page| shows(page, [0, 255, 0]));
    assert!(shows(&mut page, [0, 255, 0]));
    wait_for(&mut page, |page| run(page, "self.framed") == "yes");
    assert_eq!(run(&mut page, "document.readyState"), "interactive");
}

/// The page is there already, and stays as it was apart from the rules that are.
#[test]
fn styles_of_scripts_do_not_hold_the_page_back() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let markup = "<!doctype html><script>requestAnimationFrame(() => \
                  self.framed = getComputedStyle(document.body).backgroundColor);\
                  const style = document.createElement('style');\
                  style.textContent = '@layer own, theme; @import url(/slow.css) layer(theme);\
                  @layer own { body { background: blue } }'; document.head.append(style)</script><body>text";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "self.framed") == "rgb(0, 0, 255)");
    wait_for(&mut page, |page| shows(page, [0, 255, 0]));
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
}

#[test]
fn preloads_do_not_delay_the_page() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let markup = "<!doctype html><script>const log = []; onload = () => log.push('page')</script>\
                  <link rel=preload as=script href=slow.js onload=\"log.push('preload')\">";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "page");
    wait_for(&mut page, |page| run(page, "log.join()") == "page,preload");
}

/// Loads a page whose style sheet must not hold up what it shows, and applies
/// once its `load` event fires, which has to happen this many times.
fn load_style_later(link: &'static str, loads: &str) {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server.page.send("<!doctype html><script>let loads = 0</script>").unwrap();
    server.page.send(link).unwrap();
    server.page.send("<p>text</p><script>const ran = true</script>").unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| {
        let mut pixels = vec![0; 100 * 100 * 4];
        page.render(&mut pixels, 100, 100, 1.0) && pixels.chunks(4).any(|pixel| pixel[..3] == [0; 3])
    });
    let color = "getComputedStyle(document.body).backgroundColor";
    // The script may wait until this was seen, but not for the style sheet.
    wait_for(&mut page, |page| run(page, "typeof ran") == "boolean");
    assert_eq!(run(&mut page, &format!("{color} + loads")), "rgba(0, 0, 0, 0)0", "{link}");
    wait_for(&mut page, |page| run(page, color) == "rgb(0, 255, 0)");
    wait_for(&mut page, |page| run(page, "document.readyState") == "complete");
    // Nor does it start all over again.
    page.run_until(Duration::from_millis(300), &mut |_| false);
    assert_eq!(run(&mut page, "loads"), loads, "{link}");
    assert_eq!(server.seen.lock().unwrap().as_slice(), ["/", "/slow.css"], "{link}");
}

#[test]
fn preloaded_styles_apply_once_they_are_style_sheets() {
    load_style_later(
        "<link rel=preload as=style href=slow.css onload=\"loads++; this.onload=null; this.rel='stylesheet'\">",
        "1",
    );
    // The style sheet has an event of its own.
    load_style_later(
        "<link rel=preload as=style href=slow.css onload=\"loads++; this.rel='stylesheet'\">",
        "2",
    );
}

#[test]
fn styles_for_print_apply_once_they_are_for_all() {
    load_style_later(
        "<link rel=stylesheet href=slow.css media=print onload=\"loads++; this.media='all'\">",
        "1",
    );
}

#[test]
fn preloads_do_not_get_data_into_a_sandbox() {
    let read = |headers: &'static str| {
        let server = serve(headers);
        let mut page = Page::new(100.0, 100.0);
        page.navigate(server.url.clone());
        server
            .page
            .send("<!doctype html><link rel=preload as=fetch crossorigin href=/data><link rel=preload as=fetch crossorigin=use-credentials href=/more>")
            .unwrap();
        for path in ["/data", "/more"] {
            for _ in 0..100 {
                if server.has_seen(path) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let script = "<script>let read = []; const get = (path, options) => fetch(path, options)\
                      .then(answer => answer.text()).then(() => read.push('read'), () => read.push('failed'));\
                      get('/data'); get('/more', { credentials: 'include' })</script>";
        server.page.send(script).unwrap();
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "read.length") == "2");
        run(&mut page, "read.join()")
    };
    assert_eq!(read(""), "read,read");
    assert_eq!(read("Content-Security-Policy: sandbox allow-scripts\r\n"), "failed,failed");
}

#[test]
fn scripts_that_can_wait_let_the_page_show_first() {
    for script in [
        "<script defer src=a.js></script>",
        "<script type=module src=a.js></script>",
        "<script async src=a.js></script>",
        "<script src=a.js></script>",
        "<script>var ran = 1</script>",
    ] {
        let server = serve("");
        let mut page = Page::new(100.0, 100.0);
        let draw = |page: &mut Page| {
            let mut pixels = vec![0; 100 * 100 * 4];
            page.render(&mut pixels, 100, 100, 1.0);
            pixels.chunks(4).any(|pixel| pixel[..3] == [0; 3])
        };
        draw(&mut page);
        page.navigate(server.url.clone());
        server.page.send("<!doctype html><link rel=stylesheet href=a.css><p>text</p>").unwrap();
        server.page.send(script).unwrap();
        // All of it is there before the page gets to run.
        while !server.has_seen(if script.contains("src") { "/a.js" } else { "/a.css" }) {
            std::thread::sleep(Duration::from_millis(5));
        }
        server.page.send("").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        // The style sheet and the script arrive while the page is busy.
        page.poll();
        std::thread::sleep(Duration::from_millis(100));
        let mut had_run = None;
        page.run_until(Duration::from_secs(5), &mut |page| {
            let has_run = run(page, "self.ran") == "1";
            if had_run.is_none() && draw(page) {
                had_run = Some(has_run);
            }
            has_run
        });
        assert_eq!((had_run, run(&mut page, "self.ran").as_str()), (Some(false), "1"), "{script}");
    }
}

#[test]
fn what_other_pages_need_is_only_kept_for_them() {
    let server = serve("Content-Security-Policy: default-src 'none'; script-src 'self' 'unsafe-inline'\r\n");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    server
        .page
        .send(
            "<!doctype html><script>const log = [];\
             document.addEventListener('securitypolicyviolation', e => log.push(e.effectiveDirective))</script>\
             <link rel=prefetch href=/next.js onload=\"log.push('there')\">\
             <link rel=prefetch href=http://far.localhost/x.js onerror=\"log.push('blocked')\">",
        )
        .unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.sort().join()") == "blocked,default-src,there");
    assert!(server.has_seen("/next.js"));
}

#[test]
fn modules_only_wait_for_what_they_import() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    let markup = "<!doctype html><script>const log = []; onload = () => log.push('page')</script>\
                  <script type=module>import('/slow.js').then(() => log.push('slow'))</script>\
                  <script type=module>import '/a.js'; log.push('a')</script>";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "a,page");
    wait_for(&mut page, |page| run(page, "log.join()") == "a,page,slow");
}

#[test]
fn a_page_is_complete_once_its_modules_ran() {
    let server = serve("");
    let mut page = Page::new(100.0, 100.0);
    page.navigate(server.url.clone());
    // These have the same address, that of the page.
    let markup = "<!doctype html><script>const log = []; onload = () => log.push('page')</script>\
                  <script type=module async>import '/slow.js'; log.push('slow')</script>\
                  <script type=module async>import '/a.js'; log.push('a')</script>";
    server.page.send(markup).unwrap();
    server.page.send("").unwrap();
    wait_for(&mut page, |page| run(page, "log.join()") == "a,slow,page");
}

#[test]
fn idle_time_ends() {
    let mut page = Page::new(100.0, 100.0);
    let script = "requestIdleCallback(deadline => {
        const start = performance.now(), first = deadline.timeRemaining();
        while (deadline.timeRemaining() > 0);
        document.title = first > 0 && first <= 50 && performance.now() - start < 1000 && !deadline.didTimeout;
    })";
    page.load_html(&format!("<script>{script}</script>"), None);
    wait_for(&mut page, |page| page.title() == "true");
}

#[test]
fn images_keep_what_they_chose_when_addresses_become_relative_to_something_else() {
    let changes = [
        ("", "history.pushState(1, '', '/b/page')"),
        ("<base href='/a/'>", "document.querySelector('base').href = '/b/'"),
        ("<base href='/a/'>", "document.querySelector('base').remove(); history.pushState(1, '', '/b/')"),
        ("", "document.head.innerHTML = '<base href=/b/>'"),
    ];
    for (head, change) in changes {
        let server = serve("");
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<!doctype html><head>{head}</head><img id=near src=one><img id=set srcset='two 1x'>
             <div style='height:5000px'></div><img id=far src=three loading=lazy>
             <script>let failed = []; for (const i of document.images) i.onerror = () => failed.push(i.id)</script>"
        );
        page.load_html(&html, Some(server.url.join("a/page").unwrap()));
        wait_for(&mut page, |page| run(page, "failed.length") == "2");
        run(&mut page, change);
        page.wait();
        page.scroll_to(4500.0);
        wait_for(&mut page, |page| run(page, "failed.join()").ends_with("far"));
        let addresses = "[...document.images].map(i => new URL(i.currentSrc).pathname).join()";
        assert_eq!(run(&mut page, addresses), "/a/one,/a/two,/a/three", "{change}");
        // Each was asked for once, where it was meant to be.
        let is_picture = |path: &&String| path.starts_with("/a/") || path.starts_with("/b/");
        let mut seen: Vec<_> = server.seen.lock().unwrap().iter().filter(is_picture).cloned().collect();
        seen.sort();
        assert_eq!(seen, ["/a/one", "/a/three", "/a/two"], "{change}");
        // Asking again uses the new addresses, as does `src`.
        assert_eq!(run(&mut page, "new URL(near.src).pathname"), "/b/one", "{change}");
        run(&mut page, "near.src = 'one'");
        wait_for(&mut page, |_| server.has_seen("/b/one"));
        assert_eq!(run(&mut page, addresses), "/b/one,/a/two,/a/three", "{change}");
    }
}

#[test]
fn images_still_show_after_the_page_gets_another_address() {
    for source in ["src=photo", "srcset='photo 1x'"] {
        let server = serve_as("image/gif", "");
        let markup = format!("<style>body{{margin:0}} img{{display:block}}</style><img id=photo {source}>");
        let mut page = responsive_page(&server, &markup);
        wait_for(&mut page, |_| server.has_seen("/photo"));
        server.page.send(GIF_SCREEN).unwrap();
        wait_for(&mut page, |page| run(page, "photo.naturalWidth") == "40");
        // The rest of it is still to come.
        run(&mut page, "history.pushState(1, '', '/b/page')");
        server.page.send("").unwrap();
        wait_for(&mut page, |page| run(page, "log.join()") == "load:40");
        for change in ["history.pushState(2, '', '/c/page')", "history.replaceState(3, '', '/d/page')"] {
            run(&mut page, change);
            page.wait();
            let state =
                "[photo.complete, photo.naturalWidth, new URL(photo.currentSrc).pathname, log].join()";
            assert_eq!(run(&mut page, state), "true,40,/photo,load:40", "{source}: {change}");
            let mut pixels = vec![255; 200 * 100 * 4];
            assert!(page.render(&mut pixels, 200, 100, 1.0));
            assert_eq!(pixels[..4], [0, 0, 0, 255], "{source}: {change}");
        }
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen.iter().filter(|path| path.ends_with("photo")).count(), 1, "{source}");
    }
}
