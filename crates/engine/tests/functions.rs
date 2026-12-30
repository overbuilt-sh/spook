//! Functions in values that need to know the element: `if()`, `attr()` and
//! those that count siblings.

use spook_engine::Page;

fn page(html: &str) -> Page {
    let mut page = Page::new(800.0, 600.0);
    let look = "<!doctype html><script>const look = (id, ...names) => {
        const style = getComputedStyle(document.getElementById(id));
        return names.map((name) => style.getPropertyValue(name)).join(' ');
    }</script>";
    page.load_html(&format!("{look}{html}"), None);
    page.wait();
    page
}

fn check(page: &mut Page, script: &str, wanted: &str) {
    assert_eq!(page.evaluate(script).as_deref(), Ok(wanted), "{script}");
}

#[test]
fn values_are_chosen_by_conditions() {
    let mut page = page(
        "<style>
        #a { --x: 1; width: if(style(--x: 1): 11px; else: 22px);
             height: if(media(width > 900px): 5px; supports(display: grid): 6px; else: 7px);
             margin: 1px if(style(--no): 1px; style(not (--x: 2)) and media(screen): 2px) }
        #b { width: if(style(--x: 1): 5px); padding-top: if(what(1): 3px; else: 4px) }
        </style><div id=a></div><div id=b></div>",
    );
    check(&mut page, "look('a', 'width', 'height', 'margin-left')", "11px 6px 2px");
    check(&mut page, "a.style.setProperty('--x', 3); look('a', 'width')", "22px");
    check(&mut page, "look('b', 'padding-top')", "4px");
    check(&mut page, "'' + CSS.supports('width: if(else: 1px)')", "true");
    check(&mut page, "'' + CSS.supports('width: if(1px)')", "false");
    page.resize(1000.0, 600.0);
    page.wait();
    check(&mut page, "look('a', 'height')", "5px");
}

#[test]
fn attributes_have_types() {
    let mut page = page(
        "<style>
        p { width: attr(data-w px, 5px); height: attr(data-h type(<length>), 6px);
            color: attr(data-c type(<color>), rgb(1, 1, 1)); --w: attr(data-w type(<number>), 1);
            background-image: url(attr(data-w)); margin-top: calc(var(--w) * 1px) }
        p::before { content: attr(data-t, 'none') '!' }
        </style><p id=a data-w=33 data-h=44px data-c=red data-t=text></p><p id=b data-h=4></p>",
    );
    let names = "'width', 'height', 'color', 'margin-top'";
    check(&mut page, &format!("look('a', {names})"), "33px 44px rgb(255, 0, 0) 33px");
    check(&mut page, &format!("look('b', {names})"), "5px 6px rgb(1, 1, 1) 1px");
    check(&mut page, &format!("b.setAttribute('data-w', 8); look('b', {names})"), "8px 6px rgb(1, 1, 1) 8px");
    check(&mut page, "getComputedStyle(b, '::before').content", "\"none\" \"!\"");
    let script = "b.setAttribute('data-t', 'x'); getComputedStyle(b, '::before').content";
    check(&mut page, script, "\"x\" \"!\"");
}

#[test]
fn addresses_never_come_from_attributes() {
    let mut page = page(
        "<style>p { --a: attr(data-a); background-image: image-set(attr(data-a));
        list-style-image: image-set(var(--a)); }
        #b { --b: 'y.png'; background-image: image-set(var(--b)) }
        </style><p id=a data-a='https://example.com/x.png'></p><i id=b></i>",
    );
    check(&mut page, "look('a', 'background-image', 'list-style-image')", "none none");
    check(&mut page, "'' + look('b', 'background-image').includes('y.png')", "true");
    check(&mut page, "'' + [...getComputedStyle(a)].some((name) => name.includes('('))", "false");
    // Nor does a number tell which address to load.
    let mut page = self::page(
        "<style>p { --n: attr(data-n type(<number>)); --m: var(--n);
        background-image: if(style(--m: 7): url(x.png); else: none) }
        </style><p id=a data-n=7></p>",
    );
    assert_eq!(page.evaluate("getComputedStyle(a).backgroundImage").as_deref(), Ok("none"));
}

#[test]
fn siblings_are_counted() {
    let mut page = page(
        "<style>li { width: calc(sibling-index() * 10px); height: calc(1px * sibling-count());
        --i: sibling-index(); margin-left: calc(var(--i) * 1px) }
        </style><ul id=list><li id=a><li id=b><li id=c></ul>",
    );
    let names = "'width', 'height', 'margin-left'";
    check(&mut page, &format!("look('b', {names})"), "20px 3px 2px");
    check(&mut page, &format!("var first = a; a.remove(); look('b', {names})"), "10px 2px 1px");
    check(&mut page, &format!("list.prepend(first, 'text'); look('c', {names})"), "30px 3px 3px");
    check(&mut page, "'' + CSS.supports('width: sibling-index()')", "false");
    check(&mut page, "'' + CSS.supports('z-index: sibling-index()')", "true");
}

