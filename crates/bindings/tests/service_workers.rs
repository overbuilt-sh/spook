//! `navigator.serviceWorker`, and what goes on in service workers.

mod common;

use common::Page;
use spook_bindings::{Noticed, Permit, noticed};
use spook_net::{Access, Url};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What pages use here: it waits until a worker has a state, and for messages.
const HELP: &str = "const sw = navigator.serviceWorker,
    until = (worker, state) => new Promise(done => {
        const look = () => { if (worker.state === state) { done(worker); return true } };
        look() || worker.addEventListener('statechange', look);
    }),
    heard = () => new Promise(done => sw.addEventListener('message', done, { once: true })),
    fails = async promise => { try { await promise; return 'works' } catch (error) { return error.name } };
    sw.startMessages();";

fn page(scripts: &[(&str, &str)]) -> Page {
    let mut page = Page::new("", scripts);
    page.run(HELP);
    page
}

/// Runs the inside of an async function in a page, and returns what it logs.
fn run(page: &mut Page, script: &str) -> String {
    page.run(&format!("(async () => {{ {script} }})().catch(error => console.log(String(error)))"))
}

#[test]
fn workers_install_and_activate() {
    let worker = "const seen = []; let done;
        oninstall = e => { seen.push(e.constructor.name, registration.installing === serviceWorker, serviceWorker.state);
            e.waitUntil(new Promise(resolve => setTimeout(() => { seen.push('waited'); resolve() }, 5))) };
        addEventListener('activate', e => { seen.push(e.constructor.name, registration.active === serviceWorker);
            e.waitUntil(clients.claim()) });
        onmessage = e => e.source.postMessage([...seen, e.data, e.origin, e.source.url, e.source.type,
            e.source.frameType, e.constructor.name, String(self), typeof XMLHttpRequest].join(' '));";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "let changes = 0; sw.oncontrollerchange = () => changes++;
         console.log(sw.controller, await sw.getRegistration());
         const own = await sw.register('sw.js#x'), worker = own.installing, states = [worker.state];
         worker.onstatechange = () => states.push(worker.state);
         console.log(own.scope, own.updateViaCache, worker.scriptURL, own.active, own.waiting);
         const ready = await sw.ready;
         await until(worker, 'activated');
         console.log(states.join(), ready === own, own.active === worker, own.installing);
         console.log(sw.controller === worker, changes, await sw.getRegistration('x') === own,
             (await sw.getRegistrations()).length, await sw.getRegistration('/') === undefined);
         worker.postMessage('hello');
         const { data, source, origin } = await heard();
         console.log(data); console.log(source === worker, origin);",
    );
    assert_eq!(
        log,
        "null undefined\nhttps://example.org/dir/ imports https://example.org/dir/sw.js null null\n\
         installing,installed,activating,activated true true null\ntrue 1 true 1 true\n\
         InstallEvent true installing waited ExtendableEvent true hello https://example.org \
         https://example.org/dir/page.html window top-level ExtendableMessageEvent \
         [object ServiceWorkerGlobalScope] undefined\ntrue https://example.org"
    );
}

#[test]
fn some_registrations_are_refused() {
    let mut page = page(&[
        ("sw.js", ""),
        ("throws.js", "throw new Error('no')"),
        ("wrong.js", "a b"),
        ("rejects.js", "oninstall = e => e.waitUntil(Promise.reject(1))"),
    ]);
    let log = run(
        &mut page,
        "for (const [script, options] of [['missing.js'], ['throws.js'], ['wrong.js'], ['https://b.example/sw.js'],
             ['sw.js', { scope: '/' }], ['sw.js', { scope: 'https://b.example/' }], ['a%2fsw.js'], ['data:,'],
             ['sw.js', { type: 'other' }], ['sw.js', { updateViaCache: 'some' }], ['sw.js', { scope: 'deep/' }]])
             console.log(await fails(sw.register(script, options)));
         const own = await sw.register('rejects.js');
         await until(own.installing, 'redundant'); await new Promise(done => setTimeout(done));
         console.log(own.installing, (await sw.getRegistrations()).map(own => own.scope).join());",
    );
    assert_eq!(
        log,
        "TypeError\nTypeError\nTypeError\nSecurityError\nSecurityError\nSecurityError\nTypeError\nTypeError\n\
         TypeError\nTypeError\nworks\nnull https://example.org/dir/deep/"
    );
}

