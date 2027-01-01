//! Pages with scripts, from a small server.

use spook_engine::{Page, Region, Url};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

const HTML: &str = "text/html; charset=utf-8";
const JS: &str = "text/javascript";
const TEXT: &str = "text/plain";

/// One black pixel.
const PICTURE: &str = concat!(
    "BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0",
    "\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"
);

/// Serves canned responses by path, with a header that lets all origins read
/// those below `/open`. `/echo` returns the request line and the body,
/// `/language` the languages that were asked for, `/cookies` the cookies and
/// `/kind` the type of the body.
fn serve(routes: &'static [(&'static str, &'static str, &'static str)]) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut lines = reader.by_ref().lines().map_while(Result::ok);
            let Some(request) = lines.next() else { continue };
            let headers: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let length = headers
                .iter()
                .find_map(|h| h.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok());
            let mut sent = String::new();
            let _ = reader.by_ref().take(length.unwrap_or(0)).read_to_string(&mut sent);
            let path = request.split(' ').nth(1).unwrap_or("");
            let echo = format!("<pre>{request}|{sent}</pre>");
            let language = headers.iter().find_map(|h| {
                let (name, value) = h.split_once(": ")?;
                name.eq_ignore_ascii_case("accept-language").then_some(value)
            });
            let cookies =
                headers.iter().find_map(|h| h.to_lowercase().strip_prefix("cookie: ").map(str::to_owned));
            let cookies = cookies.unwrap_or_default();
            let sent_kind = headers.iter().find_map(|h| {
                let (name, value) = h.split_once(": ")?;
                name.eq_ignore_ascii_case("content-type").then_some(value)
            });
            let (kind, body) = match routes.iter().find(|(route, ..)| *route == path) {
                Some((_, kind, body)) => (*kind, *body),
                None if path == "/kind" => (TEXT, sent_kind.unwrap_or("none")),
                None if path == "/language" => (TEXT, language.unwrap_or("none")),
                None if path.starts_with("/cookies") => (HTML, &*cookies),
                None => (HTML, if path.starts_with("/echo") { &*echo } else { "missing" }),
            };
            // Some take longer than others.
            if path.contains("slow") {
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            let cors = if path.starts_with("/open") { "Access-Control-Allow-Origin: *\r\n" } else { "" };
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
}

fn load(url: Url) -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    page
}

#[test]
fn scripts_change_counter_styles() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><style id=s>@counter-style foo { system: fixed 2; symbols: A 'B' url(c.png);
           pad: 'x' 3; pad: 1; range: 0 -1; negative: '(' ')' }
         @counter-style UPPER-ROMAN { system: additive; additive-symbols: 'X' 10, 1 I }
         @counter-style decimal { symbols: X } @counter-style wide { symbols: W W }</style>
         <style>span::before { content: counter(list-item, wide) } span { counter-increment: list-item }</style>
         <span id=t></span>",
        None,
    );
    page.wait();
    let mut check = |script: &str, wanted: &str| {
        assert_eq!(page.evaluate(script).as_deref(), Ok(wanted), "{script}");
    };
    check(
        "const [foo, roman, wide] = s.sheet.cssRules; '' + s.sheet.cssRules.length + foo.cssText",
        "3@counter-style foo { system: fixed 2; symbols: A \"B\" url(\"c.png\"); pad: 3 \"x\"; \
         negative: \"(\" \")\"; }",
    );
    check("[roman.name, roman.additiveSymbols].join()", "upper-roman,10 \"X\", 1 I");
    // None of these are valid, or fit the rest of the rule.
    check(
        "for (const name of ['', '123', 'none', 'Disc']) foo.name = name;
         for (const system of ['cyclic', 'extends decimal', 'fixed x']) foo.system = system;
         foo.symbols = ''; foo.symbols = 'default'; foo.pad = '3'; foo.range = '3 1'; foo.prefix = 'a b';
         roman.additiveSymbols = '1 I, 10 X'; roman.additiveSymbols = '-1 I'; foo.fallback = 'none';
         [foo.name, foo.system, foo.symbols, foo.pad, foo.range, foo.prefix, foo.fallback].join('|')",
        "foo|fixed 2|A \"B\" url(\"c.png\")|3 \"x\"|||",
    );
    check(
        "foo.name = 'Lower-Greek'; foo.system = 'FIXED 7'; foo.range = 'INFINITE 1,3 4'; foo.speakAs = 'words';
         foo.additiveSymbols = '\"a\" 5, 1 b'; foo.fallback = 'Mine';
         [foo.name, foo.system, foo.range, foo.speakAs, foo.additiveSymbols, foo.fallback].join('|')",
        "lower-greek|fixed 7|infinite 1, 3 4|words|5 \"a\", 1 b|Mine",
    );
    // The page shows it at once.
    let widths = "const width = () => t.getBoundingClientRect().width, before = width();
        wide.symbols = '\"WWWW\"'; const after = width(); wide.name = 'other';
        [before * 3 < after, width() < before].join()";
    check(widths, "true,true");
}

#[test]
fn queries_from_roots_that_are_no_elements_have_no_scope() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=h></div>", None);
    page.wait();
    let script = "const root = h.attachShadow({mode: 'open'}), part = document.createDocumentFragment();
        for (const top of [root, part]) top.append(document.createElement('div'));
        const count = (top, text) => top.querySelectorAll(text).length;
        [root, part].map(top => [':scope', ':scope > div', '& > div', ':host > div', 'div'].map(
            text => count(top, text)).join(' ')).join() + '|' +
        [count(root.firstChild, ':scope'), document.querySelector(':scope') === document.documentElement]";
    assert_eq!(page.evaluate(script).as_deref(), Ok("0 0 0 1 1,0 0 0 0 1|0,true"));
}

#[test]
fn masks_come_from_origins_that_let_everybody_read() {
    let other = serve(&[(
        "/open.svg",
        "image/svg+xml",
        "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><path d='M0 0h9v9H0z'/></svg>",
    )]);
    let mut page = load(serve(&[(
        "/",
        HTML,
        "<body style='margin: 0'><div id=d style='width: 9px; height: 9px; background: red'></div>",
    )]));
    page.evaluate(&format!("d.style.mask = 'url({other}open.svg)'")).unwrap();
    let mut pixels = vec![0; 200 * 100 * 4];
    page.render(&mut pixels, 200, 100, 1.0);
    page.wait();
    page.render(&mut pixels, 200, 100, 1.0);
    let at = (4 * 200 + 4) * 4;
    assert_eq!(pixels[at..at + 3], [255, 0, 0]);
}

#[test]
fn sites_are_told_the_language_and_time_zone() {
    const SOURCE: &str = "<body><script>const get = async init => (await fetch('language', init)).text();
        (async () => document.body.textContent = [
            navigator.language, navigator.languages, new Intl.NumberFormat().resolvedOptions().locale,
            Intl.DateTimeFormat().resolvedOptions().timeZone, new Date(2026, 0, 1).getTimezoneOffset(),
            await get(), await get({ headers: { 'accept-language': 'de' } })].join(' '))()</script>";
    let url = serve(&[("/", HTML, SOURCE)]);
    let mut page = load(url.clone());
    assert_eq!(text(&mut page), "en-US en-US,en en-US UTC 0 en-US,en;q=0.9 de");
    page.set_region(Region::new(["en-LB", "ar-LB"], "Asia/Beirut"));
    // There is no data for English in Lebanon, so Intl takes plain English.
    let expected = "en-LB en-LB,en,ar-LB,ar en Asia/Beirut -120 en-LB,en;q=0.9,ar-LB;q=0.8,ar;q=0.7 de";
    for mut page in [page.private_sibling(), page.sibling()] {
        page.navigate(url.clone());
        page.wait();
        assert_eq!(text(&mut page), expected);
    }
}

fn text(page: &mut Page) -> String {
    page.evaluate("document.body.textContent").unwrap()
}

#[test]
fn scripts_run_in_order() {
    let url = serve(&[
        (
            "/",
            HTML,
            "<script>log = []; addEventListener('load', () => log.push('load'));\
             document.addEventListener('DOMContentLoaded', () => log.push('ready'))</script>\
             <script type=module>log.push('module ' + (document.currentScript === null))</script>\
             <script defer src=slow.js></script><script defer src=b.js></script>\
             <script src=slow-c.js></script>\
             <script>log.push('inline ' + !!document.querySelector('p'))</script><p>",
        ),
        ("/slow.js", JS, "log.push('a ' + !!document.querySelector('p'))"),
        ("/b.js", JS, "log.push('b')"),
        ("/slow-c.js", JS, "log.push('c ' + document.currentScript.getAttribute('src'))"),
    ]);
    let log = load(url).evaluate("log.join()").unwrap();
    assert_eq!(log, "c slow-c.js,inline false,module true,a true,b,ready,load");
}

#[test]
fn forms_are_sent() {
    let url = serve(&[(
        "/",
        HTML,
        "<form action=/echo><input name=q value='a b&c'><input type=checkbox name=on checked>\
         <input type=checkbox name=off><input disabled name=no value=1><button name=go value=1>Go</button></form>\
         <form id=post method=post action=/echo><textarea name=t>x\ny</textarea></form>",
    )]);
    let mut page = load(url.clone());
    page.evaluate("document.querySelector('button').click()").unwrap();
    page.wait();
    assert_eq!(text(&mut page), "GET /echo?q=a+b%26c&on=on&go=1 HTTP/1.1|");
    page.go_back();
    page.wait();
    // Handlers can stop it.
    page.evaluate("post.onsubmit = () => false; post.requestSubmit()").unwrap();
    page.wait();
    assert_eq!(page.url(), Some(&url));
    page.evaluate("post.onsubmit = null; post.requestSubmit()").unwrap();
    page.wait();
    assert_eq!(text(&mut page), "POST /echo HTTP/1.1|t=x%0D%0Ay");
}

#[test]
fn origins_are_kept_apart() {
    let other = serve(&[("/secret", TEXT, "secret"), ("/open", TEXT, "open"), ("/", HTML, "other")]);
    let url = serve(&[("/", HTML, "own"), ("/own", TEXT, "own")]);
    let mut page = load(url.clone());
    let read = |page: &mut Page, address: &str| {
        let get =
            "answer = null; fetch(address).then(r => r.text()).then(t => answer = t, e => answer = e.name)";
        page.evaluate(&format!("var address = '{address}'; {get}")).unwrap();
        page.wait();
        page.evaluate("answer").unwrap()
    };
    assert_eq!(read(&mut page, "/own"), "own");
    assert_eq!(read(&mut page, other.join("open").unwrap().as_str()), "open");
    assert_eq!(read(&mut page, other.join("secret").unwrap().as_str()), "TypeError");
    assert_eq!(read(&mut page, "file:///etc/hosts"), "TypeError");

    page.evaluate("localStorage.a = 1; sessionStorage.b = 2; location = 'file:///etc/hosts'").unwrap();
    page.wait();
    // The page stays, instead of one that says why the other did not open.
    assert_eq!(page.evaluate("location.protocol + localStorage.a").as_deref(), Ok("http:1"));
    let mut second = page.sibling();
    second.navigate(url);
    second.wait();
    assert_eq!(second.evaluate("localStorage.a + sessionStorage.b").as_deref(), Ok("1undefined"));
    second.navigate(other);
    second.wait();
    assert_eq!(second.evaluate("[localStorage.length, sessionStorage.length].join()").as_deref(), Ok("0,0"));
}

#[test]
fn pages_hear_what_their_policy_keeps_from_worklets() {
    const HEAD: &str = "text/html\r\nContent-Security-Policy: script-src 'self' 'unsafe-inline'";
    let markup = "<script>blocked = []; failed = 0;
        document.addEventListener('securitypolicyviolation', e => blocked.push(e.blockedURI));
        (async () => {
            for (let i = 0; i < 20; i++) {
                const {audioWorklet} = new OfflineAudioContext(1, 128, 44100);
                await audioWorklet.addModule('data:text/javascript,' + i).catch(() => failed++);
            }
        })()</script>";
    let mut page = load(serve(Vec::leak(vec![("/", HEAD, markup)])));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("failed").as_deref() == Ok("20")
    });
    page.wait();
    let state = "[failed, blocked.length, new Set(blocked).size, blocked[0]].join()";
    assert_eq!(page.evaluate(state).unwrap(), "20,20,1,data");
}

#[test]
fn pages_hear_of_every_element_that_their_policy_gives_no_picture() {
    const HEAD: &str = "text/html\r\nContent-Security-Policy: object-src 'none'; img-src 'none'";
    let markup = "<script>blocked = [];
        document.addEventListener('securitypolicyviolation', e => blocked.push(e.effectiveDirective))</script>
        <object data=/a.png type=image/png></object><object data=/a.png></object><object data=/a></object>
        <img src=/a.png><img src=/a.png>";
    let mut page = load(serve(Vec::leak(vec![("/", HEAD, markup)])));
    let expected = "img-src,img-src,object-src,object-src,object-src";
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("blocked.sort().join()").as_deref() == Ok(expected)
    });
    page.wait();
    assert_eq!(page.evaluate("blocked.sort().join()").as_deref(), Ok(expected));
}

#[test]
fn pages_hear_what_comes_under_a_mouse_that_rests() {
    let markup = "<style>div { position: absolute; inset: 0 } #b { display: none } #b:hover { color: rgb(1, 2, 3) }</style>
        <body><div id=a>a</div><div id=b>b</div><script>
        const log = [];
        for (const type of ['pointerover', 'pointerout', 'pointermove', 'mouseover', 'mouseout', 'mousemove'])
            document.addEventListener(type, e => log.push(type + ' ' + e.target.id))</script>";
    let mut page = load(serve(Vec::leak(vec![("/", HTML, markup)])));
    let limit = Duration::from_secs(10);
    page.mouse_moved(10.0, 10.0, Default::default());
    page.evaluate("log.length = 0; b.style.display = 'block'; 0").unwrap();
    let over = "pointerout a,pointerover b,mouseout a,mouseover b";
    page.run_until(limit, &mut |page| page.evaluate("log.join()").as_deref() == Ok(over));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(over));
    assert_eq!(page.evaluate("getComputedStyle(b).color").as_deref(), Ok("rgb(1, 2, 3)"));
    page.evaluate("log.length = 0; b.style.display = 'none'; 0").unwrap();
    let back = "pointerout b,pointerover a,mouseout b,mouseover a";
    page.run_until(limit, &mut |page| page.evaluate("log.join()").as_deref() == Ok(back));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(back));
    // Nothing is under a mouse that is elsewhere.
    page.mouse_left();
    page.evaluate("log.length = 0; b.style.display = 'block'; 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(""));
}

#[test]
fn pages_hear_what_comes_under_a_pressed_mouse() {
    let markup = "<style>div { height: 40px }</style><body style='margin: 0'><div id=a></div><div id=b></div>
        <div id=c></div><script>
        const log = [];
        for (const type of ['pointerover', 'pointerout', 'pointermove', 'mouseover', 'mouseout', 'mousemove'])
            for (const node of [a, b, c])
                node.addEventListener(type, e => log.push([type, node.id, e.button, e.buttons].join(' ')))</script>";
    let mut page = load(serve(Vec::leak(vec![("/", HTML, markup)])));
    let limit = Duration::from_secs(10);
    page.mouse_moved(10.0, 10.0, Default::default());
    page.mouse_pressed(10.0, 10.0, 0, Default::default());
    page.evaluate("log.length = 0; a.remove()").unwrap();
    let over = "pointerover b -1 1,mouseover b 0 1";
    page.run_until(limit, &mut |page| page.evaluate("log.join()").as_deref() == Ok(over));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(over));
    page.mouse_released(10.0, 10.0, 0, Default::default());
    // What has the mouse keeps it.
    page.evaluate("b.onpointerdown = e => b.setPointerCapture(e.pointerId); 0").unwrap();
    page.mouse_pressed(10.0, 10.0, 0, Default::default());
    page.mouse_moved(11.0, 10.0, Default::default());
    page.evaluate("log.length = 0; b.style.marginTop = '60px'; 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(""));
}

#[test]
fn a_mouse_that_rests_tells_of_the_keys_that_are_held_now() {
    let markup = "<style>div { position: absolute; inset: 0 } #b { display: none }</style>
        <body><div id=a>a</div><div id=b>b</div><script>
        const log = [];
        for (const type of ['pointerover', 'mouseover'])
            document.addEventListener(type, e => log.push([type, e.target.id, e.shiftKey, e.altKey].join(' ')))</script>";
    let mut page = load(serve(Vec::leak(vec![("/", HTML, markup)])));
    let limit = Duration::from_secs(10);
    page.mouse_moved(10.0, 10.0, Default::default());
    let shift = spook_engine::Modifiers { shift: true, ..Default::default() };
    let mut key =
        spook_engine::Key { key: "Shift".into(), code: "ShiftLeft".into(), modifiers: shift, repeat: false };
    page.key_pressed(&key);
    page.evaluate("log.length = 0; b.style.display = 'block'; 0").unwrap();
    let over = "pointerover b true false,mouseover b true false";
    page.run_until(limit, &mut |page| page.evaluate("log.join()").as_deref() == Ok(over));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(over));
    key.modifiers = Default::default();
    page.key_released(&key);
    page.evaluate("log.length = 0; b.style.display = 'none'; 0").unwrap();
    let back = "pointerover a false false,mouseover a false false";
    page.run_until(limit, &mut |page| page.evaluate("log.join()").as_deref() == Ok(back));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(back));
}

#[test]
fn pages_without_a_doctype_can_leave_out_units() {
    const BODY: &str = "<link rel=stylesheet href=a.css><style>
        #a { width: 100; color: ffcc00; line-height: 2 } @media (max-width: 1) { #a { color: red } }</style>
        <p id=a>a</p><p id=b style='height: 20; background-color: 123'>b</p>";
    let page = Vec::leak(vec![
        ("/", HTML, BODY),
        ("/strict", HTML, &*String::leak(format!("<!doctype html>{BODY}"))),
        ("/a.css", "text/css", "#a { padding-left: 3; outline: 1 solid }"),
    ]);
    let url = serve(page);
    let state = "const s = getComputedStyle(a); b.style.width = '7'; b.style.color = 'abc';
        [s.width, s.color, s.paddingLeft, s.outlineStyle, document.styleSheets[1].cssRules[0].style.width,
         b.style.cssText, CSS.supports('width', '1')].join('|')";
    let lax = "100px|rgb(255, 204, 0)|3px|none|100px|\
        height: 20px; background-color: rgb(0, 1, 35); width: 7px; color: rgb(170, 187, 204);|false";
    assert_eq!(load(url.clone()).evaluate(state).as_deref(), Ok(lax));
    let strict = load(url.join("/strict").unwrap()).evaluate(state).unwrap();
    assert!(strict.ends_with("|rgb(0, 0, 0)|0px|none|||false"), "{strict}");
}

#[test]
fn pages_hear_of_what_others_store() {
    let url = serve(&[("/", HTML, "page")]);
    let mut first = load(url.clone());
    let listen = "heard = []; onstorage = e => heard.push([e.key, e.oldValue, e.newValue, e.storageArea === localStorage])";
    first.evaluate(listen).unwrap();
    let mut second = first.sibling();
    second.navigate(url);
    second.wait();
    second.evaluate(listen).unwrap();
    second
        .evaluate("localStorage.a = 1; localStorage.a = 1; sessionStorage.b = 2; localStorage.clear()")
        .unwrap();
    first.wait();
    second.wait();
    let heard = r#"[["a",null,"1",true],[null,null,null,true]]"#;
    assert_eq!(first.evaluate("JSON.stringify(heard)").as_deref(), Ok(heard));
    assert_eq!(second.evaluate("JSON.stringify(heard)").as_deref(), Ok("[]"));
}

