//! What `content-visibility: auto` skips because it is far away stays there for
//! the user: <https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-auto>

use spook_engine::accessibility::Tree;
use spook_engine::{Key, Page};

const HEIGHT: f64 = 400.0;

/// A page of 20 sections, 1000 pixels high each but 100 while far away. The
/// words of a section are near its end, where a small box does not reach.
fn long(more: &str) -> Page {
    let mut page = Page::new(300.0, HEIGHT as f32);
    let html = format!(
        "<!doctype html><style>body {{ margin: 0; font: 20px/30px monospace }}
         section {{ content-visibility: auto; contain-intrinsic-height: 100px }}
         section div {{ height: 900px }} p {{ margin: 0; height: 100px }} {more}</style>
         <script>
         const log = [];
         for (let i = 0; i < 20; i++) document.write(`<section id=s${{i}}><div></div>
             <p id=p${{i}}><a id=a${{i}} href='#x'>word${{i}}.</a></p></section>`);
         const top_of = id => document.getElementById(id).getBoundingClientRect().top;
         for (const s of document.querySelectorAll('section'))
             s.oncontentvisibilityautostatechange = e => log.push(s.id + e.skipped);
         </script>"
    );
    page.load_html(&html, None);
    page.wait();
    assert_eq!(page.evaluate("s15.offsetHeight").unwrap(), "100");
    page
}

fn number(page: &mut Page, script: &str) -> f64 {
    page.evaluate(script).unwrap().parse().unwrap()
}

fn is_seen(page: &mut Page, id: &str) {
    // Once now, and once after what is around it got its size too.
    for _ in 0..2 {
        let top = number(page, &format!("top_of('{id}')"));
        assert!((0.0..=HEIGHT - 30.0).contains(&top), "{id} is at {top}");
        assert_eq!(page.evaluate(&format!("s{}.offsetHeight", &id[1..])).unwrap(), "1000");
        page.wait();
    }
}

#[test]
fn far_words_are_found_and_shown() {
    let mut page = long("");
    assert_eq!(page.find("word15.").count, 1);
    is_seen(&mut page, "a15");
    assert_eq!(page.find("word").count, 20);
    page.find("word3.");
    is_seen(&mut page, "a3");
}

#[test]
fn far_text_is_selected_and_copied() {
    let mut page = long("");
    page.select_all();
    // Before anything is drawn again, and after.
    for _ in 0..2 {
        let text = page.selected_text().unwrap();
        let copied = page.copy(false).unwrap().text;
        for i in 0..20 {
            assert!(text.contains(&format!("word{i}.")), "{i} is missing in {text}");
            assert!(copied.contains(&format!("word{i}.")), "{i} is missing in {copied}");
        }
        page.wait();
    }
    // Scripts still do not get what is skipped as `innerText`:
    // <https://drafts.csswg.org/css-contain-2/#cv-notes>
    let mut page = long("");
    assert_eq!(page.evaluate("s15.innerText + s15.textContent.trim()").unwrap(), "word15.");
}

#[test]
fn hidden_text_is_not_selected() {
    let mut page = long("#s15 { content-visibility: hidden }");
    page.select_all();
    let text = page.selected_text().unwrap();
    assert!(text.contains("word14.") && !text.contains("word15."), "{text}");
}

#[test]
fn the_tab_key_goes_through_far_links() {
    let mut page = long("");
    for i in 0..6 {
        page.key_pressed(&Key { key: "Tab".into(), ..Key::default() });
        page.wait();
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), format!("a{i}"));
        is_seen(&mut page, &format!("a{i}"));
    }
}

#[test]
fn addresses_and_scripts_scroll_to_far_elements() {
    for script in ["location.hash = 'p15'; 0", "p15.scrollIntoView(); 0"] {
        let mut page = long("");
        page.evaluate(script).unwrap();
        page.wait();
        for _ in 0..3 {
            assert_eq!(page.evaluate("Math.round(top_of('p15'))").unwrap(), "0", "{script}");
            page.wait();
        }
    }
    let mut page = long("");
    assert_eq!(page.evaluate("p15.scrollIntoView(); Math.round(top_of('p15'))").unwrap(), "0");
    let mut page = long("");
    page.evaluate("p15.scrollIntoView({block: 'center'})").unwrap();
    is_seen(&mut page, "p15");
}

