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
