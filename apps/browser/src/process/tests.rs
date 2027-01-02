use super::*;
use crate::apart::services;
use crate::pages::{Pages, State};
use crate::spaces::FIRST;
use spook_engine::{Can, Context, Departure, Modifiers, Notice, NowPlaying, Visit, elsewhere};
use std::cell::Cell;
use std::collections::BTreeMap;

const LIMIT: Duration = Duration::from_secs(20);

/// What the process of the pages runs, as tests are a program of their own.
#[test]
#[ignore = "this is no test"]
fn be_pages() {
    main().unwrap();
}

/// The same for the process that decodes.
#[test]
#[ignore = "this is no test"]
fn be_decoders() {
    decode().unwrap();
}

#[track_caller]
fn wait_for<T>(pages: &Pages, find: impl Fn(News) -> Option<T>) -> T {
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if let Some(found) = pages.wait(Duration::from_millis(100)).and_then(&find) {
            return found;
        }
    }
    panic!("it did not come")
}

#[track_caller]
fn titled(pages: &Pages, tab: TabId, title: &str) {
    wait_for(pages, |news| match news {
        News::State(id, state) if id == tab && state.title == title => Some(()),
        News::Broken(_) => panic!("it broke"),
        _ => None,
    });
}

fn open(pages: &Pages, title: &str) -> TabId {
    open_in(pages, title, FIRST, false)
}

fn open_in(pages: &Pages, title: &str, space: SpaceId, is_private: bool) -> TabId {
    let tab = pages::next_id();
    pages.send(Order::Open { tab, space, is_private, history: None });
    let url = Url::parse(&format!("data:text/html,<title>{title}</title>")).unwrap();
    pages.send(Order::Navigate(tab, url, 1));
    titled(pages, tab, title);
    tab
}

#[test]
fn detached_link_streams_a_blob_from_the_page_process() {
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let tab = open(&pages, "save");
    let process = pages.as_apart().process_of(tab).unwrap();
    let script = "const a = document.createElement('a');
                  a.href = URL.createObjectURL(new Blob(['hello']));
                  a.download = 'greeting.txt';
                  a.click()";
    pages.send(Order::Inspect(tab, 1, pages::Inspection::Evaluate(script.into())));
    let mut file = wait_for(&pages, |news| match news {
        News::Download(id, result) if id == tab => Some(result.unwrap()),
        News::Inspected(_, _, Err(error)) => panic!("{error}"),
        News::Broken(_) => panic!("page process ended"),
        _ => None,
    });
    assert_eq!(file.name, "greeting.txt");
    let mut text = String::new();
    io::Read::read_to_string(&mut file.body, &mut text).unwrap();
    assert_eq!(text, "hello");
    assert_eq!(pages.as_apart().process_of(tab), Some(process));
}

#[test]
fn tabs_come_back_after_their_process_broke() {
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let tabs = [open(&pages, "one"), open(&pages, "two")];
    let last = pages.as_apart().process_of(tabs[1]).unwrap();
    pages.as_apart().kill();
    let mut broken: Vec<TabId> = tabs
        .iter()
        .map(|_| wait_for(&pages, |news| if let News::Broken(tab) = news { Some(tab) } else { None }))
        .collect();
    broken.sort_unstable();
    assert_eq!(broken, tabs);
    // Nothing starts on its own, or for tabs that are gone.
    pages.send(Order::Reload(tabs[0]));
    assert!(pages.wait(Duration::from_millis(50)).is_none());
    assert_eq!(pages.as_apart().count(), 0);
    let tab = open(&pages, "three");
    assert_eq!(pages.as_apart().process_of(tab), Some(last + 1));
}

/// Waits until the first pixel of a pane has a color.
#[track_caller]
fn shows(pages: &Pages, pane: PaneId, color: [u8; 3]) {
    wait_for(pages, |news| match news {
        News::Frame(of, frame) if of == pane => {
            let is_it = frame.pixels[..3] == color;
            pages.give_back(pane, frame.pixels);
            is_it.then_some(())
        }
        News::Broken(_) => panic!("it broke"),
        _ => None,
    });
}

/// Says what it was asked. `/file.zip` is a file to save.
fn web() -> (String, mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let web = format!("http://{}/", listener.local_addr().unwrap());
    let (asked, requests) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, mut head) = (stream.unwrap(), Vec::new());
            // What a form sends may come later than the rest.
            loop {
                let mut part = [0; 4096];
                let length = io::Read::read(&mut stream, &mut part).unwrap_or(0);
                head.extend(&part[..length]);
                let is_whole = if head.starts_with(b"POST") { head.ends_with(b"a=b") } else { true };
                if is_whole || length == 0 {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let (kind, body) = if head.contains("/file.zip") {
                ("Content-Disposition: attachment\r\n", "zip")
            } else {
                ("Content-Type: text/html\r\n", "<title>web</title><body style='background: lime'>")
            };
            let length = body.len();
            let text = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\n{kind}Content-Length: {length}\r\n\r\n{body}"
            );
            let _ = io::Write::write_all(&mut stream, text.as_bytes());
            let _ = asked.send(head);
        }
    });
    (web, requests)
}

/// The same server by another name, which makes it another site.
fn elsewhere_of(web: &str) -> String {
    web.replace("127.0.0.1", "localhost")
}

fn go(pages: &Pages, tab: TabId, url: &str, order: u64) {
    pages.send(Order::Navigate(tab, Url::parse(url).unwrap(), order));
}

/// The next state of a tab that is at an address, and is done.
#[track_caller]
fn arrives(pages: &Pages, tab: TabId, url: &str) -> State {
    let url = Url::parse(url).unwrap();
    wait_for(pages, |news| match news {
        News::State(id, state) if id == tab && state.url.as_ref() == Some(&url) && !state.is_loading => {
            Some(*state)
        }
        News::Broken(_) => panic!("it broke"),
        _ => None,
    })
}

#[track_caller]
fn evaluate(pages: &Pages, tab: TabId, script: &str) -> String {
    let id = pages::next_id();
    pages.send(Order::Inspect(tab, id, pages::Inspection::Evaluate(script.into())));
    wait_for(pages, |news| match news {
        News::Inspected(_, own, result) if own == id => Some(result.unwrap()),
        News::Broken(_) => panic!("it broke"),
        _ => None,
    })
}

fn click(pages: &Pages, pane: PaneId, modifiers: Modifiers) {
    pages.send(Order::Pressed(pane, 5.0, 35.0, 0, modifiers, Instant::now()));
    pages.send(Order::Released(pane, 5.0, 35.0, 0, modifiers, Instant::now()));
}

