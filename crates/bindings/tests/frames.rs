//! Windows inside of windows.

mod common;

use common::{Page, output};
use spook_bindings::Navigation;

const LOG: &str = "<script>var log = [];
    const frame = (attributes, then) => { const f = document.createElement('iframe');
        Object.assign(f, attributes); f.onload = () => then?.(f); document.body?.append(f); return f };</script><body>";

#[test]
fn frames_have_windows_of_their_own() {
    let mut page = Page::new(
        &format!("{LOG}<iframe id=a name=one src=child.html></iframe><script>
            console.log(frames.length, a.contentWindow !== window, a.contentWindow === frames[0]);
            onload = () => console.log('loaded', a.contentDocument.title);</script>"),
        &[(
            "child.html",
            "<title>Child</title><script>var x = 1; parent.console.log('child', this === window, name,
             parent === top, frameElement.id, document.URL, document.referrer, Array !== parent.Array)</script>",
        )],
    );
    assert_eq!(
        page.log(),
        "1 true true\nchild true one true a https://example.org/dir/child.html \
         https://example.org/dir/page.html true\nloaded Child"
    );
    assert_eq!(
        page.eval("one.x + ' ' + (one.document.defaultView === one) + (a.contentWindow == one.self)"),
        "1 truetrue"
    );
    assert_eq!(
        page.eval("[1].concat(one.eval('[2, 3]')).length + '' + (one.eval('[]') instanceof Array)"),
        "3false"
    );
    assert_eq!(
        page.run(
            "w = one; e = a; f = w.eval('() => ++x'); a.remove();
        console.log(w.closed, frames.length, e.contentWindow, f(), w.x, w.parent)"
        ),
        "true 0 null 2 2 null"
    );
}

#[test]
fn objects_can_hold_documents() {
    let mut page = Page::new(
        "<script>const log = e => console.log(e.type, e.target.id);
            document.addEventListener('load', log, true); document.addEventListener('error', log, true)</script>
         <object id=a data=child.html><object id=inner type=text/html data=child.html></object></object>
         <object id=b type=text/html data=missing><object id=instead data=child.html></object></object>
         <object id=c data=child.html type=image/png></object>
         <object id=d type=text/html data='javascript:console.log(1)'></object>",
        &[("child.html", "<title>Child</title>")],
    );
    let mut log: Vec<_> = page.log().lines().map(str::to_owned).collect();
    log.sort();
    assert_eq!(log, ["error b", "error d", "load a", "load c", "load instead"]);
    assert_eq!(
        page.eval("[a, inner, b, instead, c, d].map(o => o.contentDocument?.title ?? 'none').join()"),
        "Child,none,none,Child,none,none"
    );
    assert_eq!(page.eval("frames.length + ',' + (a.contentWindow === frames[0])"), "2,true");
    // Another address is another try, and so is another type.
    page.run("b.data = 'child.html'; a.type = 'image/png'");
    assert_eq!(
        page.eval("[a, b].map(o => o.contentDocument?.title ?? 'none') + ',' + frames.length"),
        "none,Child,1"
    );
}

#[test]
fn servers_say_what_objects_show() {
    let mut page =
        Page::new("<script>const log = e => console.log(e.type, e.target.id)</script>", &[("page", "a")]);
    let picture = ("image/png".to_owned(), String::new());
    page.host.resources.insert("https://example.org/dir/picture".to_owned(), picture);
    // The host of these tests only knows what it is given, also of these.
    page.host.resources.insert("data:,a".to_owned(), ("text/plain".to_owned(), "a".to_owned()));
    let log = page.run(
        "for (const [id, data, type] of [
             ['page', 'page'], ['picture', 'picture'], ['named', 'a.png'], ['missing', 'missing'],
             ['text', 'data:,a'], ['wrong', 'http://a:b'], ['typed', 'page', 'text/plain'], ['empty', ''],
         ]) {
             const object = Object.assign(document.createElement('object'), { id, onload: log, onerror: log });
             if (type) object.type = type;
             object.setAttribute('data', data);
             document.body.append(object);
         }",
    );
    let mut log: Vec<_> = log.lines().collect();
    log.sort_unstable();
    let expected = [
        "error empty",
        "error missing",
        "error wrong",
        "load named",
        "load page",
        "load picture",
        "load text",
        "load typed",
    ];
    assert_eq!(log, expected);
    let shown = "[...document.querySelectorAll('object')].filter(o => o.contentWindow).map(o => o.id).join()";
    assert_eq!(page.eval(shown), "page,text,typed");
    // Another address may be that of a document again.
    page.run("document.getElementById('picture').data = 'page'");
    assert_eq!(page.eval(shown), "page,picture,text,typed");
}

#[test]
fn embeds_can_hold_documents() {
    let mut page = Page::new(
        "<script>const log = e => console.log(e.type, e.target.id);
            document.addEventListener('load', log, true); document.addEventListener('error', log, true)</script>
         <embed id=a name=one src=child.html>
         <embed id=b src='child?x.html'><embed id=c src=missing>
         <object data=child.html id=d><embed id=hidden src=child.html></object>
         <object type=text/html data=missing id=e><embed id=instead src=child.html></object>
         <video><embed id=film src=child.html></video>
         <embed id=f src='javascript:console.log(1)'><embed id=g>",
        &[("child.html", "<title>Child</title>"), ("child?x.html", "<title>Other</title>")],
    );
    let mut log: Vec<_> = page.log().lines().map(str::to_owned).collect();
    log.sort();
    assert_eq!(log, ["error e", "load a", "load b", "load c", "load d", "load instead"]);
    assert_eq!(
        page.eval("[a, b, hidden, instead, film, f, g].map(e => e.getSVGDocument()?.title ?? 'none').join()"),
        "Child,Other,none,Child,none,none,none"
    );
    assert_eq!(page.eval("one === frames[0] && one.frameElement === a && frames.length"), "5");
    // It is still the same window after it went elsewhere.
    assert_eq!(page.run("w = one; a.name = 'two'; a.src = 'child?x.html'"), "load a");
    assert_eq!(page.eval("[w === one, w.document.title, w.name].join()"), "true,Other,one");
    page.run("a.removeAttribute('src')");
    assert_eq!(page.eval("[w.closed, frames.length].join()"), "true,4");
}

#[test]
fn windows_in_elements_keep_their_first_name() {
    let mut page = Page::new(
        "<object id=a name=one data=child.html></object><iframe id=b name=two></iframe><iframe id=c></iframe>",
        &[("child.html", "")],
    );
    page.run("a.name = c.name = 'three'; b.removeAttribute('name')");
    assert_eq!(page.eval("[a, b, c].map(e => e.contentWindow.name).join()"), "one,two,");
    assert_eq!(page.eval("[a.name, b.name, c.name].join()"), "three,,three");
}

#[test]
fn nobody_can_replace_what_a_window_and_its_location_are() {
    let mut page = Page::new("<iframe id=a></iframe>", &[]);
    let log = page.run(
        "const flags = (object, name) => {
             const d = Object.getOwnPropertyDescriptor(object, name);
             return d && [d.enumerable, d.configurable, !!d.writable].map(Number).join('');
         };
         const fails = f => { try { f(); return false } catch (e) { return e instanceof TypeError } };
         console.log(['window', 'document', 'location', 'top', 'self'].map(n => flags(window, n)).join());
         console.log(['href', 'hash', 'assign', 'toString', 'valueOf', Symbol.toPrimitive]
             .map(n => flags(location, n)).join());
         console.log(Object.getOwnPropertyNames(Location.prototype).join(), String(location) === location.href,
             location.valueOf === Object.prototype.valueOf);
         const other = new Document, get = o => Object.getOwnPropertyDescriptor(o, 'location').get;
         console.log(flags(other, 'location'), get(other) === get(document), other.location);
         console.log([() => Object.setPrototypeOf(location, {}), () => Object.preventExtensions(location),
             () => Object.freeze(window), () => Object.defineProperty(location, 'href', {value: 1})].map(fails).join(),
             Reflect.setPrototypeOf(location, Location.prototype), Object.isExtensible(window));
         const inner = a.contentWindow, name = Object.getOwnPropertyDescriptor(window, 'name');
         name.set.call(inner, 'theirs');
         console.log(inner.name, window.name === 'theirs', name.get.call(inner));",
    );
    assert_eq!(
        log,
        "100,100,100,100,110\n100,100,100,100,000,000\nconstructor true true\n100 true null\n\
         true,true,true,true true true\ntheirs false theirs"
    );
}

#[test]
fn windows_that_are_gone_go_nowhere() {
    let mut page = Page::new("<iframe id=a name=one></iframe>", &[]);
    let log = page.run(
        "const w = a.contentWindow, l = w.location, before = l.ancestorOrigins, bar = w.menubar;
         console.log(before.length, before[0] === origin, before === l.ancestorOrigins,
             bar instanceof w.BarProp, bar === w.menubar, bar !== w.toolbar, bar.visible, w.top === window);
         a.remove();
         l.href = 'https://elsewhere.example/'; l.protocol = 'no scheme'; l.hash = 'x'; l.assign('http://['); l.reload();
         w.name = 'two';
         console.log(w.location === l, l.href, l.origin, l.ancestorOrigins.length,
             l.ancestorOrigins === l.ancestorOrigins, before.length, bar.visible, w.top, w.opener, w.name === '');",
    );
    assert_eq!(
        log,
        "1 true true true true true true true\ntrue about:blank null 0 true 1 false null null true"
    );
}

#[test]
fn frames_hear_that_they_may_be_left() {
    let mut page = Page::new(
        "<iframe id=a src=a.html></iframe><iframe id=b></iframe>",
        &[("a.html", "<title>a</title>"), ("b.html", "<title>b</title>"), ("c.html", "<title>c</title>")],
    );
    let log = page.run(
        "const w = a.contentWindow, d = a.contentDocument, inner = d.body.appendChild(d.createElement('iframe'));
         w.onbeforeunload = e => {
             console.log('asked', e.cancelable, d.open() === d, d.title);
             // Its own way is settled, but others can still go.
             w.location = 'c.html';
             b.contentWindow.location = 'c.html';
             return 'nobody used this yet';
         };
         inner.contentWindow.onbeforeunload = () => console.log('inside');
         a.onload = b.onload = e => console.log(e.target.id, e.target.contentDocument.title);
         w.location = 'b.html';
         console.log('goes');",
    );
    let mut lines: Vec<_> = log.lines().collect();
    lines[3..].sort_unstable();
    assert_eq!(lines, ["asked true true a", "inside", "goes", "a b", "b c"]);
    let log = page.run(
        "a.contentWindow.onbeforeunload = () => console.log('again');
         a.contentWindow.location.hash = 'x';
         a.remove()",
    );
    assert_eq!(log, "", "neither leaves a document that can go elsewhere");
}