#[test]
fn profiles_outlive_the_browser() {
    let url = serve(&[("/", HTML, "page")]);
    let directory = std::env::temp_dir().join(format!("spook-profile-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let run = |script: &str| {
        let mut page = Page::with_profile(200.0, 100.0, &directory).unwrap();
        page.navigate(url.clone());
        page.wait();
        (page.evaluate(script), page)
    };
    let (result, first) = run("document.cookie = 'kept=1; Max-Age=1000'; document.cookie = 'session=1';\
        localStorage.a = '\\t\\n\\\\1'; localStorage.b = 2; delete localStorage.b; sessionStorage.c = 3; document.cookie");
    assert_eq!(result.as_deref(), Ok("kept=1; session=1"));
    assert!(first.keeps_data());
    first.save();
    // Another process, or here another page, does not get in the way.
    let (result, second) = run("localStorage.a = 'other'; document.cookie");
    assert_eq!((result.as_deref(), second.keeps_data()), (Ok("kept=1"), false));
    drop(second);
    drop(first);
    let (result, third) = run("JSON.stringify([document.cookie, localStorage, sessionStorage.length])");
    assert_eq!(result.as_deref(), Ok(r#"["kept=1",{"a":"\t\n\\1"},0]"#));

    let everything = |directory: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path()).collect()
    };
    let mut files = everything(&directory);
    files.extend(everything(&directory.join("storage")));
    assert_eq!(files.len(), 9);
    #[cfg(unix)]
    for file in files {
        let mode = std::os::unix::fs::PermissionsExt::mode(&file.metadata().unwrap().permissions());
        assert_eq!(mode & 0o077, 0, "{}", file.display());
    }
    // Nothing is left of an origin that deletes everything.
    let kept = third.site_data();
    assert_eq!((kept.len(), kept[0].cookies, kept[0].bytes > 0), (1, 1, true));
    third.remove_site_data(&kept[0].site);
    assert!(third.site_data().is_empty());
    drop(third);
    assert!(everything(&directory.join("storage")).is_empty());
    // What cannot be read is not lost by writing over it.
    let cookies = directory.join("cookies");
    let _ = std::fs::remove_file(&cookies);
    std::fs::create_dir(&cookies).unwrap();
    std::fs::write(cookies.join("precious"), "1").unwrap();
    drop(run("document.cookie = 'new=1; Max-Age=1000'"));
    assert!(cookies.join("precious").exists());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn databases_outlive_the_browser() {
    let url = serve(&[("/", HTML, "page")]);
    let directory = std::env::temp_dir().join(format!("spook-databases-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let run = |script: &str| {
        let mut page = Page::with_profile(200.0, 100.0, &directory).unwrap();
        page.navigate(url.clone());
        page.wait();
        page.evaluate(script).unwrap();
        page.wait();
        (page.evaluate("JSON.stringify(result)"), page)
    };
    let (result, first) = run("var result, request = indexedDB.open('db', 3);
        request.onupgradeneeded = () => request.result.createObjectStore('notes').put({ text: 'kept' }, [1, 'a']);
        request.onsuccess = () => result = request.result.version");
    assert_eq!(result.as_deref(), Ok("3"));
    let bytes = first.site_data()[0].bytes;
    assert!(bytes > 0);
    drop(first);
    let read = "var result, request = indexedDB.open('db');
        request.onsuccess = () => { const names = [...request.result.objectStoreNames];
            if (!names.length) return result = 'nothing';
            const all = request.result.transaction('notes').objectStore('notes').openCursor();
            all.onsuccess = () => result = [request.result.version, all.result.key, all.result.value] }";
    let (result, second) = run(read);
    assert_eq!(result.as_deref(), Ok(r#"[3,[1,"a"],{"text":"kept"}]"#));
    #[cfg(unix)]
    for private in [directory.clone(), directory.join("databases")] {
        let mode = std::os::unix::fs::PermissionsExt::mode(&private.metadata().unwrap().permissions());
        assert_eq!(mode & 0o077, 0, "{}", private.display());
    }
    let site = second.site_data()[0].site.clone();
    second.remove_site_data(&site);
    drop(second);
    assert_eq!(run(read).0.as_deref(), Ok(r#""nothing""#));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn a_service_worker_is_data_of_its_site() {
    let url = serve(&[("/", HTML, "page"), ("/worker.js", JS, "self.oninstall = () => skipWaiting()")]);
    let mut page = load(url);
    let run = |page: &mut Page, script: &str| {
        page.evaluate(&format!("var result; (async () => String({script}))().then(text => result = text)"))
            .unwrap();
        page.wait();
        page.evaluate("result").unwrap()
    };
    let registered = run(&mut page, "await navigator.serviceWorker.register('/worker.js')");
    assert_eq!(registered, "[object ServiceWorkerRegistration]");
    // Nothing else is stored.
    let sites = page.site_data();
    assert!(sites.len() == 1 && sites[0].bytes > 0);
    page.remove_site_data(&sites[0].site);
    assert!(page.site_data().is_empty());
    assert_eq!(run(&mut page, "(await navigator.serviceWorker.getRegistrations()).length"), "0");
}

/// Runs the inside of an async function in a page, and returns what it returns.
fn run_async(page: &mut Page, script: &str) -> String {
    let script = format!(
        "var result; (async () => {{ {script} }})().then(text => result = String(text), error => result = String(error))"
    );
    page.evaluate(&script).unwrap();
    page.wait();
    page.evaluate("result").unwrap()
}

const REGISTER: &str = "await navigator.serviceWorker.register('/worker.js');
    const { active } = await navigator.serviceWorker.ready;
    if (active.state !== 'activated') await new Promise(done => active.onstatechange = done);
    return navigator.serviceWorker.controller !== null";

#[test]
fn service_workers_answer_pages() {
    const WORKER: &str = "onactivate = event => event.waitUntil(clients.claim());
        onfetch = event => {
            const { request } = event, { pathname } = new URL(request.url);
            const made = (body, type) => event.respondWith(new Response(body, { headers: { 'Content-Type': type } }));
            if (pathname === '/') made(`<title>${request.mode} ${request.destination}</title>
                <link rel=stylesheet href=/style.css><script src=/script.js></script>`, 'text/html');
            if (pathname === '/style.css') made('title { color: rgb(1, 2, 3) }', 'text/css');
            if (pathname === '/script.js') made('var made = 1', 'text/javascript');
            if (pathname === '/frame') made('<script>parent.said = location.pathname</script>', 'text/html');
            if (pathname === '/worker') made('postMessage(self.name)', 'text/javascript');
            if (pathname === '/slow') {
                const pieces = ['a', 'b', 'c'];
                made(new ReadableStream({ async pull(control) {
                    await new Promise(done => setTimeout(done, 5));
                    pieces.length ? control.enqueue(new TextEncoder().encode(pieces.shift())) : control.close();
                } }), 'text/plain');
            }
            if (pathname === '/posted') event.respondWith(request.text().then(text => new Response(text + request.method)));
            if (pathname === '/broken') event.respondWith(Promise.reject(1));
            if (pathname === '/error') event.respondWith(Response.error());
            if (pathname === '/wrong') event.respondWith('text');
            if (pathname === '/prevented') event.preventDefault();
            if (pathname === '/elsewhere') event.respondWith(Response.redirect('/data'));
        }";
    let url = serve(&[("/", HTML, "from the server"), ("/worker.js", JS, WORKER), ("/data", TEXT, "data")]);
    let mut page = load(url.clone());
    assert_eq!(run_async(&mut page, REGISTER), "true");
    page.navigate(url);
    page.wait();
    let title = "document.title + ' ' + getComputedStyle(document.querySelector('title')).color + ' ' + made";
    assert_eq!(page.evaluate(title).unwrap(), "navigate document rgb(1, 2, 3) 1");
    let log = run_async(
        &mut page,
        "const log = [], text = async (path, options) => { try {
             const answer = await fetch(path, options);
             log.push(`${await answer.text()} ${answer.type} ${answer.redirected} ${new URL(answer.url || 'x:-').pathname}`);
         } catch (error) { log.push(error.name) } };
         await text('/data'); await text('/slow'); await text('/posted', { method: 'POST', body: 'sent ' });
         for (const path of ['/broken', '/error', '/wrong', '/prevented', '/elsewhere']) await text(path);
         const frame = document.body.appendChild(document.createElement('iframe'));
         frame.src = '/frame'; await new Promise(done => frame.onload = done);
         log.push(said, frame.contentWindow.navigator.serviceWorker.controller !== null);
         const worker = new Worker('/worker', { name: 'made too' });
         log.push((await new Promise(done => worker.onmessage = done)).data);
         return log.join('\\n')",
    );
    assert_eq!(
        log,
        "data basic false /data\nabc default false /slow\nsent POST default false /posted\nTypeError\nTypeError\n\
         TypeError\nTypeError\ndata basic true /data\n/frame\ntrue\nmade too"
    );
}

#[test]
fn service_workers_outlive_the_browser() {
    const WORKER: &str = "importScripts('/part.js');
        onfetch = event => {
            const { pathname } = new URL(event.request.url);
            if (pathname === '/') event.respondWith(new Response(`<title>${part}</title>`,
                { headers: { 'Content-Type': 'text/html' } }));
        }";
    let directory = std::env::temp_dir().join(format!("spook-services-{}", std::process::id()));
    let url = serve(&[
        ("/", HTML, "<title>from the server</title>"),
        ("/worker.js", JS, WORKER),
        ("/part.js", JS, "part = 'from the worker'"),
    ]);
    let open = |path: &str| {
        let mut page = Page::with_profile(200.0, 100.0, &directory).unwrap();
        page.navigate(url.join(path).unwrap());
        page.wait();
        page
    };
    let title = |page: &mut Page| page.evaluate("document.title").unwrap();
    let mut page = open("/");
    assert_eq!(title(&mut page), "from the server");
    assert_eq!(run_async(&mut page, REGISTER), "false");
    run_async(
        &mut page,
        "await (await navigator.serviceWorker.ready).navigationPreload.setHeaderValue('own')",
    );
    drop(page);
    // Nobody has to open a page of the site first.
    let mut page = open("/");
    assert_eq!(title(&mut page), "from the worker");
    let known = "const all = await navigator.serviceWorker.getRegistrations();
        const states = await Promise.all(all.map(async own =>
            [own.active.state, own.scope.length, (await own.navigationPreload.getState()).headerValue]));
        return states.join('|')";
    let expected = format!("activated,{},own", url.as_str().len());
    assert_eq!(run_async(&mut page, known), expected);
    assert!(page.site_data()[0].bytes > WORKER.len() as u64);
    drop(page);
    // It is there for pages that it does not answer, too.
    let mut page = open("/other");
    assert_eq!(run_async(&mut page, known), expected);
    let unregister = "return (await navigator.serviceWorker.ready).unregister()";
    assert_eq!(run_async(&mut page, unregister), "true");
    drop(page);
    let mut page = open("/");
    assert_eq!(title(&mut page), "from the server");
    assert_eq!(run_async(&mut page, known), "");
    drop(page);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn requests_say_how_far_they_are() {
    // Workers may wait for bytes, which pages may not.
    const WORKER: &str = "const xhr = new XMLHttpRequest(); xhr.open('GET', '/data', false);
        xhr.responseType = 'arraybuffer'; xhr.send(); postMessage(xhr.response.byteLength)";
    let url =
        serve(&[("/", HTML, "page"), ("/data", "text/plain", "0123456789"), ("/worker.js", JS, WORKER)]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    let script = "const heard = [], ask = (address, prepare) => new Promise(done => {
            const xhr = new XMLHttpRequest(), names = ['loadstart', 'progress', 'abort', 'load', 'loadend'];
            for (const [name, target] of [['', xhr], ['up.', xhr.upload]])
                for (const type of names)
                    target.addEventListener(type, event => heard.push(`${name}${type}${event.loaded}`));
            xhr.onloadend = () => done(xhr);
            xhr.open(prepare ? 'POST' : 'GET', address);
            if (prepare) prepare(xhr);
            else xhr.setRequestHeader('Range', 'bytes=1-2'), xhr.send();
        });
        await ask('/data', xhr => { xhr.send('abc'); xhr.abort(); });
        const part = await ask(URL.createObjectURL(new Blob(['abcd'])));
        const size = await new Promise(done => new Worker('/worker.js').onmessage = event => done(event.data));
        return [...heard, part.status, part.responseText, size].join(' ')";
    let expected = "loadstart0 up.loadstart0 up.abort0 up.loadend0 abort0 loadend0 \
        loadstart0 progress2 load2 loadend2 206 bc 10";
    assert_eq!(run_async(&mut page, script), expected);
}

#[test]
fn pages_hear_how_far_an_upload_is() {
    let mut page = load(serve(&[("/", HTML, "page"), ("/slow", TEXT, "thanks")]));
    let script = "const size = 3000000, xhr = new XMLHttpRequest(), heard = [], counts = [];
        for (const kind of ['loadstart', 'progress', 'load', 'loadend', 'error', 'abort'])
            xhr.upload.addEventListener(kind, event => {
                if (kind == 'progress') counts.push(event.loaded);
                if (heard.at(-1) != kind) heard.push(kind);
                if (event.total != size) heard.push('wrong ' + event.total);
            });
        xhr.onreadystatechange = () => heard.push(xhr.readyState);
        xhr.open('POST', '/slow');
        xhr.send('a'.repeat(size));
        await new Promise(done => xhr.onloadend = done);
        const grows = counts.every((count, at) => !at || count > counts[at - 1]);
        return [...heard, grows, counts.at(-1) == size, xhr.responseText].join(' ')";
    let heard = run_async(&mut page, script);
    // The answer can come in one piece or two.
    assert_eq!(heard.replace("3 3", "3"), "1 loadstart progress load loadend 2 3 4 true true thanks");
}

/// That the system took all of it does not mean that it arrived.
#[test]
fn uploads_can_be_late_while_nobody_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut start = [0; 4];
            let _ = stream.read_exact(&mut start);
            if start == *b"GET " {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<body>",
                );
            }
            open.push(stream);
        }
    });
    let mut page = load(url);
    let script = "const heard = [];
        for (const timeout of [5, 300]) {
            const xhr = new XMLHttpRequest();
            for (const [name, target] of [['', xhr], ['up.', xhr.upload]])
                for (const kind of ['loadstart', 'load', 'timeout', 'loadend'])
                    target.addEventListener(kind, () => heard.push(name + kind));
            xhr.timeout = timeout;
            xhr.open('POST', '/never');
            xhr.send('some text');
            await new Promise(done => xhr.addEventListener('loadend', done));
        }
        return heard.join(' ')";
    let expected = "loadstart up.loadstart up.timeout up.loadend timeout loadend \
        loadstart up.loadstart up.load up.loadend timeout loadend";
    assert_eq!(run_async(&mut page, script), expected);
}

#[test]
fn service_workers_do_not_hide_who_asks() {
    // A server that trusts these cookies must not get them because of another site.
    let url = serve(&[
        ("/", HTML, "page"),
        ("/worker.js", JS, "onfetch = event => event.respondWith(fetch(event.request))"),
        ("/form", HTML, "<form action='' method=post><input name=a></form>"),
    ]);
    let mut page = load(url.clone());
    assert_eq!(run_async(&mut page, REGISTER), "false");
    page.evaluate("for (const kind of ['strict', 'lax']) document.cookie = `${kind}=1; SameSite=${kind}`")
        .unwrap();
    let mut other = url.join("/form").unwrap();
    other.set_host(Some("localhost")).unwrap();
    let target = url.join("/cookies").unwrap();
    let mut sent = |from: &Url, script: &str| {
        page.navigate(from.clone());
        page.wait();
        page.evaluate(&script.replace("TARGET", target.as_str())).unwrap();
        page.wait();
        assert_eq!(page.evaluate("location.pathname").unwrap(), "/cookies");
        page.evaluate("document.body.textContent").unwrap()
    };
    let post = "document.forms[0].action = 'TARGET'; document.forms[0].submit()";
    let own = url.join("/form").unwrap();
    assert_eq!(sent(&own, post), "strict=1; lax=1");
    assert_eq!(sent(&other, post), "");
    assert_eq!(sent(&other, "location.href = 'TARGET'"), "lax=1");
}

/// Serves `/` as a page, and streams that end after each message. They say what the
/// browser heard last.
fn serve_streams(page: &'static str) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for (count, stream) in listener.incoming().flatten().enumerate() {
            let mut reader = BufReader::new(stream);
            let lines: Vec<String> =
                reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let header = |name: &str| {
                let found = lines
                    .iter()
                    .find_map(|line| line.split_once(": ").filter(|(own, _)| own.eq_ignore_ascii_case(name)));
                found.map_or("none", |(_, value)| value).to_owned()
            };
            let (last, accept) = (header("last-event-id"), header("accept"));
            let (kind, body) = match lines.first().and_then(|line| line.split(' ').nth(1)) {
                Some("/") => (HTML, page.to_owned()),
                Some("/worker.js") => {
                    (JS, "onfetch = event => event.respondWith(fetch(event.request))".to_owned())
                }
                Some("/stream") => (
                    "text/event-stream",
                    format!(
                        "retry: 5\nid: {count}\ndata: {last}\n\nevent: kind\ndata: {accept}\n\ndata: cut off"
                    ),
                ),
                _ => (TEXT, "data: no\n\n".to_owned()),
            };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n");
            let _ = write!(reader.get_mut(), "{head}{body}");
        }
    });
    url
}

#[test]
fn servers_send_messages() {
    let mut page = load(serve_streams("<body>"));
    const LISTEN: &str = "const log = [], source = new EventSource('/stream');
        let last, heard = 0;
        source.onopen = () => log.push('open ' + source.readyState);
        source.onerror = () => log.push('error ' + source.readyState);
        source.addEventListener('kind', event => log.push(event.data + ' ' + (event.lastEventId === last)));
        await new Promise(done => source.onmessage = event => {
            log.push(event.data === (last ?? 'none'));
            last = event.lastEventId;
            if (++heard === 2) { source.close(); done() }
        });
        log.push(source.readyState, source.url === new URL('/stream', location).href);
        const wrong = new EventSource('/other');
        await new Promise(done => wrong.onerror = done);
        log.push(wrong.readyState);
        return log.join()";
    let expected = "open 1,true,text/event-stream true,error 0,open 1,true,2,true,2";
    assert_eq!(run_async(&mut page, LISTEN), expected);
    // Nothing gets lost with a service worker in between.
    assert_eq!(run_async(&mut page, REGISTER), "false");
    page.reload();
    page.wait();
    assert_eq!(page.evaluate("navigator.serviceWorker.controller !== null").unwrap(), "true");
    assert_eq!(run_async(&mut page, LISTEN), expected);
}

#[test]
fn caches_outlive_the_browser() {
    let url = serve(&[("/", HTML, "page"), ("/data", "text/plain", "kept")]);
    let directory = std::env::temp_dir().join(format!("spook-caches-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let run = |script: &str| {
        let mut page = Page::with_profile(200.0, 100.0, &directory).unwrap();
        page.navigate(url.clone());
        page.wait();
        page.evaluate(&format!("var result; (async () => {{ {script} }})().then(text => result = text)"))
            .unwrap();
        page.wait();
        (page.evaluate("result").unwrap(), page)
    };
    let (result, first) =
        run("await (await caches.open('v1')).add('/data'); return (await caches.keys()).join()");
    assert_eq!(result, "v1");
    drop(first);
    let read = "const found = await caches.match('/data'); return found ? await found.text() : 'nothing'";
    let (result, second) = run(read);
    assert_eq!((result.as_str(), second.site_data().len()), ("kept", 1));
    let site = second.site_data()[0].site.clone();
    second.remove_site_data(&site);
    assert!(second.site_data().is_empty());
    drop(second);
    assert_eq!(run(read).0, "nothing");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn old_encodings() {
    let url = serve(&[
        (
            "/",
            "text/html; charset=shift_jis",
            "<body><a href='?q=\u{a5}'></a><form action=/echo accept-charset=euc-kr><input name=a value=&#xD55C;&#x1F600;>\
             </form>",
        ),
        ("/plain", "text/html", "<body>"),
    ]);
    let mut page = load(url.clone());
    let script =
        "a = document.querySelector('a'); a.href = '?q=\u{65E5}\u{E9}'; document.characterSet + a.search";
    assert_eq!(page.evaluate(script).as_deref(), Ok("Shift_JIS?q=%93%FA%26%23233%3B"));
    page.evaluate("document.forms[0].submit()").unwrap();
    page.wait();
    assert!(text(&mut page).contains("a=%C7%D1%26%23128512%3B"), "{}", text(&mut page));
    assert_eq!(load(url.join("plain").unwrap()).evaluate("document.charset").as_deref(), Ok("windows-1252"));
}

#[test]
fn a_long_head_can_still_tell_its_encoding() {
    let head = format!("<script>'<meta charset=big5>'</script>{}", " ".repeat(3000));
    let page = |rest: &str| &*Box::leak(format!("{head}{rest}<body><a href='?\u{e9}'>").into_boxed_str());
    let url = serve(Box::leak(Box::new([
        ("/", "text/html", page("<meta charset=koi8-r>")),
        ("/late", "text/html", page("</head><meta charset=koi8-r>")),
    ])));
    let mut found = load(url.clone());
    assert_eq!(found.evaluate("document.characterSet").as_deref(), Ok("KOI8-R"));
    let mut late = load(url.join("late").unwrap());
    assert_eq!(late.evaluate("document.characterSet").as_deref(), Ok("windows-1252"));
    // Without a page around, nothing else tells it but the default.
    found
        .evaluate(
            "seen = [];
             for (const path of ['/', '/late']) {
                 const request = new XMLHttpRequest();
                 request.open('GET', path);
                 request.responseType = 'document';
                 request.onload = () => seen.push(path + request.response.characterSet);
                 request.send();
             } 0",
        )
        .unwrap();
    found.wait();
    assert_eq!(found.evaluate("seen.sort().join()").as_deref(), Ok("/KOI8-R,/lateUTF-8"));
}

#[test]
fn addresses_in_attributes_are_in_the_encoding_of_the_document() {
    let url = serve(&[
        (
            "/",
            "text/html; charset=windows-1252",
            "<link rel=stylesheet href='style?&#xFF;'><body><b>text</b><table><tr background='?&#xFF;'>",
        ),
        ("/style?%FF", "text/css", "b { color: rgb(1, 2, 3); background: url('?\\ff') }"),
    ]);
    let mut page = load(url);
    let color = page.evaluate("getComputedStyle(document.querySelector('b')).color");
    assert_eq!(color.as_deref(), Ok("rgb(1, 2, 3)"));
    // Only what is in the style sheet itself is in UTF-8.
    for (name, end) in [("b", "?%C3%BF\")"), ("tr", "?%FF\")")] {
        let script = format!("getComputedStyle(document.querySelector('{name}')).backgroundImage");
        let image = page.evaluate(&script).unwrap();
        assert!(image.ends_with(end), "{image}");
    }
}

#[test]
fn event_sources_are_in_the_encoding_of_the_document() {
    let mut page = load(serve(&[("/", "text/html; charset=windows-1252", "<body>")]));
    let script = "source = new EventSource('?\\xFF'); source.close(); new URL(source.url).search";
    assert_eq!(page.evaluate(script).as_deref(), Ok("?%FF"));
}

#[test]
fn a_referrer_policy_is_for_what_is_asked_for_after_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let lines: Vec<String> =
                reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let path = lines.first().and_then(|line| line.split(' ').nth(1)).unwrap_or("").to_owned();
            let referrer = lines
                .iter()
                .find_map(|line| {
                    line.split_once(": ").filter(|(name, _)| name.eq_ignore_ascii_case("referer"))
                })
                .map_or("none", |(_, value)| value);
            let _ = tell.send(format!("{path} {referrer}"));
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntext"
            );
        }
    });
    let mut page = load(url.clone());
    page.evaluate(
        "{ const add = (name, rest) => Object.assign(document.createElement(name), rest);
           const all = new DocumentFragment;
           all.append(add('script', {text: `fetch('/before')`}), add('meta', {name: 'referrer', content: 'no-referrer'}),
               add('script', {text: `fetch('/after')`}));
           document.head.append(all) } 0",
    )
    .unwrap();
    page.wait();
    let mut heard = Vec::new();
    while heard.len() < 2 {
        let next = told.recv_timeout(Duration::from_secs(10)).unwrap();
        heard.extend(Some(next).filter(|next| next.starts_with("/before") || next.starts_with("/after")));
    }
    heard.sort();
    assert_eq!(heard, ["/after none".to_owned(), format!("/before {url}")]);
}

#[test]
fn servers_hear_of_followed_links() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        const PAGE: &str = "<body><a href='#to' ping='/a?&#xFF; mailto:b\n/c'>link</a>";
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let lines: Vec<String> =
                reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let header = |name: &str| {
                let found = lines
                    .iter()
                    .find_map(|line| line.split_once(": ").filter(|(own, _)| own.eq_ignore_ascii_case(name)));
                found.map_or("none", |(_, value)| value).to_owned()
            };
            let mut sent = String::new();
            let length = header("content-length").parse().unwrap_or(0);
            let _ = reader.by_ref().take(length).read_to_string(&mut sent);
            if lines.first().is_some_and(|line| line.starts_with("POST ")) {
                let [kind, to, from, referrer] =
                    ["content-type", "ping-to", "ping-from", "referer"].map(header);
                let _ = tell.send(format!("{} {kind} {to} {from} {referrer} {sent}", lines[0]));
            }
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=windows-1252\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
        }
    });
    let mut page = load(url.clone());
    page.evaluate("document.querySelector('a').click()").unwrap();
    page.wait();
    let mut heard = [(); 2].map(|()| told.recv_timeout(Duration::from_secs(10)).unwrap());
    heard.sort();
    let expected = |path: &str| format!("POST {path} HTTP/1.1 text/ping {url}#to {url} none PING");
    assert_eq!(heard, ["/a?%FF", "/c"].map(expected));
    assert_eq!(page.evaluate("location.hash").as_deref(), Ok("#to"));
}

#[test]
fn processing_instructions_have_their_style_sheets() {
    let mut page = load(serve(&[
        (
            "/",
            "application/xhtml+xml",
            "<?xml-stylesheet href='style.css'?><?other href='style.css'?>\
             <html xmlns='http://www.w3.org/1999/xhtml'><body/></html>",
        ),
        ("/style.css", "text/css", "body { color: red } p { color: lime }"),
    ]));
    let script = "const [first, second] = document.childNodes;
        [first.sheet.cssRules.length, first.sheet.ownerNode === first,
         first.sheet === document.styleSheets[0], second.sheet].map(String).join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("2,true,true,null"));
}

#[test]
fn style_sheets_tell_of_missing_imports_and_alternates() {
    let mut page = load(serve(&[
        ("/", HTML, "<!doctype html><p>a</p>"),
        ("/broken.css", "text/css", "@import 'missing.css'; p { color: rgb(1, 1, 1) }"),
        ("/other.css", "text/css", "p { color: rgb(2, 2, 2) }"),
    ]));
    let script = "log = [];
        add = (name, attributes) => {
            const element = Object.assign(document.createElement(name), attributes);
            element.onload = element.onerror = e => log.push((element.title || name) + ' ' + e.type);
            document.head.append(element);
            return element;
        };
        broken = add('link', { rel: 'stylesheet', href: 'broken.css' });
        other = add('link', { rel: 'alternate stylesheet', href: 'other.css', title: 'other' });
        add('link', { rel: 'alternate stylesheet', href: 'missing.css', title: 'none' });
        add('link', { rel: 'stylesheet', href: '', title: 'empty' });
        add('style', { textContent: '@import \"missing.css\"' });
        add('style', { title: 'changed' }).textContent = '@import \"missing.css\"';
        color = () => getComputedStyle(document.querySelector('p')).color.slice(4, -1); 0";
    page.evaluate(script).unwrap();
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length == 6").is_ok_and(|done| done == "true")
    });
    let expected = "changed error,changed load,link error,none error,other load,style error";
    assert_eq!(page.evaluate("log.sort().join()").as_deref(), Ok(expected));
    let choose = "[color(), other.sheet.disabled, document.styleSheets.length,
        (other.sheet.disabled = false, color())].join('; ')";
    assert_eq!(page.evaluate(choose).as_deref(), Ok("1, 1, 1; true; 4; 2, 2, 2"));
    // The same address again is no reason to load it again.
    page.evaluate("broken.href = broken.href; broken.type = ''; broken.type = ''; 0").unwrap();
    page.run_until(Duration::from_millis(200), &mut |_| false);
    assert_eq!(page.evaluate("log.length").as_deref(), Ok("7"));
}

