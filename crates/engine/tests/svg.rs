use spook_engine::{MouseCursor, Page, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

const WIDTH: usize = 200;
const HEIGHT: usize = 100;

/// A server on a free port that answers each path with a status line, headers
/// and a body.
fn serve(routes: &'static [(&'static str, &'static str, &'static str)]) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            let path = request.split(' ').nth(1).unwrap_or("");
            let (head, body) = routes
                .iter()
                .find(|(route, ..)| *route == path)
                .map_or(("404 Not Found\r\nContent-Type: text/html", "missing"), |(_, head, body)| {
                    (head, body)
                });
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
}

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

#[test]
fn text_flows_around_pictures() {
    let mut page = Page::new(400.0, 400.0);
    let picture = "data:image/svg+xml,<svg xmlns=%27http://www.w3.org/2000/svg%27 width=%2740%27 height=%2740%27><rect width=%2710%27 height=%2740%27/></svg>";
    page.load_html(
        &format!(
            "<style>body {{ margin: 0 }} div {{ height: 100px }} b {{ float: left; width: 40px; height: 40px }}</style>
             <div><b style=\"shape-outside: url('{picture}')\"></b><i>a</i></div>
             <div><b style='shape-outside: linear-gradient(to right, red 50%, transparent 50%)'></b><i>a</i></div>
             <div style='writing-mode: vertical-lr'>
             <b style='shape-outside: linear-gradient(to bottom, red 50%, transparent 50%)'></b><i>a</i></div>
             <script>onload = () => found = [...document.querySelectorAll('i')].map(i => i.getBoundingClientRect())
                 .map((box, n) => n < 2 ? box.left : box.top - 200)</script>"
        ),
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("found.join()").unwrap(), "10,20,20");
}

