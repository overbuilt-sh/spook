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

#[test]
fn detached_navigation_handlers_reject_in_the_navigating_window() {
    let url = serve(|path| html(path, "<iframe id=frame></iframe>"));
    for (option, detach, expected) in [
        ("handler", true, "committed,true,true,true,#next"),
        ("precommitHandler", true, "rejected,true,true,true,"),
        ("handler", false, "committed,finished,#next"),
    ] {
        let mut page = at(url.clone());
        page.evaluate(&format!(
            "const child=frame.contentWindow, ChildError=child.Error;
             const fn=new child.Function('return Promise.resolve()');
             let signal,reported;
             navigation.onnavigate=e=>{{
                 signal=e.signal;
                 e.intercept({{{option}:fn}});
                 if({detach}) frame.remove();
             }};
             navigation.onnavigateerror=e=>reported=e.error;
             const result=navigation.navigate('#next');
             result.committed.then(()=>log.push('committed'),()=>log.push('rejected'));
             result.finished.then(()=>log.push('finished'),err=>log.push(
                 err instanceof Error && !(err instanceof ChildError),
                 reported===err,signal.aborted && signal.reason===err));0"
        ))
        .unwrap();
        page.wait();
        assert_eq!(page.evaluate("[...log,location.hash].join()").unwrap(), expected, "{option}");
    }
}

#[test]
fn initial_fragment_reveals_target_before_measuring_and_survives_push_state() {
    let url = serve(|path| {
        html(
            path,
            "<style>body{margin:0}section{display:none}section:target{display:block}</style>
             <div style='height:400px'></div><section id='part one'>Here</section>
             <div id=other style='height:3000px'></div>",
        )
    });
    let mut page = at(url.join("#part%20one").unwrap());
    let target = "[document.querySelector(':target')?.id,scrollY].join()";
    assert_eq!(page.evaluate(target).unwrap(), "part one,400");
    page.evaluate("history.pushState(null,'','#other');0").unwrap();
    page.wait();
    assert_eq!(page.evaluate(target).unwrap(), "part one,400");
}

#[test]
fn targets_stay_when_they_are_removed_or_in_another_document() {
    let page = "<style>p:target { color: rgb(1, 2, 3) }</style><p id=a>a</p><p id=b>b</p>";
    let mut page = at(serve(|path| html(path, page)));
    page.evaluate(
        "var state = (tree = document) => [tree.querySelector(':target')?.id, first.matches(':target'),
             getComputedStyle(first).color === 'rgb(1, 2, 3)'].join();
         var other = document.implementation.createHTMLDocument(), first = document.querySelector('p'); location.hash = 'a'; 0",
    )
    .unwrap();
    page.wait();
    for (change, expected) in [
        ("state()", "a,true,true"),
        ("first.remove(); state()", ",true,false"),
        ("document.body.append(first); state()", "a,true,true"),
        ("other.body.append(first); state(other)", ",false,false"),
        ("document.body.append(first); state()", "a,true,true"),
        ("first.remove(); location.hash = 'b'; document.body.append(first); state()", "b,false,false"),
        ("location.hash = 'none'; state()", ",false,false"),
    ] {
        assert_eq!(page.evaluate(change).unwrap(), expected, "{change}");
    }
}

#[test]
fn intercepted_scroll_resolves_live_target_and_falls_back_to_top() {
    let url = serve(|path| {
        html(
            path,
            "<style>body{margin:0}</style><div style='height:400px'></div>
        <div id=old style='height:200px'></div><div id=other style='height:3000px'></div>",
        )
    });
    for (fragment, expected) in [("", "none,0"), ("#missing", "none,0"), ("#late", "late,600")] {
        let mut page = at(url.clone());
        page.evaluate("navigation.navigate('#old');0").unwrap();
        page.wait();
        assert_eq!(page.evaluate("document.querySelector(':target')?.id").unwrap(), "old");
        page.evaluate(&format!(
            "let ev,finish;const state=()=>[document.querySelector(':target')?.id||'none',scrollY].join();
            navigation.onnavigate=e=>{{ev=e;e.intercept({{scroll:'manual',
                handler:()=>new Promise(r=>finish=r)}})}};
            navigation.navigate('{}').finished.then(()=>log.push(state()));0",
            url.join(fragment).unwrap()
        ))
        .unwrap();
        assert_eq!(page.evaluate("state()").unwrap(), "old,400");
        assert_eq!(page.evaluate("other.id='late';ev.scroll();state()").unwrap(), expected);
        page.evaluate("finish();0").unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), expected);
    }
}

#[test]
fn traverse_to_the_original_key_resolves_to_the_replacement() {
    let mut page = load("/start");
    page.evaluate(
        "const old = navigation.currentEntry, key = old.key;
         history.replaceState(1,'','#replacement');
         const replacement = navigation.currentEntry;
         log.push(old.index,old.id !== replacement.id,key === replacement.key);
         navigation.onnavigate = e => log.push(e.navigationType,e.destination.id === replacement.id);
         function check() {
             const result = navigation.traverseTo(key);
             result.committed.then(entry => log.push(entry === replacement));
             result.finished.then(entry => log.push(entry === replacement));
         }
         check(); 0",
    )
    .unwrap();
    page.wait();
    // At call time the reused key is current, so no navigate event fires.
    assert_eq!(page.evaluate("log.join()").unwrap(), "-1,true,true,true,true");
    page.evaluate("history.pushState(2,'','#later'); log.length=0; check(); 0").unwrap();
    page.wait();
    let state = "[log.join(),location.hash,navigation.currentEntry === replacement].join()";
    assert_eq!(page.evaluate(state).unwrap(), "traverse,true,true,true,#replacement,true");
}

#[test]
fn forward_to_pruned_entry_rejects_before_dispatch_and_keeps_the_new_branch_traversable() {
    let mut page = load("/start");
    page.evaluate("navigation.navigate('#foo'); 0").unwrap();
    page.wait();
    page.evaluate("navigation.back(); 0").unwrap();
    page.wait();
    page.evaluate(
        "navigation.onnavigateerror = () => log.push('error');
         navigation.onnavigate = e => log.push(e.navigationType);
         const forward = navigation.forward();
         let reason;
         forward.committed.catch(e => {reason=e; log.push(e.name)});
         forward.finished.catch(e => log.push(e===reason && e.name));
         navigation.navigate('#clobber'); 0",
    )
    .unwrap();
    page.wait();
    let state = "[log.join(),location.hash,navigation.currentEntry.index].join()";
    assert_eq!(page.evaluate(state).unwrap(), "push,InvalidStateError,InvalidStateError,#clobber,1");
    page.evaluate(
        "log.length=0;
         navigation.back().finished.then(entry=>{
             log.push(entry.index);
             return navigation.forward().finished;
         }).then(entry=>log.push(entry.index)); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate(state).unwrap(), "traverse,0,traverse,1,#clobber,1");
}

#[test]
fn back_waits_for_precommit_then_allows_manual_scroll_once() {
    let url = serve(|path| html(path, "<div style='height:3000px'></div><div id=frag></div>"));
    let mut page = at(url);
    page.evaluate("navigation.navigate('#frag'); 0").unwrap();
    page.wait();
    page.evaluate(
        "let release;
         const attempt=e=>{try {e.scroll(); return 'ok'} catch (err) {return err.name}};
         navigation.onnavigate=e=>e.intercept({
             scroll:'manual',
             precommitHandler(controller) {
                 log.push(location.hash,attempt(e),scrollY>0);
                 controller.addHandler(()=>log.push(attempt(e)));
                 return new Promise(r=>release=r);
             },
             handler() {log.push(attempt(e),scrollY)}
         });
         const back=navigation.back();
         let committed=false;
         back.committed.then(()=>committed=true);
         back.finished.then(()=>log.push('finished')); 0",
    )
    .unwrap();
    page.wait();
    let before = "#frag,InvalidStateError,true";
    assert_eq!(page.evaluate("log.join()").unwrap(), before);
    assert_eq!(page.evaluate("committed").unwrap(), "false");
    page.evaluate("release(); 0").unwrap();
    page.wait();
    let state = "[log.join(),location.hash,scrollY,committed,navigation.transition===null].join()";
    let expected = format!("{before},ok,0,InvalidStateError,finished,,0,true,true");
    assert_eq!(page.evaluate(state).unwrap(), expected);
}

#[test]
fn rejected_or_superseded_precommit_cannot_resume_back() {
    for supersede in [false, true] {
        let mut page = load("/start");
        page.evaluate("history.pushState(null,'','#here'); 0").unwrap();
        page.wait();
        page.evaluate(
            "let release, signal;
             navigation.onnavigate=e=>{
                 signal=e.signal;
                 e.intercept({
                     precommitHandler:()=>new Promise((ok,fail)=>release=cancel=>cancel?ok():fail('stop')),
                     handler:()=>log.push('stale')
                 })
             };
             const back=navigation.back();
             const reason=e=>log.push(e.name||e);
             back.committed.catch(reason);
             back.finished.catch(reason); 0",
        )
        .unwrap();
        page.wait();
        if supersede {
            let replace = "navigation.onnavigate=null; navigation.navigate('#new'); release(true); 0";
            page.evaluate(replace).unwrap();
        } else {
            page.evaluate("release(false); 0").unwrap();
        }
        page.wait();
        let state = "[location.hash,signal.aborted,navigation.transition===null,log.join()].join()";
        let expected =
            if supersede { "#new,true,true,AbortError,AbortError" } else { "#here,true,true,stop,stop" };
        assert_eq!(page.evaluate(state).unwrap(), expected);
    }
}

#[test]
fn handlers_of_a_traversal_start_between_the_entry_change_and_popstate() {
    // Microtasks wait for all listeners and handlers, but not for popstate.
    let changed = "change,again";
    let finished = "success,finished";
    let told = "pop,true,1,hash#two>#one";
    for (listener, before, after) in [
        ("null", format!("{changed},committed,micro,{finished},{told}"), String::new()),
        ("e=>e.intercept()", format!("{changed},committed,micro,{finished},{told}"), String::new()),
        (
            "e=>e.intercept({handler(){log.push('handler')}})",
            format!("{changed},handler,committed,micro,{finished},{told}"),
            String::new(),
        ),
        (
            "e=>e.intercept({handler(){log.push('handler');return new Promise(r=>release=r)}})",
            format!("{changed},handler,committed,micro,{told}"),
            format!(",{finished}"),
        ),
    ] {
        for by_user in [false, true] {
            let mut page = load("/start");
            page.evaluate(&format!(
                "let release = () => {{}};
                 history.replaceState({{n:1}}, '', '#one');
                 history.pushState({{n:2}}, '', '#two');
                 navigation.addEventListener('currententrychange', () => {{
                     log.push('change');
                     queueMicrotask(() => log.push('micro'));
                 }});
                 navigation.addEventListener('currententrychange', () => log.push('again'));
                 navigation.onnavigate = {listener};
                 navigation.onnavigatesuccess = () => log.push('success');
                 onpopstate = e => log.push('pop', e.state === history.state, e.state.n);
                 onhashchange = e => log.push('hash' + new URL(e.oldURL).hash + '>' + new URL(e.newURL).hash);
                 0"
            ))
            .unwrap();
            page.wait();
            // Nobody holds promises for what the user does.
            let expected = |events: &str| match by_user {
                true => events.replace("committed,", "").replace(",finished", ""),
                false => events.to_owned(),
            };
            if by_user {
                page.go_back();
            } else {
                page.evaluate(
                    "const back = navigation.back();
                     back.committed.then(() => log.push('committed'));
                     back.finished.then(() => log.push('finished')); 0",
                )
                .unwrap();
            }
            page.wait();
            assert_eq!(page.evaluate("log.join()").unwrap(), expected(&before), "{listener} {by_user}");
            page.evaluate("release(); 0").unwrap();
            page.wait();
            let all = expected(&format!("{before}{after}"));
            assert_eq!(page.evaluate("log.join()").unwrap(), all, "{listener} {by_user}");
        }
    }
}

#[test]
fn a_navigation_from_a_finished_traversal_keeps_both_history_events_and_the_newer_entry() {
    let mut page = load("/start");
    page.evaluate(
        "history.replaceState({n:1}, '', '#one');
         history.pushState({n:2}, '', '#two');
         navigation.onnavigate = e => { if (e.navigationType === 'traverse') e.intercept() };
         onpopstate = e => log.push('pop' + location.hash, e.state === history.state);
         onhashchange = e => log.push(new URL(e.oldURL).hash + '>' + new URL(e.newURL).hash);
         navigation.back().finished.then(() => navigation.navigate('#three')); 0",
    )
    .unwrap();
    page.wait();
    let events = "pop#three,true,pop#three,true,#one>#three,#two>#one";
    assert_eq!(page.evaluate("log.join()").unwrap(), events);
    assert_eq!(page.evaluate("[location.hash,history.state,history.length].join()").unwrap(), "#three,,2");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("[location.hash,history.state.n].join()").unwrap(), "#one,1");
}

#[test]
fn rejected_handlers_end_a_navigation_before_scripts_that_come_later() {
    let expected = [
        ("navigation.navigate('#next')", "handler,abort,error,committed,microtask,finished"),
        ("navigation.reload()", "handler,abort,error,committed,microtask,finished"),
        ("(location.hash = 'next', null)", "handler,abort,error,microtask"),
    ];
    for (action, expected) in expected {
        let mut page = load("/start");
        page.evaluate(&format!(
            "const reason = new Error('no');
             navigation.onnavigate = e => {{
                 e.signal.onabort = () => log.push(e.signal.reason === reason && 'abort');
                 e.intercept({{handler() {{ log.push('handler'); return Promise.reject(reason) }}}});
             }};
             navigation.onnavigateerror = e => log.push(e.error === reason && 'error');
             const result = {action};
             result?.committed.then(() => log.push('committed'));
             result?.finished.catch(e => log.push(e === reason && 'finished'));
             queueMicrotask(() => log.push('microtask')); 0"
        ))
        .unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), expected, "{action}");
    }
}

#[test]
fn frames_load_before_their_document_is_shown() {
    let mut page = at(serve(|path| {
        let script = "<script>onload = () => parent.log.push('load');
            onpageshow = () => parent.log.push('pageshow')</script>";
        html(path, if path == "/child" { script } else { "" })
    }));
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/child';
         frame.onload = () => log.push('frame'); document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "load,frame,pageshow");
    // What a listener takes away is not shown anymore.
    page.evaluate("frame.onload = () => { log.push('gone'); frame.remove() }; log.length = 0; 0").unwrap();
    page.evaluate("frame.src = '/child'; 0").unwrap();
    expect(&mut page, "log.join()", "load,gone");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "load,gone");
}

/// Tells how both promises of a method of `navigation` end.
const OUTCOME: &str = "const outcome = pair => Promise.allSettled([pair.committed, pair.finished])
    .then(all => log.push(...all.map(one => one.reason?.name ?? one.status)));";

#[test]
fn frames_hear_that_their_page_does_not_go_back() {
    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    page.evaluate(OUTCOME).unwrap();
    page.evaluate("const nav = frame.contentWindow.navigation; nav.navigate('#b'); 0").unwrap();
    page.wait();
    page.evaluate("navigation.navigate('#c'); 0").unwrap();
    page.wait();
    page.evaluate(
        "const first = nav.entries()[0].key;
         navigation.onnavigate = e => e.preventDefault();
         nav.onnavigate = nav.onnavigateerror = e => log.push(e.type);
         outcome(nav.traverseTo(first)); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "AbortError,AbortError");
    let state = "[nav.currentEntry.index, navigation.currentEntry.index, location.hash].join()";
    assert_eq!(page.evaluate(state).unwrap(), "1,1,#c");
    // Nothing of that is in the way of the next time.
    page.evaluate("log.length = 0; navigation.onnavigate = null; outcome(nav.traverseTo(first)); 0").unwrap();
    expect(&mut page, "log.join()", "navigate,fulfilled,fulfilled");
    assert_eq!(page.evaluate(state).unwrap(), "0,0,");
}

#[test]
fn a_sandboxed_frame_hears_that_it_may_not_move_its_page() {
    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.sandbox = 'allow-scripts allow-same-origin';
         frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    page.evaluate(OUTCOME).unwrap();
    page.evaluate("const nav = frame.contentWindow.navigation; nav.navigate('#b'); 0").unwrap();
    page.wait();
    page.evaluate("outcome(nav.back()); 0").unwrap();
    expect(&mut page, "log.join()", "fulfilled,fulfilled");
    page.evaluate("log.length = 0; nav.forward(); 0").unwrap();
    expect(&mut page, "nav.currentEntry.index", "1");
    page.evaluate("location.hash = 'c'; navigation.onnavigate = () => log.push('navigate'); 0").unwrap();
    page.wait();
    page.evaluate("outcome(nav.back()); 0").unwrap();
    expect(&mut page, "log.join()", "SecurityError,SecurityError");
    assert_eq!(page.evaluate("[nav.currentEntry.index, location.hash].join()").unwrap(), "1,#c");
}

#[test]
fn documents_are_asked_before_their_frame_hears_that_it_goes_back() {
    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    page.evaluate("frame.src = '/b'; 0").unwrap();
    expect(&mut page, "frame.contentDocument.title", "/b");
    page.wait();
    page.evaluate(
        "const child = frame.contentWindow;
         child.onbeforeunload = child.navigation.onnavigate = e => { log.push(e.type) };
         child.navigation.back(); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    assert_eq!(page.evaluate("log.join()").unwrap(), "beforeunload,navigate");
}

#[test]
fn a_traversal_that_another_one_leads_to_comes_after_all_of_its_events() {
    let mut page = open_child(with_form("<title>/form</title>"));
    page.evaluate("for (const hash of 'abc') child.history.pushState(0, '', '#' + hash); 0").unwrap();
    page.evaluate(
        "const first = child.navigation.entries().at(-3).key;
         child.navigation.onnavigate = () => {
             child.navigation.onnavigate = null; child.navigation.traverseTo(first);
         };
         child.onhashchange = () => log.push(child.location.hash);
         child.history.back(); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "#b,#a");
}

#[test]
fn documents_that_refresh_themselves_are_reloaded() {
    let mut visits = 0;
    let mut page = at(serve(move |path| {
        visits += 1;
        let refresh = "<meta http-equiv=refresh content=0><script>";
        html(
            path,
            &format!("{}window.visits = {visits}</script>", if visits == 1 { refresh } else { "<script>" }),
        )
    }));
    expect(&mut page, "visits", "2");
    let state = "[navigation.activation.navigationType, history.length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "reload,1");
}

#[test]
fn forms_that_send_something_to_their_own_address_add_an_entry() {
    let mut page = load("/form");
    page.evaluate(
        "document.body.innerHTML = '<form><input name=a value=1></form>';
         navigation.onnavigate = e => { log.push(e.navigationType, e.formData?.get('a')); e.preventDefault() };
         const [form] = document.forms;
         form.method = 'post'; form.requestSubmit(); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "push,1");
    page.evaluate("log.length = 0; navigation.navigate(location.href).finished.catch(() => {}); 0").unwrap();
    assert_eq!(page.evaluate("log.join()").unwrap(), "replace,");
}

#[test]
fn frames_hear_of_new_markup_and_can_refuse_it() {
    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    page.evaluate(
        "frame.contentWindow.navigation.onnavigate = e => {
             log.push(e.navigationType, e.canIntercept, e.destination.url, e.destination.sameDocument);
             if (log.length === 4) e.preventDefault();
         };
         frame.srcdoc = '<title>refused</title>'; 0",
    )
    .unwrap();
    page.wait();
    let state = "[...log, frame.contentDocument.title].join()";
    assert_eq!(page.evaluate(state).unwrap(), "push,false,about:srcdoc,false,/a");
    page.evaluate("log.length = 4; log.push('again'); frame.srcdoc = '<title>shown</title>'; 0").unwrap();
    expect(&mut page, "frame.contentDocument.title", "shown");
    assert_eq!(page.evaluate("log.slice(4).join()").unwrap(), "again,push,false,about:srcdoc,false");
}