#[test]
fn what_handlers_say_before_a_page_is_left_is_text() {
    let mut page = Page::new("<iframe id=f src=a.html></iframe>", &[("a.html", ""), ("b.html", "")]);
    page.run(
        "const ask = event => {
             onbeforeunload = () => false;
             dispatchEvent(event); onbeforeunload = null;
             return event.defaultPrevented;
         };
         console.log(ask(new CustomEvent('beforeunload', { cancelable: true })))",
    );
    assert_eq!(page.log(), "false");
    // The handler runs first, as it was there before the listener.
    for (handler, expected) in [
        ("null", "false,"),
        ("undefined", "false,"),
        ("''", "true,"),
        ("false", "true,false"),
        ("0", "true,0"),
        ("(e.returnValue = 'own', 'other')", "true,own"),
        ("(e.returnValue = '', 'other')", "true,other"),
        ("({ toString() { throw 1 } })", "false,"),
    ] {
        let log = page.run(&format!(
            "{{ const w = f.contentWindow;
               w.onbeforeunload = e => {handler};
               w.addEventListener('beforeunload', e => console.log([e.defaultPrevented, e.returnValue].join()));
               w.location = 'b.html' }}"
        ));
        assert_eq!(log.lines().last(), Some(expected), "{handler}");
    }
}

#[test]
fn documents_hear_what_takes_their_place_and_when_they_are_seen() {
    let mut page = Page::new(
        "<iframe id=a src=a.html></iframe>",
        &[
            (
                "a.html",
                "<script>const say = parent.console.log;
                 onpagereveal = e => say(e instanceof PageRevealEvent, e.viewTransition);
                 requestAnimationFrame(() => say('frame'));
                 onpageswap = e => {
                     const { activation: { from, entry, navigationType }, viewTransition } = e;
                     say(e instanceof PageSwapEvent, from === navigation.currentEntry, entry.url.slice(-7),
                         entry.sameDocument, entry.index, navigationType, viewTransition);
                 };
                 onpagehide = () => say('hidden')</script>",
            ),
            ("b.html", ""),
        ],
    );
    assert_eq!(page.log(), "true null\nframe");
    let log = page.run("a.contentWindow.location = 'b.html'");
    assert_eq!(log, "true true /b.html false -1 push null\nhidden");
    let log = page.run(
        "const first = document.body.appendChild(document.createElement('iframe'));
         for (const kind of ['pageswap', 'pagehide'])
             first.contentWindow['on' + kind] = e => console.log(kind, e.activation);
         first.srcdoc = 'text'",
    );
    assert_eq!(log, "pageswap null\npagehide undefined");
    let log = page.run(
        "onpagehide = onpageshow = e => console.log(e.type, e.bubbles, e.cancelable, e.persisted, e.target === document);
         const again = document.body.appendChild(document.createElement('iframe'));
         again.contentWindow.onpagehide = onpagehide;
         again.contentWindow.location = 'b.html'",
    );
    assert_eq!(log, "pagehide true true false false");
}

#[test]
fn only_pages_of_servers_need_a_doctype() {
    let mut page = Page::new(
        "<iframe srcdoc='<p>a'></iframe><iframe src=a.txt></iframe><iframe src=a.html></iframe>",
        &[("a.txt", "a"), ("a.html", "<p>a")],
    );
    let modes = page.eval("Array.from(frames, w => [w.document.compatMode, w.document.doctype].join(' '))");
    assert_eq!(modes, "CSS1Compat ,CSS1Compat ,BackCompat ");
}

#[test]
fn scripts_cannot_flood_the_history() {
    let mut page = Page::new("<iframe id=a src=a.html></iframe>", &[("a.html", "")]);
    let log = page.run(
        "const count = (w, name) => {
             for (let i = 0; i < 500; i++) {
                 w.history[name](i, '', '#' + name + i);
                 if (w.history.state !== i) return i;
             }
         };
         const names = f => { try { f() } catch (e) { return e.name } };
         console.log(count(window, 'pushState'), count(a.contentWindow, 'replaceState'),
             location.hash, names(() => history.pushState(() => {}, '')),
             names(() => history.pushState(1, '', 'https://elsewhere.example/')));",
    );
    assert_eq!(log, "200 200 #pushState199 DataCloneError SecurityError");
}

#[test]
fn adopted_controls_keep_their_original_event_constructors() {
    let mut page = Page::new("<iframe id=a></iframe><iframe id=b></iframe>", &[]);
    let log = page.run(
        "const original = a.contentWindow, other = b.contentDocument;
         original.eval(`customElements.define('my-city', class extends HTMLElement {
           static formAssociated = true;
           constructor() { super(); this.i = this.attachInternals() }
         })`);
         for (const kind of ['text', 'textarea', 'select', 'file', 'button', 'my-city', 'radio', 'checkbox']) {
           const isInput = ['text', 'file', 'radio', 'checkbox'].includes(kind);
           const field = original.document.createElement(isInput ? 'input' : kind);
           if (isInput) field.type = kind;
           other.body.append(field);
           const changed = kind === 'radio' || kind === 'checkbox';
           field.addEventListener(changed ? 'change' : 'invalid', e => {
             console.log(kind, e.constructor === original.Event, e.target === field);
           });
           if (changed) field.click();
           else if (kind === 'my-city') {
             field.i.setValidity({customError: true}, 'Required');
             field.i.checkValidity();
           } else {
             field.setCustomValidity('Required');
             field.checkValidity();
           }
         }",
    );
    assert_eq!(
        log,
        "text true true\ntextarea true true\nselect true true\nfile true true\nbutton true true\n\
         my-city true true\nradio true true\ncheckbox true true"
    );
}

#[test]
fn a_form_keeps_its_reset_event_realm_when_another_document_adopts_it() {
    let mut page = Page::new("<iframe id=a></iframe><iframe id=b></iframe>", &[]);
    let log = page.run(
        "const form = a.contentDocument.createElement('form');
         form.innerHTML = '<input value=base>';
         b.contentDocument.body.append(form);
         form.firstChild.value = 'draft';
         form.onreset = e => {
           console.log(e.constructor === a.contentWindow.Event, e.target === form, e.cancelable);
           e.preventDefault();
         };
         form.reset(); console.log(form.firstChild.value);",
    );
    assert_eq!(log, "true true true\ndraft");
}

#[test]
fn blank_frames_are_there_at_once() {
    let mut page = Page::new(LOG, &[]);
    let source = "const f = frame({}, () => log.push('load'));
        log.push(f.contentDocument.body.localName, f.contentDocument.URL, f.contentWindow.origin);
        f.contentDocument.body.innerHTML = '<p>text'; f.contentDocument.open();
        f.contentDocument.write('<p>one<script>parent.log.push(document.baseURI)</' + 'script>');
        f.contentDocument.close();
        setTimeout(() => console.log(log.join(' '), f.contentDocument.body.textContent.slice(0, 3)), 30)";
    assert_eq!(
        page.run(source),
        "load body about:blank https://example.org https://example.org/dir/page.html load one"
    );
}

#[test]
fn initial_blank_history_keeps_the_query_but_inherits_only_the_base_and_origin() {
    let mut page = Page::new(LOG, &[]);
    let source = "
        const before = history.length;
        const f = frame({ src: 'about:blank?mode=1#start' }, f => log.push(f.contentDocument.URL));
        const w = f.contentWindow, h = w.history;
        log.push(w.origin, w.document.baseURI, history.length === before);
        h.replaceState(1, '', 'about:blank?mode=1#next');
        log.push(w.location.href);
        for (const url of ['about:blank?mode=2', 'about:blank#lost', 'about:srcdoc',
                           'https://example.org/other', '#relative']) {
            try { h.pushState(2, '', url); log.push('accepted') }
            catch (e) { log.push(e.name) }
        }
        log.push(h.state, w.document.URL, history.length === before);
        console.log(log.join(' '))";
    assert_eq!(
        page.run(source),
        "about:blank?mode=1#start https://example.org https://example.org/dir/page.html true \
         about:blank?mode=1#next SecurityError SecurityError SecurityError SecurityError SecurityError \
         1 about:blank?mode=1#next true"
    );
}

#[test]
fn blank_history_distinguishes_an_absent_query_from_an_empty_one() {
    let mut page = Page::new(LOG, &[]);
    let source = "
        const w = frame({}).contentWindow;
        w.history.pushState(1, '', 'about:blank#ok');
        for (const url of ['about:blank?#ok', 'about:blanket#ok', 'https://other.example/']) {
            try { w.history.replaceState(2, '', url); log.push('accepted') }
            catch (e) { log.push(e.name) }
        }
        console.log(log.join(' '), w.history.state, w.location.href)";
    assert_eq!(page.run(source), "SecurityError SecurityError SecurityError 1 about:blank#ok");
}

#[test]
fn parent_writer_replaces_only_the_child_entry_and_keeps_its_activation() {
    for write in ["doc.open(); doc.write('<body>new')", "doc.write('<body>new')"] {
        let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>old")]);
        page.settle();
        page.run(
            "history.replaceState('parent','','/writer?q#private');
             const parentEntry = navigation.currentEntry;
             const w = frames[0], doc = w.document, nav = w.navigation;
             const activation = nav.activation, old = nav.currentEntry, events = [];
             nav.updateCurrentEntry({state:'child'});
             nav.oncurrententrychange = e => events.push(e.navigationType,e.from===old);
             old.ondispose = () => events.push('dispose');",
        );
        page.run(&format!("{write}; doc.close()"));
        page.vm.collect_garbage();
        let state = "[events.join(),doc.URL,doc.body.textContent,nav.activation===activation,
                      activation.entry===old,old.index,old.getState(),nav.currentEntry.key===old.key,
                      nav.currentEntry.id!==old.id,nav.currentEntry.getState()===undefined,
                      navigation.currentEntry===parentEntry,history.state,location.hash].join()";
        assert_eq!(
            page.eval(state),
            "replace,true,dispose,https://example.org/writer?q,new,true,true,-1,child,\
             true,true,true,true,parent,#private",
            "{write}"
        );
    }
}

#[test]
fn state_serialization_cannot_notify_a_replacement_stream() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>old")]);
    page.settle();
    page.run(
        "const doc = frames[0].document, nav = frames[0].navigation, changes = [];
         nav.updateCurrentEntry({state:'original'});
         const old = nav.currentEntry;
         nav.updateCurrentEntry({state:{get value() {
             doc.open(); doc.close();
             nav.oncurrententrychange = () => changes.push('stale');
             return 2;
         }}});",
    );
    let state = "[changes.length,old.index,old.getState(),nav.currentEntry.getState()===undefined].join()";
    assert_eq!(page.eval(state), "0,-1,original,true");
}