#[test]
fn files_and_the_web_are_in_different_processes() {
    let (web, requests) = web();
    let path = std::env::temp_dir().join(format!("spook-kinds-{}.html", std::process::id()));
    let html = format!(
        "<title>file</title><body style='background: red'>
        <form method=post action='{web}form'><input type=hidden name=a value=b></form>
        <script>onclick = e => e.shiftKey ? location = '{web}file.zip' : document.forms[0].submit()</script>"
    );
    std::fs::write(&path, html).unwrap();
    let file = Url::from_file_path(&path).unwrap();

    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let (tab, pane) = (open(&pages, "first"), pages::next_id());
    pages.send(Order::Area(pane, Area { width: 40.0, height: 40.0, scale: 1.0 }));
    pages.send(Order::Show(pane, Some(tab)));
    let first = pages.as_apart().process_of(tab).unwrap();
    pages.send(Order::Navigate(tab, file, 2));
    // What played there is gone with the page, and what comes next is told after that.
    let gone = wait_for(&pages, |news| match news {
        News::Plays(of, None) if of == tab => Some(true),
        News::State(of, state) if of == tab && state.title == "file" => Some(false),
        _ => None,
    });
    assert!(gone);
    shows(&pages, pane, [255, 0, 0]);
    let files = pages.as_apart().process_of(tab).unwrap();
    assert_ne!(files, first);

    // A form goes to the web with all that it has, and as what it is: sent by a
    // page of somewhere else, not by the user.
    click(&pages, pane, Modifiers::default());
    titled(&pages, tab, "web");
    let head = requests.recv_timeout(LIMIT).unwrap();
    assert!(head.starts_with("POST /form") && head.ends_with("a=b"), "{head}");
    assert!(head.to_lowercase().contains("sec-fetch-site: cross-site"), "{head}");
    shows(&pages, pane, [0, 255, 0]);
    let usual = pages.as_apart().process_of(tab);
    assert!(usual != Some(files) && usual != Some(first));

    // The history leads back, and forward.
    pages.send(Order::Go(tab, -1));
    shows(&pages, pane, [255, 0, 0]);
    assert_eq!(pages.as_apart().process_of(tab), Some(files));
    pages.send(Order::Go(tab, 1));
    shows(&pages, pane, [0, 255, 0]);
    assert_eq!(pages.as_apart().process_of(tab), usual);
    let asked: Vec<String> = requests.try_iter().filter(|head| !head.contains("/favicon.ico")).collect();
    assert!(asked.is_empty(), "the page was still there: {asked:?}");

    // A file to save leaves the page where it was.
    pages.send(Order::Go(tab, -1));
    shows(&pages, pane, [255, 0, 0]);
    click(&pages, pane, Modifiers { shift: true, ..Modifiers::default() });
    let (has_file, is_done) = (Cell::new(false), Cell::new(false));
    wait_for(&pages, |news| {
        match news {
            News::Download(id, file) if id == tab => has_file.set(file.is_ok()),
            News::State(id, state) if id == tab => is_done.set(!state.is_loading),
            _ => {}
        }
        (has_file.get() && is_done.get()).then_some(())
    });
    assert_eq!(pages.as_apart().process_of(tab), Some(files));
    assert_eq!(evaluate(&pages, tab, "document.title"), "file");
    pages.send(Order::Close(tab));
    std::fs::remove_file(path).unwrap();
}

/// Whether the user, a link or a server leads there, and however they come back.
#[test]
fn sites_never_share_a_process() {
    let (web, requests) = web();
    let other = elsewhere_of(&web);
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let [tab, beside] = [(); 2].map(|()| {
        let tab = pages::next_id();
        pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
        tab
    });
    assert_eq!(pages.as_apart().count(), 0, "an empty tab needs none");
    go(&pages, tab, &format!("{web}one"), 1);
    arrives(&pages, tab, &format!("{web}one"));
    go(&pages, beside, &format!("{web}beside"), 1);
    arrives(&pages, beside, &format!("{web}beside"));
    let first = pages.as_apart().process_of(tab).unwrap();
    assert_eq!(pages.as_apart().process_of(beside), Some(first));

    go(&pages, tab, &format!("{other}two"), 2);
    let state = arrives(&pages, tab, &format!("{other}two"));
    assert!(state.followed >= 2);
    let second = pages.as_apart().process_of(tab).unwrap();
    assert_ne!(first, second);
    // The window knows all of the history, and the page only what is its own.
    let urls: Vec<&str> = state.visits.iter().map(|visit| visit.url.as_str()).collect();
    assert_eq!((urls, state.current), (vec![&*format!("{web}one"), &*format!("{other}two")], 1));
    assert_eq!(
        evaluate(&pages, tab, "[history.length, navigation.entries().length, document.referrer].join()"),
        "2,1,"
    );

    // A page leads to the other one, and back from there.
    evaluate(&pages, tab, &format!("window.mark = 1; location = '{web}three'; 0"));
    let state = arrives(&pages, tab, &format!("{web}three"));
    assert_eq!((state.visits.len(), state.current), (3, 2));
    assert_eq!(pages.as_apart().process_of(tab), Some(first));
    assert_eq!(evaluate(&pages, tab, "document.referrer"), other);
    requests.try_iter().for_each(drop);
    evaluate(&pages, tab, "history.back(); 0");
    let state = arrives(&pages, tab, &format!("{other}two"));
    assert_eq!((state.visits.len(), state.current), (3, 1));
    assert_eq!(evaluate(&pages, tab, "String(window.mark)"), "1", "it is the same page as before");
    pages.send(Order::Go(tab, -1));
    arrives(&pages, tab, &format!("{web}one"));
    // What comes now takes the place of all that was after it.
    go(&pages, tab, &format!("{other}four"), 3);
    let state = arrives(&pages, tab, &format!("{other}four"));
    assert_eq!((state.visits.len(), state.current, state.can_go(1)), (2, 1, false));
    assert_eq!(pages.as_apart().process_of(tab), Some(second));

    // Nothing stays once the tab is gone.
    pages.send(Order::Close(tab));
    assert_eq!((pages.as_apart().count(), pages.as_apart().process_of(beside)), (1, Some(first)));
}

/// Nobody is asked twice, and the site in between never gets the answer.
#[test]
fn redirects_lead_to_the_process_of_the_site() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (asked, requests) = channel();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = [0; 4096];
            let length = io::Read::read(&mut stream, &mut head).unwrap_or(0);
            let head = String::from_utf8_lossy(&head[..length]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
            let start = match path.as_str() {
                "/there" => format!("302 Found\r\nLocation: http://localhost:{port}/back"),
                "/back" => format!("302 Found\r\nLocation: http://127.0.0.1:{port}/end"),
                "/away" => format!("302 Found\r\nLocation: http://localhost:{port}/end"),
                _ => "200 OK\r\nContent-Type: text/html".to_owned(),
            };
            let body = format!("<title>{path}</title>");
            let text = format!(
                "HTTP/1.1 {start}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = io::Write::write_all(&mut stream, text.as_bytes());
            let _ = asked.send(path);
        }
    });
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let tab = pages::next_id();
    pages.send(Order::Open { tab, space: FIRST, is_private: false, history: None });
    let own = format!("http://127.0.0.1:{port}");
    go(&pages, tab, &format!("{own}/there"), 1);
    arrives(&pages, tab, &format!("{own}/end"));
    let first = pages.as_apart().process_of(tab);
    go(&pages, tab, &format!("{own}/away"), 2);
    let state = arrives(&pages, tab, &format!("http://localhost:{port}/end"));
    assert_ne!(pages.as_apart().process_of(tab), first);
    assert_eq!((state.visits.len(), state.current), (2, 1));
    let asked: Vec<String> = requests.try_iter().filter(|path| path != "/favicon.ico").collect();
    assert_eq!(asked, ["/there", "/back", "/end", "/away", "/end"]);
}

