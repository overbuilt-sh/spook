use spook_css::svg::SvgProperty;
use spook_css::*;
use spook_dom::{Document, NodeId};
use std::rc::Rc;

const VIEWPORT: Viewport = Viewport::screen(800.0, 600.0);

fn find(doc: &Document, id: &str) -> NodeId {
    doc.descendants(doc.root())
        .find(|n| doc.element(*n).is_some_and(|e| e.attr("id") == Some(id)))
        .expect("no element with that id")
}

/// Styles `html` with `css` and returns the style of `#t`.
fn style_of(css: &str, html: &str) -> Rc<ComputedStyle> {
    style_in(css, html, VIEWPORT)
}

fn style_in(css: &str, html: &str, viewport: Viewport) -> Rc<ComputedStyle> {
    let doc = spook_html::parse(html);
    StyleEngine::new([parse_stylesheet(css).into()])
        .style(&doc, (doc.root(), None), viewport, &|font, _| font.size / 2.0)[&find(&doc, "t")]
        .clone()
}

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);

#[test]
fn selectors_know_the_namespaces_of_their_sheet() {
    const HTML: &str = "http://www.w3.org/1999/xhtml";
    const SVG: &str = "http://www.w3.org/2000/svg";
    let is_red = |rules: &str, selector: &str| {
        let css = format!("{rules} {selector} {{ color: red }}");
        style_of(&css, "<div class=o><svg><a id=t class=c xlink:href=x></a></svg></div>").color == RED
    };
    let named = format!(
        "@namespace h '{HTML}'; @NAMESPACE s url({SVG}); @namespace x url('http://www.w3.org/1999/xlink');"
    );
    for selector in
        ["s|a", "s|*", "h|div s|a", "a", ".c", "[x|href]", "[x|href=x]", ":not(h|a)#t", "[*|href]"]
    {
        assert!(is_red(&named, selector), "{selector}");
    }
    for selector in ["h|a", "|a", "S|a", "n|a", "a, n|a", "[s|href]", "[href]", "s|div a"] {
        assert!(!is_red(&named, selector), "{selector}");
    }
    let html = format!("@namespace '{HTML}'; @namespace s '{SVG}';");
    // The default is also for what has no type, but for alternatives.
    for selector in ["*|a", "s|a", "*|*.c", ".o s|a", "*|*:is(.c)", "*|*:not(a)", "*|*:where(.o .c)"] {
        assert!(is_red(&html, selector), "{selector}");
    }
    for selector in ["a", ".c", "#t", "*|*:is(a)", "*|*:is(*.c)", ":is(.c)", "svg .c"] {
        assert!(!is_red(&html, selector), "{selector}");
    }
    // Other rules come after them, but what is not valid is no rule.
    let with = |before: &str| is_red(&format!("{before} @namespace s '{SVG}';"), "s|a");
    for before in ["@import 'x';", "@layer a;", "@nothing {}", "s|a {}", "@namespace s 'x';"] {
        assert!(with(before), "{before}");
    }
    for before in ["p {}", "@media print {}", "@supports (color: red) {}", "@media print {"] {
        assert!(!with(before), "{before}");
    }
    let asks = |selector: &str| is_red(&format!("{named} @supports selector({selector}) {{"), "a");
    assert!(asks("s|a") && !asks("n|a"));
}

#[test]
fn angles_retain_their_dimension_in_calculated_values() {
    for invalid in [
        "abs(0deg)",
        "calc(2 * 1turn)",
        "min(3rad, 20)",
        "calc(90deg + 10)",
        "round(20deg, 2deg)",
        "sqrt(100grad)",
    ] {
        assert_eq!(value_text("font-weight", invalid), None, "{invalid}");
    }
    let style = style_of(
        "#t { font-weight: calc(100 * sibling-index() + 200 * sin(90deg));
              color: hsl(calc(0.5turn - 60deg) 100% 50%);
              transform: rotate(calc(2 * abs(-45deg))) }",
        "<div></div><div id=t></div>",
    );
    assert_eq!(style.value_text("font-weight").as_deref(), Some("400"));
    assert_eq!(style.color, Color::rgb(0, 255, 0));
    assert_eq!(style.transform, style_of("#t { transform: rotate(90deg) }", "<div id=t>").transform);
    assert!(value_text("background-image", "linear-gradient(max(1rad, 90deg), red, blue)").is_some());
}

#[test]
fn angle_factors_cancel_across_products_and_quotients() {
    let html = "<div id=t></div>";
    for (expression, pixels) in [
        ("3px * 60deg / 30deg", 6.0),
        ("0.5turn * 4px / 100grad", 8.0),
        ("6px / 2rad * 3rad", 9.0),
        ("calc(2px * 3rad + 4px * 2rad) / 2rad", 7.0),
        ("12px / (4rad * 3rad) * 2rad * 2rad", 4.0),
        ("max(3px * 2rad, 4px * 1rad) / 2rad", 3.0),
        ("round(5px * 3rad, 2px * 2rad) / 2rad", 8.0),
    ] {
        let style = style_of(&format!("#t {{ line-height: calc({expression}) }}"), html);
        assert_eq!(style.line_height, LineHeight::Px(pixels), "{expression}");
    }

    let style = style_of(
        "#t { font-size: 10px; width: calc((50% - 1em) * (1 / 2rad) * 3rad);
              font-weight: calc(100 * (4rad * 3rad) / (2rad * 1rad));
              opacity: calc(25% * 1turn / 200grad);
              transform: rotate(calc(2rad * 3rad / 4rad)) }",
        html,
    );
    assert_eq!(style.width.resolve(100.0), Some(60.0));
    assert_eq!(style.width.resolve(200.0), Some(135.0));
    assert_eq!(style.font_weight, 600.0);
    assert_eq!(style.opacity, 0.5);
    assert_eq!(style.transform, style_of("#t { transform: rotate(1.5rad) }", html).transform);
}

#[test]
fn angle_products_reject_incompatible_sums_and_results() {
    for (property, invalid) in [
        ("line-height", "calc(0px * 1deg)"),
        ("line-height", "calc(10px / 2grad)"),
        ("line-height", "calc(1px * 2deg / 3s)"),
        ("width", "calc(1px * 2foo / 1foo)"),
        ("width", "calc(1px * 2rad * 3px / 1rad)"),
        ("width", "calc((3px * 2rad + 4px) / 2rad)"),
        ("width", "calc(min(3px * 2rad, 4px) / 2rad)"),
        ("width", "calc(round(5px * 3rad, 2px) / 2rad)"),
        ("margin-left", "calc(3px * 2deg)auto"),
        ("font-weight", "calc(100 * 2deg * 1rad / 1turn)"),
        ("font-weight", "calc(100 / 1turn)"),
        ("font-weight", "calc(100 * sin(2rad * 3rad))"),
        ("opacity", "calc(50% * 0deg)"),
        ("transform", "rotate(calc(90deg / 1deg))"),
    ] {
        assert_eq!(value_text(property, invalid), None, "{property}: {invalid}");
    }
}

#[test]
fn percentages_in_math_require_a_percentage_basis() {
    for value in [
        "25%",
        "abs(-25%)",
        "calc(3px + 0%)",
        "max(3px, 25% * 2rad / 1rad)",
        "calc(6px * sign(25%))",
        "calc(6px * sign(abs(-25%)))",
    ] {
        for property in ["tab-size", "-moz-tab-size", "scroll-margin-top"] {
            assert_eq!(value_text(property, value), None, "{property}: {value}");
        }
        for property in ["width", "line-height", "scroll-padding-top"] {
            assert!(value_text(property, value).is_some(), "{property}: {value}");
        }
    }

    // After substitution the invalid tab size inherits, while width keeps
    // the percentage until its basis is known.
    let style = style_of(
        "section { tab-size: 5 }
         #t { --part: 25%; tab-size: 7; tab-size: calc(6px * sign(var(--part)));
              width: abs(var(--part)); line-height: calc(6px * sign(var(--part))) }",
        "<section><div id=t></div></section>",
    );
    assert_eq!(style.text.tab_size, text::TabSize::Spaces(5.0));
    assert_eq!(style.width.resolve(200.0), Some(50.0));
    assert_eq!(style.line_height, LineHeight::Px(6.0));
}

#[test]
fn tab_size_accepts_calculated_lengths_and_space_counts() {
    use spook_css::text::TabSize::{Px, Spaces};

    for (value, expected) in [
        ("abs(-2.5)", Spaces(2.5)),
        ("abs(-1.5em)", Px(15.0)),
        ("calc(3px * 60deg / 30deg)", Px(6.0)),
        ("calc(4px * sign(1em - 8px))", Px(4.0)),
        ("calc(-2em)", Px(0.0)),
        ("-2em", Spaces(7.0)),
        ("abs(-25%)", Spaces(7.0)),
        ("calc(4px * sign(25%))", Spaces(7.0)),
    ] {
        let css = format!("#t {{ font-size: 10px; tab-size: 7; tab-size: {value} }}");
        assert_eq!(style_of(&css, "<div id=t>").text.tab_size, expected, "{value}");
    }
}

#[test]
fn positions_alone_do_not_transform_a_box() {
    let html = "<div id=t></div>";
    let initial = style_of("", html);
    let positioned = style_of(
        "#t { offset-anchor: top; offset-position: 2em 50%; offset-distance: -10px;
              perspective-origin: left bottom }",
        html,
    );
    assert_eq!(positioned.value_text("offset-position").as_deref(), Some("32px 50%"));
    assert!(initial.takes_same_room(&positioned));
    assert!(!positioned.is_transformed());
    assert!(!positioned.contains_absolute());
    assert!(!positioned.contains_fixed());
    assert_eq!(positioned.perspective_origin([120.0, 40.0]), [0.0, 40.0]);
}

#[test]
fn paths_transform_a_box() {
    let html = "<div id=t></div>";
    let still = style_of("#t { offset-path: path('M 0 0 H 9') }", html);
    let moved = style_of("#t { offset-path: path('M 0 0 H 9'); offset-distance: 10% }", html);
    let other = style_of("#t { offset-path: url(#a) }", html);
    let none = style_of("#t { offset-distance: 10% }", html);
    assert!(still.is_transformed() && still.contains_fixed() && still.is_stacking_context());
    assert!(!none.is_transformed());
    assert!(!still.takes_same_room(&moved) && !still.is_as_turned(&moved));
    assert_eq!(still.turned_parts(&moved), Some(vec![None]));
    assert!(still.turned_parts(&other).is_none() && none.turned_parts(&still).is_none());
    assert_eq!(still.value_text("transform").as_deref(), Some("none"));
}

#[test]
fn offset_sets_all_of_a_path() {
    let is = |css: &str, expected: Option<&str>| {
        assert_eq!(value_text("offset", css).as_deref(), expected, "{css}");
    };
    is("100px none auto 90deg", Some("100px center none auto 90deg"));
    is("none calc(20% + 10px) auto", Some("none calc(20% + 10px)"));
    is("path('m 20 0 h 100') -7rad 8px / auto", Some("path(\"m 20 0 h 100\") 8px -7rad"));
    is("ray(farthest-corner 90deg) 1%", Some("ray(90deg farthest-corner) 1%"));
    is("center top circle(3px) content-box / left", Some("center top circle(3px) content-box / left center"));
    is("auto", Some("auto"));
    is("none", Some("none"));
    for wrong in ["100px 0deg", "none /", "/ left", "none 1px 2px", "ray(0)", "ray(sides)", "ray(1deg 2deg)"]
    {
        is(wrong, None);
    }
    let css = "#t { offset: left bottom ray(0rad closest-corner) 10px reverse 30deg / right bottom }";
    let style = style_of(css, "<div id=t></div>");
    for (name, value) in [
        ("offset-position", "0% 100%"),
        ("offset-path", "ray(0deg closest-corner)"),
        ("offset-distance", "10px"),
        ("offset-rotate", "auto 210deg"),
        ("offset-anchor", "100% 100%"),
    ] {
        assert_eq!(style.value_text(name).as_deref(), Some(value));
    }
}

#[test]
fn text_matches_the_side_of_its_parent_if_there_is_one() {
    let css = "html, div { text-align: match-parent } html { direction: rtl }";
    let side = |html: &str| style_of(css, html).value_text("text-align").unwrap();
    assert_eq!(side("<html id=t>"), "start");
    assert_eq!(side("<div id=t></div>"), "right");
    assert_eq!(side("<body dir=ltr style='text-align: end'><div id=t></div>"), "right");
}

#[test]
fn only_shapes_with_an_inside_say_how_to_fill_it() {
    for path in ["path(nonzero, 'M 0 0 H 9')", "path( evenodd, 'M 0 0 H 9')"] {
        assert_eq!(value_text("offset-path", path), None, "{path}");
        assert!(value_text("clip-path", path).is_some(), "{path}");
    }
    assert!(value_text("offset-path", "path( 'M 0 0 H 9')").is_some());
}

#[test]
fn scroll_markers_have_a_side_and_a_mode_in_any_order() {
    for text in ["none", "before", "after links", "before tabs"] {
        assert_eq!(value_text("scroll-marker-group", text).as_deref(), Some(text));
    }
    // <https://drafts.csswg.org/css-overflow-5/#scroll-marker-group-property>
    for (text, right) in [("links after", "after links"), ("tabs before", "before tabs"), ("tabs", "tabs")] {
        assert_eq!(value_text("scroll-marker-group", text).as_deref(), Some(right));
    }
    for wrong in ["after before", "after links tabs", "links after tabs", "after, tabs"] {
        assert_eq!(value_text("scroll-marker-group", wrong), None, "{wrong}");
    }
}

#[test]
fn explicit_and_animated_initial_positions_compare_equal() {
    let style = |css: &str| style_of(&format!("#t {{ {css} }}"), "<div id=t></div>");
    let initial = style("");
    let explicit =
        style("offset-anchor: auto; offset-position: normal; offset-distance: 0; perspective-origin: center");
    let from = style("offset-distance: -10px; perspective-origin: top left");
    let to = style("offset-distance: 10px; perspective-origin: bottom right");
    let mut middle = (*from).clone();
    for name in ["offset-distance", "perspective-origin"] {
        let property = longhands(name).unwrap()[0];
        assert!(explicit.agrees(&initial, property));
        assert!(initial.agrees(&explicit, property));
        middle.mix(property, &from, &to, mix::How::Between(0.5));
    }
    assert!(middle.agrees(&initial, Longhand::PerspectiveOrigin));
    assert!(middle.agrees(&initial, Longhand::OffsetDistance));
    let mut reset = (*to).clone();
    reset.copy(Longhand::PerspectiveOrigin, &initial);
    assert_eq!(reset.value_text("offset-distance").as_deref(), Some("10px"));
    reset.copy(Longhand::OffsetDistance, &initial);
    assert!(reset.agrees(&initial, Longhand::OffsetDistance));
}

#[test]
fn math_is_written_back_in_few_terms() {
    let is = |name: &str, value: &str, right: &str| {
        assert_eq!(value_text(name, value).as_deref(), Some(right), "{name}: {value}");
    };
    is("opacity", "min(.1, .2)", "calc(0.1)");
    is("opacity", "calc(1 * NaN)", "calc(NaN)");
    is("transform", "rotate(acos(0.5))", "rotate(calc(60deg))");
    is("width", "min(180px, calc(80vw - 24px))", "min(180px, -24px + 80vw)");
    is("margin-top", "clamp(1em, 2px, none)", "max(1em, 2px)");
}

#[test]
fn transforms_and_scroll_padding_are_computed() {
    let style = style_of(
        "p { font-size: 40px; rotate: 0 -2 0 400grad; scale: calc(200%) calc(300% * sign(1em - 1px)); scroll-padding-top: calc(10px - 0.5em) }",
        "<p id=t>",
    );
    assert_eq!(style.value_text("rotate").as_deref(), Some("y -360deg"));
    assert_eq!(style.value_text("scale").as_deref(), Some("2 3"));
    assert_eq!(style.value_text("scroll-padding-top").as_deref(), Some("0px"));
}

#[test]
fn radii_of_a_side_go_to_its_corners() {
    let css = "p { border-bottom-radius: 1px 2px / 3px }
               i { direction: rtl; border-block-start-radius: 1px 2px / 3px }";
    let style = style_of(css, "<p id=t>");
    assert_eq!(style.value_text("border-radius").as_deref(), Some("0px 0px 3px 1px / 0px 0px 3px 2px"));
    assert_eq!(style.value_text("border-bottom-radius").as_deref(), Some("1px 2px / 3px"));
    assert_eq!(style.value_text("border-right-radius").as_deref(), Some("0px / 3px"));
    let style = style_of(css, "<i id=t>");
    assert_eq!(style.value_text("border-top-right-radius").as_deref(), Some("1px 2px"));
    assert_eq!(style.value_text("border-top-left-radius").as_deref(), Some("3px"));
    assert_eq!(style.value_text("border-block-start-radius").as_deref(), Some("1px 2px / 3px"));
}

#[test]
fn computed_colors_keep_their_space() {
    for (value, right) in [
        ("lab(50% 50% -20% / 50%)", "lab(50 62.5 -25 / 0.5)"),
        ("lch(10 20 -700deg)", "lch(10 20 20)"),
        ("color(xyz 20% none 10)", "color(xyz-d65 0.2 none 10)"),
        ("rgb(20% none none / none)", "color(srgb 0.2 none none / none)"),
        ("hsl(120 80 none)", "hsl(120 80% none)"),
        ("hsl(calc(infinity) 100% 50%)", "rgb(255, 0, 0)"),
        ("rgb(1 2 3 / 0.5)", "rgba(1, 2, 3, 0.5)"),
        ("color-mix(in srgb, black, white)", "color(srgb 0.5 0.5 0.5)"),
        ("alpha(from rgba(255, 0, 0, 0.8) / calc(alpha + 0.1))", "color(srgb 1 0 0 / 0.9)"),
        ("alpha(from lab(50 20 -30) / none)", "lab(50 20 -30 / none)"),
        ("color(srgb calc(0.5 + sign(1em - 10px) * 0.1) 0 0)", "color(srgb 0.6 0 0)"),
    ] {
        let css =
            format!("div {{ color: {value} }} #t {{ background: currentcolor; border-color: {value} }}");
        let style = style_of(&css, "<div><p id=t></p></div>");
        for name in ["color", "background-color", "border-top-color"] {
            assert_eq!(style.value_text(name).as_deref(), Some(right), "{name}: {value}");
        }
    }
    // Colors that are brighter than sRGB stay so.
    let color = "hsl(from color(srgb 1.6 0.8 1.4) h s l)";
    let style = style_of(&format!("#t {{ color: {color} }}"), "<p id=t>");
    assert_eq!(style.value_text("color").as_deref(), Some("color(srgb 1.6 0.8 1.4)"));
    assert_eq!(Color::from_css("lab(none 50 50)"), Color::from_css("lab(0 50 50)"));
    // Without another alpha there is no point in this.
    assert!(Color::from_css("alpha(from red / 1)").is_some());
    for wrong in ["alpha(from red)", "alpha(from red /)", "alpha(from alpha(from red) / 0.5)"] {
        assert_eq!(Color::from_css(wrong), None, "{wrong}");
    }
}

