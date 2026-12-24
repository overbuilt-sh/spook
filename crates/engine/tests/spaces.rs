//! Pages with a directory each know nothing of each other, even on the same site
//! and in the same process.

use spook_engine::{PROFILE_FILES, Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What a server has seen: the number of the connection, the path and the lines
/// of the request.
type Seen = Arc<Mutex<Vec<(usize, String, Vec<String>)>>>;

/// Serves pages over connections that stay open.
fn serve() -> (Url, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://localhost:{}/", listener.local_addr().unwrap().port())).unwrap();
    let seen = Seen::default();
    let known = seen.clone();
    std::thread::spawn(move || {
        for (number, stream) in listener.incoming().flatten().enumerate() {
            let known = known.clone();
            std::thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                let mut stream = stream;
                while let Some(first) = lines.next() {
                    let path = first.split(' ').nth(1).unwrap_or("").to_owned();
                    let headers: Vec<String> = lines.by_ref().take_while(|line| !line.is_empty()).collect();
                    let knows = headers.iter().any(|line| line.contains("Basic bWU6cmlnaHQ="));
                    let (status, kind, more, body) = match path.as_str() {
                        "/worker.js" => ("200 OK", "text/javascript", "", "oninstall = () => skipWaiting()"),
                        "/shared.js" => (
                            "200 OK",
                            "text/javascript",
                            "",
                            "let count = 0; onconnect = event => event.ports[0].postMessage(++count)",
                        ),
                        "/kept" => ("200 OK", "text/plain", "Cache-Control: max-age=9999\r\n", "kept"),
                        "/door" if !knows => {
                            ("401 No", "text/html", "WWW-Authenticate: Basic realm=\"Door\"\r\n", "closed")
                        }
                        _ => ("200 OK", "text/html", "", "<p>page"),
                    };
                    known.lock().unwrap().push((number, path, headers));
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n{more}Content-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
        }
    });
    (url, seen)
}

fn directory(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("spook-spaces-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

/// Runs an async function in a page, and returns what it does.
fn run(page: &mut Page, script: &str) -> String {
    page.evaluate(&format!(
        "var result; (async () => {{ {script} }})().then(all => result = String(all ?? 'done'), error => result = String(error))"
    ))
    .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        page.wait();
        let result = page.evaluate("result").unwrap();
        if result != "undefined" {
            return result;
        }
        assert!(Instant::now() < end, "nothing came of {script}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open(like: &Page, url: &Url) -> Page {
    let mut page = like.sibling();
    page.navigate(url.clone());
    page.wait();
    page
}

/// What there is of everything that a site can keep.
const FIND: &str = "const found = [];
    if (document.cookie) found.push('cookies');
    if (localStorage.length) found.push('localStorage');
    if ((await indexedDB.databases()).length) found.push('indexedDB');
    if ((await caches.keys()).length) found.push('caches');
    for await (const name of (await navigator.storage.getDirectory()).keys()) found.push('files');
    if ((await navigator.serviceWorker.getRegistrations()).length) found.push('workers');
    return found";

const KEEP: &str = "document.cookie = 'name=marker; max-age=9999';
    localStorage.name = 'marker';
    await new Promise((done, failed) => {
        const request = indexedDB.open('db');
        request.onupgradeneeded = () => request.result.createObjectStore('all').put('marker', 1);
        [request.onsuccess, request.onerror] = [done, failed];
    });
    await (await caches.open('some')).put('/marker', new Response('marker'));
    const files = await navigator.storage.getDirectory();
    const file = await (await files.getFileHandle('marker', { create: true })).createWritable();
    await file.write('marker');
    await file.close();
    await navigator.serviceWorker.register('/worker.js');
    await navigator.serviceWorker.ready";

const ALL: &str = "cookies,localStorage,indexedDB,caches,files,workers";

#[test]
fn nothing_that_a_site_keeps_is_seen_elsewhere() {
    let (url, _) = serve();
    let (first, second) = (directory("first"), directory("second"));
    let base = Page::with_profile(200.0, 100.0, &first).unwrap();
    let other = base.profile_sibling(&second).unwrap();
    assert!(base.keeps_data() && other.keeps_data());
    let (mut one, mut two) = (open(&base, &url), open(&other, &url));
    assert_eq!((&*run(&mut one, FIND), &*run(&mut two, FIND)), ("", ""));
    run(&mut one, KEEP);
    assert_eq!(run(&mut one, FIND), ALL);
    assert_eq!(run(&mut two, FIND), "");
    assert_eq!(run(&mut open(&other, &url), FIND), "");
    assert_eq!(run(&mut open(&base.private_sibling(), &url), FIND), "");
    // The other way around, and after a restart.
    run(&mut two, "localStorage.name = 'other'; document.cookie = 'other=1; max-age=9999'");
    base.save();
    other.save();
    drop((one, two, base, other));
    let base = Page::with_profile(200.0, 100.0, &first).unwrap();
    let other = base.profile_sibling(&second).unwrap();
    let (mut one, mut two) = (open(&base, &url), open(&other, &url));
    assert_eq!(run(&mut one, FIND), ALL);
    assert_eq!(run(&mut two, FIND), "cookies,localStorage");
    assert_eq!(run(&mut one, "return [localStorage.name, document.cookie]"), "marker,name=marker");
    assert_eq!(run(&mut two, "return [localStorage.name, document.cookie]"), "other,other=1");
    // Forgetting a site is about one of them.
    let site = other.site_data()[0].site.clone();
    other.remove_site_data(&site);
    assert!(other.site_data().is_empty());
    assert_eq!(run(&mut open(&base, &url), FIND), ALL);
    drop((one, two, base, other));
    let _ = (std::fs::remove_dir_all(first), std::fs::remove_dir_all(second));
}

#[test]
fn pages_do_not_reach_each_other_elsewhere() {
    let (url, _) = serve();
    let base = Page::new(200.0, 100.0);
    let other = base.private_sibling();
    let (mut one, mut same, mut two) = (open(&base, &url), open(&base, &url), open(&other, &url));
    let listen = "var heard = []; new BroadcastChannel('all').onmessage = event => heard.push(event.data);
        onstorage = event => heard.push(event.key)";
    for page in [&mut same, &mut two] {
        page.evaluate(listen).unwrap();
    }
    run(
        &mut one,
        "new BroadcastChannel('all').postMessage('said'); localStorage.stored = 1;
         navigator.locks.request('lock', () => new Promise(() => {}))",
    );
    let end = Instant::now() + Duration::from_secs(20);
    while same.evaluate("heard.length").unwrap() != "2" {
        assert!(Instant::now() < end, "{:?}", same.evaluate("String(heard)"));
        same.wait();
    }
    two.wait();
    assert_eq!(two.evaluate("heard.length").unwrap(), "0");
    let lock = "return navigator.locks.request('lock', { ifAvailable: true }, lock => lock !== null)";
    assert_eq!((&*run(&mut same, lock), &*run(&mut two, lock)), ("false", "true"));
    // A shared worker counts who is connected to it.
    let count = "if (!self.SharedWorker) return 'none';
        window.worker = new SharedWorker('/shared.js');
        return new Promise(done => worker.port.onmessage = event => done(event.data))";
    run(&mut one, count);
    let count = run(&mut two, count);
    assert!(count == "1" || count == "none", "{count}");
}

#[test]
fn neither_blobs_nor_names_lead_elsewhere() {
    let (url, _) = serve();
    let base = Page::new(200.0, 100.0);
    let other = base.private_sibling();
    let (mut one, mut same, mut two) = (open(&base, &url), open(&base, &url), open(&other, &url));
    let blob = run(&mut one, "window.name = 'known'; return URL.createObjectURL(new Blob(['marker']))");
    let read = format!("return fetch('{blob}').then(answer => answer.text(), () => 'nothing')");
    assert_eq!((&*run(&mut same, &read), &*run(&mut two, &read)), ("marker", "nothing"));
    two.navigate(Url::parse(&blob).unwrap());
    two.wait();
    assert_ne!(two.evaluate("document.body?.textContent").unwrap(), "marker");
    // A name that another tab has is that of a new one here.
    let mut two = open(&other, &url);
    two.set_opens_tabs(true);
    two.evaluate("window.open('/reached', 'known')").unwrap();
    assert_eq!(two.new_tabs().len(), 1);
    one.wait();
    assert_eq!(one.url(), Some(&url));
}

#[test]
fn the_network_does_not_tell_them_apart_by_what_it_remembers() {
    let (url, seen) = serve();
    let base = Page::new(200.0, 100.0);
    let other = base.private_sibling();
    let (mut one, mut two) = (open(&base, &url), open(&other, &url));
    run(&mut one, "document.cookie = 'name=marker'");
    let ask = "return (await fetch('/kept')).text()";
    let asked = || {
        let seen = seen.lock().unwrap();
        seen.iter().filter(|(_, path, _)| path == "/kept").cloned().collect::<Vec<_>>()
    };
    run(&mut one, ask);
    run(&mut open(&base, &url), ask);
    assert_eq!(asked().len(), 1);
    // Its answer is not used, so that the time it takes says nothing.
    run(&mut two, ask);
    let all = asked();
    assert_eq!(all.len(), 2);
    let has_cookie = |lines: &[String]| lines.iter().any(|line| line.contains("name=marker"));
    assert_eq!((has_cookie(&all[0].2), has_cookie(&all[1].2)), (true, false));
    // Nor is a connection that is still open.
    let connections = |of: &dyn Fn(&[String]) -> bool| -> Vec<usize> {
        let seen = seen.lock().unwrap();
        seen.iter().filter(|(_, _, lines)| of(lines)).map(|(number, ..)| *number).collect()
    };
    let marked = connections(&|lines| has_cookie(lines));
    assert!(!marked.contains(&all[1].0), "{marked:?} {}", all[1].0);

    // Who the user is for a server.
    let door = url.join("door").unwrap();
    let mut inside = open(&base, &door);
    let asked = inside.sign_in().unwrap().clone();
    inside.sign_in_as(&asked, "me", "right");
    inside.wait();
    assert!(open(&base, &door).sign_in().is_none());
    assert!(open(&other, &door).sign_in().is_some());
}

#[test]
fn a_directory_that_was_removed_stays_away() {
    let (url, _) = serve();
    let (first, second) = (directory("stays"), directory("goes"));
    let base = Page::with_profile(200.0, 100.0, &first).unwrap();
    let lock = base.profile_lock();
    assert!(lock.is_some());
    let other = base.profile_sibling(&second).unwrap();
    let mut page = open(&other, &url);
    run(&mut page, KEEP);
    other.save();
    drop((page, other));
    std::fs::remove_dir_all(&second).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!second.exists());
    // The files are all that there is, and the lock outlives the pages.
    drop(base);
    let is_known = |name: &str| name == "lock" || PROFILE_FILES.contains(&name);
    for entry in std::fs::read_dir(&first).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(is_known(&name), "{name}");
    }
    assert!(!Page::with_profile(200.0, 100.0, &first).unwrap().keeps_data());
    drop(lock);
    assert!(Page::with_profile(200.0, 100.0, &first).unwrap().keeps_data());
    std::fs::remove_dir_all(first).unwrap();
}

#[test]
fn hosts_that_want_encryption_are_known_to_one() {
    let (url, _) = serve();
    let (first, second) = (directory("strict"), directory("open"));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::write(first.join("strict-hosts"), "localhost\t99999999999\t\n").unwrap();
    let base = Page::with_profile(200.0, 100.0, &first).unwrap();
    let other = base.profile_sibling(&second).unwrap();
    assert!(open(&base, &url).failure().is_some());
    assert!(open(&other, &url).failure().is_none());
    drop((base, other));
    let _ = (std::fs::remove_dir_all(first), std::fs::remove_dir_all(second));
}