/// As pages to sign in with need it, which are of another site than who opens them.
#[test]
fn windows_of_different_sites_talk() {
    let (web, _requests) = web();
    let (web, other) = (web.trim_end_matches('/').to_owned(), elsewhere_of(web.trim_end_matches('/')));
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let (tab, pane) = (open(&pages, "first"), pages::next_id());
    pages.send(Order::Area(pane, Area { width: 40.0, height: 40.0, scale: 1.0 }));
    pages.send(Order::Show(pane, Some(tab)));
    go(&pages, tab, &format!("{web}/opener"), 2);
    arrives(&pages, tab, &format!("{web}/opener"));
    shows(&pages, pane, [0, 255, 0]);
    evaluate(&pages, tab, &format!(
        "window.heard = []; window.ported = []; onmessage = e => {{ heard.push([JSON.stringify(e.data), e.origin, e.source === popup].join(' '));
             if (e.ports[0]) {{ window.port = e.ports[0]; port.onmessage = e => ported.push(e.data) }} }}
         onmessageerror = e => heard.push('error ' + e.ports.length);
         onclick = () => window.popup = window.open('{other}/popup', 'named'); 0"
    ));
    click(&pages, pane, Modifiers::default());
    let popup = wait_for(&pages, |news| if let News::Opened { tab, .. } = news { Some(tab) } else { None });
    arrives(&pages, popup, &format!("{other}/popup"));
    assert_ne!(pages.as_apart().process_of(popup), pages.as_apart().process_of(tab));
    assert_eq!(
        evaluate(&pages, popup, "[name, opener.closed, opener === window].join()"),
        "named,false,false"
    );
    let until = |tab, script: &str, wanted: &str| {
        let end = Instant::now() + LIMIT;
        loop {
            let found = evaluate(&pages, tab, script);
            if found == wanted {
                return;
            }
            assert!(Instant::now() < end, "{script} is {found}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    // Only the right one gets what is for one site.
    evaluate(&pages, popup, &format!(
        "window.heard = []; onmessage = e => {{ heard.push(e.data + ' ' + e.origin); e.source.postMessage('back', e.origin) }};
         opener.postMessage('wrong', '{other}'); opener.postMessage(new MessageChannel().port1 && 'plain', '{web}');
         const channel = new MessageChannel(); channel.port2.postMessage('early');
         channel.port2.onmessage = e => {{ heard.push(e.data); e.ports[0]?.postMessage('reply') }};
         opener.postMessage('port', '*', [channel.port1]); opener.postMessage(new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])), '*');
         opener.postMessage({{a: [1, new Date(5)]}}, '*'); 0"
    ));
    until(
        tab,
        "heard.join('|')",
        &format!(
            "\"plain\" {other} true|\"port\" {other} true|error 0|{{\"a\":[1,\"1970-01-01T00:00:00.005Z\"]}} {other} true"
        ),
    );
    until(tab, "ported.join()", "early");
    evaluate(
        &pages,
        tab,
        &format!("heard = []; popup.postMessage('no', '{web}'); popup.postMessage('yes', '{other}'); 0"),
    );
    until(popup, "heard.join()", &format!("yes {web}"));
    until(tab, "heard.join()", &format!("\"back\" {other} true"));
    // A port goes on wherever its pages are, and can take others along.
    evaluate(
        &pages,
        tab,
        "heard = []; const more = new MessageChannel(); more.port1.onmessage = e => ported.push(e.data);
         port.postMessage('over port', [more.port2]); 0",
    );
    until(popup, "heard[1]", "over port");
    until(tab, "ported.join()", "early,reply");
    // It is still the same window once it is somewhere else.
    evaluate(&pages, tab, &format!("heard = []; popup.location = '{web}/back'; 0"));
    arrives(&pages, popup, &format!("{web}/back"));
    assert_eq!(pages.as_apart().process_of(popup), pages.as_apart().process_of(tab));
    evaluate(&pages, popup, "opener.postMessage('home', '*'); 0");
    until(tab, "heard.join()", &format!("\"home\" {web} true"));
    evaluate(&pages, popup, &format!("location = '{other}/again'; 0"));
    arrives(&pages, popup, &format!("{other}/again"));
    evaluate(&pages, popup, "opener.postMessage('again', '*'); 0");
    until(tab, "heard[1]", &format!("\"again\" {other} true"));
    // It can close itself, and who opened it sees that.
    evaluate(&pages, popup, "close(); 0");
    wait_for(&pages, |news| matches!(news, News::Closes(id) if id == popup).then_some(()));
    assert_eq!(evaluate(&pages, tab, "String(popup.closed)"), "false");
    pages.send(Order::Close(popup));
    until(tab, "String(popup.closed)", "true");
}

/// As a shop needs it, whose user pays elsewhere and comes back.
#[test]
fn what_a_tab_stored_outlives_its_process() {
    let (web, _requests) = web();
    let web = web.trim_end_matches('/');
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let tab = open(&pages, "first");
    let visit = |site: &str, order| {
        let url = format!("{}/page{order}", web.replace("127.0.0.1", site));
        go(&pages, tab, &url, order);
        arrives(&pages, tab, &url);
    };
    visit("shop.localhost", 2);
    evaluate(&pages, tab, "sessionStorage.basket = 'full'; 0");
    let first = pages.as_apart().process_of(tab);
    for (site, order) in ["a", "b", "c", "d", "e"].into_iter().zip(3..) {
        visit(&format!("{site}.localhost"), order);
        assert_eq!(evaluate(&pages, tab, "String(sessionStorage.basket)"), "undefined");
    }
    visit("shop.localhost", 8);
    assert_ne!(pages.as_apart().process_of(tab), first);
    assert_eq!(evaluate(&pages, tab, "String(sessionStorage.basket)"), "full");
}

/// Only what nobody misses goes, and comes back as it was.
#[test]
fn tabs_that_nobody_looks_at_go_beyond_the_limit() {
    let (web, _requests) = web();
    let web = web.trim_end_matches('/');
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    pages.as_apart().set_limits(6, Duration::ZERO);
    let visit = |site: &str, script: &str| {
        let tab = open(&pages, site);
        // It is not to go before it is what it should be.
        pages.send(Order::Keep(tab, true));
        let url = format!("{}/page", web.replace("127.0.0.1", &format!("{site}.localhost")));
        go(&pages, tab, &url, 2);
        arrives(&pages, tab, &url);
        evaluate(&pages, tab, script);
        pages.send(Order::Keep(tab, false));
        (tab, url)
    };
    let (plain, address) = visit("plain", "sessionStorage.kept = 'yes'; 0");
    let (typed, _) =
        visit("typed", "document.body.innerHTML = '<input>'; document.querySelector('input').value = 'a'; 0");
    let (objects, _) = visit("objects", "onbeforeunload = () => 'no'; 0");
    let (pinned, _) = visit("pinned", "0");
    pages.send(Order::Keep(pinned, true));
    let is_there = |tab| pages.as_apart().process_of(tab).is_some();
    assert!([plain, typed, objects, pinned].into_iter().all(is_there));
    let (last, _) = visit("last", "onbeforeunload = () => 'no'; 0");
    assert!(is_there(plain));
    // With the page that it opened with, this is one more than there may be.
    let (more, _) = visit("more", "onbeforeunload = () => 'no'; 0");
    let end = Instant::now() + LIMIT;
    while is_there(plain) {
        assert!(Instant::now() < end, "nothing went");
        let _ = pages.wait(Duration::from_millis(20));
    }
    // Nothing else can, so there are too many.
    let (another, _) = visit("another", "onbeforeunload = () => 'no'; 0");
    assert!([typed, objects, pinned, last, more, another].into_iter().all(is_there));
    pages.send(Order::Reload(plain));
    arrives(&pages, plain, &address);
    assert_eq!(evaluate(&pages, plain, "sessionStorage.kept"), "yes");
}

