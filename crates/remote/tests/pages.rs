//! Pages whose network, cookies and stored data are at the other end of a channel.
#![cfg(unix)]

use spook_engine::{Page, Services};
use spook_ipc::Channel;
use spook_net::{Error, Place, Request, Response, StreamNews, Url};
use spook_remote::{Rules, connect, serve};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// Answers each path with the same text every time, with these headers.
fn server(answers: &[(&str, &str, &str)]) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let own = |(path, headers, body): &(&str, &str, &str)| {
        ((*path).to_owned(), ((*headers).to_owned(), (*body).to_owned()))
    };
    let answers: HashMap<String, (String, String)> = answers.iter().map(own).collect();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, answers) = (stream.unwrap(), answers.clone());
            std::thread::spawn(move || {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if stream.read(&mut byte).unwrap_or(0) == 0 {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8(head).unwrap();
                let length = head.to_ascii_lowercase();
                let length =
                    length.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok());
                let mut body = vec![0; length.unwrap_or(0)];
                stream.read_exact(&mut body).unwrap();
                let path = head.split(' ').nth(1).unwrap();
                let (headers, text) = match answers.get(path) {
                    Some(answer) => answer.clone(),
                    None if path == "/size" => (String::new(), body.len().to_string()),
                    None => (String::new(), String::new()),
                };
                let length = text.len();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n"
                );
                let _ = stream.write_all(format!("{head}{text}").as_bytes());
            });
        }
    });
    url
}

/// Services through a channel, and what the browser says once that ends.
fn remote(services: Services) -> (Services, Receiver<String>) {
    remote_with(services, Rules::default())
}

fn remote_with(services: Services, rules: Rules) -> (Services, Receiver<String>) {
    let (own, other) = Channel::pair().unwrap();
    let (ended, end) = channel();
    std::thread::spawn(move || ended.send(serve(own, services, rules).to_string()));
    (connect(Channel::from_handle(other).unwrap(), |_| ()).unwrap(), end)
}

/// What the browser gives to a process that asks without a page.
fn ask(services: &Services, request: Request) -> Result<Vec<u8>, String> {
    let (done, answer) = channel();
    let done = move |result: Result<Response, Error>| _ = done.send(result.map(|response| response.body));
    let loading = services.network.load(request, Box::new(done));
    let answer = answer.recv_timeout(Duration::from_secs(20)).expect("no answer");
    drop(loading);
    answer.map_err(|error| error.to_string())
}

#[test]
fn event_streams_consult_the_page_controller_on_reconnect() {
    #[derive(Debug)]
    struct Events;

    impl spook_net::Controller for Events {
        fn ask(&self, request: &Request, reply: spook_net::Reply) {
            let response = Response::found(request.url.clone(), "text/event-stream", Vec::new());
            let writer = reply.answer(response);
            let id = request.events.as_deref().unwrap();
            writer.push(format!("retry: 10\nid: next\ndata: seen-{id}\n\n"));
            writer.end();
        }
    }

    let url = server(&[]);
    let (pages, _end) = remote(Services::default());
    let mut request = Request::get(url.clone(), Some(url));
    request.controller = spook_net::Control::By(Arc::new(Events));
    let (send, messages) = channel();
    let tell = Box::new(move |news| {
        if let StreamNews::Message(message) = news {
            _ = send.send(message.data);
        }
    });
    let _stream = pages.network.listen(request, Box::new(|_| ()), tell);
    for expected in ["seen-", "seen-next"] {
        assert_eq!(messages.recv_timeout(Duration::from_secs(20)).unwrap(), expected);
    }
}

