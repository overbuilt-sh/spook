//! Going back and forward, with frames and with `navigation`.

use spook_engine::{Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

/// Answers every request with a page that has its path as the title.
fn serve() -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut reader = BufReader::new(stream.unwrap());
            let (mut line, mut first) = (String::new(), String::new());
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                if first.is_empty() {
                    first.clone_from(&line);
                }
                line.clear();
            }
            let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
            let body = format!("<!DOCTYPE html><title>{path}</title><body><script>log = []</script>");
            _ = write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
}

fn load(path: &str) -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.navigate(serve().join(path).unwrap());
    page.wait();
    page
}

/// Waits until an expression has a value.
fn expect(page: &mut Page, expression: &str, value: &str) {
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate(expression).as_deref() == Ok(value));
    assert_eq!(page.evaluate(expression).as_deref(), Ok(value), "{expression}");
}

#[test]
fn clearing_a_fragment_keeps_the_live_page_and_its_history() {
    let mut page = load("/edit?q=1");
    let setup = "const original=document, draft=document.createElement('input');
        document.body.append(draft); draft.value='unsaved';
        onhashchange=e=>log.push(e.newURL.split('/').pop());
        location.hash='#section'; location.hash=''; location.hash='#'; location.hash='';
        location.href.split('/').pop()";
    assert_eq!(page.evaluate(setup).as_deref(), Ok("edit?q=1#"));
    page.wait();
    let state = "[original===document,draft.value,history.length,location.hash,log.join('|')].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,unsaved,3,,edit?q=1#section|edit?q=1#"));
    page.go_back();
    page.wait();
    assert_eq!(
        page.evaluate(state).as_deref(),
        Ok("true,unsaved,3,#section,edit?q=1#section|edit?q=1#|edit?q=1#section")
    );
    page.go_forward();
    page.wait();
    assert_eq!(
        page.evaluate(state).as_deref(),
        Ok("true,unsaved,3,,edit?q=1#section|edit?q=1#|edit?q=1#section|edit?q=1#")
    );
}

#[test]
fn redundant_empty_fragments_and_url_hash_work_differently() {
    let mut page = load("/edit");
    let script = "const url=new URL('#details', location.href); url.hash='';
        location.hash=''; location.hash='#';
        [url.href===location.href, location.href.endsWith('/edit'), history.length].join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("true,true,1"));
    let hash = "location.hash='##a b'; [location.hash,history.length].join()";
    assert_eq!(page.evaluate(hash).as_deref(), Ok("##a%20b,2"));
}

#[test]
fn clearing_a_frames_fragment_does_not_replace_its_document() {
    let mut page = load("/top");
    page.evaluate("const f=document.createElement('iframe'); f.src='/form'; document.body.append(f); 0")
        .unwrap();
    expect(&mut page, "f.contentDocument.title", "/form");
    page.wait();
    page.evaluate(
        "const original=f.contentDocument, child=f.contentWindow;
         child.location.hash='details'; child.location.hash=''; 0",
    )
    .unwrap();
    page.wait();
    let state = "[original===f.contentDocument, child.location.href.split('/').pop(), location.hash].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,form#,"));
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,form#details,"));
}

#[test]
fn fragment_scroll_is_visible_before_script_returns() {
    let mut page = load("/top");
    let script = "document.body.style.height='3000px';
        document.body.innerHTML='<div id=part style=\"position:absolute;top:800px\">part</div>';
        scrollTo(0,123);
        location.hash='part';
        let reached=scrollY;
        history.pushState(1,'','/next');
        scrollTo(0,500);
        reached";
    assert_eq!(page.evaluate(script).as_deref(), Ok("800"));
    page.wait();
    assert_eq!(page.evaluate("scrollY").as_deref(), Ok("500"));
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("scrollY").as_deref(), Ok("800"));
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("scrollY").as_deref(), Ok("123"));
}

#[test]
fn scroll_restoration_belongs_to_the_destination_entry() {
    let mut page = load("/top");
    page.evaluate("document.body.style.height='3000px'; history.scrollRestoration='manual'; scrollTo(0,120)")
        .unwrap();
    page.evaluate("history.pushState(1,'','/next')").unwrap();
    page.wait();
    assert_eq!(page.evaluate("history.scrollRestoration").as_deref(), Ok("manual"));
    page.evaluate("history.scrollRestoration='auto'; history.replaceState(2,'','/edited')").unwrap();
    page.wait();
    page.evaluate("scrollTo(0,400)").unwrap();
    page.go_back();
    page.wait();
    let state = "history.scrollRestoration + ':' + scrollY";
    assert_eq!(page.evaluate(state).as_deref(), Ok("manual:400"));
    page.evaluate("scrollTo(0,75)").unwrap();
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate(state).as_deref(), Ok("auto:400"));
}