#[test]
fn sibling_values_follow_the_originating_element() {
    let mut page = page(
        "<style>
        @property --rank { syntax: '<integer>'; inherits: true; initial-value: 0 }
        html { order: calc(sibling-index() + sibling-count()); --count: sibling-count() }
        article { --rank: sibling-index(); width: calc(11px * sibling-index()) }
        article::before { content: ''; font-size: calc(10px * sibling-index());
                          font-weight: calc(100 * var(--count)) }
        span { order: var(--rank); z-index: var(--count) }
        </style><section id=group><b hidden></b>text<!-- comment -->
        <article id=item><span id=inner></span></article><i></i></section>
        <section id=other><b></b></section>",
    );
    // The registered rank is inherited as a number; the untyped count
    // is evaluated independently on the pseudo-element and on the span.
    let read = "var read = () => {
        const s = getComputedStyle(item, '::before');
        return [item.offsetWidth, s.fontSize, s.fontWeight, look('inner', 'order', 'z-index')].join(' ');
    }; read()";
    check(&mut page, "getComputedStyle(document.documentElement).order", "2");
    check(&mut page, read, "22 20px 300 2 1");
    check(&mut page, "group.prepend(item); read()", "11 10px 300 1 1");
    check(&mut page, "other.append(item); read()", "22 20px 200 2 1");
    check(&mut page, "other.firstElementChild.remove(); read()", "11 10px 100 1 1");
}

#[test]
fn sibling_integer_calculations_drive_counters() {
    let mut page = page(
        "<style>i { counter-increment: items calc(sibling-count());
                    counter-reset: rank calc(1 - sibling-index());
                    z-index: calc(sibling-count() / 2); order: calc(sibling-count() / -2) }
        </style><section><b id=first></b><i id=item></i><b></b></section>",
    );
    let read = "look('item', 'counter-increment', 'counter-reset', 'z-index', 'order')";
    check(&mut page, read, "items 3 rank -1 2 -1");
    check(&mut page, &format!("first.remove(); {read}"), "items 2 rank 0 1 -1");
    check(&mut page, "'' + CSS.supports('counter-increment: items 1.5')", "false");
    check(&mut page, "'' + CSS.supports('counter-set: items calc(sibling-index(1))')", "false");
}

#[test]
fn sibling_conditions_compare_numbers_and_lengths() {
    let mut page = page(
        "<style>
        @property --size { syntax: '<length>'; inherits: false; initial-value: 0px }
        ul { --index: sibling-index() }
        li { --size: calc(12px * sibling-index());
             --even: if(style(mod(sibling-index(), 2) = 0): yes; else: no);
             --match: if(style(--size = calc(12px * sibling-index())): yes; else: no);
             --last: if(style(--size = calc(12px * sibling-count())): yes; else: no);
             order: if(style(1 < --index <= 2): 5; else: 0);
             z-index: if(style(sibling-count() = 3): 9; else: 4) }
        </style><ul><li id=a><li id=b><li id=c></ul>",
    );
    let read = "look('b', '--even', '--match', '--last', 'order', 'z-index')";
    check(&mut page, read, "yes yes no 5 9");
    check(&mut page, &format!("a.remove(); {read}"), "no yes no 0 4");
    check(&mut page, &format!("c.remove(); {read}"), "no yes yes 0 4");
}

#[test]
fn sibling_queries_track_the_selected_container() {
    let mut page = page(
        "<style>
        @property --size { syntax: '<length>'; inherits: false; initial-value: 0px }
        .card { container: card / inline-size; width: 120px; --size: 120px }
        .card::before { content: '' }
        span { display: block; order: 0; z-index: 0 }
        @container card (width = calc(60px * sibling-index())) { span { order: 2 } }
        @container card (calc(30px * sibling-count()) < width <= calc(40px * sibling-count())) {
            span { z-index: 3 }
        }
        @container card style(--size: calc(40px * sibling-count())) { .card::before { order: 4 } }
        @container card style(--size = calc(60px * sibling-index())) { span { margin-left: 6px } }
        </style><section id=cards>text<!-- comment --><i id=first hidden></i>
        <div id=box class=card><div><span id=answer></span></div></div><b></b></section>",
    );
    let read = "var read = () => look('answer', 'order', 'z-index', 'margin-left') + ' ' +
        getComputedStyle(box, '::before').order; read()";
    check(&mut page, read, "2 3 6px 4");
    check(&mut page, "var saved = first; first.remove(); read()", "0 0 0px 0");
    check(&mut page, "cards.append(saved); read()", "0 3 0px 4");
    check(&mut page, "cards.prepend(saved); read()", "2 3 6px 4");
    check(&mut page, "cards.append(document.createElement('i')); read()", "2 0 6px 0");
}

#[test]
fn colors_that_follow_the_text_do_not_change_on_their_own() {
    let mut page = page(
        "<style>p { color: red; border: 1px solid; background: currentcolor; transition: all 9s }
        p.on { color: blue } p.own { border-left-color: lime }
        i { display: block; animation: a 1s -.25s paused linear; scale: 1 2 3 }
        @keyframes a { from { scale: 4 5 6; animation-composition: add } to { scale: 7 8 9 } }
        @supports at-rule(@property) and (not at-rule(@nothing)) { i { order: 3 } }
        </style><p id=a>a</p><i id=b></i>
        <div id=s style='height:10px'><span><p style='border:0;position:relative;top:-90px;height:100px;margin:0'></p></span></div>",
    );
    let names = "a.getAnimations().map(a => a.transitionProperty).sort().join()";
    check(&mut page, &format!("getComputedStyle(a).color; a.className = 'on'; {names}"), "color");
    check(&mut page, &format!("a.className = 'on own'; {names}"), "border-left-color,color");
    check(&mut page, "look('b', 'scale', 'order')", "4.75 9.5 15.75 3");
    check(&mut page, "'' + s.scrollHeight", "10");
}