#[test]
fn scripts_can_change_what_a_sheet_imports() {
    let mut page = load(serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style id=own>@import 'outer.css' screen;
                @import 'inner.css' layer(low) supports(display: block); @import 'inner.css' supports(display: none-such);
                @import 'missing.css'; p { text-indent: 1px }</style>
             <link rel=stylesheet href=outer.css><p id=p>a</p>",
        ),
        ("/outer.css", "text/css", "@import 'inner.css'; p { margin-top: 2px }"),
        ("/inner.css", "text/css", "p { margin-left: 3px }"),
    ]));
    page.evaluate(
        "own = document.styleSheets[0]; rules = own.cssRules;
         outer = rules[0].styleSheet; inner = outer.cssRules[0].styleSheet;
         look = () => (s => [s.marginTop, s.marginLeft, s.textIndent].map(parseFloat).join())(getComputedStyle(p)); 0",
    )
    .unwrap();
    for (script, expected) in [
        ("look()", "2,3,1"),
        (
            "rules.length + ' ' + [...rules].slice(0, 4).map(rule => rule.styleSheet && rule.styleSheet.cssRules.length)",
            "5 2,1,,",
        ),
        (
            "[outer.parentStyleSheet == own, outer.ownerRule == rules[0], outer.ownerNode, outer.title,
              outer.href.endsWith('/outer.css'), rules[0].styleSheet == outer, rules[0].media == outer.media,
              outer.media.mediaText, inner.parentStyleSheet == outer].map(String).join()",
            "true,true,null,null,true,true,true,screen,true",
        ),
        // Each import has a sheet of its own.
        ("String(document.styleSheets[1].cssRules[0].styleSheet == inner)", "false"),
        ("document.styleSheets[1].disabled = true; look()", "2,3,1"),
        ("inner.insertRule('p { margin-left: 4px }', 1); look()", "2,4,1"),
        ("outer.cssRules[1].style.marginTop = '5px'; look()", "5,4,1"),
        // A layer stays below the rest.
        ("rules[1].styleSheet.insertRule('#p { margin-left: 9px; text-indent: 9px }', 0); look()", "5,4,1"),
        ("inner.disabled = true; look()", "5,9,1"),
        ("inner.disabled = false; outer.media.mediaText = 'print'; look()", "16,9,1"),
        ("rules[0].cssText", "@import url(\"outer.css\") print;"),
        ("rules[0].media = 'all'; look()", "5,4,1"),
        ("own.media.mediaText = 'print'; look()", "16,0,0"),
        ("own.media.mediaText = ''; look()", "5,4,1"),
        ("own.deleteRule(0); look() + outer.parentStyleSheet + outer.ownerRule", "16,9,1nullnull"),
    ] {
        assert_eq!(page.evaluate(script).as_deref(), Ok(expected), "{script}");
    }
}

/// Libraries for styles add web fonts like this.
#[test]
fn imports_that_scripts_insert_load_while_the_page_stays() {
    let mut page = load(serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style id=own>p { margin-top: 1px }</style><style id=empty></style><p id=p>a</p>",
        ),
        ("/slow.css", "text/css", "p { margin-top: 9px; margin-left: 2px }"),
        ("/deep/slow.css", "text/css", "p { text-indent: 3px }"),
        ("/deep/outer.css", "text/css", "p { margin-right: 4px }"),
    ]));
    page.evaluate(
        "look = () => (s => [s.marginTop, s.marginLeft, s.textIndent, s.marginRight].map(parseFloat).join())
            (getComputedStyle(p)); sheet = own.sheet; rules = sheet.cssRules; 0",
    )
    .unwrap();
    for (script, now, later) in [
        ("sheet.insertRule('@import \"slow.css\"')", "1,0,0,0", "1,2,0,0"),
        // Those that are not there, or that nobody wants anymore, change nothing.
        ("sheet.insertRule('@import \"missing.css\"')", "1,2,0,0", "1,2,0,0"),
        ("sheet.insertRule('@import \"deep/slow.css\"'); sheet.deleteRule(0)", "1,2,0,0", "1,2,0,0"),
        ("sheet.insertRule('@import \"deep/slow.css\" print')", "1,2,0,0", "1,2,0,0"),
        ("empty.sheet.insertRule('@import \"deep/outer.css\"')", "1,2,0,0", "1,2,0,4"),
        // The address is relative to the sheet that has the rule.
        ("empty.sheet.cssRules[0].styleSheet.insertRule('@import \"slow.css\"')", "1,2,0,4", "1,2,3,4"),
        // This one lacks its end, but those behind it still count.
        (
            "s = empty.sheet.cssRules[0].styleSheet; s.insertRule('p { color: red', s.cssRules.length - 1)",
            "1,2,3,4",
            "1,2,3,4",
        ),
        ("sheet.media.mediaText = 'print'", "16,0,3,4", "16,0,3,4"),
        ("sheet.media.mediaText = ''", "1,2,3,4", "1,2,3,4"),
    ] {
        page.evaluate(script).unwrap();
        assert_eq!(page.evaluate("look()").as_deref(), Ok(now), "{script}");
        page.wait();
        assert_eq!(page.evaluate("look()").as_deref(), Ok(later), "{script}, later");
    }
    let script = "[...rules].map(rule => rule.styleSheet?.cssRules.length).join() + (own.sheet == sheet)";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1,,1,true"));
}

#[test]
fn style_elements_have_their_sheet_before_what_it_imports() {
    let mut page = load(serve(&[
        ("/", HTML, "<!doctype html><p id=p>a</p>"),
        ("/slow.css", "text/css", "p { margin-top: 9px; margin-left: 2px }"),
    ]));
    let script = "log = []; made = document.createElement('style');
        look = () => (s => [s.marginTop, s.marginLeft, s.textIndent].map(parseFloat).join())(getComputedStyle(p));
        made.textContent = '@import \"slow.css\"; @import \"missing.css\"; p { margin-top: 1px }';
        made.onload = made.onerror = event => log.push(event.type);
        document.head.append(made); sheet = made.sheet; rule = sheet.cssRules[0];
        [document.styleSheets.length, sheet.cssRules.length, rule.styleSheet, look()].map(String).join('; ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1; 3; null; 1,0,0"));
    // What a script does until then is not lost, and neither is what it moved.
    let script = "sheet.insertRule('p { text-indent: 3px }', 3); sheet.deleteRule(1); look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1,0,3"));
    page.wait();
    let script = "[made.sheet == sheet, sheet.cssRules[0] == rule, rule.styleSheet.cssRules.length, look(),
        log.join()].join('; ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("true; true; 1; 1,2,3; error"));
}

#[test]
fn only_the_first_title_applies() {
    let mut page = load(serve(&[
        (
            "/",
            HTML,
            "<!doctype html><link rel='alternate stylesheet' title=b href=b.css disabled>
             <style>p { color: rgb(1, 1, 1) }</style><style title=a>p { color: rgb(2, 2, 2) }</style>
             <style title=c>p { color: rgb(3, 3, 3) }</style><p>a</p><div></div>",
        ),
        ("/b.css", "text/css", "p { color: rgb(4, 4, 4) !important }"),
    ]));
    let script = "log = []; b = document.querySelector('link');
        [, a, c] = document.querySelectorAll('style');
        color = () => getComputedStyle(document.querySelector('p')).color.slice(4, -1);
        [color(), a.sheet.disabled, c.sheet.disabled, (c.sheet.disabled = false, color())].join('; ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("2, 2, 2; false; true; 3, 3, 3"));
    // One that comes earlier in the page, but later, does not decide it.
    let script = "a.before(Object.assign(document.createElement('style'),
            { title: 'd', textContent: 'p { color: rgb(5, 5, 5) !important }' }));
        const root = document.querySelector('div').attachShadow({ mode: 'open' });
        root.innerHTML = '<style title=e>i { color: rgb(6, 6, 6) }</style><i></i>';
        [color(), getComputedStyle(root.querySelector('i')).color, root.styleSheets[0].title].map(String).join('; ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("3, 3, 3; rgb(6, 6, 6); null"));
    // Links that were disabled apply once they are not, but copies do not.
    let script = "b.onload = () => log.push('b ' + color()); b.remove(); b.disabled = false;
        const copy = b.cloneNode(); copy.onload = () => { log.push('copy ' + color()); document.head.append(b) };
        document.head.append(copy); 0";
    page.evaluate(script).unwrap();
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length == 2").is_ok_and(|done| done == "true")
    });
    assert_eq!(page.evaluate("log.join('; ')").as_deref(), Ok("copy 3, 3, 3; b 4, 4, 4"));
}

const TITLED: &[(&str, &str, &str)] = &[
    ("/a.css", "text/css", "p { color: rgb(1, 1, 1) }"),
    ("/b.css", "text/css", "p { margin-top: 2px }"),
    ("/c.css", "text/css", "p { padding-top: 3px }"),
    ("/d.css", "text/css", "p { text-indent: 4px }"),
];

/// What a page has of the sheets in `TITLED`, once it has loaded and `script`
/// has run.
fn titled(html: &'static str, script: &str) -> String {
    let mut routes = vec![("/", HTML, html)];
    routes.extend(TITLED);
    let mut page = load(serve(routes.leak()));
    page.evaluate(&format!("{script}; 0")).unwrap();
    page.run_until(Duration::from_millis(500), &mut |_| false);
    let look = "(({ color, marginTop, paddingTop, textIndent }) =>
        [color == 'rgb(1, 1, 1)' && 'a', marginTop == '2px' && 'b', paddingTop == '3px' && 'c', textIndent == '4px' && 'd']
            .filter(Boolean).join(''))(getComputedStyle(document.querySelector('p')))";
    page.evaluate(look).unwrap()
}

/// Pages without scripts leave out what does not apply, until one looks.
#[test]
fn sheets_that_are_off_are_there_for_a_script_that_comes_late() {
    let mut page = load(serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style title=a>p { color: rgb(1, 1, 1) }</style>
             <style title=b>p { color: rgb(2, 2, 2) }</style>
             <link rel='alternate stylesheet' title=c href=c.css><p id=p>a</p>",
        ),
        ("/c.css", "text/css", "p { color: rgb(3, 3, 3) }"),
    ]));
    let first = "all = document.styleSheets; [all.length > 1, all[0].disabled, all[1].disabled].join()";
    assert_eq!(page.evaluate(first).as_deref(), Ok("true,false,true"));
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("all.length == 3").is_ok_and(|done| done == "true")
    });
    let look = "color = () => getComputedStyle(p).color.slice(4, -1);
        [color(), all[2].disabled, (all[2].disabled = false, color())].join('; ')";
    assert_eq!(page.evaluate(look).as_deref(), Ok("1, 1, 1; true; 3, 3, 3"));
}

#[test]
fn sheets_with_titles_apply_like_pages_expect() {
    let add = "const add = (name, attributes, before) => {
            const element = document.createElement(name);
            for (const name in attributes) element.setAttribute(name, attributes[name]);
            if (name == 'style') element.textContent = attributes.text;
            document.head.insertBefore(element, before ?? null);
            return element;
        };";
    for (html, script, expected) in [
        // All with the first title, and all without one wherever they are.
        (
            "<!doctype html><link rel=stylesheet href=a.css><link rel=stylesheet title=x href=b.css>
             <link rel=stylesheet title=x href=c.css><link rel=stylesheet href=d.css><p>a",
            "",
            "abcd",
        ),
        (
            "<!doctype html><link rel=stylesheet title=x href=a.css><link rel=stylesheet title=y href=b.css>
             <link rel=stylesheet title='' href=c.css><style>p { text-indent: 4px }</style><p>a",
            "",
            "acd",
        ),
        // Alternate ones do not decide it, but are part of it.
        (
            "<!doctype html><link rel='alternate stylesheet' title=y href=a.css>
             <link rel='alternate stylesheet' title=x href=b.css><link rel=stylesheet title=x href=c.css>
             <link rel=stylesheet href=d.css><p>a",
            "",
            "bcd",
        ),
        // Without a preferred look there are only the others.
        (
            "<!doctype html><link rel='alternate stylesheet' title=y href=a.css><link rel=stylesheet href=d.css><p>a",
            "",
            "d",
        ),
        (
            "<!doctype html><style title=x>p { color: rgb(1, 1, 1) }</style><style title=y>p { margin-top: 2px }</style>
             <style title=x>p { padding-top: 3px }</style><style>p { text-indent: 4px }</style><p>a",
            "",
            "acd",
        ),
        // Those that come late.
        (
            "<!doctype html><link rel=stylesheet href=d.css><p>a",
            "add('link', { rel: 'stylesheet', title: 'x', href: 'a.css' })",
            "ad",
        ),
        ("<!doctype html><p>a", "add('style', { title: 'x', text: 'p { color: rgb(1, 1, 1) }' })", "a"),
        (
            "<!doctype html><p>a",
            "add('link', { rel: 'alternate stylesheet', title: 'y', href: 'b.css' });
             setTimeout(() => add('link', { rel: 'stylesheet', title: 'x', href: 'a.css' }), 50)",
            "a",
        ),
        (
            "<!doctype html><link rel=stylesheet title=x href=a.css><p>a",
            "add('link', { rel: 'stylesheet', title: 'x', href: 'b.css' }, document.head.firstChild);
             add('link', { rel: 'stylesheet', title: 'y', href: 'c.css' }, document.head.firstChild);
             add('link', { rel: 'stylesheet', href: 'd.css' }, document.head.firstChild)",
            "abd",
        ),
        (
            "<!doctype html><p>a",
            "add('style', { title: 'x', text: 'p { color: rgb(1, 1, 1) }' }, document.head.firstChild);
             add('style', { title: 'y', text: 'p { margin-top: 2px }' }, document.head.firstChild)",
            "a",
        ),
        // Links that load first for no media, as many pages have it.
        (
            "<!doctype html><link rel=stylesheet title=x href=a.css media=print onload='this.media=\"all\"'><p>a",
            "",
            "a",
        ),
        // Those that failed or never came decide nothing.
        (
            "<!doctype html><link rel=stylesheet title=x href=missing.css><link rel=stylesheet title=y href=b.css>
             <link rel=stylesheet title=z href=c.css><link rel=stylesheet href=d.css><p>a",
            "",
            "bd",
        ),
        (
            "<!doctype html><p>a",
            "add('link', { rel: 'stylesheet', title: 'x', href: 'missing.css' }).onerror = () =>
                 add('link', { rel: 'stylesheet', title: 'y', href: 'b.css' })",
            "b",
        ),
        (
            "<!doctype html><p>a",
            "add('link', { rel: 'stylesheet', title: 'x', href: 'a.css' }).remove();
             add('link', { rel: 'stylesheet', title: 'y', href: 'b.css' })",
            "b",
        ),
        // How pages with a choice of looks switch between them.
        (
            "<!doctype html><link rel=stylesheet title=x href=a.css><link rel='alternate stylesheet' title=y href=b.css>
             <link rel=stylesheet href=d.css><p>a",
            "for (const link of document.querySelectorAll('link[title]')) {
                 link.disabled = true;
                 if (link.title == 'y') link.disabled = false;
             }",
            "bd",
        ),
        (
            "<!doctype html><link rel=stylesheet title=x href=a.css><link rel='alternate stylesheet' title=y href=b.css>
             <script></script><p>a",
            "setTimeout(() => { for (const sheet of document.styleSheets) sheet.disabled = sheet.title != 'y' }, 200)",
            "b",
        ),
    ] {
        assert_eq!(titled(html, &format!("{add} {script}")), expected, "{html} {script}");
    }
}

#[test]
fn links_keep_their_style_sheet_until_the_next_one_is_there() {
    let mut page = load(serve(&[
        ("/", HTML, "<!doctype html><link rel=stylesheet href=a.css><style></style><p>a</p>"),
        ("/a.css", "text/css", "p { color: rgb(1, 1, 1) }"),
        ("/slow.css", "text/css", "p { color: rgb(2, 2, 2) }"),
    ]));
    let script = "log = []; link = document.querySelector('link'); before = link.sheet;
        look = () => getComputedStyle(document.querySelector('p')).color.slice(4, -1) + '; ' +
            [link.sheet === before, document.styleSheets.length].join('; ');
        link.onload = () => log.push(look()); link.href = 'slow.css'; look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1, 1, 1; true; 2"));
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length == 1").is_ok_and(|done| done == "true")
    });
    assert_eq!(page.evaluate("log[0]").as_deref(), Ok("2, 2, 2; false; 2"));
    assert_eq!(page.evaluate("link.removeAttribute('href'); look()").as_deref(), Ok("0, 0, 0; false; 1"));
}

#[test]
fn changed_style_elements_have_another_sheet() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<style id=s>p { color: red }</style>", None);
    let script = "let sheet = s.sheet;
        const is_new = change => { change(); const old = sheet; sheet = s.sheet; return sheet !== old };
        const comment = new Comment('a');
        [() => s.append(comment), () => comment.appendData('b'), () => comment.remove(),
         () => s.append(new DocumentFragment()), () => s.normalize(), () => s.media = 'all',
         () => s.textContent = s.textContent].map(is_new).join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("true,true,true,false,false,false,true"));
}

#[test]
fn only_style_sheets_of_the_parser_hold_up_scripts() {
    const LOOK: &str = "<p>a</p><script>look = getComputedStyle(document.querySelector('p')).color</script>";
    let made = "<!doctype html><script>for (const name of ['link', 'style']) {
            const element = document.createElement(name);
            Object.assign(element, { rel: 'stylesheet', href: 'slow.css', textContent: '@import \"slow.css\"' });
            document.head.append(element);
        }</script>";
    for (start, color) in
        [(made, "rgb(0, 0, 0)"), ("<!doctype html><link rel=stylesheet href=slow.css>", "rgb(1, 1, 1)")]
    {
        let source = Box::leak(format!("{start}{LOOK}").into_boxed_str());
        let mut page = load(serve(Box::leak(Box::new([
            ("/", HTML, &*source),
            ("/slow.css", "text/css", "p { color: rgb(1, 1, 1) }"),
        ]))));
        assert_eq!(page.evaluate("look").as_deref(), Ok(color));
        let later = "getComputedStyle(document.querySelector('p')).color == 'rgb(1, 1, 1)'";
        page.run_until(Duration::from_secs(10), &mut |page| page.evaluate(later).as_deref() == Ok("true"));
        assert_eq!(page.evaluate(later).as_deref(), Ok("true"));
    }
}

/// Many pages have most of their style from scripts, and change their address
/// without loading anything.
#[test]
fn styles_of_scripts_outlive_the_address_of_the_page() {
    let url = serve(&[
        (
            "/",
            "text/html",
            "<link rel=stylesheet href=own.css><style id=s>p { color: red }</style><p>a</p><script>
            const made = document.createElement('style'), adopted = new CSSStyleSheet();
            document.head.append(made);
            made.sheet.insertRule('p { color: rgb(1, 1, 1) }');
            s.sheet.insertRule('p { margin-left: 1px }', 1);
            adopted.replaceSync('p { padding-left: 2px }');
            adopted.insertRule('p { padding-right: 3px }');
            document.adoptedStyleSheets = [adopted];
            const link = document.querySelector('link'), p = document.querySelector('p');
            const all = () => [link, s, made].map(e => e.sheet);
            let before;
            function look() {
                // Any other sheet makes the page look at all of them again.
                document.head.append(document.createElement('style'));
                const c = getComputedStyle(p);
                before ??= all();
                return [c.color.slice(4, -1), c.marginLeft, c.paddingLeft, c.paddingRight, c.textIndent,
                    all().every((sheet, i) => sheet && sheet === before[i])].join('; ');
            }
            </script>",
        ),
        ("/own.css", "text/css", "p { text-indent: 4px }"),
    ]);
    let mut page = load(url);
    let expected = "1, 1, 1; 1px; 2px; 3px; 4px; true";
    let mut after = |change: &str, path: &str| {
        page.evaluate(change).unwrap();
        page.run_until(Duration::from_secs(5), &mut |page| {
            page.evaluate("location.pathname + location.hash").as_deref() == Ok(path)
        });
        assert_eq!(page.evaluate("look()").as_deref(), Ok(expected), "{change}");
        page.wait();
        assert_eq!(page.evaluate("look()").as_deref(), Ok(expected), "later after {change}");
    };
    after("0", "/");
    after("history.pushState(0, '', '/deep/page')", "/deep/page");
    after("history.replaceState(0, '', '/deeper/still/page')", "/deeper/still/page");
    after("location.hash = 'part'", "/deeper/still/page#part");
    after("history.back()", "/deeper/still/page");
    after("history.back()", "/");
    after("history.forward()", "/deeper/still/page");
    after("history.go(1)", "/deeper/still/page#part");
}

#[test]
fn sheets_stay_the_same_for_other_media() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<style id=s>p { color: red }</style><p>a</p>", None);
    let change = "const p = document.querySelector('p'), sheet = s.sheet;
        sheet.insertRule('p { color: rgb(1, 1, 1) }', 1);
        look = () => getComputedStyle(p).color.slice(4, -1) + ' ' + (s.sheet === sheet); look()";
    assert_eq!(page.evaluate(change).as_deref(), Ok("1, 1, 1 true"));
    let mut after = |change: &str| page.evaluate(&format!("{change}; look()")).unwrap();
    assert_eq!(after("s.media = 'all'"), "1, 1, 1 true");
    assert_eq!(after("s.media = 'print'"), "0, 0, 0 true");
    assert_eq!(after("s.media = ''"), "1, 1, 1 true");
    assert_eq!(after("s.textContent = 'p { color: rgb(2, 2, 2) }'"), "2, 2, 2 false");
}

#[test]
fn scripts_see_and_change_the_namespaces_of_sheets() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<style id=s media=all>@namespace url(http://www.w3.org/1999/xhtml); @namespace v 'http://www.w3.org/2000/svg';
         v|a { color: rgb(1, 1, 1) }</style><svg><a id=t></a></svg>",
        None,
    );
    let start =
        "sheet = s.sheet; rules = sheet.cssRules; look = () => getComputedStyle(t).color.slice(4, -1);
        fails = f => { try { f(); return 'no' } catch (e) { return e.name } };
        [first, second, third] = rules;
        [look(), rules.length, first.type, second instanceof CSSNamespaceRule, first.prefix, second.prefix,
            second.namespaceURI, second.cssText, third.selectorText].join('|')";
    let right = "1, 1, 1|3|10|true||v|http://www.w3.org/2000/svg|@namespace v url(\"http://www.w3.org/2000/svg\");|v|a";
    assert_eq!(page.evaluate(start).as_deref(), Ok(right));
    let change = "const log = [];
        third.selectorText = '*|*#t'; log.push(third.selectorText, look());
        third.selectorText = 'a'; log.push(third.selectorText, look());
        third.selectorText = 'w|a'; log.push(third.selectorText);
        sheet.insertRule('v|a { color: rgb(2, 2, 2) }', 3); log.push(look());
        log.push(fails(() => sheet.insertRule('w|a {}', 3)), fails(() => sheet.insertRule('b {}', 1)),
            fails(() => sheet.insertRule('@namespace w \"w\"', 2)), fails(() => sheet.deleteRule(0)));
        sheet.deleteRule(3); sheet.deleteRule(2); sheet.deleteRule(0);
        sheet.insertRule('@namespace w \"http://www.w3.org/2000/svg\"', 1);
        sheet.insertRule('w|a { color: rgb(3, 3, 3) }', 2); log.push(rules.length, look()); log.join('|')";
    let right = "*|*#t|1, 1, 1|a|0, 0, 0|a|2, 2, 2|SyntaxError|HierarchyRequestError|InvalidStateError|\
        InvalidStateError|3|3, 3, 3";
    assert_eq!(page.evaluate(change).as_deref(), Ok(right));
}