#[test]
fn elements_of_other_svg_documents_can_be_used() {
    let url = serve(&[
        (
            "/",
            "200 OK\r\nContent-Type: text/html; charset=utf-8",
            "<!DOCTYPE html><style>body { margin: 0 } svg { display: block } div { width: 40px; height: 20px; background: blue }</style>
             <svg width=40 height=20><use href='/icons.svg#square'/></svg>
             <div style='clip-path: url(/icons.svg#left)'></div>
             <div style='mask-image: url(/icons.svg#right)'></div>
             <svg width=40 height=20><rect width=40 height=20 fill=blue
             style='mask: linear-gradient(to right, red 50%, transparent 50%)'/></svg>",
        ),
        (
            "/icons.svg",
            "200 OK\r\nContent-Type: image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg'><style>#square { fill: lime }</style>
             <symbol id='square'><use href='/more.svg#half'/></symbol>
             <clipPath id='left'><rect width='20' height='20'/></clipPath>
             <mask id='right'><rect x='20' width='20' height='20' fill='white'/></mask></svg>",
        ),
        (
            "/more.svg",
            "200 OK\r\nContent-Type: image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg'><rect id='half' width='20' height='20'/>
             <use href='/icons.svg#square'/></svg>",
        ),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    let (lime, blue, white) = ([0, 255, 0], [0, 0, 255], [255; 3]);
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    let row = |y: usize| [10, 30].map(|x| drawing.at(x, y));
    assert_eq!(row(10), [lime, white]);
    assert_eq!(row(30), [blue, white]);
    assert_eq!(row(50), [white, blue]);
    assert_eq!(row(70), [blue, white]);
}

#[test]
fn addresses_of_used_elements_are_in_the_encoding_of_the_page() {
    // Nothing is at the address that this would be in UTF-8.
    let url = serve(&[
        (
            "/",
            "200 OK\r\nContent-Type: text/html; charset=windows-1251",
            "<!DOCTYPE html><style>body { margin: 0 } svg { display: block }</style>
             <svg width=40 height=20><use href='/icons.svg?q=&#229;#a'/></svg>",
        ),
        (
            "/icons.svg?q=%26%23229%3B",
            "200 OK\r\nContent-Type: image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg'><rect id='a' width='40' height='20' fill='lime'/></svg>",
        ),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    assert_eq!(Drawing(pixels).at(20, 10), [0, 255, 0]);
}

#[test]
fn pictures_can_be_decoded_while_the_page_is_read() {
    let url = serve(&[
        (
            "/",
            "200 OK\r\nContent-Type: text/html",
            "<!DOCTYPE html><svg id=s></svg><script>
             const image = document.createElementNS('http://www.w3.org/2000/svg', 'image');
             image.setAttribute('href', '/a.svg');
             image.decode().then(() => result = 'there', error => result = error.name);
             s.append(image)</script>",
        ),
        (
            "/a.svg",
            "200 OK\r\nContent-Type: image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>",
        ),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    assert_eq!(page.evaluate("result").as_deref(), Ok("there"));
}

#[test]
fn addresses_say_what_shows_of_a_document() {
    let url = serve(&[(
        "/a.svg",
        "200 OK\r\nContent-Type: image/svg+xml",
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 200 100'><rect width='200' height='100' fill='red'/>
         <rect x='100' width='100' height='50' fill='lime'/><view id='v' viewBox='100 0 100 50'/></svg>",
    )]);
    let mut page = Page::new(200.0, 100.0);
    let left = |page: &mut Page| {
        page.wait();
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
        Drawing(pixels).at(10, 90)
    };
    page.navigate(url.join("a.svg").unwrap());
    assert_eq!(left(&mut page), RED);
    for fragment in ["v", "xywh=100,0,100,50", "svgView(viewBox(100,0,100,50))"] {
        page.evaluate("location.hash = ''").unwrap();
        assert_eq!(left(&mut page), RED, "without {fragment}");
        page.evaluate(&format!("location.hash = '{fragment}'")).unwrap();
        assert_eq!(left(&mut page), LIME, "{fragment}");
    }
}

#[test]
fn clips_follow_transforms_and_lines() {
    let show = |html: &str| {
        let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
        page.load_html(&format!("<!DOCTYPE html><style>body{{margin:0}}</style>{html}"), None);
        page.wait();
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
        Drawing(pixels)
    };
    let (blue, white) = ([0, 0, 255], [255; 3]);
    let moved = show(
        "<div style='position:absolute;width:80px;height:40px;background:blue;
         clip:rect(0,40px,40px,0);transform:translateX(100px)'></div>",
    );
    assert_eq!([90, 110, 150].map(|x| moved.at(x, 20)), [white, blue, white]);
    // The first line decides where the clip of a box in several lines is.
    let lines = show(
        "<span style='background:blue;color:blue;font-size:20px;line-height:40px;
         clip-path:inset(0)'>first<br>second</span>",
    );
    assert_eq!([20, 60].map(|y| lines.at(5, y)), [blue, white]);
    // Edges of clips are where those of the box are drawn.
    let sharp = show(
        "<div style='margin-left:10.4px;width:50.3px;height:20.4px;background:blue;clip-path:inset(0)'>",
    );
    assert_eq!([9, 10, 60, 61].map(|x| sharp.at(x, 10)), [white, blue, blue, white]);
}

#[test]
fn boxes_show_in_pictures_and_canvases() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    page.load_html(
        "<!DOCTYPE html><style>body{margin:0}img,canvas,svg{display:block;float:left}</style>
         <img id=i><canvas id=c width=80 height=40></canvas>
         <svg width=40 height=40><defs><foreignObject id=f width=20 height=20>
         <div style='height:100%;background:blue'><svg><use href='#f'/></svg></div></foreignObject></defs>
         <use href='#f' x=20 /></svg><script>
         i.onload = () => c.getContext('2d').drawImage(i, 0, 0, 80, 40);
         i.src = 'data:image/svg+xml,' + encodeURIComponent(`<svg xmlns='http://www.w3.org/2000/svg'
         width='40' height='20'><foreignObject width='40' height='20'>
         <div xmlns='http://www.w3.org/1999/xhtml' style='display:flex;height:20px'>
         <b style='flex:1;background:red'/><b style='flex:1;background:lime'/></div></foreignObject></svg>`)
         </script>",
        None,
    );
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    let (red, lime, blue, white) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3]);
    assert_eq!([10, 30].map(|x| drawing.at(x, 10)), [red, lime]);
    assert_eq!([60, 100].map(|x| drawing.at(x, 30)), [red, lime]);
    assert_eq!([130, 150].map(|x| drawing.at(x, 10)), [white, blue]);
}

#[test]
fn elements_filter_what_is_behind() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    page.load_html(
        "<!DOCTYPE html><style>body{margin:0;background:red}div{position:absolute;top:0;width:40px;
         height:40px;color:lime}</style><svg style='position:absolute' width=0 height=0>
         <filter id=f color-interpolation-filters=sRGB>
         <feColorMatrix values='0 0 1 0 0  0 1 0 0 0  1 0 0 0 0  0 0 0 1 0'/></filter></svg>
         <div style='left:20px;backdrop-filter:url(#f)'></div>
         <div style='left:80px;backdrop-filter:url(#none)'></div>
         <svg style='position:absolute;left:140px;top:0;overflow:visible' width=40 height=40>
         <rect x=10 y=10 width=20 height=20 fill=blue style='outline:4px solid lime'/></svg>",
        None,
    );
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    let (red, lime, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
    assert_eq!([10, 40, 70, 100].map(|x| drawing.at(x, 20)), [red, blue, red, red]);
    assert_eq!([143, 148, 160, 172].map(|x| drawing.at(x, 20)), [red, lime, blue, lime]);
}

#[test]
fn attributes_can_adjust_the_size_of_fonts() {
    let mut page =
        open("", "<text id=a font-size-adjust=0.5>x</text><text id=b font-size-adjust=none>x</text>");
    let read = "[a, b].map(e => getComputedStyle(e).fontSizeAdjust).join()";
    assert_eq!(page.evaluate(read).as_deref(), Ok("0.5,none"));
}

#[test]
fn pictures_and_old_links_work() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    page.load_html(
        "<!DOCTYPE html><title>-</title><style>body{margin:0}a:link{fill:lime}</style>
         <svg width=200 height=100><a xlink:href='#there'><rect width=40 height=40 /></a>
         <image id=i x=50 style='width:auto;height:auto' /></svg><script>
         i.onload = () => document.title = i.getBBox().width;
         i.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href',
         `data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'/>`)
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.title(), "30");
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    assert_eq!(Drawing(pixels).at(20, 20), [0, 255, 0]);
}

