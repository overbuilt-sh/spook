//! When scripts run, and what they find then.

mod common;
use common::{Page, output};

#[test]
fn only_plain_spaces_around_types_do_not_matter() {
    let ways = [
        ("type=' text/javascript\t'", true),
        ("type='text/javascript\u{b}'", false),
        ("type='text/javascript\u{a0}'", false),
        ("type=' '", false),
        ("type=module", true),
        ("type='module '", false),
        ("type=' module'", false),
        ("language=JavaScript1.5", true),
        ("language='javascript '", false),
        ("language=javascript1.6", false),
        ("for=' window' event='onload '", true),
        ("for='\u{a0}window' event=onload", false),
        ("for=window event='onload\u{a0}'", false),
    ];
    for (attributes, runs) in ways {
        let log = output(&format!("<script {attributes}>console.log('ran')</script>"), &[]);
        assert_eq!(log == "ran", runs, "{attributes:?}");
    }
    // Those in pictures never had another way to say what they are.
    let picture = "<svg><script language='javascript1.6'>console.log('ran')</script></svg>";
    assert_eq!(output(picture, &[]), "ran");
}

#[test]
fn scripts_run_in_the_order_of_the_document() {
    let markup = "<!doctype html><title>t</title>
        <script>console.log('inline', document.title, document.body === null)</script>
        <script defer src=defer.js></script>
        <script type=module>console.log('module', import.meta.url.slice(-9))</script>
        <script src=blocking.js></script>
        <p id=p></p>
        <script>
            console.log('after', !!window.p, document.currentScript.previousElementSibling.id);
            document.addEventListener('DOMContentLoaded', () => console.log('ready', document.readyState));
            addEventListener('load', () => console.log('load', document.readyState));
        </script>";
    let resources = [
        ("defer.js", "console.log('defer', document.readyState)"),
        ("blocking.js", "console.log('blocking', document.getElementById('p'))"),
    ];
    assert_eq!(
        output(markup, &resources),
        "inline t true\nblocking null\nafter true p\ndefer interactive\nmodule page.html\n\
         ready interactive\nload complete"
    );
}

#[test]
fn large_scripts_run_in_order_and_throw_as_small_ones_do() {
    // Large enough for other threads to parse them.
    let large = |script: &str| format!("{script}\n{}", "function unused(a) { return a + 1 }\n".repeat(3000));
    let broken = large("console.log('never');").replacen("a + 1", "a +", 1);
    let scripts = [
        ("one.js", large("var one = 'Ω'; console.log('one', document.currentScript.id);")),
        ("two.js", broken),
        ("three.js", large("console.log('three', one, unused(1)); throw new Error('thrown')")),
        ("four.js", large("console.log('four')")),
    ];
    let scripts: Vec<_> = scripts.iter().map(|(name, text)| (*name, text.as_str())).collect();
    let markup = "<script>onerror = (text, file, line) => {
            console.log(text.split(':')[0], file.split('/').pop(), line);
            return true;
        }</script>
        <script defer id=a src=one.js></script><script defer src=two.js></script>
        <script defer src=three.js></script><script src=four.js></script>";
    assert_eq!(
        output(markup, &scripts),
        "four\none a\nUncaught SyntaxError two.js 2\nthree Ω 2\nUncaught Error three.js 1"
    );
}

#[test]
fn promises_right_after_a_script_belong_to_it() {
    let markup = "<script id=one>
            Promise.resolve().then(() => console.log(document.currentScript.id));
            queueMicrotask(() => queueMicrotask(() => console.log(document.currentScript.id)));
            setTimeout(() => console.log(document.currentScript));
        </script><script id=two>console.log(document.currentScript.id)</script>";
    assert_eq!(output(markup, &[]), "one\none\ntwo\nnull");
}

#[test]
fn servers_hear_the_tags_of_the_rules_that_ask() {
    let mut page = Page::new(
        "<!doctype html><script>onerror = () => { console.log('wrong'); return true }</script>",
        &[],
    );
    let mut tags = |sets: &str| {
        page.host.seen.borrow_mut().clear();
        page.run(&format!(
            "for (const text of {sets}) {{
                const script = document.createElement('script');
                script.type = 'speculationrules';
                script.text = JSON.stringify(text);
                document.head.append(script);
            }}"
        ));
        page.settle();
        let seen = page.host.seen.borrow();
        let own = |request: &spook_bindings::Request| {
            let tags = request.headers.iter().find(|(name, _)| name == "Sec-Speculation-Tags");
            format!("{} {}", request.url.path(), tags.map_or("", |(_, tags)| tags))
        };
        seen.iter().map(own).collect::<Vec<_>>().join("; ")
    };
    assert_eq!(tags("[{prefetch: [{urls: ['/a']}, {urls: ['/a#x'], tag: 'null'}]}]"), "/a null, \"null\"");
    let sets = r#"[{tag: 'b', prefetch: [{urls: ['/b'], tag: 'c'}, {urls: ['/b']}]},
        {prefetch: [{urls: ['/b'], tag: 'a"\\'}, {urls: ['/b'], tag: '\n'}, {urls: ['/c'], tag: 1}]}]"#;
    assert_eq!(tags(sets), r#"/b "a\"\\", "b", "c""#);
    assert_eq!(tags("[{tag: 'é', prefetch: [{urls: ['/d']}]}]"), "");
    assert!(page.log().ends_with("wrong"));
}

