use spook_engine::Page;
use std::time::Duration;

fn run(source: &str) -> String {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<style>html { background:red }</style>", None);
    page.evaluate("window.log = []").unwrap();
    page.evaluate(source).unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| {
        page.evaluate("log.includes('done')").unwrap() == "true"
    });
    page.evaluate("log.join(',')").unwrap()
}

#[test]
fn view_transition_wait_until() {
    let result = run("const t = document.startViewTransition();
        let release;
        t.waitUntil(new Promise(resolve => release = resolve));
        t.ready.then(() => {
            document.getAnimations().forEach(a => a.finish());
            requestAnimationFrame(() => requestAnimationFrame(() => {
                log.push(document.activeViewTransition === t);
                release();
            }));
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(result, "true,done");
}

#[test]
fn duplicate_view_transition_names() {
    let result = run("const t = document.startViewTransition(() => {
        document.body.innerHTML = '<div></div><div></div>';
        for (const div of document.querySelectorAll('div')) div.style.viewTransitionName = 'same';
    });
    t.ready.catch(e => log.push(e.name));
    t.finished.then(() => log.push('done'))");
    assert_eq!(result, "InvalidStateError,done");
}

#[test]
fn view_transition_computed_styles() {
    let result = run("const t = document.startViewTransition();
        t.ready.then(() => {
            const style = getComputedStyle(document.documentElement, '::view-transition-old(root)');
            log.push(style.animationDuration, style.animationName);
            t.skipTransition();
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(result, "0.25s,-ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter,done");
}

#[test]
fn view_transition_animation_targets_keep_their_names() {
    let result = run(r#"const root = document.documentElement;
        const animate = pseudoElement => root.animate(
            {transform: ['translateX(0px)', 'translateX(100px)']}, {duration: 10000, pseudoElement});
        const find = pseudoElement => root.getAnimations({pseudoElement});
        const first = animate('::VIEW-TRANSITION-GROUP(  Hero ');
        const second = animate('::view-transition-group(hero)');
        log.push(first.effect.pseudoElement, second.effect.pseudoElement);
        log.push(find('::view-transition-group( Hero )')[0] === first,
                 find('::view-transition-group(hero')[0] === second,
                 find('::view-transition-group(root)').length);
        first.effect.pseudoElement = '::view-transition-old( H\\65 ro )';
        log.push(first.effect.pseudoElement, find('::view-transition-group(Hero)').length,
                 find('::view-transition-old(Hero)')[0] === first);
        first.cancel();
        second.cancel();
        log.push('done')"#);
    assert_eq!(
        result,
        "::view-transition-group(Hero),::view-transition-group(hero),true,true,0,::view-transition-old(Hero),0,true,done"
    );
}

#[test]
fn view_transition_animation_requires_one_concrete_target() {
    let result = run("const effect = new KeyframeEffect(document.documentElement, [], {
             pseudoElement: '::view-transition-image-pair( card )'
         });
         for (const value of ['(*)', '()', '(a b)', '(initial)', '(card.extra)', '(card):only-child']) {
             try { effect.pseudoElement = '::view-transition-new' + value }
             catch (error) { log.push(error.name) }
         }
         log.push(effect.pseudoElement, 'done')");
    assert_eq!(
        result,
        "SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,::view-transition-image-pair(card),done"
    );
}

#[test]
fn view_transition_slides_live_and_captured_viewports() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html(
        "<style>
            html { background:red }
            ::view-transition-old(root) { animation:none; transform:translateX(-50%) }
            ::view-transition-new(root) { animation:none; transform:translateX(50%) }
        </style>",
        None,
    );
    page.evaluate(
        "window.ready = false;
         const t = document.startViewTransition(() => {
             document.documentElement.style.background = 'black';
             document.body.style.cssText = 'position:fixed;inset:0 auto 0 0;width:12px;margin:0;background:blue';
         });
         t.waitUntil(new Promise(() => {}));
         t.ready.then(() => window.ready = true)",
    )
    .unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| page.evaluate("window.ready").unwrap() == "true");
    assert_eq!(
        page.evaluate("getComputedStyle(document.documentElement, '::view-transition-old(root)').transform")
            .unwrap(),
        "matrix(1, 0, 0, 1, -12, 0)"
    );
    let mut pixels = [0; 24 * 24 * 4];
    for (color, expected) in [("blue", [0, 0, 255, 255]), ("lime", [0, 255, 0, 255])] {
        page.evaluate(&format!("document.body.style.background = '{color}'")).unwrap();
        assert!(page.render(&mut pixels, 24, 24, 1.0));
        assert_eq!(&pixels[4 * 6..4 * 7], &[255, 0, 0, 255]);
        assert_eq!(&pixels[4 * 18..4 * 19], &expected);
    }
    page.evaluate("t.skipTransition()").unwrap();
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert_eq!(&pixels[4 * 6..4 * 7], &[0, 255, 0, 255]);
}

#[test]
fn pending_view_transition_releases_the_viewport() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<style>html { background:red }</style>", None);
    page.evaluate(
        "window.reason = '';
        const t = document.startViewTransition(() => {
            document.documentElement.style.background = 'blue';
            return new Promise(() => {});
        });
        t.ready.catch(e => window.reason = e.name)",
    )
    .unwrap();
    page.run_until(Duration::from_secs(6), &mut |page| {
        page.evaluate("window.reason").unwrap() == "TimeoutError"
    });
    assert_eq!(page.evaluate("window.reason").unwrap(), "TimeoutError");
    assert_eq!(page.evaluate("document.activeViewTransition === null").unwrap(), "true");
    let mut pixels = [0; 24 * 24 * 4];
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert_eq!(&pixels[..4], &[0, 0, 255, 255]);
}

#[test]
fn active_view_transition_types() {
    let result = run("const root = document.documentElement;
        const t = document.startViewTransition({types: ['a', 'a', 'none']});
        log.push(root.matches(':active-view-transition'), t.types.size, [...t.types].join(':'));
        log.push(root.matches(':active-view-transition-type(b, a)'));
        t.types.delete('a');
        log.push(root.matches(':active-view-transition-type(*)'));
        t.types.add('b');
        log.push(root.matches(':active-view-transition-type(b)'));
        t.ready.then(() => t.skipTransition());
        t.finished.then(() => {
            t.types.add('c');
            log.push(root.matches(':active-view-transition'), 'done')
        })");
    assert_eq!(result, "true,2,a:none,true,false,true,false,done");
}

#[test]
fn view_transition_promises() {
    let result = run("const t = document.startViewTransition(() => {
            log.push('update'); document.documentElement.style.background = 'blue'
         });
         log.push(document.activeViewTransition === t);
         t.updateCallbackDone.then(() => log.push('updated'));
         t.ready.then(() => log.push('ready', document.getAnimations().length));
         t.finished.then(() => log.push(document.activeViewTransition === null, 'done'))");
    assert_eq!(result, "true,update,updated,ready,5,true,done");
}

#[test]
fn skipped_view_transition_still_updates() {
    let result = run("const t = document.startViewTransition(() => log.push('update'));
         t.skipTransition();
         t.ready.catch(e => log.push(e.name));
         t.updateCallbackDone.then(() => log.push('updated'));
         t.finished.then(() => log.push('done'))");
    assert_eq!(result, "AbortError,update,updated,done");
}

#[test]
fn rejected_view_transition_update() {
    let result = run("const t = document.startViewTransition({update: () => Promise.reject('failed')});
         Promise.all([t.updateCallbackDone, t.ready, t.finished].map(p => p.catch(e => log.push(e))))
           .then(() => log.push('done'))");
    assert_eq!(result, "failed,failed,failed,done");
}

/// Loads a page, starts a transition with an update, and waits until it is ready.
/// Nothing moves by itself, and it stays until it is skipped.
fn started(css: &str, body: &str, update: &str) -> Page {
    let mut page = Page::new(24.0, 24.0);
    page.load_html(
        &format!(
            "<!doctype html><style>
             html {{ background: white }} body {{ margin: 0 }}
             ::view-transition-group(*) {{ animation-play-state: paused }}
             ::view-transition-old(root), ::view-transition-new(root) {{ animation: none }}
             ::view-transition-old(root) {{ opacity: 0 }} {css}</style>{body}"
        ),
        None,
    );
    page.wait();
    page.evaluate(&format!(
        "window.state = '';
         const t = document.startViewTransition(() => {{ {update} }});
         const part = (kind, name) =>
             getComputedStyle(document.documentElement, `::view-transition-${{kind}}(${{name}})`);
         t.waitUntil(new Promise(() => {{}}));
         t.ready.then(() => state = 'ready', e => state = e.name)"
    ))
    .unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| page.evaluate("state").unwrap() != "");
    page
}

/// The color at a pixel.
fn color_at(page: &mut Page, x: usize, y: usize) -> [u8; 3] {
    let mut pixels = [0; 24 * 24 * 4];
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    let start = (y * 24 + x) * 4;
    [pixels[start], pixels[start + 1], pixels[start + 2]]
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];

#[test]
fn named_elements_move_from_their_old_box() {
    let mut page = started(
        "#a { view-transition-name: card; width: 8px; height: 8px; background: red }
         #a.new { background: blue; margin: 12px 0 0 12px; width: 12px }
         ::view-transition-old(card) { animation: none }
         ::view-transition-new(card) { animation: none; opacity: 0 }",
        "<div id=a></div>",
        "a.className = 'new'",
    );
    assert_eq!(page.evaluate("state").unwrap(), "ready");
    // At the start, the group is where the old box was.
    assert_eq!(page.evaluate("part('group', 'card').width").unwrap(), "8px");
    assert_eq!(color_at(&mut page, 4, 4), RED);
    assert_eq!(color_at(&mut page, 16, 16), WHITE);
    page.evaluate(
        "document.getAnimations().find(a => a.effect.pseudoElement === '::view-transition-group(card)')
             .currentTime = 249.999",
    )
    .unwrap();
    assert_eq!(color_at(&mut page, 4, 4), WHITE);
    assert_eq!(color_at(&mut page, 16, 16), RED);
}

#[test]
fn new_elements_stay_live_and_old_ones_do_not() {
    let css = "#a { view-transition-name: card; width: 8px; height: 8px; background: red }
         ::view-transition-old(card), ::view-transition-new(card) { animation: none }";
    let update = "a.style.background = 'blue'";
    let mut page =
        started(&format!("{css} ::view-transition-old(card) {{ opacity: 0 }}"), "<div id=a></div>", update);
    assert_eq!(color_at(&mut page, 4, 4), BLUE);
    page.evaluate("a.style.background = 'red'").unwrap();
    assert_eq!(color_at(&mut page, 4, 4), RED);

    let mut page =
        started(&format!("{css} ::view-transition-new(card) {{ opacity: 0 }}"), "<div id=a></div>", update);
    page.evaluate("a.style.background = 'lime'").unwrap();
    assert_eq!(color_at(&mut page, 4, 4), RED);
}

#[test]
fn named_elements_leave_the_picture_around_them() {
    let mut page = started(
        "#a { view-transition-name: outer; width: 20px; height: 20px; background: red }
         #b { view-transition-name: inner; width: 8px; height: 8px; background: blue }
         ::view-transition-group(inner) { display: none }",
        "<div id=a><div id=b></div></div>",
        "",
    );
    // Only the element around it is behind where the inner one was.
    assert_eq!(color_at(&mut page, 4, 4), RED);
    assert_eq!(color_at(&mut page, 22, 22), WHITE);
    page.evaluate("t.skipTransition()").unwrap();
    assert_eq!(color_at(&mut page, 4, 4), BLUE);
}

#[test]
fn elements_can_come_and_go() {
    let mut page = started(
        "div { width: 8px; height: 8px } #a { view-transition-name: a; background: red }
         #b { view-transition-name: b; background: blue; margin-left: 12px }
         ::view-transition-group(a), ::view-transition-group(b),
         ::view-transition-old(a), ::view-transition-new(b) { animation: none }",
        "<div id=a></div>",
        "document.body.innerHTML = '<div id=b></div>'",
    );
    assert_eq!(color_at(&mut page, 4, 4), RED);
    assert_eq!(color_at(&mut page, 16, 4), BLUE);
    let names = page.evaluate(
        "document.getAnimations().map(a => a.effect.pseudoElement)
             .filter(name => !name.includes('root')).join()",
    );
    assert_eq!(names.unwrap(), "");
}

#[test]
fn groups_can_be_styled_like_boxes() {
    let mut page = started(
        "#a { view-transition-name: a; width: 8px; height: 8px; background: red }
         ::view-transition { background: blue }
         ::view-transition-group(root) { display: none }
         ::view-transition-group(a) { animation: none; padding: 4px; background: lime }
         ::view-transition-image-pair(a) { inset: 4px }",
        "<div id=a></div>",
        "",
    );
    assert_eq!(color_at(&mut page, 20, 20), BLUE);
    assert_eq!(color_at(&mut page, 1, 1), [0, 255, 0]);
    assert_eq!(color_at(&mut page, 8, 8), RED);
}

#[test]
fn turned_elements_keep_their_place() {
    let mut page = started(
        "#a { view-transition-name: a; width: 4px; height: 16px; background: red;
              transform-origin: 0 0; transform: translate(20px, 4px) rotate(90deg) }",
        "<div id=a></div>",
        "",
    );
    assert_eq!(color_at(&mut page, 12, 6), RED);
    assert_eq!(color_at(&mut page, 12, 12), WHITE);
    assert_eq!(color_at(&mut page, 2, 6), WHITE);
}

#[test]
fn scrolled_pages_do_not_jump() {
    let mut page = started(
        "#top { height: 100px } #a { view-transition-name: a; height: 8px; background: red }
         #b { height: 100px; background: blue }",
        "<div id=top></div><div id=a></div><div id=b></div><script>scrollTo(0, 96)</script>",
        "",
    );
    assert_eq!(page.evaluate("scrollY").unwrap(), "96");
    assert_eq!(color_at(&mut page, 4, 1), WHITE);
    assert_eq!(color_at(&mut page, 4, 8), RED);
    assert_eq!(color_at(&mut page, 4, 16), BLUE);
}

/// Waits until a script says so.
fn wait_for(page: &mut Page, condition: &str) {
    page.run_until(Duration::from_secs(2), &mut |page| page.evaluate(condition).unwrap() == "true");
    assert_eq!(page.evaluate(condition).unwrap(), "true", "{condition}");
}

#[test]
fn frames_wait_for_the_update() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<!doctype html><style>html { background: red }</style><p id=a>", None);
    page.evaluate(
        "window.log = [];
         const t = document.startViewTransition(() => {
             document.documentElement.style.background = 'blue';
             requestAnimationFrame(() => log.push('frame'));
             log.push(document.elementFromPoint(4, 20) === document.documentElement);
             return new Promise(resolve => setTimeout(() => { log.push('updated'); resolve() }, 200));
         });
         t.ready.then(() => log.push('ready'))",
    )
    .unwrap();
    wait_for(&mut page, "log.length > 0");
    // The old state shows until then.
    assert_eq!(color_at(&mut page, 4, 4), RED);
    wait_for(&mut page, "log.includes('frame')");
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,updated,ready,frame");
}

#[test]
fn hidden_pages_skip_transitions() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<p>", None);
    page.set_hidden(true);
    page.evaluate(
        "window.log = [];
         const t = document.startViewTransition(() => log.push('update'));
         t.ready.catch(e => log.push(e.name));
         t.finished.then(() => log.push('done'))",
    )
    .unwrap();
    wait_for(&mut page, "log.includes('done')");
    assert_eq!(page.evaluate("log.join()").unwrap(), "InvalidStateError,update,done");
}