/// Google makes sure of its rules like this before it uses them.
#[test]
fn documents_without_a_window_have_style_sheets() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html("<style>p { color: red }</style><p>x", None);
    let run = "const other = document.implementation.createHTMLDocument('');
        const style = other.createElement('style'); const log = [style.sheet];
        other.head.append(style); const { sheet } = style; sheet.insertRule('a { color: blue }', 0);
        log.push(sheet.cssRules.length, sheet.cssRules[0] instanceof CSSStyleRule, sheet.cssRules[0].cssText);
        log.push(style.sheet === sheet, sheet.ownerNode === style, other.styleSheets.length, other.styleSheets[0] === sheet);
        style.disabled = true; log.push(sheet.disabled);
        style.textContent = 'b { top: 0 } i { top: 0 }'; log.push(style.sheet === sheet, style.sheet.cssRules.length);
        style.type = 'text/plain'; log.push(style.sheet, other.styleSheets.length);
        const parsed = new DOMParser().parseFromString('<style media=print>u { top: 0 }</style>', 'text/html');
        log.push(parsed.styleSheets[0].media.mediaText, document.styleSheets.length,
            getComputedStyle(document.querySelector('p')).color);
        log.map(String).join('|')";
    let expected =
        "null|1|true|a { color: blue; }|true|true|1|true|true|false|2|null|0|print|1|rgb(255, 0, 0)";
    assert_eq!(page.evaluate(run).as_deref(), Ok(expected));
}

/// Scripts of many sites walk through the plugins without a second thought.
#[test]
fn plugins_can_be_counted() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html("<p>x", None);
    let run = "const names = []; for (const plugin of navigator.plugins) names.push(plugin.name);
        [navigator.plugins.length, navigator.mimeTypes.length, names.length, navigator.plugins[0],
         navigator.plugins.item(0), navigator.mimeTypes.namedItem('application/pdf'), navigator.plugins.refresh(),
         navigator.plugins === navigator.plugins, String(navigator.plugins), String(navigator.mimeTypes)].join()";
    let expected = "0,0,0,,,,,true,[object PluginArray],[object MimeTypeArray]";
    assert_eq!(page.evaluate(run).as_deref(), Ok(expected));
}

#[test]
fn scripts_change_style_sheets() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style id=s>p { color: red } @media print { p { color: lime } }</style><style id=e></style>
        <p>a</p><div id=h></div><script>
        const color = element => getComputedStyle(element).color.slice(4, -1);
        const p = document.querySelector('p'), found = [s.sheet.cssRules.length, color(p)];
        e.sheet.insertRule('p { color: rgb(1, 1, 1) }');
        found.push(color(p));
        e.sheet.cssRules[0].style.color = 'rgb(2, 2, 2)';
        found.push(color(p));
        const made = new CSSStyleSheet();
        made.replaceSync('p { color: rgb(3, 3, 3) } :host { color: rgb(4, 4, 4) }');
        document.adoptedStyleSheets.push(made);
        found.push(color(p));
        h.attachShadow({ mode: 'open' }).adoptedStyleSheets = [made];
        found.push(color(h));
        document.adoptedStyleSheets = [];
        e.sheet.disabled = true;
        found.push(color(p));
        document.title = found.join('; ');
        </script>";
    page.load_html(html, None);
    page.run_until(std::time::Duration::from_secs(5), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), "2; 255, 0, 0; 1, 1, 1; 2, 2, 2; 3, 3, 3; 4, 4, 4; 255, 0, 0");
}

#[test]
fn pages_with_scripts_to_start_are_not_at_rest() {
    let mut page =
        load(serve(&[("/", HTML, "<body>"), ("/slow.js", JS, "export default 1")]).join("/").unwrap());
    assert!(page.is_at_rest());
    let script = "const s = document.createElement('script'); s.type = 'module';
        s.textContent = 'import one from \"/slow.js\"; document.title = one';
        document.body.append(s); ''";
    page.evaluate(script).unwrap();
    assert!(!page.is_at_rest());
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.title(), "1");
}

#[test]
fn import_maps_say_what_modules_have_to_be() {
    let source = "<script type=importmap>{\"imports\": {\"a\": \"/a.js\"}, \"integrity\": {
            \"/a.js\": \"sha256-2tlpeAV/wScEXB1LU20U6zTg2mjdLUjr/jKPZLa5XVM=\", \"/b.js\": \"sha256-2tlpeAV/wScEXB1LU20U6zTg2mjdLUjr/jKPZLa5XVM=\"}}</script><p id=p></p><script>
        const show = async at => p.append(await import(at).then(m => m.default, e => e.name), ' ');
        show('a').then(() => show('/b.js')).then(() => show('/c.js'))</script>";
    let routes = [
        ("/", HTML, source),
        ("/a.js", JS, MODULE),
        ("/b.js", JS, "export default 'bad'"),
        ("/c.js", JS, MODULE),
    ];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("p.textContent").unwrap(), "good TypeError good ");
}

#[test]
fn pages_with_an_inline_style_sheet_finish_loading() {
    let mut page = Page::new(200.0, 100.0);
    let markup = "<script>onload = () => document.title = 'done'</script><style>b { color: red }</style>";
    page.load_html(markup, None);
    let started = Instant::now();
    page.run_until(Duration::from_secs(20), &mut |page| page.title() == "done");
    assert!(started.elapsed() < Duration::from_secs(10));
}

const MODULE: &str = "export default 'good'";

#[test]
fn scripts_load_fonts() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>@font-face { font-family: A; src: url(data:,x) }</style><script>
        const found = [document.fonts.size, document.fonts.check('10px A'), document.fonts.check('10px B')];
        const own = new FontFace('Own', new Uint8Array(9), { weight: 'bold' });
        document.fonts.add(own);
        found.push(document.fonts.size, own.weight, own.status);
        document.fonts.load('10px A').catch(error => {
            found.push(error.name);
            return document.fonts.ready;
        }).then(fonts => {
            found.push(fonts === document.fonts, fonts.status);
            document.title = found.join();
        });
        </script>";
    page.load_html(html, None);
    page.run_until(std::time::Duration::from_secs(5), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), "1,false,true,2,bold,error,NetworkError,true,loaded");
    page.run_until(std::time::Duration::from_secs(5), &mut |page| page.is_at_rest());
    assert!(page.is_at_rest());
}

#[test]
fn a_font_that_changes_while_it_loads_still_ends() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<script>
        const own = new FontFace('Own', 'url(data:,x)');
        document.fonts.add(own);
        own.load().catch(error => error.name).then(async name => {
            const fonts = await document.fonts.ready;
            document.title = [name, own.display, own.status, fonts.status].join();
        });
        own.display = 'swap';
        </script>";
    page.load_html(html, None);
    page.run_until(std::time::Duration::from_secs(5), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), "NetworkError,swap,error,loaded");
}

#[test]
fn every_document_has_its_own_target_before_it_is_loaded() {
    const INSIDE: &str = "<style>:target { width: 7px }</style><script>onload = () => parent.log.push(
        String(document.querySelectorAll(':target').length) + document.querySelector(':target')?.id)</script>
        <div id=a></div><div id=b></div>";
    const SOURCE: &str = "<script>var log = []; onload = () => log.push(document.querySelector(':target')?.id)</script>
        <p id=own></p><iframe src=/inside#a></iframe><iframe src=/inside#b></iframe><iframe src=/inside></iframe>";
    let server = serve(&[("/", HTML, SOURCE), ("/inside", HTML, INSIDE)]);
    let mut page = load(server.join("#own").unwrap());
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    let all = "log.sort().join() + ' ' + [document, ...Array.from(frames, f => f.document)]
        .map(d => [...d.querySelectorAll(':target')].map(e => e.id + (getComputedStyle(e).width === '7px'))).join('|')";
    assert_eq!(page.evaluate(all).unwrap(), "0undefined,1a,1b,own ownfalse|atrue|btrue|");
    // Going elsewhere in one of them leaves the others alone.
    let moved = page.evaluate(
        "frames[0].location.hash = 'b'; location.hash = 'none';
        [document, ...Array.from(frames, f => f.document)].map(d => d.querySelector(':target')?.id).join('|')",
    );
    assert_eq!(moved.unwrap(), "|b|b|");
}

#[test]
fn requests_have_no_document_for_broken_xml() {
    let mut page = load(serve(&[
        ("/", HTML, ""),
        ("/good", "text/xml", "<a>b</a>"),
        ("/open", "text/xml", "<a>"),
        ("/crossed", "image/svg+xml", "<a><b></a></b>"),
        ("/two", "application/xml", "<a/><b/>"),
        ("/empty", "text/xml", ""),
        ("/html", HTML, "<a><b></a>"),
    ]));
    let all = page.evaluate(
        "found = [];
        for (const path of ['good', 'open', 'crossed', 'two', 'empty', 'html']) {
            const request = new XMLHttpRequest();
            request.open('GET', path);
            request.responseType = 'document';
            request.onload = () => {
                const [first, second] = [request.response, request.responseXML];
                found.push(path + (first && first.documentElement.localName) + (first === second));
            };
            request.send();
        } 0",
    );
    assert!(all.is_ok());
    page.wait();
    let all = page.evaluate(
        "found.sort().join() + new DOMParser().parseFromString('<a>', 'text/xml').documentElement.localName",
    );
    assert_eq!(
        all.unwrap(),
        "crossednulltrue,emptynulltrue,goodatrue,htmlhtmltrue,opennulltrue,twonulltrueparsererror"
    );
}

#[test]
fn only_text_changes_the_encoding_that_a_request_names() {
    let mut page = load(serve(&[("/", HTML, "")]));
    let all = page.evaluate(
        "const plain = new XMLHttpRequest(), ask = (body, kind) => {
            plain.open('POST', '/kind', false);
            plain.setRequestHeader('content-type', kind);
            plain.send(body);
            return plain.responseText;
        };
        const page = new DOMParser().parseFromString('<p>', 'text/html');
        ['a', new URLSearchParams('a=b'), page, new Blob(['a'], { type: 'text/plain;charset=UTF-8' }), new Uint8Array(1)]
            .map(body => ask(body, 'a/b;charset=koi8-r')).join()",
    );
    let (text, bytes) = ("a/b;charset=UTF-8", "a/b;charset=koi8-r");
    assert_eq!(all.unwrap(), [text, text, text, bytes, bytes].join(","));
}

#[test]
fn what_loads_early_is_asked_for_again() {
    let source = "<head><meta http-equiv=Content-Security-Policy content=\"script-src 'nonce-n'\">
        <script nonce=n>document.addEventListener('securitypolicyviolation',
            e => log.push(e.blockedURI.split('/').pop())); const log = []</script>
        <script src=/a.js x=<script nonce=n></script><script nonce=n src=/b.js></script>
        <script src=/c.js></script>";
    const SCRIPT: &str = "log.push('ran')";
    let routes = [("/", HTML, source), ("/a.js", JS, SCRIPT), ("/b.js", JS, SCRIPT), ("/c.js", JS, SCRIPT)];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("log.sort().join()").unwrap(), "a.js,c.js,ran");
}

#[test]
fn load_sees_only_requested_backgrounds_even_when_decoding_fails() {
    let page = load(serve(&[
        (
            "/",
            HTML,
            "<style>
                div { background-image: url(/slow.bmp), url(/slow-broken.bmp) }
                aside { display: none; background-image: url(/hidden.bmp) }
            </style><div>First</div><div>Second</div><aside>Hidden</aside>
            <script>
                onload = () => {
                    const loads = performance.getEntriesByType('resource');
                    document.title = loads.map(e => new URL(e.name).pathname).sort().join();
                };
            </script>",
        ),
        ("/slow.bmp", "image/bmp", PICTURE),
        ("/slow-broken.bmp", "image/bmp", "broken"),
        ("/hidden.bmp", "image/bmp", PICTURE),
    ]));
    assert_eq!(page.title(), "/slow-broken.bmp,/slow.bmp");
}

#[test]
fn load_waits_for_style_pictures_in_each_request_mode() {
    let mut page = load(serve(&[
        (
            "/",
            HTML,
            "<style>
            :root { --picture: url(/slow.bmp) }
            p::before, p::after { content: ''; display: block; height: 10px }
            p::before { background-image: var(--picture) }
            p::after { mask-image: var(--picture) }
            .changed { color: blue }
        </style><p></p><script>
            const entries = () => performance.getEntriesByName(new URL('/slow.bmp', location), 'resource');
            onload = () => {
                document.title = entries().map(e => e.initiatorType).join();
                document.querySelector('p').className = 'changed';
                document.body.offsetHeight;
            };
        </script>",
        ),
        ("/slow.bmp", "image/bmp", PICTURE),
    ]));
    page.run_until(Duration::from_secs(5), &mut |page| page.is_at_rest());
    assert_eq!(page.title(), "css,css");
    assert_eq!(page.evaluate("entries().length").unwrap(), "2");
}

#[test]
fn documents_in_embeds_and_objects_say_what_asked_for_them() {
    const SOURCE: &str = "<script>const said = () => performance.getEntriesByType('resource')
            .map(e => new URL(e.name).pathname + ' ' + e.initiatorType).sort().join()</script>
        <embed src=/a type=text/html><object data=/b type=text/html></object><iframe src=/c></iframe>";
    let mut page =
        load(serve(&[("/", HTML, SOURCE), ("/a", HTML, "a"), ("/b", HTML, "b"), ("/c", HTML, "c")]));
    let expected = "/a embed,/b object,/c iframe";
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate("said()").as_deref() == Ok(expected));
    assert_eq!(page.evaluate("said()").as_deref(), Ok(expected));
}

#[test]
fn objects_ask_once_for_pictures_that_only_the_server_knows() {
    let source = "<style>body { margin: 0 } object { display: block }</style>
        <script>const log = [], hear = e => log.push(e.type + ' ' + e.target.id)</script>
        <object id=a data=/reports onload=hear(event) onerror=hear(event)></object>
        <object id=b data=/missing.bmp onload=hear(event) onerror=hear(event)></object>";
    let routes = [("/", HTML, source), ("/reports", "image/bmp", PICTURE)];
    let (url, heard) = serve_and_hear(Box::leak(Box::new(routes)));
    let mut page = load(url);
    let state = "[...log.sort(), a.offsetWidth, a.offsetHeight, a.contentWindow].join()";
    let expected = "error b,load a,1,1,";
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate(state).as_deref() == Ok(expected));
    assert_eq!(page.evaluate(state).as_deref(), Ok(expected));
    assert_eq!(page.evaluate("performance.getEntriesByType('resource').length").as_deref(), Ok("2"));
    assert_eq!(heard.try_iter().count(), 1);
}

#[test]
fn pages_hear_how_long_things_took() {
    // The script comes first, as what is shown before it loads before it.
    let source = "<script>
        const seen = [];
        new PerformanceObserver(list => seen.push(...list.getEntries().map(e => e.entryType + ' ' + e.name)))
            .observe({ entryTypes: ['mark', 'measure', 'resource'] });
        performance.mark('a', { startTime: 1 });
        performance.mark('b', { startTime: 5, detail: { of: 'b' } });
        const between = performance.measure('ab', 'a', 'b');
        fetch('/data').then(answer => answer.text()).then(() => {
            const [load] = performance.getEntriesByName(new URL('/data', location));
            const known = [between.duration, performance.getEntriesByName('b')[0].detail.of, load.initiatorType,
                load.responseStatus, load.decodedBodySize, load.responseEnd >= load.responseStart];
            document.title = known.join() + (load.requestStart > 0);
        });
        </script><style>p { background: url(/own.png) }</style><p>a</p><iframe src=/inside></iframe>";
    let routes = [
        ("/", HTML, source),
        ("/data", TEXT, "12345"),
        ("/inside", HTML, "<script>fetch('/secret').then(() => parent.done = true)</script>"),
        ("/secret", TEXT, "1"),
    ];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    let end = std::time::Duration::from_secs(10);
    page.run_until(end, &mut |page| page.is_at_rest() && !page.title().is_empty());
    assert_eq!(page.title(), "4,b,fetch,200,5,truetrue");
    let seen = page.evaluate("seen.map(n => n.replace(location.origin, '')).sort().join()").unwrap();
    assert_eq!(seen, "mark a,mark b,measure ab,resource /data,resource /inside,resource /own.png");
}

#[test]
fn isolated_pages_only_have_what_agrees_to_it() {
    const ISOLATED: &str = "text/html\r\nCross-Origin-Opener-Policy: same-origin\r\n\
        Cross-Origin-Embedder-Policy: require-corp";
    const STRICT: &str = "text/html\r\nCross-Origin-Embedder-Policy: require-corp";
    let source = "<iframe src=/plain></iframe><iframe src=/strict></iframe><script>
        const log = []; onmessage = e => log.push(e.data);
        new ReportingObserver(list => list.forEach(r => log.push(r.body.type))).observe();
        log.push(crossOriginIsolated, typeof SharedArrayBuffer, crossOriginEmbedderPolicy,
            structuredClone(new SharedArrayBuffer(8)).byteLength)</script>";
    let routes = [
        ("/", ISOLATED, source),
        ("/plain", HTML, "<script>parent.postMessage('plain', '*')</script>"),
        ("/strict", STRICT, "<script>parent.postMessage('strict ' + crossOriginIsolated, '*')</script>"),
    ];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    let expected = "8,function,navigation,require-corp,strict true,true";
    assert_eq!(page.evaluate("log.sort().join()").unwrap(), expected);
}

#[test]
fn workers_wake_pages_that_wait_for_memory() {
    const ISOLATED: &str = "text/html\r\nCross-Origin-Opener-Policy: same-origin\r\n\
        Cross-Origin-Embedder-Policy: require-corp";
    const WORKER: &str = "text/javascript\r\nCross-Origin-Embedder-Policy: require-corp";
    let source = "<script>
        const log = [], view = new Int32Array(new SharedArrayBuffer(8)), worker = new Worker('/worker');
        worker.onmessage = e => log.push(e.data);
        Atomics.waitAsync(view, 0, 0).value.then(v => log.push(v));
        worker.postMessage(view)</script>";
    // The page is at rest when it is woken, and hears of nothing else.
    let worker = "onmessage = e => setTimeout(() => {
        const woken = Atomics.notify(e.data, 0);
        setTimeout(() => postMessage(woken), 200)
    }, 50)";
    let routes = [("/", ISOLATED, source), ("/worker", WORKER, worker)];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length == 2").is_ok_and(|found| found == "true")
    });
    assert_eq!(page.evaluate("log.join()").unwrap(), "ok,1");
}

#[test]
fn windows_do_not_know_pages_that_want_to_be_alone() {
    const ALONE: &str = "text/html\r\nCross-Origin-Opener-Policy: same-origin";
    let child =
        "<script>new BroadcastChannel('c').postMessage(`${location.pathname} ${!!opener} ${name}`)</script>";
    let source = "<script>const log = [], windows = [];
        new BroadcastChannel('c').onmessage = e => log.push(e.data);
        windows.push(open('/alone', 'one'), open('/open', 'two'))</script>";
    let routes = [("/", HTML, source), ("/alone", ALONE, child), ("/open", HTML, child)];
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_windows(true);
    page.navigate(serve(Box::leak(Box::new(routes))));
    page.wait();
    let end = "log.length == 2";
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate(end).is_ok_and(|found| found == "true")
    });
    let found = page.evaluate("log.sort().concat(windows.map(w => w.closed)).join()").unwrap();
    assert_eq!(found, "/alone false ,/open true two,true,false");
}

/// The same as [`serve`], and what is sent to `/reports`.
fn serve_and_hear(
    routes: &'static [(&'static str, &'static str, &'static str)],
) -> (Url, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (sender, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let lines: Vec<String> =
                reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let Some(path) = lines.first().and_then(|line| line.split(' ').nth(1)) else { continue };
            if path == "/reports" {
                let length = lines.iter().find_map(|line| {
                    line.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok()
                });
                let mut body = String::new();
                let _ = reader.by_ref().take(length.unwrap_or(0)).read_to_string(&mut body);
                let _ = sender.send(body);
            }
            let found = routes.iter().find(|(route, ..)| *route == path);
            let (kind, body) = found.map_or((HTML, ""), |(_, kind, body)| (*kind, *body));
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, heard)
}

#[test]
fn servers_hear_of_windows_that_do_not_know_each_other() {
    const OWN: &str = "text/html\r\nCross-Origin-Opener-Policy: unsafe-none; report-to=\"own\"\r\n\
        Reporting-Endpoints: own=\"/reports\"";
    const ALONE: &str = "text/html\r\nCross-Origin-Opener-Policy: same-origin; report-to=\"new\"\r\n\
        Reporting-Endpoints: new=\"/reports\"";
    const ASKS: &str = "text/html\r\nCross-Origin-Opener-Policy-Report-Only: same-origin; report-to=\"new\"\r\n\
        Reporting-Endpoints: new=\"/reports\"";
    let routes = [("/", OWN, "<p>"), ("/alone", ALONE, "<p>"), ("/asks", ASKS, "<p>")];
    let (url, heard) = serve_and_hear(Box::leak(Box::new(routes)));
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_windows(true);
    page.navigate(url.clone());
    page.wait();
    let mut hear = |script: &str, count: usize| {
        page.evaluate(script).unwrap();
        let mut found = Vec::new();
        page.run_until(std::time::Duration::from_secs(10), &mut |_| {
            found.extend(heard.try_iter());
            found.len() >= count
        });
        let part = |report: String| {
            assert!(report.contains("\"type\":\"coop\""), "{report}");
            let (_, body) = report.split_once("\"body\":").unwrap();
            let start = report.split_once("\"url\":\"").unwrap().1;
            let about = start.split('"').next().unwrap();
            format!("{about} {}", body.trim_end_matches("}}]")).replace(url.as_str(), "/")
        };
        let mut found: Vec<String> = found.into_iter().map(part).collect();
        found.sort();
        found
    };
    let from = |policy: &str, next: &str| {
        format!(
            "/ {{\"disposition\":\"enforce\",\"effectivePolicy\":\"{policy}\",\
             \"nextResponseURL\":\"{next}\",\"type\":\"navigation-from-response\""
        )
    };
    let to = |about: &str, disposition: &str| {
        format!(
            "{about} {{\"disposition\":\"{disposition}\",\"effectivePolicy\":\"same-origin\",\
             \"previousResponseURL\":\"/\",\"referrer\":\"/\",\"type\":\"navigation-to-response\""
        )
    };
    assert_eq!(hear("open('/alone'); 1", 2), [from("unsafe-none", "/alone"), to("/alone", "enforce")]);
    assert_eq!(hear("w = open('/asks'); 1", 1), [to("/asks", "reporting")]);
    // That one is still known, and nobody ever knew the next.
    assert_eq!(page.evaluate("open('/alone', '_blank', 'noopener'); w.closed").unwrap(), "false");
    page.run_until(std::time::Duration::from_millis(300), &mut |_| false);
    assert_eq!(heard.try_iter().count(), 0);
}

#[test]
fn styles_of_modules_apply_from_where_they_are() {
    let source = "<p id=p>text<script type=module>
        import sheet from '/sub/a.css' with { type: 'css' }; document.adoptedStyleSheets = [sheet];
        const { color, backgroundImage } = getComputedStyle(p);
        document.title = color + backgroundImage.replace(location.origin, '')</script>";
    let style = "@import 'x.css'; p { color: rgb(1, 2, 3); background: url(i.png) }";
    let page = load(serve(Box::leak(Box::new([("/", HTML, source), ("/sub/a.css", "text/css", style)]))));
    assert_eq!(page.title(), "rgb(1, 2, 3)url(\"/sub/i.png\")");
}

#[test]
fn canvases_keep_the_direction_of_the_element_that_gave_them_away() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<canvas id=a dir=rtl></canvas><canvas id=b></canvas>", None);
    let mut run = |script: &str| page.evaluate(script).unwrap();
    // Text that starts on the right is on the left of where it was put.
    let source = "[a, b].map(canvas => { const x = canvas.transferControlToOffscreen().getContext('2d');
        canvas.dir = canvas.dir ? '' : 'rtl'; const is = [];
        for (const direction of ['inherit', 'ltr', 'rtl', 'inherit']) {
            x.direction = direction; const { actualBoundingBoxLeft: left, width } = x.measureText('abc');
            is.push(left > width / 2) } return is.join() }).join(' ')";
    assert_eq!(run(source), "true,false,true,true false,false,true,false");
}

