//! Scroll-driven animation properties, as written and as computed:
//! <https://drafts.csswg.org/scroll-animations-1/>

use spook_css::{StyleEngine, StyleInput, Styles, Viewport, parse_stylesheet, value_text};
use spook_dom::{Document, NodeId};
use std::rc::Rc;

const VIEWPORT: Viewport = Viewport::screen(800.0, 600.0);

struct Page {
    document: Document,
    styles: Styles,
}

impl Page {
    fn new(css: &str, html: &str) -> Self {
        let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
        let document = spook_html::parse(html);
        let mut styles = Styles::default();
        let input = StyleInput {
            engine: &engine,
            document: &document,
            root: document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        styles.update(&input);
        styles.check(&input).unwrap();
        Self { document, styles }
    }

    fn node(&self, name: &str) -> NodeId {
        self.document
            .descendants(self.document.root())
            .find(|id| self.document.element(*id).is_some_and(|element| element.name == name))
            .unwrap()
    }

    fn text(&self, name: &str, property: &str) -> String {
        self.styles.map().get(&self.node(name)).unwrap().value_text(property).unwrap()
    }
}

fn specified(name: &str, value: &str, expected: &str) {
    assert_eq!(value_text(name, value).as_deref(), Some(expected), "{name}: {value}");
}

fn invalid(name: &str, value: &str) {
    assert_eq!(value_text(name, value), None, "{name}: {value}");
}

fn computed(css: &str, property: &str, expected: &str) {
    let page = Page::new(&format!("div {{ {css} }}"), "<div></div>");
    assert_eq!(page.text("div", property), expected, "{css} -> {property}");
}

#[test]
fn timeline_values_keep_their_form() {
    specified("animation-timeline", "scroll()", "scroll()");
    specified("animation-timeline", "scroll(block)", "scroll()");
    specified("animation-timeline", "scroll(nearest)", "scroll()");
    specified("animation-timeline", "scroll(inline)", "scroll(inline)");
    specified("animation-timeline", "scroll(nearest inline)", "scroll(inline)");
    specified("animation-timeline", "scroll(block self)", "scroll(self)");
    specified("animation-timeline", "scroll(y root)", "scroll(root y)");
    specified("animation-timeline", "view()", "view()");
    specified("animation-timeline", "view(block)", "view()");
    specified("animation-timeline", "view(auto auto)", "view()");
    specified("animation-timeline", "view(y auto)", "view(y)");
    specified("animation-timeline", "view(1px 2px y)", "view(y 1px 2px)");
    specified("animation-timeline", "view(1px 1px)", "view(1px)");
    specified("animation-timeline", "view(1px auto)", "view(1px auto)");
    specified("animation-timeline", "view(auto 1px)", "view(auto 1px)");
    specified("animation-timeline", "scroll(self), view(inline)", "scroll(self), view(inline)");
    specified("animation-timeline", "auto, none, --Name", "auto, none, --Name");

    invalid("animation-timeline", "test");
    invalid("animation-timeline", "10px");
    invalid("animation-timeline", "auto auto");
    invalid("animation-timeline", "scroll(abc root)");
    invalid("animation-timeline", "scroll(y abc)");
    invalid("animation-timeline", "view(y 1px 2px 3px)");
    invalid("animation-timeline", "view(1px y 3px)");
    invalid("animation-timeline", "view(abc)");
}

#[test]
fn timeline_names_axes_and_insets() {
    specified("scroll-timeline-name", "none", "none");
    specified("scroll-timeline-name", "  --abc", "--abc");
    specified("scroll-timeline-name", "--aBc", "--aBc");
    specified("scroll-timeline-name", "--a, none, --b", "--a, none, --b");
    invalid("scroll-timeline-name", "auto");
    invalid("scroll-timeline-name", "abc");
    invalid("scroll-timeline-name", "10px");

    specified("scroll-timeline-axis", "block", "block");
    specified("scroll-timeline-axis", "block, inline", "block, inline");
    invalid("scroll-timeline-axis", "auto");
    invalid("scroll-timeline-axis", "block inline");

    specified("timeline-scope", "none", "none");
    specified("timeline-scope", "all", "all");
    specified("timeline-scope", "--foo, --bar", "--foo, --bar");
    invalid("timeline-scope", "none, --a");
    invalid("timeline-scope", "abc");
    invalid("timeline-scope", "--a, abc");

    specified("view-timeline-inset", "1px", "1px");
    specified("view-timeline-inset", "1px 2em", "1px 2em");
    specified("view-timeline-inset", "1px 1px, 2px 3px", "1px, 2px 3px");
    specified("view-timeline-inset", "auto auto, auto auto", "auto, auto");
    specified("view-timeline-inset", "calc(1em + 1px) 2px", "calc(1em + 1px) 2px");
    invalid("view-timeline-inset", "none");
    invalid("view-timeline-inset", "1px 2px 3px");
    invalid("view-timeline-inset", "1px / 2px");
}

#[test]
fn timeline_shorthands() {
    specified("scroll-timeline", "--abc y", "--abc y");
    specified("scroll-timeline", "--abc", "--abc");
    specified("scroll-timeline", "--abc block", "--abc");
    specified("scroll-timeline", "--a, --b", "--a, --b");
    specified("scroll-timeline", "--a inline, --b block", "--a inline, --b");
    invalid("scroll-timeline", "block");
    invalid("scroll-timeline", "--a block inline");

    specified("view-timeline", "--abcd", "--abcd");
    specified("view-timeline", "none block", "none");
    specified("view-timeline", "--abcd block auto", "--abcd");
    specified("view-timeline", "--abcd block 1px 2px", "--abcd 1px 2px");
    specified("view-timeline", "--abcd 1px 2px inline", "--abcd inline 1px 2px");
    specified("view-timeline", "--abcd 1px 2px block", "--abcd 1px 2px");
    specified("view-timeline", "--abcd auto block", "--abcd");
    specified("view-timeline", "--abcd block 1px 1px", "--abcd 1px");
    specified("view-timeline", "--a, --b", "--a, --b");

    specified("animation-range", "entry 10% exit 90%", "entry 10% exit 90%");
    specified("animation-range", "entry", "entry 0%");
    specified("animation-range", "10%", "10%");
    specified("animation-range", "10% 90%", "10% 90%");
    specified("animation-range", "entry 10% 90%", "entry 10% 90%");
    specified("animation-range", "normal", "normal");
    specified("animation-range-start", "entry", "entry 0%");
    specified("animation-range-end", "entry", "entry 100%");
    specified("animation-range-start", "normal", "normal");
    invalid("animation-range", "entry 10% exit 90% 100%");
    invalid("animation-range", "bogus");
    specified("animation-range", "initial", "initial");
}

#[test]
fn timeline_computed_values() {
    computed("animation-timeline: scroll(block)", "animation-timeline", "scroll()");
    computed("animation-timeline: scroll(y root)", "animation-timeline", "scroll(root y)");
    computed("animation-timeline: view(1px 1px)", "animation-timeline", "view(1px)");
    computed(
        "animation-timeline: view(2em calc(1% + 1em))",
        "animation-timeline",
        "view(32px calc(1% + 16px))",
    );
    computed("animation-timeline: --foo, auto", "animation-timeline", "--foo, auto");
    computed("animation-timeline: initial", "animation-timeline", "auto");

    computed("scroll-timeline-name: --a, --b", "scroll-timeline-name", "--a, --b");
    computed("scroll-timeline-axis: inline, y", "scroll-timeline-axis", "inline, y");
    computed("scroll-timeline-axis: initial", "scroll-timeline-axis", "block");
    computed("scroll-timeline: --a inline, --b", "scroll-timeline", "--a inline, --b");
    computed("scroll-timeline: --a inline, --b", "scroll-timeline-axis", "inline, block");
    computed("view-timeline: --a inline 1px 2px, --b", "view-timeline", "--a inline 1px 2px, --b");
    computed("view-timeline: --a inline 1px 2px, --b", "view-timeline-inset", "1px 2px, auto");
    computed("timeline-scope: --a, --b", "timeline-scope", "--a, --b");
    computed("timeline-scope: all", "timeline-scope", "all");

    computed("view-timeline-inset: 1px 2em", "view-timeline-inset", "1px 32px");
    computed("view-timeline-inset: 1px, 2px, 3px", "view-timeline-inset", "1px, 2px, 3px");
    computed("view-timeline-inset: 1px 1px, 2px 3px", "view-timeline-inset", "1px, 2px 3px");
    computed("view-timeline-inset: auto auto, auto auto", "view-timeline-inset", "auto, auto");
    computed("view-timeline-inset: calc(1px + 1em) 2px", "view-timeline-inset", "17px 2px");

    computed("animation-range-start: entry", "animation-range-start", "entry 0%");
    computed("animation-range-end: entry", "animation-range-end", "entry 100%");
    computed("animation-range: entry 10% exit 90%", "animation-range", "entry 10% exit 90%");
    computed("animation-range: entry", "animation-range", "entry 0%");
    computed("animation-range: normal", "animation-range", "normal");
}

#[test]
fn lists_that_do_not_go_together_have_no_shorthand() {
    computed("view-timeline-name: --a, --b; view-timeline-axis: inline", "view-timeline", "");
    computed(
        "view-timeline-name: --a, --b; view-timeline-axis: inline, block; view-timeline-inset: 1px",
        "view-timeline",
        "",
    );
    computed("scroll-timeline-name: --a, --b", "scroll-timeline", "");
    computed("scroll-timeline-name: --a, --b; scroll-timeline-axis: inline", "scroll-timeline", "");
}

#[test]
fn timeline_properties_take_inherit() {
    let page = Page::new(
        "body { animation-timeline: --foo; scroll-timeline-name: --bar; view-timeline-inset: 1px 2px } \
         div { animation-timeline: inherit; scroll-timeline-name: inherit; view-timeline-inset: inherit }",
        "<body><div></div></body>",
    );
    assert_eq!(page.text("div", "animation-timeline"), "--foo");
    assert_eq!(page.text("div", "scroll-timeline-name"), "--bar");
    assert_eq!(page.text("div", "view-timeline-inset"), "1px 2px");
}

#[test]
fn animation_shorthand_resets_timeline_and_range() {
    let page = Page::new(
        "div { animation-range: entry 10% exit 90%; animation-timeline: --foo; \
         animation: 1s fade linear }",
        "<div></div>",
    );
    assert_eq!(page.text("div", "animation-timeline"), "auto");
    assert_eq!(page.text("div", "animation-range-start"), "normal");
    assert_eq!(page.text("div", "animation-range-end"), "normal");
}