#[test]
fn pages_pass_values_to_pictures() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let picture = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'>\
                   <rect x='env(--x, 0)' width='40' height='40' fill='env(--c, red)'/>\
                   <rect y='30' width='40' height='10'/></svg>";
    let html = r#"<!DOCTYPE html><style>body{margin:0}img,div{float:left;width:40px;height:40px}
         svg{fill:currentcolor}#b{link-parameters:param(--c <color>: currentcolor), param(--c <color>: 1px);
         color:lime}#c{background:url("PICTURE" param(--c: blue));link-parameters:param(--c: lime)}
         #d{link-parameters:param(--x: 20)}</style><img src="PICTURE"><img id=b src="PICTURE"><div id=c></div>
         <img id=d src="PICTURE">"#;
    page.load_html(&html.replace("PICTURE", picture), None);
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    let (red, lime, blue, white) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3]);
    assert_eq!([10, 50, 90, 130, 150].map(|x| drawing.at(x, 10)), [red, lime, blue, white, red]);
}

#[test]
fn pages_pass_values_to_pictures_in_markers() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let picture = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'>\
                   <rect width='40' height='40' fill='env(--c, red)'/></svg>";
    page.load_html(
        &format!(
            "<!DOCTYPE html><style>body,ul{{margin:0;padding:0;list-style-position:inside}}\
             li::marker{{content:url(\"{picture}\");link-parameters:param(--c: lime)}}</style><ul><li></ul>"
        ),
        None,
    );
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    assert_eq!(Drawing(pixels).at(20, 20), [0, 255, 0]);
}

#[test]
fn references_stay_in_their_shadow_tree() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let icon = |color: &str| {
        format!(
            "<div><template shadowrootmode=open><style>#c{{clip-path:url(#k);width:40px;height:40px;\
             background:{color}}}</style><svg width=40 height=40 style='display:block'>\
             <linearGradient id=g><stop stop-color={color} /></linearGradient>\
             <clipPath id=k><rect width=20 height=40 /></clipPath><rect id=r width=20 height=40 fill={color} />\
             <rect width=20 height=40 fill='url(#g)'/><use href=#r x=20 /></svg><div id=c></div></template></div>"
        )
    };
    let html = format!(
        "<!DOCTYPE html><style>body{{margin:0}}div{{float:left;width:40px}}</style>{}{}",
        icon("lime"),
        icon("blue")
    );
    page.load_html(&html, None);
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
    let drawing = Drawing(pixels);
    let (lime, blue, white) = ([0, 255, 0], [0, 0, 255], [255; 3]);
    assert_eq!([10, 30, 50, 70].map(|x| drawing.at(x, 20)), [lime, lime, blue, blue]);
    assert_eq!([10, 30, 50, 70].map(|x| drawing.at(x, 60)), [lime, white, blue, white]);
}