#[test]
fn new_scripts_replace_old_ones() {
    let worker =
        "importScripts('part.js'); onmessage = e => e.source.postMessage(part + clients.constructor.name);
        oninstall = () => skipWaiting()";
    let mut page = page(&[("sw.js", worker), ("part.js", "var part = 'one '")]);
    let log = run(
        &mut page,
        "globalThis.own = await sw.register('sw.js'); globalThis.first = await until(own.installing, 'activated');
         await own.update(); console.log(own.installing, own.active === first);
         first.postMessage(''); console.log((await heard()).data);",
    );
    assert_eq!(log, "null true\none Clients");
    let part = ("text/javascript".to_owned(), "var part = 'two '".to_owned());
    page.host.resources.insert("https://example.org/dir/part.js".to_owned(), part);
    // What was imported stays as it is until the worker is another one.
    let log = run(
        &mut page,
        "let found = 0; own.onupdatefound = () => found++;
         first.postMessage(''); console.log((await heard()).data);
         const next = (await own.update()).installing; await until(next, 'activated');
         console.log(found, first.state, own.active === next);
         next.postMessage(''); console.log((await heard()).data);
         console.log(await own.unregister(), await own.unregister(), await sw.getRegistration());",
    );
    assert_eq!(log, "one Clients\n1 redundant true\ntwo Clients\ntrue false undefined");
}

#[test]
fn clients_are_found() {
    let worker = "onmessage = async e => { const all = await clients.matchAll({ includeUncontrolled: true });
        const same = await clients.get(e.source.id);
        e.ports[0].postMessage([(await clients.matchAll()).length, all.length, all[0].id === e.source.id,
            same.url === e.source.url, await clients.get('x'), Object.isFrozen(all),
            await clients.openWindow('/').catch(error => error.name)].join(' ')) }";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'), channel = new MessageChannel;
         const answer = new Promise(done => channel.port1.onmessage = e => done(e.data));
         own.installing.postMessage('', [channel.port2]); console.log(await answer);",
    );
    assert_eq!(log, "0 1 true true  true InvalidAccessError");
}

#[test]
fn clearing_a_site_ends_its_workers() {
    let worker = "onactivate = e => e.waitUntil(clients.claim()); onmessage = () => { for (;;); }";
    let mut page = page(&[("sw.js", worker)]);
    run(&mut page, "globalThis.own = await sw.register('sw.js'); await until(own.installing, 'activated')");
    page.run("globalThis.worker = own.active");
    let (services, key) = (page.host.services.clone(), page.eval("location.origin"));
    // Meanwhile it does something that never ends.
    let clear = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        services.clear(&key);
    });
    let log = run(
        &mut page,
        "worker.postMessage(''); await until(worker, 'redundant'); await new Promise(done => setTimeout(done));
         console.log(sw.controller, own.active, (await sw.getRegistrations()).length);",
    );
    clear.join().unwrap();
    assert_eq!(log, "null null 0");
}

#[test]
fn modules_are_kept() {
    let worker = "import part from './part.js'; onmessage = e => import('./part.js').catch(error =>
        e.source.postMessage([part, error.name, clients.constructor.name].join(' ')));";
    let mut page = page(&[("sw.js", worker), ("part.js", "export default 'one'")]);
    let log = run(
        &mut page,
        "globalThis.own = await sw.register('sw.js', { type: 'module' }); await until(own.installing, 'activated');
         await own.update(); console.log(own.installing);
         own.active.postMessage(''); console.log((await heard()).data);",
    );
    assert_eq!(log, "null\none TypeError Clients");
    let part = ("text/javascript".to_owned(), "export default 'two'".to_owned());
    page.host.resources.insert("https://example.org/dir/part.js".to_owned(), part);
    let log = run(
        &mut page,
        "const next = (await own.update()).installing; await until(next, 'activated');
         next.postMessage(''); console.log((await heard()).data);",
    );
    assert_eq!(log, "two TypeError Clients");
}

#[test]
fn ports_work_both_ways() {
    let worker = "let come, got = new Promise(done => come = done); const log = [];
        onmessage = e => { log.push('m'); come(e.data.port) };
        oninstall = e => e.waitUntil(new Promise(done => Promise.resolve().then(() => got).then(port => {
            port.postMessage('SYNC'); port.onmessage = e => { log.push(e.data); done() } })));";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'), worker = own.installing, { port1, port2 } = new MessageChannel;
         worker.postMessage({ port: port2 }, [port2]);
         const answer = await new Promise(done => port1.onmessage = done);
         console.log(answer.data, worker.state); port1.postMessage('ACK');
         await until(worker, 'installed'); console.log('installed');",
    );
    assert_eq!(log, "SYNC installing\ninstalled");
}