#[test]
fn pages_hear_that_some_scripts_cannot_be_elsewhere() {
    let markup = "<script>const told = e => console.log(e.type, e.target.type)</script>
        <script type=importmap src=a.json onload=told(event) onerror=told(event)></script>
        <script>
        const rules = document.createElement('script');
        rules.onload = rules.onerror = told;
        [rules.type, rules.src] = ['speculationrules', 'a.json'];
        document.head.append(rules);
        console.log('later')</script>";
    let page = output(markup, &[("a.json", "{}")]);
    let mut lines: Vec<_> = page.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["error importmap", "error speculationrules", "later"]);
}

#[test]
fn modules_import_each_other() {
    let markup = "<script type=importmap>{\"imports\": {\"b\": \"./b.js\"}}</script>
        <script type=module src=a.js></script>";
    let resources = [
        (
            "a.js",
            "import { b } from 'b'; import * as self from './a.js'; console.log(b); export let x; \
                  const c = await import('./c.js'); console.log(c.default);",
        ),
        ("b.js", "export const b = 'from b';"),
        ("c.js", "export default 'from c';"),
    ];
    assert_eq!(output(markup, &resources), "from b\nfrom c");
}

#[test]
fn modules_resolve_and_preload() {
    let markup = "<script type=importmap>{\"imports\": {\"b\": \"./b.js\"}}</script>
        <link rel=modulepreload href=b.js onload=\"console.log('loaded')\">
        <link rel=modulepreload href=missing.js onerror=\"console.log('failed')\">
        <script type=module>
            addEventListener('load', () => {
                const names = ['b', './x.js?a', 'bare'].map(name => {
                    try { return import.meta.resolve(name).replace(/.*\\//, '') } catch (e) { return e.name }
                });
                console.log(names.join());
            });
        </script>";
    // The page does not wait for what is only loaded ahead.
    assert_eq!(output(markup, &[("b.js", "")]), "b.js,x.js?a,TypeError\nloaded\nfailed");
}

/// As in `preload/modulepreload-already-in-module-map.html`.
#[test]
fn modules_that_are_being_imported_preload_with_the_import() {
    let markup = "<script>
            const preload = async href => {
                const imported = import(href).then(() => 'there', () => 'missing');
                const link = document.createElement('link');
                link.rel = 'modulepreload';
                link.href = href;
                const told = new Promise(done => link.onload = link.onerror = e => done(e.type));
                document.head.append(link);
                console.log(await imported, await told);
            };
            preload('./b.js').then(() => preload('./missing.js'));
        </script>";
    assert_eq!(output(markup, &[("b.js", "")]), "there load\nmissing error");
}

/// As in `import-maps/not-overridden` and `import-maps/data-driven`.
#[test]
fn exceptions_of_the_page_are_errors_and_say_so() {
    let mut page = Page::new(
        "<script>onerror = message => { console.log(message); return true }</script>
         <script>throw new DOMException('Wrong', 'TypeError')</script>",
        &[],
    );
    assert_eq!(page.log(), "Uncaught TypeError: Wrong");
    let log = page.run(
        "const made = new DOMException('a', 'AbortError');
         let thrown; try { document.createElement('') } catch (e) { thrown = e }
         for (const e of [made, thrown, new QuotaExceededError('a')])
             console.log(Error.isError(e), e.stack.startsWith(`${e.name}: ${e.message}\\n`),
                 Object.keys(e).length);
         console.log(Error.isError(document), Error.isError(DOMException.prototype), Error.isError(1))",
    );
    assert_eq!(log, "true true 0\ntrue true 0\ntrue true 0\nfalse false false");
}

#[test]
fn later_import_maps_keep_what_was_resolved() {
    let page = |imports: &str, scopes: &str| {
        format!(
            "<script type=module>import './a.js'; import.meta.resolve('./sub/b.js')</script>
            <script type=importmap>{{\"imports\": {{\"one\": \"./one.js\", \"p/\": \"./p/\"}}}}</script>
            <script type=importmap>{{\"imports\": {{{imports}}}, \"scopes\": {{{scopes}}}}}</script>
            <script type=module>
                const names = ['./a.js', './sub/../a.js', './sub/c.js', 'one', 'p/x', 'p/q/x', 'data:text/x'];
                console.log(names.map(name => {{
                    try {{ return import.meta.resolve(name).replace(/.*\\//, '') }} catch {{ return '-' }}
                }}).join());
            </script>"
        )
    };
    let resolve = |imports, scopes| output(&page(imports, scopes), &[("a.js", "")]);
    let usual = "a.js,a.js,c.js,one.js,x,x,x";
    assert_eq!(resolve("", ""), usual);
    // By its name, by its folder, in a scope, and what the map before says.
    assert_eq!(resolve("\"./a.js\": \"./other.js\", \"./sub/../a.js\": \"./more.js\"", ""), usual);
    assert_eq!(resolve("\"./\": \"./other/none.js/\", \"one\": \"./two.js\"", ""), usual);
    assert_eq!(resolve("", "\"./\": {\"./a.js\": \"./other.js\"}"), usual);
    // What nobody asked for yet can change, and longer names go first.
    assert_eq!(resolve("\"./sub/c.js\": \"./new.js\"", ""), "a.js,a.js,new.js,one.js,x,x,x");
    assert_eq!(resolve("\"p/q/\": null", ""), "a.js,a.js,c.js,one.js,x,-,x");
    assert_eq!(resolve("\"p/q/\": \"./file\"", ""), "a.js,a.js,c.js,one.js,x,-,x");
    // Only the addresses of servers and files have folders.
    assert_eq!(resolve("\"data:text/\": \"./sub/new/\"", ""), usual);
    // The last of two names for the same address counts.
    let twice = "\"./sub/c.js\": \"./1.js\", \"./sub/../sub/c.js\": \"./2.js\"";
    assert_eq!(resolve(twice, ""), "a.js,a.js,2.js,one.js,x,x,x");
}

#[test]
fn modules_run_when_it_is_their_turn() {
    let markup = "<script>addEventListener('error', e => { console.log('threw', e.error === self.last); self.last = e.error; e.preventDefault() })</script>
        <script type=module src=throw.js onload=\"console.log('load 1')\"></script>
        <script type=module src=throw.js onload=\"console.log('load 2')\"></script>
        <script type=module async src=throw.js onload=\"console.log('load 3')\"></script>
        <script type=module src=lost.js onload=\"console.log('never')\" onerror=\"console.log('error')\"></script>
        <script type=' module '>console.log('never')</script>";
    let resources = [("throw.js", "console.log('ran'); throw {}"), ("lost.js", "import './missing.js'")];
    let log = output(markup, &resources);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.iter().filter(|line| **line == "ran").count(), 1, "{log}");
    assert_eq!(lines[..2], ["ran", "threw false"], "{log}");
    // The event always comes right after the error.
    let events: Vec<&str> = lines.iter().filter(|line| !line.starts_with("load")).copied().collect();
    assert_eq!(events, ["ran", "threw false", "threw true", "threw true", "error"], "{log}");
    for (at, _) in lines.iter().enumerate().filter(|(_, line)| line.starts_with("threw")) {
        assert!(lines[at + 1].starts_with("load"), "{log}");
    }
}

#[test]
fn failed_modules_are_loaded_again() {
    let mut page = Page::new("<p>", &[]);
    let ask = "import('./later.js').then(m => console.log(m.default), e => console.log(e.name))";
    assert_eq!(page.run(&format!("{ask}; {ask}")), "TypeError\nTypeError");
    let asked =
        |page: &Page| page.host.seen.borrow().iter().filter(|r| r.url.path().ends_with("later.js")).count();
    assert_eq!(asked(&page), 1);
    let later = ("text/javascript".to_owned(), "export default 'here'".to_owned());
    page.host.resources.insert("https://example.org/dir/later.js".to_owned(), later);
    assert_eq!(page.run(ask), "here");
    assert_eq!(page.run(ask), "here");
    assert_eq!(asked(&page), 2);
}

#[test]
fn modules_can_be_styles_and_data() {
    let mut page = Page::new("<p id=p>", &[]);
    for (name, kind, text) in [
        ("a.css", "text/css", "@import 'x.css'; p { color: rgb(1, 2, 3); background: url(i.png) }"),
        ("b.css", "text/plain", "p {}"),
        ("a.json", "application/json", "\u{feff}{\"a\": 1}"),
        ("b.json", "application/json+other", "{}"),
        ("c.json", "application/json", "{"),
    ] {
        page.host.resources.insert(format!("https://example.org/dir/sub/{name}"), (kind.into(), text.into()));
    }
    let log = page.run(
        "const get = (name, type) => import('./sub/' + name, { with: { type } }).then(m => m.default, e => e.name);
         (async () => {
             const sheet = await get('a.css', 'css');
             console.log(sheet instanceof CSSStyleSheet, sheet === await get('a.css', 'css'), sheet.cssRules.length);
             console.log(await get('b.css', 'css'), (await get('a.json', 'json')).a, await get('b.json', 'json'), await get('c.json', 'json'));
         })()",
    );
    assert_eq!(log, "true true 1\nTypeError 1 TypeError SyntaxError");
}

#[test]
fn imports_of_blobs_and_handlers() {
    let mut page = Page::new("<p id=p>", &[("a.js", "export default 'a'")]);
    let log = page.run(
        "const url = URL.createObjectURL(new Blob(['export default 1'], { type: 'text/javascript' }));
         import(url).then(m => console.log(m.default));
         URL.revokeObjectURL(url);
         const gone = URL.createObjectURL(new Blob([''], { type: 'text/javascript' }));
         URL.revokeObjectURL(gone);
         import(gone).catch(e => console.log(e.name));
         p.setAttribute('onclick', \"import('./a.js').then(m => console.log(m.default))\");
         p.click();",
    );
    let mut lines: Vec<&str> = log.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["1", "TypeError", "a"]);
}

#[test]
fn scripts_do_not_run_in_another_document() {
    let mut page = Page::new("<iframe id=f></iframe>", &[("a.js", "console.log('ran')")]);
    let log = page.run(
        "for (const type of ['', 'module']) {
             const s = document.createElement('script');
             s.type = type;
             s.src = 'a.js';
             s.onload = s.onerror = e => console.log(e.type);
             document.body.append(s);
             f.contentDocument.body.append(s);
         }
         const other = document.implementation.createHTMLDocument();
         const inner = document.createElement('script');
         self.check = () => { other.body.append(inner); console.log(document.currentScript === inner, other.currentScript) };
         inner.textContent = 'check()';
         document.body.append(inner);",
    );
    assert_eq!(log, "true null");
}

#[test]
fn rejections_belong_to_their_window() {
    let mut page = Page::new("<iframe id=f></iframe>", &[]);
    let log = page.run(
        "onunhandledrejection = () => console.log('outside');
         f.contentWindow.onunhandledrejection = e => { console.log('inside'); e.preventDefault() };
         f.contentWindow.eval(\"import('bare')\")",
    );
    assert_eq!(log, "inside");
    let log = page.run("const w = f.contentWindow; f.remove(); try { w.eval(\"import('bare')\") } catch {}");
    assert_eq!(log, "");
}

#[test]
fn inserted_scripts_run() {
    let markup = "<body><script>
        const s = document.createElement('script');
        s.textContent = 'console.log(\"inline\")';
        document.body.append(s);
        const e = document.createElement('script');
        e.src = 'x.js';
        e.onload = () => console.log('loaded');
        document.body.append(e);
        const bad = document.createElement('script');
        bad.src = 'missing.js';
        bad.onerror = () => console.log('error');
        document.body.append(bad);
        document.body.insertAdjacentHTML('beforeend', '<script>console.log(\"never\")<\\/script>');
        console.log('end');
        </script>";
    assert_eq!(output(markup, &[("x.js", "console.log('x')")]), "inline\nend\nx\nloaded\nerror");
}

#[test]
fn body_handlers_run_on_load() {
    let markup = "<script>function go() { console.log('loaded') }</script><body onload='go()'>";
    assert_eq!(output(markup, &[]), "loaded");
}

#[test]
fn handlers_do_not_see_themselves_by_their_name() {
    let markup = "<script>function onload(x) { console.log('own', x) }</script><body onload='onload(1)'>";
    assert_eq!(output(markup, &[]), "own 1");
    let markup = "<b id=b onclick='console.log(typeof onclick, this.onclick === onclick, shown())'></b>
        <script>function shown() { return String(b.onclick).split('(')[0] + b.onclick.name } b.click()</script>";
    assert_eq!(output(markup, &[]), "function true function onclickonclick");
}

#[test]
fn written_markup_comes_next() {
    let markup = "<p>a<script>document.write('<b>b</b><script>document.write(\"<i>c</i>\")<\\/script>')</script>d
        <script>console.log(document.querySelector('p').textContent.replace(/document.write[^)]*\\)+|\\s/g, ''))</script>";
    let log = output(markup, &[]);
    assert!(log.contains('b') && log.contains('c') && log.contains('d'), "{log}");
    assert_eq!(Page::new(markup, &[]).eval("document.querySelectorAll('p > b, p > i').length"), "2");
}

#[test]
fn errors_reach_the_window() {
    let markup = "<script>
        onerror = (message, file, line) => { console.log(message, line); return true; };
        addEventListener('unhandledrejection', e => { console.log(e.reason); e.preventDefault(); });
        Promise.reject('no');
        setTimeout(() => { throw new Error('late') });
        null.x;</script><script>syntax error</script>";
    let log = output(markup, &[]);
    assert!(log.contains("Uncaught TypeError") && log.contains("Uncaught SyntaxError"), "{log}");
    assert!(log.contains("\nno") && log.contains("Uncaught Error: late"), "{log}");
}

#[test]
fn errors_in_handlers_and_timers_are_from_the_document() {
    let markup = "<base href=/elsewhere/><p onclick='{'></p><p onclick='nothing;'></p><script>
        onerror = (message, file, line, column) => {
            console.log(message.split(':')[0], file === location.href, line > 0, column > 0);
            return true;
        };
        document.querySelectorAll('p').forEach(p => p.dispatchEvent(new Event('click')));
        setTimeout('{');
        setTimeout('nothing;')</script>";
    let expected = ["SyntaxError", "ReferenceError", "SyntaxError", "ReferenceError"];
    let expected = expected.map(|name| format!("Uncaught {name} true true true"));
    assert_eq!(output(markup, &[]), expected.join("\n"));
}

#[test]
fn errors_that_scripts_report_are_from_where_they_do() {
    let markup = "<iframe></iframe><script src=a.js></script>";
    let script = "
        const tell = name => e => {
            console.log(name, e.message, e.filename.slice(-4), e.lineno, e.colno > 0, e.error);
            e.preventDefault();
        };
        addEventListener('error', tell('page'));
        frames[0].addEventListener('error', tell('frame'));
        try { (() => { throw 1 })() } catch {}
        reportError(2);
        reportError(undefined);
        reportError.call(frames[0], 3);";
    let expected = "page Uncaught 2 a.js 9 true 2\npage Uncaught undefined a.js 10 true undefined\n\
                    frame Uncaught 3 a.js 11 true 3";
    assert_eq!(output(markup, &[("a.js", script)]), expected);
}

#[test]
fn tasks_and_microtasks_take_turns() {
    let markup = "<script>
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = e => console.log('message', e.data.n);
        setTimeout(() => { console.log('timeout'); Promise.resolve().then(() => console.log('then')) }, 0);
        setTimeout((a, b) => console.log('second', a + b), 0, 1, 2);
        requestAnimationFrame(t => console.log('frame', typeof t));
        port2.postMessage({ n: 1 });
        queueMicrotask(() => console.log('micro'));
        new MutationObserver(r => console.log('mutation', r.length)).observe(document, { childList: true, subtree: true });
        document.head.append('x', 'y');
        console.log('sync');</script>";
    let log = output(markup, &[]);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines[..3], ["sync", "micro", "mutation 1"]);
    let at = |text: &str| lines.iter().position(|l| *l == text).unwrap_or_else(|| panic!("{text}: {log}"));
    assert!(at("timeout") < at("then") && at("then") < at("second 3"));
    assert!(at("message 1") > 1 && at("frame number") > 1);
}

#[test]
fn due_timers_keep_their_place_between_messages_and_can_still_be_cancelled() {
    let mut page = Page::new("<!doctype html><p>", &[]);
    let log = page.run(
        "let n=0;
         onmessage=e=>console.log(e.data);
         postMessage('before');
         const interval=setInterval(()=>{
           console.log('tick',++n);
           if(n===2)clearInterval(interval);
         },0);
         setTimeout(()=>{
           clearTimeout(cancelled);
           Promise.resolve().then(()=>console.log('microtask'));
         },0);
         const cancelled=setTimeout(()=>console.log('cancelled'),0);
         postMessage('after');",
    );
    assert_eq!(log, "before\ntick 1\nmicrotask\nafter\ntick 2");
}

#[test]
fn what_came_first_is_heard_first() {
    let mut page = Page::new("<p>", &[("a.txt", "a")]);
    // The answer is there at once, but nobody looks before the script ends.
    let ask =
        "const x = new XMLHttpRequest(); x.open('GET', 'a.txt'); x.onload = () => console.log('answer');";
    page.run(&format!("onmessage = () => console.log('message'); {ask}"));
    assert_eq!(page.run("x.send(); postMessage(1)"), "answer\nmessage");
    assert_eq!(page.run("postMessage(1); x.open('GET', 'a.txt'); x.send()"), "message\nanswer");
}

#[test]
fn endless_scripts_are_stopped() {
    let mut page = Page::start("<p>", &[]);
    page.settle();
    for _ in 0..3 {
        page.world
            .clone()
            .task(&mut page.vm, |cx| _ = cx.vm.run_script("function forever() { for (;;); } forever()", ""));
    }
    assert_eq!(page.log().matches("took too long\n    at forever (").count(), 3);
    // Only what a script does itself counts, and not that it had to wait.
    let is_done = page.world.clone().task(&mut page.vm, |cx| {
        std::thread::sleep(std::time::Duration::from_millis(700));
        cx.vm.run_script("for (let i = 0; i < 1e5; i++);", "").is_ok()
    });
    assert!(is_done);
    assert_eq!(page.log().matches("took too long").count(), 3);
}

#[test]
fn canvas_filters_are_kept_as_written() {
    let mut page = Page::new("<canvas id=c></canvas>", &[]);
    page.run("const g = c.getContext('2d'); const set = v => { g.filter = v; return g.filter; }");
    assert_eq!(page.eval("g.filter"), "none");
    assert_eq!(page.eval("set('blur(  5px)')"), "blur(  5px)");
    for wrong in
        ["'blur(10)'", "'blur 10px'", "'inherit'", "'unset'", "''", "null", "undefined", "'var(--x)'"]
    {
        assert_eq!(page.eval(&format!("set({wrong})")), "blur(  5px)", "{wrong}");
    }
    assert_eq!(page.eval("(g.save(), g.filter = 'none', g.save(), g.filter)"), "none");
    assert_eq!(page.eval("(g.restore(), g.restore(), g.filter)"), "blur(  5px)");
    assert_eq!(page.eval("(g.reset(), g.filter)"), "none");
}

#[test]
fn canvas_filters_change_shapes_and_their_shadows() {
    let mut page = Page::new("<canvas id=c width=100 height=100></canvas>", &[]);
    page.run(
        "const g = c.getContext('2d'), at = (x, y) => [...g.getImageData(x, y, 1, 1).data].join();
         const draw = (filter, more) => { g.reset(); g.filter = filter; more?.(); g.fillRect(10, 10, 20, 20); };",
    );
    page.run("draw('opacity(50%)', () => { g.globalAlpha = 0.5; g.fillStyle = 'red'; })");
    assert_eq!(
        page.eval("at(20, 20).split(',')[0] + ' ' + (Math.abs(at(20, 20).split(',')[3] - 64) < 2)"),
        "255 true"
    );
    assert_eq!(page.eval("at(5, 5)"), "0,0,0,0");
    // The shadow around it includes the one that the filter draws.
    page.run(
        "draw('drop-shadow(10px 10px 0 red)', () => {
             g.shadowColor = 'cyan'; g.shadowOffsetX = g.shadowOffsetY = 20;
         })",
    );
    assert_eq!(
        page.eval("[at(15, 15), at(35, 35), at(45, 45), at(55, 55), at(65, 65)].join(' ')"),
        "0,0,0,255 255,0,0,255 0,255,255,255 0,255,255,255 0,0,0,0"
    );
    // What is outside of the canvas counts too.
    page.run("draw('drop-shadow(2em 0)', () => { g.font = '20px serif'; g.translate(-35, 0); })");
    assert_eq!(page.eval("at(25, 20) + ' ' + at(50, 20)"), "0,0,0,255 0,0,0,0");
    // Pictures and copies too, also without any element.
    page.run(
        "const o = new OffscreenCanvas(4, 4).getContext('2d'); o.fillStyle = 'red'; o.fillRect(0, 0, 4, 4);
         g.reset(); g.filter = 'invert(1)'; g.globalCompositeOperation = 'copy'; g.drawImage(o.canvas, 0, 0);
         o.filter = 'invert(1)'; o.drawImage(o.canvas, 0, 0);",
    );
    assert_eq!(
        page.eval("at(1, 1) + ' ' + at(6, 6) + ' ' + o.getImageData(1, 1, 1, 1).data"),
        "0,255,255,255 0,0,0,0 0,255,255,255"
    );
}

#[test]
fn canvas_paths_are_used_as_they_are() {
    let mut page = Page::new("<canvas id=c width=40 height=40></canvas>", &[]);
    page.run(
        "const g = c.getContext('2d'), at = (x, y) => g.getImageData(x, y, 1, 1).data[3];
         g.rect(0, 0, 10, 10); g.fill(); g.rect(20, 0, 10, 10); g.fill();",
    );
    assert_eq!(
        page.eval("[at(5, 5), at(25, 5), at(15, 5), g.isPointInPath(25, 5), g.isPointInStroke(20, 5)]"),
        "255,255,0,true,true"
    );
    // One that is given leaves the other alone, and has the transform.
    page.run("const p = new Path2D(); p.rect(0, 0, 5, 5); g.translate(0, 20); g.fill(p); g.resetTransform()");
    assert_eq!(
        page.eval(
            "[at(2, 22), at(7, 22), g.isPointInPath(2, 22), g.isPointInPath(p, 2, 2), g.isPointInPath(5, 5)]"
        ),
        "255,0,false,true,true"
    );
    // Arguments are read first, even if that changes the path.
    assert_eq!(
        page.eval("g.isPointInPath(32, { valueOf() { g.beginPath(); g.rect(30, 30, 5, 5); return 32 } })"),
        "true"
    );
}

#[test]
fn canvas_colors_can_be_set_again() {
    let mut page = Page::new("<canvas id=c width=2 height=2></canvas>", &[]);
    page.run("const g = c.getContext('2d'), set = v => { g.fillStyle = v; return g.fillStyle };");
    assert_eq!(
        page.eval(
            "[set('lime'), set('blue'), set('lime'), set('LIME'), set('no'), set('blue'), set('no')].join()"
        ),
        "#00ff00,#0000ff,#00ff00,#00ff00,#00ff00,#0000ff,#0000ff"
    );
    assert_eq!(
        page.eval(
            "(() => { let s; for (let i = 0; i < 300; i++) s = set(`rgb(${i % 200}, 0, 0)`); return s })()"
        ),
        "#630000"
    );
}

#[test]
fn canvas_colors_keep_their_space() {
    let mut page = Page::new("<canvas id=c width=2 height=2></canvas>", &[]);
    page.run(
        "const g = c.getContext('2d');
         const all = ['fillStyle', 'strokeStyle', 'shadowColor'];
         const set = v => { for (const n of all) g[n] = v; return new Set(all.map(n => g[n])).size === 1 ? g.fillStyle : 'mixed'; };",
    );
    for (written, expected) in [
        ("color-mix(in srgb, red, blue)", "color(srgb 0.5 0 0.5)"),
        ("color(srgb none -1 2 / 3)", "color(srgb none -1 2)"),
        ("color(display-p3 0.96 0.76 0.79 / 0.5)", "color(display-p3 0.96 0.76 0.79 / 0.5)"),
        ("lab(29% 39 20)", "lab(29 39 20)"),
        ("rgb(300 none 400)", "#ff00ff"),
        ("color-mix(in srgb, red)x", "#ff00ff"),
        ("transparent", "rgba(0, 0, 0, 0)"),
    ] {
        assert_eq!(page.eval(&format!("set('{written}')")), expected, "{written}");
    }
    page.run("g.fillStyle = 'color-mix(in srgb, red, blue)'; g.fillRect(0, 0, 2, 2)");
    assert_eq!(page.eval("[...g.getImageData(0, 0, 1, 1).data]"), "128,0,128,255");
}

#[test]
fn canvases_check_what_they_are_given() {
    let mut page =
        Page::new("<canvas id=c width=20 height=20><button id=b>b</button></canvas><button id=o>o", &[]);
    page.run(
        "const g = c.getContext('2d'), attempt = f => { try { return String(f()) } catch (e) { return e.name } };
         const at = (x, y) => [...g.getImageData(x, y, 1, 1).data].join();",
    );
    assert_eq!(
        page.run(
            "console.log(attempt(() => g.arc(NaN, 0, -1, 0, 1)), attempt(() => g.arc(0, 0, -Infinity, 0, 1)),
                attempt(() => g.arc(0, 0, -1, 0, 1)), attempt(() => g.arcTo(0, 0, 1, 1, -1)),
                attempt(() => g.ellipse(0, 0, 1, -1, 0, 0, 1)));
             let n = 0; g.arc(0, 0, { valueOf() { n++; return 1 } }, 0, 1); console.log(n)"
        ),
        "undefined undefined IndexSizeError IndexSizeError IndexSizeError\n1"
    );
    assert_eq!(
        page.run(
            "console.log(attempt(() => g.createImageData(null)), attempt(() => g.createImageData(Infinity, 1)),
                attempt(() => g.getImageData(1, 0xffffffff, 1, 1)), attempt(() => g.getImageData(0, 0, 0, 1)),
                attempt(() => g.putImageData(g.createImageData(1, 1), NaN, 0)),
                attempt(() => new ImageData(new Uint8Array(8), 1, 2)),
                attempt(() => new ImageData(new Uint8ClampedArray(8), 1, 2).height),
                attempt(() => new ImageData(2, 3, { colorSpace: 'srgb' }).height))"
        ),
        "TypeError TypeError TypeError IndexSizeError TypeError TypeError 2 3"
    );
    // Far away in both directions, and folded into nothing.
    assert_eq!(
        page.run(
            "const hit = (scale) => { g.save(); g.scale(scale, scale); g.beginPath(); g.rect(-10, -10, 20, 20);
                 const is = g.isPointInPath(0, 0); g.restore(); return is };
             console.log(hit(Number.MAX_VALUE), hit(1), hit(0))"
        ),
        "true true false"
    );
    // A stop in the color of no element.
    assert_eq!(
        page.run(
            "c.style.color = 'red'; const l = g.createLinearGradient(0, 0, 20, 0); l.addColorStop(0, 'currentColor');
             g.fillStyle = l; g.fillRect(0, 0, 20, 20); console.log(at(5, 5))"
        ),
        "0,0,0,255"
    );
    // Only what is in the canvas and has the focus gets a ring.
    assert_eq!(
        page.run(
            "g.reset(); g.rect(5, 5, 10, 10); const ring = e => { g.drawFocusIfNeeded(e); return at(5, 10) != '0,0,0,0' };
             o.focus(); console.log(ring(o), ring(b)); b.focus(); console.log(ring(b))"
        ),
        "false false\ntrue"
    );
}

