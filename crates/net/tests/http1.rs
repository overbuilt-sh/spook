//! Loading from a server that only knows HTTP/1.1.

use spook_net::policies::{Destination, Space};
use spook_net::{
    Client, Contents, ContentsBuilder, Credentials, Event, Files, Redirect, Request, Response, StartsAgain,
    Url,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Counts what a server sees.
#[derive(Default)]
struct Seen {
    connections: AtomicUsize,
    /// The first line and the headers of each request.
    requests: Mutex<Vec<String>>,
}

/// Starts a server. `answer` gets each request, and how many came before it on
/// its connection. It closes the connection by returning false.
fn serve(answer: impl Fn(&str, usize, &mut TcpStream) -> bool + Send + Sync + 'static) -> (Url, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (seen, answer) = (Arc::new(Seen::default()), Arc::new(answer));
    let noted = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            noted.connections.fetch_add(1, Ordering::SeqCst);
            let (noted, answer) = (noted.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.unwrap());
                for count in 0.. {
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        if reader.read_line(&mut head).unwrap_or(0) == 0 {
                            return;
                        }
                    }
                    noted.requests.lock().unwrap().push(head.clone());
                    if !answer(&head, count, reader.get_mut()) {
                        return;
                    }
                }
            });
        }
    });
    (url, seen)
}

fn send(stream: &mut TcpStream, text: &str) -> bool {
    stream.write_all(text.as_bytes()).is_ok()
}

const CHALLENGE: &str = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"a\"\r\n\
    Set-Cookie: asked=1\r\nContent-Length: 2\r\n\r\nno";
const HELLO: &str = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";

fn get(client: &Client, url: &Url) -> Response {
    client.fetch(&Request::get(url.clone(), None)).unwrap()
}

#[test]
fn connections_are_used_again() {
    let (url, seen) = serve(|_, _, stream| send(stream, HELLO));
    let client = Client::default();
    for _ in 0..5 {
        assert_eq!(get(&client, &url).body, b"hello");
        // It goes back a moment after the answer is complete.
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(seen.connections.load(Ordering::SeqCst), 1);
    // Others know nothing of it.
    get(&Client::default(), &url);
    assert_eq!(seen.connections.load(Ordering::SeqCst), 2);
}

#[test]
fn requests_with_and_without_credentials_are_apart() {
    let (url, seen) = serve(|_, _, stream| send(stream, HELLO));
    let client = Client::default();
    get(&client, &url);
    std::thread::sleep(Duration::from_millis(20));
    let plain = Request { credentials: Credentials::Omit, ..Request::get(url.clone(), None) };
    client.fetch(&plain).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    // And so are those of another site.
    client.fetch(&Request::get(url, Url::parse("http://other.example/").unwrap())).unwrap();
    assert_eq!(seen.connections.load(Ordering::SeqCst), 3);
}

#[test]
fn a_server_gets_six_connections_at_most() {
    let (url, seen) = serve(|_, _, stream| {
        std::thread::sleep(Duration::from_millis(50));
        send(stream, HELLO)
    });
    let client = Client::default();
    std::thread::scope(|scope| {
        for _ in 0..20 {
            scope.spawn(|| assert_eq!(get(&client, &url).body, b"hello"));
        }
    });
    assert_eq!(seen.connections.load(Ordering::SeqCst), 6);
    assert_eq!(seen.requests.lock().unwrap().len(), 20);
}

#[test]
fn a_connection_that_is_gone_is_replaced() {
    // Takes the second request of each connection, but does not answer.
    let (url, seen) = serve(|_, count, stream| count == 0 && send(stream, HELLO));
    let client = Client::default();
    get(&client, &url);
    std::thread::sleep(Duration::from_millis(20));
    get(&client, &url);
    assert_eq!(seen.requests.lock().unwrap().len(), 3);
    // Also if it is not harmless, as others do, but only once per connection.
    std::thread::sleep(Duration::from_millis(20));
    let post = Request { method: "POST".into(), ..Request::get(url, None) };
    assert_eq!(client.fetch(&post).unwrap().body, b"hello");
    assert_eq!(seen.requests.lock().unwrap().len(), 5);
}

#[test]
fn a_connection_may_end_right_after_an_answer() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let server = std::thread::spawn(move || {
        // Each connection answers once, though it seems to stay.
        for (end, body) in [("\r\n\r\n", "one"), ("data", "two")] {
            let (mut stream, _) = listener.accept().unwrap();
            // Closing with something unread would take the answer away too.
            let mut got = Vec::new();
            while !got.ends_with(end.as_bytes()) {
                let mut byte = [0];
                match stream.read(&mut byte).unwrap() {
                    // Another connection was faster, so nobody needs this one.
                    0 if got.is_empty() => stream = listener.accept().unwrap().0,
                    0 => panic!("the request ends too early"),
                    _ => got.push(byte[0]),
                }
            }
            send(&mut stream, &format!("HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{body}"));
        }
    });
    let client = Client::default();
    assert_eq!(get(&client, &url).body, b"one");
    let post =
        Request { method: "POST".into(), body: Some(b"data".to_vec().into()), ..Request::get(url, None) };
    assert_eq!(client.fetch(&post).unwrap().body, b"two");
    server.join().unwrap();
}

