//! Selection snapshots across shadow boundaries.

mod common;
use common::Page;

#[test]
fn composed_ranges_skip_detached_shadow_endpoints() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const s = getSelection(), root = host.attachShadow({mode: 'closed'});
         root.textContent = 'editor';
         s.setBaseAndExtent(document.body.firstChild, 2, root.firstChild, 4);
         const [snapshot] = s.getComposedRanges();
         host.remove();
         console.log(snapshot.endContainer === document.body, snapshot.endOffset);
         console.log(s.getComposedRanges().some(r => r.endContainer === root.firstChild));",
    );
    assert_eq!(log, "true 2\nfalse");
}

#[test]
fn composed_ranges_rescope_nested_roots_and_keep_static_offsets() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const outer = host.attachShadow({mode: 'closed'});
         outer.innerHTML = 'a<div></div>b';
         const inner = outer.querySelector('div').attachShadow({mode: 'closed'});
         inner.textContent = 'editor';
         const text = inner.firstChild, s = getSelection();
         s.setBaseAndExtent(text, 5, text, 1);
         const [hidden] = s.getComposedRanges();
         const [partial] = s.getComposedRanges({shadowRoots: [outer]});
         const [exact] = s.getComposedRanges({shadowRoots: new Set([inner])});
         console.log(hidden.startContainer === document.body, hidden.startOffset, hidden.endOffset);
         console.log(partial.endContainer === outer, partial.startOffset, partial.endOffset);
         text.deleteData(0, 2);
         console.log(exact instanceof StaticRange, exact.startContainer === text,
                     exact.startOffset, exact.endOffset, s.focusOffset, s.anchorOffset);",
    );
    assert_eq!(log, "true 1 2\ntrue 1 2\ntrue true 1 5 0 3");
}

#[test]
fn composed_ranges_validate_options_and_rescope_each_endpoint() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const s = getSelection(), root = host.attachShadow({mode: 'open'});
         console.log(s.getComposedRanges().length);
         try { s.getComposedRanges({shadowRoots: [root, host]}) }
         catch (e) { console.log(e instanceof TypeError) }
         root.textContent = 'editor';
         const first = document.body.firstChild;
         s.setBaseAndExtent(first, 2, root.firstChild, 4);
         const [hidden] = s.getComposedRanges();
         const [exact] = s.getComposedRanges({shadowRoots: [root]});
         console.log(hidden.startContainer === first, hidden.startOffset,
                     hidden.endContainer === document.body, hidden.endOffset);
         console.log(exact.endContainer === root.firstChild, exact.endOffset);",
    );
    assert_eq!(log, "0\ntrue\ntrue 2 true 2\ntrue 4");
}