#[test]
fn documents_without_a_server_come_back_with_what_they_were_made_with() {
    const PICTURE: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==";
    for go in ["frame.contentWindow.location = 'about:blank'", "frame.srcdoc = ' '"] {
        let mut page = load("/top");
        page.evaluate(
            "const frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
        )
        .unwrap();
        expect(&mut page, "frame.contentDocument.title", "/a");
        page.wait();
        page.evaluate(&format!("const before = document.baseURI; {go}; 0")).unwrap();
        expect(&mut page, "frame.contentDocument.URL.startsWith('about:')", "true");
        page.wait();
        page.evaluate("frame.contentWindow.location = new URL('/b', location.href).href; 0").unwrap();
        expect(&mut page, "frame.contentDocument.title", "/b");
        page.wait();
        // None of this was so when the document was made.
        page.evaluate(
            "document.head.insertAdjacentHTML('beforeend', `<base href=/other/>
                 <meta http-equiv=Content-Security-Policy content=\"img-src 'none'\">`);
             frame.contentWindow.history.back(); 0",
        )
        .unwrap();
        expect(&mut page, "frame.contentDocument.URL.startsWith('about:')", "true");
        page.wait();
        page.evaluate(&format!(
            "for (const inside of [frame.contentWindow, window]) {{
                 const picture = new inside.Image();
                 picture.onload = picture.onerror = e => log.push(e.type);
                 picture.src = '{PICTURE}';
             }} 0"
        ))
        .unwrap();
        expect(&mut page, "log.sort().join()", "error,load");
        assert_eq!(page.evaluate("frame.contentDocument.baseURI === before").unwrap(), "true", "{go}");
        assert_eq!(page.evaluate("document.baseURI === before").unwrap(), "false");
    }
}

#[test]
fn documents_that_ask_for_no_referrer_later_hide_their_address_from_those_after_them() {
    let hide = "document.head.insertAdjacentHTML('beforeend', '<meta name=referrer content=no-referrer>')";
    let state = "[navigation.entries()[0].url === null, navigation.activation.from.url === null].join()";
    let mut page = load("/first");
    page.evaluate(&format!("{hide}; navigation.navigate('/second'); 0")).unwrap();
    expect(&mut page, "document.title", "/second");
    assert_eq!(page.evaluate(state).unwrap(), "true,true");
    page.go_back();
    expect(&mut page, "document.title + (navigation.entries()[0].url === location.href)", "/firsttrue");

    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/first'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/first");
    page.wait();
    page.evaluate(&format!(
        "frame.contentWindow.eval(`{hide}`); frame.contentWindow.navigation.navigate('/second'); 0"
    ))
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/second");
    assert_eq!(page.evaluate(&format!("frame.contentWindow.eval('{state}')")).unwrap(), "true,true");
}

#[test]
fn frames_that_were_empty_so_far_come_from_nowhere() {
    let mut page = load("/top");
    page.evaluate(
        "const frame = document.createElement('iframe'); document.body.append(frame);
         log.push(frame.contentWindow.navigation.activation);
         frame.contentWindow.navigation.navigate('/a'); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    let state = "(({activation, currentEntry}) => [...log, activation.from, activation.navigationType,
        activation.entry === currentEntry])(frame.contentWindow.navigation).join()";
    assert_eq!(page.evaluate(state).unwrap(), ",,replace,true");
}

#[test]
fn pages_can_stop_what_they_load_but_not_what_the_user_asked_for() {
    let site = serve(|path| {
        if path == "/slow" {
            std::thread::sleep(Duration::from_millis(200));
        }
        html(path, "")
    });
    let mut page = at(site.join("/start").unwrap());
    // The promises never settle, as the standard says for other documents.
    page.evaluate("navigation.onnavigateerror = e => log.push(e.error.name); 0").unwrap();
    let go = "Object.values(navigation.navigate('/slow')).forEach(p =>
        p.then(() => log.push('there'), () => log.push('rejected'))); 0";
    page.evaluate(&format!("{go}; window.stop()")).unwrap();
    page.run_until(Duration::from_millis(400), &mut |_| false);
    assert_eq!(page.evaluate("log.join() + document.title").unwrap(), "AbortError/start");

    // It is already on its way.
    page.evaluate(go).unwrap();
    page.poll();
    assert!(page.is_loading());
    page.evaluate("window.stop(); 0").unwrap();
    page.run_until(Duration::from_millis(400), &mut |_| false);
    assert_eq!(page.evaluate("log.join() + document.title").unwrap(), "AbortError,AbortError/start");
    // Only what came before is stopped.
    page.evaluate("location = '/slow'; window.stop(); location = '/next'; 0").unwrap();
    expect(&mut page, "document.title", "/next");

    page.navigate(site.join("/slow").unwrap());
    page.evaluate("window.stop(); 0").unwrap();
    expect(&mut page, "document.title", "/slow");
}

#[test]
fn pages_from_the_web_stay_when_they_ask_for_local_files() {
    let mut page = load("/web");
    page.evaluate(
        "navigation.onnavigate = () => log.push('navigate');
         const {committed, finished} = navigation.navigate('file:///');
         committed.catch(e => log.push(e.name));
         finished.catch(e => log.push(e.name));
         location = 'file:///'; 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join() + document.title").unwrap(), "AbortError,AbortError/web");
}

#[test]
fn frames_are_at_their_fragment_when_they_load() {
    const INSIDE: &str =
        "<style>body { margin: 0; height: 5000px } p { position: absolute; top: 900px; margin: 0 }</style>
        <p id=there>there</p><script>
        const late = location.search == '?late', own = location.search == '?own';
        if (own) scrollTo(0, 40);
        onload = () => {
            const seen = scrollY;
            if (late) document.querySelector('p').id = 'made';
            setTimeout(() => parent.postMessage([location.search, seen, scrollY].join(), '*'), 50);
        }</script>";
    let url = serve(|path| html(path, if path.starts_with("/in") { INSIDE } else { "" }));
    let mut page = at(url.join("/top").unwrap());
    page.evaluate("onmessage = e => log.push(e.data); 0").unwrap();
    for (address, expected) in
        [("/in#there", ",900,900"), ("/in?late#made", "?late,0,900"), ("/in?own#there", "?own,40,40")]
    {
        page.evaluate(&format!(
            "log.length = 0; document.body.innerHTML = '<iframe src=\"{address}\"></iframe>'; 0"
        ))
        .unwrap();
        expect(&mut page, "log.join()", expected);
    }
}

#[test]
fn intercepted_fragments_fire_neither_popstate_nor_hashchange() {
    let mut page = load("/start");
    let script = "history.replaceState({n:1}, '');
        const live = history.state;
        navigation.onnavigate = e => e.intercept({handler: () => log.push('handler' + location.hash)});
        onpopstate = onhashchange = e => log.push(e.type);
        location.hash = 'one';
        navigation.navigate('#two', {history:'replace'});
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "handler#one,handler#two");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "handler#one,handler#two");
    assert_eq!(page.evaluate("history.state === live").unwrap(), "true");
}

#[test]
fn guessing_the_address_of_a_foreign_frame_changes_the_history_alike() {
    let other = serve(|path| {
        html(
            path,
            "<script>navigation.onnavigate = e =>
                 parent.postMessage([e.sourceElement === null, e.destination.sameDocument].join(), '*')
             </script>",
        )
    });
    let shown = other.join("shown#part").unwrap();
    for go in ["frame.contentWindow.location.href = guess", "link.click()", "open(guess, 'other')"] {
        // The address as it is, another fragment of it, and another document.
        for (guess, heard) in [("shown#part", "true,true"), ("shown#new", "true,true"), ("wrong#part", "")] {
            let mut page = load("/parent");
            page.evaluate(&format!(
                "let loads = 0;
                 const guess = '{}', link = document.createElement('a');
                 const frame = document.createElement('iframe');
                 link.href = guess; link.target = frame.name = 'other';
                 frame.onload = () => loads++;
                 frame.src = '{shown}';
                 document.body.append(link, frame); 0",
                other.join(guess).unwrap()
            ))
            .unwrap();
            expect(&mut page, "loads", "1");
            page.wait();
            page.evaluate(&format!(
                "const before = history.length, state = history.state, entry = navigation.currentEntry;
                 const own = [];
                 navigation.onnavigate = navigation.oncurrententrychange = e => own.push(e.type);
                 onpopstate = onhashchange = e => own.push(e.type);
                 onmessage = e => log.push(e.data);
                 {go}; 0"
            ))
            .unwrap();
            expect(&mut page, "history.length - before", "1");
            page.wait();
            let state = "[history.length - before, own.length, history.state === state,
                navigation.currentEntry === entry].join()";
            assert_eq!(page.evaluate(state).unwrap(), "1,0,true,true", "{go} {guess}");
            // Only the frame itself hears of it, and not who did it.
            assert_eq!(page.evaluate("log.join()").unwrap(), heard, "{go} {guess}");
        }
    }
}

#[test]
fn intercepted_back_restores_only_when_requested_and_before_success() {
    let url = serve(|path| html(path, "<div style='height:3000px'></div>"));
    for (mode, expected) in [
        ("after-transition", "650,120,120"),
        ("manual", "650,650,650"),
        ("explicit", "650,120,333,333"),
        ("scrolled", "650,50,50"),
    ] {
        let mut page = at(url.clone());
        page.evaluate("scrollTo(0,120);history.pushState(1,'','#next');0").unwrap();
        page.wait();
        page.evaluate(&format!(
            "scrollTo(0,650); const mode='{mode}';let finish;
            navigation.onnavigate=e=>e.intercept({{
                scroll:mode==='explicit'?'manual':mode==='scrolled'?'after-transition':mode,
                handler:()=>new Promise(resolve=>{{
                    log.push(scrollY);
                    finish=()=>{{
                        if(mode==='scrolled') scrollTo(0,50);
                        if(mode==='explicit'){{e.scroll();log.push(scrollY);scrollTo(0,333)}}
                        resolve()
                    }}
                }})
            }});
            navigation.onnavigatesuccess=()=>log.push(scrollY);
            navigation.back().finished.then(()=>log.push(scrollY));0"
        ))
        .unwrap();
        page.wait();
        assert_eq!(page.evaluate("scrollY").unwrap(), "650", "{mode}");
        page.evaluate("finish();0").unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), expected, "{mode}");
    }
}

#[test]
fn intercepted_reload_reports_the_same_entry_without_popstate() {
    for (options, expected) in [("", "old"), ("{state:{value:'new'}}", "new")] {
        let mut page = load("/reload");
        page.evaluate(
            "history.replaceState({value:'classic'},'');
             navigation.updateCurrentEntry({state:{value:'old'}}); 0",
        )
        .unwrap();
        page.wait();
        page.evaluate(&format!(
            "const entry = navigation.currentEntry, classic = history.state;
             entry.ondispose = () => log.push('dispose');
             onpopstate = () => log.push('popstate');
             navigation.oncurrententrychange = e => log.push(e.navigationType,
                 e.from === entry, navigation.currentEntry === entry, e.from.getState().value);
             navigation.onnavigate = e => {{
                 log.push(entry.getState().value,e.destination.getState().value);
                 e.intercept({{handler:() => log.push('handler',entry.getState().value)}});
             }};
             const result = navigation.reload({options});
             result.committed.then(e => log.push('committed',e === entry));
             result.finished.then(e => log.push('finished',e === entry,history.state === classic,
                 history.state.value)); 0"
        ))
        .unwrap();
        page.wait();
        let events = format!(
            "old,{expected},reload,true,true,{expected},handler,{expected},\
             committed,true,finished,true,true,classic"
        );
        assert_eq!(page.evaluate("log.join()").unwrap(), events, "{options}");
    }
}

#[test]
fn reload_change_listener_can_supersede_the_committed_reload() {
    let mut page = load("/reload");
    page.evaluate(
        "const original = navigation.currentEntry;
         navigation.onnavigate = e => {
             if (e.navigationType === 'reload') e.intercept({handler:()=>log.push('stale')});
         };
         navigation.oncurrententrychange = e => {
             if (e.navigationType === 'reload') {
                 log.push(e.from.getState());
                 navigation.navigate('#next');
             }
         };
         const result = navigation.reload({state:42});
         result.committed.then(e=>log.push(e===original));
         result.finished.catch(e=>log.push(e.name)); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("location.hash").unwrap(), "#next");
    assert_eq!(page.evaluate("log.join()").unwrap(), "42,true,AbortError");
}

#[test]
fn intercepted_reload_scrolls_before_success_unless_manually_handled() {
    let url = serve(|path| {
        html(
            path,
            "<style>body{margin:0}</style><div id=pad style='height:400px'></div>
        <div id=target style='height:3000px'></div>",
        )
    });
    for (fragment, mode, expected) in [
        ("#target", "after-transition", "650,300,300"),
        ("", "after-transition", "650,0,0"),
        ("#target", "manual", "650,650,650"),
        ("#target", "explicit", "650,300,355,355"),
    ] {
        let mut page = at(url.join(fragment).unwrap());
        page.evaluate(&format!(
            "scrollTo(0,650);
            const mode='{mode}'; let finish;
            navigation.onnavigate=e=>e.intercept({{
                scroll:mode==='explicit'?'manual':mode,
                handler:()=>new Promise(resolve=>{{
                    log.push(scrollY);
                    finish=()=>{{
                        if(mode!=='manual') pad.style.height='300px';
                        if(mode==='explicit'){{e.scroll();log.push(scrollY);scrollTo(0,355)}}
                        resolve()
                    }}
                }})
            }});
            navigation.onnavigatesuccess=()=>log.push(scrollY);
            navigation.reload().finished.then(()=>log.push(scrollY)); 0"
        ))
        .unwrap();
        page.evaluate("finish();0").unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), expected, "{fragment} {mode}");
    }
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

/// What hides `target`, with a log of each event and what was hidden then.
const HIDDEN: &str = "<div style='height:900px'></div><details id=c><div id=b hidden=until-found>\
    <details id=a hidden=until-found><p id=target>Destination</p></details></div></details>\
    <div style='height:900px'></div><script>
        const state = () => [a.open, a.hidden, b.hidden, c.open, scrollY > 700].join();
        for (const node of [a, b, c]) {
            node.addEventListener('beforematch', e => {
                if (e.target === node) log.push('match ' + node.id + ' ' + state());
            });
            node.addEventListener('toggle', () => log.push('toggle ' + node.id));
        }
    </script>";

#[test]
fn fragments_open_what_hides_their_target_from_the_inside_out() {
    let url = serve(|path| html(path, HIDDEN));
    let expected = "match a true,until-found,until-found,false,false;\
                    match b true,false,until-found,false,false;true,false,false,true,true";
    let mut page = at(url.clone());
    let events = page.evaluate("location.hash = 'target'; [...log, state()].join(';')").unwrap();
    assert_eq!(events, expected);
    expect(&mut page, "log.slice(2).join()", "toggle a,toggle c");
    // Nothing is left to tell of.
    page.evaluate("location.hash = ''; log = []; location.hash = 'target'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join() + state()").unwrap(), "true,false,false,true,true");
    // The same goes for an address that the user opens.
    let mut page = at(url.join("#target").unwrap());
    expect(&mut page, "state()", "true,false,false,true,true");
}

#[test]
fn listeners_can_stop_what_a_fragment_opens() {
    let url = serve(|path| html(path, HIDDEN));
    for (change, expected) in [
        ("a.remove()", "until-found,until-found,false"),
        ("a.hidden = true", "true,until-found,false"),
        ("a.hidden = false", "false,until-found,false"),
        // Only what was around it at first opens.
        ("d.append(a)", "false,false,true"),
    ] {
        let mut page = at(url.clone());
        let script = format!(
            "const d = document.createElement('div'), [a, b, c] = ['a', 'b', 'c'].map(id => document.getElementById(id));
             d.hidden = 'until-found';
             document.body.append(d);
             a.addEventListener('beforematch', () => {change}, {{once: true}});
             location.hash = 'target';
             [a.hidden, b.hidden, c.open, d.hidden].join()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), format!("{expected},until-found"), "{change}");
    }
}

#[test]
fn a_fragment_does_not_open_what_hides_for_good() {
    let url = serve(|path| {
        html(
            path,
            "<div style='height:900px'></div><details id=a><summary id=target>One</summary>Two</details>\
             <div id=b hidden><p id=other>Three</p></div>",
        )
    });
    let mut page = at(url);
    let script = "location.hash = 'target'; const y = scrollY; location.hash = 'other';
                  [y > 700, a.open, b.hidden].join()";
    assert_eq!(page.evaluate(script).unwrap(), "true,false,true");
}

#[test]
fn history_snapshots_nested_values_before_later_getters_and_restores_them() {
    let mut page = load("/start");
    let script = "
        const item = { n: 0 }, data = {
            map: new Map([[item, new Set([item])]]),
            get later() {
                item.n = 9;
                Object.defineProperty(this, 'hidden', { enumerable: false });
                delete this.removed;
                return item;
            },
            hidden: 4, removed: 5
        };
        data.self = data;
        history.pushState(data, { toString() { item.n++; return ''; } },
            { toString() { item.n *= 2; return '/saved'; } });
        const saved = history.state;
        function describe(s) {
            return [s.later.n, s.map.get(s.later).has(s.later), s.self === s,
                s.hidden, 'removed' in s].join();
        }
        describe(saved)";
    assert_eq!(page.evaluate(script).as_deref(), Ok("2,true,true,4,false"));
    page.evaluate(
        "saved.later.n = 10; item.n = 11;
         history.pushState(null, '', '/away');
         let restored = '';
         onpopstate = e => { restored = [location.pathname, e.state !== saved, describe(e.state)].join() };
         history.back(); 0",
    )
    .unwrap();
    expect(&mut page, "restored", "/saved,true,2,true,true,4,false");
}

#[test]
fn history_clones_deep_cycles_and_aliases_without_recursion() {
    let mut page = load("/start");
    let script = "
        const depth = 20000, root = {}, shared = { n: 1 };
        let tail = root;
        for (let i = 0; i < depth; i++) {
            tail.next = { shared };
            tail = tail.next;
        }
        const map = new Map(), set = new Set([root, shared, map]);
        map.set(root, set);
        map.set(map, map);
        tail.links = [root, map, set];
        root.alias = shared;
        history.pushState(root, '', '/deep');
        shared.n = 2;
        const copy = history.state;
        let node = copy;
        for (let i = 0; i < depth; i++) {
            node = node.next;
            if (node.shared !== copy.alias) throw Error('lost alias');
        }
        const [back, m, s] = node.links;
        [copy !== root, copy.alias !== shared, copy.alias.n, back === copy,
            m.get(copy) === s, m.get(m) === m, s.has(copy), s.has(copy.alias), s.has(m)].join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("true,true,1,true,true,true,true,true,true"));

    // Discarding the pending work after a deep error must also be stack safe.
    let failed = "
        tail.invalid = Symbol();
        let failure = 'accepted';
        try { history.replaceState(root, '', '/invalid') } catch (e) { failure = e.name }
        [failure, history.state === copy, location.pathname].join()";
    assert_eq!(page.evaluate(failed).as_deref(), Ok("DataCloneError,true,/deep"));
}

