//! Pages whose network, cookies and stored data are at the other end of a channel.
#![cfg(unix)]

use spook_engine::{Page, Services};
use spook_ipc::Channel;
use spook_net::policies::Space;
use spook_net::{
    Contents, ContentsBuilder, Error, Inside, Mode, Place, Request, Response, StreamNews, Ticket, Url, ports,
};
use spook_remote::{Addresses, Handover, Home, Lent, Rules, connect, serve};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, UdpSocket};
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
    remote_with(services, local())
}

/// The rules for pages of the servers in here.
fn local() -> Rules {
    Rules::of(Home::Site("http://127.0.0.1".to_owned()))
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
    let (files, _end) = remote_with(Services::default(), Rules::of(Home::Files));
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
    let rules = Rules::of(Home::Site("https://example.org".to_owned()));
    let (far, _gone) = remote_with(Services::default(), rules);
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
    let (files, _gone) = remote_with(services.clone(), Rules::of(Home::Files));
    let (web, _gone) = remote_with(services, Rules::of(Home::Site("https://example.org".to_owned())));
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

fn open_ports(services: &Services) -> (ports::Ports, Receiver<ports::News>) {
    let (tell, news) = channel();
    // The browser knows better.
    let settings = ports::Settings {
        space: Space::Loopback,
        shows_addresses: true,
        is_relayed: false,
        servers: Vec::new(),
    };
    (services.network.open_ports(settings, Box::new(move |it| _ = tell.send(it))), news)
}

fn own_address(news: &Receiver<ports::News>) -> ports::Own {
    loop {
        if let ports::News::Own(own) = news.recv_timeout(Duration::from_secs(10)).expect("an address") {
            return own;
        }
    }
}

/// Where a page is from, and what it may know, is for the browser to say.
#[test]
fn who_lies_about_itself_gets_no_further_with_ports() {
    let near = UdpSocket::bind("127.0.0.1:0").unwrap();
    near.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let to = near.local_addr().unwrap();
    let question = [&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42][..], &[7; 12]].concat();
    let reaches = |services: &Services| {
        let (ports, news) = open_ports(services);
        let own = own_address(&news);
        ports.follow(ports::Order::Find { number: 3, host: "127.0.0.1".to_owned(), port: to.port() });
        ports.follow(ports::Order::Send { from: own.address, to, bytes: question.clone() });
        let was_found = std::iter::from_fn(|| news.recv_timeout(Duration::from_millis(300)).ok())
            .any(|it| matches!(it, ports::News::Found { number: 3, .. }));
        (own.shown.ends_with(".local"), was_found, near.recv(&mut [0; 100]).is_ok())
    };
    let (services, _end) = remote(Services::default());
    assert_eq!(reaches(&services), (true, false, false));

    // A page from this computer may, and with a camera it sees its own address.
    let mut rules = local();
    rules.addresses = Addresses::new(|| true);
    let (services, _end) = remote_with(Services::default(), rules);
    assert_eq!(reaches(&services), (false, false, false));
    let page = server(&[]);
    let visit = |page: &Url| Request { mode: Mode::Navigate, ..Request::get(page.clone(), None) };
    // One of another site does not count.
    let mut other = page.clone();
    other.set_host(Some("localhost")).unwrap();
    ask(&services, visit(&other)).unwrap_err();
    assert_eq!(reaches(&services), (false, false, false));
    ask(&services, visit(&page)).unwrap();
    assert_eq!(reaches(&services), (false, true, true));
}

#[test]
fn packets_go_from_one_process_to_another() {
    let browser = Services::default();
    let ((one, _), (other, _)) = (remote(browser.clone()), remote(browser));
    let ((here, first), (_there, second)) = (open_ports(&one), open_ports(&other));
    let (own, far) = (own_address(&first), own_address(&second));
    here.follow(ports::Order::Find { number: 1, host: far.shown.clone(), port: far.address.port() });
    let to: SocketAddr = loop {
        if let ports::News::Found { number: 1, address } =
            first.recv_timeout(Duration::from_secs(10)).unwrap()
        {
            break address;
        }
    };
    let question = [&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42][..], &[9; 12]].concat();
    here.follow(ports::Order::Send { from: own.address, to, bytes: question.clone() });
    let packet = loop {
        if let ports::News::Packet(packet) = second.recv_timeout(Duration::from_secs(10)).unwrap() {
            break packet;
        }
    };
    assert_eq!((packet.bytes.clone(), packet.to), (question, far.address));
}

