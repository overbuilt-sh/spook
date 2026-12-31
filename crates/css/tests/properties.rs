//! Registered custom properties:
//! <https://drafts.css-houdini.org/css-properties-values-api/>

use spook_css::mix::How;
use spook_css::*;
use spook_dom::{Document, NodeId};

const VIEWPORT: Viewport = Viewport::screen(800.0, 600.0);

fn find(document: &Document, id: &str) -> NodeId {
    let mut all = document.descendants(document.root());
    all.find(|node| document.element(*node).is_some_and(|e| e.attr("id") == Some(id))).unwrap()
}

/// Styles with these rules, with fonts half as wide as they are high.
fn styles(css: &str, html: &str) -> (Document, StyleMap) {
    let document = spook_html::parse(html);
    let engine = StyleEngine::new([parse_stylesheet(css).into()]);
    let styles = engine.style(&document, (document.root(), None), VIEWPORT, &|font, _| font.size / 2.0);
    (document, styles)
}

/// The values of properties of `#t`, which is in `#p`.
fn texts(css: &str, names: &str) -> String {
    let (document, styles) = styles(css, "<div id=p><div id=t></div></div>");
    let style = &styles[&find(&document, "t")];
    let text = |name| style.value_text(name).unwrap_or_else(|| "-".to_owned());
    names.split(' ').map(text).collect::<Vec<_>>().join(" | ")
}

fn property(name: &str, syntax: &str, rest: &str) -> String {
    format!("@property {name} {{ syntax: '{syntax}'; {rest} }}")
}

#[test]
fn values_are_computed() {
    for (syntax, value, computed) in [
        ("<length>", "2em", "20px"),
        ("<length>", "calc(10vw + 1in)", "176px"),
        ("<length>", "2rem", "32px"),
        ("<length>", "3lh", "60px"),
        ("<length>", "red", "7px"),
        ("<length>", "var(--none)", "7px"),
        ("<length>", "var(--none, 1em)", "10px"),
        ("<length>", "", "7px"),
        ("<length-percentage>", "calc(1em + 10%)", "calc(10% + 10px)"),
        ("<length>+", "1em   2em", "10px 20px"),
        ("<length>#", "1em,2em", "10px, 20px"),
        ("<color>", "#f00", "rgb(255, 0, 0)"),
        ("<color>", "currentcolor", "rgb(0, 0, 255)"),
        ("<angle>", "0.5turn", "180deg"),
        ("<time>", "250ms", "0.25s"),
        ("<integer>", "calc(1.6)", "2"),
        ("auto | <length>", "auto", "auto"),
        ("<transform-function>", "translateX(1em)", "translateX(10px)"),
        ("*", "calc(1em)  x", "calc(1em) x"),
    ] {
        let initial = match syntax {
            "<length>" => "initial-value: 7px",
            _ => "",
        };
        let css = format!(
            "{} #t {{ font: 10px/20px x; color: blue; --a: {value} }}",
            property("--a", syntax, initial)
        );
        assert_eq!(texts(&css, "--a"), computed, "{syntax} {value}");
    }
}

#[test]
fn anchor_queries_require_a_property_that_accepts_them() {
    let css = property("--a", "<length>", "inherits: false; initial-value: 7px")
        + &property("--b", "<length-percentage>", "inherits: true; initial-value: 8px")
        + &property("--n", "<number>", "inherits: false; initial-value: 2")
        + &property("--raw", "*", "")
        + "#p { --b: 4px }";
    for query in ["anchor(--box left, 9px)", "anchor-size(--box width, 9px)"] {
        let rules =
            format!("{css} #t {{ --raw: {query}; --a: var(--raw); --b: {query}; --n: sign({query}) }}");
        assert_eq!(texts(&rules, "--a --b --n --raw"), format!("7px | 4px | 2 | {query}"));
    }
}

