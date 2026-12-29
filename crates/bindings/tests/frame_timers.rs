//! Intervals belong to the window that started them.

mod common;

use common::Page;
use std::rc::Rc;
use std::time::Duration;

#[test]
fn an_interval_stops_when_it_removes_its_own_frame() {
    let mut page = Page::new("<iframe></iframe>", &[]);
    let child = page.world.open_windows()[1].clone();
    let source = "setInterval(() => frameElement.remove(), 0)";
    page.world.task(&mut page.vm, |cx| {
        cx.vm.in_realm(child.realm, |vm| vm.run_script(source, "child.js")).unwrap();
    });

    // Stop after the first tick. A second turn could discard a rearmed timer and hide the bug.
    let (due, _) = page.world.timers.borrow().next().unwrap();
    std::thread::sleep(Duration::from_millis(due).saturating_sub(page.world.started.elapsed()));
    _ = page.world.run(&mut page.vm, || true);
    assert!(child.is_closed.get());
    assert_eq!(page.world.timers.borrow().next(), None);

    let (realm, document) = (child.realm, child.document.get());
    drop(child);
    page.settle();
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert!(page.world.window_in(realm).is_none());
    assert!(!page.world.documents.borrow().contains_key(&document));
}

#[test]
fn a_replacement_window_does_not_inherit_an_interval() {
    let mut page = Page::new("<iframe></iframe>", &[]);
    let initial = page.world.open_windows()[1].clone();
    // Queue the navigation before the timer is due, while the initial window is still there.
    let log = page.run(
        "const f = document.querySelector('iframe'), w = f.contentWindow;
         f.srcdoc = '<p>new';
         const old = w.setInterval(() => { w.clearInterval(old); console.log('old') }, 1)",
    );
    let current = page.world.open_windows()[1].clone();
    assert_eq!(initial.realm, current.realm);
    assert!(!Rc::ptr_eq(&initial, &current));
    assert_eq!(log, "");

    let source = "let ticks = 0; const live = w.setInterval(() => {
        console.log(++ticks); if (ticks === 2) w.clearInterval(live)
    }, 0)";
    assert_eq!(page.run(source), "1\n2");
    assert_eq!(page.world.timers.borrow().next(), None);
}