/// Whoever took over the process asks the browser directly, and says about itself
/// what it likes.
#[test]
fn files_of_the_user_stay_out_of_reach() {
    let path = std::env::temp_dir().join(format!("spook-secret-{}", std::process::id()));
    std::fs::write(&path, "secret").unwrap();
    let file = Url::from_file_path(&path).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let web = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let head =
        format!("HTTP/1.1 302 Found\r\nConnection: close\r\nContent-Length: 0\r\nLocation: {file}\r\n\r\n");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(head.as_bytes());
        }
    });
    let (pages, _end) = remote(Services::default());
    let clients = [None, Some(web.clone()), Some(file.clone())];
    let folder = file.join(".").unwrap();
    let there = |answer: &Result<Vec<u8>, String>| answer.as_ref().is_ok_and(|body| !body.is_empty());
    for client in &clients {
        for url in [&file, &folder, &web] {
            let answer = ask(&pages, Request::get(url.clone(), client.clone()));
            assert!(!there(&answer), "{url} for {client:?}: {answer:?}");
        }
        let (tell, news) = channel();
        let request = Request::get(file.clone(), client.clone());
        let tell = Box::new(move |new| _ = tell.send(matches!(new, StreamNews::Failed)));
        let _stream = pages.network.listen(request, Box::new(|_| ()), tell);
        assert_eq!(news.recv_timeout(Duration::from_secs(20)), Ok(true));
    }
    // Only processes for files get them.
    let (files, _end) = remote_with(Services::default(), Rules { files: true, ..Rules::default() });
    assert_eq!(ask(&files, Request::get(file, None)).unwrap(), b"secret");
    std::fs::remove_file(path).unwrap();
}

