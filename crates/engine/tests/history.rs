//! Going back and forward, with frames and with `navigation`.

use spook_engine::{Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

fn serve(mut answer: impl FnMut(&str) -> String + Send + 'static) -> Url {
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
            let path = first.split(' ').nth(1).unwrap_or("/");
            _ = reader.get_mut().write_all(answer(path).as_bytes());
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
}

/// Answers with a page that has its path as the title.
fn html(path: &str, content: &str) -> String {
    response("200 OK", path, content)
}

fn response(status: &str, path: &str, content: &str) -> String {
    let body = format!("<!DOCTYPE html><title>{path}</title><body><script>log = []</script>{content}");
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
}

fn load(path: &str) -> Page {
    at(serve(|path| html(path, "")).join(path).unwrap())
}

fn at(url: Url) -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    page
}

/// Waits until an expression has a value.
fn expect(page: &mut Page, expression: &str, value: &str) {
    page.run_until(Duration::from_secs(10), &mut |page| page.evaluate(expression).as_deref() == Ok(value));
    assert_eq!(page.evaluate(expression).as_deref(), Ok(value), "{expression}");
}

/// Rows with the renderer's yellow highlight, in a 200 by 100 viewport.
fn article_rows(page: &mut Page) -> [bool; 5] {
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    let mut rows = [false; 5];
    for (row, band) in pixels.chunks_exact(200 * 20 * 4).enumerate() {
        rows[row] = band.chunks_exact(4).any(|pixel| pixel[..3] == [255, 224, 102]);
    }
    rows
}

