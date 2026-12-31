//! What browsers learn of pages and do with them.

use spook_engine::{FailureKind, Key, Modifiers, Page, Picture, Url, Visit, Wish};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Files for a test, in a directory of their own.
fn files(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("spook-host-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    for (name, text) in files {
        std::fs::write(directory.join(name), text).unwrap();
    }
    directory
}

fn url(directory: &std::path::Path, name: &str) -> Url {
    Url::from_file_path(directory.join(name)).unwrap()
}

fn open(page: &mut Page, url: Url) {
    page.navigate(url);
    page.wait();
}

const SQUARE: &str =
    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'><rect width='8' height='8' fill='red'/></svg>";

/// The color in the middle of a picture.
fn middle(picture: &Picture) -> [u8; 4] {
    let (width, height, pixels) = picture.pixels();
    let at = (height as usize / 2 * width as usize + width as usize / 2) * 4;
    pixels[at..][..4].try_into().unwrap()
}

#[test]
fn sites_have_icons() {
    let page_html = "<title>One</title><link rel='shortcut icon' href=icon.svg>";
    let directory = files("icons", &[("one.html", page_html), ("two.html", "Two"), ("icon.svg", SQUARE)]);
    let mut page = Page::new(100.0, 100.0);
    open(&mut page, url(&directory, "one.html"));
    assert_eq!(page.icon(), None);
    page.set_wants_icons(true);
    open(&mut page, url(&directory, "one.html"));
    for _ in 0..500 {
        if page.icon().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            page.poll();
        }
    }
    assert_eq!(page.icon().map(middle), Some([255, 0, 0, 255]));
    // The next page has none, and does not keep this one.
    open(&mut page, url(&directory, "two.html"));
    assert_eq!(page.icon(), None);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn icons_are_not_loaded_on_each_visit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let icons = Arc::new(AtomicUsize::new(0));
    let count = icons.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, mut line) = (stream.unwrap(), String::new());
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // Some connections are only opened in case they are needed.
            if reader.read_line(&mut line).is_err() || line.is_empty() {
                continue;
            }
            let (kind, body) = if line.contains("/favicon.ico") {
                count.fetch_add(1, Ordering::SeqCst);
                ("image/svg+xml", SQUARE)
            } else {
                ("text/html", "<title>x</title>")
            };
            while reader.read_line(&mut line).is_ok_and(|length| length > 2) {}
            let length = body.len();
            let head = format!("Content-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close");
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}");
        }
    });
    let mut page = Page::new(100.0, 100.0);
    page.set_wants_icons(true);
    for path in ["one", "two", "one"] {
        open(&mut page, address.join(path).unwrap());
        for _ in 0..500 {
            if page.icon().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(10));
                page.poll();
            }
        }
        assert!(page.icon().is_some());
    }
    assert_eq!(icons.load(Ordering::SeqCst), 1);
}

#[test]
fn histories_can_be_restored() {
    let directory = files("restore", &[("a.html", "<title>A</title>"), ("b.html", "<title>B</title>")]);
    let mut page = Page::new(100.0, 100.0);
    open(&mut page, url(&directory, "a.html"));
    open(&mut page, url(&directory, "b.html"));
    let (visits, current) = page.visits();
    let titles: Vec<&str> = visits.iter().map(|visit| visit.title.as_str()).collect();
    assert_eq!((titles, current), (vec!["A", "B"], 1));

    let mut page = page.sibling();
    page.restore(visits.clone(), current);
    assert_eq!(page.visits(), (visits, 1));
    assert_eq!(page.url(), None);
    page.reload();
    page.wait();
    assert_eq!((page.title(), page.can_go_back()), ("B", true));
    page.go_back();
    page.wait();
    assert_eq!((page.title(), page.can_go_forward()), ("A", true));
    page.navigate_instead(url(&directory, "b.html"));
    page.wait();
    assert_eq!((page.title(), page.can_go_back()), ("B", false));
    std::fs::remove_dir_all(directory).unwrap();

    // Nothing is there to load.
    page.restore(Vec::<Visit>::new(), 7);
    assert_eq!(page.visits().1, 0);
}