#[test]
fn colors_in_newer_spaces_mix_in_oklab() {
    let between = |ends: [&str; 2], how: mix::How| {
        let [from, to] = ends.map(|value| {
            let shadow = format!("box-shadow: 1px 1px {value}; fill: {value}; border-color: {value}");
            style_of(&format!("#t {{ color: {value}; background-color: {value}; {shadow} }}"), "<p id=t>")
        });
        let mut texts = [
            (Longhand::Color, "color"),
            (Longhand::BackgroundColor, "background-color"),
            (Longhand::BorderColor(0), "border-top-color"),
            (Longhand::Svg(SvgProperty::Fill), "fill"),
            (Longhand::BoxShadow, "box-shadow"),
        ]
        .map(|(property, name)| {
            let mut style = (*from).clone();
            assert_eq!(style.mix(property, &from, &to, how), Mixed::Smooth, "{name}: {ends:?}");
            style.value_text(name).unwrap().replace(" 1px 1px 0px 0px", "")
        });
        if matches!(how, Add) {
            // Shadows come after those that are there:
            // <https://drafts.csswg.org/css-backgrounds/#box-shadow>
            assert_eq!(texts[4], "color(srgb 0 0 0 / 0.5), rgba(255, 255, 255, 0.25)");
            texts[4] = texts[0].clone();
        }
        assert!(texts.iter().all(|text| *text == texts[0]), "{ends:?}: {texts:?}");
        texts[0].clone()
    };
    use mix::How::{Add, Between};
    // The old ways to write colors still mix in sRGB.
    assert_eq!(between(["black", "rgb(255 255 255)"], Between(0.3)), "rgb(77, 77, 77)");
    for ends in [["black", "color(srgb 1 1 1)"], ["color(srgb 0 0 0)", "white"]] {
        for (at, right) in [(-0.3, "0"), (0.0, "0"), (0.3, "0.3"), (1.0, "1"), (1.5, "1")] {
            assert_eq!(between(ends, Between(at)), format!("oklab({right} 0 0)"), "{ends:?} at {at}");
        }
    }
    assert_eq!(between(["oklab(none 0.1 0)", "oklab(none 0.3 0)"], Between(0.5)), "oklab(none 0.2 0)");
    let sum = between(["color(srgb 0 0 0 / 0.5)", "rgb(255 255 255 / 25%)"], Add);
    assert!(sum.starts_with("oklab(0.33") && sum.ends_with("0 0 / 0.75098)"), "{sum}");
    // Shadows and paints can be made of the color of the text.
    let style = style_of(
        "#t { color: red; box-shadow: 0 0 color-mix(in srgb, currentcolor, #0f0); fill: lab(50 20 30) }",
        "<p id=t>",
    );
    assert_eq!(style.value_text("box-shadow").as_deref(), Some("color(srgb 0.5 0.5 0) 0px 0px 0px 0px"));
    assert_eq!(style.value_text("fill").as_deref(), Some("lab(50 20 30)"));
    // So can gradients.
    let gradient = "linear-gradient(rgb(from currentcolor g r b) 0 10px, contrast-color(currentcolor))";
    let style = style_of(&format!("#t {{ color: red; background: {gradient} }}"), "<p id=t>");
    assert_eq!(
        style.value_text("background-image").as_deref(),
        Some("linear-gradient(rgb(0, 255, 0) 0px, rgb(0, 255, 0) 10px, rgb(0, 0, 0))")
    );
}

#[test]
fn inherited_colors_are_made_of_the_color_of_their_own_text() {
    let text = |own: &str, name: &str| {
        let css = format!("div {{ color: red; {own} }} #t {{ color: #0f0; {name}: inherit }}");
        style_of(&css, "<div><p id=t></p></div>").value_text(name).unwrap()
    };
    for name in ["background-color", "border-left-color"] {
        let is =
            |value: &str, right: &str| assert_eq!(text(&format!("{name}: {value}"), name), right, "{value}");
        is("currentcolor", "rgb(0, 255, 0)");
        is("rgb(from currentcolor g r b)", "color(srgb 1 0 0)");
        is("contrast-color(currentcolor)", "rgb(0, 0, 0)");
        is("color-mix(in srgb, color-mix(in srgb, currentcolor, #0f0), #0f0)", "color(srgb 0 1 0)");
        is("blue", "rgb(0, 0, 255)");
    }
    // All the way down, also past a box with a color of its own.
    let css =
        "main { color: red; background: currentcolor } div, p { background: inherit } #t { color: blue }";
    let style = style_of(css, "<main><div><p id=t></p></div></main>");
    assert_eq!(style.background_color, Color::rgb(0, 0, 255));
}

#[test]
fn controls_lose_their_round_corners_with_a_border_or_background_of_the_page() {
    let styled = |css: &str, html: &str| style_of(&format!("#t {{ {css} }}"), html);
    let radius = |css: &str, html: &str| styled(css, html).value_text("border-top-left-radius").unwrap();
    let is_round = |css: &str, html: &str| {
        let style = styled(css, html);
        style.border_radius.iter().all(|corner| corner[0].resolve(0.0) == 4.0)
    };
    for html in
        ["<textarea id=t></textarea>", "<input id=t>", "<button id=t></button>", "<select id=t></select>"]
    {
        for css in [
            "",
            "color: red; padding: 0",
            "background: revert",
            "border-radius: revert",
            // What is taken back again does not count.
            "background: red; border-color: red; all: revert",
            "background: red; } #t#t { background: revert",
            // Neither does what has nothing to do with the look.
            "background-repeat: no-repeat",
            "background-blend-mode: normal",
        ] {
            // Scripts do not hear of what is only part of the native look.
            assert_eq!((is_round(css, html), radius(css, html).as_str()), (true, "0px"), "{html} {css}");
        }
        // Only a list that opens looks different with `menulist-button`.
        let is_plain = html.contains("select");
        assert_eq!(is_round("appearance: menulist-button", html), !is_plain, "{html}");
        for css in ["appearance: none", "border-top-left-radius: 0"] {
            let corners = styled(css, html).border_radius.clone();
            assert!(corners.iter().flatten().all(|length| length.resolve(0.0) == 0.0), "{html} {css}");
        }
        assert_eq!(radius("appearance: none; border-radius: 5px", html), "5px", "{html}");
        assert_eq!(radius("border: none", html), "0px", "{html}");
        assert_eq!(radius("background: red", html), "0px", "{html}");
        assert_eq!(radius("border-color: red !important", html), "0px", "{html}");
        assert_eq!(radius("background: red; border-radius: 6px", html), "6px", "{html}");
        assert_eq!(radius("background: red; } #t#t { background: revert-rule", html), "0px", "{html}");
        assert_eq!(radius("all: revert; background: red", html), "0px", "{html}");
    }
    let inline = "<textarea id=t style='background-color: red'></textarea>";
    assert_eq!((is_round("", inline), radius("", inline).as_str()), (false, "0px"));
    let list = styled("appearance: none; appearance: menulist-button", "<select id=t></select>");
    assert_eq!(list.value_text("appearance").as_deref(), Some("menulist-button"));
    assert!(list.appearance);
    assert!(is_round("appearance: menulist-button", "<select id=t multiple></select>"));
}

#[test]
fn lists_keep_their_rows_without_the_styles_of_the_page() {
    let look = |css: &str| {
        let style = style_of(&format!("#t {{ {css} }}"), "<select id=t size=3></select>");
        ["height", "padding-right", "overflow-y"].map(|name| style.value_text(name).unwrap())
    };
    let own = look("");
    assert_eq!(own[1..], ["6px", "auto"]);
    assert_eq!(look("height: 5px; padding: 0; overflow: hidden"), ["5px", "0px", "hidden"]);
    assert_eq!(look("height: 5px; padding: 0; overflow: hidden; all: revert"), own);
    assert_eq!(look("height: auto")[0], "auto");
}

#[test]
fn fieldsets_and_legends_have_a_default_style() {
    let value = |html: &str, name: &str| style_of("", html).value_text(name).unwrap();
    let fieldset = "<fieldset id=t style='font-size: 20px'></fieldset>";
    for (name, expected) in [
        ("margin-left", "2px"),
        ("margin-top", "0px"),
        ("border-top-style", "groove"),
        ("border-top-width", "2px"),
        ("padding-top", "7px"),
        ("padding-right", "15px"),
        ("padding-bottom", "12.5px"),
        ("min-width", "min-content"),
    ] {
        assert_eq!(value(fieldset, name), expected, "{name}");
    }
    let turned = "<fieldset id=t style='writing-mode: vertical-rl'></fieldset>";
    assert_eq!(value(turned, "min-height"), "min-content");
    assert_eq!(value("<legend id=t></legend>", "padding-left"), "2px");
    for (align, expected) in [("lEfT", "left"), ("center", "center"), ("right", "right"), ("justify", "auto")]
    {
        let legend = format!("<legend id=t align={align}></legend>");
        assert_eq!(value(&legend, "justify-self"), expected, "{align}");
        assert_eq!(value(&legend, "text-align"), "start", "{align}");
    }
}

#[test]
fn text_indent_takes_keywords_in_any_order() {
    for (given, written) in [
        ("10px", "10px"),
        ("HANGING 20%", "20% hanging"),
        ("each-line 0", "0px each-line"),
        ("each-line hanging calc(50% + 60px)", "calc(50% + 60px) hanging each-line"),
    ] {
        assert_eq!(value_text("text-indent", given).as_deref(), Some(written), "{given}");
        let style = style_of(&format!("#t {{ text-indent: {given} }}"), "<p id=t>");
        assert_eq!(style.value_text("text-indent").as_deref(), Some(written), "{given}");
    }
    for bad in ["hanging", "each-line", "10px hanging 20px", "hanging 1px hanging", "each-line each-line"] {
        assert_eq!(value_text("text-indent", bad), None, "{bad}");
    }
    let style = style_of("div { font-size: 10px; text-indent: 2em hanging }", "<div><p id=t></div>");
    assert_eq!(style.value_text("text-indent").as_deref(), Some("20px hanging"));
    // Only the length is one for a registered property.
    let css = "@property --a { syntax: '<length-percentage>'; inherits: false; initial-value: 1px }";
    let style = style_of(&format!("{css} #t {{ --a: 5px hanging }}"), "<p id=t>");
    assert_eq!(style.value_text("--a").as_deref(), Some("1px"));
}

#[test]
fn overflow_clip_margin_grammar_and_cssom() {
    for (given, specified, computed) in [
        ("0", "0px", "0px"),
        ("-10px", "-10px", "-10px"),
        ("padding-box", "0px", "0px"),
        ("10px Padding-Box", "10px", "10px"),
        ("content-box", "content-box", "content-box"),
        ("0px border-box", "border-box", "border-box"),
        ("-10px content-box", "content-box -10px", "content-box -10px"),
        ("border-box 1em", "border-box 1em", "border-box 16px"),
    ] {
        assert_eq!(value_text("overflow-clip-margin", given).as_deref(), Some(specified), "{given}");
        let style = style_of(&format!("p {{ overflow-clip-margin: {given} }}"), "<p id=t>");
        assert_eq!(style.value_text("overflow-clip-margin").as_deref(), Some(computed), "{given}");
    }
    for bad in ["", "10%", "calc(100% - 1px)", "margin-box", "1px 2px", "content-box border-box", "1px 1"] {
        assert_eq!(value_text("overflow-clip-margin", bad), None, "{bad}");
    }
    let style = style_of("", "<img id=t>");
    assert_eq!(style.value_text("overflow").as_deref(), Some("clip"));
    assert_eq!(style.value_text("overflow-clip-margin").as_deref(), Some("content-box"));
    // It is not inherited.
    let style = style_of("div { overflow-clip-margin: 5px }", "<div><p id=t></div>");
    assert_eq!(style.value_text("overflow-clip-margin").as_deref(), Some("0px"));
}

#[test]
fn logical_overflow_follows_the_direction_of_lines() {
    for (writing, inline, block) in [("horizontal-tb", "visible", "clip"), ("vertical-lr", "clip", "visible")]
    {
        let style = style_of(&format!("p {{ overflow: visible clip; writing-mode: {writing} }}"), "<p id=t>");
        assert_eq!(style.value_text("overflow-inline").as_deref(), Some(inline), "{writing}");
        assert_eq!(style.value_text("overflow-block").as_deref(), Some(block), "{writing}");
    }
}

#[test]
fn line_clamp_grammar_and_cssom() {
    for (name, given, text) in [
        ("line-clamp", "none", "none"),
        ("line-clamp", "6", "6"),
        ("line-clamp", "ellipsis", "auto"),
        ("line-clamp", "no-ellipsis 10", "10 no-ellipsis"),
        ("line-clamp", "ellipsis auto 3", "3 auto"),
        ("line-clamp", "' etc. ' 12", "12 \" etc. \""),
        ("line-clamp", "3 auto -webkit-legacy", "3 auto -webkit-legacy"),
        ("-webkit-line-clamp", "none", "none"),
        ("-webkit-line-clamp", "2", "2"),
        ("max-lines", "auto 8", "8 auto"),
        ("max-lines", "auto", "auto"),
        ("block-ellipsis", "no-ellipsis", "no-ellipsis"),
        ("continue", "normal", "normal"),
        ("continue", "discard", "discard"),
        ("overflow", "visible visible", "visible"),
        ("scrollbar-gutter", "both-edges stable", "stable both-edges"),
    ] {
        assert_eq!(value_text(name, given).as_deref(), Some(text), "{name}: {given}");
        let style = style_of(&format!("p {{ {name}: {given} }}"), "<p id=t>");
        assert_eq!(style.value_text(name).as_deref(), Some(text), "{name}: {given}");
    }
    for (name, bad) in [
        ("line-clamp", "0"),
        ("line-clamp", "3 none"),
        ("line-clamp", "-webkit-legacy"),
        ("line-clamp", "-webkit-legacy 3"),
        ("-webkit-line-clamp", "auto"),
        ("max-lines", "none"),
        ("max-lines", "auto auto"),
        ("max-lines", "3 4"),
        ("block-ellipsis", "auto"),
        ("block-ellipsis", "none"),
        ("continue", "auto"),
    ] {
        assert_eq!(value_text(name, bad), None, "{name}: {bad}");
    }
    // The values stay, even on a box that is not of the old kind.
    let style = style_of("p { -webkit-line-clamp: 2 }", "<p id=t>");
    assert!(style.clamp.is_none());
    assert_eq!(style.value_text("max-lines").as_deref(), Some("2"));
}

#[test]
fn text_autospace_grammar_and_cssom() {
    for (given, written) in [
        ("normal", "normal"),
        ("AUTO", "auto"),
        ("no-autospace", "no-autospace"),
        ("punctuation ideograph-alpha", "ideograph-alpha punctuation"),
        ("replace ideograph-numeric ideograph-alpha", "ideograph-alpha ideograph-numeric replace"),
        ("insert punctuation", "punctuation insert"),
    ] {
        assert_eq!(value_text("text-autospace", given).as_deref(), Some(written), "{given}");
        // It is inherited.
        let style = style_of(&format!("div {{ text-autospace: {given} }}"), "<div><p id=t></div>");
        assert_eq!(style.value_text("text-autospace").as_deref(), Some(written), "{given}");
    }
    for bad in ["normal insert", "auto punctuation", "insert replace", "punctuation punctuation", "none", "1"]
    {
        assert_eq!(value_text("text-autospace", bad), None, "{bad}");
    }
    let value =
        |html: &str| style_of("div { text-autospace: normal }", html).value_text("text-autospace").unwrap();
    assert_eq!(value("<p id=t>"), "no-autospace");
    assert_eq!(value("<div><pre id=t></pre></div>"), "no-autospace");
    assert_eq!(value("<div><code id=t></code></div>"), "no-autospace");
}

#[test]
fn least_sizes_can_be_automatic_but_no_less_than_some_lengths() {
    let own = "Calc-Size( auto , max(size, 10px,2px) )";
    assert_eq!(value_text("min-width", own).as_deref(), Some("calc-size(auto, max(size, 10px))"));
    assert_eq!(value_text("min-height", own).as_deref(), Some("calc-size(auto, max(size, 10px))"));
    assert_eq!(value_text("width", own), None);
    for bad in [
        "auto, size",
        "auto, max(size)",
        "auto, max(size, )",
        "10px, max(size, 1px)",
        "auto, max(size, 1px) 2px",
    ] {
        assert_eq!(value_text("min-width", &format!("calc-size({bad})")), None, "{bad}");
    }
}

#[test]
fn ruby_grammar_and_cssom() {
    for (name, input, output) in [
        ("display", "ruby", "ruby"),
        ("display", "Ruby Block", "block ruby"),
        ("display", "inline ruby", "ruby"),
        ("display", "ruby-text-container", "ruby-text-container"),
        ("ruby-position", "under alternate", "alternate under"),
        ("ruby-position", "alternate over", "alternate"),
        ("ruby-position", "inter-character", "inter-character"),
        ("ruby-align", "space-between", "space-between"),
        ("ruby-merge", "auto", "auto"),
        ("ruby-overhang", "none", "spaces"),
    ] {
        assert_eq!(value_text(name, input).as_deref(), Some(output), "{name}: {input}");
    }
    for (name, bad) in [
        ("display", "block ruby-text"),
        ("ruby-position", "over under"),
        ("ruby-position", "alternate inter-character"),
        ("ruby-align", "auto"),
        ("ruby-merge", "auto separate"),
        ("ruby-overhang", "auto none"),
    ] {
        assert_eq!(value_text(name, bad), None, "{name}: {bad}");
    }
    let display = |css: &str, html: &str| style_of(css, html).value_text("display").unwrap();
    assert_eq!(display("", "<ruby id=t>"), "ruby");
    assert_eq!(display("", "<ruby>a<rt id=t>b"), "ruby-text");
    assert_eq!(display("#t{float:left}", "<ruby id=t>"), "block ruby");
    assert_eq!(display("#t{float:left}", "<ruby>a<rt id=t>b"), "block");
    // Blocks in there become parts of the line.
    assert_eq!(display("span{display:block}", "<ruby>a<rt><b><span id=t>b"), "inline-block");
    let style = style_of("div{ruby-align:center}", "<div><p id=t></div>");
    assert_eq!(style.value_text("ruby-align").as_deref(), Some("center"));
    assert_eq!(style.value_text("ruby-position").as_deref(), Some("alternate"));
}

#[test]
fn text_emphasis_grammar_and_cssom() {
    let value = |name, input| value_text(name, input).unwrap();
    assert_eq!(value("text-emphasis-position", "right under"), "under");
    assert_eq!(value("text-emphasis-position", "left over"), "over left");
    assert_eq!(value("text-emphasis-style", "double-circle OPEN"), "open double-circle");
    assert_eq!(value("text-emphasis-style", "filled"), "filled");
    for (shape, filled, open) in [
        ("dot", "•", "◦"),
        ("circle", "●", "○"),
        ("double-circle", "◉", "◎"),
        ("triangle", "▲", "△"),
        ("sesame", "﹅", "﹆"),
    ] {
        for (fill, mark) in [("filled", filled), ("open", open)] {
            let style = style_of(&format!("#t{{text-emphasis-style:{shape} {fill}}}"), "<p id=t>");
            assert_eq!(style.text.emphasis_style.mark(), Some(mark));
        }
    }
    assert_eq!(value("text-emphasis", "RED filled dot"), "dot red");
    assert_eq!(value("text-emphasis", "#f00 'A B'"), "\"A B\" rgb(255, 0, 0)");
    for bad in ["", "none dot", "circle dot", "filled open", "'x' open", "open red dot", "red blue"] {
        assert_eq!(value_text("text-emphasis", bad), None, "{bad}");
    }
    for bad in ["auto left", "under over", "right", "left over right", "auto auto"] {
        assert_eq!(value_text("text-emphasis-position", bad), None, "{bad}");
    }
    let mut list = declaration_texts("text-emphasis: rgb(4, 5, 6) 'A B'; text-emphasis-position: under");
    let part = |name| find_sided(&list, name).unwrap().value;
    assert_eq!(part("text-emphasis-style"), "\"A B\"");
    assert_eq!(part("text-emphasis-color"), "rgb(4, 5, 6)");
    list.extend(declaration_texts("text-emphasis-style: sesame open"));
    assert_eq!(find_sided(&list, "text-emphasis").unwrap().value, "open sesame rgb(4, 5, 6)");
    remove_declaration(&mut list, "text-emphasis");
    assert_eq!(write_declarations(&list), "text-emphasis-position: under;");
}

#[test]
fn text_emphasis_computes_before_inheritance_and_keeps_position() {
    let html = "<div><span id=t>字</span></div>";
    let style = |parent, child| style_of(&format!("div{{{parent}}} #t{{color:blue;{child}}}"), html);
    let computed = |parent, child, name| style(parent, child).value_text(name).unwrap();
    let mark = |parent, child| computed(parent, child, "text-emphasis");
    assert_eq!(mark("", ""), "none rgb(0, 0, 255)");
    assert_eq!(computed("", "", "text-emphasis-position"), "auto");
    assert_eq!(mark("color:red;text-emphasis:open", ""), "open circle rgb(0, 0, 255)");
    let parent = "text-emphasis:open red; writing-mode:vertical-rl; text-emphasis-position:left under";
    assert_eq!(mark(parent, "writing-mode:horizontal-tb"), "open sesame rgb(255, 0, 0)");
    assert_eq!(mark(parent, "text-emphasis:unset"), "open sesame rgb(255, 0, 0)");
    assert_eq!(mark(parent, "text-emphasis:initial"), "none rgb(0, 0, 255)");
    assert_eq!(mark(parent, "text-emphasis:triangle"), "triangle rgb(0, 0, 255)");
    assert_eq!(mark(parent, "text-emphasis:green"), "none rgb(0, 128, 0)");
    assert_eq!(computed(parent, "text-emphasis:dot", "text-emphasis-position"), "under left");
    assert_eq!(mark("", "--m:filled circle;text-emphasis:var(--m)"), "circle rgb(0, 0, 255)");
    let dark = "text-emphasis:'☆' light-dark(red, green);color-scheme:dark";
    assert_eq!(mark("", dark), "\"☆\" rgb(0, 128, 0)");
}