#[test]
fn failed_history_writes_preserve_the_entry_and_first_exception() {
    let mut page = load("/start");
    let script = "
        history.replaceState({ n: 1 }, '', '/kept');
        const before = history.state, lengthBefore = history.length, marker = {};
        const bytes = new Uint8Array(1), buffer = bytes.buffer, view = new DataView(buffer);
        structuredClone(buffer, { transfer: [buffer] });
        const bad = { toString() { throw marker } };
        for (const method of ['pushState', 'replaceState']) {
            let reads = 0;
            const cases = [
                [() => {}, bad, '/bad', marker],
                [() => {}, '', bad, marker],
                [{ first: { get x() { throw marker } }, last: Symbol() }, '', '/bad', marker],
                [{ first: [() => {}], get last() { reads++ } }, '', '/bad', 'DataCloneError'],
                [buffer, '', '/bad', 'DataCloneError'],
                [bytes, '', '/bad', 'DataCloneError'],
                [view, '', '/bad', 'DataCloneError']
            ];
            for (const [data, title, url, expected] of cases) {
                let error;
                try { history[method](data, title, url) } catch (e) { error = e }
                if ((error === marker ? marker : error?.name) !== expected) throw Error(method);
                if (reads || history.state !== before || history.length !== lengthBefore ||
                    location.pathname !== '/kept') throw Error('changed history');
            }
        }
        history.state.n";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1"));
}

/// Rows with the renderer's yellow highlight, in a 200 by 100 viewport.
fn article_rows(page: &mut Page) -> [bool; 5] {
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    let mut rows = [false; 5];
    for (row, band) in pixels.as_chunks::<{ 200 * 20 * 4 }>().0.iter().enumerate() {
        rows[row] = band.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] == [255, 224, 102]);
    }
    rows
}

#[test]
fn text_fragments_are_found_in_far_content() {
    let sections: String = (0..9)
        .map(|i| {
            format!(
                "<section style='content-visibility:auto;contain-intrinsic-height:50px'>
                 <div style='height:900px'></div><p id=p{i} style='margin:0;height:100px'>word{i}</p></section>"
            )
        })
        .collect();
    let url = serve(move |path| html(path, &sections));
    let mut page = at(url.join("#:~:text=word6").unwrap());
    let is_seen = "[p6.getBoundingClientRect().top].every(top => top >= 0 && top < 100)";
    expect(&mut page, is_seen, "true");
}

#[test]
fn private_article_traversal_keeps_the_snapshot_and_queues_only_public_urls() {
    let url = serve(|path| html(path, "<div id=intro>Destination</div><div id=next>Next</div>"));
    let mut page = at(url.join("#intro:~:text=Destination").unwrap());
    assert!(article_rows(&mut page).contains(&true));
    let script = "
        const start = location.origin + location.pathname;
        const source = {n:1};
        history.replaceState(source, '');
        const live = history.state;
        source.n = 2;
        live.n = 3;
        let retained;
        onpopstate = e => {
            if (e.state === null) {
                log.push('empty', history.state === null);
                return;
            }
            retained = e;
            log.push('back', e.state === history.state, e.state !== live, e.state.n);
            history.replaceState({n:4}, '', '#edited');
        };
        onhashchange = e => {
            const back = !!retained;
            log.push('hash', e.oldURL === start + (back ? '#next' : '#intro'),
                     e.newURL === start + (back ? '#intro' : '#next'));
            if (back) log.push(retained.state.n, history.state.n, location.hash);
        };
        location.hash = 'next';
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "empty,true");
    expect(&mut page, "log.join()", "empty,true,hash,true,true");
    page.go_back();
    expect(&mut page, "log.join()", "empty,true,hash,true,true,back,true,true,1,hash,true,true,1,4,#edited");
    assert_eq!(article_rows(&mut page), [false; 5]);
    expect(&mut page, "getSelection().rangeCount", "0");
}

#[test]
fn private_article_text_does_not_supply_a_keyboard_starting_point() {
    use spook_engine::{Key, Modifiers};

    let url = serve(|path| {
        html(
            path,
            "<div style='reading-flow:source-order'><button id=left>Left</button>\
             <div id=section>Destination</div><button id=right>Right</button>\
             <button id=first style='reading-order:-1'>First</button>\
             <button id=last>Last</button></div>",
        )
    });
    for (shift, expected) in [(false, "first"), (true, "last")] {
        let mut page = at(url.join("#:~:text=Destination").unwrap());
        assert!(article_rows(&mut page).contains(&true));
        let state = "[location.hash,document.activeElement.id,getSelection().rangeCount].join()";
        expect(&mut page, state, ",,0");
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let tab = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&tab);
        page.key_released(&tab);
        expect(&mut page, "document.activeElement.id", expected);
        // A subsequent ordinary anchor does set the keyboard starting point.
        page.evaluate("location.hash='section'").unwrap();
        page.wait();
        assert_eq!(article_rows(&mut page), [false; 5]);
        page.key_pressed(&tab);
        page.key_released(&tab);
        expect(&mut page, "document.activeElement.id", if shift { "left" } else { "right" });
    }
}

#[test]
fn article_paints_only_the_matched_range_without_selecting_or_finding_it() {
    let url = serve(|path| {
        html(
            path,
            "<style>body{margin:0;font:12px/14px monospace}div{height:17px;padding-top:3px}</style>\
            <div>Before</div><div>Start</div><div>in <b>between</b></div><div>End</div><div>After</div>",
        )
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
fn back_restores_the_saved_offset_without_replaying_private_article_text() {
    let url = serve(|path| {
        html(path, "<div id='intro' style='height:900px'></div>Destination<div style='height:600px'></div>")
    });
    let mut page = at(url.join("#intro:~:text=Destination").unwrap());
    assert!(article_rows(&mut page).contains(&true));
    page.evaluate("scrollTo(0,230); history.pushState(null,'','#next'); scrollTo(0,500)").unwrap();
    page.wait();
    page.go_back();
    page.wait();
    expect(&mut page, "location.hash + ':' + scrollY", "#intro:230");
    expect(&mut page, "new URL(navigation.currentEntry.url).hash", "#intro");
    page.scroll_to(900.0);
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn article_traversal_restores_only_the_active_entry_viewport_and_panel() {
    let url = serve(|path| {
        html(
            path,
            "<div id=intro style='height:900px'>
               <section id=pane style='overflow:auto;width:120px;height:80px'>
                 <div style='height:1200px'></div>
               </section>
             </div>Destination<div style='height:600px'></div>",
        )
    });
    for (replace, expected) in [(false, "#intro,auto,230,110"), (true, "#intro,manual,500,340")] {
        let mut page = at(url.join("#intro:~:text=Destination").unwrap());
        assert!(article_rows(&mut page).contains(&true));
        page.evaluate(
            "scrollTo(0,230); pane.scrollTop=110;
             history.pushState(1,'','#next');
             scrollTo(0,500); pane.scrollTop=340",
        )
        .unwrap();
        page.wait();
        if replace {
            // No scroll request: only the entry change can cancel both offsets.
            page.evaluate(
                "addEventListener('popstate',()=>{
                     history.replaceState(2,'');
                     history.scrollRestoration='manual';
                 }, {once:true}); 0",
            )
            .unwrap();
        }
        page.go_back();
        page.wait();
        let state = "[location.hash,history.scrollRestoration,scrollY,pane.scrollTop].join()";
        assert_eq!(page.evaluate(state).unwrap(), expected);
        expect(&mut page, "new URL(navigation.currentEntry.url).hash", "#intro");
        page.evaluate("pane.scrollTop=45").unwrap();
        page.scroll_to(900.0);
        assert_eq!(article_rows(&mut page), [false; 5]);
        page.go_forward();
        page.wait();
        assert_eq!(page.evaluate(state).unwrap(), "#next,auto,500,340");
    }
}

#[test]
fn a_page_that_replaces_its_entry_still_goes_to_the_text() {
    for (script, is_text) in [
        ("history.replaceState(1, '', '/clean'); history.replaceState(2, '')", true),
        ("history.replaceState(1, '', '/clean'); scrollTo(0, 0)", false),
        ("history.pushState(1, '', '/clean')", false),
    ] {
        let url = serve(move |path| {
            html(
                path,
                &format!(
                    "<script>{script}</script><div style='height:900px'></div>Destination<script>onload = () => requestAnimationFrame(() => setTimeout(() => document.title = 'done', 50))</script>"
                ),
            )
        });
        let mut page = at(url.join("#:~:text=Destination").unwrap());
        expect(&mut page, "document.title", "done");
        expect(&mut page, "location.pathname", "/clean");
        expect(&mut page, "scrollY > 700", if is_text { "true" } else { "false" });
    }
}

#[test]
fn explicit_scroll_to_the_current_offset_cancels_a_pending_article_match() {
    let url =
        serve(|path| html(path, "<div style='height:900px'></div>Destination<script>scrollTo(0,0)</script>"));
    let mut page = at(url.join("#:~:text=Destination").unwrap());
    expect(&mut page, "scrollY", "0");
    page.scroll_to(900.0);
    assert_eq!(article_rows(&mut page), [false; 5]);
}

#[test]
fn a_redirect_names_text_in_place_of_what_the_user_asked_for() {
    let url = serve(|path| {
        let to = match path {
            "/from" => Some("/to#intro:~:text=Destination"),
            "/anchor" => Some("/to#intro"),
            "/plain" => Some("/to"),
            _ => None,
        };
        if let Some(to) = to {
            return format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        html(
            path,
            "<style>body{margin:0}</style><script>log.push(location.hash)</script>\
            <div style='height:150px'></div><div id=intro style='height:900px'></div>Destination",
        )
    });
    for (from, hash, is_text) in [
        ("from#:~:text=other", "#intro", true),
        ("anchor#:~:text=Destination", "#intro", false),
        ("plain#:~:text=Destination", "", true),
    ] {
        let mut page = at(url.join(from).unwrap());
        expect(&mut page, "[log[0],location.hash].join()", &format!("{hash},{hash}"));
        expect(&mut page, if is_text { "scrollY > 700" } else { "scrollY === 150" }, "true");
        page.scroll_to(1050.0);
        assert_eq!(article_rows(&mut page).contains(&true), is_text, "{from}");
    }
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
        html(
            path,
            "<script>log.push(location.hash)</script><div id='intro'>cat naps</div>\
            <div hidden>cat nap</div><div style='height:900px'></div>Cat <b>nap</b>",
        )
    });
    let mut page = at(url.join("#intro:~:text=cat%20nap").unwrap());
    expect(&mut page, "log[0] + ':' + location.hash", "#intro:#intro");
    expect(&mut page, "scrollY > 700", "true");
}

#[test]
fn article_text_opens_what_hides_it_and_so_does_the_anchor_instead() {
    let url = serve(|path| html(path, HIDDEN));
    let first = "match a true,until-found,until-found,false,false";
    for fragment in ["#:~:text=destination", "#target:~:text=missing"] {
        let mut page = at(url.join(fragment).unwrap());
        expect(&mut page, "state()", "true,false,false,true,true");
        // The page was loaded before anything opened or scrolled.
        assert_eq!(page.evaluate("log[0]").unwrap(), first, "{fragment}");
    }
}

#[test]
fn article_text_does_not_open_what_hides_for_good() {
    let url = serve(|path| {
        html(
            path,
            "<style>#b{content-visibility:hidden}</style><div id=a hidden>Destination</div>\
             <div id=b>Destination</div><div id=c hidden=until-found>Other</div>\
             <div style='height:900px'></div><div hidden=until-found><p id=d>Desti<b>nation</b></p></div>",
        )
    });
    let mut page = at(url.join("#:~:text=destination").unwrap());
    let state = "[a.hidden, b.offsetHeight > 0, c.hidden, d.parentNode.hidden, scrollY > 700].join()";
    expect(&mut page, state, "true,false,until-found,false,true");
}

#[test]
fn links_go_to_article_text_in_a_tab_that_no_other_site_knows() {
    let other = serve(|path| html(path, HIDDEN));
    let url = serve(move |path| {
        let link = format!(
            "<style>body{{margin:0}}a{{display:block;height:30px}}</style>\
             <a href='{other}to#:~:text=destination' target=_blank>Alone</a>\
             <a href='{other}to#:~:text=destination' target=_blank rel=opener>Known</a>\
             <a href='/to#:~:text=destination' target=_blank rel=opener>Own</a>"
        );
        html(path, if path == "/" { &link } else { HIDDEN })
    });
    let (shown, hidden) = ("true,false,false,true,true", "false,until-found,until-found,false,false");
    for (y, expected) in [(15.0, shown), (45.0, hidden), (75.0, shown)] {
        let mut page = Page::new(200.0, 100.0);
        page.set_opens_tabs(true);
        page.navigate(url.clone());
        page.wait();
        page.click(20.0, y);
        let new = page.new_tabs();
        assert_eq!(new.len(), 1, "{y}");
        let mut tab = page.open(&new[0]);
        expect(&mut tab, "document.readyState + location.hash", "complete");
        tab.wait();
        expect(&mut tab, "location.pathname + ' ' + state()", &format!("/to {expected}"));
    }
}

#[test]
fn article_context_selects_the_right_occurrence_and_scrolls_to_the_range_start() {
    let url = serve(|path| {
        html(
            path,
            "<div id='intro'>old chapter</div><div style='height:900px'></div>\
            <p>New <b>chapter</b></p><div style='height:900px'></div><p>Conclusion, here</p>",
        )
    });
    let mut page = at(url.join("#intro:~:text=new-,chapter,conclusion%2C,-here").unwrap());
    expect(&mut page, "location.hash", "#intro");
    expect(&mut page, "scrollY > 700 && scrollY < 1200", "true");
}

#[test]
fn article_range_needs_a_visible_end_and_matching_suffix() {
    let url = serve(|path| {
        html(
            path,
            "<div style='height:120px'></div><div id='intro'>Start</div><div style='height:900px'></div>\
            <p>Chapter</p><p hidden>End here</p><p>End elsewhere</p>",
        )
    });
    let mut page = at(url.join("#intro:~:text=chapter,end,-here").unwrap());
    // Distinguish ordinary anchor fallback from both no scroll and a text match.
    expect(
        &mut page,
        "scrollY > 0 && document.getElementById('intro').getBoundingClientRect().top === 0",
        "true",
    );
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
fn article_text_follows_a_redirect_to_another_site() {
    let other = serve(|path| html(path, "<div style='height:900px'></div>The Destination ends here"));
    let target = other.clone();
    let url = serve(move |_| {
        format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    });
    let mut page = at(url.join("#:~:text=the-,Destination,ends,-here").unwrap());
    expect(&mut page, "location.href", other.as_str());
    expect(&mut page, "scrollY > 700", "true");
    assert!(article_rows(&mut page).contains(&true));
}

#[test]
fn a_click_in_search_results_goes_to_the_text_in_the_same_tab_once() {
    let other = serve(|path| match path {
        // It goes on by itself, which only counts for the first text.
        "/hop" => html(path, "<script>location.replace('/to#:~:text=destination')</script>"),
        "/to" => html(path, "<div style='height:900px'></div>The Destination<script>log.push('to')</script>"),
        _ => html(path, "<div style='height:900px'></div>The Destination"),
    });
    let target = other.clone();
    let url = serve(move |path| {
        let link = format!(
            "<style>body{{margin:0}}a{{display:block;height:50px}}</style>\
             <a href='{target}found#:~:text=missing&text=the-,destination'>Result</a>\
             <a href='{target}hop'>Through another page</a>"
        );
        html(path, &link)
    });
    for (y, path) in [(20.0, "/found"), (70.0, "/to")] {
        let mut page = at(url.clone());
        page.click(20.0, y);
        expect(
            &mut page,
            "document.readyState + location.pathname + location.hash",
            &format!("complete{path}"),
        );
        expect(&mut page, "scrollY > 700", "true");
        assert!(article_rows(&mut page).contains(&true), "{path}");
        // Without the user, no other text is told to be there.
        page.evaluate("location.href = '/again#:~:text=destination'; 0").unwrap();
        expect(&mut page, "document.readyState + location.pathname", "complete/again");
        page.wait();
        expect(&mut page, "scrollY", "0");
    }
}

#[test]
fn text_directives_work_within_a_document() {
    use spook_engine::{Key, Modifiers};

    let url = serve(|path| {
        html(
            path,
            "<div id=intro style='height:900px'></div><p>First match <a id=link href='#'>here</a></p>\
             <button id=next>Next</button><div id=end style='height:900px'></div>\
             <p>Second match</p><div style='height:900px'></div>",
        )
    });
    let mut page = at(url);
    expect(&mut page, "String(document.fragmentDirective)", "[object FragmentDirective]");
    let state = "[location.href.includes(':~:'), location.hash, scrollY > 700, scrollY > 1700].join()";
    for (change, expected) in [
        ("location.hash = 'x:~:text=second%20match'", "false,#x,true,true"),
        ("location.hash = ':~:text=missing&text=first%20match&text=second'", "false,,true,false"),
        ("location.replace('#end:~:text=,,,')", "false,#end,true,false"),
        ("location.href = '#intro:~:text=missing'", "false,#intro,false,false"),
        // There is nowhere to go to.
        ("scrollTo(0, 2000); location.href = '#:~:text=missing'", "false,,true,true"),
    ] {
        page.evaluate(&format!("{change}; 0")).unwrap();
        page.wait();
        assert_eq!(page.evaluate(state).unwrap(), expected, "{change}");
    }
    // The keyboard goes on from there, without a focus on the link.
    page.evaluate("location.hash = 'tab:~:text=here'; 0").unwrap();
    page.wait();
    expect(&mut page, "document.activeElement === document.body", "true");
    let tab = Key { key: "Tab".into(), modifiers: Modifiers::default(), ..Key::default() };
    page.key_pressed(&tab);
    page.key_released(&tab);
    expect(&mut page, "document.activeElement.id", "next");
}

#[test]
fn article_text_that_scripts_make_after_loading_is_found_unless_the_page_scrolled() {
    let url = serve(|path| {
        html(
            path,
            "<div style='height:900px'></div><div id=app></div><div style='height:900px'></div>\
             <script>
                 const add = () => app.textContent = 'The Destination';
                 onload = () => setTimeout(() => {
                     if (location.pathname === '/moved') scrollTo(0, 30);
                     add();
                 }, 50);
             </script>",
        )
    });
    let mut page = at(url.join("late#:~:text=destination").unwrap());
    expect(&mut page, "scrollY > 700", "true");
    assert!(article_rows(&mut page).contains(&true));
    let mut page = at(url.join("moved#:~:text=destination").unwrap());
    expect(&mut page, "app.textContent + scrollY", "The Destination30");
    page.wait();
    expect(&mut page, "scrollY", "30");
}

#[test]
fn a_document_can_ask_to_start_at_the_top() {
    let content = "<div style='height:900px'></div><p id=end>Destination</p><div style='height:900px'></div>";
    let url = serve(move |path| {
        let policy = if path == "/top" { "force-load-at-top" } else { "force-load-at-top=?0, other" };
        response(&format!("200 OK\r\nDocument-Policy: {policy}"), path, content)
    });
    for (path, is_moved) in [("top", "false"), ("free", "true")] {
        for fragment in ["#:~:text=destination", "#end:~:text=destination", "#end"] {
            let mut page = at(url.join(&format!("{path}{fragment}")).unwrap());
            page.wait();
            assert_eq!(page.evaluate("scrollY > 700").unwrap(), is_moved, "{path}{fragment}");
            // The user and scripts still go anywhere.
            page.evaluate("scrollTo(0, 0); location.hash = 'x:~:text=destination'; 0").unwrap();
            page.wait();
            expect(&mut page, "scrollY > 700", "true");
        }
    }
}

#[test]
fn pages_choose_how_the_text_of_an_address_looks() {
    let url = serve(|path| {
        html(
            path,
            "<style>body{margin:0;font:12px/20px monospace;color:transparent}p{margin:0}
             .a::target-text{background:#0a0}.b::target-text{background:#00f}
             .c::target-text{color:#f00}</style>\
             <p id=one class=a>First</p><p>Second</p><p class=c>Third</p>",
        )
    });
    let mut page = at(url.join("#:~:text=first&text=second&text=third").unwrap());
    let rows = |page: &mut Page, color: [u8; 3]| {
        let mut pixels = vec![0; 200 * 100 * 4];
        assert!(page.render(&mut pixels, 200, 100, 1.0));
        let bands = pixels.as_chunks::<{ 200 * 20 * 4 }>().0.iter();
        bands.map(|band| band.as_chunks::<4>().0.iter().any(|p| p[..3] == color)).collect::<Vec<_>>()
    };
    let usual = [255, 224, 102];
    assert_eq!(rows(&mut page, usual), [false, true, false, false, false]);
    assert_eq!(rows(&mut page, [0, 170, 0]), [true, false, false, false, false]);
    // Only the rule for the highlight is another one now.
    page.evaluate("one.className = 'b'; 0").unwrap();
    page.wait();
    assert_eq!(rows(&mut page, [0, 170, 0]), [false; 5]);
    assert_eq!(rows(&mut page, [0, 0, 255]), [true, false, false, false, false]);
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
fn a_header_can_name_rules_for_what_to_load_ahead() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let noted = seen.clone();
    let mut page = at(serve(move |path| {
        noted.lock().unwrap().push(path.to_owned());
        // There is no script in there, and no script may run.
        let headers = "Content-Security-Policy: default-src 'self'; script-src 'none'\r\n\
             Speculation-Rules: \"/far/rules\", token\r\nSpeculation-Rules: \"/wrong\"";
        let (kind, headers, body) = match path {
            "/" | "/?" => ("text/html", headers, "<!doctype html><a href=/link>link</a>"),
            "/far/rules" => (
                "application/speculationrules+json",
                "",
                r#"{"prefetch": [{"urls": ["next"]}, {"urls": ["near"], "relative_to": "document"}, {
                    "where": {"href_matches": "link", "relative_to": "document"}, "eagerness": "immediate"
                }, {"where": {"href_matches": "link", "relative_to": "other"}}]}"#,
            ),
            "/wrong" => ("application/json", "", r#"{"prefetch": [{"urls": ["/bad"]}]}"#),
            _ => ("text/html", "", ""),
        };
        let headers = if headers.is_empty() { String::new() } else { format!("{headers}\r\n") };
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{headers}Content-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    }));
    let sorted = || {
        let mut all = seen.lock().unwrap().clone();
        all.sort();
        all
    };
    let mut expected = vec!["/", "/far/next", "/far/rules", "/link", "/near", "/wrong"];
    page.run_until(Duration::from_secs(10), &mut |_| sorted().len() >= expected.len());
    assert_eq!(sorted(), expected);
    // Nobody goes anywhere from within a frame.
    page.evaluate("document.body.append(Object.assign(document.createElement('iframe'), {src: '/?'})); 0")
        .unwrap();
    page.run_until(Duration::from_secs(10), &mut |_| sorted().len() > expected.len());
    page.run_until(Duration::from_millis(300), &mut |_| false);
    expected.insert(1, "/?");
    assert_eq!(sorted(), expected);
}

#[test]
fn a_window_that_a_page_opened_uses_what_it_loaded_ahead() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let noted = seen.clone();
    let mut page = open_child(serve(move |path| {
        noted.lock().unwrap().push(path.to_owned());
        let status = if path == "/gone" { "404 Not Found" } else { "200 OK" };
        response(status, path, "")
    }));
    let count = |path: &str| seen.lock().unwrap().iter().filter(|seen| *seen == path).count();
    let ask = |path: &str| {
        format!(
            "{{ const rules = child.document.createElement('script');
            rules.type = 'speculationrules';
            rules.textContent = JSON.stringify({{prefetch: [{{urls: ['{path}'], referrer_policy: 'no-referrer'}}]}});
            child.document.head.append(rules) }} 0"
        )
    };
    // The page itself has to go there, not the one that opened it.
    let go = |to: &str| {
        format!(
            "{{ const link = child.document.createElement('a');
            link.href = '{to}'; child.document.body.append(link); link.click() }}"
        )
    };
    let how = "child.performance.getEntriesByType('navigation')[0].deliveryType + child.location.hash";
    // Errors get another chance.
    for (path, times, expected) in [("/next", 1, "navigational-prefetch#part"), ("/gone", 2, "#part")] {
        page.evaluate(&ask(path)).unwrap();
        page.run_until(Duration::from_secs(10), &mut |_| count(path) == 1);
        assert_eq!(count(path), 1);
        visit(&mut page, &go(&format!("{path}#part")), path);
        assert_eq!(page.evaluate(how).unwrap(), expected);
        assert_eq!(count(path), times);
    }
    // It was only good for once.
    visit(&mut page, &go("/next"), "/next");
    assert_eq!(count("/next"), 2);
}