#[test]
fn failures_have_kinds() {
    let mut page = Page::new(100.0, 100.0);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    for (address, kind) in [
        (format!("http://127.0.0.1:{port}/"), FailureKind::Refused),
        ("file:///spook/is/not/here".to_owned(), FailureKind::File),
        ("gopher://example.org/".to_owned(), FailureKind::Unsupported),
    ] {
        open(&mut page, Url::parse(&address).unwrap());
        let failure = page.failure().unwrap();
        assert_eq!((failure.kind, failure.url.as_str()), (kind, address.as_str()), "{}", failure.detail);
    }
    page.load_html("fine", None);
    assert_eq!(page.failure(), None);
}

#[test]
fn hosts_give_pictures_to_their_own_pages() {
    let mut page = Page::new(10.0, 10.0);
    let picture = page.draw_svg(SQUARE, 8).unwrap();
    assert_eq!(middle(&picture), [255, 0, 0, 255]);
    page.set_picture("icon", Some(picture));
    let html = "<body style='margin:0'><img src='picture:icon' width=10 height=10>";
    let color = |page: &mut Page| {
        page.load_html(html, None);
        page.wait();
        let mut pixels = vec![0; 400];
        page.render(&mut pixels, 10, 10, 1.0);
        [pixels[220], pixels[221]]
    };
    assert_eq!(color(&mut page.sibling()), [255, 0]);
    // Other sessions do not see it.
    assert_eq!(color(&mut page.private_sibling()), [255, 255]);
    page.set_picture("icon", None);
    assert_eq!(color(&mut page), [255, 255]);
}

/// Gives all pages turns until something is so.
fn run(pages: &mut [&mut Page], mut is_done: impl FnMut(&mut [&mut Page]) -> bool) {
    for _ in 0..1000 {
        pages.iter_mut().for_each(|page| _ = page.poll());
        if is_done(pages) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let titles: Vec<&str> = pages.iter().map(|page| page.title()).collect();
    panic!("this never happened: {titles:?}");
}

#[test]
fn tabs_talk_with_those_that_opened_them() {
    let opener = "<title>Opener</title><body style='margin:0'><button style='width:90px;height:40px' \
        onclick=\"w = window.open('popup.html', 'helper'); try { w.document } catch (e) { error = e.name }\">Go</button>\
        <script>error = ''; addEventListener('message', e => { \
        document.title = e.data + ' ' + (e.source === w) + ' ' + e.origin + ' ' + error; \
        e.source.postMessage('close', '*') })</script>";
    let popup = "<title>Popup</title><script>opener.postMessage('hello from ' + name, '*'); \
        onmessage = e => close()</script>";
    let directory = files("popup", &[("opener.html", opener), ("popup.html", popup)]);
    let mut page = Page::new(100.0, 100.0);
    page.set_opens_tabs(true);
    open(&mut page, url(&directory, "opener.html"));

    // Without the user, nothing opens.
    let blocked = page.evaluate("open('popup.html') === null").unwrap();
    assert_eq!(blocked, "true");
    let new = page.new_tabs();
    assert!(!new[0].is_wanted && new[0].url.as_ref().unwrap().path().ends_with("popup.html"));

    page.click(20.0, 20.0);
    let new = page.new_tabs();
    assert!(new.len() == 1 && new[0].is_wanted && new[0].is_in_front);
    // One click is good for one.
    assert_eq!(page.evaluate("open('popup.html') === null").unwrap(), "true");
    page.new_tabs();
    let mut tab = page.open(&new[0]);
    run(&mut [&mut page, &mut tab], |pages| pages[0].title().starts_with("hello"));
    assert_eq!(page.title(), "hello from helper true null SecurityError");
    run(&mut [&mut page, &mut tab], |pages| pages[1].wishes() == [Wish::Close]);
    assert_eq!(page.evaluate("w.closed").unwrap(), "false");
    drop(tab);
    assert_eq!(page.evaluate("w.closed").unwrap(), "true");
    std::fs::remove_dir_all(directory).unwrap();
}

/// A site of its own, which answers each path with one of the pages.
fn site(pages: Vec<(&'static str, String)>) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (mut stream, mut line) = (stream.unwrap(), String::new());
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            // Some connections are only opened in case they are needed.
            if reader.read_line(&mut line).is_err() || line.is_empty() {
                continue;
            }
            let path = line.split(' ').nth(1).unwrap_or("").to_owned();
            while reader.read_line(&mut line).is_ok_and(|length| length > 2) {}
            let body = pages.iter().find(|(name, _)| *name == path).map_or("", |(_, body)| body);
            let head = format!(
                "Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\
                 Cross-Origin-Opener-Policy: {}",
                body.len(),
                if path == "/" { "same-origin-allow-popups" } else { "unsafe-none" }
            );
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n{head}\r\n\r\n{body}");
        }
    });
    address
}