#[test]
fn canvases_know_their_accent_color() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<div style='accent-color: rgb(12, 34, 56)'><canvas id=c></canvas></div>", None);
    let mut run = |script: &str| page.evaluate(script).unwrap();
    run("var g = c.getContext('2d'); var set = color => (g.fillStyle = color, g.fillStyle)");
    assert_eq!(run("set('AccentColor')"), "#0c2238");
    assert_eq!(run("set('AccentColorText')"), "#ffffff");
    assert_eq!(run("c.style.accentColor = 'red'; set('rgb(from AccentColor r 255 b)')"), "color(srgb 1 1 0)");
    assert_eq!(run("c.style.accentColor = 'initial'; set('AccentColor')"), "#0075ff");
}

#[test]
fn canvases_know_the_color_of_their_text() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<canvas id=c width=100 height=100 style='color: magenta'></canvas>", None);
    let mut run = |script: &str| page.evaluate(script).unwrap();
    run("var g = c.getContext('2d'); var set = color => (g.fillStyle = color, g.fillStyle)");
    for (written, expected) in [
        ("color-mix(in srgb, black, currentcolor)", "color(srgb 0.5 0 0.5)"),
        ("rgb(from currentcolor g r b)", "color(srgb 0 1 1)"),
        ("CurrentColor", "#ff00ff"),
    ] {
        assert_eq!(run(&format!("set('{written}')")), expected, "{written}");
    }
    // The same words say something else once that changes.
    assert_eq!(run("c.style.color = 'blue'; set('CurrentColor')"), "#0000ff");
    assert_eq!(run("c.style.color = 'magenta'; set('CurrentColor')"), "#ff00ff");
    // Shadows of filters have it if they name no other.
    run("g.fillStyle = 'black'; g.filter = 'drop-shadow(40px 0)'; g.fillRect(-25, 10, 20, 20)");
    assert_eq!(run("[...g.getImageData(25, 20, 1, 1).data].join()"), "255,0,255,255");
}

#[test]
fn windows_look_like_scripts_ask_for() {
    let mut page = Page::new(300.0, 200.0);
    page.set_opens_windows(true);
    page.load_html("<iframe name=inside></iframe>", None);
    // Pages with frames are only parsed once the page gets to run.
    page.wait();
    let mut run = |script: &str| page.evaluate(script).unwrap();
    let popups = "'popup', 'popup=0', 'left=1', 'location,menubar,status,scrollbars',
        'location,menubar,status,scrollbars,resizable=no', 'split,width=300', 'split=0', ' , '";
    let bars =
        "features => { const w = open('', '', features), is = w.menubar.visible; w.close(); return is }";
    assert_eq!(run(&format!("[{popups}].map({bars}).join()")), "false,true,false,true,false,true,false,true");
    let shape = "[w.screenX, w.screenTop, w.innerWidth, w.innerHeight, screenX].join()";
    assert_eq!(
        run(&format!("var w = open('', '', 'screenX=5,top=-3,innerWidth=250,height=9'); {shape}")),
        "5,0,250,100,0"
    );
    // These are known here, whatever the features say.
    assert_eq!(run("String(open('', '_self', 'noopener') === window)"), "true");
    assert_eq!(
        run("[inside.opener, open('', 'inside') === inside, inside.opener === window].join()"),
        ",true,true"
    );
    // The page keeps the one it had, whatever its frames do with it.
    run(
        "var other = open('', 'other'), f = other.document.body.appendChild(other.document.createElement('iframe')); 0",
    );
    let around =
        "[f.contentWindow.open('', '_parent') === other, f.contentWindow.open('', 'other') === other,
        other.opener === window].join()";
    assert_eq!(run(around), "true,true,true");
    // Nobody finds a window by its name that was opened alone.
    assert_eq!(run("open('', 'alone', 'noopener'); String(open('', 'alone').opener === window)"), "true");
}

#[test]
fn pages_do_not_become_scripts() {
    const CERTAIN: &str = "text/html\r\nX-Content-Type-Options: nosniff";
    let source = "<script>const log = []</script>
        <script src=/page onerror=\"log.push('error')\"></script><script src=/old></script>";
    let routes =
        [("/", HTML, source), ("/page", CERTAIN, "log.push('page')"), ("/old", HTML, "log.push('old')")];
    let mut page = load(serve(Box::leak(Box::new(routes))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("log.sort().join()").unwrap(), "error,old");
}

#[test]
fn pictures_wait_for_the_rest_of_the_script() {
    let source = "<script>const log = [], image = new Image();
        image.onerror = () => log.push('error'); image.onload = () => log.push('load');
        image.src = '/one'; log.push(image.complete); image.src = 'data:image/svg+xml,\
        <svg xmlns=\"http://www.w3.org/2000/svg\" width=\"3\" height=\"4\"/>'</script>";
    let mut page = load(serve(Box::leak(Box::new([("/", HTML, source)]))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("log.concat(image.naturalWidth).join()").unwrap(), "false,load,3");
}

#[test]
fn tabs_do_not_know_pages_that_want_to_be_alone() {
    const ALONE: &str = "text/html\r\nCross-Origin-Opener-Policy: same-origin";
    let source = "<body style='margin:0'><button style='width:90px;height:40px'
        onclick=\"w = window.open(address, 'helper')\">Go</button><script>address = '/open'</script>";
    let child = "<script>document.title = `${!!opener} ${name}`</script>";
    let routes = [("/", HTML, source), ("/alone", ALONE, child), ("/open", HTML, child)];
    let mut page = Page::new(100.0, 100.0);
    page.set_opens_tabs(true);
    page.navigate(serve(Box::leak(Box::new(routes))));
    page.wait();
    for (address, title, is_closed) in [("/open", "true helper", "false"), ("/alone", "false", "true")] {
        page.evaluate(&format!("address = '{address}'; name")).unwrap();
        page.click(20.0, 20.0);
        let new = page.new_tabs();
        let mut tab = page.open(&new[0]);
        for _ in 0..1000 {
            page.poll();
            tab.poll();
            if tab.title().starts_with(title) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!((tab.title(), &*page.evaluate("w.closed").unwrap()), (title, is_closed), "{address}");
    }
}

#[test]
fn windows_of_other_origins_tell_nothing() {
    let child = "<script>
        const seen = [], names = /^(window|self|frames|parent|top|opener|closed|length|location)$/;
        for (let o = window; o; o = Object.getPrototypeOf(o)) for (const key of Reflect.ownKeys(o)) {
            const get = o !== Object.prototype && Object.getOwnPropertyDescriptor(o, key).get;
            for (const target of [parent, parent.location]) try {
                if (get) { get.call(target); seen.push(String(key)) }
            } catch (e) { if (!(e instanceof Object)) seen.push('foreign ' + String(key)) }
        }
        const attempt = f => { try { return String(f()) } catch (e) { return e.name } };
        parent.postMessage([seen.filter(name => !names.test(name)).join(),
            attempt(() => Reflect.setPrototypeOf(parent, {})), attempt(() => Reflect.preventExtensions(parent)),
            attempt(() => Reflect.setPrototypeOf(parent.location, {})),
            attempt(() => 'secret' in parent), attempt(() => { parent.secret = 1 }),
            attempt(() => EventTarget.prototype.addEventListener.call(parent, 'message', () => {})),
            attempt(() => { parent.neighbor.location = '/evil' }),
            attempt(() => open('about:blank', 'neighbor') === parent.neighbor)].join(' '), '*')</script>";
    let source = "<script>var secret = 1, log = []; onmessage = e => log.push(e.data);
        const far = document.createElement('iframe'); far.src = `http://far.localhost:${location.port}/far`;
        document.documentElement.append(far)</script><iframe name=neighbor src=/near></iframe>";
    let routes = [("/", HTML, source), ("/far", HTML, child), ("/near", HTML, "")];
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_windows(true);
    page.navigate(serve(Box::leak(Box::new(routes))));
    page.wait();
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length == 1").is_ok_and(|found| found == "true")
    });
    let expected = " false false false SecurityError SecurityError SecurityError SecurityError false";
    assert_eq!(page.evaluate("log[0]").unwrap(), expected);
}

#[test]
fn scripts_of_others_keep_their_errors() {
    let far = "setTimeout(() => { throw new Error('secret') }); Promise.reject('secret');
        (async () => { throw new Error('secret') })(); null.secret";
    let source = "<script>const log = [];
        onerror = (...of) => { log.push(of.join('|').replaceAll(location.origin, '')); return true };
        onunhandledrejection = e => { log.push('rejected ' + e.reason); e.preventDefault() };
        const add = host => { const s = document.createElement('script');
            s.src = `http://${host}:${location.port}/far`; document.head.append(s) };
        add('far.localhost'); setTimeout(() => { throw 1 }); Promise.reject(2)</script>";
    let mut page = load(serve(Box::leak(Box::new([("/", HTML, source), ("/far", TEXT, far)]))));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    let found = page.evaluate("log.sort().join()").unwrap();
    assert_eq!(found, "Script error.||0|0|,Script error.||0|0|,Uncaught 1|/|6|50|1,rejected 2");
    page.evaluate("log.length = 0; add('127.0.0.1')").unwrap();
    page.run_until(std::time::Duration::from_secs(10), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("log.filter(line => line.includes('secret')).length").unwrap(), "4");
}

#[test]
fn local_files_do_not_read_each_other() {
    let directory = std::env::temp_dir().join(format!("spook-files-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    // One black pixel.
    let mut bitmap = b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec();
    bitmap.resize(58, 0);
    let page = "<iframe src=other.html></iframe><img id=i src=picture.bmp><script>
        const attempt = async f => { try { return String(await f()) } catch (e) { return e.name } };
        const read = mode => attempt(async () => (await (await fetch('secret.txt', { mode })).text()).length);
        onload = async () => {
            const canvas = document.createElement('canvas').getContext('2d'); canvas.drawImage(i, 0, 0);
            document.title = [await read('cors'), await read('no-cors'), i.naturalWidth,
                await attempt(() => canvas.getImageData(0, 0, 1, 1).data[3]),
                await attempt(() => frames[0].document.body), await attempt(() => localStorage.length)].join();
        }</script>";
    for (name, text) in [
        ("page.html", page.as_bytes()),
        ("secret.txt", &b"secret"[..]),
        ("other.html", &b"secret"[..]),
        ("picture.bmp", &bitmap),
    ] {
        std::fs::write(directory.join(name), text).unwrap();
    }
    let mut page = load(Url::from_file_path(directory.join("page.html")).unwrap());
    page.run_until(std::time::Duration::from_secs(10), &mut |page| !page.title().is_empty());
    std::fs::remove_dir_all(&directory).unwrap();
    assert_eq!(page.title(), "TypeError,0,1,SecurityError,SecurityError,SecurityError");
}

#[test]
fn rules_of_the_page_stay_out_of_shadow_trees() {
    let page = "<style>.a { z-index: 1 }</style><div id=h></div><p class=a id=p></p><script>
        h.attachShadow({ mode: 'open' }).innerHTML = '<p class=a></p>';
        const z = e => getComputedStyle(e).zIndex;
        document.title = [z(p), z(h.shadowRoot.firstChild)].join();
        </script>";
    let page = load(serve(Box::leak(Box::new([("/", HTML, page)]))));
    assert_eq!(page.title(), "1,auto");
}

#[test]
fn slots_know_whether_anything_is_in_them() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<div id=o><template shadowrootmode=open><div id=i><template shadowrootmode=open><style>
         :host:has(:has-slotted) { z-index: 1 } b { z-index: 2 } slot:not(:has-slotted) + b { z-index: 3 }
         </style><slot>own</slot><b style='position: relative'></b></template><slot id=s></slot></div></template></div>",
        None,
    );
    let script = "outer = o.shadowRoot; inner = outer.getElementById('i'); own = inner.shadowRoot;
        s = outer.getElementById('s'); b = own.querySelector('b'); inner.style.position = 'relative';
        const log = [], look = () => log.push(getComputedStyle(b).zIndex + getComputedStyle(inner).zIndex[0]
            + own.querySelectorAll(':has-slotted').length);
        look(); o.append(' '); look(); o.replaceChildren(document.createComment('c')); look();
        s.append(document.createElement('i')); look(); s.firstChild.replaceWith(document.createElement('slot')); look();
        s.firstChild.append('deep'); look(); s.replaceChildren(); look();
        o.innerHTML = '<p slot=n></p>'; look(); s.name = 'n'; look(); s.remove(); look();
        inner.append('x'); look();
        log.push(CSS.supports('selector(:has-slotted)'), CSS.supports('selector(:has-slotted(*))'),
            document.querySelectorAll(':has-slotted').length); log.join()";
    let right = "3a0,211,3a0,211,3a0,211,3a0,3a0,211,3a0,211,true,false,0";
    assert_eq!(page.evaluate(script).as_deref(), Ok(right));
}

/// No page may use up the stack, whatever its scripts put into each other.
#[test]
fn deep_trees_are_shown_in_part() {
    let page = "<body><script>
        const nest = (make, at) => { for (let i = 0; i < 3000; i++) at = at.appendChild(make(i)); at.append('x') };
        const of = kind => () => document.createElementNS('http://www.w3.org/2000/svg', kind);
        const styled = i => { const e = document.createElement('div');
            e.style.display = ['block', 'grid', 'inline-table', 'flex', 'inline'][i % 5]; return e };
        nest(styled, document.body);
        nest(of('g'), document.body.appendChild(of('svg')()));
        nest(of('tspan'), document.body.appendChild(of('svg')()).appendChild(of('text')()));
        document.title = 'done';
        </script>";
    let url = serve(Box::leak(Box::new([("/", HTML, page)])));
    // Without optimizations, frames are several times as large.
    let show = move || load(url).title().to_owned();
    let title = std::thread::Builder::new().stack_size(128 << 20).spawn(show).unwrap().join().unwrap();
    assert_eq!(title, "done");
}

/// Frameworks call themselves through `map` and others for each level of a page.
#[test]
fn scripts_have_more_space_on_threads_for_pages() {
    let count = || {
        let mut page = Page::new(400.0, 300.0);
        page.load_html("<p>x", None);
        let run =
            "let most = 0; const deeper = n => { most = Math.max(most, n); [0].map(() => deeper(n + 1)) };
            try { deeper(1) } catch (e) { if (!(e instanceof RangeError)) throw e } String(most)";
        page.evaluate(run).unwrap().parse::<usize>().unwrap()
    };
    let usual = std::thread::spawn(count).join().unwrap();
    let more = spook_engine::spawn_for_pages("page", count).unwrap().join().unwrap();
    assert!(usual > 10 && more > usual * 6, "{usual} {more}");
}

/// However scripts call themselves, they get an error in the end, and what
/// they do at the deepest place still has enough space.
#[test]
fn endless_recursion_ends_with_an_error_on_threads_for_pages() {
    const WAYS: [&str; 19] = [
        "const f = () => f(); f()",
        "const f = () => [0].map(f); f()",
        "const f = () => [2, 1].sort(f); f()",
        "const f = () => 'a'.replace(/a/, f); f()",
        "const f = () => Reflect.apply(f, null, []); f()",
        "const f = () => JSON.stringify({ toJSON: f }); f()",
        "const f = () => JSON.parse('[1]', f); f()",
        "const f = function* () { yield* f() }; [...f()]",
        "const f = () => { for (const x of { [Symbol.iterator]: f }); }; f()",
        "const f = () => eval('f()'); f()",
        "class A { constructor() { new this.constructor } } new A",
        "const o = { get x() { return this.x } }; o.x",
        "const o = { toString() { return `${this}` } }; String(o)",
        "let p = {}; for (let i = 0; i < 1e5; i++) p = new Proxy(p, {}); p.x",
        "let a = []; for (let i = 0; i < 1e5; i++) a = [a]; JSON.stringify(a)",
        "eval('['.repeat(1e6) + ']'.repeat(1e6))",
        "new RegExp('('.repeat(1e6) + ')'.repeat(1e6))",
        "new Function('return ' + '-('.repeat(1e6) + '1' + ')'.repeat(1e6))",
        "JSON.parse('['.repeat(1e6))",
    ];
    let work = || {
        let mut page = Page::new(400.0, 300.0);
        page.load_html("<div id=d>x</div>", None);
        for way in WAYS {
            let run = format!("(() => {{ try {{ {way}; return 'none' }} catch (e) {{ return e.name }} }})()");
            let end = page.evaluate(&run).unwrap();
            assert!(end == "RangeError" || end == "SyntaxError", "{way}: {end}");
        }
        // Events report what goes wrong instead of throwing it.
        let run = "let calls = 0; d.onclick = () => { calls++; d.click(); d.dispatchEvent(new Event('click')) };
            const others = n => { d.addEventListener('a', () => { if (calls++ < 1e4) d.dispatchEvent(new Event('a')) }) };
            others(); d.dispatchEvent(new Event('a')); String(calls > 10)";
        assert_eq!(page.evaluate(run).as_deref(), Ok("true"));
        // Layout, styles, parsing and copies from as deep as it gets.
        let run = "let at = d; for (let i = 0; i < 500; i++) at = at.appendChild(document.createElement('div'));
            at.append('deep'); let seen = 0, tried = 0;
            const deeper = () => { try { [0].map(deeper) } catch (e) {
                if (tried++ < 3) try { d.style.width = 50 + tried + 'px'; seen += d.offsetWidth;
                    seen += getComputedStyle(at).width.length; d.cloneNode(true).innerHTML.length } catch (e) {}
                if (tried < 9) throw e } };
            deeper(); d.style.width = '70px'; [tried > 2, d.offsetWidth].join()";
        assert_eq!(page.evaluate(run).as_deref(), Ok("true,70"));
    };
    spook_engine::spawn_for_pages("page", work).unwrap().join().unwrap();
}

#[test]
fn sandboxes_stay_closed_when_the_address_changes() {
    const SANDBOXED: &str = "text/html\r\nContent-Security-Policy: sandbox allow-scripts";
    let inner = "<!DOCTYPE html><link id=l rel=stylesheet href=style.css><body><script>
        const attempt = f => { try { return String(f()) } catch (e) { return e.name } };
        onload = async () => {
            const color = getComputedStyle(document.body).color;
            location.hash = 'a'; await new Promise(go => setTimeout(go, 20));
            const image = new Image; image.src = '/picture'; await new Promise(go => image.onload = image.onerror = go);
            const canvas = document.createElement('canvas').getContext('2d'); canvas.drawImage(image, 0, 0);
            const link = document.createElement('link'); link.rel = 'stylesheet'; link.href = 'style.css?2';
            document.head.append(link); await new Promise(go => link.onload = link.onerror = go);
            const found = [color, location.hash, attempt(() => l.sheet.cssRules.length),
                attempt(() => link.sheet.cssRules.length), image.naturalWidth,
                attempt(() => canvas.getImageData(0, 0, 1, 1).data[3])].join('|');
            document.title = found; parent.postMessage(found, '*');
        }</script>";
    let around = "<iframe sandbox=allow-scripts src=/plain></iframe><script>
        onmessage = e => { document.title = e.data }</script>";
    let css = "body { color: rgb(1, 2, 3) }";
    let routes = [
        ("/", HTML, around),
        ("/plain", HTML, inner),
        ("/sandboxed", SANDBOXED, inner),
        ("/style.css", "text/css", css),
        ("/style.css?2", "text/css", css),
        ("/picture", "image/bmp", PICTURE),
    ];
    let address = serve(Box::leak(Box::new(routes)));
    let title = |path: &str| {
        let mut page = load(address.join(path).unwrap());
        page.run_until(std::time::Duration::from_secs(10), &mut |page| !page.title().is_empty());
        page.title().to_owned()
    };
    let closed = "rgb(1, 2, 3)|#a|SecurityError|SecurityError|1|SecurityError";
    assert_eq!([title("/"), title("/sandboxed")], [closed, closed]);
    assert_eq!(title("/plain"), "rgb(1, 2, 3)|#a|1|1|1|255");
}

#[test]
fn old_pages_may_call_only_their_own_sheets_anything() {
    const PAGE: &str = "<link rel=stylesheet href=/own><link rel=stylesheet href='data:text/plain,p{top:2px}'>
        <link rel=stylesheet href='data:text/css,p{left:3px}'><p id=p>x</p>
        <script>onload = () => { const s = getComputedStyle(p); document.title = [s.right, s.top, s.left] }</script>";
    let new = format!("<!doctype html>{PAGE}");
    let routes =
        [("/", HTML, PAGE), ("/new", HTML, &*new.leak()), ("/own", "text/plain", "p { right: 1px }")];
    let address = serve(Box::leak(Box::new(routes)));
    let title = |path: &str| {
        let mut page = Page::new(200.0, 100.0);
        page.navigate(address.join(path).unwrap());
        page.wait();
        page.title().to_owned()
    };
    assert_eq!([title("/"), title("/new")], ["1px,auto,3px", "auto,auto,3px"]);
}

#[test]
fn sheets_never_see_nonces() {
    const STRICT: &str = "text/html\r\nContent-Security-Policy: script-src 'nonce-secret'";
    let page = "<!doctype html><style>[nonce=secret] { top: 1px }</style><script nonce=secret>var seen = [];</script>
        <html nonce=secret><body nonce=secret><p nonce=secret>x</p><script nonce=secret>
        for (const e of [document.documentElement, document.body, document.querySelector('p')])
            seen.push(getComputedStyle(e).top, e.nonce);
        document.title = seen</script>";
    let address = serve(Box::leak(Box::new([("/", STRICT, page)])));
    let mut page = Page::new(200.0, 100.0);
    page.navigate(address);
    page.wait();
    assert_eq!(page.title(), "auto,secret,auto,secret,auto,secret");
}

#[test]
fn icons_are_held_to_the_policy_of_the_page() {
    const STRICT: &str = "text/html\r\nContent-Security-Policy: img-src 'none'";
    let markup = "<title>x</title><link rel=icon href=/icon>";
    let routes = [("/", HTML, markup), ("/strict", STRICT, markup), ("/icon", "image/bmp", PICTURE)];
    let address = serve(Box::leak(Box::new(routes)));
    let has_icon = |path: &str| {
        let mut page = Page::new(200.0, 100.0);
        page.set_wants_icons(true);
        page.navigate(address.join(path).unwrap());
        page.wait();
        for _ in 0..100 {
            page.poll();
            if page.icon().is_some() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        false
    };
    assert_eq!([has_icon("/"), has_icon("/strict")], [true, false]);
}

#[test]
fn empty_windows_keep_their_global_object() {
    let page = "<body><script>
        const f = document.createElement('iframe'), seen = [];
        f.src = '/inner';
        document.body.append(f);
        const w = f.contentWindow, inner = w.Array, first = w.document;
        w.before = 'kept';
        w.addEventListener('load', () => seen.push('load'));
        f.onload = () => {
            seen.push(w.before, w.Array === inner, w.document !== first, w.document.body.id, w.ran);
            f.onload = () => {
                seen.push(typeof w.before, w.Array === inner);
                document.title = seen.join();
            };
            f.src = '/inner?2';
        };
        </script>";
    let inner = "<body id=b><script>var ran = typeof before + document.body.id</script>";
    let page = load(serve(Box::leak(Box::new([("/", HTML, page), ("/inner", HTML, inner)]))));
    assert_eq!(page.title(), "load,kept,true,true,b,stringb,undefined,false");
}

#[test]
fn scripts_hear_of_fonts_that_failed_before_they_asked() {
    let routes: &[(&str, &str, &str)] = &[(
        "/",
        "text/html\r\nContent-Security-Policy: font-src 'none'",
        "<style>@font-face { font-family: a; src: url(/font) } p { font-family: a }</style><p>text</p>
         <script>onload = () => document.fonts.load('10px a').catch(error => document.title = error.name)</script>",
    )];
    let mut page = Page::new(200.0, 100.0);
    page.navigate(serve(routes));
    page.run_until(std::time::Duration::from_secs(10), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), "NetworkError");
}

#[test]
fn frames_that_go_elsewhere_once_they_are_loaded_have_loaded() {
    let routes: &[(&str, &str, &str)] = &[
        (
            "/",
            HTML,
            "<script>const log = []</script><iframe src=/first onload=log.push(contentWindow.location.pathname)></iframe>",
        ),
        ("/first", HTML, "<script>onload = () => location = '/second'</script>"),
        ("/second", HTML, "there"),
    ];
    let address = serve(routes);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(address);
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("log.length").is_ok_and(|length| length == "2")
    });
    assert_eq!(page.evaluate("log.join()").unwrap(), "/first,/second");
}