#[test]
fn sandboxed_writer_cannot_replace_parent_history_or_read_its_activation() {
    let child = "<script>
        const errors = [];
        for (const op of [()=>parent.document.open(),()=>parent.document.write('x'),
                          ()=>parent.navigation.activation]) {
            try { op(); errors.push('allowed') } catch(e) { errors.push(e.name) }
        }
        parent.postMessage(errors.join(), '*');
        </script>";
    let mut page = Page::new(LOG, &[("child.html", child)]);
    page.run(
        "const before = navigation.currentEntry;
         onmessage = e => log.push(e.data);
         frame({sandbox:'allow-scripts',src:'child.html'});",
    );
    let state = "[log.join(),navigation.currentEntry===before,navigation.activation.entry===before].join()";
    assert_eq!(page.eval(state), "SecurityError,SecurityError,SecurityError,true,true");
}

#[test]
fn opening_initial_blank_does_not_invent_an_activation_on_first_access() {
    let mut page = Page::new(LOG, &[]);
    let source = "for (const eager of [true,false]) {
        const w = frame({}).contentWindow;
        if (eager) void w.navigation;
        w.document.open(); w.document.close();
        log.push(w.navigation.activation===null,w.navigation.currentEntry.url===document.URL);
    }
    console.log(log.join())";
    assert_eq!(page.run(source), "true,true,true,true");
}

#[test]
fn opening_the_same_url_preserves_classic_state_and_retires_queued_hash_changes() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    page.settle();
    page.run(
        "location.hash = 'keep';
         history.replaceState({value:1},'');
         const classic = history.state, old = navigation.currentEntry, events = [];
         navigation.updateCurrentEntry({state:'old'});
         document.open();
         window.addEventListener('hashchange',()=>events.push('stale'));
         document.close();",
    );
    let state = "[history.state===classic,history.state.value,location.hash,old.index,old.getState(),
                  navigation.currentEntry.getState()===undefined,events.length].join()";
    assert_eq!(page.eval(state), "true,1,#keep,-1,old,true,0");
}

#[test]
fn replacing_a_frame_during_entry_change_skips_the_old_fragment_events() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>old")]);
    page.settle();
    page.run(
        "const w = frames[0], nav = w.navigation, seen = [];
         nav.oncurrententrychange = () => {
             nav.oncurrententrychange = null;
             w.document.open(); w.document.close();
             w.onpopstate = w.onhashchange = e => seen.push(e.type);
         };
         w.location.hash = 'old';",
    );
    assert_eq!(page.eval("[w.document.URL===document.URL,seen.length].join()"), "true,0");
    page.run("w.location.hash = 'new'");
    assert_eq!(page.eval("seen.join()"), "popstate,hashchange");
}

#[test]
fn nested_open_during_entry_change_supersedes_the_parent_write() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>old")]);
    page.settle();
    page.run(
        "const doc = frames[0].document, nav = frames[0].navigation;
         let newer;
         nav.oncurrententrychange = () => {
             nav.oncurrententrychange = null;
             doc.open(); doc.write('<body>newer'); doc.close();
             newer = nav.currentEntry;
         };
         doc.write('<body>stale');",
    );
    assert_eq!(page.eval("[doc.body.textContent,nav.currentEntry===newer].join()"), "newer,true");
}

#[test]
fn addresses_are_relative_to_the_page_whose_script_started() {
    let says =
        "<script>parent.console.log(name, location.pathname, new URL(document.referrer).pathname)</script>";
    let mut page = Page::new(
        "<iframe id=a src=in/a.html></iframe><iframe name=b></iframe><iframe name=c></iframe>",
        &[
            (
                "in/a.html",
                "<script>go = w => { w.location = 'x.html' }; again = () => { document.open() }</script>",
            ),
            ("x.html", says),
            ("in/x.html", says),
        ],
    );
    let inner = "/dir/in/a.html";
    assert_eq!(page.run("a.contentWindow.go(b)"), format!("b /dir/x.html {inner}"));
    // One that opens it for another counts as the one that it comes from as well.
    assert_eq!(page.run("a.contentWindow.open('x.html', 'c'); 0"), "c /dir/x.html /dir/page.html");
    assert_eq!(
        page.run("Promise.resolve().then(() => a.contentWindow.go(b)); 0"),
        format!("b /dir/x.html {inner}")
    );
    // These start with a function of the frame.
    assert_eq!(
        page.run("Promise.resolve(b).then(a.contentWindow.go); 0"),
        format!("b /dir/in/x.html {inner}")
    );
    assert_eq!(page.run("setTimeout(a.contentWindow.go, 0, c); 0"), format!("c /dir/in/x.html {inner}"));
    page.run("a.contentWindow.again(); a.contentDocument.close()");
    assert_eq!(page.eval("a.contentDocument.URL === document.URL"), "true");
}

#[test]
fn documents_that_are_opened_take_the_address_of_who_did_it() {
    let mut page = Page::new(LOG, &[]);
    let source = "location.hash = 'x'; const f = document.body.appendChild(document.createElement('iframe'));
        const w = f.contentWindow, own = w.document; own.open(); own.write('<p>text'); own.close();
        w.history.replaceState(null, '', '/other');
        const gone = document.body.appendChild(document.createElement('iframe')), old = gone.contentDocument;
        gone.remove(); old.open();
        console.log(own.URL, own.baseURI, w.location.pathname, old.URL);
        // This takes the frame out, whose location then has no address anymore.
        document.open(); document.close(); console.log(own.URL, w.location.href, location.hash)";
    assert_eq!(
        page.run(source),
        "https://example.org/other https://example.org/other /other about:blank\nhttps://example.org/other about:blank #x"
    );
}

#[test]
fn cached_child_disposal_roots_the_hash_entry_only_until_delivery() {
    use spook_bindings::{Past, reactivated_with_bounds, traversed};

    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>child")]);
    page.settle();
    let entries = page.world.main().entries.all.borrow().clone();
    let first = entries[0].step;
    let past = Past { entries, at: 0, step: first + 1, from: None };
    page.run(
        "const w = frames[0], nav = w.navigation, log = [];
         w.location.hash = 'one';
         const live = nav.currentEntry;
         nav.updateCurrentEntry({state:{n:5}});
         w.location.hash = 'two';
         const weak = new WeakRef(nav.currentEntry);
         nav.currentEntry.ondispose = e => log.push('dispose',e.target===weak.deref(),e.target.getState().n);
         onpageshow = () => log.push('show',nav.currentEntry===live,nav.canGoForward);",
    );
    traversed(&mut page.vm, &page.world, past.clone());
    page.settle();
    reactivated_with_bounds(&mut page.vm, &page.world, past, first, first + 1);
    page.vm.collect_garbage();
    page.settle();
    page.vm.collect_garbage();
    let state = "[log.join(),weak.deref()===undefined,live===nav.currentEntry,live.getState().n].join()";
    assert_eq!(page.eval(state), "show,true,false,dispose,true,5,true,true,5");
}

#[test]
fn reload_activation_keeps_one_snapshot_after_replace_and_foreign_departure() {
    for eager in [false, true] {
        common::STRESS.set(7);
        let mut page = Page::new(
            "<iframe src='child.html'></iframe>",
            &[("child.html", "<body>child"), ("away.html", "<body>away")],
        );
        common::STRESS.set(0);
        page.settle();
        page.run(
            "const frame = document.querySelector('iframe'), w = frame.contentWindow;
             const original = w.navigation.currentEntry;
             const id = original.id, key = original.key;
             w.navigation.updateCurrentEntry({state:{n:1}});
             w.navigation.reload({state:{n:2}});",
        );
        page.run(&format!("const eager = {eager}; let saved = eager ? w.navigation.activation : null"));
        page.run(
            "w.history.replaceState(null,'','#edited');
             if (!eager) saved = w.navigation.activation;
             const weak = new WeakRef(saved.entry);
             const current = w.navigation.currentEntry;",
        );
        page.vm.collect_garbage();
        let state = "[saved===w.navigation.activation,saved.navigationType,saved.from===saved.entry,
                      saved.entry===weak.deref(),saved.entry.id===id,saved.entry.key===key,
                      saved.entry.index,saved.entry.sameDocument,saved.from.getState().n,
                      saved.entry.getState().n,current.key===key,current.id!==id,
                      original.getState()===undefined].join()";
        assert_eq!(page.eval(state), "true,reload,true,true,true,true,-1,true,2,2,true,true,true", "{eager}");
        page.run("frame.setAttribute('sandbox','allow-scripts'); frame.src='away.html'");
        page.vm.collect_garbage();
        let gone = "[frame.contentDocument===null,saved.entry===weak.deref(),saved.from===saved.entry,
                     saved.entry.index,saved.entry.url,saved.entry.getState()===undefined,
                     current.getState()===undefined].join()";
        assert_eq!(page.eval(gone), "true,true,true,-1,,true,true", "{eager}");
    }
}

#[test]
fn borrowed_get_state_clones_in_the_method_realm_across_disposal() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>child")]);
    page.settle();
    page.run(
        "const w = frames[0], nav = w.navigation;
         const shared = [1], original = {left:shared,right:shared};
         original.self = original;
         let destination, disposed;
         nav.onnavigate = e => destination = e.destination;
         nav.navigate('#one',{state:original});
         nav.onnavigate = null;
         const entry = nav.currentEntry;
         const readEntry = NavigationHistoryEntry.prototype.getState;
         const readDest = NavigationDestination.prototype.getState;
         function check(read, receiver, realm, expected) {
             const a = read.call(receiver), b = read.call(receiver);
             a.left[0] = 99;
             return Object.getPrototypeOf(b)===realm.Object.prototype &&
                 Object.getPrototypeOf(b.left)===realm.Array.prototype &&
                 a!==b && a.left!==b.left && b.left===b.right && b.self===b && b.left[0]===expected;
         }
         function copies(n) {
             return [check(readEntry,entry,window,n),check(entry.getState,entry,w,n),
                     check(readDest,destination,window,1),check(destination.getState,destination,w,1)].join();
         }
         shared[0] = 2;",
    );
    assert_eq!(page.eval("copies(1)"), "true,true,true,true");
    page.run(
        "nav.updateCurrentEntry({state:original});
         entry.ondispose = e => disposed = e.target===entry && readEntry.call(entry).left[0]===2;
         w.history.replaceState(null,'','#two');",
    );
    page.vm.collect_garbage();
    let state = "[disposed,entry.index,nav.currentEntry.getState()===undefined,copies(2)].join()";
    assert_eq!(page.eval(state), "true,-1,true,true,true,true,true");
    page.run("document.querySelector('iframe').remove()");
    page.vm.collect_garbage();
    let detached = "[readEntry.call(entry)===undefined,check(readDest,destination,window,1)].join()";
    assert_eq!(page.eval(detached), "true,true");
}

