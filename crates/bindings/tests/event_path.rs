//! Targets and phases are fixed when dispatch builds the event path.

mod common;
use common::Page;

#[test]
fn shadow_targets_survive_detachment_during_capture() {
    let mut page = Page::new("<div id=outer></div><div id=peer></div>", &[]);
    let log = page.run(
        "const host = document.getElementById('outer'), peer = document.getElementById('peer');
         const root = host.attachShadow({mode: 'open'});
         root.innerHTML = '<section id=middle><div id=inner></div></section><i id=side></i>';
         const inner = root.querySelector('div'), hidden = inner.attachShadow({mode: 'closed'});
         hidden.innerHTML = '<p id=wrap><b id=leaf></b></p>';
         const leaf = hidden.querySelector('b');
         const record = e => console.log(e.currentTarget.id || 'doc', e.eventPhase,
                                         e.target.id, e.relatedTarget.id);
         for (const node of [document, host, inner.parentNode, inner, leaf.parentNode, leaf]) {
             node.addEventListener('probe', record, true);
             node.addEventListener('probe', record);
         }

         // At the outer host the two targets coincide, so the path ends inside its shadow tree.
         const local = new MouseEvent('probe', {composed: true, relatedTarget: root.lastChild});
         leaf.dispatchEvent(local);
         console.log(local.target, local.relatedTarget);

         document.addEventListener('probe', () => inner.remove(), true);
         leaf.addEventListener('probe', e => e.preventDefault());
         const full = new MouseEvent('probe', {
             composed: true, bubbles: true, cancelable: true, relatedTarget: peer
         });
         const sent = leaf.dispatchEvent(full);
         console.log(sent, inner.parentNode, full.target.id, full.currentTarget, full.eventPhase,
                     full.composedPath().length);",
    );
    assert_eq!(
        log,
        "middle 1 inner side\ninner 2 inner side\nwrap 1 leaf side\nleaf 2 leaf side\n\
         leaf 2 leaf side\ninner 2 inner side\nnull null\n\
         doc 1 outer peer\nouter 2 outer peer\nmiddle 1 inner peer\ninner 2 inner peer\n\
         wrap 1 leaf peer\nleaf 2 leaf peer\nleaf 2 leaf peer\nwrap 3 leaf peer\n\
         inner 2 inner peer\nmiddle 3 inner peer\nouter 2 outer peer\ndoc 3 outer peer\n\
         false null outer null 0 0"
    );
}