/// What pages share that tell each other something through a port.
const FRAME_STYLE: &str =
    "<style>* { margin: 0; border: 0 } iframe, button { width: 90px; height: 40px }</style>";

#[test]
fn a_button_in_a_frame_has_the_page_open_a_tab_that_answers_through_a_port() {
    // As with the buttons to sign in with an account elsewhere.
    let button = "<button onclick=\"port.postMessage('clicked')\">Go</button><script>
        onmessage = e => { port = e.ports[0]; port.postMessage('ready') };
        parent.postMessage('connect', '*')</script>";
    let popup = "<title>Popup</title><script>onmessage = e => {
            e.ports[0].postMessage('credential for ' + e.origin); close() };
        opener.postMessage('nobody', 'http://other.example');
        opener.postMessage('connect', '*')</script>";
    let other = site(vec![("/button", format!("{FRAME_STYLE}{button}")), ("/popup", popup.to_owned())]);
    let origin = other.origin().ascii_serialization();
    let top = site(vec![(
        "/",
        format!(
            "<title>wait</title>{FRAME_STYLE}<iframe src='{origin}/button'></iframe><script>w = null;
             onmessage = e => {{
                if (e.origin !== '{origin}' || e.data !== 'connect') return document.title = 'wrong';
                const {{ port1, port2 }} = new MessageChannel;
                port1.onmessage = e => {{
                    if (e.data !== 'clicked') return document.title = e.data;
                    w = open('{origin}/popup', 'picker_1', 'toolbar=no,width=500,height=550');
                    document.title = String(w.closed); w.focus() }};
                const from = e.source === w ? 'popup' : e.source === frames[0] ? 'frame' : 'nobody';
                known = from;
                e.source.postMessage('here', '{origin}', [port2]) }}</script>"
        ),
    )]);
    let mut page = Page::new(100.0, 100.0);
    page.set_opens_tabs(true);
    open(&mut page, top.clone());
    run(&mut [&mut page], |pages| pages[0].title() == "ready");
    assert_eq!(page.evaluate("known").unwrap(), "frame");
    page.click(20.0, 20.0);
    run(&mut [&mut page], |pages| pages[0].title() == "false");
    let new = page.new_tabs();
    assert!(new.len() == 1 && new[0].is_wanted && new[0].opener.is_some());
    let mut tab = page.open(&new[0]);
    run(&mut [&mut page, &mut tab], |pages| pages[0].title().starts_with("credential"));
    assert_eq!(page.title(), format!("credential for {}", top.origin().ascii_serialization()));
    assert_eq!(page.evaluate("known").unwrap(), "popup");
    run(&mut [&mut page, &mut tab], |pages| pages[1].wishes() == [Wish::Close]);
    drop(tab);
    assert_eq!(page.evaluate("w.closed").unwrap(), "true");
}

#[test]
fn a_tab_that_a_frame_opened_knows_that_frame() {
    let frame = "<title>Frame</title><button onclick=\"w = window.open('/popup')\">Go</button><script>
        onmessage = e => { parent.postMessage([e.data, e.origin === origin, e.source === w].join(), '*');
            e.source.postMessage('done', origin) }</script>";
    // A frame of the new tab talks as well, and is not taken for the tab.
    let popup = "<title>Popup</title><iframe src='/inner'></iframe><script>
        const around = [opener !== opener.parent, opener.parent === opener.top].join();
        opener.close();
        onmessage = () => { document.title = 'done'; opener.location = '/next' };
        opener.postMessage(around, origin)</script>";
    let inner = "<script>onmessage = () => parent.document.title += ' wrong';
        top.opener.parent.postMessage('inner', '*')</script>";
    let next = "<script>parent.postMessage('next', '*')</script>";
    let other = site(vec![
        ("/frame", format!("{FRAME_STYLE}{frame}")),
        ("/popup", popup.to_owned()),
        ("/inner", inner.to_owned()),
        ("/next", next.to_owned()),
    ]);
    let top = site(vec![(
        "/",
        format!(
            "<title>Top</title>{FRAME_STYLE}<iframe src='{other}frame'></iframe><script>all = [];
             onmessage = e => all.push(e.data + ' ' + (e.source === frames[0]))</script>"
        ),
    )]);
    let mut page = Page::new(100.0, 100.0);
    page.set_opens_tabs(true);
    open(&mut page, top.clone());
    page.click(20.0, 20.0);
    let new = page.new_tabs();
    assert!(new.len() == 1 && new[0].is_wanted);
    let mut tab = page.open(&new[0]);
    run(&mut [&mut page, &mut tab], |pages| pages[0].evaluate("all.length").unwrap() == "3");
    // What the frame got came from the tab, and only the frame went elsewhere.
    let all = page.evaluate("all.sort().join('; ')").unwrap();
    assert_eq!(all, "inner false; next true; true,true,true,true true");
    assert_eq!((page.title(), page.url()), ("Top", Some(&top)));
    assert!(page.wishes().is_empty());
    assert_eq!(tab.title(), "done");
    assert_eq!(tab.evaluate("opener.closed").unwrap(), "false");
    // Without the frame, there is nobody to talk to.
    page.evaluate("document.querySelector('iframe').remove()").unwrap();
    assert_eq!(tab.evaluate("opener === null").unwrap(), "true");
}