#[test]
fn blobs_and_channels_are_shared() {
    let worker = "const channel = new BroadcastChannel('c');
        onmessage = async e => { channel.postMessage(await (await fetch(e.data)).text()) }";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'), channel = new BroadcastChannel('c');
         const heard = new Promise(done => channel.onmessage = done);
         own.installing.postMessage(URL.createObjectURL(new Blob(['text'])));
         console.log((await heard).data);",
    );
    assert_eq!(log, "text");
}

#[test]
fn the_console_shows_what_workers_write() {
    let mut page =
        page(&[("sw.js", "console.log('from the worker'); onmessage = () => { throw new Error('wrong') }")]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'); const worker = own.installing;
         worker.postMessage(''); await until(worker, 'activated');",
    );
    assert!(log.starts_with("from the worker") && log.contains("Error: wrong"), "{log}");
}

#[test]
fn workers_hear_nothing_of_what_was_before_they_asked() {
    let worker = "let seen = [];
        oncookiechange = e => seen.push(...e.changed.map(c => c.name), ...e.deleted.map(c => '-' + c.name));
        const all = [{}], { cookies } = registration;
        onmessage = async e => {
            for (let n = 0; n < 50; n++) {
                await cookies.subscribe(all);
                await cookieStore.set('during', n);
                await cookies.unsubscribe(all);
                await cookieStore.delete('during');
            }
            await cookies.subscribe(all);
            await cookieStore.set('last', 1);
            while (!seen.includes('last')) await new Promise(done => setTimeout(done, 5));
            e.source.postMessage([seen.filter(n => n === 'during').length, seen.includes('-during')].join(' '));
        }";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'); await until(own.installing, 'activated');
         const answer = heard(); own.active.postMessage(0); console.log((await answer).data)",
    );
    assert_eq!(log, "50 false");
}

/// Nothing else goes on in between, so the page would seem to be done.
#[test]
fn pages_are_not_done_while_workers_ask_for_cookies() {
    let worker = "onmessage = async e => {
            await registration.cookies.subscribe([{}]);
            for (let n = 0; n < 20; n++) {
                const heard = new Promise(done => oncookiechange = done);
                await cookieStore.set('cookie', n);
                await heard;
            }
            e.source.postMessage('all');
        }";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'); await until(own.installing, 'activated');
         const answer = heard(); own.active.postMessage(0); console.log((await answer).data)",
    );
    assert_eq!(log, "all");
}

#[test]
fn workers_hear_of_cookies_but_not_of_secret_ones() {
    let worker = "const seen = [];
        oncookiechange = async e => {
            seen.push(...e.changed.map(c => c.name + '=' + c.value), ...e.deleted.map(c => '-' + c.name + c.value));
            if (e.deleted.some(c => c.name === 'last'))
                for (const client of await clients.matchAll({ includeUncontrolled: true }))
                    client.postMessage(seen.join(' '));
        }";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "const own = await sw.register('sw.js'); await until(own.installing, 'activated');
         await own.cookies.subscribe([{}]); globalThis.heard = heard();
         console.log((await own.cookies.getSubscriptions()).length);",
    );
    assert_eq!(log, "1");
    let url = Url::parse("https://example.org/dir/").unwrap();
    let (cookies, server) = (page.host.resources.2.cookies.clone(), Access::user(&url));
    for cookie in [
        "secret=1; HttpOnly",
        "shown=1",
        "secret=2; HttpOnly",
        "elsewhere=1; Path=/other",
        "secret=; HttpOnly; Max-Age=0",
        "last=1",
        "last=; Max-Age=0",
    ] {
        assert!(cookies.set(&url, cookie, &server), "{cookie}");
    }
    let log = run(&mut page, "console.log((await globalThis.heard).data)");
    assert_eq!(log, "shown=1 last=1 -lastundefined");
}

#[test]
fn pages_do_not_rest_before_workers_heard_of_cookies() {
    let worker = "oncookiechange = async e => {
            for (const client of await clients.matchAll({ includeUncontrolled: true }))
                client.postMessage(e.changed[0].value);
        }";
    let mut page = page(&[("sw.js", worker)]);
    run(
        &mut page,
        "const own = await sw.register('sw.js'); await until(own.installing, 'activated');
         await own.cookies.subscribe([{}]); sw.onmessage = e => console.log(e.data);",
    );
    let url = Url::parse("https://example.org/dir/").unwrap();
    let (cookies, server) = (page.host.resources.2.cookies.clone(), Access::user(&url));
    for value in 0..300 {
        assert!(cookies.set(&url, &format!("a={value}"), &server));
        page.settle();
        assert_eq!(page.log().lines().last(), Some(value.to_string().as_str()));
    }
}

