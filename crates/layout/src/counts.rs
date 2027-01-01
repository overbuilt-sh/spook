//! Counts work in tests, which should grow with the content and not faster.
//! Outside of those this does nothing.

#[cfg(test)]
#[path = "../tests/fonts/mod.rs"]
mod fonts;

/// What is counted.
#[derive(Clone, Copy)]
pub enum Work {
    /// Sizing the tracks of a grid in one direction.
    Tracks,
    /// Finding a natural width that is not known yet.
    Width,
    /// Looking into a subgrid for what matters to the grid around it.
    Search,
    /// Handing the baseline of a track on to a subgrid.
    Baseline,
    /// Looking up which boxes a line has.
    Line,
    /// Working out which margins end up at the top of a box.
    Margins,
    /// Sizing the columns of a grid again now that the height of its rows is known.
    Again,
    /// Comparing a place in a text with where a box in it ends.
    Box,
    /// Going on to the next piece of a box that repeats its borders.
    Piece,
    /// Laying out what is in a turned box.
    Turn,
    /// Shaping text of several elements as a whole.
    Join,
    /// Finding the place of an absolutely positioned box.
    Place,
    /// Cutting the text of a box into words and shaping these.
    Text,
}

#[cfg(not(test))]
#[inline(always)]
pub fn count(_: Work) {}

#[cfg(test)]
thread_local! {
    static COUNTS: [std::cell::Cell<usize>; 13] = Default::default();
}

#[cfg(test)]
pub fn count(work: Work) {
    COUNTS.with(|counts| counts[work as usize].set(counts[work as usize].get() + 1));
}

#[cfg(test)]
mod tests {
    use super::fonts::FixedFont;
    use super::{COUNTS, Work};
    use crate::{Boxes, Input, Pending, Sources, layout, layout_again};
    use spook_css::{StyleEngine, Viewport, parse_stylesheet};
    use spook_dom::{Document, NodeData, NodeId};
    use spook_text::{Contact, FontMetrics, FontRequest, ShapedText, TextShaper};
    use std::sync::Arc;

    /// A font whose letters all move closer to the next one.
    struct JoiningFont;

    impl TextShaper for JoiningFont {
        fn metrics(&self, font: &FontRequest) -> FontMetrics {
            FixedFont.metrics(font)
        }

        fn shape_in(&self, font: &FontRequest, text: &str, rtl: Option<bool>) -> Arc<ShapedText> {
            FixedFont.shape_in(font, text, rtl)
        }

        fn contact(&self, _: &FontRequest, _: [&str; 2], _: bool) -> Contact {
            Contact::Near
        }
    }

    /// How much of this it takes to lay out a page.
    fn count(work: Work, css: &str, body: &str) -> usize {
        count_with(&FixedFont, work, css, body)
    }

    fn count_with(shaper: &dyn TextShaper, work: Work, css: &str, body: &str) -> usize {
        let document = spook_html::parse(&format!("<!doctype html>{body}"));
        let viewport = Viewport::screen(200.0, 100.0);
        let reset = "body,p,div{margin:0} body{font-size:20px}";
        let sheets = [parse_stylesheet(reset).into(), parse_stylesheet(css).into()];
        let root = document.root();
        let styles = StyleEngine::new(sheets)
            .style(&document, (root, None), viewport, &|font, unit| FixedFont.unit(font, unit));
        COUNTS.with(|counts| counts.iter().for_each(|count| count.set(0)));
        layout(&Input {
            document: &document,
            root,
            styles: &styles,
            counter_styles: &Default::default(),
            viewport,
            sources: Sources { shaper, pictures: &|_| None, foreign: &|_, _| None, draw: &|_| None },
            scrolls: None,
        });
        COUNTS.with(|counts| counts[work as usize].get())
    }

    /// How many times as much it takes for more content.
    fn growth(work: Work, css: &str, body: &dyn Fn(usize) -> String, sizes: [usize; 2]) -> f32 {
        let [few, many] = sizes.map(|size| count(work, css, &body(size)));
        assert!(few > 0, "nothing was counted");
        many as f32 / few as f32
    }

    /// Boxes inside each other, each of which starts with something.
    fn nested(start: &str, inside: &str, depth: usize) -> String {
        format!(
            "<div>{}{inside}{}</div>",
            format!("<section>{start}").repeat(depth),
            "</section>".repeat(depth)
        )
    }