#[test]
fn initial_values_and_inheritance() {
    let own = property("--a", "<length>", "inherits: false; initial-value: 7px")
        + &property("--b", "<length>", "inherits: true; initial-value: 8px")
        + "#p { --a: 1px; --b: 2px }";
    for (css, values) in [
        ("#t { width: var(--a) }", "7px | 2px | 7px"),
        ("#t { --a: inherit; width: var(--a) }", "1px | 2px | 1px"),
        ("#t { --b: initial; width: var(--b, 9px) }", "7px | 8px | 8px"),
        ("#t { --a: 3px; --b: unset; width: calc(var(--a) + var(--b)) }", "3px | 2px | 5px"),
        ("#t { --a: 3px; --b: wrong; width: var(--b) }", "3px | 2px | 2px"),
        ("#t { --b: var(--c, initial); width: var(--b) }", "7px | 8px | 8px"),
        ("#t { width: 1px } @supports (--a: wrong) { #t { width: 4px } }", "7px | 2px | 4px"),
    ] {
        assert_eq!(texts(&format!("{own} {css}"), "--a --b width"), values, "{css}");
    }
    // What children get is the computed value, not what was written.
    let em = property("--a", "<length>", "");
    assert_eq!(
        texts(&format!("{em} #p {{ font-size: 9px; --a: 2em }} #t {{ font-size: 1px }}"), "--a"),
        "18px"
    );
}

#[test]
fn rules_that_are_not_valid_do_nothing() {
    for (rule, value) in [
        ("@property --a { syntax: '<length>'; inherits: false; initial-value: 7px }", "7px"),
        ("@property --a { syntax: '<length>'; initial-value: 7em }", "-"),
        ("@property --a { syntax: '<length>'; initial-value: red }", "-"),
        ("@property a { syntax: '<length>'; initial-value: 7px }", "-"),
        ("@property --a { syntax: <length>; initial-value: red }", "red"),
        ("@property --a { syntax: '<what>'; initial-value: red }", "red"),
        ("@property --a { initial-value: 1px } @property --a { initial-value: 2px }", "2px"),
        (
            "@layer x, y; @layer y { @property --a { initial-value: 1px } } @layer x { @property --a { initial-value: 2px } }",
            "1px",
        ),
        ("@media print { @property --a { initial-value: 2px } }", "-"),
        ("p { @property --a { initial-value: 2px } }", "-"),
    ] {
        assert_eq!(texts(rule, "--a"), value, "{rule}");
    }
}

#[test]
fn cycles_through_units() {
    let own = property("--a", "<length>", "initial-value: 0px")
        + &property("--b", "<length>", "initial-value: 3px");
    for (css, values) in [
        ("#t { --a: 2em; font-size: var(--a) }", "0px | 16px"),
        ("#t { --a: 2lh; line-height: var(--a) }", "0px | 16px"),
        ("#t { --a: 2em; font-size: 10px }", "20px | 10px"),
        ("#t { --a: 2em; --b: 11px; font-size: var(--b) }", "22px | 11px"),
        ("#t { --a: var(--b); --b: 1em; font-size: var(--a, 5px) }", "0px | 16px"),
        ("#t { --a: 2em; --c: var(--a); font-size: var(--c) }", "0px | 16px"),
    ] {
        assert_eq!(texts(&format!("{own} {css}"), "--a font-size"), values, "{css}");
    }
    // Without a syntax they are just text.
    assert_eq!(texts("#p { font-size: 10px } #t { --a: 2em; font-size: var(--a) }", "font-size"), "20px");
}

#[test]
fn containers_compare_computed_values() {
    let own = property("--a", "<length>", "initial-value: 0px");
    for (query, matches) in [
        ("--a: 20px", true),
        ("--a: calc(10px * 2)", true),
        ("--a: 2em", true),
        ("--a: 1em", false),
        ("--a", true),
        ("--a: initial", false),
        // Random choices are only for elements.
        ("--a: random-item(--b, 20px, 20px)", false),
        ("--a = random-item(--b, 20px, 20px)", false),
        ("random-item(--b, 20px, 20px) = random-item(--b, 20px, 20px)", false),
        ("--none: random-item(--b, 20px, 20px)", false),
    ] {
        let css = format!(
            "{own} #p {{ font-size: 10px; --a: 2em }} @container style({query}) {{ #t {{ width: 1px }} }}"
        );
        assert_eq!(texts(&css, "width") == "1px", matches, "{query}");
    }
}

