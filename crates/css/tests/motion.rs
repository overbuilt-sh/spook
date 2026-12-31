//! Animated values, and the properties that say how they change.

use spook_css::easing::Easing;
use spook_css::motion::Composite;
use spook_css::{
    Changes, Color, Effect, Effects, PseudoElement, StyleEngine, StyleInput, Styles, Viewport, longhands,
    parse_stylesheet, value_text,
};
use spook_dom::{Attribute, Document, NodeId};
use std::rc::Rc;

const VIEWPORT: Viewport = Viewport::screen(800.0, 600.0);

struct Page {
    document: Document,
    engine: Rc<StyleEngine>,
    styles: Styles,
}

impl Page {
    fn new(css: &str, html: &str) -> Self {
        let engine = Rc::new(StyleEngine::new([parse_stylesheet(css).into()]));
        let mut page = Self { document: spook_html::parse(html), engine, styles: Styles::default() };
        page.update();
        page
    }

    fn update(&mut self) -> Changes {
        let input = StyleInput {
            engine: &self.engine,
            document: &self.document,
            root: self.document.root(),
            container: None,
            viewport: VIEWPORT,
            units: &|font, _| font.size / 2.0,
            fonts: 0,
        };
        let changes = self.styles.update(&input);
        self.styles.check(&input).unwrap();
        changes
    }

    fn node(&self, name: &str) -> NodeId {
        let mut all = self.document.descendants(self.document.root());
        all.find(|id| self.document.element(*id).is_some_and(|element| element.name == name)).unwrap()
    }

    /// The effect of `@keyframes a`.
    fn effect(&self, node: NodeId, at: f64) -> Effect {
        Effect::Keyframes {
            frames: self.engine.keyframes(&self.document, node, "a", VIEWPORT).unwrap(),
            easing: Easing::Linear,
            composite: Composite::Replace,
            at,
            iterations: 0,
            is_before: false,
        }
    }

    fn animate(&mut self, name: &str, at: f64) {
        let node = self.node(name);
        let own = vec![self.effect(node, at)];
        self.styles.set_effects(node, Effects { own, parts: Vec::new() });
        self.update();
    }

    fn text(&self, name: &str, property: &str) -> String {
        self.styles.map().get(&self.node(name)).unwrap().value_text(property).unwrap()
    }
}

#[test]
fn view_transition_group_styles() {
    let mut target = spook_css::ViewGroup::new(0, "root", &["hero".into()]);
    let page = Page::new(
        "::view-transition-group(root) { animation-duration: 1s }
         ::view-transition-old(.hero) { opacity: .4 }
         ::view-transition-new(*) { animation-name: none }",
        "<p></p>",
    );
    let group = page.styles.view_group(&page.document, &target, &|font, _| font.size / 2.0, false).unwrap();
    assert_eq!(group[3].1.opacity, 0.4);
    assert_eq!(group[3].1.value_text("animation-duration").unwrap(), "1s");
    assert_eq!(group[4].1.value_text("animation-name").unwrap(), "none");
    let page = Page::new("", "<p></p>");
    target.place(Some([5.0; 4]), Some([10.0; 4]));
    let group = page.styles.view_group(&page.document, &target, &|_, _| 8.0, false).unwrap();
    assert_eq!(group[4].1.value_text("animation-duration").unwrap(), "0.25s");
    assert_eq!(group[1].1.width.resolve(100.0), Some(10.0));
    let frames = target.keyframes("-ua-view-transition-group-anim-root").unwrap();
    assert_eq!(frames.len(), 2);
    assert!(target.keyframes("-ua-view-transition-group-anim-hero").is_none());
    target.place(None, Some([10.0; 4]));
    let group = page.styles.view_group(&page.document, &target, &|_, _| 8.0, false).unwrap();
    assert_eq!(group.len(), 4);
    assert_eq!(group[3].0, PseudoElement::ViewNew(0));
}

#[test]
fn view_transition_names_and_classes() {
    let page = Page::new(
        "div { view-transition-name: Hero; view-transition-class: Card large }
         p { view-transition-class: inherit }",
        "<div><p></p></div>",
    );
    assert_eq!(page.text("html", "view-transition-name"), "root");
    assert_eq!(page.text("div", "view-transition-name"), "Hero");
    assert_eq!(page.text("p", "view-transition-name"), "none");
    assert_eq!(page.text("p", "view-transition-class"), "Card large");
    assert_eq!(value_text("view-transition-name", "one two"), None);
    for invalid in ["none card", "card default", "a,b", "'foo'"] {
        assert_eq!(value_text("view-transition-class", invalid), None);
    }
}

/// The value of a property of a `<p>` at some point between two others.
#[track_caller]
fn between(property: &str, from: &str, to: &str, at: f64, expected: &str) {
    let css = format!(
        "p {{ font-size: 10px }} @keyframes a {{ from {{ {property}: {from} }} to {{ {property}: {to} }} }}"
    );
    let mut page = Page::new(&css, "<p>");
    page.animate("p", at);
    assert_eq!(page.text("p", property), expected, "{property} from {from} to {to} at {at}");
}

#[test]
fn colors_follow_the_scheme_that_an_animation_sets() {
    let css = "p { color: light-dark(red, lime) } @keyframes a { to { color-scheme: dark } }";
    let mut page = Page::new(css, "<p>");
    page.animate("p", 0.4);
    assert_eq!(page.text("p", "color"), "rgb(255, 0, 0)");
    page.animate("p", 0.6);
    assert_eq!(page.text("p", "color"), "rgb(0, 255, 0)");
}

#[test]
fn corner_shape_interpolates_through_bevel() {
    between("corner-top-left-shape", "round", "scoop", 0.5, "superellipse(0)");
    between("corner-bottom-right-shape", "notch", "square", 0.5, "superellipse(0)");
    between("corner-top-right-shape", "square", "notch", -0.5, "superellipse(infinity)");
    between("corner-bottom-left-shape", "bevel", "notch", 1.5, "superellipse(-infinity)");
}