    #[test]
    fn text_is_not_cut_again_after_it_was_measured() {
        let page =
            |text: &str| format!("<main><section>{}</section></main>", format!("<p>{text}</p>").repeat(9));
        let cut = |css: &str, text: &str| {
            let css = format!("main{{display:flex}} section{{flex:1;white-space:break-spaces}} {css}");
            count(Work::Text, &css, &page(text))
        };
        assert_eq!(cut("", "some text and <b>more</b> of it<br>here"), 9);
        assert_eq!(cut("p{overflow-wrap:break-word} b{padding:3px}", "some <b>text</b>"), 9);
        // These are not the same in a box of another width, or cut elsewhere.
        assert_eq!(cut("b{padding:3%}", "some <b>text</b>"), 18);
        assert_eq!(cut("p{overflow-wrap:anywhere}", "some text"), 18);
        assert_eq!(cut("", "some\ttext"), 18);
        // Nor if both the smallest and the largest width count.
        let sized = |css: &str, text: &str| {
            let css = format!("section{{width:150px}} p{{width:fit-content;min-width:min-content}} {css}");
            count(Work::Text, &css, &page(text))
        };
        assert_eq!(sized("", "some text and <b>more</b> of it<br>here"), 9);
        assert!(sized("p{overflow-wrap:anywhere}", "some text") > 9);
    }

    #[test]
    fn items_that_fill_a_row_are_not_measured_first() {
        let body = format!("<main><section>{}</section></main>", "<p>some text</p>".repeat(9));
        let cut = |css: &str| {
            let css = format!(
                "body{{display:flex;height:100px}} main{{flex:1;display:flex;flex-direction:column}} \
                 section{{flex:1;overflow:auto}} {css}"
            );
            count(Work::Text, &css, &body)
        };
        assert_eq!(cut(""), 9);
        // Here the height of the text counts.
        assert!(cut("body{height:auto}") > 9);
    }

    #[test]
    fn nested_subgrids_do_not_double_the_work() {
        let css = "div,section{display:grid} section{grid-template:subgrid/subgrid;align-items:baseline}";
        let body = |depth: usize| nested("<p>a</p>", "", depth);
        // It would be 256 times as much if it doubled with each. Every box also
        // tries rows of its own for those inside, so it is more than three times.
        for work in [Work::Tracks, Work::Width] {
            let growth = growth(work, css, &body, [4, 12]);
            assert!(growth <= 40.0, "{growth} times as much");
        }
    }

    #[test]
    fn shared_baselines_do_not_size_the_columns_of_subgrids_again() {
        let body = "<div><section><p>a</p><p>a</p></section></div>";
        let sized = |how: &str| {
            let css = "div,section{display:grid} section{grid-template-rows:subgrid;align-items:";
            count(Work::Tracks, &format!("{css}{how}}}"), body)
        };
        assert_eq!(sized("baseline"), sized("start"));
    }

    #[test]
    fn grids_size_their_columns_again_once_however_deep_they_are() {
        let css = "section{display:grid;grid:auto/auto auto} b{display:block;height:100%;aspect-ratio:2}
                   i{display:block;height:40px}";
        let body = |depth: usize| nested("<p><b></b></p>", "<i></i>", depth);
        // Every grid is laid out with and without knowing its height. It would be
        // more than 200 times as much if it doubled with each.
        let more = growth(Work::Again, css, &body, [4, 12]);
        assert!(more <= 5.0, "{more} times as much");
        let more = growth(Work::Tracks, css, &body, [4, 12]);
        assert!(more <= 8.0, "{more} times as much");
        // Next to each other, there is one for each.
        let beside = |count: usize| nested("<p><b></b></p>", "<i></i>", 1).repeat(count);
        assert_eq!([1, 7].map(|count| self::count(Work::Again, css, &beside(count))), [1, 7]);
    }

    #[test]
    fn nested_grids_with_turned_items_do_not_double_the_work() {
        let css = "section{display:grid;grid:auto/auto auto} p{writing-mode:vertical-rl}";
        let body = |depth: usize| nested("<p>a b</p>", "<i>a b</i>", depth);
        // It would be 256 times as much if it doubled with each.
        for work in [Work::Again, Work::Tracks, Work::Width] {
            let growth = growth(work, css, &body, [4, 12]);
            assert!(growth <= 40.0, "{growth} times as much");
        }
        // Without any there is nothing to do again, however deep.
        let css = "section{display:grid;grid:auto/auto auto}";
        assert_eq!(count(Work::Again, css, &body(12)), 0);
    }