/// A server that does not answer leaves the page where it is, and the user can stop.
#[test]
fn the_last_page_stays_until_the_next_one_is_there() {
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nowhere = format!("http://localhost:{}/", silent.local_addr().unwrap().port());
    let (web, _requests) = web();
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let (tab, pane) = (open(&pages, "first"), pages::next_id());
    pages.send(Order::Area(pane, Area { width: 40.0, height: 40.0, scale: 1.0 }));
    pages.send(Order::Show(pane, Some(tab)));
    go(&pages, tab, &web, 2);
    shows(&pages, pane, [0, 255, 0]);
    let process = pages.as_apart().process_of(tab);
    go(&pages, tab, &nowhere, 3);
    let loads = |is_loading| {
        wait_for(&pages, |news| match news {
            News::State(id, state) if id == tab && state.is_loading == is_loading && state.followed >= 3 => {
                Some(*state)
            }
            _ => None,
        })
    };
    let state = loads(true);
    assert_eq!((state.target, state.url), (Url::parse(&nowhere).ok(), Url::parse(&web).ok()));
    assert_eq!(pages.as_apart().process_of(tab), process);
    evaluate(&pages, tab, "document.body.style.background = 'blue'; 0");
    shows(&pages, pane, [0, 0, 255]);
    pages.send(Order::Stop(tab));
    assert_eq!(loads(false).visits.len(), 2);
    assert_eq!((pages.as_apart().process_of(tab), evaluate(&pages, tab, "location.href")), (process, web));
}

#[test]
fn private_tabs_have_their_own_process() {
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let usual = open(&pages, "usual");
    let private = open_in(&pages, "private", FIRST, true);
    assert_ne!(pages.as_apart().process_of(private).unwrap(), pages.as_apart().process_of(usual).unwrap());
    pages.send(Order::Close(private));
    assert_eq!(pages.as_apart().count(), 1);
}

/// Nor with private tabs, whatever pages open and wherever tabs go.
#[test]
fn spaces_never_share_a_process() {
    let path = std::env::temp_dir().join(format!("spook-spaces-{}.html", std::process::id()));
    std::fs::write(&path, "<title>file</title>").unwrap();
    let file = Url::from_file_path(&path).unwrap();
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let opens = "opens</title><script>onclick = () => window.open('data:text/html,<title>new</title>')\
        </script><title>";
    let ((web, _requests), mut tabs) = (web(), Vec::new());
    for (space, is_private) in [(FIRST, false), (4, false), (9, false), (4, true), (FIRST, true)] {
        pages.send(Order::Space(space, None));
        let whose = if is_private { Whose::Private } else { Whose::Space(space) };
        let (tab, pane) = (open_in(&pages, "one", space, is_private), pages::next_id());
        let url = Url::parse(&format!("data:text/html,<title>{opens}</title>")).unwrap();
        pages.send(Order::Area(pane, Area { width: 40.0, height: 40.0, scale: 1.0 }));
        pages.send(Order::Show(pane, Some(tab)));
        pages.send(Order::Navigate(tab, url, 2));
        titled(&pages, tab, "opens");
        click(&pages, pane, Modifiers::default());
        let opened =
            |news| if let News::Opened { opener, tab, .. } = news { Some((opener, tab)) } else { None };
        let (opener, new) = wait_for(&pages, opened);
        assert_eq!(opener, tab);
        assert_eq!(pages.as_apart().process_of(new), pages.as_apart().process_of(tab));
        let other = open_in(&pages, "two", space, is_private);
        pages.send(Order::Navigate(other, file.clone(), 2));
        titled(&pages, other, "file");
        // This one goes to a file and back to the web.
        let back = open_in(&pages, "three", space, is_private);
        pages.send(Order::Navigate(back, file.clone(), 2));
        titled(&pages, back, "file");
        pages.send(Order::Navigate(back, Url::parse(&web).unwrap(), 3));
        titled(&pages, back, "web");
        tabs.extend([(whose, 0, tab), (whose, 0, new), (whose, 1, other), (whose, 2, back)]);
    }
    // All of them are still where they were.
    let mut served: HashMap<u64, HashSet<(Whose, u8)>> = HashMap::new();
    for (whose, home, tab) in tabs {
        served.entry(pages.as_apart().process_of(tab).unwrap()).or_default().insert((whose, home));
    }
    // All private tabs count as one.
    assert_eq!(served.len(), 4 * 2 + 5);
    assert!(served.values().all(|whose| whose.len() == 1), "{served:?}");
    std::fs::remove_file(path).unwrap();
}

/// Whoever deletes the files of a space has to know that nothing has them open.
#[test]
fn spaces_are_closed_once_nothing_uses_them() {
    let directory = std::env::temp_dir().join(format!("spook-closed-{}", std::process::id()));
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    pages.send(Order::Space(3, Some(directory.clone())));
    let (stays, _) = (open(&pages, "stays"), open_in(&pages, "goes", 3, false));
    let private = open_in(&pages, "private", 3, true);
    assert!(!services(Some(&directory)).browser.keeps_data());
    pages.send(Order::CloseSpace(3));
    wait_for(&pages, |news| matches!(news, News::SpaceClosed(3)).then_some(()));
    assert!(services(Some(&directory)).browser.keeps_data());
    assert!(pages.as_apart().process_of(stays).is_some() && pages.as_apart().process_of(private).is_some());
    assert_eq!(pages.as_apart().count(), 2);
    std::fs::remove_dir_all(directory).unwrap();
}

/// What a page has just stored is there after its process ended.
#[test]
fn processes_write_everything_before_they_end() {
    let directory = std::env::temp_dir().join(format!("spook-written-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let html = "<title>wait</title><script>
        const request = indexedDB.open('db');
        request.onupgradeneeded = () => request.result.createObjectStore('all');
        request.onsuccess = () => {
            const all = request.result.transaction('all', 'readwrite').objectStore('all');
            all.get(1).onsuccess = event => {
                const known = [event.target.result, localStorage.known].join();
                all.put(location.search, 1).onsuccess = () => {
                    localStorage.known = location.search;
                    document.title = known;
                };
            };
        };</script>";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let web = format!("http://localhost:{}/", listener.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = io::Read::read(&mut stream, &mut [0; 4096]);
            let _ = io::Write::write_all(
                &mut stream,
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{html}",
                    html.len()
                )
                .as_bytes(),
            );
        }
    });
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    pages.send(Order::Space(5, Some(directory.clone())));
    // The process of a space that is not in front ends with its last tab.
    let stays = open(&pages, "stays");
    pages.send(Order::Show(1, Some(stays)));
    for (now, known) in [("?a", ","), ("?b", "?a,?a"), ("?c", "?b,?b")] {
        let tab = pages::next_id();
        pages.send(Order::Open { tab, space: 5, is_private: false, history: None });
        pages.send(Order::Navigate(tab, Url::parse(&format!("{web}{now}")).unwrap(), 1));
        titled(&pages, tab, known);
        pages.send(Order::Close(tab));
        assert_eq!(pages.as_apart().count(), 1);
        // The next one would only find what is written.
        std::thread::sleep(Duration::from_millis(500));
    }
    drop(pages);
    std::fs::remove_dir_all(directory).unwrap();
}

/// Processes have no sound card, and films go by what the browser plays.
#[test]
fn films_are_heard() {
    are_heard("webm", include_bytes!("../../../../crates/media/tests/flash-vp9-opus.webm"));
}

/// Only another process can decode these, and the browser has to start it.
#[cfg(target_os = "macos")]
#[test]
fn films_that_the_system_decodes_are_heard() {
    are_heard("mp4", include_bytes!("../../../../crates/media/tests/flash-h264-aac.mp4"));
}