/// More goes through than may be unread, so the browser hears of what was read.
#[test]
fn pages_talk_to_each_other_from_afar() {
    let call = "<title></title><script>
        const [a, b] = [new RTCPeerConnection, new RTCPeerConnection];
        a.onicecandidate = e => b.addIceCandidate(e.candidate);
        b.onicecandidate = e => a.addIceCandidate(e.candidate);
        const line = a.createDataChannel('x');
        const part = new Uint8Array(16384);
        let got = 0, left = 256;
        const more = () => {
            while (left && line.bufferedAmount < 262144) { line.send(part); left--; }
        };
        line.bufferedAmountLowThreshold = 65536;
        line.onopen = line.onbufferedamountlow = more;
        b.ondatachannel = e => {
            e.channel.binaryType = 'arraybuffer';
            e.channel.onmessage = ({ data }) => {
                got += data.byteLength;
                if (got == 4194304) document.title = 'all of it';
            };
        };
        (async () => {
            await a.setLocalDescription();
            await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription();
            await a.setRemoteDescription(b.localDescription);
        })().catch(e => document.title = e);
    </script>";
    let url = server(&[("/", "Content-Type: text/html\r\n", call)]);
    let (services, _end) = remote(Services::default());
    let mut page = Page::with_services(200.0, 100.0, services);
    page.navigate(url);
    wait_for(&mut page, "all of it");
}

#[test]
fn files_of_the_user_are_read_and_sent_from_afar() {
    const SIZE: usize = 3_000_000;
    let base = std::env::temp_dir().join(format!("spook-lent-{}", std::process::id()));
    std::fs::create_dir_all(base.join("folder/sub")).unwrap();
    std::fs::write(base.join("folder/sub/b"), vec![b'b'; SIZE]).unwrap();
    std::fs::write(base.join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink(base.join("secret"), base.join("folder/link")).unwrap();
    let lent = Lent::default();
    let mut rules = local();
    rules.lent = lent.clone();
    let (services, end) = remote_with(Services::default(), rules);
    let path = base.join("folder");
    let folder = Contents::file(path.clone(), &std::fs::metadata(&path).unwrap());
    let ticket = lent.lend(folder).unwrap();
    let folder = services.network.borrow(ticket);
    let names = |names: &[&str]| -> Vec<String> { names.iter().map(|&name| name.to_owned()).collect() };
    assert_eq!(folder.list(&[]).unwrap(), [("sub".to_owned(), true)]);
    assert_eq!(folder.look(&names(&["sub"])), Some(Inside::Directory));
    for wrong in [&["link"][..], &["..", "secret"], &["../secret"], &["sub", "c"]] {
        assert_eq!(folder.look(&names(wrong)), None, "{wrong:?}");
    }
    let Some(Inside::File(file, Some(_))) = folder.look(&names(&["sub", "b"])) else { panic!("no file") };
    assert_eq!((file.len(), file.read().unwrap()), (SIZE, vec![b'b'; SIZE]));
    assert!(file.memory().is_none() && folder.read().is_err());

    // It is put together where the file is.
    let mut body = ContentsBuilder::default();
    body.bytes().extend(b"<");
    body.add(&file.slice(1..SIZE));
    body.bytes().extend(b">");
    let url = server(&[]).join("/size").unwrap();
    let post = |body| Request { method: "POST".into(), body: Some(body), ..Request::get(url.clone(), None) };
    assert_eq!(ask(&services, post(body.finish())).unwrap(), (SIZE + 1).to_string().as_bytes());
    // Nobody gets what came in its place.
    std::fs::write(base.join("folder/sub/b"), "other").unwrap();
    assert!(file.slice(0..1).read().is_err() && ask(&services, post(file.clone())).is_err());

    drop(file);
    assert!(folder.look(&[]).is_some() && lent.get(ticket.number + 1).is_none());
    drop(folder);
    let guess = services.network.borrow(Ticket { number: 77, size: 5, is_directory: false });
    assert!(guess.read().is_err() && ask(&services, post(guess)).is_err());
    assert!(end.recv_timeout(Duration::from_secs(20)).unwrap().contains("did not give this"));
    std::fs::remove_dir_all(base).unwrap();
}

/// Answers with what it was asked, and notes that. `/away` leads to the same server by
/// its other name, and `/closed` may not be in frames.
fn mirror() -> (Url, Url, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let [own, bank] =
        ["127.0.0.1", "localhost"].map(|host| Url::parse(&format!("http://{host}:{port}/")).unwrap());
    let (note, asked) = channel();
    let away = bank.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, mut head) = (stream.unwrap(), Vec::new());
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            let start = match head.split(' ').nth(1).unwrap_or_default() {
                "/away" => format!("302 Found\r\nLocation: {away}secret"),
                "/closed" => "200 OK\r\nX-Frame-Options: DENY".to_owned(),
                _ => "200 OK".to_owned(),
            };
            let length = head.len();
            let answer = format!(
                "HTTP/1.1 {start}\r\nConnection: close\r\nContent-Type: text/html\r\n\
                 Access-Control-Allow-Origin: http://localhost:{port}\r\n\
                 Access-Control-Allow-Credentials: true\r\nContent-Length: {length}\r\n\r\n{head}"
            );
            let _ = stream.write_all(answer.as_bytes());
            let _ = note.send(head);
        }
    });
    (own, bank, asked)
}