#[test]
fn text_emphasis_color_interpolates_from_currentcolor() {
    let from = style_of("#t{color:red;text-emphasis:dot}", "<p id=t>");
    let to = style_of("#t{color:red;text-emphasis:dot blue}", "<p id=t>");
    let mut style = (*from).clone();
    let mixed = style.mix(Longhand::EmphasisColor, &from, &to, mix::How::Between(0.5));
    assert_eq!(mixed, Mixed::Smooth);
    assert_eq!(style.value_text("text-emphasis-color").as_deref(), Some("rgb(128, 0, 128)"));
    assert!(style.takes_same_room(&from));
}

#[test]
fn corner_shape_cascades_independently_of_radii() {
    let style =
        |css: &str| style_of(&format!("body {{ corner-shape: scoop notch }} #t {{ {css} }}"), "<div id=t>");
    assert_eq!(style("").value_text("corner-shape").unwrap(), "superellipse(1)");
    let inherited = style("corner-top-shape: inherit; corner-bottom-shape: unset");
    assert_eq!(inherited.corner_shape, [-1.0, f32::NEG_INFINITY, 1.0, 1.0]);
    assert_eq!(inherited.value_text("corner-top-right-shape").unwrap(), "superellipse(-infinity)");
    let mixed = style(
        "corner-shape: bevel superellipse(1) squircle round; border: 1px solid; border-radius: 25%;
         corner-right-shape: superellipse(4) bogus",
    );
    assert_eq!(mixed.value_text("corner-shape").unwrap(), "superellipse(0) superellipse(1) superellipse(2)");
    assert_eq!(mixed.corner_radii(120.0, 80.0).lengths, [[30.0, 20.0]; 4]);
    let custom = style("--k: 1.25; corner-shape: superellipse(calc(2 * var(--k)))");
    assert_eq!(custom.value_text("corner-shape").unwrap(), "superellipse(2.5)");
    assert_eq!(style("corner-shape: bevel; all: initial").corner_shape, [1.0; 4]);
}

#[test]
fn corner_shape_logical_sides_follow_both_axes() {
    let style = style_of(
        "#t { corner-top-left-shape: squircle !important; corner-shape: round;
             --edge: scoop square; corner-block-start-shape: var(--edge);
             corner-end-start-shape: bevel; writing-mode: vertical-rl; direction: rtl }",
        "<div id=t>",
    );
    assert_eq!(style.corner_shape, [2.0, f32::INFINITY, -1.0, 0.0]);
    assert_eq!(style.value_text("corner-start-start-shape").unwrap(), "superellipse(-1)");
    assert_eq!(
        style.value_text("corner-block-start-shape").unwrap(),
        "superellipse(-1) superellipse(infinity)"
    );
    assert_eq!(style.value_text("corner-bottom-shape").unwrap(), "superellipse(0) superellipse(-1)");
}

#[test]
fn white_space_and_wrapping() {
    let style = |css: &str| style_of(&format!("#t{{{css}}}"), "<div id=t>");
    let text = |css: &str, name: &str| style(css).value_text(name).unwrap();
    assert_eq!(text("white-space: preserve nowrap discard-inner", "white-space-collapse"), "preserve");
    assert_eq!(text("white-space: preserve nowrap discard-inner", "text-wrap-mode"), "nowrap");
    assert_eq!(text("white-space: preserve nowrap discard-inner", "white-space-trim"), "discard-inner");
    assert_eq!(
        text("white-space: preserve nowrap discard-inner", "white-space"),
        "preserve nowrap discard-inner"
    );
    assert_eq!(text("white-space: normal", "white-space"), "normal");
    assert_eq!(text("white-space: pre", "text-wrap-mode"), "nowrap");
    assert_eq!(text("white-space: pre-line", "white-space-collapse"), "preserve-breaks");
    assert_eq!(text("white-space: break-spaces nowrap", "white-space"), "break-spaces nowrap");
    assert_eq!(
        text("white-space: discard-after discard-before", "white-space"),
        "discard-before discard-after"
    );
    assert_eq!(text("text-wrap: pretty nowrap", "text-wrap"), "nowrap pretty");
    assert_eq!(text("text-wrap: stable wrap", "text-wrap-style"), "stable");
    assert_eq!(text("text-wrap: wrap auto", "text-wrap"), "wrap");
    assert_eq!(text("white-space: nowrap; text-wrap: balance", "text-wrap"), "balance");
    assert_eq!(text("text-wrap: balance; white-space: normal", "text-wrap"), "balance");
    assert_eq!(text("white-space: collapse wrap discard-before", "white-space-trim"), "discard-before");
    assert_eq!(
        value_text("white-space", "wrap collapse discard-after discard-before").as_deref(),
        Some("discard-before discard-after")
    );
    assert_eq!(value_text("white-space", "pre discard-before"), None);
    assert_eq!(value_text("white-space", "discard-before discard-before"), None);
    assert_eq!(value_text("text-wrap", "pretty nowrap").as_deref(), Some("nowrap pretty"));
    assert_eq!(value_text("white-space-collapse", "preserve-spaces").as_deref(), Some("preserve-spaces"));
    assert_eq!(
        value_text("white-space-trim", "discard-inner discard-before").as_deref(),
        Some("discard-before discard-inner")
    );
    let line = style_of("#t{line-break: loose}", "<div id=t lang=ja>");
    assert_eq!(line.text.line_break, spook_css::text::LineBreak::Loose);
    assert_eq!(line.text.language.name(), "ja");
    assert_eq!(line.value_text("line-break").as_deref(), Some("loose"));
    assert_eq!(value_text("line-break", "strict").as_deref(), Some("strict"));
    assert_eq!(value_text("line-break", "nope"), None);
    assert_eq!(
        style_of("#t{line-break: anywhere}", "<div id=t>").text.line_break,
        spook_css::text::LineBreak::Anywhere
    );
    use spook_css::text::Spaces;
    let pre = style("white-space: pre-wrap");
    assert_eq!(pre.white_space.spaces, Spaces::Preserve);
    assert!(pre.white_space.wraps);
    let break_spaces = style("white-space: break-spaces");
    assert_eq!(break_spaces.white_space.spaces, Spaces::BreakSpaces);
    assert!(break_spaces.white_space.wraps);
    let preserve_breaks = style("white-space: preserve-breaks nowrap");
    assert_eq!(preserve_breaks.white_space.spaces, Spaces::PreserveBreaks);
    assert!(!preserve_breaks.white_space.wraps);
}

#[test]
fn names_are_made_of_parts() {
    let html = "<div id=p data-part=name><b></b><b></b><p id=t data-part=name data-n=2></div>";
    let name = |css: &str| {
        let css = format!("#t{{view-transition-name:old;{css}}}");
        style_of(&css, html).value_text("view-transition-name").unwrap()
    };
    for (value, right) in [
        ("ident(my 'ident')", "myident"),
        ("ident( -- my 3 calc(1 + 1) )", "--my32"),
        ("ident('a' sibling-index())", "a3"),
        ("ident(ident('a') ident(b))", "ab"),
        ("ident('a' attr(data-part type(*)))", "aname"),
        // Those show only once it is too late for the value before.
        ("ident('')", "none"),
        ("ident(5px)", "none"),
        ("ident(1.5)", "none"),
        ("ident(var(--none))", "none"),
        // Those are no values at all.
        ("ident()", "old"),
        ("ident(a, b)", "old"),
        ("ident(a {})", "old"),
    ] {
        assert_eq!(name(&format!("view-transition-name:{value}")), right, "{value}");
    }
    assert_eq!(name("--a:ident('n' sibling-index());view-transition-name:var(--a)"), "n3");
    // A name from an attribute does not lead to addresses.
    let image = |name: &str| {
        let css = format!("#t{{--name:url(x);background-image:var(ident('--' {name}))}}");
        style_of(&css, html).value_text("background-image").unwrap()
    };
    assert_eq!(image("attr(data-part type(*))"), "none");
    assert_ne!(image("name"), "none");
}

#[test]
fn values_can_be_taken_from_the_parent() {
    let html = "<div id=p><p id=t></div>";
    let index = |css: &str| style_of(css, html).value_text("z-index").unwrap();
    assert_eq!(index("#p{--z:2} #t{--z:13;z-index:inherit(--z)}"), "2");
    assert_eq!(index("#p{--z:2} #t{--z:calc(inherit(--z) + 1);z-index:var(--z)}"), "3");
    assert_eq!(index("#t{--z:13;z-index:inherit(--z, 4)}"), "4");
    assert_eq!(index("#t{--z:13;z-index:1;z-index:inherit(--z)}"), "auto");
    assert_eq!(index("#t{z-index:1;z-index:inherit(!, 2)}"), "1");
}

#[test]
fn values_can_be_chosen_at_random() {
    let html = format!("<div>{}<p id=t></div>", "<b></b>".repeat(20));
    let index = |css: &str| style_of(&format!("#t{{z-index:9;{css}}}"), &html).value_text("z-index").unwrap();
    for (value, right) in [
        ("random-item(fixed 0, 1, 2, 3)", "1"),
        ("random-item(fixed calc(1 / 2), 1, 2, 3)", "2"),
        ("random-item({fixed 1}, 1, 2, {3})", "3"),
        ("random-item(fixed 0, var(--none, 4), var(--none))", "4"),
        ("random-item(fixed 0, random-item(fixed 1, 5, 6), 7)", "6"),
        ("random-item(auto, 8)", "8"),
        // Those show only once it is too late for the value before.
        ("random-item(fixed 2, 1, 2)", "auto"),
        ("random-item(other, 1, 2)", "auto"),
        ("random-item(fixed 0, , 2)", "auto"),
        // Those are no values at all.
        ("random-item(auto)", "9"),
        ("random-item(, 1)", "9"),
        ("random-item(auto, {1} 2)", "9"),
        ("random-item(auto, 1})", "9"),
    ] {
        assert_eq!(index(&format!("z-index:{value}")), right, "{value}");
    }
    let css = "b { order: random-item(auto, 1, 2, 3, 4); flex-grow: random-item(--same, 1, 2, 3, 4);
                   padding: random-item(property-scoped, 1px, 2px, 3px, 4px) }";
    let document = spook_html::parse(&html);
    let styles = StyleEngine::new([parse_stylesheet(css).into()]).style(
        &document,
        (document.root(), None),
        VIEWPORT,
        &|font, _| font.size / 2.0,
    );
    let all = document.descendants(document.root());
    let items = all.filter(|node| document.element(*node).is_some_and(|e| e.is_html("b")));
    let texts = |name: &str, items: &[spook_dom::NodeId]| -> std::collections::HashSet<String> {
        items.iter().map(|node| styles[node].value_text(name).unwrap()).collect()
    };
    let items: Vec<_> = items.collect();
    assert_eq!(items.len(), 20);
    // Twenty times the same out of four would be very unlikely.
    assert!(texts("order", &items).len() > 1);
    assert_eq!(texts("flex-grow", &items).len(), 1);
    for item in &items {
        assert_eq!(texts("padding-top", &[*item]), texts("padding-left", &[*item]));
    }
}

#[test]
fn content_can_have_other_words() {
    let content = |value: &str| {
        let style = style_of(&format!("#t{{content:'a';content:{value}}}"), "<p id=t>");
        style.value_text("content").unwrap()
    };
    assert_eq!(content("url(x) / 'b' attr(c)"), "url(\"x\") / \"b\" attr(c)");
    // Those have to be words.
    for wrong in ["'x' / url(x)", "'x' /", "'x' / 'y' / 'z'", "/ 'x'"] {
        assert_eq!(content(wrong), "\"a\"", "{wrong}");
    }
}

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
    // Lines are those of the parent in `line-height` itself.
    let style = style_of(
        "html{font:10px/3 a} #p{line-height:2} #t{font-size:20px;line-height:1.5lh;width:2lh;height:2rlh;\
         padding-top:1cap}",
        "<p id=p><b id=t>",
    );
    assert_eq!(style.width, Size::Fixed(LengthPercentage::Px(60.0)));
    assert_eq!(style.height, Size::Fixed(LengthPercentage::Px(60.0)));
    assert_eq!(style.padding.top, LengthPercentage::Px(10.0));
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
    assert_eq!(color("not (unknown:1)"), RED);
    assert_eq!(color("(unknown:1) or (width >= 800px)"), GREEN);
    assert_eq!(color("(width < 800px)"), RED);
    assert_eq!(color("(600px < width <= 50em)"), GREEN);
    assert_eq!(color("not ((min-width:1px) and (max-height:10px))"), GREEN);
    assert_eq!(color("(orientation:landscape) and (min-aspect-ratio:4/3)"), GREEN);
    assert_eq!(color("(prefers-color-scheme:dark)"), RED);
    // What a feature cannot be is unknown, which `not` does not make true.
    for query in
        ["scripting: 0", "update: 10px", "hover: maybe", "orientation: up", "inverted-colors: none 1"]
    {
        assert_eq!(color(&format!("({query})")), RED, "{query}");
        assert_eq!(color(&format!("not ({query})")), RED, "{query}");
    }
    for query in ["scripting: none", "update: slow", "prefers-contrast: less", "overflow-block: paged"] {
        assert_eq!(color(&format!("not ({query})")), GREEN, "{query}");
    }
    assert_eq!(color("(overflow-block: scroll) and (overflow-inline: scroll)"), GREEN);
    assert_eq!(color("(0px < width = 800px)"), RED);
    assert_eq!(color("(1000px > width > 0px)"), GREEN);
    assert_eq!(color("not (0px < width > 0px)"), RED);
}

#[test]
fn media_queries_about_the_screen() {
    let viewport = Viewport { density: 2.0, window: Some([1200.0, 900.0]), ..VIEWPORT };
    let is_green = |query: &str| {
        let css = format!("#t{{color:red}} @media {query}{{#t{{color:green}}}}");
        style_in(&css, "<div id=t>", viewport).color == GREEN
    };
    for query in [
        "(min-resolution: 2dppx)",
        "(resolution: 192dpi)",
        "(1x < resolution <= calc(1x + 96dpi))",
        "(-webkit-min-device-pixel-ratio: 1.5)",
        "(-webkit-device-pixel-ratio: 2)",
        "(-webkit-device-pixel-ratio)",
        "(max-device-width: 1200px)",
        "(device-height > 899px)",
        "(device-aspect-ratio: 4/3)",
        "(device-width)",
        "(color: 8)",
        "(min-color: -10) and (not (max-monochrome: -1))",
        "(grid: calc(2 * sign(16px - 1rem)))",
        "(width > calc(1px * (1 + sign(16px - 1rem))))",
        "(min-aspect-ratio: calc(3 / 4))",
        "(min-aspect-ratio: calc(-1)/2)",
        "(max-aspect-ratio: 0/0)",
    ] {
        assert!(is_green(query), "{query}");
    }
    for query in [
        "(min-aspect-ratio: 0/0)",
        "(aspect-ratio: 0/0)",
        "(min-device-aspect-ratio: 0/0)",
        "(device-aspect-ratio: 0/0)",
        "(max-resolution: 1.5dppx)",
        "(-webkit-max-device-pixel-ratio: 1)",
        "(device-width: 800px)",
        "(color: 4)",
        "(monochrome)",
        "(color-index)",
        "not (min-resolution)",
        "not (resolution: 2)",
        "not (aspect-ratio > -1)",
        "not (color: 1.5)",
    ] {
        assert!(!is_green(query), "{query}");
    }
}

#[test]
fn supports() {
    let color = |q: &str| {
        style_of(&format!("#t{{color:red}} @supports {q}{{#t{{color:green}}}}"), "<div id=t>").color
    };
    for query in
        ["(color:red)", "(--a:b)", "not (color:1px)", "(color:red) and (selector(a > b))", "selector(a)"]
    {
        assert_eq!(color(query), GREEN, "{query}");
    }
    for query in
        ["(color:nope)", "not (color:red)", "(widht:1px)", "color:red", "selector(a:b)", "unknown(x)"]
    {
        assert_eq!(color(query), RED, "{query}");
    }
    // What nobody knows is not supported, and `not` turns that around.
    for query in [
        "not unknown(!@#% { ... } more() @stuff [ ])",
        "(not (unknown()))",
        "not selector(::-webkit-unknown-part)",
        "font-tech(color-COLRv1) and font-format(WOFF2)",
        "not font-tech(features-opentype, variations)",
        "not font-format(\"woff\")",
        "not font-tech()",
    ] {
        assert_eq!(color(query), GREEN, "{query}");
    }
}

#[test]
fn colors() {
    let color = |c: &str| style_of(&format!("#t{{color:{c}}}"), "<div id=t>").color;
    assert_eq!(color("#F008"), Color { r: 255, g: 0, b: 0, a: 0x88 });
    assert_eq!(color("rgb(255 0 0 / 50%)"), Color { r: 255, g: 0, b: 0, a: 128 });
    assert_eq!(color("rgba(0,128,0,1)"), GREEN);
    assert_eq!(color("hsl(120, 100%, 25%)"), GREEN);
    assert_eq!(color("hsl(120 calc(1*100%) 25%/1)"), GREEN);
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
        ":is(p, :bogus, li)",
        "li:nth-child(1 of .item)",
        "li:nth-last-child(2 of :not(p))",
        "li:nth-child(even of li:not(:first-child))",
        "li:has(+ li)",
        "li:has(~ :last-child)",
        "ul:has(li + li) .item",
        "ul:has(> .item) .item",
        "body:has(ul > .item + li) .item",
        "ul:has(+ p) li",
        "ul:has(:is(body .item)) li",
        "li:not(:has(*))",
        "ul:only-of-type li",
        "li:not(:heading)",
        "*|li",
        "*|*",
        ":not(|li)",
        "[|class=item]",
        "[*|class|=item]",
        ":is(x|li, li)",
        "#\\74",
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
        ":is()",
        "li:only-of-type",
        "li:not(:heading(x))",
        "li:nth-child(3 of .item)",
        "li:nth-of-type(1 of li)",
        "li:nth-child(of li)",
        "body:has(> .item) li",
        "li:has(li)",
        "li:has(+ .item)",
        "ul:has(p) li",
        "ul:has(body .item) li",
        "ul:has() li",
        "ul:has(:bogus, li) li",
        "body:has(ul:has(li)) li",
        "|li",
        "|*",
        "x|li, li",
        ":not(x|p)",
        "li, [x|class]",
        "li, #1",
        "li, #-1",
    ] {
        assert!(!hit(selector), "{selector} should not match");
    }
}

#[test]
fn nested_rules() {
    let html = "<ul class='a b'><li>1<li id=t class=item>2</ul><p>";
    let color = |css: &str| style_of(css, html).background_color;
    for css in [
        ".a{color:red;.item{background:green}}",
        ".a{.item{background:green}color:red}",
        ".a{> .item{background:green}}",
        "li{+ li{background:green}}",
        "li{&.item{background:green}}",
        ".item{.a > &{background:green}}",
        ".item{li&{background:green}}",
        "p,.a{li:hover,:is(&) .item{background:green}}",
        ".a{li{&.item{background:green}}}",
        ".a{@media all{.item{background:green}}}",
        ".item{@media all{background:green}}",
        ".item{@supports (color:red){@layer x{background:green}}}",
        // What comes last wins, before or after a rule.
        ".item{background:red;@media all{background:blue}background:green}",
        ".item{&{background:red}background:green}",
        // The strongest of the parent's selectors counts for each.
        "#x,.a{.item{background:green}}.a .b,.a .item.item{background:red}",
        "& .item{background:green}",
        // Mistakes only lose what they are part of.
        ".item{color;:bogus{};background:green}",
        ".item{--x:{a:b};a:b{c:d}background:green;}",
        ".item{color:red{background:red}background:green}",
        ".item{@font-face{}background:green}",
        ".item{--x:green;background:red;background:{[var(--x)]};background:var(--x)}",
        "*,::before{& *{background:red}}.item{background:green}",
        "ul:has(li){background:green;:has(> &) .item{background:red}}.item{background:inherit}",
    ] {
        assert_eq!(color(css), GREEN, "{css}");
    }
    for css in [
        ".a{> p{background:green}}",
        "p{.item{background:green}}",
        ".a{&.item{background:green}}",
        ".a{!.item{background:green}}",
        ".a{@media print{.item{background:green}}}",
        ".item{::before{background:green}}",
    ] {
        assert_eq!(color(css), Color::TRANSPARENT, "{css}");
    }
    let deep = |rule: &str, n: usize| format!("{}{}", rule.repeat(n), "}".repeat(n));
    color(&deep("&, & &, :is(&, & > &) {background:red;", 1000));
    let html = format!("<p id=t></p>{}", "<b>".repeat(300));
    style_of(&deep("b, & &, :is(&, & > &) {background:red;", 30), &html);
}