#[test]
fn rectangles_are_filled_the_same_in_any_way() {
    let mut page = Page::new("<canvas id=c width=20 height=20>", &[]);
    page.run(
        "const g = c.getContext('2d'); g.fillStyle = '#123456';
         const at = (x, y) => [...g.getImageData(x, y, 1, 1).data].join();
         const clean = () => { g.reset(); g.fillStyle = '#123456'; };",
    );
    // Beyond the edges, backwards, moved and scaled.
    assert_eq!(page.run("g.fillRect(-5, -5, 8, 8); console.log(at(2, 2), at(3, 3))"), "18,52,86,255 0,0,0,0");
    assert_eq!(
        page.run("clean(); g.fillRect(9, 9, -4, -4); console.log(at(5, 5), at(9, 9), at(4, 4))"),
        "18,52,86,255 0,0,0,0 0,0,0,0"
    );
    assert_eq!(
        page.run("clean(); g.setTransform(2, 0, 0, 2, 4, 4); g.fillRect(1, 1, 2, 2); console.log(at(5, 5), at(6, 6), at(9, 9), at(10, 10))"),
        "0,0,0,0 18,52,86,255 18,52,86,255 0,0,0,0"
    );
    // Half pixels, clips and alpha still count.
    assert_eq!(
        page.run("clean(); g.fillRect(0.5, 0, 1, 1); console.log(at(0, 0).split(',')[3] < 200)"),
        "true"
    );
    assert_eq!(
        page.run(
            "clean(); g.rect(0, 0, 2, 2); g.clip(); g.fillRect(0, 0, 9, 9); console.log(at(1, 1), at(5, 5))"
        ),
        "18,52,86,255 0,0,0,0"
    );
    assert_eq!(
        page.run("clean(); g.globalAlpha = 0.5; g.fillRect(0, 0, 9, 9); console.log(at(1, 1).split(',')[3])"),
        "128"
    );
    // What is not a number is made one, once.
    assert_eq!(
        page.run("clean(); let n = 0; g.fillRect({ valueOf() { n++; return 0 } }, 0, '4', 4); console.log(n, at(3, 3))"),
        "1 18,52,86,255"
    );
}

