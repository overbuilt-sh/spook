//! Nodes, events and the objects around them.

mod common;
use common::Page;

fn page(body: &str) -> Page {
    Page::new(&format!("<!doctype html><title>t</title><body>{body}"), &[])
}

fn check(body: &str, cases: &[(&str, &str)]) {
    let mut page = page(body);
    for (expression, expected) in cases {
        assert_eq!(page.eval(expression), *expected, "{expression}");
    }
}

#[test]
fn every_name_in_the_tables_exists() {
    let mut page = page("");
    let log = page.run(
        "for (const name of Object.getOwnPropertyNames(window)) {
            if (/^[A-Z]/.test(name) && typeof window[name] === 'function' && window[name].prototype) {
                const p = window[name].prototype;
                for (const key of Object.getOwnPropertyNames(p)) {
                    try { Promise.resolve(p[key]).catch(() => {}) } catch (e) { if (!(e instanceof TypeError)) console.log(name, key, e) }
                }
            }
        }",
    );
    assert_eq!(log, "");
    check(
        "",
        &[
            ("Object.prototype.toString.call(document)", "[object Document]"),
            ("Object.prototype.toString.call(window)", "[object Window]"),
            ("window instanceof Window && window instanceof EventTarget", "true"),
            ("document.createElement('a') instanceof HTMLAnchorElement", "true"),
            ("Object.getPrototypeOf(HTMLElement) === Element", "true"),
            ("(() => { try { new Node() } catch (e) { return e.message } })()", "Illegal constructor"),
        ],
    );
}

#[test]
fn trees_change() {
    check(
        "<div id=a class='x y'><b>1</b><i>2</i></div>",
        &[
            ("a.children.length + a.firstChild.nodeName + a.lastChild.textContent", "2B2"),
            ("a.classList.contains('y') && !a.classList.toggle('y')", "true"),
            ("(a.append('t', document.createElement('u')), a.innerHTML)", "<b>1</b><i>2</i>t<u></u>"),
            (
                "(a.insertBefore(a.lastChild, a.firstChild), a.outerHTML)",
                "<div id=\"a\" class=\"x\"><u></u><b>1</b><i>2</i>t</div>",
            ),
            ("(a.innerHTML = '<p data-foo-bar=1>x', a.firstChild.dataset.fooBar)", "1"),
            ("a.querySelector('p:first-child') === a.firstElementChild", "true"),
            ("a.compareDocumentPosition(a.firstChild)", "20"),
            ("a.closest('body') === document.body && a.getRootNode() === document", "true"),
            (
                "(() => { try { a.firstChild.append(a) } catch (e) { return e.name + e.code } })()",
                "HierarchyRequestError3",
            ),
            ("a.getAttribute('nope')", "null"),
            ("(a.toggleAttribute('hidden'), a.hidden)", "true"),
            (
                "(a.style.backgroundColor = 'RED', a.style.setProperty('--x', ' 1'), a.getAttribute('style'))",
                "background-color: red; --x: 1;",
            ),
            ("(a.style.color = 'nonsense', a.style.length)", "2"),
            ("a.cloneNode(true).outerHTML === a.outerHTML", "true"),
            ("document.createTreeWalker(a).nextNode().nodeName", "P"),
        ],
    );
}

#[test]
fn move_before_keeps_the_node_and_reports_the_move() {
    let mut page = page("<div id=a><b id=b></b><i id=i></i></div><div id=d></div>");
    let log = page.run(
        "const log = [];
        const d = document.getElementById('a'), i = document.getElementById('i'), b = document.getElementById('b');
        log.push(d.moveBefore(i, b), d.innerHTML);
        const other = document.createElement('div');
        for (const run of [
            () => other.moveBefore(b, null),
            () => d.moveBefore(document.createTextNode('x'), null),
            () => d.moveBefore(i, document.body),
            () => b.moveBefore(d, null),
            () => document.body.moveBefore(null, null),
            () => document.body.moveBefore(b),
            () => document.body.moveBefore(document.doctype, null),
        ]) {
            try { run(); log.push('no throw') } catch (e) { log.push(e.name) }
        }
        log.push('moveBefore' in document.doctype);
        document.body.append(other);
        other.moveBefore(b, null);
        log.push(other.firstChild === b, d.lastChild === i);
        console.log(log.join('|'));",
    );
    assert_eq!(
        log,
        "|<i id=\"i\"></i><b id=\"b\"></b>|HierarchyRequestError|HierarchyRequestError|NotFoundError|HierarchyRequestError|TypeError|TypeError|HierarchyRequestError|false|true|true"
    );
}