#[test]
fn servers_may_close_every_connection_after_an_answer() {
    let (url, _) = serve(|_, _, stream| {
        send(stream, HELLO);
        // Long enough for the next request to be on its way.
        std::thread::sleep(Duration::from_millis(5));
        false
    });
    let client = Client::default();
    let (sender, answers) = channel();
    // More than there are connections, so that these are used again at once.
    let loading: Vec<_> = (0..200)
        .map(|_| {
            let sender = sender.clone();
            client.load(Request::get(url.clone(), None), move |answer| sender.send(answer).unwrap())
        })
        .collect();
    for _ in &loading {
        assert_eq!(answers.recv().unwrap().unwrap().body, b"hello");
    }
}

#[test]
fn a_new_connection_that_closes_fails_what_is_not_harmless() {
    let (url, seen) = serve(|_, _, _| false);
    let post = Request { method: "POST".into(), ..Request::get(url, None) };
    assert!(Client::default().fetch(&post).is_err());
    assert_eq!(seen.requests.lock().unwrap().len(), 1);
}

#[test]
fn misdirected_requests_get_another_connection_once() {
    const MISDIRECTED: &str = "HTTP/1.1 421 Misdirected Request\r\nContent-Length: 2\r\n\r\nno";
    let (url, seen) = serve(|_, _, stream| send(stream, MISDIRECTED));
    let post =
        Request { method: "POST".into(), body: Some(b"text".to_vec().into()), ..Request::get(url, None) };
    let answer = Client::default().fetch(&post).unwrap();
    assert_eq!((answer.status, &answer.body[..]), (421, &b"no"[..]));
    assert_eq!(seen.connections.load(Ordering::SeqCst), 2);
    let requests = seen.requests.lock().unwrap();
    assert_eq!(requests.iter().filter(|head| head.starts_with("POST ")).count(), 2);
}

#[test]
fn passwords_in_addresses_are_sent_with_credentials_only_and_once_the_server_asks() {
    let (mut url, seen) = serve(|head, _, stream| {
        let is_known = head.to_ascii_lowercase().contains("authorization: ");
        send(stream, if is_known || head.starts_with("GET /open ") { HELLO } else { CHALLENGE })
    });
    url.set_username("us er").unwrap();
    url.set_password(Some("pass")).unwrap();
    let client = Client::default();
    let mut request = Request::get(url, None);
    // Nobody asks here, so nobody is told, and nothing is remembered.
    request.url.set_path("/open");
    assert_eq!(client.fetch(&request).unwrap().status, 200);
    request.url.set_path("/");
    assert_eq!(client.fetch(&request).unwrap().status, 200);
    // The server took it, so it is sent at once.
    assert_eq!(client.fetch(&request).unwrap().status, 200);
    request.credentials = spook_net::Credentials::Omit;
    assert_eq!(client.fetch(&request).unwrap().status, 401);
    let requests = seen.requests.lock().unwrap();
    let requests: Vec<_> = requests.iter().map(|head| head.to_ascii_lowercase()).collect();
    let login = "authorization: basic dxmgzxi6cgfzcw==";
    let told: Vec<_> = requests.iter().map(|head| head.contains(login)).collect();
    assert_eq!(told, [false, false, true, true, false]);
    assert!(!requests[4].contains("authorization"));
}

