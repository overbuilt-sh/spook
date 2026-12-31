//! Boxes that are placed next to others.

use spook_engine::Page;

fn open(css: &str, body: &str) -> Page {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }} #a {{ anchor-name: --a; width: 40px; height: 20px }}
        #t {{ position: absolute; position-anchor: --a; width: 10px; height: 10px; background: #0f0 }}
        {css}</style>{body}
        <script>const at = (e = t) => {{ const r = e.getBoundingClientRect(); return `${{r.x}},${{r.y}}` }}</script>"
    );
    page.load_html(&html, None);
    page.wait();
    page
}

fn color(page: &mut Page, x: usize, y: usize) -> [u8; 4] {
    let mut pixels = vec![0; 200 * 200 * 4];
    assert!(page.render(&mut pixels, 200, 200, 1.0));
    let at = (y * 200 + x) * 4;
    [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
}

#[test]
fn boxes_go_next_to_their_anchor() {
    let mut page = open("#a { margin: 50px 0 0 60px }", "<div id=t></div><div id=a></div>");
    for (style, place) in [
        ("top: anchor(bottom); left: anchor(right)", "100,70"),
        ("bottom: anchor(top); right: anchor(--a left)", "50,40"),
        ("top: anchor(--b top, 7px); left: calc(anchor(center) - 5px)", "75,7"),
        ("top: anchor(--b top, calc(10% + 3px)); left: 0", "0,23"),
        ("position-area: bottom", "75,70"),
        ("position-area: top left", "50,40"),
        ("position-area: right span-bottom", "100,50"),
        ("position-area: left; align-self: start", "50,0"),
        ("top: 0; left: 0; margin-left: anchor-size(width)", "40,0"),
        ("top: 0; justify-self: anchor-center", "75,0"),
    ] {
        let script = format!("t.style.cssText = '{style}'; at()");
        assert_eq!(page.evaluate(&script).unwrap(), place, "{style}");
    }
    let used = "t.style.cssText = 'top: anchor(bottom); left: anchor(--b left)';
        const s = getComputedStyle(t); [s.top, s.left, s.bottom].join()";
    assert_eq!(page.evaluate(used).unwrap(), "70px,0px,120px");
}

#[test]
fn boxes_follow_an_anchor_that_scrolls() {
    let mut page = open(
        "#t { position: fixed; top: anchor(bottom); left: anchor(left) } #a { margin-top: 100px }
        #box { height: 150px; overflow: auto } #box p { height: 400px } body { height: 900px }",
        "<div id=box><div id=a></div><p></p></div><div id=t></div>",
    );
    assert_eq!(page.evaluate("at()").unwrap(), "0,120");
    assert_eq!(color(&mut page, 5, 125), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("scrollTo(0, 30); at()").unwrap(), "0,90");
    assert_eq!(color(&mut page, 5, 95), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("box.scrollTop = 40; at()").unwrap(), "0,50");
    assert_eq!(color(&mut page, 5, 55), [0, 255, 0, 255]);
    assert_eq!(page.element_id_at(5.0, 55.0).as_deref(), Some("t"));
}

#[test]
fn boxes_do_not_show_without_their_anchor() {
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    let mut page = open(
        "#t { top: anchor(bottom); left: anchor(left) } #i { position: relative; z-index: 1; height: 5px }
        #box { margin-top: 50px; height: 100px; overflow: auto } #box p { height: 400px }
        #u { position: absolute; top: anchor(--b bottom); left: 100px; width: 10px; height: 10px;
             background: #0f0; position-anchor: --b } #t { anchor-name: --b }",
        "<div id=box><div id=a></div><p></p></div><div id=t><div id=i></div></div><div id=u></div>",
    );
    assert_eq!(color(&mut page, 5, 77), GREEN);
    assert_eq!(color(&mut page, 105, 85), GREEN);
    page.evaluate("box.scrollTop = 15; ''").unwrap();
    assert_eq!(color(&mut page, 5, 62), GREEN);
    // Nothing of the anchor is left, so what is next to the box goes as well.
    page.evaluate("box.scrollTop = 30; ''").unwrap();
    assert_ne!(color(&mut page, 5, 45), GREEN);
    assert_ne!(color(&mut page, 105, 55), GREEN);
    assert_ne!(page.element_id_at(5.0, 45.0).as_deref(), Some("t"));
    page.evaluate("t.style.positionVisibility = 'always'; ''").unwrap();
    assert_eq!(color(&mut page, 5, 45), GREEN);
    assert_eq!(color(&mut page, 105, 55), GREEN);
    page.evaluate("t.style.positionVisibility = ''; box.scrollTop = 0; ''").unwrap();
    assert_eq!(color(&mut page, 5, 77), GREEN);
    page.evaluate("a.style.visibility = 'hidden'; ''").unwrap();
    assert_ne!(color(&mut page, 5, 77), GREEN);
    // What cuts off both of them does not count.
    page.evaluate("a.style.visibility = ''; box.style.position = 'relative'; box.append(t); ''").unwrap();
    page.evaluate("box.scrollTop = 20; t.style.height = '40px'; ''").unwrap();
    assert_eq!(color(&mut page, 5, 77), GREEN);

    let mut page =
        open("#t { position-visibility: anchor-valid; top: anchor(bottom, 50px) }", "<div id=t></div>");
    assert_ne!(color(&mut page, 5, 55), GREEN);
    page.evaluate("t.style.top = '50px'; ''").unwrap();
    assert_eq!(color(&mut page, 5, 55), GREEN);

    let mut page = open(
        "#t { position-visibility: no-overflow; left: 0; top: 50px } #c { position: relative; height: 60px }",
        "<div id=c><div id=t></div></div>",
    );
    assert_eq!(color(&mut page, 5, 55), GREEN);
    page.evaluate("t.style.height = '11px'; ''").unwrap();
    assert_ne!(color(&mut page, 5, 55), GREEN);
}

#[test]
fn boxes_that_do_not_show_are_hidden_for_scripts() {
    let mut page = open(
        "#s { width: 100px; height: 60px; overflow: auto } #a { margin-top: 30px }
        #s i { display: block; height: 500px }
        #t { position: absolute; position-area: bottom; width: 40px } #b { visibility: visible }",
        "<div id=s><div id=a></div><i></i></div><div id=t><button id=b>Go</button></div>",
    );
    let look = "b.focus(); [t.checkVisibility(), t.checkVisibility({ visibilityProperty: true }),
        b.checkVisibility({ checkVisibilityCSS: true }), document.activeElement == b, t.innerText].join()";
    let has_button = |page: &mut Page| {
        page.forget_accessible();
        page.read_accessible().iter().flat_map(|update| &update.nodes).any(|node| node.name == "Go")
    };
    assert_eq!(page.evaluate(look).unwrap(), "true,true,true,true,Go");
    assert!(has_button(&mut page));
    // The anchor is out of what scrolls it now.
    page.evaluate("b.blur(); s.scrollTop = 200; ''").unwrap();
    page.wait();
    assert_eq!(page.evaluate(look).unwrap(), "true,false,false,false,");
    assert!(!has_button(&mut page));
    page.evaluate("s.scrollTop = 0; ''").unwrap();
    page.wait();
    assert_eq!(page.evaluate(look).unwrap(), "true,true,true,true,Go");
    assert!(has_button(&mut page));
}

