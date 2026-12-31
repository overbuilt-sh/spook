//! Scripts on other threads, and messages between them.

mod common;

use common::{Page, STRESS, output};
use spook_net::{Credentials, Mode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Runs a script in a page, where `inside` makes a worker from the text of a function.
fn run(source: &str) -> String {
    let mut page = Page::new("", &[("empty.js", "")]);
    page.run(&format!(
        "const inside = (f, options) => new Worker(URL.createObjectURL(new Blob([`(${{f}})()`],
             {{ type: 'text/javascript' }})), options);
         {source}"
    ))
}

#[test]
fn workers_answer_messages() {
    let page = "<script>const w = new Worker('w.js', { name: 'n' });
        w.postMessage({ list: [1, 2], when: new Date(5) });
        w.onmessage = e => console.log(e.data, e.origin === '', e.source, e.target === w)</script>";
    let worker =
        "onmessage = e => postMessage([e.data.list.length, e.data.when.getTime(), name, self === this,
        self instanceof DedicatedWorkerGlobalScope, typeof window, typeof document, typeof Worker,
        location.href, String(location), navigator.language, typeof navigator.javaEnabled].join(' '))";
    assert_eq!(
        output(page, &[("w.js", worker)]),
        "2 5 n true true undefined undefined function https://example.org/dir/w.js \
         https://example.org/dir/w.js en-US undefined true null true"
    );
}

#[test]
fn scopes_have_the_right_interfaces() {
    let source = "const w = inside(() => {
        const names = ['Window', 'Document', 'Node', 'Navigator', 'SharedWorker', 'WorkerNavigator', 'Blob',
            'WorkerLocation', 'DedicatedWorkerGlobalScope', 'SharedWorkerGlobalScope', 'EventTarget', 'fetch',
            'requestIdleCallback', 'localStorage', 'setTimeout', 'importScripts', 'MessageChannel'];
        postMessage(names.filter(n => n in self).join(' '));
        const own = Object.getPrototypeOf(self);
        postMessage([Object.getPrototypeOf(own) === WorkerGlobalScope.prototype, String(self),
            self.hasOwnProperty('postMessage')].join(' '));
      }); w.onmessage = e => console.log(e.data);
      console.log(typeof WorkerGlobalScope, typeof WorkerNavigator)";
    assert_eq!(
        run(source),
        "undefined undefined\nWorkerNavigator Blob WorkerLocation DedicatedWorkerGlobalScope EventTarget \
         fetch setTimeout importScripts MessageChannel\ntrue [object DedicatedWorkerGlobalScope] true"
    );
}

#[test]
fn workers_load_fonts() {
    let page = "<script>new Worker('w.js').onmessage = e => console.log(e.data)</script>";
    let worker = "const said = [fonts === self.fonts, fonts.size, fonts instanceof FontFaceSet];
        const missing = new FontFace('A', 'url(missing.ttf), url(broken.ttf)'), given = new FontFace('B', new Uint8Array(9));
        fonts.add(missing); fonts.add(given); said.push(fonts.size, missing.status, given.status);
        fonts.onloadingerror = e => { said.push(e.fontfaces.length, e.fontfaces[0].family);
            postMessage(said.join(' ')) };
        const context = new OffscreenCanvas(9, 9).getContext('2d'); context.font = '10px A, sans-serif';
        // Text asks for the font on its own.
        said.push(context.measureText('abc').width > 0);
        missing.loaded.catch(e => said.push(e.name, missing.status));
        fonts.ready.then(all => said.push(all === fonts))";
    assert_eq!(
        output(page, &[("w.js", worker), ("broken.ttf", "no font")]),
        "true 0 true 2 unloaded error true NetworkError error true 1 A"
    );
}

#[test]
fn classic_workers_import_modules_of_other_sites_and_have_no_say_about_credentials() {
    let page = "<script>const w = new Worker('w.js', { credentials: 'omit' });
        w.onmessage = e => console.log(e.data)</script>";
    let worker =
        "import('https://other.example/m.js').then(m => postMessage(m.default), e => postMessage(e.name))";
    let mut page = Page::start(page, &[("w.js", worker)]);
    let module = ("text/javascript".to_owned(), "export default 'came'".to_owned());
    page.host.resources.insert("https://other.example/m.js".to_owned(), module);
    page.settle();
    assert_eq!(page.log(), "came");
    let seen = page.host.seen.borrow();
    let script = seen.iter().find(|request| request.url.path().ends_with("/w.js")).unwrap();
    assert_eq!((script.mode, script.credentials), (Mode::SameOrigin, Credentials::SameOrigin));
    let asked = page.host.resources.1.lock().unwrap();
    let module = asked.iter().find(|request| request.url.path() == "/m.js").unwrap();
    assert_eq!((module.mode, module.credentials), (Mode::Cors, Credentials::SameOrigin));
}