#[test]
fn move_before_keeps_custom_element_state_and_moves_iterators() {
    let mut page =
        page("<div id=old><div id=target><p id=inner></p></div><div id=b></div></div><div id=new></div>");
    let log = page.run(
        "const log = [];
        const seen = [];
        customElements.define('x-move-one', class extends HTMLElement {
            connectedCallback() { seen.push('connected') }
            disconnectedCallback() { seen.push('disconnected') }
            connectedMoveCallback() { seen.push('move:' + this.isConnected) }
        });
        customElements.define('x-move-two', class extends HTMLElement {
            connectedCallback() { seen.push('connected') }
            disconnectedCallback() { seen.push('disconnected') }
        });
        const old = document.getElementById('old'), into = document.getElementById('new');
        const one = document.createElement('x-move-one'), two = document.createElement('x-move-two');
        old.append(one, two);
        seen.length = 0;
        const iterator = document.createNodeIterator(old, NodeFilter.SHOW_ELEMENT);
        iterator.nextNode(); iterator.nextNode(); iterator.nextNode();
        const target = document.getElementById('target');
        into.moveBefore(target, null);
        log.push(iterator.nextNode().id);
        seen.length = 0;
        into.moveBefore(one, null);
        log.push(seen.join(','));
        seen.length = 0;
        into.moveBefore(two, null);
        log.push(seen.join(','));
        console.log(log.join('|'));",
    );
    assert_eq!(log, "b|move:true|disconnected,connected");
}

#[test]
fn move_before_tells_observers_of_both_parents() {
    let mut page = page("<div id=a><p id=child></p></div><div id=b></div>");
    let log = page.run(
        "const a = document.getElementById('a'), b = document.getElementById('b'), child = document.getElementById('child');
        const observer = new MutationObserver(list => console.log(list.map(r =>
            [r.target.id, r.addedNodes.length, r.removedNodes.length].join(':')).join(',')));
        observer.observe(a, { childList: true, subtree: true });
        observer.observe(b, { childList: true, subtree: true });
        b.moveBefore(child, null);",
    );
    assert_eq!(log, "a:0:1,b:1:0");
}

#[test]
fn move_before_does_not_run_moved_scripts() {
    let mut page = page("<script id=s></script>");
    let log = page.run(
        "const s = document.getElementById('s');
        const text = document.createTextNode('window.ran = true');
        document.body.append(text);
        s.moveBefore(text, null);
        console.log(String(window.ran));",
    );
    assert_eq!(log, "undefined");
}

#[test]
fn the_sanitizer_has_the_default_config_and_modifiers() {
    let mut page = page("");
    let log = page.run(
        "const s = new Sanitizer();
        const log = [];
        log.push(s instanceof Sanitizer, s.get().comments, s.get().javascriptURLs, s.get().dataAttributes);
        const empty = new Sanitizer({});
        log.push(empty.get().comments, empty.get().javascriptURLs, 'dataAttributes' in empty.get());
        log.push(s.setComments(true), s.setComments(true), s.get().comments);
        log.push(s.removeElement('p'), s.removeElement('p'));
        log.push(s.allowElement({name: 'p', attributes: ['id']}));
        log.push(JSON.stringify(s.get().elements.filter(e => e.name === 'p')));
        log.push(s.allowElement('p'));
        log.push(JSON.stringify(s.get().elements.filter(e => e.name === 'p')));
        log.push(JSON.stringify(new Sanitizer({elements: ['b', 'a']}).get().elements.map(e => e.name)));
        console.log(log.join('|'));",
    );
    assert_eq!(
        log,
        "true|false|false|false|true|true|false|true|false|true|true|false|true|[{\"name\":\"p\",\"namespace\":\"http://www.w3.org/1999/xhtml\",\"attributes\":[{\"name\":\"id\",\"namespace\":null}]}]|true|[{\"name\":\"p\",\"namespace\":\"http://www.w3.org/1999/xhtml\",\"removeAttributes\":[]}]|[\"a\",\"b\"]"
    );
}