#[test]
fn names_have_scopes() {
    let mut page = open(
        "li { anchor-scope: --i; height: 30px; display: block } i { anchor-name: --i; display: block }
        b { position: absolute; top: anchor(--i bottom); height: 1px; width: 1px }",
        "<li><i>&nbsp;</i><b id=t></b></li><li><i>&nbsp;</i><b id=u></b></li>",
    );
    assert_eq!(page.evaluate("u.getBoundingClientRect().y - t.getBoundingClientRect().y").unwrap(), "30");
}

#[test]
fn rules_in_shadow_trees_see_names_from_outside() {
    let mut page = open("#a { margin-left: 30px }", "<div id=a></div><div id=host></div>");
    let script = "const root = host.attachShadow({ mode: 'open' });
        root.innerHTML = `<style>b, i { position: absolute; left: anchor(--a left); top: 0 }
        i { anchor-name: --in }</style><b></b><i></i>`;
        const u = document.body.appendChild(document.createElement('div'));
        u.style.cssText = 'position: absolute; top: 0; left: anchor(--in left, 7px)';
        [at(root.querySelector('b')), at(u)].join(' ')";
    assert_eq!(page.evaluate(script).unwrap(), "30,0 7,0");
}

#[test]
fn popovers_belong_to_their_buttons() {
    let mut page = open(
        "button { margin: 50px 0 0 40px; width: 60px; height: 20px; display: block }
        #p { margin: 0; border: 0; padding: 0; width: 10px; height: 10px; position-area: bottom span-right }",
        "<button id=b popovertarget=p></button><div id=p popover></div>",
    );
    assert_eq!(page.evaluate("b.click(); at(p)").unwrap(), "40,70");
}