#[test]
fn discarded_custom_control_receives_the_saved_state_once() {
    let url = with_form(
        "<form><x-draft id=d name=d></x-draft></form>
         <script>
         customElements.define('x-draft', class extends HTMLElement {
           static formAssociated = true;
           constructor() {
             super();
             this.i = this.attachInternals();
             this.i.setFormValue('initial');
           }
           formStateRestoreCallback(state, mode) {
             log.push(this.id, state, mode, new FormData(this.i.form).get('d'));
           }
         });
         </script>",
    );
    let mut page = at(url.join("/form").unwrap());
    page.evaluate("d.i.setFormValue('submitted', 'draft'); window.old = true").unwrap();
    evict_and_return(&mut page, &url);
    assert_eq!(
        page.evaluate("[typeof window.old, ...log].join()").unwrap(),
        "undefined,d,draft,restore,initial"
    );
}

#[test]
fn child_custom_history_snapshots_text_entries_and_excludes_private_state() {
    let mut page = open_child(with_form(
        "<x-draft id=a></x-draft><x-draft id=b></x-draft><x-draft id=c></x-draft>
         <form autocomplete=off><x-draft id=d></x-draft></form>
         <x-draft id=e></x-draft><x-draft id=f></x-draft><x-draft id=g></x-draft>
         <script>
         customElements.define('x-draft', class extends HTMLElement {
           static formAssociated = true;
           constructor() { super(); this.i = this.attachInternals() }
           formStateRestoreCallback(state, mode) {
             opener.log.push(this.id, mode, state instanceof FormData ? state.getAll('k').join(':') : state);
           }
         });
         const data = new FormData();
         data.append('k', 'one'); data.append('k', 'two');
         a.i.setFormValue(null, data);
         data.append('k', 'three');
         b.i.setFormValue('default');
         c.i.setFormValue('ignored', null);
         d.i.setFormValue('private');
         data.append('file', new File(['private'], 'file'));
         e.i.setFormValue('ignored', data);
         f.i.setFormValue('x'.repeat(1048577));
         if (opener.hide) g.setAttribute('autocomplete', 'off');
         g.i.setFormValue('private');
         </script>",
    ));
    visit(&mut page, "window.hide = true; child.location = '/away'", "/away");
    visit(&mut page, "child.history.back()", "/form");
    assert_eq!(page.evaluate("log.join()").unwrap(), "a,restore,one:two,b,restore,default");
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
fn child_history_shows_restored_choices_in_selectedcontent() {
    let mut page = open_child(with_form(
        "<select id=q><button><selectedcontent id=c></selectedcontent></button>
         <option>one</option><option>two</option></select>
         <select id=m multiple><button><selectedcontent id=d></selectedcontent></button>
         <option>a</option><option>b</option></select>",
    ));
    page.evaluate("field('q').value = 'two'; field('m').options[1].selected = true").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    visit(&mut page, "child.history.back()", "/form");
    let state = "field('q').value + ':' + field('c').textContent + ':' +
        [...field('d').children].filter(o => o.matches(':checked')).map(o => o.textContent)";
    expect(&mut page, state, "two:two:b");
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
fn live_frame_traversal_preserves_parent_state_after_a_sibling_is_removed() {
    let mut page = load("/app");
    page.evaluate(
        "const shared = { n: 1 }, source = { left: shared, right: shared };
         source.self = source;
         history.replaceState(source, '', '#parent');
         const cached = history.state;
         cached.left.n = 7;
         function addFrame(path) {
             const f = document.createElement('iframe');
             f.src = path; document.body.append(f); return f;
         }
         const gone = addFrame('/gone'), live = addFrame('/live'); 0",
    )
    .unwrap();
    expect(&mut page, "[gone.contentDocument.title, live.contentDocument.title].join()", "/gone,/live");
    page.wait();
    page.evaluate(
        "const w = live.contentWindow, doc = w.document;
         w.history.replaceState({ n: 1 }, '', '#one');
         gone.contentWindow.history.pushState(3, '', '#discard');
         w.history.pushState({ n: 2 }, '', '#two');
         gone.remove();
         const blank = addFrame('about:blank?mode=1#start');
         try { blank.contentWindow.history.replaceState(null, '', 'about:blank?mode=2') }
         catch (e) { log.push(e.name) }
         onpopstate = onhashchange = () => log.push('parent');
         w.onpopstate = e => log.push(w.location.hash, e.state.n, e.state === w.history.state,
             history.state === cached);
         w.onhashchange = () => log.push('hash'); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok("SecurityError,#one,1,true,true,hash"));
    page.evaluate("log.length = 0").unwrap();
    page.go_forward();
    page.wait();
    let state = "[log.join(), w.document === doc, history.state === cached,
        cached.self === cached, cached.right.n, shared.n, location.hash, history.length,
        blank.contentDocument.URL].join()";
    assert_eq!(
        page.evaluate(state).as_deref(),
        Ok("#two,2,true,true,hash,true,true,true,7,1,#parent,2,about:blank?mode=1#start")
    );
}

#[test]
fn a_parent_push_during_child_navigation_discards_the_forward_snapshot() {
    let mut page = open_child(with_form(""));
    page.evaluate(
        "const frame = child.document.createElement('iframe');
         frame.src = '/nested'; child.document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/nested");
    page.wait();
    page.evaluate(
        "const w = frame.contentWindow;
         w.history.replaceState({ n: 1 }, '', '#one');
         w.history.pushState({ n: 2 }, '', '#two');
         child.history.back(); 0",
    )
    .unwrap();
    expect(&mut page, "w.location.hash", "#one");
    page.wait();
    page.evaluate(
        "const first = w.history.state;
         w.onpopstate = () => log.push('stale');
         w.navigation.onnavigate = () => child.history.pushState(3, '', '#branch');
         child.history.forward(); 0",
    )
    .unwrap();
    expect(&mut page, "child.location.hash", "#branch");
    page.wait();
    let state = "[w.location.hash, w.history.state === first, child.history.state,
        child.history.length, log.length].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("#one,true,3,2,0"));
}

#[test]
fn steps_of_a_frame_count_after_the_document_around_it_is_left() {
    let mut page = load("/top");
    page.evaluate(
        "const outer = document.createElement('iframe');
         outer.src = '/outer'; document.body.append(outer); 0",
    )
    .unwrap();
    expect(&mut page, "outer.contentDocument.title", "/outer");
    page.wait();
    page.evaluate(
        "const inner = outer.contentDocument.createElement('iframe');
         inner.src = '/one'; outer.contentDocument.body.append(inner); 0",
    )
    .unwrap();
    expect(&mut page, "inner.contentDocument.title", "/one");
    page.wait();
    page.evaluate("inner.contentWindow.location = '/two'; 0").unwrap();
    expect(&mut page, "inner.contentDocument.title", "/two");
    page.wait();
    page.evaluate("outer.contentWindow.location = '/next'; 0").unwrap();
    let state = "[outer.contentDocument.title, history.length].join()";
    expect(&mut page, state, "/next,3");
    page.wait();
    page.go_back();
    expect(&mut page, state, "/outer,3");
    page.wait();
    assert!(page.can_go_back() && page.can_go_forward());
    // Nothing of a removed frame counts, whatever was inside of it.
    assert_eq!(page.evaluate("outer.remove(); history.length").as_deref(), Ok("1"));
    page.wait();
    assert!(!page.can_go_back() && !page.can_go_forward());
}

#[test]
fn an_opened_window_keeps_the_steps_of_frames_that_it_left() {
    let mut page = open_child(with_form(""));
    page.evaluate(
        "const frame = child.document.createElement('iframe');
         frame.src = '/one'; child.document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/one");
    page.wait();
    page.evaluate("frame.contentWindow.location = '/two'; 0").unwrap();
    expect(&mut page, "[frame.contentDocument.title, child.history.length].join()", "/two,2");
    page.wait();
    page.evaluate("child.location = '/next'; 0").unwrap();
    let state = "[child.document.title, child.history.length].join()";
    expect(&mut page, state, "/next,3");
    page.wait();
    page.evaluate("child.history.back(); 0").unwrap();
    expect(&mut page, state, "/form,3");
}

#[test]
fn back_skips_removed_frame_steps_and_keeps_the_replacement() {
    let mut page = load("/top");
    page.evaluate(
        "history.pushState('parent', '', '/parent');
         const frame = document.createElement('iframe');
         frame.src = '/old'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/old");
    page.wait();
    let replace = "
        const h = frame.contentWindow.history;
        h.pushState(1, '', '#one'); h.pushState(2, '', '#two');
        const replacement = document.createElement('iframe');
        replacement.src = '/new'; frame.replaceWith(replacement);
        history.length";
    assert_eq!(page.evaluate(replace).as_deref(), Ok("2"));
    expect(&mut page, "replacement.contentDocument.title", "/new");
    page.wait();
    let state = "[location.pathname, replacement.contentDocument.title, history.length].join()";
    page.go_back();
    expect(&mut page, state, "/top,/new,2");
    page.go_forward();
    expect(&mut page, state, "/parent,/new,2");
    assert!(!page.can_go_forward());
}

#[test]
fn removing_a_frame_prunes_forward_steps_without_losing_a_sibling_visit() {
    let mut page = load("/top");
    page.evaluate(
        "function add(path) {
            const f = document.createElement('iframe');
            f.src = path; document.body.append(f); return f;
         }
         const a = add('/a'), b = add('/b'); 0",
    )
    .unwrap();
    expect(&mut page, "[a.contentDocument.title, b.contentDocument.title].join()", "/a,/b");
    page.wait();
    page.evaluate(
        "a.contentWindow.history.pushState(1, '', '#one');
         b.contentWindow.history.pushState(2, '', '#two');
         a.contentWindow.history.pushState(3, '', '#three'); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    expect(&mut page, "a.contentWindow.location.hash", "#one");
    assert_eq!(page.evaluate("a.remove(); history.length").as_deref(), Ok("2"));
    page.wait();
    assert!(!page.can_go_forward());
    page.go_back();
    expect(&mut page, "b.contentWindow.location.hash", "");
    assert!(!page.can_go_back());
    page.go_forward();
    expect(&mut page, "b.contentWindow.location.hash", "#two");
}

#[test]
fn reentrant_fragment_events_keep_each_commits_urls_and_queue_in_dispatch_order() {
    let mut page = load("/article");
    let script = "
        navigation.oncurrententrychange = () => log.push('entry' + location.hash);
        onpopstate = e => {
            log.push('pop' + location.hash);
            if (location.hash === '#a') location.hash = 'b';
        };
        onhashchange = e => {
            const from = new URL(e.oldURL).hash, to = new URL(e.newURL).hash;
            log.push(from + '>' + to);
            if (to === '#b') location.hash = 'c';
        };
        location.hash = 'a';
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "entry#a,pop#a,entry#b,pop#b");
    expect(&mut page, "log.join()", "entry#a,pop#a,entry#b,pop#b,#a>#b,entry#c,pop#c,>#a,#b>#c");
    assert_eq!(page.evaluate("history.length").unwrap(), "4");
    page.evaluate("onhashchange=onpopstate=null; 0").unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("location.hash").unwrap(), "#b");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate("location.hash").unwrap(), "#c");
}

#[test]
fn same_fragment_link_replaces_and_refocuses_without_a_second_hashchange() {
    let mut page = load("/article");
    page.evaluate(
        "document.body.style.height='2400px';
         document.body.innerHTML='<a id=jump href=#part>Go</a>\
             <h2 id=part tabindex=-1 style=\"position:absolute;top:800px;margin:0\">Part</h2>';
         navigation.updateCurrentEntry({state:'kept'});
         onpopstate=e=>log.push('pop:'+e.state);
         onhashchange=()=>log.push('hash');
         jump.click(); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "pop:null,hash");
    let script = "
        const key=navigation.currentEntry.key, id=navigation.currentEntry.id;
        jump.focus(); scrollTo(0,0); location.hash='part';
        const unchanged=[navigation.currentEntry.id===id,scrollY,document.activeElement.id];
        jump.click();
        [...unchanged,navigation.currentEntry.key===key,navigation.currentEntry.id!==id,
         navigation.currentEntry.getState(),history.length,scrollY,document.activeElement.id].join()";
    assert_eq!(page.evaluate(script).unwrap(), "true,0,jump,true,true,kept,2,800,part");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "pop:null,hash,pop:null");
    page.evaluate("navigation.navigate('#other'); 0").unwrap();
    expect(&mut page, "typeof navigation.currentEntry.getState()", "undefined");
}

#[test]
fn nested_fragment_listeners_leave_the_keyboard_at_the_final_heading() {
    use spook_engine::{Key, Modifiers};

    for (listener, hashes) in [
        ("onpopstate", "#first>#final,>#first"),
        ("jump.onblur", ">#first,#first>#final"),
        ("first.onfocus", ">#first,#first>#final"),
    ] {
        for (shift, expected) in [(false, "after"), (true, "before")] {
            let mut page = load("/article");
            let script = format!(
                "document.body.style.height='2200px';
                 document.body.innerHTML='<a id=jump href=#first>Go</a>\
                     <button id=first>First</button><input id=before tabindex=2>\
                     <div id=final style=\"position:absolute;top:900px\">Heading</div>\
                     <input id=after tabindex=1><button>Tail</button>';
                 jump.focus();
                 onhashchange=e=>log.push(new URL(e.oldURL).hash+'>'+new URL(e.newURL).hash);
                 {listener}=()=>{{if(location.hash==='#first') location.hash='final'}};
                 jump.click();
                 [location.hash,history.length,scrollY,document.activeElement===document.body].join()"
            );
            assert_eq!(page.evaluate(&script).unwrap(), "#final,3,900,true", "{listener}");
            page.wait();
            assert_eq!(page.evaluate("log.join()").unwrap(), hashes, "{listener}");
            let modifiers = Modifiers { shift, ..Modifiers::default() };
            let tab = Key { key: "Tab".into(), modifiers, ..Key::default() };
            page.key_pressed(&tab);
            page.key_released(&tab);
            assert_eq!(page.evaluate("document.activeElement.id").unwrap(), expected, "{listener}");
        }
    }
}

#[test]
fn repeated_activation_yields_focus_to_a_navigation_started_by_its_listener() {
    let mut page = load("/article");
    let script = "
        document.body.style.height='2400px';
        document.body.innerHTML='<a id=jump href=#part>Go</a>\
            <div id=part tabindex=-1 style=\"position:absolute;top:700px\">Part</div>\
            <div id=other tabindex=-1 style=\"position:absolute;top:1200px\">Other</div>';
        history.replaceState(null,'','#part');
        onpopstate=()=>{
            log.push(location.hash);
            if(location.hash==='#part') location.hash='other';
        };
        onhashchange=e=>log.push(new URL(e.oldURL).hash+'>'+new URL(e.newURL).hash);
        jump.click();
        [scrollY,document.activeElement.id,history.length].join()";
    assert_eq!(page.evaluate(script).unwrap(), "1200,other,2");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "#part,#other,#part>#other");
}

