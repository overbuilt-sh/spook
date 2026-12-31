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
fn smooth_scrolling_follows_far_elements() {
    let glide = |page: &mut Page, script: &str| {
        page.evaluate("window.rests = 0; addEventListener('scrollend', () => rests++, {once: true}); 0")
            .unwrap();
        page.evaluate(script).unwrap();
        for _ in 0..5000 {
            if page.evaluate("rests").unwrap() != "0" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            page.poll();
        }
        assert_eq!(page.evaluate("rests").unwrap(), "1", "{script}");
    };
    let mut page = long("");
    // Sections on the way there get their real size, and back they lose it.
    for id in ["p15", "p2"] {
        glide(&mut page, &format!("{id}.scrollIntoView({{behavior: 'smooth'}})"));
        for _ in 0..2 {
            let top = number(&mut page, &format!("top_of('{id}')"));
            assert!(top.abs() <= 1.0, "{id} is at {top}");
            page.wait();
        }
    }
    // What gets the focus goes to the middle, and stays on the way there although
    // it can be seen before it arrives.
    page.evaluate("document.documentElement.style.scrollBehavior = 'smooth'; 0").unwrap();
    for id in ["a15", "a2"] {
        glide(&mut page, &format!("{id}.focus()"));
        let middle = format!("(r => (r.top + r.bottom) / 2)({id}.getBoundingClientRect())");
        let middle = number(&mut page, &middle);
        assert!((middle - HEIGHT / 2.0).abs() <= 1.0, "the middle of {id} is at {middle}");
    }
    page.evaluate("document.documentElement.style.scrollBehavior = ''; 0").unwrap();
    // Who scrolls elsewhere in the meantime gets there.
    let elsewhere = "p15.scrollIntoView({behavior: 'smooth'}); scrollTo({top: 50, behavior: 'smooth'})";
    glide(&mut page, elsewhere);
    page.wait();
    assert_eq!(page.evaluate("s0.offsetHeight").unwrap(), "1000");
    assert_eq!(page.evaluate("scrollY").unwrap(), "50");
    assert!(number(&mut page, "top_of('p15')") > HEIGHT);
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
        // Only what is close at the start counts, not all that was close before
        // the first ones got their size.
        assert_eq!(page.evaluate("[s0, s2, s8].map(s => s.offsetHeight).join()").unwrap(), "1000,100,100");
        page.evaluate("log.length = 0").unwrap();
        walk(&mut page, 90.0, 60);
        // None of them goes back and forth.
        let most = "Math.max(...Array.from(document.querySelectorAll('section'),
            s => log.filter(l => l.startsWith(s.id + 't') || l.startsWith(s.id + 'f')).length))";
        assert_eq!(page.evaluate(most).unwrap(), "2");

        // All above has only the size of a placeholder now, or the last one.
        page.evaluate("scrollTo(0, 1e6)").unwrap();
        page.wait();
        page.evaluate("scrollTo(0, 1e6)").unwrap();
        page.wait();
        // The jump there can send some away that the walk then comes past.
        page.evaluate("log.length = 0").unwrap();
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

#[test]
fn moved_boxes_stay_as_near_as_they_were() {
    let mut page = long("");
    page.evaluate("var place = document.body.appendChild(document.createElement('div')); 0").unwrap();
    page.wait();
    let sizes = "[s0.offsetHeight, s15.offsetHeight].join()";
    assert_eq!(page.evaluate(sizes).unwrap(), "1000,100");
    // Nothing had the time to look at them again.
    let moved = format!("place.moveBefore(s0, null); place.moveBefore(s15, null); {sizes}");
    assert_eq!(page.evaluate(&moved).unwrap(), "1000,100");
    // One that left has to be looked at again.
    page.wait();
    // The window has it by name only while it is in the page.
    let left = "var box = s15; box.scrollIntoView(); box.remove(); place.append(box); s15.offsetHeight";
    assert_eq!(page.evaluate(left).unwrap(), "100");
}