#[test]
fn used_elements_take_the_paints_of_their_user() {
    let drawing = draw(
        "",
        "<defs><linearGradient id=g><stop offset=.5 stop-color=lime /><stop offset=.5 stop-color=blue />\
         </linearGradient><g id=a fill=context-fill><rect width=40 height=40 />\
         <rect width=40 height=40 transform='translate(40 0)'/></g>\
         <use id=b href=#a fill=context-stroke /></defs>\
         <use href=#a fill='url(#g)'/><use href=#b x=100 stroke=red />",
    );
    let (lime, blue, red) = ([0, 255, 0], [0, 0, 255], [255, 0, 0]);
    assert_eq!([10, 30, 50, 70, 110, 170].map(|x| drawing.at(x, 20)), [lime, lime, blue, blue, red, red]);
}

#[test]
fn text_follows_the_rules_of_its_elements() {
    // Each of these makes one part lime.
    let drawing = draw(
        "",
        "<g fill=red><rect width=40 height=100 /><rect x=40 width=40 height=100 /><rect x=80 width=40 height=100 />\
         <rect x=120 width=40 height=100 /><rect x=160 width=40 height=100 /></g>\
         <text id=a x=100 dx='0 -60' y=20>ABC</text>\
         <text id=b x=50 y=50 rotate=5mm baseline-shift=super><tspan writing-mode=tb>AB</tspan></text>\
         <text id=c textLength=500 y=50><tspan x=20 textLength=50>AB</tspan><tspan x=20>C</tspan></text>\
         <text id=d x=9><tspan systemLanguage=xx>no</tspan></text>\
         <text id=e xml:space=preserve>A<tspan xml:space=default>  B  C</tspan></text>\
         <script>const get = id => document.getElementById(id), near = (a, b) => Math.abs(a - b) < .1;\
         const start = (id, n) => get(id).getStartPositionOfChar(n);\
         [near(start('a', 1).x, 100), near(start('b', 1).y, 50) && get('b').getRotationOfChar(0) == 0,\
          near(start('c', 2).x, 20) && near(get('c').getEndPositionOfChar(1).x, 70),\
          get('d').getNumberOfChars() == 0, get('e').getNumberOfChars() == 5].forEach((good, index) => {\
            if (good) document.querySelectorAll('rect')[index].setAttribute('fill', 'lime');\
         })</script>",
    );
    assert_eq!([20, 60, 100, 140, 180].map(|x| drawing.at(x, 90)), [[0, 255, 0]; 5]);
}

#[test]
fn units_of_clips_and_shorthands_for_filters() {
    let drawing = draw(
        "",
        "<clipPath id=c clipPathUnits=objectBoundingBox transform='translate(20)'>\
         <rect width=.5 height=1 /></clipPath><rect width=80 height=40 clip-path='url(#c)'/>\
         <rect x=100 width=20 height=20 filter='drop-shadow(40 0 lime)'/>",
    );
    let (black, white) = ([0; 3], [255; 3]);
    assert_eq!([10, 30, 50, 70].map(|x| drawing.at(x, 20)), [white, black, black, white]);
    assert_eq!(drawing.at(150, 10), [0, 255, 0]);
}

#[test]
fn transforms_go_by_the_box_that_is_chosen() {
    let drawing = draw(
        "div { position:absolute; width:20px; height:20px; border-left:20px solid lime; transform-box:content-box;\
         transform-origin:0 0; transform:scale(.5); background:blue }",
        "<g transform-box=fill-box><rect x=60 y=20 width=20 height=20 style='rotate:90deg'/></g>\
         <g transform-box=fill-box><rect transform-box=fill-box x=100 y=20 width=20 height=20 style='rotate:90deg'/></g>\
         <rect transform-box=stroke-box x=160 y=20 width=20 height=20 stroke=lime stroke-width=10 \
          style='translate:0 100%' fill=blue />\
         <foreignObject width=60 height=60 y=60><div></div></foreignObject>",
    );
    let (black, white, lime, blue) = ([0; 3], [255; 3], [0, 255, 0], [0, 0, 255]);
    // About the corner of the picture, and about its own.
    assert_eq!(drawing.at(70, 30), white);
    assert_eq!([drawing.at(90, 30), drawing.at(110, 30)], [black, white]);
    assert_eq!([drawing.at(170, 30), drawing.at(170, 47), drawing.at(170, 60)], [white, lime, blue]);
    assert_eq!([5, 15, 25, 35].map(|x| drawing.at(x, 65)), [white, lime, blue, white]);
}