#[test]
fn errors_reach_the_page() {
    let source = "const w = inside(() => { onmessage = () => { throw new TypeError('bad') } });
        w.onerror = e => { console.log(e.constructor.name, e.message, e.lineno, e.error); e.preventDefault() };
        w.postMessage(1);
        const missing = new Worker('missing.js');
        missing.onerror = e => console.log('missing', e.constructor.name);";
    let mut lines: Vec<String> = run(source).lines().map(str::to_owned).collect();
    lines.sort();
    assert_eq!(lines, ["ErrorEvent Uncaught TypeError: bad 1 null", "missing Event"]);
    assert_eq!(
        run("try { new Worker('http://[') } catch (e) { console.log(e.name) }
             new Worker('https://other.example/w.js').onerror = e => console.log(e.type)"),
        "SyntaxError\nerror"
    );
    let unhandled = run("inside(() => { throw new Error('alone') })");
    assert!(unhandled.starts_with("error: Uncaught Error: alone"), "{unhandled}");
}

#[test]
fn errors_come_after_messages_and_to_the_window_of_the_worker() {
    let busy = "for (const end = performance.now() + 200; performance.now() < end;);";
    let worker = "inside(() => { postMessage('first'); throw new Error('bad') })";
    // Both are there once the page has time for them.
    let source = format!(
        "const w = {worker}; w.onmessage = e => console.log(e.data);
         w.onerror = e => {{ console.log(e.message); e.preventDefault() }}; {busy}"
    );
    assert_eq!(run(&source), "first\nUncaught Error: bad");
    let source = "onerror = () => { console.log('outside'); return true };
         const f = document.body.appendChild(document.createElement('iframe')), own = f.contentWindow;
         own.onerror = message => { console.log('frame', message); return true };
         new own.Worker(URL.createObjectURL(new Blob([\"throw new Error('bad')\"])))";
    assert_eq!(run(source), "frame Uncaught Error: bad");
    // Nobody hears of one that was terminated.
    let source = format!(
        "const w = {worker}; w.onerror = () => console.log('late');
         w.onmessage = e => {{ console.log(e.data); w.terminate() }}; {busy}"
    );
    assert_eq!(run(&source), "first");
}

#[test]
fn busy_workers_can_be_ended() {
    let source = "const w = inside(() => { postMessage('up'); for (;;); });
        w.onmessage = e => { console.log(e.data); w.terminate(); w.postMessage(1); console.log('over') }";
    assert_eq!(run(source), "up\nover");
    // The page goes away while one runs.
    let source = "inside(() => { postMessage('up'); for (;;); }).onmessage = e => { console.log(e.data); }";
    let mut page = Page::start("", &[]);
    page.world.clone().task(&mut page.vm, |cx| {
        let made = format!(
            "const inside = f => new Worker(URL.createObjectURL(new Blob([`(${{f}})()`]))); {source}"
        );
        assert!(cx.vm.run_script(&made, "test.js").is_ok());
    });
}

#[test]
fn workers_close_themselves() {
    let source = "const w = inside(() => { setInterval(() => postMessage('tick'), 1); let n = 0;
            onmessage = () => { close(); postMessage('last') } });
        let n = 0; w.onmessage = e => { if (++n == 2) w.postMessage(1); if (e.data == 'last') console.log('last') }";
    assert_eq!(run(source), "last");
}

#[test]
fn ports_and_buffers_move_between_threads() {
    let source = "const w = inside(() => { onmessage = e => { const [port] = e.ports;
            port.onmessage = e => { const bytes = new Uint8Array(e.data); bytes[0]++;
                port.postMessage(e.data, [e.data]) };
            port.postMessage('ready') } });
        const { port1, port2 } = new MessageChannel(), buffer = new ArrayBuffer(3);
        w.postMessage('take', [port2]);
        port1.onmessage = e => { if (e.data == 'ready') { port1.postMessage(buffer, [buffer]);
            console.log('sent', buffer.byteLength) } else console.log(new Uint8Array(e.data).join()) }";
    assert_eq!(run(source), "sent 0\n1,0,0");
    // One that went to and fro still has its messages, in order.
    let source = "const w = inside(() => { onmessage = e => postMessage(0, e.ports) });
        const { port1, port2 } = new MessageChannel();
        port1.postMessage(1); w.postMessage('', [port2]); port1.postMessage(2);
        w.onmessage = e => { e.ports[0].onmessage = e => console.log(e.data); port1.postMessage(3) }";
    assert_eq!(run(source), "1\n2\n3");
    // What cannot be copied throws at once.
    let source =
        "const w = inside(() => {}); try { w.postMessage(() => {}) } catch (e) { console.log(e.name) }";
    assert_eq!(run(source), "DataCloneError");
}