#[test]
fn transitions_end_when_the_window_or_an_element_goes() {
    let css = "#a { view-transition-name: a; width: 8px; height: 8px; background: red }";
    for change in ["resize", "a.style.display = 'none'"] {
        let mut page = started(css, "<div id=a></div>", "");
        page.evaluate("window.over = false; t.finished.then(() => over = true)").unwrap();
        if change == "resize" {
            page.resize(20.0, 24.0);
        } else {
            page.evaluate(change).unwrap();
        }
        wait_for(&mut page, "over");
        assert_eq!(page.evaluate("document.activeViewTransition === null").unwrap(), "true");
        assert_eq!(page.evaluate("document.getAnimations().length").unwrap(), "0");
    }
}

#[test]
fn points_find_the_root_above_the_page() {
    let mut page = started(
        "html { view-transition-name: none }
         #a { view-transition-name: a; width: 8px; height: 8px } #a.new { margin-top: 12px }
         ::view-transition { pointer-events: none }
         ::view-transition-group(a) { pointer-events: auto }",
        "<div id=a></div><div id=b style='height: 4px'></div>",
        "a.className = 'new'",
    );
    let at = |page: &mut Page, y: u32| {
        page.evaluate(&format!("(e => e.id || e.localName)(document.elementFromPoint(4, {y}))")).unwrap()
    };
    // The group still is where the old box was, and what it is about is not on
    // the page itself.
    assert_eq!(at(&mut page, 4), "html");
    assert_eq!(at(&mut page, 16), "body");
    assert_eq!(at(&mut page, 22), "b");
    page.evaluate("t.skipTransition()").unwrap();
    assert_eq!(at(&mut page, 16), "a");
}

