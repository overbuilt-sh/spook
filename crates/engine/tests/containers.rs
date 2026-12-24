//! Styles that depend on the size of a container.

use spook_engine::Page;

fn page(html: &str) -> Page {
    let mut page = Page::new(800.0, 600.0);
    page.load_html(html, None);
    page.wait();
    page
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