    #[test]
    fn turned_boxes_in_each_other_do_not_double_the_work() {
        // Each level is turned against the one around it, with text that wraps.
        let body = |depth: usize| {
            let level = |at: usize| {
                let writing = if at % 2 == 0 { "vertical-rl" } else { "horizontal-tb" };
                format!("<section style=writing-mode:{writing}><p>a b c d e f</p>")
            };
            let start: String = (0..depth).map(level).collect();
            format!("<div>{start}<i>a b</i>{}</div>", "</section>".repeat(depth))
        };
        for display in ["block", "flex", "grid", "grid;grid:auto/auto auto", "grid;justify-items:start"] {
            let css = format!("section{{display:{display}}}");
            // It would be 256 times as much or more if it doubled with each.
            let growth = growth(Work::Width, &css, &body, [4, 12]);
            assert!(growth <= 40.0, "{growth} times as much for {display}");
            let growth = self::growth(Work::Turn, &css, &body, [4, 12]);
            assert!(growth <= 40.0, "{growth} times as much for {display}");
        }
    }

    #[test]
    fn grids_only_size_their_columns_again_if_that_can_matter() {
        let sized = |columns: &str, item: &str| {
            let css = format!(
                "section{{display:grid;grid:auto/{columns}}} b{{display:block;height:100%;aspect-ratio:2}}
                 i{{display:block;height:40px}}"
            );
            count(Work::Again, &css, &nested(item, "<i></i>", 1))
        };
        let inside = "<p><b></b></p>";
        assert_eq!(sized("auto auto", inside), 1);
        assert_eq!(sized("1fr 1fr", inside), 1);
        // These columns are as wide with anything in them.
        assert_eq!(sized("50px auto", inside), 0);
        assert_eq!(sized("minmax(0,1fr) auto", inside), 0);
        // This is as wide at any height.
        assert_eq!(sized("auto auto", "<p>a</p>"), 0);
        assert_eq!(sized("auto auto", "<p style=height:100%>a</p>"), 0);
        assert_eq!(sized("auto auto", "<p style=width:50px><b></b></p>"), 0);
        // Lines that go down the row are as long as that is high.
        assert_eq!(sized("auto auto", "<p style=writing-mode:vertical-rl>a</p>"), 1);
        assert_eq!(sized("50px auto", "<p style=writing-mode:vertical-rl>a</p>"), 0);
        // The height of the row is nothing to this one.
        assert_eq!(sized("auto auto", "<p style=align-self:start><b></b></p>"), 0);
    }

    #[test]
    fn nested_subgrids_are_searched_once() {
        // Only the innermost has any.
        let inside = "<section style=align-items:baseline><p>a</p></section>";
        for tracks in ["columns:subgrid", "rows:subgrid", "rows:subgrid;grid-template-columns:subgrid"] {
            let css = format!("div,section{{display:grid}} section{{grid-template-{tracks}}}");
            let growth = growth(Work::Search, &css, &|depth| nested("", inside, depth), [5, 20]);
            assert!(growth <= 6.0, "{growth} times as much for {tracks}");
        }
    }

    #[test]
    fn subgrids_only_get_the_baselines_of_their_own_tracks() {
        let css = "div,section{display:grid;align-items:baseline} section{grid-template-rows:subgrid}";
        let body = |count: usize| format!("<div>{}</div>", "<section><p>a</p></section>".repeat(count));
        let growth = growth(Work::Baseline, css, &body, [5, 20]);
        assert!(growth <= 6.0, "{growth} times as much");
    }

    #[test]
    fn margins_beside_floats_are_worked_out_once() {
        let css = "i{float:left;width:50px;height:300px} div{margin-top:1px}";
        let body = |depth: usize| format!("<i></i>{}a", "<div>".repeat(depth));
        let growth = growth(Work::Margins, css, &body, [5, 20]);
        assert!(growth <= 6.0, "{growth} times as much");
    }

    #[test]
    fn lines_in_columns_are_looked_up_once() {
        let body = |count: usize| format!("<div><p>{}</p></div>", "a<br>".repeat(count));
        let growth = growth(Work::Line, "div{columns:2}", &body, [10, 40]);
        assert!(growth <= 6.0, "{growth} times as much");
    }