#[test]
fn scoped_rules() {
    let html = "<div class='a'><p id='1'></p><div class='b'><p id='2'></p><div class='a'><p id='t'></p></div></div></div>
        <p id='4'></p>";
    let color = |css: &str| style_of(css, html).color;
    let (red, none) = (color("#t { color: red }"), color(""));
    assert_ne!(red, none);
    for (css, applies) in [
        ("@scope (.a) { p { color: red } }", true),
        ("@scope (.b) to (.a) { p { color: red } }", false),
        // The inner root is below the end of the outer one.
        ("@scope (.a) to (.b) { p { color: red } }", true),
        ("@scope (.b) { > p { color: red } }", false),
        ("@scope (.b .a) { > p { color: red } }", true),
        ("@scope (.b) { :scope > .a > p { color: red } }", true),
        ("@scope (.b) { @scope (.a) { & > p { color: red } } }", true),
        ("@scope (.a) to (.b) { @scope (.b) { p { color: red } } }", false),
        (".b { @scope (& > .a) { p { color: red } } }", true),
        ("@scope (p) { color: red }", true),
        ("@scope (.missing) { p { color: red } }", false),
        ("@scope { p { color: red } }", true),
        ("@scope (.a { p { color: red } }", false),
        ("@scope (p::before) { :scope { color: red } }", false),
        // The nearer root wins, but not over a stronger selector.
        ("@scope (.a) { p { color: red } } @scope (.b) { p { color: blue } }", true),
        ("@scope (.a) { p { color: red } } @scope (.b) { p:first-child { color: blue } }", false),
        ("@scope (.b) { p { color: red } } p { color: blue }", true),
    ] {
        assert_eq!(color(css) == red, applies, "{css}");
    }
}

#[test]
fn custom_properties() {
    let color = |css: &str| style_of(css, "<div id=p><div id=t>").color;
    assert_eq!(color("#p{--a:green} #t{color:var(--a)}"), GREEN);
    assert_eq!(color("#t{color:var(--none,green)}"), GREEN);
    assert_eq!(color("#t{color:var(--none,var(--nope, green))}"), GREEN);
    // Case matters, and the cascade applies before substitution.
    // All of these lead to each other, so that none is worth anything.
    let cycles = "#t{--a:var(--b,red);--b:var(--c,red);--c:var(--d,red) var(--a,red);--d:var(--b,red)";
    for name in ["a", "b", "c", "d"] {
        assert_eq!(color(&format!("{cycles};color:var(--{name},green)}}")), GREEN);
    }
    assert_eq!(color(&format!("{cycles};--e:var(--c,green);color:var(--e)}}")), GREEN);
    assert_eq!(color("#t{--A:red;--a:var(--b);--b:red;color:var(--a)} #t{--b:green}"), GREEN);
    // The parent's value was worked out on the parent.
    assert_eq!(color("#p{--b:green;--a:var(--b)} #t{--b:red;color:var(--a)}"), GREEN);
    // Invalid once substituted: inherits instead of falling back to `red`.
    assert_eq!(color("#p{color:green} #t{--a:1px;color:red;color:var(--a)}"), GREEN);
    // Cycles make every property in them invalid, even with a fallback.
    assert_eq!(color("#t{--a:var(--b,red);--b:var(--a,red);color:var(--a,green)}"), GREEN);
    assert_eq!(color("#t{--a:var(--a);color:var(--a,green)}"), GREEN);
    assert_eq!(color("#p{--a:red} #t{--a:initial;color:var(--a,green)}"), GREEN);
    // An empty value is still a value.
    assert_eq!(color("#t{--a:;color:var(--a)green}"), GREEN);
    assert_eq!(color("#t{color:var(a, green)}"), GREEN);
    assert_eq!(color("#p{--a:green} #t{--a:var(--none, inherit);color:var(--a)}"), GREEN);
    assert_eq!(color("<!-- #t{color:green} -->"), GREEN);
}

#[test]
fn custom_properties_in_shorthands() {
    let style = style_of("#t{--a:1px 2px;margin:var(--a) 3px;margin-top:4px}", "<div id=t>");
    let px = |n| Size::Fixed(LengthPercentage::Px(n));
    assert_eq!(style.margin, Edges { top: px(4.0), right: px(2.0), bottom: px(3.0), left: px(2.0) });
}

#[test]
fn hostile_custom_properties_finish() {
    let mut css = String::from("#t{--v0:x x;");
    (1..200).for_each(|i| css += &format!("--v{i}:var(--v{0}) var(--v{0});", i - 1));
    css += "color:var(--v199,green)}";
    assert_eq!(style_of(&css, "<div id=t>").color, GREEN);
    let mut css = String::from("#t{");
    (0..20_000).for_each(|i| css += &format!("--v{i}:var(--v{});", i + 1));
    style_of(&(css + "}"), "<div id=t>");
    for open in ["calc(", "(", "var(--a,", "min(1px,"] {
        style_of(&format!("#t{{width:calc({})}}", open.repeat(20_000)), "<div id=t>");
        style_of(&format!("@media {} {{}}", open.repeat(20_000)), "<div id=t>");
    }
}

#[test]
fn math_functions() {
    let width = |value: &str| {
        let style = style_of(&format!("#t{{font-size:10px;width:{value}}}"), "<div id=t>");
        style.width.resolve(200.0)
    };
    assert_eq!(width("calc(1px + 2em)"), Some(21.0));
    assert_eq!(width("calc(50% - 10px)"), Some(90.0));
    assert_eq!(width("calc((100% - 20px) / 3 * 2)"), Some(120.0));
    assert_eq!(width("calc(2 * (3px + 1px) - -1px)"), Some(9.0));
    assert_eq!(width("min(50%, 80px, 9em)"), Some(80.0));
    assert_eq!(width("max(50%, 80px)"), Some(100.0));
    assert_eq!(width("clamp(none, 90px, 80px)"), Some(80.0));
    assert_eq!(width("clamp(90px, 80px, none)"), Some(90.0));
    assert_eq!(width("hypot(3px, 4px)"), Some(5.0));
    assert_eq!(width("round(up, 7px, -5px)"), Some(10.0));
    assert_eq!(width("calc(8px * progress(3px, 1px, 5px))"), Some(4.0));
    assert_eq!(width("calc(8px * progress(no-clamp 9px, 1px, 5px))"), Some(16.0));
    for kind in ["5px * 1px", "5 / 1px"] {
        assert_eq!(width(&format!("calc(8px * progress({kind}, {kind}, {kind}))")), None, "{kind}");
    }
    assert_eq!(width("calc(8px * sin(atan2(1px, 0px)))"), Some(8.0));
    assert_eq!(width("clamp(10px, 50vw, 30px)"), Some(30.0));
    assert_eq!(width("clamp(50px, 1px, 30px)"), Some(50.0));
    assert_eq!(width("round(up, 14px, 10px)"), Some(20.0));
    assert_eq!(width("calc(1px * pow(2, 3))"), Some(8.0));
    for invalid in ["calc(1px+2px)", "calc(1px + 2)", "calc(1px * 1px)", "calc(1 / 1px)", "calc()", "min()"] {
        assert_eq!(width(invalid), None, "{invalid}");
    }
    assert_eq!(style_of("#t{flex-grow:calc(1 + 2)}", "<div id=t>").flex.grow, 3.0);
}

#[test]
fn logical_properties() {
    let px = |n| Size::Fixed(LengthPercentage::Px(n));
    let style = style_of("#t{inset:1px 2px;inset-inline-start:5px;margin-inline:3px 4px}", "<div id=t>");
    assert_eq!(style.inset, Edges { top: px(1.0), right: px(2.0), bottom: px(1.0), left: px(5.0) });
    assert_eq!((&style.margin.left, &style.margin.right), (&px(3.0), &px(4.0)));
    let style = style_of("#t{border-block:2px solid red;inline-size:7px}", "<div id=t>");
    assert_eq!(style.border_width, Edges { top: 2.0, right: 0.0, bottom: 2.0, left: 0.0 });
    assert_eq!(style.width, px(7.0));
}

#[test]
fn revert_restores_the_default_style() {
    let style = style_of("p{display:inline;margin:0} #t{display:revert;margin:unset}", "<p id=t>");
    assert_eq!(style.display, Display::Block);
    assert_eq!(style.margin.top, Size::Fixed(LengthPercentage::ZERO));
}

#[test]
fn keywords_go_back_to_weaker_rules() {
    let color = |css: &str| style_of(css, "<div id=t style='width:1px'>").color;
    let layers = "@layer a{#t{color:green}} @layer b{#t{color:red} div{color:red}}";
    assert_eq!(color(&format!("{layers} @layer b{{#t#t{{color:revert-layer}}}}")), GREEN);
    assert_eq!(color(&format!("{layers} #t{{color:red;color:revert-layer}}")), RED);
    assert_eq!(color("div{color:green} #t{color:red;color:revert-rule}"), GREEN);
    assert_eq!(color("div{color:green} #t{color:red;color:var(--a,revert-rule)}"), GREEN);
    assert_eq!(color("div{color:red} #t{color:green!important} #t{color:revert-rule}"), GREEN);
    assert_eq!(color("html{color:green} div{color:red} #t{color:revert-layer}"), GREEN);
    // Custom properties, whose values say so themselves or only after others are in place.
    let layers = "@layer x{#t{--a:green}} @layer y{#t{--a:red}}";
    for word in ["revert-layer", "var(--none, revert-layer)"] {
        let css = format!("{layers} @layer y{{#t#t{{--a:{word}}}}} #t{{color:var(--a)}}");
        assert_eq!(color(&css), GREEN, "{word}");
    }
    let rules = "div{--a:green} #t{--a:red;--a:var(--none, revert-rule);color:var(--a)}";
    assert_eq!(color(rules), GREEN);
    let twice = "html{--a:red} div{--a:green} #t{--a:var(--none, revert-rule)} \
                 #t#t{--a:var(--none, revert-rule);color:var(--a)}";
    assert_eq!(color(twice), GREEN);
    assert_eq!(color("html{--a:green} #t{--a:var(--none, revert-rule);color:var(--a)}"), GREEN);
    // Only the layer that says so, and not what is written in the other way.
    let style = style_of("@layer a{#t{margin-left:3px}} #t{margin-inline-start:revert-layer}", "<div id=t>");
    assert_eq!(style.margin.left, Size::Fixed(LengthPercentage::Px(3.0)));
    let html = "<div id=t style='width:9px;width:revert-layer'>";
    assert_eq!(style_of("#t{width:3px}", html).width, Size::Fixed(LengthPercentage::Px(3.0)));
}

#[test]
fn all_is_about_every_property() {
    let html = "<div id=p><p id=t>";
    let around = "#p{color:red;padding:5px;direction:rtl;--a:b}";
    let style = |css: &str| style_of(&format!("{around} {css}"), html);
    let unset = style("#t{color:green;padding:1px;all:unset;width:3px}");
    assert_eq!((unset.color, unset.display, unset.rtl), (RED, Display::Inline, true));
    assert_eq!(unset.width, Size::Fixed(LengthPercentage::Px(3.0)));
    assert_eq!(
        (&unset.padding.left, &unset.margin.top),
        (&LengthPercentage::ZERO, &Size::Fixed(LengthPercentage::ZERO))
    );
    let initial = style("#t{all:initial}");
    assert_eq!((initial.color, initial.rtl), (Color::BLACK, true));
    let inherit = style("#t{all:inherit}");
    assert_eq!((inherit.color, &inherit.padding.left), (RED, &LengthPercentage::Px(5.0)));
    assert_eq!(style("#t{color:green;display:inline} #t{all:revert}").display, Display::Block);
    let layers = style("@layer a{#t{color:green}} @layer b{#t{color:red;all:revert-layer}}");
    assert_eq!(layers.color, GREEN);
    assert_eq!(style("#t{all:var(--none,unset)}").display, Display::Inline);
    assert_eq!(style("#t{color:green!important;all:unset}").color, GREEN);
}

#[test]
fn keyframes_have_layers() {
    let css = "@layer a, b; @layer b{@keyframes k{to{width:2px}}} @layer a{@keyframes k{to{width:1px}}}";
    let engine = StyleEngine::new([parse_stylesheet(css).into()]);
    let document = spook_html::parse("<div id=t>");
    let frames = engine.keyframes(&document, find(&document, "t"), "k", VIEWPORT).unwrap();
    let right = parse_stylesheet("@keyframes k{to{width:2px}}");
    let right = StyleEngine::new([right.into()]);
    assert_eq!(frames, right.keyframes(&document, find(&document, "t"), "k", VIEWPORT).unwrap());
}

#[test]
fn hostile_selectors_finish() {
    let html = format!("{}<p id=t>", "<div>".repeat(400));
    let css = format!("x {} p{{color:red}}", "div ".repeat(60));
    assert_eq!(style_of(&css, &html).color, Color::BLACK);
}