#[test]
fn borrowed_navigation_methods_use_the_child_event_and_document() {
    let child = "<base href='/child/'><body>child";
    let mut page = Page::new(
        "<base href='/parent/'><button>go</button><iframe src='/dir/child.html'></iframe>",
        &[("child.html", child)],
    );
    page.settle();
    page.run(
        "const w = frames[0], nav = w.navigation, before = nav.currentEntry;
         const activation = nav.activation, parentEntry = navigation.currentEntry;
         const token = {}, checks = [];
         let release, result, transition;
         nav.onnavigate = e => {
             checks.push(e.target===nav, e instanceof w.NavigateEvent, !(e instanceof NavigateEvent),
                         e.destination instanceof w.NavigationDestination, e.signal instanceof w.AbortSignal,
                         e.sourceElement===null, !e.userInitiated, e.info===token,
                         e.destination.url==='https://example.org/child/next?q=%C3%A9#part',
                         e.destination.getState().value===1);
             NavigateEvent.prototype.intercept.call(e, {
                 scroll:'manual',
                 precommitHandler(c) {
                     checks.push(c instanceof w.NavigationPrecommitController);
                     return new Promise(r=>release=r);
                 },
                 handler() {
                     NavigateEvent.prototype.scroll.call(e);
                     checks.push(nav.currentEntry.getState().value===1);
                 }
             });
         };
         nav.oncurrententrychange = e => checks.push(e instanceof w.NavigationCurrentEntryChangeEvent,
                                                     e.from===before);
         const button = document.querySelector('button');
         button.onclick = () => {
             result = Navigation.prototype.navigate.call(nav,'next?q=é#part',{info:token,state:{value:1}});
             transition = nav.transition;
             result.finished.then(entry=>checks.push(entry===nav.currentEntry));
         };
         button.click();",
    );
    page.vm.collect_garbage();
    let pending = "[checks.length,checks.every(Boolean),nav.currentEntry===before,
                    transition instanceof w.NavigationTransition,transition.from===before,
                    result.committed instanceof w.Promise,navigation.transition===null].join()";
    assert_eq!(page.eval(pending), "11,true,true,true,true,true,true");
    page.run("release()");
    let done = "[checks.length,checks.every(Boolean),nav.activation===activation,activation.entry===before,
                 nav.currentEntry.url,nav.transition===null,navigation.currentEntry===parentEntry].join()";
    assert_eq!(page.eval(done), "15,true,true,true,https://example.org/child/next?q=%C3%A9#part,true,true");
}

#[test]
fn srcdoc_bases_resolve_independently_against_the_inherited_fallback() {
    let mut page = Page::new(
        "<base href='/outer/'><iframe srcdoc='<base href=one/><base href=two/><a href=next>go</a>'></iframe>",
        &[],
    );
    page.settle();
    page.run(
        "const w = frames[0], d = w.document, [one,two] = d.querySelectorAll('base');
         const a = d.querySelector('a'), seen = [];
         document.querySelector('base').href = '/changed/';
         w.navigation.onnavigate = e => { seen.push(e.destination.url); e.preventDefault() };
         a.click();
         one.before(two);
         a.click();
         two.removeAttribute('href');
         a.click();
         one.remove();
         a.click();",
    );
    let root = "https://example.org/outer/";
    assert_eq!(page.eval("one.href"), format!("{root}one/"));
    assert_eq!(page.eval("d.baseURI"), root);
    assert_eq!(page.eval("seen.join()"), format!("{root}one/next,{root}two/next,{root}one/next,{root}next"));
}

#[test]
fn child_navigation_resolves_encoded_fragments_with_valid_and_forbidden_bases() {
    for href in ["./child.html#old", "data:text/plain,ignored", "JaVaScRiPt:void(0)"] {
        let child = format!("<base href='{href}'><base href='/wrong/'><body>child");
        let mut page = Page::new(
            "<base href='/parent/'><iframe src='/dir/child.html'></iframe>",
            &[("child.html", &child)],
        );
        page.settle();
        page.run(
            "const w = frames[0], doc = w.document, parentEntry = navigation.currentEntry;
             const seen = [];
             w.navigation.onnavigate = e => seen.push(e.destination.url, e.destination.sameDocument,
                 e.hashChange, e instanceof w.NavigateEvent);
             Navigation.prototype.navigate.call(w.navigation, '#caf\u{e9} %2F%23%2520');",
        );
        let url = "https://example.org/dir/child.html#caf%C3%A9%20%2F%23%2520";
        assert_eq!(page.eval("seen.join()"), format!("{url},true,true,true"));
        assert_eq!(page.eval("w.navigation.currentEntry.url"), url);
        assert_eq!(page.eval("w.document===doc && navigation.currentEntry===parentEntry"), "true");
    }
}

#[test]
fn cross_window_navigation_activates_the_child_entry_from_the_child_base() {
    let mut page = Page::new(
        "<base href='/parent/'><iframe src='/dir/child.html'></iframe>",
        &[("child.html", "<base href='/dir/sub/'><body>old"), ("next.html", "<body>new")],
    );
    page.settle();
    page.run(
        "const w = frames[0], parentEntry = navigation.currentEntry, parentActivation = navigation.activation;
         const oldId = w.navigation.currentEntry.id, checks = [];
         w.navigation.onnavigate = e => checks.push(e instanceof w.NavigateEvent, e.sourceElement===null,
             !e.destination.sameDocument, e.destination.url==='https://example.org/dir/next.html');
         w.navigation.navigate('../next.html',{history:'push',state:{value:7}});",
    );
    page.vm.collect_garbage();
    let state = "[checks.length,checks.every(Boolean),w.document.body.textContent,
                  w.navigation.activation.from.id===oldId,w.navigation.activation.navigationType,
                  w.navigation.activation.entry===w.navigation.currentEntry,
                  w.navigation.currentEntry.getState().value,
                  navigation.currentEntry===parentEntry,navigation.activation===parentActivation].join()";
    assert_eq!(page.eval(state), "4,true,new,true,push,true,7,true,true");
}

#[test]
fn borrowed_event_checks_do_not_fall_back_to_the_parent_after_detachment() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>child")]);
    page.settle();
    page.run(
        "const w = frames[0], log = [];
         let synthetic;
         w.navigation.onnavigate = e => {
             synthetic = new w.NavigateEvent('navigate', {
                 navigationType:'push',destination:e.destination,signal:e.signal
             });
         };
         w.navigation.navigate('#part');
         function probe() {
             try { NavigateEvent.prototype.intercept.call(synthetic) }
             catch (error) { log.push(error.name) }
         }
         probe();
         document.querySelector('iframe').remove();",
    );
    page.vm.collect_garbage();
    page.run("probe()");
    assert_eq!(page.eval("log.join()"), "SecurityError,InvalidStateError");
}

#[test]
fn invalid_cross_window_navigation_url_rejects_in_the_child_without_dispatch() {
    let mut page = Page::new("<iframe src='child.html'></iframe>", &[("child.html", "<body>child")]);
    page.settle();
    page.run(
        "const w = frames[0], nav = w.navigation, old = nav.currentEntry, activation = nav.activation;
         const log = [];
         nav.onnavigate = () => log.push('unexpected');
         const result = nav.navigate('http://[');
         result.committed.catch(e=>log.push(e.name,e instanceof w.DOMException));
         result.finished.catch(e=>log.push(e.name,e instanceof w.DOMException));",
    );
    let state = "[log.join(),nav.currentEntry===old,nav.activation===activation].join()";
    assert_eq!(page.eval(state), "SyntaxError,true,SyntaxError,true,true,true");
}

#[test]
fn frames_go_to_other_documents() {
    let resources = [("b.html", "<body onload='parent.log.push(location.hash)'><p id=x>")];
    let mut page = Page::new(LOG, &resources);
    let source = "let step = 0; const f = frame({ srcdoc: '<p>doc' }, () => {
            const now = f.contentWindow;
            log.push(now.location.pathname, now.document.body.textContent, now === w);
            if (++step == 1) now.location = 'b.html#x';
            else if (step == 2) {
                now.onhashchange = e => { log.push(e.newURL.slice(-2)); now.location = 'javascript:\"text\"' };
                now.location.hash = 'y';
            } else console.log(log.join('|'));
        }); const w = f.contentWindow";
    assert_eq!(page.run(source), "srcdoc|doc|true|#x|/dir/b.html||true|#y|/dir/b.html|text|true");
}

#[test]
fn other_origins_are_closed_to_each_other() {
    let child = "<script>const tries = [() => parent.document, () => parent.x, () => parent.location.href,
            () => Object.getOwnPropertyDescriptor(parent, 'document'), () => { parent.x = 1 },
            () => { top.log }, () => delete parent.x, () => parent.frames[7],
            () => Reflect.apply(EventTarget.prototype.addEventListener, parent, ['x', null])];
        const names = tries.map(f => { try { f(); return 'open' } catch (e) { return e.name + (e instanceof DOMException) } });
        parent.postMessage([names.join(), typeof parent.postMessage, parent.length, parent.closed, frameElement,
            origin, parent.then, parent.postMessage.constructor === Function, String(Object.getPrototypeOf(parent))].join(' '), '*');
        parent.postMessage('hidden', 'https://elsewhere.example');</script>";
    let mut page = Page::new(LOG, &[("child.html", child)]);
    let source =
        "addEventListener('message', e => console.log(e.data, e.origin, e.source === f.contentWindow));
        const f = frame({ sandbox: 'allow-scripts', src: 'child.html' }, () => {
            try { f.contentWindow.document } catch (e) { console.log(e.name, f.contentDocument) } })";
    let denied = ["SecurityErrortrue"; 9].join(",");
    assert_eq!(
        page.run(source),
        format!("SecurityError null\n{denied} function 1 false  null  true null null true")
    );
}

