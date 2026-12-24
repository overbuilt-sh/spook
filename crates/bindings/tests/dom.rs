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

/// Old pages send their forms with `document.name.submit()`.
#[test]
fn documents_know_elements_by_name() {
    check(
        "<form name=one id=f><input name=field value=v></form><img name=twice><form name=twice></form>
         <img id=picture name=p><img id=plain><a name=link></a><form name=title></form><form name=''></form>",
        &[
            ("document.one === document.forms[0]", "true"),
            ("document.one.field.value + document['one'].id", "vf"),
            ("'one' in document && document.hasOwnProperty('one')", "true"),
            ("document.twice.length + String(document.twice)", "2[object HTMLCollection]"),
            ("document.picture === document.p && document.p.id", "picture"),
            ("[document.f, document.plain, document.link, document['']].join()", ",,,"),
            // What documents have themselves stays.
            ("document.title + typeof document.body", "tobject"),
            ("Object.keys(document).filter(name => ['one', 'twice', 'p', 'picture', 'title'].includes(name)).join()", "one,twice,picture,p"),
            // The same place in a script asks before and after there is one.
            (
                "(() => { const ask = () => typeof document.late; const log = [ask(), ask()];
                    const form = document.createElement('form'); form.name = 'late';
                    document.body.append(form); log.push(ask(), document.late === form);
                    form.remove(); log.push(ask()); return log.join() })()",
                "undefined,undefined,object,true,undefined",
            ),
            (
                "(() => { const ask = () => document.own; const log = [ask()]; document.own = 5; log.push(ask());
                    document.body.insertAdjacentHTML('beforeend', '<form name=own></form>');
                    log.push(ask(), document.own); return log.join() })()",
                ",5,5,5",
            ),
            (
                "(() => { const other = new DOMParser().parseFromString('<form name=x></form>', 'text/html');
                    return [other.x === other.forms[0], document.x].join() })()",
                "true,",
            ),
        ],
    );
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
fn the_content_of_a_template_outlives_it() {
    let mut page = page("");
    page.run(
        "{ const make = markup => { const t = document.createElement('template'); t.innerHTML = markup; return t.content };
            globalThis.whole = make('<p>a<template><i>b</i></template></p>'); globalThis.inner = make('<svg><g/></svg>').firstChild }",
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    let source = "[whole.cloneNode(true).firstChild.firstChild.data, inner.cloneNode(true).outerHTML,
        whole.querySelector('template').content.textContent].join(' ')";
    assert_eq!(page.eval(source), "a <svg><g></g></svg> b");
    page.run("whole = inner = null");
    for _ in 0..4 {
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