#[test]
fn mutated_css_never_panics() {
    let seed = "@media (1px<width) and (not (hover)){i{--a:var(--b,x) {;};width:calc(1px + min(2%,3em)*var(--a))}a>b,c:not(.d)::before{font:bold 1em/2 'x',serif;margin:1px auto}}/*c*/#e[f='g' i]{color:rgb(1 2 3/4%)!important;background:url(x y)}é\\41 ";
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

#[test]
fn pseudo_elements_have_their_own_style() {
    let css = "#t{color:red} #t::before{content:'a' attr(id);color:green} #t:after{color:green} \
               #t::before b,:not(#t::after){color:green}";
    let style = style_of(css, "<p id=t>");
    let parts = style.parts.clone().unwrap();
    assert_eq!((style.color, parts.before.as_ref().unwrap().color), (RED, GREEN));
    // Without content there is no box.
    assert!(parts.after.is_none());
}

#[test]
fn layers_come_in_the_order_they_are_named() {
    let color = |css: &str| style_of(css, "<p id=t>").color;
    assert_eq!(color("@layer a{#t{color:red}} @layer b{p{color:green}}"), GREEN);
    assert_eq!(color("@layer b,a; @layer a{p{color:green}} @layer b{#t{color:red}}"), GREEN);
    assert_eq!(color("p{color:green} @layer{#t{color:red}}"), GREEN);
    assert_eq!(color("@layer a{p{color:green!important}} @layer b{p{color:red!important}}"), GREEN);
    assert_eq!(color("@layer a{p{color:green} @layer b{#t{color:red}}}"), GREEN);
    // Those with a name that is not one are not there at all.
    for name in ["1", "a.1", "-", "a . b", "a b", "a, b"] {
        assert_eq!(
            color(&format!("p{{color:green}} @layer {name} {{#t{{color:red!important}}}}")),
            GREEN,
            "{name}"
        );
        let css = format!("@layer b, c, {name} x; @layer c{{p{{color:red}}}} @layer b{{p{{color:green}}}}");
        assert_eq!(color(&css), GREEN, "{name}");
    }
}

#[test]
fn only_rules_that_end_by_themselves_keep_their_text() {
    use spook_css::{rule_text, rule_texts};
    let source = |css: &str| rule_text(css).unwrap().source;
    for css in ["@import 'a.css';", "p { margin: calc(1px) }", "@media print { p { color: red } }"] {
        assert_eq!(source(css), css);
        assert_eq!(rule_texts(css)[0].source, css);
    }
    for css in ["@import 'a.css'", "@layer a", "p { color: red", "@media print { p { color: red }"] {
        assert_eq!(source(css), "", "{css}");
        assert_eq!(rule_texts(css)[0].source, "", "{css}");
    }
}

#[test]
fn imports_come_first() {
    let found =
        imports("@charset 'a'; @import 'a.css' layer(b) print; @import url(c.css); p{} @import 'd.css';");
    let urls: Vec<_> = found.iter().map(|import| import.url.as_str()).collect();
    assert_eq!(urls, ["a.css", "c.css"]);
    assert_eq!(found[0].wrappers, ["layer b", "media print"]);
    let found =
        imports("@layer a, b.c; @import 'x.css'; @import 'y.css'; @layer d; @layer e; @import 'z.css';");
    let before: Vec<&str> = found.iter().map(|import| import.before.as_str()).collect();
    assert_eq!(before, ["@layer a, b.c;", "", "@layer d;@layer e;"]);
    assert_eq!(imports("@import 'a.css' layer(a b);")[0].wrappers, ["media layer(a b)"]);
}

#[test]
fn addresses_are_relative_to_their_style_sheet() {
    let sheet = parse_stylesheet_at("#t{list-style:url(a.png)}", &|address| Some(format!("x/{address}")));
    let doc = spook_html::parse("<p id=t>");
    let styles =
        StyleEngine::new([sheet.clone().into()])
            .style(&doc, (doc.root(), None), VIEWPORT, &|font, _| font.size);
    let image = styles[&find(&doc, "t")].list_image.as_deref();
    assert_eq!(image, Some(&spook_css::image::Image::Url("x/a.png".into())));
}

#[test]
fn counter_styles() {
    let css = "@counter-style dice{system:additive;additive-symbols:6 F,5 E,1 A;suffix:')'}\
               @counter-style loop{system:extends loop;prefix:'<'}\
               @counter-style pad{system:numeric;symbols:'0' '1';pad:4 '0';range:0 infinite}\
               @counter-style stars{system:symbolic;symbols:'*'}";
    let styles = StyleEngine::new([parse_stylesheet(css).into()]).counter_styles(VIEWPORT);
    let write = |name: &str, value| styles.write(&ListStyle::Named(name.into()), value);
    assert_eq!([write("dice", 12), write("dice", 7), write("dice", -1)], ["FF", "FA", "-1"]);
    assert_eq!([write("pad", 5), write("pad", -5), write("stars", 1_000_000)], ["0101", "-5", "1000000"]);
    assert_eq!([write("lower-roman", 1994), write("Lower-Alpha", 28)], ["mcmxciv", "ab"]);
    assert_eq!([write("simp-chinese", 1010), write("simp-chinese", 12)], ["一千零一十", "十二"]);
    assert_eq!([write("ethiopic-numeric", 100), write("nothing", 3)], ["፻", "3"]);
    assert_eq!(styles.marker(&ListStyle::Named("dice".into()), 1).as_deref(), Some("A)"));
    assert_eq!(styles.marker(&ListStyle::Named("loop".into()), 1).as_deref(), Some("<1. "));
}

#[test]
fn east_asian_counters_go_on_after_9999() {
    let styles = StyleEngine::new([]).counter_styles(VIEWPORT);
    let write = |name: &str, value| styles.write(&ListStyle::Named(name.into()), value);
    for (value, text) in [
        (0, "零"),
        (1010, "一千零一十"),
        (10_000, "一万"),
        (10_010, "一万零十"),
        (11_000, "一万一千"),
        (201_000, "二十万一千"),
        (100_000_001, "一亿零一"),
        (100_001_000, "一亿零一千"),
        (100_100_000, "一亿零十万"),
        (1_000_000_000, "十亿"),
        (i32::MIN, "负二十一亿四千七百四十八万三千六百四十八"),
    ] {
        assert_eq!(write("simp-chinese-informal", value), text);
    }
    assert_eq!(write("trad-chinese-formal", 10_010), "壹萬零壹拾");
    assert_eq!(write("japanese-informal", 1_001_000), "百万千");
    assert_eq!(write("japanese-formal", 100_010_001), "壱億壱萬壱");
    assert_eq!(write("korean-hangul-formal", 12_345), "일만 이천삼백사십오");
    assert_eq!(write("korean-hanja-formal", 100_000_001), "壹億 壹");
    assert_eq!(write("korean-hanja-informal", 10_001), "萬 一");
}

#[test]
fn counter_styles_that_extend_each_other_extend_decimal() {
    let css = "@counter-style a{system:extends b;prefix:a}@counter-style b{system:extends c;suffix:b}\
               @counter-style c{system:extends b;pad:2 c}@counter-style bad{symbols:'x' inherit}\
               @counter-style marks{system:alphabetic;symbols:a\\301  a\\300;pad:3 o}";
    let styles = StyleEngine::new([parse_stylesheet(css).into()]).counter_styles(VIEWPORT);
    let marker = |name: &str| styles.marker(&ListStyle::Named(name.into()), 1).unwrap();
    assert_eq!(["a", "b", "c", "bad"].map(marker), ["a1b", "1b", "c1. ", "1. "]);
    assert_eq!(styles.write(&ListStyle::Named("marks".into()), 1), "ooa\u{301}");
}

#[test]
fn accent_colors() {
    let look = |css: &str, names: [&str; 3]| {
        let css = format!("#p {{ color: #261200 }} {css}");
        let style = style_of(&css, "<div id=p><div id=t>");
        names.map(|name| style.value_text(name).unwrap()).join(" ")
    };
    let all = ["accent-color", "fill", "background-color"];
    let uses = "fill: AccentColor; background-color: AccentColorText";
    assert_eq!(look("#t { accent-color: auto auto }", all), "auto rgb(0, 0, 0) rgba(0, 0, 0, 0)");
    assert_eq!(look(&format!("#t {{ {uses} }}"), all), "auto rgb(0, 117, 255) rgb(255, 255, 255)");
    let orange = format!("#p {{ accent-color: orange }} #t {{ {uses} }}");
    assert_eq!(look(&orange, all), "rgb(255, 165, 0) rgb(255, 165, 0) rgb(0, 0, 0)");
    // In itself it is that of the parent, which may go by the text there.
    let nested = |parent: &str, own: &str| {
        look(
            &format!("#p {{ accent-color: {parent} }} #t {{ color: red; accent-color: {own}; {uses} }}"),
            all,
        )
    };
    let brown = "rgb(38, 18, 0) rgb(38, 18, 0) rgb(255, 255, 255)";
    assert_eq!(nested("currentcolor", "AccentColor"), brown);
    assert_eq!(nested("#261200", "AccentColor"), brown);
    assert_eq!(nested("#261200", "AccentColorText"), "rgb(255, 255, 255) rgb(255, 255, 255) rgb(0, 0, 0)");
    assert_eq!(nested("blue", "currentcolor"), "rgb(255, 0, 0) rgb(255, 0, 0) rgb(0, 0, 0)");
    // Each going by the other ends at the color of the parent.
    let circle = format!(
        "#p {{ accent-color: blue }} #t {{ color: AccentColor; accent-color: currentcolor; {uses} }}"
    );
    assert_eq!(
        look(&circle, ["color", "fill", "accent-color"]),
        "rgb(38, 18, 0) rgb(38, 18, 0) rgb(38, 18, 0)"
    );
    let typed = "@property --c { syntax: '<color>'; inherits: false; initial-value: red }
        #t { accent-color: lime; --c: AccentColor; fill: var(--c) }";
    assert_eq!(look(typed, ["--c", "fill", "color"]), "rgb(0, 255, 0) rgb(0, 255, 0) rgb(38, 18, 0)");
    // Old names of colors know the scheme, too.
    let dark = "#t { color-scheme: dark; fill: Menu; background-color: WindowText }";
    assert_eq!(look(dark, all), "auto rgb(18, 18, 18) rgb(255, 255, 255)");
}

#[test]
fn languages() {
    let color = |css: &str| style_of(css, "<div lang=de-Latn-CH><p id=t>").color;
    assert_eq!(color(":lang(de){color:red}"), RED);
    assert_eq!(color("p:lang('*-ch'){color:red}"), RED);
    assert_eq!(color(":lang(d){color:red}"), Color::BLACK);
}

#[test]
fn color_spaces() {
    let color = |css: &str| Color::from_css(css);
    assert_eq!(color("oklch(51.975% 0.17686 142.495)"), Some(GREEN));
    assert_eq!(color("lab(46.2775% -47.5621 48.5837)"), Some(GREEN));
    assert_eq!(color("color(display-p3 0.21604 0.49418 0.13151)"), Some(GREEN));
    assert_eq!(color("hwb(120 0% 49.8039%)"), Some(GREEN));
    assert_eq!(color("color-mix(in srgb, red, blue 25%)"), Some(Color::rgb(191, 0, 64)));
    assert_eq!(color("rgb(from red g calc(r / 2) b)"), Some(Color::rgb(0, 128, 0)));
    assert_eq!(color("color-mix(in hsl longer hue, red, lime)"), Some(Color::rgb(0, 0, 255)));
    assert_eq!(color("rgb(255, 0, 0%)"), None);
    assert_eq!(color("oklch(1, 2, 3)"), None);
    assert_eq!(
        style_of("p{color:color-mix(in srgb,currentcolor,red)}", "<div style=color:#00f><p id=t>").color,
        Color::rgb(128, 0, 128)
    );
    // Deeply nested colors are refused rather than followed.
    assert_eq!(color(&format!("{}red", "color-mix(in lab,red,".repeat(9999))), None);
}

#[test]
fn backgrounds() {
    let background = |css: &str| style_of(&format!("#t{{background:{css}}}"), "<p id=t>").background.clone();
    let layers =
        background("url(a) right 10px top/cover no-repeat, linear-gradient(red, blue) content-box red");
    let first = layers.layer(0).unwrap();
    assert_eq!([first.at[0].resolve(50.0), first.at[1].resolve(50.0)], [40.0, 0.0]);
    assert_eq!((first.repeat, first.size), ([background::Repeat::No; 2], &background::BackgroundSize::Cover));
    assert_eq!(layers.color_clip(), background::BoxArea::Content);
    // A color is only allowed in the last layer.
    assert!(!background("red, url(a)").is_visible());
    assert!(!background("linear-gradient(red, 10%)").is_visible());
}

#[test]
fn old_gradients_come_from_where_they_say() {
    let text = |image: &str| {
        let style = style_of(&format!("#t{{background-image:{image}}}"), "<p id=t>");
        style.value_text("background-image").unwrap()
    };
    let same = [
        ("-webkit-linear-gradient(red, blue)", "linear-gradient(red, blue)"),
        (
            "-webkit-linear-gradient(top, red 20%, blue 30px)",
            "linear-gradient(to bottom, red 20%, blue 30px)",
        ),
        ("-webkit-linear-gradient(left, red, blue)", "linear-gradient(to right, red, blue)"),
        ("-webkit-linear-gradient(90deg, red, blue)", "linear-gradient(0deg, red, blue)"),
        (
            "-webkit-repeating-linear-gradient(0, red, blue 9px)",
            "repeating-linear-gradient(90deg, red, blue 9px)",
        ),
        ("-webkit-radial-gradient(red, blue)", "radial-gradient(red, blue)"),
        (
            "-webkit-radial-gradient(left top, circle contain, red, blue)",
            "radial-gradient(circle closest-side at left top, red, blue)",
        ),
        (
            "-webkit-radial-gradient(1px 2px, 3% 4%, red, blue)",
            "radial-gradient(3% 4% at 1px 2px, red, blue)",
        ),
        (
            "-webkit-gradient(radial, 5 5, 10, 5 5, 20, from(red), to(blue))",
            "radial-gradient(20px at 5px 5px, red 10px, blue 20px)",
        ),
    ];
    for (old, new) in same {
        assert_eq!(text(old), text(new), "{old}");
        assert_ne!(text(old), "none", "{old}");
    }
    // Those between two corners have no other name.
    let corners = "-webkit-linear-gradient(left top, rgb(255, 0, 0) 0%, rgb(0, 0, 255) 100%)";
    assert_eq!(text(corners), corners);
    let words = "-webkit-gradient(linear, left top, right bottom, to(blue), from(red))";
    assert_eq!(text(words), corners);
    let points = "-webkit-gradient(linear, 0 0, 0 100%, color-stop(0.5, red), to(blue))";
    let written = "-webkit-gradient(linear, 0 0, 0 100%, color-stop(50%, rgb(255, 0, 0)), color-stop(100%, rgb(0, 0, 255)))";
    assert_eq!((text(points).as_str(), text(written).as_str()), (written, written));
    for wrong in [
        "-webkit-linear-gradient(to top, red, blue)",
        "-webkit-linear-gradient(top bottom, red, blue)",
        "-webkit-linear-gradient(red)",
        "-webkit-linear-gradient(red, 50%, blue)",
        "-webkit-radial-gradient(1px 2px, 3% 4% red, blue)",
        "-webkit-radial-gradient(1px 2px, -3% 4%, red, blue)",
        "-webkit-conic-gradient(red, blue)",
        "-webkit-gradient(linear, 0 0, 0 9)",
    ] {
        assert_eq!(text(wrong), "none", "{wrong}");
    }
}

#[test]
fn tables_have_the_color_of_the_body_in_quirks_mode() {
    let html = "<div><table id=t><td>x</table></div>";
    let color = |mode: &str, css: &str| {
        style_of(&format!("body{{color:green}} div{{color:red}} {css}"), &format!("{mode}{html}")).color
    };
    assert_eq!(color("<!doctype html>", ""), RED);
    assert_eq!(color("", ""), GREEN);
    // Whatever a page says about it counts.
    assert_eq!(color("", "table{color:inherit}"), RED);
    assert_eq!(color("", "table{color:blue}"), Color::rgb(0, 0, 255));
    let cell = style_of("body{color:green} div{color:red}", "<div><table><td id=t>x</table></div>");
    assert_eq!(cell.color, GREEN);
}

#[test]
fn transforms() {
    let matrix = |css: &str| {
        let style = style_of(&format!("#t{{{css}}}"), "<p id=t>");
        style.transform.as_ref().map(|transform| transform.matrix(100.0, 50.0))
    };
    assert_eq!(matrix("translate:10px 50%"), Some([1.0, 0.0, 0.0, 1.0, 10.0, 25.0]));
    assert_eq!(matrix("transform:rotate(90deg);transform-origin:0 0"), Some([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]));
    assert_eq!(matrix("transform:scale(2) translateX(5px)"), Some([2.0, 0.0, 0.0, 2.0, -40.0, -25.0]));
    assert_eq!(matrix("transform:rotateY(180deg);backface-visibility:hidden"), Some([0.0; 6]));
    assert_eq!(matrix("transform:scale(2,)"), None);
}

#[test]
fn positions_among_siblings() {
    let color = |css: &str| style_of(css, "<b></b><p></p><p id=t></p><b></b><p></p><p></p>").color;
    assert_eq!(color("p:nth-child(3):nth-last-child(4):nth-of-type(2):nth-last-of-type(3){color:red}"), RED);
    assert_eq!(color("p:nth-child(2){color:red}"), Color::BLACK);
}

#[test]
fn text_decorations_apply_to_descendants() {
    let lines = |css: &str| {
        let style = style_of(css, "<p id=p><b><i id=t>");
        let colors = |list: &Rc<[decoration::AppliedDecoration]>| {
            list.iter().map(|line| line.color.r).collect::<Vec<_>>()
        };
        style.decorations.as_ref().map(colors).unwrap_or_default()
    };
    let outer = "#p{text-decoration:underline #010000}";
    assert_eq!(lines(outer), [1]);
    assert_eq!(lines(&format!("{outer} b{{text-decoration:none}}")), [1]);
    assert_eq!(lines(&format!("{outer} b{{text-decoration:2px overline wavy;color:#020000}}")), [1, 2]);
    assert_eq!(lines(&format!("{outer} b{{display:inline-block}}")), []);
    assert_eq!(lines("b{text-decoration:underline;display:contents}"), []);
    // Everything has to make sense.
    assert_eq!(lines("b{text-decoration:underline underline}"), []);
    assert_eq!(lines("b{text-decoration:underline 1px 2px}"), []);
}

#[test]
fn font_faces_read_their_descriptors() {
    use spook_css::font::FontSource;
    let sheet = parse_stylesheet(
        "@font-face { font-family: 'My Font'; font-weight: 700 300; unicode-range: U+4??, u+1e3-1f0;
           size-adjust: 150%; font-style: bogus; font-display: optional; font-display: never;
           src: url(a.eot) format(embedded-opentype), local(Some Font), url('b.woff2') format('woff2') }
         @font-face { font-family: missing-source }
         @media (min-width: 5000px) { @font-face { font-family: b; src: url(b) } }",
    );
    let engine = StyleEngine::new([sheet.clone().into()]);
    let faces: Vec<_> = engine.font_faces(Viewport::screen(800.0, 600.0)).collect();
    let [face] = faces[..] else { panic!("{faces:?}") };
    assert_eq!(face.family, "my font");
    assert_eq!(face.weight, Some([300, 700]));
    assert_eq!(face.ranges, [[0x400, 0x4ff], [0x1e3, 0x1f0]]);
    assert_eq!(face.size_adjust, 1.5);
    assert_eq!(face.display, spook_css::font::FontDisplay::Optional);
    let sources = [FontSource::Local("Some Font".into()), FontSource::Url("b.woff2".into())];
    assert_eq!(face.sources, sources);
}

#[test]
fn oblique_letters_keep_their_angle() {
    for (value, wanted) in [
        ("oblique", "oblique"),
        ("oblique 14deg", "oblique 14deg"),
        ("oblique 0.785398165rad", "oblique 45deg"),
        ("oblique -2.5deg", "oblique -2.5deg"),
        ("oblique 0deg", "normal"),
        ("oblique calc(-100deg)", "oblique -90deg"),
        // These are not valid.
        ("oblique 91deg", "italic"),
        ("oblique 0", "italic"),
        ("normal 10deg", "italic"),
    ] {
        let style = style_of(&format!("p {{ font-style: italic; font-style: {value} }}"), "<p id=t>");
        assert_eq!(style.value_text("font-style").as_deref(), Some(wanted), "{value}");
    }
    for (value, wanted) in [
        ("oblique 10deg 500", ("oblique 10deg", 500.0)),
        ("oblique 50", ("oblique", 50.0)),
        ("calc(200 + 300) oblique 45deg", ("oblique 45deg", 500.0)),
        ("oblique 100deg", ("normal", 400.0)),
    ] {
        let style = style_of(&format!("p {{ font: {value} 24px a }}"), "<p id=t>");
        assert_eq!(
            (style.value_text("font-style").as_deref(), style.font_weight),
            (Some(wanted.0), wanted.1)
        );
    }
    let [upright, leaning, italic] = ["normal", "oblique 10deg", "italic"]
        .map(|value| style_of(&format!("p {{ font-style: {value} }}"), "<p id=t>"));
    let mut style = (*upright).clone();
    style.mix(Longhand::FontStyle, &upright, &leaning, mix::How::Between(0.3));
    assert_eq!(style.value_text("font-style").as_deref(), Some("oblique 3deg"));
    // Nothing is between those.
    style.mix(Longhand::FontStyle, &upright, &italic, mix::How::Between(0.3));
    assert_eq!(style.value_text("font-style").as_deref(), Some("normal"));
}

#[test]
fn faces_say_how_far_they_lean() {
    use spook_css::FontStyle::{Italic, Normal, Oblique};
    use spook_css::font::FaceStyle;
    let face = |style: &str| {
        let css = format!("font-family: a; src: url(a); font-style: {style}");
        spook_css::parse_font_face(&css, &|address| Some(address.to_owned())).unwrap()
    };
    for (style, wanted) in [
        ("auto", None),
        ("italic 10deg", None),
        ("oblique 10", None),
        ("oblique 100deg", None),
        ("normal", Some(FaceStyle::Normal)),
        ("oblique 0deg", Some(FaceStyle::Normal)),
        ("italic", Some(FaceStyle::Italic)),
        ("oblique", Some(FaceStyle::Oblique([14.0; 2]))),
    ] {
        assert_eq!(face(style).style, wanted, "{style}");
    }
    let Some(FaceStyle::Oblique([low, high])) = face("oblique 20deg -10deg").style else { panic!() };
    assert!((low + 10.0).abs() < 0.01 && (high - 20.0).abs() < 0.01);
    let faces = ["normal", "italic", "oblique 5deg 10deg", "oblique -20deg"].map(face);
    for (wanted, best) in
        [(Normal, 0), (Italic, 1), (Oblique(None), 2), (Oblique(Some(-9000)), 3), (Oblique(Some(7000)), 2)]
    {
        let nearest = (0..faces.len()).min_by_key(|index| faces[*index].style_distance(wanted));
        assert_eq!(nearest, Some(best), "{wanted:?}");
    }
    assert!(faces[1].style_distance(Oblique(None)) < faces[0].style_distance(Oblique(None)));
}

#[test]
fn host_selectors_do_not_invalidate_a_list() {
    let color = |css: &str| style_of(css, "<p id=t>").color.r;
    assert_eq!(color(":root, :host { --c: #070000 } p { color: var(--c) }"), 7);
    assert_eq!(color(":host(.a), :host-context(.b), p { color: #070000 }"), 7);
    assert_eq!(color(":host, :host(*) { color: #070000 }"), 0);
    assert_eq!(color(":host(.a, .b), p { color: #070000 }"), 0);
    assert_eq!(color(":host(.a .b), p { color: #070000 }"), 0);
}

#[test]
fn margins_of_a_page_from_attributes() {
    let page = "<body id=t topmargin=1 marginwidth=2 leftmargin=3 bottommargin=x>";
    let margin = &style_of("", page).margin;
    let sides = [&margin.top, &margin.right, &margin.bottom, &margin.left].map(|side| side.resolve(0.0));
    assert_eq!(sides, [Some(1.0), Some(2.0), Some(1.0), Some(2.0)]);
}

#[test]
fn old_attributes_have_a_style() {
    let value = |html: &str, name: &str| style_of("", html).value_text(name).unwrap();
    for (html, name, expected) in [
        // Lengths start with a digit, and some may be parts.
        ("<img id=t width=' 0200.25in'>", "width", "200.25px"),
        ("<img id=t width=20.%>", "width", "20%"),
        ("<img id=t width=.5>", "width", "auto"),
        ("<img id=t width=+5>", "width", "auto"),
        ("<img id=t border=+7.9%>", "border-top-width", "7px"),
        ("<table id=t width=0>", "width", "auto"),
        ("<table id=t height=0>", "height", "0px"),
        ("<table><td id=t height=0%>", "height", "auto"),
        ("<img id=t width=10 height=20>", "aspect-ratio", "auto 10 / 20"),
        ("<img id=t width=0 height=1>", "aspect-ratio", "auto 0 / 1"),
        ("<img id=t width=10% height=1>", "aspect-ratio", "auto"),
        ("<canvas id=t width=10.5 height=20%>", "aspect-ratio", "auto 10 / 20"),
        ("<iframe id=t frameborder=no></iframe>", "border-top-width", "0px"),
        ("<iframe id=t frameborder=1></iframe>", "border-top-width", "2px"),
        ("<iframe id=t hspace=9></iframe>", "margin-left", "0px"),
        ("<hr id=t>", "border-top-style", "inset"),
        ("<hr id=t size=5>", "height", "3px"),
        ("<hr id=t size=1>", "border-bottom-width", "0px"),
        ("<hr id=t size=5 noshade>", "border-left-width", "2.5px"),
        ("<hr id=t color=transparent>", "color", "rgb(128, 128, 128)"),
        ("<hr id=t color=transparent>", "border-top-style", "solid"),
        // Nearly any text is a color.
        ("<font id=t color='#abc'>", "color", "rgb(170, 187, 204)"),
        ("<font id=t color=abc>", "color", "rgb(10, 11, 12)"),
        ("<font id=t color=chucknorris>", "color", "rgb(192, 0, 0)"),
        ("<font id=t color=ReD>", "color", "rgb(255, 0, 0)"),
        ("<font id=t color=' '>", "color", "rgb(0, 0, 0)"),
        ("<img id=t align=AbsBottom>", "vertical-align", "bottom"),
        ("<img id=t align=bottom>", "vertical-align", "baseline"),
        ("<img id=t align=middle>", "vertical-align", "-webkit-baseline-middle"),
        ("<i id=t align=center>", "text-align", "start"),
        // Headings are in the center if nothing else is said.
        ("<table><th id=t>", "text-align", "center"),
        ("<table><tr align=right><th id=t>", "text-align", "-webkit-right"),
        ("<table bordercolor=red><td id=t>", "border-top-color", "rgb(255, 0, 0)"),
        ("<ul dir=rtl><li id=t dir=ltr>", "text-align", "right"),
        ("<b><b id=t>", "font-weight", "900"),
        ("<table><form id=t style='display:block!important'></form></table>", "display", "none"),
        ("<input id=t type=hidden style='display:block'>", "display", "none"),
    ] {
        assert_eq!(value(html, name), expected, "{html}");
    }
    // A picture is as large as the source that it comes from says.
    let picture = "<picture><source srcset=a media='(max-width: 1px)' width=1><source srcset=b width=7 height=9>\
        <img id=t width=3></picture>";
    assert_eq!([value(picture, "width"), value(picture, "height")], ["7px", "9px"]);
}