#[test]
fn values_have_others_between_them() {
    between("opacity", "0", "1", 0.25, "0.25");
    between("opacity", "0", "1", 1.5, "1");
    between("width", "10px", "20px", 0.5, "15px");
    between("width", "2em", "50%", 0.5, "calc(25% + 10px)");
    between("width", "10px", "20px", -2.0, "0px");
    between("width", "auto", "20px", 0.6, "20px");
    between("margin-left", "10px", "20px", -2.0, "-10px");
    between("color", "rgb(0, 0, 0)", "rgb(100, 200, 50)", 0.5, "rgb(50, 100, 25)");
    between("background-color", "transparent", "rgb(255, 0, 0)", 0.5, "rgba(255, 0, 0, 0.5)");
    between("border-top-left-radius", "0", "10px 20px", 0.5, "5px 10px");
    between("box-shadow", "none", "rgb(0, 0, 0) 10px 20px 0 0", 0.5, "rgba(0, 0, 0, 0.5) 5px 10px 0px 0px");
    between("filter", "none", "blur(10px)", 0.5, "blur(5px)");
    between("filter", "brightness(0)", "none", 0.5, "brightness(0.5)");
    between("visibility", "hidden", "visible", 0.1, "visible");
    between("color-scheme", "light", "dark", 0.4, "light");
    between("color-scheme", "initial", "dark", 0.5, "dark");
    between("visibility", "hidden", "visible", 0.0, "hidden");
    between("display", "none", "block", 0.1, "block");
    between("z-index", "1", "10", 0.5, "6");
    between("line-height", "1", "3", 0.5, "20px");
    between("clip-path", "inset(0)", "inset(10px)", 0.5, "inset(5px)");
    between("clip-path", "circle(10%)", "circle(30%)", 0.5, "circle(20%)");
    between("background-position-x", "0px, 10px", "10px", 0.5, "5px, 10px");
    between("grid-template-columns", "1fr 10px", "2fr 20px", 0.5, "1.5fr 15px");
    between("stroke-width", "1px", "3px", 0.5, "2px");
    between("stroke-dashoffset", "100", "0", 0.25, "75px");
    between("fill", "rgb(0, 0, 0)", "rgb(200, 0, 0)", 0.5, "rgb(100, 0, 0)");
    between("text-align", "left", "right", 0.4, "left");
    between("text-align", "left", "right", 0.5, "right");
    between("font-weight", "400", "700", 0.5, "550");
    between("font-weight", "400", "401", 0.5, "400.5");
    between("font-stretch", "normal", "ultra-expanded", 0.125, "112.5%");
    between("text-indent", "0px hanging", "2em hanging", 0.5, "10px hanging");
    between("text-indent", "10px each-line", "50px hanging", 0.4, "10px each-line");
    between("text-indent", "10px each-line", "50px hanging", 0.6, "50px hanging");
}

#[test]
fn motion_positions_and_perspective_origins_interpolate_by_axis() {
    between("offset-anchor", "left top", "right bottom", 0.25, "25% 25%");
    between("offset-position", "2em 10%", "4em 50%", 0.5, "30px 30%");
    between("offset-position", "normal", "auto", 0.4, "normal");
    between("offset-anchor", "auto", "bottom", 0.6, "50% 100%");
    between("offset-distance", "-2em", "2em", 0.75, "10px");
    between("perspective-origin", "0 80%", "40px 20%", 0.5, "20px 50%");
    between("perspective", "100px", "200px", 0.25, "125px");
    between("perspective", "none", "200px", 0.25, "none");
    between("transform-style", "flat", "preserve-3d", 0.75, "preserve-3d");
}

#[test]
fn paths_have_others_between_them() {
    between("offset-path", "ray(0deg)", "ray(100deg)", 0.25, "ray(25deg)");
    between("offset-path", "ray(0deg at 0 0)", "ray(100deg at 2em 50%)", 0.5, "ray(50deg at 10px 25%)");
    between("offset-path", "ray(0deg sides)", "ray(100deg)", 0.4, "ray(0deg sides)");
    between("offset-path", "ray(0deg) border-box", "ray(40deg)", 0.5, "ray(20deg)");
    between("offset-path", "circle(10px)", "circle(20px)", 0.5, "circle(15px)");
    between("offset-path", "path('M 0 0 H 10')", "path('M 0 0 H 20')", 0.5, "path(\"M 0 0 H 15\")");
    between("offset-path", "none", "path('M 0 0 H 20')", 0.4, "none");
    between("offset-rotate", "auto 45deg", "reverse 5deg", 0.5, "auto 115deg");
    between("offset-rotate", "auto 45deg", "90deg", 0.4, "auto 45deg");
}

#[test]
fn transforms_have_others_between_them() {
    between("transform", "none", "translateX(10px)", 0.5, "matrix(1, 0, 0, 1, 5, 0)");
    between("transform", "none", "translateX(10px)", 0.0, "matrix(1, 0, 0, 1, 0, 0)");
    between("transform", "translateX(10px) scale(2)", "none", 1.0, "matrix(1, 0, 0, 1, 0, 0)");
    between("transform", "none", "matrix(0, 2, -2, 0, 10, 0)", 0.0, "matrix(1, 0, 0, 1, 0, 0)");
    between("transform", "none", "none", 0.0, "none");
    between(
        "transform",
        "translateX(10px)",
        "translate(20px, 30px) scale(3)",
        0.5,
        "matrix(2, 0, 0, 2, 15, 15)",
    );
    between("transform", "rotate(0)", "rotate(360deg)", 0.25, "matrix(0, 1, -1, 0, 0, 0)");
    between("transform", "rotate(0)", "rotate(360deg)", 0.5, "matrix(-1, 0, 0, -1, 0, 0)");
    // Matrices take the short way, and stretch apart from that.
    between("transform", "scale(1)", "matrix(0, 2, -2, 0, 10, 0)", 1.0, "matrix(0, 2, -2, 0, 10, 0)");
    between(
        "transform",
        "matrix(1, 0, 0, 1, 0, 0)",
        "matrix(0, 3, -3, 0, 10, 0)",
        0.5,
        "matrix(1.414214, 1.414214, -1.414214, 1.414214, 5, 0)",
    );
    between("transform", "scale(1)", "scale(0)", 0.5, "matrix(0.5, 0, 0, 0.5, 0, 0)");
    between(
        "transform",
        "matrix(1, 0, 0, 1, 0, 0)",
        "matrix(0, 0, 0, 0, 0, 0)",
        0.4,
        "matrix(1, 0, 0, 1, 0, 0)",
    );
    let deep = "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 5, 0, 10, 1)";
    between(
        "transform",
        "matrix(1, 0, 0, 1, 0, 0)",
        "matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0, 10,0,20,1)",
        0.5,
        deep,
    );
    between("rotate", "none", "90deg", 0.5, "45deg");
    between("rotate", "x 0deg", "y 90deg", 0.5, "y 45deg");
    between("scale", "1", "3 5", 0.5, "2 3");
    between("translate", "10px", "20px 10px", 0.5, "15px 5px");
}

#[test]
fn keyframes_go_into_the_cascade() {
    let css = "p { color: rgb(10, 0, 0); width: 40px; height: 1px !important; font-size: 10px; --a: 1px }
        @keyframes a {
            to { width: 80px; height: 100px; font-size: 20px; left: var(--b); --a: 3px !important }
            50% { width: 0; animation-timing-function: steps(1); margin-inline-start: 2em; }
            from { --b: 5px }
        }
        p { padding-left: 1em; top: var(--b); }";
    let mut page = Page::new(css, "<p><b>text</b></p><i></i>");
    page.animate("p", 0.25);
    // What is missing at the ends is what is there anyway.
    assert_eq!(page.text("p", "width"), "20px");
    assert_eq!(page.text("p", "height"), "1px");
    assert_eq!(page.text("p", "font-size"), "12.5px");
    assert_eq!(page.text("p", "padding-left"), "12.5px");
    assert_eq!(page.text("p", "margin-left"), "10px");
    assert_eq!(page.text("p", "top"), "5px");
    assert_eq!(page.text("p", "--a"), "1px");
    assert_eq!(page.text("b", "font-size"), "12.5px");
    page.animate("p", 0.75);
    assert_eq!(page.text("p", "width"), "0px");
    let node = page.node("p");
    assert_eq!(page.styles.map().base(&node).unwrap().value_text("width").unwrap(), "40px");
    page.styles.set_effects(node, Effects::default());
    let changes = page.update();
    assert_eq!(page.text("p", "width"), "40px");
    // Only what is animated and what inherits from it is worked out again.
    assert_eq!(changes.styles.len(), 2);
}