#[test]
fn values_are_mixed() {
    let css = property("--a", "<length>", "initial-value: 0px")
        + &property("--c", "<color>", "initial-value: black; inherits: false")
        + "#p { --a: 10px; --b: x; --c: red } #t { --a: 20px; --b: y; --c: blue }";
    let (document, styles) = styles(&css, "<div id=p></div><div id=t></div>");
    let [from, to] = ["p", "t"].map(|id| styles[&find(&document, id)].clone());
    for (name, mixed, text) in [
        ("--a", Mixed::Smooth, "15px"),
        ("--b", Mixed::Discrete, "y"),
        ("--c", Mixed::Smooth, "rgb(128, 0, 128)"),
        ("--none", Mixed::Same, "-"),
    ] {
        let mut style = (*from).clone();
        let property = Longhand::custom(name).unwrap();
        assert_eq!(property.full_name().as_deref(), Some(name));
        assert_eq!(style.mix(property, &from, &to, How::Between(0.5)), mixed, "{name}");
        assert_eq!(style.value_text(name).unwrap_or_else(|| "-".to_owned()), text, "{name}");
    }
    let changes = |any| from.custom_changes(&to, any).iter().map(|name| name.to_string()).collect::<Vec<_>>();
    assert_eq!(changes(false), ["--a", "--c"]);
    assert_eq!(changes(true), ["--a", "--b", "--c"]);
}

#[test]
fn touch_actions_have_one_order() {
    let cases = [
        ("auto", Some("auto")),
        ("NONE", Some("none")),
        ("manipulation", Some("manipulation")),
        ("pan-y pan-x", Some("pan-x pan-y")),
        ("pinch-zoom pan-y", Some("pan-y pinch-zoom")),
        ("pinch-zoom pan-x pan-y", Some("pan-x pan-y pinch-zoom")),
        ("pan-x none", None),
        ("auto pan-y", None),
        ("pan-x pan-x", None),
        ("1", None),
    ];
    for (value, expected) in cases {
        assert_eq!(value_text("touch-action", value).as_deref(), expected, "{value}");
        let text = texts(&format!("#t {{ touch-action: {value} }}"), "touch-action");
        assert_eq!(text, expected.unwrap_or("auto"), "{value}");
    }
    assert_eq!(texts("#p { touch-action: none }", "touch-action"), "auto");
}

#[test]
fn cursors_have_pictures_and_all_words() {
    let set = "image-set(\"a\" 1x, url(b) type(\"image/png\")) 5 6, grab";
    let cases = [
        ("E-RESIZE", Some("e-resize"), "e-resize"),
        ("nesw-resize", Some("nesw-resize"), "nesw-resize"),
        ("all-scroll", Some("all-scroll"), "all-scroll"),
        ("url(#a), pointer", Some("url(\"#a\"), pointer"), "url(\"#a\"), pointer"),
        (
            "url(a) 1 calc(2 + 0), url(b), copy",
            Some("url(\"a\") 1 calc(2), url(\"b\"), copy"),
            "url(\"a\") 1 2, url(\"b\"), copy",
        ),
        (
            set,
            Some("image-set(url(\"a\") 1x, url(\"b\") 1x type(\"image/png\")) 5 6, grab"),
            "image-set(url(\"a\") 1dppx, url(\"b\") 1dppx type(\"image/png\")) 5 6, grab",
        ),
        (
            "light-dark(url(a), url(b)), pointer",
            Some("light-dark(url(\"a\"), url(\"b\")), pointer"),
            "url(\"a\"), pointer",
        ),
        ("url(a) alias", None, "auto"),
        ("1 2 url(a), copy", None, "auto"),
        ("url(a) 3, move", None, "auto"),
        ("url(a) 1px 2px, copy", None, "auto"),
        ("url(a) 1 2 3, copy", None, "auto"),
        ("url(a), url(b)", None, "auto"),
        ("none, pointer", None, "auto"),
        ("linear-gradient(red, blue), pointer", None, "auto"),
        ("light-dark(url(a), linear-gradient(red, blue)), pointer", None, "auto"),
        ("image-set(linear-gradient(red, blue) 1x), pointer", None, "auto"),
        ("pointer, pointer", None, "auto"),
    ];
    for (value, written, computed) in cases {
        assert_eq!(value_text("cursor", value).as_deref(), written, "{value}");
        assert_eq!(texts(&format!("#t {{ cursor: {value} }}"), "cursor"), computed, "{value}");
    }
    assert_eq!(texts("#p { cursor: url(a), wait }", "cursor"), "url(\"a\"), wait", "it is inherited");
}

