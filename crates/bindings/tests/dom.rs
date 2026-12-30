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
fn move_before_validates_before_changing_the_tree() {
    let mut page = page("");
    let log = page.run(
        "const root = document.createDocumentFragment(), a = document.createElement('div');
         const b = document.createComment('b'), text = document.createTextNode('x');
         root.append(a, b, text);
         const errors = [];
         for (const attempt of [
             () => a.moveBefore(text),
             () => document.body.moveBefore(a, null),
             () => a.moveBefore(b, text),
             () => a.moveBefore(a, null),
             () => document.moveBefore(document.doctype, null)
         ]) {
             try { attempt() } catch (e) { errors.push(e.name) }
         }
         root.moveBefore(b, b);
         errors.push(b.previousSibling === a && b.nextSibling === text);
         root.moveBefore(text, a);
         errors.push(root.firstChild === text, a.moveBefore(b, null) === undefined, b.parentNode === a);
         console.log(errors.join());",
    );
    assert_eq!(
        log,
        "TypeError,HierarchyRequestError,NotFoundError,HierarchyRequestError,HierarchyRequestError,true,true,true,true"
    );
}

#[test]
fn move_before_updates_ranges_and_both_observed_parents() {
    let mut page = page("<div><b>x</b></div><section><i></i></section>");
    let log = page.run(
        "const a = document.querySelector('div'), b = document.querySelector('section');
         const node = a.firstChild, range = document.createRange();
         range.setStart(node.firstChild, 1);
         range.setEnd(b, 1);
         const observer = new MutationObserver(() => {});
         observer.observe(a, {subtree:true, childList:true});
         observer.observe(b, {childList:true});
         b.moveBefore(node, b.firstChild);
         node.append('y');
         const records = observer.takeRecords();
         console.log([range.startContainer === a, range.startOffset, range.endOffset,
             records.length, records[0].removedNodes[0] === node, records[1].addedNodes[0] === node,
             records[1].nextSibling === b.lastChild, records[2].target === node].join());",
    );
    assert_eq!(log, "true,0,2,3,true,true,true,true");
}

#[test]
fn move_before_preserves_focus_and_dispatches_move_reactions() {
    let mut page = page("<div><input></div><section></section>");
    let log = page.run(
        "const events = [], box = document.querySelector('div'), input = box.firstChild;
         customElements.define('x-modern', class extends HTMLElement {
             connectedMoveCallback() { events.push('move') }
             disconnectedCallback() { events.push('unexpected') }
         });
         customElements.define('x-legacy', class extends HTMLElement {
             disconnectedCallback() { events.push('left') }
             connectedCallback() { events.push('joined') }
         });
         box.append(document.createElement('x-modern'), document.createElement('x-legacy'));
         input.focus();
         events.length = 0;
         document.querySelector('section').moveBefore(box, null);
         events.push(document.activeElement === input);
         console.log(events.join());",
    );
    assert_eq!(log, "move,left,joined,true");
}