#[test]
fn far_content_can_be_read_aloud() {
    let mut page = long("#s16 { content-visibility: hidden }");
    let mut tree = Tree::default();
    page.read_accessible().into_iter().for_each(|update| tree.apply(update));
    let has = |tree: &Tree, name: &str| tree.nodes().any(|node| node.name == name);
    assert!(has(&tree, "word15."));
    assert!(!has(&tree, "word16."));
    let id = tree.nodes().find(|node| node.name == "word15.").unwrap().id;
    page.reveal_accessible(id);
    is_seen(&mut page, "a15");
}

/// Scrolls step by step, and checks that all that is seen moves just as far.
fn walk(page: &mut Page, by: f64, steps: usize) {
    let tops = "Array.from(document.querySelectorAll('section'), s => top_of(s.id)).join()";
    let read = |page: &mut Page| -> Vec<f64> {
        let tops = page.evaluate(tops).unwrap();
        tops.split(',').map(|top| top.parse().unwrap()).collect()
    };
    for step in 0..steps {
        let before = read(page);
        page.evaluate(&format!("scrollBy(0, {by})")).unwrap();
        page.wait();
        let after = read(page);
        // The top edges that are in the window before and after.
        for (from, to) in before.into_iter().zip(after) {
            let is_seen = |top: f64| (0.0..HEIGHT).contains(&top);
            if is_seen(from) || is_seen(to) {
                assert!((from - by - to).abs() < 1.0, "step {step}: from {from} to {to}");
            }
        }
    }
}

#[test]
fn scrolling_past_far_sections_is_even() {
    for more in ["", "section { contain-intrinsic-height: auto 100px }"] {
        let mut page = long(more);
        page.evaluate("log.length = 0").unwrap();
        walk(&mut page, 90.0, 60);
        // None of them goes back and forth.
        let most = "Math.max(...Array.from(document.querySelectorAll('section'),
            s => log.filter(l => l.startsWith(s.id + 't') || l.startsWith(s.id + 'f')).length))";
        assert_eq!(page.evaluate(most).unwrap(), "2");

        // All above has only the size of a placeholder now, or the last one.
        page.evaluate("scrollTo(0, 1e6)").unwrap();
        page.wait();
        page.evaluate("scrollTo(0, 1e6); log.length = 0").unwrap();
        page.wait();
        walk(&mut page, -90.0, 60);
        let most = number(&mut page, most);
        assert!(most <= 2.0, "{most}");
    }
}

#[test]
fn a_page_at_rest_stays_at_rest() {
    let mut page = long("");
    page.evaluate("scrollTo(0, 1200)").unwrap();
    page.wait();
    let look = "[scrollY, document.documentElement.scrollHeight, log.length].join()";
    let first = page.evaluate(look).unwrap();
    for _ in 0..5 {
        page.wait();
        assert_eq!(page.evaluate(look).unwrap(), first);
    }
}

/// A page where `#box`, 200 wide, skips `inside`.
fn hidden(css: &str, inside: &str) -> Page {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        &format!(
            "<!doctype html><style>body {{ margin: 0 }} #box {{ width: 200px; content-visibility: hidden }}
             {css}</style><div id=box>{inside}</div><p id=after style='margin:0'>after</p>"
        ),
        None,
    );
    page.wait();
    page
}

#[test]
fn scripts_can_measure_what_is_hidden() {
    let mut page = hidden(
        "#a { margin: 25px; width: 50%; height: 50px; border-left: 5px solid }",
        "<div style='height:10px'></div><div id=a></div>",
    );
    let look = "(r => [r.x, r.y, r.width, r.height].join())(a.getBoundingClientRect())";
    assert_eq!(page.evaluate(look).unwrap(), "25,35,105,50");
    assert_eq!(page.evaluate("[a.offsetTop, a.clientLeft, a.clientWidth].join()").unwrap(), "35,5,100");
    assert_eq!(page.evaluate("getComputedStyle(a).width").unwrap(), "100px");
    // What it is in stays as high as without content.
    assert_eq!(page.evaluate("[box.offsetHeight, after.offsetTop].join()").unwrap(), "0,0");
    // Changes count at once.
    assert_eq!(page.evaluate("a.style.width = '40px'; a.clientWidth").unwrap(), "40");
    assert_eq!(
        page.evaluate("a.style.position = 'absolute'; a.style.width = '50%'; a.clientWidth").unwrap(),
        "100"
    );
    // Without a box, there is nothing to measure.
    assert_eq!(page.evaluate("a.style.display = 'none'; a.getClientRects().length").unwrap(), "0");
}

