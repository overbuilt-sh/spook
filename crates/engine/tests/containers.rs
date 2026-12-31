//! Styles that depend on the size of a container.

use spook_engine::Page;

fn page(html: &str) -> Page {
    let mut page = Page::new(800.0, 600.0);
    page.load_html(html, None);
    page.wait();
    page
}

const ANCHORED: &str = "<!doctype html><style>
    #stage { position:relative; width:120px; height:80px }
    #pin { anchor-name:--pin; width:10px; height:10px }
    @position-try --overflow { left:180px }
    @position-try --wide { left:60px }
    @position-try --narrow { left:0px }
    #popup { position:absolute; position-anchor:--pin; left:160px; top:0;
        width:40px; height:30px; container: panel / anchored;
        position-try-fallbacks:--missing, --overflow, --wide, --narrow }
    #swatch { color:black }
    @container panel anchored(fallback: --wide) { #swatch { color:green } }
    @container anchored(fallback: --narrow) { #swatch { color:blue } }
    @container anchored(fallback: none) { #swatch { color:purple } }
    @container anchored(fallback: --overflow) { #swatch { color:red } }
    @container anchored(fallback: --missing) { #swatch { color:red } }
    @container anchored(fallback: --Wide) { #swatch { color:red } }
    @container anchored(fallback: --wide flip-inline) { #swatch { color:red } }
    @container panel anchored(fallback: --wide) and (width >= 40px) { #swatch { color:orange } }
    </style>
    <div id=stage><div id=pin></div><div id=popup><span id=swatch>x</span></div></div>
    <script>function result() {return popup.offsetLeft + ':' + getComputedStyle(swatch).color}</script>";

#[test]
fn anchored_queries_only_match_the_applied_option() {
    let mut page = page(ANCHORED);
    assert_eq!(page.evaluate("result()").unwrap(), "60:rgb(0, 128, 0)");
    let reject = "popup.style.positionTryFallbacks='--overflow'; result()";
    assert_eq!(page.evaluate(reject).unwrap(), "160:rgb(128, 0, 128)");
    let base = "popup.style.cssText='left:5px'; result()";
    assert_eq!(page.evaluate(base).unwrap(), "5:rgb(128, 0, 128)");
}

#[test]
fn anchored_queries_follow_layout_even_when_the_popup_size_stays_constant() {
    let mut page = page(ANCHORED);
    assert_eq!(page.evaluate("result()").unwrap(), "60:rgb(0, 128, 0)");
    let narrow = "stage.style.width='70px'; result()";
    assert_eq!(page.evaluate(narrow).unwrap(), "0:rgb(0, 0, 255)");
    let change = "stage.style.width='120px'; popup.style.positionTryFallbacks='--wide'; result()";
    assert_eq!(page.evaluate(change).unwrap(), "60:rgb(0, 128, 0)");
    let remove = "popup.style.positionTryFallbacks='none'; result()";
    assert_eq!(page.evaluate(remove).unwrap(), "160:rgb(128, 0, 128)");
}

#[test]
fn a_winning_fallback_resizes_a_nested_inline_size_container() {
    let mut page = page(
        "<!doctype html><style>
        main {position:relative; width:200px; height:100px}
        #pin {anchor-name:--source; height:10px}
        aside {position:absolute; position-anchor:--source; container-type:anchored;
            left:180px; top:0; width:80px; height:40px; position-try-fallbacks:--fit}
        @position-try --fit {left:0; width:150px}
        section {container-type:inline-size}
        span {color:black}
        @container anchored(fallback: --fit) {
            @container (min-width:120px) { span {color:green} }
        }
        </style><main><div id=pin></div>
        <aside id=popup><div style='content-visibility:auto'><section><span id=swatch>x</span></section>
        </div></aside></main>",
    );
    let color = "getComputedStyle(swatch).color";
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 128, 0)");
    page.evaluate("popup.style.positionTryFallbacks='none'").unwrap();
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 0, 0)");
}

#[test]
fn anchored_and_size_queries_select_eligible_containers() {
    let mut page = page(ANCHORED);
    let both = "popup.style.containerType='anchored inline-size'; result()";
    assert_eq!(page.evaluate(both).unwrap(), "60:rgb(255, 165, 0)");
    let size_only = "popup.style.containerType='inline-size'; result()";
    assert_eq!(page.evaluate(size_only).unwrap(), "60:rgb(0, 0, 0)");
    let nested = "popup.style.containerType='anchored';
        popup.innerHTML='<div style=\"container-type:inline-size\"><span id=swatch>x</span></div>';
        result()";
    assert_eq!(page.evaluate(nested).unwrap(), "60:rgb(0, 128, 0)");
}

const CARDS: &str = "<!doctype html><style>
    body { margin: 0 }
    #outer { container: card / inline-size; width: 400px; padding: 10px }
    #inner { container-type: size; width: 50cqw; height: 80px }
    p { margin: 0; color: rgb(1, 1, 1); width: 10cqi; height: 50cqh }
    @container card (width >= 400px) { p { color: rgb(2, 2, 2) } }
    @container (width < 200px) { p { color: rgb(3, 3, 3) } p::before { content: 'narrow' } }
    @container style(--look: loud) { p { opacity: 0.5 } }
    </style><div id=outer><div id=inner><p>x</p></div></div>
    <script>
    const outer = document.querySelector('#outer'), p = document.querySelector('p');
    const look = () => { const s = getComputedStyle(p); return [s.color, s.width, s.height, s.opacity].join(' ') };
    </script>";

#[test]
fn style_queries_know_attributes_and_what_is_around() {
    let mut page = page(
        "<!doctype html><style>
        :root { line-height: 20px } #outer { --a: 1 } #box { --a: 1; --c: one; line-height: 10px }
        i { color: red }
        @container style(--a: inherit) { #x { color: green } }
        @container style(--b: unset) { #y { color: green } }
        @container style(--c: attr(data-c type(<custom-ident>))) { #z { color: green } }
        @container style(1rlh > 30px) { #w { color: green } }
        </style>
        <div id=outer><div id=box data-c=two><i id=x></i><i id=y></i><i id=z></i><i id=w></i></div></div>
        <script>const result = () => [x, y, z, w].map(i =>
            Number(getComputedStyle(i).color == 'rgb(0, 128, 0)')).join('')</script>",
    );
    let mut run = |script: &str| page.evaluate(&format!("{script}; result()")).unwrap();
    assert_eq!(run(""), "1100");
    assert_eq!(run("box.dataset.c = 'one'"), "1110");
    assert_eq!(run("outer.style.setProperty('--a', 2)"), "0110");
    assert_eq!(run("document.documentElement.style.lineHeight = '40px'"), "0111");
    assert_eq!(run("box.style.setProperty('--b', 1); box.dataset.c = 'two'"), "0001");
}

#[test]
fn styles_follow_the_size_of_containers() {
    let mut page = page(CARDS);
    assert_eq!(page.evaluate("look()").as_deref(), Ok("rgb(2, 2, 2) 20px 40px 1"));
    let script = "outer.style.width = '300px'; look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("rgb(3, 3, 3) 15px 40px 1"));
    assert_eq!(page.evaluate("getComputedStyle(p, '::before').content").as_deref(), Ok("\"narrow\""));
    let script = "outer.style.width = '500px'; look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("rgb(2, 2, 2) 25px 40px 1"));
}

#[test]
fn signs_go_by_the_size_of_the_container() {
    let mut page = page(
        "<!doctype html><style>
        #outer { container-type: inline-size; width: 100px }
        p { counter-reset: a calc(10 + sign(2cqw - 10px) * 5); tab-size: calc(10 + sign(2cqw - 10px) * 5) }
        </style><div id=outer><p>x</p></div>",
    );
    let look = "(s => s.counterReset + ' ' + s.tabSize)(getComputedStyle(document.querySelector('p')))";
    assert_eq!(page.evaluate(look).as_deref(), Ok("a 5 5"));
    let wider = format!("outer.style.width = '600px'; {look}");
    assert_eq!(page.evaluate(&wider).as_deref(), Ok("a 15 15"));
    // Without a container they are parts of the window, which is 800 pixels wide.
    let none = format!("outer.style = 'container-type: normal; width: 100px'; {look}");
    assert_eq!(page.evaluate(&none).as_deref(), Ok("a 15 15"));
}

#[test]
fn styles_follow_names_types_and_custom_properties() {
    let mut page = page(CARDS);
    let script = "outer.style.containerName = 'other'; look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("rgb(1, 1, 1) 20px 40px 1"));
    let script = "outer.style.containerName = ''; p.parentNode.style.setProperty('--look', 'loud'); look()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("rgb(2, 2, 2) 20px 40px 0.5"));
    // Now the size is that of the window for what has no other container.
    let script = "outer.style.containerType = 'normal'; getComputedStyle(p.parentNode).width";
    assert_eq!(page.evaluate(script).as_deref(), Ok("400px"));
}

#[test]
fn pseudo_elements_are_in_their_own_element() {
    let mut page = page(
        "<!doctype html><style>
        div { container-type: inline-size; width: 100px }
        div::before { content: ''; display: block; width: 50cqw }
        @container (width = 100px) { div { color: rgb(9, 9, 9) } div::before { height: 7px } }
        </style><div></div>",
    );
    let script = "const s = getComputedStyle(document.querySelector('div'), '::before'); \
        [s.width, s.height, getComputedStyle(document.querySelector('div')).color].join(' ')";
    assert_eq!(page.evaluate(script).as_deref(), Ok("50px 7px rgb(0, 0, 0)"));
}

#[test]
fn the_first_size_starts_no_transitions() {
    let mut page = page(
        "<!doctype html><style>
        div { container-type: inline-size; width: 100px }
        p { color: rgb(0, 0, 0); transition: color 100s linear }
        @container (width < 200px) { p { color: rgb(9, 9, 9) } }
        </style><div><p>x</p></div>",
    );
    let script = "document.getAnimations().length + getComputedStyle(document.querySelector('p')).color";
    assert_eq!(page.evaluate(script).as_deref(), Ok("0rgb(9, 9, 9)"));
    let script = "document.querySelector('div').style.width = '300px'; \
        getComputedStyle(document.querySelector('p')).color; document.getAnimations().length + ''";
    assert_eq!(page.evaluate(script).as_deref(), Ok("1"));
}

#[test]
fn rules_say_what_they_ask() {
    let mut page = page("<style>@container  card (MIN-WIDTH:10px)  { p { color: red } }</style>");
    let script = "const r = document.styleSheets[0].cssRules[0]; \
        [r.constructor.name, r.conditionText, r.containerName, r.containerQuery].join('|')";
    let right = "CSSContainerRule|card (min-width: 10px)|card|(min-width: 10px)";
    assert_eq!(page.evaluate(script).as_deref(), Ok(right));
}

const FAR: &str = "<!doctype html><style>
    body { margin: 0 }
    #space { height: 3000px }
    #far { content-visibility: auto; contain-intrinsic-size: auto 100px }
    #inside { height: 250px }
    </style><div id=space tabindex=0></div><div id=far tabindex=0><div id=inside>text</div></div>
    <div style='height:3000px'></div>
    <script>
    const log = [];
    far.oncontentvisibilityautostatechange = e => log.push(e.skipped);
    const look = () => [far.offsetHeight, inside.offsetHeight, far.innerText,
        inside.checkVisibility(), inside.checkVisibility({contentVisibilityAuto: true})].join();
    </script>";

#[test]
fn boxes_far_away_are_sized_as_if_empty_until_they_are_near() {
    let mut page = page(FAR);
    // What is inside still has a place, for scripts that ask for it.
    assert_eq!(page.evaluate("look()").as_deref(), Ok("100,250,,true,false"));
    page.evaluate("scrollTo(0, 2900)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("look()").as_deref(), Ok("250,250,text,true,true"));
    // Away again, it is as large as it was.
    page.evaluate("scrollTo(0, 0)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("look()").as_deref(), Ok("250,250,,true,false"));
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok("true,false,true"));
}

#[test]
fn the_focus_and_the_selection_make_a_far_box_count() {
    for (on, off) in [
        ("far.focus({preventScroll: true})", "space.focus({preventScroll: true})"),
        ("getSelection().selectAllChildren(inside)", "getSelection().empty()"),
    ] {
        let mut page = page(FAR);
        page.evaluate(on).unwrap();
        page.wait();
        assert_eq!(page.evaluate("[far.offsetHeight, scrollY].join()").as_deref(), Ok("250,0"), "{on}");
        page.evaluate(off).unwrap();
        page.wait();
        assert_eq!(page.evaluate("far.innerText").as_deref(), Ok(""), "{off}");
    }
}

#[test]
fn hidden_content_leaves_the_last_size_of_its_box() {
    let mut page = page(
        "<!doctype html><div id=box style='width:max-content;contain-intrinsic-size:auto 1px auto none'>
         <div id=inside style='width:70px;height:30px'>text</div></div>",
    );
    let size = "[box.clientWidth, box.clientHeight].join()";
    let hide = |page: &mut Page| page.evaluate("box.style.contentVisibility = 'hidden'").unwrap();
    hide(&mut page);
    assert_eq!(page.evaluate(size).as_deref(), Ok("70,30"));
    assert_eq!(page.evaluate("document.body.innerText + inside.innerText").as_deref(), Ok(""));
    assert_eq!(page.evaluate("inside.checkVisibility()").as_deref(), Ok("false"));
    // Without the `auto`, it forgets that in the next frame.
    page.evaluate("box.style.cssText = 'width:max-content'").unwrap();
    page.wait();
    page.evaluate("box.style.containIntrinsicSize = 'auto 5px'").unwrap();
    hide(&mut page);
    assert_eq!(page.evaluate(size).as_deref(), Ok("5,5"));
}
