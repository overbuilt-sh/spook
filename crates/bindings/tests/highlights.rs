//! The CSS Custom Highlight API as seen by scripts.

mod common;
use common::Page;

#[test]
fn each_window_has_a_registry_and_highlights_keep_range_identity() {
    let mut page = Page::new("<!doctype html><body>words<iframe></iframe>", &[]);
    let log = page.run(
        "const reg = CSS.highlights, other = frames[0].CSS.highlights;
         const desc = Object.getOwnPropertyDescriptor(CSS, 'highlights');
         console.log(reg === CSS.highlights, reg instanceof HighlightRegistry, desc.set === undefined,
                     other !== reg, other === frames[0].CSS.highlights);
         const text = document.body.firstChild, a = new Range();
         a.selectNodeContents(text);
         const b = new StaticRange({startContainer:text, startOffset:0, endContainer:text, endOffset:5});
         const h = new Highlight(a, b, a);
         console.log(h.size, h.priority, h.type, h.has(b), h.has(a.cloneRange()), h.add(b) === h);
         h.priority = 4294967294; h.type = 'grammar-error'; h.type = 'unknown';
         console.log(h.priority, h.type, [...h][0] === a, [...h.entries()][1].every(x => x === b));
         console.log(reg.set('Tag', h) === reg, reg.get('Tag') === h, reg.has('tag'), other.size);
         reg.set('tag', new Highlight()).set('Tag', h).set(42, h);
         console.log([...reg.keys()].join(), [...reg.values()][2] === h, reg.get('42') === h);
         console.log(reg.delete('Tag'), reg.delete('Tag'), h.delete(a), h.size);
         h.clear(); reg.clear(); console.log(h.size, reg.size, getSelection().rangeCount);",
    );
    assert_eq!(
        log,
        "true true true true true\n2 0 highlight true false true\n-2 grammar-error true true\n\
         true true false 0\nTag,tag,42 true true\ntrue false true 1\n0 0 0"
    );
}

#[test]
fn iteration_follows_insertions_and_deletions_without_restarting() {
    let mut page = Page::new("<body>", &[]);
    let log = page.run(
        "const a = new Range(), b = new Range(), c = new Range(), h = new Highlight(a, b);
         const cursor = h.values();
         console.log(cursor.next().value === a);
         h.delete(a); h.add(c);
         console.log(cursor.next().value === b, cursor.next().value === c, cursor.next().done);
         h.add(a); console.log(cursor.next().done);
         const order = [];
         h.forEach(function(value, key, set) {
           order.push(value === key && set === h && this === order && set.delete(value));
         }, order);
         console.log(order.join(), h.size);
         const reg = CSS.highlights.set('a', h).set('b', h);
         const keys = [];
         reg.forEach((value, name, map) => {
           if (map === reg && value === h) keys.push(name);
           if (name === 'a') map.delete(name);
           if (name === 'b') map.clear(), map.set('c', h);
         });
         console.log(keys.join(), [...reg][0][0], reg[Symbol.iterator] === reg.entries,
                     h[Symbol.iterator] === h.values, h.keys === h.values, reg.keys !== reg.values);",
    );
    assert_eq!(log, "true\ntrue true true\ntrue\ntrue,true,true 0\na,b,c c true true true true");
}

#[test]
fn ordered_highlights_and_indexed_styles_can_iterate_during_form_edits() {
    let mut page = Page::new("<!doctype html><body style='height: 4px; width: 5px'>", &[]);
    let log = page.run(
        "const reg = CSS.highlights, h = new Highlight(), data = new FormData();
         reg.set('height', h).set('width', h);
         const styles = document.body.attributeStyleMap;
         const keys = styles.keys(), values = styles.values();
         reg.forEach((_, key) => {
           data.append(keys.next().value, values.next().value[0].toString());
           reg.delete(key);
           document.body.style.width = '7px';
         });
         data.forEach((value, key) => console.log(key, value));
         console.log(reg.size, keys.next().done, values.next().done);",
    );
    assert_eq!(log, "height 4px\nwidth 7px\n0 true true");
}

#[test]
fn invalid_calls_fail_before_changing_either_collection() {
    let mut page = Page::new("<body>", &[]);
    let log = page.run(
        "const h = new Highlight(), reg = CSS.highlights.set('x', h);
         for (const f of [() => new HighlightRegistry(), () => Highlight(), () => new Highlight(null),
                          () => h.add({}), () => h.add(), () => reg.set('x', {}), () => reg.get(),
                          () => h.values.call(reg), () => reg.forEach(1), () => reg.set(Symbol(), h)]) {
           try { f(); console.log('missed') } catch (e) { if (!(e instanceof TypeError)) console.log(e.name) }
         }
         console.log(h.size, reg.size, reg.get('x') === h);
         reg.set('\\ud800', h).set('\\ud801', h);
         console.log(reg.size, [...reg.keys()][1] === '\\ud800');",
    );
    assert_eq!(log, "0 1 true\n3 true");
}

#[test]
fn registration_traces_wrappers_and_detached_endpoints() {
    let mut page = Page::new("<body>", &[]);
    page.run(
        "{
           const t = document.createTextNode('words'), r = new Range();
           r.selectNodeContents(t);
           const s = new StaticRange({startContainer:t, startOffset:0, endContainer:t, endOffset:5});
           t.tag = 1; r.tag = 2; s.tag = 3;
           const h = new Highlight(r, s); h.tag = 4;
           CSS.highlights.set('words', h);
         }",
    );
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    let log = page.run(
        "const h = CSS.highlights.get('words'), [r, s] = h;
         r.startContainer.insertData(0, 'x');
         console.log(r.startContainer === s.startContainer, s.startContainer.tag, r.tag, s.tag, h.tag);
         console.log(r.endOffset, s.endOffset, r.toString());",
    );
    assert_eq!(log, "true 1 2 3 4\n6 5 xwords");
}