#[test]
fn keyframes_follow_what_they_inherit() {
    let css = "main { opacity: 0.2; column-count: 2 } main.other { opacity: 0.6; column-count: 6 }
        @keyframes a { from { opacity: inherit; column-count: inherit } to { opacity: 1; column-count: 10 } }";
    let mut page = Page::new(css, "<main><p><b>");
    page.animate("p", 0.5);
    assert_eq!(page.text("p", "opacity"), "0.6");
    assert_eq!(page.text("p", "column-count"), "6");
    // Neither of these goes to children by itself.
    let main = page.node("main");
    page.document.element_mut(main).unwrap().attributes.push(Attribute::new("class", "other"));
    page.update();
    assert_eq!(page.text("p", "opacity"), "0.8");
    assert_eq!(page.text("p", "column-count"), "8");
}

#[test]
fn effects_can_be_added_up() {
    let css = "p { width: 100px; transform: translateX(10px) }
        @keyframes a { from { width: 10px; transform: scale(2) } to { width: 30px; transform: scale(4) } }";
    let mut page = Page::new(css, "<p>");
    let node = page.node("p");
    let mut effect = page.effect(node, 0.5);
    if let Effect::Keyframes { composite, iterations, .. } = &mut effect {
        (*composite, *iterations) = (Composite::Add, 2);
    }
    page.styles.set_effects(node, Effects { own: vec![effect.clone()], parts: Vec::new() });
    page.update();
    assert_eq!(page.text("p", "width"), "180px");
    assert_eq!(page.text("p", "transform"), "matrix(9, 0, 0, 9, 10, 0)");
}

#[test]
fn scoped_cues_and_marker_slots_survive_independent_selection_changes() {
    use PseudoElement::{ColumnMarker, Cue, CurrentColumnMarker, ScrollMarker, ScrollMarkerGroup};

    let mut page = Page::new(
        "video::scroll-marker { content:'item'; font-size:11px }
         video::scroll-marker:target-current { font-size:12px }
         video::scroll-marker-group { font-size:13px }
         video::column::scroll-marker { content:'page'; font-size:14px; color:red }
         video::column::scroll-marker:target-current { font-size:15px }
         video::cue { font-size:16px; color:blue }
         video::cue(:lang(en)) { font-weight:bold; color:lime }
         video.live::cue(.speaker) { color:purple }",
        "<video></video>",
    );
    let id = page.node("video");
    let check = |page: &Page, marker: f32, column: (usize, Option<usize>), ink: Color| {
        let style = page.styles.map().get(&id).unwrap().clone();
        let parts = style.parts.as_ref().unwrap();
        let sizes = [ScrollMarker, ScrollMarkerGroup, ColumnMarker, CurrentColumnMarker, Cue]
            .map(|part| parts.get(part).unwrap().font_size);
        assert_eq!(sizes, [marker, 13.0, 14.0, 15.0, 16.0]);
        assert_eq!(parts.marker_columns, column);
        assert_eq!(parts.get(CurrentColumnMarker).unwrap().color, Color::rgb(255, 0, 0));
        assert_eq!(parts.get(Cue).unwrap().color, Color::rgb(0, 0, 255));
        let scoped = parts.cue_classes.apply(Default::default(), "en-us", &["speaker".into()]);
        assert_eq!((scoped.color, scoped.weight), (Some(ink), Some(700)));
        style
    };
    let green = Color::rgb(0, 255, 0);
    let purple = Color::rgb(128, 0, 128);
    check(&page, 11.0, (0, None), green);
    assert!(page.styles.select_markers(vec![id], vec![(id, (3, Some(0)))]));
    page.update();
    let selected = check(&page, 12.0, (3, Some(0)), green);
    page.document.element_mut(id).unwrap().attributes.push(Attribute::new("class", "live"));
    page.update();
    let live = check(&page, 12.0, (3, Some(0)), purple);
    assert!(selected.turned_parts(&live).is_none());
    assert!(page.styles.select_markers(vec![id], vec![(id, (3, Some(2)))]));
    page.update();
    let moved = check(&page, 12.0, (3, Some(2)), purple);
    assert!(live.turned_parts(&moved).is_none());
    assert!(!live.takes_same_room(&moved));
    assert!(page.styles.select_markers(vec![], vec![]));
    page.update();
    check(&page, 11.0, (0, None), purple);
}

#[test]
fn explicit_cue_family_overrides_the_default_even_when_it_matches_the_video() {
    let mut page = Page::new(
        "video { font-family: monospace } video::cue { color:blue }
         video.live::cue { font-family: monospace }",
        "<video></video>",
    );
    let id = page.node("video");
    let initial = page.styles.map().get(&id).unwrap().clone();
    assert!(!initial.parts.as_ref().unwrap().cue_family);
    page.document.element_mut(id).unwrap().attributes.push(Attribute::new("class", "live"));
    page.update();
    let live = page.styles.map().get(&id).unwrap();
    let parts = live.parts.as_ref().unwrap();
    assert!(parts.cue_family && !parts.cue_sized);
    assert_eq!(parts.cue.as_ref().unwrap().font_family, live.font_family);
    assert!(initial.turned_parts(live).is_none());
}

#[test]
fn cue_and_marker_cascades_stay_independent_on_restyle() {
    let mut page = Page::new(
        "video { font-size:16px }
         video::cue { color:blue }
         video.sized::cue { font-size:16px }
         video::scroll-marker { content:'slide'; color:red }
         video::scroll-marker:target-current { color:lime }
         video::column::scroll-marker { content:'column'; color:orange }
         video::column::scroll-marker:target-current { color:purple; font-size:23px }",
        "<video></video>",
    );
    let id = page.node("video");
    let initial = page.styles.map().get(&id).unwrap().clone();
    let parts = initial.parts.as_ref().unwrap();
    assert!(!parts.cue_sized);
    assert_eq!(parts.cue.as_ref().unwrap().color, Color::rgb(0, 0, 255));
    assert_eq!(parts.scroll_marker.as_ref().unwrap().color, Color::rgb(255, 0, 0));
    assert_eq!(parts.column_marker.as_ref().unwrap().color, Color::rgb(255, 165, 0));
    assert_eq!(parts.current_column_marker.as_ref().unwrap().color, Color::rgb(128, 0, 128));
    page.document.element_mut(id).unwrap().attributes.push(Attribute::new("class", "sized"));
    page.update();
    let sized = page.styles.map().get(&id).unwrap().clone();
    assert!(initial.turned_parts(&sized).is_none());
    assert!(page.styles.select_markers(vec![id], vec![]));
    page.update();
    let parts = page.styles.map().get(&id).unwrap().parts.as_ref().unwrap();
    assert!(parts.cue_sized);
    let cue = parts.cue.as_ref().unwrap();
    assert_eq!((cue.color, cue.font_size), (Color::rgb(0, 0, 255), 16.0));
    assert_eq!(parts.scroll_marker.as_ref().unwrap().color, Color::rgb(0, 255, 0));
    assert_eq!(parts.current_column_marker.as_ref().unwrap().font_size, 23.0);
}