#[test]
fn links_open_in_tabs() {
    let links = "<body style='margin:0'><style>a{display:block;height:20px;width:90px}</style>\
        <a href=x>Plain</a><a href=x target=_blank>Blank</a>\
        <a href=x onclick='event.preventDefault()'>Not</a>";
    let base = Url::parse("http://127.0.0.1:1/").ok();
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_tabs(true);
    page.load_html(links, base);
    page.wait();
    let mut press = |y: f32, button: u8, modifiers: Modifiers| {
        page.mouse_pressed(10.0, y, button, modifiers);
        let menu = page.mouse_released(10.0, y, button, modifiers);
        let tabs = page.new_tabs();
        assert!(tabs.iter().all(|new| new.is_wanted && new.url.as_ref().unwrap().path() == "/x"));
        page.stop();
        (tabs.iter().map(|new| (new.is_in_front, new.opener.is_some())).collect::<Vec<_>>(), menu)
    };
    let none = Modifiers::default();
    let held = Modifiers { meta: cfg!(target_os = "macos"), control: !cfg!(target_os = "macos"), ..none };
    assert_eq!(press(30.0, 0, none), (vec![(true, false)], false));
    assert_eq!(press(10.0, 1, none), (vec![(false, false)], false));
    assert_eq!(press(10.0, 0, held), (vec![(false, false)], false));
    assert_eq!(press(10.0, 0, Modifiers { shift: true, ..held }), (vec![(true, false)], false));
    assert_eq!(press(50.0, 0, held), (vec![], false));
    assert_eq!(press(10.0, 2, none), (vec![], true));
}

#[test]
fn enter_uses_the_external_submitters_action_target_and_opener_policy() {
    for (rel, opener) in [("", false), ("Opener", true), ("opener NOOPENER", false), ("noreferrer", false)] {
        let mut page = Page::new(240.0, 120.0);
        page.set_opens_tabs(true);
        page.load_html(
            &format!(
                "<button form=f formaction=/lookup formtarget=_BLANK>Find</button>\
                 <form id=f target=_self action=/fallback rel='{rel}'>\
                 <input id=q><button>Other</button></form>"
            ),
            Url::parse("http://127.0.0.1:1/").ok(),
        );
        page.wait();
        page.evaluate("q.focus()").unwrap();
        page.key_pressed(&Key { key: "Enter".into(), ..Key::default() });
        let tabs = page.new_tabs();
        assert_eq!(tabs.len(), 1, "{rel}");
        assert_eq!(tabs[0].url.as_ref().unwrap().path(), "/lookup");
        assert_eq!(tabs[0].opener.is_some(), opener, "{rel}");
        page.stop();
    }
}

#[test]
fn request_submit_distinguishes_empty_targets_from_missing_and_discarded_overrides() {
    for (attrs, change, opens) in [
        ("", "", true),
        ("formtarget=''", "", false),
        ("formtarget=_blank", "send.type = 'button'; f.target = '_self'", false),
        ("", "f.target = ''", false),
        ("formtarget=_self", "send.formTarget = '_blank'", true),
    ] {
        let mut page = Page::new(240.0, 120.0);
        page.set_opens_tabs(true);
        page.load_html(
            &format!(
                "<base target=_blank><form id=f action=/save><input type=submit id=send {attrs}></form>"
            ),
            Url::parse("http://127.0.0.1:1/").ok(),
        );
        page.wait();
        page.evaluate(&format!("f.onformdata = () => {{ {change} }}; f.requestSubmit(send)")).unwrap();
        assert_eq!(page.new_tabs().len(), usize::from(opens), "{attrs} {change}");
        page.stop();
    }
}