#[test]
fn article_paints_only_the_matched_range_without_selecting_or_finding_it() {
    let url = serve(|path| {
        html(path, "<style>body{margin:0;font:12px/14px monospace}div{height:17px;padding-top:3px}</style>\
            <div>Before</div><div>Start</div><div>in <b>between</b></div><div>End</div><div>After</div>")
    });
    let mut page = at(url.join("#:~:text=before-,start,end,-after").unwrap());
    let expected = [false, true, true, true, false];
    assert_eq!(article_rows(&mut page), expected);
    expect(&mut page, "getSelection().rangeCount + ':' + getSelection().toString()", "0:");
    assert!(!page.is_searched());
    assert_eq!(page.found().count, 0);
    page.drop_boxes();
    assert_eq!(article_rows(&mut page), expected);
    page.evaluate("location.hash = 'other'; 0").unwrap();
    page.wait();
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn oversized_article_range_scrolls_without_a_partial_highlight() {
    let url = serve(|path| {
        let middle = "<span>word </span>".repeat(2050);
        html(path, &format!("<div style='height:900px'></div>Start {middle}end"))
    });
    let mut page = at(url.join("#:~:text=start,end").unwrap());
    expect(&mut page, "scrollY > 700", "true");
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn article_highlight_does_not_return_from_history() {
    let url = serve(|path| html(path, "First   <b>match</b>"));
    let mut page = at(url.join("#:~:text=first%20match").unwrap());
    assert!(article_rows(&mut page).contains(&true));
    page.navigate(url.join("/next").unwrap());
    page.wait();
    assert_eq!(article_rows(&mut page), [false; 5]);
    page.go_back();
    page.wait();
    expect(&mut page, "location.pathname", "/");
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn article_text_is_private_and_takes_precedence_over_the_anchor() {
    let url = serve(|path| {
        html(path, "<script>log.push(location.hash)</script><div id='intro'>cat naps</div>\
            <div hidden>cat nap</div><div style='height:900px'></div>Cat <b>nap</b>")
    });
    let mut page = at(url.join("#intro:~:text=cat%20nap").unwrap());
    expect(&mut page, "log[0] + ':' + location.hash", "#intro:#intro");
    expect(&mut page, "scrollY > 700", "true");
}

#[test]
fn article_context_selects_the_right_occurrence_and_scrolls_to_the_range_start() {
    let url = serve(|path| {
        html(path, "<div id='intro'>old chapter</div><div style='height:900px'></div>\
            <p>New <b>chapter</b></p><div style='height:900px'></div><p>Conclusion, here</p>")
    });
    let mut page = at(url.join("#intro:~:text=new-,chapter,conclusion%2C,-here").unwrap());
    expect(&mut page, "location.hash", "#intro");
    expect(&mut page, "scrollY > 700 && scrollY < 1200", "true");
}

#[test]
fn article_range_needs_a_visible_end_and_matching_suffix() {
    let url = serve(|path| {
        html(path, "<div id='intro'>Start</div><div style='height:900px'></div>\
            <p>Chapter</p><p hidden>End here</p><p>End elsewhere</p>")
    });
    let mut page = at(url.join("#intro:~:text=chapter,end,-here").unwrap());
    expect(&mut page, "scrollY", "0");
}

#[test]
fn article_text_falls_back_to_the_anchor_and_requires_user_navigation() {
    let url = serve(|path| {
        html(path, "<div style='height:900px'></div><div id='end'>The Destination ends here</div>")
    });
    let mut page = at(url.join("#end:~:text=missing").unwrap());
    expect(&mut page, "scrollY > 700", "true");
    page.evaluate("location.href = '/other#:~:text=the-,Destination,ends,-here'; 0").unwrap();
    page.wait();
    expect(&mut page, "location.pathname + location.hash + ':' + scrollY", "/other:0");
    page.scroll_to(900.0);
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn article_text_does_not_follow_a_cross_origin_redirect() {
    let other = serve(|path| html(path, "<div style='height:900px'></div>The Destination ends here"));
    let target = other.clone();
    let url = serve(move |_| {
        format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    });
    let mut page = at(url.join("#:~:text=the-,Destination,ends,-here").unwrap());
    expect(&mut page, "location.href", other.as_str());
    expect(&mut page, "scrollY", "0");
    page.scroll_to(900.0);
    assert_eq!(article_rows(&mut page), [false; 5]);
}

fn with_form(markup: &'static str) -> Url {
    serve(move |path| html(path, if path == "/form" { markup } else { "" }))
}

fn open_child(url: Url) -> Page {
    let mut page = at(url);
    page.set_opens_windows(true);
    page.evaluate("const child = window.open('/form'), field = id => child.document.getElementById(id); 0")
        .unwrap();
    expect(&mut page, "child.document.readyState === 'complete' && child.document.title", "/form");
    page
}

/// Wait for a new document even when the address doesn't change.
fn visit(page: &mut Page, action: &str, title: &str) {
    page.evaluate(&format!("child.document.old = true; {action}; 0")).unwrap();
    let loaded = "!child.document.old && child.document.readyState === 'complete' && child.document.title";
    expect(page, loaded, title);
}

#[test]
fn child_history_restores_values_quietly_in_a_new_document() {
    let mut page = open_child(with_form(
        "<input type=range min=0 max=10 value=5><input type=text value=initialValue>
         <script>
         for (const type of ['input', 'change']) addEventListener(type, e => opener.log.push(e.type), true);
         onpagehide = e => {
             opener.log.push('hide:' + e.persisted);
             document.querySelector('input').value = '1';
         };
         onpageshow = e => opener.log.push('show:' + e.persisted);
         onload = () => { opener.log.push('load'); setTimeout(() => window.later = true, 0) };
         </script>",
    ));
    page.evaluate(
        "const inputs = () => child.document.querySelectorAll('input');
         inputs()[0].value = '8'; inputs()[1].value = 'foo'; inputs()[1].setSelectionRange(1, 2,'backward');
         child.marker = true",
    )
    .unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    visit(&mut page, "child.history.back()", "/form");
    let state = "child.later && [inputs()[0].value, inputs()[1].value, inputs()[1].selectionStart,
        inputs()[1].selectionEnd, inputs()[1].selectionDirection, typeof child.marker,
        child.history.length, history.length, ...log].join()";
    expect(&mut page, state, "8,foo,1,2,backward,undefined,2,1,load,show:false,hide:false,load,show:false");
}

#[test]
fn child_history_distinguishes_visits_and_forgets_reset_and_reloaded_edits() {
    let mut page = open_child(with_form("<form><input id=q value=fresh></form>"));
    page.evaluate("field('q').value = 'first'; child.history.pushState(1, '', '#part')").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    visit(&mut page, "child.location = '/form'", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
    visit(&mut page, "field('q').value = 'second'; child.history.go(-2)", "/form");
    assert_eq!(page.evaluate("field('q').value + child.location.hash").unwrap(), "first#part");
    page.evaluate("field('q').value = 'live'; child.history.back()").unwrap();
    expect(&mut page, "field('q').value + child.location.hash", "live");
    visit(&mut page, "child.history.go(2)", "/away");
    visit(&mut page, "child.history.forward()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "second");
    visit(&mut page, "field('q').form.reset(); child.history.back()", "/away");
    visit(&mut page, "child.history.forward()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
    visit(&mut page, "field('q').value = 'new'; child.location.reload()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
}

#[test]
fn child_history_respects_private_fields_and_the_new_pages_edits() {
    let mut page = open_child(with_form(
        "<input type=password><input autocomplete=off>
         <form autocomplete=off><input><input autocomplete=on></form>
         <input id=omit><input id=changed><input id=other>
         <script>
         if (opener.returning) {
             document.getElementById('omit').setAttribute('autocomplete', 'off');
             document.getElementById('changed').value = 'site';
             document.getElementById('other').type = 'number';
         }
         onload = () => document.body.append(document.createElement('textarea'));
         </script>",
    ));
    page.evaluate(
        "const fields = () => [...child.document.querySelectorAll('input, textarea')];
         for (const field of fields()) field.value = '42'; window.returning = true",
    )
    .unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    visit(&mut page, "child.history.back()", "/form");
    assert_eq!(page.evaluate("fields().map(f => f.value).join('|')").unwrap(), "|||42||site||42");
}

/// Leave the form with a draft. The next request for that address gets a different response.
fn returning_to(second: String) -> Page {
    let form = "<input id=q value=fresh>";
    let first = response("200 OK\r\nCache-Control: no-store", "/form", form);
    let mut answers = [first, second].into_iter();
    let url = serve(move |path| match path {
        "/form" => answers.next().unwrap_or_else(|| html(path, form)),
        _ => html(path, ""),
    });
    let mut page = open_child(url);
    page.evaluate("field('q').value = 'private'; child.history.replaceState(null, '', '#edit')").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    page
}

#[test]
fn child_history_drops_edits_on_a_redirect() {
    let other = with_form(
        "<input id=q value=other><script>
         onload = () => setTimeout(() => opener.postMessage(document.querySelector('input').value, '*'), 0);
         </script>",
    );
    let mut page = returning_to(format!(
        "HTTP/1.1 302 Found\r\nLocation: {other}form\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ));
    page.evaluate("onmessage = e => log.push(e.data); child.history.back()").unwrap();
    expect(&mut page, "log.join()", "other");
}

#[test]
fn child_history_skips_error_documents_in_both_directions() {
    let error = response("404 Not Found\r\nCache-Control: no-store", "Missing", "<input id=q value=error>");
    let mut page = returning_to(error);
    visit(&mut page, "child.history.back()", "Missing");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "error");
    visit(&mut page, "field('q').value = 'unrelated'; child.history.forward()", "/away");
    visit(&mut page, "child.history.back()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
}

#[test]
fn child_history_skips_a_different_resource_at_a_rewritten_address() {
    let mut page = open_child(serve(|path| html(path, "<input id=q value=fresh>")));
    page.evaluate("field('q').value = 'draft'; child.history.replaceState(null, '', '/different')").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    visit(&mut page, "child.history.back()", "/different");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
}

#[test]
fn child_history_discards_pending_edits_when_the_new_page_stops() {
    let mut page = open_child(with_form(
        "<input id=q value=fresh><script>if (opener.cancelRestore) window.stop()</script>",
    ));
    visit(&mut page, "field('q').value = 'draft'; child.location = '/away'", "/away");
    visit(&mut page, "window.cancelRestore = true; child.history.back()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
}

#[test]
fn child_history_rejects_a_rewritten_document_but_keeps_a_surviving_step() {
    let mut page = open_child(with_form(
        "<input id=q value=fresh><script>
         if (opener.rewrite) document.addEventListener('DOMContentLoaded', () => {
             document.open();
             document.write('<title>replacement</title><input id=q value=written>');
             document.close();
         });
         </script>",
    ));
    page.evaluate("field('q').value = 'draft'; child.history.pushState(1, '', '#part')").unwrap();
    visit(&mut page, "child.location.replace('/away')", "/away");
    visit(&mut page, "child.history.back()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "draft");
    visit(&mut page, "child.history.forward()", "/away");
    visit(&mut page, "window.rewrite = true; child.history.back()", "replacement");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "written");
    visit(&mut page, "field('q').value = 'unrelated'; child.history.forward()", "/away");
    visit(&mut page, "window.rewrite = false; child.history.back()", "/form");
    assert_eq!(page.evaluate("field('q').value").unwrap(), "fresh");
}

#[test]
fn child_history_restores_only_the_frame_that_traversed() {
    let mut page = at(with_form("<input id=q value=child><input type=checkbox>"));
    page.evaluate(
        "document.body.innerHTML = '<input id=q value=outer>';
         const frame = document.createElement('iframe'); frame.src = '/form'; document.body.append(frame);
         const child = frame.contentWindow, fields = () => child.document.querySelectorAll('input')",
    )
    .unwrap();
    expect(&mut page, "child.document.readyState === 'complete' && child.document.title", "/form");
    page.evaluate("fields()[0].value = 'edit'; fields()[1].checked = true").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    page.go_back();
    let values = "[document.getElementById('q').value, fields()[0].value, fields()[1].checked].join()";
    expect(&mut page, values, "outer,edit,true");
}

#[test]
fn child_history_checks_the_effective_origin_even_at_the_same_url() {
    let mut page = at(with_form(
        "<input id=q value=fresh><script>
         onload = () => setTimeout(() => parent.postMessage(document.querySelector('input').value, '*'), 0);
         </script>",
    ));
    page.evaluate(
        "onmessage = e => log.push(e.data);
         const frame = document.createElement('iframe'); frame.src = '/form'; document.body.append(frame);
         const child = frame.contentWindow",
    )
    .unwrap();
    expect(&mut page, "log.join()", "fresh");
    page.evaluate("child.document.getElementById('q').value = 'private'").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    page.evaluate("frame.sandbox = 'allow-scripts'").unwrap();
    page.go_back();
    expect(&mut page, "log.join()", "fresh,fresh");
    assert_eq!(page.evaluate("frame.contentDocument === null").unwrap(), "true");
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