#[test]
fn unusual_answers_are_understood() {
    let (url, _) = serve(|head, _, stream| {
        let path = head.split(' ').nth(1).unwrap();
        let text = match path {
            "/reason" => "HTTP/1.1 404 Nothing here\r\nContent-Length: 0\r\n\r\n",
            "/open-end" => "HTTP/1.0 200 OK\r\n\r\nuntil the end",
            "/chunks" => {
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"
            }
            "/short" => "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
            _ => "HTTP/1.1 302 Found\r\nLocation: /chunks\r\nContent-Length: 0\r\n\r\n",
        };
        send(stream, text) && !matches!(path, "/open-end" | "/short")
    });
    let client = Client::default();
    let missing = get(&client, &url.join("/reason").unwrap());
    assert_eq!((missing.status, missing.status_text.as_str()), (404, "Nothing here"));
    assert_eq!(get(&client, &url.join("/open-end").unwrap()).body, b"until the end");
    let moved = get(&client, &url.join("/moved").unwrap());
    assert_eq!((moved.body.as_slice(), moved.url.path(), moved.redirected), (&b"abcde"[..], "/chunks", true));
    assert!(client.fetch(&Request::get(url.join("/short").unwrap(), None)).is_err());
}

#[test]
fn requests_are_complete() {
    let (url, seen) = serve(|_, _, stream| send(stream, HELLO));
    let client = Client::default();
    let mut post = Request { method: "POST".into(), ..Request::get(url.join("/a?b=`").unwrap(), None) };
    client.fetch(&post).unwrap();
    post.body = Some(b"text".to_vec().into());
    post.headers.push(("X-Own".into(), "caf\u{e9}".into()));
    // The body would be read as the next request.
    let _ = client.fetch(&post);
    let requests = seen.requests.lock().unwrap();
    let has = |at: usize, line: &str| requests[at].lines().any(|l| l.eq_ignore_ascii_case(line));
    assert!(requests[0].starts_with("POST /a?b=%60 HTTP/1.1\r\n"));
    assert!(has(0, "Content-Length: 0") && has(0, &format!("Host: 127.0.0.1:{}", url.port().unwrap())));
}

#[test]
fn a_body_comes_in_pieces() {
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let (url, _) = serve(move |_, _, stream| {
        send(stream, "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nfirst");
        wait.lock().unwrap().recv().unwrap();
        send(stream, "later")
    });
    let client = Client::default();
    let (tell, events) = channel();
    let loading = client.start(Request::get(url, None), move |event| _ = tell.send(event));
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Start(response) if response.status == 200));
    assert!(matches!(next(), Event::Data(bytes) if &bytes[..] == b"first"));
    go.send(()).unwrap();
    assert!(matches!(next(), Event::Data(bytes) if &bytes[..] == b"later"));
    assert!(matches!(next(), Event::End(Ok(()))));
    drop(loading);
}

#[test]
fn dropping_stops_the_server() {
    let (stopped, wait) = channel();
    let stopped = Mutex::new(stopped);
    let (url, _) = serve(move |_, _, stream| {
        send(stream, "HTTP/1.1 200 OK\r\n\r\n");
        while send(stream, &"x".repeat(10_000)) {
            std::thread::sleep(Duration::from_millis(1));
        }
        stopped.lock().unwrap().send(()).unwrap();
        false
    });
    let client = Client::default();
    let (tell, events) = channel();
    let loading = client.start(Request::get(url, None), move |event| _ = tell.send(event));
    events.recv_timeout(Duration::from_secs(5)).unwrap();
    drop(loading);
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
}