#[test]
fn names_of_windows_do_not_go_to_other_sites() {
    let routes: &[(&str, &str, &str)] = &[
        ("/", HTML, "<script>name = 'secret'; document.title = 'first'</script>"),
        ("/next", HTML, "<script>document.title = `next ${name}`</script>"),
    ];
    let address = serve(routes);
    let mut far = address.join("/next").unwrap();
    far.set_host(Some("far.localhost")).unwrap();
    for (next, title) in [(address.join("/next").unwrap(), "next secret"), (far, "next ")] {
        let mut page = Page::new(200.0, 100.0);
        page.set_opens_tabs(true);
        page.navigate(address.clone());
        page.run_until(std::time::Duration::from_secs(10), &mut |page| page.title() == "first");
        page.evaluate(&format!("location = '{next}'")).unwrap();
        page.run_until(std::time::Duration::from_secs(10), &mut |page| page.title().starts_with("next"));
        assert_eq!(page.title().trim_end(), title.trim_end());
    }
}

#[test]
fn functions_of_other_windows_change_the_history_of_this_one() {
    // YouTube takes them from a frame that it removes again.
    let mut page = load(serve(&[("/", HTML, "<body>")]));
    let script = "const frame = document.body.appendChild(document.createElement('iframe'));
        const { pushState, replaceState } = frame.contentWindow.History.prototype, gone = frame.contentWindow.history;
        pushState.call(history, { a: 1 }, '', '/one');
        const seen = [location.pathname, history.state.a, history.state instanceof Object];
        frame.remove();
        replaceState.call(history, 2, '', '/two');
        const attempt = run => { try { return run() } catch (error) { return error.name } };
        [...seen, location.pathname, history.state, attempt(() => gone.length)].join(' ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("/one 1 true /two 2 SecurityError"));
}

#[test]
fn pages_can_have_many_style_sheets() {
    let url = serve(&[
        ("/", HTML, "<body>"),
        ("/a.css", "200 OK\r\nContent-Type: text/css", "body { width: 50px }"),
    ]);
    let mut page = load(url);
    let script = "loaded = 0; failed = 0;
        for (let i = 0; i < 100; i++) {
            const link = document.createElement('link');
            link.rel = 'stylesheet'; link.href = 'a.css';
            link.onload = () => loaded++; link.onerror = () => failed++;
            document.head.append(link);
        }";
    page.evaluate(script).unwrap();
    page.run_until(std::time::Duration::from_secs(20), &mut |page| {
        page.evaluate("loaded + failed").as_deref() == Ok("100")
    });
    assert_eq!(page.evaluate("[loaded, failed].join(' ')").as_deref(), Ok("100 0"));
}

#[test]
fn styled_contents_of_closed_details_stay_hidden() {
    let url = serve(&[(
        "/",
        HTML,
        "<style>section { display: flex; height: 50px }</style><details><summary>a</summary><section>b",
    )]);
    let mut page = load(url);
    let height = "document.querySelector('section').getBoundingClientRect().height";
    assert_eq!(page.evaluate(height).as_deref(), Ok("0"));
    page.evaluate("document.querySelector('details').open = true").unwrap();
    assert_eq!(page.evaluate(height).as_deref(), Ok("50"));
}

#[test]
fn elements_animate() {
    let url = serve(&[("/", HTML, "<div style='opacity: 0.5'>a</div>")]);
    let mut page = load(url);
    let script = "log = []; const div = document.querySelector('div');
        const a = div.animate([{ opacity: 0, easing: 'ease-in' }, { opacity: 1 }], { duration: 100, id: 'x' });
        log.push(a.playState, a.pending, a.id, a.currentTime, a.effect.target === div);
        log.push(div.getAnimations()[0] === a, document.getAnimations().length, getComputedStyle(div).opacity);
        a.ready.then(b => log.push('ready', a === b, a.startTime === document.timeline.currentTime));
        a.finished.then(() => log.push('finished', a.playState, getComputedStyle(div).opacity));
        a.onfinish = e => { log.push(e.type, e.currentTime, div.getAnimations().length); done = true; };
        done = false";
    page.evaluate(script).unwrap();
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("done").as_deref() == Ok("true")
    });
    assert_eq!(
        page.evaluate("log.join(' ')").as_deref(),
        Ok("running true x 0 true true 1 0 ready true true finished finished 0.5 finish 100 0")
    );
}

#[test]
fn interpolate_size_uses_the_current_contents() {
    let url = serve(&[(
        "/",
        HTML,
        "<body style='interpolate-size:allow-keywords'><div><p style='height:80px;margin:0'></p></div>",
    )]);
    let mut page = load(url);
    page.evaluate("const box = document.querySelector('div'); const grow = box.animate({height:['0px','auto']},1000); grow.pause(); grow.currentTime = 500").unwrap();
    assert_eq!(page.evaluate("box.offsetHeight").as_deref(), Ok("40"));
    assert_eq!(page.evaluate("box.firstChild.style.height = '120px'; box.offsetHeight").as_deref(), Ok("60"));
}

#[test]
fn styles_animate() {
    const PAGE: &str = "<style>@keyframes grow { from { width: 10px } to { width: 20px } }
        div { width: 5px; animation: grow 50ms } p { width: 10px; transition: width 50ms }</style><div></div><p>";
    let url = serve(&[("/", HTML, PAGE)]);
    let mut page = load(url);
    let script = "log = []; const p = document.querySelector('p'); p.offsetWidth;
        for (const kind of ['run', 'start', 'end']) p.addEventListener('transition' + kind,
            e => log.push(e.type, e.propertyName, e.elapsedTime));
        p.style.width = '30px';
        const [t] = p.getAnimations(); log.push(t.constructor.name, t.transitionProperty, p.offsetWidth)";
    page.evaluate(script).unwrap();
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate("log.includes('transitionend')").as_deref() == Ok("true")
    });
    assert_eq!(
        page.evaluate("log.join(' ')").as_deref(),
        Ok("CSSTransition width 10 transitionrun width 0 transitionstart width 0 transitionend width 0.05")
    );
    assert_eq!(page.evaluate("document.querySelector('div').offsetWidth").as_deref(), Ok("5"));
}

/// Libraries for icons do this because of `<base>`.
#[test]
fn icons_are_found_by_the_address_of_the_page() {
    let mut page = Page::new(100.0, 100.0);
    let html = "<!doctype html><style>*{margin:0}</style><svg width=20 height=20 style='display:block'>\
                <use href='https://a.example/x?y#i'/></svg><svg><symbol id=i viewBox='0 0 1 1'><path d='M0 0h1v1H0z'/>";
    page.load_html(html, Some("https://a.example/x?y#z".parse().unwrap()));
    page.wait();
    let mut pixels = vec![0; 100 * 100 * 4];
    page.render(&mut pixels, 100, 100, 1.0);
    assert_eq!(pixels[(10 * 100 + 10) * 4..][..4], [0, 0, 0, 255]);
}

#[test]
fn mouse_events_are_events_of_the_user_interface() {
    let mut page = Page::new(100.0, 100.0);
    page.load_html("<!doctype html><p id=p>a<script>p.onmousedown = p.onclick = e => p.title += [e.detail, e.which]</script>", None);
    page.wait();
    page.click(20.0, 20.0);
    page.click(20.0, 20.0);
    assert_eq!(
        page.evaluate("p.title + (MouseEvent.prototype instanceof UIEvent)").as_deref(),
        Ok("1,11,12,12,1true")
    );
}

#[test]
fn old_lists_and_controls_have_the_styles_of_the_standard() {
    const LISTS: &str = "<div style=text-align:right><dir><li>a<ul id=u><li><menu id=m></menu></ul></dir>\
                <ol id=o start=10x><li id=l value=' 7'>b</ol><ol id=r reversed start=20></ol>\
                <input id=s type=search><marquee id=q></marquee></div>";
    let mut page = load(serve(&[("/", HTML, LISTS)]));
    page.evaluate("const of = (e, ...names) => names.map(name => getComputedStyle(e)[name]).join()").unwrap();
    let mut style = |ask: &str| page.evaluate(&format!("of({ask})")).unwrap();
    let list = "'display', 'marginTop', 'paddingLeft', 'listStyleType'";
    assert_eq!(style(&format!("u.parentNode.parentNode, {list}")), "block,16px,40px,disc");
    assert_eq!(style(&format!("u, {list}")), "block,0px,40px,circle");
    assert_eq!(style(&format!("m, {list}")), "block,0px,40px,square");
    assert_eq!(style("u, 'counterReset'"), "list-item 0");
    assert_eq!(style("o, 'counterReset'"), "list-item 9");
    assert_eq!(style("r, 'counterReset'"), "reversed(list-item) 21");
    assert_eq!(style("l, 'counterSet'"), "list-item 7");
    assert_eq!(style("s, 'boxSizing'"), "border-box");
    assert_eq!(style("q, 'textAlign', 'overflowX'"), "start,hidden");
}

#[test]
fn gap_rule_lists_cascade_and_round_trip_through_cssom() {
    let mut page = load(serve(&[("/", HTML, "<div id=g style='color:lime;font-size:20px'></div>")]));
    page.evaluate("const s=g.style; s.rule='red solid .5em, repeat(auto, dashed, 2px blue)'").unwrap();
    assert_eq!(page.evaluate("s.rowRuleWidth").unwrap(), "0.5em, repeat(auto, medium, 2px)");
    assert_eq!(page.evaluate("s.columnRuleStyle").unwrap(), "solid, repeat(auto, dashed, none)");
    assert_eq!(page.evaluate("getComputedStyle(g).ruleWidth").unwrap(), "10px, repeat(auto, 3px, 2px)");
    assert_eq!(
        page.evaluate("getComputedStyle(g).rowRuleColor").unwrap(),
        "rgb(255, 0, 0), repeat(auto, rgb(0, 255, 0), rgb(0, 0, 255))"
    );
    page.evaluate("s.rowRuleWidth='7px';s.columnRuleWidth='repeat(0, 3px)'").unwrap();
    assert_eq!(page.evaluate("getComputedStyle(g).ruleWidth").unwrap(), "");
    assert_eq!(page.evaluate("s.columnRuleWidth").unwrap(), "0.5em, repeat(auto, medium, 2px)");
    page.evaluate("s.ruleColor='color-mix(in srgb, red, blue)'").unwrap();
    assert_eq!(page.evaluate("getComputedStyle(g).ruleColor").unwrap(), "color(srgb 0.5 0 0.5)");
    for bad in
        ["repeat(auto, solid), repeat(auto, dotted)", "repeat(3, repeat(2, red))", "red red", "5% solid"]
    {
        assert_eq!(page.evaluate(&format!("String(CSS.supports('row-rule','{bad}'))")).unwrap(), "false");
    }
}

#[test]
fn gap_rule_insets_are_independently_overridable() {
    let mut page = load(serve(&[(
        "/",
        HTML,
        "<div id=g style='font-size:20px;rule-inset:1em -5px / 30% overlap-join'></div>",
    )]));
    assert_eq!(page.evaluate("getComputedStyle(g).ruleInset").unwrap(), "20px -5px / 30% overlap-join");
    page.evaluate("g.style.rowRuleInsetEnd='0'").unwrap();
    assert_eq!(page.evaluate("g.style.rowRuleInsetJunctionEnd").unwrap(), "0px");
    assert_eq!(page.evaluate("g.style.columnRuleInsetJunctionEnd").unwrap(), "overlap-join");
    assert_eq!(page.evaluate("getComputedStyle(g).ruleInset").unwrap(), "");
}

#[test]
fn grid_lanes_size_containment_preserves_rows_and_gutters() {
    const GRID: &str = "<div id=g style='display:grid-lanes;contain:size;\
        grid-template-rows:repeat(2,35px);gap:5px'><div style='height:120px'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    assert_eq!(page.evaluate("String(g.offsetHeight)").unwrap(), "75");
}

#[test]
fn empty_row_lanes_resolve_percentage_minimum_separately_from_tracks() {
    const GRID: &str = "<div id=wrap style='height:0'><div id=g style='display:inline grid-lanes;\
        width:100px;min-height:60%;grid-template-rows:repeat(auto-fill,50px)'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let read = "[g.offsetHeight,getComputedStyle(g).gridTemplateRows].join('|')";
    assert_eq!(page.evaluate(read).unwrap(), "0|50px");
    page.evaluate("wrap.style.height='100px'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "60|50px 50px");
    page.evaluate("g.innerHTML='<div style=\"grid-row:-2;height:100%\"></div>'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "100|50px 50px");
    page.evaluate("wrap.style.height='250px';g.style.minHeight='80%';g.style.position='relative'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "200|50px 50px 50px 50px");
    assert_eq!(page.evaluate("String(g.firstChild.offsetTop)").unwrap(), "150");
}

#[test]
fn grid_inheritance_follows_writing_axes() {
    const GRID: &str = "<div style='display:grid-lanes;writing-mode:vertical-rl;grid-template-rows:30px 50px'>\
        <div id=s style='display:grid;writing-mode:vertical-lr;grid-row:1/3;grid-template-rows:subgrid'></div>\
        </div><div style='display:grid-lanes;grid-template-rows:30px 50px'>\
        <div id=t style='display:grid;writing-mode:vertical-rl;grid-row:1/3;grid-template-rows:subgrid'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    assert_eq!(page.evaluate("getComputedStyle(s).gridTemplateRows").unwrap(), "subgrid [] [] []");
    assert_eq!(page.evaluate("getComputedStyle(t).gridTemplateRows").unwrap(), "none");
}

#[test]
fn computed_grid_tracks_follow_layout_and_preserve_local_line_names() {
    const GRID: &str = "<div id=g style='display:grid;width:120px;grid-template-columns:repeat(auto-fit,[x] 40px)'>\
        <div id=s style='display:grid;grid-column:1/3;grid-template-columns:subgrid [a]'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let tracks = "getComputedStyle(g).gridTemplateColumns";
    assert_eq!(page.evaluate(tracks).unwrap(), "[x] 40px [x] 40px [x] 0px");
    assert_eq!(page.evaluate("getComputedStyle(s).gridTemplateColumns").unwrap(), "subgrid [a] [] []");
    page.evaluate("g.style.width='80px'").unwrap();
    assert_eq!(page.evaluate(tracks).unwrap(), "[x] 40px [x] 40px");
}

#[test]
fn overflow_controls_keep_their_full_value() {
    const FIELDS: &str = "<style>input,textarea{width:60px;white-space:nowrap;text-overflow:'...'}</style>
        <input value=abcdefghijklmnopqrstuvwxyz><textarea>abcdefghijklmnopqrstuvwxyz</textarea>";
    let mut page = load(serve(&[("/", HTML, FIELDS)]));
    for tag in ["input", "textarea"] {
        let check = format!(
            "(()=>{{
            const field=document.querySelector('{tag}');
            const width=field.scrollWidth;
            field.scrollLeft=width;
            if(field.scrollLeft<=0)return 'no scroll';
            field.scrollLeft=0;
            field.focus();
            if(field.scrollWidth!==width)return 'focus';
            field.blur();
            field.style.textOverflow='clip';
            return field.scrollWidth===width && field.scrollLeft===0;
        }})()"
        );
        assert_eq!(page.evaluate(&check).unwrap(), "true", "{tag}");
    }
}

#[test]
fn client_sizes_of_tables_include_their_borders() {
    let mut page = Page::new(800.0, 600.0);
    let html = "<style>.t{border:8px solid;width:100px;height:50px;box-sizing:border-box}</style>
        <table id=a class=t><tr><td>a</table><table id=b class=t style='border-collapse:collapse'><tr><td>a</table>
        <div id=c class=t style='display:inline-table'></div><div id=d class=t></div>";
    page.load_html(html, None);
    let sizes =
        |e: &str| format!("[{e}.clientWidth, {e}.clientHeight, {e}.scrollWidth, {e}.scrollHeight].join()");
    for (id, wanted) in
        [("a", "100,50,100,50"), ("b", "100,50,100,50"), ("c", "100,50,100,50"), ("d", "84,34,84,34")]
    {
        assert_eq!(page.evaluate(&sizes(id)).as_deref(), Ok(wanted), "{id}");
    }
    assert_eq!(page.evaluate("[a.clientLeft, d.clientLeft].join()").as_deref(), Ok("8,8"));
}

#[test]
fn overflow_is_known_from_its_parts() {
    let mut page = load(serve(&[("/", HTML, "<div id=g></div>")]));
    let script = "const s=g.style, seen=[]; s.overflowX='auto'; seen.push(s.overflow);
        s.overflowY='auto'; seen.push(s.overflow); s.overflowY='hidden'; seen.push(s.overflow);
        s.overflowX=s.overflowY=''; seen.push(s.overflow);
        s.overflow='scroll scroll'; seen.push(s.overflow, s.overflowX, s.overflowY); seen.join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "|auto|auto hidden||scroll|scroll|scroll");
    // Setting a part changes the whole that is there already.
    let script = "s.overflow='auto'; s.overflowX='hidden'; seen.length=0;
        seen.push(s.overflow, s.overflowX, s.overflowY, getComputedStyle(g).overflow);
        s.overflowX=''; seen.push(s.overflow, s.overflowX, s.overflowY);
        s.overflow='clip'; seen.push(s.overflow, s.overflowX, s.length, s.cssText); seen.join('|')";
    let expected = "hidden auto|hidden|auto|hidden auto|||auto|clip|clip|2|overflow: clip;";
    assert_eq!(page.evaluate(script).unwrap(), expected);
}

#[test]
fn boxes_that_moved_leave_their_room_with_margins_and_padding() {
    const PAGE: &str =
        "<style>section{width:100px;height:100px;overflow:scroll;padding:10px 5px;line-height:0}
        section>*{position:relative;width:200px;height:0;margin-right:50px}</style>
        <section><div style='left:-1000px'></div></section>
        <section><div style='left:-1000px;display:inline-block'></div></section>
        <section><div style='left:20%'></div></section><section><div style='left:300px'></div></section>
        <section style='direction:rtl'><div style='right:-1000px;margin:0 0 0 50px'></div></section>
        <section style='writing-mode:vertical-lr'>
        <div style='top:-1000px;width:0;height:200px;margin:0 0 50px'></div></section>";
    let mut page = load(serve(&[("/", HTML, PAGE)]));
    let sizes = "[...document.querySelectorAll('section')].map(s=>s.scrollWidth+'x'+s.scrollHeight).join()";
    // Where it went counts as well, but has no margin or padding.
    let expected = "260x120,260x120,260x120,505x120,260x120,110x270";
    assert_eq!(page.evaluate(sizes).unwrap(), expected);
}

#[test]
fn transformed_boxes_only_reach_to_where_they_went() {
    const PAGE: &str = "<style>section{width:100px;height:100px;overflow:scroll;padding:10px}
        section>div{width:200px;height:200px}</style>
        <section><div style='transform:translate(-300px,-300px)'></div></section>
        <section><div style='transform:translate(-25%,-25%)'></div></section>
        <section><div style='transform:translateZ(0)'></div></section>
        <section><div style='transform:translate(50px,50px)'></div></section>
        <section><div style='transform:translate(-300px,-300px)'></div><div></div></section>";
    let mut page = load(serve(&[("/", HTML, PAGE)]));
    let sizes = "[...document.querySelectorAll('section')].map(s=>s.scrollWidth+'x'+s.scrollHeight).join()";
    assert_eq!(page.evaluate(sizes).unwrap(), "120x120,170x170,220x220,260x260,220x420");
}

#[test]
fn boxes_can_scroll_in_one_direction_and_be_cut_off_in_the_other() {
    const PAGE: &str = "<style>div{width:100px;height:100px} p{width:300px;height:300px;margin:0}</style>
        <div id=a style='overflow:clip scroll'><p></div><div id=b style='overflow:auto clip'><p></div>
        <div id=c style='overflow:auto clip;direction:rtl'><p></div><div id=d style='overflow:hidden'><p></div>";
    let mut page = load(serve(&[("/", HTML, PAGE)]));
    let script = "[a,b,c,d].map(e=>{e.scrollTo(e==c?-40:40,50);
        return [getComputedStyle(e).overflow,e.scrollLeft,e.scrollTop,e.scrollWidth,e.scrollHeight].join()}).join('|')";
    let expected =
        "clip scroll,0,50,300,300|auto clip,40,0,300,300|auto clip,-40,0,300,300|hidden,40,50,300,300";
    assert_eq!(page.evaluate(script).unwrap(), expected);
    // What scrolled there before does not stay so.
    let script = "d.style.overflowY='clip';[d.scrollLeft,d.scrollTop,d.scrollHeight].join()";
    assert_eq!(page.evaluate(script).unwrap(), "40,0,300");
}

#[test]
fn an_ellipsis_belongs_to_the_element_that_it_cuts_off() {
    const PAGE: &str = "<div style='position:absolute;left:0;top:0;width:60px;font:20px/20px monospace;
        white-space:nowrap;overflow:hidden;text-overflow:ellipsis'><b
        style='display:inline-block;width:40px;height:9px'></b><span id=t>mmmmmmmm</span></div>";
    let mut page = load(serve(&[("/", HTML, PAGE)]));
    assert_eq!(page.evaluate("document.elementFromPoint(45, 12).id").unwrap(), "t");
}

#[test]
fn text_that_ends_in_an_ellipsis_keeps_its_size() {
    const PAGE: &str = "<style>div{width:60px;white-space:nowrap;overflow:hidden}</style>
        <div id=a><span>This is a long text</span></div>
        <div id=b style='text-overflow:ellipsis'><span>This is a long text</span></div>
        <div id=c style='text-overflow:ellipsis'><span>a</span></div>";
    let mut page = load(serve(&[("/", HTML, PAGE)]));
    let read = "[a.scrollWidth>60, a.scrollWidth===b.scrollWidth, c.scrollWidth,
                 a.firstChild.offsetWidth===b.firstChild.offsetWidth].join()";
    assert_eq!(page.evaluate(read).unwrap(), "true,true,60,true");
    let scrolled = "b.scrollLeft=1000;Math.abs(b.scrollLeft-b.scrollWidth+60)<=1";
    assert_eq!(page.evaluate(scrolled).unwrap(), "true");
}