    #[test]
    fn letters_are_not_compared_with_all_notes() {
        let body = |count: usize| format!("<p>{}</p>", "あい<ruby>う<rt>e</rt></ruby>えお".repeat(count));
        let growth = growth(Work::Box, "", &body, [25, 100]);
        // It would be 16 times as much if each were compared with all.
        assert!(growth <= 8.0, "{growth} times as much");
    }

    #[test]
    fn long_words_of_many_elements_are_not_shaped_again_for_each_line() {
        let shaped = |count: usize| {
            let body = format!("<p>{}</p>", "<b>ab</b>".repeat(count));
            count_with(&JoiningFont, Work::Join, "p{overflow-wrap:break-word}", &body)
        };
        let [few, many] = [640, 2560].map(shaped);
        assert!(few > 0, "nothing was counted");
        // It would be more than 9 times as much if each line did all of the rest.
        assert!(many <= few * 5, "{many} instead of {few}");
    }

    #[test]
    fn boxes_do_not_repeat_their_borders_without_end() {
        let css = "div{columns:2;height:50px} p{height:10px}
                   b{display:block;border:1px solid;box-decoration-break:clone;height:";
        let pieces =
            |height: &str| count(Work::Piece, &format!("{css}{height}}}"), "<div><p><b></b></p></div>");
        let few = pieces("200px");
        assert!(few > 0, "nothing was counted");
        // There would be millions.
        let many = pieces("1e9px");
        assert!(many <= few * 1000, "{many} instead of {few}");
    }

    /// Positioned boxes are only looked at again if their containing block changed.
    #[test]
    fn positioned_boxes_keep_their_places() {
        // The last ones ask for boxes around all of the rows.
        let row = "<p><i>a</i><b><i>b</i></b></p>";
        let html = format!("<!doctype html><h1>a</h1><div>{}</div><u>c</u>", row.repeat(10));
        let css = "h1,p,div{margin:0} h1{font-size:20px} p,b{position:relative} b{display:block}
            i{position:absolute;right:0;top:50%} u{position:fixed;bottom:0}";
        let mut document = spook_html::parse(&html);
        let viewport = Viewport::screen(200.0, 100.0);
        let root = document.root();
        let all = |document: &Document, name: &str| {
            let is_it = |node: &NodeId| document.element(*node).is_some_and(|e| e.name == name);
            document.descendants(root).filter(is_it).collect::<Vec<_>>()
        };
        let (title, rows) = (all(&document, "h1")[0], all(&document, "p"));
        let styles = StyleEngine::new([parse_stylesheet(css).into()]).style(
            &document,
            (root, None),
            viewport,
            &|font, unit| FixedFont.unit(font, unit),
        );
        let mut boxes = Boxes::default();
        let mut lay_out = |document: &Document, pending: &Pending| {
            let input = Input {
                document,
                root,
                styles: &styles,
                counter_styles: &Default::default(),
                viewport,
                sources: Sources {
                    shaper: &FixedFont,
                    pictures: &|_| None,
                    foreign: &|_, _| None,
                    draw: &|_| None,
                },
                scrolls: None,
            };
            COUNTS.with(|counts| counts.iter().for_each(|count| count.set(0)));
            let tree = layout_again(&input, &mut boxes, pending);
            let count = COUNTS.with(|counts| counts[Work::Place as usize].get());
            assert_eq!(tree.difference(&layout(&input)), None);
            count
        };
        let first = Pending { all: true, ..Pending::default() };
        assert_eq!(lay_out(&document, &first), 21);
        let mut change = |document: &mut Document, node: NodeId, text: &str| {
            let child = document.children(node).next().unwrap();
            let Some(NodeData::Text(own)) = document.data_mut(child) else { panic!("no text") };
            *own = text.into();
            let nodes = [node].into_iter().collect();
            lay_out(document, &Pending { nodes, moves: true, ..Pending::default() })
        };
        // Only the one that is fixed to the window.
        assert_eq!(change(&mut document, title, "b"), 1);
        assert_eq!(change(&mut document, title, "c"), 1);
        // A row with another box gets places for its own again, but `b` does not.
        let inside = document.children(rows[3]).next().unwrap();
        assert_eq!(change(&mut document, inside, "d"), 2);
        // All rows are somewhere else once the title has more lines.
        assert_eq!(change(&mut document, title, &"long ".repeat(9)), 21);
    }
}