#[test]
fn what_other_origins_let_scripts_read_comes_from_functions() {
    let child = "<script>
        const of = (object, key) => Object.getOwnPropertyDescriptor(object, key), log = [];
        for (const key of ['window', 'self', 'location', 'closed', 'frames', 'length', 'top', 'opener', 'parent']) {
            const one = of(parent, key), other = Reflect.getOwnPropertyDescriptor(parent, key);
            if (one.get.name !== 'get ' + key || one.get.length || one.get !== other.get || one.enumerable ||
                !one.configurable || !!one.set !== (key === 'location') || one.get.call(parent) !== parent[key])
                log.push(key);
        }
        const { set } = of(parent, 'location'), href = of(parent.location, 'href');
        log.push(set.name, set.length, href.get, href.set.name, href.set === of(parent.location, 'href').set,
            typeof of(parent, 'close').value, of(parent, 'then').value, 'end');
        parent.postMessage(log.join(), '*')</script>";
    let mut page = Page::new(LOG, &[("child.html", child)]);
    let source = "addEventListener('message', e => console.log(e.data));
        const f = frame({ sandbox: 'allow-scripts', src: 'child.html' }, () => {})";
    assert_eq!(page.run(source), "set location,1,,set href,true,function,,end");
}

#[test]
fn handlers_of_the_body_need_no_script() {
    assert_eq!(output("<body onload='console.log(event.type)'><p>text", &[]), "load");
}

#[test]
fn sandboxes_and_headers_are_respected() {
    let mut page =
        Page::new(LOG, &[("child.html", "<body onclick='top.log.push(2)'><script>top.log.push(1)</script>")]);
    let source = "frame({ sandbox: 'allow-same-origin', src: 'child.html' }, f => {
        f.contentDocument.body.click(); console.log(log.length) })";
    assert_eq!(page.run(source), "0");
}

#[test]
fn links_choose_the_first_base_target_when_their_target_is_missing_or_empty() {
    let mut page = Page::new(
        "<base href='/dir/'><base target=one><base target=two>
         <iframe name=one src=child.html></iframe><iframe name=two src=child.html></iframe>
         <a href='child.html#first'>go</a>",
        &[("child.html", "<body>child")],
    );
    page.settle();
    page.run(
        "const a = document.links[0], [,first,second] = document.querySelectorAll('base');
         let selfClicks = 0;
         navigation.onnavigate = e => { selfClicks++; e.preventDefault() };
         a.click();
         a.target = '';
         a.href = 'child.html#empty';
         a.click();
         a.target = 'two';
         a.href = 'child.html#explicit';
         a.click();",
    );
    let state = "[selfClicks,frames[0].location.hash,frames[1].location.hash].join()";
    assert_eq!(page.eval(state), "0,#empty,#explicit");
    page.run(
        "a.removeAttribute('target');
         first.before(second);
         a.href = 'child.html#reordered';
         a.click();
         second.target = '';
         a.href = 'child.html#empty-base';
         a.click();
         second.remove();
         frames[0].name = 'renamed';
         first.target = 'renamed';
         a.href = 'child.html#renamed';
         a.click();",
    );
    assert_eq!(page.eval(state), "1,#renamed,#reordered");
}

#[test]
fn markup_with_a_tab_or_newline_cannot_target_an_existing_frame() {
    let mut page = Page::new(
        "<base target=unused><iframe src=child.html></iframe><a href='child.html#hit'>go</a>",
        &[("child.html", "<body>child")],
    );
    page.settle();
    page.run(
        r"const frame = document.querySelector('iframe'), a = document.links[0];
          const base = document.querySelector('base'), seen = [];
          navigation.onnavigate = e => e.preventDefault();
          frames[0].navigation.onnavigate = e => { seen.push(frame.name); e.preventDefault() };
          for (const name of ['x<', 'x\t', 'x\t<', 'x\n<', 'x\r<']) {
              frames[0].name = frame.name = name;
              base.target = name;
              a.removeAttribute('target');
              a.click();
              a.target = name;
              a.click();
          }",
    );
    assert_eq!(page.eval("seen.join()"), "x<,x<,x\t,x\t");
}

#[test]
fn form_targets_are_selected_after_submit_listeners_including_empty_overrides() {
    let mut page = Page::new(
        "<base target=one><base target=two>
         <iframe name=one src=child.html></iframe><iframe name=two src=child.html></iframe>
         <form action=save target=two><button formtarget=one>send</button></form>",
        &[("child.html", "<body>child")],
    );
    page.settle();
    page.run(
        "const f = document.forms[0], button = document.querySelector('button');
         const base = document.querySelector('base'), seen = [];
         for (const w of [window, frames[0], frames[1]]) {
             w.navigation.onnavigate = e => { seen.push(w === window ? 'self' : w.name); e.preventDefault() };
         }",
    );
    for (change, expected) in [
        ("base.target = 'two'", "one"),
        ("e.submitter.formTarget = ''", "self"),
        ("e.submitter.removeAttribute('formtarget'); base.target = 'one'", "two"),
        ("f.target = ''", "self"),
        ("f.removeAttribute('target'); base.target = 'two'", "two"),
        ("base.target = 'one'", "one"),
        ("base.remove()", "two"),
        ("e.submitter.formTarget = 'one'; e.submitter.type = 'button'", "two"),
    ] {
        page.run(&format!("seen.length = 0; f.onsubmit = e => {{ {change} }}; f.requestSubmit(button)"));
        assert_eq!(page.eval("seen.join()"), expected, "{change}");
    }
}

#[test]
fn a_form_can_go_to_several_windows_unless_its_submit_event_replaces_that() {
    let mut page = Page::new(
        "<base target=one><iframe name=one src=child.html></iframe><iframe name=two src=child.html></iframe>
         <form action=save><button formtarget=two>send</button></form>",
        &[("child.html", "<body>child")],
    );
    page.settle();
    page.run(
        "const f = document.forms[0], base = document.querySelector('base'), seen = [];
         for (const w of [frames[0], frames[1]]) {
             w.navigation.onnavigate = e => { seen.push(w.name); e.preventDefault() };
         }
         f.submit();
         base.target = 'two';
         f.submit();",
    );
    assert_eq!(page.eval("seen.join()"), "one,two");
    page.run(
        "seen.length = 0;
         f.onsubmit = () => { f.target = 'one'; f.submit(); f.method = 'dialog' };
         f.requestSubmit(document.querySelector('button'));",
    );
    assert_eq!(page.eval("seen.join()"), "one");
    page.run(
        "seen.length = 0;
         f.method = 'get';
         f.onsubmit = () => { f.target = 'one'; f.submit() };
         f.requestSubmit(document.querySelector('button'));",
    );
    assert_eq!(page.eval("seen.join()"), "two");
}

#[test]
fn frames_that_submit_a_form_at_once_are_not_loaded_before() {
    let mut page = Page::new(
        LOG,
        &[
            (
                "goes.html",
                "<title>goes</title><form method=post action=next.html></form><script>document.forms[0].submit()</script>",
            ),
            (
                "clicks.html",
                "<title>clicks</title><form method=post action=next.html><button></button></form>
                <script>document.querySelector('button').click()</script>",
            ),
            (
                "stays.html",
                "<title>stays</title><form method=post action=next.html></form><script>
                navigation.onnavigate = e => e.preventDefault(); document.forms[0].submit()</script>",
            ),
            ("next.html", "<title>next</title>"),
        ],
    );
    page.run("var before = history.length, say = f => log.push(f.contentDocument.title)");
    for (address, title) in [("goes.html", "next"), ("clicks.html", "next"), ("stays.html", "stays")] {
        page.run(&format!("log = []; frame({{ src: '{address}' }}, say)"));
        assert_eq!(page.eval("log.join()"), title, "{address}");
    }
    assert_eq!(page.eval("history.length === before"), "true");
}

/// A page with a frame of another origin, which reports what its `navigate`
/// listener hears and then runs `then`.
fn page_with_foreign_frame(then: &str) -> Page {
    let markup = "<iframe name=other src='https://other.example/child.html?'></iframe>
        <a target=other href='https://other.example/child.html?#link'>go</a>
        <form target=other action='https://other.example/child.html#form'></form>";
    let mut page = Page::start(markup, &[]);
    let child = format!(
        "<script>navigation.onnavigate = e => {{
             top.postMessage([e.navigationType, e.cancelable, e.canIntercept, e.userInitiated, e.hashChange,
                 e.formData, e.sourceElement, e.destination.sameDocument, e.destination.url].join(), '*');
             {then}
         }};
         onhashchange = () => top.postMessage(location.hash, '*');
         onmessage = () => top.postMessage(navigation.entries().length, '*');</script>"
    );
    let address = "https://other.example/child.html?".to_owned();
    page.host.resources.insert(address, ("text/html".to_owned(), child));
    page.settle();
    page.run(
        "var seen = [], own = 0;
         onmessage = e => seen.push(e.data);
         navigation.onnavigate = () => own++;",
    );
    page
}

/// How many entries the frame has. `history.length` of the page is up to its host.
fn foreign_entries(page: &mut Page) -> usize {
    page.run("frames[0].postMessage('count', '*')");
    page.eval("seen.pop()").parse().unwrap()
}

const FOREIGN_FRAGMENTS: [(&str, &str); 5] = [
    ("document.links[0].click()", "#link"),
    ("frames[0].location.href = 'https://other.example/child.html?#href'", "#href"),
    ("frames[0].location.replace('https://other.example/child.html?#replace')", "#replace"),
    ("open('https://other.example/child.html?#open', 'other')", "#open"),
    ("document.forms[0].submit()", "#form"),
];

#[test]
fn a_frame_of_another_origin_hears_of_navigations_to_its_fragments() {
    let mut page = page_with_foreign_frame("");
    for (script, hash) in FOREIGN_FRAGMENTS {
        page.run(&format!("seen.length = 0; {script}"));
        let kind = if hash == "#replace" { "replace" } else { "push" };
        // Neither the element nor anything else of the source is told.
        let event = format!("{kind},true,true,false,true,,,true,https://other.example/child.html?{hash}");
        assert_eq!(page.eval("seen.join('|') + ' ' + own"), format!("{event}|{hash} 0"), "{script}");
    }
}

#[test]
fn a_frame_of_another_origin_can_cancel_or_intercept_navigations_to_its_fragments() {
    for then in ["e.preventDefault()", "e.intercept({handler() { top.postMessage('handler', '*') }})"] {
        let mut page = page_with_foreign_frame(then);
        let is_canceled = then == "e.preventDefault()";
        for (script, hash) in FOREIGN_FRAGMENTS {
            let before = foreign_entries(&mut page);
            page.run(&format!("seen.length = 0; {script}"));
            let expected = if is_canceled { "1," } else { "2,handler" };
            assert_eq!(page.eval("[seen.length, seen[1]].join()"), expected, "{then} {script}");
            let grows = !is_canceled && hash != "#replace";
            assert_eq!(foreign_entries(&mut page), before + usize::from(grows), "{then} {script}");
        }
        assert_eq!(page.eval("own"), "0");
    }
}

