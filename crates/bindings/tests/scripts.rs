//! When scripts run, and what they find then.

mod common;
use common::{Page, output};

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
fn promises_right_after_a_script_belong_to_it() {
    let markup = "<script id=one>
            Promise.resolve().then(() => console.log(document.currentScript.id));
            queueMicrotask(() => queueMicrotask(() => console.log(document.currentScript.id)));
            setTimeout(() => console.log(document.currentScript));
        </script><script id=two>console.log(document.currentScript.id)</script>";
    assert_eq!(output(markup, &[]), "one\none\ntwo\nnull");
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
