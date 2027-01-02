mod fonts;

use fonts::FixedFont;
use spook_css::page::PageFacts;
use spook_css::{StyleEngine, Viewport, parse_stylesheet};
use spook_dom::{Document, NodeId};
use spook_layout::pages::{PrintedPage, layout_pages};
use spook_layout::{
    Fragment, FragmentContent, Input, LayoutTree, Natural, Part, Picture, Sources, layout, spoken,
};
use spook_text::TextShaper;

const RESET: &str = "body,p,ul,div{margin:0;padding:0} body{font-size:20px}";

fn run(css: &str, body: &str) -> (Document, LayoutTree) {
    lay_out(spook_html::parse(&format!("<!doctype html>{body}")), css)
}

fn lay_out(doc: Document, css: &str) -> (Document, LayoutTree) {
    let tree = with(&doc, css, &|input| layout(input));
    (doc, tree)
}

/// Styles a document and hands it on with all that layout needs.
fn with<T>(doc: &Document, css: &str, lay_out: &dyn Fn(&Input) -> T) -> T {
    let viewport = Viewport::screen(200.0, 100.0);
    let sheets = [parse_stylesheet(RESET).into(), parse_stylesheet(css).into()];
    let styles = StyleEngine::new(sheets)
        .style(doc, (doc.root(), None), viewport, &|font, unit| FixedFont.unit(font, unit));
    // Every image is 40 by 20, but those with text in place of them are missing.
    let is_there = |n| doc.element(n).is_some_and(|e| e.name == "img" && e.attr("alt").is_none());
    let picture = |picture: Picture| match picture {
        Picture::Element(n) => is_there(n).then(|| Natural::exact(40.0, 20.0)),
        _ => Some(Natural::exact(40.0, 20.0)),
    };
    // What is in an `<svg>` has half its size, and is ten pixels into it.
    let foreign =
        |_, [width, height]: [f32; 2]| Some(([width / 2.0, height / 2.0], [1.0, 0.0, 0.0, 1.0, 10.0, 10.0]));
    let sources = Sources { shaper: &FixedFont, pictures: &picture, foreign: &foreign, draw: &|_| None };
    lay_out(&Input {
        document: doc,
        root: doc.root(),
        styles: &styles,
        counter_styles: &Default::default(),
        viewport,
        sources,
        scrolls: None,
    })
}

/// Where the boxes with an ID are on each page. Pages are 200 by 100, but those
/// with the name `low` are only half as high.
fn paged(css: &str, body: &str, id: &str) -> Vec<Vec<[f32; 4]>> {
    let doc = spook_html::parse(&format!("<!doctype html>{body}"));
    let size = |page: PageFacts| [200.0, if page.name == Some("low") { 50.0 } else { 100.0 }];
    let pages = with(&doc, css, &|input| layout_pages(input, &size));
    let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some(id));
    let on_page = |page: &PrintedPage| {
        let mut out = Vec::new();
        collect(
            page.tree.root.as_ref().unwrap(),
            0.0,
            0.0,
            &|f| f.node.is_some_and(is) && !matches!(f.content, FragmentContent::Text { .. }),
            &mut out,
        );
        out
    };
    pages.iter().map(on_page).collect()
}

/// Absolute [x, y, width, height] of every fragment that `pick` accepts.
/// The children of a fragment as they are painted.
fn shown(fragment: &Fragment) -> &[Fragment] {
    let short = fragment.scrolling.as_ref().and_then(|scrolling| scrolling.abbreviated.as_ref());
    short.unwrap_or(&fragment.children)
}

fn collect(fragment: &Fragment, x: f32, y: f32, pick: &dyn Fn(&Fragment) -> bool, out: &mut Vec<[f32; 4]>) {
    let rect = fragment.rect.translate(x, y);
    if pick(fragment) {
        out.push([rect.x, rect.y, rect.width, rect.height].map(|n| (n * 100.0).round() / 100.0));
    }
    for child in shown(fragment) {
        collect(child, rect.x, rect.y, pick, out);
    }
}

fn boxes(css: &str, body: &str, id: &str) -> Vec<[f32; 4]> {
    let (doc, tree) = run(css, body);
    let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some(id));
    let mut out = Vec::new();
    let is_box = |f: &Fragment| matches!(f.content, FragmentContent::Box | FragmentContent::Replaced { .. });
    let pick = |f: &Fragment| f.node.is_some_and(is) && is_box(f);
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &pick, &mut out);
    out
}

fn texts(css: &str, body: &str) -> Vec<[f32; 4]> {
    let (_, tree) = run(css, body);
    let mut out = Vec::new();
    let pick = |f: &Fragment| matches!(f.content, FragmentContent::Text { .. }) && f.rect.width > 0.0;
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &pick, &mut out);
    out
}

#[test]
fn widths_and_auto_margins() {
    assert_eq!(boxes("", "<div id=t>a", "t"), [[0.0, 0.0, 200.0, 20.0]]);
    let css = "#t{width:100px;margin:0 auto;padding:5px;border:1px solid}";
    assert_eq!(boxes(css, "<div id=t>a", "t"), [[44.0, 0.0, 112.0, 32.0]]);
    let css = "#t{width:50%;box-sizing:border-box;padding:5px;margin-left:auto}";
    assert_eq!(boxes(css, "<div id=t>a", "t"), [[100.0, 0.0, 100.0, 30.0]]);
    let css = "#t{max-width:50px;min-height:40px}";
    assert_eq!(boxes(css, "<div id=t>a", "t"), [[0.0, 0.0, 50.0, 40.0]]);
}

#[test]
fn centers_move_blocks() {
    let place = |css: &str, body: &str| boxes(css, body, "a")[0][0];
    let css = "#o { width: 200px } #a { width: 100px }";
    assert_eq!(place(css, "<center id=o><div id=a>x</div></center>"), 50.0);
    assert_eq!(place(css, "<center id=o><table id=a><td>x</table></center>"), 50.0);
    assert_eq!(place(css, "<div id=o align=right><div id=a>x</div></div>"), 100.0);
    assert_eq!(place(css, "<div id=o align=right><div id=a style='margin: 0 auto 0 5px'>x</div></div>"), 5.0);
    assert_eq!(place(css, "<div id=o style='text-align: center'><div id=a>x</div></div>"), 0.0);
}

#[test]
fn sibling_margins_collapse() {
    let html = "<div>a</div><div id=t>b</div>";
    assert_eq!(boxes("div{margin:10px 0 30px}", html, "t")[0][1], 60.0);
    assert_eq!(boxes("div{margin-bottom:30px} #t{margin-top:-10px}", html, "t")[0][1], 40.0);
}

#[test]
fn empty_boxes_below_floats_keep_their_margins_in_the_parent() {
    let place = |css: &str, after: &str| {
        let css = format!(".f{{float:left;width:9px;height:40px}} .c{{clear:left;{css}}}");
        let html = format!("<div id=t><div class=f></div><div class=c id=c></div>{after}</div><p id=u>a");
        ["c", "t", "u"].map(|id| boxes(&css, &html, id)[0]).map(|[_, y, _, height]| [y, height])
    };
    // The margins of what follows collapse with its own, but not with those
    // of the parent.
    let empty = "<div style='margin-top:60px'></div>";
    assert_eq!(place("", empty), [[40.0, 0.0], [0.0, 100.0], [100.0, 20.0]]);
    // Its own margin starts above it, so that only what is more shows.
    assert_eq!(place("margin:10px 0 30px", ""), [[40.0, 0.0], [0.0, 60.0], [60.0, 20.0]]);
    assert_eq!(place("margin:20px 0", "")[1], [0.0, 40.0]);
    // With anything after it the parent ends there.
    let solid = "<div style='margin:10px 0 5px;height:1px'></div>";
    assert_eq!(place("margin:20px 0", solid)[1..], [[0.0, 41.0], [46.0, 20.0]]);
}

#[test]
fn margins_stay_in_boxes_whose_height_is_limited() {
    let next = |css: &str| {
        let html = "<div id=o><div style='height:50px;margin-bottom:10px'></div></div><p id=t>a";
        boxes(&format!("#o{{{css}}}"), html, "t")[0][1]
    };
    assert_eq!(next(""), 60.0);
    assert_eq!(next("max-height:40px"), 40.0);
    assert_eq!(next("min-height:55px"), 55.0);
    assert_eq!(next("min-height:55px;margin-bottom:3px"), 58.0);
    // Limits that change nothing do not matter.
    assert_eq!(next("min-height:50px;max-height:55px"), 60.0);
}

#[test]
fn margins_collapse_through_parents_and_empty_boxes() {
    let html = "<div>a</div><div class=o><div class=e></div><div id=t>b</div></div><div id=u>c</div>";
    let css = ".o{margin:10px 0} .e{margin:15px 0} #t{margin:25px 0}";
    assert_eq!(boxes(css, html, "t")[0][1], 45.0);
    assert_eq!(boxes(css, html, "u")[0][1], 90.0);
    // Padding on the parent keeps the margin inside.
    assert_eq!(boxes(&format!("{css} .o{{padding:1px}}"), html, "t")[0][1], 56.0);
}

#[test]
fn text_wraps_at_words() {
    // 10px per character, 200px lines: "aaaa bbbb cccc dddd " is exactly 20.
    let lines = texts("", "<p>aaaa bbbb cccc dddd eeee");
    assert_eq!(lines.last(), Some(&[0.0, 20.0, 40.0, 20.0]));
    assert_eq!(lines.iter().filter(|l| l[1] == 0.0).count(), 4);
    assert!(texts("p{white-space:nowrap}", "<p>aaaa bbbb cccc dddd eeee").iter().all(|l| l[1] == 0.0));
}

#[test]
fn boxes_wrap_only_where_the_element_around_them_lets_them() {
    let css = "i,img{display:inline-block;width:90px;height:20px;vertical-align:top} .n{white-space:nowrap} .w{white-space:normal}";
    // How many lines there are.
    let lines = |html: &str| boxes(css, &format!("<div id=t>{html}</div>"), "t")[0][3] / 20.0;
    assert_eq!(lines("<i></i><i></i><i></i>"), 2.0);
    assert_eq!(lines("<b class=n><i></i><i></i><i></i></b>"), 1.0);
    assert_eq!(lines("<b class=n><img><img><img></b>"), 1.0);
    assert_eq!(lines("<b class=n>a<i></i>a<i></i>a<i></i>a</b>"), 1.0);
    // What is in the boxes does not matter, nor do elements around just one.
    assert_eq!(lines("<b class=n><i class=w></i><i class=w></i><i class=w></i></b>"), 1.0);
    assert_eq!(
        lines("<b class=n><b class=w><i></i></b><b class=w><i></i></b><b class=w><i></i></b></b>"),
        1.0
    );
    assert_eq!(lines("<b class=n><i></i></b><b class=n><i></i></b><b class=n><i></i></b>"), 2.0);
    assert_eq!(lines("<b class=n>a</b><i></i><i></i><b class=n>aaa</b>"), 2.0);
    // Spaces go by the element that they are in.
    assert_eq!(lines("<b class=n><i></i> <i></i> <i></i></b>"), 1.0);
    assert_eq!(lines("<b class=n><i></i><i></i><b class=w> </b><i></i></b>"), 2.0);
}

#[test]
fn white_space_trim_and_values() {
    let width = |css: &str, body: &str| boxes(css, body, "t")[0][2];
    let width_of =
        |declarations: &str, body: &str| width(&format!("#t{{display:inline-block;{declarations}}}"), body);
    assert_eq!(width_of("white-space:break-spaces nowrap", "<span id=t> </span>"), 10.0);
    assert_eq!(width_of("white-space:preserve-breaks nowrap", "<span id=t>x  y</span>"), 30.0);
    assert_eq!(width_of("white-space:discard", "<span id=t>a b c</span>"), 30.0);
    assert_eq!(
        width(
            "#b{white-space:pre} #t{white-space-trim:discard-inner}",
            "<div id=b>[<span id=t>  x  </span>]</div>"
        ),
        10.0
    );
    let place = |css: &str| boxes(css, "<div id=b>a <span id=t>b</span></div>", "t")[0][0];
    assert_eq!(place("#b{white-space:normal} #t{white-space-trim:discard-before}"), 10.0);
    assert_eq!(place("#b{white-space:normal} #t{white-space-trim:discard-after}"), 20.0);
    assert_eq!(place("#b{white-space:normal}"), 20.0);
}

#[test]
fn visible_controls_separate_collapsible_spaces() {
    let css = "#t{display:inline-block;white-space:nowrap}";
    for control in ['\u{1}', '\u{7f}', '\u{81}', '\u{85}', '\u{9f}'] {
        let body = format!("<span id=t>a  {control}  b</span>");
        assert_eq!(boxes(css, &body, "t")[0][2], 50.0);
    }
    assert_eq!(boxes(css, "<span id=t>a \t\n b</span>", "t")[0][2], 30.0);
}

#[test]
fn white_space_ignores_bidi_controls() {
    let width = |body: &str| boxes("#t{display:inline-block;white-space:nowrap}", body, "t")[0][2];
    assert_eq!(width("<span id=t>a &#x202E; b</span>"), 40.0);
    assert_eq!(width("<span id=t>a   b</span>"), 30.0);
}

#[test]
fn line_break_modes() {
    let html = "<p>文文ぁ";
    assert_eq!(words("p{width:25px}", html).last(), Some(&[0.0, 20.0, 20.0]));
    assert_eq!(words("p{width:25px;line-break:loose}", html).last(), Some(&[0.0, 20.0, 10.0]));
}

#[test]
fn white_space_collapses_across_elements() {
    let words = texts("", "<p>  a <b> b </b> c  ");
    assert_eq!(words.iter().map(|w| w[0]).collect::<Vec<_>>(), [0.0, 20.0, 40.0]);
    assert_eq!(words[2][2], 10.0);
    assert_eq!(texts("", "<pre style='font-size:20px'>a  b\n\nc</pre>").last().unwrap()[1], 60.0);
}

#[test]
fn alignment_and_line_breaks() {
    assert_eq!(
        texts("p{text-align:center}", "<p>aa bb "),
        [[75.0, 0.0, 30.0, 20.0], [105.0, 0.0, 20.0, 20.0]]
    );
    assert_eq!(texts("p{text-align:right}", "<p>aa<br><br>bb").last(), Some(&[180.0, 40.0, 20.0, 20.0]));
}

#[test]
fn inline_boxes_split_across_lines() {
    let css = "#t{padding:0 10px;border:solid 0;border-width:0 5px}";
    let html = "<p>aaaaaaaa <span id=t>bbbbbb cccccc</span>";
    assert_eq!(boxes(css, html, "t"), [[90.0, 0.0, 75.0, 20.0], [0.0, 20.0, 75.0, 20.0]]);
}

#[test]
fn blocks_inside_inlines() {
    let html = "<div>a<span>b<div id=t>c</div>d</span>e</div>";
    assert_eq!(boxes("", html, "t"), [[0.0, 20.0, 200.0, 20.0]]);
    assert_eq!(texts("", html).last(), Some(&[10.0, 40.0, 10.0, 20.0]));
    // The block is part of the box of the element around it.
    let parts = [[10.0, 0.0, 10.0, 20.0], [0.0, 20.0, 200.0, 20.0], [0.0, 40.0, 10.0, 20.0]];
    assert_eq!(boxes("", "<div>a<span id=t>b<div>c</div>d</span>e</div>", "t"), parts);
    let css = "p{margin:0;width:30px;height:50%}#o{height:60px}";
    for inline in ["", "position:relative", "opacity:.5"] {
        let html = format!("<div id=o><a id=t style='{inline}'><b><p></p></b></a></div>");
        let whole = boxes(css, &html, "t").into_iter().filter(|part| part[3] > 0.0);
        assert_eq!(whole.collect::<Vec<_>>(), [[0.0, 0.0, 200.0, 30.0]], "{inline}");
    }
}

#[test]
fn inline_boxes_without_a_line_have_a_place_but_no_size() {
    let at = |html: &str| boxes("", html, "t");
    assert_eq!(at("<p>a</p><div>\n<span id=t></span>\n</div>"), [[0.0, 20.0, 0.0, 0.0]]);
    let start = [0.0; 4];
    // What starts before a block and ends after it is there too, but what is
    // between two blocks is nothing.
    let html = "<div>\n<span id=t>\n<div style=height:50px></div>\n</span>\n</div>";
    assert_eq!(at(html), [start, [0.0, 0.0, 200.0, 50.0], [0.0, 50.0, 0.0, 0.0]]);
    let html = "<span id=t><p>a</p> <p>b</p></span>";
    let parts = [[0.0, 0.0, 200.0, 20.0], [0.0, 20.0, 200.0, 20.0]];
    assert_eq!(at(html), [start, parts[0], parts[1], [0.0, 40.0, 0.0, 0.0]]);
    // Margins still meet across it, and a box with nothing else has no height.
    let html = "<p style=margin-bottom:10px>a</p><b></b><p id=t style=margin-top:30px>b</p>";
    assert_eq!(at(html), [[0.0, 50.0, 200.0, 20.0]]);
    assert_eq!(at("<div id=t><b></b></div>"), [[0.0, 0.0, 200.0, 0.0]]);
    // It does not take the trimming from the first line.
    let height = |html: &str| boxes("#t{line-height:3;text-box:trim-start}", html, "t")[0][3];
    assert_eq!(
        height("<div id=t><section><b></b><p>a</p></section></div>"),
        height("<div id=t><section><p>a</p></section></div>")
    );
}

#[test]
fn inline_blocks_shrink_to_fit_and_share_the_baseline() {
    let css = "#t{display:inline-block;padding:10px}";
    assert_eq!(boxes(css, "<p>aa <span id=t>bb cc</span>", "t"), [[30.0, 0.0, 70.0, 40.0]]);
    assert_eq!(texts(css, "<p>aa <span id=t>bb cc</span>")[0], [0.0, 10.0, 30.0, 20.0]);
}

#[test]
fn line_height_centers_text() {
    assert_eq!(texts("p{line-height:2}", "<p>a"), [[0.0, 10.0, 10.0, 20.0]]);
    assert_eq!(boxes("p{line-height:30px}", "<p id=t>a", "t")[0][3], 30.0);
}

#[test]
fn list_markers_hang_left() {
    let markers = texts("ol{margin:0}", "<ol start=9><li>a<li>b</ol>");
    assert_eq!(markers.iter().map(|m| m[0]).collect::<Vec<_>>(), [40.0, 10.0, 40.0, 0.0]);
}

#[test]
fn pictures_keep_their_proportions() {
    let svg = "<p><svg id=t viewBox='0 0 20 10' width=40></svg>";
    assert_eq!(boxes("", svg, "t"), [[0.0, 0.0, 40.0, 20.0]]);
    assert_eq!(boxes("#t{width:auto;height:50px}", svg, "t")[0][2..], [100.0, 50.0]);
    // The attribute is as good as the property.
    assert_eq!(boxes("#t{height:50px}", svg, "t")[0][2..], [40.0, 50.0]);
    assert_eq!(boxes("#t{width:10px}", svg, "t")[0][2..], [10.0, 5.0]);
}

#[test]
fn vertical_align_middle_centers_tall_boxes() {
    let css = "#t{display:inline-block;vertical-align:middle;width:9px;height:40px}";
    // The box's middle is a quarter em above the baseline.
    assert_eq!(boxes(css, "<p>a<span id=t></span>", "t"), [[10.0, 0.0, 9.0, 40.0]]);
    assert_eq!(texts(css, "<p>a<span id=t></span>")[0][1], 10.0);
}

#[test]
fn overflow_strings_reserve_their_shaped_width() {
    let css = "p{white-space:nowrap;overflow:hidden;text-overflow:'[...]'}";
    let words = texts(css, "<p>abcdefghijklmnopqrstuvwxyz");
    assert_eq!(words.last(), Some(&[150.0, 0.0, 50.0, 20.0]));
    assert_eq!(texts(css, "<p>short").len(), 1);
    let css = "p{white-space:nowrap;overflow:hidden;text-overflow:'x\\a\\2028 y'}";
    let words = texts(css, "<p>abcdefghijklmnopqrstuvwxyz");
    assert_eq!(words.last(), Some(&[170.0, 0.0, 30.0, 20.0]));
    let css = "p{width:25px;white-space:pre-wrap;overflow:hidden;text-overflow:'*'}";
    let words = texts(css, "<p>abcdef<span> </span><span> </span><span> </span>");
    assert_eq!(words[1][2], 10.0);
}

#[test]
fn first_lines_are_not_around_what_ends_them() {
    // Letters are 10px wide on the first line, and the ellipsis is 5px wide.
    let css = "p{width:75px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
        p::first-line{font-size:20px}";
    let size = |line: &[f32; 4]| [line[0], line[2]];
    let base = "p{font-size:10px}";
    let found: Vec<_> = texts(&format!("{base}{css}"), "<p>aaaaaaaa").iter().map(size).collect();
    assert_eq!(found, [[0.0, 70.0], [70.0, 5.0]]);
    // Nor are they around what ends a box after some lines.
    let css = "p{width:75px;line-clamp:1}p::first-line{font-size:20px}";
    let found: Vec<_> = texts(&format!("{base}{css}"), "<p>aa<br>bb").iter().map(size).collect();
    assert_eq!(found, [[0.0, 20.0], [20.0, 5.0]]);
}

#[test]
fn long_lines_end_in_an_ellipsis() {
    // 200px hold 20 characters, one of which is the ellipsis.
    let css = "p{white-space:nowrap;overflow:hidden;text-overflow:ellipsis}";
    let words = texts(css, "<p>aaaa bbbb <b>cccc dddd</b> eeee");
    assert_eq!(words.last(), Some(&[190.0, 0.0, 10.0, 20.0]));
    assert_eq!(words.iter().map(|w| w[2]).sum::<f32>(), 200.0);
    assert_eq!(texts(css, "<p>aaaa").len(), 1);
    // The first letter stays even if nothing fits.
    assert_eq!(texts(&format!("{css} p{{width:5px}}"), "<p>aaaa").len(), 2);
}

#[test]
fn boxes_cut_by_direction_have_their_edges_where_they_are_seen_to_end() {
    // The box is seen on both sides of `ab`, with its start on the right.
    let ends = |css: &str| {
        let css = format!("p{{direction:rtl;width:200px}} s{{direction:ltr;{css}}}");
        let texts = texts(&css, "<p>ab<s>cd אב</s>");
        let left = texts.iter().map(|text| text[0]).fold(f32::INFINITY, f32::min);
        let right = texts.iter().map(|text| text[0] + text[2]).fold(0.0, f32::max);
        [left, right]
    };
    assert_eq!(ends(""), [130.0, 200.0]);
    assert_eq!(ends("margin-left:20px"), [130.0, 200.0]);
    assert_eq!(ends("margin-right:5px"), [125.0, 195.0]);
}

#[test]
fn clamped_lines_keep_spaces_that_neither_collapse_nor_hang() {
    let shown = |html: &str| shown_words("p{width:40px;line-clamp:1}", html);
    assert_eq!(shown("<p style=white-space:pre>a  b\nc"), ["a  ", "…"]);
    assert_eq!(shown("<p style=white-space:pre-wrap>aa  bbbb"), ["aa", "…"]);
    assert_eq!(shown("<p>aa  bbbb"), ["aa", "…"]);
    // There is no hyphen without room for it.
    let widths =
        |html: &str| texts("p{width:40px;line-clamp:1}", html).iter().map(|text| text[2]).collect::<Vec<_>>();
    assert_eq!(widths("<p>aaa&shy;bbbb"), [30.0, 10.0]);
    assert_eq!(widths("<p>aa&shy;bbbb"), [30.0, 10.0]);
}

#[test]
fn lines_in_both_directions_are_cut_off_where_they_are_seen_to_end() {
    let css = "p{width:100px;white-space:pre;overflow:hidden;text-overflow:ellipsis}
               bdo{direction:rtl;unicode-bidi:bidi-override} .r{direction:rtl}";
    // 123456 FE…
    let html = "<p>123456 <bdo>ABCDEF</bdo>";
    assert_eq!(shown_words(css, html), ["123456 ", "EF", "…"]);
    assert_eq!(texts(css, html), [[0.0, 0.0, 70.0, 20.0], [70.0, 0.0, 20.0, 20.0], [90.0, 0.0, 10.0, 20.0]]);
    // …56 FEDCBA
    let html = "<p class=r><bdo>ABCDEF</bdo> 123456";
    let (seen, places) = (shown_words(css, html), texts(css, html));
    let place = |word: &str| places[seen.iter().position(|own| own == word).unwrap()];
    assert_eq!(place("…"), [0.0, 0.0, 10.0, 20.0]);
    assert_eq!(place("56"), [10.0, 0.0, 20.0, 20.0]);
    assert_eq!(place("ABCDEF"), [40.0, 0.0, 60.0, 20.0]);
    // The mark is not part of a box on the line that is higher than others.
    let html = "<p>aaaa<b style=vertical-align:10px>bbbbbbbbbb</b>";
    let places = texts(css, html);
    assert_eq!(shown_words(css, html), ["aaaa", "bbbbb", "…"]);
    assert_eq!((places[2][1], places[1][1]), (places[0][1], places[0][1] - 10.0));
    // It has a direction of its own.
    let css = format!("{css} p{{text-overflow:'\u{5d0}\u{5d1} 12'}}");
    let html = "<p>aaaaaaaaaaaaa";
    let (seen, places) = (shown_words(&css, html), texts(&css, html));
    assert_eq!(seen[0], "aaaaa");
    let place = |word: &str| places[seen.iter().position(|own| own == word).unwrap()][0];
    // The space after the letters is to the left of them.
    assert_eq!((place("12"), place("\u{5d0}\u{5d1} ")), (50.0, 70.0));
}

/// The text that shows, in the same order as [`texts`].
fn shown_words(css: &str, body: &str) -> Vec<String> {
    fn walk(fragment: &Fragment, out: &mut Vec<String>) {
        if let FragmentContent::Text { text, .. } = &fragment.content
            && fragment.rect.width > 0.0
        {
            out.push(text.to_string());
        }
        shown(fragment).iter().for_each(|child| walk(child, out));
    }
    let (_, tree) = run(css, body);
    let mut out = Vec::new();
    walk(tree.root.as_ref().unwrap(), &mut out);
    out
}

#[test]
fn a_body_without_a_box_does_not_scroll_the_window() {
    use spook_css::Overflow::{Auto, Scroll};
    let window = |css: &str| run(css, "<body><p>a").1.overflow;
    assert_eq!(window("body{overflow:scroll}"), [Scroll; 2]);
    assert_eq!(window("body{overflow:scroll;display:contents}"), [Auto; 2]);
    assert_eq!(window("body{overflow:scroll;display:none}"), [Auto; 2]);
}

#[test]
fn overflow_keeps_margins_inside() {
    let html = "<div id=t><p>a</p></div>";
    assert_eq!(boxes("p{margin:10px}", html, "t")[0], [0.0, 10.0, 200.0, 20.0]);
    assert_eq!(boxes("p{margin:10px} #t{overflow:hidden}", html, "t")[0], [0.0, 0.0, 200.0, 40.0]);
    assert_eq!(boxes("p{margin:10px} #t{display:flow-root}", html, "t")[0][3], 40.0);
}

#[test]
fn relative_boxes_move_without_making_room() {
    let html = "<div id=t>a</div><div id=u>b</div>";
    assert_eq!(boxes("#t{position:relative;top:5px;left:10%}", html, "t")[0], [20.0, 5.0, 200.0, 20.0]);
    assert_eq!(boxes("#t{position:relative;bottom:5px}", html, "u")[0][1], 20.0);
    let css = "b{position:relative;left:5px}";
    assert_eq!(texts(css, "<p>aa<b>bb</b>cc").iter().map(|w| w[0]).collect::<Vec<_>>(), [0.0, 25.0, 40.0]);
}

#[test]
fn absolute_boxes_follow_their_containing_block() {
    let html = "<div id=c><div><div id=t>ab</div></div></div>";
    let place = |css: &str| {
        let css = format!(
            "#c{{position:relative;margin:10px;border:2px solid;padding:3px;height:50px}} #t{{position:absolute;{css}}}"
        );
        boxes(&css, html, "t")[0]
    };
    // Without offsets it stays where it would have been.
    assert_eq!(place(""), [15.0, 15.0, 20.0, 20.0]);
    assert_eq!(place("top:0;left:0"), [12.0, 12.0, 20.0, 20.0]);
    assert_eq!(place("bottom:0;right:0"), [168.0, 48.0, 20.0, 20.0]);
    assert_eq!(place("inset:5px"), [17.0, 17.0, 166.0, 46.0]);
    assert_eq!(place("inset:0;width:50%;height:50%;margin:auto"), [56.0, 26.0, 88.0, 28.0]);
    assert_eq!(boxes("#t{position:absolute;bottom:0}", html, "t")[0][1], 80.0);
    // It takes no room, and makes the page longer.
    assert_eq!(boxes("#t{position:absolute}", html, "c")[0][3], 0.0);
    assert_eq!(run("#t{position:absolute;top:300px}", html).1.height, 320.0);
    assert_eq!(run("#t{position:fixed;top:300px}", html).1.height, 100.0);
}

#[test]
fn absolute_boxes_in_text_and_flex_containers() {
    let html = "<p>aa <span id=s>bb<i id=t>cc</i></span> dd";
    assert_eq!(boxes("#t{position:absolute}", html, "t")[0], [50.0, 0.0, 20.0, 20.0]);
    assert_eq!(
        boxes("#t{position:absolute;display:block;left:0} #s{position:relative}", html, "t")[0][0],
        30.0
    );
    let html = "<div id=c><div>a</div><div id=t>bb</div></div>";
    let css =
        "#c{display:flex;height:60px;justify-content:center;align-items:flex-end} #t{position:absolute}";
    assert_eq!(boxes(css, html, "t")[0], [90.0, 40.0, 20.0, 20.0]);
}

#[test]
fn absolute_boxes_in_inline_boxes_that_are_split() {
    let css = "s{position:relative} #t{position:absolute;inset:0}";
    let place = |html: &str| boxes(css, html, "t")[0];
    // From the start of the first line to the end of the last one.
    assert_eq!(place("<p>aa <s>bbbb<br>cccccccc<br>ddddd<i id=t></i></s>"), [30.0, 0.0, 20.0, 60.0]);
    assert_eq!(place("<p>aa <s><i id=t></i>bbbb<br>ddddd</s>"), [30.0, 0.0, 20.0, 40.0]);
    // On the right, that is the other way around.
    assert_eq!(
        boxes(&format!("p{{direction:rtl}}{css}"), "<p>aa <s>bbbb<br>ddddd<i id=t></i></s>", "t")[0],
        [150.0, 0.0, 50.0, 40.0]
    );
    // Only the direction of the lines counts for that.
    let html = "<p>aa <s style=direction:rtl>bbbb<br>ddddd<i id=t></i></s>";
    assert_eq!(place(html), [30.0, 0.0, 20.0, 40.0]);
    // It can be in another one that is split too.
    assert_eq!(place("<p>aa <b>b<s>b<br>ddddd<i id=t></i></s> e</b>"), [40.0, 0.0, 10.0, 40.0]);
    // A block splits it as well, and what is in that still belongs to it.
    assert_eq!(place("<div>aa <s>b<p>c</p>ddddd<i id=t></i></s></div>"), [30.0, 0.0, 20.0, 60.0]);
    assert_eq!(place("<div>aa <s>b<p>c<i id=t></i></p>ddddd</s></div>"), [30.0, 0.0, 20.0, 60.0]);
    // Lines without anything in them have no height.
    assert_eq!(place("<div><s><p>c</p><i id=t></i></s></div>"), [0.0, 0.0, 0.0, 20.0]);
    assert_eq!(place("<div>aa <b><s>b<p>c</p>ddddd<i id=t></i></s></b></div>"), [30.0, 0.0, 20.0, 60.0]);
    // Boxes in the split one have their own.
    let css = "s{position:relative} #t{position:absolute;inset:0} s::before{content:'';display:block;height:7px;position:relative}";
    assert_eq!(
        boxes(css, "<div><s>b<p style=position:relative>c<i id=t></i></p>d</s></div>", "t")[0][1],
        27.0
    );
}

#[test]
fn natural_widths_know_the_height_that_pictures_fill() {
    // Every picture is twice as wide as it is high.
    let width = |css: &str, html: &str| boxes(&format!("img{{height:100%}}{css}"), html, "t")[0][2];
    let html = "<div id=t><img></div>";
    assert_eq!(width("#t{float:left;height:60px}", html), 120.0);
    assert_eq!(width("#t{float:left}", html), 40.0);
    assert_eq!(width("#t{float:left;height:60px;max-height:50px}", html), 100.0);
    assert_eq!(width("#t{position:absolute;top:0;bottom:30px}", html), 140.0);
    assert_eq!(
        width("#t{width:max-content;height:50%}", &format!("<div style=height:80px>{html}</div>")),
        80.0
    );
    // Something in between has to have a height as well.
    let deep = |style: &str| format!("<div id=t><div style='{style}'><img></div></div>");
    assert_eq!(width("#t{float:left;height:60px}", &deep("height:50%")), 60.0);
    assert_eq!(width("#t{float:left;height:60px}", &deep("")), 40.0);
    // Items stretch, so that theirs is known.
    let row = |css: &str| format!("<div style='display:flex;height:50px;{css}'>{html}</div>");
    assert_eq!(width("", &row("")), 100.0);
    assert_eq!(width("", &row("align-items:start")), 40.0);
    let nested =
        "<div id=t style=float:left><div style=display:flex;height:50px><div><img></div></div></div>";
    assert_eq!(width("", nested), 100.0);
    // Without a doctype, blocks without a height are skipped.
    let page = "<div id=t style=float:left;height:60px><div><img></div></div>";
    let (doc, tree) = lay_out(spook_html::parse(page), "img{height:100%}");
    let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
    let mut out = Vec::new();
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
    assert_eq!(out[0][2], 120.0);
}

#[test]
fn the_height_of_the_content_can_be_a_limit() {
    let height = |css: &str| boxes(&format!("#t{{{css}}}"), "<div id=t><p>a<p>b</div>", "t")[0][3];
    assert_eq!(height("height:10px;min-height:min-content"), 40.0);
    assert_eq!(height("height:70px;min-height:fit-content"), 70.0);
    assert_eq!(height("height:70px;max-height:max-content"), 40.0);
    assert_eq!(height("height:10px;max-height:max-content"), 10.0);
    assert_eq!(height("display:flex;flex-direction:column;height:10px;min-height:max-content"), 40.0);
    assert_eq!(height("position:absolute;top:0;bottom:0;max-height:fit-content"), 40.0);
    assert_eq!(height("position:absolute;top:0;bottom:90px;min-height:fit-content"), 40.0);
    // Pictures are twice as wide as they are high.
    let size = |css: &str| boxes(&format!("#t{{{css}}}"), "<img id=t>", "t")[0][2..].to_vec();
    assert_eq!(size("width:100px;height:10px;min-height:min-content"), [100.0, 50.0]);
    assert_eq!(size("width:100px;height:90px;max-height:min-content"), [100.0, 50.0]);
    assert_eq!(size("width:10px;height:30px;min-width:min-content"), [60.0, 30.0]);
    assert_eq!(size("width:100px;height:30px;max-width:max-content"), [60.0, 30.0]);
    let css = "#t{float:left} p{width:10px;min-width:fit-content}";
    assert_eq!(boxes(css, "<div id=t><p>aaaa</div>", "t")[0][2], 40.0);
}

#[test]
fn vertical_alignment() {
    let css =
        |align: &str| format!("b{{display:inline-block;width:10px;height:40px;vertical-align:{align}}}");
    let top = |align: &str| boxes(&css(align), "<p>a<b id=t></b>", "t")[0][1];
    let text = |align: &str| texts(&css(align), "<p>a<b id=t></b>")[0][1];
    assert_eq!([top("baseline"), text("baseline")], [0.0, 25.0]);
    assert_eq!([top("top"), text("top")], [0.0, 0.0]);
    assert_eq!([top("bottom"), text("bottom")], [0.0, 20.0]);
    assert_eq!([top("text-top"), text("text-top")], [0.0, 0.0]);
    assert_eq!([top("middle"), text("middle")], [0.0, 10.0]);
    assert_eq!([top("-5px"), text("-5px")], [0.0, 20.0]);
    // Inline boxes are aligned with their parent, not with the line.
    let lines = texts("i{vertical-align:10px}", "<p>a<i>b<i>c");
    assert_eq!(lines.iter().map(|l| l[1]).collect::<Vec<_>>(), [20.0, 10.0, 0.0]);
}

#[test]
fn lines_are_aligned_to_the_middle_and_to_other_baselines() {
    let css =
        |more: &str| format!("p{{font-size:40px}}b{{display:inline-block;width:10px;height:10px;{more}}}");
    let top = |more: &str| boxes(&css(more), "<p>a<b id=t></b>", "t")[0][1];
    assert_eq!(top("baseline-shift:top"), 0.0);
    assert_eq!(top("baseline-shift:center"), 15.0);
    assert_eq!(top("vertical-align:text-bottom 5px"), 25.0);
    assert_eq!(top("alignment-baseline:central"), 15.0);
    let css = "i{display:inline-block;font-size:10px}";
    let first = |css: &str| texts(css, "<p>a<i>b<br>c</i>").iter().map(|t| t[1]).collect::<Vec<_>>();
    assert_eq!(first(css), [2.5, 0.0, 10.0]);
    assert_eq!(first(&format!("{css}i{{baseline-source:first}}")), [0.0, 7.5, 17.5]);
}

#[test]
fn text_box_trim_takes_away_what_is_around_lines() {
    let height = |css: &str, html: &str| boxes(&format!("#t{{line-height:3;{css}}}"), html, "t")[0][3];
    let html = "<div id=t><p>a<p>b</div>";
    assert_eq!(height("", html), 120.0);
    assert_eq!(height("text-box-trim:trim-start", html), 100.0);
    assert_eq!(height("text-box:trim-both", html), 80.0);
    assert_eq!(height("text-box:trim-end cap alphabetic", html), 95.0);
    // The first block has no line, or it is not at the edge.
    assert_eq!(height("text-box:trim-start", "<div id=t><p></p><p>a</div>"), 60.0);
    assert_eq!(height("text-box:trim-start", "<div id=t><p style='padding-top:1px'>a</div>"), 61.0);
    assert_eq!(height("text-box:trim-start", "<div id=t><span> </span><p>a</div>"), 60.0);
}

#[test]
fn text_box_trim_applies_to_each_column() {
    // Lines are 60 high, with 20 to trim above and below the text.
    let css = "#m{columns:3;column-gap:0;column-fill:auto;width:300px;height:150px;line-height:3;\
               orphans:1;widows:1} p{margin:0}";
    let places = |own: &str, html: &str| -> Vec<[f32; 2]> {
        texts(&format!("{css}{own}"), &format!("<div id=m>{html}</div>"))
            .iter()
            .map(|t| [t[0], t[1]])
            .collect()
    };
    let lines = "a<br>b<br>c<br>d<br>e";
    let block = format!("<p>{lines}</p>");
    let three = [[0.0, 0.0], [0.0, 60.0], [0.0, 120.0], [100.0, 0.0], [100.0, 60.0]];
    assert_eq!(places("#m{text-box:trim-both}", lines), three);
    assert_eq!(places("#m{text-box:trim-both}", &block), three);
    assert_eq!(places("p{text-box:trim-both;box-decoration-break:clone}", &block), three);
    // Otherwise a block is only trimmed where it starts and ends itself.
    let own = [[0.0, 0.0], [0.0, 60.0], [100.0, 20.0], [100.0, 80.0], [200.0, 20.0]];
    assert_eq!(places("p{text-box:trim-both}", &block), own);
    // That goes for each side alone.
    let start = [[0.0, 0.0], [0.0, 60.0], [0.0, 120.0], [100.0, 20.0], [100.0, 80.0]];
    assert_eq!(places("#m{text-box:trim-both} p{text-box:trim-start}", &block), start);
    let end = [[0.0, 0.0], [0.0, 60.0], [100.0, 0.0], [100.0, 60.0], [100.0, 120.0]];
    assert_eq!(places("#m{text-box:trim-both} p{text-box:trim-end}", &block), end);
    // Another block can be what a column starts with.
    let next = [[0.0, 0.0], [0.0, 60.0], [100.0, 0.0]];
    assert_eq!(places("#m{height:120px;text-box:trim-start}", "<p>a<br>b<p>c"), next);
    // Columns between boxes that go across are not at the edges of the box.
    let css = "#m{height:auto;text-box:trim-both} h1{column-span:all;margin:0;height:10px}";
    let between = [[0.0, 30.0], [100.0, 30.0], [200.0, 30.0]];
    assert_eq!(places(css, "<h1></h1><p>a<br>b<br>c</p><h1></h1>"), between);
}

#[test]
fn margin_trim_drops_margins_at_the_edges_of_a_box() {
    let css = "body{margin:0} #t,.root{display:flow-root} .a{height:50px;margin:10px 0 20px} .e{margin:30px 0 40px}";
    let get = |own: &str, html: &str, id: &str| {
        let [_, y, _, height] = boxes(&format!("{css} #t{{{own}}}"), html, id)[0];
        [y, height]
    };
    let two = "<div id=t><div class=a></div><div id=b class=a></div></div>";
    assert_eq!(get("", two, "t"), [0.0, 150.0]);
    assert_eq!(get("margin-trim:block-start", two, "t"), [0.0, 140.0]);
    assert_eq!(get("margin-trim:block-end", two, "t"), [0.0, 130.0]);
    assert_eq!(get("margin-trim:block;padding:5px 0", two, "t"), [0.0, 130.0]);
    assert_eq!(get("margin-trim:block", two, "b"), [70.0, 50.0]);
    // Empty blocks at the edges lose all of theirs.
    let empty = "<div id=t><p class=e></p><div class=a></div><p class=e><p id=e class=e></div>";
    assert_eq!(get("margin-trim:block-start", empty, "t"), [0.0, 90.0]);
    assert_eq!(get("margin-trim:block", empty, "t"), [0.0, 50.0]);
    assert_eq!(get("margin-trim:block", empty, "e"), [50.0, 0.0]);
    // So do nested ones that touch the edge, but not those behind a border, a
    // height or the edge of a formatting context.
    let nested = |style: &str| {
        format!("<div id=t><div style='{style}'><div class=a></div><p id=e class=e></div><p class=e></div>")
    };
    assert_eq!(get("margin-trim:block", &nested(""), "t"), [0.0, 50.0]);
    assert_eq!(get("margin-trim:block", &nested(""), "e"), [50.0, 0.0]);
    assert_eq!(get("margin-trim:block", &nested("border-bottom:1px solid"), "t"), [0.0, 91.0]);
    assert_eq!(get("margin-trim:block", &nested("height:70px"), "t"), [0.0, 70.0]);
    assert_eq!(get("margin-trim:block", &nested("display:flow-root"), "t"), [0.0, 100.0]);
    // The margins of the box itself stay.
    let around = |html: &str| format!("<div class=root><div id=t>{html}</div><div id=n class=a></div></div>");
    let own = "display:block;margin:15px 0;margin-trim:block";
    assert_eq!(get(own, &around("<div class=a></div>"), "t"), [15.0, 50.0]);
    assert_eq!(get(own, &around("<div class=a></div>"), "n"), [80.0, 50.0]);
    let own = "display:block;margin-trim:block-end";
    assert_eq!(get(own, &around("<p class=e>"), "n"), [10.0, 50.0]);
}

#[test]
fn text_box_trim_goes_by_the_last_line_that_line_clamp_shows() {
    let height = |css: &str, html: &str| boxes(&format!("#t{{line-height:3}}{css}"), html, "t")[0][3];
    let lines = "<div id=t>a<br>b<br>c<br>d<br>e</div>";
    let blocks = "<div id=t>a<div>b<p>c<br>d</p></div>e</div>";
    for html in [lines, blocks] {
        assert_eq!(height("#t{line-clamp:3;text-box:trim-end}", html), 160.0);
        // The last line only fits without what is below its text.
        assert_eq!(height("#t{line-clamp:auto;max-height:165px}", html), 120.0);
        assert_eq!(height("#t{line-clamp:auto;max-height:165px;text-box:trim-end}", html), 160.0);
        assert_eq!(height("#t{line-clamp:auto;max-height:155px;text-box:trim-end}", html), 100.0);
    }
    // A block in it can ask for that too, and one with padding keeps it from others.
    assert_eq!(height("#t{line-clamp:3} p{text-box:trim-end}", blocks), 160.0);
    assert_eq!(height("#t{line-clamp:3;text-box:trim-end} p{padding-bottom:1px}", blocks), 181.0);
    assert_eq!(height("#t{line-clamp:2} p{text-box:trim-end}", blocks), 120.0);
}

#[test]
fn text_indent_and_justify() {
    let html = "<p>aaaa bbbb cccc dddd eeee ffff";
    assert_eq!(texts("p{text-indent:30px}", html)[0][0], 30.0);
    let words = texts("p{text-align:justify;width:190px}", "<p>aaaa bbbb cccc dddddddd eeee");
    assert_eq!(words[2], [150.0, 0.0, 40.0, 20.0]);
    assert_eq!(words[4][0], 90.0);
    // Spaces where lines cannot end grow as well.
    let words = texts("p{text-align:justify;width:190px}", "<p>aaaa&nbsp;bbbb cccc dddddddd eeee");
    let lefts: Vec<f32> = words.iter().map(|word| word[0]).collect();
    assert_eq!(lefts[..3], [0.0, 75.0, 150.0]);
    let words = texts("p{width:190px}", "<p>aaaa&nbsp;bbbb cccc dddddddd eeee");
    assert_eq!(words[0], [0.0, 0.0, 100.0, 20.0]);
}

#[test]
fn text_indent_can_be_for_other_lines() {
    let lefts = |indent: &str, html: &str| {
        let css = format!("#t{{width:80px;text-indent:{indent}}}");
        texts(&css, html).iter().map(|text| text[0]).collect::<Vec<_>>()
    };
    // One line that wraps, and one after a forced break.
    let html = "<p id=t>aaaa bbbb<br>cccc";
    assert_eq!(lefts("30px", html), [30.0, 0.0, 0.0]);
    assert_eq!(lefts("30px each-line", html), [30.0, 0.0, 30.0]);
    assert_eq!(lefts("30px hanging", html), [0.0, 30.0, 30.0]);
    assert_eq!(lefts("30px hanging each-line", html), [0.0, 30.0, 0.0]);
    assert_eq!(lefts("30px hanging", "<p id=t dir=rtl>aaaa bbbb"), [40.0, 10.0]);
    // Text after a block is not on the first line of the container.
    let html = "<div id=t>aa<div>bb</div>cc</div>";
    assert_eq!(lefts("30px", html), [30.0, 30.0, 0.0]);
    assert_eq!(lefts("30px each-line", html), [30.0, 30.0, 30.0]);
    assert_eq!(lefts("30px hanging", html), [0.0, 0.0, 30.0]);
    assert_eq!(lefts("30px", "<div id=t><div>bb</div>cc</div>"), [30.0, 0.0]);
    assert_eq!(lefts("30px", "<div id=t>aa<b><div>bb</div></b>cc</div>"), [30.0, 30.0, 0.0]);
}

#[test]
fn overflow_clip_margins_move_where_content_is_cut_off() {
    let clip = |css: &str| {
        let css = format!("#t{{width:60px;height:40px;padding:10px;border:5px solid;{css}}}");
        let (_, tree) = run(&css, "<div id=t></div>");
        let mut found = Vec::new();
        clips(tree.root.as_ref().unwrap(), &mut found);
        found
    };
    assert_eq!(clip("overflow:clip"), [[5.0, 5.0, 80.0, 60.0]]);
    assert_eq!(clip("overflow:clip;overflow-clip-margin:3px"), [[2.0, 2.0, 86.0, 66.0]]);
    assert_eq!(clip("overflow:clip;overflow-clip-margin:border-box"), [[0.0, 0.0, 90.0, 70.0]]);
    assert_eq!(clip("overflow:clip;overflow-clip-margin:content-box 1px"), [[14.0, 14.0, 62.0, 42.0]]);
    assert_eq!(clip("overflow:clip;overflow-clip-margin:-50px"), [[55.0, 55.0, 0.0, 0.0]]);
    assert_eq!(clip("contain:paint;overflow-clip-margin:3px"), [[2.0, 2.0, 86.0, 66.0]]);
    // What scrolls is cut off where it does.
    for overflow in ["hidden", "auto", "scroll"] {
        let css = format!("overflow:{overflow};overflow-clip-margin:3px");
        assert_eq!(clip(&css), clip(&format!("overflow:{overflow}")), "{overflow}");
        // A margin can cut off more than that, but show no more.
        for (margin, rect) in [
            ("content-box", [15.0, 15.0, 60.0, 40.0]),
            ("content-box 20px", [5.0, 5.0, 80.0, 60.0]),
            ("-2px", [7.0, 7.0, 76.0, 56.0]),
            ("border-box -7px", [5.0, 5.0, 80.0, 60.0]),
        ] {
            let css = format!("overflow:{overflow};overflow-clip-margin:{margin}");
            assert_eq!(clip(&css), [rect], "{css}");
        }
    }
    assert!(clip("overflow-clip-margin:3px").is_empty());
}

fn clips(fragment: &Fragment, out: &mut Vec<[f32; 4]>) {
    out.extend(fragment.clip().map(|clip| [clip.rect.x, clip.rect.y, clip.rect.width, clip.rect.height]));
    fragment.children.iter().for_each(|child| clips(child, out));
}

#[test]
fn lines_end_between_words_without_spaces() {
    let lines =
        [[0.0, 0.0, 40.0, 20.0], [40.0, 0.0, 30.0, 20.0], [70.0, 0.0, 40.0, 20.0], [0.0, 20.0, 30.0, 20.0]];
    let words = "<p>ภาษาไทยภาษาไทย";
    assert_eq!(texts("p{width:115px}", words), lines);
    assert_eq!(texts("p{width:115px;word-break:keep-all}", words), lines);
    let manual = texts("p{width:115px;word-break:manual}", words);
    assert!(manual.iter().all(|text| text[1] == 0.0));
    // Elements in a word do not cut it.
    let cut = texts("p{width:45px}", "<p>ภาษาไทยภา<b>ษา</b>ไทย");
    assert_eq!(cut.iter().map(|text| text[1]).collect::<Vec<_>>(), [0.0, 20.0, 40.0, 40.0, 60.0]);
    let nowrap = texts("p{width:45px;white-space:nowrap}", words);
    assert!(nowrap.iter().all(|text| text[1] == 0.0));
    let width = |css: &str| boxes(&format!("#t{{width:{css}}}"), "<p id=t>ภาษาไทยภาษาไทย", "t")[0][2];
    assert_eq!([width("min-content"), width("max-content")], [40.0, 140.0]);
    // A soft hyphen is only shown where the line ends at it.
    let hyphen = |css: &str| texts(css, "<p>ภาษาไทยภาษาไทย&shy;XX")[3..].to_vec();
    assert_eq!(hyphen("p{width:155px}"), [[110.0, 0.0, 40.0, 20.0], [0.0, 20.0, 20.0, 20.0]]);
    assert_eq!(hyphen("p{width:145px}"), [[0.0, 20.0, 30.0, 20.0], [30.0, 20.0, 20.0, 20.0]]);
}

#[test]
fn text_autospace_keeps_scripts_apart() {
    let lefts = |css: &str, html: &str| {
        texts(&format!("p{{{css}}}"), html).iter().map(|text| text[0]).collect::<Vec<_>>()
    };
    let normal = "text-autospace:normal";
    // An eighth of the font size is 2.5.
    assert_eq!(lefts("", "<p>国国XX国"), [0.0, 10.0, 20.0, 40.0]);
    assert_eq!(lefts(normal, "<p>国国XX国"), [0.0, 10.0, 22.5, 45.0]);
    assert_eq!(lefts(normal, "<p>国1国"), [0.0, 12.5, 25.0]);
    assert_eq!(lefts("text-autospace:ideograph-alpha", "<p>国1"), [0.0, 10.0]);
    assert_eq!(lefts("text-autospace:ideograph-numeric", "<p>国1"), [0.0, 12.5]);
    assert_eq!(lefts("text-autospace:ideograph-numeric", "<p>国X"), [0.0, 10.0]);
    assert_eq!(lefts("text-autospace:normal;white-space:nowrap", "<p>国X"), [0.0, 12.5]);
    // Marks belong to the letter before them, and punctuation is no letter.
    assert_eq!(lefts(normal, "<p>国\u{301}X"), [0.0, 22.5]);
    assert_eq!(lefts(normal, "<p>国 X"), [0.0, 20.0]);
    assert_eq!(lefts(normal, "<p dir=rtl>国X"), [177.5, 190.0]);
    // The innermost element around both decides, and so do its edges.
    assert_eq!(lefts(normal, "<p>国<b>X</b>"), [0.0, 12.5]);
    assert_eq!(lefts("", "<p>国<b style='text-autospace:normal'>X</b>"), [0.0, 10.0]);
    assert_eq!(lefts(normal, "<p>国<b style='margin-left:1px'>X</b>"), [0.0, 11.0]);
}

#[test]
fn text_autospace_is_not_there_at_the_end_of_a_line() {
    let css = "#t{text-autospace:normal;width:41px}";
    let lines = texts(css, "<p id=t>国国国国X国");
    assert_eq!(lines[3], [30.0, 0.0, 10.0, 20.0]);
    assert_eq!([lines[4][0], lines[4][1], lines[5][0]], [0.0, 20.0, 12.5]);
    let width =
        |css: &str| boxes(&format!("#t{{text-autospace:normal;width:{css}}}"), "<p id=t>国X", "t")[0][2];
    assert_eq!(width("max-content"), 22.5);
    assert_eq!(width("min-content"), 10.0);
    // It is not part of what is aligned either.
    let right = texts("p{text-autospace:normal;text-align:right}", "<p>国<br>X");
    assert_eq!(right[0], [190.0, 0.0, 10.0, 20.0]);
}

#[test]
fn text_indent_counts_for_the_width_of_lines_that_have_it() {
    let width = |css: &str, html: &str| boxes(&format!("#t{{{css}}}"), html, "t")[0][2];
    let html = "<p id=t>aaaa<br>bb";
    assert_eq!(width("width:max-content;text-indent:30px", html), 70.0);
    assert_eq!(width("width:max-content;text-indent:30px hanging", html), 50.0);
    assert_eq!(width("width:max-content;text-indent:90px each-line", "<p id=t>aaaa<br>"), 130.0);
    assert_eq!(width("width:min-content;text-indent:30px hanging", "<p id=t>aaaa bbbb"), 70.0);
    // No line has it.
    assert_eq!(width("width:min-content;text-indent:90px hanging", "<p id=t>aaaa"), 40.0);
}

#[test]
fn image_sizes() {
    let size = |css: &str| boxes(&format!("img{{{css}}}"), "<p><img id=t>", "t")[0][2..].to_vec();
    assert_eq!(size(""), [40.0, 20.0]);
    assert_eq!(size("width:100px"), [100.0, 50.0]);
    assert_eq!(size("height:50%;width:auto"), [40.0, 20.0]);
    assert_eq!(size("height:10px"), [20.0, 10.0]);
    assert_eq!(size("max-width:20px"), [20.0, 10.0]);
    assert_eq!(size("min-height:30px"), [60.0, 30.0]);
    assert_eq!(size("max-width:20px;min-height:30px"), [20.0, 30.0]);
    assert_eq!(size("width:100px;padding:5px;box-sizing:border-box"), [100.0, 55.0]);
    assert_eq!(boxes("", "<p><img id=t width=80>", "t")[0][2..], [80.0, 40.0]);
    assert_eq!(boxes("img{width:20px}", "<p><img id=t width=80>", "t")[0][2..], [20.0, 10.0]);
    assert_eq!(boxes("", "<p><iframe id=t>", "t")[0][2..], [304.0, 154.0]);
}

const FLOATS: &str = "#l{float:left;width:50px;height:30px} #r{float:right;width:50px;height:30px}";

#[test]
fn text_flows_around_floats() {
    let html = "<div id=l></div><div id=r></div><p>aaaa bbbb cccc dddd";
    let words = texts(FLOATS, html);
    // Two lines fit beside the floats, the rest goes below.
    assert_eq!(words[0], [50.0, 0.0, 50.0, 20.0]);
    assert_eq!(words[1], [100.0, 0.0, 40.0, 20.0]);
    assert_eq!(words[2][..2], [50.0, 20.0]);
    assert_eq!(texts(FLOATS, &format!("{html} eeee"))[4], [0.0, 40.0, 40.0, 20.0]);
    assert_eq!(boxes(FLOATS, html, "r")[0], [150.0, 0.0, 50.0, 30.0]);
    // The block itself ignores them, and they take no room.
    assert_eq!(boxes(FLOATS, "<div id=t><div id=l></div></div>", "t")[0][3], 0.0);
    assert_eq!(
        boxes(&format!("{FLOATS} #t{{overflow:hidden}}"), "<div id=t><div id=l></div></div>", "t")[0][3],
        30.0
    );
}

#[test]
fn columns() {
    let place = |css: &str, html: &str| {
        boxes(&format!("body{{margin:0}} #a{{columns:2;column-gap:20px;width:220px}} {css}"), html, "t")
    };
    // Both columns get the same height.
    let four = "<div id=a><p></p><p></p><p class=t></p><p></p></div>";
    let css = "p{height:20px;margin:0} .t{}";
    let find = |css: &str, html: &str| place(css, html);
    let html = four.replace("class=t", "id=t");
    assert_eq!(find(css, &html), [[120.0, 0.0, 100.0, 20.0]]);
    // A box is cut where a column ends.
    let tall = "<div id=a><div id=t style='height:100px'></div></div>";
    assert_eq!(find("", tall), [[0.0, 0.0, 100.0, 50.0], [120.0, 0.0, 100.0, 50.0]]);
    // With a height, columns fill up first.
    let css = "#a{height:80px;column-fill:auto}";
    assert_eq!(find(css, tall), [[0.0, 0.0, 100.0, 80.0], [120.0, 0.0, 100.0, 20.0]]);
    // What must not be cut moves on, and margins end with the column.
    let css = "#a{height:80px;column-fill:auto} p{height:50px;margin:0} #t{break-inside:avoid}";
    let two = "<div id=a><p></p><p id=t></p></div>";
    assert_eq!(find(css, two), [[120.0, 0.0, 100.0, 50.0]]);
    let css = "#a{height:80px;column-fill:auto} p{height:70px;margin:30px 0 0} p:first-child{margin:0}";
    assert_eq!(find(css, two), [[120.0, 0.0, 100.0, 70.0]]);
    assert_eq!(find("p{height:10px;margin:0} #t{break-before:column}", two), [[120.0, 0.0, 100.0, 10.0]]);
    // Boxes that go across have columns above and below.
    let css = "p{height:20px;margin:0} #t{column-span:all;height:10px}";
    let across = "<div id=a><div><p></p><p></p><div id=t></div><p></p></div></div>";
    assert_eq!(find(css, across), [[0.0, 20.0, 220.0, 10.0]]);
    let after = "<div id=a><p></p><p></p><h1></h1><p id=t></p></div>";
    let css = "p{height:20px;margin:0} h1{column-span:all;height:10px;margin:5px 0}";
    assert_eq!(find(css, after), [[0.0, 40.0, 100.0, 10.0], [120.0, 40.0, 100.0, 10.0]]);
}

#[test]
fn columns_are_no_higher_for_a_thousandth_of_a_pixel() {
    let css = "#m{columns:3;column-gap:0;width:150px} s{display:block;column-span:all;height:10px}\
               div div{position:relative} p{position:absolute;top:100px;width:50px;height:66.667%} i{display:block;height:300px}";
    let html = "<div id=m><div><p id=p></p><i></i></div><s id=t></s></div>";
    assert_eq!(boxes(css, html, "t"), [[0.0, 100.0, 150.0, 10.0]]);
    assert_eq!(boxes(css, html, "p"), [[50.0, 0.0, 50.0, 100.0], [100.0, 0.0, 50.0, 100.0]]);
    // A border below a box that can be cut anywhere does not keep all of it together.
    let html = "<div id=m><div id=b style='border-bottom:3px solid'><i></i></div></div>";
    assert_eq!(boxes(css, html, "b"), [0.0, 50.0, 100.0].map(|x| [x, 0.0, 50.0, 101.0]));
}

#[test]
fn boxes_across_all_columns_go_below_what_is_before_them() {
    let place = |body: &str| {
        let css = "#m{columns:2;column-gap:0;width:200px} s{display:block;column-span:all;height:10px}";
        boxes(css, &format!("<div id=m>{body}</div>"), "t")
    };
    // Only the margins of two in a row collapse.
    let two = "<s style=margin-bottom:20px></s><s id=t style=margin-top:30px></s>";
    assert_eq!(place(two), [[0.0, 40.0, 200.0, 10.0]]);
    // That is so only if they are in the same box.
    let two = "<s style=margin-bottom:20px></s><div><s id=t style=margin-top:30px></s></div>";
    assert_eq!(place(two), [[0.0, 60.0, 200.0, 10.0]]);
    // What is positioned before it is cut into the columns above, all of it.
    let tall = |css: &str| {
        let tall = format!(
            "<div style=position:relative;height:100px><p id=t style=position:absolute;{css}></p></div>"
        );
        place(&format!("{tall}<s></s><p style=height:100px></p>"))
    };
    let whole = [[0.0, 0.0, 50.0, 100.0], [100.0, 0.0, 50.0, 100.0]];
    assert_eq!(tall("top:0;width:50px;height:200px"), whole);
    assert_eq!(tall("top:100px;width:50px;height:100px"), whole[1..]);
    // The first one takes nothing from the height of the box around it.
    let two =
        "<div style=height:80px><s style=margin-bottom:20px></s></div><s id=t style=margin-top:20px></s>";
    assert_eq!(place(two), [[0.0, 90.0, 200.0, 10.0]]);
    assert_eq!(place("<p style=float:left;width:50px;height:180px></p><div><s id=t></s></div>")[0][1], 90.0);
    // Content that is too tall for its box counts too, and the next box is below.
    let after = "<div style=height:0><p style=height:60px></p><s></s></div><p id=t style=height:40px></p>";
    assert_eq!(place(after), [[0.0, 40.0, 100.0, 20.0], [100.0, 40.0, 100.0, 20.0]]);
    // What is after it starts in the columns below even if it is higher up.
    let after = "<p style=height:60px></p><s></s><p id=t style=margin-top:-40px;height:100px></p>";
    assert_eq!(place(after), [[0.0, 0.0, 100.0, 70.0], [100.0, 40.0, 100.0, 30.0]]);
    // What contains fixed boxes keeps it in the columns.
    let inside = "<div style=transform:scale(1)><s id=t style=height:80px></s></div>";
    assert_eq!(place(inside), [[0.0, 0.0, 100.0, 40.0], [100.0, 0.0, 100.0, 40.0]]);
}

#[test]
fn rows_in_columns_know_what_was_taken_out() {
    let css = "#a{columns:2} #b{display:flex;break-inside:avoid} p{position:absolute;top:0}";
    for display in ["flex", "grid"] {
        let css = format!("{css} #b{{display:{display}}}");
        assert_eq!(texts(&css, "<div id=a><div id=b><p>x</p><i>y</i><i>z</i></div></div>").len(), 3);
    }
}

/// Runs a test with more stack, like pages have. Boxes deep in others need it
/// without optimizations.
fn with_room(test: fn()) {
    let thread = std::thread::Builder::new().stack_size(64 << 20);
    thread.spawn(test).unwrap().join().unwrap();
}

#[test]
fn absurd_columns_do_no_harm() {
    with_room(lay_out_absurd_columns);
}

fn lay_out_absurd_columns() {
    let deep = format!("{}{}", "<div class=a>x".repeat(100), "</div>".repeat(100));
    let wide = "<div class=a><p></p><p></p></div>".repeat(200);
    for css in [
        ".a{columns:1000000 1px;height:1px} p{height:1e9px}",
        ".a{columns:3;column-fill:auto;height:0} p{height:1e6px;break-inside:avoid}",
        ".a{columns:3} p{break-before:column;break-after:avoid;orphans:1000000000}",
        ".a{column-width:0;column-gap:1e30px} p{margin:-1e30px;column-span:all}",
        ".a{columns:2;column-height:0;display:block} p{float:left;height:1e30px}",
    ] {
        assert_eq!(texts(css, &deep).len(), 100, "{css}");
        for body in [&deep, &wide] {
            let count = fragments(css, body);
            assert!(count < 500_000, "{count} fragments for {css}");
        }
    }
    // Content is no longer cut once there are too many pieces of it.
    let css = ".a{columns:1000 1px;height:1px} p{height:1e9px}";
    let many = "<div class=a><p></p></div>".repeat(3000);
    let count = fragments(css, &many);
    assert!(count > 100_000 && count < 1_000_000, "{count}");
}

#[test]
fn infinitely_wide_boxes_have_a_column() {
    // Each of these is ten million times as wide as the one around it.
    let css = "div{width:1e9%;column-width:10px;column-gap:100%}";
    for depth in 1..9 {
        let html = format!("{}<p>x", "<div>".repeat(depth));
        assert!(fragments(css, &html) > depth, "{depth}");
    }
}

/// How many fragments a page has.
fn fragments(css: &str, body: &str) -> usize {
    fn count(fragment: &Fragment) -> usize {
        1 + fragment.children.iter().map(count).sum::<usize>()
    }
    count(run(css, body).1.root.as_ref().unwrap())
}

#[test]
fn rows_without_a_share_close() {
    let height = |rows: &str, css: &str| {
        let css = format!("#a{{display:grid;grid-template-rows:{rows}}} #t{{height:50px}} #b{{{css}}}");
        boxes(&css, "<div id=a><div id=b><div id=t></div></div></div>", "a")[0][3]
    };
    assert_eq!(height("0fr", "overflow:hidden"), 0.0);
    assert_eq!(height("0fr", "min-height:0"), 0.0);
    assert_eq!(height("0fr", "min-height:20px"), 20.0);
    assert_eq!(height("0fr", ""), 50.0);
    assert_eq!(height("0.5fr", "overflow:hidden"), 25.0);
    assert_eq!(height("1fr", "overflow:hidden"), 50.0);
    assert_eq!(height("auto", "overflow:hidden"), 50.0);
}

#[test]
fn spaces_between_items_take_no_room() {
    for display in ["flex", "inline-flex", "grid", "inline-grid"] {
        for space in ["normal", "pre", "pre-wrap", "break-spaces"] {
            let css = format!(
                "#a{{display:{display};white-space:{space};justify-content:start;vertical-align:top}} b{{width:30px;height:9px}}"
            );
            let html = "<div id=a>\n  <b id=t></b>\n\t<b></b>\n</div>";
            assert_eq!(boxes(&css, html, "t")[0], [0.0, 0.0, 30.0, 9.0], "{display} {space}");
            let height = if display.ends_with("flex") { 9.0 } else { 18.0 };
            assert_eq!(boxes(&css, html, "a")[0][3], height, "{display} {space}");
        }
    }
}

#[test]
fn pictures_that_follow_a_width_do_not_hold_it_open() {
    // Images are 40 wide. The box of the item is 24 wide if there is room.
    let width = |css: &str| {
        let css = format!("#a{{display:flex;width:12px}} #t{{width:24px}} img{{display:block;{css}}}");
        boxes(&css, "<div id=a><div id=t><img></div></div>", "t")[0][2]
    };
    assert_eq!(width("width:100%"), 12.0);
    assert_eq!(width("max-width:100%"), 12.0);
    assert_eq!(width("width:calc(100% + 15px)"), 15.0);
    assert_eq!(width("width:20px"), 20.0);
    assert_eq!(width(""), 24.0);
    // The widest that it can be is still that of the picture.
    let floats = boxes("#t{float:left} img{width:100%}", "<div id=t><img></div>", "t");
    assert_eq!(floats[0][2], 40.0);
}

#[test]
fn alignment() {
    let place = |css: &str, html: &str| {
        let css = format!("#a{{width:100px;height:100px}} #t{{width:20px;height:20px}} {css}");
        let [x, y, ..] = boxes(&css, html, "t")[0];
        [x, y]
    };
    let one = "<div id=a><div id=t></div></div>";
    // In a block all of the content moves.
    for (value, y) in [("center", 40.0), ("end", 80.0), ("space-between", 0.0), ("space-around", 40.0)] {
        assert_eq!(place(&format!("#a{{align-content:{value}}}"), one), [0.0, y], "{value}");
    }
    let tall = "#t{height:140px}";
    assert_eq!(place(&format!("#a{{align-content:end}} {tall}"), one), [0.0, 0.0]);
    assert_eq!(place(&format!("#a{{align-content:unsafe end}} {tall}"), one), [0.0, -40.0]);
    // Items that are too large stay at the start if that is asked for.
    for display in ["flex", "grid"] {
        let css = |value: &str| {
            format!("#a{{display:{display};grid-template-rows:100px;align-items:{value}}} {tall}")
        };
        assert_eq!(place(&css("center"), one), [0.0, -20.0], "{display}");
        assert_eq!(place(&css("safe center"), one), [0.0, 0.0], "{display}");
    }
    // `start` is where lines start, `flex-start` where items do.
    let row = |value: &str| {
        place(&format!("#a{{display:flex;flex-direction:row-reverse;justify-content:{value}}}"), one)[0]
    };
    assert_eq!([row("start"), row("left"), row("flex-start"), row("end")], [0.0, 0.0, 80.0, 80.0]);
    let rtl =
        |value: &str| place(&format!("#a{{direction:rtl;display:grid;justify-content:{value}}}"), one)[0];
    assert_eq!([rtl("start"), rtl("left"), rtl("right"), rtl("end")], [80.0, 0.0, 80.0, 0.0]);
    let own = "#a{display:grid} #t{justify-self:self-start;direction:rtl}";
    assert_eq!(place(own, one)[0], 80.0);
    assert_eq!(
        place(
            "#a{display:grid;justify-items:legacy center} #b{display:grid}",
            "<div id=a><div id=b style='width:100px'><div id=t></div></div></div>"
        )[0],
        40.0
    );
}

#[test]
fn text_flows_around_shapes() {
    let places = |css: &str| -> Vec<f32> {
        let css = format!("#l{{float:left;width:80px;height:80px;{css}}}");
        texts(&css, "<div id=l></div><p>a<br>b<br>c<br>d<br>e").iter().map(|rect| rect[0]).collect()
    };
    assert_eq!(places(""), [80.0, 80.0, 80.0, 80.0, 0.0]);
    assert_eq!(places("shape-outside:inset(20px 30px 20px 0)"), [0.0, 50.0, 50.0, 0.0, 0.0]);
    assert_eq!(places("shape-outside:inset(20px 30px);shape-margin:10px"), [60.0, 60.0, 60.0, 60.0, 0.0]);
    // It cannot reach out of the float.
    assert_eq!(places("shape-outside:inset(-50px)"), [80.0, 80.0, 80.0, 80.0, 0.0]);
    let triangle = places("shape-outside:polygon(0 0, 80px 80px, 0 80px)");
    assert_eq!(triangle, [20.0, 40.0, 60.0, 80.0, 0.0]);
    // Text does not have to start at whole pixels.
    let circle = places("shape-outside:circle()").into_iter().map(|x| (x * 10.0).round() / 10.0);
    assert_eq!(circle.collect::<Vec<_>>(), [74.6, 80.0, 80.0, 74.6, 0.0]);
}

#[test]
fn corner_shape_controls_where_text_starts_beside_a_float() {
    let places = |shape: &str| {
        let css = format!(
            "#l {{ float: left; width: 80px; height: 80px; shape-outside: border-box;
                   border-radius: 30px; corner-shape: {shape} }}"
        );
        texts(&css, "<div id=l></div><p>a<br>b<br>c<br>d").iter().map(|rect| rect[0]).collect::<Vec<_>>()
    };
    assert_eq!(places("notch"), [50.0, 80.0, 80.0, 50.0]);
    assert_eq!(places("square notch bevel square"), [50.0, 80.0, 80.0, 70.0]);
    assert_eq!(places("square"), [80.0; 4]);
}

#[test]
fn a_taller_word_does_not_narrow_the_line_before_it() {
    let css = "#a{float:left;width:50px;height:20px} #b{float:left;clear:left;width:100px;height:40px} \
               u{display:inline-block;width:120px;height:20px} i{display:inline-block;width:90px;height:40px}";
    let html = "<div id=a></div><div id=b></div><u id=t></u> <i></i>";
    assert_eq!(boxes(css, html, "t")[0][..2], [50.0, 0.0]);
}

#[test]
fn percentages_of_stretched_items_reach_inline_blocks() {
    let css = "#a{height:30px} #t{display:inline-block;width:10px;height:100%}";
    for display in ["flex", "grid"] {
        let css = format!("{css} #a{{display:{display}}}");
        assert_eq!(boxes(&css, "<div id=a><div><b id=t></b></div></div>", "t")[0][3], 30.0, "{display}");
        // These are in boxes that no element makes, or in pieces of inline ones.
        let css = format!(
            "#a{{display:{display};grid-auto-flow:column}} i{{display:block;height:100%}} b{{height:30px}}"
        );
        for inside in ["<u><i id=t></i></u>", "a<i id=t></i>", "<u>a<u><i id=t></i></u></u>"] {
            for height in ["auto", "30px"] {
                let html = format!("<div id=a style=height:{height}><b></b><div>{inside}</div></div>");
                assert_eq!(boxes(&css, &html, "t")[0][3], 30.0, "{display} {inside} {height}");
            }
        }
    }
}

#[test]
fn line_breaks_clear_floats() {
    let css = "i{float:left;width:50px;height:80px} b{float:right;width:50px;height:50px}";
    let second = |br: &str| texts(css, &format!("<p><i></i><b></b>a{br}b"))[1][1];
    assert_eq!(second("<br>"), 20.0);
    assert_eq!(second("<br clear=all>"), 80.0);
    assert_eq!(second("<br clear=left>"), 80.0);
    assert_eq!(second("<br clear=RIGHT>"), 50.0);
    assert_eq!(second("<br style='clear:right'>"), 50.0);
    // Also what comes after the lines goes below.
    let height = |html: &str| boxes(css, html, "t")[0][3];
    assert_eq!(height("<div id=t><i></i>a<br clear=all> </div>"), 80.0);
    assert_eq!(height("<div id=t><i></i>a<br clear=all>b</div>"), 100.0);
    assert_eq!(height("<div id=t style='text-box:trim-both'><i></i>a<br clear=all></div>"), 80.0);
}

#[test]
fn floats_stack_and_wrap() {
    let css = "i{float:left;width:80px;height:20px}";
    let html = "<i></i><i></i><i id=t></i>";
    assert_eq!(boxes(css, html, "t")[0], [0.0, 20.0, 80.0, 20.0]);
    // A float in the middle of a line stays on it if there is room.
    let html = "<p>aaaa <i id=t></i>bbbb";
    assert_eq!(boxes(css, html, "t")[0], [0.0, 0.0, 80.0, 20.0]);
    assert_eq!(texts(css, html)[0][0], 80.0);
    let html = "<p>aaaaaaaa bbbbb <i id=t></i>c";
    assert_eq!(boxes(css, html, "t")[0], [0.0, 20.0, 80.0, 20.0]);
    assert_eq!(texts(css, html).last().unwrap()[..2], [150.0, 0.0]);
    assert_eq!(boxes("i{float:left} b{float:left}", "<b id=t>aa<i>bbb</i></b>", "t")[0][2], 50.0);
    // Rows start where those above end, whatever that is rounded to.
    let css = "div{width:8.7em;font-size:16px} i{float:left;width:.87em;height:.87em}";
    let html = format!("<p>a</p><div>{}<i id=t></i></div>", "<i></i> ".repeat(99));
    assert_eq!(boxes(css, &html, "t")[0], [125.28, 145.28, 13.92, 13.92]);
}

#[test]
fn clearance_and_new_contexts() {
    let html = "<div id=l></div><div id=t>a</div>";
    let place = |css: &str| boxes(&format!("{FLOATS} #t{{{css}}}"), html, "t")[0];
    assert_eq!(place(""), [0.0, 0.0, 200.0, 20.0]);
    assert_eq!(place("clear:both;margin-top:10px"), [0.0, 30.0, 200.0, 20.0]);
    assert_eq!(place("clear:right"), [0.0, 0.0, 200.0, 20.0]);
    assert_eq!(place("overflow:hidden"), [50.0, 0.0, 150.0, 20.0]);
    assert_eq!(place("overflow:hidden;margin:0 10px 0 60px"), [60.0, 0.0, 130.0, 20.0]);
    assert_eq!(place("display:flex;width:180px"), [0.0, 30.0, 180.0, 20.0]);
    // Margins of children move their parent and the floats in it.
    let html = "<div id=c><div id=l></div><p>a</p></div>";
    let css = format!("{FLOATS} p{{margin-top:15px}}");
    assert_eq!(boxes(&css, html, "l")[0][1], 15.0);
    assert_eq!(texts(&css, html)[0][..2], [50.0, 15.0]);
}

#[test]
fn content_stays_beside_floated_sidebars() {
    let at = |css: &str, html: &str| {
        let css = format!(
            "section,main{{display:block;overflow:hidden}} section{{width:200px}} aside{{float:left;height:30px}}
             main{{margin-top:10px;height:20px}} {css}"
        );
        let html = format!("<section><div>{html}</div></section>");
        ["s", "t"].map(|id| boxes(&css, &html, id)[0])
    };
    let html = "<aside id=s><p>aaaa</p></aside><main id=t>b</main>";
    // The margin of the content moves both, as long as they fit.
    for (css, sidebar, content) in [
        ("aside{width:30%}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:30%} main{display:flow-root;overflow:visible}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:30%} main{width:70%}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:30%} main{width:calc(100% - 60px)}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:30%;margin-right:2%} main{width:68%}", [0.0, 60.0, 30.0], [64.0, 136.0]),
        ("aside{width:30%;float:right} main{width:70%}", [140.0, 60.0, 30.0], [0.0, 140.0]),
        ("aside{width:50px;padding:0 5px} main{padding:0 9px}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:30%;box-sizing:border-box;padding:0 5px}", [0.0, 60.0, 30.0], [60.0, 140.0]),
        ("aside{width:50px} main{margin-left:60px}", [0.0, 50.0, 30.0], [60.0, 140.0]),
        // As wide as the text in it, with a height that is known or not.
        ("", [0.0, 40.0, 30.0], [40.0, 160.0]),
        ("aside{height:auto}", [0.0, 40.0, 20.0], [40.0, 160.0]),
        ("aside{height:auto} p{display:inline}", [0.0, 40.0, 20.0], [40.0, 160.0]),
        ("aside{height:auto;max-width:30px}", [0.0, 30.0, 20.0], [30.0, 170.0]),
    ] {
        let [x, width, height] = sidebar;
        assert_eq!(at(css, html), [[x, 10.0, width, height], [content[0], 10.0, content[1], 20.0]], "{css}");
    }
    // One on each side.
    let two = "<aside id=s></aside><aside class=r></aside><main id=t>b</main>";
    let css = "aside{width:30%} .r{float:right;width:20%}";
    assert_eq!(at(css, two), [[0.0, 10.0, 60.0, 30.0], [60.0, 10.0, 100.0, 20.0]]);
    // Without room, as on narrow screens, the content goes below.
    for (css, sidebar, content) in
        [("aside{width:100%}", 200.0, 200.0), ("aside{width:40%} main{width:70%}", 80.0, 140.0)]
    {
        assert_eq!(at(css, html), [[0.0, 0.0, sidebar, 30.0], [0.0, 30.0, content, 20.0]], "{css}");
    }
}

#[test]
fn sidebars_and_what_clears_them() {
    let at = |css: &str, html: &str| {
        let css = format!(
            "main{{display:block;overflow:hidden;margin-top:10px;height:20px}} aside{{float:left;width:30%;height:30px}}
             .c::after{{content:'';clear:both;{css}}}"
        );
        ["s", "t"].map(|id| boxes(&css, html, id)[0])
    };
    let inside = "<div class=c><aside id=s></aside><main id=t>b</main></div>";
    let before = "<div class=c><aside id=s></aside></div><main id=t>b</main>";
    for css in ["display:block", "display:table"] {
        assert_eq!(at(css, inside), [[0.0, 10.0, 60.0, 30.0], [60.0, 10.0, 140.0, 20.0]], "{css}");
        assert_eq!(at(css, before), [[0.0, 0.0, 60.0, 30.0], [0.0, 40.0, 200.0, 20.0]], "{css}");
    }
    // The one that also keeps margins inside.
    let both = "display:table} .c::before{content:'';display:table";
    assert_eq!(at(both, inside), [[0.0, 0.0, 60.0, 30.0], [60.0, 10.0, 140.0, 20.0]]);
}

#[test]
fn boxes_inside_each_other_find_the_same_floats() {
    let place = |css: &str| {
        let css = format!("i{{float:left;width:50px;height:30px}} div{{margin-top:4px}} {css}");
        let html = "<i id=f></i><div id=a><div id=b><div id=c><p id=t>x</p></div></div></div>";
        ["f", "a", "b", "c", "t"].map(|id| boxes(&css, html, id)[0][1])
    };
    assert_eq!(place(""), [4.0; 5]);
    assert_eq!(place("#t{margin-top:9px}"), [9.0; 5]);
    // What clears the float goes below it, and the others stay where they are.
    assert_eq!(place("#t{clear:left}"), [4.0, 4.0, 4.0, 4.0, 34.0]);
    assert_eq!(place("#b{clear:left}"), [4.0, 4.0, 34.0, 34.0, 34.0]);
}

#[test]
fn margins_of_blocks_without_room_beside_floats_stay_below_those() {
    let css = "section{overflow:hidden;width:200px} b{display:block;overflow:hidden;height:10px;width:200px}
               i{display:block;float:left;width:200px;height:50px}";
    let at = |body: &str| {
        let body = format!("<section>{body}</section>");
        [boxes(css, &body, "f")[0], boxes(css, &body, "t")[0]]
    };
    let below = [[0.0, 0.0, 200.0, 50.0], [0.0, 50.0, 200.0, 10.0]];
    let float = "<div><i id=f></i></div>";
    assert_eq!(at(&format!("<div>{float}<b id=t style=margin-top:80px></b></div>")), below);
    assert_eq!(at(&format!("<div>{float}<span></span><b id=t style=margin-top:80px></b></div>")), below);
    assert_eq!(at(&format!("<div>{float}<div><b id=t style=margin-top:80px></b></div></div>")), below);
    // The margins around both still move them.
    let moved = at(&format!("<div style=margin-top:-20px>{float}<b id=t style=margin-top:80px></b></div>"));
    assert_eq!(moved, [[0.0, -20.0, 200.0, 50.0], [0.0, 30.0, 200.0, 10.0]]);
    // Floats next to each other take room together.
    let two = "<div><i id=f style=width:100px></i><i style=width:60px;height:20px></i>\
               <b id=t style=margin-top:80px;width:50px></b></div>";
    assert_eq!(at(two), [[0.0, 0.0, 100.0, 50.0], [100.0, 20.0, 50.0, 10.0]]);
    // With enough room, or beside nothing, the margin moves the float too.
    let fits = "<div><i id=f style=width:60px></i><b id=t style=margin-top:30px;width:100px></b></div>";
    assert_eq!(at(fits), [[0.0, 30.0, 60.0, 50.0], [60.0, 30.0, 100.0, 10.0]]);
    let flat = "<div><i id=f style=height:0></i><b id=t style=margin-top:30px></b></div>";
    assert_eq!(at(flat), [[0.0, 30.0, 200.0, 0.0], [0.0, 30.0, 200.0, 10.0]]);
}

#[test]
fn blocks_that_floats_may_not_overlap_need_room_for_their_own_width() {
    let css = "#l,#r{width:120px;height:30px} #l{float:left} #r{float:right} #t{overflow:hidden}";
    let place = |float: &str, css2: &str| {
        let html = format!("<div id={float}></div><div id=t><p style='width:100px;height:10px'></p></div>");
        boxes(&format!("{css} #t{{{css2}}}"), &html, "t")[0]
    };
    // What does not fit in the box sticks out of it, unless that is a table.
    assert_eq!(place("l", ""), [120.0, 0.0, 80.0, 10.0]);
    assert_eq!(place("r", ""), [0.0, 0.0, 80.0, 10.0]);
    assert_eq!(place("l", "display:table"), [0.0, 30.0, 100.0, 10.0]);
    assert_eq!(place("l", "min-width:90px"), [0.0, 30.0, 200.0, 10.0]);
    // Nothing fits where there is no room at all.
    assert_eq!(place("l", "} #l{width:100%"), [0.0, 30.0, 200.0, 10.0]);
    // The margin at the end gives way, and the one at the start does not.
    assert_eq!(place("l", "width:80px;margin-right:9px"), [120.0, 0.0, 80.0, 10.0]);
    assert_eq!(place("r", "width:80px;margin-left:9px"), [9.0, 30.0, 80.0, 10.0]);
    assert_eq!(place("l", "margin-right:99px"), [120.0, 0.0, 0.0, 10.0]);
    assert_eq!(place("r", "margin-left:99px"), [99.0, 30.0, 101.0, 10.0]);
    // Negative ones make the box wider, for which there has to be room.
    assert_eq!(place("l", "margin-right:-80px"), [120.0, 0.0, 80.0, 10.0]);
    assert_eq!(place("l", "margin-right:-81px"), [0.0, 30.0, 281.0, 10.0]);
    assert_eq!(place("l", "margin-left:-81px"), [-81.0, 30.0, 281.0, 10.0]);
    // Floats without any width are in no way.
    for float in ["width:0", "margin-right:-130px"] {
        assert_eq!(place("l", &format!("}} #l{{{float}")), [0.0, 0.0, 200.0, 10.0], "{float}");
    }
    assert_eq!(place("l", "margin:0 -50px} #l{width:0"), [-50.0, 0.0, 300.0, 10.0]);
}

fn gap_lines(css: &str, body: &str) -> Vec<[f32; 4]> {
    fn lines(f: &Fragment, out: &mut Vec<[f32; 4]>) {
        if let FragmentContent::Lines(items) = &f.content {
            out.extend(items.iter().map(|item| {
                let r = item.rect;
                [r.x, r.y, r.width, r.height]
            }));
        }
        for child in &f.children {
            lines(child, out);
        }
    }
    let (_, tree) = run(css, body);
    let mut out = Vec::new();
    lines(tree.root.as_ref().unwrap(), &mut out);
    out
}

#[test]
fn gap_rules_follow_tracks_and_wrapped_flex_lines() {
    let body = "<div><p></p><p></p><p></p><p></p></div>";
    let base = "width:90px;gap:10px;column-rule:4px solid;row-rule:2px solid";
    let grid = format!("div{{display:grid;grid-template:30px 30px/40px 40px;{base};column-rule-inset:5px}}");
    assert_eq!(gap_lines(&grid, body), [[43., 5., 4., 60.], [0., 34., 90., 2.]]);
    let flex = format!("div{{display:flex;flex-wrap:wrap;{base}}} p{{width:40px;height:30px}}");
    assert_eq!(gap_lines(&flex, body), [[43., 0., 4., 30.], [43., 40., 4., 30.], [0., 34., 90., 2.]]);
}

#[test]
fn gap_rules_cycle_across_flex_lines_but_restart_in_packed_tracks() {
    let body = "<div><p></p><p></p><p></p><p></p></div>";
    let flex = "div{display:flex;width:90px;flex-wrap:wrap;gap:10px;column-rule:2px solid,4px solid} p{width:40px;height:30px}";
    assert_eq!(gap_lines(flex, body), [[44., 0., 2., 30.], [43., 40., 4., 30.]]);
    let lanes = "div{display:grid-lanes;grid-template-columns:40px 40px;gap:10px;row-rule:2px solid,4px solid} p{height:30px}p:nth-child(3){grid-column:span 2}";
    let lines = gap_lines(lanes, body);
    assert!(lines.contains(&[0., 34., 40., 2.]));
    assert!(lines.contains(&[50., 34., 40., 2.]));
}

#[test]
fn normal_lane_rule_insets_use_the_whole_overlapping_spanner_gap() {
    let css = "div{display:grid-lanes;grid-template-columns:80px 80px;gap:40px;width:200px;\
               column-rule:4px solid;column-rule-inset:25%}p{height:40px;grid-column:1}\
               .right{grid-column:2}.short{height:20px;margin-bottom:-40px}#span{grid-column:1/3}";
    let body = "<div><p></p><p class=right style='height:45px'></p><p class=short></p>\
                <p class=short id=span></p><p></p><p class=right></p></div>";
    assert_eq!(gap_lines(css, body), [[98., 0., 4., 20.], [98., 140., 4., 20.]]);
}

#[test]
fn gap_rules_ignore_collapsed_lanes_and_fragmentation_breaks() {
    let css =
        "div{display:grid-lanes;grid-template-columns:repeat(auto-fit,40px);height:70px;gap:10px;rule:solid}";
    assert!(gap_lines(css, "<div></div>").is_empty());
    let css = "section{columns:2;column-fill:auto;height:50px;column-gap:0}div{display:grid;grid-template-rows:40px 40px;gap:20px;row-rule:solid}";
    assert!(gap_lines(css, "<section><div><p></p><p></p></div></section>").is_empty());
}

#[test]
fn moved_parts_of_tables_go_by_the_heights_around_them() {
    let top = |css: &str| {
        let css = format!("table{{border-spacing:0}} td{{padding:0}} #t{{height:40px;width:40px}} {css}");
        let body = "<table><tbody><tr><td><div id=t></div></td></tr></tbody></table>";
        boxes(&css, body, "t")[0][1]
    };
    let moved = "{position:relative;top:50%}";
    for part in ["td", "tr", "tbody"] {
        // Nothing says how high what is around it is, as its content decides.
        assert_eq!(top(&format!("{part}{moved}")), 0.0, "{part}");
        assert_eq!(top(&format!("{part}{{position:relative;top:9px}}")), 9.0, "{part}");
    }
    assert_eq!(top(&format!("td{moved} tr{{height:10px}}")), 5.0);
    assert_eq!(top(&format!("tr{moved} tbody{{height:10px}}")), 5.0);
    assert_eq!(top(&format!("tbody{moved} table{{height:10px}}")), 5.0);
}

#[test]
fn the_root_can_be_positioned() {
    let root = |css: &str| {
        let (_, tree) = run(&format!("html{{{css}}} p{{width:40px;height:20px}}"), "<p></p>");
        let rect = tree.root.unwrap().rect;
        ([rect.x, rect.y, rect.width, rect.height], tree.height)
    };
    let edge = "border:10px solid;left:30px;top:20px";
    for position in ["absolute", "fixed"] {
        let own = |css: &str| root(&format!("position:{position};{css}"));
        assert_eq!(own(&format!("{edge};width:50px;height:40px")), ([30.0, 20.0, 70.0, 60.0], 100.0));
        // Percentages are of the window.
        assert_eq!(own(&format!("{edge};width:50%;height:50%")), ([30.0, 20.0, 120.0, 70.0], 100.0));
        assert_eq!(own("inset:0;margin:5px"), ([5.0, 5.0, 190.0, 90.0], 100.0));
    }
    assert_eq!(root(&format!("position:relative;{edge}")), ([30.0, 20.0, 200.0, 40.0], 100.0));
    assert_eq!(root("position:relative;top:20px;height:300px").1, 320.0);
}

#[test]
fn pages_that_lock_scrolling_stay_as_wide_and_high_as_they_are() {
    let look = |css: &str| {
        let css = format!("p{{width:40px;height:300px}} {css}");
        let (_, tree) = run(&css, "<p></p>");
        let root = tree.root.unwrap();
        let body = root.children.iter().find(|child| child.is_box()).unwrap().rect;
        ([root.rect.x, root.rect.y, root.rect.width, body.width], tree.height)
    };
    for lock in ["position:fixed", "position:absolute"] {
        for width in ["", ";width:100%", ";left:0;right:0", ";left:0", ";direction:rtl"] {
            let css = format!("html{{{lock};overflow:hidden{width}}}");
            assert_eq!(look(&css), ([0.0, 0.0, 200.0, 200.0], 300.0), "{css}");
        }
        // Scripts keep what is seen in place like this.
        let css = format!("html{{{lock};overflow:hidden;top:-50px;width:100%}}");
        assert_eq!(look(&css).0, [0.0, -50.0, 200.0, 200.0], "{css}");
        // The body is as wide as its content without a width, as any other box.
        let css = format!("html{{overflow:hidden}} body{{{lock};overflow:hidden");
        assert_eq!(look(&format!("{css};width:100%}}")).0, [0.0, 0.0, 200.0, 200.0], "{css}");
        assert_eq!(look(&format!("{css}}}")).0, [0.0, 0.0, 200.0, 40.0], "{css}");
    }
}

#[test]
fn rules_between_balanced_columns_go_to_the_end_of_the_box() {
    let css = "div{columns:2;column-gap:10px;width:200px;column-rule:4px solid}p{height:60px}";
    let with = |more: &str, body: &str| gap_lines(&format!("{css}{more}"), body);
    let body = "<div><p></p></div>";
    assert_eq!(with("", body), [[98., 0., 4., 30.]]);
    assert_eq!(with("div{height:80px}", body), [[98., 0., 4., 80.]]);
    // Only the last columns do, below what goes across.
    let more = "div{height:100px}b{display:block;column-span:all;height:10px}";
    let lines = with(more, "<div><p></p><b></b><p></p></div>");
    assert_eq!(lines, [[98., 0., 4., 30.], [98., 40., 4., 60.]]);
    // In other columns, that is the end of each of those.
    let more = "section{columns:3;column-gap:0;column-fill:auto;width:600px;height:50px}div{height:120px}";
    assert_eq!(with(more, "<section><div><p></p></div></section>"), [[98., 0., 4., 50.]]);
}

#[test]
fn gap_rules_follow_wrapped_columns() {
    let css = "div{columns:2;column-gap:0;width:200px;column-height:20px;row-gap:10px;row-rule:4px solid;column-rule:repeat(auto,2px solid)}p{height:50px}";
    let lines = gap_lines(css, "<div><p></p></div>");
    assert!(lines.contains(&[99., 0., 2., 20.]));
    assert!(lines.contains(&[0., 23., 200., 4.]));
}

/// The boxes of all `<i>` in a grid 200 pixels wide.
fn grid(css: &str, items: usize) -> Vec<[f32; 4]> {
    let html: String = (0..items).map(|i| format!("<i id=t{i}>aa</i>")).collect();
    let css = format!("#g{{display:grid;{css}");
    (0..items).map(|i| boxes(&css, &format!("<div id=g>{html}</div>"), &format!("t{i}"))[0]).collect()
}

#[test]
fn subgrid_area_crossing_an_edge_starts_at_the_first_inherited_line() {
    let html = "<div><section><p id=t></p></section></div>";
    let css = "div{display:grid;grid-template-rows:10px 20px 40px;grid-template-areas:'a' 'a' 'a'}\
               section{display:grid;grid-template-rows:subgrid;grid-row:2/4}p{grid-row:a}";
    assert_eq!(boxes(css, html, "t")[0][3], 60.0);
}

#[test]
fn packed_subgrid_uses_resolved_intrinsic_rows_for_width() {
    let html = "<div id=t><i></i><section><p></p></section></div>";
    let css = "div{display:grid-lanes;grid-template-rows:min-content minmax(80px,max-content);\
               fit-tolerance:0;width:max-content}i{grid-row:1;width:30px;height:20px}\
               section{display:grid;grid-template-rows:subgrid}p{aspect-ratio:1;min-width:0}";
    assert_eq!(boxes(css, html, "t")[0][2], 80.0);
}

#[test]
fn subgrid_clamps_missing_lines_to_the_nearest_edge() {
    let html = "<div><section><i id=t></i></section></div>";
    for (line, expected) in [("missing", 30.0), ("8 / 10", 30.0), ("-6", 0.0)] {
        let css = format!(
            "div{{display:grid;grid-template-columns:30px 60px}}\
             section{{display:grid;grid-template-columns:subgrid;grid-column:1/-1}}\
             i{{grid-column:{line};height:10px}}"
        );
        assert_eq!(boxes(&css, html, "t")[0][0], expected);
    }
}

#[test]
fn subgrid_items_past_the_edge_are_in_the_way_of_others() {
    let html = "<div><section><i></i><i id=t></i></section></div>";
    for line in ["5", "4 / 9", "2"] {
        let css = format!(
            "div{{display:grid;grid-template-columns:30px 60px}}\
             section{{display:grid;grid-template-columns:subgrid;grid-column:1/-1}}\
             i{{grid-column:2;height:10px}}#t{{grid-column:{line}}}"
        );
        assert_eq!(boxes(&css, html, "t")[0], [30.0, 10.0, 60.0, 10.0]);
    }
}

#[test]
fn columns_know_the_rows_of_subgrids_with_vertical_text() {
    // Each of the words is on a line of its own, as the rows are that high.
    let width = |css: &str, html: &str| {
        let css = format!(
            "div{{width:min-content}}section{{display:grid;grid-template-columns:subgrid}}\
             p{{writing-mode:vertical-lr}}{css}"
        );
        boxes(&css, &format!("<div id=t>{html}</div>"), "t")[0][2]
    };
    let one = "<section><p>aa aa aa</p></section>";
    let two = "<section><section><p>aa aa aa</p></section></section>";
    for display in ["grid", "grid-lanes"] {
        let rows = |rows: &str| format!("div{{display:{display}}}div>section{{{rows}}}");
        assert_eq!(width(&rows("grid-template-rows:20px"), one), 60.0);
        assert_eq!(width(&rows("height:80px;grid-template-rows:repeat(4,1fr)"), one), 60.0);
        assert_eq!(width(&rows("height:60px;grid-template-rows:1fr"), one), 40.0);
        let inherited = rows("grid-template-rows:30px 20px")
            + "section section{grid-row:1;grid-template-rows:subgrid;padding-top:10px}";
        assert_eq!(width(&inherited, two), 60.0);
    }
}

#[test]
fn items_in_subgrids_share_baselines_with_those_outside() {
    // Without text, a baseline is at the bottom of a box.
    let place = |css: &str, html: &str| {
        let css = format!(
            "div{{display:grid;grid-template-columns:50px 50px;align-items:baseline}}\
             section{{display:grid;grid-template-rows:subgrid;align-self:stretch;align-items:baseline;padding-top:10px}}\
             p{{height:30px}}{css}"
        );
        ["g", "p", "t"].map(|id| boxes(&css, &format!("<div id=g>{html}</div>"), id)[0])
    };
    let one = "<section><p id=p></p></section><i id=t></i>";
    let [_, p, t] = place("div{grid-template-rows:100px}#t{height:10px}", one);
    assert_eq!((p[1], t[1]), (10.0, 30.0));
    // The row has room for both, wherever they move.
    let [g, p, t] = place("#t{height:60px}#p{margin-bottom:25px}", one);
    assert_eq!((g[3], p[1], t[1]), (85.0, 30.0, 0.0));
    let two = "<section><section><p id=p></p></section></section><i id=t></i>";
    let [g, p, t] = place("section section{padding-top:5px}#t{height:10px}", two);
    assert_eq!((g[3], p[1], t[1]), (45.0, 15.0, 35.0));
    // Each row has its own.
    let rows = "<section><p></p><p id=p></p></section><i></i><i id=t></i>";
    let css = "div{grid-template-rows:50px 50px}section{grid-row:span 2;row-gap:8px}i{grid-column:2}#t{height:10px}";
    let [_, p, t] = place(css, rows);
    assert_eq!((p[1], t[1]), (54.0, 74.0));
    // So do last ones, from the bottom.
    let css = "div{grid-template-rows:100px;align-items:last baseline}\
               section{align-items:last baseline;padding-bottom:20px}#t{height:10px}";
    let [_, p, t] = place(css, one);
    assert_eq!((p[1], t[1]), (50.0, 70.0));
}

#[test]
fn turned_subgrids_share_the_tracks_that_go_across_them() {
    let place = |css: &str, html: &str, ids: [&str; 4]| {
        let css = format!(
            "div{{display:grid;width:200px;place-content:start}} section{{display:grid;writing-mode:vertical-lr}} i{{min-height:1px}}
             #a{{width:30px;height:10px}} #b{{width:50px;height:25px}}{css}"
        );
        ids.map(|id| boxes(&css, &format!("<div id=g>{html}</div>"), id)[0])
    };
    let items = "<section id=s><p id=a></p><p id=b></p></section><i id=t></i><i id=u></i>";
    // Its rows are the columns of the grid.
    let css = "div{grid-template-columns:auto auto} section{grid-template-rows:subgrid;grid-column:span 2}";
    let columns = |more: &str| {
        let [a, b, t, u] = place(&format!("{css}{more}"), items, ["a", "b", "t", "u"]);
        ([a[0], b[0]], [t[0], t[2]], [u[0], u[2]])
    };
    assert_eq!(columns(""), ([0.0, 30.0], [0.0, 30.0], [30.0, 50.0]));
    // What is around them counts for the tracks at the ends.
    assert_eq!(columns("section{padding-left:5px}"), ([5.0, 35.0], [0.0, 35.0], [35.0, 50.0]));
    // The first of its rows can be the last column.
    assert_eq!(columns("section{writing-mode:vertical-rl}"), ([50.0, 0.0], [0.0, 50.0], [50.0, 30.0]));
    let css_rtl = "div{direction:rtl;justify-content:end}";
    assert_eq!(columns(css_rtl), ([0.0, 30.0], [30.0, 50.0], [0.0, 30.0]));
    // Its columns are the rows of the grid.
    let css = "div{grid-template:auto auto/auto auto} section{grid-template-columns:subgrid;grid-row:span 2} i{grid-column:2}";
    let [a, b, t, u] = place(css, items, ["a", "b", "t", "u"]);
    assert_eq!(([a[1], b[1]], [t[1], t[3]], [u[1], u[3]]), ([0.0, 10.0], [0.0, 10.0], [10.0, 25.0]));
    // Turned back, its rows are those of the outermost grid again.
    let html =
        "<section id=s><section id=r><p id=a></p><p id=b></p></section></section><i id=t></i><i id=u></i>";
    let more = "#r{writing-mode:horizontal-tb;grid-template:subgrid/none;grid-area:auto/span 2}";
    let [a, b, t, u] = place(&format!("{css}{more}"), html, ["a", "b", "t", "u"]);
    assert_eq!(([a[1], b[1]], [t[1], t[3]], [u[1], u[3]]), ([0.0, 10.0], [0.0, 10.0], [10.0, 25.0]));
}

#[test]
fn turned_subgrids_share_baselines_with_the_rows_around_them() {
    // Without text, a baseline is at the bottom of a box.
    let place = |css: &str| {
        let css = format!(
            "div{{display:grid;grid-template-columns:50px 50px;align-items:baseline}}
             section{{display:grid;writing-mode:sideways-rl;grid-template-columns:subgrid;justify-items:baseline}}
             p{{writing-mode:horizontal-tb;width:20px}}{css}"
        );
        let html = "<div id=g><section><p id=p></p></section><i id=t></i></div>";
        let [g, p, t] = ["g", "p", "t"].map(|id| boxes(&css, html, id)[0]);
        (g[3], p[1], t[1])
    };
    assert_eq!(place("p{height:30px} i{height:10px}"), (30.0, 0.0, 20.0));
    assert_eq!(place("p{height:10px} i{height:30px}"), (30.0, 20.0, 0.0));
    // The row has room for what is below them as well.
    assert_eq!(place("p{height:10px;margin-bottom:15px} i{height:30px}"), (45.0, 20.0, 0.0));
}

#[test]
fn turned_subgrids_share_tracks_and_baselines_in_lanes_as_in_grids() {
    // `axis` is the one that has the lanes.
    let place = |css: &str, html: &str, axis: usize| {
        let [lanes, grid] = ["grid-lanes", "grid"].map(|display| {
            let css = format!(
                "div{{display:{display};width:200px;place-content:start}} section{{display:grid}} i{{min-height:1px}}
                 p{{width:30px;height:10px}} #b{{width:50px;height:25px}}{css}"
            );
            ["a", "b", "t", "u"].map(|id| {
                let area = boxes(&css, &format!("<div>{html}</div>"), id)[0];
                [area[axis], area[axis + 2]]
            })
        });
        assert_eq!(lanes, grid, "{css}");
        lanes
    };
    let items = "<section><p id=a></p><p id=b></p></section><i id=t></i><i id=u></i>";
    let css = "div{grid-template-columns:auto auto}\
               section{writing-mode:vertical-lr;grid-template-rows:subgrid;grid-column:span 2;padding-left:5px}";
    assert_eq!(place(css, items, 0), [[5.0, 30.0], [35.0, 50.0], [0.0, 35.0], [35.0, 50.0]]);
    let css = "div{grid-template-rows:auto auto}\
               section{writing-mode:vertical-lr;grid-template-columns:subgrid;grid-row:span 2} i{grid-column:2}";
    assert_eq!(place(css, items, 1), [[0.0, 10.0], [10.0, 25.0], [0.0, 10.0], [10.0, 25.0]]);
    // Baselines of letters that go down are across.
    let items = "<i id=t>a</i><section><i id=a>b</i><i id=b>c</i></section><i id=u>d</i>";
    let css = "div,section{justify-items:baseline} section{grid-template-columns:subgrid;margin-left:10px}\
               i{writing-mode:vertical-lr} #b{width:auto;height:auto;padding-left:7px} #t{padding-left:40px}";
    let [a, b, t, u] = place(css, items, 0);
    assert_eq!([a[0], b[0], t[0], u[0]], [40.0, 33.0, 0.0, 40.0]);
}

#[test]
fn subgrids_fill_the_tracks_that_they_share() {
    let size = |css: &str| {
        let css = format!("div{{display:grid;grid-template:100px/100px}} section{{display:grid;{css}}}");
        let found = boxes(&css, "<div><section id=t></section></div>", "t")[0];
        [found[2], found[3]]
    };
    let columns = "grid-template-columns:subgrid;height:10px;";
    let rows = "grid-template-rows:subgrid;width:10px;";
    for limit in ["width:50px", "width:150px", "max-width:50px", "min-width:150px", "margin:0 auto"] {
        assert_eq!(size(&format!("{columns}justify-self:start;{limit}")), [100.0, 10.0], "{limit}");
    }
    for limit in ["height:50px", "height:150px", "max-height:50px", "min-height:150px", "margin:auto 0"] {
        assert_eq!(size(&format!("{rows}align-self:start;{limit}")), [10.0, 100.0], "{limit}");
    }
    // The rows of a turned one are columns.
    let turned = "writing-mode:vertical-rl;grid-template-rows:subgrid;height:10px;justify-self:start;";
    assert_eq!(size(&format!("{turned}width:50px")), [100.0, 10.0]);
    // The other way they are like all items.
    assert_eq!(size("grid-template-columns:subgrid;height:50px;align-self:end"), [100.0, 50.0]);
}

#[test]
fn packed_subgrid_transfers_the_selected_row_height_to_a_square() {
    let html = "<div><i></i><section><p id=t></p></section></div>";
    for placement in ["auto", "2"] {
        let css = format!(
            "div{{display:grid-lanes;grid-template-rows:30px 80px;fit-tolerance:0;width:max-content}}\
             i{{grid-row:1;width:20px}}section{{display:grid;grid-template-rows:subgrid;grid-row:{placement}}}\
             p{{aspect-ratio:1;min-width:0;min-height:0}}"
        );
        assert_eq!(boxes(&css, html, "t")[0], [0.0, 30.0, 80.0, 80.0]);
    }
}

#[test]
fn automatic_lanes_skip_collapsed_tracks_after_explicit_placement() {
    let css = "display:grid-lanes;grid-template-columns:repeat(auto-fit,40px);fit-tolerance:0}\
               i{height:20px} #t0{grid-column:4}";
    let items = grid(css, 3);
    assert_eq!(items[0][..2], [80.0, 0.0]);
    assert_eq!(items[1][..2], [0.0, 0.0]);
    assert_eq!(items[2][..2], [40.0, 0.0]);
}

#[test]
fn layout_containment_starts_an_independent_grid() {
    let html = "<div><section><p id=t></p></section></div>";
    let css = "div{display:grid;grid-template-columns:30px 70px}\
               section{display:grid;grid-template-columns:subgrid;grid-column:1/3;contain:layout}";
    assert_eq!(boxes(css, html, "t")[0][2], 100.0);
}

#[test]
fn mixed_repetitions_account_for_a_span_crossing_a_fixed_track() {
    let css = "display:grid-lanes;grid-template-columns:repeat(auto-fill,auto auto 20px);\
               width:180px;fit-tolerance:0} i{width:60px;grid-column:span 2;height:20px}";
    let items = grid(css, 2);
    assert_eq!(items[1][1], 20.0);
}

#[test]
fn intrinsic_repetitions_measure_the_items_before_packing() {
    let css = "display:grid-lanes;grid-template-columns:repeat(auto-fill,auto);gap:10px;fit-tolerance:0}\
               i{width:60px;height:20px}";
    let items = grid(css, 4);
    assert_eq!(items[2][..2], [140.0, 0.0]);
    assert_eq!(items[3][..2], [0.0, 30.0]);
    let css = "display:grid-lanes;grid-template-rows:repeat(auto-fill,auto);height:80px;gap:10px;\
               fit-tolerance:0} i{width:60px;height:20px}";
    let items = grid(css, 4);
    assert_eq!(items[2][..2], [0.0, 60.0]);
    assert_eq!(items[3][..2], [70.0, 0.0]);
}

#[test]
fn lanes_pack_short_columns_and_wait_for_every_spanned_track() {
    let css = "display:grid-lanes;grid-template-columns:90px 90px;gap:10px;fit-tolerance:0} \
               i{height:20px} #t0{height:80px} #t3{grid-column:span 2}";
    assert_eq!(
        grid(css, 4),
        [
            [0.0, 0.0, 90.0, 80.0],
            [100.0, 0.0, 90.0, 20.0],
            [100.0, 30.0, 90.0, 20.0],
            [0.0, 90.0, 190.0, 20.0],
        ]
    );
}

#[test]
fn a_large_subgrid_gap_does_not_expand_an_item_across_all_columns() {
    let html = "<div><section><p id=t></p></section></div>";
    let css = "div{display:grid;grid-template-columns:repeat(4,40px)}\
               section{display:grid;grid-template-columns:subgrid;grid-column:1/-1;gap:100px}\
               p{grid-column:1/-1;height:15px}";
    assert_eq!(boxes(css, html, "t")[0][2], 160.0);
}

#[test]
fn subgrid_rows_measure_wrapping_inside_padding() {
    let html = "<div><section><p>abc<br>def</p><p id=t>footer</p></section></div>";
    let css = "div{display:grid;grid-template-columns:180px;line-height:20px}\
               section{display:grid;grid-template-rows:subgrid;grid-row:span 2;overflow:hidden;padding:0 30px}";
    assert_eq!(boxes(css, html, "t")[0], [30.0, 40.0, 120.0, 20.0]);
}

#[test]
fn row_subgrid_uses_the_auto_placed_track_for_percentage_height() {
    let html = "<div><i></i><section><p id=t></p></section></div>";
    let css = "div{display:inline-grid-lanes;grid-template-rows:40px 90px;fit-tolerance:0}\
               i{grid-row:1;width:50px}section{display:grid;grid:subgrid / auto}\
               p{height:100%;aspect-ratio:1}";
    assert_eq!(boxes(css, html, "t")[0][2..], [90.0, 90.0]);
}

#[test]
fn subgrid_children_size_named_parent_columns() {
    let html = "<div><section><p></p><p id=t></p></section></div>";
    let css = "div{display:inline-grid;grid-template-columns:auto [second] auto}\
               section{display:grid;grid-template-columns:subgrid;grid-column:1/-1;padding:5px}\
               p{width:30px;height:10px} #t{grid-column:second;width:70px}";
    assert_eq!(boxes(css, html, "t")[0][0], 35.0);
}

#[test]
fn subgrid_inherits_tracks_and_gap_at_its_resolved_position() {
    let html = "<div><section><p id=t></p></section></div>";
    for display in ["grid", "grid-lanes"] {
        let css = format!(
            "div{{display:{display};grid-template-columns:20px 50px 80px;gap:10px}}\
             section{{display:grid;grid-column:2/4;grid-template-columns:subgrid [a] [b]}}\
             p{{grid-column:b;height:15px}}"
        );
        assert_eq!(boxes(&css, html, "t")[0], [90.0, 0.0, 80.0, 15.0]);
    }
}

#[test]
fn dense_lanes_reuse_the_remaining_hole_without_lowering_the_frontier() {
    let css = "display:grid-lanes;grid-template-columns:repeat(2,50px);row-gap:5px;\
               grid-lanes-pack:dense;fit-tolerance:0} i{height:20px} #t0{height:60px}\
               #t1{grid-column:span 2} #t2{margin-block:5px} #t4{grid-column:2}";
    let items = grid(css, 5);
    assert_eq!(items[2][..2], [50.0, 5.0]);
    assert_eq!(items[3][..2], [50.0, 35.0]);
    assert_eq!(items[4][..2], [50.0, 90.0]);
    let sparse = grid(&css.replace("dense", "normal"), 3);
    assert_eq!(sparse[2][..2], [0.0, 95.0]);
}

#[test]
fn dense_lane_fit_includes_both_margins_and_the_trailing_gap() {
    let css = "display:grid-lanes;grid-template-columns:repeat(2,50px);row-gap:5px;\
               grid-lanes-pack:dense;fit-tolerance:infinite;height:120px;\
               grid-lanes-direction:column track-reverse fill-reverse} i{height:20px}\
               #t0{height:30px} #t1{grid-column:span 2} #t2{margin-block:6px} #t3{margin-block:5px}";
    let items = grid(css, 4);
    assert_eq!(items[2][..2], [50.0, 34.0]);
    assert_eq!(items[3][..2], [0.0, 95.0]);
}

#[test]
fn dense_spanner_needs_a_common_interval_across_tracks() {
    let css = "display:grid-lanes;grid-template-columns:repeat(3,50px);grid-lanes-pack:dense;\
               fit-tolerance:0} i{height:20px} #t0{height:60px} #t2{grid-column:span 3}\
               #t3{grid-column:span 2;height:40px} #t4{grid-column:3}";
    let items = grid(css, 5);
    assert_eq!(items[3][..2], [50.0, 20.0]);
    assert_eq!(items[4][..2], [100.0, 0.0]);
}

#[test]
fn dense_alignment_splits_the_remaining_opening() {
    let css = "display:grid-lanes;grid-template-columns:repeat(2,50px);grid-lanes-pack:dense;\
               fit-tolerance:0} i{height:20px} #t0{height:100px} #t1{grid-column:span 2}\
               #t2{align-self:end} #t3{align-self:center}";
    let items = grid(css, 5);
    assert_eq!(items[2][..2], [50.0, 80.0]);
    assert_eq!(items[3][..2], [50.0, 30.0]);
    assert_eq!(items[4][..2], [50.0, 0.0]);
}

#[test]
fn dense_row_lanes_shrink_to_the_packed_width() {
    let html = "<div id=g><i></i><b></b><i id=t></i></div>";
    let css = "div{display:inline-grid-lanes;grid-template-rows:30px 30px;grid-lanes-pack:dense;\
               fit-tolerance:0;column-gap:5px} i{width:60px} b{grid-row:span 2;width:20px} #t{width:30px}";
    assert_eq!(boxes(css, html, "g")[0][2], 85.0);
    assert_eq!(boxes(css, html, "t")[0][..2], [0.0, 30.0]);
}

#[test]
fn reversed_lane_search_keeps_explicit_line_numbers() {
    let css = "display:grid-lanes;grid-template-columns:repeat(3,50px);height:100px;fit-tolerance:0;\
               grid-lanes-direction:column track-reverse fill-reverse;justify-content:flow-start} \
               i{height:20px} #t1{grid-column:1}";
    let items = grid(css, 3);
    assert_eq!(items[0][..2], [150.0, 80.0]);
    assert_eq!(items[1][..2], [50.0, 80.0]);
    assert_eq!(items[2][..2], [100.0, 80.0]);
}

#[test]
fn row_lanes_stack_horizontally_and_respect_infinite_tolerance() {
    let css = "display:grid-lanes;grid-template-rows:30px 40px;gap:5px;fit-tolerance:infinite} \
               i{width:25px} #t0{width:80px}";
    let items = grid(css, 4);
    assert_eq!(items[2], [85.0, 0.0, 25.0, 30.0]);
    assert_eq!(items[3], [30.0, 35.0, 25.0, 40.0]);
    let tight = grid(&css.replace("infinite", "0"), 4);
    assert_eq!(tight[2], [30.0, 35.0, 25.0, 40.0]);
}

#[test]
fn lane_tolerance_prefers_the_cursor_and_wraps_in_rtl() {
    let css = "display:grid-lanes;direction:rtl;grid-template-columns:repeat(3,60px);fit-tolerance:6px} \
               i{height:20px} #t0{height:25px} #t4{grid-column:span 2}";
    let items = grid(css, 5);
    assert_eq!(items[3][..2], [140.0, 25.0]);
    assert_eq!(items[4][..3], [20.0, 20.0, 120.0]);
}

#[test]
fn inline_lane_styles_serialize_and_blockify() {
    let doc = spook_html::parse("<!doctype html><div><p id=t></p></div>");
    let id = doc
        .descendants(doc.root())
        .find(|&n| doc.element(n).is_some_and(|e| e.attr("id") == Some("t")))
        .unwrap();
    let viewport = Viewport::screen(200.0, 100.0);
    for (outer, expected) in [("block", "inline grid-lanes"), ("grid-lanes", "grid-lanes")] {
        let css = format!("div{{display:{outer}}} p{{display:inline grid-lanes;fit-tolerance:0.5em}}");
        let engine = StyleEngine::new([parse_stylesheet(&css).into()]);
        let styles = engine.style(&doc, (doc.root(), None), viewport, &|font, _| font.size / 2.0);
        assert_eq!(styles[&id].value_text("display").as_deref(), Some(expected));
        assert_eq!(styles[&id].value_text("fit-tolerance").as_deref(), Some("8px"));
    }
}

#[test]
fn inline_grid_limits_exported_baselines_to_scrolling_item_edges() {
    let html = "<p id=t>x<span><i><b></b></i></span></p>";
    for source in ["first", "last"] {
        let height = |overflow: &str| {
            let css = format!(
                "span{{display:inline-grid;height:40px;baseline-source:{source}}}\
                 i{{overflow:{overflow}}}b{{display:inline-block;width:10px;height:100px}}"
            );
            boxes(&css, html, "t")[0][3]
        };
        for overflow in ["auto", "hidden", "scroll"] {
            assert_eq!(height(overflow), 45.0, "{source} {overflow}");
        }
        assert!(height("visible") > 100.0);
    }
}

#[test]
fn grid_last_baselines_share_descent_at_the_end_of_each_row() {
    let css = "grid-template-columns:repeat(2,100px);grid-auto-rows:60px;align-items:last baseline;\
               line-height:20px} #t0{padding-bottom:10px} #t3{margin-bottom:5px}";
    let items = grid(css, 4);
    assert_eq!(items.iter().map(|item| item[1]).collect::<Vec<_>>(), [30.0, 30.0, 95.0, 95.0]);
}

#[test]
fn grid_items_share_baselines_in_columns() {
    let lefts = |css: &str| {
        let css = format!("grid-template-columns:120px;justify-items:baseline}} {css}");
        grid(&css, 2).iter().map(|item| item[0]).collect::<Vec<_>>()
    };
    let lr = "i{writing-mode:vertical-lr} #t0{margin-left:10px;padding-left:20px}";
    let rl = "i{writing-mode:vertical-rl} #t0{margin-right:10px;padding-right:20px}";
    assert_eq!(lefts(lr), [10.0, 30.0]);
    assert_eq!(lefts(rl), [70.0, 70.0]);
    // Each item keeps to the side where its own lines start.
    assert_eq!(lefts(&format!("{lr} #g{{direction:rtl;width:120px}}")), [10.0, 30.0]);
    // Items without lines along the column use their left edge.
    let last = "#g{justify-items:last baseline} #t0{width:30px} #t1{width:50px}";
    assert_eq!(lefts(last), [70.0, 70.0]);
    assert_eq!(lefts(&format!("{lr} #t1{{margin-left:auto}}")), [10.0, 100.0]);
    // A group is in the column at the edge that it keeps to.
    let spanning = "#g{grid-template-columns:repeat(3,50px)} i{writing-mode:vertical-rl}\
                    #t0{grid-column:3;margin-right:10px} #t1{grid-column:span 3}";
    assert_eq!(lefts(spanning), [120.0, 120.0]);
}

#[test]
fn shared_baselines_widen_grid_columns() {
    let css = "#g{display:grid;width:max-content;justify-items:baseline} i{writing-mode:vertical-lr}\
               #a{margin-left:10px;padding-left:20px} #b{padding-right:15px}";
    let place = |id| boxes(css, "<div id=g><i id=a>a</i><i id=b>b</i></div>", id)[0];
    assert_eq!(place("g")[2], 65.0);
    assert_eq!([place("a")[0], place("b")[0]], [10.0, 30.0]);
}

#[test]
fn items_share_baselines_in_lanes_as_in_grids() {
    let html = "<div id=g><i id=a>a</i><i id=b>b</i><i id=c>c</i></div>";
    let places = |css: &str| ["g", "a", "b", "c"].map(|id| boxes(css, html, id)[0]);
    let columns = "#g{width:max-content;grid-template-columns:auto 60px;justify-items:baseline}\
                   i{writing-mode:vertical-lr;grid-column:1} #a{margin-left:10px;padding-left:20px}\
                   #b{padding-right:15px} #c{grid-column:2}";
    for more in ["", "#g{direction:rtl}", "#g{justify-items:last baseline}", "i{writing-mode:vertical-rl}"] {
        let [lanes, grid] = ["grid-lanes", "grid"].map(|display| {
            // Only lanes put the third one next to the first by themselves.
            places(&format!("{columns} #g{{display:{display}}} #c{{grid-row:1}} {more}"))
        });
        let across = |places: [[f32; 4]; 4]| places.map(|[x, _, width, _]| [x, width]);
        assert_eq!(across(lanes), across(grid), "{more}");
        assert_eq!([lanes[1][1], lanes[2][1], lanes[3][1]], [0.0, 10.0, 0.0], "{more}");
    }
    // Rows are as high as that takes.
    let rows = "#g{display:grid-lanes;width:200px;grid-template-rows:repeat(2,minmax(0,auto));align-items:baseline}\
                #a{padding-top:40px;grid-row:1/3} #b{grid-row:1} #c{grid-row:2}";
    let [whole, a, b, c] = places(rows);
    assert_eq!([whole[3], a[1], b[1], c[1]], [80.0, 0.0, 40.0, 60.0]);
}

#[test]
fn grid_baselines_follow_the_writing_mode_of_the_grid() {
    let css = "writing-mode:vertical-lr;grid-template-columns:120px;justify-items:baseline}\
               i{writing-mode:horizontal-tb} #t1{font-size:40px}";
    let tops: Vec<_> = grid(css, 2).iter().map(|item| item[1]).collect();
    assert_eq!(tops, [15.0, 0.0]);
}

#[test]
fn grid_row_baselines_skip_auto_margins_and_cyclic_percentages() {
    let tops = |css: &str| {
        let css = format!("#g{{display:grid;grid-template-columns:50px 50px;align-items:baseline}} {css}");
        ["a", "b"].map(|id| boxes(&css, "<div id=g><i id=a></i><i id=b>b</i></div>", id)[0][1])
    };
    assert_eq!(tops("#a{height:30px}"), [0.0, 15.0]);
    assert_eq!(tops("#a{height:30px;margin-bottom:auto}"), [0.0, 0.0]);
    // The height of the row depends on where this one would be.
    assert_eq!(tops("#a{height:200%}"), [0.0, 0.0]);
    // In a row with a height of its own, the final height counts.
    assert_eq!(tops("#g{grid-template-rows:100px} #a{height:50%}"), [0.0, 35.0]);
}

#[test]
fn orthogonal_grid_items_wrap_at_the_final_row_height() {
    let body = "<div><p id=t>abc def</p></div>";
    let place = |mode, row, rules| {
        let css = format!(
            "div{{display:grid;position:relative;grid:20px {row}px / 30px 120px;justify-items:start}}\
             p{{grid-area:2/2/3/3;writing-mode:{mode};{rules}}}"
        );
        boxes(&css, body, "t")[0]
    };
    for mode in ["vertical-lr", "vertical-rl"] {
        for (row, width) in [(60, 40.0), (100, 20.0)] {
            let expected = [30.0, 25.0, width, row as f32 - 15.0];
            assert_eq!(place(mode, row, "margin:5px 0 10px"), expected);
            assert_eq!(place(mode, row, "position:absolute;top:5px;bottom:10px"), expected);
        }
        assert_eq!(place(mode, 60, "justify-self:stretch"), [30.0, 20.0, 120.0, 60.0]);
    }
}

#[test]
fn grid_tracks() {
    let columns = |css: &str, items| -> Vec<[f32; 2]> {
        grid(&format!("grid-template-columns:{css}}}"), items).iter().map(|b| [b[0], b[2]]).collect()
    };
    assert_eq!(columns("50px 25% 1fr", 3), [[0.0, 50.0], [50.0, 50.0], [100.0, 100.0]]);
    assert_eq!(columns("1fr 3fr", 2), [[0.0, 50.0], [50.0, 150.0]]);
    assert_eq!(columns("auto 1fr", 2), [[0.0, 20.0], [20.0, 180.0]]);
    assert_eq!(columns("auto auto", 2), [[0.0, 100.0], [100.0, 100.0]]);
    assert_eq!(columns("minmax(120px,1fr) 1fr", 2), [[0.0, 120.0], [120.0, 80.0]]);
    assert_eq!(columns("fit-content(10px) min-content", 2), [[0.0, 20.0], [20.0, 20.0]]);
    assert_eq!(columns("repeat(2,30px)", 3), [[0.0, 30.0], [30.0, 30.0], [0.0, 30.0]]);
    let gap = ";column-gap:10px";
    let fill = format!("repeat(auto-fill,minmax(60px,1fr)){gap}");
    assert_eq!(columns(&fill, 2), [[0.0, 60.0], [70.0, 60.0]]);
    let fit = format!("repeat(auto-fit,minmax(60px,1fr)){gap}");
    assert_eq!(columns(&fit, 2), [[0.0, 95.0], [105.0, 95.0]]);
}

#[test]
fn inline_grid_repeats_cover_a_percentage_minimum() {
    let html = "<div style='width:100px'><p id=t></p></div>";
    let css = "p{display:inline-grid;min-width:60%;grid-template-columns:repeat(auto-fill,50px)}";
    assert_eq!(boxes(css, html, "t")[0][2], 100.0);
}

#[test]
fn block_select_uses_its_contained_width() {
    let html = "<select multiple id=t></select>";
    let css = "select{display:grid;contain:size;contain-intrinsic-size:55px 66px;padding:0;border:0}";
    assert_eq!(boxes(css, html, "t")[0][2..], [55.0, 66.0]);
    // Without a height in place of that of its content, it keeps its rows.
    for rows in ["multiple", "multiple size=2", "size=10"] {
        let height = |css: &str| {
            let html = format!("<select {rows} id=t></select>");
            boxes(&format!("select{{padding:0;border:0;{css}}}"), &html, "t")[0][3]
        };
        assert_eq!(height("contain:size;contain-intrinsic-size:55px none"), height(""), "{rows}");
        assert_eq!(height("contain:size;contain-intrinsic-size:none 66px"), 66.0, "{rows}");
    }
}

#[test]
fn controls_can_be_lower_than_a_line_if_the_page_says_so() {
    let height = |css: &str, body: &str| {
        boxes(&format!("#t{{padding:0;border:0;box-sizing:content-box;{css}}}"), body, "t")[0][3]
    };
    for body in ["<button id=t>a</button>", "<input id=t>", "<textarea id=t></textarea>"] {
        assert_eq!(height("height:0", body), 0.0, "{body}");
        assert_eq!(height("height:5px", body), 5.0, "{body}");
        assert_eq!(height("height:5px;min-height:9px", body), 9.0, "{body}");
        assert!(height("height:5px;height:auto", body) > 9.0, "{body}");
    }
    let whole = |body: &str| boxes("", body, "t")[0][3];
    assert_eq!(whole("<input type=search id=t>"), whole("<input id=t>"));
}

#[test]
fn controls_sized_as_if_empty_are_like_empty_ones() {
    let size = |css: &str, body: &str| {
        let [_, _, width, height] = boxes(&format!("#t{{padding:0;border:0;{css}}}"), body, "t")[0];
        (width, height)
    };
    let full = "<select id=t><option>abcdef</option></select>";
    // The letter that keeps the line of an empty one has a width in this font, and
    // none in others.
    let line = size("", "<select id=t></select>").1;
    assert_eq!(size("contain:size", full), (0.0, line));
    assert_eq!(size("contain:size;contain-intrinsic-size:none 0px", full), (0.0, 0.0));
    assert_eq!(size("contain:size;contain-intrinsic-size:30px none", full), (30.0, line));
    assert_eq!(size("contain:size;contain-intrinsic-size:30px 50px", full), (30.0, 50.0));
    let button = "<button id=t>abcdef</button>";
    assert_eq!(size("contain:size", button), (0.0, 0.0));
    assert_eq!(size("contain:size;min-height:15px", button), (0.0, 15.0));
}

#[test]
fn grid_auto_placement_ignores_whitespace_around_slashes() {
    let base = "grid-template-columns:repeat(4,50px);grid-auto-rows:20px} #t0{";
    for rule in ["grid-column:auto / span 2", "grid-area:auto / auto / auto / span 2"] {
        let items = grid(&format!("{base}{rule}}}"), 2);
        assert_eq!(items[0][2], 100.0);
        assert_eq!(items[1][0], 100.0);
    }
    let items = grid(&format!("{base}grid-column:auto invalid / span 2}}"), 2);
    assert_eq!(items[0][2], 50.0);
}

#[test]
fn grid_placement() {
    let base = "grid-template-columns:repeat(4,50px);grid-auto-rows:20px}";
    let place = |css: &str| {
        let boxes = grid(&format!("{base}{css}"), 3);
        boxes.iter().map(|b| [b[0] / 50.0, b[1] / 20.0, b[2] / 50.0, b[3] / 20.0]).collect::<Vec<_>>()
    };
    assert_eq!(
        place("#t0{grid-column:2/4}"),
        [[1.0, 0.0, 2.0, 1.0], [3.0, 0.0, 1.0, 1.0], [0.0, 1.0, 1.0, 1.0]]
    );
    assert_eq!(place("#t0{grid-area:1/-2/span 2/-1}")[..2], [[3.0, 0.0, 1.0, 2.0], [0.0, 0.0, 1.0, 1.0]]);
    assert_eq!(
        place("#t0{grid-column:span 3} #t1{grid-column:span 2}")[1..],
        [[0.0, 1.0, 2.0, 1.0], [2.0, 1.0, 1.0, 1.0]]
    );
    assert_eq!(
        place("#g{grid-auto-flow:dense} #t0{grid-column:span 3} #t1{grid-column:span 2}")[2],
        [3.0, 0.0, 1.0, 1.0]
    );
    // Named areas and lines, and a row before the first.
    let areas = "#g{grid-template-areas:'a a . b' 'c c c b'} #t0{grid-area:b} #t1{grid-area:c} #t2{grid-row:-4;grid-column:b-start}";
    assert_eq!(place(areas), [[3.0, 1.0, 1.0, 2.0], [0.0, 2.0, 3.0, 1.0], [3.0, 0.0, 1.0, 1.0]]);
}

#[test]
fn grid_alignment() {
    let place = |css: &str| grid(&format!("height:100px;grid-template:50px / 100px;{css}}}"), 1)[0];
    assert_eq!(place(""), [0.0, 0.0, 100.0, 50.0]);
    assert_eq!(place("place-items:center end"), [80.0, 15.0, 20.0, 20.0]);
    assert_eq!(place("place-content:center"), [50.0, 25.0, 100.0, 50.0]);
    assert_eq!(place("grid-template:auto / auto"), [0.0, 0.0, 200.0, 100.0]);
    // A shrink-to-fit grid is as wide as its tracks.
    assert_eq!(
        boxes(
            "#t{display:inline-grid;grid:auto/auto 30px;gap:5px}",
            "<div id=t><i>aaa</i><i>b</i></div>",
            "t"
        )[0][2],
        65.0
    );
}

#[test]
fn page_height() {
    assert_eq!(run("", "a").1.height, 100.0);
    assert_eq!(run("div{height:300px;margin-bottom:7px}", "<div>").1.height, 307.0);
}

#[test]
fn deep_nesting_is_not_exponential() {
    with_room(|| {
        let html = "<span style='display:inline-block'>".repeat(300) + "x";
        assert_eq!(texts("", &html).len(), 1);
    });
}

#[test]
fn what_is_in_too_much_has_no_box() {
    const DEPTH: usize = 513;
    let shows = |depth: usize| {
        let mut document = Document::new();
        let mut parent = document.root();
        for _ in 0..depth {
            let child = document.create_element("html", Vec::new());
            document.append(parent, child);
            parent = child;
        }
        let text = document.create_text("x");
        document.append(parent, text);
        let (_, tree) = lay_out(document, "* { display: contents } :root { display: block }");
        let is_text = |fragment: &Fragment| matches!(fragment.content, FragmentContent::Text { .. });
        let mut found = Vec::new();
        tree.root.iter().for_each(|root| collect(root, 0.0, 0.0, &is_text, &mut found));
        !found.is_empty()
    };
    assert!(shows(DEPTH));
    assert!(!shows(DEPTH + 1));
    assert!(!shows(100_000));
}

/// Boxes of the children `a`, `b` and `c` of a flex container.
fn flex(css: &str, children: &str) -> Vec<[f32; 4]> {
    let body = format!("<div id=f>{children}</div>");
    ["a", "b", "c"].iter().flat_map(|id| boxes(&format!("#f{{display:flex}} {css}"), &body, id)).collect()
}

const THREE: &str = "<div id=a>a</div> <div id=b>bb</div> <span id=c>c</span>";

#[test]
fn old_flexible_boxes_have_properties_of_their_own() {
    let old = |css: &str| flex(&format!("#f{{display:-webkit-box;width:100px;height:50px}} {css}"), THREE);
    let along = |css: &str| old(css).iter().map(|item| [item[0], item[2]]).collect::<Vec<_>>();
    assert_eq!(along(""), [[0.0, 10.0], [10.0, 20.0], [30.0, 10.0]]);
    assert_eq!(along("#f{-webkit-box-pack:center}"), [[30.0, 10.0], [40.0, 20.0], [60.0, 10.0]]);
    assert_eq!(along("#f{-webkit-box-pack:justify}"), [[0.0, 10.0], [40.0, 20.0], [90.0, 10.0]]);
    assert_eq!(along("#f{-webkit-box-direction:reverse}"), [[90.0, 10.0], [70.0, 20.0], [60.0, 10.0]]);
    assert_eq!(along("#b{-webkit-box-flex:1}"), [[0.0, 10.0], [10.0, 80.0], [90.0, 10.0]]);
    assert_eq!(along("#a{-webkit-box-ordinal-group:2}"), [[30.0, 10.0], [0.0, 20.0], [20.0, 10.0]]);
    let down = |css: &str| old(css).iter().map(|item| [item[1], item[3]]).collect::<Vec<_>>();
    assert_eq!(down(""), [[0.0, 50.0]; 3]);
    assert_eq!(down("#f{-webkit-box-align:end}"), [[30.0, 20.0]; 3]);
    let column = "#f{-webkit-box-orient:vertical;height:100px;-webkit-box-align:center}";
    assert_eq!(along(column), [[45.0, 10.0], [40.0, 20.0], [45.0, 10.0]]);
    // Only those that flex get smaller, and then as small as they have to.
    assert_eq!(along("#a{width:200px}")[0], [0.0, 200.0]);
    assert_eq!(along("#a{width:200px;-webkit-box-flex:1}")[0], [0.0, 70.0]);
    assert_eq!(along("#f{width:15px} #b{-webkit-box-flex:1}")[1], [10.0, 0.0]);
    // Neither kind of box minds the properties of the other.
    let new = "#f{justify-content:center;align-items:end;flex-direction:column} div{flex:1;align-self:end}";
    assert_eq!(old(new), old(""));
    let none = "#f{-webkit-box-pack:center;-webkit-box-align:end;-webkit-box-direction:reverse}
        div{-webkit-box-flex:1;-webkit-box-ordinal-group:3}";
    assert_eq!(flex(none, THREE), flex("", THREE));
}

#[test]
fn flex_rows_fit_their_content_and_stretch() {
    assert_eq!(
        flex("#b{height:50px} #c{align-self:center}", THREE),
        [[0.0, 0.0, 10.0, 50.0], [10.0, 0.0, 20.0, 50.0], [30.0, 15.0, 10.0, 20.0]]
    );
}

#[test]
fn fit_content_argument_sizes_the_margin_box() {
    let width = |rule: &str| {
        let css = format!("#t{{{rule}}}");
        boxes(&css, "<div id=t>aaaa bbbb cccc</div>", "t")[0][2]
    };
    assert_eq!(width("width:fit-content(10px)"), 40.0);
    assert_eq!(width("width:fit-content(90%)"), 140.0);
    assert_eq!(width("width:fit-content(50%);margin-right:10%;padding-left:10px"), 80.0);
    assert_eq!(width("width:fit-content(100px);padding:0 10px;box-sizing:border-box"), 100.0);
    assert_eq!(width("width:10px;min-width:fit-content(50%)"), 100.0);
    assert_eq!(width("width:180px;max-width:fit-content(calc(50% - 10px))"), 90.0);
    assert_eq!(width("width:65px;width:fit-content(-1px)"), 65.0);
    assert_eq!(width("width:65px;width:fit-content(20px 30px)"), 65.0);
    let html = "<div id=a>aaaa bbbb cccc</div>";
    assert_eq!(flex("#a{flex-basis:fit-content(50%);margin-left:10px}", html)[0][2], 90.0);
}

#[test]
fn fit_content_argument_contributes_to_intrinsic_widths() {
    let outer = |size: &str, rule: &str| {
        let css = format!("#t{{width:{size}}} p{{{rule}}}");
        boxes(&css, "<div id=t><p>aaaa bbbb cccc</p></div>", "t")[0][2]
    };
    for size in ["min-content", "max-content"] {
        assert_eq!(outer(size, "width:fit-content(90px);margin-left:10px;padding-right:10px"), 90.0);
        assert_eq!(outer(size, "width:10px;min-width:fit-content(50%)"), 40.0);
        assert_eq!(outer(size, "width:180px;max-width:fit-content(50%)"), 140.0);
    }
    assert_eq!(outer("min-content", "width:fit-content(50%)"), 40.0);
    assert_eq!(outer("max-content", "width:fit-content(50%)"), 140.0);
}

#[test]
fn flex_intrinsic_widths_and_bases() {
    let html = "<div id=a>aaaa bb</div>";
    let width = |css: &str| flex(css, html)[0][2];
    assert_eq!(width("#a{width:min-content}"), 40.0);
    assert_eq!(width("#a{width:100px;flex-basis:min-content}"), 40.0);
    assert_eq!(width("#a{width:10px;min-width:max-content}"), 70.0);
    assert_eq!(width("#a{flex:1;max-width:min-content}"), 40.0);
    // Fit the margin box even when flex-shrink cannot reduce the base.
    let fit = "#f{width:80px} #a{flex:none;flex-basis:fit-content;margin:0 5px;padding:0 10px}";
    assert_eq!(width(fit), 70.0);
    assert_eq!(width("#f{flex-direction:column} #a{width:min-content}"), 40.0);
    assert_eq!(width("#f{flex-direction:column} #a{max-width:max-content}"), 70.0);
}

#[test]
fn flex_grow_and_shrink() {
    let widths = |css: &str| flex(css, THREE).iter().map(|b| b[2]).collect::<Vec<_>>();
    assert_eq!(widths("#f>*{flex:1} #b{flex-grow:2}"), [50.0, 100.0, 50.0]);
    assert_eq!(widths("#f{gap:10px} #a{flex:1} #b,#c{flex:none;width:30px}"), [120.0, 30.0, 30.0]);
    // Factors that add up to less than one leave some space.
    assert_eq!(widths("#a{flex:0.5 1 0px} #b,#c{flex:none;width:50px}"), [50.0, 50.0, 50.0]);
    // Shrinking is in proportion to size.
    assert_eq!(widths("#a{width:200px} #b{width:100px} #c{width:100px}"), [100.0, 50.0, 50.0]);
    // Items at a limit leave the rest to others.
    assert_eq!(widths("#f>*{flex:1} #a{max-width:20px}"), [20.0, 90.0, 90.0]);
    // Text does not shrink past its longest word unless told that it may.
    let long = "<div id=a>aaaaaaaaaaaaaaa bb</div><div id=b>b</div>";
    assert_eq!(flex("#b{width:100px}", long)[0][2], 150.0);
    assert_eq!(flex("#b{width:100px;flex-shrink:0} #a{min-width:0}", long)[0][2], 100.0);
    assert_eq!(flex("#b{width:100px;flex-shrink:0} #a{overflow:hidden}", long)[0][2], 100.0);
}

#[test]
fn flex_justify_and_auto_margins() {
    let lefts = |css: &str| flex(css, THREE).iter().map(|b| b[0]).collect::<Vec<_>>();
    assert_eq!(lefts("#f{justify-content:center}"), [80.0, 90.0, 110.0]);
    assert_eq!(lefts("#f{justify-content:flex-end}"), [160.0, 170.0, 190.0]);
    assert_eq!(lefts("#f{justify-content:space-between}"), [0.0, 90.0, 190.0]);
    assert_eq!(lefts("#f{justify-content:space-evenly}"), [40.0, 90.0, 150.0]);
    assert_eq!(lefts("#b{margin-left:auto}"), [0.0, 170.0, 190.0]);
    assert_eq!(lefts("#f{flex-direction:row-reverse}"), [190.0, 170.0, 160.0]);
    assert_eq!(lefts("#a{order:1}"), [30.0, 0.0, 20.0]);
}

#[test]
fn flex_columns_have_sides_only_if_blocks_go_sideways() {
    let at = |css: &str| {
        let css = format!(
            "#f{{flex-direction:column;height:100px;width:100px;{css}}} #a{{width:20px;height:20px}}"
        );
        let [x, y, ..] = flex(&css, "<div id=a></div>")[0];
        [x, y]
    };
    for side in ["left", "right"] {
        assert_eq!(at(&format!("justify-content:{side}")), [0.0, 0.0]);
        assert_eq!(at(&format!("flex-direction:column-reverse;justify-content:{side}")), [0.0, 0.0]);
        let x = if side == "left" { 0.0 } else { 80.0 };
        for writing in ["vertical-rl", "vertical-lr"] {
            let css = format!("writing-mode:{writing};justify-content:{side}");
            assert_eq!(at(&css), [x, 0.0], "{writing} {side}");
        }
    }
}

#[test]
fn stretched_tables_have_room_for_their_captions() {
    for side in ["top", "bottom"] {
        let css = format!(
            "#f{{height:100px}} table{{border-spacing:0}} caption{{caption-side:{side}}} td{{padding:0}}"
        );
        let html = "<div id=f><table><caption>b</caption><tr><td id=a>a</table></div>";
        let css = format!("#f{{display:flex}} {css}");
        assert_eq!(boxes(&css, html, "a")[0][3], 80.0, "{side}");
    }
}

#[test]
fn baseline_is_start_for_positioned_flex_children() {
    let top = |css: &str| {
        let css = format!("#f{{height:60px;{css}}} #a{{position:absolute}}");
        flex(&css, "<div id=a>a</div>")[0][1]
    };
    assert_eq!(top("align-items:baseline"), 0.0);
    assert_eq!(top("align-items:baseline;flex-wrap:wrap-reverse"), 0.0);
    assert_eq!(top("align-items:flex-start;flex-wrap:wrap-reverse"), 40.0);
}

#[test]
fn inline_blocks_do_not_line_up_by_tables() {
    // How far down the line starts that the inline block is in.
    let line_with = |more: &str, inner: &str| {
        let css = "table{border-spacing:0} td{padding:0;height:20px;vertical-align:baseline} p{margin:0}\
                   #i{display:inline-block;width:50px;height:80px} #b{display:inline-block;width:5px;height:5px}";
        let (css, body) = (format!("{css}{more}"), format!("<div><div id=i>{inner}</div><i id=b></i></div>"));
        boxes(&css, &body, "b")[0][1] - boxes(&css, &body, "i")[0][1]
    };
    let line = |inner: &str| line_with("", inner);
    let (bottom, first) = (line(""), line("<p>a</p>"));
    assert_eq!(bottom, 75.0);
    assert!(first < 20.0);
    for table in [
        "<table><tr><td></table>",
        "<table><tr><td>a</table>",
        "<table><caption>a</caption><tr><td>a</table>",
    ] {
        assert_eq!(line(table), bottom, "{table}");
        assert_eq!(line(&format!("<div>{table}</div>")), bottom, "{table}");
        assert_eq!(line(&format!("<p>a</p>{table}")), first, "{table}");
        assert!(line(&format!("<div style=display:flex>{table}</div>")) < bottom, "{table}");
    }
    // Those that ask for their last baseline do.
    let last = "<table><tr><td></table><table><tr><td>a</table>";
    assert_eq!(line_with("#i{baseline-source:last}", last), line("<p style=height:20px></p><p>a</p>"));
}

#[test]
fn flex_items_export_the_baselines_of_tables_and_grids() {
    let top = |align: &str, css: &str, inner: &str| {
        let css = format!(
            "#f{{align-items:{align}}} table{{border-spacing:0}} td{{padding:0;vertical-align:baseline}} {css}"
        );
        flex(&css, &format!("<div id=a>a</div>{inner}"))[0][1]
    };
    let table = "<table><tr><td>a<tr><td>b</table>";
    assert_eq!(top("baseline", "", table), 0.0);
    assert_eq!(top("last baseline", "", table), 20.0);
    // The last of those with any baseline alignment decides.
    let grid = "<section><p>a</p><p>a</p><p>a</p></section>";
    let css = "section{display:grid;grid-template-columns:repeat(3,20px)}\
               p:nth-child(2){align-self:first baseline;padding-top:10px} p:nth-child(3){align-self:start}";
    assert_eq!(top("last baseline", css, grid), 10.0);
}

#[test]
fn flex_base_sizes_do_not_know_the_limits_of_the_item() {
    let css = "#f{flex-direction:column;height:100px} #f>*{flex:1 1 auto} #a{min-height:60px}";
    let heights: Vec<_> = flex(css, "<div id=a>a</div><div id=b>b</div>").iter().map(|b| b[3]).collect();
    assert_eq!(heights, [60.0, 40.0]);
    // Without its limits, each picture is 40 wide.
    let widths: Vec<_> = flex("#f>*{flex:1 1 auto} #a{min-width:100px}", "<img id=a><img id=b>")
        .iter()
        .map(|b| b[2])
        .collect();
    assert_eq!(widths, [100.0, 100.0]);
}

#[test]
fn stretched_flex_items_move_their_children_by_percentages() {
    let top = |css: &str| {
        let html = "<div id=f><div><p id=a>a</div></div>";
        boxes(&format!("#f{{display:flex;height:100px}} #a{{{css}}}"), html, "a")[0]
    };
    assert_eq!(top("position:relative;top:50%")[1], 50.0);
    assert_eq!(top("position:relative;bottom:-10%")[1], 10.0);
    assert_eq!(top("height:stretch")[3], 100.0);
}

#[test]
fn stretched_pictures_fill_their_box() {
    let (_, tree) = run("#f{display:flex;height:50px}", "<div id=f><img></div>");
    let mut found = Vec::new();
    let pick = |f: &Fragment| match &f.content {
        FragmentContent::Replaced { area, .. } => area.height == 50.0,
        _ => false,
    };
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &pick, &mut found);
    assert_eq!(found.len(), 1);
}

#[test]
fn the_last_flex_item_and_line_end_where_the_container_does() {
    let html = format!("{}<p id=a>", "<p>".repeat(7));
    for step in 0..10 {
        let size = 40.0 + step as f32 / 10.0;
        let ends = |css: &str| {
            let css = format!("#f{{display:flex}} p{{width:5px;height:5px}} {css}");
            let (doc, tree) = run(&css, &format!("<div id=f>{html}</div>"));
            let end = std::cell::Cell::new([0.0; 2]);
            let pick = |f: &Fragment| {
                if f.node.and_then(|n| doc.element(n)).is_some_and(|e| e.attr("id") == Some("a")) {
                    end.set([f.rect.x + f.rect.width, f.rect.y + f.rect.height]);
                }
                false
            };
            collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &pick, &mut Vec::new());
            end.get()
        };
        let row = format!("#f{{width:{size}px;justify-content:space-between}}");
        assert_eq!(ends(&row)[0], size);
        assert_eq!(ends(&format!("#f{{width:{size}px}} p{{margin-left:auto}}"))[0], size);
        let lines = format!("#f{{width:5px;height:{size}px;flex-wrap:wrap;align-content:space-between}}");
        assert_eq!(ends(&lines)[1], size);
    }
}

#[test]
fn stretched_heights_give_flex_items_their_natural_width() {
    let widths = |css: &str, html: &str| {
        let html = format!("<div id=f>{html}</div>");
        let css = format!("#f{{display:inline-flex;height:50px}} {css}");
        ["f", "a"].map(|id| boxes(&css, &html, id)[0][2])
    };
    assert_eq!(widths("#a{aspect-ratio:1}", "<div id=a></div>"), [50.0, 50.0]);
    assert_eq!(widths("#a{aspect-ratio:2;margin:5px 0}", "<div id=a></div>"), [80.0, 80.0]);
    assert_eq!(widths("", "<img id=a>"), [100.0, 100.0]);
    assert_eq!(widths("#a{align-self:start}", "<img id=a>"), [40.0, 40.0]);
}

#[test]
fn content_limits_the_height_of_flex_items_in_columns() {
    let height = |css: &str| {
        let css = format!("#f{{flex-direction:column;height:10px}} #a{{overflow:hidden;{css}}}");
        flex(&css, "<div id=a>aa aa</div>")[0][3]
    };
    assert_eq!(height(""), 10.0);
    for size in ["min-content", "max-content", "fit-content"] {
        assert_eq!(height(&format!("min-height:{size}")), 20.0);
        assert_eq!(height(&format!("flex:none;height:90px;max-height:{size}")), 20.0);
    }
    assert_eq!(height("min-height:min-content;width:30px;padding:1px"), 42.0);
}

#[test]
fn percentages_need_a_definite_height_in_flex_columns() {
    let height = |css: &str| {
        let css = format!(
            "#f{{display:flex;flex-direction:column}} #t{{margin:0;height:50%}} i{{display:block;height:40px}} {css}"
        );
        boxes(&css, "<div id=f><div id=a><p id=t><i></i></div></div>", "t")[0][3]
    };
    assert_eq!(height(""), 40.0);
    assert_eq!(height("#f{min-height:100px} #a{flex:1}"), 40.0);
    assert_eq!(height("#a{height:60px}"), 30.0);
    assert_eq!(height("#f{height:100px} #a{flex:1}"), 50.0);
    // What is in a column still fills it.
    let css = "#f{display:flex;flex-direction:column;min-height:100px} #a{flex:1;display:flex} p{margin:0}";
    assert_eq!(boxes(css, "<div id=f><div id=a><p id=t></div></div>", "t")[0][3], 100.0);
}

#[test]
fn checkboxes_and_radios_have_a_natural_size() {
    for kind in ["checkbox", "radio"] {
        let html = format!("<input id=a type={kind}><div id=b></div>");
        let own = |css: &str| {
            let css = format!("#f{{height:40px}} #a{{margin:0}} #b{{flex:none;width:600px}} {css}");
            let [_, _, width, height] = flex(&css, &html)[0];
            [width, height]
        };
        assert_eq!(own(""), [13.0, 40.0], "{kind}");
        assert_eq!(own("#a{align-self:start}"), [13.0, 13.0], "{kind}");
        assert_eq!(own("#a{width:20px;height:30px}"), [13.0, 30.0], "{kind}");
        let block = "#f{display:block} #a{display:block}";
        assert_eq!(own(block), [13.0, 13.0], "{kind}");
    }
}

#[test]
fn tables_do_not_shrink_below_their_content() {
    let size = |css: &str| {
        let css = format!("table{{border-spacing:0;min-width:0;min-height:0}} td{{padding:0}} {css}");
        let [_, _, width, height] = flex(&css, "<table id=a><tr><td>aaaaa</table>")[0];
        [width, height]
    };
    assert_eq!(size("#f{width:20px}")[0], 50.0);
    assert_eq!(size("#a{flex:0 0 10px}")[0], 50.0);
    assert_eq!(size("#f{flex-direction:column;height:10px}")[1], 20.0);
}

#[test]
fn least_sizes_can_follow_the_content_and_still_have_a_limit() {
    let size = |css: &str, text: &str| {
        let css = format!(
            "div{{width:30px;height:10px}} p{{min-width:calc-size(auto,max(size,24px));\
             min-height:calc-size(auto,max(size,24px))}}{css}"
        );
        let found = boxes(&css, &format!("<div><p id=t>{text}</p><p>bbbbbb</p></div>"), "t")[0];
        [found[2], found[3]]
    };
    for display in ["flex", "inline-flex"] {
        assert_eq!(size(&format!("div{{display:{display}}}"), "aaaa"), [40.0, 24.0]);
        assert_eq!(size(&format!("div{{display:{display}}}"), "a"), [24.0, 24.0]);
        let column = format!("div{{display:{display};flex-direction:column}}");
        assert_eq!(size(&column, "a<br>a<br>a"), [30.0, 60.0]);
    }
    // Anywhere else there is only the limit.
    assert_eq!(size("p{width:0}", "aaaa"), [24.0, 24.0]);
}

#[test]
fn natural_widths_of_flex_containers_count_automatic_minimums() {
    let width = |css: &str| {
        let html = "<div id=f><div id=a>aaaa</div><div id=b>b</div></div>";
        boxes(&format!("#f{{display:inline-flex}} {css}"), html, "f")[0][2]
    };
    assert_eq!(width("#a{flex:0 0 0px}"), 50.0);
    assert_eq!(width("#a{flex:0 0 0px;min-width:0}"), 10.0);
    assert_eq!(width("#a{flex:0 0 0px;width:20px}"), 30.0);
    assert_eq!(width("#f{flex-wrap:wrap} #b{margin-left:-30px}"), 40.0);
}

#[test]
fn huge_flex_factors_share_all_space() {
    let widths: Vec<_> =
        flex("#f>*{flex:1 1 0px} #a,#b{flex-grow:3e38}", THREE).iter().map(|b| b[2]).collect();
    assert_eq!(widths, [95.0, 95.0, 10.0]);
}

#[test]
fn buttons_are_as_wide_as_their_content() {
    let width = |css: &str| {
        let css = format!("button{{display:block;font-size:20px;border:0;padding:0;{css}}}");
        boxes(&css, "<button id=t>aaa</button>", "t")[0][2]
    };
    assert_eq!(width(""), 30.0);
    assert_eq!(width("width:100%"), 200.0);
    assert_eq!(flex("button{display:block;flex:1}", "<button id=a>a</button>")[0][2], 200.0);
}

#[test]
fn turned_flex_items_wrap_at_the_height_of_their_line() {
    let css = "#f{height:40px} #a{writing-mode:vertical-lr}";
    assert_eq!(flex(css, "<div id=a>aa aa aa</div>")[0], [0.0, 0.0, 60.0, 40.0]);
}

#[test]
fn natural_widths_of_wrapping_columns_count_all_lines() {
    let width = |css: &str| {
        let css = format!(
            "#f{{display:inline-flex;flex-flow:column wrap}} #f>*{{flex:none;width:30px;height:40px}} {css}"
        );
        boxes(&css, &format!("<div id=f>{THREE}</div>"), "f")[0][2]
    };
    assert_eq!(width(""), 30.0);
    assert_eq!(width("#f{height:80px}"), 60.0);
    assert_eq!(width("#f{height:80px;column-gap:7px}"), 67.0);
    assert_eq!(width("#f{max-height:40px}"), 90.0);
    assert_eq!(width("#f{height:40px;width:min-content}"), 30.0);
    // Percentages count as nothing, and what has them as its content.
    assert_eq!(width("#f{height:80px} #a{margin-left:50%}"), 60.0);
    assert_eq!(width("#f{height:80px} #c{width:100%}"), 40.0);
    assert_eq!(width("#f{align-items:baseline} #a{margin-left:20px} #b{margin-right:20px}"), 70.0);
}

#[test]
fn flex_lines_are_balanced() {
    let html = "<div id=f><p id=a></p><p></p><p></p><p id=d></p></div>";
    let own = |css: &str, id: &str| {
        let css = format!(
            "#f{{display:flex;flex-wrap:balance;gap:10px;width:120px}} p{{margin:0;width:30px;height:10px;flex:none}} {css}"
        );
        boxes(&css, html, id)[0]
    };
    assert_eq!(own("", "d"), [40.0, 20.0, 30.0, 10.0]);
    assert_eq!(own("#f{flex-wrap:wrap}", "d"), [0.0, 20.0, 30.0, 10.0]);
    assert_eq!(own("#f{flex-line-count:4}", "d"), [0.0, 60.0, 30.0, 10.0]);
    assert_eq!(own("#f{display:inline-flex;width:auto;flex-line-count:2}", "f")[2], 70.0);
    let column = "#f{flex-flow:column balance;flex-line-count:2}";
    assert_eq!(own(column, "d")[..2], [65.0, 20.0]);
    assert_eq!(own(&format!("{column} p{{width:auto}}"), "a")[2], 55.0);
    assert_eq!(own(&format!("{column} #f{{display:inline-flex;width:auto}}"), "f")[2], 70.0);
}

#[test]
fn collapsed_flex_items_only_keep_their_line_high() {
    let html = "<div id=f><div id=a></div><div id=b></div><div id=c></div></div>";
    let own = |css: &str, id: &str| {
        let css = format!(
            "#f{{display:flex;gap:10px}} #f>*{{width:30px;height:10px}} #b{{visibility:collapse;height:40px}} {css}"
        );
        boxes(&css, html, id)[0]
    };
    assert_eq!(own("", "f")[3], 40.0);
    assert_eq!(own("", "b")[2..], [0.0, 0.0]);
    assert_eq!(own("", "c")[..2], [40.0, 0.0]);
    assert_eq!(own("#f{display:inline-flex}", "f")[2], 70.0);
    // The second line is stretched to 40, and the first one gets that.
    let css = "#f{flex-wrap:wrap;width:25px;height:60px;gap:0} #a{width:25px} #b{height:auto;width:10px} #c{width:10px;height:30px}";
    assert_eq!(own(css, "c"), [0.0, 40.0, 10.0, 30.0]);
}

#[test]
fn flex_wraps_onto_lines() {
    let css = "#f{flex-wrap:wrap;gap:10px 0} #f>*{width:100px}";
    assert_eq!(flex(css, THREE)[1..], [[100.0, 0.0, 100.0, 20.0], [0.0, 30.0, 100.0, 20.0]]);
    let reverse = "#f{flex-wrap:wrap-reverse;height:60px} #f>*{width:100px}";
    assert_eq!(flex(reverse, THREE)[1..], [[100.0, 30.0, 100.0, 30.0], [0.0, 0.0, 100.0, 30.0]]);
}

#[test]
fn old_flexible_boxes_have_one_line() {
    let css = "#f>*{width:100px;height:20px}";
    for wrap in ["wrap", "wrap-reverse", "balance"] {
        let old = flex(&format!("#f{{display:-webkit-box;flex-wrap:{wrap}}} {css}"), THREE);
        assert_eq!(old.iter().map(|item| item[1]).collect::<Vec<_>>(), [0.0; 3], "{wrap}");
        let new = flex(&format!("#f{{flex-wrap:{wrap}}} {css}"), THREE);
        assert!(new.iter().any(|item| item[1] > 0.0), "{wrap}");
    }
}

#[test]
fn flex_columns() {
    let css = "#f{flex-direction:column;height:100px} #b{flex:1} #c{align-self:flex-end}";
    assert_eq!(
        flex(css, THREE),
        [[0.0, 0.0, 200.0, 20.0], [0.0, 20.0, 200.0, 60.0], [190.0, 80.0, 10.0, 20.0]]
    );
    // Without a height, nothing grows, and the column is as tall as its items.
    let css = "#f{flex-direction:column} #b{flex:1}";
    assert_eq!(flex(css, THREE)[2], [0.0, 40.0, 200.0, 20.0]);
    let sticky_footer = "#f{flex-direction:column;min-height:100px} #b{flex:1}";
    assert_eq!(flex(sticky_footer, THREE)[2], [0.0, 80.0, 200.0, 20.0]);
}

#[test]
fn flex_baselines() {
    // Ascents are 15 and 30.
    let tops = flex("#f{align-items:baseline} #b{font-size:40px}", THREE);
    assert_eq!([tops[0][1], tops[1][1]], [15.0, 0.0]);
}

#[test]
fn flex_last_baselines_size_the_line() {
    let body = "<div id=a>aa aa</div><div id=b>b</div><div id=c>c</div>";
    let css = "#f{display:flex;align-items:last baseline;width:60px} #a{flex:1}\
               #b{padding-bottom:15px;margin-bottom:10px}\
               #c{align-self:first baseline;font-size:40px}";
    // When the label wraps, the group needs 35px above its baseline and 30px below.
    let height = |css: &str| boxes(css, &format!("<div id=f>{body}</div>"), "f")[0][3];
    assert_eq!(height(css), 65.0);
    assert_eq!(height(&format!("{css} #f{{width:100px}}")), 45.0);
    let tops = |css: &str| flex(css, body).iter().map(|b| b[1]).collect::<Vec<_>>();
    assert_eq!(tops(css), [0.0, 20.0, 0.0]);
    assert_eq!(tops(&format!("{css} #f{{height:85px}}")), [20.0, 40.0, 0.0]);
}

#[test]
fn flex_baselines_follow_each_line_and_skip_auto_margins() {
    let tops = |css| flex(css, THREE).iter().map(|b| b[1]).collect::<Vec<_>>();
    let auto = "#f{align-items:baseline;height:60px} #b{font-size:40px;margin-top:auto}";
    assert_eq!(tops(auto), [0.0, 20.0, 0.0]);
    let reversed = "#f{align-items:baseline;flex-wrap:wrap-reverse;height:120px}\
                    #f>*{width:50%} #b{font-size:40px}";
    assert_eq!(tops(reversed), [95.0, 80.0, 30.0]);
}

#[test]
fn flex_column_baselines_follow_the_items_writing_mode() {
    let lefts = |rules| {
        let css = format!("#f{{flex-direction:column;align-items:baseline;width:120px}} {rules}");
        flex(&css, "<div id=a>a</div><div id=b>b</div>").iter().map(|b| b[0]).collect::<Vec<_>>()
    };
    let lr = "#f>*{writing-mode:vertical-lr} #a{margin-left:10px;padding-left:20px}";
    let rl = "#f>*{writing-mode:vertical-rl} #a{margin-right:10px;padding-right:20px}";
    assert_eq!(lefts(lr), [10.0, 30.0]);
    assert_eq!(lefts(rl), [70.0, 70.0]);
    // With no lines along the main axis, synthesize from the left border.
    assert_eq!(lefts("#a{margin-left:10px;width:30px} #b{width:20px}"), [10.0, 10.0]);
}

#[test]
fn flex_synthesized_baselines_use_a_compatible_writing_mode() {
    let row = "#f{writing-mode:vertical-rl;align-items:baseline;width:120px;height:80px}\
               #a{width:20px;margin-right:20px} #b{writing-mode:horizontal-tb;width:40px;height:20px}";
    let items = flex(row, "<div id=a>a</div><div id=b></div>");
    // The second item's center meets the first line, 15px from its right edge.
    assert_eq!([items[0][0], items[1][0]], [80.0, 65.0]);
    let column = "#f{writing-mode:vertical-rl;direction:rtl;flex-flow:column wrap-reverse;\
                  align-items:baseline;width:100px;height:100px} #a{height:40px;width:20px}";
    assert_eq!(flex(column, "<div id=a></div>")[0][1], 60.0);
}

#[test]
fn nested_flex_baselines_use_the_outermost_lines() {
    let body = "<div id=a>a</div><div id=b><p>1</p><p>2</p><p>3</p><p>4</p></div>";
    let top = |align, rules| {
        let css = format!(
            "#f{{align-items:{align}}} #b{{display:flex;flex-wrap:wrap;width:60px}}\
             p{{width:30px}} p:nth-child(2){{font-size:40px}} p:last-child{{font-size:32px}} {rules}"
        );
        flex(&css, body)[0][1]
    };
    assert_eq!(top("baseline", "#b{flex-direction:row-reverse}"), 15.0);
    assert_eq!(top("baseline", "p:nth-child(2){align-self:last baseline}"), 15.0);
    assert_eq!(top("last baseline", ""), 49.0);
    assert_eq!(top("last baseline", "#b{flex-wrap:wrap-reverse}"), 47.0);
}

#[test]
fn flex_last_baseline_follows_the_deepest_column_or_spanner() {
    let top = |rules: &str, content: &str| {
        let css = format!(
            "#f{{align-items:last baseline}} #b{{width:150px;column-gap:0;{rules}}}\
             p{{break-inside:avoid;break-before:column;break-after:column}} p:nth-child(2){{font-size:30px}}"
        );
        flex(&css, &format!("<div id=a>a</div><div id=b>{content}</div>"))[0][1]
    };
    let columns = "<p>b</p><p>c<br>d</p><p>e</p>";
    // The second column's last line is 52.5px down, the label's baseline is 15px down.
    assert_eq!(top("columns:3", columns), 37.5);
    let spanner = format!("{columns}<div style='column-span:all'>f</div>");
    assert_eq!(top("columns:3", &spanner), 60.0);
    let split = "columns:2;column-fill:auto;height:40px;orphans:1;widows:1";
    assert_eq!(top(split, "b<br>c<br>d"), 20.0);
}

#[test]
fn inline_flex_uses_the_first_baseline_by_default() {
    let top = |source| {
        let css = format!("i{{display:inline-flex;flex-direction:column;baseline-source:{source}}}");
        texts(&css, "<p>a<i><span>b</span><span>c</span></i>")[0][1]
    };
    assert_eq!(top("auto"), 0.0);
    assert_eq!(top("first"), 0.0);
    assert_eq!(top("last"), 20.0);
}

#[test]
fn inline_flex_scroll_containers_limit_the_exported_baseline() {
    let height = |overflow, child| {
        let css = format!(
            "span{{display:inline-flex;height:40px;align-items:center;overflow:{overflow}}}\
             i{{width:10px;height:{child}px}}"
        );
        boxes(&css, "<p id=t>x<span><i></i></span></p>", "t")[0][3]
    };
    let normal = height("visible", 40);
    assert_eq!(normal, 45.0);
    for overflow in ["hidden", "auto", "scroll"] {
        assert_eq!(height(overflow, 100), normal);
    }
    assert_eq!(height("visible", 100), 75.0);
}

#[test]
fn flex_scroll_container_baselines_stop_at_the_border() {
    let tops = |align, margin| {
        let css =
            format!("#f{{align-items:{align}}} #b{{height:40px;overflow:hidden}} p{{margin-top:{margin}px}}");
        flex(&css, "<div id=a>a</div><div id=b><p>b</p></div>").iter().map(|b| b[1]).collect::<Vec<_>>()
    };
    assert_eq!(tops("baseline", 100), [25.0, 0.0]);
    assert_eq!(tops("last baseline", -100), [0.0, 15.0]);
}

#[test]
fn flex_text_and_nesting() {
    let css = "#f{display:inline-flex;height:40px;align-items:center;padding:0 5px}";
    assert_eq!(boxes(css, "x<span id=f>ab<b>c</b></span>", "f")[0][2], 40.0);
    assert_eq!(
        texts(css, "<span id=f>ab<b>c</b></span>"),
        [[5.0, 10.0, 20.0, 20.0], [25.0, 10.0, 10.0, 20.0]]
    );
    // Each level measures its items first, which must not double the work.
    let deep = "<div style='display:flex'><div style='display:flex;flex-direction:column'>".repeat(40);
    assert_eq!(texts("", &format!("{deep}x")).len(), 1);
}

/// How many characters each piece of text has.
fn lengths(css: &str, body: &str) -> Vec<usize> {
    texts(css, body).iter().map(|rect| (rect[2] / 10.0) as usize).collect()
}

#[test]
fn generated_content() {
    assert_eq!(
        lengths("p::before{content:'abc'} p::after{content:open-quote attr(id)}", "<p id=xy>a"),
        [3, 1, 3]
    );
    let css = "p::before{content:'';display:block;width:30px;height:10px}";
    assert_eq!(texts(css, "<p>a"), [[0.0, 10.0, 10.0, 20.0]]);
    assert_eq!(boxes("#t::before{content:url(a)}", "<p id=t>", "t").last().unwrap()[2..], [40.0, 20.0]);
}

#[test]
fn generated_content_can_be_said_in_other_words() {
    let css =
        "p::before{content:'>' / 'to ' attr(id)} p::after{content:counter(c) '.'} p{counter-increment:c}";
    let doc = spook_html::parse("<p id=a></p><p id=b></p><ol><li id=c></ol>");
    let said = with(&doc, css, &|input| spoken(&doc, doc.root(), input.styles, input.counter_styles));
    let of = |id: &str, part: Part| &*said[&(doc.element_by_id(doc.root(), id).unwrap(), part)];
    assert_eq!([of("a", Part::Before), of("b", Part::Before)], ["to a", "to b"]);
    assert_eq!([of("b", Part::After), of("c", Part::Marker)], ["2.", "1. "]);
}

#[test]
fn quotes_follow_the_language_around_them() {
    let marks = |css: &str, html: &str| {
        let doc = spook_html::parse(html);
        let said = with(&doc, css, &|input| spoken(&doc, doc.root(), input.styles, input.counter_styles));
        let of = |id: &str, part: Part| {
            let node = doc.element_by_id(doc.root(), id).unwrap();
            said.get(&(node, part)).cloned().unwrap_or_default()
        };
        ["a", "b"].map(|id| of(id, Part::Before) + &of(id, Part::After))
    };
    let nested = "<q id=a>x <q id=b>y</q></q>";
    assert_eq!(marks("", nested), ["“”", "‘’"]);
    assert_eq!(marks("", &format!("<p lang=ja>{nested}")), ["「」", "『』"]);
    assert_eq!(marks("", &format!("<p lang=zh-TW>{nested}")), ["「」", "『』"]);
    assert_eq!(marks("", &format!("<p lang=FR-ch>{nested}")), ["«»", "‹›"]);
    // What the quote itself is in does not matter, but it does for those in it.
    let mixed = "<p lang=de><q id=a lang=en>x <q id=b lang=fr>y</q></q>";
    assert_eq!(marks("", mixed), ["„“", "‘’"]);
    assert_eq!(marks("q q{quotes:match-parent}", mixed), ["„“", "‚‘"]);
    let own = "p{quotes:'<' '>' '[' ']'}";
    assert_eq!(marks(own, mixed), ["<>", "[]"]);
    assert_eq!(marks(&format!("{own} q{{quotes:auto}}"), mixed), ["„“", "‘’"]);
    assert_eq!(marks("p{quotes:none}", mixed), ["", ""]);
}

#[test]
fn counters_nest() {
    // The inner counter also covers the siblings after its element.
    let css = "div{counter-reset:c} p{counter-increment:c} p::before{content:counters(c,'.')}";
    assert_eq!(lengths(css, "<div><p></p><p></p><div><p></p></div><p></p></div>"), [1, 1, 3, 3]);
    // The last item of a reversed list is 1, so the first one is 10.
    let items = format!("<ol reversed>{}", "<li>".repeat(10));
    assert_eq!(lengths("", &items)[..2], [4, 3]);
}

#[test]
fn counters_stay_where_they_are_if_a_step_goes_too_far() {
    let last = |start: &str, step: &str| {
        let css = format!(
            "div{{counter-reset:c {start}}} p{{counter-increment:c {step}}} p::before{{content:counter(c)}}"
        );
        let doc = spook_html::parse("<div><p></p><p></p><p id=x></p></div>");
        let said = with(&doc, &css, &|input| spoken(&doc, doc.root(), input.styles, input.counter_styles));
        said[&(doc.element_by_id(doc.root(), "x").unwrap(), Part::Before)].clone()
    };
    // The numbers in CSS itself end at 1e9, so only the third step goes too far.
    assert_eq!(last("1000000000", "500000000"), "2000000000");
    assert_eq!(last("-1000000000", "-500000000"), "-2000000000");
}

#[test]
fn elements_without_a_box_share_counters_with_those_around_them() {
    let said = |css: &str, html: &str| {
        let shared = "p{counter-increment:c} p::before{content:counters(c,'.')} b{display:contents}";
        let css = format!("{shared} {css}");
        let doc = spook_html::parse(html);
        let said = with(&doc, &css, &|input| spoken(&doc, doc.root(), input.styles, input.counter_styles));
        let of = |id: &str| said[&(doc.element_by_id(doc.root(), id).unwrap(), Part::Before)].clone();
        // What layout shows is as long as what is said.
        let shown: usize = lengths(&css, html).iter().sum();
        assert_eq!(shown, said.values().map(String::len).sum::<usize>(), "{html}");
        ["x", "y", "z"].map(of)
    };
    // Nobody made the counter before the first one.
    let html = "<div><b><p id=x></p></b><b><b><p id=y></p></b></b><b><p id=z></p></b></div>";
    assert_eq!(said("", html), ["1", "2", "3"]);
    // One that starts again does so for all that follows.
    let html =
        "<div><p id=x></p><b><i style='counter-reset:c 6'></i></b><p id=y></p><b><p id=z></p></b></div>";
    assert_eq!(said("div{counter-reset:c 3}", html), ["4", "4.7", "4.8"]);
    // They change nothing by themselves.
    let html = "<div><p id=x></p><b class=n></b><p id=y></p><b class=n><p id=z></p></b></div>";
    let css = ".n{counter-reset:c 50;counter-increment:c 5;counter-set:c 70}";
    assert_eq!(said(css, html), ["1", "2", "3"]);
    // A reversed counter knows of those next to an element around it.
    let html = "<div><b><i style='counter-reset:reversed(c)'></i><p id=x></p></b><p id=y></p><b><p id=z></p></b></div>";
    assert_eq!(said("p{counter-increment:c -1}", html), ["3", "2", "1"]);
    // Lists number their items anyway.
    let marker = |html: &str| {
        let doc = spook_html::parse(html);
        let said = with(&doc, "ol{display:contents}", &|input| {
            spoken(&doc, doc.root(), input.styles, input.counter_styles)
        });
        said[&(doc.element_by_id(doc.root(), "x").unwrap(), Part::Marker)].clone()
    };
    assert_eq!(marker("<ol><li><li></ol><ol><li><li id=x></ol>"), "2. ");
}

#[test]
fn first_letters() {
    assert_eq!(lengths("p::first-letter{color:red}", "<p> “A” b"), [3, 1, 1]);
    assert_eq!(lengths("div::first-letter{color:red}", "<div><p><b>abc</b></p>def"), [1, 2, 3]);
    // Dutch has a letter that is made of two.
    let start = |lang: &str, text: &str| {
        lengths("p::first-letter{color:red}", &format!("<div lang={lang}><p>{text}"))[0]
    };
    assert_eq!([start("nl", "ijs"), start("nl-BE", "“IJs"), start("nl", "Ijo")], [2, 3, 1]);
    assert_eq!([start("en", "ijs"), start("nl", "jij")], [1, 1]);
    let css = "p::first-letter{float:left;font-size:40px}";
    assert_eq!(texts(css, "<p>abc"), [[0.0, 0.0, 20.0, 40.0], [20.0, 0.0, 20.0, 20.0]]);
}

#[test]
fn first_lines_have_a_font_of_their_own() {
    let css = "p::first-line{font-size:40px}";
    // Each letter is half as wide as high, and lines are 200px.
    let all = [[0.0, 0.0, 100.0, 40.0], [100.0, 0.0, 80.0, 40.0], [0.0, 40.0, 40.0, 20.0]];
    assert_eq!(texts(css, "<p>aaaa bbbb cccc"), all);
    // Boxes that go on in the next line look like themselves again.
    let html = "<p><b id=t>aaaa bbbb cccc</b>";
    assert_eq!(texts(css, html), all);
    assert_eq!(boxes(css, html, "t"), [[0.0, 0.0, 180.0, 40.0], [0.0, 40.0, 40.0, 20.0]]);
    // So do words that are cut.
    let anywhere = format!("{css} p{{overflow-wrap:anywhere}}");
    let html = format!("<p>{}", "a".repeat(16));
    assert_eq!(texts(&anywhere, &html), [[0.0, 0.0, 200.0, 40.0], [0.0, 40.0, 60.0, 20.0]]);
    assert_eq!(texts(css, "<p>a<br>b<br>c").iter().map(|t| t[3]).collect::<Vec<_>>(), [40.0, 20.0, 20.0]);
    let floating = "<p><s style='float:left;width:10px;height:5px'></s>a";
    assert_eq!(texts(css, floating), [[10.0, 0.0, 20.0, 40.0]]);
    // The line itself is as high as it says, whatever is on it.
    let height = |css: &str| boxes(css, "<p id=t><b>a</b><br>b", "t")[0][3];
    assert_eq!(height("p::first-line{line-height:50px} b{line-height:0}"), 70.0);
    // Only the line of an inline block is that, not what is in it.
    let sizes = |css: &str, html: &str| texts(css, html).iter().map(|t| [t[2], t[3]]).collect::<Vec<_>>();
    let html = "<p><i style='display:inline-block'>a</i>b";
    assert_eq!(sizes(css, html), [[10.0, 20.0], [20.0, 40.0]]);
    // Letters are relative to the line.
    let css = format!("{css} p::first-letter{{font-size:2em}}");
    assert_eq!(sizes(&css, "<p>ab"), [[40.0, 80.0], [20.0, 40.0]]);
    assert_eq!(sizes(&format!("{css} p::first-letter{{float:left}}"), "<p>ab"), [[40.0, 80.0], [20.0, 40.0]]);
}

#[test]
fn first_lines_are_those_of_the_first_block_inside() {
    let sizes = |css: &str, html: &str| texts(css, html).iter().map(|text| text[3]).collect::<Vec<_>>();
    let css = "div::first-line{font-size:40px}";
    assert_eq!(sizes(css, "<div><p>a</p><p>b</p></div>"), [40.0, 20.0]);
    assert_eq!(sizes(css, "<div>a<p>b</p></div>"), [40.0, 20.0]);
    assert_eq!(sizes(css, "<div><s style='float:left'>a</s><p>b</p></div>"), [20.0, 40.0]);
    assert_eq!(sizes(css, "<div><b><p>a</p></b></div>"), [40.0]);
    // An empty block is still the first one.
    assert_eq!(sizes(css, "<div><p></p><p>a</p></div>"), [20.0]);
    assert_eq!(sizes(css, "<div><p style='display:flex'>a</p></div>"), [20.0]);
    // Blocks in each other can share a line, which is that of the inner one
    // in that of the outer one.
    let both = format!("{css} p::first-line{{font-size:2em}}");
    assert_eq!(sizes(&both, "<div><p>a<br>b</p><p>c</p></div>"), [80.0, 20.0, 40.0]);
}

#[test]
fn first_lines_count_for_the_width_of_a_box() {
    let width = |html: &str| {
        let css = "#t{float:left} #t::first-line{font-size:40px}";
        boxes(css, &format!("<div id=t>{html}</div>"), "t")[0][2]
    };
    assert_eq!(width("a<br>bbb"), 30.0);
    assert_eq!(width("aaa<br>b"), 60.0);
}

#[test]
fn first_lines_have_a_box_if_that_shows() {
    let css = "p::first-line{background:red}";
    let line = [0.0, 0.0, 20.0, 20.0];
    assert_eq!(boxes(css, "<p id=t>ab<br>c", "t"), [[0.0, 0.0, 200.0, 40.0], line]);
    // One for each of the blocks that it is the first line of.
    let both = "div::first-line{background:blue} p::first-line{background:red}";
    assert_eq!(boxes(both, "<div><p id=t>ab<br>c</p></div>", "t")[1..], [line; 2]);
    // The rest of the line stays where it is if this moves up.
    let raised = "p::first-line{vertical-align:10px}";
    assert_eq!(boxes(raised, "<p id=t>ab<br>c", "t")[0][3], 50.0);
}

#[test]
fn markers_without_a_size_are_as_large_as_the_text() {
    let size = |width, height, ratio| {
        let natural = Natural { width, height, ratio }.or_square(20.0);
        [natural.width, natural.height]
    };
    assert_eq!(size(None, None, None), [Some(20.0); 2]);
    assert_eq!(size(Some(5.0), None, None), [Some(5.0), Some(20.0)]);
    assert_eq!(size(None, None, Some(2.0)), [Some(20.0), Some(10.0)]);
    assert_eq!(size(None, None, Some(0.5)), [Some(10.0), Some(20.0)]);
    // The other side follows from the ratio later.
    assert_eq!(size(Some(5.0), None, Some(2.0)), [Some(5.0), None]);
    // A gradient has none either. The text comes after it and a space.
    let css = "ul{list-style:inside linear-gradient(red,red)}";
    assert_eq!(texts(css, "<ul><li>a").last().unwrap()[0], 30.0);
}

#[test]
fn empty_list_items_have_a_line() {
    assert_eq!(boxes("", "<ul><li id=t>", "t"), [[0.0, 0.0, 200.0, 20.0]]);
    assert_eq!(
        texts("ul{list-style:inside}", "<ul><li>a"),
        [[0.0, 0.0, 20.0, 20.0], [20.0, 0.0, 10.0, 20.0]]
    );
}

/// Boxes of the elements `a`, `b`, `c` and `d` in a table without any spacing.
fn table(css: &str, body: &str) -> Vec<[f32; 4]> {
    let css = format!("table{{border-spacing:0}} td{{padding:0}} {css}");
    ["a", "b", "c", "d"].iter().flat_map(|id| boxes(&css, &format!("<table>{body}</table>"), id)).collect()
}

const FOUR: &str = "<tr><td id=a>a<td id=b>bbb<tr><td id=c>c<td id=d>d";

#[test]
fn table_columns() {
    let widths = |css: &str| table(css, FOUR).iter().map(|b| b[2]).collect::<Vec<_>>();
    assert_eq!(widths(""), [10.0, 30.0, 10.0, 30.0]);
    // What is left over goes by the width of the content.
    assert_eq!(widths("table{width:80px}"), [20.0, 60.0, 20.0, 60.0]);
    assert_eq!(widths("table{width:100px} #c{width:75%}"), [70.0, 30.0, 70.0, 30.0]);
    assert_eq!(widths("table{width:100px;table-layout:fixed} #b{width:20px}"), [80.0, 20.0, 80.0, 20.0]);
    assert_eq!(widths("table{width:5px} #a{width:50px}"), [10.0, 30.0, 10.0, 30.0]);
}

#[test]
fn cells_wider_than_their_limit_are_cut_to_it() {
    let width = |css: &str| table(&format!("table{{width:100px}} #a{{{css}}}"), ONE_ROW)[0][2];
    assert_eq!(width("width:50px;max-width:1px"), 1.0);
    assert_eq!(width("width:50px;max-width:60px"), 50.0);
    // Without a width, or with one within the limit, the content fits.
    assert!(width("max-width:1px") >= 20.0);
    assert!(width("width:1px;max-width:5px") >= 20.0);
    assert_eq!(width("width:50px;max-width:1px;min-width:7px"), 7.0);
}

/// One row with a word in each cell.
const ONE_ROW: &str = "<tr><td id=a>aa<td id=b>b";

#[test]
fn percentages_of_columns_do_not_widen_items_and_cells_around_tables() {
    let css = "table{border-spacing:0} td{padding:0} #f{display:flex;width:90px}";
    let inner = "<table><tr><td style='width:100%'>aa<td>b</table>";
    let width = |html: &str, id: &str| boxes(css, html, id)[0][2];
    assert_eq!(width(&format!("<div id=f><div id=a style='flex:none'>{inner}</div></div>"), "a"), 30.0);
    // Right in a block, there is as much room as the block has.
    let html = format!("<div style='width:90px'><div id=a style='float:left'>{inner}</div></div>");
    assert_eq!(width(&html, "a"), 90.0);

    // The columns go by the content, and the table in there fills its cell.
    let inner = "<div><table><tr><td id=c style='width:1%'>aa</table></div>";
    let html = format!("<table style='width:90px'><tr><td id=a>{inner}<td id=b>b</table>");
    assert_eq!(["a", "b", "c"].map(|id| width(&html, id)), [60.0, 30.0, 60.0]);
}

#[test]
fn tables_with_fixed_columns_share_a_flex_container_if_they_follow_its_width() {
    let css =
        "table{border-spacing:0;table-layout:fixed;width:100%} td{padding:0} #f{display:flex;width:90px}";
    let html =
        "<div id=f><div id=a><table><tr><td>a</table></div><div id=b><table><tr><td>b</table></div></div>";
    for id in ["a", "b"] {
        let width = boxes(css, html, id)[0][2];
        assert!((width - 45.0).abs() < 0.2, "{id}: {width}");
    }
}

#[test]
fn tables_with_fixed_columns_fill_floats_and_cells_if_they_follow_their_width() {
    let css = "body,p{margin:0} table{border-spacing:0} td{padding:0}
        .f{table-layout:fixed;width:100%} .r{position:relative;width:180px}";
    let width = |html: &str, id: &str| boxes(css, &format!("<!doctype html><div class=r>{html}"), id)[0][2];
    let fixed = "<table id=t class=f><tr><td>a<td>b</table>";
    // There is no room beside another float then, but none is wider than its parent.
    let html = format!(
        "<p style='float:left;width:50px;height:10px'></p><div id=w style='float:left'>{fixed}</div>"
    );
    assert_eq!([width(&html, "w"), width(&html, "t")], [180.0; 2]);
    assert_eq!(width(&format!("<div style='position:absolute'>{fixed}</div>"), "t"), 180.0);
    assert_eq!(width(&format!("<div style='display:inline-block'>{fixed}</div>"), "t"), 180.0);

    // A table around it gets as wide as it can. The other cell keeps its word.
    let around = |table: &str, cell: &str| {
        let html = format!("<table id=o style='{table}'><tr><td id=c>aaaa<td style='{cell}'>{fixed}</table>");
        ["o", "c", "t"].map(|id| width(&html, id).round())
    };
    assert_eq!(around("", ""), [180.0, 40.0, 140.0]);
    assert_eq!(around("width:120px", ""), [120.0, 40.0, 80.0]);
    // Widths that are set are all there is to fill.
    assert_eq!(around("", "width:60px"), [100.0, 40.0, 60.0]);
    assert_eq!(width(&format!("<div style='float:left;width:70px'>{fixed}</div>"), "t"), 70.0);
}

#[test]
fn table_cell_intrinsic_width_constraints() {
    // The longest word needs 40px and the unwrapped line needs 140px.
    let width = |rule: &str| {
        let css = format!("table{{width:0}} td{{{rule}}}");
        table(&css, "<tr><td id=a>aaaa bbbb cccc")[0][2]
    };
    assert_eq!(width("min-width:fit-content(20px)"), 40.0);
    assert_eq!(width("min-width:fit-content(100px)"), 100.0);
    assert_eq!(width("min-width:fit-content(100px);max-width:max-content"), 100.0);
    assert_eq!(width("min-width:fit-content(100px);max-width:min-content"), 100.0);
    assert_eq!(width("min-width:fit-content(200px)"), 140.0);
    assert_eq!(width("min-width:fit-content(100px);padding:0 10px"), 100.0);
    assert_eq!(width("min-width:fit-content(50%)"), 40.0);
    assert_eq!(width("min-width:max-content"), 140.0);

    let html = "<tr><td id=a>aaaa bbbb cccc";
    assert_eq!(table("td{width:fit-content(90px)}", html)[0][2], 90.0);
    assert_eq!(table("td{max-width:fit-content(80px)}", html)[0][2], 80.0);
    assert_eq!(table("td{max-width:fit-content(50%)}", html)[0][2], 140.0);
}

#[test]
fn table_rows_and_spans() {
    let spans = "<tr><td id=a rowspan=2>a<td id=b>b<tr><td id=c>c<tr><td id=d colspan=2>dddd";
    assert_eq!(
        table("#a{height:60px}", spans),
        [[0.0, 0.0, 20.0, 60.0], [20.0, 0.0, 20.0, 30.0], [20.0, 30.0, 20.0, 30.0], [0.0, 60.0, 40.0, 20.0]]
    );
    let y = |css: &str| table(css, FOUR).iter().map(|b| [b[1], b[3]]).collect::<Vec<_>>();
    assert_eq!(y("table{height:80px}"), [[0.0, 40.0], [0.0, 40.0], [40.0, 40.0], [40.0, 40.0]]);
    assert_eq!(y("#c{visibility:hidden} tr{visibility:collapse}")[3], [0.0, 0.0]);
    let place =
        |align: &str| texts(&format!("td{{padding:0;vertical-align:{align};height:60px}}"), FOUR_ROW)[0][1];
    assert_eq!([place("top"), place("middle"), place("bottom")], [0.0, 20.0, 40.0]);
}

const FOUR_ROW: &str = "<table style='border-spacing:0'><tr><td>a";

#[test]
fn removed_rows_leave_no_room() {
    let html = "<table id=t><tbody id=g><tr id=r><td id=a>a<tr><td>b<tbody><tr><td id=c>c</table>";
    let heights = |css: &str| {
        let css = format!("table{{border-spacing:0 10px}} td{{padding:0}} {css}");
        ["t", "a", "c"].map(|id| boxes(&css, html, id)[0][3])
    };
    assert_eq!(heights(""), [100.0, 20.0, 20.0]);
    assert_eq!(heights("#g{visibility:collapse}"), [40.0, 0.0, 20.0]);
    // Rows cannot be there without their section.
    assert_eq!(heights("#g{visibility:collapse} tr{visibility:visible}"), [40.0, 0.0, 20.0]);
    // The height that a table asks for is shared before rows are removed.
    assert_eq!(heights("#t{height:160px}"), [160.0, 40.0, 40.0]);
    assert_eq!(heights("#t{height:160px} #r{visibility:collapse}"), [110.0, 0.0, 40.0]);
}

#[test]
fn table_borders_and_captions() {
    let css = "table{border-collapse:collapse} td{border:2px solid} #b{border:6px solid}";
    let found = table(css, FOUR);
    assert_eq!(found[0], [1.0, 3.0, 14.0, 26.0]);
    let captioned = "<caption id=a>a</caption><tr><td id=b>bb";
    assert_eq!(table("", captioned), [[0.0, 0.0, 20.0, 20.0], [0.0, 20.0, 20.0, 20.0]]);
    let below = table("caption{caption-side:bottom}", captioned);
    assert_eq!(below, [[0.0, 20.0, 20.0, 20.0], [0.0, 0.0, 20.0, 20.0]]);
}

#[test]
fn missing_table_parts_are_added() {
    let cells = "<p id=a style='display:table-cell'>a</p> <p id=b style='display:table-cell'>b</p>";
    assert_eq!(boxes("p{margin:0}", cells, "b"), [[10.0, 0.0, 10.0, 20.0]]);
    let row = "<div style='display:table'>x<p id=a style='display:table-row'>a</p></div>";
    assert_eq!(texts("", row).iter().map(|t| t[1]).collect::<Vec<_>>(), [0.0, 20.0]);
}

/// Where the pieces of text are, as [x, y, width].
fn words(css: &str, body: &str) -> Vec<[f32; 3]> {
    texts(css, body).iter().map(|[x, y, width, _]| [*x, *y, *width]).collect()
}

#[test]
fn long_words_are_cut_if_asked() {
    let html = "<p>a bbbbbbb";
    assert_eq!(words("p{width:50px}", html), [[0.0, 0.0, 10.0], [0.0, 20.0, 70.0]]);
    let cut = [[0.0, 0.0, 10.0], [0.0, 20.0, 50.0], [0.0, 40.0, 20.0]];
    assert_eq!(words("p{width:50px;overflow-wrap:anywhere}", html), cut);
    let all = words("p{width:50px;word-break:break-all}", html);
    assert_eq!((all.len(), all.last()), (8, Some(&[30.0, 20.0, 10.0])));
    // Only `anywhere` makes the smallest width smaller.
    let width = |wrap: &str| {
        boxes(&format!("#t{{float:left;overflow-wrap:{wrap}}}"), "<p style=width:0><b id=t>abc", "t")[0][2]
    };
    assert_eq!((width("break-word"), width("anywhere")), (30.0, 10.0));
}

#[test]
fn cutting_long_words_takes_linear_time() {
    let html = format!("<p>{}", "a".repeat(200_000));
    assert_eq!(words("p{overflow-wrap:break-word}", &html).last().unwrap()[1], 9_999.0 * 20.0);
}

#[test]
fn preserved_spaces_hang_or_wrap() {
    let html = "<p>aa    b";
    assert_eq!(words("p{width:30px;white-space:pre-wrap}", html).last(), Some(&[0.0, 20.0, 10.0]));
    assert_eq!(words("p{width:30px;white-space:break-spaces}", html).last(), Some(&[0.0, 40.0, 10.0]));
}

#[test]
fn tabs_go_to_the_next_stop() {
    assert_eq!(words("p{white-space:pre;tab-size:4}", "<p>ab\tc").last(), Some(&[40.0, 0.0, 10.0]));
    assert_eq!(words("p{white-space:pre;tab-size:25px}", "<p>ab\tc").last(), Some(&[25.0, 0.0, 10.0]));
}

#[test]
fn soft_hyphens_show_where_lines_end() {
    let html = "<p>aaa&shy;bbb";
    assert_eq!(words("p{width:50px}", html), [[0.0, 0.0, 40.0], [0.0, 20.0, 30.0]]);
    assert_eq!(words("p{width:60px}", html), [[0.0, 0.0, 30.0], [30.0, 0.0, 30.0]]);
    assert_eq!(words("p{width:50px;hyphens:none}", html), [[0.0, 0.0, 60.0]]);
}

#[test]
fn letters_change_case_and_spacing() {
    assert_eq!(words("p{text-transform:uppercase}", "<p>stra\u{df}e"), [[0.0, 0.0, 70.0]]);
    assert_eq!(words("p{letter-spacing:.1em}", "<p>abc"), [[0.0, 0.0, 36.0]]);
}

#[test]
fn last_lines_align_on_their_own() {
    assert_eq!(words("p{text-align-last:right}", "<p>ab"), [[180.0, 0.0, 20.0]]);
    assert_eq!(words("p{text-align:justify-all}", "<p>a b"), [[0.0, 0.0, 190.0], [190.0, 0.0, 10.0]]);
}

#[test]
fn balanced_lines_are_about_equally_long() {
    let html = "<p>aaaa bbbb cccc dddd eeee ffff";
    let first = |css: &str| words(css, html).iter().filter(|word| word[1] == 0.0).count();
    assert_eq!((first("p{}"), first("p{text-wrap:balance}")), (4, 3));
}

#[test]
fn balancing_absurdly_long_lines_ends() {
    let css = "p{text-wrap:balance;letter-spacing:1e7px;width:1e9px}";
    assert_eq!(texts(css, "<p>a b<br>c").len(), 3);
    // Each of these is ten million times as wide as the one around it.
    let css = "div{width:1e9%} p{text-wrap:balance}";
    let html = format!("{}<p>a b<br>c", "<div>".repeat(9));
    assert!(fragments(css, &html) > 9);
}

#[test]
fn ratios_give_the_missing_size() {
    let size = |css: &str, html: &str| {
        let [_, _, width, height] = boxes(css, html, "t")[0];
        (width, height)
    };
    let html = "<div class=o><div id=t></div></div>";
    assert_eq!(size("#t{aspect-ratio:2/1}", html), (200.0, 100.0));
    assert_eq!(size("#t{aspect-ratio:2;height:30px}", html), (60.0, 30.0));
    assert_eq!(size("#t{aspect-ratio:2;max-height:30px}", html), (60.0, 30.0));
    assert_eq!(size("#t{aspect-ratio:0/1;height:30px}", html), (200.0, 30.0));
    // The ratio is of the box that `box-sizing` names.
    let padded = "#t{aspect-ratio:1;width:60px;padding:0 10px;box-sizing:";
    assert_eq!(size(&format!("{padded}border-box}}"), html), (60.0, 60.0));
    assert_eq!(size(&format!("{padded}content-box}}"), html), (80.0, 60.0));
    // Content still fits.
    let tall = "<div id=t><div style=height:90px></div></div>";
    assert_eq!(size("#t{aspect-ratio:4}", tall), (200.0, 90.0));
    assert_eq!(size("#t{aspect-ratio:4;min-height:0}", tall), (200.0, 50.0));
    // In flex containers and between insets.
    assert_eq!(size(".o{display:flex;height:40px} #t{aspect-ratio:2}", html), (80.0, 40.0));
    let absolute = ".o{position:relative;height:50px} #t{position:absolute;aspect-ratio:2;top:0;bottom:10px}";
    assert_eq!(size(absolute, html), (80.0, 40.0));
    // Pictures use their own ratio unless told otherwise.
    assert_eq!(size("img{height:10px;aspect-ratio:auto 5}", "<img id=t>"), (20.0, 10.0));
    assert_eq!(size("img{height:10px;aspect-ratio:5}", "<img id=t>"), (50.0, 10.0));
}

#[test]
fn boxes_stretch_when_told_to() {
    let css = "div{height:50px} #t{float:left;width:stretch;height:stretch;margin:5px;border:1px solid}";
    assert_eq!(boxes(css, "<div><p id=t></div>", "t"), [[5.0, 5.0, 190.0, 40.0]]);
}

#[test]
fn stretch_leaves_out_margins_that_touch_the_edge_of_the_parent() {
    let height = |parent: &str, own: &str| {
        let css = format!("#p{{height:50px;{parent}}} #t{{height:stretch;margin:5px 0 10px;{own}}}");
        boxes(&css, "<div id=p><div id=t></div></div>", "t")[0][3]
    };
    assert_eq!(height("", ""), 50.0);
    assert_eq!(height("", "display:flow-root;border:1px solid"), 50.0);
    assert_eq!(height("border-top:1px solid", ""), 45.0);
    assert_eq!(height("padding-bottom:1px", ""), 40.0);
    assert_eq!(height("display:flow-root", ""), 35.0);
    assert_eq!(height("", "height:0;min-height:stretch"), 50.0);
    assert_eq!(height("", "height:90px;max-height:stretch"), 50.0);
    assert_eq!(height("border-top:1px solid", "writing-mode:vertical-rl;width:20px"), 45.0);
}

#[test]
fn stretch_takes_what_is_left_next_to_floats_and_from_static_places() {
    let css = "b{float:left;width:150px;height:10px} #t{display:flow-root;height:10px}";
    let own = |style: &str| boxes(css, &format!("<b></b><div id=t style='{style}'></div>"), "t")[0];
    for style in ["width:stretch", "width:0;min-width:stretch", "width:999px;max-width:stretch"] {
        assert_eq!(own(style), [150.0, 0.0, 50.0, 10.0], "{style}");
    }
    assert_eq!(own("width:60px;min-width:stretch"), [0.0, 10.0, 200.0, 10.0]);
    let css = "#c{position:relative;height:80px} p{margin:30px 0 0 50px} \
               #t{position:absolute;width:stretch;height:stretch;margin:0 4px 6px 0}";
    let body = "<div id=c style='display:flow-root'><p><i id=t></i></p></div>";
    assert_eq!(boxes(css, body, "t"), [[50.0, 30.0, 146.0, 44.0]]);
    // Vertical text does not lose its margins twice.
    let css = format!("{css} #t{{writing-mode:vertical-rl;inset:0 auto auto 0}}");
    assert_eq!(boxes(&css, body, "t"), [[0.0, 0.0, 196.0, 74.0]]);
}

#[test]
fn stretch_fills_the_line_of_a_flex_container() {
    let css = "#f{display:flex;flex-wrap:wrap;align-content:start;width:100px} b{height:70px;width:10px}";
    let html = "<div id=f><p id=t>a</p><b></b><p id=u style='width:80px'>b</p></div>";
    let own = |style: &str, id: &str| {
        let css = format!("{css} p{{width:60px;border:1px solid;margin-top:5px;{style}}}");
        boxes(&css, html, id)[0][3]
    };
    assert_eq!((own("height:stretch", "t"), own("height:stretch", "u")), (65.0, 22.0));
    assert_eq!(own("align-self:start;min-height:stretch", "t"), 65.0);
    assert_eq!(own("height:90px;max-height:stretch", "t"), 92.0);
    // Stretched items give what is in them a height.
    let css = "#f{display:flex;height:80px} #t{height:stretch}";
    assert_eq!(boxes(css, "<div id=f><div><div id=t></div></div></div>", "t")[0][3], 80.0);
}

#[test]
fn contained_boxes_are_sized_as_if_empty() {
    let html = "<div id=t><p style=width:90px;height:70px></p></div>";
    let size = |css: &str| {
        let [_, _, width, height] = boxes(&format!("p{{margin:0}} #t{{float:left;{css}}}"), html, "t")[0];
        (width, height)
    };
    assert_eq!(size(""), (90.0, 70.0));
    assert_eq!(size("contain:size"), (0.0, 0.0));
    assert_eq!(size("contain:strict;contain-intrinsic-size:auto 30px 20px"), (30.0, 20.0));
    assert_eq!(size("contain:inline-size"), (0.0, 70.0));
    assert_eq!(size("contain:content"), (90.0, 70.0));
    assert_eq!(size("contain:size;display:grid;grid:12px/34px"), (34.0, 12.0));
    assert_eq!(size("content-visibility:hidden;min-height:5px"), (0.0, 5.0));
    // Not valid, and not for tables.
    assert_eq!(size("contain:size inline-size"), (90.0, 70.0));
    assert_eq!(size("contain:size;display:table"), (90.0, 70.0));
}

#[test]
fn columns_sized_as_if_empty_keep_their_widths_and_gaps() {
    let width = |css: &str| {
        let css = format!("#t{{float:left;contain:size;{css}}}");
        boxes(&css, "<div id=t><p style=width:90px>a</p></div>", "t")[0][2]
    };
    assert_eq!(width("columns:2 40px;column-gap:20px"), 100.0);
    assert_eq!(width("columns:60px 1;column-gap:5px"), 60.0);
    assert_eq!(width("columns:3;column-gap:5px"), 10.0);
    // What stands in for the content is all of it.
    assert_eq!(width("columns:2 40px;column-gap:20px;contain-intrinsic-width:30px"), 30.0);
}

#[test]
fn contained_boxes_hold_what_is_positioned() {
    let html = "<div class=o><b id=t></b></div>";
    let css = ".o{margin:20px;contain:layout} #t{position:fixed;top:1px;left:2px;width:3px;height:4px}";
    assert_eq!(boxes(css, html, "t"), [[22.0, 21.0, 3.0, 4.0]]);
}

#[test]
fn content_is_cut_off_after_some_lines() {
    let height = |css: &str, html: &str| {
        let css = format!("body{{margin:0;font:10px/10px a}} p{{margin:0}} {css}");
        boxes(&css, &format!("<div id=t>{html}</div>"), "t")[0][3]
    };
    let lines = "a<br>b<br>c<br>d<br>e";
    assert_eq!(height("", lines), 50.0);
    assert_eq!(height("#t{line-clamp:2}", lines), 20.0);
    assert_eq!(height("#t{line-clamp:9}", lines), 50.0);
    assert_eq!(height("#t{line-clamp:0}", lines), 50.0);
    // Lines of blocks inside count, those of other formatting contexts do not.
    assert_eq!(height("#t{line-clamp:3}", "<p>a<br>b</p><p>c<br>d</p>"), 30.0);
    let inner = "<p style=display:flow-root>a<br>b</p><p>c<br>d</p>";
    assert_eq!(height("#t{line-clamp:1}", inner), 30.0);
    // The old property needs the old kind of box.
    assert_eq!(height("#t{-webkit-line-clamp:2}", lines), 50.0);
    let old = "#t{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2}";
    assert_eq!(height(old, lines), 20.0);
    // As many lines as there is room for.
    assert_eq!(height("#t{line-clamp:auto;max-height:35px}", lines), 30.0);
    assert_eq!(
        height("#t{line-clamp:auto;max-height:35px} p{padding-bottom:8px}", "<p>a<br>b<br>c</p>"),
        28.0
    );
    // Whichever is less counts.
    assert_eq!(height("#t{line-clamp:2 auto;max-height:35px}", lines), 20.0);
    assert_eq!(height("#t{line-clamp:4 auto;max-height:35px}", lines), 30.0);
    assert_eq!(height("#t{line-clamp:4;max-height:35px}", lines), 35.0);
    // Nothing shows if there is no room for even one line.
    let css = "body{margin:0;font:10px/10px a} #t{line-clamp:auto;max-height:5px}";
    assert_eq!(texts(css, &format!("<div id=t>{lines}</div>")).len(), 0);
    assert_eq!(height("#t{line-clamp:auto;max-height:5px}", lines), 0.0);
}

#[test]
fn floats_are_cut_off_where_clamped_content_ends() {
    let css = |more: &str| {
        format!(
            "body{{margin:0;font:10px/10px a}} #t{{line-clamp:2;padding:4px}} p{{margin:0}}
             #f{{float:left;width:20px;height:50px;{more}}}"
        )
    };
    let clip = |css: &str, html: &str| {
        let (doc, tree) = run(css, &format!("<div id=t>{html}</div>"));
        let float = doc.element_by_id(doc.root(), "f");
        let mut found = Vec::new();
        clips_around(tree.root.as_ref().unwrap(), 0.0, float, &mut found);
        (boxes(css, &format!("<div id=t>{html}</div>"), "t")[0][3], found)
    };
    let float = "<div id=f></div>";
    let lines = format!("{float}a<br>b<br>c");
    // The box is as high as its lines, and its padding is free of the float.
    assert_eq!(clip(&css(""), &lines), (28.0, vec![24.0]));
    assert_eq!(boxes(&css(""), &format!("<div id=t>{lines}</div>"), "f"), [[4.0, 4.0, 20.0, 50.0]]);
    assert_eq!(clip(&css(""), &format!("<div>{lines}</div>")), (28.0, vec![24.0]));
    // The same if all lines show.
    assert_eq!(clip(&css(""), &format!("{float}a")), (18.0, vec![14.0]));
    // It can move out of the box, but not further down.
    assert_eq!(clip(&css("position:relative;top:9px"), &lines), (28.0, vec![24.0]));
    // Floats that fit stay alone, also in a box with more room.
    assert_eq!(clip(&css("height:15px"), &lines), (28.0, vec![]));
    assert_eq!(clip(&(css("") + "#t{height:60px}"), &lines), (68.0, vec![]));
    // Those of other formatting contexts belong to them.
    assert_eq!(clip(&css(""), &format!("<div style=display:flow-root>{float}</div>a")), (68.0, vec![]));
}

#[test]
fn positioned_boxes_in_hidden_content_go_by_their_containing_block() {
    let css = "body{margin:0;font:10px/10px a} p{margin:0} #t{line-clamp:2;position:relative;padding:4px}
               #a{position:absolute;left:0;top:0;width:9px;height:9px} i{position:relative}";
    let place = |html: &str| boxes(css, &format!("<div id=t>{html}</div>"), "a");
    let aside = "<b id=a></b>";
    let shown = [[0.0, 0.0, 9.0, 9.0]];
    // In a line, a block, a float and an atomic box that are hidden.
    assert_eq!(place(&format!("a<br>b<br>{aside}c")), shown);
    assert_eq!(place(&format!("a<br>b<br><u>{aside}c</u>")), shown);
    assert_eq!(place(&format!("<p>a<br>b</p><p>c<u>{aside}</u></p>")), shown);
    assert_eq!(place(&format!("a<br>b<br><u style=float:left>{aside}</u>c")), shown);
    assert_eq!(place(&format!("a<br>b<br><u style=display:inline-block>{aside}</u>c")), shown);
    // It is hidden along with what it is placed relative to.
    assert!(place(&format!("a<br>b<br><i>{aside}c</i>")).is_empty());
    assert!(place(&format!("<p>a<br>b</p><p style=position:relative>c{aside}</p>")).is_empty());
    let float = format!("a<br>b<br><i style=float:left>{aside}</i>c");
    assert!(place(&float).is_empty());
    // Unless it is relative to the window.
    let fixed = format!("a<br>b<br><i>{}c</i>", aside.replace("id=a", "id=a style=position:fixed"));
    assert_eq!(place(&fixed), shown);
    // An inline box that shows in part still counts.
    assert_eq!(place(&format!("a<br><i>b<br>{aside}c</i>")), [[4.0, 14.0, 9.0, 9.0]]);
}

#[test]
fn empty_blocks_after_the_last_line_that_fits_show() {
    let css = "body{margin:0;font:10px/10px a} p{margin:0} #t{line-clamp:auto;max-height:25px}
               #a{position:absolute;width:9px;height:9px} i{display:block;position:relative}";
    let count = |html: &str| texts(css, &format!("<div id=t>{html}</div>")).len();
    // There is an ellipsis only right after a line.
    assert_eq!(count("a<br>b<br>c"), 3);
    assert_eq!(count("<p>a<br>b</p><p>c</p>"), 3);
    assert_eq!(count("<p>a<br>b</p><p></p><p>c</p>"), 2);
    let html = "<div id=t><p>a<br>b</p><i><b id=a></b></i><p>c</p></div>";
    assert_eq!(boxes(css, html, "a"), [[0.0, 20.0, 9.0, 9.0]]);
}

/// Where the boxes around an element cut it off at the bottom.
fn clips_around(fragment: &Fragment, y: f32, node: Option<NodeId>, found: &mut Vec<f32>) -> bool {
    if fragment.node == node {
        return true;
    }
    let y = y + fragment.rect.y;
    let is_around = fragment.children.iter().any(|child| clips_around(child, y, node, found));
    if is_around {
        let end = |clip: spook_layout::Clip| y - fragment.rect.y + clip.rect.y + clip.rect.height;
        found.extend(fragment.clip().map(end));
    }
    is_around
}

#[test]
fn clamped_boxes_in_each_other_are_not_exponential() {
    let html = "<div>".repeat(40) + "a<br>b<br>c<br>d" + &"</div>".repeat(40);
    let css = "div{line-clamp:auto;max-height:50px;font:10px/10px a}";
    assert_eq!(boxes(css, &format!("<section id=t>{html}</section>"), "t").len(), 1);
}

#[test]
fn collapsed_select_uses_the_label_or_visible_option_text() {
    let mut doc = spook_html::parse("<select id=s><option id=q label=''>North</select>");
    let select = doc.element_by_id(doc.root(), "s").unwrap();
    let option = doc.element_by_id(doc.root(), "q").unwrap();
    let image = doc.create_element("img", vec![]);
    let ignored = doc.create_text("marker");
    doc.append(image, ignored);
    doc.append(option, image);
    let after = doc.create_text(" Road");
    doc.append(option, after);
    assert_eq!(spook_layout::control_text(&doc, select).unwrap().text, "North Road");
}

#[test]
fn controls_with_one_line_center_their_text() {
    let css =
        "*{margin:0;font:10px/10px a} input,select,textarea{display:block;border:0;padding:0;height:30px}";
    let top = |body: &str| texts(css, body)[0][1];
    assert_eq!(top("<input value=a>"), 10.0);
    assert_eq!(top("<input type=password placeholder=a>"), 10.0);
    assert_eq!(top("<select><option>a</select>"), 10.0);
    assert_eq!(top("<textarea>a</textarea>"), 0.0);
}

#[test]
fn selects_can_be_lower_than_their_text() {
    let css =
        "body{margin:0} select{display:block;box-sizing:content-box;border:0;padding:0;font:20px/50px a}";
    let height =
        |more: &str| boxes(&format!("{css}select{{{more}}}"), "<select id=t><option>a</select>", "t")[0][3];
    assert_eq!(height("height:20px"), 20.0);
    // The native look has lines of its own.
    assert_eq!(height(""), 20.0);
    assert_eq!(height("appearance:none"), 50.0);
}

#[test]
fn fieldsets_and_buttons_are_never_tables_or_list_items() {
    let css = "body{margin:0} fieldset,button{margin:0;border:0;padding:0;min-height:0;font:20px/20px a}";
    let width = |name: &str, display: &str| {
        let body = format!("<{name} id=a style='display:{display}'>abc</{name}>");
        let found = boxes(css, &body, "a");
        assert_eq!(found.len(), 1, "{name} {display}");
        found[0][2]
    };
    for display in ["block", "table", "table-row", "table-cell", "table-column", "list-item", "flow-root"] {
        assert_eq!(width("fieldset", display), 200.0, "{display}");
        // Buttons are only as wide as what is in them.
        assert_eq!(width("button", display), 30.0, "{display}");
    }
    for display in ["inline", "inline-block", "inline-table", "inline-flex", "inline-grid"] {
        assert_eq!(width("fieldset", display), 30.0, "{display}");
        assert_eq!(width("button", display), 30.0, "{display}");
    }
    assert_eq!(width("fieldset", "flex"), 200.0);
    assert_eq!(width("button", "flex"), 30.0);
    // Margins stay inside of a fieldset.
    let body = "<fieldset id=a><p style='margin:10px 0'>x</fieldset>";
    assert_eq!(boxes(css, body, "a"), [[0.0, 0.0, 200.0, 40.0]]);
}

#[test]
fn buttons_stretch_between_insets() {
    let css = "body{margin:0} div{position:relative;height:100px}
        button,input{position:absolute;inset:3px;margin:0;box-sizing:border-box;width:auto;height:auto}";
    for button in ["<button id=a>x</button>", "<input id=a type=button value=x>", "<input id=a type=reset>"] {
        let body = format!("<div>{button}</div>");
        assert_eq!(boxes(css, &body, "a"), [[3.0, 3.0, 194.0, 94.0]], "{button}");
    }
    // With one of them, they are as wide as their text.
    let css = "body{margin:0} button{position:absolute;left:3px;border:0;padding:0;font:20px/20px a}";
    assert_eq!(boxes(css, "<button id=a>abc</button>", "a")[0][2], 30.0);
}

/// A fieldset and what is in it, without the default margins and padding.
const FIELDSET: &str = "body{margin:0;font:20px/20px a} fieldset{margin:0;padding:0;border:10px solid}
    legend{padding:0} c{display:block;height:10px}";

#[test]
fn legends_are_centered_over_the_border_of_their_fieldset() {
    let place = |body: &str, id: &str| boxes(FIELDSET, body, id)[0];
    let tall = "<fieldset id=f><legend id=l>abc</legend><c id=c></c></fieldset>";
    assert_eq!(place(tall, "l"), [10.0, 0.0, 30.0, 20.0]);
    assert_eq!(place(tall, "c"), [10.0, 20.0, 180.0, 10.0]);
    assert_eq!(place(tall, "f"), [0.0, 0.0, 200.0, 40.0]);
    // The border keeps its size, and starts further down.
    let (_, tree) = run(FIELDSET, tall);
    let mut borders = Vec::new();
    whole_boxes(tree.root.as_ref().unwrap(), &mut borders);
    assert_eq!(borders, [([0.0, -5.0], 35.0, 10.0)]);
    // A smaller one is in the middle of the border.
    let small = "<fieldset id=f><legend id=l style='height:4px'></legend><c id=c></c></fieldset>";
    assert_eq!(place(small, "l")[1], 3.0);
    assert_eq!(place(small, "c")[1], 10.0);
    // Margins move it down, and what is below.
    let far = "<fieldset id=f><legend id=l style='margin:5px 0 7px 9px'>a</legend><c id=c></c></fieldset>";
    assert_eq!(place(far, "l"), [19.0, 5.0, 10.0, 20.0]);
    assert_eq!(place(far, "c")[1], 32.0);
}

/// Where the boxes with the borders start, how high they are, and their upper border.
fn whole_boxes(fragment: &Fragment, out: &mut Vec<([f32; 2], f32, f32)>) {
    if let Some(cut) = &fragment.cut {
        out.push((cut.at, cut.whole.rect.height, cut.whole.border.top));
    }
    fragment.children.iter().for_each(|child| whole_boxes(child, out));
}

#[test]
fn legends_go_where_their_margins_and_alignment_say() {
    let left = |fieldset: &str, legend: &str| {
        let body = format!("<fieldset {fieldset}><legend id=l {legend}>abc</legend></fieldset>");
        boxes(FIELDSET, &body, "l")[0][0]
    };
    // There are 180 pixels for one that is 30 wide.
    assert_eq!(left("", ""), 10.0);
    assert_eq!(left("", "align=center"), 85.0);
    assert_eq!(left("", "align=right"), 160.0);
    assert_eq!(left("dir=rtl", ""), 160.0);
    assert_eq!(left("dir=rtl", "align=left"), 10.0);
    assert_eq!(left("", "style='margin:0 auto'"), 85.0);
    assert_eq!(left("", "style='margin:0 5px 0 auto'"), 155.0);
    assert_eq!(left("style='padding:0 20px'", ""), 30.0);
    // How text is aligned is not about it, nor what a flex container does.
    assert_eq!(left("style='text-align:-webkit-center'", ""), 10.0);
    assert_eq!(left("style='display:flex;justify-content:center'", ""), 10.0);
}

#[test]
fn only_the_first_legend_in_the_flow_is_over_the_border() {
    let top = |body: &str| boxes(FIELDSET, &format!("<fieldset>{body}</fieldset>"), "l")[0][1];
    assert_eq!(top("x<legend id=l>a</legend>"), 0.0);
    assert_eq!(top("<legend>a</legend><legend id=l>b</legend>"), 20.0);
    assert_eq!(top("<legend style='float:left'>a</legend><legend id=l>b</legend>"), 0.0);
    assert_eq!(top("<legend style='position:absolute'>a</legend><legend id=l>b</legend>"), 0.0);
    assert_eq!(top("<legend style='display:none'>a</legend><legend id=l>b</legend>"), 0.0);
    assert_eq!(top("<i style='display:contents'><legend id=l>a</legend></i>"), 0.0);
    assert_eq!(top("<div><legend id=l>a</legend></div>"), 10.0);
    // Items do not float, but still are not over the border if they should.
    for display in ["flex", "grid"] {
        let css = format!("{FIELDSET} fieldset{{display:{display}}}");
        let body = "<fieldset><legend id=k style='float:left'>a</legend><legend id=l>b</legend></fieldset>";
        assert_eq!(boxes(&css, body, "l")[0][1], 0.0, "{display}");
        assert_eq!(boxes(&css, body, "k")[0][1], 20.0, "{display}");
    }
    for display in ["inline", "table", "flex", "table-cell", "list-item"] {
        let body = format!("<legend id=l style='display:{display}'>abc</legend>");
        let found = boxes(FIELDSET, &format!("<fieldset>{body}</fieldset>"), "l");
        assert_eq!(found[0], [10.0, 0.0, 30.0, 20.0], "{display}");
    }
}

#[test]
fn legends_take_their_room_from_the_height_of_the_fieldset() {
    let height = |own: &str| {
        let body = format!(
            "<fieldset id=f style='{own}'><legend id=l style='height:80%'></legend>
            <div id=c style='height:100%'></div></fieldset>"
        );
        ["f", "l", "c"].map(|id| boxes(FIELDSET, &body, id)[0][3])
    };
    // The legend is 70 pixels higher than the border.
    assert_eq!(height("height:100px"), [120.0, 80.0, 30.0]);
    assert_eq!(height("height:120px;box-sizing:border-box"), [120.0, 80.0, 30.0]);
    let least = "<fieldset id=f style='height:5px'><legend style='height:50px'></legend></fieldset>";
    assert_eq!(boxes(FIELDSET, least, "f")[0][3], 60.0);
    let most = "<fieldset id=f style='max-height:60px'><legend style='height:50px'></legend>
        <c style='height:90px'></c></fieldset>";
    assert_eq!(boxes(FIELDSET, most, "f")[0][3], 80.0);
}

#[test]
fn legends_stay_where_they_are_in_contained_fieldsets() {
    let place = |own: &str| {
        let body = format!("<fieldset id=f style='{own}'><legend id=l>a</legend><c id=c></c></fieldset>");
        ["f", "l", "c"].map(|id| boxes(FIELDSET, &body, id)[0]).map(|[_, y, _, height]| [y, height])
    };
    // The legend is 10 pixels higher than the border.
    assert_eq!(place(""), [[0.0, 40.0], [0.0, 20.0], [20.0, 10.0]]);
    assert_eq!(place("contain:size"), [[0.0, 20.0], [0.0, 20.0], [20.0, 10.0]]);
    assert_eq!(place("contain:size;height:4px"), [[0.0, 24.0], [0.0, 20.0], [20.0, 10.0]]);
    // With enough room, nothing is different.
    assert_eq!(place("contain:size;height:30px"), place("height:30px"));
    assert_eq!(place("contain:size;min-height:30px"), place("min-height:30px"));
}

#[test]
fn fieldsets_are_as_wide_as_their_legend() {
    let width = |own: &str, body: &str| {
        boxes(FIELDSET, &format!("<fieldset id=f style='{own}'>{body}</fieldset>"), "f")[0][2]
    };
    assert_eq!(width("float:left", "<legend>abcd efgh</legend>x"), 110.0);
    assert_eq!(width("width:min-content", "<legend>abcd efgh</legend>x"), 60.0);
    assert_eq!(width("float:left", "<legend>x</legend>abcd efgh"), 110.0);
}

#[test]
fn legends_are_beside_the_first_lines_of_vertical_text() {
    let css = format!(
        "{FIELDSET} div{{writing-mode:vertical-rl;width:200px;height:100px}} c{{width:10px;height:auto}}"
    );
    let body = "<div><fieldset id=f><legend id=l>abc</legend><c id=c></c></fieldset></div>";
    let [fieldset, legend, content] = ["f", "l", "c"].map(|id| boxes(&css, body, id)[0]);
    assert_eq!(fieldset, [160.0, 0.0, 40.0, 100.0]);
    assert_eq!(legend, [180.0, 10.0, 20.0, 30.0]);
    assert_eq!(content, [170.0, 10.0, 10.0, 80.0]);
}

#[test]
fn legends_stay_in_the_first_column() {
    let css = format!("{FIELDSET} #m{{columns:2;column-gap:0;column-fill:auto;height:50px}}");
    let body = "<div id=m><fieldset id=f><legend id=l>abc</legend><c></c><c></c><c id=c></c><c></c>
        <c id=d></c></fieldset></div>";
    assert_eq!(boxes(&css, body, "l"), [[10.0, 0.0, 30.0, 20.0]]);
    assert_eq!(boxes(&css, body, "c"), [[10.0, 40.0, 80.0, 10.0]]);
    assert_eq!(boxes(&css, body, "d"), [[110.0, 10.0, 80.0, 10.0]]);
    // One that is too high goes on in the next.
    let tall = "<div id=m><fieldset style='border:0'><legend id=l style='height:80px'>abc</legend>
        <c id=c></c></fieldset></div>";
    assert_eq!(boxes(&css, tall, "l"), [[0.0, 0.0, 30.0, 50.0], [100.0, 0.0, 30.0, 30.0]]);
    assert_eq!(boxes(&css, tall, "c"), [[100.0, 30.0, 100.0, 10.0]]);
    // It is still there if nothing is cut.
    let whole = "<div id=m><fieldset><legend id=l>abc</legend><c id=c></c></fieldset></div>";
    assert_eq!(boxes(&css, whole, "c"), [[10.0, 20.0, 80.0, 10.0]]);
    let (_, tree) = run(&css, whole);
    let mut borders = Vec::new();
    whole_boxes(tree.root.as_ref().unwrap(), &mut borders);
    assert_eq!(borders, [([0.0, -5.0], 35.0, 10.0)]);
}

#[test]
fn boxes_in_a_legend_are_positioned_in_the_whole_fieldset() {
    let css = format!("{FIELDSET} fieldset{{position:relative}} i{{position:absolute;inset:0}}");
    let body = "<fieldset style='height:50px'><legend style='height:40px'>a<i id=l></i></legend><i id=c></i>";
    // The border is 15 pixels down, and the legend takes 30 from the content.
    assert_eq!(boxes(&css, body, "l"), [[10.0, 10.0, 180.0, 50.0]]);
    assert_eq!(boxes(&css, body, "c"), [[10.0, 40.0, 180.0, 20.0]]);
}

#[test]
fn buttons_that_scroll_line_up_with_their_text() {
    let css = "body{margin:0} button{border:0;padding:0;height:60px;font:20px/20px a}";
    let top = |own: &str| {
        let all = texts(css, &format!("<div>x<button style='{own}'>y</button></div>"));
        all.into_iter().find(|text| text[0] == 0.0).unwrap()[1]
    };
    assert_eq!(top(""), 20.0);
    assert_eq!(top("overflow:auto"), 20.0);
    assert_eq!(top("overflow:hidden"), 20.0);
}

#[test]
fn baselines_do_not_come_from_what_a_text_area_does_not_show() {
    let css = "textarea{border:0;padding:0;width:50px;height:40px;min-height:0;font:20px/20px a} b{display:inline-block}";
    let top = |body: &str| {
        let all = texts(css, &format!("<div>x{body}</div>"));
        all.into_iter().find(|text| text[0] == 0.0).unwrap()[1]
    };
    let area = |own: &str| format!("<textarea style='{own}'>a\nb\nc\nd\ne</textarea>");
    let bottom = top(&area("overflow:scroll"));
    assert_eq!(bottom, 25.0);
    assert_eq!(top(&area("")), bottom);
    assert_eq!(top(&format!("<b>{}</b>", area("display:block"))), bottom);
    assert_eq!(top(&format!("<b>{}</b>", area("display:block;overflow:scroll"))), bottom);
}

#[test]
fn baselines_do_not_come_from_outside_of_what_scrolls() {
    let css = "b{display:inline-block} b div{height:10px}";
    let top = |own: &str| {
        let all = texts(css, &format!("<div>x<b><p>a</p><div style='{own}'>b</div></b></div>"));
        all.into_iter().find(|text| text[0] == 0.0).unwrap()[1]
    };
    // The baseline of the last line is 15 pixels into a box that is only 10 high.
    assert_eq!(top(""), 20.0);
    assert_eq!(top("overflow:hidden"), 15.0);
}

#[test]
fn field_sizing_follows_the_value_instead_of_columns_and_rows() {
    let css = "input,textarea{field-sizing:content;font:10px/10px a;border:0;padding:0}";
    let size = |html| boxes(css, html, "a")[0];
    assert!(size("<input id=a size=30 value=x>")[2] < size("<input id=a size=1 value=xxxxx>")[2]);
    let line = size("<textarea id=a rows=7>x</textarea>")[3];
    assert_eq!(line, size("<textarea id=a rows=1>x</textarea>")[3]);
    assert!(size("<textarea id=a rows=1>x\ny</textarea>")[3] > line);
    assert_eq!(size("<textarea id=a style='height:42px'>x</textarea>")[3], 42.0);
}

#[test]
fn placeholders_break_lines_only_where_there_are_some() {
    let css = "input,textarea{field-sizing:content;font:10px a;border:0;padding:0}
        .large::placeholder{font-size:20px} .apart::placeholder{line-height:90px}";
    let size = |html: &str| boxes(css, html, "a")[0];
    let line = size("<input id=a placeholder=xxyy>");
    for between in ["\n", "&#13;", "&#13;&#10;"] {
        assert_eq!(size(&format!("<input id=a placeholder='xx{between}yy'>")), line, "{between}");
        let lines = size(&format!("<textarea id=a placeholder='xx{between}yy'></textarea>"));
        assert_eq!(lines, size("<textarea id=a placeholder='xx\nyy'></textarea>"), "{between}");
        assert!(lines[3] > line[3], "{between}");
    }
    // What has none is as high as its own text.
    let plain = size("<input id=a>")[3];
    assert_eq!(size("<input id=a class=large>")[3], plain);
    assert!(size("<input id=a class=large placeholder=x>")[3] > plain);
    assert!(size("<textarea id=a class=large placeholder=x></textarea>")[3] > plain);
    assert_eq!(size("<input id=a class=apart placeholder=x>")[3], plain);
}

#[test]
fn text_controls_stretch_as_items() {
    let css = "body{margin:0} input{border:0;padding:0;font:20px sans-serif}";
    let width = |parent: &str, own: &str| {
        let body = format!("<div style='{parent}'><input id=a size=5 style='{own}'></div>");
        boxes(css, &body, "a")[0][2]
    };
    let natural = width("", "");
    assert_eq!(width("", "display:block"), natural);
    assert_eq!(width("display:flex", ""), natural);
    assert!(width("display:flex;flex-direction:column", "") > natural);
    assert!(width("display:grid", "") > natural);
}

#[test]
fn text_emphasis_uses_available_leading_and_only_expands_marked_lines() {
    let css = "p{text-emphasis:dot}";
    let height = |css, html| boxes(css, html, "t")[0][3];
    assert_eq!(height(css, "<p id=t>字"), 30.0);
    assert_eq!(texts(css, "<p lang=ja>字")[0], [0.0, 10.0, 10.0, 20.0]);
    assert_eq!(texts(css, "<p lang=zh-Hans>字")[0], [0.0, 0.0, 10.0, 20.0]);
    assert_eq!(height(css, "<p id=t>字<br>。"), 50.0);
    assert_eq!(height(css, "<p id=t><span style='text-emphasis:none'>字</span>"), 20.0);
    assert_eq!(height("p{text-emphasis:''}", "<p id=t>字"), 20.0);
    assert_eq!(height("p{text-emphasis:circle;line-height:2}", "<p id=t>字"), 40.0);
    let both = "p{text-emphasis:circle} span{text-emphasis-position:under}";
    assert_eq!(height(both, "<p id=t>漢<span>字</span>"), 40.0);
}

#[test]
fn notes_go_over_and_under_their_bases() {
    let html = "<p id=t><ruby>ab<rt id=r>cdef</rt></ruby>";
    assert_eq!(boxes("", html, "t")[0][3], 30.0);
    assert_eq!(boxes("", html, "r"), [[0.0, 0.0, 20.0, 10.0]]);
    assert_eq!(texts("", html)[0], [0.0, 10.0, 20.0, 20.0]);
    let under = "ruby{ruby-position:under}";
    assert_eq!(boxes(under, html, "t")[0][3], 30.0);
    assert_eq!(boxes(under, html, "r"), [[0.0, 20.0, 20.0, 10.0]]);
    assert_eq!(boxes("rt{margin-bottom:5px}", html, "t")[0][3], 35.0);
    assert_eq!(boxes("rt{margin-bottom:5px}", html, "r"), [[0.0, 0.0, 20.0, 10.0]]);
    // There is room for one between lines that are far apart.
    assert_eq!(boxes("p{line-height:2}", html, "t")[0][3], 40.0);
    assert_eq!(boxes("p{line-height:2}", html, "r"), [[0.0, 0.0, 20.0, 10.0]]);
    // The second level is on the other side.
    let html = "<p id=t><ruby>ab<rt>cdef</rt><rtc><rt id=r>gh</rt></rtc></ruby>";
    assert_eq!(boxes("", html, "t")[0][3], 40.0);
    assert_eq!(boxes("", html, "r"), [[0.0, 30.0, 20.0, 10.0]]);
    assert_eq!(boxes("p{ruby-position:over}", html, "r"), [[0.0, 0.0, 20.0, 10.0]]);
}

#[test]
fn notes_are_paired_with_their_bases() {
    let html = "<p><ruby><rb id=a>ab</rb><rb id=b>cd</rb><rt id=c>x</rt><rt id=d>yyyyyy</rt></ruby>";
    assert_eq!(boxes("", html, "a"), [[0.0, 10.0, 20.0, 20.0]]);
    assert_eq!(boxes("", html, "b"), [[20.0, 10.0, 30.0, 20.0]]);
    assert_eq!(boxes("", html, "c"), [[0.0, 0.0, 20.0, 10.0]]);
    assert_eq!(boxes("", html, "d"), [[20.0, 0.0, 30.0, 10.0]]);
    // One for both is as wide as them.
    let html = "<p><ruby><rb>ab</rb><rb>cd</rb><rtc id=c>x</rtc></ruby>";
    assert_eq!(boxes("", html, "c"), [[0.0, 0.0, 40.0, 10.0]]);
    // More notes than bases get empty ones.
    let html = "<p><ruby>ab<rt>x</rt><rt id=d>yy</rt></ruby>";
    assert_eq!(boxes("", html, "d"), [[20.0, 0.0, 10.0, 10.0]]);
}

#[test]
fn parts_of_ruby_have_no_containment_and_no_transform() {
    let html = "<p id=t><ruby>ab<rt id=r>cdef<i id=i>g</i></rt></ruby>";
    let plain = "p{position:relative} #i{position:absolute;left:3px;top:4px}";
    let show = |css: &str| {
        let css = format!("{plain} rt{{{css}}}");
        ["t", "r", "i"].map(|id| boxes(&css, html, id))
    };
    assert_eq!(show("")[2][0][..2], [3.0, 4.0]);
    for css in ["contain:size", "contain:strict", "container-type:size", "transform:scale(1)", "rotate:9deg"]
    {
        assert_eq!(show(css), show(""), "{css}");
    }
}

#[test]
fn notes_go_where_what_holds_them_says() {
    let y = |css: &str, note: &str| boxes(css, &format!("<p><ruby>ab{note}</ruby>"), "r")[0][1];
    let note = "<rt id=r>x</rt>";
    assert_eq!(y("rt{ruby-position:under}", note), 0.0);
    assert_eq!(y("ruby{ruby-position:under} rt{ruby-position:over}", note), 20.0);
    let held = "<rtc><rt id=r>x</rt></rtc>";
    assert_eq!(y("rtc{ruby-position:under} rt{ruby-position:over}", held), 20.0);
    assert_eq!(y("ruby{ruby-position:under} rtc{ruby-position:over} rt{ruby-position:under}", held), 0.0);
}

#[test]
fn empty_containers_of_notes_are_a_level() {
    let y = |empty: &str| boxes("", &format!("<p><ruby>ab{empty}<rt id=r>x</rt></ruby>"), "r")[0][1];
    assert_eq!(y(""), 0.0);
    assert_eq!(y("<rtc></rtc>"), 20.0);
    assert_eq!(y("<rtc> <i style=position:absolute>a</i></rtc>"), 20.0);
    // They alone change nothing.
    assert_eq!(boxes("", "<p id=t><ruby>ab<rtc></rtc></ruby>", "t")[0][3], 20.0);
}

#[test]
fn spaces_between_notes_go_with_those_between_bases() {
    let b = |html: &str| boxes("", &format!("<p><ruby>{html}</ruby>"), "b")[0][0];
    let bases = "<rb>a</rb><rb id=b>b</rb>";
    assert_eq!(b(&format!("{bases}<rt>x</rt><rt>y</rt>")), 10.0);
    // Only what is in a container of its own is half as large as the bases.
    assert_eq!(b(&format!("{bases}<rt>x</rt> <rt>y</rt>")), 20.0);
    assert_eq!(b(&format!("{bases}<rtc><rt>x</rt>\n  <rt>y</rt></rtc>")), 15.0);
    for notes in ["<rt>x</rt><rt>y</rt>", "<rt>x</rt> <rt>y</rt>", "<rt>x</rt>"] {
        assert_eq!(b(&format!("<rb>a</rb> <rb id=b>b</rb> {notes}")), 20.0, "{notes}");
    }
    assert_eq!(b("<rb>a</rb><rb> </rb><rb id=b>b</rb><rt>x</rt><rt></rt><rt>y</rt>"), 20.0);
}

#[test]
fn tabs_in_ruby_count_from_the_start_of_the_line() {
    let css = "p{white-space:pre;tab-size:100px} #t{width:max-content}";
    let last = |html: &str| *texts(css, html).iter().filter(|text| text[3] > 10.0).last().unwrap();
    assert_eq!(last("<p>a<ruby>\tb<rt>c</rt></ruby>")[0], 100.0);
    assert_eq!(last("<p>a<ruby>b<ruby>\tc<rt>d</rt></ruby><rt>e</rt></ruby>")[0], 100.0);
    assert_eq!(last("<p>a<ruby>b<ruby>\tc<rt>d</rt></ruby>\te<rt>f</rt></ruby>")[0], 200.0);
    assert_eq!(boxes(css, "<p id=t>a<ruby>\tb<rt>c</rt></ruby>", "t")[0][2], 110.0);
}

#[test]
fn ruby_does_not_cover_what_its_notes_hang_over() {
    // The notes reach five pixels over the text on each side.
    let html = "<p>aa<ruby id=r>b<rt id=n>xxxx</rt></ruby>cc";
    assert_eq!(boxes("", html, "n"), [[15.0, 0.0, 20.0, 10.0]]);
    assert_eq!(boxes("", html, "r")[0][0], 20.0);
    assert_eq!(boxes("", "<p><ruby id=r>b<rt>xxxx</rt></ruby>cc", "r")[0][0], 0.0);
}

#[test]
fn notes_among_bases_are_over_nothing() {
    let html = "<p><ruby><rbc>ab<rt id=r>xx</rt>cd</rbc></ruby>";
    assert_eq!(boxes("p{ruby-overhang:none}", html, "r"), [[20.0, 0.0, 10.0, 10.0]]);
    let last = *texts("p{ruby-overhang:none}", html).last().unwrap();
    assert_eq!(last, [30.0, 10.0, 20.0, 20.0]);
}

#[test]
fn floats_in_ruby_go_to_the_side_of_the_line() {
    let css = "i{width:30px;height:5px}";
    for (side, at, text) in [("left", 0.0, 30.0), ("right", 170.0, 0.0)] {
        let float = format!("<i id=f style=float:{side}></i>");
        for html in [
            format!("<p><ruby>{float}ab<rt>x</rt></ruby>"),
            format!("<p><ruby>ab<rt>x{float}</rt></ruby>"),
            format!("<p><ruby><rb>a</rb><rb>b</rb><rtc>x{float}</rtc></ruby>"),
        ] {
            assert_eq!(boxes(css, &html, "f"), [[at, 0.0, 30.0, 5.0]], "{html}");
            assert_eq!(texts(css, &html).iter().map(|t| t[0]).fold(200.0, f32::min), text, "{html}");
        }
    }
}

#[test]
fn positioned_containers_of_bases_hold_absolute_boxes() {
    let html = "<p>ab<ruby><rbc><rb><i id=i>x</i>cd</rb></rbc></ruby>";
    let css = "i{position:absolute;left:1px;top:2px}";
    assert_eq!(boxes(css, html, "i")[0][..2], [1.0, 2.0]);
    assert_eq!(boxes(&format!("{css} rbc{{position:relative}}"), html, "i")[0][..2], [21.0, 2.0]);
}

#[test]
fn ruby_align_distributes_the_space_that_is_left() {
    let x = |css: &str, note: &str| {
        let html = format!("<p><ruby>\u{3042}\u{3042}\u{3042}\u{3042}<rt>{note}</rt></ruby>");
        // Each letter is a text, and the first above the others starts the note.
        let all = texts(css, &html);
        all.into_iter().min_by(|a, b| a[1].total_cmp(&b[1])).unwrap()[0]
    };
    assert_eq!(x("", "x"), 17.5);
    assert_eq!(x("p{ruby-align:start}", "x"), 0.0);
    assert_eq!(x("", "\u{3044}\u{3044}"), 7.5);
    assert_eq!(x("p{ruby-align:space-between}", "\u{3044}\u{3044}"), 0.0);
    assert_eq!(x("p{ruby-align:center}", "\u{3044}\u{3044}"), 15.0);
}

#[test]
fn marks_of_emphasis_go_beyond_notes() {
    let show = |css: &str, note: &str| {
        let css = format!("p{{text-emphasis:dot;{css}}}");
        let html = format!("<p id=t lang=ja><ruby>字{note}</ruby>");
        let (_, tree) = run(&css, &html);
        let mark = std::cell::Cell::new(None);
        let look = |f: &Fragment| {
            if let FragmentContent::Text { lines: Some(lines), .. } = &f.content
                && let Some(own) = &lines.emphasis
            {
                assert!(mark.replace(Some(own.y)).is_none());
            }
            false
        };
        collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &look, &mut Vec::new());
        let top = |id| boxes(&css, &html, id).first().map(|area| area[1]);
        (boxes(&css, &html, "t")[0][3], top("n"), texts(&css, &html)[0][1], mark.get().unwrap())
    };
    let note = "<rt id=n>x</rt>";
    // Mark, note and letter, from the top.
    let (.., above) = show("", "");
    assert_eq!(show("", note), (40.0, Some(10.0), 20.0, above - 10.0));
    let (.., below) = show("text-emphasis-position:under", "");
    let both = "text-emphasis-position:under;ruby-position:under";
    assert_eq!(show(both, note), (40.0, Some(20.0), 0.0, below + 10.0));
    // On the other side nothing is in between.
    assert_eq!(show("text-emphasis-position:under", note), (40.0, Some(0.0), 10.0, below));
    // The space between lines is enough for some of it.
    assert_eq!(show("line-height:3", note).0, 60.0);
}

#[test]
fn notes_hang_over_the_letters_next_to_them() {
    // The note is 30 pixels wide and its base 10, and half of its letters are 5.
    let html = "<p id=t>x<ruby>a<rt id=n>cdefgh</rt></ruby>y";
    let last = |css: &str, html: &str| *texts(css, html).last().unwrap();
    assert_eq!(boxes("", html, "n"), [[5.0, 0.0, 30.0, 10.0]]);
    assert_eq!(last("", html), [30.0, 10.0, 10.0, 20.0]);
    assert_eq!(boxes("p{float:left}", html, "t")[0][2], 40.0);
    // Not if they may not, if there is no space around the base, or if
    // something is in between.
    for css in [
        "p{ruby-overhang:none}",
        "p{text-emphasis:dot}rt{text-emphasis:none}",
        "ruby{ruby-align:start}",
        "ruby{margin:0 .001px}",
    ] {
        assert_eq!(boxes(css, html, "n")[0][0].round(), 10.0, "{css}");
        assert_eq!(last(css, html)[0].round(), 40.0, "{css}");
    }
    // There is nothing to hang over where a line starts or ends.
    let html = "<p>\u{3042}<ruby>\u{3042}<rt id=n>cdefgh</rt></ruby>\u{3042}";
    assert_eq!(last("p{width:40px}", html)[..2], [30.0, 10.0]);
    assert_eq!(last("p{width:36px}", html)[0], 0.0);
    assert_eq!(boxes("p{width:36px;text-align:right}", html, "n")[0][0], 6.0);
    assert_eq!(boxes("p{width:30px}", html, "n")[0][0], 0.0);
}

#[test]
fn lines_break_around_ruby_like_around_its_text() {
    let html = "<p>ab <ruby>cd<rt>x</rt></ruby>ef";
    assert_eq!(texts("p{width:50px}", html).last(), Some(&[20.0, 30.0, 20.0, 20.0]));
    let html = "<p>\u{3042}\u{3042}\u{3042} <ruby>\u{3042}<rt>x</rt></ruby>\u{3042}";
    assert_eq!(texts("p{width:50px}", html).last(), Some(&[0.0, 30.0, 10.0, 20.0]));
}

#[test]
fn text_emphasis_vertical_sides_are_physical() {
    for more in ["over", "under", "over;text-orientation:sideways", "under;text-orientation:sideways"] {
        let x = |mode, side| {
            let css = format!(
                "#v{{writing-mode:{mode};width:100px;height:60px;text-emphasis:open;\
                 text-emphasis-position:{side} {more}}}"
            );
            texts(&css, "<div id=v>文</div>")[0][0]
        };
        assert_eq!(x("vertical-rl", "right"), 70.0, "{more}");
        assert_eq!(x("vertical-rl", "left"), 80.0, "{more}");
        assert_eq!(x("vertical-lr", "right"), 0.0, "{more}");
        assert_eq!(x("vertical-lr", "left"), 10.0, "{more}");
    }
}

#[test]
fn vertical_blocks_follow_each_other_across() {
    let body = "<div id=v><p id=a>ab</p><p id=b>c</p></div>";
    let css = |mode: &str| format!("#v{{writing-mode:{mode};width:100px;height:60px}} p{{margin:0}}");
    assert_eq!(boxes(&css("vertical-rl"), body, "a"), [[80.0, 0.0, 20.0, 60.0]]);
    assert_eq!(boxes(&css("vertical-rl"), body, "b"), [[60.0, 0.0, 20.0, 60.0]]);
    assert_eq!(boxes(&css("vertical-lr"), body, "b"), [[20.0, 0.0, 20.0, 60.0]]);
    // Lines go down, or up.
    assert_eq!(texts(&css("sideways-rl"), body)[0], [80.0, 0.0, 20.0, 20.0]);
    assert_eq!(texts(&css("sideways-lr"), body)[0], [0.0, 40.0, 20.0, 20.0]);
}

#[test]
fn only_text_gives_lines_their_height_in_old_documents() {
    let height = |doctype: &str, css: &str, body: &str| {
        let html = format!("{doctype}<body><div id=t>{body}</div>");
        let (doc, tree) = lay_out(spook_html::parse(&html), css);
        let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
        let mut out = Vec::new();
        collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
        out[0][3]
    };
    let limited = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'x'>";
    let now = |css: &str, body: &str| height("<!doctype html>", css, body);
    for doctype in ["", limited] {
        let old = |css: &str, body: &str| height(doctype, css, body);
        // There is no room for letters below a picture without any,
        assert_eq!(old("", "<img>"), 20.0);
        assert_eq!(old("", "<a><img></a> <br>"), 20.0);
        assert!(now("", "<img>") > 20.0);
        // but a space is one, and edges count like text.
        assert_eq!(old("", "<img> <img>"), now("", "<img> <img>"));
        assert_eq!(old("b{padding-left:1px}", "<b></b><img>"), now("", "<img>"));
        assert_eq!(old("b{margin-left:1px}", "<b></b>"), 0.0);
        // Text in a box can have smaller lines than the block.
        assert_eq!(old("b{line-height:10px}", "<b>a</b>"), 10.0);
        assert_eq!(now("b{line-height:10px}", "<b>a</b>"), 20.0);
        // Breaks only count alone.
        assert_eq!(old("br{line-height:5px}", "<br>"), 5.0);
        assert_eq!(old("br{line-height:50px}", "a<br>"), 20.0);
        assert_eq!(old("div{display:list-item;line-height:50px}", "<br><img>"), 100.0);
    }
}

#[test]
fn tables_of_pictures_have_no_gaps_in_old_documents() {
    let css = "table{display:table;border-spacing:0}tr{display:table-row}td{display:table-cell;padding:0}";
    let table = |rows: &str| {
        let html = format!("<body><table id=t>{rows}</table>");
        let (doc, tree) = lay_out(spook_html::parse(&html), css);
        let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
        let mut out = Vec::new();
        collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
        out[0][3]
    };
    // As they were written: with links, breaks and white space around them.
    let row = "<tr>\n<td>\n<img>\n</td>\n<td><a href=x> <img> </a> </td>\n<td><img><br></td></tr>";
    assert_eq!(table(row), 20.0);
    assert_eq!(table(&row.repeat(3)), 60.0);
    assert_eq!(table("<tr><td><img><br><img></td><td><img></td></tr>"), 40.0);
    // Those that only keep others apart can be lower than any letter.
    assert_eq!(table("<tr><td><img style=height:1px></td></tr>"), 1.0);
    assert_eq!(table("<tr><td><img style='height:1px;vertical-align:middle'></td></tr>"), 1.0);
    // A space that shows is text. In old documents that is 16 pixels high, as
    // tables do not get the font size of what is around them.
    assert_eq!(table("<tr><td>&nbsp;</td></tr>"), 16.0);
    assert_eq!(table("<tr><td><img style=height:1px></td><td>&nbsp;</td></tr>"), 16.0);
}

#[test]
fn pictures_in_cells_stay_on_one_line_in_old_documents() {
    let css = "table{display:table;border-spacing:0;width:1px}tr{display:table-row}td{display:table-cell;padding:0}";
    let width = |doctype: &str, cell: &str| {
        let html = format!("{doctype}<body><table id=t><tr>{cell}</table>");
        let (doc, tree) = lay_out(spook_html::parse(&html), css);
        let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
        let mut out = Vec::new();
        collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
        out[0][2]
    };
    let old = |cell: &str| width("", cell);
    assert_eq!(old("<td><img><img>"), 80.0);
    assert_eq!(old("<td><a><img></a><a><img></a>"), 80.0);
    // Letters are 8 wide, as tables do not get the font size around them.
    assert_eq!(old("<td>a<img>"), 48.0);
    // Blocks beside them change nothing.
    assert_eq!(old("<td><img><img><p>a</p>"), 80.0);
    // Lines still end at spaces and where they are told to.
    assert_eq!(old("<td><img> <img>"), 40.0);
    assert_eq!(old("<td><img><br><img>"), 40.0);
    // This is only about cells without a width, and what is directly in them.
    assert_eq!(old("<td style=width:1px><img><img>"), 40.0);
    assert_eq!(old("<td><div><img><img></div>"), 40.0);
    assert_eq!(width("<!doctype html>", "<td><img><img>"), 40.0);
    let limited = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' 'x'>";
    assert_eq!(width(limited, "<td><img><img>"), 40.0);
}

#[test]
fn turned_boxes_fit_their_lines() {
    // The lines are as long as they need to be, or as the window is high.
    let css = "#t{writing-mode:vertical-rl;margin:1px 2px 3px 4px;border:1px solid}";
    assert_eq!(boxes(css, "<div id=t>abc</div>", "t"), [[4.0, 1.0, 22.0, 32.0]]);
    let css = "#t{writing-mode:vertical-rl;float:left;margin-inline-start:5px;padding-block-start:7px}";
    assert_eq!(boxes(css, "<div id=t>abc</div>", "t"), [[0.0, 5.0, 27.0, 30.0]]);
    let css = "#p{position:relative;height:90px;width:80px;writing-mode:vertical-rl}\
               #t{position:absolute;right:10px;top:20px;bottom:30px;width:15px;writing-mode:horizontal-tb}";
    assert_eq!(boxes(css, "<div id=p><div id=t></div></div>", "t"), [[55.0, 20.0, 15.0, 40.0]]);
}

#[test]
fn turned_boxes_fit_in_their_parent_or_what_scrolls() {
    // The lines would be 140 pixels long.
    let body = "<section><div><p id=t>aa aa aa aa aa</p></div></section>";
    let height = |css: &str| {
        let css = format!("p{{margin:0;writing-mode:vertical-rl}}{css}");
        boxes(&css, body, "t")[0][3]
    };
    let all = height("");
    assert_eq!(height("div{max-height:90px}"), 90.0);
    // The least height counts for more.
    assert_eq!(height("div{max-height:50px;min-height:90px}"), 90.0);
    // Boxes further out only count if they scroll,
    assert_eq!(height("section{max-height:90px}"), all);
    assert_eq!(height("section{max-height:90px;overflow:hidden}"), 90.0);
    assert_eq!(height("section{height:90px;overflow:hidden}"), 90.0);
    // and only the nearest one of those.
    assert_eq!(height("section{height:90px;overflow:hidden} div{overflow:hidden}"), all);
}

#[test]
fn boxes_with_parallel_lines_keep_their_axes() {
    // Blocks go the other way in there, but lines are as long as around it.
    let css = "#p{writing-mode:vertical-rl;height:80px} #c{writing-mode:vertical-lr} #i{margin-left:30px;width:20px}";
    let body = "<div id=p><div id=c><div id=i></div></div></div>";
    assert_eq!(boxes(css, body, "c"), [[0.0, 0.0, 50.0, 80.0]]);
    assert_eq!(boxes(css, body, "i"), [[30.0, 0.0, 20.0, 80.0]]);
}

#[test]
fn combined_text_takes_the_place_of_one_letter() {
    let css = "#v{writing-mode:vertical-rl;width:20px} span{text-combine-upright:all}";
    assert_eq!(boxes(css, "<div id=v>a<span>1234</span>b</div>", "v"), [[0.0, 0.0, 20.0, 40.0]]);
    let css = "#v{writing-mode:vertical-rl;width:20px;text-combine-upright:digits 2}";
    assert_eq!(boxes(css, "<div id=v>12</div>", "v"), [[0.0, 0.0, 20.0, 20.0]]);
}

#[test]
fn columns_in_columns() {
    // What does not fit in the rest of the outer column goes on in the next.
    let css = "#a{columns:2;column-gap:0;width:200px;height:100px;column-fill:auto} p{margin:0;height:70px}
               #b{columns:2;column-gap:0;column-fill:auto} #t{height:80px}";
    let body = "<div id=a><p></p><div id=b><div id=t></div></div></div>";
    assert_eq!(
        boxes(css, body, "t"),
        [[0.0, 70.0, 50.0, 30.0], [50.0, 70.0, 50.0, 30.0], [100.0, 0.0, 50.0, 20.0]]
    );
    // Rows further on can have more room.
    let whole = format!("{css} #t{{break-inside:avoid}}");
    let body = "<div id=a><p></p><div id=b><h1 style='height:5px;margin:0'></h1><div id=t></div></div></div>";
    assert_eq!(boxes(&whole, body, "t"), [[100.0, 0.0, 50.0, 80.0]]);
}

#[test]
fn pieces_of_boxes() {
    let css = "#a{columns:2;column-gap:0;width:200px;height:100px;column-fill:auto}
               #t{border:10px solid;height:120px;box-decoration-break:clone}";
    assert_eq!(
        boxes(css, "<div id=a><div id=t></div></div>", "t"),
        [[0.0, 0.0, 100.0, 100.0], [100.0, 0.0, 100.0, 60.0]]
    );
    // Relative positions change nothing about where a box is cut.
    let css = "#a{columns:2;column-gap:0;width:200px;height:100px;column-fill:auto}
               #t{position:relative;top:30px;height:150px}";
    assert_eq!(
        boxes(css, "<div id=a><div id=t></div></div>", "t"),
        [[0.0, 30.0, 100.0, 100.0], [100.0, 30.0, 100.0, 50.0]]
    );
}

#[test]
fn flex_containers_break_between_lines() {
    let css = "#a{columns:2;column-gap:0;width:200px;height:100px;column-fill:auto} p{margin:0;height:70px}
               #f{display:flex;flex-wrap:wrap} #f>*{width:50px;height:20px} #t{break-inside:avoid;height:40px}";
    // An item that does not fit takes its whole line along.
    let body = "<div id=a><p></p><div id=f><div id=u></div><div id=t></div></div></div>";
    assert_eq!(boxes(css, body, "t"), [[150.0, 0.0, 50.0, 40.0]]);
    assert_eq!(boxes(css, body, "u"), [[100.0, 0.0, 50.0, 20.0]]);
    // The lanes of a column break on their own.
    let css = format!("{css} #f{{flex-direction:column;height:60px}}");
    let body = "<div id=a><p></p><div id=f><p></p><div id=t></div><div id=u></div></div></div>";
    assert_eq!(boxes(&css, body, "u")[0][..2], [50.0, 70.0]);
    assert_eq!(boxes(&css, body, "t")[0][..2], [100.0, 0.0]);
}

#[test]
fn rows_of_columns() {
    // Boxes that go across are in the rows of the others.
    let css = "#a{columns:2;column-gap:0;width:200px;column-height:20px;row-gap:10px} p{margin:0;height:50px}
               #t{column-span:all;height:10px} #u{height:70px}";
    let body = "<div id=a><p></p><div id=t></div><div id=u></div></div>";
    assert_eq!(boxes(css, body, "t"), [[0.0, 35.0, 200.0, 10.0]]);
    let tops: Vec<f32> = boxes(css, body, "u").iter().map(|rect| rect[1]).collect();
    assert_eq!(tops, [45.0, 45.0, 60.0, 60.0, 90.0, 90.0]);
}

#[test]
fn positioned_boxes_in_lines_are_cut() {
    let css = "#a{columns:2;column-gap:0;width:200px;height:100px;column-fill:auto} span{position:relative}
               #t{position:absolute;top:0;left:0;width:10px;height:150px}";
    let body = "<div id=a><span>x<b id=t></b></span></div>";
    assert_eq!(boxes(css, body, "t"), [[0.0, 0.0, 10.0, 100.0], [100.0, 0.0, 10.0, 50.0]]);
}

#[test]
fn formulas() {
    let body = "<math><mfrac id=f linethickness=4px><mspace id=a width=10px height=20px></mspace>\
                <mspace id=b width=30px height=6px depth=4px></mspace></mfrac></math>";
    // There is a pixel on either side of a fraction.
    assert_eq!(boxes("", body, "f")[0][2..], [32.0, 34.0]);
    let [a, b] = ["a", "b"].map(|id| boxes("", body, id)[0]);
    assert_eq!([a[0], a[2], a[3]], [11.0, 10.0, 20.0]);
    assert_eq!([b[0], b[1] - a[1]], [1.0, 24.0]);
    // From right to left, what comes first is on the right.
    let body = "<math dir=rtl><mspace id=a width=10px></mspace><mspace id=b width=30px></mspace></math>";
    assert_eq!(boxes("", body, "a")[0][0] - boxes("", body, "b")[0][0], 30.0);
    // Scripts are smaller, and the space around signs is up to their place.
    let body = "<math><msup><mi>x</mi><mn>2</mn></msup><mo>-</mo><mi>y</mi></math>";
    let x: Vec<f32> = texts("", body).iter().map(|rect| rect[0]).collect();
    assert_eq!(x, [0.0, 10.0, 21.54, 35.99]);
}

#[test]
fn boxes_in_svg() {
    let body = "<p>x</p><svg width=100 height=80><g><foreignObject style='margin:9px;width:7px'><div id=a>x</div>\
                <div id=b></div></foreignObject></g></svg>";
    let css = "#b{position:absolute;right:0;bottom:0;width:10px;height:10px}";
    // Transforms are not part of the layout.
    assert_eq!(boxes(css, body, "a"), [[0.0, 20.0, 50.0, 20.0]]);
    assert_eq!(boxes(css, body, "b"), [[40.0, 50.0, 10.0, 10.0]]);
}

#[test]
fn selects_that_pages_can_style_show_what_is_in_them() {
    let css = "body{line-height:20px} select,::picker(select){appearance:base-select} \
               ::picker-icon,::checkmark{display:none}";
    let size = |css: &str, body: &str| boxes(css, body, "t")[0][2..].to_vec();
    // Ten for each letter, between the padding and border on both sides.
    assert_eq!(size(css, "<select id=t><option id=a>abc<option>abcdef</select>"), [52.0, 32.0]);
    assert!(boxes(css, "<select id=t><option id=a>abc</select>", "a").is_empty());
    assert_eq!(size(css, "<select id=t><option label=ab>abc</select>"), [42.0, 32.0]);
    let button = "<select id=t><button>ab<b>cde</b></button><option>abc</select>";
    // The button has no box, so the gap is between the text and element in it.
    assert_eq!(size(css, button), [82.0, 32.0]);
    assert_eq!(size(&format!("{css}select{{gap:0}}"), button), [72.0, 32.0]);
    // Only the first element can be the button.
    assert_eq!(size(css, "<select id=t><option>abc</option><button>abcde</button></select>"), [52.0, 32.0]);
    let more = "select::before{content:'xx'} select::after{content:'x'} select{gap:0}";
    assert_eq!(size(&format!("{css}{more}"), "<select id=t><option>abc</select>"), [82.0, 32.0]);
    // Without the opt-in all of that stays with the system's look.
    let usual = size("", "<select id=t><option>abc</select>");
    for css in ["::picker-icon{content:'xxxx'}", "::picker(select){appearance:base-select}"] {
        assert_eq!(size(css, "<select id=t><option>abc</select>"), usual, "{css}");
    }

    let css = format!("{css} select{{display:block}} option{{gap:0;padding:0}}");
    let list = "<select id=t size=5><option id=a label=xyz>q</option><optgroup label=group>\
                <option id=b>z</option></optgroup><optgroup label=no><legend id=c>yes</legend>\
                <option id=d>z</option></optgroup></select>";
    assert_eq!(boxes(&css, list, "t")[0], [0.0, 0.0, 200.0, 120.0]);
    let place = |id: &str| boxes(&css, list, id)[0][1..].to_vec();
    assert_eq!(place("a"), [1.0, 198.0, 24.0]);
    // The names of groups are above their options.
    assert_eq!(place("b"), [45.0, 198.0, 24.0]);
    assert_eq!(place("c"), [69.0, 198.0, 20.0]);
    assert_eq!(place("d"), [89.0, 198.0, 24.0]);
    // Labels take the place of what is in an option.
    assert_eq!(texts(&css, list)[0][2], 30.0);
}

const COLUMNS: &str = "#m{columns:2;column-gap:0;column-fill:auto;width:200px;height:100px}";

#[test]
fn empty_ends_of_inline_boxes_do_not_count_for_breaks() {
    // The border stays with the block below it.
    let css =
        format!("{COLUMNS} #a{{height:50px}} #t{{border-top:20px solid}} #b{{contain:size;height:40px}}");
    let body = "<div id=m><div id=a></div><div id=t>\n<span>\n<div id=b></div>\n</span>\n</div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 60.0]]);
    assert_eq!(boxes(&css, body, "b"), [[100.0, 20.0, 100.0, 40.0]]);
    // Nothing is before the first forced break.
    let css = format!("{COLUMNS} i{{display:block;break-before:column;height:30px}}");
    let body = "<div id=m>\n<span>\n<i id=a></i>\n</span>\n<span>\n<i id=t></i>\n</span>\n</div>";
    assert_eq!(boxes(&css, body, "a"), [[0.0, 0.0, 100.0, 30.0]]);
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 30.0]]);
}

#[test]
fn margins_of_first_children_stay_after_forced_breaks() {
    let css = format!("{COLUMNS}p{{height:20px}}#a{{break-after:column}}#t{{margin-top:15px}}");
    let place = |own: &str, body: &str| boxes(&format!("{css}{own}"), body, "t")[0][..2].to_vec();
    let html = "<div id=m><p id=a></p><div><section><p id=t></p></section></div></div>";
    assert_eq!(place("", html), [100.0, 15.0]);
    assert_eq!(place("section{margin-top:9px}", html), [100.0, 15.0]);
    assert_eq!(place("section{margin-top:19px}", html), [100.0, 19.0]);
    assert_eq!(place("section{padding-top:1px}", html), [100.0, 16.0]);
    assert_eq!(place("#a{break-after:auto}#t{break-before:column}", html), [100.0, 15.0]);
    // Other breaks take the margin away.
    assert_eq!(place("#a{break-after:auto;height:95px}", html), [100.0, 0.0]);
    let html = "<div id=m><details open><summary id=a></summary><p id=t></p></details></div>";
    assert_eq!(place("summary{display:block;height:20px}", html), [100.0, 15.0]);
}

#[test]
fn column_lanes_keep_start_margins_only_after_forced_breaks() {
    let body = "<div id=m><section><p id=a></p><p id=b></p><p id=c></p></section></div>";
    for span in [1, 2] {
        let cases =
            [("#a{break-after:column}", 10.), ("#b{break-before:column}", 10.), ("#a{height:90px}", 0.)];
        for (rule, margin) in cases {
            let css = format!(
                "{COLUMNS}section{{display:grid-lanes;grid-template-columns:50px 50px}}\
                 p{{grid-column:1;height:20px}}#b{{margin-block-start:10px;break-inside:avoid;\
                 grid-column:1/span {span}}}{rule}"
            );
            assert_eq!(boxes(&css, body, "b")[0][..2], [100., margin]);
            assert_eq!(boxes(&css, body, "c")[0][..2], [100., margin + 20.]);
        }
    }
}

#[test]
fn gaps_after_full_columns_do_not_skip_one() {
    let css = format!(
        "{COLUMNS} #m{{columns:3;width:300px}} #f{{display:flex;flex-wrap:wrap;row-gap:100px}}\
         #f>*{{width:100%;height:100px;contain:size}}"
    );
    let body = "<div id=m><div id=f><div></div><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 100.0]]);
}

#[test]
fn pieces_with_overflow_are_from_a_taller_box() {
    fn pieces(fragment: &Fragment, out: &mut Vec<[f32; 3]>) {
        out.extend(fragment.cut.iter().map(|c| [c.whole.rect.height, c.at[1], fragment.rect.height]));
        fragment.children.iter().for_each(|child| pieces(child, out));
    }
    let css = format!(
        "{COLUMNS} #m{{height:60px}} #t{{height:200px}} b{{display:block;contain:size;height:100px}}"
    );
    let (_, tree) = run(&css, "<div id=m><div id=t><b></b><b></b></div></div>");
    let mut out = Vec::new();
    pieces(tree.root.as_ref().unwrap(), &mut out);
    assert_eq!(out, [[200.0, 0.0, 100.0], [200.0, 100.0, 100.0]]);
}

#[test]
fn every_cell_of_a_row_can_ask_for_a_break() {
    let css = format!(
        "{COLUMNS} #a,#c{{height:20px}} #f{{display:table}} u,b{{display:table-cell;height:20px;width:20px}}"
    );
    let body = "<div id=m><div id=a></div><div id=f><u></u><b id=t></b><u></u></div><div id=c></div></div>";
    let first = |rule: &str, id: &str| boxes(&format!("{css}{rule}"), body, id)[0][..2].to_vec();
    assert_eq!(first("", "t"), [20.0, 20.0]);
    assert_eq!(first("b{break-before:column}", "t"), [120.0, 0.0]);
    assert_eq!(first("b{break-after:column}", "t"), [20.0, 20.0]);
    assert_eq!(first("b{break-after:column}", "c"), [100.0, 0.0]);
}

#[test]
fn columns_without_a_height_fill_the_first_one() {
    let own = |css: &str| {
        let css = format!(
            "#m{{columns:2;column-gap:0;column-fill:auto;width:200px;{css}}} b{{display:block;height:50px}}"
        );
        boxes(&css, "<div id=m><b></b><b id=t></b></div>", "t")[0]
    };
    assert_eq!(own(""), [0.0, 50.0, 100.0, 50.0]);
    assert_eq!(own("max-height:60px")[..2], [0.0, 50.0]);
    assert_eq!(own("max-height:50px")[..2], [100.0, 0.0]);
    assert_eq!(own("column-fill:balance")[..2], [100.0, 0.0]);
}

#[test]
fn large_first_margins_end_with_the_column() {
    let css = format!("{COLUMNS} #m{{columns:4;width:400px}} #t{{margin-top:200px;height:150px}}");
    let body = "<div id=m><div id=t></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 100.0], [200.0, 0.0, 100.0, 50.0]]);
}

#[test]
fn flex_items_as_high_as_their_content_grow_at_breaks() {
    let css = format!(
        "{COLUMNS} #f{{display:flex;flex-direction:column}} #t{{flex-basis:content;height:10px}}\
         b{{display:block;contain:size}}"
    );
    let body =
        "<div id=m><div id=f><div id=t><b style=height:50px></b><b style=height:100px></b></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 0.0, 100.0, 100.0], [100.0, 0.0, 100.0, 100.0]]);
}

#[test]
fn balanced_columns_are_high_enough_for_orphans() {
    let css = "#m{columns:3;column-gap:0;width:300px;orphans:3;widows:1}\
               b,i{display:inline-block;width:100%;height:20px;vertical-align:top} b{height:100px}";
    let body = "<div id=m><b></b><i></i><i></i><b></b><i></i><i></i><b id=t></b></div>";
    assert_eq!(boxes(css, body, "m")[0][3], 140.0);
    assert_eq!(boxes(css, body, "t")[0][..2], [200.0, 0.0]);
}

#[test]
fn rows_go_along_with_what_must_follow_them() {
    let css = format!(
        "{COLUMNS} table{{border-spacing:0}} td{{padding:0;width:50px;height:50px;break-inside:avoid}}\
         .a{{break-before:avoid}}"
    );
    let second = [[100.0, 0.0, 50.0, 50.0]];
    let body = "<div id=m><table><tr><td><tr><td id=t><tr><td class=a></table></div>";
    assert_eq!(boxes(&css, body, "t"), second);
    let body = "<div id=m><table><tr><td><tr><td id=t><tbody><tr><td class=a></table></div>";
    assert_eq!(boxes(&css, body, "t"), second);
    // Without that, the row stays.
    let body = "<div id=m><table><tr><td><tr><td id=t><tr><td></table></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 50.0, 50.0, 50.0]]);
}

#[test]
fn tables_start_where_their_first_row_fits() {
    let css = format!(
        "{COLUMNS} #a{{height:40px}} table{{border-spacing:0}} td{{padding:0;height:50px;break-inside:avoid}}"
    );
    let body = "<div id=m><div id=a></div><table><tr><td id=t><tr><td id=u></table></div>";
    assert_eq!(boxes(&css, body, "t")[0][..2], [0.0, 40.0]);
    assert_eq!(boxes(&css, body, "u")[0][..2], [100.0, 0.0]);
}

#[test]
fn lines_are_cut_below_the_padding_of_their_box() {
    let css = format!("{COLUMNS} #m{{orphans:1;widows:1}} #t{{padding-top:50px}}");
    let places = |css: &str, body: &str| -> Vec<[f32; 2]> {
        texts(css, &format!("<div id=m>{body}</div>")).iter().map(|[x, y, ..]| [*x, *y]).collect()
    };
    let lines = "a<br>b<br>c<br>d";
    // Two lines fit below the padding, and there is none in the next column.
    let second = [[0.0, 50.0], [0.0, 70.0], [100.0, 0.0], [100.0, 20.0]];
    assert_eq!(places(&css, &format!("<div id=t>{lines}</div>")), second);
    // Padding counts for how high columns have to be.
    let balanced = format!("{css} #m{{column-fill:balance;height:auto}}");
    let later = [[0.0, 50.0], [100.0, 0.0], [100.0, 20.0], [100.0, 40.0]];
    assert_eq!(places(&balanced, &format!("<div id=t>{lines}</div>")), later);
}

#[test]
fn lines_of_flex_containers_go_along_with_what_must_follow_them() {
    let css = format!(
        "{COLUMNS} #a{{height:50px}} #f{{display:flex;flex-wrap:wrap}} #f>*{{width:100%;height:25px}}\
         #t{{break-after:avoid}} #b{{height:50px}}"
    );
    let body = "<div id=m><div id=a></div><div id=f><div></div><div id=t></div></div><div id=b></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 25.0]]);
    // Borders are never cut off from what they are right below.
    let css = format!(
        "{COLUMNS} #m{{height:160px}} #a{{height:40px}} #f{{display:flex;flex-direction:column;border-bottom:40px solid}}\
         #f>*{{break-inside:avoid;height:60px}}"
    );
    let body = "<div id=m><div id=a></div><div id=f><div></div><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 100.0, 60.0]]);
}

#[test]
fn free_room_before_flex_items_goes_on_in_the_next_column() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #t{{height:50px}}\
         #f{{display:flex;flex-direction:column;justify-content:end;height:300px}}"
    );
    let body = "<div id=m><div id=f><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[200.0, 50.0, 100.0, 50.0]]);
}

#[test]
fn stretched_boxes_use_up_their_room_at_breaks() {
    let css = format!(
        "{COLUMNS} #g{{display:grid;grid-template:auto 40px/25px 25px}} #c{{grid-column:1/3}}\
         i{{display:block;break-inside:avoid}}"
    );
    let body = "<div id=m><div id=g><div><i style=height:80px></i><i style=height:50px></i></div>\
                <div id=b><i style=height:60px></i><i style=height:60px></i></div><div id=c></div></div></div>";
    assert_eq!(boxes(&css, body, "b"), [[25.0, 0.0, 25.0, 100.0], [125.0, 0.0, 25.0, 60.0]]);
    assert_eq!(boxes(&css, body, "c"), [[100.0, 60.0, 50.0, 40.0]]);
    // Content that is too high for its row stays that way.
    let css = format!(
        "{COLUMNS} #g{{display:grid;grid-template-rows:120px}} #t{{line-height:0}}\
         i{{display:inline-block;width:100%;height:70px;vertical-align:top}}"
    );
    let body = "<div id=m><div id=g><div id=t><i></i><i></i></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 0.0, 100.0, 100.0], [100.0, 0.0, 100.0, 20.0]]);
}

#[test]
fn last_margins_end_with_the_column() {
    let css = format!(
        "{COLUMNS} #t{{display:flow-root}} #a{{height:70px;margin-bottom:50px}}\
         #n{{break-before:column;height:30px}}"
    );
    let body = "<div id=m><div id=t><div id=a></div></div><div id=n></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 0.0, 100.0, 100.0]]);
    assert_eq!(boxes(&css, body, "n"), [[100.0, 0.0, 100.0, 30.0]]);
    for display in ["flex", "grid", "grid-lanes"] {
        let css = format!(
            "{COLUMNS} #f{{display:{display}}} #a{{height:50px;margin-bottom:150px}} #n{{height:30px}}"
        );
        let body = "<div id=m><div id=f><div id=a></div></div><div id=n></div></div>";
        assert_eq!(boxes(&css, body, "n"), [[100.0, 0.0, 100.0, 30.0]], "{display}");
    }
}

#[test]
fn table_columns_have_boxes_in_each_column() {
    let css = format!(
        "{COLUMNS} table{{border-spacing:0}} td{{padding:0}} b{{display:block;width:50px;height:150px}}"
    );
    let (doc, tree) = run(&css, "<div id=m><table><col id=t><tr><td><b></b></table></div>");
    let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
    let mut out = Vec::new();
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
    assert_eq!(out, [[0.0, 0.0, 50.0, 100.0], [100.0, 0.0, 50.0, 50.0]]);
    // They have no say in breaks.
    let css = format!("{COLUMNS} #a{{height:20px}} #t{{break-before:column}} td{{height:20px}}");
    let body = "<div id=m><div id=a></div><table><col><tbody id=t><tr><td></table></div>";
    assert_eq!(boxes(&css, body, "a"), [[0.0, 0.0, 100.0, 20.0]]);
    let (doc, tree) = run(&css, body);
    let is = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("id") == Some("t"));
    let mut out = Vec::new();
    collect(tree.root.as_ref().unwrap(), 0.0, 0.0, &|f| f.node.is_some_and(is), &mut out);
    assert!(out[0][0] >= 100.0);
}

#[test]
fn collapsed_borders_are_cut_and_follow_their_rows() {
    let css = format!(
        "{COLUMNS} table{{border-collapse:collapse}} td{{padding:0;border:10px solid}}\
         b{{display:block;width:40px;height:60px}} td{{break-inside:avoid}}"
    );
    let one = css.replace("height:60px", "height:150px").replace("td{break-inside:avoid}", "");
    let lines = gap_lines(&one, "<div id=m><table><tr><td><b></b></table></div>");
    assert!(lines.iter().all(|line| line[1] >= -0.01 && line[1] + line[3] <= 100.01), "{lines:?}");
    // The sides are in both columns.
    assert_eq!(lines.iter().filter(|line| line[2] == 10.0).count(), 4);
    // The border between rows is half in each column.
    let lines = gap_lines(&css, "<div id=m><table><tr><td><b></b><tr><td><b></b></table></div>");
    assert!(lines.iter().all(|line| line[1] >= -0.01 && line[1] + line[3] <= 100.01), "{lines:?}");
    assert_eq!(lines.iter().filter(|line| line[2] > 10.0 && line[3] == 5.0).count(), 2, "{lines:?}");
}

#[test]
fn lanes_of_packed_grids_break_on_their_own() {
    let css = format!(
        "{COLUMNS} #g{{display:grid-lanes;grid-template-columns:25px 25px;width:50px}}\
         i{{display:block;break-inside:avoid}} #t{{grid-column:span 2;height:70px}}"
    );
    let body = "<div id=m><div id=g><div><i style=height:80px></i><i style=height:30px></i></div>\
                <div><i style=height:90px></i><i style=height:30px></i></div><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 30.0, 50.0, 70.0]]);
    // Only what is below a forced break moves.
    let css = "#m{columns:2;column-gap:0;column-fill:auto;width:80px;height:100px}\
               #g{display:grid-lanes;grid-template-columns:20px 20px;width:40px}\
               #a{grid-column:1} #b{grid-column:2;height:160px} #c{grid-column:span 2;height:20px}\
               #d{grid-column:1;height:20px} i{display:block;height:20px} i+i{break-before:column}";
    let body = "<div id=m><div id=g><div id=a><i></i><i></i></div><div id=b></div><div id=c></div>\
                <div id=d></div></div></div>";
    assert_eq!(boxes(css, body, "c"), [[40.0, 60.0, 40.0, 20.0]]);
    assert_eq!(boxes(css, body, "d"), [[40.0, 80.0, 20.0, 20.0]]);
}

#[test]
fn orphans_and_widows_matter_less_than_avoided_breaks() {
    let css = format!(
        "{COLUMNS} #m{{height:120px;orphans:2;widows:2}} .a{{break-before:avoid;break-after:avoid;line-height:0}}\
         i{{display:inline-block;vertical-align:top;width:100%;height:50px}} #g{{display:grid}}"
    );
    let lines = "<div class=a><i></i></div><div class=a id=t><i></i><i></i></div><div class=a><i></i></div>";
    let pieces = [[0.0, 50.0, 100.0, 70.0], [100.0, 0.0, 100.0, 50.0]];
    assert_eq!(boxes(&css, &format!("<div id=m>{lines}</div>"), "t"), pieces);
    assert_eq!(boxes(&css, &format!("<div id=m><div id=g>{lines}</div></div>"), "t"), pieces);
    // Without that, both lines go to the next column.
    let css = css.replace("break-before:avoid;break-after:avoid;", "");
    assert_eq!(boxes(&css, &format!("<div id=m>{lines}</div>"), "t"), [[100.0, 0.0, 100.0, 100.0]]);
}

#[test]
fn floats_stay_below_earlier_ones_in_other_columns() {
    let css = format!(
        "{COLUMNS} #m{{columns:3;width:300px}} #a{{height:50px}} #b,#c{{float:left;width:100%;break-inside:avoid}}\
         #b{{height:70px}} #c{{height:30px}} #t{{display:flow-root;width:100%;height:50px}}"
    );
    let body = "<div id=m><div id=a></div><div id=b></div><div id=c></div><div id=t></div></div>";
    assert_eq!(boxes(&css, body, "c"), [[100.0, 70.0, 100.0, 30.0]]);
    // What is below both can go where they would have been.
    assert_eq!(boxes(&css, body, "t"), [[0.0, 50.0, 100.0, 50.0]]);
    // Even if there is room for it, a float is never above an earlier one.
    let css = format!("{css} #b,#c{{width:50%}}");
    assert_eq!(boxes(&css, body, "c"), [[150.0, 0.0, 50.0, 30.0]]);
}

#[test]
fn repeated_footers_follow_rows_before_forced_breaks() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #f{{display:table;width:100%}} #b{{height:160px}}\
         .r{{display:table-row;break-after:column}} .r>*{{height:130px}} #t{{height:20px}}\
         #g{{display:table-footer-group;break-inside:avoid}}"
    );
    let body = "<div id=m><div id=f><div class=r><div></div></div><div id=b></div>\
                <div id=g><div id=t></div></div></div></div>";
    let mut found = boxes(&css, body, "t");
    found.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let at = |x: f32, y: f32| [x, y, 100.0, 20.0];
    assert_eq!(found, [at(0.0, 80.0), at(100.0, 50.0), at(200.0, 80.0), at(300.0, 80.0)]);
}

#[test]
fn positioned_boxes_follow_grid_rows_through_breaks() {
    let css = format!(
        "{COLUMNS} #g{{position:relative;display:grid;grid-template-rows:50px auto 50px}}\
         i{{display:block;break-inside:avoid}} #a,#b{{position:absolute;inset:0}}\
         #a{{grid-row:2/3}} #b{{grid-row:3/4}}"
    );
    let (inside, rows) =
        ("<div id=a></div><div id=b></div>", "<div><i style=height:20px></i><i style=height:50px></i></div>");
    // Boxes deeper inside use the lines as well.
    for body in [
        format!("<div id=m><div id=g><div>{inside}</div>{rows}</div></div>"),
        format!("<div id=m><div id=g><div></div>{rows}{inside}</div></div>"),
    ] {
        assert_eq!(boxes(&css, &body, "a"), [[0.0, 50.0, 100.0, 50.0], [100.0, 0.0, 100.0, 50.0]]);
        assert_eq!(boxes(&css, &body, "b"), [[100.0, 50.0, 100.0, 50.0]]);
    }
}

#[test]
fn positioned_boxes_at_the_end_follow_the_growth_of_their_container() {
    let css = format!(
        "{COLUMNS} #a{{height:40px}} #f{{display:flex;flex-direction:column;position:relative;justify-content:end}}\
         i{{display:block;contain:size;height:40px}} i+i{{height:100px}} #t{{position:absolute;width:50px;height:100px}}"
    );
    let body = "<div id=m><div id=a></div><div id=f><div id=t></div><div><i></i><i></i></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, 0.0, 50.0, 100.0]]);
}

#[test]
fn positioned_boxes_at_the_end_are_in_the_column_where_they_start() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px;position:relative}} #t{{position:absolute;width:25px;height:100px}}\
         #f{{display:flex;flex-direction:column;justify-content:flex-end;height:400px}}"
    );
    let body = "<div id=m><div id=f><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[300.0, 0.0, 25.0, 100.0]]);
    let css = format!("{css} #f{{justify-content:center}}");
    assert_eq!(boxes(&css, body, "t")[0][..2], [100.0, 50.0]);
}

#[test]
fn inline_boxes_move_after_they_are_cut() {
    let css = format!(
        "{COLUMNS} #s{{position:relative;top:30px;left:10px}}\
         #t{{position:absolute;top:0;left:0;width:50px;height:150px}}"
    );
    let body = "<div id=m><span id=s>a<div id=t></div></span></div>";
    assert_eq!(boxes(&css, body, "s")[0][..2], [10.0, 30.0]);
    assert_eq!(boxes(&css, body, "t"), [[10.0, 30.0, 50.0, 100.0], [110.0, 30.0, 50.0, 50.0]]);
}

#[test]
fn negative_margins_do_not_go_back_to_an_earlier_column() {
    let css = format!("{COLUMNS} #a{{height:120px}} #t{{margin-top:-40px;height:30px}} #b{{height:10px}}");
    let body = "<div id=m><div id=a></div><div id=t></div><div id=b></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, -20.0, 100.0, 30.0]]);
    assert_eq!(boxes(&css, body, "b"), [[100.0, 10.0, 100.0, 10.0]]);
    // They still count after a forced break.
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #a{{height:150px}}\
         #t{{margin-top:-50px;height:80px;break-before:column}}"
    );
    let body = "<div id=m><div id=a></div><div id=t></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[200.0, -50.0, 100.0, 80.0]]);
    // Nothing starts in an earlier column than the box around it.
    let css = format!(
        "{COLUMNS} #m{{height:90px}} #g{{display:grid;grid-template-rows:90px 90px}} #t{{margin-top:-10px;height:100px}}"
    );
    let body = "<div id=m><div id=g><div></div><div><div id=t></div></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[100.0, -10.0, 100.0, 100.0]]);
}

#[test]
fn boxes_without_height_leave_what_is_above_them_in_its_column() {
    let css = format!(
        "{COLUMNS} #a{{float:left;width:100%;height:200px}} #b{{clear:left;height:0}} #t{{height:40px;margin-top:-40px}}"
    );
    let body = "<div id=m><div id=a></div><div id=b><div id=t></div></div></div>";
    for rule in ["float:left;width:100%", "display:flow-root"] {
        let css = format!("{css} #b{{{rule}}}");
        assert_eq!(boxes(&css, body, "t"), [[100.0, 60.0, 100.0, 40.0]], "{rule}");
    }
}

#[test]
fn rows_that_stay_together_take_their_group_to_the_next_column() {
    let css = format!("{COLUMNS} table{{border-spacing:0}} td{{padding:0;width:50px;height:50px}}");
    let body = |rule: &str| {
        format!(
            "<div id=m><table><tbody><tr><td></td></tr></tbody><tbody><tr><td id=t></td></tr>\
             <tr><td style={rule}></td></tr></tbody></table></div>"
        )
    };
    assert_eq!(boxes(&css, &body("break-before:avoid"), "t"), [[100.0, 0.0, 50.0, 50.0]]);
    assert_eq!(boxes(&css, &body("break-before:auto"), "t"), [[0.0, 50.0, 50.0, 50.0]]);
}

#[test]
fn lanes_of_a_given_size_keep_it_at_breaks() {
    let css = format!("{COLUMNS} #t{{display:grid-lanes;grid-template-rows:180px}} #t>*{{width:10px}}");
    let body = "<div id=m><div id=t><p style=height:50px></p><p style=height:200px></p></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 0.0, 100.0, 100.0], [100.0, 0.0, 100.0, 80.0]]);
}

#[test]
fn flex_lines_without_height_go_to_columns_of_their_own() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #f{{display:flex;flex-wrap:wrap}}\
         #f>*{{width:100%;height:100px;margin-top:-100px;break-before:column}}"
    );
    let body = "<div id=m><div id=f><div></div><div></div><div id=t></div></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[200.0, -100.0, 100.0, 100.0]]);
}

#[test]
fn boxes_without_height_stay_at_the_end_of_a_column() {
    let css = format!("{COLUMNS} #a{{height:100px}} #t{{contain:size}} #b{{contain:size;height:50px}}");
    let body = "<div id=m><div id=a></div><div id=t></div><div id=b></div></div>";
    assert_eq!(boxes(&css, body, "t"), [[0.0, 100.0, 100.0, 0.0]]);
    assert_eq!(boxes(&css, body, "b"), [[100.0, 0.0, 100.0, 50.0]]);
}

#[test]
fn boxes_can_break_in_the_gap_above_their_content() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #a{{height:50px}} #f{{display:flex;height:350px}}\
         #f>*{{contain:size;height:50px;width:100%}}"
    );
    let body = "<div id=m><div id=a></div><div id=f><div id=t></div><div></div></div></div>";
    for rule in ["flex-direction:column;justify-content:end", "flex-wrap:wrap;align-content:end"] {
        let css = format!("{css} #f{{{rule}}}");
        assert_eq!(boxes(&css, body, "f")[0], [0.0, 50.0, 100.0, 50.0], "{rule}");
        assert_eq!(boxes(&css, body, "t"), [[300.0, 0.0, 100.0, 50.0]], "{rule}");
    }
    // The same goes for lines below a float, which goes to another column alone.
    let css = format!(
        "{COLUMNS} #m{{columns:3;width:300px;orphans:1;widows:1}} #t{{padding-top:90px}}\
         #b{{float:left;width:100%;height:75px;break-inside:avoid}}"
    );
    let body = "<div id=m><div id=t><div id=b></div>a</div></div>";
    assert_eq!(boxes(&css, body, "b"), [[100.0, 0.0, 100.0, 75.0]]);
    assert_eq!(texts(&css, body)[0][..2], [100.0, 75.0]);
    // Unless there is room for them where it was.
    let css = format!("{css} #t{{padding-top:50px}}");
    assert_eq!(boxes(&css, body, "b"), [[100.0, 0.0, 100.0, 75.0]]);
    assert_eq!(texts(&css, body)[0][..2], [0.0, 50.0]);
}

#[test]
fn boxes_go_around_floats_that_moved_to_another_column() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px}} #a{{height:70px}} #t{{display:flow-root;width:100%;height:230px}}\
         #f{{float:left;break-inside:avoid;width:100%;height:100px}}"
    );
    let body = "<div id=m><div id=a></div><div id=f></div><div id=t></div></div>";
    assert_eq!(boxes(&css, body, "f"), [[100.0, 0.0, 100.0, 100.0]]);
    let [first, full] = [[0.0, 70.0, 100.0, 30.0], [200.0, 0.0, 100.0, 100.0]];
    assert_eq!(boxes(&css, body, "t"), [first, full, [300.0, 0.0, 100.0, 100.0]]);
    // It can share a column with the float.
    let css = format!("{css} #f{{height:50px}} #t{{height:180px}}");
    assert_eq!(boxes(&css, body, "t"), [first, [100.0, 50.0, 100.0, 50.0], full]);
}

#[test]
fn lines_go_around_floats_that_moved_to_another_column() {
    let css = format!(
        "{COLUMNS} #m{{columns:4;width:400px;orphans:1;widows:1;line-height:0}} #a{{height:50px}}\
         #f{{float:left;break-inside:avoid;width:100%;height:100px}}\
         i{{display:inline-block;vertical-align:top;width:100%;height:50px}}"
    );
    let lines = "<i id=t></i><i id=u></i><i></i><i id=v></i>";
    for body in [
        format!("<div id=m><div id=a></div><div id=f></div><div>{lines}</div></div>"),
        format!("<div id=m><div id=a></div><div><div id=f></div>{lines}</div></div>"),
    ] {
        assert_eq!(boxes(&css, &body, "f"), [[100.0, 0.0, 100.0, 100.0]]);
        let at = |id: &str| boxes(&css, &body, id)[0][..2].to_vec();
        assert_eq!([at("t"), at("u"), at("v")], [[0.0, 50.0], [200.0, 0.0], [300.0, 0.0]]);
    }
}

#[test]
fn filled_columns_are_as_high_as_the_part_between_forced_breaks_needs() {
    let own = |css: &str, body: &str| {
        let css = format!("#t{{columns:2;column-gap:0;column-fill:auto}} b{{display:block}} {css}");
        boxes(&css, body, "t")
    };
    let parts = "<b style=height:20px></b><b style=break-before:column;height:40px></b>\
                 <b style=break-before:column;height:100px></b>";
    assert_eq!(own("", &format!("<div id=t>{parts}</div>")), [[0.0, 0.0, 200.0, 100.0]]);
    // In other columns, those tell how high these are.
    let css = "#m{columns:5;column-gap:0;width:100px}";
    let pieces = own(css, "<div id=m><div id=t><b style=height:1000px></b></div></div>");
    assert_eq!(pieces, [0.0, 20.0, 40.0, 60.0, 80.0].map(|x| [x, 0.0, 20.0, 100.0]));
}

#[test]
fn single_row_lane_stretches_before_column_fragmentation() {
    let body = "<div id=m><section><div id=t><p></p></div></section></div>";
    let css = format!(
        "{COLUMNS}section{{display:grid-lanes;grid-template-rows:200px;height:200px;justify-items:stretch}}\
         #t{{height:200px}}p{{width:5px;height:50px}}"
    );
    assert_eq!(boxes(&css, body, "t"), [[0., 0., 100., 100.], [100., 0., 100., 100.]]);
}

#[test]
fn breaks_are_avoided_around_nested_boxes() {
    let css = format!("{COLUMNS}b{{display:block;height:40px;contain:size}}.a{{break-before:avoid}}");
    // The last box in the first one goes along with what follows it.
    let html = "<div id=m><div><b></b><b id=t></b></div><div><b class=a></b></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 0.0, 100.0, 40.0]]);
    let html = "<div id=m><div><b></b><b id=t></b></div><div><b></b></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[0.0, 40.0, 100.0, 40.0]]);
    // Even if all of the first one would fit in the next column with that.
    let html = "<div id=m><p style=height:40px></p><div><p style=height:20px></p><p id=t style=height:20px></p>\
                </div><b class=a></b></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 0.0, 100.0, 20.0]]);
    // An empty box only goes along in part if the column ends in it.
    let html = "<div id=m><p style=height:40px></p><p id=t style=height:70px></p><b class=a></b></div>";
    assert_eq!(boxes(&css, html, "t"), [[0.0, 40.0, 100.0, 60.0], [100.0, 0.0, 100.0, 10.0]]);
    // What goes past the end of a box is not above what follows.
    let html = "<div id=m><p style=height:50px></p><div style=height:10px><p style=height:20px></p>\
                <p id=t style=height:20px></p></div><b class=a style=height:60px></b></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 20.0, 100.0, 20.0]]);
    // It could be cut anywhere, but would only begin where the column ends.
    let html = "<div id=m><b></b><b id=t style='height:60px'></b><p class=a style='height:9px'></p></div>";
    assert_eq!(boxes(&css, html, "t")[0], [100.0, 0.0, 100.0, 60.0]);
}

#[test]
fn what_cannot_be_cut_stretches_its_column() {
    let css = format!("{COLUMNS}i{{display:block;contain:size;height:130px}}#t{{height:200px}}");
    let html = "<div id=m><div id=t><i></i><i id=n style='height:10px'></i></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[0.0, 0.0, 100.0, 130.0], [100.0, 0.0, 100.0, 70.0]]);
    assert_eq!(boxes(&css, html, "n"), [[100.0, 0.0, 100.0, 10.0]]);
}

#[test]
fn boxes_below_floats_follow_them_to_other_columns() {
    let css = format!("{COLUMNS}p{{height:70px}}b{{float:left;width:100%;height:50px;break-inside:avoid}}");
    let html = "<div id=m><p></p><div><b></b></div><div id=t style='clear:both;height:20px'></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 50.0, 100.0, 20.0]]);
}

#[test]
fn positioned_boxes_are_cut_wherever_their_containing_block_is() {
    // In the box with the inner columns, which only has its place late.
    let css = format!("{COLUMNS}#i{{columns:2;column-gap:0;position:relative}}#t{{position:absolute}}");
    let html = "<div id=m><div id=i><p id=t style='width:50px;height:150px'></p></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[0.0, 0.0, 50.0, 100.0], [100.0, 0.0, 50.0, 50.0]]);
    // The offset of a box in between counts before the cut.
    let css = format!("{COLUMNS}.f{{transform:scale(1);height:200px}}.r{{position:relative;top:50px}}");
    let html = "<div id=m><div class=f><div class=r><p id=t style='position:fixed;width:9px;height:80px'>\
                </p></div></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[0.0, 50.0, 9.0, 50.0], [100.0, 0.0, 9.0, 30.0]]);
}

#[test]
fn absolute_boxes_in_split_inline_boxes_right_in_columns() {
    let css = format!("{COLUMNS}#m{{height:60px}}s{{position:relative}}#t{{position:absolute;inset:0}}");
    let place = |css: &str, html: &str| boxes(css, &format!("<div id=m>{html}</div>"), "t");
    let whole = [[30.0, 0.0, 20.0, 60.0], [130.0, 0.0, 20.0, 40.0]];
    assert_eq!(place(&css, "aa <s>bb<br>cccc<br>cccc<br>cccc<br>ddddd<i id=t></i></s>"), whole);
    // The lines before the paragraph and after it count together as those that
    // have to stay in a column.
    assert_eq!(place(&css, "aa <s>bb<p>c</p>cccc<br>cccc<br>ddddd<i id=t></i></s>"), whole);
    // It starts with the first line, even if what is after that moves.
    let html = "aa <s>bb<br>bb<p style='break-inside:avoid;height:40px'>c</p>ddddd<i id=t></i></s>";
    assert_eq!(place(&css, html), [[30.0, 0.0, 20.0, 60.0], [130.0, 0.0, 20.0, 60.0]]);
    let rtl = format!("{css}#m{{direction:rtl}}");
    assert_eq!(
        place(&rtl, "aa <s>bb<br>cccc<br>cccc<br>cccc<br>ddddd<i id=t></i></s>"),
        [[150.0, 0.0, 50.0, 60.0], [50.0, 0.0, 50.0, 40.0]]
    );
}

#[test]
fn padding_stays_with_the_end_of_the_content() {
    let css = format!("{COLUMNS}b{{display:block;height:40px;contain:size}}#p{{padding-bottom:30px}}");
    let html = "<div id=m><div id=p><b></b><b id=t></b></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 0.0, 100.0, 40.0]]);
    assert_eq!(boxes(&css, html, "p"), [[0.0, 0.0, 100.0, 100.0], [100.0, 0.0, 100.0, 70.0]]);
    // Columns are never too short for it, nor for a margin at their start.
    let css = "#m{columns:2} b{display:block;height:50px;contain:size}";
    let height = |inner: &str| boxes(css, &format!("<div id=m>{inner}</div>"), "m")[0][3];
    assert_eq!(height("<div style='padding:25px 0'><b></b></div>"), 100.0);
    assert_eq!(height("<div style='margin-top:30px'><b></b></div>"), 80.0);
    assert_eq!(height("<b></b><b></b>"), 50.0);
}

#[test]
fn floats_move_to_another_column_alone() {
    let css = format!("{COLUMNS}p{{height:50px}}b{{float:left;width:9px;height:60px;break-inside:avoid}}");
    // Neither the box around it nor what is below has to go along.
    let html = "<div id=m><p></p><div id=o style='height:70px'><b id=t></b></div></div>";
    assert_eq!(boxes(&css, html, "t"), [[100.0, 0.0, 9.0, 60.0]]);
    assert_eq!(boxes(&css, html, "o"), [[0.0, 50.0, 100.0, 50.0], [100.0, 0.0, 100.0, 20.0]]);
    let html =
        "<div id=m><p></p><b></b><div id=t style='display:flow-root;width:200px;height:9px'></div></div>";
    assert_eq!(boxes(&css, html, "t")[0][1], 50.0);
}

/// Nobody has to look at every box to know how far plain text reaches.
#[test]
fn plain_content_is_simple() {
    let (_, tree) = run("", "<p>one <b>two</b></p><p>three<p><p></p>");
    let root = tree.root.unwrap();
    assert!(root.children.summary().is_simple);
    assert_eq!(root.children.summary().reach[3], 40.0);
    let (_, tree) = run("", "<p>one <i style='display: inline-block; transform: scale(2)'>two</i></p>");
    assert!(!tree.root.unwrap().children.summary().is_simple);
}

#[test]
fn content_goes_on_pages() {
    let all = |y, height| vec![[0.0, y, 200.0, height]];
    assert_eq!(
        paged("#t{height:250px}", "<div id=t></div>", "t"),
        [all(0.0, 100.0), all(0.0, 100.0), all(0.0, 50.0)]
    );
    // Breaks in columns say nothing about pages.
    let html = |at: &str| format!("<p style='break-after:{at}'>a</p><p id=t>b</p>");
    assert_eq!(paged("", &html("column"), "t"), [all(20.0, 20.0)]);
    assert_eq!(paged("", &html("page"), "t"), [vec![], all(0.0, 20.0)]);
    assert_eq!(paged("", &html("left"), "t"), [vec![], all(0.0, 20.0)]);
    // The second page is on the left, so there is an empty one.
    assert_eq!(paged("", &html("right"), "t"), [vec![], vec![], all(0.0, 20.0)]);
    assert_eq!(paged(":root{direction:rtl}", &html("verso"), "t"), [vec![], all(0.0, 20.0)]);
    // The margin at the end does not need a page.
    assert_eq!(paged("body{margin-bottom:9px}#t{height:100px}", "<div id=t></div>", "t"), [all(0.0, 100.0)]);
}

#[test]
fn pages_have_names() {
    let css = "#t{page:low;height:70px} b{display:block;page:low}";
    let all = |height| vec![[0.0, 0.0, 200.0, height]];
    // Another name needs another page, and those can have other sizes.
    let html = "<p>a</p><div id=t></div><p>c</p>";
    assert_eq!(paged(css, html, "t"), [vec![], all(50.0), all(20.0), vec![]]);
    // What is first in a box counts, and flex items do not.
    let html = "<p>a</p><section id=t><p style='page:x'>a</p></section>";
    assert_eq!(paged("", html, "t").len(), 2);
    let html =
        "<section><b>a</b></section><section style='display:flex;page:low'><p style='page:x'>a</p></section>";
    assert_eq!(paged(css, html, "t").len(), 1);
}

#[test]
fn what_cannot_be_cut_goes_across_pages() {
    let css = "#a{height:150px;contain:size} img{width:50px;height:230px;vertical-align:top}";
    let html = "<div id=a></div><p id=t>b</p>";
    assert_eq!(paged(css, html, "t"), [vec![], vec![[0.0, 50.0, 200.0, 20.0]]]);
    assert_eq!(paged(css, html, "a"), [vec![[0.0, 0.0, 200.0, 150.0]], vec![[0.0, -100.0, 200.0, 150.0]]]);
    let pages = paged(css, "<p>a</p><p><img id=t><br>b</p>", "t");
    let at = |y| vec![[0.0, y, 50.0, 230.0]];
    assert_eq!(pages, [vec![], at(0.0), at(-100.0), at(-200.0)]);
}

#[test]
fn fixed_boxes_are_on_all_pages() {
    let css =
        "#a{height:250px} #t{position:fixed;bottom:0;height:10px;width:10px} #u{position:absolute;bottom:0}";
    let html = "<div id=a><div id=t></div></div><p id=u>b</p>";
    assert_eq!(paged(css, html, "t"), vec![vec![[0.0, 90.0, 10.0, 10.0]]; 3]);
    // The containing block of others is the first page.
    assert_eq!(paged(css, html, "u"), [vec![[0.0, 80.0, 10.0, 20.0]], vec![], vec![]]);
}

#[test]
fn pages_of_vertical_text() {
    let css = ":root{writing-mode:vertical-rl} #t{width:250px}";
    let all = |x, width| vec![[x, 0.0, width, 100.0]];
    assert_eq!(paged(css, "<div id=t></div>", "t"), [all(0.0, 200.0), all(150.0, 50.0)]);
}

#[test]
fn there_are_not_too_many_pages() {
    assert!(paged("#t{height:1e9px}", "<div id=t></div>", "t").len() <= 1001);
    assert!(paged("#t{height:1e9px;contain:size}", "<div id=t></div>", "t").len() <= 1001);
    let many = "<p style='break-before:right'>a</p>".repeat(3000);
    assert!(paged("", &many, "t").len() <= 1001);
}

#[test]
fn headers_of_tables_repeat() {
    let css = "#c{columns:4;column-gap:0;column-fill:auto;height:100px}
        header{display:table-header-group;break-inside:avoid} footer{display:table-footer-group;break-inside:avoid}
        #h{height:15px} #f{height:10px} #t{height:150px}";
    let html = "<div id=c><div style='display:table;border-spacing:0 5px'><header><div id=h></div></header>
        <div id=t></div><footer><div id=f></div></footer></div></div>";
    let tops = |css: &str, id: &str| -> Vec<[f32; 2]> {
        boxes(css, html, id).iter().map(|[x, y, ..]| [*x, *y]).collect()
    };
    // The first gap is only there once.
    assert_eq!(tops(css, "h"), [[0.0, 5.0], [50.0, 0.0], [100.0, 0.0]]);
    assert_eq!(tops(css, "f"), [[0.0, 90.0], [50.0, 90.0], [100.0, 50.0]]);
    let heights: Vec<f32> = boxes(css, html, "t").iter().map(|[.., height]| *height).collect();
    assert_eq!(heights, [60.0, 65.0, 25.0]);
    // They have to stay whole, and take no more than a quarter.
    assert_eq!(tops(&format!("{css} header{{break-inside:auto}}"), "h").len(), 1);
    assert_eq!(tops(&format!("{css} #h{{height:26px}}"), "h").len(), 1);
    let pages = paged(
        "thead{break-inside:avoid} td{height:90px;padding:0}",
        "<table style='border-spacing:0'>
        <thead><tr><td id=t style='height:10px'><tbody><tr><td><tr><td><tr><td></table>",
        "t",
    );
    assert_eq!(pages, vec![vec![[0.0, 0.0, 0.0, 10.0]]; 3]);
}

#[test]
fn pictures_with_percentages_shrink() {
    let css = "#t{display:table} img{width:100%}";
    let html = |width: &str| format!("<div style='width:{width}'><div id=t><img id=i></div></div>");
    assert_eq!(boxes(css, &html("20px"), "i")[0][2], 20.0);
    // With enough room, they are as wide as they like.
    assert_eq!(boxes(css, &html("90px"), "i")[0][2], 40.0);
    // With vertical text, the width is what they see as their height.
    let vertical = format!("{css} img{{writing-mode:vertical-rl}}");
    assert_eq!(boxes(&vertical, &html("20px"), "i")[0][2], 40.0);
}

#[test]
fn controls_with_percentages_shrink() {
    let css = "body,input,p{margin:0} input{border:0;padding:0;font:20px a} #f{display:flex;width:150px}";
    let size = |html: &str| boxes(css, html, "a")[0][2];
    // Text has room for twenty letters, and ranges are 130 pixels wide.
    for kind in ["text", "range"] {
        let item = |own: &str| {
            size(&format!(
                "<div id=f><p style='flex:0 0 100px'></p><input id=a type={kind} style='{own}'></div>"
            ))
        };
        assert_eq!(item("width:100%"), 50.0, "{kind}");
        assert_eq!(item("width:calc(80px + 100%)"), 80.0, "{kind}");
        assert_eq!(item("width:120px"), 120.0, "{kind}");
        let around = |width: u32| {
            size(&format!(
                "<div style='width:{width}px'><div style='display:table'><input id=a type={kind} style='width:100%'></div></div>"
            ))
        };
        assert_eq!(around(20), 20.0, "{kind}");
        assert_eq!(around(90), 90.0, "{kind}");
    }
}

#[test]
fn fields_as_wide_as_what_is_around_them_stay_usable_in_forms() {
    let css = "body,input,p,dialog{margin:0} dialog{border:0;padding:0;max-width:none}
        input{border:0;padding:0;font:20px a;width:100%} table{border-spacing:0} td{padding:0}";
    let width = |room: u32, form: &str| {
        let html = format!("<!doctype html><div style='position:relative;width:{room}px'>{form}</div>");
        boxes(css, &html, "a")[0][2].round()
    };
    // Twenty letters fit in a field. Whatever shrinks to fit leaves it as wide as
    // that if there is room, and next to a label of 40 pixels it gets the rest.
    let label = "<p>aaaa</p>";
    for (form, roomy, narrow) in [
        ("<table><tr><td>aaaa<td><input id=a></table>".to_owned(), 200.0, 50.0),
        ("<div style='display:inline-block'><input id=a></div>".to_owned(), 200.0, 90.0),
        ("<div style='float:left'><input id=a></div>".to_owned(), 200.0, 90.0),
        ("<dialog open><input id=a></dialog>".to_owned(), 200.0, 90.0),
        (format!("<div style='display:flex'>{label}<input id=a></div>"), 560.0, 50.0),
        (format!("<div style='display:flex'>{label}<div><input id=a></div></div>"), 200.0, 50.0),
        (
            format!("<div style='display:grid;grid-template-columns:auto 1fr'><input id=a>{label}</div>"),
            200.0,
            50.0,
        ),
    ] {
        assert_eq!([width(600, &form), width(90, &form)], [roomy, narrow], "{form}");
    }
    // Only what asks for no width at all leaves it none.
    let none = "<table style='width:0'><tr><td><input id=a></table>";
    assert_eq!(width(600, none), 0.0);
}

#[test]
fn fields_that_are_inline_are_still_boxes_of_their_own() {
    let css = "body{margin:0} #a{display:inline;box-sizing:border-box;width:100%;height:40px;padding:12px;margin:0 0 20px}";
    for field in ["<input id=a>", "<select id=a><option>a</select>", "<textarea id=a></textarea>"] {
        let html = format!("<!doctype html><div style='width:400px'>{field}</div>");
        assert_eq!(boxes(css, &html, "a")[0][2..], [400.0, 40.0], "{field}");
    }
    // Others are as large as what is in them.
    let html = "<!doctype html><div style='width:400px'><b id=a></b></div>";
    assert_eq!(boxes(css, html, "a")[0][2], 24.0);
}

#[test]
fn columns_do_not_stretch_boxes_past_their_limit() {
    let css = "#c{columns:2;column-gap:0;column-fill:auto;width:100px;height:100px} #a{height:50px} #b{height:150px;contain:size}";
    let html = |style: &str| {
        format!("<div id=c><div id=t style='{style}'><div id=a></div><div id=b></div></div></div>")
    };
    for display in ["block", "flex;flex-direction:column", "grid"] {
        let of = |more: &str, id: &str| -> Vec<f32> {
            let pieces = boxes(css, &html(&format!("display:{display};{more}")), id);
            pieces.iter().map(|[.., height]| *height).collect()
        };
        // The second box starts in the second column and goes past its end.
        assert_eq!(of("", "t"), [100.0, 150.0], "{display}");
        assert_eq!(of("max-height:200px", "t"), [100.0, 100.0], "{display}");
        assert_eq!(of("max-height:220px", "t"), [100.0, 120.0], "{display}");
        assert_eq!(of("max-height:200px", "b"), [150.0], "{display}");
    }
}

#[test]
fn positioned_boxes_go_across_repeated_borders() {
    let css = "#c{columns:2;column-gap:0;column-fill:auto;width:100px;height:100px}
        #a{position:relative;box-decoration-break:clone;border:solid;border-width:20px 0;padding:10px;height:80px}
        #t{position:absolute;top:0;left:0;width:100%;height:180px}";
    let pieces = boxes(css, "<div id=c><div id=a><div id=t></div></div></div>", "t");
    assert_eq!(pieces, [[0.0, 20.0, 50.0, 80.0], [50.0, 0.0, 50.0, 100.0]]);
}

#[test]
fn lines_that_fit_nowhere_do_not_stay_together() {
    let css = "#c{columns:2;column-gap:0;column-fill:auto;width:100px;height:100px;line-height:0}
        #g{display:grid;grid-template-columns:25px 25px;grid-template-rows:130px} #t{align-self:end}
        i{display:inline-block;width:25px;height:60px}";
    let html = "<div id=c><div id=g><div></div><div id=t><i></i><i></i></div></div></div>";
    assert_eq!(boxes(css, html, "t"), [[25.0, 10.0, 25.0, 90.0], [75.0, 0.0, 25.0, 60.0]]);
}

#[test]
fn tables_repeat_their_borders() {
    let css = "body{margin:0} #a{box-decoration-break:clone;border:10px solid;border-spacing:0;width:100px} td{padding:0}
        #t{height:120px;border:5px solid}";
    let html = "<table id=a><tr><td><div id=t></div></table>";
    assert_eq!(paged(css, html, "a"), [[[0.0, 0.0, 100.0, 100.0]], [[0.0, 0.0, 100.0, 70.0]]]);
    let pieces = [[[10.0, 10.0, 80.0, 80.0]], [[10.0, 10.0, 80.0, 50.0]]];
    assert_eq!(paged(css, html, "t"), pieces);
    // A height is only the least that it has.
    assert_eq!(paged(&format!("{css} #a{{height:150px}}"), html, "t"), pieces);
}

#[test]
fn empty_boxes_with_a_height_do_not_take_all_of_a_table_to_the_next_page() {
    // <https://wpt.live/css/css-break/table/table-fragmentation-002c-print.html>
    let css = "body{margin:0} p{margin:0;height:20px} td{padding:0;border:10px solid} #t{height:60px}
        #a{box-decoration-break:clone;border:10px solid;border-spacing:10px;width:100px}";
    let html = "<p></p><table id=a><tr><td><div id=t></div></table>";
    // Pages are 100 high. The content starts below three edges, and the next page
    // repeats the border of the table.
    let tops = |id: &str| -> Vec<Vec<[f32; 2]>> {
        let pages = paged(css, html, id);
        pages.iter().map(|page| page.iter().map(|[_, y, _, height]| [*y, *height]).collect()).collect()
    };
    assert_eq!(tops("t"), [[[50.0, 40.0]], [[10.0, 20.0]]]);
    assert_eq!(tops("a"), [[[20.0, 80.0]], [[0.0, 60.0]]]);
}

#[test]
fn forced_breaks_end_what_stays_together() {
    let css = "body{margin:0} i,b{display:block;height:40px} #t{break-inside:avoid} b{break-before:page}";
    let pages = paged(css, "<i></i><div id=t><i></i><b></b></div>", "t");
    assert_eq!(pages, [[[0.0, 40.0, 200.0, 60.0]], [[0.0, 0.0, 200.0, 40.0]]]);
    // A row that ends with the page is on it.
    let css = "body{margin:0} table{border-spacing:0} td{padding:0;height:100px} #t{break-before:page}";
    let pages = paged(css, "<table><tr><td><tr id=t><td></table>", "t");
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1]);
    // Floats can ask for a page as well.
    let css =
        "body{margin:0} i{display:block;height:40px} #t{float:left;break-before:page;width:9px;height:9px}";
    assert_eq!(paged(css, "<i></i><div id=t></div>", "t"), [vec![], vec![[0.0, 0.0, 9.0, 9.0]]]);
}

#[test]
fn what_has_no_height_after_a_forced_break_makes_a_page() {
    let body = "<p style=height:20px;break-after:page></p><div id=t></div>";
    for css in ["p{margin:0}", "p{margin:0} body{margin:8px}"] {
        let tops: Vec<Vec<f32>> =
            paged(css, body, "t").iter().map(|page| page.iter().map(|rect| rect[1]).collect()).collect();
        assert_eq!(tops, [vec![], vec![0.0]], "{css}");
    }
}

#[test]
fn nothing_makes_no_pages() {
    let css = "body{margin:0} i{display:block;height:50px;margin-bottom:200px}";
    assert_eq!(paged(css, "<i></i><div id=t></div>", "t").len(), 1);
    let next = paged(css, "<i></i><div></div><div id=t>x</div>", "t");
    assert_eq!(next.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1]);
    // A margin that sticks out of a box does not make that any smaller.
    let css =
        "#c{columns:2;column-fill:auto;height:100px} i,b{display:block;height:50px} b{margin-bottom:10px}";
    let html = "<div id=c><i></i><div id=t><b></b><div></div></div></div>";
    assert_eq!(boxes(css, html, "t").iter().map(|[.., height]| *height).collect::<Vec<_>>(), [50.0]);
    // What is clipped does not need any either.
    let css = "#a{position:absolute;overflow:clip;width:9px;height:9px} #t{position:absolute;height:350px}";
    assert_eq!(paged(css, "x<div id=a><div id=t></div></div>", "t").len(), 1);
}

#[test]
fn floats_after_a_line_go_to_the_next_page() {
    let css =
        "body{margin:0;font-size:10px;line-height:20px} div{float:left;clear:left;width:50px;height:45px}
        .a{break-inside:avoid} .b{break-before:page}";
    let expected = [vec![[0.0, 20.0, 50.0, 45.0]], vec![[0.0, 0.0, 50.0, 45.0], [0.0, 45.0, 50.0, 45.0]]];
    for class in ["a", "b"] {
        let html = format!("<br><div id=t></div><div id=t class={class}></div><div id=t></div>");
        assert_eq!(paged(css, &html, "t"), expected, "{class}");
    }
}

/// Long pages have many of these. One more field should be worth it.
#[test]
fn fragments_are_small() {
    assert!(size_of::<Fragment>() <= 144, "{}", size_of::<Fragment>());
}

#[test]
fn safe_absolute_alignment_uses_the_original_containing_block() {
    let place = |container: &str, alignment: &str| {
        let css = format!(
            "#c{{position:relative;width:40px;height:40px;{container}}}
             #t{{position:absolute;inset:5px;margin:10px;width:30px;height:30px;
                 writing-mode:horizontal-tb;direction:ltr;place-self:{alignment}}}"
        );
        boxes(&css, "<div id=c><div id=t></div></div>", "t")[0]
    };
    assert_eq!(place("", "safe end")[..2], [10.0, 10.0]);
    assert_eq!(place("", "unsafe end")[..2], [-5.0, -5.0]);
    assert_eq!(place("writing-mode:vertical-rl;direction:rtl", "safe end")[..2], [0.0, 0.0]);
    // The margin box fits the original block but exceeds the space between insets.
    assert_eq!(place("width:55px;height:55px", "safe end")[..2], [10.0, 10.0]);
    assert_eq!(place("width:55px;height:55px", "safe center")[..2], [12.5, 12.5]);
}

#[test]
fn stretched_pictures_in_grids_keep_their_ratio() {
    // The picture is 40 by 20.
    let size = |rows: &str, item: &str| {
        let css = format!("#g{{display:grid;grid:{rows}}} #t{{{item}}}");
        boxes(&css, "<div id=g><img id=t></div>", "t")[0][2..].to_vec()
    };
    assert_eq!(size("60px / 100px", ""), [40.0, 20.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch"), [120.0, 60.0]);
    assert_eq!(size("10px / 100px", "align-self:stretch"), [20.0, 10.0]);
    assert_eq!(size("60px / 100px", "justify-self:stretch"), [100.0, 50.0]);
    assert_eq!(size("60px / 100px", "place-self:stretch"), [100.0, 60.0]);
    // An automatic margin leaves the width to the ratio.
    assert_eq!(size("60px / 200px", "place-self:stretch;margin-right:auto"), [120.0, 60.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;margin-top:auto"), [40.0, 20.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;margin:5px 0"), [100.0, 50.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;max-height:30px"), [60.0, 30.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;max-width:50px"), [50.0, 60.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;width:50px"), [50.0, 60.0]);
    assert_eq!(size("60px / 100px", "align-self:stretch;height:30px"), [60.0, 30.0]);
}

#[test]
fn known_rows_decide_how_wide_columns_have_to_be() {
    let width = |item: &str, html: &str| {
        let css =
            format!("#g{{display:inline-grid;grid-template-rows:50px}} img{{{item}}} #b{{height:100%}}");
        boxes(&css, &format!("<div id=g>{html}</div>"), "g")[0][2]
    };
    assert_eq!(width("", "<img>"), 40.0);
    assert_eq!(width("align-self:stretch", "<img>"), 100.0);
    assert_eq!(width("height:100%", "<img>"), 100.0);
    assert_eq!(width("max-height:20%", "<img>"), 20.0);
    assert_eq!(width("display:block;height:100%", "<div id=b><img></div>"), 100.0);
    // Items fill their row, so what is in them can refer to that.
    assert_eq!(width("display:block;height:100%", "<div><img></div>"), 100.0);
    assert_eq!(width("display:block;height:100%", "<div style=align-self:start><img></div>"), 40.0);
}

#[test]
fn percentages_of_a_row_decide_about_the_width_of_items() {
    let size = |rows: &str, item: &str| {
        let css = format!("#g{{display:grid;grid:{rows}}} #t{{{item}}}");
        boxes(&css, "<div id=g><img id=t></div>", "t")[0][2..].to_vec()
    };
    assert_eq!(size("50px / 100px", "height:100%"), [100.0, 50.0]);
    assert_eq!(size("20px / 100px", "max-height:50%"), [20.0, 10.0]);
    // The row is as high as the picture would be without a limit.
    assert_eq!(size("min-content / 100px", "max-height:50%"), [20.0, 10.0]);
    assert_eq!(size("50px / 100px", "height:50%;justify-self:stretch"), [100.0, 25.0]);
}

#[test]
fn pictures_only_hold_tracks_open_as_far_as_those_ask() {
    let areas = |grid: &str, item: &str| {
        let css = format!("#g{{display:inline-grid;{grid}}} img{{{item}}}");
        boxes(&css, "<div id=g><img></div>", "g")[0][2..].to_vec()
    };
    assert_eq!(areas("grid:auto / auto", ""), [40.0, 20.0]);
    // A track that ends at a fixed size is no larger than that.
    assert_eq!(areas("grid:minmax(auto,0) / minmax(auto,0)", ""), [0.0, 0.0]);
    assert_eq!(areas("grid:minmax(auto,5px) / minmax(auto,30px)", ""), [30.0, 5.0]);
    assert_eq!(areas("grid:auto / minmax(auto,30px)", "width:35px"), [35.0, 17.5]);
    // Pictures that follow the width of their track do not make it wider.
    let size = |item: &str| {
        let css = format!("#g{{display:grid;width:30px}} #t{{{item}}}");
        boxes(&css, "<div id=g><img id=t></div>", "t")[0][2..].to_vec()
    };
    assert_eq!(size("width:200%"), [60.0, 30.0]);
    assert_eq!(size("width:200%;height:100%"), [60.0, 30.0]);
    assert_eq!(size("max-width:100%"), [30.0, 15.0]);
    assert_eq!(size("width:80px;max-width:100%"), [30.0, 15.0]);
}

#[test]
fn flexible_rows_settle_once_the_height_is_known() {
    let rows = |css: &str, heights: &[f32]| {
        let html: String =
            heights.iter().map(|height| format!("<p class=t style=height:{height}px></p>")).collect();
        let css = format!("#g{{display:grid;{css}}} #e{{grid-row:-2;grid-column:2}}");
        let html = format!("<div id=g>{html}<p id=e></p></div>");
        [boxes(&css, &html, "g")[0][3], boxes(&css, &html, "e")[0][1], boxes(&css, &html, "e")[0][3]]
    };
    // Rows of 40 make a grid of 80, and that makes rows of 32.
    assert_eq!(rows("grid-template-rows:repeat(2,minmax(0,.4fr))", &[100.0]), [80.0, 32.0, 32.0]);
    let gap = "grid-template-rows:repeat(2,minmax(0,.4fr));row-gap:10px";
    assert_eq!(rows(gap, &[100.0]), [90.0, 42.0, 32.0]);
    assert_eq!(rows("grid-template-rows:1fr 1fr", &[30.0]), [60.0, 30.0, 30.0]);
    // A greatest height takes from flexible rows, but not from others.
    let most = "grid-template-rows:minmax(10px,1fr) minmax(10px,4fr);row-gap:33px;max-height:70px";
    assert_eq!(rows(most, &[0.0]), [70.0, 43.0, 27.0]);
    assert_eq!(rows("grid-template-rows:60px 40px;max-height:70px", &[0.0]), [70.0, 60.0, 40.0]);
    // Percentages go by the final height, whether or not the limit made it.
    assert_eq!(rows("grid-template-rows:20px 50%;max-height:40px", &[0.0]), [20.0, 20.0, 10.0]);
    assert_eq!(rows("grid-template-rows:60px 50%;max-height:40px", &[0.0]), [40.0, 60.0, 20.0]);
}

#[test]
fn relative_least_sizes_of_grid_items_go_before_their_content() {
    let area = |css: &str| {
        let css = format!(
            "#g{{display:grid;width:50px;height:50px;grid:auto / auto}} #i{{{css}}} p{{width:100px;height:100px}}\
             #e{{grid-area:1/1}} #i{{grid-area:1/1}}"
        );
        boxes(&css, "<div id=g><div id=i><p></p></div><div id=e></div></div>", "e")[0][2..].to_vec()
    };
    assert_eq!(area(""), [100.0, 100.0]);
    let min = "min-width:calc(100% + 60px);min-height:calc(100% + 60px)";
    assert_eq!(area(min), [60.0, 60.0]);
    let size = "width:calc(100% + 10px);height:calc(100% + 10px)";
    assert_eq!(area(size), [100.0, 100.0]);
    assert_eq!(area(&format!("{min};{size}")), [60.0, 60.0]);
    assert_eq!(area("min-width:10%;min-height:10%"), [50.0, 50.0]);
}

#[test]
fn automatic_repeats_go_by_the_limits_that_win() {
    // Where the last cell is, and how large the grid.
    let grid = |css: &str| {
        let css = format!(
            "#a{{width:120px;height:80px}} #g{{display:grid;grid:repeat(auto-fill,10px) / repeat(auto-fill,20px);{css}}}\
             #t{{grid-area:-2/-2}}"
        );
        let html = "<div id=a><div id=g><i id=t></i></div></div>";
        let ([x, y, ..], [_, _, width, height]) = (boxes(&css, html, "t")[0], boxes(&css, html, "g")[0]);
        [x, y, width, height]
    };
    assert_eq!(
        grid("float:left;max-width:20px;min-width:50px;max-height:10px;min-height:25px"),
        [20.0, 10.0, 50.0, 25.0]
    );
    assert_eq!(grid("width:min-content;max-width:50%;max-height:50%"), [40.0, 30.0, 60.0, 40.0]);
    assert_eq!(grid("width:max-content;max-width:50%;max-height:50%"), [40.0, 30.0, 60.0, 40.0]);
    assert_eq!(grid("float:left;max-width:50%;max-height:50%"), [40.0, 30.0, 60.0, 40.0]);
    // The limit has room for the padding too.
    let padded = "float:left;box-sizing:border-box;max-width:60px;padding:0 10px;max-height:10px";
    assert_eq!(grid(padded), [30.0, 0.0, 60.0, 10.0]);
    // A height of 30 makes it at least as wide, and that takes two columns.
    assert_eq!(grid("float:left;aspect-ratio:1;min-height:30px")[2..], [40.0, 40.0]);
}

#[test]
fn stretched_boxes_in_grids_follow_their_ratio() {
    let size = |item: &str| {
        let css = format!("#g{{display:grid;grid:60px / 100px}} #t{{aspect-ratio:1/2;{item}}}");
        boxes(&css, "<div id=g><p id=t></p></div>", "t")[0][2..].to_vec()
    };
    assert_eq!(size("align-self:stretch;justify-self:start"), [30.0, 60.0]);
    assert_eq!(size("place-self:stretch"), [100.0, 60.0]);
    assert_eq!(size("height:50%;justify-self:start"), [15.0, 30.0]);
    // Being told to goes before what is usual in the other direction.
    assert_eq!(size("align-self:stretch"), [30.0, 60.0]);
    assert_eq!(size(""), [100.0, 200.0]);
    // Lines that go down are as long as the row is high.
    let turned = |item: &str| size(&format!("writing-mode:vertical-lr;{item}"));
    assert_eq!(turned(""), [30.0, 60.0]);
    assert_eq!(turned("height:40px"), [20.0, 40.0]);
    assert_eq!(turned("height:50%"), [15.0, 30.0]);
    assert_eq!(turned("justify-self:stretch;height:40px"), [100.0, 40.0]);
    assert_eq!(turned("align-self:start;width:10px"), [10.0, 20.0]);
    assert_eq!(turned("width:10px;height:min-content"), [10.0, 20.0]);
    assert_eq!(turned("width:10px;height:1px;min-height:min-content"), [10.0, 20.0]);
}

#[test]
fn columns_of_grids_follow_boxes_that_got_wider_with_their_rows() {
    let across = |grid: &str, first: &str| {
        let css = format!("#g{{display:grid;grid:auto / auto auto;{grid}}} #t{{width:100px;height:5px}}");
        let html = format!("<div id=g>{first}<div id=o><p id=t></p></div></div>");
        let [x, _, width, _] = boxes(&css, &html, "o")[0];
        [x, width]
    };
    // The picture is 40 by 20.
    let tall = "width:400px;height:100px;justify-content:start";
    assert_eq!(across(tall, "<img style='height:100%'>"), [200.0, 100.0]);
    assert_eq!(across(tall, "<img style='align-self:stretch'>"), [200.0, 100.0]);
    assert_eq!(across(tall, "<div style='aspect-ratio:1;height:100%'></div>"), [100.0, 100.0]);
    // The row is as high as the first column was wide, which then grows once.
    let first = "<div style='aspect-ratio:1;align-self:stretch'><p style='width:50px'></p></div>";
    assert_eq!(across("width:400px", first), [237.5, 162.5]);
    // Boxes with a ratio only stretch if they are told to, so rows are nothing
    // to them otherwise: <https://drafts.csswg.org/css-grid/#grid-item-sizing>
    let first = "<div style='aspect-ratio:1'><p style='width:50px'></p></div>";
    assert_eq!(across("width:400px", first), [175.0, 225.0]);
}

#[test]
fn columns_of_grids_follow_what_got_wider_inside_boxes_with_their_rows() {
    // <https://wpt.live/css/css-grid/grid-items/grid-item-inline-contribution-002.html>
    let across = |grid: &str, first: &str| {
        let css = format!("img{{height:100%}} #g{{display:grid;{grid}}} #o{{height:100px;width:10px}}");
        let html = format!("<div id=g><div id=t style='{first}'><img></div><div id=o></div></div>");
        [boxes(&css, &html, "t")[0][2], boxes(&css, &html, "o")[0][0]]
    };
    let narrow = "width:0;grid:auto / auto auto";
    // The picture is 40 by 20, and 200 by 100 in the row.
    assert_eq!(across(narrow, "height:100%"), [200.0, 200.0]);
    assert_eq!(across(narrow, ""), [200.0, 200.0]);
    assert_eq!(across(narrow, "justify-self:center"), [200.0, 200.0]);
    assert_eq!(across(narrow, "justify-self:center;height:100%"), [200.0, 200.0]);
    // Without a height that it knows, the picture has its own.
    assert_eq!(across(narrow, "align-self:start"), [40.0, 40.0]);
    // Columns that do not follow what is in them stay.
    assert_eq!(across("width:0;grid:auto / 50px auto", ""), [50.0, 50.0]);
    // That is so in all grids in others.
    let css = "img{height:100%} section{display:grid;grid:auto / auto auto} #g{width:0} #o{height:100px;width:10px}";
    let depth = 4;
    let start = "<section><div><img></div>".repeat(depth);
    let html = format!("<div id=g>{start}<div id=o></div>{}</div>", "</section>".repeat(depth));
    assert_eq!(boxes(css, &html, "o")[0][0], 800.0);
}

#[test]
fn subgrids_in_subgrids_go_by_the_gap_right_around_them() {
    // <https://wpt.live/css/css-grid/subgrid/subgrid-baseline-005.html>
    let html = "<div><section><section id=s><i id=a></i><i id=b></i><i id=c></i><i id=d></i></section></section>\
                <b id=x></b><b id=y></b></div>";
    let place = |css: &str, id: &str| {
        let css = format!(
            "div,section{{display:grid}} div{{width:max-content;grid-template-columns:repeat(4,50px)}} \
             section{{grid-area:1/1/span 2/span 2;grid-template:subgrid/subgrid;gap:10px}} #s{{gap:20px}} \
             i,b{{display:block;height:20px;align-self:last baseline}}{css}"
        );
        boxes(&css, html, id)[0]
    };
    // Each subgrid takes five more at each side of the line between its rows.
    let known = "div{grid-template-rows:50px 50px}";
    assert_eq!(["a", "b", "x"].map(|id| place(known, id)[1]), [20.0; 3]);
    assert_eq!(["a", "b"].map(|id| place(known, id)[2]), [40.0; 2]);
    assert_eq!(["c", "d"].map(|id| place(known, id)[1]), [80.0; 2]);
}

#[test]
fn rows_are_no_higher_for_subgrids_that_share_columns_in_a_subgrid() {
    // <https://wpt.live/css/css-grid/subgrid/subgrid-baseline-007.html>
    let html = "<div><section><section id=s><i id=a></i><i id=b></i><i id=c></i><i id=d></i></section></section></div>";
    let css = "div,section{display:grid} div{width:max-content;grid-template-columns:repeat(2,50px)}\
               section{grid-area:1/1/span 2/span 2;grid-template:subgrid/subgrid;gap:10px} #s{gap:20px}\
               i{display:block;height:20px}";
    let place = |id: &str| boxes(css, html, id)[0];
    // Not all of the items are in one column.
    assert_eq!(place("s")[3], 60.0);
    assert_eq!(["a", "b", "c", "d"].map(|id| place(id)[1]), [0.0, 0.0, 40.0, 40.0]);
}

#[test]
fn safe_alignment_keeps_large_absolute_boxes_at_the_start_of_containers() {
    // <https://wpt.live/css/css-flexbox/abspos/flex-abspos-staticpos-align-self-safe-001.html>
    let place = |css: &str| {
        let css = format!(
            "div{{display:flex;position:relative;width:50px;height:50px}} \
             #t{{position:absolute;width:70px;height:70px;align-self:safe center}}{css}"
        );
        let [x, y, ..] = boxes(&css, "<div><p id=t></p></div>", "t")[0];
        [x, y]
    };
    assert_eq!(place(""), [0.0, 0.0]);
    assert_eq!(place("div{flex-direction:column}"), [0.0, 0.0]);
    assert_eq!(place("div{flex-direction:column;direction:rtl}"), [-20.0, 0.0]);
    assert_eq!(place("div{justify-content:safe center}"), [0.0, 0.0]);
    assert_eq!(place("div{display:grid;justify-items:safe end}"), [0.0, 0.0]);
    // It is in the middle if it fits, or does not ask for that.
    assert_eq!(place("#t{height:30px}"), [0.0, 10.0]);
    assert_eq!(place("#t{align-self:center}"), [0.0, -10.0]);
    // Its margins have to fit as well.
    assert_eq!(place("#t{height:40px;margin:10px 0}"), [0.0, 10.0]);
}

#[test]
fn safe_alignment_has_all_the_room_of_the_containing_block() {
    // <https://wpt.live/css/css-flexbox/abspos/flex-abspos-align-self-safe-outer-cb-003.tentative.html>
    let place = |css: &str| {
        let css = format!(
            "section{{position:relative;width:200px;height:100px;padding:20px 0 0 120px;box-sizing:border-box}} \
             div{{display:flex;flex-direction:column;width:50px;height:50px}} \
             #t{{position:absolute;width:60px;height:60px;align-self:safe center}}{css}"
        );
        let [x, y, ..] = boxes(&css, "<section><div><p id=t></p></div></section>", "t")[0];
        [x, y]
    };
    // The middle is 145, with 55 up to the closer side.
    assert_eq!(place(""), [115.0, 20.0]);
    assert_eq!(place("#t{width:110px}"), [90.0, 20.0]);
    assert_eq!(place("#t{width:120px}"), [90.0, 20.0]);
    assert_eq!(place("#t{align-self:center;width:120px}"), [85.0, 20.0]);
    assert_eq!(place("div{flex-direction:row}"), [120.0, 15.0]);
    // From the start there is room up to the end, and the other way around.
    assert_eq!(place("#t{align-self:safe end}"), [110.0, 20.0]);
    assert_eq!(place("#t{align-self:safe end;width:180px}"), [0.0, 20.0]);
}

#[test]
fn limits_of_absolute_boxes_stretch_between_their_insets() {
    // <https://wpt.live/css/css-sizing/stretch/stretch-max-block-size-001.html>
    let height = |css: &str| {
        let css = format!(
            "div{{position:relative;height:50px;padding:5px 0}} \
             #t{{position:absolute;margin:2px 0 3px;border:3px solid;width:30px;{css}}}"
        );
        boxes(&css, "<div><p id=t>a</p></div>", "t")[0][3]
    };
    for (insets, room) in [("top:0;bottom:0", 55.0), ("", 50.0), ("top:10px", 45.0), ("bottom:10px", 45.0)] {
        assert_eq!(height(&format!("height:90px;max-height:stretch;{insets}")), room, "{insets}");
        assert_eq!(height(&format!("height:1px;min-height:stretch;{insets}")), room, "{insets}");
    }
    assert_eq!(height("height:90px;max-height:stretch;bottom:57px"), 6.0);
    // What is up to the content only gets as high as that.
    assert_eq!(height("max-height:stretch;top:10px"), 26.0);
    assert_eq!(height("max-height:stretch;top:40px"), 15.0);
    assert_eq!(height("min-height:stretch;top:10px"), 45.0);
}

#[test]
fn turned_grid_items_have_lines_as_long_as_their_rows() {
    // <https://wpt.live/css/css-grid/alignment/grid-content-alignment-second-pass-001.html>
    let place = |css: &str| {
        let css = format!("#g{{display:grid;width:100px;height:40px;{css}}} #t{{writing-mode:vertical-lr}}");
        boxes(&css, "<div id=g><div id=t>aaaa aa</div></div>", "t")[0]
    };
    // Letters are half as wide as lines are high.
    assert_eq!(place(""), [0.0, 0.0, 100.0, 40.0]);
    assert_eq!(place("place-content:start"), [0.0, 0.0, 40.0, 40.0]);
    assert_eq!(place("place-content:center"), [30.0, 0.0, 40.0, 40.0]);
    assert_eq!(place("place-content:start;align-items:start"), [0.0, 0.0, 40.0, 40.0]);
    assert_eq!(place("place-content:start;height:200px"), [0.0, 0.0, 20.0, 70.0]);
    assert_eq!(place("place-content:start;height:200px;grid-auto-rows:min-content"), [0.0, 0.0, 40.0, 40.0]);
    // No line is shorter than the longest word.
    assert_eq!(place("place-content:start;height:30px"), [0.0, 0.0, 40.0, 40.0]);
}

#[test]
fn grids_are_as_wide_as_turned_items_in_their_rows() {
    // <https://wpt.live/css/css-grid/layout-algorithm/grid-intrinsic-size-with-orthogonal-items.html>
    let sizes = |css: &str| {
        let css = format!("#g{{display:inline-grid;height:60px;{css}}} #t{{writing-mode:vertical-lr}}");
        ["g", "t"].map(|id| {
            let found = boxes(&css, "<div id=g><div id=t>aaa aa a aaa aa a</div></div>", id)[0];
            [found[2], found[3]]
        })
    };
    assert_eq!(sizes(""), [[60.0, 60.0]; 2]);
    assert_eq!(sizes("grid:minmax(40px,80px)/auto"), [[60.0, 60.0]; 2]);
    assert_eq!(sizes("grid:minmax(auto,40px)/auto"), [[80.0, 60.0], [80.0, 40.0]]);
    assert_eq!(sizes("height:auto;min-height:0;grid:60px/auto"), [[60.0, 60.0]; 2]);
}

#[test]
fn absolute_boxes_are_aligned() {
    let place = |container: &str, item: &str| {
        let css = format!(
            "img{{display:block}} #c{{position:relative;width:100px;height:50px;{container}}} #t{{position:absolute;{item}}}"
        );
        boxes(&css, "<div id=c><div id=t><img></div></div>", "t")[0]
    };
    // Without a size of their own they fit their content, unless they stretch.
    assert_eq!(place("", "inset:0;place-self:center"), [30.0, 15.0, 40.0, 20.0]);
    assert_eq!(place("", "inset:0;place-self:end"), [60.0, 30.0, 40.0, 20.0]);
    assert_eq!(place("", "inset:0;place-self:stretch"), [0.0, 0.0, 100.0, 50.0]);
    assert_eq!(place("", "inset:0 10px 0 20px;justify-self:end"), [50.0, 0.0, 40.0, 50.0]);
    assert_eq!(place("direction:rtl", "inset:0;justify-self:start")[0], 60.0);
    assert_eq!(place("direction:rtl", "inset:0;justify-self:self-start;direction:ltr")[0], 0.0);
    assert_eq!(place("direction:rtl", "inset:0;justify-self:left")[0], 0.0);
    // Auto margins come first, and one side is not enough.
    assert_eq!(place("", "inset:0;margin:0 auto 0 0;justify-self:end")[0], 0.0);
    assert_eq!(place("", "left:5px;justify-self:end")[0], 5.0);
    // The axes are those of the containing block.
    assert_eq!(place("writing-mode:vertical-rl", "inset:0;align-self:start")[0], 60.0);
    assert_eq!(place("writing-mode:vertical-rl", "inset:0;justify-self:end")[1], 30.0);
    // What is too large stays inside for as long as it can.
    let wide = |css: &str| place("", &format!("inset:0 10px 0 20px;{css}"))[0];
    assert_eq!(wide("width:80px;justify-self:center"), 15.0);
    assert_eq!(wide("width:95px;justify-self:center"), 5.0);
    assert_eq!(wide("width:120px;justify-self:center"), 0.0);
    assert_eq!(wide("width:120px;justify-self:unsafe center"), -5.0);
}

#[test]
fn static_positions_are_aligned() {
    let place = |css: &str| {
        let css = format!(
            "#c{{width:100px;padding-top:30px}} #t{{position:absolute;width:40px;height:20px;{css}}}"
        );
        boxes(&css, "<div id=c><div id=t></div></div>", "t")[0]
    };
    assert_eq!(place("")[..2], [0.0, 30.0]);
    assert_eq!(place("place-self:center")[..2], [30.0, 20.0]);
    assert_eq!(place("place-self:end")[..2], [60.0, 10.0]);
}

#[test]
fn vertical_grids_place_positioned_children_in_their_areas() {
    let place = |grid: &str, item: &str| {
        let css = format!(
            "#g{{position:relative;display:grid;width:250px;height:250px;grid:150px 100px/100px 150px;{grid}}} \
             #t{{position:absolute;grid-area:2/2/3/3;width:10px;height:60px;{item}}}"
        );
        boxes(&css, "<div id=g><div id=t></div></div>", "t")[0]
    };
    let (lr, rl) = ("writing-mode:vertical-lr", "writing-mode:vertical-rl");
    let (start, end) = ("place-self:start", "place-self:end");
    assert_eq!(place(lr, start), [150.0, 100.0, 10.0, 60.0]);
    assert_eq!(place(lr, end), [240.0, 190.0, 10.0, 60.0]);
    assert_eq!(place(rl, start), [90.0, 100.0, 10.0, 60.0]);
    assert_eq!(place(rl, end), [0.0, 190.0, 10.0, 60.0]);
    // The columns count from the bottom.
    assert_eq!(place("writing-mode:vertical-lr;direction:rtl", start), [150.0, 90.0, 10.0, 60.0]);
    // Insets and percentages are those of the area too.
    assert_eq!(place(lr, "left:5px"), [155.0, 100.0, 10.0, 60.0]);
    assert_eq!(place(rl, "width:50%;height:50%"), [50.0, 100.0, 50.0, 75.0]);
    // Only a containing block has areas.
    assert_eq!(place("position:static;writing-mode:vertical-lr", "left:5px;top:6px")[..2], [5.0, 6.0]);
}

#[test]
fn positioned_boxes_deeper_in_a_grid_use_its_areas() {
    let place = |grid: &str, item: &str, own: &str| {
        let css = format!(
            "#o{{position:relative;width:150px}} \
             #g{{position:relative;display:grid;width:100px;height:100px;padding:10px;\
             grid:40px 60px/30px 70px;{grid}}} #i{{{item}}} \
             #t{{position:absolute;grid-area:2/2/3/3;{own}}}"
        );
        boxes(&css, "<div id=o><div id=g><div id=i><div id=t></div></div></div></div>", "t")[0]
    };
    assert_eq!(place("", "", "inset:0"), [40.0, 50.0, 70.0, 60.0]);
    assert_eq!(place("", "", "left:5px;top:6px;width:50%;height:50%"), [45.0, 56.0, 35.0, 30.0]);
    assert_eq!(place("", "", "right:5px;bottom:6px;width:10px;height:10px"), [95.0, 94.0, 10.0, 10.0]);
    assert_eq!(place("border:3px solid", "", "inset:0"), [43.0, 53.0, 70.0, 60.0]);
    // The place it has by itself stays, while the area decides its size.
    assert_eq!(place("", "", "width:50%;height:50%"), [10.0, 10.0, 35.0, 30.0]);
    // Lines that are not there count as those around the padding.
    assert_eq!(place("", "", "inset:0;grid-area:auto/2/auto/3"), [40.0, 0.0, 70.0, 120.0]);
    assert_eq!(place("", "", "inset:0;grid-area:auto"), [0.0, 0.0, 120.0, 120.0]);
    assert_eq!(place("", "", "inset:0;grid-area:5/5"), [0.0, 0.0, 120.0, 120.0]);
    // Columns and rows can go the other way, or across.
    assert_eq!(place("direction:rtl", "", "inset:0"), [10.0, 50.0, 70.0, 60.0]);
    let vertical = "writing-mode:vertical-rl";
    assert_eq!(place(vertical, "", "inset:0"), [10.0, 40.0, 60.0, 70.0]);
    assert_eq!(place(vertical, "writing-mode:horizontal-tb", "inset:0"), [10.0, 40.0, 60.0, 70.0]);
    assert_eq!(place("", vertical, "inset:0"), [40.0, 50.0, 70.0, 60.0]);
    // Areas do not count if something else is the containing block.
    assert_eq!(place("", "position:relative", "inset:0"), [10.0, 10.0, 30.0, 40.0]);
    assert_eq!(place("position:static", "", "inset:0"), [0.0, 0.0, 150.0, 120.0]);
    // The same goes for fixed boxes.
    assert_eq!(place("", "", "position:fixed;inset:0 auto auto 0;width:10px;height:10px")[..2], [0.0, 0.0]);
    assert_eq!(place("transform:scale(1)", "", "position:fixed;inset:0"), [40.0, 50.0, 70.0, 60.0]);
}

#[test]
fn positioned_children_of_a_grid_start_at_its_padding() {
    let place = |grid: &str, item: &str| {
        let css = format!(
            "#o{{position:relative;width:150px}} \
             #g{{position:relative;display:grid;width:100px;height:100px;padding:10px;\
             grid:40px 60px/30px 70px;{grid}}} #t{{position:absolute;width:10px;height:10px;{item}}}"
        );
        boxes(&css, "<div id=o><div id=g><div id=t></div></div></div>", "t")[0]
    };
    assert_eq!(place("", "")[..2], [0.0, 0.0]);
    assert_eq!(place("", "place-self:end")[..2], [110.0, 110.0]);
    assert_eq!(place("direction:rtl", "")[..2], [110.0, 0.0]);
    assert_eq!(place("", "width:100%;height:100%"), [0.0, 0.0, 120.0, 120.0]);
    assert_eq!(place("", "grid-row:1/2")[..2], [0.0, 10.0]);
    // Without a containing block of its own this is where the content starts.
    assert_eq!(place("position:static", "")[..2], [10.0, 10.0]);
    assert_eq!(place("position:static", "place-self:end")[..2], [100.0, 100.0]);
}

#[test]
fn positioned_boxes_in_grid_lanes_use_only_the_lanes() {
    let html = |inside: bool| {
        let own = "<div id=t></div>";
        if inside { format!("<div id=g><p>{own}</p></div>") } else { format!("<div id=g>{own}</div>") }
    };
    let place = |inside, grid: &str, item: &str| {
        let css = format!(
            "#g{{position:relative;display:grid-lanes;width:100px;height:100px;padding:10px;{grid}}} \
             #t{{position:absolute;grid-area:2/2/3/3;{item}}}"
        );
        boxes(&css, &html(inside), "t")[0]
    };
    let (columns, rows) = ("grid-template-columns:30px 70px", "grid-template-rows:40px 60px");
    for inside in [false, true] {
        assert_eq!(place(inside, columns, "inset:0"), [40.0, 0.0, 70.0, 120.0]);
        assert_eq!(place(inside, rows, "inset:0"), [0.0, 50.0, 120.0, 60.0]);
        assert_eq!(place(inside, &format!("{columns};direction:rtl"), "inset:0"), [10.0, 0.0, 70.0, 120.0]);
    }
    let corner = |grid: &str, item: &str| {
        let place = place(false, grid, &format!("width:10px;height:10px;{item}"));
        [place[0], place[1]]
    };
    assert_eq!(corner(columns, ""), [40.0, 0.0]);
    assert_eq!(corner(columns, "place-self:end"), [100.0, 110.0]);
    assert_eq!(corner(rows, "place-self:center"), [55.0, 75.0]);
    // Without a containing block of its own there are no areas.
    let outside = format!("{columns};position:static");
    assert_eq!(corner(&outside, ""), [10.0, 10.0]);
    assert_eq!(corner(&outside, "place-self:end"), [100.0, 100.0]);
}

#[test]
fn blocks_are_aligned() {
    let place = |container: &str, item: &str| {
        let css = format!("img{{display:block}} #c{{width:100px;{container}}} #t{{{item}}}");
        boxes(&css, "<div id=c><div id=t><img></div></div>", "t")[0]
    };
    assert_eq!(place("", "justify-self:center"), [30.0, 0.0, 40.0, 20.0]);
    assert_eq!(place("justify-items:end", ""), [60.0, 0.0, 40.0, 20.0]);
    assert_eq!(place("justify-items:end", "justify-self:normal")[2], 100.0);
    assert_eq!(place("", "justify-self:end;margin-right:10px")[0], 50.0);
    assert_eq!(place("", "justify-self:end;margin:auto")[0], 30.0);
    assert_eq!(place("direction:rtl", "justify-self:start")[0], 60.0);
    assert_eq!(place("", "justify-self:end;width:120px")[0], -20.0);
    assert_eq!(place("", "justify-self:safe end;width:120px")[0], 0.0);
    // Text by itself is not in a box that anyone asked to align.
    let text = boxes("#c{width:100px;justify-items:end}", "<div id=c><img id=t><p></p></div>", "t");
    assert_eq!(text[0][0], 0.0);
    let image =
        boxes("#c{width:100px} #t{display:block;justify-self:stretch}", "<div id=c><img id=t></div>", "t");
    assert_eq!(image[0][2..], [100.0, 50.0]);
}

#[test]
fn paths_place_boxes_in_their_containing_blocks() {
    // Where the middle of the box goes, and which way its lines go.
    let middle = |css: &str| {
        let css = format!(
            "#o {{ width: 80px; height: 60px; padding: 10px; border: 10px solid }}
             #t {{ width: 20px; height: 20px; {css} }}"
        );
        let html = "<div id=o><div id=t></div></div><svg><path id=p d='M 5 5 V 45' /></svg>";
        let (doc, tree) = run(&css, html);
        let mut at = None;
        fn find(
            fragment: &Fragment,
            [x, y]: [f32; 2],
            is: &dyn Fn(NodeId) -> bool,
            at: &mut Option<[f32; 4]>,
        ) {
            let corner = [x + fragment.rect.x, y + fragment.rect.y];
            if fragment.node.is_some_and(is) {
                let [a, b, c, d, e, f] = fragment.transform().unwrap();
                *at = Some([corner[0] + a * 10.0 + c * 10.0 + e, corner[1] + b * 10.0 + d * 10.0 + f, a, b]);
            }
            fragment.children.iter().for_each(|child| find(child, corner, is, at));
        }
        let is = |node: NodeId| doc.element(node).is_some_and(|e| e.attr("id") == Some("t"));
        find(tree.root.as_ref().unwrap(), [0.0; 2], &is, &mut at);
        at.unwrap().map(|n| (n * 100.0).round() / 100.0 + 0.0)
    };
    assert_eq!(middle("offset-path: ray(90deg); offset-distance: 20px"), [80.0, 50.0, 1.0, 0.0]);
    assert_eq!(middle("offset-path: ray(180deg) padding-box; offset-distance: 100%"), [60.0, 90.0, 0.0, 1.0]);
    let rest = "offset-distance: 20px; offset-rotate: 0deg";
    assert_eq!(
        middle(&format!("offset-path: ray(90deg at 0 0) content-box; {rest}")),
        [40.0, 20.0, 1.0, 0.0]
    );
    assert_eq!(
        middle(&format!("offset-path: ray(90deg); offset-position: auto; {rest}")),
        [40.0, 20.0, 1.0, 0.0]
    );
    // These start at the corner of the box itself.
    assert_eq!(middle("offset-path: path('M 0 0 H 40'); offset-distance: 50%"), [40.0, 20.0, 1.0, 0.0]);
    assert_eq!(middle("offset-path: url(#p); offset-distance: 10px"), [25.0, 35.0, 0.0, 1.0]);
    assert_eq!(middle("offset-path: url(#nothing); offset-distance: 10px"), [20.0, 20.0, 1.0, 0.0]);
    // Others are in the box around it.
    assert_eq!(middle("offset-path: circle(30px); offset-distance: 25%"), [60.0, 80.0, -1.0, 0.0]);
    assert_eq!(middle("offset-path: border-box; offset-distance: 130px"), [120.0, 10.0, 0.0, 1.0]);
    assert_eq!(
        middle("offset-path: border-box; position: absolute; offset-distance: 10px"),
        [10.0, 0.0, 1.0, 0.0]
    );
    // An anchor goes there instead of the middle, and the list comes last.
    let line = "offset-path: path('M 0 0 H 40'); offset-anchor: left top";
    assert_eq!(middle(line), [30.0, 30.0, 1.0, 0.0]);
    assert_eq!(
        middle(&format!("{line}; transform: translateX(5px); translate: 0 7px")),
        [35.0, 37.0, 1.0, 0.0]
    );
}

#[test]
fn large_grids_place_items_like_small_ones() {
    let place = |grid: &str, item: &str, body: &str| {
        let css = format!("#g{{display:grid;width:200px;{grid}}} #t{{{item}}}");
        boxes(&css, &format!("<div id=g>{body}</div>"), "t")[0]
    };
    let one = "<div id=t></div>";
    let grid = "gap:1px;grid:repeat(5000,1px 3px)/repeat(9999,10px)";
    assert_eq!(place(grid, "grid-area:9999/9000/10001/span 2", one), [98989.0, 29994.0, 21.0, 5.0]);
    assert_eq!(place("grid-auto-rows:1px 2px", "grid-row:5000", one), [0.0, 7498.0, 200.0, 2.0]);
    let grid = "height:1000px;grid-template-rows:repeat(500,1fr)";
    assert_eq!(place(grid, "grid-row:251", one), [0.0, 500.0, 200.0, 2.0]);
    let grid = "grid-template-columns:repeat(1000,[a] 2px [b])";
    assert_eq!(place(grid, "grid-column:a 700;height:5px", one), [1398.0, 0.0, 2.0, 5.0]);
    let grid = "width:600px;justify-content:end;grid-template-columns:repeat(auto-fit,1px)";
    assert_eq!(place(grid, "height:5px", &format!("<p></p>{one}")), [599.0, 0.0, 1.0, 5.0]);
    let inner = "<div style='display:grid;grid-column:2/span 900;grid-template-columns:subgrid'>";
    let grid = "grid-template-columns:repeat(1000,2px)";
    let last = place(grid, "grid-column:-2/-1;height:5px", &format!("{inner}{one}</div>"));
    assert_eq!(last, [1800.0, 0.0, 2.0, 5.0]);
    // One item over nearly everything leaves the last column free.
    let grid = "grid:repeat(2000,1px)/repeat(2000,1px)";
    let wide = "<p style='grid-area:1/1/2001/2000'></p>";
    assert_eq!(place(grid, "", &format!("{wide}{one}")), [1999.0, 0.0, 1.0, 1.0]);
}

#[test]
fn far_away_lanes_and_gap_rules_have_a_limit() {
    let one = "<div id=g><div id=t></div></div>";
    let item = "#t{width:1px;height:5px;grid-column:8000}";
    let grid = "#g{width:200px;grid-template-columns:repeat(9000,1px);display:";
    assert_eq!(boxes(&format!("{grid}grid}}{item}"), one, "t")[0][0], 7999.0);
    assert_eq!(boxes(&format!("{grid}grid-lanes}}{item}"), one, "t")[0][0], 1009.0);
    // As many tracks as there are items are always there.
    let list = format!("<div id=g>{}<div id=t></div></div>", "<p></p>".repeat(1500));
    let css = "#g{display:grid;grid-auto-rows:1px;row-rule:1px solid} p{margin:0}";
    assert_eq!(boxes(css, &list, "t")[0][1], 1500.0);
    let css = "#g{display:grid;grid:repeat(9000,1px)/repeat(9000,1px);gap:1px;row-rule:1px solid;\
               column-rule:1px solid;rule-break:intersection}";
    assert_eq!(gap_lines(css, one).len(), 2 * 1009);
    let css = css.replace("9000", "50");
    assert_eq!(gap_lines(&css, one).len(), 2 * 49 * 50);
}

#[test]
fn markers_can_have_other_cases() {
    let first = |css: &str| {
        let (_, tree) = run(css, "<ol><li>b</ol>");
        let mut found = String::new();
        first_text(tree.root.as_ref().unwrap(), &mut found);
        found.trim_end().to_owned()
    };
    let css = "ol { list-style: inside lower-alpha }";
    assert_eq!(first(css), "a.");
    assert_eq!(first(&format!("{css} ol {{ text-transform: uppercase }}")), "a.");
    assert_eq!(first(&format!("{css} li::marker {{ text-transform: uppercase }}")), "A.");
}

/// The first text in a fragment.
fn first_text(fragment: &Fragment, found: &mut String) {
    if let (FragmentContent::Text { text, .. }, true) = (&fragment.content, found.is_empty()) {
        found.push_str(text);
    }
    fragment.children.iter().for_each(|child| first_text(child, found));
}

#[test]
fn first_letters_can_be_several_lines_high() {
    // Capitals are three quarters of a letter, so four lines of 20px have 60px
    // and the 15px of the first one.
    let css = |value: &str| format!("p::first-letter {{ initial-letter: {value}; font-size: 7px }}");
    let html = "<p>abc<br>d<br>e<br>f<br>g<br>h";
    let rest = |x: f32, y: f32| {
        let lines = [(20.0, x), (10.0, x), (10.0, x), (10.0, x), (10.0, x), (10.0, 0.0)];
        lines.iter().enumerate().map(|(i, (width, x))| [*x, y + 20.0 * i as f32, *width, 20.0]).collect()
    };
    let letter = [0.0, 0.0, 50.0, 100.0];
    let all: Vec<_> = [vec![letter], rest(50.0, 0.0)].concat();
    assert_eq!(texts(&css("4"), html), all);
    assert_eq!(texts(&css("4").replace("initial", "-webkit-initial"), html), all);
    // The text starts below what sticks out.
    assert_eq!(texts(&css("4 raise"), "<p>abc"), [letter, [50.0, 60.0, 20.0, 20.0]]);
    assert_eq!(texts(&css("4 2"), "<p>abc"), [letter, [50.0, 40.0, 20.0, 20.0]]);
    // It stays at the top if it is not as high as what it sinks into.
    assert_eq!(texts(&css("4 5"), "<p>abc"), [letter, [50.0, 0.0, 20.0, 20.0]]);
    // What sticks out is not trimmed, but does not count either.
    let trimmed = format!("{} p {{ text-box-trim: trim-start }}", css("4 2"));
    assert_eq!(texts(&trimmed, "<p>abc"), [[0.0, -40.0, 50.0, 100.0], [50.0, 0.0, 20.0, 20.0]]);
    let indented = format!("{} p {{ text-indent: 10px }}", css("4"));
    assert_eq!(texts(&indented, "<p>abc"), [[10.0, 0.0, 50.0, 100.0], [60.0, 0.0, 20.0, 20.0]]);
    let own = format!("{indented} p {{ float: left }}");
    assert_eq!(boxes(&own, "<p id=t>abc", "t")[0][2], 80.0);
    // Another one is not beside it, but other text is.
    let html = "<p>ab<p>cd";
    let second = [[0.0, 100.0, 50.0, 100.0], [50.0, 100.0, 10.0, 20.0]];
    assert_eq!(texts(&css("4"), html), [vec![letter, [50.0, 0.0, 10.0, 20.0]], second.to_vec()].concat());
    let last = [50.0, 20.0, 10.0, 20.0];
    assert_eq!(texts(&css("4"), "<p>ab<div>c"), [letter, [50.0, 0.0, 10.0, 20.0], last]);
    // Floats are not larger because of this.
    let floating = format!("{} p::first-letter {{ float: left }}", css("4"));
    assert_eq!(texts(&floating, "<p>ab")[0][3], 7.0);
}

#[test]
fn fields_for_files_have_a_button() {
    // "Choose File" has 11 letters, and "No file chosen" has 14. Every word is a text.
    let css = "#t { all: unset; display: block; font-size: 20px; white-space: pre }";
    let html = "<input type=file id=t>";
    let button = "display: inline-block; border: 0; margin: 0; padding: 0 5px";
    let places = |css: &str| texts(css, html).iter().map(|text| (text[0], text[2])).collect::<Vec<_>>();
    let of = |own: &str| places(&format!("{css} #t::file-selector-button {{ {button}; {own} }}"));
    assert_eq!(of(""), [(5.0, 70.0), (75.0, 40.0), (120.0, 30.0), (150.0, 50.0), (200.0, 60.0)]);
    assert_eq!(of("display: none"), [(0.0, 30.0), (30.0, 50.0), (80.0, 60.0)]);
    assert_eq!(of("float: right; width: 60px; overflow: hidden").last(), Some(&(80.0, 60.0)));
    let old = format!("{css} #t::-webkit-file-upload-button {{ {button}; padding: 0 }}");
    assert_eq!(places(&old), [(0.0, 70.0), (70.0, 40.0), (110.0, 30.0), (140.0, 50.0), (190.0, 60.0)]);
}

#[test]
fn first_letters_have_the_punctuation_around_them() {
    // It is twice as large as the rest, and every word is a text.
    let first = |text: &str| {
        let all = texts("p::first-letter{font-size:40px}", &format!("<p>{text}"));
        all.iter().filter(|text| text[3] == 40.0).map(|text| text[2] / 20.0).sum::<f32>()
    };
    for (text, length) in [
        ("«\u{a0}Test", 3.0),
        ("\u{201c} Test", 3.0),
        ("(T)est", 3.0),
        ("T(est)", 1.0),
        ("T–est", 1.0),
        ("T\u{a0}»est", 1.0),
        ("T\u{2003}.est", 3.0),
        ("T.\u{2003}est", 2.0),
        ("T\u{300}!\u{300}est", 4.0),
        // Hindi writes several consonants as one.
        ("\u{938}\u{94d}\u{925}\u{932}", 3.0),
    ] {
        assert_eq!(first(text), length, "{text}");
    }
    // Only one text is looked at.
    assert_eq!(lengths("p::first-letter{color:red}", "<p><b>“</b>abc"), [1, 3]);
    let sizes = texts("p::first-letter{font-size:40px}", "<p><b>“</b>abc");
    assert_eq!(sizes.iter().map(|text| text[3]).collect::<Vec<_>>(), [40.0, 20.0]);
}

#[test]
fn markers_without_content_are_not_there() {
    let css =
        |content: &str| format!("li {{ list-style: inside decimal }} ::marker {{ content: {content} }}");
    assert_eq!(lengths(&css("none"), "<li>abc"), [3]);
    assert_eq!(lengths(&css("'ab'"), "<li>abc"), [2, 3]);
}

#[test]
fn large_first_letters_are_next_to_floats() {
    let css = "p { margin: 0 } p::first-letter { initial-letter: 2 } i { float: left; clear: left; width: 30px; height: 20px }";
    let letter = |html: &str| texts(css, html)[0];
    let alone = letter("<p>ab");
    // It stays on its line, next to all of those that it is beside.
    let [x, y, ..] = letter("<p><i></i><i style='width: 40px'></i>ab");
    assert_eq!([x, y], [40.0, alone[1]]);
    // Floats on its side go below it, but lines do not.
    let bottom = alone[1] + alone[3];
    let place = boxes(css, "<p>ab<br><i id=t></i>cd", "t")[0];
    assert!(place[0] == 0.0 && place[1] >= bottom.min(40.0), "{place:?} {alone:?}");
    // It sinks into more lines than it is high.
    let css = "p { margin: 0 } p::first-letter { initial-letter: 2 3 }";
    let all = texts(css, "<p>ab<br>c<br>d<br>e");
    assert_eq!(all[0], alone);
    assert!(all[1..4].iter().all(|text| text[0] == alone[2]), "{all:?}");
    assert_eq!(all[4][0], 0.0);
}

#[test]
fn text_of_missing_pictures_scrolls_in_all_of_the_box() {
    let css = "#t{display:block;width:60px;height:40px;padding:10px;border:5px solid;overflow:scroll}";
    let (_, tree) = run(css, "<img id=t alt=abc>");
    let mut found = Vec::new();
    clips(tree.root.as_ref().unwrap(), &mut found);
    assert_eq!(found, [[5.0, 5.0, 80.0, 60.0]]);
}

#[test]
fn large_first_letters_are_painted_as_large_in_vertical_text() {
    fn sizes(fragment: &Fragment, found: &mut Vec<f32>) {
        if matches!(fragment.content, FragmentContent::Text { .. }) {
            found.push(fragment.style.font_size);
        }
        fragment.children.iter().for_each(|child| sizes(child, found));
    }
    for writing in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-lr"] {
        let css = format!("p {{ writing-mode: {writing} }} p::first-letter {{ initial-letter: 4 }}");
        let (_, tree) = run(&css, "<p>abc");
        let mut found = Vec::new();
        sizes(tree.root.as_ref().unwrap(), &mut found);
        assert_eq!(found, [100.0, 20.0], "{writing}");
    }
}

#[test]
fn items_fill_a_row_with_a_height_whatever_is_in_them() {
    let place = |css: &str, id: &str| {
        let css = format!(
            "main{{display:flex;width:200px;height:100px}} section{{width:50px}} \
             #in{{width:10px;height:50%}} #high{{height:30px}}{css}"
        );
        let html = "<main><section id=a><div id=in></div><div id=high></div></section>\
                    <section id=b><p>a</p></section></main>";
        let [_, y, _, height] = boxes(&css, html, id)[0];
        [y, height]
    };
    for css in ["", "#high{height:400px}", "main{justify-content:end}", "main{flex-direction:row-reverse}"] {
        assert_eq!(
            [place(css, "a"), place(css, "in"), place(css, "b")],
            [[0.0, 100.0], [0.0, 50.0], [0.0, 100.0]]
        );
    }
    // Margins, borders and limits count as always.
    assert_eq!(place("#a{margin:10px 0 20px}", "a"), [10.0, 70.0]);
    assert_eq!(place("#a{margin:10px 0 20px}", "in"), [10.0, 35.0]);
    assert_eq!(place("#a{padding:5px 0;border-top:10px solid}", "in"), [15.0, 40.0]);
    assert_eq!(place("#a{max-height:40px}", "a"), [0.0, 40.0]);
    assert_eq!(place("#a{max-height:40px}", "in"), [0.0, 20.0]);
    assert_eq!(place("#a{min-height:140px}", "in"), [0.0, 70.0]);
    assert_eq!(place("main{flex-wrap:wrap-reverse}", "a"), [0.0, 100.0]);
    // What is not stretched is as high as its content.
    assert_eq!(place("#a{margin:auto 0}", "a"), [35.0, 30.0]);
    assert_eq!(place("#a{align-self:end}", "a"), [70.0, 30.0]);
    assert_eq!(place("main{height:auto}", "a"), [0.0, 30.0]);
    // Boxes in such a box fill it in turn, and only the text decides where lines end.
    let css = "main{display:flex;width:200px;height:100px} section{flex:1;display:flex;flex-direction:column} \
               div{flex:1;overflow:auto}";
    let html = "<main><section><p id=p>a b</p><div id=t><p id=l>a b c</p></div></section></main>";
    let [p, t, l] = ["p", "t", "l"].map(|id| boxes(css, html, id)[0]);
    assert_eq!((t[1], t[1] + t[3], l[1]), (p[3], 100.0, t[1]));
}