#[test]
fn only_groups_by_themselves_are_only_children() {
    let css = "::view-transition-group(root) { color: blue }
         ::view-transition-group(root):only-child { color: red }
         #a { view-transition-name: a }";
    let color = "part('group', 'root').color";
    let mut page = started(css, "<p>", "");
    assert_eq!(page.evaluate(color).unwrap(), "rgb(255, 0, 0)");
    let mut page = started(css, "<p id=a>a", "");
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 0, 255)");
}

#[test]
fn pseudo_elements_have_styles_without_a_transition() {
    let result = run("const style = part => getComputedStyle(document.documentElement, part);
         log.push(style('::view-transition').position, style('::view-transition-group(x)').animationDuration,
                  style('::view-transition-image-pair(x)').isolation, 'done')");
    assert_eq!(result, "absolute,0.25s,auto,done");
}

#[test]
fn browsers_can_name_elements() {
    // What replaces an element with an id goes on from it, and others do not.
    for (name, groups) in [("auto", 1), ("match-element", 2)] {
        let mut page = started(
            &format!(
                "html {{ view-transition-name: none }} div {{ view-transition-name: {name}; height: 4px }}"
            ),
            "<div id=a></div>",
            "document.body.innerHTML = '<div id=a></div>'",
        );
        let count = "new Set(document.getAnimations().map(a => a.effect.pseudoElement.split('(')[1])).size";
        assert_eq!(page.evaluate(count).unwrap(), groups.to_string(), "{name}");
    }
}

#[test]
fn classes_and_types_choose_groups() {
    let mut page = started(
        "#a { view-transition-name: a; view-transition-class: card big; width: 8px; height: 8px }
         ::view-transition-group(*.card.big) { background: red }
         ::view-transition-group(.card.small) { background: blue }
         html:active-view-transition::view-transition-group(a) { color: blue }",
        "<div id=a></div>",
        "",
    );
    assert_eq!(page.evaluate("part('group', 'a').backgroundColor").unwrap(), "rgb(255, 0, 0)");
    assert_eq!(page.evaluate("part('group', 'a').color").unwrap(), "rgb(0, 0, 255)");
}

#[test]
fn paused_transitions_let_the_page_rest() {
    let mut page = started(
        "#a { view-transition-name: a; width: 8px; height: 8px; background: red }",
        "<div id=a></div>",
        "a.style.width = '16px'",
    );
    page.run_until(Duration::from_secs(2), &mut |page| {
        color_at(page, 4, 4);
        page.is_at_rest()
    });
    assert!(page.is_at_rest());
    assert_eq!(page.evaluate("document.activeViewTransition === t").unwrap(), "true");
}

#[test]
fn frames_have_transitions_of_their_own() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } iframe { border: 0; width: 12px; height: 12px; display: block }
         </style><iframe id=f srcdoc='<style>html { background: red }
         ::view-transition-group(root) { animation-play-state: paused }
         ::view-transition-old(root) { animation: none }
         ::view-transition-new(root) { animation: none; opacity: 0 }</style>'></iframe>
         <script>state = ''; onload = () => {
             const inner = f.contentDocument;
             t = inner.startViewTransition(() => { inner.documentElement.style.background = 'blue' });
             t.waitUntil(new Promise(() => {}));
             t.ready.then(() => state = 'ready', e => state = e.name)
         }</script>",
        None,
    );
    wait_for(&mut page, "state === 'ready'");
    assert_eq!(color_at(&mut page, 4, 4), RED);
    assert_eq!(color_at(&mut page, 18, 18), WHITE);
    page.evaluate("t.skipTransition()").unwrap();
    assert_eq!(color_at(&mut page, 4, 4), BLUE);
}

