//! Boxes that share a 3D space.

use spook_engine::Page;

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 128, 0];
const WHITE: [u8; 3] = [255, 255, 255];

fn load(css: &str, body: &str) -> Page {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }} div {{ width: 100px; height: 100px }}
        .on > * {{ position: absolute; top: 0; left: 0 }} .deep {{ transform-style: preserve-3d; position: relative }}
        .red {{ background: red }} .green {{ background: green }} {css}</style>{body}"
    );
    page.load_html(&html, None);
    page.wait();
    page
}

fn color(page: &mut Page, x: usize, y: usize) -> [u8; 3] {
    let mut pixels = vec![0; 200 * 200 * 4];
    assert!(page.render(&mut pixels, 200, 200, 1.0));
    let at = (y * 200 + x) * 4;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

const CARD: &str =
    "<div class='deep on' id=card><div class='red front'></div><div class='green back'></div></div>";

#[test]
fn a_card_shows_its_back_when_turned() {
    let css = ".front, .back { backface-visibility: hidden } .back { transform: rotateY(180deg) }";
    let mut page = load(css, CARD);
    assert_eq!(color(&mut page, 50, 50), RED);
    page.evaluate("card.style.transform = 'rotateY(180deg)'; ''").unwrap();
    page.wait();
    assert_eq!(color(&mut page, 50, 50), GREEN);
    // Both sides are flat pictures on the front of the card without this.
    page.evaluate("card.style.transformStyle = 'flat'; ''").unwrap();
    page.wait();
    assert_eq!(color(&mut page, 50, 50), RED);
}

#[test]
fn closer_boxes_are_in_front() {
    let css = ".green { transform: translateZ(20px) } .red { transform: translateZ(10px); z-index: 5 }";
    let body = "<div class='deep on'><div class=green></div><div class=red></div></div>";
    assert_eq!(color(&mut load(css, body), 50, 50), GREEN);
    // Any of these takes the depth away.
    for flat in ["overflow: hidden", "opacity: 0.99", "transform-style: flat", "isolation: isolate"] {
        let css = format!("{css} .deep {{ {flat} }}");
        let [red, green, _] = color(&mut load(&css, body), 50, 50);
        assert!(red > 240 && green < 10, "{flat}");
    }
    // Something further away than the box they are in is behind it.
    let css = ".red { transform: translateZ(-1px) }";
    let body = "<div class='deep on green'><div class=red></div></div>";
    assert_eq!(color(&mut load(css, body), 50, 50), GREEN);
}

#[test]
fn perspective_makes_close_boxes_larger() {
    let css = "#a { perspective: 100px; margin: 50px } #t { transform: translateZ(50px) }";
    let mut page = load(css, "<div id=a><div id=t class=green></div></div>");
    let rect = "(r => [r.x, r.y, r.width, r.height].map(Math.round).join())(t.getBoundingClientRect())";
    assert_eq!(page.evaluate(rect).unwrap(), "0,0,200,200");
    assert_eq!(color(&mut page, 5, 5), GREEN);
    page.evaluate("a.style.perspectiveOrigin = '0 0'; ''").unwrap();
    page.wait();
    assert_eq!(page.evaluate(rect).unwrap(), "50,50,200,200");
    // This one is behind the viewer.
    page.evaluate("t.style.transform = 'translateZ(100px)'; ''").unwrap();
    page.wait();
    assert_eq!(color(&mut page, 100, 100), WHITE);
    page.evaluate("a.style.perspective = 'none'; ''").unwrap();
    page.wait();
    assert_eq!(page.evaluate(rect).unwrap(), "50,50,100,100");
}

#[test]
fn boxes_can_turn_back_to_the_front() {
    let css = "#a { transform: rotateX(90deg) } #t { transform: rotateX(-90deg) }";
    let mut page = load(css, "<div id=a class='deep red'><div id=t class=green></div></div>");
    assert_eq!(color(&mut page, 50, 50), GREEN);
    assert_eq!(page.evaluate("Math.round(t.getBoundingClientRect().height)").unwrap(), "100");
}

#[test]
fn spaces_hold_fixed_boxes() {
    for css in ["perspective: 100px", "transform-style: preserve-3d"] {
        let css = format!("#a {{ margin: 30px 0 0 20px; {css} }} #t {{ position: fixed; top: 0; left: 0 }}");
        let mut page = load(&css, "<div id=a><div id=t></div></div>");
        let at = "(r => r.x + ',' + r.y)(t.getBoundingClientRect())";
        assert_eq!(page.evaluate(at).unwrap(), "20,30", "{css}");
    }
}
