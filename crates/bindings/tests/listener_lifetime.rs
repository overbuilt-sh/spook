//! The lifetime of pending callbacks and listeners.

mod common;
use common::Page;

#[test]
fn pending_video_callbacks_live_only_with_their_owner() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "function register(video, cancel) {
             const callback = () => video.currentTime;
             const handle = video.requestVideoFrameCallback(callback);
             if (cancel) video.cancelVideoFrameCallback(handle);
             return new WeakRef(callback);
         }
         const kept = document.createElement('video');
         const live = register(kept, false), cancelled = register(kept, true);
         const detached = register(document.createElement('video'), false);",
    );
    assert_eq!(log, "");
    page.vm.collect_garbage();
    assert_eq!(
        page.run("console.log(typeof live.deref(), cancelled.deref(), detached.deref());"),
        "function undefined undefined"
    );
}

/// Collections of what is new do not ask old objects what they hold.
#[test]
fn old_nodes_keep_what_they_get_later() {
    for stress in [1, 2, 3, 7] {
        common::STRESS.set(stress);
        let mut page = Page::new("<div id=root><p></p><p></p><p></p></div>", &[]);
        common::STRESS.set(0);
        let log = page.run(
            "const nodes = [...root.children], waste = n => { for (let i = 0; i < n; i++) ({ i }) };
             waste(20);
             let lost = 0, heard = 0;
             const lists = nodes.map(n => [n.classList, n.style, n.dataset, n.childNodes]);
             for (let i = 0; i < 12; i++) {
                 const node = nodes[i % 3];
                 node.expando = { i };
                 node['on' + (i % 2 ? 'click' : 'keyup')] = () => heard += i;
                 node.addEventListener('focus', { handleEvent: () => heard++ }, { once: true });
                 waste(9);
                 if (node.expando.i !== i || root.children[i % 3] !== node) lost++;
                 node.dispatchEvent(new Event(i % 2 ? 'click' : 'keyup'));
                 node.dispatchEvent(new Event('focus'));
                 if (typeof node['on' + (i % 2 ? 'click' : 'keyup')] !== 'function') lost++;
             }
             nodes.forEach((n, i) => {
                 [n.classList, n.style, n.dataset, n.childNodes].forEach((l, j) => { if (l !== lists[i][j]) lost++ });
             });
             root.lastChild.remove(); waste(30);
             if (nodes[2].expando.i !== 11 || nodes[2].parentNode) lost++;
             console.log(lost, heard)",
        );
        assert_eq!(log, "0 78", "{stress}");
    }
}

#[test]
fn a_signal_releases_removed_and_once_targets() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const controller = new AbortController();
         const report = e => console.log(e.type);
         function listen(kind) {
             const node = document.createElement('div');
             node.addEventListener(kind, report, {signal: controller.signal, once: kind === 'once'});
             if (kind === 'removed') node.removeEventListener(kind, report);
             if (kind === 'once') node.dispatchEvent(new Event(kind));
             return new WeakRef(node);
         }
         const removed = listen('removed'), once = listen('once'), live = listen('live');",
    );
    assert_eq!(log, "once");
    page.vm.collect_garbage();
    let log = page.run(
        "console.log(controller.signal.aborted, removed.deref(), once.deref());
         const target = live.deref();
         target.dispatchEvent(new Event('live'));
         controller.abort();
         target.dispatchEvent(new Event('live'));",
    );
    assert_eq!(log, "false undefined undefined\nlive");
}

#[test]
fn a_listener_can_outlive_its_signal() {
    let mut page = Page::new("", &[]);
    page.run(
        "const target = new EventTarget(), report = e => console.log(e.type);
         const weak = (() => {
             const signal = new AbortController().signal;
             target.addEventListener('probe', report, {signal});
             return new WeakRef(signal);
         })();",
    );
    page.vm.collect_garbage();
    let log = page.run(
        "console.log(weak.deref());
         target.dispatchEvent(new Event('probe'));
         target.removeEventListener('probe', report);
         target.dispatchEvent(new Event('probe'));",
    );
    assert_eq!(log, "undefined\nprobe");
}

#[test]
fn once_can_register_again_during_dispatch() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const target = new EventTarget(), controller = new AbortController();
         const signal = controller.signal, calls = [];
         const later = () => calls.push('later');
         function first() {
             calls.push('first');
             if (calls.length === 1) {
                 target.removeEventListener('probe', later);
                 target.addEventListener('probe', first, {signal});
                 target.dispatchEvent(new Event('probe'));
             }
         }
         target.addEventListener('probe', first, {signal, once: true});
         target.addEventListener('probe', later, {signal});
         target.addEventListener('probe', () => calls.push('plain'));
         target.dispatchEvent(new Event('probe'));
         controller.abort();
         target.dispatchEvent(new Event('probe'));
         console.log(calls.join(' '));",
    );
    assert_eq!(log, "first plain first plain plain");
}
