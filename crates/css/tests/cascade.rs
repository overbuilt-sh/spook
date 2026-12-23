use spook_css::*;
use spook_dom::{Document, NodeId};
use std::rc::Rc;

const VIEWPORT: Viewport = Viewport { width: 800.0, height: 600.0 };

fn find(doc: &Document, id: &str) -> NodeId {
    doc.descendants(doc.root())
        .find(|n| doc.element(*n).is_some_and(|e| e.attr("id") == Some(id)))
        .expect("no element with that id")
}

/// Styles `html` with `css` and returns the style of `#t`.
fn style_of(css: &str, html: &str) -> Rc<ComputedStyle> {
    let doc = spook_html::parse(html);
    StyleEngine::new([&parse_stylesheet(css)]).style(&doc, VIEWPORT)[&find(&doc, "t")].clone()
}

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);

#[test]
fn precedence() {
    let html = "<div class=c id=t style='width:1px;height:1px'>";
    let color = |css: &str| style_of(css, html).color;
    assert_eq!(color("div{color:red} div{color:green}"), GREEN);
    assert_eq!(color(".c{color:green} div{color:red}"), GREEN);
    assert_eq!(color("#t{color:green} .c.c.c{color:red}"), GREEN);
    assert_eq!(color("div{color:green!important} #t{color:red}"), GREEN);
    let style = style_of("#t{width:9px;height:9px!important}", html);
    assert_eq!(style.width, Size::Fixed(LengthPercentage::Px(1.0)));
    assert_eq!(style.height, Size::Fixed(LengthPercentage::Px(9.0)));
}

#[test]
fn inheritance_and_wide_keywords() {
    let html = "<div id=p><p id=t>";
    let style = style_of("#p{color:red;font-size:20px;margin:5px} p{font-size:1.5em}", html);
    assert_eq!((style.color, style.font_size), (RED, 30.0));
    assert_eq!(style.margin.top, Size::Fixed(LengthPercentage::Px(30.0)));
    let style = style_of("#p{padding:5px;color:red} #t{padding:inherit;color:initial}", html);
    assert_eq!(style.padding.left, LengthPercentage::Px(5.0));
    assert_eq!(style.color, Color::BLACK);
}

#[test]
fn units() {
    let style = style_of(
        "html{font-size:10px} #t{font-size:2rem;width:2em;height:50vh;padding-left:10%;max-width:50vw}",
        "<div id=t>",
    );
    assert_eq!(style.font_size, 20.0);
    assert_eq!(style.width, Size::Fixed(LengthPercentage::Px(40.0)));
    assert_eq!(style.height, Size::Fixed(LengthPercentage::Px(300.0)));
    assert_eq!(style.padding.left, LengthPercentage::Percent(10.0));
    assert_eq!(style.max_width, Size::Fixed(LengthPercentage::Px(400.0)));
}

#[test]
fn borders() {
    let style =
        style_of("#t{color:red;border:solid;border-left:2px none;border-top-color:green}", "<div id=t>");
    assert_eq!(style.border_width, Edges { top: 3.0, right: 3.0, bottom: 3.0, left: 0.0 });
    assert_eq!((style.border_color.top, style.border_color.right), (GREEN, RED));
    assert_eq!(style_of("", "<div id=t>").border_width, Edges::all(0.0));
}

#[test]
fn invalid_input_is_dropped_locally() {
    let css =
        "}{ p{} @x{a{b}} #t{color:red;color:nope;widht:1px;:;width:-1px;width:3px} #t:bogus{color:green}";
    let style = style_of(css.trim_start_matches("}{"), "<div id=t>");
    assert_eq!(style.color, RED);
    assert_eq!(style.width, Size::Fixed(LengthPercentage::Px(3.0)));
}

#[test]
fn media_queries() {
    let color =
        |q: &str| style_of(&format!("#t{{color:red}} @media {q}{{#t{{color:green}}}}"), "<div id=t>").color;
    assert_eq!(color("screen and (min-width:800px)"), GREEN);
    assert_eq!(color("(max-width:799px)"), RED);
    assert_eq!(color("print, (min-width:1px)"), GREEN);
    assert_eq!(color("not print"), GREEN);
    assert_eq!(color("(unknown:1)"), RED);
}

#[test]
fn colors() {
    let color = |c: &str| style_of(&format!("#t{{color:{c}}}"), "<div id=t>").color;
    assert_eq!(color("#F008"), Color { r: 255, g: 0, b: 0, a: 0x88 });
    assert_eq!(color("rgb(255 0 0 / 50%)"), Color { r: 255, g: 0, b: 0, a: 128 });
    assert_eq!(color("rgba(0,128,0,1)"), GREEN);
    assert_eq!(color("hsl(120, 100%, 25%)"), GREEN);
    assert_eq!(color("light-dark(green, red)"), GREEN);
    assert_eq!(color("RebeccaPurple"), Color::rgb(0x66, 0x33, 0x99));
}

#[test]
fn selectors() {
    let html = "<ul class='a b' data-x='en-US'><li>1<li>2<li id=t class=item>3<li>4</ul><p>";
    // A property that does not inherit, so that only #t itself can match.
    let hit = |s: &str| style_of(&format!("{s}{{background:green}}"), html).background_color == GREEN;
    for selector in [
        "li",
        "*",
        "#t",
        ".item",
        "li.item#t",
        "ul li",
        "ul > li",
        "li + li",
        "li ~ li",
        "body .a.b > .item",
        "[data-x|=en] li",
        "[data-x^='en'] li",
        "[data-x$=us i] li",
        "li:nth-child(3)",
        "li:nth-child(odd)",
        "li:nth-child(2n+1)",
        "li:nth-child(2n - 1)",
        "li:nth-child(-n+3)",
        "li:nth-last-child(2)",
        ":not(p)",
        "li:not(:first-child, :last-child)",
        ":is(p, .item)",
        "p, li",
        "html:root li",
        "::before, li",
    ] {
        assert!(hit(selector), "{selector} should match");
    }
    for selector in [
        "p",
        ".a",
        "body > li",
        "p li",
        "li:first-child",
        "li:nth-child(even)",
        "li:nth-child(-n+2)",
        "li:hover",
        "li::before",
        "li, :bogus",
        "li >",
        "[class=ite] ",
        ":not(li)",
    ] {
        assert!(!hit(selector), "{selector} should not match");
    }
}

#[test]
fn hostile_selectors_finish() {
    let html = format!("{}<p id=t>", "<div>".repeat(400));
    let css = format!("x {} p{{color:red}}", "div ".repeat(60));
    assert_eq!(style_of(&css, &html).color, Color::BLACK);
}

#[test]
fn mutated_css_never_panics() {
    let seed = "@media (min-width:1px){a>b,c:not(.d)::before{font:bold 1em/2 'x',serif;margin:1px auto}}/*c*/#e[f='g' i]{color:rgb(1 2 3/4%)!important;background:url(x y)}é\\41 ";
    let chars: Vec<char> = seed.chars().collect();
    let mut state = 88_172_645_463_325_252u64;
    let mut random = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    for _ in 0..5_000 {
        let mut input = chars.clone();
        for _ in 0..1 + random(8) {
            let at = random(input.len());
            match random(4) {
                0 if input.len() > 1 => drop(input.remove(at)),
                1 => input.truncate(at.max(1)),
                _ => input.insert(at, chars[random(chars.len())]),
            }
        }
        parse_stylesheet(&input.iter().collect::<String>());
    }
}