#[test]
fn cue_type_specificity_and_class_matching_are_local_to_one_node() {
    let page = Page::new(
        "::cue(b.hot) { color: green }
         ::cue(.hot) { color: red }
         ::cue(i) { color: blue }
         ::cue(lang) { background: blue }
         ::cue(v) { background: green }
         ::cue(c) { background: red }",
        "<video></video>",
    );
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track =
        spook_css::CueClasses::from_webvtt(&["::cue(b) { color: blue } ::cue(i) { color: green }".into()]);
    let rules = document.with_track(&track);
    let apply =
        |tag: &str, classes: &[String]| rules.apply_tag(Default::default(), tag, "en", classes, None, None);
    let hot = ["hot".into()];
    let green = Some(Color::rgb(0, 128, 0));
    let red = Some(Color::rgb(255, 0, 0));
    let blue = Some(Color::rgb(0, 0, 255));
    assert_eq!(apply("b", &hot).color, green);
    assert_eq!(apply("b", &[]).color, blue);
    assert_eq!(apply("i", &hot).color, red);
    assert_eq!(apply("i", &[]).color, green);
    assert_eq!(apply("lang", &[]).background, blue);
    assert_eq!(apply("v", &[]).background, green);
    assert_eq!(apply("c", &[]).background, red);
    assert_eq!(rules.apply(Default::default(), "en", &[]), Default::default());
}

#[test]
fn unsupported_cue_tags_and_excess_compounds_cannot_become_root_rules() {
    let mut sheet = "::cue(span) { color: red } ::cue(B) { color: red }
        ::cue(b i) { color: red } ::cue(b.hot.extra) { color: red }
        ::cue(b .hot) { color: red }"
        .to_owned();
    sheet.push_str(&format!("::cue(b.{}) {{ color: red }}", "a".repeat(256)));
    let rules = spook_css::CueClasses::from_webvtt(&[sheet]);
    assert_eq!(rules, Default::default());
    let sheet = (0..40).map(|i| format!("::cue(b.c{i}) {{ color: green }}")).collect::<String>();
    let rules = spook_css::CueClasses::from_webvtt(&[sheet]);
    let color = |i| rules.apply_tag(Default::default(), "b", "", &[format!("c{i}")], None, None).color;
    assert!(color(31).is_some());
    assert!(color(32).is_none());
}

#[test]
fn cue_white_space_defaults_and_cascades_separately_from_the_video() {
    use spook_css::text::Spaces;
    let page = Page::new(
        "video { white-space: pre } ::cue { color: red }
         video.live::cue { white-space: nowrap }",
        "<video></video>",
    );
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let space = video.parts.as_ref().unwrap().cue.as_ref().unwrap().white_space;
    assert_eq!((space.spaces, space.wraps), (Spaces::PreserveBreaks, true));
    let page = Page::new("video::cue { white-space: nowrap }", "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track = spook_css::CueClasses::from_webvtt(&[
        "::cue { white-space: pre-wrap; text-wrap-mode: wrap !important }".into(),
    ]);
    let merged = document.with_track(&track).root_style();
    assert_eq!((merged.spaces, merged.wraps), (Some(Spaces::Collapse), Some(true)));
    assert_eq!(document.root_style().wraps, Some(false));
}