fn are_heard(kind: &str, film: &[u8]) {
    let path = std::env::temp_dir().join(format!("spook-heard-{kind}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("film"), film).unwrap();
    let html = "<title>film</title><body><video src=film></video><script>
        const film = document.querySelector('video');
        onclick = () => film.play().catch(error => document.title = error);
        film.onended = () => document.title = 'ended';</script>";
    std::fs::write(path.join("film.html"), html).unwrap();

    let (sender, begins) = channel();
    let mixer = Arc::new(Mixer::new(move || _ = sender.send(())));
    let pages = Pages::apart(Arc::new(|| {}), None, Some(mixer.clone())).unwrap();
    let (tab, pane) = (open(&pages, "one"), pages::next_id());
    pages.send(Order::Area(pane, Area { width: 40.0, height: 40.0, scale: 1.0 }));
    pages.send(Order::Show(pane, Some(tab)));
    pages.send(Order::Navigate(tab, Url::from_file_path(path.join("film.html")).unwrap(), 2));
    titled(&pages, tab, "film");
    assert!(mixer.is_silent());
    pages.send(Order::Pressed(pane, 5.0, 35.0, 0, Modifiers::default(), Instant::now()));
    pages.send(Order::Released(pane, 5.0, 35.0, 0, Modifiers::default(), Instant::now()));
    begins.recv_timeout(LIMIT).unwrap();
    let (start, mut at, mut heard) = (Instant::now(), Duration::ZERO, 0);
    // As a sound card does it, until nothing plays any more.
    while !mixer.is_silent() {
        assert!(start.elapsed() < LIMIT);
        let mut moments = [[0.0; 2]; 480];
        mixer.mix_into(&mut moments, start + at);
        heard += moments.iter().filter(|moment| moment[0].abs() > 0.01).count();
        at += Duration::from_millis(10);
        std::thread::sleep((start + at).saturating_duration_since(Instant::now()));
    }
    assert!(heard > 1000, "{heard}");
    titled(&pages, tab, "ended");
    std::fs::remove_dir_all(path).unwrap();
}

type Said = mpsc::Receiver<(ToPages, Vec<Handle>)>;

/// The sandbox leaves fonts alone.
#[test]
fn pages_have_all_fonts() {
    let html = "<body><script>
        const context = document.createElement('canvas').getContext('2d');
        document.title = ['serif', 'sans-serif', 'monospace', 'cursive', 'fantasy', 'math'].map(font => {
            context.font = '40px ' + font;
            return ['Wide', '\\u6f22', '\\u{1f600}', '\\u05d0'].map(text => context.measureText(text).width);
        }).join();
    </script>";
    let mut page = spook_engine::Page::new(100.0, 100.0);
    page.load_html(html, None);
    page.run_until(LIMIT, &mut |page| !page.title().is_empty());

    assert!(page.title().len() > 40, "{}", page.title());
    let pages = Pages::apart(Arc::new(|| {}), None, None).unwrap();
    let tab = open(&pages, "first");
    let mut url = Url::parse("data:text/html,").unwrap();
    url.set_path(&format!("text/html,{}", html.replace('%', "%25").replace('#', "%23")));
    pages.send(Order::Navigate(tab, url, 2));
    titled(&pages, tab, page.title());
}

/// The browser, with this test as the process.
fn ear() -> (Ear, Said, mpsc::Receiver<Event>) {
    let ((say, said), (events, inbox)) = (channel(), channel());
    let child = Command::new("true").spawn().unwrap();
    let tabs = [1, 2].map(|tab| (tab, Tab { whose: Whose::Space(FIRST) })).into();
    let shown = [(1, Url::parse("https://example.org/a").unwrap())].into();
    let known = Known { tabs, shown, panes: [(7, 1)].into(), ..Known::default() };
    let voice = Voice(Arc::new(Mutex::new(Some(say))));
    let home = Home::Site("https://example.org".to_owned());
    let ear = Ear {
        number: 3,
        group: Group { whose: Whose::Space(FIRST), home: home.clone(), alone: None },
        sound: asks_for_sound(&voice),
        speakers: None,
        voice,
        child: Arc::new(Mutex::new(child)),
        known: Arc::new(Mutex::new(known)),
        events,
        wake: Arc::new(|| {}),
        files: HashMap::new(),
        decoders: Decoders::default(),
        challenges: Challenges::default(),
        rules: Rules::of(home),
        saves: Arc::default(),
    };
    (ear, said, inbox)
}

fn broken(messages: impl IntoIterator<Item = FromPages>) -> String {
    // What is given to the pages stays open.
    let (mut ear, _said, _inbox) = ear();
    let result = messages.into_iter().try_for_each(|message| ear.hear(message));
    result.unwrap_err().to_string().replace("the other process broke the rules: ", "")
}

#[test]
fn pages_that_lie_are_found_out() {
    let opened = |tab| FromPages::News(News::Opened { opener: 1, tab, is_in_front: true });
    let own = (3 << NUMBERS) + 1;
    assert_eq!(broken([opened(2)]), "a tab has the number of another one");
    assert_eq!(broken([opened(4 << NUMBERS)]), "a tab has the number of another one");
    assert_eq!(broken([opened(own), opened(own)]), "a tab has the number of another one");
    assert_eq!(broken([FromPages::Hello(VERSION)]), "it started already");
    let url = Url::parse("https://example.org/a").unwrap();
    assert_eq!(broken([FromPages::Sound(vec![[0.0; 2]], false)]), "nobody asked for so much sound");
    let file = |id| FromPages::Download { tab: 1, id, file: Ok((url.clone(), "a".into(), None)) };
    assert_eq!(broken([file(1), file(1)]), "there are too many downloads");
}

#[test]
fn frames_have_to_fit() {
    let (mut ear, _said, inbox) = ear();
    let area = |width| Area { width, height: 10.0, scale: 2.0 };
    let (message, handles) = lock(&ear.known).canvas(7, area(20.0)).unwrap();
    let ToPages::Canvas(7, (40, 20), ids) = message else { panic!() };
    assert_eq!((ids.len(), handles.len()), (2, 2));
    assert!(lock(&ear.known).canvas(7, area(20.0)).is_none());
    let frame = |id, area| FromPages::Frame { pane: 7, tab: 1, area, id, changed: None, asked: None };
    ear.hear(frame(ids[1], area(20.0))).unwrap();
    assert!(
        matches!(inbox.recv().unwrap(), Event::News(3, News::Frame(7, frame)) if frame.pixels.len() == 3200)
    );
    // The window still looks at it.
    assert!(ear.hear(frame(ids[1], area(20.0))).is_err());
    // Those of an earlier size are only late.
    ear.hear(frame(ids[1] + 100, area(20.0))).unwrap();
    assert!(inbox.try_recv().is_err());
    assert!(ear.hear(frame(ids[0], area(1e9))).is_err());
}

#[test]
fn pages_only_speak_for_their_tabs() {
    let (mut ear, said, inbox) = ear();
    let url = Url::parse("https://example.org/a").unwrap();
    ear.hear(FromPages::News(News::Closes(9))).unwrap();
    ear.hear(FromPages::News(News::Copied(7, "nobody wanted this".to_owned().into()))).unwrap();
    ear.hear(FromPages::News(News::SiteData(7, Vec::new()))).unwrap();
    let dialog = || Dialog::Alert("hello".into());
    ear.hear(FromPages::Asks { tab: 9, id: 4, dialog: dialog(), url: None, can_block: false }).unwrap();
    assert!(matches!(said.try_recv().unwrap().0, ToPages::Answer(4, None)));
    ear.hear(FromPages::Wants { tab: 9, power: Power::Clipboard, url: url.clone(), id: 5, is_item: false })
        .unwrap();
    assert!(matches!(said.try_recv().unwrap().0, ToPages::Paste(5, None)));
    ear.hear(FromPages::News(News::Opened { opener: 9, tab: (3 << NUMBERS) + 5, is_in_front: true }))
        .unwrap();
    assert!(matches!(said.try_recv().unwrap().0, ToPages::Order(Order::Close(_))));
    assert!(inbox.try_recv().is_err());
    // Those that are there are heard, and get one answer.
    ear.hear(FromPages::Asks { tab: 1, id: 6, dialog: dialog(), url: None, can_block: false }).unwrap();
    let Event::News(_, News::Asks(1, question)) = inbox.recv().unwrap() else { panic!() };
    question.answer.send(Answer::Yes("yes".into()));
    assert!(matches!(said.try_recv().unwrap().0, ToPages::Answer(6, Some(Answer::Yes(_)))));
    assert!(said.try_recv().is_err());
    // Names of files lead nowhere else.
    let file = Ok((url, "../../.profile".to_owned(), Some(3)));
    ear.hear(FromPages::Download { tab: 1, id: 8, file }).unwrap();
    ear.hear(FromPages::File(8, b"abc".to_vec())).unwrap();
    ear.hear(FromPages::EndFile(8, Ok(()))).unwrap();
    let Event::News(_, News::Download(1, Ok(mut file))) = inbox.recv().unwrap() else { panic!() };
    assert_eq!(file.name, "profile");
    let mut text = String::new();
    io::Read::read_to_string(&mut file.body, &mut text).unwrap();
    assert_eq!(text, "abc");
}

#[test]
fn the_web_does_not_get_to_files() {
    let url = |text| Url::parse(text).unwrap();
    let state = |tab, url: Url| {
        let visits = vec![Visit { url, title: String::new(), scroll: 0.0 }];
        FromPages::News(News::State(tab, State { visits, ..State::default() }.into()))
    };
    let lie = "a page says that it is of another site";
    assert_eq!(broken([state(1, url("file:///home/other.html"))]), lie);
    assert_eq!(broken([state(1, url("view-source:file:///home/other.html"))]), lie);
    assert_eq!(broken([state(1, url("https://example.com/"))]), lie);
    assert_eq!(broken([state(1, url("data:text/html,a"))]), lie);
    let leaves = |url| FromPages::News(News::Leaves(1, Departure::to(url)));
    let lie = "a page leaves for where it may not go";
    assert_eq!(broken([leaves(url("file:///home/other.html"))]), lie);
    assert_eq!(broken([leaves(elsewhere(4))]), lie);
    let (mut ear, _said, inbox) = ear();
    // Of the others in the history, it only knows that they are there.
    ear.hear(state(2, elsewhere(4))).unwrap();
    assert!(matches!(inbox.try_recv(), Ok(Event::News(3, News::State(2, _)))));
    // Who sends the user somewhere is who it is.
    let mut departure = Departure::to(url("https://example.com/"));
    departure.request.client = Some(url("https://example.net/"));
    departure.request.referrer = departure.request.client.clone();
    ear.hear(FromPages::News(News::Leaves(1, departure))).unwrap();
    let Ok(Event::News(3, News::Leaves(1, departure))) = inbox.try_recv() else { panic!() };
    assert_eq!((departure.request.client, departure.request.referrer), (Url::parse("data:,").ok(), None));
    ear.hear(FromPages::News(News::Blocked(1, url("file:///home/other.html")))).unwrap();
    assert!(inbox.try_recv().is_err());
    let context = Context { link: Some(url("file:///home/other.html")), ..Context::default() };
    ear.hear(FromPages::News(News::Menu(7, (0.0, 0.0), context.into()))).unwrap();
    assert!(
        matches!(inbox.try_recv(), Ok(Event::News(3, News::Menu(_, _, context))) if context.link.is_none())
    );
    // Nobody shows a page of this process there.
    ear.hear(FromPages::News(News::Link(8, None))).unwrap();
    assert!(inbox.try_recv().is_err());
}

/// The browser goes by what the user said, not by what a page says of it.
#[test]
fn only_the_user_gives_permissions() {
    let url = |text| Url::parse(text).unwrap();
    let (mut ear, said, inbox) = ear();
    let can = vec![Permission::Location, Permission::Notifications];
    lock(&ear.known).agreed = Agreed::new(can);
    let site = url("https://example.org/a");
    let seeks = |id| FromPages::Seeks { tab: 1, id, is_exact: false, after: 0.0 };
    let shows = |id| {
        let notice = Notice { id, title: "é".repeat(MAX_NOTICE), ..Notice::default() };
        FromPages::News(News::Notices(1, site.clone(), NoticeOrder::Show(notice)))
    };
    let no = Err(NoPlace::Denied);
    ear.hear(seeks(1)).unwrap();
    assert!(matches!(said.try_recv(), Ok((ToPages::Place(1, place), _)) if place == no));
    ear.hear(shows(4)).unwrap();
    let failed = said.try_recv();
    assert!(matches!(failed, Ok((ToPages::Order(Order::Noticed(1, 4, Noticed::Failed)), _))));
    // Files are nothing that a page of the web can ask in the name of.
    let file = url("file:///home/other.html");
    ear.hear(FromPages::Wants { tab: 1, power: Power::Location, url: file, id: 2, is_item: false }).unwrap();
    assert!(matches!(said.try_recv(), Ok((ToPages::Permit(2, Permit::Denied), _))));
    assert!(inbox.try_recv().is_err());

    let all = Power::ALL.map(|power| (power.name().to_owned(), true));
    let agreed = [(site.origin().ascii_serialization(), all.into())].into();
    lock(&ear.known).agreed.note(Whose::Space(FIRST), agreed);
    // That is only so while the user sees that site.
    lock(&ear.known).shown.insert(1, url("https://example.com/"));
    ear.hear(seeks(3)).unwrap();
    assert!(matches!(said.try_recv(), Ok((ToPages::Place(3, place), _)) if place == no));
    lock(&ear.known).shown.insert(1, site.clone());
    ear.hear(shows(5)).unwrap();
    let Ok(Event::News(_, News::Notices(_, _, NoticeOrder::Show(notice)))) = inbox.try_recv() else {
        panic!()
    };
    assert_eq!(notice.title.len(), MAX_NOTICE);
    let mut seeker = |id| {
        ear.hear(seeks(id)).unwrap();
        let Ok(Event::News(_, News::Seeks(1, seeker))) = inbox.try_recv() else { panic!() };
        seeker
    };
    let place = Place { latitude: 7.5, ..Place::default() };
    seeker(6).tell(Ok(place));
    assert!(matches!(said.try_recv(), Ok((ToPages::Place(6, Ok(found)), _)) if found == place));
    // The system does not look for the user any longer than somebody waits.
    let (one, other) = (seeker(7), seeker(8));
    ear.hear(FromPages::StopsSeeking(7)).unwrap();
    assert!(!one.is_wanted() && other.is_wanted());
    lock(&ear.known).forget(1);
    assert!(!other.is_wanted());
}

/// What the user said in one space says nothing about others.
#[test]
fn only_the_browser_decides_who_films() {
    let (mut ear, said, inbox) = ear();
    let site = Url::parse("https://example.org/a").unwrap();
    let allow = |ear: &Ear, powers: &[Power]| {
        let all = powers.iter().map(|power| (power.name().to_owned(), true)).collect();
        let agreed = [(site.origin().ascii_serialization(), all)].into();
        lock(&ear.known).agreed.note(Whose::Space(FIRST), agreed);
    };
    lock(&ear.known).agreed = Agreed::new(vec![Permission::Camera, Permission::Microphone]);
    let list = |ear: &mut Ear| {
        ear.hear(FromPages::ListsDevices { tab: 1, id: 1 }).unwrap();
        let Ok((ToPages::Devices(1, all), _)) = said.try_recv() else { panic!() };
        all.into_iter().map(|device| (device.id, device.name)).collect::<Vec<_>>()
    };
    let own = |id: &str, name: &str| (id.to_owned(), name.to_owned());
    // The process never hears what the system calls them, nor their names before it may.
    assert_eq!(list(&mut ear), [own("0", ""), own("1", "")]);
    allow(&ear, &[Power::Camera]);
    assert_eq!(list(&mut ear), [own("0", "Made-up camera"), own("1", "")]);

    let mode = Some(Mode { size: [64, 48], rate: 30.0 });
    let opens = |ear: &mut Ear, tab, device: &str, mode| {
        ear.hear(FromPages::OpensDevice { tab, id: 2, device: device.to_owned(), mode, is_clean: false })
            .unwrap();
        let Ok((ToPages::Opened(2, result), mut handles)) = said.try_recv() else { panic!() };
        assert_eq!((result.is_ok(), handles.len()), (!handles.is_empty(), usize::from(result.is_ok())));
        handles.pop()
    };
    let lamps = || {
        let records =
            |event| if let Event::News(_, News::Records(1, records)) = event { Some(records) } else { None };
        inbox.try_iter().filter_map(records).last()
    };
    // The microphone, a tab that nobody sees or that is not there, and no device.
    assert!(opens(&mut ear, 1, "1", None).is_none());
    // One cannot pass for the other.
    assert!(opens(&mut ear, 1, "1", mode).is_none() && opens(&mut ear, 1, "0", None).is_none());
    assert!(opens(&mut ear, 2, "0", mode).is_none() && opens(&mut ear, 9, "0", mode).is_none());
    assert!(opens(&mut ear, 1, "camera", mode).is_none() && opens(&mut ear, 1, "7", mode).is_none());
    lock(&ear.known).panes.clear();
    assert!(opens(&mut ear, 1, "0", mode).is_none());
    lock(&ear.known).panes.insert(7, 1);
    assert_eq!(lamps(), None);

    let wait = |wanted| {
        let start = Instant::now();
        while lamps() != Some(wanted) {
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    // It shows for as long as the process has the channel, whatever that says.
    let state = |url: &Url| {
        let state = State { url: Some(url.clone()), ..State::default() };
        FromPages::News(News::State(1, state.into()))
    };
    let camera = opens(&mut ear, 1, "0", mode).unwrap();
    assert_eq!(lamps(), Some([true, false]));
    ear.hear(state(&site)).unwrap();
    let told = inbox.try_iter().find_map(|event| match event {
        Event::News(_, News::State(1, state)) => Some(state.records),
        _ => None,
    });
    assert_eq!(told, Some([true, false]));
    drop(camera);
    wait([false; 2]);

    // The browser closes it if the process does not.
    let _first = opens(&mut ear, 1, "0", mode).unwrap();
    ear.hear(state(&Url::parse("https://other.example.org/").unwrap())).unwrap();
    wait([false; 2]);
    ear.hear(state(&site)).unwrap();
    let _second = opens(&mut ear, 1, "0", mode).unwrap();
    allow(&ear, &[]);
    let over = lock(&ear.known).may_not_record();
    assert_eq!(over.len(), 1);
    end(over);
    wait([false; 2]);
    assert!(opens(&mut ear, 1, "0", mode).is_none());
}

#[test]
fn permissions_go_by_where_a_tab_is_from() {
    let (mut ear, said, inbox) = ear();
    let site = Url::parse("https://example.org/a").unwrap();
    let says = |is_fine| -> crate::powers::Said {
        let all = Power::ALL.map(|power| (power.name().to_owned(), is_fine));
        [(site.origin().ascii_serialization(), all.into())].into()
    };
    let mut known = lock(&ear.known);
    known.agreed = Agreed::new(vec![Permission::Location]);
    known.agreed.note(Whose::Space(5), says(true));
    for (tab, whose) in [(11, Whose::Space(5)), (12, Whose::Private), (13, Whose::Space(6))] {
        known.tabs.insert(tab, Tab { whose });
        known.shown.insert(tab, site.clone());
    }
    drop(known);
    let seeks = |tab| FromPages::Seeks { tab, id: tab, is_exact: false, after: 0.0 };
    let opened = (3 << NUMBERS) + 7;
    ear.hear(FromPages::News(News::Opened { opener: 12, tab: opened, is_in_front: true })).unwrap();
    inbox.try_recv().unwrap();
    lock(&ear.known).shown.insert(opened, site.clone());
    for tab in [12, 13, opened] {
        ear.hear(seeks(tab)).unwrap();
        assert!(matches!(said.try_recv(), Ok((ToPages::Place(_, Err(NoPlace::Denied)), _))), "{tab}");
    }
    ear.hear(seeks(11)).unwrap();
    assert!(matches!(inbox.try_recv(), Ok(Event::News(_, News::Seeks(11, _)))));
    // Private windows go by what was said there, but never have notifications.
    lock(&ear.known).agreed = Agreed::new(vec![Permission::Location, Permission::Notifications]);
    lock(&ear.known).agreed.note(Whose::Private, says(true));
    ear.hear(seeks(12)).unwrap();
    assert!(matches!(inbox.try_recv(), Ok(Event::News(_, News::Seeks(12, _)))));
    let notice = NoticeOrder::Show(Notice { id: 2, ..Notice::default() });
    ear.hear(FromPages::News(News::Notices(12, site.clone(), notice))).unwrap();
    assert!(inbox.try_recv().is_err());
}

/// Pages say themselves whether the user did something, so that is not enough.
#[test]
fn pages_do_not_take_the_screen_or_the_mouse_by_themselves() {
    let (mut ear, _said, inbox) = ear();
    let wants = |ear: &mut Ear| {
        let url = Some(Url::parse("https://example.org/a").unwrap());
        let state = pages::State { url, fullscreen: true, pointer_lock: true, ..pages::State::default() };
        ear.hear(FromPages::News(News::State(1, state.into()))).unwrap();
        let Ok(Event::News(_, News::State(1, state))) = inbox.try_recv() else { panic!() };
        [state.fullscreen, state.pointer_lock]
    };
    assert_eq!(wants(&mut ear), [false; 2]);
    lock(&ear.known).acted.insert(1, Instant::now());
    assert_eq!(wants(&mut ear), [true; 2]);
    // It keeps them later, until the user wants something else.
    lock(&ear.known).acted.clear();
    assert_eq!(wants(&mut ear), [true; 2]);
    lock(&ear.known).let_go(1, 1);
    assert_eq!(wants(&mut ear), [true, false]);
}

/// What a page without a site may do is not written down.
#[test]
fn pages_without_a_site_are_asked_about_each_time() {
    let (mut ear, said, inbox) = ear();
    ear.group.home = Home::Nobody;
    lock(&ear.known).agreed = Agreed::new(vec![Permission::Location]);
    let url = Url::parse("data:text/html,a").unwrap();
    lock(&ear.known).shown.insert(1, url.clone());
    let seeks = |id| FromPages::Seeks { tab: 1, id, is_exact: true, after: 0.0 };
    ear.hear(seeks(1)).unwrap();
    assert!(matches!(said.try_recv(), Ok((ToPages::Place(1, Err(NoPlace::Denied)), _))));
    ear.hear(FromPages::Wants { tab: 1, power: Power::Location, url: url.clone(), id: 2, is_item: false })
        .unwrap();
    let Ok(Event::News(_, News::Wants(1, _, _, Reply::Permit(tell)))) = inbox.try_recv() else { panic!() };
    tell(Permit::Granted);
    assert!(matches!(said.try_recv(), Ok((ToPages::Permit(2, Permit::Granted), _))));
    ear.hear(seeks(3)).unwrap();
    assert!(matches!(inbox.try_recv(), Ok(Event::News(_, News::Seeks(1, _)))));
}

/// What the user agreed to on one site does not count while another is shown.
#[test]
fn permissions_are_for_what_the_user_sees() {
    let url = |text| Url::parse(text).unwrap();
    let (mut ear, said, inbox) = ear();
    let (shown, other) = (url("https://example.org/b"), url("https://example.com/"));
    let all: BTreeMap<_, _> = Power::ALL.map(|power| (power.name().to_owned(), true)).into();
    let agreed = [&shown, &other].map(|url| (url.origin().ascii_serialization(), all.clone()));
    let mut known = lock(&ear.known);
    known.agreed = Agreed::new(vec![Permission::Location, Permission::Notifications]);
    known.agreed.note(Whose::Space(FIRST), agreed.into());
    drop(known);
    let mut try_all = |url: &Url| {
        let notice = NoticeOrder::Show(Notice { id: 2, ..Notice::default() });
        let wants =
            FromPages::Wants { tab: 1, power: Power::Clipboard, url: url.clone(), id: 3, is_item: false };
        for message in [FromPages::News(News::Notices(1, url.clone(), notice)), wants] {
            ear.hear(message).unwrap();
        }
        inbox.try_iter().count()
    };
    assert_eq!(try_all(&other), 0);
    assert_eq!(said.try_iter().count(), 2);
    assert_eq!(try_all(&shown), 2);
}

#[test]
fn only_servers_ask_for_passwords() {
    let (mut ear, _said, inbox) = ear();
    let url = Url::parse("https://example.org/a").unwrap();
    let sign_in = Some(SignIn { url: url.clone(), realm: "a".into(), is_again: false });
    let state = pages::State { url: Some(url), sign_in, ..pages::State::default() };
    ear.hear(FromPages::News(News::State(1, state.into()))).unwrap();
    let Ok(Event::News(_, News::State(1, state))) = inbox.try_recv() else { panic!() };
    assert!(state.sign_in.is_none() && lock(&ear.known).sign_ins.is_empty());
}

#[test]
fn pages_do_not_save_files_without_end() {
    let (mut ear, said, inbox) = ear();
    let mut save = |id| {
        let file = Err("it did not work".to_owned());
        ear.hear(FromPages::Download { tab: 1, id, file }).unwrap();
        inbox.try_recv().is_ok()
    };
    assert!((0..pages::MAX_FILES as u64).all(&mut save));
    assert!(!save(50) && !save(51));
    assert!(matches!(said.try_recv(), Ok((ToPages::StopFile(50), _))));
}

/// Nor what is in the clipboard, unless the user pastes there.
#[test]
fn pages_only_hear_of_what_the_user_pastes() {
    let (mut ear, said, inbox) = ear();
    let pastes = |id| FromPages::Pastes { tab: 1, id };
    ear.hear(pastes(1)).unwrap();
    assert!(matches!(said.try_recv(), Ok((ToPages::PasteItem(1, None), _))));
    lock(&ear.known).pastes.note(1);
    ear.hear(pastes(2)).unwrap();
    let Ok(Event::News(_, News::PasteRequested(request))) = inbox.try_recv() else { panic!() };
    request.reply.send("text".to_owned().into());
    assert!(matches!(said.try_recv(), Ok((ToPages::PasteItem(2, Some(_)), _))));
    // Once for each time.
    ear.hear(pastes(3)).unwrap();
    assert!(inbox.try_recv().is_err());
}

/// The system shows this, so it has to make sense.
#[test]
fn what_plays_is_told_within_limits() {
    let (mut ear, _said, inbox) = ear();
    let now = NowPlaying {
        title: "ä".repeat(MAX_NOTICE),
        artist: "Somebody".to_owned(),
        album: String::new(),
        artwork: ["file:///etc/passwd", "https://example.org/a.png", "?"]
            .map(|url| [url, "", ""].map(str::to_owned))
            .into(),
        is_playing: true,
        duration: Some(f64::INFINITY),
        position: f64::NAN,
        since: Instant::now(),
        rate: f64::NEG_INFINITY,
        can: Can::default(),
    };
    ear.hear(FromPages::News(News::Plays(9, Some(Box::new(now.clone()))))).unwrap();
    assert!(inbox.try_recv().is_err());
    ear.hear(FromPages::News(News::Plays(1, Some(Box::new(now))))).unwrap();
    let Ok(Event::News(_, News::Plays(1, Some(told)))) = inbox.try_recv() else { panic!() };
    assert_eq!((told.title.len(), told.artist.as_str(), told.artwork.len()), (MAX_NOTICE, "Somebody", 1));
    assert_eq!((told.duration, told.position, told.rate), (None, 0.0, 1.0));
}

/// Each press counts, but only where it was, and not forever.
#[test]
fn every_press_is_good_for_one_answer() {
    let mut presses = Presses::default();
    presses.note(1);
    presses.note(1);
    presses.note(2);
    assert!(!presses.take(&3));
    assert!(presses.take(&1) && presses.take(&1) && !presses.take(&1));
    assert!(presses.take(&2));
    if let Some(old) = Instant::now().checked_sub(Presses::<u64>::LIMIT) {
        presses.0.push_back((1, old));
        assert!(!presses.take(&1));
    }
}

/// The names of files that the user drags over a page are none of its business, and
/// it cannot have the browser open others.
#[test]
fn pages_do_not_say_which_files_were_dropped() {
    let (mut ear, _said, inbox) = ear();
    let real = PathBuf::from("/home/me/real.png");
    let dropped = Dropped { paths: vec![real.clone()], at: [1.0, 2.0], modifiers: Modifiers::default() };
    assert_eq!(unnamed(dropped.clone()).paths, [PathBuf::from("file.png")]);
    let lie = || vec![PathBuf::from("/etc/passwd")];
    let wants = || FromPages::News(News::WantsDropped(1, Dropped { paths: lie(), ..dropped.clone() }));
    let leaves = || FromPages::News(News::LeavesDropped(1, lie()));
    ear.hear(wants()).unwrap();
    ear.hear(leaves()).unwrap();
    assert!(inbox.try_recv().is_err());
    lock(&ear.known).dropped.insert(1, (vec![real.clone()], true));
    ear.hear(wants()).unwrap();
    ear.hear(wants()).unwrap();
    let Ok(Event::News(_, News::WantsDropped(1, wanted))) = inbox.try_recv() else { panic!() };
    assert_eq!(wanted.paths, [real.as_path()]);
    assert!(inbox.try_recv().is_err());
    ear.hear(leaves()).unwrap();
    ear.hear(leaves()).unwrap();
    assert!(
        matches!(inbox.try_recv(), Ok(Event::News(_, News::LeavesDropped(1, paths))) if paths == [real.as_path()])
    );
    assert!(inbox.try_recv().is_err());
}

/// Pages cannot read them, and never hear where they are.
#[test]
fn files_of_the_user_stay_with_the_browser() {
    let path = std::env::temp_dir().join(format!("spook-sent-{}.txt", std::process::id()));
    std::fs::write(&path, "hello").unwrap();
    let in_memory = ChosenFile { bytes: b"here".as_slice().into(), ..ChosenFile::at(&path).unwrap() };
    let mut files =
        [ChosenFile::at(&path).unwrap(), ChosenFile::at(&std::env::temp_dir()).unwrap(), in_memory];
    let lent = Lent::default();
    let tickets = lend(&mut files, &lent);
    let [Some(file), Some(folder), None] = tickets[..] else { panic!("{tickets:?}") };
    assert_eq!((file.size, file.is_directory, folder.is_directory), (5, false, true));
    assert_eq!(files.each_ref().map(|file| file.bytes.len()), [0, 0, 4]);
    assert_eq!(lent.part(file.number, 1, 3).unwrap().read().unwrap(), b"ell");
    assert!(lent.part(file.number, 1, 5).is_none() && lent.part(file.number, u64::MAX, 2).is_none());
    assert!(lent.part(folder.number, 0, 0).is_none());
    lent.end(file.number);
    assert!(lent.get(file.number).is_none());
    std::fs::remove_file(path).unwrap();
}
