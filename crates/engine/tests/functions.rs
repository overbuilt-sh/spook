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