/// Every lie that a process can tell about where it is and who asks.
#[test]
fn a_process_that_lies_gets_nothing_of_another_site() {
    let (own, bank, asked) = mirror();
    let profile = std::env::temp_dir().join(format!("spook-liar-{}", std::process::id()));
    let services = Services::with_profile(&profile).unwrap();
    let there = Place::top(&bank);
    for cookie in ["lax=secret", "strict=secret; SameSite=Strict"] {
        assert!(services.cookies.set(&bank, &there, cookie));
    }
    let key = bank.origin().ascii_serialization();
    services.areas.write(&key, "secret".to_owned());
    let archives = services.archives.as_ref().unwrap();
    archives.iter().for_each(|archive| drop(archive.open(&key, Some("1")).unwrap()));

    let handover = Handover::default();
    let mut rules = local();
    rules.handover = handover.of(1);
    let (liar, _end) = remote_with(services.clone(), rules);
    let inside = Place::top(&own).inside(&bank);
    let places = [there.clone(), inside.clone(), Place::top(&own), Place::default()];

    // Cookies.
    for place in &places {
        assert_eq!(liar.cookies.text(&bank, place), "", "{place:?}");
        assert!(liar.cookies.list(&bank, place).is_empty());
        assert!(!liar.cookies.set(&bank, place, "planted=1"));
        assert!(liar.cookies.changes(&[(bank.clone(), place.clone())], &mut 0).is_empty());
    }
    assert!(liar.cookies.set(&own, &Place::top(&own), "own=1"), "it still has its own");

    // Stored data.
    assert_eq!(liar.areas.read(&key), "");
    liar.areas.write(&key, "planted".to_owned());
    liar.areas.forget(&key);
    assert!(!liar.areas.sizes().contains_key(&key));
    for archive in liar.archives.as_ref().unwrap() {
        assert!(archive.open(&key, Some("1")).is_err() && archive.remove(&key, None).is_err());
        assert!(archive.size(&key).is_none() && !archive.sizes().contains_key(&key));
        assert!(archive.parts(&key).map_or(true, |parts| parts.is_empty()));
    }
    assert_eq!(services.areas.read(&key), "secret");

    // Answers, also of pages. Nobody is even asked with the cookies.
    asked.try_iter().for_each(drop);
    let secret = bank.join("secret").unwrap();
    for client in [None, Some(bank.clone()), Some(own.clone()), Some(secret.clone())] {
        for mode in [Mode::Cors, Mode::NoCors, Mode::SameOrigin, Mode::Navigate] {
            for place in places.iter().cloned().map(Some).chain([None]) {
                let what = format!("{client:?} {mode:?} {place:?}");
                let is_frame = mode == Mode::Navigate && place.is_some();
                let url = if is_frame { bank.join("closed").unwrap() } else { secret.clone() };
                let credentials = spook_net::Credentials::Include;
                let request = Request { mode, place, credentials, ..Request::get(url, client.clone()) };
                let answer = ask(&liar, request);
                // Everybody may show pictures of others, but then these do not know the user.
                let is_anyones = mode == Mode::NoCors;
                assert!(
                    is_anyones || answer.is_err() || answer.as_ref().is_ok_and(Vec::is_empty),
                    "{what}: {answer:?}"
                );
                let heads: Vec<String> = asked.try_iter().collect();
                assert!(!heads.iter().any(|head| head.contains("=secret")), "{what}: {heads:?}");
                assert!(
                    !heads.iter().any(|head| head.contains("Origin: http://localhost")),
                    "{what}: {heads:?}"
                );
            }
        }
    }

    // A page that leads there goes to the process of that site, and only once.
    let visit = |url: Url| Request { mode: Mode::Navigate, ..Request::get(url, None) };
    let (done, answer) = channel();
    let done = move |result: Result<Response, Error>| _ = done.send(result);
    let _loading = liar.network.load(visit(own.join("away").unwrap()), Box::new(done));
    let Err(Error::Elsewhere(number)) = answer.recv_timeout(Duration::from_secs(20)).unwrap() else {
        panic!("the process got the page of another site")
    };
    assert_eq!(handover.of(1).url(number), Some(secret.clone()));
    assert_eq!(handover.of(2).url(number), None);
    let take = Request { answer: Some(number), ..visit(own.clone()) };
    ask(&liar, take.clone()).unwrap_err();
    let mut rules = Rules::of(Home::of(&bank).unwrap());
    rules.handover = handover.of(2);
    let (honest, _end) = remote_with(services.clone(), rules);
    let page = String::from_utf8(ask(&honest, take.clone()).unwrap()).unwrap();
    assert!(page.starts_with("GET /secret") && page.contains("lax=secret"), "{page}");
    ask(&honest, take).unwrap_err();
    assert_eq!(asked.try_iter().filter(|head| head.starts_with("GET /secret")).count(), 1);

    // That site has all of its own, and can be in a frame if it wants.
    assert_eq!(honest.cookies.text(&bank, &there), "lax=secret; strict=secret");
    assert_eq!(honest.areas.read(&key), "secret");
    ask(&liar, visit(own.clone())).unwrap();
    let frame = Request { place: Some(inside), ..Request::get(bank.clone(), own.clone()) };
    let frame = ask(&liar, Request { mode: Mode::Navigate, ..frame }).unwrap();
    assert!(!frame.is_empty() && !String::from_utf8(frame).unwrap().contains("secret"));
    drop((liar, honest, services));
    std::fs::remove_dir_all(profile).unwrap();
}