/// A filter could say something about what the other site shows.
#[test]
fn filters_leave_pictures_of_other_sites_alone() {
    // Only from those that can do anything to pixels, like frames themselves.
    let turn = "type=table tableValues='1 0'";
    let inverted = [0, 255, 255];
    let cases =
        [("", "invert(1)", inverted), ("sandbox", "invert(1)", inverted), ("sandbox", "url(#i)", RED)];
    for (sandbox, filter, expected) in cases {
        for (old, new) in [(1, 0), (0, 1)] {
            let mut page = Page::new(24.0, 24.0);
            page.load_html(
                &format!(
                    "<!doctype html><style>html {{ view-transition-name: none }} body {{ margin: 0 }}
                     iframe {{ display: block; border: 0; width: 12px; height: 12px; view-transition-name: f }}
                     ::view-transition-group(f) {{ animation-play-state: paused }}
                     ::view-transition-image-pair(f) {{ filter: {filter} }}
                     ::view-transition-old(f) {{ animation: none; opacity: {old} }}
                     ::view-transition-new(f) {{ animation: none; opacity: {new} }}</style>
                     <svg width=0 height=0 style='position: absolute'><filter id=i
                     color-interpolation-filters=sRGB><feComponentTransfer><feFuncR {turn} /><feFuncG {turn} />
                     <feFuncB {turn} /></feComponentTransfer></filter></svg>
                     <iframe {sandbox} srcdoc='<style>html {{ background: red }}</style>'></iframe>
                     <script>state = ''; onload = () => {{
                         t = document.startViewTransition();
                         t.waitUntil(new Promise(() => {{}}));
                         t.ready.then(() => state = 'ready', e => state = e.name)
                     }}</script>"
                ),
                None,
            );
            wait_for(&mut page, "state === 'ready'");
            assert_eq!(color_at(&mut page, 4, 4), expected, "{sandbox} {filter} {old} {new}");
        }
    }
}