#[test]
fn svg_attributes_are_weaker_than_any_rule() {
    let page = "<svg><g fill=red stroke-width=3><circle id=t r=5 cx='10%' stroke-width=4></g></svg>";
    let style = style_of("", page);
    assert_eq!(style.svg.color(SvgProperty::Fill, Color::BLACK), Color { r: 255, ..Color::BLACK });
    assert_eq!(style.svg.length(SvgProperty::Cx, 50.0), Some(5.0));
    assert_eq!(style.svg.length(SvgProperty::StrokeWidth, 0.0), Some(4.0));
    let style = style_of("* { r: 7px }", page);
    assert_eq!(style.svg.length(SvgProperty::R, 0.0), Some(7.0));
    let adjusted = "<svg><text id=t font-size-adjust=0.5></text></svg>";
    assert_eq!(style_of("", adjusted).value_text("font-size-adjust").as_deref(), Some("0.5"));
}

#[test]
fn only_html_ignores_the_case_of_names() {
    let page = "<svg><linearGradient id=t viewBox='0 0 1 1'></svg>";
    let color = |css: &str| style_of(css, page).color.r;
    assert_eq!(color("linearGradient { color: #070000 }"), 7);
    assert_eq!(color("lineargradient { color: #070000 }"), 0);
    assert_eq!(color("[viewBox] { color: #070000 }"), 7);
    assert_eq!(style_of("P[TITLE] { color: #070000 }", "<p id=t title=a>").color.r, 7);
}

#[test]
fn shadow_trees_have_their_own_rules() {
    let mut document = spook_html::parse(
        "<x-a class=on part=out><template shadowrootmode=open><p part='one two'>p</p>\
         <x-b exportparts='deep: far'><template shadowrootmode=open><i part=deep>i</i></template></x-b>\
         <slot><b>fallback</b></slot></template><p id=light>q</p><em slot=none>none</em></x-a><p>page</p>",
    );
    let find = |document: &Document, root: NodeId, name: &str| {
        let all = document.shadow_including_descendants(root);
        all.into_iter().find(|n| document.element(*n).is_some_and(|e| e.name == name)).unwrap()
    };
    let [host, inner] = ["x-a", "x-b"].map(|name| find(&document, document.root(), name));
    let [outer_root, inner_root] = [host, inner].map(|n| document.shadow_root(n).unwrap());
    let [inside, deep] = [find(&document, outer_root, "p"), find(&document, inner_root, "i")];
    let light = document.element_by_id(document.root(), "light").unwrap();
    let page = parse_stylesheet(
        "p { width: 1px } x-a { height: 2px; top: 1px } x-a::part(two) { height: 3px } x-a::part(far) { height: 4px }
         :host { left: 9px } x-a p[part] { left: 9px } #light { left: 5px }",
    );
    let shadow = parse_stylesheet(
        "p { left: 1px } :host(.on) { width: 7px; height: 9px; top: 5px !important } :host(.off) { left: 9px }
         .on { left: 9px } :host > p { top: 6px } ::slotted(p) { top: 8px; left: 9px } :host p::slotted(p) { width: 9px }
         p[part=one] { left: 9px } :host-context(body) i { width: 9px }",
    );
    let engine =
        StyleEngine::with_shadows([(page.into(), None)], [(outer_root, vec![(shadow.into(), None)])]);
    let styles = engine.style(&document, (document.root(), None), VIEWPORT, &|font, _| font.size);
    let of =
        |id: NodeId| ["width", "height", "left", "top"].map(|name| styles[&id].value_text(name).unwrap());
    assert_eq!(of(host), ["7px", "2px", "auto", "5px"]);
    assert_eq!(of(inside), ["auto", "3px", "1px", "6px"]);
    assert_eq!(of(light), ["1px", "auto", "5px", "8px"]);
    assert_eq!(of(deep), ["auto", "4px", "auto", "auto"]);
    // What is in no slot does not show, nor does what a slot has for want of anything.
    assert!(styles.get(&find(&document, host, "em")).is_none());
    let fallback = find(&document, outer_root, "b");
    assert!(styles.get(&fallback).is_none());
    document.detach(light);
    assert_eq!(document.flat_parent(fallback), document.parent(fallback));
}

#[test]
fn elements_are_light_or_dark() {
    let look = |css: &str, dark: bool| {
        let viewport = Viewport { dark, ..VIEWPORT };
        let style = style_in(css, "<div id=t>", viewport);
        (style.dark, style.color)
    };
    // Pages that say nothing are light, whatever the user likes.
    let css = "@media (prefers-color-scheme: dark) { #t { width: 1px } }";
    assert_eq!(look(css, true), (false, Color::BLACK));
    assert_eq!(
        style_in(css, "<div id=t>", Viewport { dark: true, ..VIEWPORT }).width,
        Size::Fixed(LengthPercentage::Px(1.0))
    );
    for (scheme, light, dark) in [
        ("light dark", false, true),
        ("dark", true, true),
        ("light", false, false),
        ("only dark", true, true),
        ("nice", false, false),
    ] {
        let css = format!(":root {{ color-scheme: {scheme} }}");
        let color = |dark| if dark { Color::WHITE } else { Color::BLACK };
        assert_eq!(look(&css, false), (light, color(light)), "{scheme}");
        assert_eq!(look(&css, true), (dark, color(dark)), "{scheme}");
    }
    // A page says what `normal` means everywhere in it.
    let markup = "<meta name=color-scheme content=dark><div style='color-scheme: light'><p id=t>";
    let of_page =
        |css: &str| (style_of(css, markup).dark, style_of(css, markup).value_text("color-scheme").unwrap());
    assert_eq!(of_page("#t { color-scheme: normal }"), (true, "normal".into()));
    assert_eq!(
        of_page("#t { color-scheme: initial } :root { color-scheme: only light }"),
        (true, "normal".into())
    );
    assert_eq!(of_page("#t { color: red }"), (false, "light".into()));
    // Colors know where they are, also in other values and through variables.
    let sides = "#t { color-scheme: dark; --c: light-dark(red, green); color: var(--c);
        background: linear-gradient(light-dark(red, green), Canvas); box-shadow: 0 0 1px light-dark(red, green) }";
    let style = style_of(sides, "<div id=t>");
    assert_eq!(style.color, GREEN);
    assert_eq!(style.shadows.as_ref().unwrap()[0].color, Some(GREEN));
    assert_eq!(style_of("#t { color: red; color: light-dark(green) }", "<div id=t>").color, RED);
    assert_eq!(style_of("#t { color: red; color: light-dark(green, no-color) }", "<div id=t>").color, RED);
    for (image, is_valid) in [("url(a.png)", true), ("'a.png'", false)] {
        let css = format!("#t {{ background-image: image-set(light-dark({image}, {image}) 1x) }}");
        assert_eq!(style_of(&css, "<div id=t>").background.images.is_empty(), !is_valid, "{image}");
    }
    // Names of other things stay what they are.
    let family = style_of("#t { font-family: Canvas, Field }", "<div id=t>").font_family.clone();
    assert_eq!(format!("{family:?}").matches("Canvas").count(), 1);
}

#[test]
fn pages_have_styles() {
    let css = "p{color:red} @media print{p{color:green}} @media screen{@page{size:1px}} @page{size:landscape;margin:1in}
        @page :first{margin-top:0} @page a{size:4in;width:1in!important} @page{width:2in;@top-left{color:green}}
        @page a:left{page-orientation:rotate-left}";
    let doc = spook_html::parse("<p id=t style='page:a'><b id=b>");
    let engine = StyleEngine::new([parse_stylesheet(css).into()]);
    let viewport = Viewport { paper: Some([800.0, 600.0]), ..VIEWPORT };
    let page = |index: usize, name: Option<&str>| {
        let page = page::PageFacts { index, name, ..Default::default() };
        engine.page_style(page, &ComputedStyle::default(), [300.0, 500.0], viewport, &|_, _| 8.0)
    };
    let first = page(0, None);
    assert_eq!((first.size, first.turns), ([500.0, 300.0], 0));
    assert_eq!(first.style.margin.top, Size::Fixed(LengthPercentage::Px(0.0)));
    assert_eq!(first.style.margin.left, Size::Fixed(LengthPercentage::Px(96.0)));
    assert_eq!(first.boxes.len(), 1);
    // The first page is on the right.
    let second = page(1, Some("a"));
    assert_eq!((second.size, second.turns), ([384.0, 384.0], -1));
    assert_eq!(second.style.width, Size::Fixed(LengthPercentage::Px(96.0)));
    let styles = engine.style(&doc, (doc.root(), None), viewport, &|_, _| 8.0);
    assert_eq!(styles[&find(&doc, "t")].color, GREEN);
    // Children are on the same page, but do not say so themselves.
    let child = &styles[&find(&doc, "b")];
    assert_eq!(child.page.as_deref(), Some("a"));
    assert_eq!(child.value_text("page").as_deref(), Some("auto"));
}

#[test]
fn rules_for_pages_have_layers() {
    let sheet = |css: &str| Rc::new(parse_stylesheet(css));
    let first = sheet("@layer a, b; @layer b { @page { margin-top: 2px } }");
    let second = sheet("@layer a { @page { margin-top: 1px; margin-left: 1px } }");
    let last = sheet("@page { margin-top: 3px }");
    let mut engine = StyleEngine::new([first.clone(), second.clone()]);
    let margins = |engine: &StyleEngine| {
        let page = page::PageFacts::default();
        let style = engine.page_style(page, &ComputedStyle::default(), [300.0; 2], VIEWPORT, &|_, _| 8.0);
        [&style.style.margin.top, &style.style.margin.left].map(|margin| margin.resolve(0.0))
    };
    assert_eq!(margins(&engine), [Some(2.0), Some(1.0)]);
    // They are the same when style sheets come and go.
    engine.update([last, first, second.clone()].map(|sheet| (sheet, None)).into(), Vec::new());
    assert_eq!(margins(&engine), [Some(3.0), Some(1.0)]);
    engine.update(vec![(second, None)], Vec::new());
    assert_eq!(margins(&engine), [Some(1.0), Some(1.0)]);
}

#[test]
fn zoom() {
    let css = "#a { zoom: 2; font-size: 10px; width: 3em; line-height: 15px; padding: 1vw } \
               #b { zoom: 150%; height: 1rem; margin-left: inherit; border: solid } \
               #c { zoom: 0; transform: translate(5px, 50%) }";
    let html = "<div id=a><p id=b><i id=c>";
    let doc = spook_html::parse(html);
    let engine = StyleEngine::new([Rc::new(parse_stylesheet(css))]);
    let styles = engine.style(&doc, (doc.root(), None), VIEWPORT, &|_, _| 8.0);
    let of = |id: &str| &styles[&find(&doc, id)];
    let (a, b, c) = (of("a"), of("b"), of("c"));
    assert_eq!([a, b, c].map(|style| style.whole_zoom()), [2.0, 3.0, 3.0]);
    assert_eq!([a, b, c].map(|style| style.font_size), [20.0, 30.0, 30.0]);
    assert_eq!(a.width, Size::Fixed(LengthPercentage::Px(60.0)));
    assert_eq!(b.height, Size::Fixed(LengthPercentage::Px(48.0)));
    assert_eq!(b.border_width.top, 9.0);
    // Scripts do not see any of it.
    let is = |style: &Rc<ComputedStyle>, name: &str, value: &str| {
        assert_eq!(style.without_zoom().value_text(name).as_deref(), Some(value), "{name}");
    };
    is(a, "zoom", "2");
    is(b, "zoom", "1.5");
    is(c, "zoom", "1");
    is(a, "width", "30px");
    is(b, "font-size", "10px");
    is(b, "line-height", "15px");
    is(b, "border-top-width", "3px");
    is(c, "transform", "matrix(1, 0, 0, 1, 5, 0)");
}

#[test]
fn all_but_the_first_summary_inherits_from_the_details_content() {
    let css = "details { color: red } details::details-content { color: green }
               div::details-content { color: green }";
    let html = |t: &str| t.replace("T", "id=t");
    for (body, expected) in [
        ("<details><summary T>a</summary><p>b</p></details>", RED),
        ("<details><summary>a</summary><p T>b</p></details>", GREEN),
        ("<details><p T>b</p><summary>a</summary></details>", GREEN),
        ("<details><summary>a</summary><summary T>b</summary></details>", GREEN),
        ("<details><div><summary T>b</summary></div></details>", GREEN),
    ] {
        assert_eq!(style_of(css, &html(body)).color, expected, "{body}");
    }
    assert!(style_of(css, "<div id=t></div>").details_content().is_none());

    let content = |html: &str, css: &str| style_of(css, html).details_content().unwrap().clone();
    assert!(content("<details id=t>a</details>", "").skips_content());
    assert!(!content("<details id=t open>a</details>", "").skips_content());
    let shown = "::details-content { content-visibility: visible }";
    assert!(!content("<details id=t>a</details>", shown).skips_content());

    // It can have pseudo-elements of its own.
    let css = "::details-content { color: green } ::details-content::before { content: 'x' }
               ::details-content::after { color: red }";
    let content = content("<details id=t>a</details>", css);
    let parts = content.parts.clone().unwrap();
    assert_eq!(parts.before.as_ref().map(|before| before.color), Some(GREEN));
    assert!(parts.after.is_none());
    for selector in ["::before::before", "::details-content::details-content", "::before::details-content"] {
        assert!(parse_selector_list(selector).is_none(), "{selector}");
    }
}

#[test]
fn names_from_webkit_stand_for_the_standard_ones() {
    for (old, now, value) in [
        ("-webkit-margin-start", "margin-left", "7px"),
        ("-webkit-margin-after", "margin-bottom", "7px"),
        ("-webkit-padding-end", "padding-right", "7px"),
        ("-webkit-padding-before", "padding-top", "7px"),
        ("-webkit-logical-width", "width", "7px"),
        ("-webkit-max-logical-height", "max-height", "7px"),
        ("-WEBKIT-text-decoration", "text-decoration-line", "underline"),
    ] {
        let style = style_of(&format!("#t{{{old}:{value}}}"), "<div id=t>");
        assert_eq!(style.value_text(now).as_deref(), Some(value), "{old}");
    }
    let style = |css: &str| style_of(&format!("#t{{{css}}}"), "<div id=t>");
    // They follow the direction of the text, and the last one counts.
    let turned = style("direction:rtl;-webkit-margin-start:3px;margin-inline-end:4px;-webkit-margin-end:5px");
    assert_eq!(turned.value_text("margin-right").unwrap(), "3px");
    assert_eq!(turned.value_text("margin-left").unwrap(), "5px");
    let line = style("-webkit-border-end:2px solid red;-webkit-border-end-width:3px");
    assert_eq!(line.value_text("border-right-width").unwrap(), "3px");
    assert_eq!(line.value_text("border-right-style").unwrap(), "solid");
    let list = declaration_texts("-webkit-margin-start: 2px");
    assert_eq!(write_declarations(&list), "margin-inline-start: 2px;");
    for (name, old, now) in [
        ("width", "-webkit-max-content", "max-content"),
        ("min-width", "-webkit-min-content", "min-content"),
        ("cursor", "-webkit-grab", "grab"),
        ("unicode-bidi", "-webkit-isolate", "isolate"),
    ] {
        assert_eq!(style(&format!("{name}:{old}")).value_text(name).as_deref(), Some(now));
    }
    let ring = style("outline:5px auto -webkit-focus-ring-color");
    assert_eq!(ring.value_text("outline-style").unwrap(), "auto");
    assert_eq!(ring.value_text("outline-color").unwrap(), "rgb(0, 117, 255)");
    // What only phones have is how pages tell them apart.
    for (name, value) in [("-webkit-touch-callout", "none"), ("-webkit-overflow-scrolling", "touch")] {
        assert_eq!(value_text(name, value), None, "{name}");
    }
}

#[test]
fn rules_for_filled_in_fields_keep_the_others_next_to_them() {
    for state in ["-webkit-autofill", "autofill", "-webkit-full-screen"] {
        let style =
            style_of(&format!("#t:{state}, #t{{color:green}} #t:{state}{{color:red}}"), "<input id=t>");
        assert_eq!(style.color, GREEN, "{state}");
    }
}

#[test]
fn only_html_elements_are_hidden_by_an_attribute() {
    let look = |html: &str| {
        let style = style_of("", html);
        (style.display, style.skips_content())
    };
    assert_eq!(look("<div id=t hidden>"), (Display::None, false));
    assert_eq!(look("<div id=t hidden=no>"), (Display::None, false));
    assert_eq!(look("<div id=t hidden=Until-Found>"), (Display::Block, true));
    assert_ne!(look("<svg><rect id=t hidden></rect></svg>").0, Display::None);
}

#[test]
fn announced_changes_contain_what_the_changes_do() {
    // Whether it holds absolute and fixed boxes, and is a stacking context.
    let does = |css: &str, id: &str| {
        let style = style_of(css, &format!("<{id} id=t></{id}>"));
        [style.contains_absolute(), style.contains_fixed(), style.is_stacking_context()]
    };
    for (value, block, inline) in [
        ("position", [true, false, true], [true, false, true]),
        ("filter", [true; 3], [true; 3]),
        ("backdrop-filter", [true; 3], [true; 3]),
        ("-webkit-perspective", [true; 3], [false, false, true]),
        ("view-transition-name", [false, false, true], [false, false, true]),
        ("color", [false; 3], [false; 3]),
    ] {
        let css = format!("div {{ display: block }} #t {{ will-change: {value} }}");
        assert_eq!(does(&css, "div"), block, "{value}");
        assert_eq!(does(&css, "span"), inline, "{value}");
    }
    for value in ["auto, transform", "transform, inherit", "initial, initial", "default", "none"] {
        assert_eq!(value_text("will-change", value), None, "{value}");
    }
}

#[test]
fn containment_is_written_out() {
    for (contain, specified, computed) in [
        ("none", "none", "none"),
        ("content", "content", "content"),
        ("paint layout style", "layout style paint", "content"),
        ("paint size layout style", "size layout style paint", "strict"),
        ("layout inline-size", "inline-size layout", "inline-size layout"),
    ] {
        assert_eq!(value_text("contain", contain).as_deref(), Some(specified));
        let style = style_of(&format!("p{{contain:{contain};content-visibility:auto}}"), "<p id=t>x</p>");
        assert_eq!(style.value_text("contain").as_deref(), Some(computed));
        assert_eq!(style.value_text("content-visibility").as_deref(), Some("auto"));
    }
    for (sizes, expected) in [
        ("5px 5px", Some("5px")),
        ("auto 1px auto 1px", Some("auto 1px")),
        ("1px auto 1px", Some("1px auto 1px")),
        ("auto none", Some("auto none")),
        ("auto", None),
        ("1px 1%", None),
        ("none auto", None),
    ] {
        assert_eq!(value_text("contain-intrinsic-size", sizes).as_deref(), expected);
        let style = style_of(&format!("p{{contain-intrinsic-size:{sizes}}}"), "<p id=t>x</p>");
        let computed = style.value_text("contain-intrinsic-size");
        assert_eq!(computed.as_deref(), expected.or(Some("none")));
    }
}

#[test]
fn computed_text_says_what_was_declared() {
    let html = "<div id=t></div>";
    for (name, declared, computed) in [
        ("mix-blend-mode", "color-dodge", "color-dodge"),
        ("will-change", "Scroll-Position, transform, --Own", "Scroll-Position, transform, --Own"),
        ("will-change", "AUTO", "auto"),
        ("hyphens", "auto", "auto"),
        ("hyphens", "none", "none"),
        ("hyphenate-character", "'/'", "\"/\""),
        ("text-justify", "inter-word", "inter-word"),
        ("text-justify", "distribute", "inter-character"),
        ("text-decoration-skip-ink", "none", "none"),
        ("text-underline-position", "left under", "under left"),
        ("text-underline-position", "right", "right"),
        ("outline-style", "auto", "auto"),
        ("outline-style", "dashed", "dashed"),
        ("font-kerning", "none", "none"),
        ("font-feature-settings", "'tnum', 'dlig' 3, 'tnum' off", "\"dlig\" 3, \"tnum\" 0"),
        ("font-synthesis", "small-caps weight", "weight small-caps"),
        ("font-synthesis-style", "none", "none"),
        ("quotes", "Match-Parent", "match-parent"),
        ("quotes", "'a' ''", "\"a\" \"\""),
        ("quotes", "none", "none"),
    ] {
        let style = style_of(&format!("#t {{ {name}: {declared} }}"), html);
        assert_eq!(style.value_text(name).as_deref(), Some(computed), "{name}: {declared}");
    }
    let initial = style_of("", html);
    for (name, value) in [
        ("mix-blend-mode", "normal"),
        ("will-change", "auto"),
        ("hyphens", "manual"),
        ("hyphenate-character", "auto"),
        ("text-justify", "auto"),
        ("text-decoration-skip-ink", "auto"),
        ("text-underline-position", "auto"),
        ("outline-style", "none"),
        ("font-kerning", "auto"),
        ("font-feature-settings", "normal"),
        ("font-synthesis", "weight style small-caps"),
        ("font-synthesis-weight", "auto"),
    ] {
        assert_eq!(initial.value_text(name).as_deref(), Some(value), "{name}");
    }
    assert_eq!(value_text("text-underline-position", "auto left"), None);
}