#[test]
fn navigations_that_leave_a_document_of_another_origin_stay_unheard() {
    let mut page = page_with_foreign_frame("");
    let next = "<script>top.postMessage('next', '*')</script>".to_owned();
    let address = "https://other.example/next.html".to_owned();
    page.host.resources.insert(address, ("text/html".to_owned(), next));
    page.run("frames[0].location.href = 'https://other.example/next.html#part'");
    assert_eq!(page.eval("seen.join('|') + ' ' + own"), "next 0");
}

#[test]
fn the_same_address_replaces_the_entry_only_for_a_source_of_the_same_origin() {
    let mut page = page_with_foreign_frame("");
    page.run("document.links[0].click()");
    let before = foreign_entries(&mut page);
    page.run("seen.length = 0; document.links[0].click()");
    let state = "[seen.length, seen[0].split(',')[0], seen[0].split(',')[4]].join()";
    assert_eq!(page.eval(state), "1,push,false");
    assert_eq!(foreign_entries(&mut page), before + 1);

    let mut page = Page::new(
        "<iframe name=own src=child.html></iframe><a target=own href='child.html#link'>go</a>",
        &[("child.html", "<body>child")],
    );
    page.run("document.links[0].click()");
    page.run(
        "var seen = [], before = frames[0].navigation.entries().length;
         frames[0].navigation.onnavigate = e => seen.push(e.navigationType);
         document.links[0].click()",
    );
    let state = "[seen.join(), frames[0].navigation.entries().length - before].join()";
    assert_eq!(page.eval(state), "replace,0");
}

#[test]
fn navigation_and_its_listeners_outlive_the_empty_document_of_a_frame() {
    let markup = "<iframe name=own src=child.html></iframe>
        <a target=own href='child.html#link'>go</a><a target=own href=other.html>go</a>
        <script>
            var seen = [], nav = frames[0].navigation, empty = [nav.currentEntry, nav.activation].join();
            nav.onnavigate = e => seen.push(e.navigationType, e.destination.sameDocument);
            nav.addEventListener('currententrychange', () => seen.push('change'));
        </script>";
    let mut page = Page::new(markup, &[("child.html", "<body>child"), ("other.html", "<body>other")]);
    // Loading the first document is not heard.
    let state = "[empty, seen.length, nav === frames[0].navigation, nav.entries().length,
        nav.currentEntry.url, nav.activation.entry === nav.currentEntry].join()";
    assert_eq!(page.eval(state), ",,0,true,1,https://example.org/dir/child.html,true");
    page.run("document.links[0].click()");
    assert_eq!(page.eval("seen.join()"), "push,true,change");
    // Only the empty document shares its window with the next one.
    page.run("seen.length = 0; document.links[1].click()");
    assert_eq!(page.eval("[seen.join(), nav === frames[0].navigation].join()"), "push,false,false");
    page.run("seen.length = 0; frames[0].location.hash = 'more'");
    assert_eq!(page.eval("seen.length"), "0");
}

#[test]
fn a_form_without_a_body_stays_in_the_document_when_only_the_fragment_is_new() {
    let markup = "<iframe name=own src='child.html?q=1'></iframe>
        <form target=own action='child.html#part'><input name=q value=1></form>";
    let mut page = Page::start(markup, &[]);
    let child = ("text/html".to_owned(), "<body>child".to_owned());
    for query in ["?q=1", "?q=2"] {
        page.host.resources.insert(format!("https://example.org/dir/child.html{query}"), child.clone());
    }
    page.settle();
    page.run(
        "var w = frames[0], first = w.document, form = document.forms[0], seen = [];
         w.history.replaceState({n: 1}, '');
         w.navigation.onnavigate = e => seen.push(e.navigationType, e.destination.sameDocument, e.hashChange,
             e.formData === null, e.sourceElement === form);
         form.submit()",
    );
    let state = "[seen.join(), w.document === first, w.location.hash, w.history.state === null].join()";
    assert_eq!(page.eval(state), "push,true,true,true,true,true,#part,true");
    page.run("seen.length = 0; form.q.value = 2; form.submit()");
    assert_eq!(
        page.eval("[seen.join(), frames[0].document === first, frames[0].location.search].join()"),
        "push,false,false,true,true,false,?q=2"
    );
    // A body has to be sent even if the address differs in its fragment only.
    page.run(
        "first = frames[0].document; form.method = 'post'; form.action = 'child.html?q=2#post'; form.submit()",
    );
    assert_eq!(page.eval("[frames[0].document === first, frames[0].location.hash].join()"), "false,#post");
}

#[test]
fn links_and_forms_find_their_window() {
    let markup = format!(
        "{LOG}<iframe name=one></iframe><a href=b.html target=one>a</a>
        <form target=one action=c.html><input name=q value=1></form>"
    );
    let resources = [
        ("b.html", "<script>parent.console.log('b')</script>"),
        ("c.html?q=1", "<script>parent.console.log('c', location.search)</script>"),
    ];
    let mut page = Page::new(&markup, &resources);
    assert_eq!(page.run("document.links[0].click()"), "b");
    page.host.resources.insert(
        "https://example.org/dir/c.html?q=1".to_owned(),
        ("text/html".to_owned(), "<script>parent.console.log('c', location.search)</script>".to_owned()),
    );
    assert_eq!(page.run("document.forms[0].submit()"), "c ?q=1");
    // The page itself stays, but one can go back in it.
    let navigations = page.host.navigations.borrow();
    assert!(navigations.iter().all(|navigation| matches!(navigation, Navigation::Inside { .. })));
}

#[test]
fn frames_do_not_nest_for_ever() {
    let markup = "<iframe src=child.html></iframe>";
    let child = "<script>parent.console.log(1)</script><iframe src=child.html></iframe><iframe src=other.html></iframe>";
    assert_eq!(
        output(markup, &[("child.html", child), ("other.html", "<iframe src=child.html></iframe>")]),
        "1"
    );
}

#[test]
fn child_history_releases_the_old_window_and_tree_while_the_frame_stays() {
    let mut page = Page::new(
        "<iframe src=edit.html></iframe>",
        &[("edit.html", "<input>"), ("next.html", "<title>Next</title>")],
    );
    let child = page.world.open_windows()[1].clone();
    let (old, document) = (std::rc::Rc::downgrade(&child), child.document.get());
    drop(child);
    let source = "const child = frames[0]; child.document.querySelector('input').value = 'draft';
        child.location = 'next.html'";
    page.run(source);
    assert_eq!(page.eval("child.document.title"), "Next");
    assert!(matches!(page.host.navigations.borrow().last(), Some(Navigation::Inside { .. })));
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert!(old.upgrade().is_none());
    assert!(!page.world.documents.borrow().contains_key(&document));
}

#[test]
fn frames_go_away_with_all_they_have() {
    common::STRESS.set(200);
    let mut page = Page::new(
        LOG,
        &[("child.html", "<p>text<script>setInterval(() => top.log.push(1), 5); x = [1, 2]</script>")],
    );
    let source = "let n = 0; const next = f => { n += f.contentWindow.x.length; f.remove();
            if (n < 60) frame({ src: 'child.html' }, next); else { log.length = 0; setTimeout(() => console.log(n, log.length), 30) } };
        frame({ src: 'child.html' }, next)";
    assert_eq!(page.run(source), "60 0");
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    let left = page.world.windows.borrow().iter().flatten().count();
    assert!(left <= 2, "{left} windows are left");
}

/// Everything a script may do is slower next to the trees of closed frames, and
/// a window that nothing has any more needs no second look.
#[test]
fn the_trees_of_closed_frames_go_at_once() {
    let child = format!(
        "<div id=list>{}</div><script>window.loose = [document.createElement('div')];
         loose[0].innerHTML = list.innerHTML; x = 1</script>",
        "<p>text</p>".repeat(200)
    );
    let mut page = Page::new(LOG, &[("child.html", &child)]);
    let source = "let n = 0; const next = f => { n += f.contentWindow.x; f.remove();
            if (n < 50) frame({ src: 'child.html' }, next); else setTimeout(() => console.log(n), 30) };
        frame({ src: 'child.html' }, next)";
    assert_eq!(page.run(source), "50");
    page.vm.collect_garbage();
    let windows = page.world.windows.borrow().iter().flatten().count();
    // A frame has more than 800, and an empty document that it starts with.
    let nodes = page.world.document.borrow().len();
    assert!(windows <= 2 && nodes < 2500, "{windows} windows, {nodes} nodes");
}

#[test]
fn frames_go_away_with_what_they_observe() {
    let kinds = [
        "new MutationObserver(tell).observe(document, { childList: true, subtree: true })",
        "new MutationObserver(tell).observe(p, { attributes: true }); p.remove()",
        "new IntersectionObserver(tell).observe(p)",
        "new ResizeObserver(tell).observe(p)",
        "matchMedia('(width > 1px)').addEventListener('change', tell)",
    ];
    for kind in kinds {
        let child = format!("<p id=p>text<script>const p = window.p, tell = () => p; {kind}; x = 1</script>");
        let mut page = Page::new(LOG, &[("child.html", &child)]);
        let source = "let n = 0; const next = f => { n += f.contentWindow.x; f.remove();
                if (n < 20) frame({ src: 'child.html' }, next); else setTimeout(() => console.log(n), 30) };
            frame({ src: 'child.html' }, next)";
        assert_eq!(page.run(source), "20");
        // Trees go once they were not needed twice.
        (0..3).for_each(|_| page.vm.collect_garbage());
        let windows = page.world.windows.borrow().iter().flatten().count();
        let documents = page.world.documents.borrow().len();
        assert!(windows <= 2 && documents <= 2, "{kind}: {windows} windows, {documents} documents");
    }
}

/// Most collections only look at what is new, and here all of these look at
/// nodes and a window that are not.
#[test]
fn new_observers_of_old_nodes_stay() {
    let mut page = Page::new("<p id=p>text</p>", &[]);
    page.run("globalThis.loose = document.createElement('div'); p.title = ''");
    page.vm.collect_garbage();
    page.run(
        "for (const node of [p, loose]) {
            new MutationObserver(() => console.log(node.localName)).observe(node, { attributes: true });
            node.appendChild(document.createElement('b')).mark = node.localName;
        }
        customElements.define('x-new', class extends HTMLElement { connectedCallback() { console.log('new') } });
        for (let i = 0; i < 60; i++) new Array(2e4).fill({ i });",
    );
    let source = "for (let i = 0; i < 60; i++) new Array(2e4).fill({ i });
        console.log(p.lastChild.mark, loose.lastChild.mark); document.body.append(document.createElement('x-new'));
        p.title = loose.title = 'x'";
    assert_eq!(page.run(source), "p div\nnew\np\ndiv");
}

