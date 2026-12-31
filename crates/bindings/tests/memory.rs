//! Everything that scripts can reach stays, and everything else goes.

mod common;
use common::{Page, STRESS};
use std::rc::Rc;

const FLOW: &str = "<!doctype html><div id=root><form id=f><input name=a value=1><select name=s><option>x</select></form></div>
    <script src=a.js></script><script type=module src=m.js></script>";

const SCRIPT: &str = "
    const seen = [];
    class Own extends HTMLElement {
        static observedAttributes = ['n'];
        constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<p><slot></slot></p>'; }
        connectedCallback() { seen.push('in') }
        attributeChangedCallback(...a) { seen.push(a[2]) }
    }
    customElements.define('own-own', Own);
    new MutationObserver(r => seen.push(r.length)).observe(root, { childList: true, subtree: true, attributes: true });
    root.addEventListener('click', e => seen.push(e.target.localName, e.composedPath().length), { once: true });
    root.insertAdjacentHTML('beforeend', '<own-own n=1><b class=x>t</b></own-own>');
    root.querySelector('b').click();
    const range = document.createRange();
    range.selectNodeContents(root.querySelector('b'));
    seen.push(range.toString(), range.getClientRects().length);
    const channel = new MessageChannel();
    channel.port1.onmessage = e => seen.push(e.data.list.length);
    channel.port2.postMessage({ list: [1, 2, { a: new Map([[1, 2]]) }] });
    setTimeout((a, b) => seen.push(a + b), 1, 'x', 'y');
    requestAnimationFrame(() => seen.push('frame'));
    const signal = AbortSignal.any([AbortSignal.timeout(5)]);
    signal.onabort = () => seen.push(signal.reason.name);
    fetch('d.json').then(r => r.clone().json()).then(j => seen.push(j.a));
    const x = new XMLHttpRequest(); x.open('GET', 'd.json'); x.onload = () => seen.push(x.responseText.length); x.send();
    seen.push([...new FormData(f)].join(';'), [...new URLSearchParams('a=1&b=2').keys()].join());
    seen.push(structuredClone([{ a: [1n, new Date(0)] }])[0].a.length);
    seen.push(root.querySelector('own-own').shadowRoot.innerHTML, getComputedStyle(root).display);
    const all = async s => { const list = []; for await (const c of s) list.push(c); return list };
    const push = (name, s) => all(s).then(l => seen.push(name + l.map(c => c.length ?? c.n)), e => seen.push(name + e));
    const count = { pull(c) { this.n = (this.n ?? 0) + 1; c.enqueue({ n: this.n }); if (this.n > 5) c.close() } };
    const [one, two] = new ReadableStream({ ...count }).tee();
    push('one', one.pipeThrough(new TransformStream({ transform: (c, t) => t.enqueue({ n: c.n * 2 }) })));
    push('two', two);
    push('from', ReadableStream.from([['a'], ['b', 'c']]));
    push('text', new Blob(['x'.repeat(100000)]).stream().pipeThrough(new TextDecoderStream()).pipeThrough(new TextEncoderStream()));
    const [left, right] = new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 8, n: 0,
        pull(c) { c.byobRequest.view[0] = this.n; c.byobRequest.respond(1); if (++this.n > 3) c.close() } }).tee();
    push('left', left);
    (async r => { let v = new Uint8Array(4), s = ''; for (;;) { const { value, done } = await r.read(v); if (done) break;
        s += value.join('') + ','; v = new Uint8Array(value.buffer) } seen.push('right' + s) })(right.getReader({ mode: 'byob' }));
    const body = new Response(new ReadableStream({ start(c) { c.enqueue(new Uint8Array(3)); c.close() } }));
    body.clone().arrayBuffer().then(b => seen.push('clone' + b.byteLength));
    body.textStream().pipeTo(new WritableStream({ write(c) { seen.push('sink' + c.length) } }), { signal }).catch(e => seen.push(e));
    new ReadableStream().pipeTo(new WritableStream(), { signal }).catch(e => seen.push('stopped ' + e.name));
    root.style.color = 'red';
    seen.push(root.cloneNode(true).querySelectorAll('*').length, document.createTreeWalker(root).nextNode().id);
    globalThis.done = () => seen.sort().join('|');
";

fn flow() -> String {
    let resources = [
        ("a.js", SCRIPT),
        ("m.js", "import './n.js';"),
        ("n.js", "globalThis.n = 1"),
        ("d.json", "{\"a\": 7}"),
    ];
    let mut page = Page::new(FLOW, &resources);
    let result = page.eval("done()");
    assert_eq!(page.eval("n"), "1");
    result
}

