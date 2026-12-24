//! `WebSocket`, with everything that a browser session has.

use spook_engine::{Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Starts a server that sets a cookie and refuses to open sockets. Returns its
/// address and the cookies of all requests for one.
fn serve() -> (Url, Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (sender, seen) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let Some(first) = lines.next() else { continue };
            let headers: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let path = first.split(' ').nth(1).unwrap().to_owned();
            let body = "const socket = new WebSocket(`ws://${location.host}/worker-socket`)";
            let (kind, body) = match path.as_str() {
                "/empty" => ("text/html", ""),
                "/worker.js" => ("text/javascript", body),
                _ => (
                    "text/html",
                    "<script>new WebSocket(`ws://${location.host}/page-socket`); new Worker('/worker.js')</script>",
                ),
            };
            let status = if path.ends_with("socket") {
                let cookie = headers.iter().find_map(|line| line.strip_prefix("Cookie: "));
                sender.send((path, cookie.unwrap_or_default().to_owned())).unwrap();
                "403 No"
            } else {
                "200 OK"
            };
            let length = body.len();
            _ = write!(
                &stream,
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nSet-Cookie: login=me; HttpOnly\r\n\
                 Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    (url, seen)
}

#[test]
fn sockets_of_pages_and_workers_send_cookies() {
    let (url, seen) = serve();
    let mut page = Page::new(100.0, 100.0);
    page.navigate(url);
    let mut all = Vec::new();
    page.run_until(Duration::from_secs(20), &mut |_| {
        all.extend(seen.try_iter());
        all.len() == 2
    });
    all.sort();
    let expected = ["/page-socket", "/worker-socket"].map(|path| (path.to_owned(), "login=me".to_owned()));
    assert_eq!(all, expected);
}

#[test]
fn streams_of_sockets_say_what_went_wrong() {
    let (url, _seen) = serve();
    let mut page = Page::new(100.0, 100.0);
    page.navigate(url.join("empty").unwrap());
    let is_there =
        &mut |page: &mut Page| page.evaluate("location.pathname").is_ok_and(|path| path == "/empty");
    page.run_until(Duration::from_secs(20), is_there);
    let script = "
        self.log = [];
        const stream = new WebSocketStream(`ws://${location.host}/refused-socket`);
        for (const name of ['opened', 'closed']) {
            stream[name].catch((error) => log.push(`${name}: ${error.constructor.name}`));
        }
        const controller = new AbortController();
        const stopped = new WebSocketStream(`ws://${location.host}/socket`, { signal: controller.signal });
        stopped.closed.catch((error) => log.push(`stopped: ${error}`));
        controller.abort('enough');
        const error = new WebSocketError('gone', { reason: 'late' });
        log.push([error instanceof DOMException, error.name, error.closeCode, error.reason].join());
        for (const options of [{ closeCode: 1001 }, { reason: 'x'.repeat(124) }]) {
            try {
                stream.close(options);
            } catch (error) {
                log.push(error.name);
            }
        }
        ''";
    page.evaluate(script).unwrap();
    page.run_until(Duration::from_secs(20), &mut |page| page.evaluate("log.length").unwrap() == "6");
    assert_eq!(
        page.evaluate("log.sort().join('; ')").unwrap(),
        "InvalidAccessError; SyntaxError; closed: WebSocketError; opened: WebSocketError; stopped: enough; \
         true,WebSocketError,1000,late"
    );
}