#[test]
fn a_script_that_a_loaded_script_writes_runs_before_the_rest() {
    let markup = "<script src=a.js></script><script>console.log('c', document.querySelectorAll('meta').length)</script>";
    let resources = [
        ("a.js", "console.log('a'); document.write('<script src=b.js><\\/script><meta>')"),
        ("b.js", "console.log('b', document.querySelectorAll('meta').length)"),
    ];
    assert_eq!(output(markup, &resources), "a\nb 0\nc 1");
}

#[test]
fn an_observer_can_replace_the_document_before_a_script_runs() {
    let markup = "<script>new MutationObserver((records, observer) => {
            if (!records.some(r => [...r.addedNodes].some(n => n.id === 'never'))) return;
            observer.disconnect();
            document.write('new');
            document.close();
        }).observe(document, { childList: true, subtree: true })</script>
        old<script id=never>console.log('ran')</script>";
    let mut page = Page::new(markup, &[]);
    page.settle();
    assert_eq!(page.log(), "");
    assert_eq!(page.eval("document.body.textContent"), "new");
}

#[test]
fn observers_hear_of_the_last_elements_before_the_page_is_ready() {
    let markup = "<body><script>
        customElements.define('x-a', class extends HTMLElement {
            constructor() { super(); console.log('made') }
        });
        new MutationObserver(records => console.log(records.map(r => r.addedNodes[0].localName).join('+')))
            .observe(document.body, { childList: true, subtree: true });
        document.addEventListener('DOMContentLoaded', () => console.log('ready'));
        </script><b><x-a></x-a></b><i></i>";
    assert_eq!(output(markup, &[]), "b\nmade\nx-a+i\nready");
}