#[test]
fn overflow_marker_keeps_its_specified_string() {
    let mut page = load(serve(&[("/", HTML, "<div id=g style=\"text-overflow:'more'\"></div>")]));
    let read = "getComputedStyle(g).textOverflow";
    assert_eq!(page.evaluate(read).unwrap(), "\"more\"");
    page.evaluate("g.style.textOverflow='\"\"'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "\"\"");
    page.evaluate("g.style.textOverflow='clip'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "clip");
}

#[test]
fn grid_placement_defaults_round_trip_through_longhands() {
    let mut page = load(serve(&[("/", HTML, "<div id=g></div>")]));
    let read = "const s=g.style; s.gridArea='hero / span 1 text';\
                [s.gridArea,s.gridRow,s.gridColumn,s.gridRowEnd,s.gridColumnEnd].join('|')";
    assert_eq!(page.evaluate(read).unwrap(), "hero / span text|hero|span text|hero|auto");
    let update = "s.gridRow='2 / auto'; [s.gridArea,getComputedStyle(g).gridArea].join('|')";
    assert_eq!(page.evaluate(update).unwrap(), "2 / span text|2 / span text");
    assert_eq!(page.evaluate("s.gridRow=''; s.gridColumn").unwrap(), "span text");
}

#[test]
fn resolved_grid_tracks_follow_resize_and_implicit_placement() {
    const GRID: &str = "<div id=g style='display:grid;width:120px;grid-template-columns:[a] repeat(auto-fit,[x] 40px [y]) [b]'>\
        <div style='grid-column:1/3'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let tracks = "getComputedStyle(g).gridTemplateColumns";
    assert_eq!(page.evaluate(tracks).unwrap(), "[a x] 40px [y x] 40px [y x] 0px [y b]");
    page.evaluate("g.style.width='80px'").unwrap();
    assert_eq!(page.evaluate(tracks).unwrap(), "[a x] 40px [y x] 40px [y b]");
    page.evaluate("g.style.gridAutoColumns='10px';g.firstChild.style.gridColumn='-4 / 4'").unwrap();
    assert_eq!(page.evaluate(tracks).unwrap(), "10px [a x] 40px [y x] 40px [y b] 10px");
}

#[test]
fn used_margins_and_paddings_in_grids_refer_to_the_area() {
    const GRID: &str = "<style>*{margin:0;padding:0}</style>\
        <div id=g style='display:grid;position:relative;width:500px;grid:100px/50px 100px'>\
        <p id=a style='grid-column:2;margin:10%;padding:5% 20%'>\
        <b id=b style='display:block;margin-left:50%'></b></p>\
        <p id=c style='position:absolute;grid-area:1/2/2/3;padding-left:10%'></p></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let script = "[[a,'marginLeft'],[a,'marginTop'],[a,'paddingLeft'],[a,'paddingTop'],[a,'width'],\
        [a,'height'],[b,'marginLeft'],[c,'paddingLeft']].map(([e, p]) => getComputedStyle(e)[p]).join()";
    let used = page.evaluate(script).unwrap();
    assert_eq!(used, "10px,10px,20px,5px,40px,70px,20px,10px");
    // Percentages always refer to the length of the lines around.
    page.evaluate("g.style.writingMode='vertical-lr'").unwrap();
    let used = page.evaluate(script).unwrap();
    assert_eq!(used, "10px,10px,20px,5px,40px,70px,35px,10px");
    page.evaluate("g.style.display='inline grid-lanes';g.style.writingMode=''").unwrap();
    assert_eq!(page.evaluate("getComputedStyle(a).marginLeft").unwrap(), "10px");
}

#[test]
fn computed_styles_have_counters_and_content() {
    let mut page = Page::new(100.0, 100.0);
    page.load_html(
        "<style>p{counter-reset:a reversed(b) c 3;counter-increment:a;counter-set:none;quotes:'<' '>'}\
         p::before{content:'x' counter(a) counters(c,'.',upper-roman) no-open-quote}</style><p>",
        None,
    );
    let script = "const p = document.querySelector('p'), s = getComputedStyle(p);\
        [s.counterReset, s.counterIncrement, s.counterSet, s.quotes, s.content,\
         getComputedStyle(p, '::before').content, getComputedStyle(document.body).quotes].join('|')";
    let expected = "a 0 reversed(b) c 3|a 1|none|\"<\" \">\"|normal|\
        \"x\" counter(a) counters(c, \".\", upper-roman) no-open-quote|auto";
    assert_eq!(page.evaluate(script).as_deref(), Ok(expected));
}

#[test]
fn parser_observers_see_the_arrival_order_and_the_siblings_at_insertion() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script id=start>
         const log=[], name=n=>n?.id||n?.nodeName||'-';
         const obs=new MutationObserver(records=>{
           for(const r of records) log.push([name(r.target),name(r.addedNodes[0]),
             name(r.previousSibling),name(r.nextSibling)].join(':'));
         });
         obs.observe(document.body,{childList:true,subtree:true});
         </script><div id=a>hello<!--hi--></div><table id=b>outside</table><script id=end>\
         window.now=log.join();obs.disconnect()</script><p>later</p>",
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate("now === log.join() && now").unwrap(),
        "BODY:a:start:-,a:#text:-:-,a:#comment:#text:-,BODY:b:a:-,BODY:#text:a:b,BODY:end:b:-,end:#text:-:-"
    );
}

#[test]
fn parser_observers_respect_shadow_and_template_boundaries_between_scripts() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const seen=[];
         new MutationObserver(records=>{
           for(const r of records) for(const n of r.addedNodes) {
             if(n.id) seen.push(n.id);
             if(n.id==='card') n.attachShadow({mode:'closed'});
           }
         }).observe(document.body,{childList:true,subtree:true});
         </script><div id=card><script>void 0</script>\
         <template id=fallback shadowrootmode=open><p id=inside></p></template></div>\
         <div id=other><template id=declaration shadowrootmode=open><p id=private></p></template></div>\
         <script>window.result=[!!card.shadowRoot,!!card.querySelector('template'),\
         !!other.shadowRoot,seen.join()].join('|')</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("result").unwrap(), "false|true|true|card,fallback,other");
}

#[test]
fn parser_observers_can_take_written_records_before_the_microtask() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         document.write('<div id=target>');
         const observer=new MutationObserver(()=>log.push('callback'));
         observer.observe(target,{childList:true,characterDataOldValue:true,subtree:true});
         document.write('a&amp;b<1c');
         document.write('d</bogus>e</div>');
         for(const r of observer.takeRecords())
           log.push(r.type==='childList'?r.addedNodes[0].data:r.oldValue);
         observer.disconnect();
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("log.join('|')").unwrap(), "a&b<1cde|a&b<1c|a&b<1cd");
}

#[test]
fn parser_writes_expose_complete_raw_text_without_consuming_partial_end_tags() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        r#"<body><script>
         const log=[];
         document.write('<title id=ti>Hi &am');
         log.push(ti.textContent);
         document.write('p; bye</Ti');
         log.push(ti.textContent);
         document.write('Tle><textarea id=ta>one\r');
         const o=new MutationObserver(()=>log.push('unexpected callback'));
         o.observe(ta,{subtree:true,childList:true,characterDataOldValue:true});
         log.push(ta.value);
         document.write('\ntwo &lt;x</text');
         log.push(ta.value,o.takeRecords().map(r=>r.oldValue).join());
         document.write('area><style id=sheet>main {');
         log.push(sheet.textContent);
         document.write('color:red}</style><b id=after>end</b>');
         log.push(sheet.textContent,after.textContent);
         </script>"#,
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate("log.join('|')").unwrap(),
        "Hi |Hi & bye|one\n|one\ntwo <x|one\n|main {|main {color:red}|end"
    );
}

#[test]
fn parser_observers_follow_moved_children_only_while_they_are_observed() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[], name=n=>n.id||n.nodeName;
         new MutationObserver(rs=>{
           for(const r of rs){
             if(r.target===document.body && r.addedNodes[0]?.nodeName==='SCRIPT')continue;
             if(r.target.nodeName==='SCRIPT')continue;
             log.push(name(r.target)+(r.removedNodes.length?'-':'+')+name(r.removedNodes[0]||r.addedNodes[0]));
           }
         }).observe(document.body,{childList:true,subtree:true});
         </script><b id=old><p id=inside>1</b>2</p><script>window.now=log.join()</script>",
        None,
    );
    page.wait();
    // The replacement <b> receives its text while detached. Its insertion
    // into the paragraph must not expose the earlier, detached insertion.
    assert_eq!(
        page.evaluate("now").unwrap(),
        "BODY+old,old+inside,inside+#text,old-inside,BODY+inside,inside-#text,inside+old,inside+#text"
    );
}

#[test]
fn parser_observers_can_take_records_inside_a_nested_script_before_delivery() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        r#"<body><script>
         const log=[];
         const o=new MutationObserver(rs=>log.push('callback:'+rs.map(r=>r.addedNodes[0].nodeName).join()));
         o.observe(document.body,{childList:true});
         document.write('<p>1</p><script>log.push("inner:"+o.takeRecords().length);document.write("<b>2</b>")<\/script><i>3</i>');
         log.push('outer');
         </script>"#,
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("log.join('|')").unwrap(), "inner:2|outer|callback:B,I");
}

#[test]
fn parser_observers_see_only_new_attributes_merged_into_existing_elements() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body dir=ltr><script>
         const log=[];
         new MutationObserver(records=>log.push(...records.map(r=>r.target.nodeName+':'+r.attributeName)))
           .observe(document,{subtree:true,attributeFilter:['dir','lang','title']});
         </script><html lang=en><body dir=rtl title=here class=skip><i title=first></i>\
         <script>window.result=log.join()</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("result").unwrap(), "HTML:lang,BODY:title");
}

#[test]
fn parser_observers_follow_xml_elements_and_text_at_each_depth() {
    let mut page = load(serve(&[(
        "/",
        "application/xhtml+xml",
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><script><![CDATA[
         const log=[];
         new MutationObserver(rs=>log.push(...rs.map(r=>r.addedNodes[0].nodeName)))
           .observe(document,{childList:true,subtree:true});
         ]]></script><div><p>text</p></div><script><![CDATA[window.now=log.join()]]></script></body></html>",
    )]));
    assert_eq!(page.evaluate("now").unwrap(), "div,p,#text,script,#cdata-section");
}

#[test]
fn disabled_shadow_declarations_leave_an_ordinary_template() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const features=['shadow'];
         class Box extends HTMLElement { static get disabledFeatures(){return features} }
         class Heading extends HTMLHeadingElement { static get disabledFeatures(){return ['shadow']} }
         customElements.define('x-box',Box);
         customElements.define('x-title',Heading,{extends:'h2'});
         customElements.define('x-other',class extends HTMLElement {
           static get disabledFeatures(){return ['SHADOW']}
         });
         features.length=0;
         </script><x-box id=box><template shadowrootmode=open>one</template></x-box>\
         <h2 id=h is=x-title><template shadowrootmode=closed>two</template></h2>\
         <x-other id=other><template shadowrootmode=open>three</template></x-other>\
         <div id=plain is=x-title><template shadowrootmode=open>four</template></div>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "[box instanceof Box,h instanceof Heading,!!box.shadowRoot,box.firstChild.content.textContent,
          h.firstChild.content.textContent,other.shadowRoot.textContent,plain.shadowRoot.textContent].join()",
    );
    assert_eq!(result.unwrap(), "true,true,false,one,two,three,four");
}

#[test]
fn unsafe_markup_uses_the_registry_of_its_document() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><iframe id=frame srcdoc='<body>'></iframe><script>
         class Box extends HTMLElement { static get disabledFeatures(){return ['shadow']} }
         customElements.define('x-box',Box);
         const html='<x-box><template shadowrootmode=open>inside</template></x-box>';
         const holder=document.createElement('div');
         holder.setHTMLUnsafe(html);
         const elsewhere=Document.parseHTMLUnsafe(html);
         </script>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "const foreign=frame.contentDocument.createElement('div');
         foreign.setHTMLUnsafe(html);
         const local=holder.firstChild;
         [local instanceof Box,!!local.shadowRoot,local.firstChild.content.textContent,
          elsewhere.body.firstChild.shadowRoot.textContent,foreign.firstChild.shadowRoot.textContent,
          foreign.firstChild.ownerDocument===frame.contentDocument].join()",
    );
    assert_eq!(result.unwrap(), "true,false,inside,inside,inside,true");
}

#[test]
fn an_existing_root_prevents_upgrade_once_without_losing_its_contents() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><x-box id=box><template shadowrootmode=open>one</template></x-box><script>
         const log=[];
         window.onerror=(m,s,l,c,e)=>{log.push(e.name);return true};
         const other=document.createElement('x-box');
         const root=other.attachShadow({mode:'closed'});
         root.textContent='two';
         class Box extends HTMLElement {
           static get disabledFeatures(){return ['shadow']}
           static get observedAttributes(){return ['id']}
           constructor(){super();log.push('made')}
           attributeChangedCallback(){log.push('attr')}
           connectedCallback(){log.push('connected')}
         }
         customElements.define('x-box',Box);
         customElements.upgrade(other);
         customElements.upgrade(other);
         document.body.append(other,box);
         </script>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "[box instanceof Box,other instanceof Box,box.shadowRoot.textContent,root.textContent,log].join()",
    );
    assert_eq!(result.unwrap(), "false,false,one,two,NotSupportedError,NotSupportedError");
}

#[test]
fn parser_constructs_before_attributes_connection_and_descendants() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         new MutationObserver(rs=>log.push('body:'+rs.map(r=>r.addedNodes[0].nodeName).join()))
           .observe(document.body,{childList:true});
         customElements.define('x-box',class extends HTMLElement {
           static get observedAttributes(){return ['id','role']}
           constructor(){
             super();
             log.push(['made',this.attributes.length,this.childNodes.length,!!this.parentNode].join());
             new MutationObserver(rs=>log.push('attr:'+rs.map(r=>r.attributeName).join()))
               .observe(this,{attributes:true});
             Promise.resolve().then(()=>log.push('tick:'+this.id));
           }
           attributeChangedCallback(n,old,v){log.push([n,v,!!this.parentNode,this.childNodes.length].join())}
           connectedCallback(){log.push('linked:'+this.childNodes.length)}
         });
         </script><span></span><x-box id=card role=group>text<b>title</b></x-box><small></small>\
         <script>window.result=log.join('|')</script>",
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate("result").unwrap(),
        "body:SPAN|made,0,0,false|tick:|id,card,false,0|attr:id,role|role,group,false,0|linked:0|\
         body:X-BOX|body:SMALL,SCRIPT"
    );
}

#[test]
fn parser_constructs_during_writes_but_defers_microtasks_until_the_outer_script_returns() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         customElements.define('x-box',class extends HTMLElement {
           constructor(){super();log.push('made:'+this.id);queueMicrotask(()=>log.push('tick:'+this.id))}
           connectedCallback(){log.push(this.id+':'+this.childNodes.length)}
         });
         document.write('<x-box id=a>text</x-box><template><x-box id=b></x-box></template>');
         log.push('return:'+a.textContent);
         </script><div id=host><template shadowrootmode=open><x-box id=c>more</x-box></template></div>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("log.join('|')").unwrap(), "made:|a:0|return:text|tick:a|made:|tick:|c:0");
}

#[test]
fn parser_inserts_the_returned_instance_and_recovers_from_failed_constructors() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         window.onerror=(m,s,l,c,e)=>{log.push(e.name);return true};
         let first,second;
         class Box extends HTMLElement {
           constructor(){super();if(!first){first=this;second=new Box();return second}}
         }
         customElements.define('x-box',Box);
         customElements.define('x-invalid',class extends HTMLElement {
           constructor(){super();queueMicrotask(()=>this.id='invalid')}
         });
         customElements.define('x-error',class extends HTMLElement {
           constructor(){super();throw new Error('failure')}
         });
         </script><x-box id=card>text</x-box><x-invalid id=a></x-invalid><x-error id=b>ok</x-error>\
         <script>customElements.upgrade(document.body)</script>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "[card===second,first.parentNode===null,card.textContent,a instanceof HTMLUnknownElement,
          b instanceof HTMLUnknownElement,b.textContent,log].join()",
    );
    assert_eq!(result.unwrap(), "true,true,text,true,true,ok,NotSupportedError,Error");
}

#[test]
fn parser_builtin_attributes_notify_observers_and_live_collections_in_the_constructor_parent() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><div id=holder></div><script>
         const log=[], matches=document.getElementsByClassName('item');
         new MutationObserver(rs=>log.push(rs.map(r=>r.attributeName+':'+r.oldValue).join()))
           .observe(holder,{attributes:true,subtree:true,attributeOldValue:true});
         class Row extends HTMLDivElement {
           static get observedAttributes(){return ['class']}
           constructor(){
             super();log.push(this.attributes.length);
             this.className='initial';holder.append(this);log.push(matches.length);
           }
           attributeChangedCallback(){log.push(this.parentNode.id+':'+matches.length)}
         }
         customElements.define('item-row',Row,{extends:'div'});
         </script><div class=item is=item-row id=row>text</div>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "[row instanceof Row,row.parentNode===holder,holder.childNodes.length,row.textContent,log].join('|')",
    );
    assert_eq!(result.unwrap(), "true|true|1|text|0,0,holder:1,class:initial,is:null,id:null");
}

#[test]
fn parser_keeps_an_attribute_reactions_parent_and_continues_in_the_element() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         customElements.define('x-head',class extends HTMLElement {
           static observedAttributes=['title'];
           attributeChangedCallback(){document.head.append(this)}
           connectedCallback(){log.push(this.parentNode.nodeName)}
           disconnectedCallback(){log.push('gone')}
         });
         </script><x-head title=a><b>inside</b></x-head><i>after</i>",
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate(
            "[log,document.head.lastChild.innerHTML,document.body.lastChild.outerHTML,
              document.body.querySelector('x-head')===null].join('|')"
        )
        .unwrap(),
        "HEAD|<b>inside</b>|<i>after</i>|true"
    );
}

#[test]
fn parser_keeps_children_but_avoids_a_cycle_through_nested_shadow_and_template_content() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         let el,body,inner;
         customElements.define('x-box',class extends HTMLElement {
           constructor(){
             super();el=this;body=document.body;
             const outer=document.createElement('template');
             inner=document.createElement('template');
             inner.content.append(body);
             outer.content.append(inner);
             this.attachShadow({mode:'closed'}).append(outer);
           }
         });
         </script><x-box><p>text</p></x-box>",
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate(
            "[document.body===null,body.parentNode===inner.content,el.parentNode===null,
              body.querySelector('x-box')===null,el.innerHTML].join('|')"
        )
        .unwrap(),
        "true|true|true|true|<p>text</p>"
    );
}

#[test]
fn parser_slot_changes_for_text_and_named_elements_precede_the_next_script() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         function watch(el){
           const root=el.attachShadow({mode:'closed'});
           root.innerHTML='<slot></slot><slot name=other></slot>';
           root.addEventListener('slotchange',e=>{
             log.push([el.id,e.target.name,e.target.assignedNodes().length].join(':'));
           });
         }
         customElements.define('x-one',class extends HTMLElement {constructor(){super();watch(this)}});
         customElements.define('x-two',class extends HTMLElement {
           connectedCallback(){
             watch(this);
             new MutationObserver(rs=>log.push('records:'+rs.length)).observe(this,{childList:true});
           }
         });
         </script><x-one id=a>hello</x-one><x-one id=b><!--none--><b slot=missing></b></x-one>\
         <x-two id=c><b slot=other></b>two<i></i></x-two><script>log.push('script')</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "a::1,records:3,c:other:1,c::2,script");
}

#[test]
fn parser_slot_changes_apply_to_xhtml_text_too() {
    let mut page = load(serve(&[(
        "/",
        "application/xhtml+xml",
        "<html xmlns='http://www.w3.org/1999/xhtml'><body><script><![CDATA[
         const log=[];
         customElements.define('x-box',class extends HTMLElement {
           constructor(){
             super();
             const slot=document.createElementNS('http://www.w3.org/1999/xhtml','slot');
             this.attachShadow({mode:'open'}).append(slot);
             slot.addEventListener('slotchange',()=>log.push(slot.assignedNodes().length));
           }
         });
         ]]></script><x-box>text<b/></x-box><script>log.push('script')</script></body></html>",
    )]));
    assert_eq!(page.evaluate("log.join()").unwrap(), "2,script");
}

#[test]
fn parser_guards_markup_operations_during_construction_and_attribute_reactions_only() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         const check=fn=>{try{fn()}catch(e){log.push(e.name)}};
         customElements.define('x-box',class extends HTMLElement {
           static get observedAttributes(){return ['title']}
           constructor(){super();check(()=>document.open());check(()=>document.write('<i>bad</i>'))}
           attributeChangedCallback(){check(()=>document.close());check(()=>document.writeln('bad'))}
         });
         document.write('<x-box title=hello></x-box>');
         document.write('<b id=after>ok</b>');
         </script>",
        None,
    );
    page.wait();
    let result = page.evaluate("[log,!!document.querySelector('i'),after.textContent].join()");
    assert_eq!(
        result.unwrap(),
        "InvalidStateError,InvalidStateError,InvalidStateError,InvalidStateError,false,ok"
    );
}

#[test]
fn parser_constructs_xhtml_elements_with_namespaces_and_customized_input_defaults() {
    let mut page = load(serve(&[(
        "/",
        "application/xhtml+xml",
        "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:p='http://www.w3.org/1999/xhtml' xmlns:t='urn:t'>\
         <body><script><![CDATA[
         const log=[];
         new MutationObserver(rs=>log.push(rs[0].addedNodes[0].localName)).observe(document.body,{childList:true});
         customElements.define('x-box',class extends HTMLElement {
           static get observedAttributes(){return ['key']}
           constructor(){super();log.push('made:'+this.attributes.length)}
           attributeChangedCallback(n,o,v,ns){log.push(ns+':'+v)}
           connectedCallback(){log.push(this.prefix+':'+this.childNodes.length)}
         });
         customElements.define('x-input',class extends HTMLInputElement {
           constructor(){super();log.push(this.type);this.setAttribute('data-ctor','yes')}
         },{extends:'input'});
         ]]></script><b/><p:x-box t:key='v'><input is='x-input' type='number' id='field'/></p:x-box>\
         </body></html>",
    )]));
    let result = page.evaluate(
        "const input=document.getElementById('field');
         [log,input.type,input.getAttribute('data-ctor'),input.parentNode.tagName].join('|')",
    );
    assert_eq!(result.unwrap(), "b,made:0,urn:t:v,p:0,x-box,text|number|yes|p:x-box");
}

#[test]
fn an_adopted_parser_parent_uses_the_target_registry_and_guards_both_streams() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><iframe id=source></iframe><iframe id=target></iframe><iframe id=other></iframe>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        r#"const from=source.contentDocument, win=target.contentWindow, to=target.contentDocument;
           const unrelated=other.contentDocument, log=[];
           window.moveParent=n=>to.body.append(n);
           function probe(){
             for(const doc of [from,to]) {
               try {doc.write('<i>bad</i>')} catch(e) {log.push(e.name)}
             }
           }
           win.customElements.define('x-box',class extends win.HTMLElement {
             static get observedAttributes(){return ['title']}
             constructor(){
               super();
               log.push(this.ownerDocument===to);
               probe();
               unrelated.open();unrelated.write('<p>ok</p>');unrelated.close();
               log.push(to.open('','_self','')===win);
             }
             attributeChangedCallback(){probe()}
           });
           from.open();
           from.write('<div id=holder><script>parent.moveParent(document.getElementById("holder"))<\/script><x-box title=test>child</x-box></div>');
           from.write('<b>after</b>');from.close();
           const box=to.querySelector('x-box');
           [log,box.textContent,box.firstChild.ownerDocument===to,from.body.textContent,unrelated.body.textContent].join('|')"#,
    );
    assert_eq!(
        result.unwrap(),
        "true,InvalidStateError,InvalidStateError,true,InvalidStateError,InvalidStateError|child|true|after|ok"
    );
}

#[test]
fn parser_custom_fields_and_customized_inputs_keep_their_respective_form_owners() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         customElements.define('x-field',class extends HTMLElement {
           static formAssociated=true;
           constructor(){super();this.i=this.attachInternals();this.i.setFormValue('three')}
           connectedCallback(){log.push('connected:'+(this.i.form?.id||'-'))}
           formAssociatedCallback(f){log.push('form:'+(f?.id||'-'))}
         });
         customElements.define('x-count',class extends HTMLInputElement {
           constructor(){super();log.push(this.type)}
         },{extends:'input'});
         </script><form id=cart><x-field name=quantity></x-field></form>\
         <table><form id=order><tr><td><x-field name=quantity></x-field>\
         <input name=count type=number value=2 is=x-count></td></tr></form></table>",
        None,
    );
    page.wait();
    let result = page.evaluate(
        "[log,new FormData(cart).get('quantity'),order.elements.length,new FormData(order).get('count')].join('|')",
    );
    assert_eq!(result.unwrap(), "connected:cart,form:cart,connected:-,text|three|1|2");
}

#[test]
fn parser_uses_the_outer_constructor_result_and_runs_customized_scripts_at_the_end_tag() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<body><script>
         const log=[];
         let nested,outer,recur=true;
         class Box extends HTMLElement {
           constructor(){if(recur){recur=false;nested=new Box()}super();outer=this}
         }
         customElements.define('x-box',Box);
         customElements.define('x-code',class extends HTMLScriptElement {
           static get observedAttributes(){return ['type']}
           constructor(){super();this.type='text/plain';log.push('made:'+this.textContent)}
           attributeChangedCallback(n,o,v){log.push(n+':'+o+':'+v)}
           connectedCallback(){log.push('linked:'+this.textContent)}
         },{extends:'script'});
         </script><x-box id=box><script type=text/javascript is=x-code>log.push('ran')</script></x-box>",
        None,
    );
    page.wait();
    let result = page.evaluate("[box===outer,nested.parentNode===null,box.children.length,log].join('|')");
    assert_eq!(result.unwrap(), "true|true|1|made:,type:text/plain:text/javascript,linked:,ran");
}