#[test]
fn root_shadow_lists_respect_track_priority_and_explicit_none() {
    use spook_css::CueClasses;
    let page = Page::new("video::cue { text-shadow: red 2px 3px }", "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    let shadows = parts.cue.as_ref().unwrap().text_shadows.as_ref().unwrap();
    assert_eq!(shadows[0].offset, [2.0, 3.0]);
    let merge = |sheet: &str| {
        let track = CueClasses::from_webvtt(&[sheet.into()]);
        parts.cue_classes.with_track(&track).track_shadows(20.0)
    };
    assert!(merge("::cue { text-shadow: none }").is_none());
    assert!(merge("::cue(rt) { text-shadow: none !important }").is_none());
    assert!(merge("::cue { text-shadow: none !important }").unwrap().is_empty());
    let list = merge("::cue { text-shadow: -.5em 1px, 0 0, 1px 0, 2px 0, 3px 0 !important }").unwrap();
    assert_eq!(list.len(), CueClasses::MAX_SHADOWS);
    assert_eq!(list[0].offset, [-10.0, 1.0]);
    assert!(list[0].color.is_none());
    assert!(parts.cue_classes.track_shadows(20.0).is_none());
}

#[test]
fn cue_visibility_competes_per_node_and_stays_local_to_the_track() {
    let page =
        Page::new("video::cue { visibility: hidden } ::cue(rt) { visibility: visible }", "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    assert!(video.visible && !parts.cue.as_ref().unwrap().visible);
    let document = &parts.cue_classes;
    let sheet = "::cue { visibility: visible !important }
        ::cue(rt) { visibility: collapse }";
    let local = document.with_track(&spook_css::CueClasses::from_webvtt(&[sheet.into()]));
    for (rules, visible) in [(&local, true), (document, false)] {
        let root = rules.root_style();
        assert_eq!(root.visible, Some(visible));
        let ruby = rules.apply_tag(root, "ruby", "", &[], None, None);
        assert_eq!(ruby.visible, Some(visible));
        let rt = rules.apply_tag(ruby, "rt", "", &[], None, None);
        assert_eq!(rt.visible, Some(!visible));
    }
}

#[test]
fn ruby_ink_cascades_independently_of_root_white_space_and_opacity() {
    use spook_css::text::Spaces;
    let page = Page::new(
        "video::cue { white-space: pre; opacity: .75 }
         ::cue(rt) { color: red }",
        "<video></video>",
    );
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    let sheet = "::cue { white-space: normal; opacity: .5 !important }
        ::cue(rt) { white-space: nowrap !important; opacity: 0 !important; color: lime }
        @media (max-height: 400px) { ::cue { white-space: pre-line !important } }";
    let track = spook_css::CueClasses::from_webvtt(&[sheet.into()]);
    for (height, spaces, wraps) in [(500.0, Spaces::Preserve, false), (300.0, Spaces::PreserveBreaks, true)] {
        let rules = parts.cue_classes.with_track(&track.for_viewport(Viewport::screen(800.0, height)));
        let root = rules.root_style();
        assert_eq!((root.spaces, root.wraps, root.opacity), (Some(spaces), Some(wraps), Some(0.5)));
        let rt = rules.apply_tag(Default::default(), "rt", "", &[], None, None);
        assert_eq!(rt.color, Some(Color::rgb(0, 255, 0)));
        assert_eq!((rt.opacity, rt.spaces, rt.wraps), (None, None, None));
    }
    assert_eq!(parts.cue.as_ref().unwrap().opacity, 0.75);
}

#[test]
fn embedded_cue_rules_follow_document_rules_at_equal_priority_only() {
    let page = Page::new(
        "::cue { color: red; background-color: blue !important }
         video::cue { font-weight: bold }
         ::cue(.hot) { color: red }",
        "<video></video>",
    );
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track = spook_css::CueClasses::from_webvtt(&[
        "::cue { color: blue; font-weight: normal; background-color: yellow; opacity: .5 }
         ::cue(.hot) { color: blue !important }"
            .into(),
        "::cue { color: green } ::cue(.hot) { color: lime }
         ::cue(v[voice=Jo]) { font-style: italic }
         ::cue(:future) { text-decoration: underline }"
            .into(),
    ]);
    let rules = document.with_track(&track);
    let root = rules.root_style();
    assert_eq!(root.opacity, Some(0.5));
    assert_eq!(root.color, Some(Color::rgb(0, 128, 0)));
    // None leaves the stronger computed document value intact.
    assert_eq!((root.weight, root.background), (None, None));
    let hot = rules.apply_timed(root, "", &["hot".into()], Some("Jo"), Some(false));
    assert_eq!(hot.color, Some(Color::rgb(0, 0, 255)));
    assert_eq!(hot.slant, Some(spook_css::FontStyle::Italic));
    assert_eq!(hot.underline, Some(true));
    assert_eq!(document.root_style(), Default::default());
    assert_eq!(document.resolve(&[vec!["hot".into()]]).color, Some(Color::rgb(255, 0, 0)));
}

#[test]
fn embedded_style_cascade_priority_with_multiple_blocks_and_page_layers() {
    use spook_css::CueClasses;
    for (page_rule, priority) in
        [("::cue { color: red }", ""), ("@layer { ::cue { color: red !important } }", "!important")]
    {
        let reset = "::cue { opacity: 1; background: black; font: 9px Ahem, sans-serif }";
        let css = format!("{reset} {page_rule}");
        let page = Page::new(&css, "<video></video>");
        let video = page.styles.map().get(&page.node("video")).unwrap();
        let parts = video.parts.as_ref().unwrap();
        let track = CueClasses::from_webvtt(&[
            format!("::cue {{ opacity: .5; }}\n::cue {{ color: green {priority}; }}"),
            "::cue {\n    background: green;\n}".into(),
        ]);
        let root = parts.cue_classes.with_track(&track).root_style();
        let green = Some(Color::rgb(0, 128, 0));
        assert_eq!((root.color, root.background, root.opacity), (green, green, Some(0.5)));
        assert_eq!(parts.cue.as_ref().unwrap().color, Color::rgb(255, 0, 0));
        assert!(parts.cue_line_height);
    }
}

#[test]
fn embedded_background_resets_compete_with_longhands_without_accepting_urls() {
    let background = |body: &str| {
        let sheet = format!("::cue {{ background-color: green; {body} }}");
        spook_css::CueClasses::from_webvtt(&[sheet]).root_style().background
    };
    for body in ["background: none", "background: no-repeat", "background-color: unset"] {
        assert_eq!(background(body), Some(Color::TRANSPARENT));
    }
    for body in ["background: url(remote)", "background: bogus", "background: red green"] {
        assert_eq!(background(body), Some(Color::rgb(0, 128, 0)));
    }
    assert_eq!(background("background: none !important; background-color: red"), Some(Color::TRANSPARENT));
}

#[test]
fn track_layers_reopen_page_layers_and_reverse_for_important() {
    let page = Page::new(
        "@layer first, last;
         @layer first { video::cue { color: red; background: red !important } }
         @layer last { ::cue(.hot) { color: red; background: red !important } }",
        "<video></video>",
    );
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track = spook_css::CueClasses::from_webvtt(&[
        "@layer last { ::cue { color: green; background: green !important } }
         @layer first { ::cue(.hot) { color: green; background: green !important } }"
            .into(),
    ]);
    let merged = document.with_track(&track);
    let green = Some(Color::rgb(0, 128, 0));
    let red = Some(Color::rgb(255, 0, 0));
    let root = merged.root_style();
    // The embedded important background wins before comparing page layers.
    assert_eq!((root.color, root.background), (green, green));
    let hot = merged.resolve(&[vec!["hot".into()]]);
    assert_eq!((hot.color, hot.background), (red, green));
    let same = spook_css::CueClasses::from_webvtt(&[
        "@layer last { ::cue(.hot) { color: green; background: green !important } }
         @layer first { ::cue { color: green } }"
            .into(),
    ]);
    let merged = document.with_track(&same);
    assert_eq!(merged.root_style().color, None); // video::cue is more specific.
    let hot = merged.resolve(&[vec!["hot".into()]]);
    assert_eq!((hot.color, hot.background), (green, green));
    assert_eq!(document.resolve(&[vec!["hot".into()]]).color, red);
}

#[test]
fn page_layer_statements_order_tracks_without_exposing_track_names() {
    let page = Page::new("@layer a, b;", "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track = spook_css::CueClasses::from_webvtt(&[
        "@layer b, a; @layer b { ::cue { color: green } }".into(),
        "@layer a { ::cue { color: red } }".into(),
    ]);
    assert_eq!(track.root_style().color, Some(Color::rgb(255, 0, 0)));
    assert_eq!(document.with_track(&track).root_style().color, Some(Color::rgb(0, 128, 0)));
    let local = spook_css::CueClasses::from_webvtt(&["@layer a.new { ::cue { color: red } }
         @layer a { ::cue { color: green } }
         @layer { ::cue { background: blue !important } }
         @layer { ::cue { background: red !important } }"
        .into()]);
    let root = document.with_track(&local).root_style();
    assert_eq!(root.color, Some(Color::rgb(0, 128, 0)));
    assert_eq!(root.background, Some(Color::rgb(0, 0, 255)));
    assert_eq!(document.root_style(), Default::default());
}

#[test]
fn track_layers_compare_with_unlayered_page_rules_and_remain_bounded() {
    let page = Page::new("::cue { color: red; background: red !important }", "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let document = &video.parts.as_ref().unwrap().cue_classes;
    let track = spook_css::CueClasses::from_webvtt(&[
        "@media screen { @layer local { ::cue { color: green; background: green !important } } }".into(),
    ]);
    let root = document.with_track(&track.for_viewport(VIEWPORT)).root_style();
    assert_eq!((root.color, root.background), (None, Some(Color::rgb(0, 128, 0))));
    let names = (0..32).map(|i| format!("@layer l{i};")).collect::<String>();
    let sheet = format!(
        "{names}@layer extra {{ ::cue {{ color: red }} }}
        @layer l0 {{ ::cue {{ background: url(remote); color: green }} }}"
    );
    let root = spook_css::CueClasses::from_webvtt(&[sheet]).root_style();
    assert_eq!((root.color, root.background), (Some(Color::rgb(0, 128, 0)), None));
}

#[test]
fn track_media_groups_preserve_order_scope_and_limits() {
    let sheet = "::cue { color: red }
        @media only screen and (max-height: 1000px) {
            ::cue { color: green }
            @media (min-width: 600px) { ::cue(.hot) { color: blue } }
        }
        @media (max-height: 400px) { ::cue { background: green } }
        }
        @media (max-height: 100px) { ::cue { background: red } }
        @media print { ::cue { color: blue } }
        @media (height: bogus) { ::cue { color: blue } }
        ::cue { font-weight: bold }";
    let track = spook_css::CueClasses::from_webvtt(&[sheet.into()]);
    let at = |w, h| track.for_viewport(Viewport::screen(w, h));
    let green = Some(Color::rgb(0, 128, 0));
    let red = Some(Color::rgb(255, 0, 0));
    assert_eq!(at(800.0, 500.0).root_style().color, green);
    assert_eq!(at(800.0, 500.0).root_style().background, None);
    assert_eq!(at(800.0, 400.0).root_style().background, green);
    assert_eq!(at(800.0, 100.0).root_style().background, red);
    assert_eq!(at(800.0, 1001.0).root_style().color, red);
    assert_eq!(at(800.0, 1001.0).root_style().weight, Some(700));
    let hot = |w, h| at(w, h).resolve(&[vec!["hot".into()]]).color;
    assert_eq!(hot(600.0, 500.0), Some(Color::rgb(0, 0, 255)));
    assert_eq!(hot(599.0, 500.0), None);
    assert_eq!(hot(600.0, 1001.0), None);
    for prefix in ["@media all {}".repeat(32), "@media all {".repeat(8)] {
        let css = format!("{prefix}@media screen {{ ::cue {{ color:red }} }}");
        let rules = spook_css::CueClasses::from_webvtt(&[css]);
        assert_eq!(rules.for_viewport(VIEWPORT).root_style().color, None);
    }
}

#[test]
fn embedded_cue_parser_rejects_resources_and_bounds_selectors() {
    let sheet = "@import 'foreign.css'; @font-face { font-family: test; src: url(font) }
        body { color: red } video::cue { color: red }
        @media all { @import 'more.css'; ::cue { background: url(remote) } }
        ::cue { background: url('image') blue; color: var(--page); font-weight: bold }
        ::cue(.a), ::cue(.b) { color: lime }";
    let rules = spook_css::CueClasses::from_webvtt(&[sheet.into()]).for_viewport(VIEWPORT);
    let root = rules.root_style();
    assert_eq!((root.color, root.background, root.weight), (None, None, Some(700)));
    for class in ["a", "b"] {
        assert_eq!(rules.resolve(&[vec![class.into()]]).color, Some(Color::rgb(0, 255, 0)));
    }
    let many = (0..40).map(|i| format!("::cue(.c{i}) {{ color: blue }}")).collect::<String>();
    let rules = spook_css::CueClasses::from_webvtt(&[many]);
    assert!(rules.resolve(&[vec!["c31".into()]]).color.is_some());
    assert!(rules.resolve(&[vec!["c32".into()]]).color.is_none());
    let huge = format!("::cue {{ color: red }}{}", ";".repeat(4096));
    assert_eq!(spook_css::CueClasses::from_webvtt(&[huge]), Default::default());
}

#[test]
fn timed_cue_styles_leave_the_current_phrase_alone() {
    let css = "video::cue(:PAST) { color: lime; font-weight: bold }
        video::cue(:future) { color: blue }
        video::cue(.hot) { color: red }
        video::cue(:current) { color: black !important }";
    let page = Page::new(css, "<video></video>");
    let parts = page.styles.map().get(&page.node("video")).unwrap().parts.as_ref().unwrap();
    assert!(parts.cue.is_none());
    let timed =
        |past, classes: &[String]| parts.cue_classes.apply_timed(Default::default(), "", classes, None, past);
    assert_eq!(timed(None, &[]), Default::default());
    assert_eq!(timed(Some(false), &[]).color, Some(Color::rgb(0, 0, 255)));
    assert_eq!(timed(Some(true), &[]).color, Some(Color::rgb(0, 255, 0)));
    let hot = timed(Some(true), &["hot".into()]);
    assert_eq!(hot.color, Some(Color::rgb(255, 0, 0)));
    assert_eq!(hot.weight, Some(700));
}

#[test]
fn cue_voice_matches_only_the_voice_node_and_cascades_with_its_classes_and_language() {
    let css = r#"video.live::cue(v[voice = "Jo Lee"]) { color: blue; font-weight: bold }
        video.live::cue(.lead) { color: red; font-style: italic }
        video.live::cue(:lang(en)) { color: lime; text-decoration: underline }
        video::cue(v[voice=HOST i]) { background-color: yellow }
        video::cue(v[voice^="Jo"]) { color: black !important }"#;
    let page = Page::new(css, "<video class=live></video>");
    let parts = page.styles.map().get(&page.node("video")).unwrap().parts.as_ref().unwrap();
    assert!(parts.cue.is_none());
    let rules = &parts.cue_classes;
    let apply = |voice| rules.apply_node(Default::default(), "en", &["lead".into()], voice);
    let jo = apply(Some("Jo Lee"));
    assert_eq!(jo.color, Some(Color::rgb(0, 0, 255)));
    assert_eq!(jo.weight, Some(700));
    assert_eq!(jo.slant, Some(spook_css::FontStyle::Italic));
    assert_eq!(jo.underline, Some(true));
    assert_eq!(apply(Some("jo lee")), apply(None));
    assert_eq!(apply(Some("Host")).background, Some(Color::rgb(255, 255, 0)));
    let child = rules.apply_node(jo, "fr", &["lead".into()], None);
    assert_eq!(child.color, Some(Color::rgb(255, 0, 0)));
    assert_eq!(child.weight, jo.weight);
    let other = Page::new(css, "<video></video>");
    let video = other.styles.map().get(&other.node("video")).unwrap();
    let rules = &video.parts.as_ref().unwrap().cue_classes;
    assert_eq!(rules.apply_node(Default::default(), "", &[], Some("Jo Lee")), Default::default());
}

#[test]
fn voice_selectors_share_the_scoped_cue_budget_and_reject_long_names() {
    let long = "X".repeat(256);
    let mut css = format!("::cue(v[voice='{long}']) {{ color: red }}");
    for i in 0..20 {
        css.push_str(&format!("::cue(v[voice=v{i}]) {{ color: blue }} ::cue(.c{i}) {{ color: lime }}"));
    }
    let page = Page::new(&css, "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    assert!(parts.cue.is_none());
    let rules = &parts.cue_classes;
    let voice = |name: &str| rules.apply_node(Default::default(), "", &[], Some(name)).color;
    assert_eq!(voice(&long), None);
    let mut count = 0;
    for i in 0..20 {
        count += usize::from(voice(&format!("v{i}")).is_some());
        count += usize::from(rules.apply(Default::default(), "", &[format!("c{i}")]).color.is_some());
    }
    assert_eq!(count, 32);
}

#[test]
fn cue_language_ranges_match_the_cue_and_cascade_with_classes() {
    let css = "video::cue(:lang(EN)) { color: lime; font-weight: bold }
        video::cue(:lang('en-GB', fr)) { color: blue }
        video::cue(.hot) { color: red }
        ::cue(:lang(de)) { font-style: italic }
        ::cue(:lang(en, fr, de, it, es, pt, nl, ja, ko)) { color: black !important }";
    let page = Page::new(css, "<video lang=de></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    assert!(parts.cue.is_none());
    let apply = |lang| parts.cue_classes.apply(Default::default(), lang, &[]);
    assert_eq!(apply("en-us").color, Some(Color::rgb(0, 255, 0)));
    assert_eq!(apply("en-gb").color, Some(Color::rgb(0, 0, 255)));
    assert_eq!(apply("fr-ca").color, apply("en-gb").color);
    assert_eq!(apply("eng").color, None);
    assert_eq!(apply("").slant, None);
    let hot = parts.cue_classes.apply(Default::default(), "en-gb", &["hot".into()]);
    assert_eq!(hot.color, Some(Color::rgb(255, 0, 0)));
    assert_eq!(hot.weight, Some(700));
}

#[test]
fn cue_classes_cascade_per_property_within_the_selected_video() {
    let css = "video.live::cue(.Hero) { color: lime; font-weight: bold }
        video::cue(.quiet) { color: red; font-style: italic; text-decoration: underline }
        ::cue(.Hero) { color: blue; background: yellow }
        video::cue(.hero) { color: black !important }";
    let page = Page::new(css, "<video class=live></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    assert!(parts.cue.is_none());
    let classes = &parts.cue_classes;
    let combined = classes.resolve(&[vec!["Hero".into(), "quiet".into()]]);
    assert_eq!(combined.color, Some(Color::rgb(0, 255, 0)));
    assert_eq!(combined.background, Some(Color::rgb(255, 255, 0)));
    assert_eq!(combined.weight, Some(700));
    assert_eq!(combined.slant, Some(spook_css::FontStyle::Italic));
    assert_eq!(combined.underline, Some(true));
    assert_eq!(combined, classes.resolve(&[vec!["quiet".into(), "Hero".into()]]));
    let child = classes.resolve(&[vec!["Hero".into()], vec!["quiet".into()]]);
    assert_eq!(child.color, Some(Color::rgb(255, 0, 0)));
    assert_eq!(child.weight, Some(700));
    assert_eq!(classes.resolve(&[vec!["HERO".into()]]), Default::default());
    let other = Page::new(css, "<video></video>");
    let video = other.styles.map().get(&other.node("video")).unwrap();
    let hero = video.parts.as_ref().unwrap().cue_classes.resolve(&[vec!["Hero".into()]]);
    assert_eq!(hero.color, Some(Color::rgb(0, 0, 255)));
    assert_eq!(hero.weight, None);
}

#[test]
fn bounded_cue_class_rules_do_not_spill_into_the_base_style() {
    let css: String = (0..40).map(|i| format!("::cue(.c{i}) {{ color: red }}")).collect();
    let page = Page::new(&css, "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    let matches = (0..40).filter(|i| parts.cue_classes.resolve(&[vec![format!("c{i}")]]).color.is_some());
    assert_eq!(matches.count(), 32);
    assert!(parts.cue.is_none());
}

#[test]
fn cue_typography_uses_its_own_defaults_and_decoration() {
    use spook_css::FontStyle;
    use spook_css::decoration::{LineStyle, Thickness};

    let css = "video { font-weight: bold; font-style: italic; text-decoration: underline }
        ::cue { color: lime }";
    let page = Page::new(css, "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let cue = video.parts.as_ref().unwrap().cue.as_ref().unwrap();
    assert_eq!((cue.font_weight, cue.font_style), (400.0, FontStyle::Normal));
    assert!(cue.own_decoration().is_none());

    let css = "video::cue { font-weight: 800; font-style: italic;
        text-decoration: overline line-through double red 2px }
        ::cue { font-weight: normal; text-decoration-color: blue }";
    let page = Page::new(css, "<video></video>");
    let video = page.styles.map().get(&page.node("video")).unwrap();
    let parts = video.parts.as_ref().unwrap();
    assert!(!parts.cue_sized);
    let cue = parts.cue.as_ref().unwrap();
    assert_eq!((cue.font_weight, cue.font_style), (800.0, FontStyle::Italic));
    let d = cue.own_decoration().unwrap();
    assert!(d.lines.over && d.lines.through && !d.lines.under);
    assert_eq!(d.style, LineStyle::Double);
    assert_eq!(d.color, Some(Color::rgb(255, 0, 0)));
    assert!(matches!(&d.thickness, Thickness::Length(length) if length.resolve(12.0) == 2.0));
}

#[test]
fn cue_colors_distinguish_missing_transparent_and_current_color() {
    let colors = |rules: &str| {
        let page = Page::new(rules, "<video></video>");
        let video = page.styles.map().get(&page.node("video")).unwrap();
        let parts = video.parts.as_ref().unwrap();
        let cue = parts.cue.as_ref().unwrap();
        (cue.color, cue.background_color, parts.cue_sized)
    };
    let dark = Color { r: 0, g: 0, b: 0, a: 204 };
    let clear = Color::TRANSPARENT;
    assert_eq!(colors("video { color: red } ::cue { font-size: 30px }"), (Color::WHITE, dark, true));
    assert_eq!(colors("video::cue { background: transparent }"), (Color::WHITE, clear, false));
    assert_eq!(colors("video::cue { color: transparent }"), (clear, dark, false));
    let css = "video::cue { color: #12345680; background-color: currentColor } ::cue { color: red }";
    let tint = Color { r: 18, g: 52, b: 86, a: 128 };
    assert_eq!(colors(css), (tint, tint, false));
}

#[test]
fn cue_font_size_cascades_only_on_video() {
    let css = "video::cue { font-size: 37px } ::cue { font-size: 20px }";
    let page = Page::new(css, "<video></video><p>");
    let size = |tag| {
        let style = page.styles.map().get(&page.node(tag))?;
        Some(style.parts.as_ref()?.cue.as_ref()?.font_size)
    };
    assert_eq!(size("video"), Some(37.0));
    assert_eq!(size("p"), None);
}

#[test]
fn halves_between_values_go_up() {
    let css = "@keyframes a { from { z-index: -2; order: -2; color: black } to { z-index: 1; order: 1; color: orange } }";
    let mut page = Page::new(css, "<p>");
    page.animate("p", 0.5);
    assert_eq!(page.text("p", "z-index"), "0");
    page.animate("p", 1.0 / 6.0);
    assert_eq!([page.text("p", "z-index"), page.text("p", "order")], ["-1", "-1"]);
    // Scripts set curves with six digits, which must not decide it.
    let easing = Easing::from_css("cubic-bezier(0, 0.233333, 1, 0.233333)").unwrap();
    assert_eq!(easing.ease(0.5, false), 0.3);
    page.animate("p", 0.3);
    assert_eq!(page.text("p", "color"), "rgb(77, 50, 0)");
}

#[test]
fn transitions_are_stronger_than_important_declarations() {
    let mut page = Page::new("p { opacity: 1 !important } p::before { content: 'a'; left: 10px }", "<p>");
    let node = page.node("p");
    let style = page.styles.map().get(&node).unwrap().clone();
    let mut from = (*style).clone();
    from.opacity = 0.0;
    let [opacity] = longhands("opacity").unwrap()[..] else { panic!() };
    let own = vec![Effect::Transition { property: opacity, from: from.into(), to: style, at: 0.25 }];
    page.styles.set_effects(node, Effects { own, parts: Vec::new() });
    page.update();
    assert_eq!(page.text("p", "opacity"), "0.25");
    let style = page.styles.map().get(&node).unwrap().clone();
    let before = style.parts.as_ref().unwrap().get(PseudoElement::Before).unwrap().clone();
    let [left] = longhands("left").unwrap()[..] else { panic!() };
    let effect = Effect::Transition { property: left, from: Rc::default(), to: before, at: 1.0 };
    let parts = vec![(PseudoElement::Before, vec![effect])];
    page.styles.set_effects(node, Effects { own: Vec::new(), parts });
    page.update();
    assert_eq!(page.text("p", "opacity"), "1");
}

#[test]
fn only_elements_that_move_are_reported() {
    let css = ".a { opacity: 0 } p { transition: opacity 1s } i { opacity: 0.5 }";
    let mut page = Page::new(css, "<p></p><i></i>");
    let node = page.node("p");
    for name in ["p", "i"] {
        let node = page.node(name);
        page.document.element_mut(node).unwrap().attributes.push(Attribute::new("class", "a"));
    }
    let changes = page.update();
    let [moving] = &changes.moving[..] else { panic!("{:?}", changes.moving) };
    assert_eq!(moving.node, node);
    assert_eq!((moving.before.as_ref().unwrap().opacity, moving.after.opacity), (1.0, 0.0));
}

#[test]
fn motion_is_written_out() {
    let is =
        |name: &str, from: &str, to: &str| assert_eq!(value_text(name, from).as_deref(), Some(to), "{from}");
    is("animation", "1s", "1s");
    is("animation", "none", "none");
    is(
        "animation",
        "anim paused both reverse 4 1s -3s cubic-bezier(0, -2, 1, 3)",
        "1s cubic-bezier(0, -2, 1, 3) -3s 4 reverse both paused anim",
    );
    is("animation", "a, 2s infinite b", "a, 2s infinite b");
    // Nothing in quotes is a keyword.
    for name in ["none", "NoNe", "INITIAL", "revert-layer", "Default"] {
        is("animation-name", &format!("\"{name}\""), &format!("\"{name}\""));
    }
    is("animation-name", "\"ease\", a", "ease, a");
    // The first word is no name if it means something else.
    is("animation", "ease ease", "ease ease");
    is("animation", "ease linear", "ease linear");
    is("animation", "none forwards", "none forwards");
    is("animation", "normal reverse 1s", "1s normal reverse");
    is("animation", "running running, paused", "running running, paused");
    is("animation", "1s \"infinite\"", "1s 1 infinite");
    is("animation", "auto 1s", "0s 1s");
    is("transition", "1s -3s, cubic-bezier(0, -2, 1, 3) top", "1s -3s, top cubic-bezier(0, -2, 1, 3)");
    is("transition", "opacity 0s 1s", "opacity 0s 1s");
    is("transition", "all 1s", "1s");
    is("transition", "none", "none");
    is("transition-property", "ALL, INVALID, --Own", "all, INVALID, --Own");
    is("transition-duration", "500ms", "500ms");
    is("animation-timing-function", "steps(2, end), ease-in", "steps(2), ease-in");
    for (name, value) in [
        ("animation", "1s 2s 3s"),
        ("transition", "none, top"),
        ("transition-duration", "-1s"),
        ("animation-name", "initial, a"),
    ] {
        assert_eq!(value_text(name, value), None);
    }
    let page = Page::new(
        "p { transition: top 500ms; animation-composition: add; animation: 1s a } i { transition: inherit }",
        "<p><i>",
    );
    // The shorthand leaves this alone.
    assert_eq!(page.text("p", "animation-composition"), "add");
    assert_eq!(page.text("p", "transition-duration"), "0.5s");
    assert_eq!(page.text("i", "transition"), "top 0.5s");
    assert_eq!(page.text("p", "animation"), "1s a");
    assert_eq!(page.text("i", "animation"), "none");
}

#[test]
fn timelines_are_written_out() {
    let is =
        |name: &str, from: &str, to: &str| assert_eq!(value_text(name, from).as_deref(), Some(to), "{from}");
    is("animation-timeline", "AUTO, none, --Own", "auto, none, --Own");
    is("animation-timeline", "scroll(block nearest)", "scroll()");
    is("animation-timeline", "scroll(y root)", "scroll(root y)");
    is("animation-timeline", "scroll(inline self)", "scroll(self inline)");
    is("animation-timeline", "view(1px 2px y)", "view(y 1px 2px)");
    is("animation-timeline", "view(auto auto)", "view()");
    is("animation-timeline", "view(3px 3px)", "view(3px)");
    is("scroll-timeline-axis", "block, X", "block, x");
    is("scroll-timeline", "--a block, --b x", "--a, --b x");
    is("view-timeline", "--a inline 1px auto", "--a inline 1px auto");
    is("view-timeline-inset", "auto auto, 1px 2px", "auto, 1px 2px");
    is("timeline-scope", "--a, --B", "--a, --B");
    is("timeline-scope", "all", "all");
    is("animation-range", "normal normal", "normal");
    is("animation-range", "entry 0% entry 100%", "entry");
    is("animation-range", "entry 10% exit 20px", "entry 10% exit 20px");
    is("animation-range", "0% 100%", "0%");
    is("animation-range-start", "cover 0%", "cover");
    is("animation-range-end", "cover 100%", "cover");
    is("animation-range-end", "cover 0%", "cover 0%");
    for (name, value) in [
        ("animation-timeline", "own"),
        ("animation-timeline", "scroll(root root)"),
        ("animation-timeline", "scroll(1px)"),
        ("animation-timeline", "view(x y)"),
        ("animation-timeline", "view(1px 2px 3px)"),
        ("animation", "1s a scroll()"),
        ("scroll-timeline-name", "auto"),
        ("scroll-timeline", "x --a"),
        ("timeline-scope", "all, --a"),
        ("timeline-scope", "none, --a"),
        ("animation-range", "normal entry 1% 2% 3%"),
        ("animation-range-start", "entry exit"),
        ("view-timeline-inset", "1px 2px 3px"),
    ] {
        assert_eq!(value_text(name, value), None, "{name}: {value}");
    }
}

#[test]
fn timelines_are_computed() {
    let page = Page::new(
        "p { font-size: 10px; view-timeline: --a x 2em 10%; animation: 1s a;
             animation-timeline: view(1em); animation-range: entry 3em exit calc(10% + 1em) }
         i { animation-timeline: scroll(); animation: 1s a; scroll-timeline-name: --a, --b }
         b { zoom: 2; animation-range-start: 5px; view-timeline-inset: 3px }",
        "<p></p><i></i><b></b>",
    );
    assert_eq!(page.text("p", "view-timeline"), "--a x 20px 10%");
    assert_eq!(page.text("p", "animation-timeline"), "view(10px)");
    assert_eq!(page.text("p", "animation-range-start"), "entry 30px");
    assert_eq!(page.text("p", "animation-range-end"), "exit calc(10% + 10px)");
    // There is no way to say this in one.
    assert_eq!(page.text("p", "animation"), "");
    // The shorthand goes back to the time of the document.
    assert_eq!(page.text("i", "animation-timeline"), "auto");
    assert_eq!(page.text("i", "scroll-timeline"), "");
    // None of these are inherited.
    assert_eq!(page.text("body", "view-timeline-name"), "none");
    let node = page.node("b");
    let style = page.styles.map().get(&node).unwrap().without_zoom();
    assert_eq!(style.value_text("animation-range-start").unwrap(), "5px");
    assert_eq!(style.value_text("view-timeline-inset").unwrap(), "3px");
    assert_eq!(page.text("b", "view-timeline-inset"), "6px");
}
