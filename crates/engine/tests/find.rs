//! Searching in pages.

use spook_engine::{Finding, Page};

fn page(html: &str) -> Page {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(html, None);
    page.wait();
    page
}

fn count(html: &str, words: &str) -> usize {
    page(html).find(words).count
}

/// How many pixels have the color.
fn pixels(page: &mut Page, color: [u8; 3]) -> usize {
    let mut pixels = vec![0; 300 * 200 * 4];
    assert!(page.render(&mut pixels, 300, 200, 1.0));
    pixels.as_chunks::<4>().0.iter().filter(|pixel| pixel[..3] == color).count()
}

#[test]
fn words_are_found_in_what_is_shown() {
    assert_eq!(count("<p>One ghost, two GHOSTS", "ghost"), 2);
    assert_eq!(count("<p>gh<b>o</b><i>st</i>", "ghost"), 1);
    // Words of different paragraphs do not belong together.
    assert_eq!(count("<p>gh</p><p>ost</p>gh<div>ost", "ghost"), 0);
    assert_eq!(
        count("<p hidden>ghost</p><p style='visibility: hidden'>ghost<script>'ghost'</script>", "ghost"),
        0
    );
    assert_eq!(count("<p>some\n  <b> white</b>&nbsp;space", "Some white space"), 1);
    assert_eq!(count("<p style='width: 50px'>These words are in several lines", "words are in several"), 1);
    assert_eq!(count("<p>one<br>two", "one two"), 1);
    assert_eq!(count("<table><tr><td>one<td>two", "onetwo"), 0);
    assert_eq!(count("<iframe srcdoc='a ghost'></iframe> ghost", "ghost"), 2);
}

#[test]
fn finds_are_marked_and_shown() {
    let mut page = page(
        "<body style='margin: 0'><p>ghost</p><div style='height: 1000px'></div>\
         <div id=box style='height: 100px; overflow: auto'><div style='height: 500px'></div>ghost</div>\
         <div style='height: 1000px'></div>",
    );
    let (active, other) = ([255, 159, 67], [255, 224, 102]);
    assert_eq!(page.find("ghost"), Finding { place: 1, count: 2 });
    assert!(pixels(&mut page, active) > 50);
    assert_eq!(pixels(&mut page, other), 0);
    assert!(page.needs_drawing() || page.find_next(true) == Finding { place: 2, count: 2 });
    if page.found().place == 1 {
        page.find_next(true);
    }
    assert!(page.scroll() > 900.0);
    assert!(page.evaluate("box.scrollTop").unwrap().parse::<f32>().unwrap() > 300.0);
    assert!(pixels(&mut page, active) > 50);
    assert_eq!(page.find_next(true).place, 1);
    assert_eq!(page.find_next(false).place, 2);
    page.scroll_to(0.0);
    assert!(pixels(&mut page, other) > 50);
    assert_eq!(page.find(""), Finding::default());
    assert_eq!(pixels(&mut page, other), 0);
}

#[test]
fn finds_follow_the_page() {
    let mut page = page("<p>ghost");
    page.find("ghost");
    page.evaluate("document.body.append(' ghost ghost')").unwrap();
    assert_eq!(page.found(), Finding { place: 1, count: 3 });
    page.evaluate("document.body.textContent = ''").unwrap();
    assert_eq!(page.found(), Finding::default());
    assert_eq!(page.find_next(true), Finding::default());
}

#[test]
fn finds_open_what_hides_them_until_then() {
    let mut page = page(
        "<details id=a><summary>One</summary>An apple</details>\
         <div id=b hidden=until-found>Ap<b>ple</b> <details><p id=c>apple</p></details></div>\
         <p hidden>apple</p><div style='content-visibility:hidden'>apple</div>\
         <p>Apple</p>\
         <script>log = []; onbeforematch = e => log.push(e.target.id)</script>",
    );
    let state = "[a.open, b.hidden, c.parentNode.open, log].join()";
    let expected =
        ["true,until-found,false,", "true,false,false,b", "true,false,true,b", "true,false,true,b"];
    let mut found = page.find("apple");
    for (index, expected) in expected.into_iter().enumerate() {
        assert_eq!(found, Finding { place: index + 1, count: 4 });
        assert_eq!(page.evaluate(state).as_deref(), Ok(expected));
        found = page.find_next(true);
    }
    assert_eq!(found, Finding { place: 1, count: 4 });
}