#[test]
fn view_transition_names_are_read_alike() {
    let result = run("const style = document.documentElement.style;
         for (const name of ['maTch-element', 'NONE', 'Card']) {
             style.viewTransitionName = name;
             log.push(getComputedStyle(document.documentElement).viewTransitionName);
         }
         log.push('done')");
    assert_eq!(result, "match-element,none,Card,done");
}

#[test]
fn groups_have_their_own_animations() {
    let result = run("const root = document.documentElement;
        document.body.innerHTML = '<p id=a></p><p id=b></p>';
        root.style.viewTransitionName = 'none';
        a.style.viewTransitionName = 'someName';
        b.style.viewTransitionName = 'gone';
        const t = document.startViewTransition(() => b.remove());
        t.ready.then(() => {
            const name = pseudo => getComputedStyle(root, pseudo).animationName;
            log.push(name('::view-transition-group(someName)'), name('::view-transition-group(gone)'));
            log.push(name('::view-transition-old(gone)'), name('::view-transition-new(gone)'));
            const group = document.getAnimations().find(
                one => one.effect.pseudoElement === '::view-transition-group(someName)');
            const frames = group.effect.getKeyframes();
            log.push(frames.length, frames.every(frame => frame.transform.startsWith('matrix(')));
            t.skipTransition();
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(
        result,
        "-ua-view-transition-group-anim-someName,none,-ua-view-transition-fade-out,none,2,true,done"
    );
}

#[test]
fn groups_follow_rules_at_once() {
    let result = run("const root = document.documentElement;
        const style = document.createElement('style');
        style.textContent = `::view-transition-group(*) {
                animation-duration: 10s; animation-delay: -5s; animation-play-state: paused }
            html { view-transition-name: none } #a { width: 100px; view-transition-name: a }`;
        document.head.append(style);
        document.body.innerHTML = '<p id=a></p>';
        const t = document.startViewTransition(() => a.style.width = '300px');
        t.ready.then(() => {
            const width = () => parseFloat(getComputedStyle(root, '::view-transition-group(a)').width);
            log.push(width() > 210);
            style.sheet.insertRule('::view-transition-group(a) { animation-timing-function: linear }', 3);
            log.push(width());
            t.skipTransition();
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(result, "true,200,done");
}
