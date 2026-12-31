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
}

#[cfg(not(test))]
#[inline(always)]
pub fn count(_: Work) {}

#[cfg(test)]
thread_local! {
    static COUNTS: [std::cell::Cell<usize>; 8] = Default::default();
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
    use spook_text::TextShaper;

    /// How much of this it takes to lay out a page.
    fn count(work: Work, css: &str, body: &str) -> usize {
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
            sources: Sources {
                shaper: &FixedFont,
                pictures: &|_| None,
                foreign: &|_, _| None,
                draw: &|_| None,
            },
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
}