#[test]
fn redirects_leave_connections_usable() {
    let (url, seen) = serve(|head, _, stream| {
        let moved = "HTTP/1.1 302 Found\r\nLocation: /there\r\nContent-Length: 5\r\n\r\nmoved";
        send(stream, if head.starts_with("GET / ") { moved } else { HELLO })
    });
    let client = Client::default();
    for _ in 0..3 {
        get(&client, &url);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(seen.connections.load(Ordering::SeqCst) <= 2);
    assert_eq!(seen.requests.lock().unwrap().len(), 6);
}

#[test]
fn what_follows_an_answer_without_content_is_not_the_next_one() {
    let (url, seen) = serve(|head, _, stream| {
        if !head.contains(" /empty ") {
            return send(stream, HELLO);
        }
        let more = if head.starts_with("POST ") { "Content-Length: 5\r\n" } else { "" };
        send(stream, &format!("HTTP/1.1 204 No Content\r\n{more}\r\n"));
        // It comes late, so nobody can see it before the next request.
        std::thread::sleep(Duration::from_millis(50));
        more.is_empty() || send(stream, "hello")
    });
    let client = Client::default();
    let connections = |method: &str| {
        let empty = Request { method: method.into(), ..Request::get(url.join("/empty").unwrap(), None) };
        assert_eq!(client.fetch(&empty).unwrap().status, 204);
        // Only then is the connection free again.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(get(&client, &url).body, b"hello");
        seen.connections.load(Ordering::SeqCst)
    };
    // Without a body, the connection is as good as before.
    assert_eq!(connections("GET"), 1);
    assert_eq!(connections("POST"), 2);
}

#[test]
fn reports_get_to_other_origins_but_are_not_redirected() {
    let (url, seen) = serve(|head, _, stream| {
        let moved = "HTTP/1.1 302 Found\r\nLocation: /there\r\nContent-Length: 0\r\n\r\n";
        send(stream, if head.contains(" /moved ") { moved } else { HELLO })
    });
    let client = Client::default();
    let ask = |path: &str, destination| {
        let page = Url::parse("http://other.example/").unwrap();
        let request =
            Request { destination, redirect: Redirect::Error, ..Request::get(url.join(path).unwrap(), page) };
        let is_fine = client.fetch(&request).is_ok();
        (is_fine, std::mem::take(&mut *seen.requests.lock().unwrap()).len())
    };
    assert_eq!(ask("/", Destination::Report), (true, 1));
    assert_eq!(ask("/moved", Destination::Report), (false, 1));
    // Pages would get to know that something else redirects.
    assert_eq!(ask("/", Destination::Image), (false, 0));
}

#[test]
fn files_can_be_larger_than_other_answers() {
    const SIZE: usize = (32 << 20) + 10;
    let (url, _) = serve(|_, _, stream| {
        let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\n\r\n").into_bytes();
        answer.resize(answer.len() + SIZE, 7);
        // Whoever does not want all of it hangs up.
        stream.write_all(&answer).is_ok()
    });
    let client = Client::default();
    assert!(client.fetch(&Request::get(url.clone(), None)).is_err());
    // Films are for those who take them in pieces.
    let film = Request { destination: Destination::Video, ..Request::get(url.clone(), None) };
    assert!(client.fetch(&film).is_err());
    let (sender, events) = channel();
    let loading = client.start(film, move |event| sender.send(event).unwrap());
    let mut size = 0;
    loop {
        match events.recv().unwrap() {
            Event::Sent(_) | Event::Start(_) => {}
            Event::Data(bytes) => size += bytes.len(),
            Event::End(result) => break result.unwrap(),
        }
    }
    assert_eq!(size, SIZE);
    drop(loading);
    let request = Request { files: Files::Always, ..Request::get(url, None) };
    let response = client.fetch(&request).unwrap();
    assert!(response.body.is_empty());
    let mut body = response.rest.as_ref().unwrap().take().unwrap();
    assert_eq!(std::io::copy(&mut body, &mut std::io::sink()).unwrap(), SIZE as u64);
    assert!(response.rest.unwrap().take().is_none());
    // The same if the rest comes in pieces.
    let (sender, events) = channel();
    let _loading = client.start(request, move |event| sender.send(event).unwrap());
    let Ok(Event::Start(response)) = events.recv() else { panic!("there is an answer") };
    let mut body = response.rest.unwrap().take().unwrap();
    assert_eq!(std::io::copy(&mut body, &mut std::io::sink()).unwrap(), SIZE as u64);
}

#[test]
fn whoever_watches_hears_how_much_was_sent() {
    // More than fits on the way to a server that does not read.
    const SIZE: usize = 32 << 20;
    let (url, _) = serve(|_, _, stream| {
        std::thread::sleep(Duration::from_millis(300));
        // Some of it may have been read with the headers.
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        while stream.read(&mut [0; 1 << 16]).is_ok_and(|count| count > 0) {}
        send(stream, HELLO);
        false
    });
    let client = Client::default();
    let post =
        Request { method: "POST".into(), body: Some(vec![b'a'; SIZE].into()), ..Request::get(url, None) };
    for asks_first in [true, false] {
        let (sender, events) = channel();
        let request = Request { asks_first, ..post.clone() };
        let _loading = client.start(request, move |event| _ = sender.send(event));
        let mut counts = Vec::new();
        while let Event::Sent(count) = events.recv().unwrap() {
            counts.push(count);
        }
        if asks_first {
            assert!(counts.len() > 1 && counts.is_sorted_by(|a, b| a < b), "{counts:?}");
            assert_eq!(counts.last(), Some(&SIZE));
        } else {
            assert_eq!(counts, []);
        }
        assert!(matches!(events.recv().unwrap(), Event::Data(_)));
    }
}

#[test]
fn files_are_sent_from_the_disk() {
    const SIZE: usize = 1_000_000;
    let (url, seen) = serve(|head, _, stream| {
        let length = head
            .lines()
            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ")?.parse().ok());
        // Bytes that came with the headers are in another buffer.
        let mut left: usize = length.unwrap();
        let mut sum = 0;
        let mut bytes = [0; 1 << 16];
        stream.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        while let Ok(count @ 1..) = stream.read(&mut bytes) {
            left = left.saturating_sub(count);
            sum += bytes[..count].iter().filter(|byte| **byte == b'z').count();
        }
        let body = format!("{} {sum}", left < 1 << 16);
        send(stream, &format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()))
    });
    let path = std::env::temp_dir().join(format!("spook-sent-{}", std::process::id()));
    let mut bytes = vec![b'a'; SIZE];
    bytes[SIZE - 3..].fill(b'z');
    std::fs::write(&path, &bytes).unwrap();
    let file = Contents::file(path.clone(), &std::fs::metadata(&path).unwrap());
    let mut body = ContentsBuilder::default();
    body.add(&file.slice(0..SIZE - 1));
    body.bytes().extend(b"--end");
    let post = Request { method: "POST".into(), body: Some(body.finish()), ..Request::get(url, None) };
    let client = Client::default();
    assert_eq!(client.fetch(&post).unwrap().body, b"true 2");
    let head = std::mem::take(&mut *seen.requests.lock().unwrap()).remove(0).to_ascii_lowercase();
    assert!(head.contains(&format!("content-length: {}\r\n", SIZE + 4)), "{head}");
    // Nothing is sent as if it was the file that the user chose.
    std::fs::write(&path, b"something else").unwrap();
    assert!(client.fetch(&post).is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(client.fetch(&post).is_err());
}

#[test]
fn files_go_on_where_the_connection_was_lost_or_start_again() {
    const NEW: &str = "HTTP/1.1 200 OK\r\nContent-Length: 12\r\n\r\nanother file";
    // Another site, which has the same name for something else.
    let (other, _) = serve(|head, _, stream| {
        if !head.to_ascii_lowercase().contains("range: ") {
            return send(stream, NEW);
        }
        let head = "Content-Length: 6\r\nETag: \"a\"\r\nContent-Range: bytes 4-9/10";
        send(stream, &format!("HTTP/1.1 206 Partial Content\r\n{head}\r\n\r\n theft"))
    });
    let begun = std::sync::Mutex::new(std::collections::HashSet::new());
    let (url, seen) = serve(move |head, _, stream| {
        let head = head.to_ascii_lowercase();
        let path = head.split(' ').nth(1).unwrap().to_owned();
        let part = |range: &str, rest: &str| {
            format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {range}/10\r\n{rest}")
        };
        let chunked = "ETag: \"a\"\r\nTransfer-Encoding: chunked\r\n\r\n";
        let is_first = begun.lock().unwrap().insert(path.clone());
        if !head.contains("range: bytes=") {
            // The rest never comes.
            let sign = match &*path {
                "/weak" => "ETag: W/\"a\"\r\n",
                "/unnamed" | "/cut" => "",
                "/dated" | "/undated" => {
                    "Date: Wed, 02 Jan 2030 00:00:00 GMT\r\nLast-Modified: Tue, 01 Jan 2030 00:00:00 GMT\r\n"
                }
                _ => "ETag: \"a\"\r\n",
            };
            match is_first || path == "/cut" {
                true => send(stream, &format!("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n{sign}\r\nhalf")),
                false if path == "/mirror" => send(
                    stream,
                    &format!("HTTP/1.1 302 Found\r\nLocation: {other}\r\nContent-Length: 0\r\n\r\n"),
                ),
                false => send(stream, NEW),
            };
            return false;
        }
        let version = if path.ends_with("dated") { "tue, 01 jan 2030 00:00:00 gmt" } else { "\"a\"" };
        assert!(head.contains(&format!("if-range: {version}\r\n")), "{head}");
        let answer = match (&*path, head.contains("bytes=4-")) {
            ("/changed", _) => NEW.to_owned(),
            ("/login", _) => {
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\n\r\nlogin".to_owned()
            }
            ("/moved" | "/mirror", _) => {
                format!("HTTP/1.1 302 Found\r\nLocation: {other}\r\nContent-Length: 0\r\n\r\n")
            }
            ("/other", _) => part("3-9", "ETag: \"a\"\r\nContent-Length: 7\r\n\r\n a file"),
            ("/nameless" | "/undated", _) => part("4-9", "Content-Length: 6\r\n\r\n a fil"),
            ("/dated", _) => {
                part("4-9", "Last-Modified: Tue, 01 Jan 2030 00:00:00 GMT\r\nContent-Length: 6\r\n\r\n a fil")
            }
            // These do not say how long they are.
            ("/early", true) => part("4-9", &format!("{chunked}3\r\n a \r\n0\r\n\r\n")),
            ("/long", _) => part("4-9", &format!("{chunked}8\r\n a file!\r\n0\r\n\r\n")),
            // This gets lost as well.
            (_, true) => part("4-9", "ETag: \"a\"\r\nContent-Length: 6\r\n\r\n a "),
            (_, false) => part("7-9", "ETag: \"a\"\r\nContent-Length: 3\r\n\r\nfil"),
        };
        send(stream, &answer);
        false
    });
    let client = Client::default();
    // Whether that worked, what is there then, and how many requests and starts it took.
    let save = |path: &str| {
        let request = Request { files: Files::Always, ..Request::get(url.join(path).unwrap(), None) };
        let mut body = client.fetch(&request).unwrap().rest.unwrap().take().unwrap();
        let (mut file, mut starts) = (Vec::new(), 1);
        let is_whole = loop {
            match body.read_to_end(&mut file) {
                Err(error) if error.get_ref().is_some_and(|error| error.is::<StartsAgain>()) => {
                    file.clear();
                    starts += 1;
                }
                result => break result.is_ok(),
            }
        };
        let requests = std::mem::take(&mut *seen.requests.lock().unwrap()).len();
        (is_whole, String::from_utf8(file).unwrap(), requests, starts)
    };
    for (path, requests) in [("file", 3), ("early", 3), ("dated", 2)] {
        assert_eq!(save(path), (true, "half a fil".to_owned(), requests, 1), "{path}");
    }
    // Nothing is mixed where nobody knows whether it is the same file.
    for (path, requests) in [
        ("changed", 2),
        ("weak", 2),
        ("unnamed", 2),
        ("login", 3),
        ("moved", 3),
        ("mirror", 3),
        ("other", 3),
        ("nameless", 3),
        ("undated", 3),
        ("long", 3),
    ] {
        assert_eq!(save(path), (true, "another file".to_owned(), requests, 2), "{path}");
    }
    // This never ends any better.
    assert_eq!(save("cut"), (false, "half".to_owned(), 7, 7));
}

#[test]
fn whoever_saves_a_file_can_stop_while_the_server_sends_nothing() {
    let (url, _) = serve(|head, _, stream| {
        if !head.starts_with("GET /file") {
            return send(stream, HELLO);
        }
        send(stream, "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf");
        // This is there until the other side hangs up.
        stream.read(&mut [0]).is_err()
    });
    let client = Client::default();
    // As many as there can be connections to a server.
    let files: Vec<_> = (0..6)
        .map(|n| {
            let url = url.join(&format!("file{n}")).unwrap();
            let request = Request { files: Files::Always, ..Request::get(url, None) };
            client.fetch(&request).unwrap().rest.unwrap().take().unwrap()
        })
        .collect();
    for mut file in files {
        let mut half = [0; 4];
        file.read_exact(&mut half).unwrap();
        assert_eq!(&half, b"half");
        let start = Instant::now();
        assert_eq!(file.read(&mut half).unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert!(start.elapsed() < Duration::from_secs(10));
    }
    // All of them are dropped by now.
    let start = Instant::now();
    assert_eq!(get(&client, &url).body, b"hello");
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn logins_go_to_their_origin_only() {
    let (url, seen) = serve(|head, _, stream| {
        let asks =
            head.starts_with("GET /private ") && !head.to_ascii_lowercase().contains("authorization: ");
        send(stream, if asks { CHALLENGE } else { HELLO })
    });
    let (other, others) = serve(|_, _, stream| send(stream, HELLO));
    let client = Client::default();
    client.cookies.set_login(&url, "Aladdin", "open sesame");
    let last = |seen: &Seen| seen.requests.lock().unwrap().last().unwrap().to_ascii_lowercase();
    get(&client, &url);
    // From RFC 7617.
    assert!(last(&seen).contains("authorization: basic qwxhzgrpbjpvcgvuihnlc2ftzq=="));
    client.fetch(&Request { credentials: Credentials::Omit, ..Request::get(url.clone(), None) }).unwrap();
    assert!(!last(&seen).contains("authorization"));
    get(&client, &other);
    assert!(!last(&others).contains("authorization"));
    client.cookies.forget_login(&url);
    get(&client, &url);
    assert!(!last(&seen).contains("authorization"));
    // Those in addresses are remembered, but not if another site has them there.
    let mut with_login = url.join("private").unwrap();
    with_login.set_username("Aladdin").unwrap();
    with_login.set_password(Some("open sesame")).unwrap();
    let stranger = Url::parse("https://example.org/").unwrap();
    for (client_url, is_kept) in [(Some(stranger), false), (None, true)] {
        client.fetch(&Request::get(with_login.clone(), client_url)).unwrap();
        assert!(last(&seen).contains("authorization"));
        get(&client, &url);
        assert_eq!(last(&seen).contains("authorization"), is_kept);
    }
}

#[test]
fn pages_from_the_internet_do_not_connect_to_this_machine() {
    let (url, seen) = serve(|_, _, stream| send(stream, HELLO));
    let client = Client::default();
    client.preconnect(&url, None, true, Space::Public);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(seen.connections.load(Ordering::SeqCst), 0);
    client.preconnect(&url, None, true, Space::Loopback);
    let end = Instant::now() + Duration::from_secs(20);
    while seen.connections.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < end, "it did not connect");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn it_is_known_what_arrived_and_when() {
    // "hello" as gzip, stored without compressing it.
    const PACKED: &[u8] = b"\x1f\x8b\x08\0\0\0\0\0\0\xff\x01\x05\0\xfa\xffhello\x86\xa6\x10\x36\x05\0\0\0";
    let (url, seen) = serve(|head, _, stream| {
        if head.to_ascii_lowercase().contains("if-none-match") {
            return send(stream, "HTTP/1.1 304 Not Modified\r\nETag: \"a\"\r\n\r\n");
        }
        send(stream, "HTTP/1.1 103 Early Hints\r\n\r\n");
        std::thread::sleep(Duration::from_millis(20));
        let head = "Content-Encoding: gzip\r\nETag: \"a\"\r\nCache-Control: max-age=60";
        send(stream, &format!("HTTP/1.1 200 OK\r\n{head}\r\nContent-Length: {}\r\n\r\n", PACKED.len()));
        stream.write_all(PACKED).is_ok()
    });
    let client = Client::default();
    let arrived = |response: &Response| {
        assert_eq!(response.body, b"hello");
        response.times.arrived.as_ref().unwrap().load(Ordering::Relaxed)
    };
    let first = get(&client, &url);
    assert_eq!((arrived(&first), first.times.encoding.as_str()), (PACKED.len(), "gzip"));
    let hinted = first.times.hinted.unwrap();
    assert!(first.times.asked.unwrap() < hinted && hinted < first.times.answered.unwrap());
    // The cache knows as well.
    let known = get(&client, &url);
    assert_eq!((arrived(&known), known.times.is_cached), (PACKED.len(), true));
    // Whoever wants news makes the browser ask.
    let mut request = Request::get(url, None);
    request.headers.push(("Cache-Control".to_owned(), "max-age=0".to_owned()));
    let renewed = client.fetch(&request).unwrap();
    assert_eq!((arrived(&renewed), renewed.times.is_renewed), (PACKED.len(), true));
    assert_eq!(seen.requests.lock().unwrap().len(), 2);
}

#[test]
fn what_nobody_can_read_does_not_have_to_end() {
    let (url, _) = serve(|_, _, stream| {
        send(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n");
        while send(stream, &"x".repeat(100)) {
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    });
    let other = Url::parse("http://other.example/").unwrap();
    let (tell, events) = channel();
    let client = Client::default();
    let _loading = client.start(Request::get(url, Some(other)), move |event| _ = tell.send(event));
    let first = events.recv_timeout(Duration::from_secs(5));
    assert!(matches!(first, Ok(Event::Start(_))));
}
