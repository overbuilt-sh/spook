//! Boxes that the user makes larger or smaller with the mouse:
//! <https://drafts.csswg.org/css-ui/#resize>

use spook_engine::{Key, Modifiers, MouseCursor, Page};

const NONE: Modifiers = Modifiers { shift: false, control: false, alt: false, meta: false };

/// A page without margins, which notes what it hears of the mouse.
fn page(body: &str) -> Page {
    let mut page = Page::new(400.0, 300.0);
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }}</style>{body}<script>
         const log = [], names = ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'];
         for (const name of names) addEventListener(name, e => log.push(e.type), true);
         const size = e => [e.style.width, e.style.height, e.offsetWidth, e.offsetHeight].join();
         </script>"
    );
    page.load_html(&html, None);
    page.wait();
    page
}

fn hold(page: &mut Page, [x, y]: [f32; 2]) {
    page.mouse_moved(x, y, NONE);
    page.mouse_pressed(x, y, 0, NONE);
}

fn drag(page: &mut Page, from: [f32; 2], by: [f32; 2]) {
    hold(page, from);
    let to = [from[0] + by[0], from[1] + by[1]];
    // Mice do not jump.
    page.mouse_moved((from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0, NONE);
    page.mouse_moved(to[0], to[1], NONE);
    page.mouse_released(to[0], to[1], 0, NONE);
}

fn size(page: &mut Page, element: &str) -> String {
    page.evaluate(&format!("size({element})")).unwrap()
}

#[test]
fn the_mouse_resizes_a_box_without_a_click() {
    let mut page =
        page("<div id=a style='width: 100px; height: 60px; overflow: auto; resize: both'>text</div>");
    page.evaluate("seen = []; new ResizeObserver(all => seen.push(all[0].contentRect.width)).observe(a)")
        .unwrap();
    page.wait();
    assert_eq!(page.cursor_at(95.0, 55.0), MouseCursor::NorthWestSouthEastResize);
    assert_ne!(page.cursor_at(80.0, 55.0), MouseCursor::NorthWestSouthEastResize);
    hold(&mut page, [95.0, 55.0]);
    page.mouse_moved(145.0, 75.0, NONE);
    assert_eq!(page.cursor_at(145.0, 75.0), MouseCursor::NorthWestSouthEastResize);
    page.mouse_released(145.0, 75.0, 0, NONE);
    page.wait();
    let style = "overflow: auto; resize: both; width: 150px; height: 80px;";
    assert_eq!(page.evaluate("a.getAttribute('style')").unwrap(), style);
    assert_eq!(size(&mut page, "a"), "150px,80px,150,80");
    assert_eq!(page.evaluate("seen.join()").unwrap(), "100,150");
    // It is over once the mouse is released.
    page.mouse_moved(200.0, 200.0, NONE);
    assert_eq!(size(&mut page, "a"), "150px,80px,150,80");
    assert_eq!(page.evaluate("log.join()").unwrap(), "");
    page.click(50.0, 30.0);
    assert_eq!(page.evaluate("log.join()").unwrap(), "pointerdown,mousedown,pointerup,mouseup,click");
}

#[test]
fn boxes_are_resized_along_their_axes_from_the_end_of_their_lines() {
    use MouseCursor::{
        EastWestResize as Across, NorthEastSouthWestResize as Left, NorthSouthResize as Down,
        NorthWestSouthEastResize as Right,
    };

    for (css, is_left, cursor, wanted) in [
        ("resize: both", false, Right, "130px,80px,130,80"),
        ("resize: horizontal", false, Across, "130px,,130,60"),
        ("resize: vertical", false, Down, ",80px,100,80"),
        ("resize: inline", false, Across, "130px,,130,60"),
        ("resize: block", false, Down, ",80px,100,80"),
        ("resize: both; direction: rtl", true, Left, "130px,80px,130,80"),
        ("resize: horizontal; direction: rtl", true, Across, "130px,,130,60"),
        ("resize: both; writing-mode: vertical-rl", true, Left, "130px,80px,130,80"),
        ("resize: block; writing-mode: vertical-rl", true, Across, "130px,,130,60"),
        ("resize: inline; writing-mode: vertical-rl", true, Down, ",80px,100,80"),
        ("resize: both; writing-mode: vertical-lr", false, Right, "130px,80px,130,80"),
        ("resize: inline; writing-mode: vertical-lr", false, Down, ",80px,100,80"),
        ("resize: block; writing-mode: sideways-rl", true, Across, "130px,,130,60"),
        ("resize: inline; writing-mode: sideways-lr", false, Down, ",80px,100,80"),
    ] {
        let mut page = page(&format!(
            "<style>div {{ position: absolute; left: 100px; top: 50px; width: 100px; height: 60px }}</style>
             <div id=a style='overflow: hidden; {css}'>text</div>"
        ));
        let (corner, other, across) = if is_left { (105.0, 195.0, -30.0) } else { (195.0, 105.0, 30.0) };
        drag(&mut page, [other, 105.0], [across, 20.0]);
        assert_eq!(size(&mut page, "a"), ",,100,60", "{css}");
        assert_eq!(page.cursor_at(corner, 105.0), cursor, "{css}");
        drag(&mut page, [corner, 105.0], [across, 20.0]);
        assert_eq!(size(&mut page, "a"), wanted, "{css}");
    }
}

#[test]
fn only_boxes_that_cut_and_text_areas_can_be_resized() {
    let mut page = page(
        "<style>p, textarea { width: 100px; height: 40px; margin: 0; box-sizing: border-box; display: block }</style>
         <p id=a style='resize: both'></p><p id=b style='overflow: auto'></p>
         <textarea id=c></textarea><textarea id=d style='resize: none'></textarea>
         <textarea id=e disabled style='overflow: visible'></textarea>
         <input id=f style='resize: both; width: 100px; height: 40px; display: block; box-sizing: border-box'>",
    );
    for (index, (name, wanted)) in [
        ("a", ",,100,40"),
        ("b", ",,100,40"),
        ("c", "110px,,110,40"),
        ("d", ",,100,40"),
        ("e", "110px,,110,40"),
        ("f", "100px,40px,100,40"),
    ]
    .into_iter()
    .enumerate()
    {
        drag(&mut page, [96.0, 40.0 * index as f32 + 36.0], [10.0, 0.0]);
        assert_eq!(size(&mut page, name), wanted, "{name}");
    }
}

#[test]
fn resizing_keeps_to_limits_and_to_what_sizes_are_of() {
    let mut page = page(
        "<style>div { overflow: auto; resize: both; padding: 10px; border: 5px solid }</style>
         <div id=a style='width: 70px; height: 30px'></div>
         <div id=b style='box-sizing: border-box; width: 100px; height: 60px; min-width: 80px;
             max-width: 50%; max-height: 90px'></div>",
    );
    drag(&mut page, [95.0, 55.0], [30.0, 20.0]);
    assert_eq!(size(&mut page, "a"), "100px,50px,130,80");
    // The next one is below that.
    hold(&mut page, [95.0, 135.0]);
    page.mouse_moved(395.0, 435.0, NONE);
    assert_eq!(size(&mut page, "b"), "200px,90px,200,90");
    // The way back starts where the mouse is, and not at once.
    page.mouse_moved(205.0, 175.0, NONE);
    assert_eq!(size(&mut page, "b"), "200px,90px,200,90");
    page.mouse_moved(-200.0, -200.0, NONE);
    // The least height leaves a corner to hold, and padding always has its room.
    assert_eq!(size(&mut page, "b"), "80px,25px,80,30");
    page.mouse_released(-200.0, -200.0, 0, NONE);
}

#[test]
fn boxes_are_resized_where_they_are_drawn() {
    let turned = "<div id=a style='position: absolute; left: 100px; top: 100px; width: 100px; height: 60px;
        overflow: auto; resize: both; transform: rotate(90deg)'></div>";
    let mut turned = page(turned);
    drag(&mut turned, [125.0, 175.0], [-20.0, 30.0]);
    assert_eq!(size(&mut turned, "a"), "130px,80px,130,80");

    let scrolled = "<div id=out style='width: 200px; height: 150px; overflow: auto'>
        <div style='height: 100px'></div>
        <div id=a style='width: 100px; height: 60px; overflow: auto; resize: both; zoom: 1.5'></div>
        <div style='height: 500px'></div></div>";
    let mut scrolled = page(scrolled);
    scrolled.evaluate("out.scrollTop = 50").unwrap();
    // It is 150 by 90 on the screen, and starts at 50.
    drag(&mut scrolled, [145.0, 135.0], [30.0, 15.0]);
    assert_eq!(
        scrolled.evaluate("[a.style.width, a.style.height, out.scrollTop].join()").unwrap(),
        "120px,70px,50"
    );

    let framed = "<iframe id=f style='position: absolute; left: 50px; top: 40px; width: 150px; height: 120px;
        border: 0; transform: scale(2); transform-origin: 0 0' srcdoc=\"<body style='margin: 0'>
        <div id=a style='width: 60px; height: 40px; overflow: auto; resize: both'></div>\"></iframe>";
    let mut framed = page(framed);
    assert_eq!(framed.cursor_at(164.0, 114.0), MouseCursor::NorthWestSouthEastResize);
    drag(&mut framed, [164.0, 114.0], [40.0, 20.0]);
    assert_eq!(size(&mut framed, "f.contentDocument.getElementById('a')"), "80px,50px,80,50");
}

#[test]
fn escape_and_other_windows_end_resizing() {
    let start = |page: &mut Page| {
        hold(page, [95.0, 55.0]);
        page.mouse_moved(105.0, 55.0, NONE);
    };
    let html = "<div id=a style='width: 100px; height: 60px; overflow: auto; resize: both'></div>";
    let escape = Key { key: "Escape".into(), ..Key::default() };
    let all: [&dyn Fn(&mut Page); 3] =
        [&|page| assert!(!page.key_pressed(&escape)), &|page| page.set_focused(false), &|page| {
            page.set_hidden(true)
        }];
    for ends in all {
        let mut page = page(html);
        start(&mut page);
        ends(&mut page);
        page.mouse_moved(150.0, 90.0, NONE);
        page.mouse_released(150.0, 90.0, 0, NONE);
        assert_eq!(size(&mut page, "a"), "110px,60px,110,60");
        assert_eq!(page.evaluate("log.join()").unwrap(), "");
        page.click(20.0, 20.0);
        assert_eq!(page.evaluate("log.length").unwrap(), "5");
    }
    // The mouse can leave the window and come back while it is pressed.
    let mut page = page(html);
    start(&mut page);
    page.mouse_left();
    page.mouse_moved(120.0, 55.0, NONE);
    assert_eq!(size(&mut page, "a"), "125px,60px,125,60");
    // The box can also go away.
    page.evaluate("gone = a; a.remove()").unwrap();
    page.mouse_moved(130.0, 55.0, NONE);
    page.mouse_released(130.0, 55.0, 0, NONE);
    assert_eq!(page.evaluate("gone.style.width + log.join()").unwrap(), "125px");
}

#[test]
fn scrollbars_and_text_work_beside_the_corner() {
    let mut page = page(
        "<div id=a style='width: 100px; height: 100px; overflow: auto; resize: both; font: 16px monospace'>
         some words<div style='height: 500px'></div></div>",
    );
    page.set_shows_scrollbars(true);
    // The bar shows now, but not over the corner.
    assert!(page.wheel_turned(50.0, 50.0, [0.0, 10.0], NONE));
    page.mouse_moved(95.0, 95.0, NONE);
    assert_eq!(page.cursor_at(95.0, 95.0), MouseCursor::NorthWestSouthEastResize);
    drag(&mut page, [95.0, 95.0], [20.0, 0.0]);
    assert_eq!(page.evaluate("size(a) + ',' + a.scrollTop").unwrap(), "120px,100px,120,100,10");
    assert!(page.wheel_turned(50.0, 50.0, [0.0, 10.0], NONE));
    drag(&mut page, [115.0, 10.0], [0.0, 60.0]);
    assert_eq!(page.evaluate("size(a) + ',' + (a.scrollTop > 100)").unwrap(), "120px,100px,120,100,true");
    page.evaluate("a.scrollTop = 0").unwrap();
    drag(&mut page, [2.0, 8.0], [60.0, 0.0]);
    assert!(page.selected_text().is_some_and(|text| text.starts_with("some")));
    assert_eq!(size(&mut page, "a"), "120px,100px,120,100");
}

#[test]
fn the_corner_can_be_seen() {
    let draw = |resize: &str| {
        let mut page = page(&format!(
            "<div style='width: 100px; height: 60px; overflow: auto; resize: {resize}'></div>"
        ));
        let mut pixels = vec![0; 400 * 300 * 4];
        assert!(page.render(&mut pixels, 400, 300, 1.0));
        pixels
    };
    let (without, with) = (draw("none"), draw("both"));
    let changed: Vec<usize> =
        (0..400 * 300).filter(|at| without[at * 4..][..4] != with[at * 4..][..4]).collect();
    assert!(!changed.is_empty());
    assert!(changed.iter().all(|at| (85..100).contains(&(at % 400)) && (45..60).contains(&(at / 400))));
}

/// <https://wpt.live/css/css-ui/resize-child-will-change-transform.html>
#[test]
fn what_is_in_the_box_does_not_cover_the_corner() {
    let corner = |inside: &str, after: &str| {
        let mut page = page(&format!(
            "<div id=a style='width: 100px; height: 60px; overflow: hidden; resize: both'>
             <div style='height: 100%; background: yellow; {inside}'></div></div>{after}"
        ));
        let mut pixels = vec![0; 400 * 300 * 4];
        assert!(page.render(&mut pixels, 400, 300, 1.0));
        drag(&mut page, [95.0, 55.0], [20.0, 10.0]);
        let corner: Vec<u8> = (45..60).flat_map(|y| pixels[(y * 400 + 85) * 4..][..60].to_vec()).collect();
        (corner, size(&mut page, "a"))
    };
    let usual = corner("", "");
    assert_eq!(usual.1, "120px,70px,120,70");
    for inside in [
        "will-change: transform",
        "position: relative",
        "position: relative; z-index: 2",
        "position: relative; z-index: -1",
        "opacity: 0.999",
    ] {
        let found = corner(inside, "");
        assert_eq!(found.1, usual.1, "{inside}");
        assert!(inside.starts_with("opacity") || inside.ends_with("-1") || found.0 == usual.0, "{inside}");
    }
    // Something else can still be in front of it.
    let cover = "<div style='position: fixed; inset: 0; z-index: 3; background: blue'></div>";
    let (covered, size) = corner("position: relative; z-index: 2", cover);
    assert_eq!(size, "100px,60px,100,60");
    assert!(covered.chunks(4).all(|pixel| pixel == &covered[..4]));
}

/// <https://wpt.live/css/css-ui/resizer-no-size-change.tentative.html>
#[test]
fn sizes_that_cannot_change_stay_as_they_were_written() {
    let mut page = page(
        "<div style='width: 400px'>
         <div id=a style='width: 5%; height: 50px; min-width: 20px; overflow: hidden; resize: both'></div></div>",
    );
    drag(&mut page, [18.0, 48.0], [-10.0, 0.0]);
    assert_eq!(size(&mut page, "a"), "5%,50px,20,50");
    drag(&mut page, [18.0, 48.0], [10.0, 0.0]);
    assert_eq!(size(&mut page, "a"), "30px,50px,30,50");
    // On the way back to where it began, that is written.
    hold(&mut page, [28.0, 48.0]);
    page.mouse_moved(38.0, 48.0, NONE);
    page.mouse_moved(28.0, 48.0, NONE);
    page.mouse_released(28.0, 48.0, 0, NONE);
    assert_eq!(size(&mut page, "a"), "30px,50px,30,50");
}

#[test]
fn the_color_of_text_does_not_change_the_corner() {
    let draw = |color: &str| {
        let mut page = page(&format!("<textarea style='color: {color}'></textarea>"));
        let mut pixels = vec![0; 400 * 300 * 4];
        assert!(page.render(&mut pixels, 400, 300, 1.0));
        pixels
    };
    assert!(draw("black") == draw("red"));
}