#[test]
fn observers_stay_as_long_as_what_they_look_at() {
    let mut page = Page::new("<p id=p>text</p>", &[]);
    page.run(
        "globalThis.loose = document.createElement('div');
        for (const node of [p, loose]) new MutationObserver(() => console.log(node.localName))
            .observe(node, { attributes: true })",
    );
    (0..3).for_each(|_| page.vm.collect_garbage());
    assert_eq!(page.run("p.title = loose.title = 'x'"), "p\ndiv");
}

#[test]
fn elements_outlive_the_window_that_defined_them() {
    common::STRESS.set(200);
    // `top` is null once the frame is gone, so the log is looked up before.
    let child = "<script>const { log } = top; customElements.define('x-a', class extends HTMLElement {
            connectedCallback() { log.push('in') } disconnectedCallback() { log.push('out') } });
        big = Array(1000).fill(0)</script><x-a></x-a>";
    let mut page = Page::new(LOG, &[("child.html", child)]);
    let source = "let n = 0, kept; const next = f => {
            kept?.remove(); kept = f.contentDocument.querySelector('x-a'); log.length = 0;
            document.body.append(kept); f.remove();
            if (++n < 20) frame({ src: 'child.html' }, next); else setTimeout(() => {
                kept.remove(); document.body.append(kept); console.log(n, log.join()) }, 30) };
        frame({ src: 'child.html' }, next)";
    assert_eq!(page.run(source), "20 out,in,out,in");
    page.run("kept = null; document.querySelector('x-a').remove()");
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    let left = page.world.windows.borrow().iter().flatten().count();
    assert!(left <= 2, "{left} windows are left");
}