#[test]
fn collecting_at_any_time_changes_nothing() {
    let expected = flow();
    assert!(expected.contains("frame") && expected.contains("TimeoutError"), "{expected}");
    for part in
        ["one2,4,6,8,10,12", "two1,2,3,4,5,6", "from1,2", "left1,1,1,1", "right0,1,2,3,", "clone3", "sink3"]
    {
        assert!(expected.contains(part), "{part} in {expected}");
    }
    for stress in [1, 7] {
        STRESS.set(stress);
        assert_eq!(flow(), expected);
    }
}

#[test]
fn a_closed_page_leaves_nothing() {
    let page = Page::new(FLOW, &[("a.js", SCRIPT)]);
    let (world, host) = (Rc::downgrade(&page.world), Rc::downgrade(&page.host));
    drop(page);
    assert_eq!((world.strong_count(), host.strong_count()), (0, 0));
}

#[test]
fn closed_windows_go_while_the_page_waits() {
    let mut page = Page::new("<iframe srcdoc='<p>text'></iframe>", &[]);
    let realm = page.world.open_windows()[1].realm;
    let garbage = "for (let i = 0; i < 100000; i++) [i, { i }];";
    page.run(&format!("document.querySelector('iframe').remove(); {garbage}"));
    page.settle();
    assert!(page.world.window_in(realm).is_none(), "nobody has it any more");

    // What scripts still have stays.
    page.run("document.body.innerHTML = '<iframe srcdoc=\"<p>text\"></iframe>'");
    page.settle();
    page.run(&format!(
        "globalThis.kept = document.querySelector('iframe').contentDocument;
         document.querySelector('iframe').remove(); {garbage}"
    ));
    page.settle();
    assert_eq!(page.eval("kept.querySelector('p').textContent"), "text");
}

#[test]
fn a_reused_global_keeps_its_scheduler_but_not_the_old_documents_work() {
    let mut page = Page::new("<iframe></iframe>", &[]);
    let child = page.world.open_windows()[1].clone();
    let log = page.run(
        "const frame = document.querySelector('iframe');
         const child = frame.contentWindow, schedulerBefore = child.scheduler;
         const controller = new TaskController();
         schedulerBefore.postTask(() => console.log('old'), {
             signal: controller.signal, delay: 60000
         }).catch(() => console.log('old abort'));
         frame.srcdoc = '<input>';",
    );
    assert_eq!(log, "");
    let current = page.world.open_windows()[1].clone();
    assert_eq!(child.realm, current.realm);
    assert!(!Rc::ptr_eq(&child, &current));
    drop(child);
    page.vm.collect_garbage();
    assert_eq!(
        page.run(
            "controller.abort();
             console.log(child.scheduler === schedulerBefore);
             child.scheduler.postTask(() => console.log('new')).catch(e => console.log(e.name));",
        ),
        "true\nnew"
    );
}

#[test]
fn scheduled_continuations_keep_their_signal_across_collection() {
    for stress in [0, 1, 7] {
        STRESS.set(stress);
        let mut page = Page::new("", &[]);
        assert_eq!(
            page.run(
                r#"
                const controller = new TaskController();
                TaskSignal.any([], {priority: controller.signal}).onprioritychange =
                    e => console.log(e.previousPriority);
                const resumed = Promise.withResolvers();
                scheduler.postTask(async () => {
                    await resumed.promise;
                    try { await scheduler.yield() } catch (e) { console.log(e) }
                }, {signal: TaskSignal.any([controller.signal])});
                "#
            ),
            ""
        );
        page.vm.collect_garbage();
        assert_eq!(
            page.run("controller.setPriority('background'); controller.abort('gone'); resumed.resolve()"),
            "user-visible\ngone"
        );
    }
}

#[test]
fn the_console_tells_when_memory_ends_a_script() {
    common::HEAP.set(32 << 20);
    let mut page = Page::new("", &[]);
    let message = "error: A script was stopped because the page uses too much memory\n    at fill (";
    page.run("addEventListener('error', () => console.log('caught'))");
    // Many small objects, and a few large ones between two collections.
    for source in ["for (;;) all.push({ a: 1 })", "for (;;) all.push('x'.repeat(1 << 20) + all.length)"] {
        let log = page.run(&format!(
            "globalThis.all = []; function fill() {{ {source} }}
                try {{ fill() }} catch {{ console.log('caught') }}"
        ));
        assert!(log.starts_with(message) && !log.contains("caught"), "{source}: {log}");
        assert_eq!(page.run("all = null; console.log('next')"), "next");
    }
}