#[test]
fn move_before_retargets_focus_through_nested_shadow_roots() {
    let mut page = page("<div></div><section></section><input>");
    let log = page.run(
        "const host = document.querySelector('div'), outer = host.attachShadow({mode:'open'});
         const box = document.querySelector('section'), inner = box.attachShadow({mode:'closed'});
         const field = document.querySelector('input');
         field.focus();
         const results = [outer.activeElement === null, inner.activeElement === null];
         inner.moveBefore(field, null);
         results.push(document.activeElement === box, inner.activeElement === field);
         outer.moveBefore(box, null);
         results.push(document.activeElement === host, outer.activeElement === box,
             inner.activeElement === field);
         document.body.moveBefore(field, null);
         results.push(document.activeElement === field, outer.activeElement === null,
             inner.activeElement === null);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true,true,true,true,true,true");
}

#[test]
fn move_before_keeps_parser_associations_inside_a_subtree() {
    let mut page = page(
        "<table><form><tr><td><input><img name=pic></td></tr></table></form>
         <form id=outer></form>",
    );
    let log = page.run(
        "const table = document.querySelector('table'), form = table.querySelector('form');
         const field = table.querySelector('input'), image = table.querySelector('img');
         const destination = document.getElementById('outer');
         destination.moveBefore(table, null);
         const results = [field.form === form, form.pic === image, destination.pic === undefined];
         destination.moveBefore(table.querySelector('td'), null);
         results.push(field.form === destination, destination.pic === image, form.pic === undefined);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true,true");
}

#[test]
fn moving_a_form_away_resets_controls_left_behind() {
    let mut page = page("<table><form><tr><td><input type=image><img name=pic></td></tr></table></form>");
    let log = page.run(
        "const form = document.querySelector('form'), field = document.querySelector('input');
         const results = [field.form === form, form.pic === document.querySelector('img')];
         document.body.moveBefore(form, null);
         results.push(field.form === null, form.pic === undefined);
         form.append(field);
         document.body.append(field);
         results.push(field.form === null);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true");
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
fn xml_dom_parser_keeps_document_identity_and_reports_namespace_errors() {
    let log = page("").run(
        r#"const parser = new DOMParser(), results = [];
           for (const type of ['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml']) {
               for (const source of ['<Item/>', '<Item xmlns:xml="urn:other"/>']) {
                   const doc = parser.parseFromString(source, type), root = doc.documentElement;
                   results.push(doc instanceof Document && !(doc instanceof XMLDocument) &&
                       doc.contentType === type && doc.URL === document.URL && doc.defaultView === null &&
                       root.ownerDocument === doc && root.localName ===
                           (source === '<Item/>' ? 'Item' : 'parsererror'));
               }
           }
           const xml = '<script xmlns="http://www.w3.org/1999/xhtml">globalThis.ran = true</script>';
           const inert = parser.parseFromString(xml, 'application/xhtml+xml');
           document.body.append(inert.documentElement);
           const created = document.implementation.createDocument(null, 'r', null);
           results.push(!globalThis.ran, created instanceof XMLDocument);
           console.log(results.join());"#,
    );
    assert_eq!(log, "true,true,true,true,true,true,true,true,true,true");
}

#[test]
fn xml_fragment_context_follows_namespace_lookup_and_failed_pastes_are_atomic() {
    let log = page("").run(
        r#"const xmlns = 'http://www.w3.org/2000/xmlns/';
           const doc = new DOMParser().parseFromString('<r xmlns="urn:a" xmlns:p="urn:b"/>', 'text/xml');
           const root = doc.documentElement;
           const box = root.appendChild(doc.createElementNS(null, 'box'));
           box.setAttribute('xmlns', 'urn:ignored');
           box.innerHTML = '<one/><p:two/>';
           const results = [box.firstChild.namespaceURI, box.lastChild.namespaceURI];
           const item = doc.createElementNS('urn:own', 'p:item');
           item.setAttributeNS(xmlns, 'xmlns:p', 'urn:conflict');
           item.setAttributeNS(xmlns, 'xmlns:xml', 'urn:conflict');
           item.innerHTML = '<p:x xml:lang="en"/>';
           results.push(item.firstChild.namespaceURI, item.firstChild.getAttributeNS(
               'http://www.w3.org/XML/1998/namespace', 'lang'));
           root.innerHTML = '<plain xmlns=""/>';
           results.push(root.innerHTML);
           root.firstChild.outerHTML = root.firstChild.outerHTML;
           const old = root.firstChild;
           results.push(old.namespaceURI === null);
           const invalid = ['<ok/><bad xmlns:xmlns=""/>', '<?xml version="1.0"?><item/>', '<bad>&#xFFFF;</bad>'];
           for (const bad of invalid) {
               try { root.innerHTML = bad } catch (e) { results.push(e.name, root.firstChild === old) }
           }
           console.log(results.join());"#,
    );
    assert_eq!(
        log,
        r#"urn:a,urn:b,urn:own,en,<plain xmlns=""/>,true,SyntaxError,true,SyntaxError,true,SyntaxError,true"#
    );
}

#[test]
fn xml_serializer_repairs_prefix_conflicts_and_preserves_expanded_names() {
    let log = page("").run(
        r#"const xmlns = 'http://www.w3.org/2000/xmlns/', xml = 'http://www.w3.org/XML/1998/namespace';
           const doc = new Document(), root = doc.createElementNS('urn:root', 'p:root');
           root.setAttributeNS(xmlns, 'xmlns:p', 'urn:other');
           root.setAttributeNS(xmlns, 'xmlns:ns1', 'urn:taken');
           const a = root.appendChild(doc.createElement('a')), b = root.appendChild(doc.createElement('b'));
           a.setAttributeNS('urn:new', 'p:id', '1');
           a.setAttributeNS('urn:new', 'label', 'two');
           a.setAttributeNS(xml, 'lang', 'en');
           const special = 'urn:a"&<\t\n\r';
           b.setAttributeNS(special, 'data', '3');
           const serialized = new XMLSerializer().serializeToString(root);
           const copy = new DOMParser().parseFromString(serialized, 'application/xml').documentElement;
           console.log([copy.namespaceURI, copy.prefix, copy.lookupNamespaceURI('p'),
               copy.lookupNamespaceURI('ns1'), copy.firstChild.getAttributeNS('urn:new', 'id'),
               copy.firstChild.getAttributeNS('urn:new', 'label'),
               copy.firstChild.getAttributeNS(xml, 'lang'), copy.firstChild.lookupNamespaceURI('ns3'),
               copy.lastChild.lookupNamespaceURI('ns4') === special,
               copy.lastChild.getAttributeNS(special, 'data')].join());"#,
    );
    assert_eq!(log, "urn:root,ns2,urn:other,urn:taken,1,two,en,urn:new,true,3");
}

#[test]
fn xml_markup_getters_reject_unserializable_nodes_without_changing_xml_serializer() {
    let log = page("").run(
        r#"const doc = new Document(), root = doc.createElement('root'), results = [];
           const attr = doc.createElement('item');
           attr.setAttribute('xmlns', 'urn:x');
           for (const node of [doc.createElement('bad:name'), doc.createTextNode('\f'), attr,
                               doc.createProcessingInstruction('XmL', 'data'), doc.createComment('a--b')]) {
               root.replaceChildren(node);
               for (const key of ['innerHTML', 'outerHTML']) {
                   try { results.push(root[key]) } catch (e) { results.push(e.name) }
               }
           }
           const html = document.createElement('div');
           html.append(document.createComment('a--b'));
           console.log([results.length, results.every(v => v === 'InvalidStateError'),
               new XMLSerializer().serializeToString(root.firstChild), html.innerHTML].join());"#,
    );
    assert_eq!(log, "10,true,<!--a--b-->,<!--a--b-->");
}

#[test]
fn xml_template_markup_getter_uses_its_content_fragment() {
    let log = page("").run(
        r#"const markup = '<template xmlns="http://www.w3.org/1999/xhtml">A<b>B</b><!--C-->D</template>';
           const template = new DOMParser().parseFromString(markup, 'application/xhtml+xml').documentElement;
           const saved = template.innerHTML;
           template.innerHTML = saved;
           console.log([template.childNodes.length, template.content.childNodes.length,
               template.content.textContent, template.outerHTML === markup].join());"#,
    );
    assert_eq!(log, "0,4,ABD,true");
}

/// Ids, tags and classes are looked up in other ways than the rest, which has
/// to find the same.
#[test]
fn selectors_find_the_same_in_every_way() {
    let mut page = page(
        "<!DOCTYPE html><div id=out><p id=a class='x'>1</p><div id=in class='x y'><p id=a class='xy y'>2</p>\
         <p id=b class=' y\tx '>3</p><svg><linearGradient class=x /></svg></div></div><p id=a name=b>4</p>",
    );
    page.run(
        "globalThis.all = (root, selector) => [...root.querySelectorAll(selector)].map(e => e.textContent || e.localName).join();
        globalThis.both = (root, selector) => {
            const list = all(root, selector), first = root.querySelector(selector);
            // The walk through everything, as this form is not looked up.
            const slow = all(root, `:is(${selector}):not(none)`);
            if (list !== slow) return `${list} is not ${slow}`;
            return first === (root.querySelectorAll(selector)[0] ?? null) ? list : 'another first';
        };
        globalThis.out = document.getElementById('out'); globalThis.inner = document.getElementById('in');
        globalThis.loose = document.createElement('div'); loose.id = 'a';
        loose.innerHTML = '<i id=a><b>5</b></i><b class=x>6</b>';
        globalThis.shadow = document.createElement('div').attachShadow({ mode: 'open' });
        shadow.innerHTML = '<p id=a>7</p><div id=out><p id=b>8</p></div>';
        document.body.append(shadow.host);",
    );
    for (script, expected) in [
        ("both(document, '#a')", "1,2,4"),
        ("both(inner, '#a')", "2"),
        ("both(inner, 'p#a.y')", "2"),
        ("both(document, 'div > #a')", "1,2"),
        ("both(document, '#in #a')", "2"),
        ("both(inner, '#out #a')", "2"),
        ("both(document, '#b, #a')", "1,2,3,4"),
        ("both(document, '#b, #none, p#b')", "3"),
        ("both(document, '#a, .y')", "1,23,2,3,4"),
        ("both(document, '#none')", ""),
        ("both(document, '#none p')", ""),
        // One of two with the id, and what is next to one.
        ("both(document, '#a + div p')", "2,3"),
        ("both(document, '#in p')", "2,3"),
        ("both(inner, '#in p')", "2,3"),
        ("both(inner, '#out > div > p')", "2,3"),
        ("both(document, '#in ~ p')", ""),
        ("both(document, '.x')", "1,23,3,linearGradient"),
        ("both(document, '.x.y')", "23,3"),
        ("both(document, 'P.y')", "2,3"),
        ("both(document, 'linearGradient.x')", "linearGradient"),
        ("both(inner, '*')", "2,3,svg,linearGradient"),
        // Loose trees, whose root is not below itself.
        ("both(loose, '#a')", "5"),
        ("both(loose, '#a b')", "5,6"),
        ("both(loose, '#a > .x')", "6"),
        // Shadow trees have their own ids, and are not looked into.
        ("both(shadow, '#a')", "7"),
        ("both(shadow, '#out #b')", "8"),
        ("both(shadow, '#in')", ""),
        // Names are those of now.
        ("(out.id = 'new', both(document, '#out')) + both(document, '#new > p')", "1"),
        ("(inner.remove(), both(document, '#a')) + both(inner, '#a')", "1,42"),
        (
            "out.matches('div') + ',' + out.matches('.x') + ',' + inner.lastChild.closest('.y').id",
            "true,false,in",
        ),
        ("(() => { try { out.matches('::') } catch (e) { return e.name } })()", "SyntaxError"),
    ] {
        assert_eq!(page.eval(script), expected, "{script}");
    }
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
fn slots_hear_about_their_content() {
    let mut page = page("<div id=h><i>a</i><b slot=x>b</b></div>");
    let mut told = |script: &str| {
        page.run(&format!("log = []; {script}"));
        page.eval("log.sort().join(' ')")
    };
    // The content was there before the slots.
    let start = "var log, root = h.attachShadow({ mode: 'open' });
        root.addEventListener('slotchange', e => log.push(e.target.id + e.target.assignedNodes().length));
        root.innerHTML = '<p><slot id=s></slot></p><slot id=x name=x></slot><slot id=y name=y>-</slot>'; log = []";
    assert_eq!(told(start), "s1 x1");
    assert_eq!(told("h.append('text')"), "s2");
    assert_eq!(told("h.append(document.createComment(''))"), "");
    assert_eq!(told("h.firstChild.slot = 'y'"), "s1 y1");
    assert_eq!(told("root.querySelector('#x').name = 'none'"), "x0");
    assert_eq!(told("root.querySelector('#x').name = 'x'"), "x1");
    // One in front takes the content, and gives it back.
    assert_eq!(told("n = document.createElement('slot'); n.id = 'n'; root.prepend(n)"), "n1 s0");
    assert_eq!(told("n.remove()"), "s1");
    assert_eq!(told("h.lastElementChild.remove(); root.querySelector('#x').append('own')"), "x0");
}

#[test]
fn expressions_find_nodes() {
    let mut page = page(
        "<ul id=u class='a b'><li>1</li><li id=two title=t>2 <b>x</b></li><li>30</li></ul>
         <svg><path id=p /></svg><!--c--><div><p>last</p></div>",
    );
    page.run(
        "var all = (path, from = document, names = null) => {
             const found = document.evaluate(path, from, names, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
             return Array.from({ length: found.snapshotLength }, (_, i) => found.snapshotItem(i))
                 .map(n => n.id || n.value || n.data || n.nodeName).join();
         };
         var one = (path, from = document) => {
             const r = document.evaluate(path, from);
             return [r.resultType, r.resultType == 1 ? r.numberValue : r.resultType == 2 ? r.stringValue : r.booleanValue].join(' ');
         };
         var fails = f => { try { f() } catch (e) { return e.name } };",
    );
    for (expression, expected) in [
        // Steps and predicates
        ("all('//li[2]')", "two"),
        ("all('//LI[@Title]/b/text()')", "x"),
        ("all('/html/body/ul/li[last()]/text()')", "30"),
        ("all('id(\"two u\")')", "u,two"),
        ("all('.//b/ancestor::*[2]')", "u"),
        ("all('//b/ancestor::*')", "HTML,BODY,u,two"),
        ("all('(//b/ancestor::*)[1]')", "HTML"),
        ("all('preceding-sibling::li | following-sibling::*/text()', two)", "LI,30"),
        ("all('//b/preceding::text()[1]')", "2 "),
        ("all('//li[. > 1 and not(@id)] | //li[1]')", "LI,LI"),
        ("all('//ul//*[1]')", "LI,B"),
        ("all('//*[contains(concat(\" \", normalize-space(@class), \" \"), \" b \")]')", "u"),
        ("all('//comment()')", "c"),
        ("all('@*', two)", "two,t"),
        ("all('@id/..', two)", "two"),
        ("all('/', two.getAttributeNode('id'))", "#document"),
        // Namespaces
        ("all('//path')", ""),
        ("all('//s:path', document, () => 'http://www.w3.org/2000/svg')", "p"),
        ("all('//s:*', document, { lookupNamespaceURI: () => 'http://www.w3.org/2000/svg' })", "svg,p"),
        ("fails(() => all('//s:path'))", "NamespaceError"),
        // Values
        ("one('count(//li) * 2 - 1 div 4')", "1 5.75"),
        ("one('sum(//li)')", "1 NaN"),
        ("one('-(3 mod -2) + --1')", "1 0"),
        ("one('string(//li[3] div 4)')", "2 7.5"),
        ("one('substring(\"12345\", 1.5, 2.6)')", "2 234"),
        ("one('translate(\"bar\", \"abc\", \"AB\")')", "2 BAr"),
        ("one('local-name(//*[@id=\"p\"])')", "2 path"),
        ("one('//li = 30 or 1 div 0 < 0')", "3 true"),
        ("one('//li != //li')", "3 true"),
        ("one('div div div', document.body)", "1 NaN"),
        // What is not right
        ("fails(() => one('//li['))", "SyntaxError"),
        ("fails(() => one('nothing()'))", "SyntaxError"),
        ("fails(() => one('(' .repeat(9999)))", "SyntaxError"),
        ("fails(() => all('1'))", "TypeError"),
        ("fails(() => one('count(1)'))", "TypeError"),
        // Iterators end when the page changes.
        ("(r = document.evaluate('//li', document), r.iterateNext(), r.iterateNext().id)", "two"),
        ("(document.createElement('i'), r.invalidIteratorState)", "false"),
        ("(u.append('new'), r.invalidIteratorState + fails(() => r.iterateNext()))", "trueInvalidStateError"),
        (
            "new XPathEvaluator().createExpression('//li').evaluate(document, 9).singleNodeValue.outerHTML",
            "<li>1</li>",
        ),
    ] {
        assert_eq!(page.eval(expression), expected, "{expression}");
    }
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
fn required_select_distinguishes_empty_options_from_placeholders() {
    check(
        "<form id=f><select required id=s><option value=''>Choose<option value=''>None</select></form>
         <select required id=g><optgroup label='Items'><option value=''>None</optgroup></select>",
        &[
            (
                "(f.onsubmit = e => { e.preventDefault(); console.log('sent') }, f.requestSubmit())",
                "undefined",
            ),
            ("s.validity.valueMissing", "true"),
            ("(s.selectedIndex = 1, f.requestSubmit())", "sent\nundefined"),
            ("g.checkValidity()", "true"),
            ("(s.selectedIndex = 0, s.size = 2, s.checkValidity())", "true"),
            ("(s.size = 1, s.multiple = true, s.checkValidity())", "true"),
            ("(s.selectedIndex = -1, s.validity.valueMissing)", "true"),
        ],
    );
}

#[test]
fn multiple_email_pattern_checks_each_address() {
    check(
        "<input id=m type=email multiple pattern='[a-z]+@example[.]org'>
         <input id=t multiple pattern='a,b' value='a,b'>",
        &[
            ("(m.value = 'a@example.org, b@example.org', m.checkValidity())", "true"),
            ("(m.value = 'a@example.org,b@example.net', m.validity.patternMismatch)", "true"),
            ("(m.pattern = '(', m.checkValidity())", "true"),
            ("t.checkValidity()", "true"),
        ],
    );
}

#[test]
fn time_range_wraps_at_midnight() {
    check(
        "<input id=t type=time min=22:00 max=06:00><input id=n type=number min=22 max=6 value=23>",
        &[
            ("['22:00','23:59','00:00','06:00'].every(v => (t.value = v, t.checkValidity()))", "true"),
            ("(t.value = '12:00', t.validity.rangeUnderflow && t.validity.rangeOverflow)", "true"),
            ("(t.min = '02:00', !t.validity.rangeUnderflow && t.validity.rangeOverflow)", "true"),
            ("n.validity.rangeOverflow", "true"),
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