#[test]
fn workers_show_notifications() {
    let worker = "onmessage = async e => {
            const error = await registration.showNotification('B', { tag: 'x', body: 'two', data: [1],
                actions: [{ action: 'go', title: 'Go' }] }).catch(error => error.name);
            let made; try { made = new Notification('no') } catch (error) { made = error.name }
            e.source.postMessage([error, Notification.permission, made, typeof Notification.requestPermission].join());
        };
        const say = async text => (await clients.matchAll({ includeUncontrolled: true }))[0].postMessage(text);
        onnotificationclick = e => e.waitUntil((async () => {
            const { title, data, actions } = e.notification, all = await registration.getNotifications();
            const open = await clients.openWindow('other').catch(error => error.name);
            const again = await clients.openWindow('other').catch(error => error.name);
            say([e.constructor.name, title, data[0], actions[0].title, e.action === '', all.length, open, again].join());
            e.notification.close();
        })());
        onnotificationclose = e => say('closed ' + e.notification.title);";
    let mut page = page(&[("sw.js", worker)]);
    let log = run(
        &mut page,
        "globalThis.own = await sw.register('sw.js'); await until(own.installing, 'activated');
         console.log(await fails(own.showNotification('A')));
         own.active.postMessage(''); console.log((await heard()).data)",
    );
    assert_eq!(log, "TypeError\nTypeError,default,TypeError,undefined");
    page.host.permit.set(Permit::Granted);
    spook_bindings::permits_changed(&mut page.vm, &page.world);
    let log = run(
        &mut page,
        "await own.showNotification('A', { tag: 'x' }); own.active.postMessage(''); console.log((await heard()).data);
         const [first, ...more] = await own.getNotifications({ tag: 'x' });
         console.log(first.title, first.body, first.data[0], more.length, (await own.getNotifications({ tag: 'y' })).length)",
    );
    assert_eq!(log, ",granted,TypeError,undefined\nB two 1 0 0");
    let shown = page.host.notices.borrow().clone();
    assert_eq!(shown.iter().map(|notice| notice.title.as_str()).collect::<Vec<_>>(), ["A", "B"]);
    // The second took the place of the first, without another sound.
    assert_eq!(*page.host.closed_notices.borrow(), [shown[0].id]);
    assert!(shown[1].is_silent);

    let world = page.world.clone();
    page.run("heard().then(e => console.log(e.data))");
    noticed(&mut page.vm, &world, shown[1].id, Noticed::Clicked);
    page.settle();
    assert_eq!(page.log(), "NotificationEvent,B,1,Go,true,1,TypeError,InvalidAccessError");
    assert_eq!(page.host.closed_notices.borrow().last(), Some(&shown[1].id));
    let log = run(
        &mut page,
        "console.log((await own.getNotifications()).length); await own.showNotification('C');
         heard().then(e => console.log(e.data))",
    );
    assert_eq!(log, "0");
    let last = page.host.notices.borrow().last().map(|notice| notice.id);
    noticed(&mut page.vm, &world, last.unwrap_or_default(), Noticed::Closed);
    page.settle();
    assert_eq!(page.log(), "0\nclosed C");
}

#[test]
fn workers_that_start_after_the_last_page_leave_nothing() {
    let mut page = page(&[("sw.js", ""), ("own.js", "postMessage('here')")]);
    run(&mut page, "await until((await sw.register('sw.js')).installing, 'activated')");
    let services = page.host.services.clone();
    // Whatever loads for the pages has this.
    let network = Arc::downgrade(&page.host.resources.1);
    services.stop();
    // This one knows nothing of that, like one whose thread is only just there.
    let log = page.run("new Worker('own.js').onmessage = event => console.log(event.data)");
    assert_eq!(log, "here");
    // The list of requests is in what loads, and has some that know that.
    let requests = std::mem::take(&mut *page.host.resources.1.lock().unwrap());
    drop((requests, page));
    let end = Instant::now() + Duration::from_secs(20);
    while network.strong_count() > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(network.strong_count(), 0);
}