#[test]
fn zoom_makes_all_larger() {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let html = "<!DOCTYPE html><style>body{margin:0}div,svg,iframe{display:block;border:0;zoom:2}</style>\
        <div id=a style='width:10px;height:10px;background:lime'></div>\
        <svg id=b width=10 height=10><rect id=r width=5 height=10 fill=blue /></svg>\
        <iframe id=c style='width:20px;height:10px' srcdoc='<style>body{margin:0}p{margin:0;\
        width:50vw;height:10px;background:red}</style><p id=p>'></iframe>";
    page.load_html(html, None);
    page.wait();
    let mut pixels = vec![0; WIDTH * HEIGHT * 4];
    page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0);
    let drawing = Drawing(pixels);
    let (lime, blue, red, white) = ([0, 255, 0], [0, 0, 255], [255, 0, 0], [255; 3]);
    assert_eq!([(19, 19), (21, 10)].map(|(x, y)| drawing.at(x, y)), [lime, white]);
    assert_eq!([(9, 39), (11, 30)].map(|(x, y)| drawing.at(x, y)), [blue, white]);
    assert_eq!([(19, 59), (21, 50)].map(|(x, y)| drawing.at(x, y)), [red, white]);
    let mut is = |script: &str, value: &str| assert_eq!(page.evaluate(script).unwrap(), value, "{script}");
    is("[a.offsetWidth, a.getBoundingClientRect().width, getComputedStyle(a).width].join()", "10,20,10px");
    is("[r.getBBox().width, r.getBoundingClientRect().width].join()", "5,10");
    is("document.elementFromPoint(9, 39).id", "r");
    is("[c.contentWindow.innerWidth, c.contentWindow.devicePixelRatio].join()", "20,2");
    is("c.contentDocument.getElementById('p').getBoundingClientRect().width", "10");
    is("a.currentCSSZoom", "2");
}

#[test]
fn letters_have_lines_and_colors_of_their_own() {
    let page = |style: &str| {
        let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
        page.load_html(&format!("<body style='margin:0;font:40px sans-serif;color:red;{style}'>MMM"), None);
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
        let count = |wanted: [u8; 3]| pixels.chunks(4).filter(|pixel| pixel[..3] == wanted).count();
        [count([255, 0, 0]), count([0, 0, 255])]
    };
    let [red, blue] = page("");
    assert!(red > 50 && blue == 0);
    let [red, blue] = page("-webkit-text-fill-color:transparent");
    assert!(red == 0 && blue == 0);
    let [red, blue] = page("-webkit-text-fill-color:transparent;-webkit-text-stroke:blue 4px");
    assert!(red == 0 && blue > 50);
    let under = page("-webkit-text-stroke:blue 4px");
    let over = page("-webkit-text-stroke:blue 4px;paint-order:stroke");
    assert!(over[0] > under[0] && over[1] > 50);
}

#[test]
fn animations_begin_on_time_after_the_page_was_woken_for_something_else() {
    let mut page = Page::new(100.0, 100.0);
    let html = "<svg><rect width='10' height='10'><set attributeName='x' to='5' begin='0.6s'/></rect></svg>
        <script>
            document.querySelector('set').addEventListener('beginEvent', () => document.title = 'begun');
            setTimeout(() => {}, 200);
        </script>";
    page.load_html(html, None);
    let start = std::time::Instant::now();
    while page.evaluate("document.title").unwrap() != "begun" {
        page.wait();
        assert!(start.elapsed().as_secs() < 20);
    }
}

