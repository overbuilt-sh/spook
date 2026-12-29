//! The lifetime of listeners registered with an AbortSignal.

mod common;
use common::Page;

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