fn wait_for(page: &mut Page, title: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while page.title() != title {
        assert!(Instant::now() < end, "the title is {}", page.title());
        page.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn pages_work_from_afar() {
    let html = "Content-Type: text/html; charset=utf-8\r\nSet-Cookie: seen=1\r\nSet-Cookie: secret=1; HttpOnly\r\n\
        Content-Security-Policy: img-src 'none'\r\n";
    let url = server(&[
        (
            "/",
            html,
            "<script>
            const wait = ms => new Promise(done => setTimeout(done, ms));
            (async () => {
                const log = [document.cookie];
                document.cookie = 'own=2';
                localStorage.kept = 'ü'.repeat(1000);
                log.push(document.cookie, (await (await fetch('/text')).text()).length);
                log.push(await (await fetch('/size', { method: 'POST', body: 'x'.repeat(3000000) })).text());
                const source = new EventSource('/events');
                log.push(await new Promise(done => source.onmessage = e => done(e.data)));
                source.close();
                const blocked = new Promise(done => addEventListener('securitypolicyviolation', done));
                new Image().src = '/image.png';
                log.push((await blocked).effectiveDirective);
                const cache = await caches.open('a');
                await cache.put('/kept', new Response('kept'));
                log.push(await (await caches.match('/kept')).text());
                const database = await new Promise((done, fail) => {
                    const request = indexedDB.open('b');
                    request.onupgradeneeded = () => request.result.createObjectStore('c').put('deep', 1);
                    [request.onsuccess, request.onerror] = [() => done(request.result), fail];
                });
                const read = database.transaction('c').objectStore('c').get(1);
                log.push(await new Promise(done => read.onsuccess = () => done(read.result)));
                document.title = log.join(' ');
            })().catch(error => document.title = String(error));
            </script>",
        ),
        ("/text", "Content-Type: text/plain\r\n", &"a".repeat(2_500_000)),
        (
            "/again",
            "Content-Type: text/html\r\n",
            "<script>document.title = localStorage.kept?.length</script>",
        ),
        ("/events", "Content-Type: text/event-stream\r\n", "data: news\n\n"),
    ]);
    let profile = std::env::temp_dir().join(format!("spook-remote-{}", std::process::id()));
    let services = Services::with_profile(&profile).unwrap();
    let (far, _end) = remote(services.clone());
    let mut page = Page::with_services(200.0, 100.0, far);
    page.navigate(url.clone());
    wait_for(&mut page, "seen=1 seen=1; own=2 2500000 3000000 news img-src kept deep");
    page.save();
    drop(page);

    // Another process finds it, and the browser has all cookies.
    assert_eq!(services.browser.cookies(&url).len(), 3);
    let (far, end) = remote(services.clone());
    let mut page = Page::with_services(200.0, 100.0, far);
    page.navigate(url.join("/again").unwrap());
    wait_for(&mut page, "1000");
    assert!(page.cookies().is_empty(), "a page cannot ask for what only the user sees");
    drop(page);
    assert_eq!(end.recv_timeout(Duration::from_secs(20)).unwrap(), "the other process is gone");
    drop(services);
    std::fs::remove_dir_all(profile).unwrap();
}

/// Service workers may still have something to do then, so a page is not done.
#[test]
fn who_changes_a_cookie_knows_that_there_is_news() {
    let (far, _gone) = remote(Services::default());
    let url = Url::parse("https://example.org/").unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    far.cookies.watch(Box::new(move || {
        counted.fetch_add(1, Ordering::Relaxed);
        true
    }));
    for number in 1..=500 {
        assert!(far.cookies.set(&url, &Place::top(&url), &format!("a={number}")));
        assert_eq!(count.load(Ordering::Relaxed), number);
    }
}

#[test]
fn files_of_the_user_are_not_for_pages() {
    let file = std::env::temp_dir().join(format!("spook-secret-{}.html", std::process::id()));
    std::fs::write(&file, "<title>secret").unwrap();
    let (far, _end) = remote(Services::default());
    let mut page = Page::with_services(200.0, 100.0, far);
    page.navigate(Url::from_file_path(&file).unwrap());
    let end = Instant::now() + Duration::from_secs(20);
    while page.failure().is_none() {
        assert!(Instant::now() < end && page.title() != "secret");
        page.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(page.failure().unwrap().detail.contains("may not open local files"));
    std::fs::remove_file(file).unwrap();
}

#[test]
fn files_have_nothing_of_the_web() {
    let services = Services::default();
    let url = Url::parse("https://example.org/").unwrap();
    let (own, frame) = (Place::top(&url), Place::top(&Url::parse("file:///a").unwrap()).inside(&url));
    assert!(services.cookies.set(&url, &own, "a=1; SameSite=Lax"));
    let (files, _gone) = remote_with(services.clone(), Rules { files: true, ..Rules::default() });
    let (web, _gone) = remote(services);
    assert_eq!(web.cookies.text(&url, &own), "a=1");
    for place in [&own, &frame, &Place::default()] {
        assert_eq!(files.cookies.text(&url, place), "");
        assert!(files.cookies.list(&url, place).is_empty());
    }
    // They still have some of their own.
    assert!(files.cookies.set(&url, &frame, "b=1; Secure; SameSite=None; Partitioned"));
    assert_eq!(files.cookies.text(&url, &frame), "b=1");
    assert_eq!(web.cookies.text(&url, &own), "a=1");
}

#[test]
fn only_a_server_can_ask_again_who_the_user_is() {
    let services = Services::default();
    let url = server(&[]);
    services.browser.sign_in(&url, "me", "right");
    let (far, _gone) = remote(services.clone());
    assert!(!far.browser.note_challenge(&url));
    assert!(services.browser.note_challenge(&url), "it was forgotten");
}

#[test]
fn pages_do_not_see_cookies_of_redirects() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for (count, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let head = ["302 Found\r\nLocation: /next", "200 OK"][count.min(1)];
            let rest =
                "Set-Cookie: a=1; HttpOnly\r\nX-Own: b\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";
            let _ = stream.write_all(format!("HTTP/1.1 {head}\r\n{rest}").as_bytes());
        }
    });
    let (far, _gone) = remote(Services::default());
    let (done, answer) = channel();
    let done = Box::new(move |result: Result<Response, Error>| _ = done.send(result.unwrap()));
    let _loading = far.network.load(Request::get(url, None), done);
    let response = answer.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(response.before.len(), 1);
    for headers in [&response.headers, &response.before[0].1] {
        assert!(headers.iter().any(|(name, _)| name == "x-own"));
        assert!(!headers.iter().any(|(name, _)| name == "set-cookie"), "{headers:?}");
    }
}