#[test]
fn style_sheets_in_svg_that_scripts_make_apply_at_once() {
    let mut page = Page::new(400.0, 300.0);
    let html = r##"<!DOCTYPE html><body><script>
        const SVG = 'http://www.w3.org/2000/svg';
        const CSS = 'svg { max-width: 77px }';
        const results = [];
        const width = svg => svg.ownerDocument.defaultView.getComputedStyle(svg).maxWidth;
        const check = (name, svg, wanted = '77px') => {
            if (width(svg) !== wanted) results.push(`${name}: ${width(svg)}`);
        };
        const make = (text, namespace = SVG) => {
            const svg = document.createElementNS(SVG, 'svg');
            const style = svg.appendChild(document.createElementNS(namespace, 'style'));
            if (text) style.textContent = text;
            return svg;
        };
        const test = (name, svg, change = () => {}, wanted) => {
            document.body.append(svg);
            width(svg);
            change(svg.firstChild, svg);
            check(name, svg, wanted);
            svg.remove();
        };
        test('filled before', make(CSS));
        test('filled after', make(), style => style.textContent = CSS);
        test('text added', make(), style => style.append(CSS));
        test('text changed', make('svg { color: red }'), style => style.firstChild.data = CSS);
        test('text removed', make(CSS), style => style.firstChild.remove(), 'none');
        test('sheet inserted', make(), (style, svg) => svg.replaceChildren(make(CSS).firstChild));
        test('sheet removed', make(CSS), style => style.remove(), 'none');
        test('sheet moved', make(CSS), (style, svg) => svg.append(document.createElementNS(SVG, 'g'), style));
        test('cloned', make(CSS).cloneNode(true));
        test('innerHTML', make(), (style, svg) => svg.innerHTML = `<style>${CSS}</style>`);
        test('type', make(CSS), style => style.type = 'text/other', 'none');
        test('media', make(CSS), style => style.media = 'print', 'none');
        test('disabled', make(CSS), style => style.disabled = true, 'none');
        test('rule', make(' '), style => style.sheet.insertRule(CSS));
        test('MathML', make(CSS, 'http://www.w3.org/1998/Math/MathML'), () => {}, 'none');

        const parsed = new DOMParser().parseFromString(`<svg xmlns='${SVG}'><style>${CSS}</style></svg>`, 'image/svg+xml');
        test('parsed elsewhere', document.importNode(parsed.documentElement, true));

        const div = document.body.appendChild(document.createElement('div'));
        const inside = make();
        div.attachShadow({ mode: 'open' }).append(inside);
        width(inside);
        inside.firstChild.textContent = CSS;
        check('shadow tree', inside);
        const outside = document.body.appendChild(document.createElementNS(SVG, 'svg'));
        check('outside of the shadow tree', outside, 'none');

        const frame = document.body.appendChild(document.createElement('iframe'));
        const moved = make(CSS);
        document.body.append(moved);
        check('before the frame', outside);
        frame.contentDocument.body.append(moved);
        check('moved to a frame', moved);
        check('left behind', outside, 'none');
        document.title = results.join('; ') || 'fine';
    </script>"##;
    page.load_html(html, None);
    page.wait();
    assert_eq!(page.evaluate("document.title").as_deref(), Ok("fine"));
}

#[test]
fn style_sheets_in_svg_say_that_they_loaded() {
    let mut page = Page::new(400.0, 300.0);
    let html = "<body><script>
        const style = document.createElementNS('http://www.w3.org/2000/svg', 'style');
        style.addEventListener('load', () => document.title += 'loaded');
        style.textContent = 'svg { color: red }';
        document.body.appendChild(document.createElementNS(style.namespaceURI, 'svg')).append(style);
    </script>";
    page.load_html(html, None);
    page.wait();
    assert_eq!(page.evaluate("document.title").as_deref(), Ok("loaded"));
}

/// They come from what the document knows of its elements, not from all of it.
#[test]
fn ids_are_those_of_the_first_element_that_has_them_now() {
    let svg = "<defs id=defs><g name=r><rect width=50 height=50 fill=red /></g>\
        <g id=r><rect width=50 height=50 fill=lime /></g><g id=r><rect width=50 height=50 fill=red /></g></defs>\
        <use id=use href=#r /><use href=%23r x=50 /><use href='#%72' x=100 />";
    let mut page = open("", svg);
    let mut colors = |script: &str| {
        page.evaluate(script).unwrap();
        let mut pixels = vec![0; WIDTH * HEIGHT * 4];
        assert!(page.render(&mut pixels, WIDTH as u32, HEIGHT as u32, 1.0));
        [25, 75, 125].map(|x| Drawing(pixels.clone()).at(x, 25))
    };
    assert_eq!(colors("0"), [LIME, WHITE, LIME]);
    assert_eq!(colors("defs.children[1].id = 'other'; 0"), [RED, WHITE, RED]);
    assert_eq!(colors("defs.prepend(defs.children[1]); defs.firstChild.id = 'r'; 0"), [LIME, WHITE, LIME]);
    assert_eq!(colors("defs.innerHTML = ''; 0"), [WHITE; 3]);
}