#[test]
fn what_the_parser_adds_is_found_wherever_it_ends_up() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><script>made = []; customElements.define('x-a', class extends HTMLElement {
            connectedCallback() { made.push(this.id) } })</script>
        <x-a id=one></x-a><script>first = made.join()</script>
        <table><x-a id=moved></x-a><tr><td><x-a id=cell></x-a></table>
        <div><template shadowrootmode=open><x-a id=shadow></x-a></template></div>
        <template><x-a id=never></x-a></template>
        <script>second = made.join(); document.write('<x-a id=written></x-a><iframe id=f srcdoc=\"<p>in\"></iframe>');
            third = made.at(-1); inner = !!f.contentWindow</script>",
        None,
    );
    page.wait();
    let all =
        page.evaluate("[first, second, third, inner, f.contentDocument.body.textContent, made].join('|')");
    assert_eq!(all.unwrap(), "one|one,moved,cell,shadow|written|true|in|one,moved,cell,shadow,written");
}

#[test]
fn every_window_defines_its_own_elements() {
    let mut page = Page::new(400.0, 300.0);
    let define = "customElements.define('x-a', class extends HTMLElement { connectedCallback() { this.title = NAME } })";
    page.load_html(
        &format!(
            "<!doctype html><script>NAME = 'outer'; {define}</script><x-a id=a></x-a>
            <iframe id=f srcdoc=\"<x-a id=b></x-a><script>before = b.title; NAME = 'inner'; {define}</script>\"></iframe>
            <iframe id=g srcdoc='<x-a id=c></x-a>'></iframe>"
        ),
        None,
    );
    page.wait();
    let all = page.evaluate(
        "inside = f.contentDocument.getElementById('b');
        [a.title, f.contentWindow.before, inside.title, g.contentDocument.getElementById('c').title,
            customElements.get('x-a') == f.contentWindow.customElements.get('x-a'),
            (f.remove(), document.body.append(inside), inside.title = '', inside.remove(), document.body.append(inside),
            inside.title)].join('|')",
    );
    assert_eq!(all.unwrap(), "outer||inner||false|inner");
}

#[test]
fn pages_know_when_they_were_first_seen() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><style>p { opacity: 0 } i { position: absolute; left: -500px }</style><p>a</p><i>b</i><b> </b>
        <script>log = []; new PerformanceObserver(list => log.push(...list.getEntries().map(e => e.name)))
            .observe({ type: 'paint', buffered: true })</script>",
        None,
    );
    let mut then = |script: &str| {
        page.evaluate(script).unwrap();
        for _ in 0..3 {
            page.wait();
            page.render(&mut [0; 200 * 200 * 4], 200, 200, 1.0);
        }
        page.evaluate("log.join()").unwrap()
    };
    assert_eq!(then(""), "");
    assert_eq!(then("document.body.style.background = 'red'"), "first-paint");
    assert_eq!(then("document.querySelector('p').style.opacity = .5"), "first-paint,first-contentful-paint");
    assert_eq!(then("document.body.append('more')"), "first-paint,first-contentful-paint");
}

#[test]
fn observers_of_several_kinds_hear_only_what_comes_later() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<script>log = []; performance.mark('before');
        new PerformanceObserver(list => log.push(...list.getEntries().map(e => e.name)))
            .observe({ entryTypes: ['mark'], buffered: true, durationThreshold: 16 });
        performance.mark('after');
        try { new PerformanceObserver(() => {}).observe({ entryTypes: ['mark'], type: 'mark' }) }
        catch (e) { log.push(e.name) }</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "TypeError,after");
}

#[test]
fn drawings_are_content_too() {
    const DRAWING: &str = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'>\
        <rect width='40' height='30' fill='red'/></svg>";
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><input value='  '><div id=a style='width: 40px; height: 30px'></div>
        <script>all = []; const watch = new PerformanceObserver(list => all.push(...list.getEntries()));
            watch.observe({ type: 'paint', buffered: true });
            watch.observe({ type: 'largest-contentful-paint', buffered: true });</script>",
        None,
    );
    let mut then = |script: &str| {
        page.evaluate(script).unwrap();
        for _ in 0..4 {
            page.wait();
            page.render(&mut [0; 200 * 200 * 4], 200, 200, 1.0);
        }
        page.evaluate("all.splice(0).map(entry => entry.name || entry.id + entry.size).join()").unwrap()
    };
    assert_eq!(then(""), "first-paint");
    // One that nobody can see does not count.
    let hidden = format!("a.style.opacity = 0; a.style.backgroundImage = `url(\"{DRAWING}\")`");
    assert_eq!(then(&hidden), "");
    assert_eq!(then("a.style.opacity = 1"), "first-contentful-paint,a1200");
    let larger = DRAWING.replace("40", "60");
    let set = format!("a.style.width = '60px'; a.style.backgroundImage = `image-set(\"{larger}\" 1x)`");
    assert_eq!(then(&set), "a1800");
}

#[test]
fn entries_forget_the_elements_of_frames_that_are_gone() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><iframe id=f srcdoc=\"<p id=a>text<script>
            new PerformanceObserver(list => parent.entry ??= list.getEntries()[0])
                .observe({ type: 'largest-contentful-paint', buffered: true })</script>\"></iframe>",
        None,
    );
    for _ in 0..4 {
        page.wait();
        page.render(&mut [0; 200 * 200 * 4], 200, 200, 1.0);
    }
    assert_eq!(page.evaluate("[entry.element.id, (f.remove(), entry.element)].join()").unwrap(), "a,");
}

#[test]
fn pages_know_how_long_they_took_to_answer() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><body style='margin: 0'><label id=l for=c style='display: block; height: 50px'>a</label>
        <input id=c type=checkbox><script>
        const busy = time => { const end = performance.now() + time; while (performance.now() < end); };
        l.onpointerdown = () => busy(120); l.onclick = () => busy(20); onkeydown = () => busy(1);
        const log = [], late = [], seen = [];
        const watch = (list, options) => new PerformanceObserver(all => list.push(...all.getEntries())).observe(options);
        watch(log, { type: 'event', durationThreshold: 0 });
        const of = name => log.filter(entry => entry.name === name);
        document.body.click();</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("performance.eventCounts.get('click') + log.length").unwrap(), "0");
    page.mouse_moved(10.0, 10.0, Default::default());
    page.mouse_pressed(10.0, 10.0, 0, Default::default());
    page.mouse_released(10.0, 10.0, 0, Default::default());
    page.wait();
    let all = page.evaluate(
        "[down] = of('pointerdown'); [clicked] = of('click'); [first] = performance.getEntriesByType('first-input');
        watch(late, { type: 'event', buffered: true });
        [down.target === l, down.duration >= 104, down.duration % 8, down.cancelable,
            down.processingStart >= down.startTime, down.processingEnd - down.processingStart >= 119,
            down.interactionId > 0, clicked.interactionId === down.interactionId, clicked.target.id,
            first.name, first.interactionId === down.interactionId, first.duration === down.duration,
            'target' in down.toJSON(), down.toJSON().interactionId === down.interactionId,
            performance.getEntriesByType('event').length, performance.interactionCount,
            performance.eventCounts.size, performance.eventCounts.get('click'), performance.eventCounts.has('scroll'),
            new Map(performance.eventCounts).get('pointerdown')].join()",
    );
    let expected = "true,true,0,true,true,true,true,true,l,pointerdown,true,true,false,true,0,1,36,2,false,1";
    assert_eq!(all.unwrap(), expected);
    // What was quick is not kept.
    page.key_pressed(&spook_engine::Key { key: "a".into(), ..Default::default() });
    page.wait();
    let all = page.evaluate(
        "l.remove();
        [late.some(entry => entry.name === 'pointerdown'), late.every(entry => entry.duration >= 104), performance.eventCounts.get('keydown'), performance.interactionCount, down.target,
            performance.getEntriesByType('first-input').length].join()",
    );
    assert_eq!(all.unwrap(), "true,true,1,2,,1");
}

#[test]
fn pages_know_when_the_largest_content_showed() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><style>body, p { margin: 0 } p { font-size: 15px } .big { font-size: 80px; line-height: 1 }
            .away { position: absolute; width: 1px; height: 1px; overflow: hidden }</style>
        <p id=a>text</p><p id=b class=big style='opacity: 0'>big</p>
        <p class=big style='position: absolute; color: transparent'>big</p>
        <p class=away>only for those who listen to a page instead of looking at it</p>
        <script>all = []; new PerformanceObserver(list => all.push(...list.getEntries()))
            .observe({ type: 'largest-contentful-paint', buffered: true });
        const picture = (id, width) => {
            const image = new Image(width);
            image.id = id;
            image.src = `data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'><desc>${'-'.repeat(99)}</desc></svg>`;
            return image;
        };</script>",
        None,
    );
    let mut then = |script: &str| {
        page.evaluate(script).unwrap();
        for _ in 0..3 {
            page.wait();
            page.render(&mut [0; 200 * 200 * 4], 200, 200, 1.0);
        }
        page.evaluate("all.map(entry => entry.id).join()").unwrap()
    };
    assert_eq!(then(""), "a");
    // What is drawn larger than it is does not count for more.
    assert_eq!(then("a.after(picture('c', 80))"), "a,c");
    assert_eq!(then("c.width = 120; a.textContent = 'much more text than before'"), "a,c");
    assert_eq!(then("b.style.opacity = 1"), "a,c,b");
    let known = page.evaluate(
        "[first, second] = all;
        [first.size > 200, first.element === a, first.url, first.loadTime, first.renderTime === first.startTime,
            first.startTime === performance.getEntriesByName('first-contentful-paint')[0].startTime,
            second.size, second.url.length, second.loadTime > 0, 'element' in second.toJSON(),
            performance.getEntriesByType('largest-contentful-paint').length].join()",
    );
    assert_eq!(known.unwrap(), "true,true,,0,true,true,1200,100,true,false,0");
    // From here on, it could be because of what the user did.
    page.key_pressed(&spook_engine::Key { key: "a".into(), ..Default::default() });
    page.evaluate("b.style.fontSize = '10px'; b.after(Object.assign(document.createElement('p'), { id: 'd', className: 'big', textContent: 'bigger' }))").unwrap();
    page.wait();
    page.render(&mut [0; 200 * 200 * 4], 200, 200, 1.0);
    page.wait();
    assert_eq!(page.evaluate("all.map(entry => entry.id).join()").unwrap(), "a,c,b");
}

#[test]
fn hidden_pages_know_and_have_no_frames() {
    let mut page = Page::new(100.0, 100.0);
    let html = "<!doctype html><p>text<script>var seen = [], frames = 0;
        document.onvisibilitychange = () => seen.push(document.visibilityState, document.hidden);
        </script>";
    page.load_html(html, None);
    page.wait();
    let until = |page: &mut Page, what: &str| {
        let start = std::time::Instant::now();
        while page.evaluate(what).unwrap() != "true" {
            assert!(start.elapsed().as_secs() < 20, "never {what}");
            page.poll();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    page.set_hidden(true);
    until(&mut page, "seen.join() == 'hidden,true'");
    page.evaluate("later = false; requestAnimationFrame(() => frames++); setTimeout(() => later = true, 60)")
        .unwrap();
    until(&mut page, "later");
    assert_eq!(page.evaluate("frames").unwrap(), "0");
    page.set_hidden(false);
    until(&mut page, "frames == 1 && seen.join() == 'hidden,true,visible,false'");
}

#[test]
fn hidden_pages_sleep_while_callbacks_wait_for_a_frame() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let mut page = Page::new(100.0, 100.0);
    page.load_html("<!doctype html><p>text<script>var frames = 0, idle = 0, late = 0</script>", None);
    page.wait();
    let is_woken = Arc::new(AtomicBool::new(true));
    let waker = is_woken.clone();
    page.set_waker(Arc::new(move || waker.store(true, Ordering::Release)));
    let wakes = |page: &mut Page, millis| {
        let (start, mut count) = (Instant::now(), 0);
        while start.elapsed() < Duration::from_millis(millis) {
            if is_woken.swap(false, Ordering::AcqRel) {
                count += 1;
                page.poll();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        count
    };
    page.set_hidden(true);
    wakes(&mut page, 200);
    page.evaluate(
        "requestAnimationFrame(() => frames++); requestIdleCallback(() => idle++);
         requestIdleCallback(() => late++, { timeout: 300 })",
    )
    .unwrap();
    wakes(&mut page, 600);
    assert_eq!(page.evaluate("[frames, late].join()").unwrap(), "0,1", "one had only so much time");
    wakes(&mut page, 100);
    let count = wakes(&mut page, 500);
    assert!(count <= 5, "{count} times");
    page.set_hidden(false);
    wakes(&mut page, 500);
    assert_eq!(page.evaluate("[frames, idle, late].join()").unwrap(), "1,1,1");
}

/// <https://drafts.css-houdini.org/css-properties-values-api/>
#[test]
fn scripts_register_custom_properties() {
    let url = serve(&[(
        "/",
        "text/html",
        "<style>
        @property --r { syntax: '<number>'; inherits: false; initial-value: 1 }
        @property --i { syntax: '<image>'; initial-value: url(x.png) }
        @keyframes k { to { --r: 11 } }
        p { --l: 2em; font-size: 10px; transition: --l 1s linear; opacity: var(--r) }
        p.on { --l: 4em } b { animation: k 100s linear; order: var(--r) }
        @keyframes from { from { --r: revert-rule } to { --r: 11 } }
        i { --r: 5; animation: from 100s linear }
        </style><p id=p>a</p><b id=b>b</b><i id=i>i</i><script>
        const get = (e, name) => getComputedStyle(e).getPropertyValue(name);
        const error = own => { try { CSS.registerProperty(own); return '-' } catch (e) { return e.name } };
        </script>",
    )]);
    let mut page = load(url.clone());
    let image = format!("url(\"{}\")", url.join("x.png").unwrap());
    for (script, expected) in [
        ("[1, {}, { name: 'x' }, { name: '--x', syntax: '' }, { name: '--x', syntax: '<length>', initialValue: '1em' }]
            .map(error).join()", "TypeError,TypeError,SyntaxError,SyntaxError,SyntaxError"),
        ("error({ name: '--l', syntax: '<length>', initialValue: 'anchor(--a top)' })", "SyntaxError"),
        ("error({ name: '--l', syntax: '<length-percentage>', initialValue: 'calc(ANCHOR-SIZE(width, 3px) + 1px)' })",
            "SyntaxError"),
        ("get(p, '--l')", "2em"),
        ("error({ name: '--l', syntax: '<length>', initialValue: '0px' })", "-"),
        ("get(p, '--l') + get(b, '--l')", "20px0px"),
        ("p.getAnimations().length", "0"),
        ("error({ name: '--l' })", "InvalidModificationError"),
        // Scripts are stronger than rules.
        ("error({ name: '--r', syntax: '<integer>', initialValue: '0', inherits: false })", "-"),
        ("get(p, 'opacity')", "0"),
        ("get(p, '--i')", image.as_str()),
        ("p.className = 'on'; get(p, '--l'); t = p.getAnimations()[0]; t.pause(); t.currentTime = 250; get(p, '--l')",
            "25px"),
        ("t.transitionProperty + t.effect.getKeyframes().map(f => f['--l'])", "--l20px,40px"),
        ("k = b.getAnimations()[0]; k.pause(); k.currentTime = 50000; get(b, '--r') + get(b, 'order')", "66"),
        ("k = i.getAnimations()[0]; k.pause(); k.currentTime = 50000; get(i, '--r')", "8"),
        ("r = document.styleSheets[0].cssRules[0]; [r.constructor.name, r.name, r.syntax, r.inherits, r.initialValue].join()",
            "CSSPropertyRule,--r,<number>,false,1"),
    ] {
        assert_eq!(page.evaluate(script).as_deref(), Ok(expected), "{script}");
    }
}

#[test]
fn computed_grid_lines_round_what_is_worked_out() {
    let mut page = load(serve(&[("/", HTML, "<div id=g></div>")]));
    let mut read = |value: &str| {
        let script = format!("g.style.gridRowStart='{value}';getComputedStyle(g).gridRowStart");
        page.evaluate(&script).unwrap()
    };
    assert_eq!(read("calc(1.1) -a-"), "1 -a-");
    assert_eq!(read("span calc(-1)"), "span 1");
}

#[test]
fn calculated_grid_tracks_are_not_negative() {
    let mut page = load(serve(&[("/", HTML, "<div id=g style='font-size:40px'></div>")]));
    let read = "g.style.gridAutoRows='calc(10px - 0.5em) minmax(calc(10px - 0.5em), max-content)';\
                g.style.gridTemplateColumns='fit-content(calc(10px - 0.5em))';\
                [getComputedStyle(g).gridAutoRows,getComputedStyle(g).gridTemplateColumns].join('|')";
    assert_eq!(page.evaluate(read).unwrap(), "0px minmax(0px, max-content)|fit-content(0px)");
}

#[test]
fn grids_have_room_for_ten_thousand_lines() {
    const GRID: &str = "<div id=g style='display:grid;position:absolute;grid:repeat(9999,1px)/repeat(9999,1px)'>\
        <div id=a></div><div id=b></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let size = "[getComputedStyle(g).width,getComputedStyle(g).height].join()";
    assert_eq!(page.evaluate(size).unwrap(), "9999px,9999px");
    page.evaluate(
        "g.style.grid='none';g.style.gridAutoRows=g.style.gridAutoColumns='1px';\
                   a.style.gridRowEnd=a.style.gridColumnEnd='10000';\
                   b.style.gridRowStart=b.style.gridColumnStart='-10000'",
    )
    .unwrap();
    assert_eq!(page.evaluate(size).unwrap(), "19998px,19998px");
}

#[test]
fn computed_grid_templates_keep_names_and_repetitions() {
    let mut page = load(serve(&[("/", HTML, "<div id=g style='font-size:10px'></div>")]));
    let mut read = |value: &str| {
        let script = format!("g.style.gridTemplateRows='{value}';getComputedStyle(g).gridTemplateRows");
        page.evaluate(&script).unwrap()
    };
    let same = [
        "1px [a] repeat(2, 2px 3px) [b] 4px",
        "100% [a] repeat(auto-fill, [b] 200% [c]) [d] 300%",
        "repeat(1, 2px [a] 3px) [b] repeat(auto-fit, [c] 200% [d]) [e] 300%",
        "subgrid [a] [] repeat(2, [b c])",
        "none",
    ];
    for value in same {
        assert_eq!(read(value), value);
    }
    assert_eq!(read("[a] 1em repeat(1, 2em [b] 3em)"), "[a] 10px repeat(1, 20px [b] 30px)");
}

#[test]
fn names_of_subgrids_fill_their_lines() {
    const GRID: &str = "<div style='display:grid;grid-template-columns:repeat(4,10px)'>\
        <div id=s style='display:grid;grid-column:span 4;\
        grid-template-columns:subgrid [a] repeat(auto-fill,[b] [c]) [d]'></div></div>";
    let mut page = load(serve(&[("/", HTML, GRID)]));
    let read = "getComputedStyle(s).gridTemplateColumns";
    assert_eq!(page.evaluate(read).unwrap(), "subgrid [a] [b] [c] [d] []");
    page.evaluate("s.style.gridTemplateColumns='subgrid repeat(2,[x]) [y]'").unwrap();
    assert_eq!(page.evaluate(read).unwrap(), "subgrid [x] [x] [y] [] []");
}

#[test]
fn computed_grid_areas_and_flows_are_readable() {
    let mut page = load(serve(&[("/", HTML, "<div id=g></div>")]));
    let read = "g.style.gridTemplateAreas='\"a a .\" \"a a b\"';g.style.gridAutoFlow='row dense';\
                [getComputedStyle(g).gridTemplateAreas,getComputedStyle(g).gridAutoFlow].join('|')";
    assert_eq!(page.evaluate(read).unwrap(), "\"a a .\" \"a a b\"|dense");
}

#[test]
fn grid_shorthands_are_readable() {
    let mut page = load(serve(&[("/", HTML, "<div id=g></div>")]));
    let read = "g.style.grid='\"a\" max-content / max-content';\
                [getComputedStyle(g).gridTemplate,g.style.gridTemplateRows,g.style.gridTemplateAreas].join('|')";
    assert_eq!(page.evaluate(read).unwrap(), "\"a\" max-content / max-content|max-content|\"a\"");
    page.evaluate("g.style.gridTemplateRows=''").unwrap();
    assert_eq!(
        page.evaluate("[g.style.grid,g.style.gridTemplateColumns].join('|')").unwrap(),
        "|max-content"
    );
}

#[test]
fn reversed_flex_lines_scroll_towards_the_far_ones() {
    let mut page = load(serve(&[(
        "/",
        "text/html",
        "<div id=a style='display:flex;flex-flow:row wrap-reverse;overflow:auto;width:50px;height:50px'>\
         <p style='flex:none;margin:0;width:50px;height:100px'></p>\
         <p style='flex:none;margin:0;width:50px;height:100px'></p></div>",
    )]));
    assert_eq!(page.evaluate("`${a.scrollHeight} ${a.scrollTop}`").unwrap(), "200 0");
    assert_eq!(page.evaluate("a.scrollTop = -500; `${a.scrollTop < -100}`").unwrap(), "true");
}

#[test]
fn flex_shorthands_have_computed_values() {
    let mut page = load(serve(&[(
        "/",
        "text/html",
        "<div id=a style='flex:2 calc(-1) calc(1px - 1em);flex-flow:column wrap'></div>\
         <div id=b style='flex-basis:content'></div>",
    )]));
    let read = "let s = getComputedStyle(a); `${s.flex}|${s.flexFlow}|${getComputedStyle(b).flexBasis}`";
    assert_eq!(page.evaluate(read).unwrap(), "2 0 0px|column wrap|content");
}

#[test]
fn elements_and_their_internals_say_which_changes_are_relevant() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=d aria-relevant=text></div>", None);
    page.wait();
    let script = "customElements.define('x-y', class extends HTMLElement { own = this.attachInternals() });
        const own = document.createElement('x-y').own;
        const seen = [d.ariaRelevant, own.ariaRelevant];
        d.ariaRelevant = 'removals';
        own.ariaRelevant = 'all';
        seen.push(d.getAttribute('aria-relevant'), own.ariaRelevant);
        d.ariaRelevant = null;
        seen.push(d.hasAttribute('aria-relevant'));
        JSON.stringify(seen)";
    assert_eq!(page.evaluate(script).unwrap(), r#"["text",null,"removals","all",false]"#);
}

#[test]
fn windows_opened_with_undefined_features_are_no_popups() {
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_windows(true);
    page.load_html("<p>page", None);
    page.wait();
    let script = "[[], [undefined], [null], [''], ['popup'], ['undefined']]
        .map(rest => open('about:blank', '_blank', ...rest).locationbar.visible).join()";
    assert_eq!(page.evaluate(script).unwrap(), "true,true,true,true,false,false");
}

#[test]
fn windows_do_not_list_frames_in_shadow_trees() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<div id=h></div><iframe name=light></iframe>
         <script>h.attachShadow({ mode: 'closed' }).innerHTML = '<iframe name=dark></iframe>';
             const inner = document.createElement('iframe');
             inner.name = 'slotted';
             h.append(inner)</script>",
        None,
    );
    page.wait();
    let script = "[length, frames[0].name, frames[1].name, frames[2], 'light' in window, 'dark' in window,
        Object.keys(window).filter(key => key >= 0)].join()";
    assert_eq!(page.evaluate(script).unwrap(), "2,light,slotted,,true,false,0,1");
}

#[test]
fn outer_text_joins_the_texts_beside_it() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=d></div>", None);
    page.wait();
    let script = "const set = (before, text, after) => {
            d.replaceChildren(...before, document.createElement('b'), ...after);
            d.querySelector('b').outerText = text;
            return [...d.childNodes].map(node => node.data ?? node.localName).join('|');
        };
        JSON.stringify([set(['a', 'b'], 'x', ['c', 'd']), set(['a'], '', ['b']), set(['a'], 'x\\ny', ['b']),
            set(['a'], '\\n', ['b']), set([], '', []) + d.childNodes.length])";
    assert_eq!(page.evaluate(script).unwrap(), r#"["a|bxc|d","ab","ax|br|yb","a|br|b","1"]"#);
}