#[test]
fn measuring_what_is_hidden_does_not_show_it() {
    let mut page = hidden("", "<p id=a style='margin:0;height:50px'>word</p>");
    assert_eq!(page.evaluate("a.offsetHeight").unwrap(), "50");
    assert_eq!(page.find("word").count, 0);
    assert_eq!(page.evaluate("document.elementFromPoint(5, 5).id").unwrap(), "after");
    assert_eq!(page.evaluate("a.checkVisibility()").unwrap(), "false");
}

#[test]
fn resize_observers_hear_nothing_while_something_is_hidden() {
    let mut page = hidden("", "<div id=a style='height:50px'></div>");
    let watch = "var log = []; box.style.contentVisibility = 'visible';
         new ResizeObserver(all => log.push(all[0].contentRect.height)).observe(a)";
    page.evaluate(watch).unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "50");
    page.evaluate("box.style.contentVisibility = 'hidden'; a.style.height = '80px'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "50");
    page.evaluate("box.style.contentVisibility = 'visible'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "50,80");
}

#[test]
fn hidden_boxes_keep_and_change_how_far_they_scroll() {
    let css = "#box { height: 100px; overflow: scroll } #a { width: 300px; height: 400px }";
    let mut page = hidden(css, "<div id=a></div>");
    assert_eq!(page.evaluate("[box.scrollWidth, box.scrollHeight].join()").unwrap(), "300,400");
    assert_eq!(page.evaluate("box.scrollLeft = 25; box.scrollTop = 35; box.scrollTop").unwrap(), "35");
    let far = page.evaluate("box.scrollTop = 9999; box.scrollTop === 400 - box.clientHeight").unwrap();
    assert_eq!(far, "true");
    page.evaluate("box.scrollTop = 40").unwrap();
    // It is still there after it shows and hides again.
    for how in ["visible", "hidden", "visible"] {
        page.evaluate(&format!("box.style.contentVisibility = '{how}'")).unwrap();
        page.wait();
        assert_eq!(page.evaluate("[box.scrollLeft, box.scrollTop].join()").unwrap(), "25,40", "{how}");
    }
    // Content that got smaller meanwhile does not go as far.
    page.evaluate("box.style.contentVisibility = 'hidden'; a.style.height = '10px'").unwrap();
    page.wait();
    page.evaluate("box.style.contentVisibility = 'visible'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("box.scrollTop").unwrap(), "0");
}

#[test]
fn tables_and_their_rows_and_cells_hide_nothing() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>.hidden { content-visibility: hidden; contain: paint }</style>
         <table class=hidden><caption class=hidden><p id=title>title</p></caption>
         <tr class=hidden><td class=hidden><p id=cell>cell</p></td></tr></table>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("[title, cell].map(p => p.checkVisibility()).join()").unwrap(), "false,true");
    assert_eq!([page.find("title").count, page.find("cell").count], [0, 1]);
}

#[test]
fn far_boxes_stay_as_large_as_they_were_when_they_showed() {
    // <https://wpt.live/css/css-contain/content-visibility/content-visibility-070.html>
    let mut page = long("");
    assert_eq!(page.evaluate("getComputedStyle(s15).containIntrinsicHeight").unwrap(), "auto 100px");
    page.evaluate("getSelection().selectAllChildren(p15)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("s15.offsetHeight").unwrap(), "1000");
    page.evaluate("getSelection().removeAllRanges()").unwrap();
    for _ in 0..2 {
        page.wait();
        assert_eq!(page.evaluate("[s15.offsetHeight, s16.offsetHeight].join()").unwrap(), "1000,100");
    }
    let skipped = page.evaluate("s15.innerText").unwrap();
    assert_eq!(skipped, "");
}
