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
}

#[cfg(not(test))]
#[inline(always)]
pub fn count(_: Work) {}

#[cfg(test)]
thread_local! {
    static COUNTS: [std::cell::Cell<usize>; 11] = Default::default();
}

#[cfg(test)]
pub fn count(work: Work) {
    COUNTS.with(|counts| counts[work as usize].set(counts[work as usize].get() + 1));
}

#[cfg(test)]
mod tests {
    use super::fonts::FixedFont;
    use super::{COUNTS, Work};
    use crate::{Input, Sources, layout};
    use spook_css::{StyleEngine, Viewport, parse_stylesheet};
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
}