#[test]
fn pages_ask_to_be_printed_and_prepare_for_it() {
    let html = "<title>-</title><style>@media print { p { display: none } }</style><p>Screen</p><script>
        const seen = [];
        const note = e => seen.push(e.type, matchMedia('print').matches);
        onbeforeprint = note; onafterprint = note;
        print(); print(); document.title = 'Ran'</script>";
    let directory = files("print", &[("page.html", html)]);
    let mut page = Page::new(400.0, 300.0);
    open(&mut page, url(&directory, "page.html"));
    assert_eq!(page.title(), "Ran");
    // Asking twice is asking once.
    assert_eq!(page.wishes(), [Wish::Print]);
    assert_eq!(page.wishes(), []);
    assert_eq!(page.print([816.0, 1056.0]).len(), 1);
    let seen = page.evaluate("seen.filter(it => typeof it === 'string').join()").unwrap();
    assert_eq!(seen, "beforeprint,afterprint");
    // The page is as it was.
    assert_eq!(page.evaluate("innerWidth + ' ' + matchMedia('print').matches").unwrap(), "400 false");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn the_user_ticks_a_box_in_a_frame_of_another_origin() {
    // What is in the frame has an origin of its own, and its tree is closed.
    let inner = "<body style=margin:0><div id=host></div><script>
        const root = host.attachShadow({ mode: 'closed' });
        root.innerHTML = '<label style=\\'position:absolute;left:20px;top:10px;width:200px;height:40px\\'>'
            + '<input type=checkbox>Tick</label>';
        const box = root.querySelector('input');
        const tell = e => parent.postMessage([e.type, e.isTrusted, box.checked, e.target === box].join(), '*');
        box.onclick = box.onchange = tell;
        parent.postMessage('ready', '*')</script>";
    let html = format!(
        "<body style=margin:0><iframe sandbox=allow-scripts style='position:absolute;left:50px;top:60px;
            width:300px;height:80px;border:0' srcdoc=\"{inner}\"></iframe>
        <script>const seen = []; onmessage = e => {{ seen.push(e.data); document.title = seen.join(' ') }}</script>"
    );
    let directory = files("tick", &[("page.html", &html)]);
    let mut page = Page::new(400.0, 300.0);
    open(&mut page, url(&directory, "page.html"));
    run(&mut [&mut page], |pages| pages[0].title() == "ready");
    page.mouse_moved(120.0, 90.0, Modifiers::default());
    page.click(120.0, 90.0);
    run(&mut [&mut page], |pages| pages[0].title().contains("change"));
    assert_eq!(page.title(), "ready click,true,true,true change,true,true,true");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn objects_show_documents_or_what_is_inside() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } object { display: block }</style>
         <object id=a data='data:text/html,<body style=background:red>'><p id=no>Not shown</p></object>
         <object id=b type=text/html><p id=yes style='margin:0;width:40px;height:20px'></p></object>",
        None,
    );
    page.wait();
    let sizes = "[a, no, b, yes].map(e => e.offsetWidth + 'x' + e.offsetHeight).join()";
    assert_eq!(page.evaluate(sizes).as_deref(), Ok("300x150,0x0,400x20,40x20"));
    let mut pixels = vec![0; 400 * 300 * 4];
    assert!(page.render(&mut pixels, 400, 300, 1.0));
    let color = |x: usize, y: usize| &pixels[(y * 400 + x) * 4..][..3];
    assert_eq!(color(290, 140), [255, 0, 0]);
    assert_eq!(color(310, 140), [255, 255, 255]);
    // Policies have their own rule for these, which many pages use.
    page.load_html(
        "<meta http-equiv=content-security-policy content=\"object-src 'none'\">
         <object id=a data='data:text/html,no'><b id=yes>Shown</b></object>",
        None,
    );
    page.wait();
    let answer = page.evaluate("a.contentWindow + ',' + (yes.offsetWidth > 0)");
    assert_eq!(answer.as_deref(), Ok("null,true"));
}