#[test]
fn calculations_below_zero_are_clamped_where_literals_are_invalid() {
    for (name, literal, computed) in [
        ("flex-grow", "-2", "0"),
        ("line-height", "-1.5", "0px"),
        ("tab-size", "-3", "0"),
        ("stroke-miterlimit", "-3", "0"),
        ("animation-iteration-count", "-1", "0"),
        ("transition-duration", "-2s", "0s"),
    ] {
        assert_eq!(value_text(name, literal), None, "{name}");
        let style = style_of(&format!("#t {{ {name}: calc({literal}) }}"), "<div id=t></div>");
        assert_eq!(style.value_text(name).as_deref(), Some(computed), "{name}");
    }
}

#[test]
fn first_lines_only_take_what_applies_to_them() {
    let css =
        "#t { font-size: 10px } #t::first-line { color: red; font-size: 2em; margin: 5px; display: block;
        border: 1px solid; vertical-align: 3px; transition: color 1s; opacity: 0.5; word-break: break-all }";
    for display in ["block", "inline", "flex"] {
        let style = style_of(&format!("{css} #t {{ display: {display} }}"), "<p id=t>a");
        let line = style.parts.as_ref().unwrap().first_line.clone().unwrap();
        assert_eq!((line.color, line.font_size, line.opacity), (RED, 20.0, 0.5));
        for (name, value) in [
            ("margin-left", "0px"),
            ("display", "inline"),
            ("border-left-width", "0px"),
            ("transition-duration", "0s"),
            ("word-break", "normal"),
        ] {
            assert_eq!(line.value_text(name).as_deref(), Some(value), "{name} in {display}");
        }
    }
    assert!(style_of("#t::first-line { margin: 5px }", "<p id=t>a").parts.is_none());
}

#[test]
fn first_lines_are_around_what_is_on_them() {
    let on_lines = |css: &str, html: &str| {
        let style = style_of(css, html);
        let lines = style.first_lines().cloned();
        let look = |blocks| lines.as_ref()?.of(blocks).map(|line| (line.color, line.font_size));
        [look(1), look(2)]
    };
    let black = Color::BLACK;
    let css = "p { font-size: 10px } p::first-line { font-size: 2em; color: red } #t { font-size: 3em }";
    // An inline element inherits from the line, and only there.
    let span = "<p><b><span id=t>a</span></b>";
    assert_eq!(style_of(css, span).font_size, 30.0);
    assert_eq!(on_lines(css, span), [Some((RED, 60.0)); 2]);
    assert_eq!(on_lines(&format!("{css} b {{ display: contents }}"), span), [Some((RED, 60.0)); 2]);
    // Other formatting contexts and boxes out of flow have no part in it.
    for display in ["display: inline-block", "float: left", "position: absolute", "display: flex"] {
        assert_eq!(on_lines(&format!("{css} #t {{ {display} }}"), span), [None; 2], "{display}");
    }
    // The first line of a block may be that of the blocks around it as well,
    // whose own first line is the outer one.
    let css = "body { font-size: 10px } div::first-line { font-size: 2em; color: red }";
    let html = "<div><p id=t>a</div>";
    assert_eq!(on_lines(css, html), [Some((RED, 20.0)); 2]);
    let css = format!("{css} #t::first-line {{ font-size: 3em }}");
    assert_eq!(on_lines(&css, html), [Some((black, 30.0)), Some((RED, 60.0))]);
    assert_eq!(on_lines(&css, "<div><p id=t>a</div>".replace("div", "ul").as_str())[1], Some((black, 30.0)));
    assert!(style_of("p { color: red }", span).first_lines().is_none());
}

#[test]
fn first_lines_only_pass_on_what_is_usually_inherited() {
    let css = "p { border: 1px solid green; background: green } p::first-line { color: red; background: red }
        #t { border-color: inherit; background: inherit }";
    let style = style_of(css, "<p><span id=t>a</span>");
    let line = style.first_lines().unwrap().of(1).unwrap();
    assert_eq!((line.color, line.border_color.left, line.background_color), (RED, GREEN, GREEN));
    let css = "p::first-line { color: red } #t::before { content: 'a' } #t::first-letter { font-size: 2em }";
    let style = style_of(css, "<p id=t>a");
    let parts = style.parts.as_ref().unwrap();
    for part in [&parts.before, &parts.first_letter] {
        let part = part.as_ref().unwrap();
        assert_eq!((part.color, part.first_lines().unwrap().of(1).unwrap().color), (Color::BLACK, RED));
    }
}

/// The value of `--a` in an element with some functions around.
fn called(css: &str, own: &str) -> Option<String> {
    let html = "<div id=o><p id=t data-x='var(--x)' data-f='--f()'>";
    style_of(&format!("{css} #o {{ --x: outer }} #t {{ {own} }}"), html).value_text("--a")
}

#[test]
fn functions_of_pages_have_values() {
    for (css, own, value) in [
        ("@function --f() { result: 1px; RESULT: 2px }", "--a: --f()", "2px"),
        (
            "@function --f() { result: 1px; result: 2px !important; color: red; div { result: 3px } }",
            "--a: --f()",
            "1px",
        ),
        (
            "@function --f(--x, --y: 3px) { result: var(--x) var(--y) }",
            "--a: --f({1px, 2px})",
            "1px, 2px 3px",
        ),
        (
            "@function --f(--x <length>) returns <length> { result: calc(var(--x) * 2) }",
            "--a: --f(calc(1px + 2px))",
            "6px",
        ),
        ("@function --f(--x <length>: 1px) { result: var(--x) }", "--a: --f(red)", "1px"),
        ("@function --f(--x) { result: var(--x, none) }", "--x: 1px; --a: --f(var(--y))", "none"),
        (
            "@function --f(--x, --y: var(--x)) { --x: 2px; result: var(--x) var(--y) }",
            "--a: --f(1px)",
            "2px 1px",
        ),
        // Functions see what is where they are called.
        (
            "@function --f() { result: var(--x) } @function --g() { --x: 2px; result: --f() }",
            "--x: 1px; --a: --f() --g()",
            "1px 2px",
        ),
        ("@function --f() { --x: 1px; result: inherit(--x) }", "--x: 2px; --a: --f()", "2px"),
        ("@function --f(--x) { --x: 1px; --x: initial; result: var(--x) }", "--a: --f(2px)", "2px"),
        ("@function --f(--x) { --x: inherit; result: var(--x) }", "--x: 1px; --a: --f(2px)", "1px"),
        ("@function --f() { --x: unset; result: var(--x, none) }", "--x: 1px; --a: --f()", "none"),
        ("@function --f() { result: inherit }", "--x: --f(); --a: var(--x)", "outer"),
        ("@function --f() { --x: 1px; result: attr(data-x type(*)) }", "--x: 2px; --a: --f()", "1px"),
        ("@function --f() { --y: 1px; --x: var(--y, var(--x)); result: var(--x) }", "--a: --f()", "1px"),
        // Conditions.
        (
            "@function --f() { @media (width > 1px) { result: 1px } @media (width < 1px) { result: 2px } }",
            "--a: --f()",
            "1px",
        ),
        ("@function --f() { result: 1px; @supports (color: 1px) { result: 2px } }", "--a: --f()", "1px"),
        (
            "@function --f() { result: 1px; @container style(--x: outer) { result: 2px } }",
            "--x: inner; --a: --f()",
            "2px",
        ),
        (
            "@layer b, a; @layer a { @function --f() { result: 1px } } @layer b { @function --f() { result: 2px } }",
            "--a: --f()",
            "1px",
        ),
        // Types count for what `if()` asks, and locals hide those of the page.
        (
            "@function --f(--x <color>) { --x: #00f; result: if(style(--x: blue): 1px; else: 2px) }",
            "--a: --f(#f00)",
            "1px",
        ),
        (
            "@property --x { syntax: '<integer>'; inherits: true; initial-value: 0 } @function --f() { --x: 1; result: if(style(--x: 1): 1px; else: 2px) }",
            "--a: --f()",
            "1px",
        ),
        (
            "@function --f(--x) { result: if(style(--x): 1px; else: 2px) }",
            "--x: var(--x); --a: --f(1)",
            "1px",
        ),
        // An argument is not a part of the call.
        (
            "@function --f(--x) returns <integer> { result: calc(var(--x) + 1) }",
            "--y: --f(1); --a: --f(var(--y))",
            "3",
        ),
    ] {
        assert_eq!(called(css, own).as_deref(), Some(value), "{css} {own}");
    }
}

#[test]
fn calls_may_have_no_value() {
    for (css, call) in [
        ("", "--f()"),
        ("@function --F() { result: 1px }", "--f()"),
        ("@function --f() {}", "--f()"),
        ("@function --f(--x) { result: 1px }", "--f()"),
        ("@function --f() { result: 1px }", "--f(1px)"),
        ("@function --f() returns <length> { result: 1s }", "--f()"),
        ("@function --f() returns <length> { result: inherit }", "--f()"),
        ("@function --f() { result: --f() }", "--f()"),
        ("@function --f() { --unused: --f(); result: 1px }", "--f()"),
        ("@function --f() { result: --g() } @function --g() { result: var(--b) }", "var(--b)"),
        ("@function --f(--x, --y: --f(1px)) { result: 1px }", "--f(1px)"),
        ("@function --f() { result: attr(data-f type(*)) }", "--f()"),
        ("p { @function --f() { result: 1px } }", "--f()"),
    ] {
        let own = format!("--b: {call}; --a: var(--b, none)");
        assert_eq!(called(css, &own).as_deref(), Some("none"), "{css}");
    }
    // Only what is in the cycle goes away.
    let css = "@function --f() { --x: var(--x); --y: --g(); result: var(--y, 1px) }
        @function --g() { result: var(--y) }";
    assert_eq!(called(css, "--a: --f()").as_deref(), Some("1px"));
    // This would never end.
    let twice = |n: usize| {
        format!("@function --f{n}() returns <integer> {{ result: calc(--f{0}() + --f{0}()) }}", n + 1)
    };
    let css: String = (0..60).map(twice).collect();
    let css = format!("{css} @function --f60() {{ result: 1 }}");
    assert_eq!(called(&css, "--b: --f0(); --a: var(--b, none)").as_deref(), Some("none"));
}

#[test]
fn definitions_and_calls_of_functions_have_a_grammar() {
    for (prelude, is_right) in [
        ("--f()", true),
        ("--f( --x )", true),
        ("--f(--x auto, --y type(<length> | auto): auto)", true),
        ("--f(--x <length>+: 1px 2px) returns <custom-ident>#", true),
        ("--f(--x <color>: rgb(1, 2, 3), --y: {1px, 2px})", true),
        ("--f(--x type(*)) RETURNS type(*)", true),
        ("--f ()", false),
        ("f()", false),
        ("--f(--x, --x)", false),
        ("--f(--x,)", false),
        ("--f(--x:)", false),
        ("--f(--x: 1px !important)", false),
        ("--f(--x <length>: 1s)", false),
        ("--f(--x <length> | auto)", false),
        ("--f(--x <transform-list>+)", false),
        ("--f() returns", false),
        ("--f() returns *", false),
        ("--f(): <length>", false),
    ] {
        let css = format!("@function --f() {{ result: old }} @function {prelude} {{ result: new }}");
        let value = called(&css, "--b: --f(1px); --a: var(--b, --f())");
        let old = called(&css, "--a: --f()");
        assert_eq!(value.as_deref() == Some("new") || old.as_deref() == Some("new"), is_right, "{prelude}");
    }
    for (call, is_right) in [
        ("--f()", true),
        ("--f(1px ,{a, b}, --g(--h()))", true),
        ("--f(--x)", true),
        ("--f({--x: 1})", true),
        ("--f({{}})", true),
        ("--f(--x : 1)", false),
        ("--f(1px,)", false),
        ("--f(1px, , 2px)", false),
        ("--f({})", false),
        ("--f(a {})", false),
        ("--f({a} b)", false),
        ("--f(])", false),
        ("--f({a !important})", false),
        ("--f(;)", false),
    ] {
        assert_eq!(value_text("top", call).is_some(), is_right, "{call}");
    }
    assert!(spook_css::supports("at-rule(@function)"));
}

/// Units are those of the property that has the call, also in shorthands.
#[test]
fn functions_know_the_property_that_has_them() {
    let css = "@function --f(--x <length>: 2em) returns <length> { result: var(--x) }
        @function --plain() { result: 1px 2px }
        #o { font-size: 10px } #t { font-size: --f(); width: --f(3em); height: --f(1em); margin: --plain() }
        #t { line-height: --f(2em); text-indent: --f(1lh); --y: --f(1em) }";
    let style = style_of(css, "<div id=o><p id=t>");
    for (property, value) in [
        ("font-size", "20px"),
        ("width", "60px"),
        ("height", "20px"),
        ("line-height", "40px"),
        ("text-indent", "40px"),
        ("margin-left", "2px"),
        ("--y", "20px"),
    ] {
        assert_eq!(style.value_text(property).as_deref(), Some(value), "{property}");
    }
    // This one is in a cycle after all.
    let css = "@function --f(--x <length>: 2em) returns <length> { result: calc(var(--x) + var(--y)) }
        #o { font-size: 10px } #t { font-size: --f(); --y: --f(1em) }";
    let style = style_of(css, "<div id=o><p id=t>");
    assert_eq!(style.value_text("font-size").as_deref(), Some("10px"));
}

#[test]
fn functions_belong_to_trees() {
    let document = spook_html::parse(
        "<x-a><template shadowrootmode=open><i part=i></i><b></b></template></x-a>\
         <x-b><template shadowrootmode=open><i></i></template></x-b>",
    );
    let root = document.root();
    let find = |root: NodeId, name: &str| {
        let mut all = document.descendants(root);
        all.find(|n| document.element(*n).is_some_and(|e| e.name == name)).unwrap()
    };
    let [first, second] = ["x-a", "x-b"].map(|name| document.shadow_root(find(root, name)).unwrap());
    let sheet = |css: &str| (Rc::new(parse_stylesheet(css)), None);
    let page = sheet(
        "@function --f() { result: 1px } @function --g() { result: --f() } x-a::part(i) { height: --f() }",
    );
    let user = sheet("i { width: --f(); left: --g() }");
    let own = sheet("@function --f() { result: 2px }");
    let engine = StyleEngine::with_shadows([page], [(first, vec![own, user.clone()]), (second, vec![user])]);
    let styles = engine.style(&document, (root, None), VIEWPORT, &|font, _| font.size);
    let of = |root: NodeId| {
        let style = &styles[&find(root, "i")];
        ["width", "left", "height"].map(|name| style.value_text(name).unwrap())
    };
    assert_eq!(of(first), ["2px", "1px", "1px"]);
    assert_eq!(of(second), ["1px", "1px", "auto"]);
}

#[test]
fn the_strongest_rule_says_if_navigations_have_transitions() {
    let auto = "@view-transition { navigation: auto; types: a b }";
    for (css, types) in [
        ("", None),
        (auto, Some(&["a", "b"][..])),
        ("@view-transition { navigation: auto }", Some(&[][..])),
        ("@view-transition { types: a }", None),
        // Nothing comes from the rules before it.
        (&format!("{auto} @view-transition {{ types: c }}"), None),
        (&format!("{auto} @view-transition {{ navigation: auto; types: c }}"), Some(&["c"][..])),
        (
            &format!("{auto} @media print {{ @view-transition {{ navigation: none }} }}"),
            Some(&["a", "b"][..]),
        ),
        (
            &format!("@layer a, b; @layer b {{ {auto} }} @layer a {{ @view-transition {{}} }}"),
            Some(&["a", "b"][..]),
        ),
        (&format!("{auto} @layer a {{ @view-transition {{ navigation: none }} }}"), Some(&["a", "b"][..])),
        (&format!("p {{ {auto} }}"), None),
        (&format!("@supports (top: 0) {{ {auto} }}"), Some(&["a", "b"][..])),
    ] {
        let engine = StyleEngine::new([parse_stylesheet(css).into()]);
        let found = engine.navigation_types(VIEWPORT);
        let found: Option<Vec<&str>> = found.as_ref().map(|all| all.iter().map(String::as_str).collect());
        assert_eq!(found.as_deref(), types, "{css}");
    }
    assert!(spook_css::supports("at-rule(@view-transition)"));
}

#[test]
fn selects_that_opt_in_and_their_options_have_simple_styles() {
    let css = "select, ::picker(select) { appearance: base-select } body { color: red; font-size: 20px; line-height: 20px }";
    let html = |t: &str| t.replace("T", "id=t");
    let of = |css: &str, body: &str| style_of(css, &html(body));
    let is = |style: &ComputedStyle, name: &str, value: &str| {
        assert_eq!(style.value_text(name).as_deref(), Some(value), "{name}");
    };
    let select = of(css, "<select T><option>a</select>");
    assert!(select.is_base_select() && !select.appearance && !select.has_native_corners);
    is(&select, "appearance", "base-select");
    is(&select, "display", "inline-flex");
    is(&select, "font-size", "20px");
    is(&select, "border-top-left-radius", "10px");
    assert_eq!((select.color, select.background_color), (RED, Color::TRANSPARENT));
    // The page still has the last word, and its border leaves the corners alone.
    let styled = of(&format!("{css} select {{ border: 3px solid; display: block }}"), "<select T></select>");
    is(&styled, "display", "block");
    is(&styled, "border-top-width", "3px");
    is(&styled, "border-top-left-radius", "10px");

    // It is closed, and what is in the picker inherits from that.
    let picker = select.base_picker().unwrap();
    assert_eq!((picker.display, picker.position), (Display::None, Position::Fixed));
    is(picker, "color", "rgb(0, 0, 0)");
    let option = of(css, "<select><option T>a</select>");
    assert_eq!((option.display, option.color), (Display::Flex, Color::BLACK));
    let mark = |style: &ComputedStyle| style.parts.clone().unwrap().checkmark.clone().unwrap().visible;
    assert!(mark(&option));
    assert!(!mark(&of(css, "<select><option>a<option T>b</select>")));
    let button = of(css, "<select><button T>b</button><option>a</select>");
    assert_eq!((button.display, button.color), (Display::Contents, RED));
    assert!(button.is_inert());
    assert_eq!(
        of(css, "<select><option>a</option><button T>b</button></select>").display,
        Display::InlineBlock
    );

    // Lists show all options themselves.
    let list = of(css, "<select T size=3><option>a</select>");
    assert!(list.is_base_select() && list.in_base_list && list.parts.is_none());
    is(&list, "display", "inline-block");
    is(&list, "overflow-y", "auto");
    assert_eq!(list.height, Size::Fixed(LengthPercentage::Px(72.0)));
    let many = of(css, "<select T multiple><option>a</select>");
    assert_eq!(many.height, Size::Fixed(LengthPercentage::Px(96.0)));
    assert_eq!(of(css, "<select T size=1></select>").height, Size::Auto);
    assert_eq!(of(css, "<select size=3><option T>a</select>").display, Display::Flex);
}

#[test]
fn other_selects_and_elements_look_as_ever() {
    let plain = style_of("", "<select id=t><option>a</select>");
    assert!(plain.appearance && plain.parts.is_none() && !plain.is_base_select());
    // One part alone does not make the picker one that pages can style.
    let picker = "::picker(select) { appearance: base-select }";
    let only_picker = style_of(picker, "<select id=t><option>a</select>");
    assert!(only_picker.base_picker().is_none() && only_picker.content_part().is_none());
    assert_eq!(
        (only_picker.display, only_picker.border_radius.clone()),
        (plain.display, plain.border_radius.clone())
    );
    let only_button = style_of("select { appearance: base-select }", "<select id=t><option>a</select>");
    assert!(only_button.is_base_select() && only_button.base_picker().is_none());
    for css in ["", picker, "select { appearance: base-select }"] {
        let option = style_of(css, "<select><option id=t>a</select>");
        assert_eq!((option.display, option.parts.is_none()), (Display::Block, true), "{css}");
    }
    // The word is for selects only.
    for name in ["button", "input", "textarea"] {
        let look = |value: &str| {
            let mut style =
                (*style_of(&format!("#t {{ appearance: {value} }}"), &format!("<{name} id=t>"))).clone();
            style.appearance_name = "auto";
            style
        };
        assert!(look("base-select") == look("auto"), "{name}");
    }
    for selector in ["::picker(foo)", "::picker()", "::picker", "::picker-icon::before", "::checkmark()"] {
        assert!(parse_selector_list(selector).is_none(), "{selector}");
    }
    assert!(parse_selector_list("::picker(select):popover-open").is_none());
    for selector in ["::picker(select)", "::PICKER( Select )::before", "::picker-icon", "::checkmark"] {
        assert!(parse_selector_list(selector).is_some(), "{selector}");
    }
}