#[test]
fn a_back_listener_can_branch_before_the_previous_scroll_is_restored() {
    let mut page = load("/article");
    page.evaluate(
        "document.body.style.height='2400px';
         document.body.innerHTML='<div id=branch tabindex=-1 style=\"position:absolute;top:900px\">B</div>';
         history.replaceState({n:1},'', '#start'); scrollTo(0,120);
         history.pushState({n:2},'', '#next'); scrollTo(0,400);
         onhashchange=e=>log.push(new URL(e.oldURL).hash+'>'+new URL(e.newURL).hash);
         onpopstate=e=>{if(e.state?.n===1) location.hash='branch'}; 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    page.wait();
    let state = "[location.hash,history.length,scrollY,document.activeElement.id,log.join()].join('|')";
    assert_eq!(page.evaluate(state).unwrap(), "#branch|2|900|branch|#start>#branch,#next>#start");
    page.evaluate("onpopstate=null; history.pushState(null,'','#later'); 0").unwrap();
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("location.hash").unwrap(), "#branch");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("[location.hash,history.state.n].join()").unwrap(), "#start,1");
}

#[test]
fn an_opened_window_drops_its_removed_frame_steps_independently() {
    let mut page = open_child(with_form(""));
    page.evaluate(
        "child.history.pushState(1, '', '#parent');
         const frame = child.document.createElement('iframe');
         frame.src = '/nested'; child.document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/nested");
    page.wait();
    page.evaluate(
        "frame.contentWindow.history.pushState(2, '', '#nested');
         frame.remove(); child.history.back(); 0",
    )
    .unwrap();
    expect(&mut page, "[child.location.hash, child.history.length, history.length].join()", ",2,1");
}

#[test]
fn parts_of_a_location_that_change_before_a_page_has_loaded_add_no_entry() {
    for (when, length) in [
        ("go()", 1),
        ("onload = go", 1),
        ("onpageshow = go", 1),
        // By then the document is completely loaded.
        ("onload = () => setTimeout(go, 50)", 2),
    ] {
        let url = serve(move |path| {
            html(path, &format!("<script>const go = () => {{ location.hash = 'part' }}; {when}</script>"))
        });
        let mut page = at(url.join("/start").unwrap());
        expect(&mut page, "location.hash", "#part");
        assert_eq!(page.evaluate("history.length").unwrap(), length.to_string(), "{when}");
    }
}

#[test]
fn a_location_only_takes_schemes_and_stays_when_they_are_not_of_the_web() {
    let mut page = load("/start");
    let script = "for (const scheme of ['', ' ', '\\t', ':', '1x', 'x y', 'é', 'x', 'data', 'ftp:', 'x+y'])
            try { location.protocol = scheme; log.push('stays') } catch (e) { log.push(e.name) }
        log.join()";
    let expected = "SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,\
                    stays,stays,stays,stays";
    assert_eq!(page.evaluate(script).unwrap(), expected);
    page.wait();
    assert_eq!(page.evaluate("[location.protocol, location.pathname].join()").unwrap(), "http:,/start");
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
fn history_scroll_reaches_a_list_rebuilt_after_popstate() {
    let mut page = short_list_after_back();
    page.evaluate("document.body.style.height='500px'").unwrap();
    assert!(page.scroll() > 0.0 && page.scroll() < 900.0);
    page.evaluate("document.body.style.height='2000px'").unwrap();
    assert_eq!(page.scroll(), 900.0);
    page.evaluate("document.body.style.height='50px'; void document.body.offsetHeight").unwrap();
    page.evaluate("document.body.style.height='2000px'").unwrap();
    assert_eq!(page.scroll(), 0.0);
}

fn short_list_after_back() -> Page {
    let mut page = load("/list");
    page.evaluate("document.body.style.height='2000px'; scrollTo(0,900)").unwrap();
    page.evaluate("history.pushState(1,'','/detail')").unwrap();
    page.evaluate("scrollTo(0,0); onpopstate=()=>{ document.body.style.height='50px' }; 0").unwrap();
    page.go_back();
    page.poll();
    assert_eq!(page.scroll(), 0.0);
    page
}

#[test]
fn delayed_history_scroll_yields_to_manual_mode_and_new_scroll_requests() {
    for action in ["history.scrollRestoration='manual'", "scrollTo(0,0)", "history.pushState(2,'','/new')"] {
        let mut page = short_list_after_back();
        page.evaluate(action).unwrap();
        page.evaluate("document.body.style.height='2000px'").unwrap();
        assert_eq!(page.scroll(), 0.0, "{action}");
    }
    let mut page = short_list_after_back();
    page.evaluate("document.body.style.height='500px'").unwrap();
    page.scroll_to(70.0);
    page.evaluate("document.body.style.height='2000px'").unwrap();
    assert_eq!(page.scroll(), 70.0);
}

#[test]
fn reloaded_page_can_take_over_scrolling_before_the_first_layout() {
    let url = serve(|path| {
        html(
            path,
            "<script>
             if (history.state) history.scrollRestoration = 'manual';
             document.body.style.height = '2000px';
             </script>",
        )
    });
    let mut page = at(url);
    page.evaluate("history.replaceState(1,''); scrollTo(0,900)").unwrap();
    assert_eq!(page.scroll(), 900.0);
    page.reload();
    page.wait();
    assert_eq!(page.evaluate("history.scrollRestoration + ':' + scrollY").as_deref(), Ok("manual:0"));
}

#[test]
fn scroll_restoration_is_copied_on_push_replace_and_fragment_navigation() {
    let mut page = load("/start");
    let modes = page
        .evaluate(
            "history.scrollRestoration = 'manual';
             history.pushState(1, '', '/pushed');
             log.push(history.scrollRestoration);
             history.replaceState(2, '', '/edited');
             log.push(history.scrollRestoration);
             location.hash = 'next';
             log.push(history.scrollRestoration);
             history.scrollRestoration = 'auto';
             log.join()",
        )
        .unwrap();
    assert_eq!(modes, "manual,manual,manual");
    page.wait();
    let state = "location.pathname + location.hash + ':' + history.scrollRestoration";
    page.go_back();
    expect(&mut page, state, "/edited:manual");
    page.evaluate("history.scrollRestoration = 'auto'").unwrap();
    page.go_back();
    expect(&mut page, state, "/start:manual");
    page.go_forward();
    expect(&mut page, state, "/edited:auto");
    page.go_forward();
    expect(&mut page, state, "/edited#next:auto");
}

#[test]
fn popstate_replacement_can_take_over_scroll_restoration_at_the_same_url() {
    let mut page = load("/start");
    page.evaluate("document.body.style.height = '3000px'; scrollTo(0, 120)").unwrap();
    page.evaluate("history.pushState(1, '', '/next')").unwrap();
    page.wait();
    page.evaluate(
        "scrollTo(0, 400);
         onpopstate = () => {
             history.replaceState(2, '');
             history.scrollRestoration = 'manual';
             scrollTo(0, 250);
         }; 0",
    )
    .unwrap();
    page.go_back();
    page.wait();
    let state = "[location.pathname, history.state, history.scrollRestoration, scrollY].join()";
    assert_eq!(page.evaluate(state).unwrap(), "/start,2,manual,250");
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
fn going_back_inside_a_document_stops_a_frame_from_going_elsewhere() {
    let url = serve(|path| {
        if path.contains('?') {
            std::thread::sleep(Duration::from_millis(200));
        }
        html(path, "")
    });
    let mut page = at(url.join("/top").unwrap());
    page.evaluate(
        "frame = document.createElement('iframe'); frame.src = '/a'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/a");
    page.wait();
    for hash in ["one", "two"] {
        page.evaluate(&format!("frame.contentWindow.location.hash = '{hash}'; 0")).unwrap();
        page.wait();
    }
    page.evaluate("w = frame.contentWindow; w.location.search = '?1'; w.history.back(); 0").unwrap();
    expect(&mut page, "w.location.hash", "#one");
    // The answer would be there by then.
    page.run_until(Duration::from_millis(600), &mut |_| false);
    let state = "[w.location.hash, w.location.search, frame.contentDocument.title, history.length].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("#one,,/a,3"));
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
fn nested_scroll_positions_belong_to_each_live_entry() {
    let mut page = with_panels();
    page.evaluate(
        "leftPane.scrollTop=210; leftPane.scrollLeft=90;
         history.pushState(1,'','/next');
         leftPane.scrollTop=440; leftPane.scrollLeft=25; rightPane.scrollTop=305",
    )
    .unwrap();
    let positions = "[leftPane.scrollTop,leftPane.scrollLeft,rightPane.scrollTop].join()";
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate(positions).unwrap(), "210,90,0");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate(positions).unwrap(), "440,25,305");
}

fn with_panels() -> Page {
    let mut page = load("/panels");
    page.evaluate(
        "document.body.innerHTML = `<style>
           section { overflow:auto; width:120px; height:80px }
           section > div { width:900px; height:1600px }
         </style><section id=leftPane><div></div></section><section id=rightPane><div></div></section>`;
         void document.body.offsetHeight",
    )
    .unwrap();
    page
}

#[test]
fn nested_scroll_snapshots_are_bounded_per_entry() {
    let mut page = with_panels();
    page.evaluate(
        "const panes = Array.from({length:70}, () => {
             const panel = leftPane.cloneNode(true);
             panel.removeAttribute('id');
             document.body.append(panel);
             return panel;
         });
         panes.forEach(panel => panel.scrollTop=120);
         history.pushState(1,'','/detail');
         panes.forEach(panel => panel.scrollTop=0)",
    )
    .unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("panes.filter(panel => panel.scrollTop===120).length").unwrap(), "64");
}

#[test]
fn nested_restore_waits_for_layout_and_yields_per_panel() {
    let mut page = with_panels();
    page.evaluate(
        "leftPane.scrollTop=510; rightPane.scrollTop=320;
         history.pushState(1,'','/detail');
         leftPane.scrollTop=0; rightPane.scrollTop=0;
         onpopstate=()=>{
             leftPane.firstChild.style.height='180px';
             rightPane.scrollTop=55;
         }; 0",
    )
    .unwrap();
    page.go_back();
    page.poll();
    assert_eq!(page.evaluate("leftPane.scrollTop").unwrap(), "100");
    page.evaluate("leftPane.firstChild.style.height='1400px'").unwrap();
    assert_eq!(page.evaluate("[leftPane.scrollTop,rightPane.scrollTop].join()").unwrap(), "510,55");
}

#[test]
fn nested_scroll_retries_stop_when_a_panel_moves_or_manual_mode_is_selected() {
    let mut page = with_panels();
    page.evaluate(
        "leftPane.scrollTop=500; rightPane.scrollTop=600;
         history.pushState(1,'','/short');
         leftPane.firstChild.style.height=rightPane.firstChild.style.height='180px';
         leftPane.scrollTop=rightPane.scrollTop=0",
    )
    .unwrap();
    page.go_back();
    page.poll();
    page.evaluate("leftPane.scrollTop=40; leftPane.firstChild.style.height='900px'").unwrap();
    page.evaluate("history.scrollRestoration='manual'; rightPane.firstChild.style.height='900px'").unwrap();
    assert_eq!(page.evaluate("[leftPane.scrollTop,rightPane.scrollTop].join()").unwrap(), "40,100");
}

#[test]
fn fragment_and_back_handlers_see_committed_state_and_can_take_over_scrolling() {
    let mut page = with_panels();
    let script = "document.body.style.height='2500px';
        document.body.insertAdjacentHTML('beforeend',
            `<div id='deep link' tabindex=-1 style='position:absolute;top:1100px'>target</div>`);
        history.replaceState({route:'list'}, '', '#list');
        scrollTo(0,240); leftPane.scrollTop=210; rightPane.scrollTop=320;
        navigation.oncurrententrychange=()=>log.push('entry'+location.hash);
        onpopstate=e=>{
            log.push('pop'+location.hash, e.state===history.state, scrollY);
            if (e.state?.route==='list') {
                scrollTo(0,70);
                leftPane.scrollTop=20;
            }
        };
        onhashchange=e=>log.push('hash'+new URL(e.newURL).hash);
        location.hash='deep%20link';
        [log.join(),scrollY,document.activeElement.id].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "entry#deep%20link,pop#deep%20link,true,240|1100|deep link");
    page.wait();
    assert_eq!(page.evaluate("log.at(-1)").unwrap(), "hash#deep%20link");
    page.evaluate("log=[]; leftPane.scrollTop=0; rightPane.scrollTop=0; scrollTo(0,600)").unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "entry#list,pop#list,true,600,hash#list");
    let offsets = "[scrollY,leftPane.scrollTop,rightPane.scrollTop].join()";
    assert_eq!(page.evaluate(offsets).unwrap(), "70,20,320");
}

#[test]
fn a_reentrant_route_change_cancels_the_old_fragments_focus_and_scroll() {
    let mut page = load("/app");
    let script = "document.body.style.height='2500px';
        document.body.insertAdjacentHTML('beforeend',
            `<div id=old tabindex=-1 style='position:absolute;top:1200px'>old</div>`);
        onhashchange=e=>log.push(new URL(e.newURL).hash);
        onpopstate=()=>{
            history.pushState({route:'new'}, '', '#new');
            scrollTo(0,130);
        };
        location.hash='old'; 0";
    page.evaluate(script).unwrap();
    page.wait();
    let state = "[location.hash,history.state.route,scrollY,document.activeElement.id,...log].join()";
    assert_eq!(page.evaluate(state).unwrap(), "#new,new,130,,#old");
}

#[test]
fn a_form_restore_callback_can_take_over_the_discarded_pages_scroll_positions() {
    let url = with_form(
        "<style>body {height:2500px}</style>
         <section id=pane style='overflow:auto;height:100px'><div style='height:1500px'></div></section>
         <x-route id=d></x-route><script>
         customElements.define('x-route', class extends HTMLElement {
           static formAssociated = true;
           constructor() { super(); this.i=this.attachInternals() }
           formStateRestoreCallback(state, mode) {
             history.scrollRestoration='manual';
             scrollTo(0,65);
             log.push(state,mode);
           }
         });
         </script>",
    );
    let mut page = at(url.join("form").unwrap());
    page.evaluate("d.i.setFormValue('sent','draft'); pane.scrollTop=340; scrollTo(0,750)").unwrap();
    evict_and_return(&mut page, &url);
    let state = "[...log,history.scrollRestoration,scrollY,pane.scrollTop].join()";
    assert_eq!(page.evaluate(state).unwrap(), "draft,restore,manual,65,0");
}

#[test]
fn discarded_panels_do_not_restore_across_a_redirect() {
    let markup = "<style>body {height:2200px}</style>
        <section id=pane style='height:80px;overflow:auto'><div style='height:900px'></div></section>
        <input id=q><x-route id=d></x-route><script>
        customElements.define('x-route', class extends HTMLElement {
          static formAssociated = true;
          constructor() { super(); this.i=this.attachInternals() }
          formStateRestoreCallback(state) { log.push(state) }
        });
        </script>";
    let other = serve(move |path| html(path, markup));
    let mut first = true;
    let url = serve(move |path| {
        if path != "/list" {
            return html(path, "");
        }
        if std::mem::take(&mut first) {
            return response("200 OK\r\nCache-Control: no-store", path, markup);
        }
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {other}new\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
    });
    let mut page = at(url.join("list").unwrap());
    page.evaluate("pane.scrollTop=350; scrollTo(0,700); q.value='private'; d.i.setFormValue('private')")
        .unwrap();
    evict_and_return(&mut page, &url);
    let state = "[document.title,pane.scrollTop,scrollY,q.value,log.length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "/new,0,0,,0");
}

#[test]
fn back_to_a_redirected_article_carries_neither_scroll_nor_highlight_across_origins() {
    let content = "<div style='height:900px'></div>Destination";
    let other = serve(move |path| html(path, content));
    let mut first = true;
    let url = serve(move |path| {
        if path != "/article" {
            return html(path, "");
        }
        if std::mem::take(&mut first) {
            return response("200 OK\r\nCache-Control: no-store", path, content);
        }
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {other}new#:~:text=Destination\r\n\
            Content-Length: 0\r\nConnection: close\r\n\r\n"
        )
    });
    let mut page = at(url.join("article#:~:text=Destination").unwrap());
    assert!(article_rows(&mut page).contains(&true));
    evict_and_return(&mut page, &url);
    expect(&mut page, "[document.title,location.hash,scrollY].join()", "/new,,0");
    page.scroll_to(900.0);
    assert_eq!(article_rows(&mut page), [false; 5]);
}

fn evict_and_return(page: &mut Page, url: &Url) {
    for step in 0..11 {
        page.navigate(url.join(&format!("away{step}")).unwrap());
        page.wait();
    }
    for _ in 0..11 {
        page.go_back();
        page.wait();
    }
}

#[test]
fn cross_origin_replacement_gets_a_new_key_and_a_local_index() {
    let mut page = load("/start");
    let other = serve(|path| html(path, ""));
    let key = page.evaluate("navigation.currentEntry.key").unwrap();
    page.evaluate(&format!("location.replace('{other}next'); 0")).unwrap();
    expect(&mut page, "document.title", "/next");
    page.wait();
    assert_ne!(page.evaluate("navigation.currentEntry.key").unwrap(), key);
    let state = "[navigation.currentEntry.index,navigation.currentEntry.sameDocument,
                  navigation.activation.from===null,navigation.entries().length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "0,true,true,1");
}

#[test]
fn cached_child_loses_only_the_hash_branch_discarded_by_the_parent() {
    let site = serve(|path| html(path, ""));
    let mut page = at(site.join("/start").unwrap());
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "history.replaceState({n:1},'','#parent');
         navigation.updateCurrentEntry({state:{n:2}});
         const parentState = history.state, parentEntry = navigation.currentEntry;
         const w = frame.contentWindow, nav = w.navigation;
         w.location.hash = 'keep';
         nav.updateCurrentEntry({state:{n:3}});
         const kept = nav.currentEntry;
         w.location.hash = 'discard';
         w.location.hash = 'discard';
         const discarded = nav.currentEntry;
         discarded.ondispose = e => log.push('dispose',e.target===discarded,discarded.getState().n); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("[w.location.hash,nav.canGoForward].join()").unwrap(), "#keep,true");
    page.evaluate(
        "onpageshow = () => log.push('show',history.state===parentState,navigation.currentEntry===parentEntry,
             parentEntry.getState().n,nav.currentEntry===kept,kept.getState().n,nav.canGoForward,
             discarded.index); 0",
    )
    .unwrap();
    page.navigate(site.join("/away").unwrap());
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "show,true,true,2,true,3,false,-1,dispose,true,3");
    page.evaluate("w.location.hash='next'; w.location.hash='next'; 0").unwrap();
    page.wait();
    let state = "[nav.currentEntry.getState().n,nav.entries().length,nav.entries()[1]===kept,
                  discarded.index,log.filter(x=>x==='dispose').length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "3,3,true,-1,1");
}

#[test]
fn cached_page_restores_state_before_pageshow_and_keeps_disposed_entries() {
    let site = serve(|path| html(path, ""));
    let mut page = at(site.join("/start").unwrap());
    page.evaluate(
        "history.pushState({n:1},'','#first');
         navigation.updateCurrentEntry({state:{n:2}});
         const disposed = navigation.currentEntry;
         history.replaceState({n:3},'','#second');
         navigation.updateCurrentEntry({state:{n:4}});
         const live = navigation.currentEntry;
         onpageshow = e => log.push([e.persisted,history.state.n,live===navigation.currentEntry,
             live.getState().n,disposed.index,disposed.getState().n].join()); 0",
    )
    .unwrap();
    page.wait();
    for n in 0..3 {
        page.navigate(site.join(&format!("/away{n}")).unwrap());
        page.wait();
        page.go_back();
        page.wait();
    }
    assert_eq!(page.evaluate("log.join('|')").unwrap(), ["true,3,true,4,-1,2"; 3].join("|"));
}

#[test]
fn frames_of_a_cached_page_hear_that_it_left_and_came_back() {
    let site = serve(|path| {
        let frame = if path == "/start" { "<iframe id=f src=/inner></iframe>" } else { "" };
        html(path, frame)
    });
    let mut page = at(site.join("/start").unwrap());
    expect(&mut page, "f.contentDocument.title", "/inner");
    page.wait();
    page.evaluate(
        "for (const [name, w] of [['page', window], ['frame', f.contentWindow]])
             for (const kind of ['pageswap', 'pagehide', 'pageshow', 'pagereveal'])
                 w.addEventListener(kind, e => log.push([name, kind, e.persisted].join(' '))); 0",
    )
    .unwrap();
    page.navigate(site.join("/away").unwrap());
    page.wait();
    page.go_back();
    page.wait();
    expect(
        &mut page,
        "log.join()",
        "page pageswap ,page pagehide true,frame pagehide true,page pageshow true,frame pageshow true,\
         page pagereveal ,frame pagereveal ",
    );
}

fn static_history_site() -> Url {
    serve(|path| {
        let body = format!("<!doctype html><title>{path}</title><body>static");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    })
}

#[test]
fn hash_traversals_before_first_script_preserve_the_static_reload_activation() {
    let site = static_history_site();
    let mut page = at(site.join("/start").unwrap());
    page.evaluate(
        "history.replaceState({n:1},'','#first');
         navigation.updateCurrentEntry({state:{n:2}});
         location.hash = 'second';
         location.hash = 'last';
         navigation.updateCurrentEntry({state:{n:3}}); 0",
    )
    .unwrap();
    page.wait();
    page.reload();
    page.wait();
    for _ in 0..2 {
        page.go_back();
        page.wait();
    }
    let state = "[location.hash,history.state.n,navigation.currentEntry.getState().n,
                  navigation.activation.navigationType,navigation.activation.entry===navigation.entries()[2],
                  navigation.activation.entry.getState().n].join()";
    assert_eq!(page.evaluate(state).unwrap(), "#first,1,2,reload,true,3");
}

#[test]
fn first_script_after_cached_traversal_sees_the_restored_history() {
    let site = static_history_site();
    let mut page = at(site.join("/start").unwrap());
    page.navigate(site.join("/away").unwrap());
    page.wait();
    page.go_back();
    page.wait();
    let state = "[navigation.activation.navigationType,navigation.activation.from===navigation.entries()[1],
                  navigation.currentEntry.index,navigation.entries().length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "traverse,true,0,2");
}

#[test]
fn evicted_document_reconnects_its_entries_on_same_origin_traversal() {
    let url = serve(|path| html(path, ""));
    let mut page = at(url.clone());
    page.evaluate("history.pushState(1,'','#second'); navigation.updateCurrentEntry({state:2}); 0").unwrap();
    page.wait();
    evict_and_return(&mut page, &url);
    assert_eq!(page.evaluate("[history.state,navigation.currentEntry.getState()].join()").unwrap(), "1,2");
    let state = "navigation.entries().slice(0,3).map(e=>e.index+':'+e.sameDocument).join()";
    assert_eq!(page.evaluate(state).unwrap(), "0:true,1:true,2:false");
    page.evaluate("const second = navigation.currentEntry; history.back(); 0").unwrap();
    expect(&mut page, "navigation.currentEntry.index", "0");
    let retained = "[second.index,second.sameDocument,second===navigation.entries()[1]].join()";
    assert_eq!(page.evaluate(retained).unwrap(), "1,true,true");
    page.evaluate("history.pushState(2,'','#branch'); 0").unwrap();
    assert_eq!(page.evaluate(retained).unwrap(), "-1,true,false");
}

#[test]
fn redirected_evicted_entry_does_not_adopt_its_old_document_siblings() {
    let other = serve(|path| html(path, ""));
    let url = serve(move |path| match path {
        "/redirect" => format!(
            "HTTP/1.1 302 Found\r\nLocation: {other}new\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        _ => html(path, ""),
    });
    let mut page = at(url.join("original").unwrap());
    page.evaluate(
        "history.pushState('old','','/redirect');
         navigation.updateCurrentEntry({state:'old'}); 0",
    )
    .unwrap();
    page.wait();
    evict_and_return(&mut page, &url);
    let state = "[document.title,navigation.entries().length,navigation.currentEntry.index,
                  navigation.currentEntry.sameDocument,navigation.currentEntry.url===location.href,
                  navigation.currentEntry.getState()===undefined,history.state===null].join()";
    assert_eq!(page.evaluate(state).unwrap(), "/new,1,0,true,true,true,true");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("document.title").unwrap(), "/original");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate(state).unwrap(), "/new,1,0,true,true,true,true");
}

#[test]
fn nested_history_skips_manual_entries_and_replaced_nodes() {
    let mut page = with_panels();
    page.evaluate(
        "history.scrollRestoration='manual'; leftPane.scrollTop=100;
         history.pushState(1,'','/detail'); history.scrollRestoration='auto';
         leftPane.scrollTop=400; rightPane.scrollTop=250",
    )
    .unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("leftPane.scrollTop").unwrap(), "400");
    page.evaluate(
        "leftPane.scrollTop=75;
         rightPane.replaceWith(rightPane.cloneNode(true));
         document.getElementById('rightPane').scrollTop=30",
    )
    .unwrap();
    page.go_forward();
    page.wait();
    let positions = "[leftPane.scrollTop,document.getElementById('rightPane').scrollTop].join()";
    assert_eq!(page.evaluate(positions).unwrap(), "400,30");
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
fn fragment_commits_fire_popstate_synchronously_and_hashchange_later() {
    let mut page = load("/app");
    let script = "onpopstate = e => log.push('pop' + location.hash + ':' +
            (e.isTrusted && e.state === null && history.state === null));
        onhashchange = e => log.push(new URL(e.oldURL).hash + '>' + new URL(e.newURL).hash);
        history.replaceState({route:1}, '');
        location.hash = '#one';
        location.hash = '#two';
        location.hash = '#two';
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "pop#one:true,pop#two:true");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "pop#one:true,pop#two:true,>#one,#one>#two");
}

#[test]
fn entries_that_come_while_the_history_waits_leave_nothing_ahead_but_what_is_behind() {
    for (steps, expected) in [
        ("history.forward(); location.hash = 'new'", "#new:3,#new"),
        ("history.forward(); history.pushState(null, '', '#new')", "#new:3"),
        ("history.back(); location.hash = 'new'", "#0:3,#new,#0"),
        ("history.back(); location.hash = 'new'; location.hash = 'newer'", "#0:4,#new,#newer,#0"),
        ("history.go(-9); history.go(9); history.back(); location.hash = 'new'", "#0:3,#new,#0"),
        ("history.forward(); history.replaceState(null, '', '#new')", "#2:3,#2"),
    ] {
        let mut page = load("/app");
        page.evaluate("history.replaceState(null, '', '#0'); location.hash = '1'; location.hash = '2'; 0")
            .unwrap();
        page.wait();
        page.go_back();
        expect(&mut page, "location.hash", "#1");
        page.wait();
        page.evaluate(&format!("onpopstate = () => log.push(location.hash); {steps}; 0")).unwrap();
        page.wait();
        let state = "[`${location.hash}:${history.length}`, ...log].join()";
        assert_eq!(page.evaluate(state).unwrap(), expected, "{steps}");
    }
}

#[test]
fn links_outside_of_the_page_are_followed_but_not_those_of_documents_that_are_gone() {
    let mut page = load("/app");
    page.evaluate(
        "const click = (name, href, owner = document) => {
             const link = owner.createElementNS('http://www.w3.org/1999/xhtml', name);
             link.href = href; link.click();
         };
         const frame = document.createElement('iframe'); frame.src = '/first';
         document.body.append(frame); 0",
    )
    .unwrap();
    assert_eq!(page.evaluate("click('a', '#link'); location.hash").unwrap(), "#link");
    assert_eq!(page.evaluate("click('area', '#area'); location.hash").unwrap(), "#link");
    let other = "click('a', '#other', document.implementation.createHTMLDocument()); location.hash";
    assert_eq!(page.evaluate(other).unwrap(), "#link");

    expect(&mut page, "frame.contentDocument.title", "/first");
    page.evaluate("const old = frame.contentDocument; frame.contentWindow.location = '/second'; 0").unwrap();
    expect(&mut page, "frame.contentDocument.title", "/second");
    page.evaluate("click('a', '/third', old); 0").unwrap();
    page.run_until(Duration::from_millis(200), &mut |_| false);
    assert_eq!(page.evaluate("frame.contentDocument.title + location.pathname").unwrap(), "/second/app");
    page.evaluate("click('a', '/third', frame.contentDocument); 0").unwrap();
    expect(&mut page, "frame.contentDocument.title", "/third");
}

#[test]
fn clicking_the_same_fragment_replaces_and_fires_only_popstate() {
    let mut page = load("/app");
    let script = "const link = document.createElement('a');
        link.href = '#foo'; link.textContent = 'foo'; document.body.append(link);
        onpopstate = () => log.push('pop');
        onhashchange = e => log.push(new URL(e.newURL).hash);
        link.click();
        const count = history.length;
        link.click();
        log.push(count === history.length);
        location.hash = '#bar';
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "pop,pop,true,pop");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "pop,pop,true,pop,#foo,#bar");
}

#[test]
fn popstate_handlers_can_rewrite_state_without_changing_the_pending_hashchange() {
    let mut page = load("/app");
    let script = "onhashchange = e => log.push(new URL(e.oldURL).hash + '>' + new URL(e.newURL).hash);
        onpopstate = e => {
            log.push('pop' + location.hash);
            if (location.hash === '#one') location.hash = '#two';
            else {
                history.pushState({route:3}, '', '#three');
                history.replaceState({route:4}, '', '#four');
                log.push(e.state === null, history.state.route);
            }
        };
        location.hash = '#one';
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "pop#one,pop#two,true,4");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "pop#one,pop#two,true,4,#one>#two,>#one");
}

#[test]
fn traversal_uses_the_native_history_state_even_when_the_getter_is_shadowed() {
    let mut page = load("/app");
    page.evaluate(
        "const source = {route:1};
         history.replaceState(source, '', '#one');
         const first = history.state;
         history.pushState({route:2}, '', '#two');
         Object.defineProperty(history, 'state', {configurable:true, get(){log.push('getter'); return 0}});
         onpopstate = e => {
             delete history.state;
             log.push(e.state.route, e.state === history.state, e.state !== first, first !== source);
         };
         onhashchange = () => log.push('hash'); 0",
    )
    .unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "1,true,true,true,hash");
}

#[test]
fn traversal_uses_internal_state_even_when_history_state_is_shadowed() {
    let mut page = load("/state");
    page.evaluate(
        "const shared = {n:1}, source = {a:shared, b:shared};
         source.self = source;
         history.replaceState(source, '', '#one');
         const first = history.state;
         first.a.n = 9;
         history.pushState({n:2}, '', '#two');
         let reads = 0, restored;
         Object.defineProperty(history, 'state', {configurable:true, get(){
             reads++; throw Error('public getter');
         }});
         onpopstate = e => {
             delete history.state;
             restored = e;
             log.push(reads, e.state === history.state, e.state !== first, e.state !== source,
                      e.state.self === e.state, e.state.a === e.state.b, e.state.a.n);
             e.state.a.n = 5;
             log.push(history.state.b.n);
         }; 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    expect(&mut page, "log.join()", "0,true,true,true,true,true,1,5");
    page.evaluate("onpopstate=null; history.replaceState(restored.state, '', '#edited'); 0").unwrap();
    let state = "history.state !== restored.state && history.state.a !== restored.state.a";
    assert_eq!(page.evaluate(state).unwrap(), "true");
    page.evaluate("restored.state.a.n=8; 0").unwrap();
    assert_eq!(page.evaluate("history.state.b.n").unwrap(), "5");
}

#[test]
fn nested_replacement_does_not_retarget_an_event_already_in_dispatch() {
    let mut page = load("/state");
    page.evaluate(
        "history.replaceState({n:1}, '', '#one');
         history.pushState({n:2}, '', '#two');
         let seen;
         navigation.oncurrententrychange = e => {
             if (e.navigationType === 'traverse') seen = history.state;
         };
         onpopstate = e => {
             log.push(e.state === seen, e.state === history.state);
             history.replaceState({n:3}, '', '#three');
             log.push(e.state === seen, e.state.n, history.state.n);
         };
         addEventListener('popstate', e => log.push(e.state === seen, e.state !== history.state)); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    expect(&mut page, "log.join()", "true,true,true,1,3,true,true");
    assert_eq!(page.evaluate("[location.hash,history.length].join()").unwrap(), "#three,2");
}

#[test]
fn link_at_and_anchor_click_agree_when_csp_blocks_the_first_base() {
    let site = serve(|path| {
        html(
            path,
            "<base href='https://other.invalid/'><base href='/allowed/'>
                    <a style='display:block;width:100px;height:60px' href='next'>go</a>",
        )
        .replace("Content-Type:", "Content-Security-Policy: base-uri 'self'\r\nContent-Type:")
    });
    let mut page = at(site.join("/dir/start").unwrap());
    let fallback = site.join("/dir/next").unwrap();
    let allowed = site.join("/allowed/next").unwrap();
    assert_eq!(page.link_at(20.0, 20.0), Some(fallback.clone()));
    page.evaluate(
        "navigation.onnavigate = e => { log.push(e.destination.url); e.preventDefault() };
         const a = document.querySelector('a');
         a.click();
         document.querySelector('base').remove();
         a.click(); 0",
    )
    .unwrap();
    assert_eq!(page.link_at(20.0, 20.0), Some(allowed.clone()));
    assert_eq!(page.evaluate("log.join()").unwrap(), format!("{fallback},{allowed}"));
}

#[test]
fn navigation_uses_the_document_encoding_only_for_the_base_query() {
    let site = serve(|path| {
        html(path, "<base href='/dir/?q=&#233;'>").replace("text/html", "text/html; charset=windows-1252")
    });
    let mut page = at(site.join("/start").unwrap());
    page.evaluate(
        "navigation.onnavigate = e => {
             log.push(e.destination.url.slice(location.origin.length), e.destination.sameDocument);
             e.preventDefault();
         };
         navigation.navigate('#é').finished.catch(()=>{});
         navigation.navigate('?q=é#%23').finished.catch(()=>{}); 0",
    )
    .unwrap();
    assert_eq!(page.evaluate("log.join()").unwrap(), "/dir/?q=%E9#%C3%A9,false,/dir/?q=%C3%A9#%23,false");
}

#[test]
fn intercepted_fragments_separate_destination_state_from_api_method_state() {
    let mut page = load("/state");
    page.evaluate(
        "history.replaceState({n:1}, '');
         const live = history.state;
         live.n = 7;
         navigation.updateCurrentEntry({state:{n:2}});
         navigation.onnavigate = e => {
             log.push(e.destination.getState().n);
             e.intercept({precommitHandler(controller) {
                 controller.redirect('#end', {state:{n:3}});
                 log.push(e.destination.getState().n);
             }, handler() {
                 log.push(navigation.currentEntry.getState() === undefined, history.state === live);
             }});
         };
         location.hash = 'start'; 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "2,3,true,true");
    page.evaluate(
        "navigation.onnavigate = e => e.intercept();
         navigation.navigate('#api', {history:'replace', state:null}).finished.then(entry => {
             log.push(entry.getState() === null, history.state === live, history.state.n);
             return navigation.navigate('#next').finished;
         }).then(entry => log.push(entry.getState() === undefined, history.state === live)); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "2,3,true,true,true,true,7,true,true");
}

#[test]
fn cached_intercepted_entry_keeps_live_classic_state_and_independent_snapshots() {
    let site = serve(|path| html(path, ""));
    let mut page = at(site.join("/start").unwrap());
    page.evaluate(
        "const shared = {n:1}, input = {a:shared,b:shared};
         history.replaceState(input,'');
         const live = history.state;
         live.a.n = 7;
         navigation.onnavigate = e => e.intercept();
         navigation.navigate('#next', {state:input}).finished.then(entry => {
             navigation.onnavigate = null;
             shared.n = 8;
             entry.getState().a.n = 9;
             onpageshow = e => {
                 const copy = navigation.currentEntry.getState();
                 log.push(e.persisted, history.state === live, history.state.b.n,
                          copy.a === copy.b, copy.a.n, copy.a !== entry.getState().a);
             };
         }); 0",
    )
    .unwrap();
    page.wait();
    page.navigate(site.join("/away").unwrap());
    page.wait();
    page.go_back();
    expect(&mut page, "log.join()", "true,true,7,true,1,true");
    page.go_back();
    let restored = "[history.state!==live,history.state.a===history.state.b,history.state.b.n].join()";
    expect(&mut page, restored, "true,true,1");
}

#[test]
fn intercepted_url_changes_keep_live_state_but_traversal_restores_the_snapshot() {
    let mut page = load("/state");
    page.evaluate(
        "history.replaceState({n:1}, '', '/state');
         const live = history.state;
         live.n = 7;
         navigation.onnavigate = e => e.intercept({handler:()=>log.push(history.state === live)});
         navigation.navigate('/other').finished.then(()=>log.push(history.state.n)); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "true,7");
    page.evaluate(
        "navigation.onnavigate=null;
         onpopstate=e=>log.push(e.state===history.state,e.state!==live,e.state.n); 0",
    )
    .unwrap();
    page.go_back();
    expect(&mut page, "log.join()", "true,7,true,true,1");
    page.go_forward();
    expect(&mut page, "log.join()", "true,7,true,true,1,true,true,1");
}

#[test]
fn rejected_replacements_leave_live_state_and_history_intact() {
    let mut page = load("/state");
    let script = "
        history.replaceState({n:1}, '');
        const live = history.state;
        for (const [data,url] of [[{n:2},'https://example.invalid/'],[()=>{},'#bad']]) {
            try { history.replaceState(data,'',url) } catch (e) { log.push(e.name) }
            log.push(history.state === live);
        }
        [log.join(),location.pathname,history.length].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "SecurityError,true,DataCloneError,true|/state|1");
}

#[test]
fn navigation_snapshots_are_separate_from_classic_history_across_traversal() {
    let mut page = load("/one");
    page.evaluate(
        "const first = navigation.currentEntry;
         navigation.updateCurrentEntry({state:{n:1}});
         first.getState().n = 99;
         history.pushState({n:2}, '', '/two');
         const second = navigation.currentEntry;
         log.push(second.getState() === undefined, history.state.n);
         navigation.updateCurrentEntry({state:{n:3}});
         try { navigation.updateCurrentEntry({state:()=>{}}) } catch (e) { log.push(e.name) }
         history.replaceState({n:4}, '', '/edited');
         log.push(second.getState().n, navigation.currentEntry.getState() === undefined);
         navigation.updateCurrentEntry({state:{n:5}});
         navigation.onnavigate = e => log.push(e.destination.getState().n);
         onpopstate = () => log.push(navigation.currentEntry.getState().n); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,2,DataCloneError,3,true");
    page.go_back();
    page.wait();
    let restored = "navigation.currentEntry === first && history.state === null";
    assert_eq!(page.evaluate(restored).unwrap(), "true");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,2,DataCloneError,3,true,1,1,5,5");
    assert_eq!(page.evaluate("history.state.n").unwrap(), "4");
}

#[test]
fn a_branch_created_during_back_keeps_navigation_state_on_the_traversed_entry() {
    let mut page = load("/one");
    page.evaluate(
        "history.replaceState({n:1}, '', '#one');
         navigation.updateCurrentEntry({state:{n:10}});
         const first = navigation.currentEntry;
         history.pushState({n:2}, '', '#two');
         navigation.updateCurrentEntry({state:{n:20}});
         const discarded = navigation.currentEntry;
         onpopstate = e => {
             onpopstate = null;
             log.push(e.state === history.state, navigation.currentEntry === first);
             navigation.updateCurrentEntry({state:{
                 get n() {
                     history.pushState({n:3}, '', '#branch');
                     history.replaceState({n:4}, '', '#edited');
                     return 11;
                 }
             }});
             log.push(e.state.n, first.getState().n, discarded.index, discarded.getState().n);
         };
         onhashchange = e => log.push(new URL(e.oldURL).hash, new URL(e.newURL).hash); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,true,1,11,-1,20,#two,#one");
    let state = "[location.hash,history.state.n,navigation.currentEntry.getState()?.n,history.length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "#edited,4,,2");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate(state).unwrap(), "#one,1,11,2");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate(state).unwrap(), "#edited,4,,2");
}

#[test]
fn removing_a_frame_during_state_serialization_stops_change_dispatch() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "navigation.updateCurrentEntry({state:'parent'});
         const nav = frame.contentWindow.navigation;
         nav.oncurrententrychange = () => log.push('stale');
         nav.updateCurrentEntry({state:{get n() { frame.remove(); return 1 }}});
         log.push(frame.isConnected, navigation.currentEntry.getState()); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "false,parent");
}

#[test]
fn navigation_update_targets_the_entry_selected_before_serialization() {
    let mut page = load("/one");
    page.evaluate(
        "const original = navigation.currentEntry;
         navigation.updateCurrentEntry({state:{
             get n() { history.pushState(2,'','/two'); return 1 }
         }}); 0",
    )
    .unwrap();
    page.wait();
    let untouched = "navigation.currentEntry.getState() === undefined && history.state === 2";
    assert_eq!(page.evaluate(untouched).unwrap(), "true");
    assert_eq!(page.evaluate("original.getState().n").unwrap(), "1");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("navigation.currentEntry.getState().n").unwrap(), "1");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate(untouched).unwrap(), "true");
}

#[test]
fn intercepted_reload_finishes_focus_and_scroll_independently() {
    let url = serve(|path| html(path, "<button id=source>Start</button><div style='height:3000px'></div>"));
    for (options, expected) in [
        ("", "viewport:0"),
        ("focusReset:'manual',", "source:0"),
        ("scroll:'manual',", "viewport:650"),
        ("focusReset:'manual',scroll:'manual',", "source:650"),
    ] {
        let mut page = at(url.clone());
        page.evaluate(&format!(
            "document.body.id='viewport'; source.focus(); scrollTo(0,650);
             const snapshot=()=>document.activeElement.id+':'+scrollY;
             let release;
             navigation.onnavigate=e=>e.intercept({{{options}handler:()=>new Promise(r=>release=r)}});
             navigation.onnavigatesuccess=()=>log.push(snapshot());
             navigation.reload().finished.then(()=>log.push(snapshot())); 0"
        ))
        .unwrap();
        page.wait();
        assert_eq!(page.evaluate("snapshot()").unwrap(), "source:650", "{options}");
        page.evaluate("release(); 0").unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), format!("{expected},{expected}"), "{options}");
    }
}

#[test]
fn canceled_reload_cannot_reset_focus_or_scroll_after_a_manual_navigation() {
    let url = serve(|path| html(path, "<button id=source>Start</button><div style='height:3000px'></div>"));
    let mut page = at(url);
    page.evaluate(
        "source.focus(); scrollTo(0,650);
         let release;
         navigation.onnavigate=e=>e.intercept({handler:()=>new Promise(r=>release=r)});
         navigation.reload().finished.catch(e=>log.push(e.name)); 0",
    )
    .unwrap();
    page.wait();
    page.evaluate(
        "navigation.onnavigate=e=>e.intercept({focusReset:'manual',scroll:'manual'});
         navigation.onnavigatesuccess=()=>log.push(location.hash);
         navigation.navigate('#new').finished.then(()=>release()); 0",
    )
    .unwrap();
    page.wait();
    let state = "[document.activeElement.id,scrollY,log.join()].join()";
    assert_eq!(page.evaluate(state).unwrap(), "source,650,AbortError,#new");
}

#[test]
fn intercepted_focus_reset_waits_for_handlers_and_respects_their_focus_changes() {
    for (option, action, expected) in [
        ("", "", "destination"),
        ("focusReset:'after-transition',", "", "destination"),
        ("focusReset:'manual',", "", "source"),
        ("focusReset:'after-transition',", "chosen.focus()", "chosen"),
        ("", "source.blur()", "viewport"),
        ("", "chosen.focus(); source.focus()", "source"),
        ("", "blocked.focus()", "destination"),
    ] {
        let mut page = load("/focus");
        let script = format!(
            "document.body.id = 'viewport';
             document.body.innerHTML = `<button id=source>Start</button><button id=chosen>Chosen</button>
                 <button id=blocked inert>Blocked</button><button id=destination>Destination</button>`;
             source.focus();
             destination.setAttribute('autofocus','');
             let release;
             navigation.onnavigate = e => e.intercept({{{option} scroll:'manual',
                 handler:async () => {{ await new Promise(r => release = r); {action} }}
             }});
             navigation.onnavigatesuccess = () => log.push(document.activeElement.id);
             navigation.navigate('#route').finished.then(() => log.push(document.activeElement.id)); 0"
        );
        page.evaluate(&script).unwrap();
        page.wait();
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "source");
        page.evaluate("release(); 0").unwrap();
        page.wait();
        let actual = page.evaluate("log.join()").unwrap();
        assert_eq!(actual, format!("{expected},{expected}"), "{option}{action}");
    }
}

#[test]
fn a_rejected_committed_handler_resets_focus_to_the_root_without_a_body() {
    let mut page = load("/focus");
    page.evaluate(
        "const root = document.documentElement;
         root.tabIndex = -1;
         root.style.height = '100px';
         root.onfocus = () => log.push('root');
         navigation.onnavigate = e => e.intercept({handler() {
             document.body.remove();
             throw new Error('failed');
         }});
         navigation.onnavigateerror = () => log.push('error');
         navigation.navigate('#route').finished.catch(() => log.push('rejected')); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "root,error,rejected");
}

#[test]
fn viewport_focus_reset_restarts_tab_order_while_manual_keeps_the_old_position() {
    use spook_engine::Key;

    for (mode, expected) in [("after-transition", "first"), ("manual", "last")] {
        let mut page = load("/focus");
        let script = format!(
            "document.body.innerHTML = `<button id=first>First</button>
                <button id=middle>Middle</button><button id=last>Last</button>`;
             middle.focus();
             navigation.onnavigate = e => e.intercept({{focusReset:'{mode}'}});
             navigation.navigate('#route'); 0"
        );
        page.evaluate(&script).unwrap();
        page.wait();
        let tab = Key { key: "Tab".into(), ..Key::default() };
        page.key_pressed(&tab);
        page.key_released(&tab);
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), expected);
    }
}

#[test]
fn navigation_focus_reset_cannot_blur_a_modal_or_focus_inert_content() {
    let mut page = load("/focus");
    page.evaluate(
        "document.body.innerHTML = `<button id=outside>Outside</button>
             <dialog id=modal><button id=inside>Inside</button></dialog>`;
         modal.showModal();
         outside.setAttribute('autofocus','');
         inside.onblur = () => log.push('blur');
         navigation.onnavigate = e => e.intercept({focusReset:'after-transition'});
         navigation.navigate('#route'); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("[document.activeElement.id,log.length].join()").unwrap(), "inside,0");
}

#[test]
fn interrupted_focus_resets_cannot_override_a_newer_route() {
    for interrupt in ["handler", "blur"] {
        let mut page = load("/focus");
        let script = format!(
            "document.body.innerHTML = `<button id=source>Start</button>
                <button id=stale>Stale</button><button id=chosen>Chosen</button>`;
             source.focus();
             stale.setAttribute('autofocus','');
             stale.onfocus = () => log.push('stale');
             let release;
             navigation.onnavigate = e => {{
                 if (new URL(e.destination.url).hash === '#old')
                     e.intercept({{handler:() => new Promise(r => release = r)}});
                 else e.intercept({{focusReset:'manual'}});
             }};
             const old = navigation.navigate('#old');
             old.finished.catch(e => log.push(e.name));
             if ('{interrupt}' === 'handler') {{
                 navigation.navigate('#new'); chosen.focus();
             }} else {{
                 source.onblur = () => navigation.navigate('#new');
             }}
             release(); 0"
        );
        page.evaluate(&script).unwrap();
        page.wait();
        let state = "[location.hash,document.activeElement.id,log.join()].join()";
        let expected = if interrupt == "handler" { "#new,chosen,AbortError" } else { "#new,," };
        assert_eq!(page.evaluate(state).unwrap(), expected);
    }
}

#[test]
fn an_intercepted_cross_origin_frame_navigation_does_not_steal_the_parents_focus() {
    let other = serve(|path| {
        html(
            path,
            "<button id=target>Target</button><script>
             onload = () => {
                 target.setAttribute('autofocus','');
                 navigation.onnavigate = e => e.intercept();
                 navigation.navigate('#route').finished.then(() => parent.postMessage('done','*'));
             };
             </script>",
        )
    });
    let mut page = load("/parent");
    let script = format!(
        "document.body.innerHTML = '<button id=parentButton>Parent</button>';
         parentButton.focus();
         onmessage = e => log.push(e.data);
         const frame = document.createElement('iframe');
         frame.src = '{other}'; document.body.append(frame); 0"
    );
    page.evaluate(&script).unwrap();
    expect(&mut page, "log.join()", "done");
    page.wait();
    let state = "frame.contentDocument === null && document.activeElement === parentButton";
    assert_eq!(page.evaluate(state).unwrap(), "true");
}

#[test]
fn navigation_finished_reactions_bracket_the_completion_listeners_microtask() {
    for fail in [false, true] {
        let mut page = load("/start");
        page.evaluate(if fail { "const fail = true" } else { "const fail = false" }).unwrap();
        page.evaluate(
            "const reason = new Error('handler failed');
             navigation.onnavigate = e => e.intercept({handler() { if (fail) throw reason }});
             const result = navigation.navigate('#next');
             const transition = navigation.transition;
             const entry = navigation.currentEntry;
             navigation.onnavigatesuccess = navigation.onnavigateerror = e => {
                 log.push(e.type, navigation.transition === transition);
                 queueMicrotask(() => log.push('listener'));
             };
             result.finished.then(v => log.push('method', v === entry),
                                  e => log.push('method', e === reason));
             transition.finished.then(v => log.push('transition', v === undefined),
                                      e => log.push('transition', e === reason)); 0",
        )
        .unwrap();
        page.wait();
        let event = if fail { "navigateerror" } else { "navigatesuccess" };
        let expected = format!("{event},true,method,true,listener,transition,true");
        assert_eq!(page.evaluate("log.join()").unwrap(), expected);
        assert_eq!(page.evaluate("navigation.transition === null").unwrap(), "true");
    }
}

#[test]
fn window_stop_during_precommit_distinguishes_back_from_an_intercepted_fragment() {
    for back in [true, false] {
        let mut page = load("/start");
        for hash in ["#1", "#2"] {
            page.evaluate(&format!("navigation.navigate('{hash}'); 0")).unwrap();
            page.wait();
        }
        page.evaluate(
            "const start = navigation.currentEntry, outcomes = [];
             let release, signal;
             navigation.onnavigate = e => {
                 signal = e.signal;
                 e.intercept({
                     precommitHandler:()=>new Promise(r=>release=r),
                     handler:()=>log.push('handler')
                 });
             };
             navigation.onnavigateerror = e => log.push(e.error===signal.reason,e.error.name);
             navigation.onnavigatesuccess = () => log.push('success'); 0",
        )
        .unwrap();
        let action = if back { "navigation.back()" } else { "navigation.navigate('#3')" };
        page.evaluate(&format!("const result = {action}; 0")).unwrap();
        page.wait();
        // Stop in a separate task, after dispatch but before precommit settles.
        page.evaluate(
            "const pending = navigation.transition;
             for (const pair of [result,pending]) {
                 for (const p of [pair.committed,pair.finished]) {
                     p.then(()=>outcomes.push('ok'),e=>outcomes.push(e===signal.reason));
                 }
             }
             window.stop(); 0",
        )
        .unwrap();
        page.wait();
        let state = "[location.hash,navigation.currentEntry===start,signal.aborted,
                      navigation.transition===pending,outcomes.length].join()";
        let expected = if back { "#2,true,false,true,0" } else { "#2,true,true,false,4" };
        assert_eq!(page.evaluate(state).unwrap(), expected);
        page.evaluate("release(); 0").unwrap();
        page.wait();
        let state = "[location.hash,navigation.currentEntry.index-start.index,navigation.transition===null,
                      signal.aborted,log.join(),outcomes.join()].join()";
        let expected = if back {
            "#1,-1,true,false,handler,success,ok,ok,ok,ok"
        } else {
            "#2,0,true,true,true,AbortError,true,true,true,true"
        };
        assert_eq!(page.evaluate(state).unwrap(), expected);
    }
}

#[test]
fn window_stop_does_not_cancel_an_intercepted_history_traversal() {
    let mut page = load("/start");
    page.evaluate("history.pushState(1,'','#later'); 0").unwrap();
    page.wait();
    page.evaluate(
        "let event, release;
         navigation.onnavigateerror = () => log.push('error');
         navigation.onnavigate = e => {
             event = e;
             e.intercept({handler:()=>new Promise(r=>release=r)});
             window.stop();
             log.push(e.defaultPrevented,e.signal.aborted);
         };
         navigation.back().finished.then(()=>log.push('finished')); 0",
    )
    .unwrap();
    page.wait();
    page.evaluate("window.stop(); log.push(event.signal.aborted); release(); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "false,false,false,finished");
    assert_eq!(page.evaluate("navigation.currentEntry.index").unwrap(), "0");
}

#[test]
fn window_stop_aborts_reentrant_interceptions_with_their_own_reasons() {
    let mut page = load("/start");
    page.evaluate(
        "const events = [], errors = [], late = [], checks = [];
         function start(hash) {
             const result = navigation.navigate(hash);
             const e = events.at(-1);
             result.finished.catch(reason => checks.push(reason === e.signal.reason));
             navigation.transition.finished.catch(reason => checks.push(reason === e.signal.reason));
         }
         navigation.onnavigate = e => {
             events.push(e);
             e.intercept({handler:()=>new Promise(r=>late.push(r))});
             if (events.length === 1) e.signal.onabort = () => start('#from-abort');
         };
         navigation.onnavigateerror = e => {
             errors.push(e.error);
             if (errors.length === 2) start('#from-error');
         };
         navigation.onnavigatesuccess = () => log.push('unexpected');
         start('#first'); window.stop();
         late.forEach(r=>r()); 0",
    )
    .unwrap();
    page.wait();
    let state = "events.length === 3 && new Set(errors).size === 3 &&
        events.every((e,i)=>!e.defaultPrevented && e.signal.reason === errors[i]) &&
        checks.length === 6 && checks.every(Boolean) && !log.length && navigation.transition === null";
    assert_eq!(page.evaluate(state).unwrap(), "true");
}

#[test]
fn supersession_aborts_reentrant_transitions_with_distinct_reasons() {
    let mut page = load("/start");
    page.evaluate(
        "let release, winner;
         const signals = [], errors = [], late = [], checks = [];
         navigation.onnavigateerror = e => errors.push(e.error);
         function watch(result) {
             const signal = signals.at(-1), entry = navigation.currentEntry;
             result.committed.then(v => checks.push(v === entry));
             result.finished.catch(e => checks.push(e === signal.reason));
             navigation.transition.finished.catch(e => checks.push(e === signal.reason));
         }
         navigation.onnavigate = e => {
             const hash = new URL(e.destination.url).hash;
             signals.push(e.signal);
             e.signal.onabort = () => {
                 log.push(hash,e.signal.reason.name);
                 if (hash === '#one') watch(navigation.navigate('#nested'));
             };
             e.intercept({handler:() => new Promise(resolve => {
                 if (hash === '#winner') release = resolve; else late.push(resolve);
             })});
         };
         watch(navigation.navigate('#one'));
         const next = navigation.navigate('#winner');
         winner = navigation.transition;
         next.finished.then(v => log.push('won',v === navigation.currentEntry));
         winner.finished.then(() => log.push('complete'));
         late.forEach(resolve => resolve()); 0",
    )
    .unwrap();
    page.wait();
    let state = "[location.hash,navigation.transition === winner,signals[2].aborted,log.join()].join()";
    assert_eq!(page.evaluate(state).unwrap(), "#winner,true,false,#one,AbortError,#nested,AbortError");
    let reasons = "errors.length === 2 && errors[0] !== errors[1] &&
        errors.every((e,i) => e === signals[i].reason) && checks.length === 6 && checks.every(Boolean)";
    assert_eq!(page.evaluate(reasons).unwrap(), "true");
    page.evaluate("release(); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.slice(-3).join()").unwrap(), "won,true,complete");
    assert_eq!(page.evaluate("navigation.transition === null").unwrap(), "true");
}

#[test]
fn a_canceled_request_follows_supersession_even_when_navigateerror_starts_a_precommit() {
    let mut page = load("/start");
    page.evaluate(
        "const signals = [], reasons = [], checks = [];
         navigation.onnavigate = e => {
             signals.push(e.signal);
             const hash = new URL(e.destination.url).hash;
             if (hash === '#cancel') e.preventDefault();
             else e.intercept({precommitHandler:() => new Promise(() => {})});
         };
         function start(hash) {
             const result = navigation.navigate(hash);
             const signal = signals.at(-1);
             for (const p of [result.committed,result.finished])
                 p.catch(error => checks.push(error === signal.reason));
         }
         navigation.onnavigateerror = e => {
             reasons.push(e.error);
             if (reasons.length === 1) start('#nested');
         };
         start('#pending');
         start('#cancel'); 0",
    )
    .unwrap();
    page.wait();
    let state = "signals.length === 3 && new Set(reasons).size === 3 &&
        signals.every((s,i) => s.reason === reasons[i] && s.reason.name === 'AbortError') &&
        checks.length === 6 && checks.every(Boolean) && navigation.transition === null &&
        location.hash === ''";
    assert_eq!(page.evaluate(state).unwrap(), "true");
}

#[test]
fn canceling_a_navigate_event_aborts_only_that_event_and_preserves_its_reason() {
    let mut page = load("/start");
    page.evaluate(
        "let canceled, replacement, release, reason;
         navigation.onnavigate = e => {
             if (!canceled) {
                 canceled = e.signal;
                 canceled.onabort = () => {
                     reason = canceled.reason;
                     log.push('abort',reason instanceof DOMException,reason.name);
                     navigation.navigate('#replacement').finished.then(() => log.push('finished'));
                 };
                 e.preventDefault();
                 log.push(canceled.aborted);
             } else {
                 replacement = e.signal;
                 e.intercept({handler:() => new Promise(r => release = r)});
             }
         };
         navigation.onnavigateerror = e => log.push('error',e.error === reason);
         const result = navigation.navigate('#cancel');
         result.committed.catch(e => log.push(e === reason));
         result.finished.catch(e => log.push(e === reason));
         try { canceled.throwIfAborted() } catch (e) { log.push(e === reason) } 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "false,abort,true,AbortError,error,true,true,true,true");
    page.evaluate("release(); 0").unwrap();
    page.wait();
    let state = "[location.hash,replacement.aborted,replacement.reason === undefined,log.at(-1)].join()";
    assert_eq!(page.evaluate(state).unwrap(), "#replacement,false,true,finished");
}

#[test]
fn success_listener_starting_a_plain_fragment_does_not_inherit_a_transition() {
    let mut page = load("/start");
    page.evaluate(
        "navigation.onnavigate = e => e.intercept();
         navigation.onnavigatesuccess = () => {
             navigation.onnavigatesuccess = null;
             navigation.onnavigate = null;
             const next = navigation.navigate('#plain');
             log.push(navigation.transition === null);
             next.finished.then(v => log.push(v === navigation.currentEntry));
         };
         const result = navigation.navigate('#intercepted');
         const first = navigation.currentEntry;
         result.finished.then(v => log.push(v === first));
         navigation.transition.finished.then(() => log.push('done')); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,true,done,true");
}

#[test]
fn canceling_a_foreign_destination_uses_the_initiating_frames_abort_reason() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const child = frame.contentWindow;
         let signal;
         navigation.onnavigateerror = () => log.push('parent');
         child.navigation.onnavigate = e => {
             e.preventDefault();
             signal = e.signal;
             log.push(e.canIntercept);
         };
         child.navigation.onnavigateerror = e => log.push(e.error === signal.reason);
         const canceled = child.navigation.navigate('https://other.example/away');
         log.push(signal.reason instanceof child.DOMException, signal.reason.name);
         canceled.committed.catch(e => log.push(e === signal.reason));
         canceled.finished.catch(e => log.push(e === signal.reason)); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "false,true,true,AbortError,true,true");
    assert_eq!(page.evaluate("child.location.pathname").unwrap(), "/child");
}

#[test]
fn detached_navigation_checks_urls_then_serialization_before_activity() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const nav = frame.contentWindow.navigation;
         nav.onnavigate = navigation.onnavigate = () => log.push('unexpected');
         const removing = {get value() {frame.remove(); return 1}};
         const bad = {get value() {log.push('clone'); return ()=>0}};
         const results = [
             nav.reload({state:removing}),
             nav.navigate('http://[',{state:bad}),
             nav.navigate('#next',{state:bad}),
             nav.reload({state:bad}),
             nav.navigate('#next')
         ];
         for (const result of results) {
             let reason;
             result.committed.catch(e => reason=e);
             result.finished.catch(e => log.push(e===reason && e.name));
         } 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "clone,clone,InvalidStateError,SyntaxError,DataCloneError,DataCloneError,InvalidStateError"
    );
}

#[test]
fn a_foreign_destination_cannot_create_a_transition() {
    let mut page = load("/start");
    page.evaluate(
        "navigation.onnavigate = e => {
             log.push(e.canIntercept,navigation.transition === null);
             try { e.intercept() } catch (error) { log.push(error.name) }
             e.preventDefault();
         };
         const result = navigation.navigate('https://other.example/away');
         result.committed.catch(e => log.push(e.name));
         result.finished.catch(e => log.push(e.name)); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "false,true,SecurityError,AbortError,AbortError");
}

#[test]
fn document_open_stops_if_the_intercepted_frames_abort_listener_removes_it() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const doc = frame.contentDocument, nav = frame.contentWindow.navigation;
         const ChildException = frame.contentWindow.DOMException;
         let signal, release;
         nav.onnavigate = e => {
             signal = e.signal;
             signal.onabort = () => {
                 log.push(doc.title,signal.reason instanceof ChildException);
                 frame.remove();
             };
             e.intercept({handler:()=>new Promise(r=>release=r)});
         };
         nav.onnavigateerror = nav.onnavigatesuccess = () => log.push('stale');
         const result = nav.navigate('#pending');
         result.finished.catch(e=>log.push(e===signal.reason));
         nav.transition.finished.catch(e=>log.push(e===signal.reason));
         doc.open();
         release(); 0",
    )
    .unwrap();
    page.wait();
    let state = "[log.join(),frame.isConnected,doc.title,document.title].join()";
    assert_eq!(page.evaluate(state).unwrap(), "/child,true,true,true,false,/child,/parent");
}

#[test]
fn detaching_a_navigating_frame_keeps_live_parent_callbacks() {
    for option in ["handler", "precommitHandler"] {
        let mut page = load("/parent");
        page.evaluate(
            "const frame=document.createElement('iframe');
            frame.src='/child';document.body.append(frame);0",
        )
        .unwrap();
        expect(&mut page, "frame.contentDocument.title", "/child");
        page.wait();
        page.evaluate(&format!(
            "const child=frame.contentWindow, nav=child.navigation;
             const inactive=new child.Function('out',\"return ()=>out.push('stale')\")(log);
             nav.onnavigate=e=>{{
                 e.intercept({{{option}:()=>{{ log.push('remove'); frame.remove() }}}});
                 e.intercept({{{option}:inactive}});
                 e.intercept({{{option}:()=>log.push('parent')}});
             }};
             child.location.href='#next';0"
        ))
        .unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").unwrap(), "remove,parent", "{option}");
    }
}

#[test]
fn a_removed_frame_hears_once_that_its_navigation_ends_and_where_that_was() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const nav = frame.contentWindow.navigation, steps = history.length;
         nav.onnavigate = e => e.intercept({handler:() => new Promise(() => {})});
         nav.onnavigateerror = e => {
             log.push(e.error.name, e.lineno > 0, nav.currentEntry === entry);
             nav.navigate('#again').finished.catch(e => log.push(e.name));
         };
         let entry; nav.navigate('#pending').committed.then(e => entry = e); 0",
    )
    .unwrap();
    page.wait();
    page.evaluate("frame.remove(); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "AbortError,true,true,InvalidStateError");
    assert_eq!(page.evaluate("nav.currentEntry === null && history.length === steps").unwrap(), "true");
}

#[test]
fn navigations_that_no_script_ends_name_the_document() {
    let mut page = load("/start");
    page.evaluate("navigation.navigate('#next'); 0").unwrap();
    page.wait();
    page.evaluate(
        "navigation.onnavigate = e => e.preventDefault();
         navigation.onnavigateerror = e => log.push(e.filename === location.href, e.lineno, e.colno);
         navigation.back().finished.catch(e => log.push(e.name)); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "true,0,0,AbortError");
}

#[test]
fn detaching_an_intercepting_frame_rejects_both_finished_promises() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const nav = frame.contentWindow.navigation;
         let release;
         nav.onnavigate = e => e.intercept({handler:() => new Promise(r => release = r)});
         nav.onnavigatesuccess = () => log.push('stale');
         const result = nav.navigate('#pending');
         result.finished.catch(e => log.push('method',e.name));
         nav.transition.finished.catch(e => log.push('transition',e.name)); 0",
    )
    .unwrap();
    page.wait();
    page.evaluate("frame.remove(); release(); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "method,AbortError,transition,AbortError");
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
fn lazy_reload_activation_is_refreshed_on_return_from_another_origin() {
    let mut page = load("/start");
    let other = serve(|path| html(path, ""));
    page.evaluate("navigation.updateCurrentEntry({state:'reload'}); 0").unwrap();
    page.wait();
    page.reload();
    page.wait();
    page.evaluate(
        "history.replaceState(null,'','#edited');
         const saved = navigation.activation, snapshot = saved.entry, edited = navigation.currentEntry;
         onpageshow = e => log.push(e.persisted,saved===navigation.activation,saved.navigationType,
             saved.from===null,saved.entry===edited,snapshot!==edited,snapshot.index,snapshot.getState()); 0",
    )
    .unwrap();
    page.wait();
    let before = "[saved.navigationType,saved.from===snapshot,snapshot.index,snapshot.getState(),
                   snapshot.key===edited.key,snapshot.id!==edited.id].join()";
    assert_eq!(page.evaluate(before).unwrap(), "reload,true,-1,reload,true,true");
    page.navigate(other.join("/foreign").unwrap());
    page.wait();
    let foreign = "[navigation.activation.from===null,navigation.entries().length,
                    navigation.currentEntry.getState()===undefined].join()";
    assert_eq!(page.evaluate(foreign).unwrap(), "true,1,true");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,true,traverse,true,true,true,-1,reload");
}

#[test]
fn cached_back_and_forward_refresh_activation_before_pageshow() {
    let site = serve(|path| html(path, ""));
    let other = serve(|path| html(path, ""));
    let mut page = at(site.join("/first").unwrap());
    let watch = "const saved = navigation.activation;
        onpageshow = e => {
            const a = navigation.activation;
            log.push(e.persisted,a === saved,a.navigationType,a.entry === navigation.currentEntry,
                a.from ? new URL(a.from.url).pathname : 'none',
                a.from === null || a.from === navigation.entries()[a.from.index]);
        }; 0";
    page.evaluate(watch).unwrap();
    page.evaluate("history.pushState(1,'','#later'); 0").unwrap();
    page.wait();
    page.navigate(site.join("/second").unwrap());
    page.wait();
    page.evaluate(watch).unwrap();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,true,traverse,true,/second,true");
    page.go_forward();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,true,traverse,true,/first,true");

    page.navigate(other.join("/foreign").unwrap());
    page.wait();
    let state = "[navigation.activation.navigationType,navigation.activation.from === null].join()";
    assert_eq!(page.evaluate(state).unwrap(), "push,true");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("log.slice(-6).join()").unwrap(), "true,true,traverse,true,none,true");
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
fn replacement_disposes_the_original_wrapper_after_change_even_when_reentered() {
    let mut page = load("/one");
    let script = "const original = navigation.currentEntry;
        navigation.updateCurrentEntry({state:{n:7}});
        original.ondispose = function(e) {
            log.push('dispose',this === original,e.target === original,e.currentTarget === original,
                     this.index,this.getState().n,e.bubbles,e.cancelable);
        };
        navigation.oncurrententrychange = e => {
            const next = navigation.currentEntry;
            log.push(e.navigationType,e.from === original,e.from.index,
                     next.key === e.from.key,next.id !== e.from.id);
            if (e.from === original) {
                next.ondispose = e => log.push('nested',e.target === next);
                history.replaceState(2,'','#two');
            }
        };
        history.replaceState(1,'','#one');
        log.push('returned',history.state);
        log.join()";
    let expected = "replace,true,-1,true,true,replace,false,-1,true,true,nested,true,\
                    dispose,true,true,true,-1,7,false,false,returned,2";
    assert_eq!(page.evaluate(script).unwrap(), expected);
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), expected);
}

#[test]
fn branching_disposes_forward_entries_in_history_order_not_wrapper_creation_order() {
    let mut page = load("/one");
    page.evaluate(
        "history.pushState(2,'','/two');
         history.pushState(3,'','/three');
         const third = navigation.currentEntry;
         const [first,second] = navigation.entries();
         for (const item of [third,second,first]) {
             item.ondispose = e => log.push(new URL(item.url).pathname,e.target === item,item.index);
         }
         history.go(-2); 0",
    )
    .unwrap();
    expect(&mut page, "location.pathname", "/one");
    page.wait();
    let script = "navigation.oncurrententrychange = e => {
            log.push(e.from === first,second.index,third.index,navigation.entries().length);
        };
        history.pushState(4,'','/branch');
        log.join()";
    let expected = "true,-1,-1,2,/two,true,-1,/three,true,-1";
    assert_eq!(page.evaluate(script).unwrap(), expected);
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), expected);
}

#[test]
fn pruning_a_child_entry_dispatches_in_the_child_after_the_parent_commit() {
    let mut page = load("/parent");
    page.evaluate(
        "const frame = document.createElement('iframe');
         frame.src = '/child'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentDocument.title", "/child");
    page.wait();
    page.evaluate(
        "const w = frame.contentWindow;
         w.history.pushState(1,'','#forward');
         const item = w.navigation.currentEntry;
         item.ondispose = e => log.push('dispose',e.target === item,item.index,location.pathname); 0",
    )
    .unwrap();
    page.wait();
    page.go_back();
    page.wait();
    let branch = "history.pushState(2,'','/branch'); log.push('done',item.index); log.join()";
    assert_eq!(page.evaluate(branch).unwrap(), "done,-1");
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "done,-1,dispose,true,-1,/branch");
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

#[test]
fn windows_that_are_left_open_no_others_and_cannot_go_back() {
    let mut page = open_child(with_form(""));
    page.evaluate(
        "const frame = child.document.body.appendChild(child.document.createElement('iframe'));
         const w = frame.contentWindow, opened = [];
         const tries = e => opened.push(e.type, w.open('', '', 'width=1'), child.open(), open(), open('', '_self'));
         w.onpagehide = w.onunload = w.document.onvisibilitychange = tries;
         w.location.href = 'about:blank?1'; 0",
    )
    .unwrap();
    page.wait();
    page.wait();
    expect(&mut page, "opened.length", "15");
    let kinds = "opened.filter(Boolean).join() + opened.filter(x => x === null).length";
    expect(&mut page, kinds, "pagehide,visibilitychange,unload12");
    // They can be opened again after that.
    page.evaluate("const other = open(); 0").unwrap();
    expect(&mut page, "other !== null && (other.close(), true)", "true");
    visit(&mut page, "child.location = '/one'", "/one");
    page.evaluate("child.onbeforeunload = () => { log.push(open()); child.history.back() }; 0").unwrap();
    visit(&mut page, "child.location = '/away'", "/away");
    page.wait();
    expect(&mut page, "[child.document.title, log.length, log[0]].join()", "/away,1,");
}

/// Two documents that ask for a transition between them.
fn transition_site() -> Url {
    serve(|path| {
        html(
            path,
            "<style>@view-transition { navigation: auto; types: here }
             #box { view-transition-name: box; width: 50px; height: 20px }
             ::view-transition-group(*) { animation-duration: 100s }</style><div id=box></div>
             <script>
                 onpagereveal = e => {
                     const t = e.viewTransition;
                     log.push(t && [...t.types].join());
                     if (!t) return;
                     t.updateCallbackDone.then(() => log.push('updated'));
                     t.ready.then(() => log.push('ready'), e => log.push(e.name));
                     requestAnimationFrame(() => log.push('frame'));
                 };
                 onpageswap = e => {
                     const t = e.viewTransition;
                     requestAnimationFrame(() => box.style.width = '80px');
                     t?.finished.then(() => log.push('left'));
                     if (globalThis.skips) t.skipTransition();
                 };
                 const old = () => getComputedStyle(document.documentElement, '::view-transition-group(box)').width;
             </script>",
        )
    })
}

#[test]
fn view_transitions_go_from_one_document_to_the_next() {
    let site = transition_site();
    let mut page = at(site.join("/a").unwrap());
    expect(&mut page, "log.join()", "");
    page.evaluate("location.href = '/b'").unwrap();
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("location.pathname + log.includes('frame')").as_deref() == Ok("/btrue")
    });
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok("here,updated,ready,frame"));
    // The last frame of the document before it still changed something.
    let started = "document.getAnimations().forEach(a => { a.pause(); a.currentTime = 0 }); old()";
    assert_eq!(page.evaluate(started).as_deref(), Ok("80px"));
    page.evaluate("document.activeViewTransition.skipTransition(); 0").unwrap();
    // Nothing goes over if a script does not want it, or for the same document.
    page.evaluate("globalThis.skips = true; location.href = '/c'").unwrap();
    expect(&mut page, "location.pathname + log.join()", "/c");
    page.evaluate("location.reload()").unwrap();
    page.wait();
    expect(&mut page, "location.pathname + log.join()", "/c");
}

#[test]
fn view_transitions_do_not_wait_long_for_the_next_document() {
    let site = transition_site();
    let mut page = at(site.join("/a").unwrap());
    let slow = "onpageswap = e => {
            sessionStorage.swap = !!e.viewTransition;
            for (const end = Date.now() + 4100; Date.now() < end;);
        }; location.href = '/b'; 0";
    page.evaluate(slow).unwrap();
    expect(&mut page, "location.pathname + log.length + log.join() + sessionStorage.swap", "/b1true");
}

#[test]
fn view_transitions_do_not_go_to_typed_addresses() {
    let site = transition_site();
    let mut page = at(site.join("/a").unwrap());
    page.evaluate("onpageswap = e => sessionStorage.swap = `${e.viewTransition}`; 0").unwrap();
    page.navigate(site.join("/b").unwrap());
    page.wait();
    expect(&mut page, "location.pathname + log.length + log.join() + sessionStorage.swap", "/b1null");
    // The way back is not an address, no matter how the user got here.
    page.go_back();
    page.wait();
    page.run_until(Duration::from_secs(10), &mut |page| {
        page.evaluate("location.pathname + log.includes('here')").as_deref() == Ok("/atrue")
    });
    assert_eq!(page.evaluate("location.pathname + log.includes('here')").as_deref(), Ok("/atrue"));
}

#[test]
fn view_transitions_go_from_one_document_to_the_next_in_frames() {
    let site = transition_site();
    let mut page = at(site.join("/a").unwrap());
    page.evaluate("f = document.createElement('iframe'); f.src = '/b'; document.body.append(f); 0").unwrap();
    expect(&mut page, "`${f.contentWindow.log?.length}`", "1");
    page.evaluate("f.src = '/c'; 0").unwrap();
    let state = "f.contentWindow.location.pathname + f.contentWindow.log.join()";
    expect(&mut page, state, "/chere,updated,ready,frame");
    let width = "f.contentWindow.eval('document.getAnimations().forEach(a => { a.pause(); a.currentTime = 0 }); old()')";
    assert_eq!(page.evaluate(width).as_deref(), Ok("80px"));
}

#[test]
fn text_directives_without_an_anchor_still_change_the_fragment() {
    let mut page = load("/start");
    page.evaluate(
        "onhashchange = e => log.push(e.newURL.split('/start')[1]); location.hash = ':~:text=a'; 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "#");
    assert_eq!(page.evaluate("location.hash").unwrap(), "");
}

#[test]
fn saving_a_file_ends_as_a_navigation_that_was_given_up() {
    let mut page = load("/start");
    page.set_saves_files(true);
    page.evaluate(
        "navigation.onnavigate = navigation.onnavigateerror = navigation.onnavigatesuccess = e => log.push(e.type);
         const link = document.createElement('a'); link.href = '/file'; link.download = ''; link.click(); 0",
    )
    .unwrap();
    expect(&mut page, "log.join()", "navigate,navigateerror");
}

#[test]
fn a_page_is_loaded_before_the_timers_that_its_last_frame_starts() {
    let frame = "<iframe src=/a onload=\"log.push('frame'); setTimeout(() => log.push('timer'))\"></iframe>\
        <script>onload = () => log.push('page')</script>";
    let mut page =
        at(serve(move |path| html(path, if path == "/a" { "" } else { frame })).join("/").unwrap());
    expect(&mut page, "log.join()", "frame,page,timer");
}

#[test]
fn scripts_in_a_sandbox_may_navigate_what_they_open_through_another_window() {
    let opens = "<script>const inner = document.createElement('iframe'); document.body.append(inner);
        var opened = inner.contentWindow.open('/opened')</script>";
    let url = serve(move |path| html(path, if path == "/opens" { opens } else { "" }));
    let mut page = Page::new(200.0, 100.0);
    page.set_opens_windows(true);
    page.navigate(url.join("/top").unwrap());
    page.wait();
    page.evaluate(
        "const frame = document.createElement('iframe'); frame.src = '/opens';
         frame.sandbox = 'allow-scripts allow-same-origin allow-popups'; document.body.append(frame); 0",
    )
    .unwrap();
    expect(&mut page, "frame.contentWindow.opened?.document.title", "/opened");
}