#[test]
fn the_sanitizer_safe_markup_never_keeps_scripts_handlers_or_javascript_urls() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const d = document.createElement('div');
        const SVG = 'http://www.w3.org/2000/svg', MATH = 'http://www.w3.org/1998/Math/MathML';
        const config = {
            elements: ['div', 'script', 'img', 'a', 'template', 'noscript',
                {name: 'svg', namespace: SVG}, {name: 'a', namespace: SVG}, {name: 'text', namespace: SVG},
                {name: 'animate', namespace: SVG}, {name: 'script', namespace: SVG},
                {name: 'math', namespace: MATH}, {name: 'mi', namespace: MATH}, {name: 'a', namespace: MATH}],
            attributes: ['onerror', 'onclick', 'href', 'attributeName', 'src'],
            javascriptURLs: true,
            comments: true,
        };
        d.setHTML(
            `<script>window.ran = true</script>` +
            `<img src=x onerror='window.ran = true'>` +
            `<a href='java\\tscript:alert(1)'>x</a>` +
            `<svg><a xlink:href='JaVaScRiPt:alert(1)'><text>x</text></a><animate attributeName='href'></animate><script><text>bad</text></script></svg>` +
            `<math><mi href='&#10;javascript:alert(1)'>x</mi></math>` +
            `<template><img src=x onerror='window.ran = true'><script><text>bad</text></script></template>` +
            `<noscript><p title='</noscript><img src=x onerror=alert(1)>'>`,
            { sanitizer: config },
        );
        const all = [...d.querySelectorAll('*')];
        log.push(all.filter(e => e.localName === 'script').length);
        log.push(all.filter(e => [...e.attributes].some(a => a.name.startsWith('on') || a.value.toLowerCase().includes('javascript'))).length);
        log.push(all.filter(e => e.getAttribute('href') !== null || e.getAttribute('xlink:href') !== null || e.getAttribute('attributeName') !== null).length);
        const t = d.querySelector('template');
        log.push(!!t, !!t && t.content.querySelector('img') !== null, !!t && t.content.querySelector('script') === null, !!t && t.content.querySelector('img') !== null && t.content.querySelector('img').getAttribute('onerror') === null);
        log.push(String(window.ran));
        console.log(log.join('|'));",
    );
    assert_eq!(log, "0|0|0|true|true|true|true|undefined");
}

#[test]
fn unsanitized_and_sanitized_unsafe_methods_differ_by_config() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const a = document.createElement('div');
        a.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>');
        log.push(a.firstChild.getAttribute('href'), a.firstChild.getAttribute('onclick'));
        const b = document.createElement('div');
        b.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>', { sanitizer: {} });
        log.push(b.firstChild.getAttribute('href'), b.firstChild.getAttribute('onclick'));
        const c = document.createElement('div');
        c.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>', { sanitizer: new Sanitizer() });
        log.push(c.firstChild.getAttribute('href'), c.firstChild.getAttribute('onclick'));
        const doc = Document.parseHTML('<p onclick=x>Hello<script>bad</script><a href=\"javascript:alert(1)\">x</a>');
        log.push(doc.body.innerHTML);
        const doc2 = Document.parseHTMLUnsafe('<p onclick=x>Hello</p>', { sanitizer: {} });
        log.push(doc2.body.innerHTML);
        console.log(log.join('|'));",
    );
    assert_eq!(
        log,
        "javascript:alert(1)|x|javascript:alert(1)|x|||<p>Hello<a>x</a></p>|<p onclick=\"x\">Hello</p>"
    );
}

#[test]
fn the_sanitizer_removes_unsafe_elements_and_attributes_everywhere() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const s = new Sanitizer();
        s.allowElement('img');
        s.allowElement('script');
        s.allowAttribute('onclick');
        s.setJavascriptURLs(true);
        log.push(s.removeUnsafe(), s.get().javascriptURLs);
        log.push(s.get().elements.some(e => e.name === 'script'));
        const d = document.createElement('div');
        d.setHTML('<svg><a href=\"javascript:alert(1)\" onclick=\"x\">x</a></svg><math><a href=\"javascript:alert(1)\">x</a></math>', { sanitizer: s });
        const links = [...d.querySelectorAll('a')];
        log.push(links.length, links.every(a => !a.hasAttribute('href') && !a.hasAttribute('onclick')));
        const template = document.createElement('template');
        document.body.append(template);
        template.setHTML('<img src=x onerror=alert(1)><p onclick=x>ok</p>', { sanitizer: s });
        log.push(template.content.querySelector('img').hasAttribute('onerror'), template.content.querySelector('p').hasAttribute('onclick'));
        console.log(log.join('|'));",
    );
    assert_eq!(log, "true|false|false|2|true|false|false");
}

#[test]
fn events_go_down_and_up() {
    let mut page = page("<div id=a><button id=b>x</button></div>");
    let log = page.run(
        "const log = e => console.log(e.type, e.currentTarget?.id ?? 'window', e.eventPhase);
        addEventListener('click', log, true); a.addEventListener('click', log);
        a.addEventListener('click', log, true); b.onclick = log; window.addEventListener('click', log);
        b.addEventListener('click', e => { e.stopPropagation(); console.log(window.event === e, e.isTrusted) }, { once: true });
        b.click(); b.click();
        console.log(window.event, a.dispatchEvent(new CustomEvent('own', { detail: 1, cancelable: true })))",
    );
    assert_eq!(
        log,
        "click window 1\nclick a 1\nclick b 2\ntrue false\nclick window 1\nclick a 1\nclick b 2\nclick a 3\nclick window 3\nundefined true"
    );
}

