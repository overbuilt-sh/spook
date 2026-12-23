use spook_engine::{MouseCursor, Page};

const WIDTH: usize = 200;
const HEIGHT: usize = 100;

struct Drawing(Vec<u8>);

impl Drawing {
    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let start = (y * WIDTH + x) * 4;
        [self.0[start], self.0[start + 1], self.0[start + 2]]
    }
}

fn open(css: &str, svg: &str) -> Page {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let html = format!(
        "<!DOCTYPE html><style>body{{margin:0}}svg{{display:block}}{css}</style>\
         <svg width=200 height=100>{svg}</svg>"
    );
    page.load_html(&html, None);
    page.wait();
    page
}

fn draw(css: &str, svg: &str) -> Drawing {
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(open(css, svg).render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    Drawing(pixels)
}

const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];
const LIME: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];

#[test]
fn style_sheets_apply() {
    let drawing =
        draw("g{color:lime} rect{fill:currentColor;width:50px}", "<g><rect height=50 fill=red></g>");
    assert_eq!([drawing.at(25, 25), drawing.at(75, 25)], [LIME, WHITE]);
}

#[test]
fn used_elements_inherit_from_their_user() {
    let svg = "<defs><symbol id=s viewBox='0 0 10 10'><rect width=10 height=10 /></symbol></defs>\
               <use href=#s width=50 height=50 fill=lime /><use href=#s x=100 width=50 height=50 fill=red />";
    let drawing = draw("", svg);
    assert_eq!([drawing.at(25, 25), drawing.at(75, 25), drawing.at(125, 25)], [LIME, WHITE, RED]);
}

#[test]
fn elements_cannot_contain_themselves() {
    let svg = "<g id=a><use href=#a /><rect width=50 height=50 fill=lime /></g>\
               <pattern id=p width=1 height=1><rect width=9 height=9 fill='url(#p)' /></pattern>\
               <clipPath id=c clip-path='url(#c)'><rect width=9 height=9 /></clipPath>\
               <rect x=100 width=50 height=50 fill='url(#p)' /><rect y=60 width=9 height=9 clip-path='url(#c)' />";
    assert_eq!(draw("", svg).at(25, 25), LIME);
}

#[test]
fn gradients_and_patterns_fill() {
    let svg = "<linearGradient id=g><stop offset=.5 stop-color=red /><stop offset=.5 stop-color=lime />\
               </linearGradient><rect width=100 height=50 fill='url(#g)' />\
               <pattern id=p width=20 height=20 patternUnits=userSpaceOnUse><rect width=10 height=20 /></pattern>\
               <rect x=100 width=100 height=50 fill='url(#p)' /><rect y=50 width=100 height=50 fill='url(#none) lime' />";
    let drawing = draw("", svg);
    assert_eq!([drawing.at(25, 25), drawing.at(75, 25), drawing.at(25, 75)], [RED, LIME, LIME]);
    assert_eq!([drawing.at(105, 25), drawing.at(115, 25), drawing.at(125, 25)], [BLACK, WHITE, BLACK]);
}

#[test]
fn markers_and_dashes() {
    let svg = "<marker id=m markerWidth=20 markerHeight=20 refX=10 refY=10 markerUnits=userSpaceOnUse>\
               <rect width=20 height=20 fill=lime /></marker>\
               <path d='M20 20H120' stroke=red stroke-width=10 stroke-dasharray='20 20' marker-end='url(#m)' />";
    let drawing = draw("", svg);
    assert_eq!([drawing.at(30, 20), drawing.at(50, 20), drawing.at(70, 20)], [RED, WHITE, RED]);
    assert_eq!([drawing.at(125, 28), drawing.at(135, 20)], [LIME, WHITE]);
}

#[test]
fn clips_and_masks() {
    let svg = "<clipPath id=c><rect width=20 height=20 /><rect x=30 width=20 height=20 /></clipPath>\
               <rect width=100 height=50 fill=lime clip-path='url(#c)' />\
               <mask id=m><rect width=1000 height=100 fill=white /><rect x=150 width=50 height=100 /></mask>\
               <rect x=100 width=100 height=50 fill=lime mask='url(#m)' />";
    let drawing = draw("", svg);
    assert_eq!([drawing.at(10, 10), drawing.at(25, 10), drawing.at(40, 10)], [LIME, WHITE, LIME]);
    assert_eq!([drawing.at(125, 25), drawing.at(175, 25)], [LIME, WHITE]);
}

#[test]
fn text_is_placed_by_its_anchor() {
    let dark = |svg: &str| {
        let drawing = draw("text{font:40px sans-serif}", svg);
        let columns = (0..WIDTH).filter(|x| (0..HEIGHT).any(|y| drawing.at(*x, y)[0] < 128));
        columns.fold((WIDTH, 0), |(min, max), x| (min.min(x), max.max(x)))
    };
    assert!(dark("<text x=100 y=50>HHH</text>").0 >= 100);
    assert!(dark("<text x=100 y=50 text-anchor=end>HHH</text>").1 <= 100);
    let (left, right) = dark("<text x=100 y=50 text-anchor=middle>H<tspan>H</tspan>H</text>");
    assert!((left + right).abs_diff(200) <= 4);
}

#[test]
fn shapes_are_hit_where_they_are_drawn() {
    let page = open(
        "circle{cursor:pointer}",
        "<g transform='translate(50 50)'><circle r=40 /></g><rect x=150 width=50 height=50 fill=none />",
    );
    assert_eq!(page.cursor_at(50.0, 50.0), MouseCursor::Pointer);
    assert_eq!(page.cursor_at(13.0, 13.0), MouseCursor::Default);
}

#[test]
fn filters_work_on_shapes_and_boxes() {
    let svg = "<filter id=f x=0 y=0 width=2 height=1 color-interpolation-filters=sRGB>\
               <feFlood flood-color=lime /><feComposite in2=SourceAlpha operator=in />\
               <feOffset dx=50 /><feMerge><feMergeNode /><feMergeNode in=SourceGraphic /></feMerge></filter>\
               <rect width=50 height=50 fill=red filter='url(#f)' />";
    let drawing = draw("", svg);
    assert_eq!([drawing.at(25, 25), drawing.at(75, 25), drawing.at(125, 25)], [RED, LIME, WHITE]);
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let html = format!(
        "<!DOCTYPE html><body style='margin:0'><div style='width:50px;height:50px;background:red;\
         transform:translate(100px,50px) rotate(90deg);filter:url(#f)'></div><svg>{svg}</svg>"
    );
    page.load_html(&html, None);
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    assert_eq!([drawing.at(125, 75), drawing.at(125, 98)], [RED, RED]);
}

#[test]
fn missing_filters_do_nothing() {
    let svg = "<rect width=50 height=50 fill=lime filter='grayscale(1) url(#none)' />";
    assert_eq!(draw("", svg).at(25, 25), LIME);
}

#[test]
fn shapes_in_boxes_are_where_scrolling_puts_them() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } div { height: 100px; overflow: auto } svg { display: block }</style>
        <div id=box><svg width=50 height=500><rect id=r y=80 width=10 height=10 /></svg></div>",
        None,
    );
    assert_eq!(page.evaluate("box.scrollTop = 30; r.getBoundingClientRect().y").unwrap(), "50");
}