#[test]
fn back_and_forward_move_frames() {
    let mut page = load("/top");
    page.evaluate(
        "frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    assert_eq!(page.evaluate("history.length").as_deref(), Ok("1"));
    page.evaluate("frame.contentWindow.location = '/b'; 0").unwrap();
    expect(&mut page, "frame.contentDocument.title", "/b");
    page.wait();
    page.evaluate("frame.contentWindow.location.hash = 'c'; 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("history.length").as_deref(), Ok("3"));
    page.evaluate("history.back()").unwrap();
    expect(&mut page, "frame.contentWindow.location.href.split('/').pop()", "b");
    page.go_back();
    expect(&mut page, "frame.contentDocument.title", "/a");
    assert_eq!(page.title(), "/top");
    page.evaluate("history.go(2)").unwrap();
    expect(&mut page, "frame.contentWindow.location.href.split('/').pop()", "b#c");
    assert!(page.can_go_back() && !page.can_go_forward());
}

#[test]
fn what_is_not_loaded_gets_no_entry() {
    let mut page = load("/top");
    let script = "frame = document.createElement('iframe'); frame.srcdoc = `<body onload=\"
            top.log.push(top.history.length); location = '/a'\">`; document.body.append(frame); 0";
    page.evaluate(script).unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    assert_eq!(page.evaluate("log.join() + history.length").as_deref(), Ok("11"));
}

#[test]
fn a_sandbox_does_not_move_what_is_around_it() {
    let mut page = load("/top");
    let script = "history.pushState(1, ''); history.pushState(2, '');
        frame = document.createElement('iframe'); frame.sandbox = 'allow-scripts';
        frame.srcdoc = '<script>history.back(); parent.postMessage(1, \"*\")</' + 'script>';
        onmessage = () => log.push('asked'); document.body.append(frame); 0";
    page.evaluate(script).unwrap();
    expect(&mut page, "log.join()", "asked");
    page.wait();
    assert_eq!(page.evaluate("history.state").as_deref(), Ok("2"));
    page.evaluate("history.back()").unwrap();
    expect(&mut page, "history.state", "1");
}

#[test]
fn listeners_navigate_themselves() {
    let mut page = load("/top");
    let script = "navigation.onnavigate = event => {
            log.push(event.navigationType, event.canIntercept, new URL(event.destination.url).pathname);
            event.intercept({ handler: async () => { log.push(location.pathname) } }) };
        navigation.oncurrententrychange = event => log.push('changed ' + event.navigationType);
        navigation.onnavigatesuccess = () => log.push('done');
        navigation.navigate('/inside', { state: { n: 1 }, info: 2 }).finished.then(entry => {
            log.push(entry === navigation.currentEntry, entry.getState().n, entry.index) }); 0";
    page.evaluate(script).unwrap();
    expect(&mut page, "log.join()", "push,true,/inside,changed push,/inside,done,true,1,1");
    assert_eq!(page.title(), "/top");
    page.evaluate("log = []; navigation.back().finished.then(entry => log.push(entry.index)); 0").unwrap();
    expect(&mut page, "log.join()", "traverse,true,/top,changed traverse,/top,done,0");
    let refused = "navigation.onnavigate = event => event.preventDefault(); log = [];
        navigation.navigate('#x').committed.catch(error => log.push(error.name)); 0";
    page.evaluate(refused).unwrap();
    expect(&mut page, "log.join() + location.hash", "AbortError");
}

#[test]
fn documents_know_the_entries_of_others() {
    let mut page = load("/one");
    page.evaluate("navigation.updateCurrentEntry({ state: 'kept' }); key = navigation.currentEntry.key")
        .unwrap();
    page.evaluate("navigation.navigate('/two', { state: 5 }); 0").unwrap();
    expect(&mut page, "document.title", "/two");
    page.wait();
    let known = "navigation.entries().map(entry => new URL(entry.url).pathname + entry.sameDocument) + ' ' +
        navigation.currentEntry.getState() + navigation.entries()[0].getState() + navigation.activation.navigationType";
    assert_eq!(page.evaluate(known).as_deref(), Ok("/onefalse,/twotrue 5keptpush"));
    page.evaluate("navigation.traverseTo(navigation.entries()[0].key); 0").unwrap();
    expect(&mut page, "document.title", "/one");
    let known =
        "[navigation.entries().length, navigation.currentEntry.key == key, navigation.canGoForward].join()";
    assert_eq!(page.evaluate(known).as_deref(), Ok("2,true,true"));
}

#[test]
fn a_history_has_at_most_fifty_steps() {
    let mut page = load("/top");
    let script = "gone = 0; first = navigation.currentEntry; first.ondispose = () => gone++;
        frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0";
    page.evaluate(script).unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    page.evaluate("for (let i = 1; i < 50; i++) history.pushState(i, '', '#' + i); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("[history.length, gone, first.index].join()").as_deref(), Ok("50,0,0"));
    // Those of frames count too, and what is over at the oldest step goes.
    page.evaluate("frame.contentWindow.location.hash = 'b'; history.pushState(50, '', '#50'); 0").unwrap();
    page.wait();
    let known = "[history.length, gone, first.index, navigation.entries().length,
        frame.contentWindow.navigation.entries().length].join()";
    assert_eq!(page.evaluate(known).as_deref(), Ok("50,1,-1,49,2"));
    page.evaluate("history.go(-50)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("history.state").as_deref(), Ok("50"));
    page.evaluate("history.go(-49)").unwrap();
    expect(&mut page, "[history.state, frame.contentWindow.location.hash].join()", "2,");
    assert!(!page.can_go_back() && page.can_go_forward());
    page.evaluate("history.go(48)").unwrap();
    expect(&mut page, "[history.state, frame.contentWindow.location.hash].join()", "49,#b");
}