#[test]
fn strings_in_sets_of_pictures_are_addresses() {
    let css = "#t { background-image: -webkit-image-set('a' 1x type('image/png'), url('b') 2x), url(c); content: 'd' }";
    let sheet = parse_stylesheet_at(css, &|address| Some(format!("x/{address}")));
    let document = spook_html::parse("<div id=t>");
    let engine = StyleEngine::new([sheet.into()]);
    let styles = engine.style(&document, (document.root(), None), VIEWPORT, &|font, _| font.size / 2.0);
    let text = styles[&find(&document, "t")].value_text("background-image");
    let expected = "image-set(url(\"x/a\") 1dppx type(\"image/png\"), url(\"x/b\") 2dppx), url(\"x/c\")";
    assert_eq!(text.as_deref(), Some(expected));
}

#[test]
fn elements_say_how_they_may_be_resized() {
    for value in ["none", "both", "horizontal", "vertical", "block", "inline"] {
        assert_eq!(value_text("resize", value).as_deref(), Some(value));
        assert_eq!(texts(&format!("#t {{ resize: {value} }}"), "resize"), value);
    }
    for value in ["auto", "both 0", "horizontal vertical"] {
        assert_eq!(value_text("resize", value), None, "{value}");
    }
    assert_eq!(texts("#p { resize: both }", "resize"), "none", "it is not inherited");
    let (document, styles) = styles("", "<textarea id=t></textarea>");
    assert_eq!(styles[&find(&document, "t")].value_text("resize").as_deref(), Some("both"));
}

#[test]
fn lengths_make_numbers() {
    // The window is 800 by 600 pixels.
    for (name, value, expected) in [
        ("order", "calc(10px / 2px)", "5"),
        ("order", "calc(100vw / 1px)", "800"),
        ("order", "calc(3em / 1rem * 16)", "30"),
        ("order", "calc(1s / 500ms)", "2"),
        ("order", "sign(-3ms)", "-1"),
        ("width", "calc(5px * 2em / 1px)", "100px"),
        ("width", "calc(100px * 1px / 1px / 1)", "100px"),
        ("width", "calc((0px * 0px - 2em * -3px) / 1px)", "60px"),
        ("width", "calc(1px * tan(atan2(1em, 5px)))", "2px"),
        ("opacity", "progress(5em, 0px, 10em)", "0.5"),
        ("rotate", "atan2(1em, 10px)", "45deg"),
        ("rotate", "calc(progress(10rem, 60px, 260px) * 180deg)", "90deg"),
        // These are still no numbers and no lengths.
        ("order", "calc(1em * 1px)", "0"),
        ("order", "calc(1 / 1em)", "0"),
        ("order", "calc(1em / 1s)", "0"),
        ("width", "calc(1em * 1px)", "auto"),
        ("width", "calc(1em / 1px)", "auto"),
        ("width", "calc(1em + 1px * 1px)", "auto"),
        ("width", "calc(1s)", "auto"),
    ] {
        let found = texts(&format!("#t {{ font-size: 10px; {name}: {value} }}"), name);
        assert_eq!(found, expected, "{name}: {value}");
    }
    let css = property("--n", "<number>", "inherits: false; initial-value: 0");
    assert_eq!(texts(&format!("{css} #t {{ font-size: 10px; --n: calc(5em / 1px) }}"), "--n"), "50");
    // What is zoomed is the result.
    let css = "#t { zoom: 2; font-size: 10px; order: calc(1em / 1px); width: calc(1em * 2px / 1px);
                    height: calc(50% * 1em / 5px) }";
    let (document, styles) = styles(css, "<div id=t></div>");
    let style = &styles[&find(&document, "t")];
    assert_eq!(style.value_text("order").as_deref(), Some("10"));
    assert_eq!(style.width.resolve(0.0), Some(40.0));
    assert_eq!(style.height.resolve(200.0), Some(200.0));
}

#[test]
fn lengths_alone_take_no_percentages_in_math() {
    for (name, before) in [
        ("border-left-width", ""),
        ("outline-width", ""),
        ("outline-offset", ""),
        ("column-width", ""),
        ("column-rule-width", ""),
        ("box-shadow", "1px "),
        ("box-shadow", "1px 1px "),
        ("text-shadow", "1px "),
    ] {
        for value in ["2%", "calc(2px + 2%)", "min(1px, 0%)", "max(0%)", "calc(0% + 0%)"] {
            assert_eq!(value_text(name, &format!("{before}{value}")), None, "{name}: {before}{value}");
        }
        for value in ["2px", "calc(2px + 1em)", "min(1px, 1vw)"] {
            assert!(value_text(name, &format!("{before}{value}")).is_some(), "{name}: {before}{value}");
        }
    }
}