#[test]
fn frames_go_away_with_their_custom_elements() {
    common::STRESS.set(200);
    let mut page = Page::new(LOG, &[]);
    let source = "let n = 0; const add = () => frame({ srcdoc: `<x-${n}></x-${n}><script>
            customElements.define('x-${n}', class extends HTMLElement {
                connectedCallback() { top.log.push(this.localName) } })</script>` }, f => {
            f.remove(); if (++n < 100) add(); else console.log(n, log.length, log.at(-1)) });
        add()";
    assert_eq!(page.run(source), "100 100 x-99");
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    let left = page.world.windows.borrow().iter().flatten().count();
    assert!(left <= 2, "{left} windows are left");
}

#[test]
fn others_find_what_is_in_a_window() {
    let markup = "<p id=x>outer</p><iframe srcdoc='<p id=x>inner</p><p id=y></p><iframe name=z></iframe>'></iframe><script>
        onload = () => { const inner = frames[0], own = inner.document;
            console.log(inner[0] === own.querySelector('iframe').contentWindow, inner.z === inner[0], inner[0][0],
                inner.x.textContent, inner.y === own.getElementById('y'), window.y) }</script>";
    assert_eq!(Page::new(markup, &[]).log(), "true true undefined inner true undefined");
}

#[test]
fn windows_have_their_frames_by_number() {
    let markup = "<p id=0></p><p id=4></p><iframe name=3></iframe><iframe name=0></iframe>";
    let mut page = Page::new(markup, &[("child.html", "<iframe></iframe>")]);
    page.run(
        "'use strict'; globalThis.all = document.querySelectorAll('iframe');
         globalThis.fails = act => { try { act(); return 'none' } catch (error) { return error.name } };
         all[1].src = 'child.html'",
    );
    for (source, expected) in [
        ("[window[0] === all[0].contentWindow, window['1'] === all[1].contentWindow]", "true,true"),
        // Names only count where no frame has that number.
        ("[window[3] === window[0], window[4].id, 2 in window, 4294967294 in window]", "true,4,false,false"),
        (
            "[Window.prototype[4].id, Window.prototype[3] === window[0], 1 in Window.prototype]",
            "4,true,false",
        ),
        (
            "Object.entries(Object.getOwnPropertyDescriptor(window, 0)).slice(1)",
            "writable,false,enumerable,true,configurable,true",
        ),
        ("[Object.getOwnPropertyDescriptor(window, 2), Object.keys(window).slice(0, 2)]", ",0,1"),
        ("[0, 2, 4294967294].map(at => Reflect.set(window, at, 1))", "false,false,false"),
        (
            "[0, 2, 4294967294].map(at => Reflect.defineProperty(window, at, { value: 1 }))",
            "false,false,false",
        ),
        (
            "[0, 2, 4294967294].map(at => Reflect.defineProperty(window, at, { get() {} }))",
            "false,false,false",
        ),
        ("[0, 2, 4294967294].map(at => Reflect.deleteProperty(window, at))", "false,true,true"),
        ("[fails(() => { 'use strict'; window[2] = 1 }), window[2] = 1, window[2]]", "TypeError,1,"),
        // These are no indexes.
        (
            "[window[4294967295] = 1, window[4294967295], delete window[4294967295], 4294967295 in window]",
            "1,1,true,false",
        ),
        ("[window[-1] = 2, window[-1], delete window[-1]]", "2,2,true"),
        // The same goes for the windows of frames.
        (
            "[frames[1][0] === frames[1].frames[0], frames[1].length, Reflect.set(frames[1], 0, 1), Reflect.set(frames[1], 1, 1), Object.keys(frames[1])[0]]",
            "true,1,false,false,0",
        ),
        (
            "[Reflect.deleteProperty(frames[1], 0), all[1].contentDocument.querySelector('iframe').remove(), Reflect.deleteProperty(frames[1], 0), 0 in frames[1]]",
            "false,,true,false",
        ),
    ] {
        assert_eq!(page.eval(source), expected, "{source}");
    }
}

#[test]
fn windows_have_what_is_in_them_by_name() {
    let markup = "<iframe name=one></iframe><iframe name=constructor></iframe><iframe name=addEventListener></iframe>
        <p id=7></p><p name=a></p><form name=a></form><img name=a><a name=a></a><b id=a></b><p id=toString></p>";
    let mut page = Page::new(markup, &[]);
    page.run(
        "const names = Object.getPrototypeOf(Window.prototype), all = document.querySelectorAll('iframe');
         const make = (space, tag, attribute, name, of = null) => {
             const node = document.createElementNS(space, tag); node.setAttributeNS(of, attribute, name);
             document.body.append(node); return node };
         const html = 'http://www.w3.org/1999/xhtml', svg = 'http://www.w3.org/2000/svg';",
    );
    for (source, expected) in [
        ("[one === frames[0], names.hasOwnProperty('one')]", "true,true"),
        // These are what every window has.
        ("[constructor === Window, names.hasOwnProperty('constructor')]", "true,false"),
        (
            "[typeof addEventListener, names.hasOwnProperty('addEventListener'), typeof toString]",
            "function,false,function",
        ),
        // Numbers are names too where there is no frame.
        ("[window[1] === frames[1], window[7].id, window[8]]", "true,7,"),
        ("[a instanceof HTMLCollection, Array.from(a, node => node.localName)]", "true,form,img,b"),
        (
            "[make(svg, 'img', 'id', 'c') === window.c, make(svg, 'img', 'name', 'd') === window.d]",
            "true,false",
        ),
        (
            "(make(html, 'p', 'id', 'e', 'urn:x'), make(html, 'img', 'x:name', 'f', 'urn:x'), ['e' in window, 'f' in window])",
            "false,false",
        ),
    ] {
        assert_eq!(page.eval(source), expected, "{source}");
    }
    // Pages of another origin cannot take a name by calling themselves that.
    page.run(
        "all[0].srcdoc = `<script>name = 'own'<\\/script>`; all[2].sandbox = 'allow-scripts';
         all[2].srcdoc = `<script>name = 'other'<\\/script>`",
    );
    assert_eq!(page.eval("[own === frames[0], typeof one, typeof other]"), "true,undefined,undefined");
}

#[test]
fn windows_have_elements_by_name_exactly_while_those_are_there() {
    let mut page = Page::new("<div id=place></div><p id=old></p>", &[]);
    let script = "const p = document.querySelector('p'), log = [];
        // The same place in the code asks every time.
        const look = () => { try { return found === p } catch (error) { return error.name } };
        const step = change => { change(); log.push(look()) };
        step(() => {});
        step(() => p.id = 'found');
        step(() => place.moveBefore(p, null));
        step(() => p.remove());
        step(() => place.append(p));
        step(() => p.id = 'other');
        step(() => p.setAttribute('id', 'found'));
        // Many of them, of which most are gone again, change nothing.
        step(() => {
            for (let i = 0; i < 3000; i++) {
                const other = document.createElement('b');
                other.id = i % 2 ? 'found' : 'b' + i;
                place.append(other);
                other.remove();
            }
        });
        step(() => document.body.innerHTML = '');
        step(() => document.body.append(p));
        console.log(log.join())";
    assert_eq!(
        page.run(script),
        "ReferenceError,true,true,ReferenceError,true,ReferenceError,true,true,ReferenceError,true"
    );
}

#[test]
fn windows_stop_going_elsewhere() {
    let markup = "<script>const add = () => { const f = document.createElement('iframe'); f.src = 'child.html';
            document.body.append(f); return f.contentWindow }; onload = () => {
            const [stopped, written] = [add(), add()];
            stopped.stop(); written.document.open(); written.document.write('<p>own'); written.document.close();
            setTimeout(() => console.log(stopped.location.href, written.document.body.textContent), 50) }</script>";
    assert_eq!(output(markup, &[("child.html", "other")]), "about:blank own");
}

#[test]
fn frames_that_take_too_long_only_stop_themselves() {
    let mut page = Page::new("<iframe src=child.html></iframe>", &[("child.html", "text")]);
    let frame = page.world.open_windows()[1].clone();
    frame.stops.set(3);
    page.run(
        "frames[0].setInterval('for (;;);', 0); let turns = 0;
        const own = setInterval(() => ++turns == 200 && clearInterval(own), 1)",
    );
    page.settle();
    assert!(frame.is_stopped() && !page.world.is_stopped());
    assert_eq!(page.log().matches("took too long").count(), 2, "{}", page.log());
    assert_eq!(page.run("console.log(turns)"), "200");
}

#[test]
fn documents_that_nobody_shows_can_be_written() {
    let mut page = Page::new("<iframe id=f></iframe>", &[]);
    let log = page.run(
        "const gone = f.contentDocument, w = f.contentWindow; f.remove();
         w.addEventListener('x', () => console.log('never'));
         for (const doc of [document.implementation.createHTMLDocument('old'), gone]) {
             doc.write('<!doctype html><p>one<script>console.log(1)</' + 'script>');
             doc.write('<p>two');
             console.log(doc.readyState, doc.compatMode, doc.querySelectorAll('p').length, doc.title);
             doc.close(); doc.open(); doc.close();
             console.log(doc.readyState, doc.compatMode, doc.body.childNodes.length);
         }
         w.dispatchEvent(new Event('x'))",
    );
    let each = "loading CSS1Compat 2 \ncomplete BackCompat 0";
    assert_eq!(log, format!("{each}\n{each}"));
}

#[test]
fn opening_a_document_starts_without_quirks_and_ends_at_once() {
    let mut page = Page::new("<iframe id=f></iframe>", &[]);
    let log = page.run(
        "const doc = f.contentDocument, say = () => console.log(doc.compatMode, doc.readyState);
         say(); doc.open(); say(); doc.write('text'); doc.close(); say()",
    );
    assert_eq!(log, "BackCompat complete\nCSS1Compat loading\nBackCompat interactive");
}

#[test]
fn a_frame_that_is_opened_while_it_loads_does_not_load_again() {
    let mut page = Page::new(LOG, &[]);
    page.run(
        "let count = 0;
         frame({}, f => {
             count++;
             const doc = f.contentDocument;
             doc.open(); doc.write('<body onload=\"parent.log.push(1)\">' + count); doc.close();
         })",
    );
    page.settle();
    assert_eq!(page.eval("[count, log.length, frames[0].document.body.textContent].join()"), "1,1,1");
}

#[test]
fn opening_a_document_stops_the_script_address_it_waits_for() {
    let mut page = Page::new(LOG, &[]);
    page.run(
        "const doc = frame({ src: `javascript:'old'` }).contentDocument;
         doc.open(); doc.write('new'); doc.close()",
    );
    page.settle();
    assert_eq!(page.eval("frames[0].document.body.textContent"), "new");
}

#[test]
fn frames_made_with_a_script_address_load_once_it_ran() {
    let addresses =
        ["'text'", "''", "void parent.log.push('ran')", "1", "new String('x')", "{", "'a%2525' // # ? %0a"];
    let mut markup = String::from(
        "<script>var log = [], texts; const read = () => Array.from(frames, w => w.document.body.textContent).join('|');
         onload = () => { log.push('page'); texts = read() }</script>",
    );
    for (name, address) in addresses.iter().enumerate() {
        markup += &format!(
            "<iframe name=f{name} onload='log.push(this.name)' src=\"javascript:{address}\"></iframe>"
        );
    }
    let mut page = Page::new(&markup, &[]);
    assert_eq!(page.eval("[log.pop(), log.indexOf('ran') < log.indexOf('f2')].join()"), "page,true");
    assert_eq!(page.eval("log.sort().join()"), "f0,f1,f2,f3,f4,f5,f6,ran");
    assert_eq!(page.eval("texts"), "text||||||a%25");
    // After that, only text is another document.
    page.run(
        "log = []; const all = document.querySelectorAll('iframe'); all[0].src = 'javascript:1';
         all[1].src = `javascript:'new'`; frames[2].location = `javascript:''`",
    );
    assert_eq!(page.eval("log.sort().join()"), "f1,f2");
    assert_eq!(page.eval("read()"), "text|new|||||a%25");
}

#[test]
fn pages_wait_for_the_script_addresses_that_they_send_frames_to() {
    let markup = "<iframe name=f></iframe><iframe name=g></iframe><a id=a target=f href=\"javascript:parent.told('link')\"></a>
        <form id=s target=f action=\"javascript:parent.told('form')\"></form>
        <a id=b target=g href=other.html onclick=\"frames[1].location = `javascript:'script'`\"></a>
        <script>var log = [], told = text => { log.push(text) };
        onload = () => log.push('load'); a.click(); s.submit(); b.click(); log.push('end')</script>";
    let mut page = Page::new(markup, &[("other.html", "other")]);
    page.settle();
    // What came last is what shows.
    assert_eq!(page.eval("frames[1].document.body.textContent"), "other");
    assert_eq!(page.eval("[log[0], log.at(-1), log.slice(1, -1).sort()].join()"), "end,load,form,link");
}

#[test]
fn what_a_frame_waits_for_does_not_depend_on_who_is_gone_by_then() {
    // The document that the form is sent to makes way for another one before.
    let markup = "<form id=s method=post target=f action=other.html></form><script>var log = []; onload = () => log.push('page')</script>
        <iframe name=f srcdoc=one onload=\"log.push('frame');
            if (log.length == 1) { this.srcdoc = 'two'; s.submit() }\"></iframe>";
    let mut page = Page::new(markup, &[("other.html", "other")]);
    page.settle();
    assert_eq!(page.log(), "");
    assert_eq!(page.eval("frames[0].document.body.textContent"), "other");
    assert_eq!(page.eval("[log[0], log.at(-1), document.readyState].join()"), "frame,page,complete");
    // The script that writes markup is in a frame that is removed.
    let markup = "<script>var log = []; onload = () => log.push('page')</script><iframe id=e></iframe>
        <iframe id=h srcdoc=\"<script>onload = () => { parent.e.srcdoc = 'new'; parent.h.remove() }</script>\"></iframe>";
    let mut page = Page::new(markup, &[]);
    page.settle();
    assert_eq!(page.eval("frames[0].document.body.textContent + log.join()"), "newpage");
}

#[test]
fn documents_that_scripts_in_addresses_make_keep_the_referrer() {
    // The test server tells every document the whole address, as policies are for
    // the network to apply. Asking again would give each of them something else.
    for policy in ["unsafe-url", "origin", "no-referrer"] {
        let markup = format!("<meta name=referrer content={policy}><iframe src=child.html></iframe>");
        let mut page = Page::new(&markup, &[("child.html", "old")]);
        assert_eq!(page.eval("frames[0].document.referrer"), "https://example.org/dir/page.html");
        page.run("history.replaceState(null, '', 'moved.html'); frames[0].location = `javascript:'new'`");
        let state = "[frames[0].document.body.textContent, frames[0].document.referrer].join()";
        assert_eq!(page.eval(state), "new,https://example.org/dir/page.html", "{policy}");
    }
}

#[test]
fn empty_documents_know_as_much_of_who_asked_for_them_as_another_site_would() {
    let mut page = Page::new("<iframe id=f></iframe>", &[("child.html", "")]);
    assert_eq!(page.eval("frames[0].document.referrer"), "https://example.org/dir/page.html");
    for (go, expected) in [
        ("f.src = 'about:blank'", "https://example.org/"),
        ("f.referrerPolicy = 'no-referrer'; f.src = 'about:blank?2'", ""),
        ("f.referrerPolicy = 'unsafe-url'; f.src = 'about:blank?3'", "https://example.org/dir/page.html"),
        ("f.referrerPolicy = ''; frames[0].location = 'about:blank?4'", "https://example.org/"),
    ] {
        page.run(go);
        assert_eq!(page.eval("frames[0].document.referrer"), expected, "{go}");
    }
}

#[test]
fn objects_can_show_empty_documents() {
    let mut page = Page::new("<body>", &[]);
    let log = page.run(
        "const o = document.createElement('object');
         o.onload = () => console.log('load', o.contentDocument.URL, o.contentWindow.location.ancestorOrigins.length);
         o.data = 'about:blank'; document.body.append(o);
         console.log(frames.length, o.contentWindow === frames[0])",
    );
    assert_eq!(log, "1 true\nload about:blank 1");
    // A picture tells that it is there too, but has no document.
    assert_eq!(page.eval("(o.onload = null, o.data = 'about:blank.png', frames.length)"), "0");
}

#[test]
fn documents_that_go_away_are_hidden() {
    let mut page = Page::new("<iframe id=f src=a.html></iframe>", &[("a.html", "")]);
    let log = page.run(
        "const w = f.contentWindow, doc = w.document;
         const say = e => console.log(e.type, doc.visibilityState, doc.hidden);
         w.onpagehide = w.onunload = doc.onvisibilitychange = say;
         f.remove()",
    );
    assert_eq!(log, "pagehide visible false\nvisibilitychange hidden true\nunload hidden true");
}

#[test]
fn frames_that_never_showed_anything_go_away_in_silence() {
    let mut page = Page::new("<div id=d><iframe></iframe><iframe></iframe></div>", &[]);
    let log = page.run(
        "for (const w of [frames[0], frames[1]]) {
             w.onpagehide = w.onunload = w.document.onvisibilitychange = e => console.log(e.type);
         }
         d.replaceChildren(); console.log(frames.length)",
    );
    assert_eq!(log, "0");
}

#[test]
fn opening_a_document_ends_its_requests_only_if_it_was_going_elsewhere() {
    let resources = [("child.html", "<body>old"), ("other.html", "other"), ("data.txt", "data")];
    // No script asked for the end, so `fetch` fails as without a network.
    for (leaves, expected) in [
        ("", "fetch 4,load,false"),
        ("w.location = 'other.html';", "fetch TypeError,abort,false"),
        (
            "const a = d.createElement('a'); a.href = 'other.html'; d.body.append(a); a.click();",
            "fetch TypeError,abort,false",
        ),
    ] {
        let mut page = Page::new("<iframe src='child.html'></iframe>", &resources);
        page.settle();
        page.run(&format!(
            "const log = [], w = frames[0], d = w.document, x = new w.XMLHttpRequest();
             w.fetch('data.txt').then(r => r.text()).then(t => log.push('fetch ' + t.length), e => log.push('fetch ' + e.name));
             x.open('GET', 'data.txt'); x.onload = x.onabort = e => log.push(e.type); x.send();
             {leaves}
             d.open(); d.write('new'); d.close()"
        ));
        page.settle();
        let state = "[...log.sort((a, b) => b.startsWith('fetch') - a.startsWith('fetch')), d.URL.endsWith('other.html')].join()";
        assert_eq!(page.eval(state), expected, "{leaves}");
        assert_eq!(page.eval("frames[0].document.body.textContent"), "new", "{leaves}");
    }
}

#[test]
fn frames_of_a_page_that_was_left_keep_their_address() {
    let mut page = Page::new(
        "<iframe id=a src=outer.html></iframe>",
        &[
            ("outer.html", "<title>outer</title><iframe src=inner.html></iframe>"),
            ("inner.html", "<title>inner</title>"),
            ("next.html", "<title>next</title>"),
        ],
    );
    page.settle();
    page.run(
        "const node = a.contentDocument.querySelector('iframe'), w = node.contentWindow, d = w.document;
         a.src = 'next.html'",
    );
    page.settle();
    let state = "[a.contentDocument.title, d.open() === d, d.URL, w.location.href].join()";
    let inner = "https://example.org/dir/inner.html";
    assert_eq!(page.eval(state), format!("next,true,{inner},{inner}"));
    page.run("node.remove()");
    assert_eq!(page.eval("d.URL + ' ' + w.location.href"), format!("{inner} about:blank"));
}