#[test]
fn deep_chains_of_ports_are_dropped() {
    let source = "let last = new MessageChannel(); last = last.port2;
        for (let i = 0; i < 50000; i++) { const c = new MessageChannel(); c.port1.postMessage(0, [last]); last = c.port2 }
        last = null; console.log('made')";
    assert_eq!(run(source), "made");
}

#[test]
fn workers_load_scripts_and_data() {
    let page = "<script>new Worker('w.js').onmessage = e => console.log(e.data)</script>";
    let worker = "importScripts('a.js', 'a.js'); const said = [count];
        try { importScripts('missing.js') } catch (e) { said.push(e.name) }
        try { importScripts('data.txt') } catch (e) { said.push(e.name) }
        fetch('data.txt').then(r => r.text()).then(t => { said.push(t); const x = new XMLHttpRequest();
            x.open('GET', 'data.txt', false); x.send(); said.push(x.responseText); postMessage(said.join(' ')) })";
    let files = [("w.js", worker), ("a.js", "var count = (self.count ?? 0) + 1"), ("data.txt", "text")];
    assert_eq!(output(page, &files), "2 NetworkError NetworkError text text");
}

#[test]
fn modules_run_in_workers() {
    let page = "<script>new Worker('m.js', { type: 'module' }).onmessage = e => console.log(e.data);
        new Worker('none.js', { type: 'module' }).onerror = e => console.log('failed')</script>";
    let module =
        "import { x } from './x.js'; let error; try { importScripts('x.js') } catch (e) { error = e.name }
        postMessage([x, import.meta.url, this, error].join())";
    let log = output(page, &[("m.js", module), ("x.js", "export const x = await 7")]);
    let mut lines: Vec<&str> = log.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["7,https://example.org/dir/m.js,,TypeError", "failed"]);
}

#[test]
fn workers_start_workers() {
    let address = "data:text/javascript,postMessage(origin+typeof(onmessage))";
    let page = "<script>new Worker('w.js').onmessage = e => console.log(e.data)</script>";
    let worker = format!("new Worker('{address}').onmessage = e => postMessage('inner ' + e.data)");
    let mut page = Page::start(page, &[("w.js", &worker)]);
    let source = "postMessage(origin + typeof onmessage)";
    page.host.resources.insert(address.to_owned(), ("text/javascript".to_owned(), source.to_owned()));
    page.settle();
    assert_eq!(page.log(), "inner nullobject");
}

#[test]
fn shared_workers_have_many_owners() {
    let page = "<script>const said = [];
        for (const name of ['a', 'a', 'b']) { const w = new SharedWorker('s.js', name);
            w.port.onmessage = e => { said.push(name + e.data); if (said.length == 3) console.log(said.sort().join(' ')) } }
        </script>";
    let worker = "let n = 0; onconnect = e => e.ports[0].postMessage(++n)";
    assert_eq!(output(page, &[("s.js", worker)]), "a1 a2 b1");
}

#[test]
fn broadcasts_reach_all_threads() {
    let source = "const channel = new BroadcastChannel('c'), other = new BroadcastChannel('c');
        const shut = new BroadcastChannel('c'); shut.onmessage = () => console.log('never'); shut.close();
        try { shut.postMessage(1) } catch (e) { console.log(e.name) }
        inside(() => { const c = new BroadcastChannel('c');
            c.onmessage = e => c.postMessage('back ' + e.data); postMessage(0) }).onmessage = () => {
            channel.onmessage = e => { console.log('own', e.data); channel.close(); other.close() };
            channel.postMessage('hello') }; other.onmessage = e => console.log('other', e.data, e.origin)";
    let log = run(source);
    let mut lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.remove(0), "InvalidStateError");
    assert_eq!(lines[0], "other hello https://example.org");
    assert!(lines.contains(&"own back hello"), "{log}");
}