#[test]
fn rejections_can_be_handled_late() {
    let mut page = Page::new("<body>", &[]);
    let log = page.run(
        "onunhandledrejection = e => { console.log(e.type, e.reason, e.cancelable); e.preventDefault() };
         onrejectionhandled = e => console.log(e.type, e.reason, e.cancelable, e.promise === late);
         var late = Promise.reject(1), soon = Promise.reject(2);
         soon.catch(() => {});
         setTimeout(() => late.catch(() => console.log('caught')), 10)",
    );
    assert_eq!(log, "unhandledrejection 1 true\ncaught\nrejectionhandled 1 false true");
}

#[test]
fn events_say_what_they_were_made_with() {
    let mut page = Page::new("<body>", &[]);
    let log = page.run(
        "const fails = f => { try { f(); return false } catch (e) { return e instanceof TypeError } };
         console.log(new ErrorEvent('error').error, new ErrorEvent('error', { error: null }).error,
             new PromiseRejectionEvent('x', { promise: Promise.resolve() }).reason);
         const { port1 } = new MessageChannel(), given = [port1];
         const e = new MessageEvent('message', { ports: given, source: window });
         console.log(e.ports === e.ports, e.ports !== given, Object.isFrozen(e.ports), e.ports[0] === port1,
             e.source === window, MessageEvent.length, e.initMessageEvent.length);
         console.log(fails(() => new MessageEvent('x', { ports: null })),
             fails(() => new MessageEvent('x', { ports: [1] })), fails(() => new MessageEvent('x', { source: {} })));
         const before = e.ports; e.initMessageEvent('y');
         console.log(e.ports.length, e.ports !== before, e.source)",
    );
    assert_eq!(log, "undefined null undefined\ntrue true true true true 1 1\ntrue true true\n0 true null");
}