#[test]
fn old_lists_marquees_and_searches_look_like_the_standard_says() {
    let of = |html: &str| {
        let style = style_of("", html);
        ["display", "margin-top", "padding-left", "list-style-type"]
            .map(|name| style.value_text(name).unwrap())
    };
    assert_eq!(of("<dir id=t>"), ["block", "16px", "40px", "disc"]);
    assert_eq!(of("<ol><dir id=t>"), ["block", "0px", "40px", "circle"]);
    assert_eq!(of("<dir><ol><menu id=t>"), ["block", "0px", "40px", "square"]);
    assert_eq!(of("<dir><dl><ul id=t>"), ["block", "0px", "40px", "circle"]);
    let marquee = style_of("", "<div align=right><marquee id=t>");
    assert_eq!(marquee.value_text("text-align").as_deref(), Some("start"));
    let search = style_of("", "<input type=search id=t>");
    assert_eq!(search.value_text("box-sizing").as_deref(), Some("border-box"));
}

#[test]
fn offsets_of_underlines_are_written_without_lengths_that_are_nothing() {
    let of = |value: &str| {
        let css =
            format!("#t {{ font-size: 16px; text-underline-offset: 3px; text-underline-offset: {value} }}");
        style_of(&css, "<p id=t>").value_text("text-underline-offset").unwrap()
    };
    assert_eq!(of("calc(200% - 0px)"), "200%");
    assert_eq!(of("calc(200% - 0.5em)"), "calc(200% - 8px)");
    assert_eq!(of("calc(2em - 0px)"), "32px");
    assert_eq!(of("auto"), "auto");
    // Only the thickness can come from the font.
    assert_eq!(of("from-font"), "3px");
}

#[test]
fn no_picture_for_light_or_dark_is_one_that_shows_nothing() {
    let of =
        |css: &str, name: &str| style_of(&format!("#t {{ {css} }}"), "<p id=t>").value_text(name).unwrap();
    let clear = "image(rgba(0, 0, 0, 0))";
    assert_eq!(of("list-style-image: light-dark(none, none)", "list-style-image"), clear);
    assert_eq!(of("background-image: light-dark(none, url(a))", "background-image"), clear);
    assert_eq!(of("background-image: none", "background-image"), "none");
    assert_eq!(of("list-style-type: Mark", "list-style-type"), "Mark");
    let picture = of("content: url(b)", "content");
    assert_ne!(picture, "normal");
    assert_eq!(of("color-scheme: dark; content: light-dark(url(a), url(b))", "content"), picture);
    assert_eq!(of("color: red; color: light-dark(none, none)", "color"), "rgb(255, 0, 0)");
}

#[test]
fn values_of_old_attributes_have_no_case_in_html() {
    let is_one = |selector: &str, html: &str| {
        style_of(&format!("{selector} {{ text-indent: 1px }}"), html).value_text("text-indent").unwrap()
            == "1px"
    };
    for (selector, html, expected) in [
        ("[lang=es]", "<p id=t lang=ES>", true),
        ("[lang|='EN']", "<p id=t lang=en-GB>", true),
        ("[TYPE^=su]", "<input id=t type=SUBMIT>", true),
        ("[*|type=a]", "<p id=t type=A>", true),
        ("[type=a s]", "<p id=t type=A>", false),
        ("[title=a]", "<p id=t title=A>", false),
        ("[title=a i]", "<p id=t title=A>", true),
        ("[type=a]", "<svg><g id=t type=A></g></svg>", false),
        ("[type=a i]", "<svg><g id=t type=A></g></svg>", true),
    ] {
        assert_eq!(is_one(selector, html), expected, "{selector} {html}");
    }
}

#[test]
fn axes_of_fonts_are_in_order_and_the_last_of_each_wins() {
    for (value, expected) in [
        ("'wght' 700, 'wght' 500", "\"wght\" 500"),
        ("'wght' 1, 'opsz' 2, 'wght' 3, 'XHGT' 4", "\"XHGT\" 4, \"opsz\" 2, \"wght\" 3"),
        ("normal", "normal"),
    ] {
        let style = style_of(&format!("p {{ font-variation-settings: {value} }}"), "<p id=t>");
        assert_eq!(style.value_text("font-variation-settings").as_deref(), Some(expected));
    }
}

#[test]
fn names_of_fonts_have_quotes_only_if_they_need_them() {
    for (value, expected) in [
        ("'New Century Schoolbook', Serif", "New Century Schoolbook, serif"),
        ("'21st Century', 'inherit', 'serif'", "\"21st Century\", \"inherit\", \"serif\""),
        ("'Serif Gothic', a\\+b", "\"Serif Gothic\", \"a+b\""),
        // This is not valid.
        ("cursive serif", "x"),
    ] {
        let style = style_of(&format!("p {{ font-family: x; font-family: {value} }}"), "<p id=t>");
        assert_eq!(style.value_text("font-family").as_deref(), Some(expected), "{value}");
    }
}

#[test]
fn pages_can_use_the_fonts_of_the_system() {
    let names = ["font-size", "font-family", "font-style", "font-weight", "line-height"];
    for (value, expected) in [
        ("caption", "13px system-ui normal 400 normal"),
        ("Status-Bar", "11px system-ui normal 400 normal"),
        // These are not valid.
        ("bold menu", "20px x italic 700 30px"),
        ("20px", "20px x italic 700 30px"),
    ] {
        let style = style_of(&format!("p {{ font: italic bold 20px/30px x; font: {value} }}"), "<p id=t>");
        let texts = names.map(|name| style.value_text(name).unwrap());
        assert_eq!(texts.join(" "), expected, "{value}");
    }
    // A font can have such a name, too.
    let style = style_of("p { font: 20px menu }", "<p id=t>");
    assert_eq!(style.value_text("font-family").as_deref(), Some("menu"));
}

#[test]
fn weights_and_widths_of_fonts_can_have_fractions() {
    for (name, value, expected) in [
        ("font-weight", "150.25", "150.25"),
        ("font-weight", "calc(100.5 * 3 + 50.5)", "352"),
        ("font-weight", "0.9", "400"),
        ("font", "700.5 24px a", "700.5"),
        ("font-stretch", "semi-condensed", "87.5%"),
        ("font-width", "semi-condensed", "87.5%"),
        ("font-palette", "initial", "normal"),
        ("font-palette", "dark", "dark"),
        ("font-palette", "--Own", "--Own"),
        // Other than most, it stays when the shorthand is set.
        ("font-palette", "dark; font: 10px serif", "dark"),
        ("font-stretch", "33.5%", "33.5%"),
        ("font-stretch", "calc(50% * 2 - 20%)", "80%"),
        ("font-stretch", "calc(-1%)", "0%"),
        ("font-stretch", "calc(sign(2rem - 1px) * 180%)", "180%"),
        ("font-stretch", "calc(10px)", "100%"),
        ("font-stretch", "calc(100%) 100%", "100%"),
    ] {
        let style = style_of(&format!("p {{ {name}: {value} }}"), "<p id=t>");
        let name = if name == "font" { "font-weight" } else { name };
        assert_eq!(style.value_text(name).as_deref(), Some(expected), "{value}");
    }
}

#[test]
fn flexible_boxes_have_a_name_with_a_prefix() {
    for (given, name, shown) in
        [("-webkit-flex", "flex", Display::Flex), ("-WEBKIT-inline-flex", "inline-flex", Display::InlineFlex)]
    {
        assert_eq!(value_text("display", given).as_deref(), Some(name));
        let style =
            style_of(&format!("p {{ display: {given}; -webkit-flex-direction: column }}"), "<p id=t>");
        assert_eq!(style.display, shown);
        assert_eq!(style.value_text("display").as_deref(), Some(name));
    }
}

#[test]
fn old_boxes_keep_their_name_unless_their_lines_are_counted() {
    for (css, name) in [
        ("display: -webkit-box", "-webkit-box"),
        ("display: -webkit-inline-box; -webkit-box-orient: vertical", "-webkit-inline-box"),
        ("display: -webkit-inline-box; float: left", "-webkit-box"),
        ("display: -webkit-box; -webkit-line-clamp: 3", "-webkit-box"),
        ("display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3", "flow-root"),
        ("display: -webkit-inline-box; -webkit-box-orient: vertical; line-clamp: 2", "inline-block"),
        ("display: -webkit-box; display: flex", "flex"),
    ] {
        let style = style_of(&format!("p {{ {css} }}"), "<p id=t>");
        assert_eq!(style.value_text("display").as_deref(), Some(name), "{css}");
    }
}

#[test]
fn line_clamp_stands_for_three_properties() {
    let read = |list: &[DeclarationText], name: &str| find_sided(list, name).map(|d| d.value);
    let list = declaration_texts("-webkit-line-clamp: 2");
    for (name, value) in [
        ("max-lines", "2"),
        ("block-ellipsis", "ellipsis"),
        ("continue", "-webkit-legacy"),
        ("line-clamp", "2 -webkit-legacy"),
        ("-webkit-line-clamp", "2"),
    ] {
        assert_eq!(read(&list, name).as_deref(), Some(value), "{name}");
    }
    // What is set later counts, whether it is all of it or a part.
    let mut list = declaration_texts("-webkit-line-clamp: 2; continue: collapse; max-lines: 5");
    assert_eq!(read(&list, "line-clamp").as_deref(), Some("5"));
    assert_eq!(read(&list, "-webkit-line-clamp").as_deref(), Some(""));
    let new = |name: &str, value: &str| DeclarationText {
        name: name.to_owned(),
        value: value.to_owned(),
        important: false,
    };
    new("-webkit-line-clamp", "1").set_in(&mut list);
    assert_eq!(list, [new("-webkit-line-clamp", "1")]);
    new("line-clamp", "none").set_in(&mut list);
    assert_eq!(list, [new("line-clamp", "none")]);
}

#[test]
fn properties_that_pages_for_safari_use_have_another_name() {
    for (old, new, value) in [
        ("-webkit-hyphens", "hyphens", "none"),
        ("-webkit-line-break", "line-break", "anywhere"),
        ("-webkit-opacity", "opacity", "0.5"),
        ("-webkit-text-decoration-line", "text-decoration-line", "underline"),
        ("-webkit-text-decoration-style", "text-decoration-style", "dotted"),
        ("-webkit-text-emphasis-style", "text-emphasis-style", "triangle"),
        ("-webkit-font-kerning", "font-kerning", "none"),
        ("-WEBKIT-Padding-after", "padding-block-end", "7px"),
        ("-webkit-border-end-width", "border-inline-end-width", "7px"),
        ("-webkit-max-logical-width", "max-inline-size", "70px"),
    ] {
        assert!(is_property(old), "{old}");
        assert_eq!(current_name(&old.to_ascii_lowercase()), new);
        let css = format!("p {{ border: 1px solid; {old}: {value} }}");
        let style = style_of(&css, "<p id=t>");
        assert_eq!(style.value_text(&style.placed_name(new)).as_deref(), Some(value), "{old}");
    }
    for unknown in ["-webkit-margin-inline-start", "-webkit-color", "-webkit-touch-callout"] {
        assert!(!is_property(unknown), "{unknown}");
    }
}

#[test]
fn columns_break_where_old_names_say() {
    let is = |css: &str, name: &str, value: &str| {
        let style = style_of(&format!("p {{ {css} }}"), "<p id=t>");
        assert_eq!(style.value_text(name).as_deref(), Some(value), "{css}");
    };
    is("-webkit-column-break-inside: avoid", "break-inside", "avoid");
    is("-webkit-column-break-before: always", "break-before", "column");
    is("-webkit-column-break-after: avoid", "break-after", "avoid");
    is("-webkit-column-break-inside: always", "break-inside", "auto");
}

#[test]
fn values_with_a_prefix_are_the_same_as_others() {
    for (name, old, new) in [
        ("cursor", "url(a.png), -webkit-zoom-in", "url(a.png), zoom-in"),
        ("unicode-bidi", "-webkit-plaintext", "plaintext"),
    ] {
        let of = |value: &str| style_of(&format!("p {{ {name}: {value} }}"), "<p id=t>").value_text(name);
        assert_eq!(of(old), of(new), "{name}: {old}");
        assert_ne!(of(old), of("unset"), "{name}: {old}");
    }
    let css =
        "div { direction: rtl; text-align: start } p { direction: ltr; text-align: -webkit-match-parent }";
    let style = style_of(css, "<div><p id=t></div>");
    assert_eq!(style.value_text("text-align").as_deref(), Some("right"));
}

#[test]
fn outlines_can_have_the_color_of_the_focus() {
    // Many style sheets have this, and without the color there was no outline.
    let style = style_of("p { outline: 5px auto -webkit-focus-ring-color }", "<p id=t>");
    let outline = style.outline.as_ref().unwrap();
    assert_eq!((outline.width, outline.is_auto), (5.0, true));
    assert_eq!(outline.color, Some(Color::rgb(0x00, 0x75, 0xff)));
    let style = style_of("p { color-scheme: dark; color: -webkit-link }", "<p id=t>");
    assert_eq!(style.color, style_of("p { color-scheme: dark; color: LinkText }", "<p id=t>").color);
}

#[test]
fn old_names_of_pseudo_classes_leave_the_other_selectors_of_a_rule_valid() {
    let is_red = |selector: &str| {
        style_of(&format!("{selector} {{ color: red }}"), "<a id=t class=c href=x>").color == RED
    };
    for selector in [
        "a:-webkit-any-link",
        ":-webkit-any(b, .c)",
        "a, input:autofill:hover",
        "a, video:picture-in-picture",
    ] {
        assert!(is_red(selector), "{selector}");
    }
    for selector in ["a:-webkit-autofill", ":-webkit-any(b)", ":-webkit-any(a, :nothing)"] {
        assert!(!is_red(selector), "{selector}");
    }
}

#[test]
fn arrows_of_numbers_can_be_hidden_as_in_webkit() {
    let hides = |css: &str| style_of(css, "<input id=t>").hides_steps;
    assert!(!hides(""));
    assert!(hides(
        "#t::-webkit-outer-spin-button, #t::-webkit-inner-spin-button { -webkit-appearance: none }"
    ));
    assert!(hides("::-webkit-inner-spin-button { display: none }"));
    assert!(!hides("p::-webkit-inner-spin-button { display: none }"));
    // The strongest rule counts, and the element itself stays as it is.
    let css =
        "#t::-webkit-inner-spin-button { display: block } ::-webkit-inner-spin-button { display: none }";
    assert!(!hides(css));
    let css = "#t::-webkit-inner-spin-button { display: none; color: red }";
    let style = style_of(css, "<input id=t>");
    assert!(style.display != Display::None && style.color == Color::BLACK);
}

#[test]
fn only_some_properties_apply_to_markers_and_first_letters() {
    let of = |css: &str, html: &str, part: PseudoElement, name: &str| {
        let style = style_of(css, html);
        let own = style.parts.as_ref().and_then(|parts| parts.get(part)).expect("no such part");
        own.value_text(name).unwrap()
    };
    let marker = |css: &str, name: &str| {
        of(&format!("::marker {{ {css} }}"), "<ul><li id=t>a", PseudoElement::Marker, name)
    };
    for (css, name, value) in [
        ("text-transform: uppercase", "text-transform", "uppercase"),
        ("letter-spacing: 2px", "letter-spacing", "2px"),
        ("white-space: nowrap", "white-space", "nowrap"),
        ("color: red", "white-space", "pre"),
        ("opacity: 0.5; position: absolute", "opacity", "1"),
        ("opacity: 0.5; position: absolute", "position", "static"),
        ("list-style-type: decimal", "list-style-type", "disc"),
        ("text-indent: 5px", "text-indent", "0px"),
        ("display: none", "display", "block"),
        ("margin-left: 5px", "margin-left", "0px"),
    ] {
        assert_eq!(marker(css, name), value, "{css}");
    }
    let css = "p { display: list-item; text-transform: uppercase } ::marker { color: red }";
    assert_eq!(of(css, "<p id=t>a", PseudoElement::Marker, "text-transform"), "none");
    let css = "p::first-letter { position: absolute; transform: scale(2); float: left; padding: 3px }";
    for (name, value) in
        [("position", "static"), ("transform", "none"), ("float", "left"), ("padding-top", "3px")]
    {
        assert_eq!(of(css, "<p id=t>a", PseudoElement::FirstLetter, name), value, "{name}");
    }
}

#[test]
fn computed_fonts_have_a_shorthand() {
    let font = |css: &str| style_of(&format!("p {{ {css} }}"), "<p id=t>").value_text("font").unwrap();
    assert_eq!(font("font: 20px Ahem"), "20px Ahem");
    assert_eq!(font("font: bold 1em/1.5 'Open Sans', serif"), "700 16px / 24px Open Sans, serif");
    let all = "italic small-caps 900 expanded 25px / 50px Ahem";
    assert_eq!(font(&format!("font: {all}")), all);
    // It cannot say these.
    for css in ["font-kerning: none", "font-stretch: 90%", "font-variant-numeric: tabular-nums"] {
        assert_eq!(font(&format!("font: 20px Ahem; {css}")), "", "{css}");
    }
}

#[test]
fn initial_letters_have_a_size_and_a_line() {
    let value = |css: &str| spook_css::value_text("initial-letter", css);
    for (css, text) in [
        ("normal", "normal"),
        ("1.23", "1.23"),
        ("1.23 456", "1.23 456"),
        ("raise 1.23", "1.23 raise"),
        ("1.23 drop", "1.23 drop"),
    ] {
        assert_eq!(value(css).as_deref(), Some(text));
        let style = style_of(&format!("p {{ initial-letter: {css} }}"), "<p id=t>");
        assert_eq!(style.value_text("initial-letter").as_deref(), Some(text));
    }
    for css in ["drop", "0.5", "-1", "0", "1 0", "1 1.5", "drop 1 2", "1 2 3", "1 raise 3", "1 foobar"] {
        assert_eq!(value(css), None, "{css}");
    }
    let style = style_of("p { -webkit-initial-letter: 3 calc(1.6) }", "<p id=t>");
    assert_eq!(style.value_text("initial-letter").as_deref(), Some("3 2"));
}

#[test]
fn placeholders_go_the_way_of_their_field() {
    let css = "input::placeholder { writing-mode: vertical-rl; direction: rtl; text-orientation: upright; color: red }";
    let style = style_of(css, "<input id=t placeholder=a>");
    let own = style.parts.as_ref().unwrap().placeholder.as_ref().unwrap();
    for (name, value) in
        [("writing-mode", "horizontal-tb"), ("direction", "ltr"), ("text-orientation", "mixed")]
    {
        assert_eq!(own.value_text(name).unwrap(), value);
    }
    assert_eq!(own.color, RED);
}

#[test]
fn only_fields_have_parts_of_fields() {
    let css = "::file-selector-button, ::-webkit-slider-thumb { color: red }";
    let has = |html: &str| {
        let parts = style_of(css, html).parts.clone();
        parts.map_or([false; 2], |parts| [parts.file_button.is_some(), parts.slider_thumb.is_some()])
    };
    assert_eq!(has("<p id=t>"), [false; 2]);
    assert_eq!(has("<input id=t type=file>"), [true, false]);
    assert_eq!(has("<input id=t type=range>"), [false, true]);
}

#[test]
fn markers_can_be_without_content() {
    let of = |css: &str, html: &str, part: PseudoElement, name: &str| {
        let style = style_of(css, html);
        let own = style.parts.as_ref().and_then(|parts| parts.get(part)).expect("no such part");
        own.value_text(name).unwrap()
    };
    let css = |content: &str| format!("p {{ display: list-item }} ::marker {{ content: {content} }}");
    for (content, text) in [("none", "none"), ("normal", "normal"), ("'a'", "\"a\"")] {
        assert_eq!(of(&css(content), "<p id=t>a", PseudoElement::Marker, "content"), text);
    }
    let list = style_of("p { list-style: inside decimal }", "<p id=t>").value_text("list-style");
    assert_eq!(list.as_deref(), Some("inside none decimal"));
}