#[test]
fn embeds_show_documents_or_pictures_and_tell_when_those_are_there() {
    let svg = |size: u32| {
        format!(
            "data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\"/>"
        )
    };
    let mut page = Page::new(400.0, 400.0);
    page.load_html(
        &format!(
            "<!doctype html><script>const log = []</script>
             <style>body {{ margin: 0 }} embed {{ display: block }}</style>
             <embed id=a src='data:text/html,<body style=background:red>' onload=\"log.push('a')\">
             <embed id=b src='{}' onload=\"log.push('b')\">
             <embed id=d style='display:none' src='data:text/html,no' onload=\"log.push('d')\">
             <embed id=e src='data:image/png,no' onload=\"log.push('e')\" onerror=\"log.push('error')\">",
            svg(60)
        ),
        None,
    );
    page.wait();
    let state = "[log.sort(), a, b].map(e => e.id ? e.offsetWidth + 'x' + e.offsetHeight : e).join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("a,b,300x150,60x60"));
    let mut pixels = vec![0; 400 * 400 * 4];
    assert!(page.render(&mut pixels, 400, 400, 1.0));
    let color = |x: usize, y: usize| &pixels[(y * 400 + x) * 4..][..3];
    assert_eq!(color(290, 140), [255, 0, 0]);
    assert_eq!(color(310, 140), [255, 255, 255]);
    // One can take the place of the other.
    let change = format!("log.length = 0; b.src = 'about:blank'; a.src = '{}'; 0", svg(80));
    page.evaluate(&change).unwrap();
    page.wait();
    page.wait();
    assert_eq!(page.evaluate(state).as_deref(), Ok("a,b,80x80,300x150"));
}

#[test]
fn embeds_that_are_hidden_or_have_nothing_to_show_take_no_room() {
    let mut page = Page::new(400.0, 400.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } embed { width: 50px; height: 40px; background: red }
         embed[hidden] { display: block; width: revert; height: revert }</style>
         <embed id=a><embed id=b src='data:text/html,b'><embed id=c hidden src='data:text/html,c'>
         <p id=d hidden>d</p>",
        None,
    );
    page.wait();
    let sizes = "[a, b, c, d].map(e => e.offsetWidth + 'x' + e.offsetHeight).join()";
    assert_eq!(page.evaluate(sizes).as_deref(), Ok("0x0,50x40,0x0,0x0"));
    page.evaluate("a.src = 'data:text/html,a'; b.removeAttribute('src'); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate(sizes).as_deref(), Ok("50x40,0x0,0x0,0x0"));
}

#[test]
fn objects_without_a_box_ask_for_nothing_until_they_have_one() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><script>const log = []</script><div id=around style='display:none'>
         <object id=a data='data:text/html,<title>one</title>' onload=\"log.push('object')\"></object></div>
         <script>onload = () => log.push('window')</script>",
        None,
    );
    page.wait();
    let state = "[log, a.contentWindow !== null, frames.length].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("window,false,0"));
    page.evaluate("around.style.display = 'block'; 0").unwrap();
    page.wait();
    page.wait();
    assert_eq!(page.evaluate(state).as_deref(), Ok("window,object,true,1"));
}

#[test]
fn clicks_are_real_if_the_user_made_them() {
    let html = "<body style=margin:0><label id=label style='position:absolute;width:90px;height:20px'>Box
        <input id=box type=checkbox></label><script>
        const seen = [];
        box.onclick = e => seen.push([e.isTrusted, e.pointerType, e.pointerId, e.detail].join(':'))</script>";
    let directory = files("trust", &[("page.html", html)]);
    let mut page = Page::new(100.0, 100.0);
    open(&mut page, url(&directory, "page.html"));
    page.click(5.0, 5.0);
    let space = Key { key: " ".into(), code: "Space".into(), ..Key::default() };
    page.evaluate("box.focus()").unwrap();
    page.key_pressed(&space);
    page.key_released(&space);
    page.evaluate("label.click(); box.click()").unwrap();
    let seen = page.evaluate("seen.join(' ')").unwrap();
    let parent = page.evaluate("Object.getPrototypeOf(MouseEvent).name").unwrap();
    assert_eq!(parent, "UIEvent");
    assert_eq!(seen, "true:mouse:1:1 true::-1:0 false::-1:0 false::-1:0");
    std::fs::remove_dir_all(directory).unwrap();
}