#[test]
fn boxes_that_open_after_scrolling_know_where_their_anchor_is() {
    let mut page = open(
        "#a { margin-top: 900px } body { height: 2000px }
        #t { position: fixed; position-area: bottom; display: none }",
        "<div id=a></div><div id=t></div>",
    );
    page.evaluate("scrollTo(0, 850); t.style.display = 'block'; ''").unwrap();
    assert_eq!(page.evaluate("at()").unwrap(), "15,70");
    assert_eq!(color(&mut page, 20, 75), [0, 255, 0, 255]);
    // From then on it only moves along.
    assert_eq!(page.evaluate("scrollTo(0, 750); at()").unwrap(), "15,170");
    assert_eq!(page.evaluate("t.style.color = 'red'; t.style.width = '20px'; at()").unwrap(), "10,170");
}

#[test]
fn only_the_window_is_around_what_is_on_top() {
    let mut page = open(
        "#b { position: relative; left: 50px; transform: translateX(30px); overflow: hidden; width: 9px; height: 9px }
        #a { margin-left: 20px }
        [popover] { margin: 0; border: 0; padding: 0; inset: auto; width: 10px; height: 10px; background: lime }
        #p { position: absolute; position-anchor: --a; position-area: bottom right }
        #q { position: fixed; left: 7px; top: 70px }",
        "<div id=a></div><div id=b><div id=p popover><i id=i></i></div><div id=q popover=manual></div></div>",
    );
    let place = |id: &str| format!("(r => r.x + ',' + r.y)({id}.getBoundingClientRect())");
    page.evaluate("p.showPopover(); q.showPopover(); ''").unwrap();
    assert_eq!(page.evaluate(&place("q")).unwrap(), "7,70");
    assert_eq!(color(&mut page, 9, 75), [0, 255, 0, 255]);
    let next = "(r => p.offsetLeft - r.right + ',' + (p.offsetTop - r.bottom))(a.getBoundingClientRect())";
    assert_eq!(page.evaluate(next).unwrap(), "0,0");
    assert_eq!(page.evaluate("String(p.offsetParent)").unwrap(), "null");
}

#[test]
fn boxes_go_somewhere_else_when_they_do_not_fit() {
    let mut page = open(
        "#a { margin-left: 100px }
        #t { position: fixed; position-area: top; width: 20px }
        @position-try --side { position-area: right center; height: 15px }",
        "<div id=a></div><div style='height: 1000px'></div><div id=t></div>",
    );
    for (tries, place) in [
        ("", "110,0"),
        ("flip-block", "110,20"),
        ("flip-y", "110,20"),
        ("--none, left", "80,5"),
        ("--side", "140,2.5"),
        ("--side flip-x, bottom", "80,2.5"),
        ("flip-start", "90,0"),
        ("flip-x, top left", "110,0"),
        ("most-height top right, bottom right, left", "80,5"),
    ] {
        let script =
            format!("t.style.display = 'none'; at(); t.style.cssText = 'position-try: {tries}'; at()");
        assert_eq!(page.evaluate(&script).unwrap(), place, "{tries}");
    }
}