#[test]
fn nobody_hears_broadcasts_of_those_who_are_gone() {
    let source = "const channel = new BroadcastChannel('c'), f = document.createElement('iframe');
        channel.onmessage = e => console.log(e.data);
        document.body.append(f);
        const Inner = f.contentWindow.BroadcastChannel, before = new Inner('c');
        before.postMessage('there');
        f.remove();
        const after = new Inner('c');
        before.postMessage('removed'); after.postMessage('removed');
        inside(() => { const c = new BroadcastChannel('c'); c.postMessage('works'); close();
            c.postMessage('closing'); new BroadcastChannel('c').postMessage('closing'); postMessage(0) })
            .onmessage = () => setTimeout(() => console.log('end'), 50)";
    assert_eq!(run(source), "there\nworks\nend");
}

#[test]
fn workers_survive_collection() {
    STRESS.set(7);
    let source = "const w = inside(() => { onmessage = e => { const c = new MessageChannel();
            c.port1.onmessage = m => postMessage(m.data); c.port2.postMessage({ x: [e.data] }) } });
        w.onmessage = e => console.log(e.data.x[0]); w.postMessage('kept')";
    assert_eq!(run(source), "kept");
}

#[test]
fn windows_hear_of_errors_in_their_own_workers() {
    let page = "<iframe id=f></iframe><script>const own = f.contentWindow;
        onerror = () => console.log('page');
        own.onerror = message => { console.log('frame', message); return true };
        new own.Worker('w.js')</script>";
    assert_eq!(output(page, &[("w.js", "throw new Error('no')")]), "frame Uncaught Error: no");
}

/// A worker that goes to rest while others talk still says that it rests.
#[test]
fn workers_rest_while_others_talk() {
    let is_over = Arc::new(AtomicBool::new(false));
    let talk = {
        let is_over = is_over.clone();
        std::thread::spawn(move || {
            let post = spook_bindings::Post::new(None);
            while !is_over.load(Ordering::Relaxed) {
                post.send(|_, _| {});
                drop(post.take());
            }
        })
    };
    let worker = "onmessage = e => postMessage(e.data + 1)";
    let page = "<script>const w = new Worker('w.js'); w.onmessage = e => console.log(e.data); w.postMessage(1)</script>";
    let mut page = Page::start(page, &[("w.js", worker)]);
    // Long enough for the worker to be done.
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        page.step();
    }
    is_over.store(true, Ordering::Relaxed);
    talk.join().unwrap();
    page.settle();
    assert_eq!(page.log(), "2");
}

#[test]
fn locks_are_shared_with_workers() {
    let worker = "navigator.locks.request('a', { mode: 'shared' }, () => {
            postMessage('has it'); return new Promise(() => {}) });
        onmessage = () => close();";
    let page = "<script>
        const log = text => console.log(text), w = new Worker('w.js');
        w.onmessage = async e => {
            log(e.data);
            await navigator.locks.request('a', { ifAvailable: true }, lock => log(lock));
            const c = new AbortController();
            const waits = navigator.locks.request('a', { signal: c.signal }, () => log('never'));
            const { held, pending } = await navigator.locks.query();
            log([held[0].mode, pending[0].mode, held[0].clientId !== pending[0].clientId].join());
            c.abort();
            await waits.catch(e => log(e.name));
            const next = navigator.locks.request('a', lock => lock.name + lock.mode);
            w.postMessage('');
            log(await next);
            const lost = navigator.locks.request('a', () => new Promise(() => {})).catch(e => log(e.name));
            log(await navigator.locks.request('a', { steal: true }, async () => 'stolen'));
            await lost;
            await navigator.locks.request('-a', () => {}).catch(e => log(e.name));
        }</script>";
    assert_eq!(
        output(page, &[("w.js", worker)]),
        "has it\nnull\nshared,exclusive,true\nAbortError\naexclusive\nAbortError\nstolen\nNotSupportedError"
    );
}

#[test]
fn pages_wait_for_the_locks_of_workers_that_they_ended() {
    let outer = "const w = new Worker('inner.js'); w.onmessage = () => postMessage('');";
    let inner = "navigator.locks.request('a', () => { postMessage(''); return new Promise(() => {}) })";
    let page = "<script>
        const next = left => {
            const w = new Worker('outer.js');
            w.onmessage = async () => {
                w.terminate();
                await navigator.locks.request('a', () => {});
                if (left) next(left - 1); else console.log('free');
            };
        };
        next(30)</script>";
    assert_eq!(output(page, &[("outer.js", outer), ("inner.js", inner)]), "free");
}