#[test]
fn handlers_only_become_code_where_scripts_run() {
    let mut page =
        Page::new("<form id=form><img onclick='console.log(elements === form.elements)'></form>", &[]);
    let log = page.run(
        "document.querySelector('img').click();
         const other = document.implementation.createHTMLDocument();
         other.body.innerHTML = `<p onclick=\"console.log('never')\">`;
         const p = other.querySelector('p');
         console.log(p.onclick); p.click();
         p.onclick = () => console.log('function'); p.click();
         const body = document.createElement('body');
         body.setAttribute('onerror', 'console.log(arguments.length)');
         document.body.replaceWith(body);
         dispatchEvent(new ErrorEvent('error'))",
    );
    assert_eq!(log, "true\nnull\nfunction\n5");
}

#[test]
fn listeners_hear_of_errors_before_promises_go_on() {
    let markup = "<script>
        addEventListener('error', e => {
            console.log('first'); e.preventDefault(); Promise.resolve().then(() => console.log('then'));
        });
        addEventListener('error', () => console.log('second'));
        </script>
        <script>queueMicrotask(() => console.log('job')); console.log('body'); throw 1</script>
        <script>setTimeout(\"queueMicrotask(() => console.log('later job')); throw 2\")</script>";
    let expected = "body\nfirst\nsecond\njob\nthen\nfirst\nsecond\nlater job\nthen";
    assert_eq!(output(markup, &[]), expected);
}

#[test]
fn scripts_that_did_not_run_do_with_another_address() {
    let resources = [("a.js", "console.log('a')"), ("b.js", "console.log('b')")];
    let mut page = Page::new("<body>", &resources);
    let start = "const s = document.createElement('script'); s.type = 'other'; s.src = 'a.js';
                 document.body.append(s); s.type = ''";
    assert_eq!(page.run(start), "");
    assert_eq!(page.run("s.removeAttribute('src')"), "");
    assert_eq!(page.run("s.type = 'other'; s.src = 'a.js'; s.type = ''; s.src = 'b.js'"), "b");
    assert_eq!(page.run("s.src = 'a.js'"), "");
}