#[test]
fn objects_keep_their_properties() {
    let mut page = page("<div id=a><b></b></div>");
    page.run("a.firstChild.mark = 1; globalThis.weak = new WeakRef({}); let detached = document.createElement('p'); detached.append(document.createElement('q')); detached.firstChild.mark = 2; globalThis.inner = detached; detached = null");
    for _ in 0..4 {
        page.vm.collect_garbage();
        page.run("let junk = []; for (let i = 0; i < 1000; i++) junk.push(document.createElement('i'))");
    }
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval("a.firstChild.mark + inner.firstChild.mark"), "3");
    let count = page.world.document.borrow().loose_roots().count();
    assert!(count < 1100, "{count} loose trees are left");
}

#[test]
fn a_node_keeps_the_tree_around_it() {
    let mut page = page("");
    page.run("{ const p = document.createElement('p'); p.innerHTML = '<b><i></i></b>'; p.mark = 1; globalThis.deep = p.firstChild.firstChild }");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.eval("deep.parentNode.parentNode.mark"), "1");
    page.run("deep = null");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    let left = page.world.document.borrow().loose_roots().count();
    assert!(left <= 1, "{left} trees are left");
}

#[test]
fn custom_elements_and_shadow_trees_work() {
    let mut page = page("<x-a n=1>light</x-a>");
    let log = page.run(
        "customElements.define('x-a', class extends HTMLElement {
            static observedAttributes = ['n'];
            constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<slot></slot>'; }
            connectedCallback() { console.log('connected', this.shadowRoot.firstChild.assignedNodes()[0]?.data) }
            disconnectedCallback() { console.log('disconnected') }
            attributeChangedCallback(...args) { console.log(...args) }
        });
        const x = document.createElement('x-a'); x.setAttribute('n', 2); document.body.append(x); x.remove();",
    );
    assert_eq!(log, "n null 1 null\nconnected light\nn null 2 null\nconnected undefined\ndisconnected");
}

#[test]
fn forms_have_values() {
    check(
        "<form id=f><input name=t value=a><input type=checkbox name=c checked><select name=s><option>1<option selected>2</select>
        <textarea name=x>\nline</textarea><input type=number name=n value=3 max=5><button name=b value=v>go</button></form>",
        &[
            ("new URLSearchParams(new FormData(f))", "t=a&c=on&s=2&x=line&n=3"),
            ("f.elements.length + f.t.value + f.s.selectedIndex", "6a1"),
            ("(f.t.value = 'b', f.t.getAttribute('value') + f.t.value + f.t.selectionStart)", "ab1"),
            ("(f.n.stepUp(2), f.n.valueAsNumber + ' ' + f.checkValidity())", "5 true"),
            ("(f.n.value = 9, f.n.validity.rangeOverflow)", "true"),
            ("(f.reset(), f.t.value + f.n.value)", "a3"),
            ("(f.onsubmit = e => { e.preventDefault(); console.log(e.submitter.name) }, f.requestSubmit(f.b))", "b\nundefined"),
        ],
    );
}

#[test]
fn ranges_follow_changes() {
    check(
        "<p id=p>Hello <b>big</b> world</p>",
        &[
            (
                "(() => { const r = document.createRange(); r.setStart(p.firstChild, 1); r.setEnd(p.lastChild, 3); globalThis.r = r; return r })()",
                "ello big wo",
            ),
            ("(p.firstChild.deleteData(0, 3), r)", "lo big wo"),
            ("(getSelection().addRange(r), getSelection().rangeCount)", "1"),
            ("(r.deleteContents(), p.innerHTML)", "rld"),
        ],
    );
}

#[test]
fn templates_made_by_scripts_have_content() {
    let mut page = Page::new("", &[]);
    let source = "const t = document.createElement('template'); t.innerHTML = '<p>a</p>b';
        const c = t.cloneNode(true), n = t.cloneNode();
        console.log(t.childNodes.length, t.content.childNodes.length, c.content.childNodes.length,
            n.content.childNodes.length, c.innerHTML, t.content !== c.content)";
    assert_eq!(page.run(source), "0 2 2 0 <p>a</p>b true");
}

#[test]
fn document_all_acts_as_if_it_were_undefined() {
    let mut page = Page::new("<p id=a></p><a name=b></a><a name=b></a>", &[]);
    let source = "const all = document.all;
        console.log(typeof all, !all, all == null, all === undefined, (all ?? 1) === all, all.a.id, all('b').length,
            all('none'), all[0].localName, all instanceof HTMLAllCollection)";
    assert_eq!(page.run(source), "undefined true true false true a 2 null html true");
}