#[test]
fn scrolling_moves_boxes_to_where_they_fit() {
    let mut page = open(
        "body { height: 2000px } #a { margin-top: 300px }
        #t { position: fixed; position-area: top; position-try-fallbacks: flip-block }",
        "<div id=a></div><div id=t></div>",
    );
    assert_eq!(page.evaluate("scrollTo(0, 200); at()").unwrap(), "15,90");
    assert_eq!(page.evaluate("scrollTo(0, 295); at()").unwrap(), "15,25");
    // It stays there once that was seen, as long as it fits.
    color(&mut page, 0, 0);
    assert_eq!(page.evaluate("scrollTo(0, 260); at()").unwrap(), "15,60");
    assert_eq!(page.evaluate("scrollTo(0, 115); at()").unwrap(), "15,175");
    assert_eq!(color(&mut page, 20, 180), [0, 255, 0, 255]);
}

/// Shows a page for some time, as a browser does.
fn show(page: &mut Page, millis: u64) -> spook_engine::Scene {
    let start = std::time::Instant::now();
    loop {
        page.poll();
        let scene = page.played_scene(1.0);
        if start.elapsed().as_millis() as u64 > millis {
            return scene;
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
}

#[test]
fn animated_boxes_keep_the_place_they_chose() {
    // There is no room below, so it goes to the right with the second option.
    for tries in ["--side", "flip-block"] {
        let mut page = open(
            "#a { margin-top: 175px } @keyframes grow { 0%, 100% { opacity: 1 } 50% { opacity: 0.99 } }
            @position-try --side { top: auto; bottom: anchor(bottom); left: anchor(right) }
            #t { top: anchor(bottom); left: anchor(left); animation: grow 0.4s infinite }",
            &format!("<div id=a></div><div id=t style='position-try-fallbacks: {tries}'></div>"),
        );
        let (place, [x, y]) = if tries == "--side" { ("40,185", [45, 190]) } else { ("0,165", [5, 170]) };
        for _ in 0..3 {
            let scene = show(&mut page, 150);
            assert_eq!(page.evaluate("at()").unwrap(), place, "{tries}");
            let mut pixels = vec![0; 200 * 200 * 4];
            page.rasterizer().draw(&scene, &mut pixels, 200, 200, 1.0);
            let at = (y * 200 + x) * 4;
            let [red, green, ..] = pixels[at..at + 4] else { unreachable!() };
            assert!(red < 10 && green > 250, "{tries}: {red} {green}");
        }
    }
}

#[test]
fn animations_go_from_one_anchor_to_another() {
    let mut page = open(
        "#b { anchor-name: --b; width: 80px; height: 20px; margin-left: 100px }
        @keyframes go { from { left: anchor(--a left); width: anchor-size(--a width) }
            to { left: anchor(--b left); width: calc(anchor-size(--b width) + 20px) } }
        #t { top: 60px; animation: go 1000s steps(2, start) }",
        "<div id=a></div><div id=b></div><div id=t></div>",
    );
    assert_eq!(page.evaluate("at() + ' ' + t.offsetWidth").unwrap(), "50,60 70");
    // Those that are in the flow have no anchors.
    assert_eq!(page.evaluate("t.style.position = 'relative'; at()").unwrap(), "0,100");
}

#[test]
fn boxes_follow_an_anchor_that_is_animated() {
    let mut page = open(
        "@keyframes go { from { transform: none } to { transform: translate(100px) } }
        #around { animation: go 0.3s linear forwards } #t { top: anchor(bottom); left: anchor(left) }",
        "<div id=around><div id=a></div></div><div id=t></div>",
    );
    show(&mut page, 100);
    let apart = "Math.abs(t.getBoundingClientRect().x - a.getBoundingClientRect().x) < 1 ? 'next' : 'apart'";
    assert_eq!(page.evaluate(apart).unwrap(), "next");
    show(&mut page, 400);
    assert_eq!(page.evaluate("at() + ' ' + at(a)").unwrap(), "100,20 100,0");
    assert_eq!(color(&mut page, 105, 25), [0, 255, 0, 255]);
    for by in [10, 20, 30] {
        page.evaluate(&format!("around.style.cssText = 'animation: none; transform: translate({by}px)'"))
            .unwrap();
        assert_eq!(color(&mut page, by + 5, 25), [0, 255, 0, 255]);
        assert_eq!(page.evaluate("at()").unwrap(), format!("{by},20"));
    }
}

#[test]
fn pages_only_scroll_to_fixed_boxes_where_those_move_along() {
    let mut page = open(
        "body { width: 600px; height: 600px } #a { position: absolute; top: 300px; left: 300px }
        #t { position: fixed; top: anchor(top); left: 195px }",
        "<div id=a></div><div id=t></div>",
    );
    let script = "t.scrollIntoView({ block: 'nearest', inline: 'nearest' }); scrollX + ' ' + scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "0 110");
    let script = "scroll(0, 0); t.style.left = 'anchor(left)'; ".to_owned() + script;
    assert_eq!(page.evaluate(&script).unwrap(), "110 110");
}

#[test]
fn boxes_next_to_an_anchor_are_cut_into_columns_like_it() {
    let css = "#c { columns: 2; column-fill: auto; gap: 0; width: 100px; height: 100px }
        #c > div { position: relative } #a { height: 80px }
        #t { position-area: right center; height: 100% }";
    let body = "<div id=c><div><div style='height: 60px'></div><div id=a></div><div id=t></div></div></div>";
    let mut page = open(css, body);
    let mut places = |script: &str| {
        let all = "[...t.getClientRects()].map(r => [r.x, r.y, r.width, r.height]).join(' ')";
        page.evaluate(&format!("{script}; {all}")).unwrap()
    };
    assert_eq!(places(""), "40,60,10,40 90,0,10,40");
    assert_eq!(places("a.style.cssText = 'position: relative; top: 10px'"), "40,70,10,30 90,0,10,50");
    // One that is not in the columns' own boxes is next to all of the anchor.
    let outer = "a.style = ''; c.firstChild.style.position = 'static'";
    assert_eq!(places(outer), "90,0,10,100");
}

/// All browsers cut a menu in a positioned box in the columns, and none one that is
/// placed in what is around them. Chrome and Firefox leave what scrolls in one piece.
/// `break-inside` is not for positioned boxes.
#[test]
fn menus_at_the_end_of_a_column_stay_whole_like_elsewhere() {
    let css = "#c { columns: 2; column-fill: auto; gap: 0; width: 100px; height: 100px }
        #c > div { position: relative; height: 200px } #a { height: 20px }
        #t { position-area: bottom center; width: 30px; height: auto; border: 0; margin: 0;
            padding: 0; overflow: visible }
        #t > div { height: 20px }";
    let row = "<div></div>".repeat(3);
    let body = format!(
        "<div id=c><div id=inner><div style='height: 60px'></div><div id=a></div><div id=t>{row}</div></div></div>"
    );
    for (script, expected) in [
        ("", "20,40"),
        ("t.style.breakInside = 'avoid'", "20,40"),
        ("t.style.overflow = 'auto'", "60"),
        ("t.style.cssText = 'contain: size; height: 60px'", "60"),
        ("t.style.position = 'fixed'", "60"),
        ("t.popover = 'manual'; t.showPopover()", "60"),
        ("inner.style.position = 'static'", "60"),
        ("inner.style.position = 'static'; c.style.position = 'relative'", "60"),
    ] {
        let mut page = open(css, &body);
        let heights = "[...t.getClientRects()].map(r => r.height).join()";
        assert_eq!(page.evaluate(&format!("{script}; {heights}")).unwrap(), expected, "{script}");
    }
}
