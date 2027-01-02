use spook_engine::{Key, Modifiers, MouseCursor, Needs, Page, Url, parse_address};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

/// Serves canned responses by path until the test process ends.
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

const HTML: &str = "200 OK\r\nContent-Type: text/html; charset=utf-8";
const CSS: &str = "200 OK\r\nContent-Type: text/css";

fn pixel(page: &mut Page, x: usize, y: usize) -> [u8; 4] {
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    pixels[(y * 200 + x) * 4..][..4].try_into().unwrap()
}

#[test]
fn pictures_that_come_with_an_error_are_shown() {
    let url = serve(&[
        (
            "/",
            HTML,
            "<body style='margin:0'><script>const log = []; const say = e => log.push(e.target.id + e.type)</script>
             <img id=gone src=gone onload=say(event) onerror=say(event)>
             <img id=none src=none onload=say(event) onerror=say(event)>",
        ),
        (
            "/gone",
            "404 Not Found\r\nContent-Type: image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><path fill='lime' d='M0 0h20v20H0z'/></svg>",
        ),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    assert_eq!(page.evaluate("log.sort().join()").unwrap(), "goneload,noneerror");
    assert_eq!(page.evaluate("[gone.naturalWidth, none.naturalWidth].join()").unwrap(), "20,0");
    assert_eq!(pixel(&mut page, 5, 5), [0, 255, 0, 255]);
}

#[test]
fn number_arrows_paint_on_the_hit_tested_side() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body{margin:0}input{width:120px;height:32px;box-sizing:border-box;
         border:none;padding:0;background:white;color:black}</style><input id=n type=number>",
        None,
    );
    page.wait();
    let ink = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        assert!(page.render(&mut pixels, 200, 100, 1.0));
        let mut marks = [false; 4];
        for y in 0..32 {
            for x in (0..16).chain(104..120) {
                if pixels[(y * 200 + x) * 4] < 128 {
                    marks[2 * usize::from(x >= 104) + y / 16] = true;
                }
            }
        }
        marks
    };
    assert_eq!(ink(&mut page), [false, false, true, true]);
    page.evaluate("n.dir='rtl'").unwrap();
    assert_eq!(ink(&mut page), [true, true, false, false]);
    page.evaluate("n.style.appearance='none'").unwrap();
    assert_eq!(ink(&mut page), [false; 4]);
}

#[test]
fn content_in_an_overflow_clip_margin_is_hit_and_scrolled_to() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>body{margin:0}#o{width:100px}#c{width:50px;height:50px;border:2px solid;
         overflow:clip;overflow-clip-margin:20px}#i{width:200px;height:20px}</style>
         <div id=o><div id=c><div id=i></div></div></div>",
        None,
    );
    let hits = "[60, 71, 80].map(x => document.elementFromPoint(x, 10).id).join()";
    assert_eq!(page.evaluate(hits).unwrap(), "i,i,o");
    // Up to 72 pixels, and only if that is more than the box has.
    assert_eq!(page.evaluate("o.style.width = '30px'; o.scrollWidth").unwrap(), "72");
    assert_eq!(page.evaluate("c.style.overflowClipMargin = '1px'; o.scrollWidth").unwrap(), "54");
    assert_eq!(page.evaluate("document.elementFromPoint(60, 10).id").unwrap(), "");
}

#[test]
fn ranges_and_carets_follow_the_space_between_scripts() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body{margin:0;font:20px/30px monospace}</style><p id=p style='margin:0'>国X</p>
         <script>function left(){const r=new Range();r.setStart(p.firstChild,1);r.setEnd(p.firstChild,2);
           return r.getBoundingClientRect().left}
         const before=left();p.style.textAutospace='normal';const after=left()</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("Math.round((after-before)*100)/100").unwrap(), "2.5");
    // A click just after the space is before the letter.
    let at = "document.caretPositionFromPoint(after+1,15).offset";
    assert_eq!(page.evaluate(at).unwrap(), "1");
}

#[test]
fn custom_state_updates_restyle_the_host_its_siblings_and_ancestors() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body { margin:0 }
         x-row { display:block; background:red; height:10px; width:10px }
         x-row:state(on) { background:lime }
         :nth-child(2 of :state(on)) { width:20px }
         x-row:state(on) + x-row { height:15px }
         main:has(:state(on)) { width:100px }
         </style><main id=box><x-row id=a></x-row><x-row id=b></x-row><x-row id=c></x-row></main>
         <script>customElements.define('x-row',class extends HTMLElement{
             constructor(){super();this.s=this.attachInternals().states}
         });
         function sizes(){return [a,b,c,box].map(n=>n.offsetWidth).join()+'/'+b.offsetHeight}
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("sizes()").unwrap(), "10,10,10,200/10");
    assert_eq!(page.evaluate("b.s.add('on');c.s.add('on');sizes()").unwrap(), "10,10,20,100/10");
    assert_eq!(page.evaluate("a.s.add('on');sizes()").unwrap(), "10,20,10,100/15");
    assert_eq!(pixel(&mut page, 5, 5), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("a.s.delete('on');sizes()").unwrap(), "10,10,20,100/10");
    assert_eq!(pixel(&mut page, 5, 5), [255, 0, 0, 255]);
    assert_eq!(page.evaluate("b.s.clear();c.s.clear();sizes()").unwrap(), "10,10,10,200/10");
}

#[test]
fn custom_state_on_a_shadow_host_and_its_part_restyle_independently() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>
           #box::part(row):state(Active) { opacity:.5 }
           #box:state(outer)::part(row) { opacity:.25 }
         </style><x-box id=box></x-box>
         <script>customElements.define('x-box',class extends HTMLElement{
           constructor(){super();this.s=this.attachInternals().states}
         });
         const root=box.attachShadow({mode:'open'});
         root.innerHTML='<style>:host(:state(tall)) x-box {height:30px} x-box {display:block;height:10px}</style><x-box part=row></x-box>';
         const inner=root.lastChild;
         function read(){return [inner.offsetHeight,getComputedStyle(inner).opacity].join()}
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("read()").unwrap(), "10,1");
    assert_eq!(page.evaluate("inner.s.add('Active');read()").unwrap(), "10,0.5");
    assert_eq!(page.evaluate("box.s.add('tall');read()").unwrap(), "30,0.5");
    assert_eq!(page.evaluate("inner.s.delete('Active');inner.s.add('active');read()").unwrap(), "30,1");
    assert_eq!(page.evaluate("box.s.add('outer');read()").unwrap(), "30,0.25");
    assert_eq!(page.evaluate("box.s.clear();read()").unwrap(), "10,1");
}

#[test]
fn pages_do_not_ask_for_scripts_that_run() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<style>.cover { display: flex; position: fixed; inset: 0 }</style>
        <noscript id=n class=cover>Enable scripts</noscript><p id=p>Hello</p>",
        None,
    );
    assert!(page.element_rect("n").is_none() && page.element_rect("p").is_some());
}

#[test]
fn corner_shape_draws_bevels_and_notches_through_the_border() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 }
         #t { width: 90px; height: 90px; border: 5px solid blue; background: red;
              border-radius: 25px; corner-shape: bevel notch scoop squircle }</style><div id=t></div>",
        None,
    );
    let (white, blue, red) = ([255; 4], [0, 0, 255, 255], [255, 0, 0, 255]);
    for (x, y, color) in [
        // The diagonal border runs from x + y = 25 to x + y = 25 + 5 * sqrt(2).
        (9, 9, white),
        (13, 14, blue),
        (17, 17, red),
        // The two legs of the notch each have a five-pixel border.
        (79, 20, white),
        (73, 17, blue),
        (67, 17, red),
        (82, 27, blue),
        (82, 32, red),
        // The scoop cuts into the box, and the squircle reaches further out than a circle.
        (83, 83, white),
        (6, 93, blue),
    ] {
        assert_eq!(pixel(&mut page, x, y), color, "{x},{y}");
        let target = page.element_id_at(x as f32 + 0.5, y as f32 + 0.5);
        assert_eq!(target.as_deref() == Some("t"), color != white, "{x},{y}");
    }
}

#[test]
fn corner_shape_inset_shadow_spreads_inside_a_fixed_padding_clip() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 }
         div { width: 160px; height: 100px; box-sizing: border-box; background: red;
               border: 8px solid transparent; border-left-width: 14px;
               border-radius: 28px; corner-shape: notch bevel scoop round;
               box-shadow: inset 4px -3px 0 10px blue }</style><div></div>",
        None,
    );
    let (white, red, blue) = ([255; 4], [255, 0, 0, 255], [0, 0, 255, 255]);
    for (x, y, color) in [
        // The transparent border exposes any shadow leaking past the padding notch at (36, 42).
        (12, 12, white),
        (31, 25, red),
        // Spread and offset move the notch of the hole to (36 + 10 + 4, 42 + 10 - 3).
        (48, 25, blue),
        (52, 25, red),
        (31, 47, blue),
        (31, 50, red),
        // The inset bevel crosses (160 - x) + y = 28 + 18 * sqrt(2) before translation.
        (136, 20, blue),
        (130, 20, red),
        // Points on either side of the scoop at the bottom right.
        (132, 66, blue),
        (126, 60, red),
    ] {
        assert_eq!(pixel(&mut page, x, y), color, "{x},{y}");
    }
}

#[test]
fn corner_shape_dashes_follow_the_notch() {
    for style in ["dashed", "dotted"] {
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<body style='margin:0'><div style='width:88px;height:88px;border:6px {style} black;
             border-radius:30px;corner-shape:notch'></div>"
        );
        page.load_html(&html, None);
        let mut pixels = vec![0; 200 * 100 * 4];
        assert!(page.render(&mut pixels, 200, 100, 1.0));
        let ink = |x: usize, y: usize| pixels[(y * 200 + x) * 4] < 128;
        // A mark runs along the vertical leg, with none on the cut-away top edge.
        assert!((4..28).any(|y| ink(33, y)), "{style}");
        assert!(!(0..28).any(|x| ink(x, 3)), "{style}");
    }
}

#[test]
fn corner_shape_updates_from_script_repaint_and_retarget() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><body style='margin:0'>
         <div id=t style='width:100px;height:100px;border-radius:40px;background:red'></div>",
        None,
    );
    let red = [255, 0, 0, 255];
    assert_eq!(pixel(&mut page, 14, 14), red);
    assert_eq!(page.evaluate("t.style.cornerShape = 'bevel'; t.style.cornerTopShape").unwrap(), "bevel");
    assert_eq!(page.evaluate("getComputedStyle(t).cornerShape").unwrap(), "superellipse(0)");
    assert_eq!(pixel(&mut page, 14, 14), [255; 4]);
    assert_eq!(page.element_id_at(14.0, 14.0), None);
    let change = "t.style.cornerTopLeftShape = 'squircle'; t.style.cornerShape";
    assert_eq!(page.evaluate(change).unwrap(), "squircle bevel bevel");
    assert_eq!(pixel(&mut page, 8, 8), red);
    assert_eq!(page.element_id_at(8.0, 8.0).as_deref(), Some("t"));
    let invalid = "t.style.cornerShape = 'superellipse(1px)'; getComputedStyle(t).cornerTopLeftShape";
    assert_eq!(page.evaluate(invalid).unwrap(), "superellipse(2)");
}

#[test]
fn corner_shape_overlapping_writes_keep_only_the_unaffected_corners() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=t style='corner-shape: round !important'></div>", None);
    let change = "t.style.cornerTopShape = 'bevel scoop'; t.style.cornerLeftShape = 'notch square';
                  t.style.cornerShape = 'squircle'; t.style.cornerTopShape";
    assert_eq!(page.evaluate(change).unwrap(), "squircle");
    assert_eq!(page.evaluate("t.style.length").unwrap(), "4");
    assert_eq!(page.evaluate("getComputedStyle(t).cornerShape").unwrap(), "superellipse(2)");
    let remove = "t.style.cornerRightShape = 'bevel scoop'; t.style.removeProperty('corner-top-shape')";
    assert_eq!(page.evaluate(remove).unwrap(), "squircle bevel");
    assert_eq!(page.evaluate("t.style.cornerBottomShape").unwrap(), "squircle scoop");
    assert_eq!(page.evaluate("t.style.cornerShape").unwrap(), "");
    assert_eq!(page.evaluate("t.style.length").unwrap(), "2");
    let partial = "t.style.setProperty('--corners', 'bevel square');
                   t.style.cornerShape = 'var(--corners)'; t.style.cornerTopShape = 'round';
                   getComputedStyle(t).cornerBottomShape";
    assert_eq!(page.evaluate(partial).unwrap(), "superellipse(infinity) superellipse(0)");
}

#[test]
fn embedded_svg_inherits_the_used_foreground_but_preserves_explicit_artwork() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><body style='margin:0;color:red'>
         <svg id='art' width='200' height='100' style='display:block' fill='currentColor'>
           <rect width='40' height='40'/>
           <rect x='40' width='40' height='40' fill='blue'/>
           <rect x='80' width='40' height='40' color='lime'/>
           <foreignObject id='foreign' x='120' width='40' height='40'></foreignObject>
         </svg>",
        None,
    );
    let colors = |page: &mut Page| [20, 60, 100].map(|x| pixel(page, x, 20));
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let green = [0, 255, 0, 255];
    let black = [0, 0, 0, 255];
    assert_eq!(colors(&mut page), [red, blue, green]);
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    let modes = "['art','foreign'].map(id => getComputedStyle(document.getElementById(id))
                 .forcedColorAdjust).join()";
    assert_eq!(page.evaluate(modes).unwrap(), "preserve-parent-color,auto");
    assert_eq!(colors(&mut page), [black, blue, green]);
    page.evaluate("document.getElementById('art').style.forcedColorAdjust = 'none'").unwrap();
    assert_eq!(colors(&mut page), [red, blue, green]);
    page.evaluate("document.getElementById('art').style.forcedColorAdjust = 'auto'").unwrap();
    assert_eq!(colors(&mut page), [black; 3]);
    page.set_needs(Needs::default());
    assert_eq!(colors(&mut page), [red, blue, green]);
}

#[test]
fn forced_svg_preserves_inherited_system_paints_and_distinguishes_equal_author_rgb() {
    let mut page = Page::new(200.0, 100.0);
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    page.load_html(
        "<!doctype html><body style='margin:0;color:LinkText'>
         <svg width='200' height='100' style='display:block;forced-color-adjust:auto'>
           <g fill='Highlight' stroke='LinkText' stroke-width='8'>
             <rect x='10' y='10' width='40' height='40'/>
             <rect x='60' y='10' width='40' height='40' fill='#b5d5ff' stroke='#0000ee'/>
             <rect x='110' y='10' width='40' height='40' style='forced-color-adjust:none'
                   fill='#b5d5ff' stroke='#0000ee'/>
           </g>
           <g color='currentColor' fill='currentColor' stroke='currentColor' stroke-width='8'>
             <rect x='10' y='60' width='40' height='30'/>
             <rect x='60' y='60' width='40' height='30' fill='none'/>
           </g>
         </svg>",
        None,
    );
    let link = [0, 0, 238, 255];
    let highlight = [181, 213, 255, 255];
    let black = [0, 0, 0, 255];
    let paints = |page: &mut Page, x, y| [pixel(page, x, y), pixel(page, x - 20, y)];
    assert_eq!(paints(&mut page, 30, 30), [highlight, link]);
    assert_eq!(paints(&mut page, 80, 30), [black; 2]);
    assert_eq!(paints(&mut page, 130, 30), [highlight, link]);
    assert_eq!(paints(&mut page, 30, 75), [link; 2]);
    assert_eq!(paints(&mut page, 80, 75), [[255; 4], link]);
    page.set_needs(Needs::default());
    assert_eq!(paints(&mut page, 80, 30), [highlight, link]);
}

#[test]
fn forced_colors_paint_text_and_backgrounds_without_changing_inherited_author_colors() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>
         body { margin:0; color:red; background:lime; font:24px/40px sans-serif }
         div { height:40px }
         #keep { forced-color-adjust:none; background:blue }
         </style><div>Text</div><div id=keep>Text</div>",
        None,
    );
    let draw = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        assert!(page.render(&mut pixels, 200, 100, 1.0));
        pixels
    };
    let author = draw(&mut page);
    page.set_needs(Needs { more_contrast: true, ..Needs::default() });
    assert!(draw(&mut page) == author);
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    let forced = draw(&mut page);
    let row = 200 * 4;
    assert_eq!(&forced[..4], &[255; 4]);
    assert!(forced[..40 * row].as_chunks::<4>().0.contains(&[0, 0, 0, 255]));
    assert!(forced[40 * row..80 * row] == author[40 * row..80 * row]);
    assert_eq!(page.evaluate("getComputedStyle(keep).color").unwrap(), "rgb(255, 0, 0)");
    page.set_needs(Needs::default());
    assert!(draw(&mut page) == author);
}

#[test]
fn forced_colors_keep_system_keywords_distinct_from_equal_rgb_and_preserve_background_alpha() {
    let mut page = Page::new(200.0, 100.0);
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    page.load_html(
        "<!doctype html><style>
         body { margin:0; background:CanvasText; --system:Highlight }
         div { height:20px }
         </style><div style='background:var(--system)'></div>
         <div style='background-color:#b5d5ff'></div>
         <div style='background:transparent'></div>
         <div style='background:rgba(255,0,0,.5)'></div>
         <div style='color:LinkText;font:18px/20px sans-serif'><span>System</span></div>",
        None,
    );
    assert_eq!(pixel(&mut page, 10, 10), [181, 213, 255, 255]);
    assert_eq!(pixel(&mut page, 10, 30), [255; 4]);
    assert_eq!(pixel(&mut page, 10, 50), [0, 0, 0, 255]);
    let [r, g, b, a] = pixel(&mut page, 10, 70);
    assert!((127..=128).contains(&r) && r == g && g == b && a == 255);
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    assert!(pixels[80 * 200 * 4..].as_chunks::<4>().0.iter().any(|p| p[2] > p[0] && p[2] > p[1]));
}

/// The sizes that an `<svg>` and an `<img>` that only have a ratio of four to one
/// get instead of `@` in a page 400 wide.
fn sizes_of_bare_drawings(css: &str, body: &str) -> [String; 2] {
    let picture = "<img id=t src=\"data:image/svg+xml,\
                   <svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 4 1'/>\">";
    ["<svg id=t viewBox='0 0 4 1'></svg>", picture].map(|drawing| {
        let mut page = Page::new(400.0, 300.0);
        let body = body.replace('@', drawing);
        let base =
            "body{margin:0;line-height:0} b{display:block;width:60px} table{border-spacing:0} td{padding:0}";
        page.load_html(&format!("<!doctype html><style>{base} {css}</style>{body}"), None);
        page.wait();
        page.evaluate("(r => [r.width, r.height].join())(t.getBoundingClientRect())").unwrap()
    })
}

#[test]
fn drawings_with_only_a_ratio_fill_blocks_that_have_a_width() {
    let both = |css: &str, size: &str| {
        assert_eq!(sizes_of_bare_drawings(css, "<div>@</div>"), [size; 2], "{css}");
    };
    // <https://wpt.live/css/css-sizing/svg-intrinsic-size-002.html>
    both("div{width:200px}", "200,50");
    both("div{width:200px} #t{display:block}", "200,50");
    // <https://wpt.live/svg/coordinate-systems/abspos.html>
    both("div{position:relative;width:200px;height:90px} #t{position:absolute;inset:0}", "200,50");
    both("div{position:relative;width:200px;height:90px} #t{position:absolute}", "200,50");
}

#[test]
fn drawings_with_only_a_ratio_ask_blocks_that_fit_their_content_for_nothing() {
    // <https://wpt.live/css/css-sizing/svg-intrinsic-size-004.html>, and 009 and 010
    // for blocks. Floats and inline blocks are as wide as one of these two.
    for css in ["width:max-content", "width:min-content", "float:left", "display:inline-block"] {
        for own in ["inline", "block"] {
            let css = format!("div{{{css}}} #t{{display:{own}}}");
            assert_eq!(sizes_of_bare_drawings(&css, "<div>@</div>"), ["0,0"; 2], "{css}");
        }
    }
    // <https://wpt.live/css/css-sizing/replaced-element-transferred-size-flex.html>
    let sizes = sizes_of_bare_drawings("p{display:flex} #t{min-height:30px}", "<p><span>@</span><b></b></p>");
    assert_eq!(sizes, ["120,30"; 2]);
}

#[test]
fn drawings_with_only_a_ratio_do_not_vanish_as_items_or_in_cells() {
    let both = |css: &str, size: &str| {
        assert_eq!(sizes_of_bare_drawings(css, "<div>@<b></b></div>"), [size; 2], "{css}");
    };
    // <https://wpt.live/css/css-sizing/svg-intrinsic-size-001.html>
    both("div{display:flex;width:200px;align-items:start} #t{flex:none}", "200,50");
    // <https://wpt.live/css/css-flexbox/svg-root-as-flex-item-004.html>
    both("div{display:flex;width:200px;flex-direction:column;align-items:flex-start}", "200,50");
    // No test says what these are in browsers. An `<svg>` hides its overflow, so
    // it can get narrower than its content, like other boxes that do.
    let squeezed = |css: &str| {
        let css = format!("div{{display:flex;width:200px;align-items:start}} b{{flex:none}} {css}");
        sizes_of_bare_drawings(&css, "<div>@<b></b></div>")
    };
    assert_eq!(squeezed(""), ["140,35", "200,50"]);
    assert_eq!(squeezed("#t{flex-grow:1}"), ["140,35", "200,50"]);
    assert_eq!(squeezed("#t{overflow:visible}"), ["200,50"; 2]);
    assert_eq!(squeezed("#t{overflow:hidden}"), ["140,35"; 2]);
    both("div{display:inline-flex;align-items:start} b{width:0}", "300,75");
    both("div{display:grid;grid-template-columns:auto 1fr}", "300,75");
    both("div{display:grid;width:200px;grid-template-columns:minmax(0,1fr) minmax(0,1fr)}", "100,25");
    let cell = "<table><tr><td>@</td><td><b></b></td></tr></table>";
    assert_eq!(sizes_of_bare_drawings("", cell), ["300,75"; 2]);
    assert_eq!(sizes_of_bare_drawings("#t{display:block}", cell), ["300,75"; 2]);
    assert_eq!(sizes_of_bare_drawings("#t{max-width:24px}", cell), ["24,6"; 2]);
}

#[test]
fn drawings_with_one_size_make_the_other() {
    let size =
        |css: &str| sizes_of_bare_drawings(&format!("div{{width:max-content}} #t{{{css}}}"), "<div>@</div>");
    assert_eq!(size("height:40px"), ["160,40"; 2]);
    assert_eq!(size("width:40px"), ["40,10"; 2]);
}

#[test]
fn forced_colors_adjust_grid_rules_at_paint_and_respect_inherited_opt_out() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>
         body { margin:0 }
         #grid { display:grid; grid-template:40px 40px / 40px 40px; gap:10px;
                 column-rule:4px solid blue; row-rule:4px solid red }
         </style><div id=grid><i></i><i></i><i></i><i></i></div>",
        None,
    );
    let rules = |page: &mut Page| [pixel(page, 45, 20), pixel(page, 20, 45)];
    let author = [[0, 0, 255, 255], [255, 0, 0, 255]];
    let forced = [[0, 0, 0, 255]; 2];
    let media = "[matchMedia('(forced-colors)').matches, matchMedia('(forced-colors: active)').matches,
                  matchMedia('(forced-colors: none)').matches].join()";
    assert_eq!(rules(&mut page), author);
    page.set_needs(Needs { more_contrast: true, ..Needs::default() });
    assert_eq!(rules(&mut page), author);
    assert_eq!(page.evaluate(media).unwrap(), "false,false,true");
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    assert_eq!(page.evaluate(media).unwrap(), "true,true,false");
    assert_eq!(rules(&mut page), forced);
    page.evaluate("document.body.style.forcedColorAdjust = 'none'").unwrap();
    assert_eq!(page.evaluate("getComputedStyle(grid).forcedColorAdjust").unwrap(), "none");
    assert_eq!(rules(&mut page), author);
    page.evaluate("grid.style.forcedColorAdjust = 'auto'").unwrap();
    assert_eq!(rules(&mut page), forced);
    page.set_needs(Needs::default());
    assert_eq!(rules(&mut page), author);
    page.evaluate(
        "document.body.style.color = 'LinkText'; grid.style.color = 'currentColor';
         grid.style.columnRuleColor = 'currentColor'; grid.style.rowRuleColor = '#0000ee'; 0",
    )
    .unwrap();
    let link = [0, 0, 238, 255];
    assert_eq!(rules(&mut page), [link; 2]);
    page.set_needs(Needs { forced_colors: true, ..Needs::default() });
    assert_eq!(rules(&mut page), [link, forced[1]]);
}

#[test]
fn draws_boxes_exactly() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<body style='margin:0;background:#fafafa'><div style='width:50px;height:20px;background:red;border:5px solid blue'>",
        None,
    );
    assert_eq!(pixel(&mut page, 2, 2), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 5, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 54, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 55, 25), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 60, 30), [250, 250, 250, 255]);
}

const CLIP: &str = "<body style='margin:0'><style>div{width:40px;height:40px} a{display:block;width:90px;height:90px;\
    background:red}</style>";

#[test]
fn clips_overflow() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("{CLIP}<div style='overflow:hidden;border:5px solid blue'><a href=x>"), None);
    assert_eq!(pixel(&mut page, 44, 44), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 47, 47), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 52, 20), [255; 4]);
    assert_eq!(pixel(&mut page, 20, 52), [255; 4]);
    page.load_html(&format!("{CLIP}<div style='overflow:hidden;border-radius:20px'><a href=x>"), None);
    assert_eq!(pixel(&mut page, 20, 1), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 1, 1), [255; 4]);
    page.load_html(&format!("{CLIP}<div style='overflow-x:clip'><a href=x>"), None);
    assert_eq!(pixel(&mut page, 20, 60), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 60, 20), [255; 4]);
}

#[test]
fn pictures_stick_out_if_their_overflow_lets_them() {
    let red = [255, 0, 0, 255];
    let look = "position:absolute;left:0;top:0;width:20px;height:20px;padding:5px;";
    for (style, inside, padding, right, below) in [
        ("", true, false, false, false),
        ("display:inline", true, false, false, false),
        ("overflow:visible", true, true, true, true),
        ("overflow:visible;border-radius:15px", true, true, true, true),
        ("overflow:hidden", true, false, false, false),
        ("overflow-clip-margin:padding-box", true, true, false, false),
        ("overflow:clip visible", true, false, false, true),
    ] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!(
                "<body style='margin:0'><canvas id=c width=50 height=50
                 style='{look}object-fit:none;object-position:0 0;{style}'></canvas>
                 <svg style='{look}left:100px;{style}'><rect width=50 height=50 fill=red /></svg>
                 <script>g=c.getContext('2d');g.fillStyle='red';g.fillRect(0,0,50,50)</script>"
            ),
            None,
        );
        page.wait();
        for left in [0, 100] {
            for (at, shows) in [([15, 15], inside), ([27, 15], padding), ([40, 15], right), ([15, 40], below)]
            {
                let expected = if shows { red } else { [255; 4] };
                assert_eq!(pixel(&mut page, left + at[0], at[1]), expected, "{style} {left} {at:?}");
            }
        }
    }
}

#[test]
fn clicks_miss_what_is_clipped() {
    let base = Url::parse("http://127.0.0.1:1/").ok();
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("{CLIP}<div style='overflow:hidden'><a href=x>"), base.clone());
    assert!(page.link_at(20.0, 20.0).is_some() && page.link_at(60.0, 20.0).is_none());
    // The window takes over the clipping of the body.
    page.load_html(&format!("{CLIP}<style>body{{overflow:hidden;height:9px}}</style><a href=x>"), base);
    assert!(page.link_at(60.0, 60.0).is_some());
}

/// Overlapping boxes with the ids r, g and b, in those colors.
fn stack(r: &str, g: &str, b: &str) -> String {
    format!(
        "<body style='margin:0'><style>div{{position:absolute;top:0;left:0;width:50px;height:50px}}\
         #r{{background:red}} #g{{background:lime}} #b{{background:blue}}</style>\
         <div id=r style='{r}'><div id=g style='{g}'></div></div><div id=b style='{b}'></div>"
    )
}

#[test]
fn stacking_order_decides_drawing_and_hits() {
    let mut page = Page::new(200.0, 100.0);
    let mut top = |r: &str, g: &str, b: &str| {
        page.load_html(&stack(r, g, b), None);
        let [red, green, _, _] = pixel(&mut page, 20, 20);
        let drawn = if red > 0 {
            "r"
        } else if green > 0 {
            "g"
        } else {
            "b"
        };
        assert_eq!(page.element_id_at(20.0, 20.0).as_deref(), Some(drawn));
        drawn
    };
    assert_eq!(top("", "", ""), "b");
    assert_eq!(top("z-index:1", "", ""), "g");
    // Without a context around it, a box competes with those further out.
    assert_eq!(top("", "z-index:1", ""), "g");
    assert_eq!(top("z-index:0", "z-index:1", ""), "b");
    assert_eq!(top("", "z-index:-1", "z-index:-2"), "r");
    assert_eq!(top("z-index:1", "z-index:-1", ""), "g");
    assert_eq!(top("", "", "position:static"), "g");
}

#[test]
fn opacity_applies_to_a_group() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&stack("opacity:.5", "", "display:none"), None);
    // The red behind the green does not shine through.
    assert_eq!(pixel(&mut page, 20, 20), [127, 255, 127, 255]);
}

#[test]
fn fixed_boxes_stay_when_scrolling() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("{}<p style='height:900px'>", stack("position:fixed", "top:90px", "")), None);
    page.scroll_to(200.0);
    assert_eq!(pixel(&mut page, 20, 20), [255, 0, 0, 255]);
    assert_eq!(page.element_id_at(20.0, 20.0).as_deref(), Some("r"));
    assert_eq!(page.element_id_at(20.0, 95.0).as_deref(), Some("g"));
}

#[test]
fn far_boxes_are_only_skipped_out_of_view() {
    let mut page = Page::new(200.0, 100.0);
    let row = |n: i32| format!("<div style='height:10px;background:rgb(0,{},{})'></div>", n / 256, n % 256);
    let rows: String = (0..2000).map(row).collect();
    page.load_html(&format!("<body style='margin:0'>{rows}"), None);
    for first in [0, 1, 31, 32, 33, 700, 1990] {
        page.scroll_to(first as f32 * 10.0);
        for (y, n) in [(0, first), (9, first), (99, first + 9)] {
            assert_eq!(pixel(&mut page, 5, y), [0, (n / 256) as u8, (n % 256) as u8, 255]);
        }
    }
    // These move what is drawn, wherever it is in the page.
    let far = "<div style='height:9px;background:red;transform:translateY(-19000px)'></div>";
    page.load_html(&format!("<body style='margin:0'><div style='height:19000px'></div>{far}{rows}"), None);
    page.scroll_to(0.0);
    assert_eq!(pixel(&mut page, 5, 5), [255, 0, 0, 255]);
}

#[test]
fn only_containing_blocks_clip_absolute_boxes() {
    let mut page = Page::new(200.0, 100.0);
    let mut shown = |css: &str| {
        let html = "<div style='overflow:hidden;width:30px;height:30px;STYLE'><i id=t style='position:absolute;\
                    left:0;top:0;width:60px;height:60px;background:red'></i></div>";
        page.load_html(&format!("<body style='margin:0'>{}", html.replace("STYLE", css)), None);
        assert_eq!(page.element_id_at(50.0, 50.0).is_some(), pixel(&mut page, 50, 50) == [255, 0, 0, 255]);
        page.element_id_at(50.0, 50.0).is_some()
    };
    assert!(shown(""));
    assert!(!shown("position:relative"));
    assert!(!shown("position:absolute;clip:rect(0, 40px, auto, 0);overflow:visible"));
    assert!(shown("position:absolute;clip:rect(0 60px 60px 0);overflow:visible"));
}

#[test]
fn draws_images() {
    // Two pixels, red and blue.
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAADUlEQVR4nGP4zwAE/wEHAAH/4iOeWQAAAABJRU5ErkJggg==";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("<body style='margin:0'><img src='{png}' width=100 height=50>"), None);
    page.wait();
    assert_eq!(pixel(&mut page, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 90, 40), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 101, 10), [255; 4]);
    let svg = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='10' height='10' fill='lime'/></svg>";
    page.load_html(
        &format!("<body style='margin:0'><img src=\"{svg}\"><img src='data:image/png,broken'>"),
        None,
    );
    page.wait();
    assert_eq!(pixel(&mut page, 5, 5), [0, 255, 0, 255]);
}

#[test]
fn resolutions_of_sets_are_not_for_pictures_without_pixels() {
    let mut page = Page::new(200.0, 100.0);
    let svg = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>\
        <rect width='20' height='20' fill='red'/></svg>";
    page.load_html(
        &format!(
            "<body style='margin:0'><div style='height:50px;background:image-set(url(&quot;{svg}&quot;) 2x) \
             no-repeat'></div><img id=a srcset=\"{} 2x\">",
            svg.replace(' ', "%20"),
            svg = svg.replace('\'', "%27"),
        ),
        None,
    );
    page.wait();
    let red = [255, 0, 0, 255];
    assert_eq!([5, 15, 25].map(|x| pixel(&mut page, x, 5)), [red, red, [255; 4]]);
    assert_eq!(page.evaluate("a.naturalWidth").as_deref(), Ok("10"));
}

#[test]
fn sets_of_pictures_know_their_resolution() {
    // It has two pixels next to each other.
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAADUlEQVR4nGP4zwAE/wEHAAH/4iOeWQAAAABJRU5ErkJggg==";
    let mut page = Page::new(200.0, 100.0);
    let size = "a.getBoundingClientRect().width + ' ' + a.getBoundingClientRect().height";
    for (set, wanted) in [("0.5x", "4 2"), ("48dpi", "4 2"), ("1x, url(b) calc(0.25x * 2)", "2 1")] {
        let content = format!("content:image-set(url({png}) {set})");
        page.load_html(&format!("<body style='margin:0'><div id=a style='{content}'></div>"), None);
        page.wait();
        assert_eq!(page.evaluate(size).as_deref(), Ok(wanted), "{set}");
    }
    let style = format!("background:image-set(url({png}) 0.1x) no-repeat;width:99px;height:50px");
    page.load_html(&format!("<body style='margin:0'><div style='{style}'></div>"), None);
    page.wait();
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    assert_eq!([2, 17, 22].map(|x| pixel(&mut page, x, 5)), [red, blue, [255; 4]]);
    assert_eq!(pixel(&mut page, 2, 12), [255; 4]);
    // All of them are part of the computed value.
    page.load_html("<div id=a></div>", None);
    for (set, wanted) in [
        ("calc(2x * 3)", "6dppx"),
        ("calc(1x - 3x)", "0dppx"),
        ("max(1x, 192dpi)", "2dppx"),
        ("type(\"image/gif\") 2x", "2dppx type(\"image/gif\")"),
        ("1x type(\"a/b\"), url(q) 48dpi", "1dppx type(\"a/b\"), url(\"q\") 0.5dppx"),
        ("calc(1x + 1)", ""),
        ("calc(1deg + 1x)", ""),
        ("-1x", ""),
        ("1x 2x", ""),
        ("1x type(\"a\") type(\"a\")", ""),
    ] {
        for property in ["backgroundImage", "content"] {
            let script = format!(
                "a.style.{property} = ''; a.style.{property} = 'image-set(url(p) {set})';
                 getComputedStyle(a).{property}"
            );
            let found = page.evaluate(&script);
            let found = found.as_deref().map(|text| if text.contains("image-set") { text } else { "" });
            let wanted =
                if wanted.is_empty() { String::new() } else { format!("image-set(url(\"p\") {wanted})") };
            assert_eq!(found, Ok(&*wanted), "{property}: {set}");
        }
    }
}

#[test]
fn rejects_buffers_of_the_wrong_size() {
    let mut page = Page::new(10.0, 10.0);
    assert!(!page.render(&mut [0; 399], 10, 10, 1.0));
    assert!(!page.render(&mut [], 0, 0, 1.0));
}

#[test]
fn navigates_follows_links_and_goes_back() {
    let url = serve(&[
        ("/", HTML, "<title> One\n page </title><link rel=stylesheet href=/s.css><a href='two?x#y'>go</a>"),
        ("/s.css", CSS, "body{margin:0} a{display:block;height:50px;background:lime}"),
        ("/two?x", "302 Found\r\nLocation: /three", ""),
        ("/three", HTML, "<title>Three</title><div style='height:900px'></div><p id=y>here"),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url.clone());
    page.wait();
    assert_eq!(page.title(), "One page");
    assert_eq!(pixel(&mut page, 150, 40), [0, 255, 0, 255]);

    assert!(!page.click(10.0, 80.0));
    assert!(page.click(10.0, 10.0));
    page.wait();
    assert_eq!(page.title(), "Three");
    assert_eq!(page.url().unwrap().as_str(), format!("{url}three#y"));
    assert!(page.scroll() > 800.0);

    assert!(page.can_go_back() && !page.can_go_forward());
    page.go_back();
    page.wait();
    assert_eq!((page.title(), page.scroll()), ("One page", 0.0));
    page.go_forward();
    page.wait();
    assert_eq!(page.title(), "Three");
    assert!(page.scroll() > 800.0);
}

#[test]
fn web_pages_cannot_read_local_files() {
    const PAGE: &str = "<title>Web</title><body style='margin:0'><a id=link style='display:block'>x</a>
        <form id=form></form><script>
            var log = [], frame = document.createElement('iframe');
            const load = (tag, name, url) => new Promise((yes, no) => {
                const element = document.createElement(tag);
                Object.assign(element, { [name]: url, rel: 'stylesheet', onload: yes, onerror: no });
                document.body.append(element);
            });
            const work = url => new Promise((yes, no) => {
                Object.assign(new Worker(url), { onmessage: yes, onerror: no });
            });
            const ways = {
                fetch: dir => fetch(dir + 'secret.html'),
                opaque: dir => fetch(dir + 'secret.html', { mode: 'no-cors' }),
                redirect: () => fetch('/away'),
                request: dir => new Promise((yes, no) => {
                    const request = new XMLHttpRequest();
                    request.open('GET', dir + 'secret.html');
                    Object.assign(request, { onload: yes, onerror: no }).send();
                }),
                image: dir => load('img', 'src', dir + 'secret.svg'),
                script: dir => load('script', 'src', dir + 'secret.js'),
                sheet: dir => load('link', 'href', dir + 'secret.css'),
                worker: dir => work(dir + 'secret.js'),
                import: dir => work(URL.createObjectURL(new Blob([`importScripts('${dir}secret.js')`]))),
            };
            const read = dir => Object.entries(ways).forEach(async ([name, way]) => {
                try { await way(dir); log.push(name + ' read it') } catch { log.push(name) }
            });
        </script>";
    let dir = std::env::temp_dir().join(format!("spook-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in [
        ("secret.html", "<title>secret</title><img id=image src=secret.svg><script src=secret.js></script>"),
        ("secret.svg", "<svg xmlns='http://www.w3.org/2000/svg' width='7' height='7'></svg>"),
        ("secret.js", "self.secret = 'told'; postMessage('told')"),
        ("secret.css", "body { color: red }"),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let secret = Url::from_file_path(dir.join("secret.html")).unwrap();
    let away: &str = Box::leak(format!("302 Found\r\nLocation: {secret}").into_boxed_str());
    let url = serve(Box::leak(Box::new([("/", HTML, PAGE), ("/away", away, "")])));
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url.clone());
    page.wait();

    // Nothing happens when it wants to go there.
    page.evaluate(&format!("link.href = '{secret}'; 0")).unwrap();
    assert!(page.click(5.0, 5.0));
    page.wait();
    assert_eq!((page.title(), page.url()), ("Web", Some(&url)));
    for go in ["location = link.href", "form.action = link.href; form.submit()"] {
        page.evaluate(&format!("{go}; 0")).unwrap();
        page.wait();
        assert_eq!((page.title(), page.url()), ("Web", Some(&url)), "{go}");
    }
    // The same goes for frames, which stay empty.
    for go in
        ["frame.src = link.href; document.body.append(frame)", "frame.contentWindow.location = link.href"]
    {
        page.evaluate(&format!("{go}; 0")).unwrap();
        page.wait();
        let inside =
            "(d => [d.URL, d.title, d.images.length, frame.contentWindow.secret])(frame.contentDocument)";
        assert_eq!(page.evaluate(&format!("{inside}.join()")).as_deref(), Ok("about:blank,,0,"), "{go}");
    }
    page.evaluate("read(new URL('.', link.href).href); 0").unwrap();
    let all = "log.length === Object.keys(ways).length";
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.evaluate(all).as_deref() == Ok("true")
    });
    assert_eq!(
        page.evaluate("[...log.toSorted(), self.secret, document.images[0].naturalWidth].join()").as_deref(),
        Ok("fetch,image,import,opaque,redirect,request,script,sheet,worker,,0")
    );

    // The user may open the same file, which can show the others.
    page.navigate(secret);
    page.wait();
    assert_eq!(page.title(), "secret");
    assert_eq!(page.evaluate("self.secret + image.naturalWidth").as_deref(), Ok("told7"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn failures_show_an_error_page() {
    let mut page = Page::new(200.0, 100.0);
    page.navigate(Url::parse("ftp://<x>/").unwrap_or_else(|_| Url::parse("ftp://x/").unwrap()));
    page.wait();
    assert_eq!(page.title(), "Can’t open this page");
}

#[test]
fn addresses() {
    let parse = |s: &str| parse_address(s).map(|u| u.to_string());
    assert_eq!(parse("example.com/a"), Some("https://example.com/a".into()));
    assert_eq!(parse("localhost:8080"), Some("http://localhost:8080/".into()));
    assert_eq!(parse("http://x"), Some("http://x/".into()));
    assert_eq!(parse("hello world"), None);
    assert_eq!(parse(" "), None);
}

#[test]
fn history_does_not_load_documents_again() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    // Answers twice, then stops listening.
    let server = std::thread::spawn(move || {
        for title in ["One", "Two"] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let body = format!("<title>{title}</title><p id=a>x<div style='height:900px'></div><p id=b>y");
            let length = body.len();
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {HTML}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url.clone());
    page.wait();
    page.scroll_to(30.0);
    page.navigate(url.join("two#b").unwrap());
    page.wait();
    server.join().unwrap();

    page.go_back();
    assert_eq!((page.title(), page.scroll(), page.is_loading()), ("One", 30.0, false));
    page.resize(150.0, 100.0);
    page.go_forward();
    assert!(page.title() == "Two" && page.scroll() > 800.0 && !page.is_loading());
}

const JS: &str = "200 OK\r\nContent-Type: text/javascript";

#[test]
fn scripts_fill_and_change_pages() {
    let url = serve(&[
        (
            "/",
            HTML,
            "<title>App</title><link rel=stylesheet href=s.css><noscript>Turn it on</noscript><div id=root></div>\
             <script type=module src=a.js></script>",
        ),
        (
            "/s.css",
            CSS,
            "body{margin:0} button{display:block;width:100px;height:50px;padding:0;border:0;background:red}",
        ),
        (
            "/a.js",
            JS,
            "import { name } from './b.js'; const b = document.createElement('button'); b.id = name; root.append(b);\
             b.onclick = async () => { const text = await (await fetch('/data')).text();\
             b.style.background = 'lime'; document.title = text; history.pushState({ n: 1 }, '', '/state') };\
             onpopstate = e => { document.title = 'state ' + JSON.stringify(e.state) }",
        ),
        ("/b.js", JS, "export const name = 'made'"),
        ("/data", "200 OK\r\nContent-Type: text/plain", "Data"),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url.clone());
    page.wait();
    assert_eq!(page.title(), "App");
    assert_eq!(pixel(&mut page, 50, 25), [255, 0, 0, 255]);
    assert_eq!(page.element_id_at(50.0, 25.0).as_deref(), Some("made"));
    page.click(50.0, 25.0);
    page.wait();
    assert_eq!(page.title(), "Data");
    assert_eq!(pixel(&mut page, 50, 25), [0, 255, 0, 255]);
    assert_eq!(page.url(), url.join("state").ok().as_ref());
    assert!(page.can_go_back());
    page.go_back();
    page.wait();
    assert_eq!((page.title(), page.url()), ("state null", Some(&url)));
    assert_eq!(page.evaluate("getComputedStyle(made).width + made.offsetHeight").as_deref(), Ok("100px50"));
    assert_eq!(page.evaluate("history.length").as_deref(), Ok("2"));
    assert!(page.messages().is_empty());
}

#[test]
fn style_sheets_import_others() {
    let url = serve(&[
        ("/", HTML, "<style>@import 'css/a.css'; @import 'css/a.css' print;</style><p>"),
        ("/css/a.css", CSS, "@import url(b.css); @import 'a.css'; body{background:#080}"),
        ("/css/b.css", CSS, "body{background:red;margin:0} p{height:9px;background:blue}"),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    assert_eq!(pixel(&mut page, 5, 90), [0, 136, 0, 255]);
    assert_eq!(pixel(&mut page, 5, 20), [0, 0, 255, 255]);
}

#[test]
fn layers_that_are_named_before_imports_keep_their_order() {
    const NESTED: &str = "@layer b, a; @import url(green.css) layer(a); @import url(red.css) layer(b);";
    let url = serve(&[
        ("/red.css", CSS, "p{color:red}"),
        ("/green.css", CSS, "p{color:green}"),
        ("/nested.css", CSS, NESTED),
        ("/0", HTML, "<link rel=stylesheet href=nested.css><p>a"),
        ("/1", HTML, "<style>@layer b; @import url(green.css) layer(a); @layer b{p{color:red}}</style><p>a"),
        (
            "/2",
            HTML,
            "<style>@layer c.b, c.a; @import url(green.css) layer(c.a); @import url(red.css) layer(c.b);</style><p>a",
        ),
        ("/3", HTML, "<style>@import url(nested.css) layer(x);</style><p>a"),
        ("/4", HTML, "<style>@import url(nested.css); @layer b{p{color:red}}</style><p>a"),
        // A layer is there even if its sheet is not.
        (
            "/5",
            HTML,
            "<style>@import url(none.css) layer(b); @import url(green.css) layer(a); @layer b{p{color:red}}</style><p>a",
        ),
        // Those that are named later change nothing.
        (
            "/6",
            HTML,
            "<style>@import url(red.css) layer(a); @import url(green.css) layer(b); @layer b, a;</style><p>a",
        ),
    ]);
    for path in ["0", "1", "2", "3", "4", "5", "6"] {
        let mut page = Page::new(200.0, 100.0);
        page.navigate(url.join(path).unwrap());
        page.wait();
        let color = page.evaluate("getComputedStyle(document.querySelector('p')).color");
        assert_eq!(color.as_deref(), Ok("rgb(0, 128, 0)"), "{path}");
    }
}

#[test]
fn computed_addresses_keep_how_to_ask_for_them() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<p style='background-image: url(\"a.png\" referrer-policy(origin) integrity(\"b\")), url(\"#c\"), url(d)'>";
    page.load_html(html, Some(Url::parse("https://e.org/f/").unwrap()));
    let image = page.evaluate("getComputedStyle(document.querySelector('p')).backgroundImage").unwrap();
    let right = "url(\"https://e.org/f/a.png\" integrity(\"b\") referrer-policy(origin)), url(\"#c\"), url(\"https://e.org/f/d\")";
    assert_eq!(image, right);
}

/// Draws a 100px box with a style at 20, 20.
fn styled(css: &str) -> Page {
    let mut page = Page::new(200.0, 100.0);
    let html = format!("<body style='margin:20px'><div id=t style='width:100px;height:100px;{css}'>");
    page.load_html(&html, None);
    page
}

#[test]
fn draws_gradients() {
    let mut page = styled("background:linear-gradient(to right,red 50%,blue 0)");
    assert_eq!(pixel(&mut page, 69, 50), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 70, 50), [0, 0, 255, 255]);
    let mut page = styled("background:repeating-linear-gradient(red 0 10px,blue 0 20px) 0 0/50px no-repeat");
    assert_eq!(pixel(&mut page, 20, 45), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 20, 55), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 80, 55), [255, 255, 255, 255]);
    let mut page = styled("background:radial-gradient(circle 20px,red 100%,blue 0) 0 0/50px 50px space");
    assert_eq!(pixel(&mut page, 95, 95), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 70, 70), [0, 0, 255, 255]);
}

#[test]
fn backgrounds_of_rows_go_on_in_the_next_column() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<body style='margin:0'><div style='columns:2;column-gap:0;column-fill:auto;width:100px;height:30px'>\
                <table style='border-spacing:0;width:100%'>\
                <tr style='height:60px;background:repeating-linear-gradient(red 0 10px,blue 0 20px)'><td>";
    page.load_html(html, None);
    assert_eq!(pixel(&mut page, 45, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 95, 5), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 95, 15), [255, 0, 0, 255]);
}

#[test]
fn draws_pictures_as_borders() {
    let image =
        "border:20px solid lime;box-sizing:border-box;border-image:linear-gradient(to right,red 50%,blue 0)";
    // The left third is red, the right one blue, and nothing is in the middle.
    let mut page = styled(&format!("{image} 30"));
    assert_eq!(pixel(&mut page, 22, 60), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 118, 60), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 60, 60), [255; 4]);
    let mut page = styled(&format!("{image} 30 fill / 10px / 5px"));
    assert_eq!(pixel(&mut page, 16, 60), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 60, 60), [255, 0, 0, 255]);
    // Without a picture the usual border is there, and `border` sets it back.
    let mut page = styled("border:20px solid lime;border-image:url(nothing) 30");
    assert_eq!(pixel(&mut page, 22, 60), [0, 255, 0, 255]);
    let mut page = styled(&format!("{image} 30;border:20px solid lime"));
    assert_eq!(pixel(&mut page, 22, 60), [0, 255, 0, 255]);
}

/// A page with a fieldset that has a legend over its red border.
fn with_legend(fieldset: &str, height: u32) -> Page {
    let mut page = Page::new(200.0, 100.0);
    let html = format!(
        "<!doctype html><style>body,fieldset{{margin:0;padding:0}} fieldset{{border:20px solid red;{fieldset}}}
         legend{{padding:0;width:40px;height:{height}px}} p{{margin:0;height:200px;background:blue}}</style>
         <fieldset id=f><legend id=l></legend><p id=p></p></fieldset>"
    );
    page.load_html(&html, None);
    page.wait();
    page
}

#[test]
fn borders_leave_room_for_a_legend() {
    let mut page = with_legend("", 20);
    assert_eq!(pixel(&mut page, 40, 10), [255; 4]);
    for x in [10, 70, 190] {
        assert_eq!(pixel(&mut page, x, 10), [255, 0, 0, 255], "{x}");
    }
    assert_eq!(pixel(&mut page, 40, 30), [0, 0, 255, 255]);
    // The border goes through the middle of a higher one.
    let mut page = with_legend("", 40);
    assert_eq!(pixel(&mut page, 100, 5), [255; 4]);
    assert_eq!(pixel(&mut page, 100, 15), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 40, 15), [255; 4]);
    assert_eq!(pixel(&mut page, 100, 35), [255; 4]);
    assert_eq!(pixel(&mut page, 40, 45), [0, 0, 255, 255]);
}

#[test]
fn blocks_that_moved_in_inline_boxes_scroll_as_far_as_others() {
    let heights = |css: &str| {
        let mut page = Page::new(800.0, 600.0);
        page.load_html(
            &format!(
                "<style>.a {{ width: 50px; height: 10px; {css} }}
                 p {{ margin: 0; height: 50px; position: relative }}</style>
                 <div class=a><span><p style=bottom:30px></p></span></div><div class=a><p style=bottom:30px></p></div>
                 <div class=a><span><p style=top:30px></p></span></div>"
            ),
            None,
        );
        page.evaluate("[...document.querySelectorAll('.a')].map(e => e.scrollHeight).join()").unwrap()
    };
    assert_eq!(heights(""), "20,20,80");
    // What scrolls also gets to where they would be if they had not moved.
    assert_eq!(heights("overflow: hidden"), "50,50,80");
}

#[test]
fn positioned_boxes_without_a_size_leave_nothing_to_scroll_to() {
    let sizes = |css: &str| {
        let mut page = Page::new(800.0, 600.0);
        page.load_html(
            &format!(
                "<!doctype html><style>.a {{ width: 50px; height: 10px; position: relative }}
                 i {{ display: block; left: 70px; top: 30px }} b {{ display: block; width: 5px; height: 5px }}
                 {css}</style><div class=a><i></i></div><div class=a><i><b></b></i></div>"
            ),
            None,
        );
        let sizes = "[...document.querySelectorAll('.a')].map(e => [e.scrollWidth, e.scrollHeight]).join()";
        page.evaluate(sizes).unwrap()
    };
    for overflow in ["visible", "hidden", "clip"] {
        for position in ["absolute", "relative"] {
            let css =
                format!(".a {{ overflow: {overflow} }} i {{ position: {position}; width: 0; height: 0 }}");
            // What is in them still counts.
            assert_eq!(sizes(&css), "50,10,75,35", "{css}");
        }
    }
}

#[test]
fn legends_stay_where_they_are_when_their_fieldset_scrolls() {
    let mut page = with_legend("overflow:scroll;height:50px", 40);
    page.evaluate("l.style.background = 'lime'; f.scrollTop = 30").unwrap();
    assert_eq!(pixel(&mut page, 40, 10), [0, 255, 0, 255]);
    let tops = "[f.scrollTop, l.getBoundingClientRect().top, p.getBoundingClientRect().top].join()";
    assert_eq!(page.evaluate(tops).unwrap(), "30,0,10");
    assert_eq!(page.evaluate("[f.scrollHeight, getComputedStyle(f).height].join()").unwrap(), "200,50px");
}

#[test]
fn draws_shadows() {
    let mut page = styled("box-shadow:10px 10px red,inset 0 0 0 5px blue");
    assert_eq!(pixel(&mut page, 125, 90), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 22, 50), [0, 0, 255, 255]);
    // Nothing of it is under the box.
    assert_eq!(pixel(&mut page, 60, 60), [255, 255, 255, 255]);
    let mut page = styled("box-shadow:0 0 20px black");
    let edge = pixel(&mut page, 120, 60)[0];
    assert!((120..140).contains(&edge), "{edge}");
    assert!((200..225).contains(&pixel(&mut page, 130, 60)[0]));
}

#[test]
fn draws_shadows_of_rows() {
    let with = |css: &str| {
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<!doctype html><style>body {{ margin: 20px }} table {{ border-spacing: 0 }} td {{ padding: 0; width: 100px; height: 20px }}
                 {css} {{ box-shadow: 10px 0 red, inset 0 0 0 5px blue }}</style>
             <table><col><tbody><tr><td><tr id=t><td></table>"
        );
        page.load_html(&html, None);
        [(125, 30), (125, 50), (22, 30), (22, 50)].map(|(x, y)| pixel(&mut page, x, y))
    };
    let (white, red, blue) = ([255; 4], [255, 0, 0, 255], [0, 0, 255, 255]);
    assert_eq!(with("#t"), [white, red, white, blue]);
    assert_eq!(with("tbody"), [red, red, blue, blue]);
    assert_eq!(with("col"), [white; 4]);
    assert_eq!(with("table { border-collapse: collapse } #t"), [white; 4]);
}

#[test]
fn transforms_move_boxes_and_clicks() {
    let mut page = styled("background:red;transform:translateX(50px) scale(.5)");
    assert_eq!(pixel(&mut page, 100, 60), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 90, 60), [255, 255, 255, 255]);
    assert_eq!(page.element_id_at(100.0, 60.0).as_deref(), Some("t"));
    assert_eq!(page.element_id_at(90.0, 60.0), None);
    let mut page = styled("background:red;rotate:45deg");
    assert_eq!(page.element_id_at(25.0, 25.0), None);
    assert_eq!(page.element_id_at(70.0, 5.0).as_deref(), Some("t"));
}

#[test]
fn backgrounds_can_be_cut_to_the_text() {
    let mut page = styled("background:red;background-clip:text;color:transparent;font-size:100px");
    assert_eq!(pixel(&mut page, 60, 60), [255, 255, 255, 255]);
}

fn pixels_of(html: &str) -> Vec<u8> {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    pixels
}

/// Whether two pages look the same, and not empty.
fn assert_same(one: &str, other: &str) {
    let (one_pixels, other_pixels) = (pixels_of(one), pixels_of(other));
    assert!(one_pixels.iter().any(|part| *part != 255), "{one}");
    let far = one_pixels.iter().zip(&other_pixels).filter(|(a, b)| a.abs_diff(**b) > 2).count();
    assert_eq!(far, 0, "{one} {other}");
}

#[test]
fn backgrounds_cut_to_text_have_the_edges_of_text() {
    let page = |css: &str| {
        format!("<body style='margin:0;font:23px serif'><div style='{css}'>Some <i>text</i></div>")
    };
    let clipped = "color:transparent;background:black;background-clip:text";
    assert_same(&page(clipped), &page("color:black"));
    // Each part of a box in columns has its own letters.
    let columns = |css: &str| {
        format!(
            "<body style='margin:0;font:20px/20px serif;columns:2;column-gap:0;column-fill:auto;height:20px;\
             orphans:1;widows:1'><div style='{css}'>One<br>Two</div>"
        )
    };
    assert_same(&columns(clipped), &columns("color:black"));
}

#[test]
fn backgrounds_can_be_cut_to_the_border() {
    let page = |css: &str| {
        format!(
            "<body style='margin:10px;font:23px serif'><div style='height:40px;padding:4px;{css}'>Text</div>"
        )
    };
    for border in ["12px solid", "12px double", "8px dashed", "8px dotted", "12px solid;border-radius:20px"] {
        let clipped = |clip: &str, text: &str| {
            page(&format!(
                "color:{text};background:green;background-clip:{clip};border:{border};border-color:transparent"
            ))
        };
        let is = |text: &str| page(&format!("color:{text};border:{border};border-color:green"));
        assert_same(&clipped("border-area", "black"), &is("black"));
        // Letters in a light color are thicker on macOS, but not those that cut.
        let dark = |page: String| page.replace("green", "darkgreen");
        assert_same(&dark(clipped("text border-area", "transparent")), &dark(is("green")));
    }
    let mut page =
        styled("color:transparent;border:10px solid #0000;background:border-area linear-gradient(red,red)");
    assert_eq!(pixel(&mut page, 60, 60), [255; 4]);
    // These styles make some sides of a border darker, but not of what is cut.
    let mut page = styled("color:transparent;border:10px inset #0000;background:border-area rgb(0,200,0)");
    let shown = |[red, green, blue, _]: [u8; 4]| red < 3 && green > 197 && blue < 3;
    assert!((0..100).any(|y| shown(pixel(&mut page, 60, y))));
    assert!((0..100).all(|y| {
        let [red, green, _, _] = pixel(&mut page, 60, y);
        red > 2 || green > 197
    }));
    for (script, value) in [
        ("getComputedStyle(t).backgroundOrigin", "border-box"),
        ("getComputedStyle(t).backgroundClip", "border-area"),
        ("t.style.backgroundOrigin", "border-box"),
        (
            "t.style.backgroundClip = 'text  border-area, text'; t.style.backgroundClip",
            "border-area text, text",
        ),
        ("t.style.backgroundClip = 'text text'; t.style.backgroundClip", "border-area text, text"),
    ] {
        assert_eq!(page.evaluate(script).as_deref(), Ok(value), "{script}");
    }
}

#[test]
fn a_part_of_a_picture_can_take_its_place() {
    let picture = "data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 width=%2240%22 height=%2240%22>\
                   <rect width=%2240%22 height=%2240%22 fill=%22red%22/>\
                   <rect x=%2220%22 y=%2220%22 width=%2220%22 height=%2220%22 fill=%22blue%22/></svg>";
    let load = |css: &str| {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!("<body style='margin:0'><img id=a style='display:block;{css}' src='{picture}'>"),
            None,
        );
        page.wait();
        page
    };
    let size = "[a.offsetWidth, a.offsetHeight].join()";
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let mut page = load("object-view-box:xywh(50% 20px 20px 50%)");
    assert_eq!(page.evaluate(size).as_deref(), Ok("20,20"));
    assert_eq!([1, 18].map(|at| pixel(&mut page, at, at)), [blue; 2]);
    let mut page = load("object-view-box:inset(10px 0 0 10px);width:90px");
    assert_eq!(page.evaluate(size).as_deref(), Ok("90,90"));
    assert_eq!([2, 27, 33, 87].map(|at| pixel(&mut page, at, at)), [red, red, blue, blue]);
    for (wrong, text) in
        [("circle(1px)", "none"), ("inset(1px) border-box", "none"), ("inset(1px)", "inset(1px)")]
    {
        let script = format!(
            "a.style.objectViewBox = ''; a.style.objectViewBox = '{wrong}';
                              getComputedStyle(a).objectViewBox"
        );
        assert_eq!(page.evaluate(&script).as_deref(), Ok(text), "{wrong}");
    }
}

#[test]
fn local_backgrounds_scroll_with_the_content() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>body{margin:0} #a{overflow:hidden;width:60px;height:60px;border:10px solid #0000;\
                background:linear-gradient(red 50%,blue 50%) local border-box,lime local}\
                #b{height:120px}</style><div id=a><div id=b></div></div>";
    page.load_html(html, None);
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    // It covers all that can be scrolled to, but nothing behind the border.
    assert_eq!([12, 68].map(|y| pixel(&mut page, 40, y)), [red; 2]);
    assert_eq!(pixel(&mut page, 40, 5), [255; 4]);
    page.evaluate("a.scrollTop = 30; ''").unwrap();
    assert_eq!([12, 36, 44, 68].map(|y| pixel(&mut page, 40, y)), [red, red, blue, blue]);
    page.evaluate("a.style.overflow = 'visible'; ''").unwrap();
    assert_eq!([5, 36, 44, 75].map(|y| pixel(&mut page, 40, y)), [red, red, blue, blue]);
    let script = "getComputedStyle(a).backgroundAttachment";
    assert_eq!(page.evaluate(script).as_deref(), Ok("local, local"));
}

#[test]
fn lists_can_have_gradients_as_markers() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>body{margin:0} ul{margin:0;padding:0;font-size:20px;list-style:inside linear-gradient(red,red)}\
                </style><ul id=a><li>a</ul>";
    page.load_html(html, None);
    // They are as wide as the text is high.
    assert_eq!([2, 10, 18].map(|x| pixel(&mut page, x, 10)), [[255, 0, 0, 255]; 3]);
    assert_eq!(pixel(&mut page, 21, 10), [255; 4]);
    let script = "a.style.listStyleImage = 'radial-gradient(1em at 0px 0px, red, blue)';
        [a.style.listStyleImage, getComputedStyle(a).listStyleImage].join()";
    let wanted = "radial-gradient(1em at 0px 0px, red, blue),\
                  radial-gradient(20px at 0px 0px, rgb(255, 0, 0), rgb(0, 0, 255))";
    assert_eq!(page.evaluate(script).as_deref(), Ok(wanted));
    let script = "a.style.listStyle = 'none'; getComputedStyle(a).listStyleImage";
    assert_eq!(page.evaluate(script).as_deref(), Ok("none"));
}

#[test]
fn fixed_backgrounds_scroll_with_boxes_that_have_a_transform() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>body{margin:0} #a{width:40px} i{display:block;width:40px;height:40px;\
                background:linear-gradient(red 50%,blue 50%) fixed}</style><div id=a><i></i></div>";
    page.load_html(html, None);
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    let mut colors = |script: &str| {
        page.evaluate(&format!("{script}; ''")).unwrap();
        [5, 35].map(|y| pixel(&mut page, 20, y))
    };
    // The picture is as high as the window.
    assert_eq!(colors(""), [red; 2]);
    // One that changes nothing counts, also on something further out.
    assert_eq!(colors("a.firstChild.style.transform = 'translate(0)'"), [red, blue]);
    assert_eq!(colors("a.firstChild.style.transform = 'none'"), [red; 2]);
    assert_eq!(colors("a.style.transform = 'rotate(180deg)'"), [blue, red]);
    assert_eq!(colors("a.style.transform = ''"), [red; 2]);
    // Inline boxes have none.
    assert_eq!(colors("a.style.display = 'inline'; a.style.transform = 'scale(2)'"), [red; 2]);
}

#[test]
fn absurd_values_do_no_harm() {
    let huge = "transform:matrix3d(1,1,1,1,7e40,1,1,1,1,1,1,1,1,1,1,1)";
    for css in [
        huge,
        "transform:scale(1e30);background:linear-gradient(red,blue)",
        "transform:rotate(1e9turn) scale(0)",
        "box-shadow:0 0 1e9px 1e9px red,inset 1e30px 0 1e30px red",
        "background:repeating-linear-gradient(red 0,blue 1e-30px) 0 0/1e-20px 1e-20px",
        "background:repeating-radial-gradient(red,blue 0) space 0 0/.001px .001px",
        "background:conic-gradient(at 1e30px,red,blue) 1e30px 0/1e30px",
        "border:9px solid;border-image:linear-gradient(red,blue) 1e-30 / 1e30px / 1e30px round space",
        "border:9px solid;border-image:linear-gradient(red,blue) 1e-9 fill / 1e-9px repeat",
        "text-shadow:0 0 1e9px red;outline:1e9px solid;outline-offset:-1e9px",
    ] {
        let mut page = styled(css);
        pixel(&mut page, 60, 60);
        page.element_id_at(60.0, 60.0);
    }
}

#[test]
fn draws_collapsed_borders_and_row_backgrounds() {
    let mut page = Page::new(200.0, 100.0);
    let table = "<body style='margin:0'><table style='border-collapse:collapse;background:yellow'>
        <tr style='background:lime'><td style='border:4px solid red;padding:0;width:30px;height:30px'>
        <td style='border:10px solid blue;padding:0;width:30px'></table>";
    page.load_html(table, None);
    assert_eq!(pixel(&mut page, 1, 20), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 20, 20), [0, 255, 0, 255]);
    // The wider border wins where two meet.
    assert_eq!(pixel(&mut page, 38, 20), [0, 0, 255, 255]);
    let table = "<body style='margin:0'><table cellspacing=10 cellpadding=0 style='background:yellow'>
        <tr style='background:lime'><td width=30 height=30><td width=30></table>";
    page.load_html(table, None);
    assert_eq!(pixel(&mut page, 20, 20), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 45, 20), [255, 255, 0, 255]);
}

#[test]
fn absurd_tables_do_no_harm() {
    // Unoptimized builds need much more stack for each.
    let nested = "<table style='height:100%'><tr><td style='height:100%'>".repeat(60);
    let spans = "<tr>".to_owned() + &"<td colspan=1000 rowspan=65534>x".repeat(300);
    let collapse = "<table style='border-collapse:collapse' border=1>";
    let many = "<table><tr>".to_owned() + &"<td>".repeat(20_000);
    for html in [nested, format!("<table>{spans}"), format!("{collapse}{}", spans.repeat(3)), many] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(&html, None);
        pixel(&mut page, 5, 5);
    }
}

#[test]
fn clip_paths_cut_drawing_and_hits() {
    let shapes = [
        // The first point is inside, the second one outside.
        ("inset(10px 20px 30px 5px)", [10, 15], [90, 15]),
        ("rect(auto 50px 50px auto)", [40, 40], [60, 40]),
        ("xywh(50% 0 50% 100%)", [60, 40], [40, 40]),
        ("circle()", [50, 5], [5, 5]),
        ("ellipse(50px 10px at 50% 20px)", [5, 20], [50, 40]),
        ("polygon(0 0, 100% 0, 0 100%)", [20, 20], [80, 80]),
        (
            "polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, 25% 25%, 75% 25%, 75% 75%, 25% 75%, 25% 25%)",
            [10, 50],
            [50, 50],
        ),
        ("path('M0 0H50V100H0Z')", [40, 40], [60, 40]),
        ("shape(from left top, hline by 50%, line to 50px 100%, hline to left, close)", [40, 40], [60, 40]),
        ("url(#half)", [40, 40], [60, 40]),
    ];
    let mut page = Page::new(200.0, 200.0);
    for (shape, inside, outside) in shapes {
        page.load_html(
            &format!(
                "<body style='margin:0'><style>#t{{width:100px;height:100px;background:red;\
                 clip-path:{shape}}}</style><div id=t></div><svg><clipPath id=half><rect width=50 height=100 /></clipPath></svg>"
            ),
            None,
        );
        for (at, shows) in [(inside, true), (outside, false)] {
            let drawn = pixel(&mut page, at[0], at[1]) == [255, 0, 0, 255];
            let hit = page.element_id_at(at[0] as f32, at[1] as f32).as_deref() == Some("t");
            assert_eq!((drawn, hit), (shows, shows), "{shape} at {at:?}");
        }
    }
}

#[test]
fn paint_containment_clips() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("{CLIP}<div style='contain:paint'><a href=x>"), None);
    assert_eq!(pixel(&mut page, 20, 20), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 60, 20), [255; 4]);
}

#[test]
fn masks_hide_parts() {
    let red = |mask: &str, x: usize| {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!(
                "<body style='margin:0'><div style='width:100px;height:50px;background:red;{mask}'></div>\
                 <svg><mask id=dim><rect width=50 height=50 fill=lime /></mask></svg>"
            ),
            None,
        );
        255 - pixel(&mut page, x, 20)[1]
    };
    assert_eq!((red("mask-image:none", 25), red("mask-image:none", 75)), (255, 255));
    let half = "linear-gradient(90deg,#000 50%,#0000 0)";
    let masked = |css: &str| (red(css, 25), red(css, 75));
    assert_eq!(masked(&format!("-webkit-mask:{half}")), (255, 0));
    assert_eq!(masked(&format!("mask:{half} 50px 0")), (0, 255));
    assert_eq!(masked(&format!("mask:{half} no-repeat 0 0/60px")), (255, 0));
    // Several go together from the last to the first.
    let all = "linear-gradient(#000,#000)";
    assert_eq!(masked(&format!("mask:{half},{all}")), (255, 255));
    assert_eq!(masked(&format!("mask:{half} intersect,{all}")), (255, 0));
    assert_eq!(masked(&format!("mask:{all} exclude,{half}")), (0, 255));
    assert_eq!(masked(&format!("mask:{all} subtract,{half}")), (0, 255));
    // Brightness counts for the masks of SVG.
    assert_eq!(masked("mask-image:url(#dim)"), (182, 0));
    assert_eq!(masked("mask:url(#dim) alpha"), (255, 0));
    // A picture that is missing hides everything.
    assert_eq!(masked("mask-image:url(missing.png)"), (0, 0));
}

#[test]
fn filters_and_blend_modes_change_colors() {
    let drawn = |css: &str| {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!(
                "<style>body{{margin:0;background:#ff0}} div{{width:50px;height:50px}} {css}</style>\
                 <div id=a><div id=b></div></div>"
            ),
            None,
        );
        let [r, g, b, _] = pixel(&mut page, 25, 25);
        [r, g, b]
    };
    assert_eq!(drawn("#a{background:#f00;filter:invert(1)}"), [0, 255, 255]);
    assert_eq!(drawn("#a{background:#f00;filter:brightness(0) opacity(0)}"), [255, 255, 0]);
    assert_eq!(drawn("#a{height:20px;background:#f00;filter:drop-shadow(0 20px #00f)}"), [0, 0, 255]);
    // One bad function makes all of it invalid.
    assert_eq!(drawn("#a{background:#f00;filter:invert(1) blur(-1px)}"), [255, 0, 0]);
    assert_eq!(drawn("#a{backdrop-filter:invert(1)}"), [0, 0, 255]);
    assert_eq!(drawn("#a{opacity:.999} #b{backdrop-filter:invert(1)}"), [255, 255, 0]);
    assert_eq!(drawn("#a{background:#0ff;mix-blend-mode:multiply}"), [0, 255, 0]);
    // Blending stays within its group.
    assert_eq!(drawn("#a{isolation:isolate} #b{background:#0ff;mix-blend-mode:multiply}"), [0, 255, 255]);
    assert_eq!(
        drawn("#a{background:linear-gradient(#f0f,#f0f) #0ff;background-blend-mode:multiply}"),
        [0, 0, 255]
    );
}

#[test]
fn nested_filters_are_not_exponential() {
    let html = "<div style='filter:blur(5px);opacity:.9;backdrop-filter:blur(5px)'>".repeat(30) + "a";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&html, None);
    pixel(&mut page, 1, 1);
}

#[test]
fn canvases_show_what_scripts_draw() {
    let html = "<body style='margin:0'><canvas id=c width=100 height=50 style='display:block'></canvas><script>\
        const g = c.getContext('2d'); g.fillStyle = 'red'; g.fillRect(0, 0, 50, 50); g.save();\
        g.translate(75, 25); g.beginPath(); g.arc(0, 0, 20, 0, 7); g.fillStyle = '#00f8'; g.fill();\
        document.title = g.fillStyle; g.restore(); document.title += g.fillStyle + [...g.getImageData(10, 10, 1, 1).data]\
        </script>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    page.wait();
    assert_eq!(page.title(), "rgba(0, 0, 255, 0.533)#ff0000255,0,0,255");
    assert_eq!(pixel(&mut page, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 75, 25), [119, 119, 255, 255]);
    assert_eq!(pixel(&mut page, 98, 2), [255; 4]);
    page.evaluate("g.fillRect(0, 0, 100, 100)").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(pixel(&mut page, 98, 2), [255, 0, 0, 255]);
    page.evaluate("c.width = 60").unwrap();
    assert_eq!(pixel(&mut page, 10, 10), [255; 4]);
}

#[test]
fn pages_say_whether_they_can_be_dark() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<body><p id=p style='color-scheme: light'><script>
        const meta = document.createElement('meta'), box = document.createElement('div');
        meta.name = 'color-scheme'; meta.content = 'dark'; box.append(meta);
        const look = () => [document.documentElement, p].map(e => getComputedStyle(e).colorScheme + getComputedStyle(e).color);
        const looks = [];
        const see = () => looks.push(look().join().replaceAll('rgb(255, 255, 255)', ' dark').replaceAll('rgb(0, 0, 0)', ' light'));
        see(); document.body.append(box); see(); meta.content = 'dark; color: red'; see(); meta.content = 'dark';
        see(); box.remove(); see(); document.title = looks.join('|');
        </script>",
        None,
    );
    page.wait();
    // The color of `p` is inherited from the root element.
    let (light, dark) = ("normal light,light light", "normal dark,light dark");
    assert_eq!(page.title(), format!("{light}|{dark}|{light}|{dark}|{light}"));
}

#[test]
fn canvas_filters_can_be_elements() {
    let html = "<body><a href=''><svg width=0 height=0>\
        <filter id=green color-interpolation-filters=sRGB>\
        <feColorMatrix values='0 0 0 0 0  0 0 0 0 1  0 0 0 0 0  0 0 0 0 1'/></filter>\
        <filter id=link><feFlood flood-color='color-mix(in srgb, currentColor 99%, transparent)'/></filter>\
        </svg></a><script>\
        const fill = filter => {\
            const g = document.createElement('canvas').getContext('2d');\
            g.filter = filter; g.fillStyle = 'red'; g.fillRect(0, 0, 50, 50);\
            try { return [...g.getImageData(25, 25, 1, 1).data].join() } catch (e) { return e.name }\
        };\
        document.title = ['url(#green)', 'brightness(1.8) url(#green)', 'url(#link)', 'url(#none)'].map(fill).join(' ')\
        </script>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    page.wait();
    assert_eq!(page.title(), "0,255,0,255 0,255,0,255 SecurityError 255,0,0,255");
}

fn drawn(page: &mut Page, width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0; (width * height * 4) as usize];
    assert!(page.render(&mut pixels, width, height, 1.0));
    pixels
}

fn type_text(page: &mut Page, text: &str) {
    for c in text.chars() {
        page.key_pressed(&Key { key: c.to_string(), ..Key::default() });
    }
}

#[test]
fn text_controls_are_edited() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<style>body{margin:0} *{outline:none} input,textarea{display:block;font:20px monospace;border:0;\
                padding:0;width:120px;margin:0;color:#00f} textarea{height:90px}</style>\
                <input id=a value=hello><textarea id=b></textarea><input id=c type=checkbox style='width:20px;height:20px'>";
    page.load_html(html, None);
    let blank = drawn(&mut page, 300, 200);
    // Selecting with the mouse, from the middle to far beyond the end.
    page.mouse_pressed(37.0, 10.0, 0, Modifiers::default());
    page.mouse_moved(280.0, 10.0, Modifiers::default());
    assert_eq!(page.selected_text().as_deref(), Some("lo"));
    assert_ne!(drawn(&mut page, 300, 200), blank);
    page.mouse_released(280.0, 10.0, 0, Modifiers::default());
    type_text(&mut page, "p me, this is far too long to fit");
    assert_eq!(page.evaluate("a.value").as_deref(), Ok("help me, this is far too long to fit"));
    // The caret at the end can be seen, as the text moves.
    let top = &drawn(&mut page, 300, 200)[10 * 300 * 4..][..300 * 4];
    let blue = top.as_chunks::<4>().0.iter().rposition(|color| *color == [0, 0, 255, 255]);
    assert_eq!(blue, Some(119));
    assert_eq!(page.cursor_at(10.0, 10.0), MouseCursor::Text);

    page.click(5.0, 40.0);
    type_text(&mut page, "one");
    page.key_pressed(&Key { key: "Enter".into(), ..Key::default() });
    page.key_pressed(&Key { key: "Enter".into(), ..Key::default() });
    type_text(&mut page, "two");
    page.click(200.0, 0.0);
    // Where the second and the third line are.
    page.click(100.0, 85.0);
    type_text(&mut page, "!");
    assert_eq!(page.evaluate("b.value").as_deref(), Ok("one\n\ntwo!"));

    let before = drawn(&mut page, 300, 200);
    let place = page.evaluate("(r => (r.x + 5) + ',' + (r.y + 5))(c.getBoundingClientRect())").unwrap();
    let (x, y) = place.split_once(',').unwrap();
    page.click(x.parse().unwrap(), y.parse().unwrap());
    assert_eq!(page.evaluate("c.checked").as_deref(), Ok("true"));
    assert_ne!(drawn(&mut page, 300, 200), before);
}

/// A WOFF file, percent-encoded, in which `a` is a black square of one em. `0`
/// is as wide but empty, and has half an em after it due to kerning.
fn square_font() -> String {
    // The lookup makes glyph 2 wider by 50.
    font_with(vec![("GPOS", font_feature(b"kern", &[1, 0, 1, 8, 1, 8, 4, 50, 1, 1, 2]))])
}

/// The same, but two `a` are closer by half an em, and two `0` become a square.
fn joining_font() -> String {
    font_with(vec![
        ("GPOS", font_feature(b"kern", &[2, 0, 1, 8, 1, 18, 4, 0, 1, 12, 1, 1, -50, 1, 1, 1])),
        ("GSUB", font_feature(b"liga", &[4, 0, 1, 8, 1, 18, 1, 8, 1, 4, 1, 2, 2, 1, 1, 2])),
    ])
}

fn words(words: &[i32]) -> Vec<u8> {
    words.iter().flat_map(|w| (*w as i16).to_be_bytes()).collect()
}

/// A table for layout with one feature, which uses the only lookup for any
/// script.
fn font_feature(name: &[u8; 4], lookup: &[i32]) -> Vec<u8> {
    [
        words(&[1, 0, 10, 30, 44]),
        words(&[1, 0x4446, 0x4c54, 8, 4, 0, 0, -1, 1, 0]),
        words(&[1]),
        name.to_vec(),
        words(&[8, 0, 1, 0]),
        words(&[1, 4]),
        words(lookup),
    ]
    .concat()
}

/// The same with a square for spaces and `!` as well, and none for `0`.
fn joining_font_with_spaces() -> String {
    font_with(vec![
        ("GPOS", font_feature(b"kern", &[2, 0, 1, 8, 1, 18, 4, 0, 1, 12, 1, 1, -50, 1, 1, 1])),
        (
            "cmap",
            words(&[
                0, 1, 3, 1, 0, 12, 4, 48, 0, 8, 8, 2, 0, 32, 33, 97, -1, 0, 32, 33, 97, -1, -31, -32, -96, 1,
                0, 0, 0, 0,
            ]),
        ),
    ])
}

/// The font with these tables in front, whose names have to be in order.
fn font_with(mut tables: Vec<(&str, Vec<u8>)>) -> String {
    let given: Vec<String> = tables.iter().map(|(name, _)| name.to_string()).collect();
    let usual = [
        // Two segments, which map `0` to glyph 2 and `a` to 1, and the last one.
        (
            "cmap",
            words(&[
                0, 1, 3, 1, 0, 12, 4, 40, 0, 6, 4, 1, 2, 48, 97, -1, 0, 48, 97, -1, -46, -96, 1, 0, 0, 0,
            ]),
        ),
        ("glyf", words(&[1, 0, 0, 100, 100, 3, 0, 0x0101, 0x0101, 0, 100, 0, -100, 0, 0, 100, 0])),
        (
            "head",
            words(&[
                1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 0, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 100, 100, 0, 8, 2, 0,
                0,
            ]),
        ),
        ("hhea", words(&[1, 0, 100, 0, 0, 100, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0, 0, 1])),
        ("hmtx", words(&[100, 0, 0, 0])),
        ("loca", words(&[0, 0, 17, 17])),
        ("maxp", words(&[1, 0, 3, 4, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])),
    ];
    tables.extend(usual.into_iter().filter(|(name, _)| !given.iter().any(|own| own == name)));
    let long = |n: usize| (n as u32).to_be_bytes();
    let mut directory = Vec::new();
    let mut data = Vec::new();
    for (name, table) in &tables {
        directory.extend_from_slice(name.as_bytes());
        for number in [44 + 20 * tables.len() + data.len(), table.len(), table.len(), 0] {
            directory.extend_from_slice(&long(number));
        }
        data.extend_from_slice(table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    let size = 44 + directory.len() + data.len();
    let mut file = b"wOFF\0\x01\0\0".to_vec();
    file.extend_from_slice(&long(size));
    file.extend_from_slice(&words(&[tables.len() as i32, 0]));
    file.resize(44, 0);
    file.extend(directory.into_iter().chain(data));
    file.iter().map(|byte| format!("%{byte:02x}")).collect()
}

#[test]
fn fonts_cut_into_many_parts_are_all_known() {
    // As services do with fonts for Chinese and Japanese.
    let part = |n: u32| {
        format!("@font-face{{font-family:square;src:url(data:,{n});unicode-range:u+{:x}}}", 0x4e00 + n)
    };
    let html = format!(
        "<style>{}@font-face{{font-family:square;src:url(data:font/woff,{});unicode-range:u+61}}\
         body{{margin:0;font:40px/1 square}}</style>aa",
        (0..300).map(part).collect::<String>(),
        square_font()
    );
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&html, None);
    page.wait();
    assert_eq!([2, 78, 82].map(|x| pixel(&mut page, x, 3)[0] == 0), [true, true, false]);
}

#[test]
fn loads_web_fonts() {
    let mut page = Page::new(200.0, 100.0);
    let mut drawn = |rule: &str, css: &str| {
        let html = format!(
            "<style>@font-face{{font-family:Square;src:url(data:,broken),url('data:font/woff,{}');{rule}}}\
             body{{margin:0;font:40px/1 square;{css}}}</style>aa",
            square_font()
        );
        page.load_html(&html, None);
        page.wait();
        [2, 78, 82].map(|x| pixel(&mut page, x, 3)[0] == 0)
    };
    assert_eq!(drawn("", ""), [true, true, false]);
    assert_eq!(drawn("size-adjust:50%;ascent-override:200%", ""), [false, false, false]);
    assert_eq!(drawn("unicode-range:u+62", ""), [false, false, false]);
    assert_eq!(drawn("", "font-family:other"), [false, false, false]);
}

/// Opens a page of a server that never answers when asked for `/font`.
fn page_without_fonts(body: String) -> Page {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut silent = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let is_font = lines.next().is_some_and(|line| line.contains("/font"));
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            if is_font {
                silent.push(stream);
                continue;
            }
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close";
            let _ = write!(stream, "{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
    });
    let mut page = Page::new(200.0, 100.0);
    page.navigate(Url::parse(&address).unwrap());
    page
}

/// Whether there are dark letters on a pink page, once anything is painted.
fn shows_letters(page: &mut Page) -> Option<bool> {
    let mut pixels = vec![0; 200 * 100 * 4];
    page.render(&mut pixels, 200, 100, 1.0);
    let is_there = pixels.chunks(4).any(|pixel| pixel[1] == 0);
    is_there.then(|| pixels.chunks(4).any(|pixel| pixel[0] < 50))
}

#[test]
fn text_that_showed_does_not_disappear_for_another_font() {
    let mut page = page_without_fonts(
        "<style>@font-face{font-family:a;src:url(/font1);font-display:fallback}\
         @font-face{font-family:a;font-weight:700;src:url(/font2);font-display:block}\
         body{margin:0;background:#f0f;font:40px a}iframe{border:0;width:9px;height:9px}</style><p id=p>word"
            .into(),
    );
    page.run_until(Duration::from_secs(20), &mut |page| shows_letters(page) == Some(true));
    for change in [
        "p.style.fontWeight = 'bold'",
        // The rule for a font comes after text that names it.
        "p.style.fontFamily = 'b'",
        "document.head.append(Object.assign(document.createElement('style'), {
            textContent: '@font-face { font-family: b; src: url(/font3); font-display: block }' }))",
        "document.body.append(Object.assign(document.createElement('iframe'), {
            srcdoc: document.querySelector('style').outerHTML + '<p style=color:#f0f>i' }))",
    ] {
        page.evaluate(change).unwrap();
        assert_eq!(shows_letters(&mut page), Some(true), "{change}");
        page.run_until(Duration::from_millis(50), &mut |_| false);
        assert_eq!(shows_letters(&mut page), Some(true), "{change}");
    }
    // Text in a font that nothing was seen in before waits.
    let other = "document.querySelector('style').append('@font-face { font-family: c; src: url(/font4) }');
                 p.style.fontFamily = 'c'";
    page.evaluate(other).unwrap();
    assert_eq!(shows_letters(&mut page), Some(false));
}

#[test]
fn text_shows_though_its_font_never_answers() {
    let look = |display: &'static str| {
        let mut page = page_without_fonts(format!(
            "<style>@font-face{{font-family:a;src:url(/font);font-display:{display}}}\
             body{{margin:0;background:#f0f;font:40px a}}</style>word"
        ));
        let shows = shows_letters;
        let mut first = None;
        page.run_until(Duration::from_secs(20), &mut |page| {
            first = shows(page);
            first.is_some()
        });
        // Nothing but its own clock wakes the page.
        page.run_until(Duration::from_secs(20), &mut |page| shows(page) == Some(true));
        (first, shows(&mut page))
    };
    assert_eq!(look("block"), (Some(false), Some(true)));
    assert_eq!(look("auto"), (Some(false), Some(true)));
    assert_eq!(look("swap"), (Some(true), Some(true)));
    assert_eq!(look("optional").1, Some(true));
}

#[test]
fn font_size_adjust_makes_letters_as_large_in_all_fonts() {
    let mut page = Page::new(200.0, 100.0);
    // Small letters are half an em high, as the font does not say, and large
    // ones, digits and signs are as large as an em.
    let html = format!(
        "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
         p{{margin:0;font:20px/1 square}} i{{display:block;width:1ch;height:1ex}}</style>\
         <p id=p><b style='font-weight:400'>a</b><i></i></p>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    let mut sizes = |css: &str| {
        let script = format!(
            "p.style.fontSizeAdjust = 'none'; p.style.fontSizeAdjust = '{css}';\
             w = p.firstChild.getBoundingClientRect().width; u = p.lastChild.getBoundingClientRect();\
             [getComputedStyle(p).fontSizeAdjust, w, u.width, u.height].join()"
        );
        page.evaluate(&script).unwrap()
    };
    assert_eq!(sizes("none"), "none,20,20,10");
    assert_eq!(sizes("1"), "1,40,40,20");
    assert_eq!(sizes("ex-height 0.25"), "0.25,10,10,5");
    assert_eq!(sizes("cap-height 2"), "cap-height 2,40,40,20");
    assert_eq!(sizes("ch-width 0.5"), "ch-width 0.5,10,10,5");
    assert_eq!(sizes("ic-width calc(1 + 1)"), "ic-width 2,40,40,20");
    assert_eq!(sizes("from-font"), "0.5,20,20,10");
    assert_eq!(sizes("0"), "0,0,0,0");
    assert_eq!(sizes("-1"), "none,20,20,10");
    assert_eq!(sizes("1 ex-height"), "none,20,20,10");
    let script = "p.style.fontSizeAdjust = 'ex-height from-font'; t = p.style.fontSizeAdjust;\
         a = p.animate([{fontSizeAdjust: '1'}, {fontSizeAdjust: '2'}], 1000); a.pause(); a.currentTime = 500;\
         t + ' ' + getComputedStyle(p).fontSizeAdjust";
    assert_eq!(page.evaluate(script).as_deref(), Ok("from-font 1.5"));
}

#[test]
fn a_shared_glyph_goes_by_the_colors_of_its_letters() {
    let mut page = Page::new(200.0, 100.0);
    let html = format!(
        "<style>@font-face{{font-family:Joining;src:url('data:font/woff,{}')}}\
         body{{margin:0}} p{{margin:0;font:40px/1 joining}}</style><p id=p>0<span id=s>0</span></p>",
        joining_font()
    );
    page.load_html(&html, None);
    page.wait();
    // Together, the letters are a square.
    assert_eq!(pixel(&mut page, 10, 20)[..3], [0, 0, 0]);
    let place = "r = s.getBoundingClientRect(); r.left + '-' + r.right";
    // This shows at once, before the next frame.
    assert_eq!(page.evaluate(&format!("s.style.color = 'red'; {place}")).unwrap(), "40-80");
    assert_eq!(pixel(&mut page, 10, 20)[..3], [255, 255, 255]);
    assert_eq!(page.evaluate(&format!("p.style.color = 'red'; {place}")).unwrap(), "20-40");
    assert_eq!(pixel(&mut page, 10, 20)[..3], [255, 0, 0]);
    // Only the color of all letters changes.
    page.evaluate("p.style.color = s.style.color = 'blue'").unwrap();
    assert_eq!(pixel(&mut page, 10, 20)[..3], [0, 0, 255]);
}

#[test]
fn text_is_shaped_across_the_edges_of_elements() {
    let mut page = Page::new(200.0, 100.0);
    // Fonts are only asked for once there is text for them.
    let html = format!(
        "<style>@font-face{{font-family:Joining;src:url('data:font/woff,{}')}}\
         body{{margin:0}} p{{margin:0;font:40px/1 joining}}</style><p id=p>a</p>",
        joining_font()
    );
    page.load_html(&html, None);
    page.wait();
    let mut places = |inner: &str| {
        let script = format!(
            "p.innerHTML = `{inner}`; [...p.querySelectorAll('.s')].flatMap(s => [...s.getClientRects()])\
             .map(r => `${{r.left}}-${{r.right}}`).join()"
        );
        page.evaluate(&script).unwrap()
    };
    assert_eq!(places("<span class=s>aa</span>"), "0-60");
    assert_eq!(places("a<span class=s>a</span>"), "20-60");
    assert_eq!(
        places("a<i style='font-style:normal'><span class=s style='color:red'>a</span></i>a"),
        "20-40"
    );
    // Spaces at the end of a line are not in the way.
    assert_eq!(places("a<span class=s>a </span>"), "20-60");
    // These are apart.
    assert_eq!(places("a<span class=s style='padding-left:1px'>a</span>"), "40-81");
    assert_eq!(places("a<span class=s style='vertical-align:super'>a</span>"), "40-80");
    assert_eq!(places("a<bdi class=s>a</bdi>"), "40-80");
    assert_eq!(places("a<span class=s style='font-size:20px'>a</span>"), "40-60");
    assert_eq!(places("a<span class=s> a</span>").split('-').next(), Some("40"));
    // In text that goes to the left, the next box is to the left as well, so
    // only what is at its right is between.
    let mut turned = |side: &str| {
        places(&format!(
            "<span class=s style='unicode-bidi:bidi-override;direction:rtl'>a\
             <span style='direction:ltr;padding-{side}:1px'>a</span></span>"
        ))
    };
    assert_eq!([turned("right"), turned("left")], ["0-81", "0-61"]);
    // Both have a part of the glyph, but it cannot have two colors.
    assert_eq!(places("0<span class=s>0</span>"), "20-40");
    assert_eq!(places("0<span class=s style='color:red'>0</span>"), "40-80");
    // Where a word is cut, each line is shaped on its own.
    let cut = "<div style='width:60px;overflow-wrap:anywhere'>a<span class=s>aa</span></div>";
    assert_eq!(places(cut), "20-60,0-40");
    // Letters keep their colors, and ranges find them.
    assert_eq!(places("a<span class=s style='color:red'>a</span>"), "20-60");
    assert_eq!(pixel(&mut page, 10, 20)[..3], [0, 0, 0]);
    assert_eq!(pixel(&mut page, 50, 20)[..3], [255, 0, 0]);
    let range = "p.innerHTML = 'a<span id=s>aaa</span>'; r = new Range(); r.setStart(s.firstChild, 1);\
                 r.setEnd(s.firstChild, 2); r = r.getBoundingClientRect(); r.left + '-' + r.right";
    assert_eq!(page.evaluate(range).as_deref(), Ok("40-60"));
}

#[test]
fn computed_styles_tell_sides_as_browsers_do() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<style>body{margin:0;font-size:20px} #t{padding:20% calc(10px - 1em) 10px;margin:0 10%}
         .f{display:flex} .f>i{float:left} #r{direction:rtl;float:inline-start;clear:inline-end}
         #a{float:right;position:absolute}</style>
         <div id=t><span id=s style='padding-left:calc(10px - 1em)'>a</span></div>
         <div class=f><i id=i></i></div><p id=r></p><p id=a></p>",
        None,
    );
    let mut get = |id: &str, name: &str| page.evaluate(&format!("getComputedStyle({id}).{name}")).unwrap();
    assert_eq!(get("t", "padding"), "40px 0px 10px");
    assert_eq!(get("t", "margin"), "0px 20px");
    assert_eq!(get("s", "paddingLeft"), "0px");
    assert_eq!(get("i", "cssFloat"), "left");
    assert_eq!([get("r", "cssFloat"), get("r", "clear")], ["inline-start", "inline-end"]);
    assert_eq!(get("a", "cssFloat"), "none");
    // Padding that math makes negative moves nothing.
    let left = "s.getBoundingClientRect().left - t.getBoundingClientRect().left";
    assert_eq!(page.evaluate(left).unwrap(), "0");
}

#[test]
fn style_objects_keep_the_order_of_what_scripts_set() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=t></div>", None);
    let mut run = |script: &str| page.evaluate(&format!("{script}; {STATE}")).unwrap();
    const STATE: &str = "[Array.from(t.style).join(), t.getAttribute('style'), t.style.inset, \
                         t.style.getPropertyPriority('inset'), t.style.left].join('|')";
    assert_eq!(
        run(
            "const s = t.style; s.left = '1px'; s.top = '2px'; s.color = 'red'; s.right = '3px'; s.bottom = '4px'"
        ),
        "left,top,color,right,bottom|inset: 2px 3px 4px 1px; color: red;|2px 3px 4px 1px||1px"
    );
    assert_eq!(
        run("s.left = '5px'"),
        "left,top,color,right,bottom|inset: 2px 3px 4px 5px; color: red;|2px 3px 4px 5px||5px"
    );
    assert_eq!(
        run("s.setProperty('left', '5px', 'important')"),
        "left,top,color,right,bottom|left: 5px !important; top: 2px; color: red; right: 3px; bottom: 4px;|||5px"
    );
    assert_eq!(
        run("s.setProperty('inset', '1px', 'important')"),
        "left,top,color,right,bottom|inset: 1px !important; color: red;|1px|important|1px"
    );
    assert_eq!(
        run("s.left = ''"),
        "top,color,right,bottom|top: 1px !important; color: red; right: 1px !important; \
         bottom: 1px !important;|||"
    );
}

#[test]
fn style_attributes_are_only_written_when_scripts_change_something() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=t style='COLOR:Red ;margin-left:1px;margin:2px'></div>", None);
    let script = "const seen = new MutationObserver(() => {}), s = t.style, log = [];\
                  seen.observe(t, {attributes: true, attributeOldValue: true});\
                  s.color; s.cssText; s.length; s[0]; s.margin; s.getPropertyPriority('color');\
                  s.color = 'red'; s.margin = '2px'; s.left = ''; s.removeProperty('top'); s.top = 'nonsense';\
                  log.push(seen.takeRecords().length, t.getAttribute('style'));\
                  s.marginLeft = '3px';\
                  log.push(seen.takeRecords().map(r => r.oldValue).join(), t.getAttribute('style'));\
                  log.join('|')";
    assert_eq!(
        page.evaluate(script).unwrap(),
        "0|COLOR:Red ;margin-left:1px;margin:2px|COLOR:Red ;margin-left:1px;margin:2px|\
         color: red; margin: 2px 2px 2px 3px;"
    );
}

#[test]
fn changing_one_property_does_not_read_a_long_style_again() {
    let mut page = Page::new(200.0, 100.0);
    let own: String = (0..200).map(|i| format!("--own-{i}: calc({i}px + 1%);")).collect();
    page.load_html(&format!("<div id=t style='{own} margin: 1px; border: 1px solid red'></div>"), None);
    page.evaluate("t.style.length").unwrap();
    let before = spook_css::declaration_reads();
    let script = "for (let i = 0; i < 50; i++) {\
                      for (const side of ['left', 'top', 'marginLeft']) {\
                          t.style[side] = i + 'px';\
                          if (t.style[side] !== i + 'px') throw side;\
                      }\
                  }\
                  t.style.margin";
    assert_eq!(page.evaluate(script).unwrap(), "1px 1px 1px 49px");
    assert_eq!(spook_css::declaration_reads(), before);
}

#[test]
fn scripts_can_change_the_parts_of_an_element() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>#host::part(b){color:lime}</style><div id=host></div>";
    page.load_html(html, None);
    let script = "const root = host.attachShadow({mode: 'open'}); root.innerHTML = '<i part=a>x</i>';\
                  const i = root.firstChild, color = () => getComputedStyle(i).color, log = [color()];\
                  i.part.add('b'); log.push(i.part.length, i.getAttribute('part'), color());\
                  i.part = 'c'; log.push(i.part.value, color(), i.part === i.part);\
                  log.join('; ')";
    assert_eq!(
        page.evaluate(script).as_deref(),
        Ok("rgb(0, 0, 0); 2; a b; rgb(0, 255, 0); c; rgb(0, 0, 0); true")
    );
}

#[test]
fn letters_are_closer_to_spaces_after_the_end_of_an_element() {
    let mut page = Page::new(400.0, 100.0);
    let html = format!(
        "<style>@font-face{{font-family:Joining;src:url('data:font/woff,{}')}}\
         body{{margin:0}} p{{margin:0;font:40px/1 joining}}</style><p><span id=a>a</span> <span id=b>a</span>\
         <p>a <span id=c>a</span><p><span id=d style='padding-right:1px'>a</span> <span id=e>a</span>",
        joining_font_with_spaces()
    );
    page.load_html(&html, None);
    page.wait();
    let places = "[a,b,c,d,e].map(e => e.getBoundingClientRect().left).join()";
    assert_eq!(page.evaluate(places).as_deref(), Ok("0,60,60,0,81"));
}

#[test]
fn only_letters_are_closer_to_spaces_and_only_to_those_that_show() {
    let mut page = Page::new(400.0, 300.0);
    let html = format!(
        "<style>@font-face{{font-family:Joining;src:url('data:font/woff,{}')}}\
         body{{margin:0}} p{{margin:0;font:40px/1 joining}}</style><p><span id=a>!</span> <span id=b>a</span>\
         <p><span id=c>a</span> </p><p style='width:70px'><span id=d>a</span> <span id=e>a</span></p>\
         <p><span><span id=f>a</span> </span></p>",
        joining_font_with_spaces()
    );
    page.load_html(&html, None);
    page.wait();
    assert_eq!(page.evaluate("b.getBoundingClientRect().left").as_deref(), Ok("80"));
    let widths = "[a,c,d,e,f].map(e => e.getBoundingClientRect().width).join()";
    assert_eq!(page.evaluate(widths).as_deref(), Ok("40,40,40,40,40"));
}

#[test]
fn text_areas_scroll_to_the_padding_after_their_last_line() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<style>textarea{line-height:20px;padding:3px 0 7px}</style>
         <textarea id=a style='height:1px'></textarea><textarea id=b rows=1></textarea>
         <textarea id=c rows=2>1\n2\n3</textarea><textarea id=d rows=2>1\n2</textarea>
         <textarea id=e style='height:1px;font-size:30px;line-height:normal'></textarea>
         <textarea id=f rows=1 style='font-size:30px;line-height:normal'></textarea>",
        None,
    );
    page.wait();
    let heights = "[a,b,c,d].map(e => e.scrollHeight).join()";
    assert_eq!(page.evaluate(heights).as_deref(), Ok("30,30,70,50"));
    assert_eq!(page.evaluate("e.scrollHeight - f.scrollHeight").as_deref(), Ok("0"));
    assert_eq!(page.evaluate("d.scrollTop = 9; d.scrollTop").as_deref(), Ok("0"));
}

#[test]
fn underlines_of_vertical_text_go_to_the_side_they_ask_for() {
    let draw = |mode: &str, language: &str, line: &str, more: &str| {
        let mut page = Page::new(100.0, 100.0);
        let html = format!(
            "<body lang={language} style='writing-mode:{mode};margin:30px;font:20px/1 sans-serif;color:transparent;\
             text-decoration:{line} 2px black;text-decoration-skip-ink:none;{more}'>xxx"
        );
        page.load_html(&html, None);
        page.wait();
        let mut pixels = vec![0; 100 * 100 * 4];
        assert!(page.render(&mut pixels, 100, 100, 1.0));
        pixels
    };
    for mode in ["vertical-rl", "vertical-lr"] {
        let [under, over] = ["underline", "overline"].map(|line| draw(mode, "en", line, ""));
        assert!(under != over, "{mode}");
        let on = |line, side: &str| draw(mode, "en", line, &format!("text-underline-position:{side}"));
        assert!(on("underline", "left") == under, "{mode}");
        assert!(on("underline", "right") == over, "{mode}");
        assert!(on("overline", "right") == under, "{mode}");
        assert!(on("overline", "under left") == over, "{mode}");
        // Japanese has them on the right.
        let over = draw(mode, "ja", "overline", "text-underline-position:left");
        assert!(draw(mode, "ja", "underline", "") == over, "{mode}");
        assert!(draw(mode, "mn", "underline", "") == over, "{mode}");
    }
    // Neither text that is only turned as a whole nor horizontal text has such sides.
    for (mode, more) in
        [("sideways-rl", ""), ("sideways-lr", ""), ("vertical-rl", "text-orientation:sideways;")]
    {
        let on = |side: &str| draw(mode, "en", "underline", &format!("{more}text-underline-position:{side}"));
        assert!(on("right") == on("auto") && on("left") == on("auto"), "{mode}");
    }
    let flat = |more: &str| draw("horizontal-tb", "en", "underline", more);
    assert!(flat("text-underline-position:right") == flat(""));
}

#[test]
fn nobody_scrolls_to_what_a_block_leaves_of_the_inline_element_around_it() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>div {height:10px;overflow:auto}
         p {position:relative;top:-90px;height:100px;margin:0}</style>
         <div id=a><span><p></p></span></div><div id=b><span><p></p></span>x</div>",
        None,
    );
    page.wait();
    // What scrolls goes on to where its content ends without the shift, as in
    // css-overflow/scrollable-overflow-padding.html of WPT.
    let script = "a.scrollTop = 50; [a.scrollHeight, a.scrollTop, b.scrollHeight > 100].join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("100,50,true"));
}

#[test]
fn nobody_scrolls_to_pieces_of_inline_elements_further_in() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>div {height:10px} #a {overflow:auto}
         p {position:relative;top:-90px;height:100px;margin:0}</style>
         <div id=a><div><span><p></p></span></div></div><div id=b><div><span><p></p></span></div></div>",
        None,
    );
    page.wait();
    let script = "a.scrollTop = 50; [a.scrollHeight, a.scrollTop, b.scrollHeight].join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("10,0,10"));
}

#[test]
fn lines_on_text_start_and_end_elsewhere() {
    let mut page = Page::new(200.0, 100.0);
    let font = square_font();
    // Where the lines are on two lines of text, each from 20 to 100.
    let mut lines = |css: &str, html: &str| {
        page.load_html(
            &format!(
                "<!doctype html><style>@font-face{{font-family:Square;src:url('data:font/woff,{font}')}}\
                 body{{margin:0}} p{{margin:0 20px;width:80px;font:20px/2 square;color:transparent}}\
                 .d{{text-decoration:underline 4px black;text-decoration-skip-ink:none;\
                 text-underline-offset:0;text-decoration-inset:{css}}}</style>{html}"
            ),
            None,
        );
        page.wait();
        let pixels = drawn(&mut page, 200, 100);
        [32, 72].map(|y| {
            let row = &pixels[y * 200 * 4..][..200 * 4];
            let dark: Vec<usize> = (0..200).filter(|x| row[x * 4] < 128).collect();
            dark.first().map(|first| (*first, dark[dark.len() - 1] + 1, dark.len()))
        })
    };
    let one = "<p><u class=d>aaaa</u></p>";
    assert_eq!(lines("0", one), [Some((20, 100, 80)), None]);
    assert_eq!(lines("10px -10px", one), [Some((30, 110, 80)), None]);
    assert_eq!(lines("25%", one), [Some((40, 80, 40)), None]);
    assert_eq!(lines("50px", one), [None, None]);
    assert_eq!(
        lines("100px -120px", "<p style='margin:0'><u class=d>aaaa</u></p>")[0],
        Some((100, 200, 100))
    );
    assert_eq!(
        lines("10px", "<p><u class=d>a<b style='font-weight:400'>aa</b>a</u></p>")[0],
        Some((30, 90, 60))
    );
    let two = "<p><u class=d>aaaa<br>aaaa</u></p>";
    assert_eq!(lines("25%", two), [Some((60, 100, 40)), Some((20, 60, 40))]);
    assert_eq!(lines("75% 0", two), [None, Some((60, 100, 40))]);
    assert_eq!(lines("25%;box-decoration-break:clone", two), [Some((40, 80, 40)); 2]);
    let block = "<p class=d>aaaa<br>aaaa</p>";
    assert_eq!(lines("10px -10px", block), [Some((30, 100, 70)), Some((20, 110, 90))]);
    assert_eq!(lines("10px -10px", "<p dir=rtl><u class=d>aaaa</u></p>")[0], Some((10, 90, 80)));
    // Each block of text in the box has a start and an end.
    let blocks = "<section class=d><p>aaaa</p><p>aaaa</p></section>";
    assert_eq!(lines("10px", blocks), [Some((30, 90, 60)); 2]);
    // What is left of a space is not at the end.
    let spaced = "<p class=d><span style='padding-right:20px'>aa</span> </p>";
    assert_eq!(lines("0 5px", spaced)[0], Some((20, 55, 35)));
    // Those of an element further out go on.
    let nested = "<p class=d style='text-decoration-inset:0'><u class=d>aaaa</u></p>";
    assert_eq!(lines("30px", nested)[0], Some((20, 100, 80)));
    let script = "e = document.querySelector('p');\
        ['1em 1em', '0 -10%', 'auto', 'auto 1px'].map(v => { e.style.textDecorationInset = ''; \
        e.style.textDecorationInset = v; \
        return e.style.textDecorationInset + '|' + getComputedStyle(e).textDecorationInset }).join()";
    let values = "1em|20px,0px -10%|0px -10%,auto|auto,|30px";
    assert_eq!(page.evaluate(script).as_deref(), Ok(values));
}

#[test]
fn text_emphasis_distinguishes_control_pictures_from_authored_symbols() {
    let mut page = Page::new(200.0, 100.0);
    let html = format!(
        "<!doctype html><style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
         body{{margin:0;font:20px/1 square;color:white;white-space:pre-wrap;text-emphasis:red 'a'}}\
         </style><div id=t><script>document.write(String.fromCodePoint(1, 127, 128, 159))</script></div>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    let marks = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        assert!(page.render(&mut pixels, 200, 100, 1.0));
        pixels.as_chunks::<4>().0.iter().filter(|rgba| rgba[0] == 255 && rgba[1] == 0).count()
    };
    assert_eq!(marks(&mut page), 0);
    // Keep both marks at the same fractional pixel positions in the reference.
    // Fallback glyph advances vary by platform and affect antialiasing.
    page.evaluate(
        "t.innerHTML='<span style=\"text-emphasis:none\">␁</span>␁<span style=\"text-emphasis:none\">�</span>�'",
    )
    .unwrap();
    let authored = marks(&mut page);
    assert!(authored > 0);
    page.evaluate("t.textContent=String.fromCodePoint(1,0x2401,128,0xfffd)").unwrap();
    assert_eq!(marks(&mut page), authored);
}

#[test]
fn text_emphasis_stays_centered_while_highlight_and_selection_change_the_ink() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        &format!(
            "<!doctype html><style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
             body{{margin:0;font:40px/1 square;color:blue;text-emphasis:red 'a'}}\
             ::highlight(note){{color:lime}} ::selection{{color:black;background:white}}\
             </style><span id=t>0a</span>",
            square_font()
        ),
        None,
    );
    page.wait();
    page.evaluate(
        "const r = new Range(); r.setStart(t.firstChild,1); r.setEnd(t.firstChild,2);
         CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    for (action, ink, mark) in [
        ("", [0, 255, 0, 255], [0, 255, 0, 255]),
        ("getSelection().addRange(r)", [0, 0, 0, 255], [0, 0, 0, 255]),
        ("getSelection().removeAllRanges()", [0, 255, 0, 255], [0, 255, 0, 255]),
        ("CSS.highlights.clear()", [0, 0, 255, 255], [255, 0, 0, 255]),
    ] {
        page.evaluate(action).unwrap();
        assert_eq!(pixel(&mut page, 30, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(&mut page, 80, 10), mark, "{action}");
        // The test font's wide zero has an advance but no ink.
        assert_eq!(pixel(&mut page, 30, 30), [255; 4]);
        assert_eq!(pixel(&mut page, 80, 30), ink, "{action}");
    }
}

#[test]
fn a_pressed_button_repaints_only_its_active_highlight() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body,button{margin:0;padding:0;border:0;outline:none}
         button{display:block;width:24px;text-align:left;font:20px/30px monospace;appearance:none;background:white}
         button::highlight(note){color:blue}button:active::highlight(note){color:red}
         </style><button id=b>██</button>",
        None,
    );
    page.wait();
    page.evaluate(
        "const r=new Range(); r.selectNodeContents(b.firstChild);
         CSS.highlights.set('note',new Highlight(r)); b.focus()",
    )
    .unwrap();
    let space = Key { key: " ".into(), ..Key::default() };
    assert_eq!(pixel(&mut page, 6, 15), [0, 0, 255, 255]);
    page.key_pressed(&space);
    assert_eq!(pixel(&mut page, 6, 15), [255, 0, 0, 255]);
    page.key_released(&space);
    assert_eq!(pixel(&mut page, 6, 15), [0, 0, 255, 255]);
}

#[test]
fn text_emphasis_centers_marks_and_tracks_style_changes() {
    let mut page = Page::new(200.0, 100.0);
    let html = format!(
        "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
         body{{margin:0;font:40px/1 square;color:blue;text-emphasis:red 'aa';text-shadow:5px 0 lime}}\
         </style><span id=t>0a</span>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    // The two advances are 60px and 40px. Each has just one centered 20px
    // square, even though the specified string has two letters.
    assert_eq!(pixel(&mut page, 30, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 42, 10), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 50, 10), [255; 4]);
    assert_eq!(pixel(&mut page, 80, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 80, 30), [0, 0, 255, 255]);
    let value = page.evaluate(
        "t.style.textEmphasisPosition='right under'; t.style.textEmphasisColor='currentColor';\
         getComputedStyle(t).textEmphasis + '|' + t.style.textEmphasisPosition",
    );
    assert_eq!(value.as_deref(), Ok("\"aa\" rgb(0, 0, 255)|under"));
    assert_eq!(pixel(&mut page, 30, 50), [0, 0, 255, 255]);
    page.evaluate("t.style.textEmphasis='none'").unwrap();
    assert_eq!(pixel(&mut page, 30, 50), [255; 4]);
}

#[test]
fn the_width_of_a_zero_leaves_kerning_out() {
    let mut page = Page::new(400.0, 200.0);
    let html = format!(
        "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
         body{{font:20px/1 square}}#u{{width:10ch}}</style><span id=a>0</span><div id=u></div>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    let widths = page.evaluate("[a, u].map(e => e.getBoundingClientRect().width).join()");
    assert_eq!(widths.as_deref(), Ok("30,200"));
}

#[test]
fn fonts_that_come_and_go_change_what_uses_them() {
    let mut page = Page::new(400.0, 200.0);
    let html = format!(
        "<style id=s>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}</style>\
         <style>body{{font:20px/1 monospace}}.f,#p::before{{font-family:square,monospace}}\
         #p::before{{content:'aa'}}#u{{width:4ch}}</style>\
         <span id=a class=f>aa</span><span id=b>aa</span><span id=p></span><div id=u class=f></div>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    let widths = "[a,b,p,u].map(e => Math.round(e.getBoundingClientRect().width)).join()";
    let with = page.evaluate(widths).unwrap();
    page.evaluate("s.disabled = true").unwrap();
    let without = page.evaluate(widths).unwrap();
    let first = |widths: &str| widths.split(',').map(str::to_owned).collect::<Vec<_>>();
    let ([a, b, p, _], [c, d, q, u]) =
        (first(&with).try_into().unwrap(), first(&without).try_into().unwrap()) as ([String; 4], [String; 4]);
    assert_eq!([&*a, &*p], ["40", "40"]);
    assert_eq!([&b, &b, &b], [&c, &d, &q]);
    assert_ne!(u, "0");
    page.evaluate("s.disabled = false").unwrap();
    assert_eq!(page.evaluate(widths).as_ref(), Ok(&with));
}

#[test]
fn letters_lean_as_far_as_the_page_asks() {
    let mut page = Page::new(200.0, 100.0);
    let mut edge = |style: &str| {
        let html = format!(
            "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}');font-style:normal}}\
             body{{margin:0 50px;font:40px/1 square;font-style:{style}}}</style>a",
            square_font()
        );
        page.load_html(&html, None);
        page.wait();
        (0..200).find(|x| pixel(&mut page, *x, 8)[0] < 128).unwrap()
    };
    let [upright, usual, far, back] = ["normal", "oblique", "oblique 40deg", "oblique -20deg"].map(&mut edge);
    assert!(back < upright && upright < usual && usual < far, "{back} {upright} {usual} {far}");
    assert_eq!([edge("italic"), edge("oblique 14deg")], [usual; 2]);
}

#[test]
fn names_of_features_can_be_changed() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<style id=s>@font-feature-values Own { @styleset { a: 1 2; b\\ c: 3 } }</style><p id=p>",
        None,
    );
    let mut is = |script: &str, wanted: &str| {
        assert_eq!(page.evaluate(script).as_deref(), Ok(wanted), "{script}");
    };
    is("r = s.sheet.cssRules[0]; r.constructor.name + r.type", "CSSFontFeatureValuesRule14");
    is("JSON.stringify([...r.styleset])", r#"[["a",[1,2]],["b c",[3]]]"#);
    is("(r.styleset === r.styleset) + ' ' + r.swash.size + ' ' + r.swash.get('a')", "true 0 undefined");
    is(
        "r.swash.set('k', 1.7).set('l', [4]); r.styleset.delete('a'); r.fontFamily = 'serif'; r.cssText",
        "@font-feature-values Own { @styleset { b\\ c: 3; } @swash { k: 1; l: 4; } }",
    );
    is(
        "r.styleset.clear(); r.fontFamily = 'New One'; r.cssText",
        "@font-feature-values \"New One\" { @swash { k: 1; l: 4; } }",
    );
    for (value, wanted) in [
        ("swash( a ) historical-forms stylistic(B)", "stylistic(B) historical-forms swash(a)"),
        ("styleset(a,b)", "styleset(a, b)"),
        ("normal", "normal"),
        ("styleset(a) styleset(b)", ""),
        ("stylistic(a, b)", ""),
        ("swash()", ""),
        ("annotation(inherit)", ""),
    ] {
        for name in ["fontVariantAlternates", "fontVariant"] {
            is(&format!("p.style.cssText = ''; p.style.{name} = '{value}'; p.style.{name}"), wanted);
            let computed = if wanted.is_empty() { "normal" } else { wanted };
            is(&format!("getComputedStyle(p).{name}"), computed);
        }
    }
    let mixed = "super tabular-nums swash(a) historical-forms small-caps no-contextual";
    let wanted = "no-contextual small-caps historical-forms swash(a) tabular-nums super";
    is(&format!("p.style.fontVariant = '{mixed}'; p.style.fontVariant"), wanted);
    is("p.style.fontVariant = 'none'; p.style.fontVariant", "none");
    is("p.style.fontVariant = 'inherit'; p.style.fontVariant", "inherit");
}

#[test]
fn shadows_have_one_color() {
    // Only where a font for emoji is installed is there anything to see.
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<meta charset=utf-8><body style='margin:0;font:40px/1 serif;color:#0000;text-shadow:0 0 lime'>😀",
        None,
    );
    let odd = (0..40).map(|x| pixel(&mut page, x, 20)).find(|[r, _, b, _]| r != b);
    assert_eq!(odd, None);
}

#[test]
fn absurd_drawings_do_no_harm() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<div style='border:9e9px dashed red'>a</div><div style='border-left:892534784ch dashed rgba(9,9,9,.5)'>b</div>\
         <div style='outline:5e8px dotted;border-radius:9e9px'>c</div><canvas id=c width=200 height=100></canvas>",
        None,
    );
    let source = "const x = c.getContext('2d'), n = [0, -0, 1e-30, .3, 7, 150, 33000, -4e4, 1e6, -1e7, 3e8, -9e9, 1e20, -1e38];\
        let s = 7; const r = () => n[(s = s * 48271 % 2147483647) % n.length];\
        let i = 0; const draw = () => { for (const end = i + 100; i < end; i++) {\
          x.save(); x.beginPath(); x.lineWidth = Math.abs(r()) || 1; x.lineJoin = ['miter', 'round', 'bevel'][i % 3];\
          x.globalAlpha = .5; if (i % 5 == 0) x.setLineDash([Math.abs(r()), Math.abs(r())]);\
          if (i % 4 == 0) x.transform(r(), r(), r(), r(), r(), r());\
          x.moveTo(r(), r()); x.lineTo(r(), r()); x.quadraticCurveTo(r(), r(), r(), r());\
          x.bezierCurveTo(r(), r(), r(), r(), r(), r()); x.rect(r(), r(), r(), r());\
          x.arc(r(), r(), Math.abs(r()), r(), r()); x.fill(); x.stroke(); if (i % 7 == 0) x.clip();\
          x.fillRect(r(), r(), r(), r()); x.strokeRect(r(), r(), r(), r()); x.clearRect(r(), r(), r(), r());\
          if (i % 9 == 0) x.drawImage(c, r(), r(), r(), r()); x.restore(); } }; 'ready'";
    assert_eq!(page.evaluate(source).as_deref(), Ok("ready"));
    // Not all at once, as scripts are stopped after a while.
    for _ in 0..15 {
        assert_eq!(page.evaluate("draw(), 'done'").as_deref(), Ok("done"));
    }
    pixel(&mut page, 5, 5);
}

#[test]
fn text_runs_from_right_to_left() {
    let mut page = Page::new(200.0, 100.0);
    let mut left = |html: &str| {
        let style = "<style>body{margin:0;font:20px/1 monospace}b{color:red}i{color:lime}</style>";
        page.load_html(&format!("<meta charset=utf-8>{style}{html}"), None);
        let script =
            "[...document.querySelectorAll('b,i')].map(e => Math.round(e.getBoundingClientRect().x)).join()";
        page.evaluate(script).unwrap()
    };
    let wide = "display:inline-block;width:50px;height:10px";
    let boxes = format!("<b style='{wide}'></b><i style='{wide}'></i>");
    assert_eq!(left(&format!("<div>{boxes}")), "0,50");
    assert_eq!(left(&format!("<div dir=rtl>{boxes}")), "150,100");
    assert_eq!(left(&format!("<div dir=rtl style='text-align:left'>{boxes}")), "50,0");
    assert_eq!(left(&format!("<div dir=auto>\u{5d0}<!--->{boxes}")).split(',').count(), 2);
    assert_eq!(left(&format!("<div dir=rtl><bdo dir=ltr>{boxes}</bdo>")), "100,150");
    // Blocks, flexible boxes, grids and tables start on the right as well.
    let blocks = "<b style='display:block;width:50px;margin-inline-start:20px'></b><i></i>";
    assert_eq!(left(&format!("<div dir=rtl>{blocks}")).split(',').next(), Some("130"));
    assert_eq!(left(&format!("<div dir=rtl style='display:flex'>{boxes}")), "150,100");
    assert_eq!(left(&format!("<div dir=rtl style='display:grid;grid:auto/60px 60px'>{boxes}")), "150,90");
    let cells = "<table dir=rtl cellpadding=0 cellspacing=0><td><b style='display:block;width:50px'></b>\
                 <td><i style='display:block;width:30px'></i></table>";
    assert_eq!(left(cells), "30,0");
}

#[test]
fn nonmodal_close_uses_the_frame_in_the_dialog_as_the_focus_anchor() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<button id=launch>Open</button><button id=other>Other</button>
         <dialog id=d><iframe id=child srcdoc='<button>Inside</button>'></iframe></dialog>",
        None,
    );
    page.wait();
    let script = "const inner = child.contentDocument.querySelector('button');
        launch.focus(); d.show(); inner.focus();
        const inside = document.activeElement === child && child.contentDocument.activeElement === inner;
        d.onclose = () => other.focus();
        d.close();
        [inside, document.activeElement.id].join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("true,launch"));
    page.wait();
    assert_eq!(page.evaluate("document.activeElement.id").as_deref(), Ok("other"));
    let outside = "d.onclose = null; launch.focus(); d.show(); inner.focus();
        d.addEventListener('beforetoggle', () => other.focus());
        d.close(); document.activeElement.id";
    assert_eq!(page.evaluate(outside).as_deref(), Ok("other"));
}

#[test]
fn modal_close_rechecks_the_invoker_and_respects_the_remaining_modal() {
    for change in ["launch.remove()", "group.inert = true"] {
        let mut page = Page::new(640.0, 480.0);
        page.load_html(
            "<div id=group><button id=launch>Open</button></div>
             <dialog id=outer><button id=nextStep>Next</button></dialog>
             <dialog id=inner><button id=finish>Finish</button></dialog>",
            None,
        );
        page.wait();
        let script = "launch.focus(); outer.showModal(); nextStep.focus(); inner.showModal();
            finish.focus(); inner.close(); document.activeElement.id";
        assert_eq!(page.evaluate(script).as_deref(), Ok("nextStep"));
        let close = format!(
            "outer.addEventListener('beforetoggle', () => {change});
             outer.close(); document.activeElement.id"
        );
        assert_eq!(page.evaluate(&close).as_deref(), Ok("nextStep"), "{change}");
        page.wait();
        assert_eq!(page.evaluate("document.activeElement === document.body").as_deref(), Ok("true"));
    }
}

#[test]
fn dialogs_and_popovers_are_on_top() {
    let html = "<style>body{margin:0} #cover{position:absolute;inset:0;background:#0f0;z-index:9}\
                dialog,[popover]{border:0;padding:0;width:40px;height:40px;background:red} button{position:absolute;\
                left:0;top:0;width:20px;height:20px} dialog::backdrop{background:#00f}\
                #p{inset:auto;left:0;bottom:0}</style>\
                <div style='opacity:.5;overflow:hidden;height:5px'><dialog id=d></dialog></div>\
                <div id=p popover>x</div><div id=cover><button id=b popovertarget=p></button></div>\
                <details><summary>s</summary><p id=hid>hidden</p></details>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    let green = [0, 255, 0, 255];
    assert_eq!(pixel(&mut page, 100, 50), green);
    assert_eq!(page.evaluate("hid.offsetHeight + d.offsetHeight").as_deref(), Ok("0"));

    // A modal dialog covers the page, and only what is in it can be used.
    page.evaluate("log = []; d.onclose = d.oncancel = e => log.push(e.type); d.showModal()").unwrap();
    assert_eq!(pixel(&mut page, 100, 50), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 5, 50), [0, 0, 255, 255]);
    page.click(10.0, 10.0);
    page.evaluate("b.focus()").unwrap();
    assert_eq!(
        page.evaluate("p.matches(':popover-open') + document.activeElement.id").as_deref(),
        Ok("falsed")
    );
    let escape = Key { key: "Escape".into(), ..Key::default() };
    assert!(!page.key_pressed(&escape));
    page.wait();
    assert_eq!(page.evaluate("log + d.open").as_deref(), Ok("cancel,closefalse"));
    assert_eq!(pixel(&mut page, 100, 50), green);

    // A button opens a popover, and a click elsewhere closes it.
    page.click(10.0, 10.0);
    assert_eq!(pixel(&mut page, 30, 70), [255, 0, 0, 255]);
    page.click(30.0, 70.0);
    assert_eq!(page.evaluate("p.matches(':popover-open')").as_deref(), Ok("true"));
    page.click(150.0, 50.0);
    assert_eq!(pixel(&mut page, 30, 70), green);
}

#[test]
fn shadow_trees_show() {
    let html = "<style>body{margin:0} b{display:block;height:20px;background:#00f}</style>\
                <x-a><template shadowrootmode=open><style>:host{display:block;border-top:20px solid red}\
                b{display:block;height:20px;background:#0f0}</style><b></b><slot></slot></template><b></b></x-a>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    let colors = |page: &mut Page| [10, 30, 50, 70].map(|y| pixel(page, 10, y));
    let [red, green, blue, white] = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255; 4]];
    assert_eq!(colors(&mut page), [red, green, blue, white]);
    let scripted = format!(
        "{html}<script>const x = document.querySelector('x-a'), root = x.shadowRoot, said = []</script>"
    );
    page.load_html(&scripted, None);
    page.wait();
    assert_eq!(colors(&mut page), [red, green, blue, white]);
    page.evaluate("root.addEventListener('click', e => said.push(e.target.localName)); x.onclick = e => said.push(e.target.localName)").unwrap();
    page.click(10.0, 30.0);
    page.click(10.0, 50.0);
    assert_eq!(page.evaluate("said.join()").as_deref(), Ok("b,x-a,b,b"));
    page.evaluate("root.querySelector('style').textContent = ':host{display:block}'; x.append(x.firstElementChild.cloneNode())").unwrap();
    assert_eq!(colors(&mut page), [blue, blue, white, white]);
}

#[test]
fn style_sheets_say_what_asks_for_their_pictures() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (sender, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut line, mut path, mut referrer) = (String::new(), String::new(), String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if path.is_empty() {
                    path = line.split(' ').nth(1).unwrap().to_owned();
                }
                if line.to_ascii_lowercase().starts_with("referer:") {
                    let address = Url::parse(line[8..].trim()).unwrap();
                    referrer = address.path().to_owned();
                }
                line.clear();
            }
            let (head, body) = match path.as_str() {
                "/" => (
                    HTML,
                    "<link rel=stylesheet href=/css/a.css><script>history.pushState(0, '', '/moved')</script>
                     <p class=a>a<p style='background: url(/own.png)'>b",
                ),
                "/css/a.css" => (CSS, "@import '/b.css'; .a { background: url(a.png) }"),
                "/b.css" => {
                    ("200 OK\r\nContent-Type: text/css\r\nReferrer-Policy: origin", "p { mask: url(b.png) }")
                }
                _ => ("404 Not Found", ""),
            };
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sender.send(format!("{path} {referrer}")).unwrap();
        }
    });
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    drawn(&mut page, 200, 100);
    page.wait();
    let mut asked: Vec<String> = asked.try_iter().collect();
    asked.sort();
    let expected =
        ["/ ", "/b.css /css/a.css", "/b.png /", "/css/a.css /", "/css/a.png /css/a.css", "/own.png /moved"];
    assert_eq!(asked, expected);
}

const TALL: &str = "<style>body { margin: 0 } #box { width: 100px; height: 100px; overflow: auto }
    #in { height: 500px } #a { height: 150px; background: #f00 } #b { height: 350px; background: #00f }
    </style><div id=box><div id=in><div id=a></div><div id=b></div></div></div><div style=height:900px>";

fn wheel(page: &mut Page, x: f32, y: f32, by: f32) -> bool {
    page.wheel_turned(x, y, [0.0, by], Modifiers::default())
}

#[test]
fn boxes_scroll_their_content() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(TALL, None);
    assert_eq!(page.element_id_at(50.0, 90.0).as_deref(), Some("a"));
    assert!(wheel(&mut page, 50.0, 50.0, 100.0));
    assert_eq!(page.scroll(), 0.0);
    // What is drawn, hit and measured agrees.
    assert_eq!(pixel(&mut page, 50, 40), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 50, 60), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 150, 60), [255, 255, 255, 255]);
    assert_eq!(page.element_id_at(50.0, 40.0).as_deref(), Some("a"));
    assert_eq!(page.element_id_at(50.0, 60.0).as_deref(), Some("b"));
    let measured =
        "const r = b.getBoundingClientRect(); [r.y, box.scrollTop, box.scrollHeight, b.offsetTop].join()";
    assert_eq!(page.evaluate(measured).unwrap(), "50,100,500,150");
    // At its end, the page goes on.
    assert!(wheel(&mut page, 50.0, 50.0, 1000.0));
    assert_eq!((page.evaluate("box.scrollTop").unwrap().as_str(), page.scroll()), ("400", 0.0));
    assert!(wheel(&mut page, 50.0, 50.0, 30.0));
    assert_eq!(page.scroll(), 30.0);
}

#[test]
fn scrolling_needs_no_new_frame() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(TALL, None);
    pixel(&mut page, 0, 0);
    spook_engine::timing::take();
    wheel(&mut page, 50.0, 50.0, 10.0);
    pixel(&mut page, 0, 0);
    let spent = spook_engine::timing::take();
    use spook_engine::timing::Stage;
    for stage in [Stage::Style, Stage::Layout, Stage::Paint] {
        assert_eq!(spent.count[stage as usize], 0, "{stage:?}");
    }
}

#[test]
fn boxes_keep_the_page_still_if_they_say_so() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(&format!("{TALL}<style>#box {{ overscroll-behavior: contain }}"), None);
    assert!(wheel(&mut page, 50.0, 50.0, 1000.0));
    assert!(!wheel(&mut page, 50.0, 50.0, 1000.0));
    assert!(wheel(&mut page, 50.0, 150.0, 10.0));
}

#[test]
fn logical_overscroll_contains_only_the_corresponding_wheel_axis() {
    for (writing, axis, physical, expected) in [
        ("horizontal-tb", "inline", "contain,auto", "0,11"),
        ("vertical-lr", "inline", "auto,contain", "7,0"),
        ("vertical-lr", "block", "contain,auto", "0,11"),
    ] {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            &format!(
                "<style>body {{margin:0}}
                #wrap {{width:150px; height:150px; overflow:auto}}
                #pad {{width:400px; height:400px}}
                #pane {{width:80px; height:80px; overflow:auto; writing-mode:{writing};
                         overscroll-behavior:auto; overscroll-behavior-{axis}:contain}}
                #tile {{width:120px; height:120px}}</style>
                <div id=wrap><div id=pad><div id=pane><div id=tile></div></div></div></div>"
            ),
            None,
        );
        page.wait();
        let styles = "let s=getComputedStyle(pane);
            [s.getPropertyValue('overscroll-behavior-x'),s.getPropertyValue('overscroll-behavior-y')].join()";
        assert_eq!(page.evaluate(styles).unwrap(), physical);
        let logical = format!("s.getPropertyValue('overscroll-behavior-{axis}')");
        assert_eq!(page.evaluate(&logical).unwrap(), "contain");
        let turn = |p: &mut Page, by| p.wheel_turned(30.0, 30.0, by, Modifiers::default());
        let inner = "[pane.scrollLeft,pane.scrollTop].join()";
        let outer = "[wrap.scrollLeft,wrap.scrollTop].join()";
        assert!(turn(&mut page, [100.0, 90.0]));
        assert_eq!(page.evaluate(inner).unwrap(), "40,40");
        assert_eq!(page.evaluate(outer).unwrap(), "0,0");
        assert!(turn(&mut page, [7.0, 11.0]));
        assert_eq!(page.evaluate(outer).unwrap(), expected, "{writing} {axis}");
        assert!(turn(&mut page, [-9.0, -13.0]));
        assert_eq!(page.evaluate(inner).unwrap(), "31,27");
        assert_eq!(page.evaluate(outer).unwrap(), expected);
    }
}

#[test]
fn contained_edge_owns_the_gesture_even_when_the_first_delta_cannot_move() {
    for (axis, policy) in [(0, "none"), (1, "contain")] {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            &format!(
                "<style>body {{margin:0}}
                #wrap {{width:180px; height:180px; overflow:auto}}
                #pad {{width:500px; height:500px}}
                #pane {{width:80px; height:80px; overflow:auto; overscroll-behavior:{policy}}}
                #tile {{width:160px; height:160px; background:linear-gradient(135deg,red,blue)}}
                </style><div id=wrap><div id=pad><div id=pane><div id=tile></div></div></div></div>"
            ),
            None,
        );
        page.wait();
        let start = std::time::Instant::now();
        let mut scene = page.scene(1.0);
        let mut ahead = page.ahead().unwrap();
        page.wheel_started_at(start);
        ahead.wheel_started(start);
        // Start against the leading edge, then reverse outside the pane.
        for (ms, point, delta, moved) in [(0, 20.0, -8.0, false), (10, 120.0, 17.0, true)] {
            let at = start + std::time::Duration::from_millis(ms);
            let mut by = [0.0; 2];
            by[axis] = delta;
            assert_eq!(ahead.wheel_turned(point, point, by, at), moved);
            ahead.apply(&mut scene);
            assert_eq!(page.wheel_turned_at(point, point, by, Modifiers::default(), at), moved);
            let actual = page.scene(1.0);
            assert!(picture_of(&page, &scene) == picture_of(&page, &actual));
        }
        assert_eq!(page.evaluate("pane.scrollLeft + pane.scrollTop").unwrap(), "17");
        assert_eq!(page.evaluate("wrap.scrollLeft + wrap.scrollTop").unwrap(), "0");
        let later = start + std::time::Duration::from_millis(250);
        let mut by = [0.0; 2];
        by[axis] = 12.0;
        assert!(page.wheel_turned_at(120.0, 120.0, by, Modifiers::default(), later));
        assert_eq!(page.evaluate("wrap.scrollLeft + wrap.scrollTop").unwrap(), "12");
    }
}

#[test]
fn hidden_overflow_is_for_scripts() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(&format!("{TALL}<style>#box {{ overflow: hidden }} body {{ overflow: hidden }}"), None);
    assert!(!wheel(&mut page, 50.0, 50.0, 10.0));
    let scrolled = page.evaluate("box.scrollTo(0, 60); scrollTo(0, 70); [box.scrollTop, scrollY].join()");
    assert_eq!(scrolled.unwrap(), "60,70");
}

#[test]
fn positioned_boxes_between_the_parts_of_a_table_are_below_what_comes_after_them() {
    for part in ["cell", "row", "rows"] {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            &format!(
                "<!doctype html><style>body {{ margin: 0 }} table {{ border-spacing: 0 }} td {{ padding: 0 }}
                 p {{ margin: 0; width: 40px; height: 40px }}
                 i {{ position: absolute; left: 0; top: 0; width: 40px; height: 40px; background: #00f }}
                 #{part} {{ position: relative; left: 60px; background: #0f0 }}</style>
                 <table><tbody id=rows><tr id=row><td id=cell><p></p></td></tr></tbody></table>"
            ),
            None,
        );
        let add =
            format!("{part}.before(document.createElement('i')); {part}.previousSibling.style.left = '60px'");
        page.evaluate(&add).unwrap();
        assert_eq!(pixel(&mut page, 80, 20), [0, 255, 0, 255], "{part}");
        page.evaluate(&format!("{part}.after({part}.previousSibling)")).unwrap();
        assert_eq!(pixel(&mut page, 80, 20), [0, 0, 255, 255], "{part}");
    }
    // A row that is positioned is also what they are placed in.
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } #row { position: relative; top: 50px }</style>
         <table><tr id=row><td>a</td></tr></table>",
        None,
    );
    let place = "const i = document.createElement('i'); i.style = 'position: absolute; top: 0; left: 0';
                 row.append(i); i.getBoundingClientRect().top - row.getBoundingClientRect().top";
    assert_eq!(page.evaluate(place).unwrap(), "0");
}

#[test]
fn sticky_boxes_stay_in_view() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } #bar { position: sticky; top: 10px; height: 20px; background: #0f0 }
        section { height: 300px }</style><p style='margin: 0; height: 50px'></p>
        <section><div id=bar></div></section><section></section>",
        None,
    );
    let top = |page: &mut Page| page.evaluate("bar.getBoundingClientRect().top").unwrap();
    assert_eq!(top(&mut page), "50");
    page.scroll_to(100.0);
    assert_eq!(top(&mut page), "10");
    assert_eq!(pixel(&mut page, 50, 15), [0, 255, 0, 255]);
    assert_eq!(page.element_id_at(50.0, 15.0).as_deref(), Some("bar"));
    assert_eq!(page.evaluate("bar.offsetTop").unwrap(), "110");
    // It never leaves the box around it.
    page.scroll_to(345.0);
    assert_eq!(top(&mut page), "-15");
}

#[test]
fn sticky_boxes_go_by_the_padding_and_the_grid_around_them() {
    let mut page = Page::new(300.0, 300.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } #port { width: 100px; height: 100px; overflow: auto;
         scrollbar-width: none; position: relative } .row { height: 100px } #bar { position: sticky;
         width: 20px; height: 20px }</style><div id=port></div>",
        None,
    );
    let mut check = |html: &str, css: &str, script: &str, expected: &str| {
        let script = format!(
            "port.style.cssText = `{css}`; port.innerHTML = `{html}`; {script};
             [bar.offsetLeft, bar.offsetTop].join()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), expected, "{css} {html}");
    };
    let plain = "<div class=row></div><div id=bar style='top: 5px'></div><div style='height: 500px'></div>";
    check(plain, "padding: 10px 0", "port.scrollTop = 50", "0,110");
    check(plain, "padding: 10px 0", "port.scrollTop = 200", "0,215");
    // It may leave its row, but not the grid.
    let grid = "<div style='display: grid; grid-template: 40px 60px 100px / 100%'>
        <div id=bar style='top: 0; grid-row: 1'></div></div><div style='height: 500px'></div>";
    check(grid, "", "port.scrollTop = 90", "0,90");
    check(grid, "", "port.scrollTop = 300", "0,180");
    // Too wide for both edges.
    let wide = "<div style='display: flex; direction: DIR; width: 600px'><div style='flex: 0 0 200px'></div>
        <div id=bar style='left: 0; right: 0; flex: 0 0 200px'></div></div>";
    for (scrolled, direction, expected) in
        [(0, "ltr", "0,0"), (180, "ltr", "180,0"), (0, "rtl", "0,0"), (180, "rtl", "80,0")]
    {
        let html = wide.replace("DIR", direction);
        check(&html, "", &format!("port.scrollLeft = {scrolled}"), expected);
    }
}

#[test]
fn nested_sticky_table_reveals_stop_at_the_first_visible_grid_edge() {
    for (group, edge, lead, initial, aligned, outer) in [
        ("thead", "top", 0, 410, 400, 100),
        ("tbody", "top", 0, 410, 400, 100),
        ("tfoot", "bottom", 130, 40, 50, 180),
    ] {
        let track =
            format!("<{group} id=track><tr id=line><td id=cell><div id=label></div></td></tr></{group}>");
        let rows = "<tbody><tr><td style='height:400px'></td></tr></tbody>";
        let grid = if group == "tfoot" { format!("{rows}{track}") } else { format!("{track}{rows}") };
        let mut page = Page::new(320.0, 240.0);
        page.load_html(
            &format!(
                "<!doctype html><style>body {{margin:0}}
                 #wrap,#panel {{height:100px;overflow:auto}}
                 table {{border-spacing:0}} td {{width:100px;padding:0}}
                 #track,#line,#cell {{position:sticky;{edge}:0}} #label {{height:20px}}
                 </style><div id=wrap><div style='height:180px'></div><div id=panel>
                 <div style='height:{lead}px'></div><table>{grid}</table>
                 <div style='height:200px'></div></div></div>"
            ),
            None,
        );
        page.wait();
        for (target, behavior) in [("track", "instant"), ("label", "smooth")] {
            let reset = format!("wrap.scrollTop = 0; panel.scrollTop = {initial}");
            let state = "[panel.scrollTop,wrap.scrollTop,scrollY].join()";
            let nearest =
                format!("{reset}; {target}.scrollIntoView({{block:'nearest',container:'nearest'}}); {state}");
            assert_eq!(page.evaluate(&nearest).unwrap(), format!("{aligned},0,0"), "{group} {target}");
            let reveal = format!("{target}.scrollIntoView({{block:'nearest',behavior:'{behavior}'}})");
            page.evaluate(&format!("{reset}; {reveal}")).unwrap();
            page.wait();
            let expected = format!("{aligned},{outer},0");
            assert_eq!(page.evaluate(state).unwrap(), expected, "{group} {behavior}");
            assert_eq!(page.evaluate(&format!("{reveal}; {state}")).unwrap(), expected);
        }
    }
}

#[test]
fn sticky_table_tracks_release_together_at_the_end_of_a_long_grid() {
    for group in ["thead", "tbody"] {
        let mut page = Page::new(200.0, 100.0);
        let rows = "<tr><td></td></tr>".repeat(50);
        page.load_html(
            &format!(
                "<!doctype html><style>
            body {{margin:0}} #port {{height:100px; overflow:auto}}
            table {{border-collapse:collapse; width:120px}} th,td {{height:20px; padding:0}}
            #head,#row,#cell {{position:sticky; top:8px; margin-bottom:40px}}
            #cell {{background:lime}} #tail {{height:200px; background:blue}}
            </style><div id=port><div style='height:40px'></div><table>
            <{group} id=head><tr id=row><th id=cell></th></tr></{group}>
            <tbody>{rows}</tbody></table><div id=tail></div></div>"
            ),
            None,
        );
        page.wait();
        // The last 12px of the table remain visible at scrollTop 1048.
        for (offset, top) in [(0, 40), (500, 8), (1032, 8), (1048, -8), (1080, -40), (400, 8)] {
            let script = format!(
                "port.scrollTop = {offset};
                 [head,row,cell].map(e => e.getBoundingClientRect().top).join()"
            );
            assert_eq!(page.evaluate(&script).unwrap(), format!("{top},{top},{top}"), "{group} {offset}");
            if top == 8 {
                assert_eq!(pixel(&mut page, 30, 15), [0, 255, 0, 255]);
                assert_eq!(page.element_id_at(30.0, 15.0).as_deref(), Some("cell"));
            } else if top < 0 {
                assert_eq!(pixel(&mut page, 30, 15), [0, 0, 255, 255]);
                assert_eq!(page.element_id_at(30.0, 15.0).as_deref(), Some("tail"));
            }
        }
    }
}

#[test]
fn sticky_footer_row_cannot_rise_above_its_table() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>
         body {margin:0} #port {height:100px;overflow:auto} table {border-spacing:0}
         td {padding:0;width:100px} #foot,#row,#cell {position:sticky;bottom:5px}
         </style><div id=port><div style='height:130px'></div><table>
         <tbody><tr><td style='height:400px'></td></tr></tbody>
         <tfoot id=foot><tr id=row><td id=cell style='height:20px'></td></tr></tfoot>
         </table><div style='height:120px'></div></div>",
        None,
    );
    page.wait();
    for (offset, top) in [(0, 130), (40, 90), (100, 75), (480, 50), (0, 130)] {
        let script = format!(
            "port.scrollTop = {offset}; [foot,row,cell].map(e => e.getBoundingClientRect().top).join()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), format!("{top},{top},{top}"), "{offset}");
    }
}

#[test]
fn sticky_corner_cell_keeps_its_horizontal_shift_when_the_header_releases() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><style>
         body {margin:0} #port {width:150px;height:100px;overflow:auto}
         table {border-spacing:0;width:400px;table-layout:fixed}
         thead {position:sticky;top:0} th,td {padding:0}
         #corner {position:sticky;top:0;left:0;width:50px;height:20px;background:lime}
         </style><div id=port><table>
         <thead><tr><th id=corner></th><th></th></tr></thead>
         <tbody><tr><td style='height:400px'></td><td></td></tr></tbody>
         </table><div style='height:200px;background:blue'></div></div>",
        None,
    );
    page.wait();
    let mut scene = page.scene(1.0);
    let mut ahead = page.ahead().unwrap();
    for (by, top) in [([100.0, 200.0], 0), ([30.0, 210.0], -10), ([-20.0, -120.0], 0)] {
        let at = std::time::Instant::now();
        assert!(ahead.wheel_turned(20.0, 40.0, by, at));
        ahead.apply(&mut scene);
        let predicted = picture_of(&page, &scene);
        assert!(page.wheel_turned_at(20.0, 40.0, by, Modifiers::default(), at));
        let actual = page.scene(1.0);
        assert!(predicted == picture_of(&page, &actual));
        let position = "[corner.getBoundingClientRect().left,corner.getBoundingClientRect().top].join()";
        assert_eq!(page.evaluate(position).unwrap(), format!("0,{top}"));
        assert_eq!(page.element_id_at(10.0, 5.0).as_deref(), Some("corner"));
    }
}

#[test]
fn boxes_from_outside_do_not_scroll_along() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } #box { width: 100px; height: 100px; overflow: auto }
        #group { opacity: 0.99; height: 500px } #out { position: absolute; top: 20px; width: 10px;
        height: 10px; background: #0f0 }</style><div id=box><div id=group><div id=out></div></div></div>",
        None,
    );
    let before = pixel(&mut page, 5, 25);
    wheel(&mut page, 50.0, 50.0, 50.0);
    assert_eq!(pixel(&mut page, 5, 25), before);
    assert_eq!(page.element_id_at(5.0, 25.0).as_deref(), Some("out"));
    assert_eq!(page.evaluate("[box.scrollTop, out.getBoundingClientRect().top].join()").unwrap(), "50,20");
}

#[test]
fn scrolling_brings_elements_into_view() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(TALL, None);
    let script = "b.style.scrollMarginTop = '5px'; box.style.scrollPaddingTop = '7px'; b.scrollIntoView();
        [box.scrollTop, scrollY].join()";
    assert_eq!(page.evaluate(script).unwrap(), "138,7");
}

#[test]
fn scroll_into_view_crosses_same_origin_frames_only_for_all_containers() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        r#"<!doctype html><style>
           body { margin:0; height:1200px }
           #port { overflow:auto; height:150px; scroll-padding-top:10px }
           iframe { display:block; width:200px; height:100px; border:3px solid }
           </style><div style="height:350px"></div>
           <div id=port><div style="height:200px"></div>
           <iframe id=f srcdoc="<!doctype html><body style='margin:0;height:340px'>
           <div style='height:300px'></div><div id=part style='height:20px'></div>"></iframe>
           <div style="height:500px"></div></div>"#,
        Some(Url::parse("https://example.test/").unwrap()),
    );
    page.wait();
    let setup = "const w = f.contentWindow, part = w.document.getElementById('part');
        const offsets = () => [w.scrollY, port.scrollTop, scrollY].join();
        part.scrollIntoView({container:'nearest'}); offsets()";
    assert_eq!(page.evaluate(setup).unwrap(), "240,0,0");
    // Clamping leaves the target 60px below the child's viewport edge.
    // The outer port also accounts for the frame border and its own padding.
    for options in ["{container:'all'}", ""] {
        let script = format!(
            "scrollTo(0,0); port.scrollTop = 0; w.scrollTo(0,0);
             part.scrollIntoView({options}); offsets()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), "240,253,360", "{options}");
    }
}

fn nested_scroll_frames() -> Page {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        r#"<!doctype html><body style="margin:0;height:1200px">
           <div style="height:400px"></div>
           <iframe id=outer style="display:block;border:0;height:150px"
             srcdoc="<!doctype html><body style='margin:0;height:900px'>
             <div style='height:250px'></div>
             <iframe id=inner style='display:block;border:0;height:100px'></iframe>"></iframe>"#,
        Some(Url::parse("https://example.test/").unwrap()),
    );
    page.wait();
    page
}

#[test]
fn sticky_reveal_carries_only_the_pending_box_movement_through_two_frames() {
    for (behavior, padding, inner_top, middle_top) in [("instant", 0, 240, 130), ("smooth", 24, 26, 144)] {
        let mut page = nested_scroll_frames();
        page.evaluate(
            r#"const middle = outer.contentWindow;
               const child = middle.document.getElementById('inner').contentWindow;
               child.document.body.style.margin = '0';
               child.document.body.innerHTML = `<div id="panel" style="height:100px;overflow:auto">
                 <div style="height:50px"></div>
                 <div id="bar" style="position:sticky;top:10px;height:20px"></div>
                 <div style="height:500px"></div></div>`;
               const panel = child.document.getElementById('panel');
               const bar = child.document.getElementById('bar');
               const offsets = () => [panel.scrollTop,child.scrollY,middle.scrollY,scrollY].join();
               panel.scrollTop = 240; 0"#,
        )
        .unwrap();
        page.wait();
        let nearest = "bar.scrollIntoView({block:'nearest',container:'nearest'}); offsets()";
        assert_eq!(page.evaluate(nearest).unwrap(), "240,0,0,0");
        page.evaluate(&format!(
            "panel.style.scrollPaddingTop = '{padding}px';
             bar.scrollIntoView({{block:'nearest',container:'all',behavior:'{behavior}'}})"
        ))
        .unwrap();
        page.wait();
        // The header ends at the middle viewport's bottom, hence y=350
        // in the top document regardless of how far the panel scrolled.
        let expected = format!("{inner_top},0,{middle_top},350");
        assert_eq!(page.evaluate("offsets()").unwrap(), expected, "{behavior}");
        assert_eq!(page.evaluate("bar.scrollIntoView({block:'nearest'}); offsets()").unwrap(), expected);
    }
}

#[test]
fn scroll_into_view_walks_multiple_same_origin_frame_viewports() {
    let mut page = nested_scroll_frames();
    let script = "const middle = outer.contentWindow;
        const inner = middle.document.getElementById('inner').contentWindow;
        inner.document.body.style.cssText = 'margin:0;height:800px';
        inner.document.body.innerHTML = '<div style=\"height:300px\"></div><div id=part>target</div>';
        const part = inner.document.getElementById('part');
        part.scrollIntoView({container:'nearest'});
        const first = [inner.scrollY, middle.scrollY, scrollY];
        part.scrollIntoView({container:'all'});
        first.concat(inner.scrollY, middle.scrollY, scrollY).join()";
    assert_eq!(page.evaluate(script).unwrap(), "300,0,0,300,250,400");
}

#[test]
fn sticky_header_focus_keeps_the_grid_position_while_revealing_both_frames() {
    let mut page = nested_scroll_frames();
    page.evaluate(
        r#"const middle = outer.contentWindow;
           const child = middle.document.getElementById('inner').contentWindow;
           child.document.body.style.margin = '0';
           child.document.body.innerHTML = `<div id="grid" style="height:100px;overflow:auto;scroll-padding-top:20px">
             <table style="border-spacing:0"><thead style="position:sticky;top:0">
             <tr><th style="padding:0"><div id="sorter" tabindex="0" style="height:20px;width:80px"></div></th></tr>
             </thead><tbody><tr><td style="height:800px"></td></tr></tbody></table></div>`;
           const grid = child.document.getElementById('grid');
           const sorter = child.document.getElementById('sorter');
           const offsets = () => [grid.scrollTop,child.scrollY,middle.scrollY,scrollY].join();
           grid.scrollTop = 400; 0"#,
    )
    .unwrap();
    page.wait();
    // The control's center is 10px into the child and 75px into the middle frame.
    assert_eq!(page.evaluate("sorter.focus(); offsets()").unwrap(), "400,0,185,375");
    page.wait();
    assert_eq!(page.evaluate("offsets()").unwrap(), "400,0,185,375");
}

#[test]
fn focus_reveals_the_target_through_frames_unless_scrolling_is_prevented() {
    let mut page = nested_scroll_frames();
    let setup = "const middle = outer.contentWindow;
        const frame = middle.document.getElementById('inner'), inner = frame.contentWindow;
        inner.document.body.style.cssText = 'margin:0;height:800px';
        const field = inner.document.createElement('div');
        field.tabIndex = 0;
        field.style.cssText = 'position:absolute;top:300px;width:20px;height:20px';
        inner.document.body.append(field);
        const offsets = () => [inner.scrollY, middle.scrollY, scrollY].join();
        inner.scrollTo(0,10); middle.scrollTo(0,20); scrollTo(0,30);
        field.focus({preventScroll:true});
        [inner.document.activeElement === field, middle.document.activeElement === frame,
         document.activeElement === outer, offsets()].join()";
    assert_eq!(page.evaluate(setup).unwrap(), "true,true,true,10,20,30");
    page.wait();
    assert_eq!(page.evaluate("field.focus(); offsets()").unwrap(), "10,20,30");
    let redirected = "field.blur();
        field.addEventListener('focus', () => field.blur(), {once:true});
        field.focus(); [inner.document.activeElement !== field, offsets()].join()";
    assert_eq!(page.evaluate(redirected).unwrap(), "true,10,20,30");
    // Once focus moves again, center the field in each obscuring viewport.
    assert_eq!(page.evaluate("field.focus(); offsets()").unwrap(), "260,225,375");
    page.wait();
    assert_eq!(page.evaluate("offsets()").unwrap(), "260,225,375");
}

#[test]
fn sandboxed_focus_can_reveal_the_field_only_inside_its_own_viewport() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        r#"<!doctype html><body style="margin:0;height:1200px">
           <script>let result; onmessage = e => result = e.data</script>
           <div style="height:400px"></div>
           <iframe sandbox="allow-scripts" style="display:block;height:100px;border:0"
             srcdoc="<!doctype html><body style='margin:0;height:800px'>
             <div id=field tabindex=0 style='position:absolute;top:300px;width:20px;height:20px'></div>
             <script>onload = () => {
               const field = document.getElementById('field');
               field.focus({preventScroll:true});
               const before = scrollY;
               field.blur(); field.focus();
               parent.postMessage([before, scrollY, document.activeElement === field].join(), '*');
             }</script>"></iframe>"#,
        Some(Url::parse("https://example.test/").unwrap()),
    );
    page.wait();
    assert_eq!(page.evaluate("[result, scrollY].join()").unwrap(), "0,260,true,0");
}

#[test]
fn sandboxed_scroll_into_view_stops_at_the_opaque_origin() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        r#"<!doctype html><body style="margin:0;height:1200px">
           <script>let result; onmessage = e => result = e.data</script>
           <div style="height:400px"></div>
           <iframe sandbox="allow-scripts" style="height:100px;border:0"
             srcdoc="<!doctype html><body style='margin:0;height:800px'>
             <div style='height:300px'></div><div id=part style='height:20px'></div>
             <script>onload = () => {
               document.getElementById('part').scrollIntoView({container:'all'});
               parent.postMessage(scrollY, '*');
             }</script>"></iframe>"#,
        Some(Url::parse("https://example.test/").unwrap()),
    );
    page.wait();
    assert_eq!(page.evaluate("[result, scrollY].join()").unwrap(), "300,0");
}

#[test]
fn nearest_container_stops_before_the_outer_box_and_viewport() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>body { margin:0; height:1200px }
         #outer, #inner { height:100px; overflow:auto }
         #inner { scroll-padding-top:7px }
         #part { height:20px; scroll-margin-top:5px }
         .space { height:300px }</style>
         <div class=space></div><div id=outer><div style='height:200px'></div>
         <div id=inner><div style='height:150px'></div><div id=part></div><div class=space></div></div>
         <div class=space></div></div>",
        None,
    );
    let setup = "const offsets = () => [inner.scrollTop, outer.scrollTop, scrollY].join();
        part.scrollIntoView({container:'nearest'}); offsets()";
    assert_eq!(page.evaluate(setup).unwrap(), "138,0,0");
    // A second request requires no movement in the inner box.
    let again = "part.scrollIntoView({container:'nearest', block:'nearest'}); offsets()";
    assert_eq!(page.evaluate(again).unwrap(), "138,0,0");
    for options in ["{container:'all'}", "", "true"] {
        let script = format!(
            "scrollTo(0,0); outer.scrollTop = inner.scrollTop = 0;
             part.scrollIntoView({options}); offsets()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), "138,207,300", "{options}");
    }
}

#[test]
fn nearest_container_distinguishes_hidden_from_clip_and_falls_back_to_the_viewport() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>body { margin:0; height:1200px }
         #wrap { overflow:hidden; height:80px }</style>
         <div style='height:350px'></div><div id=wrap><div id=part style='height:20px'></div></div>",
        None,
    );
    let reveal = "part.scrollIntoView({container:'nearest'}); scrollY";
    assert_eq!(page.evaluate(reveal).unwrap(), "0");
    page.evaluate("wrap.style.overflow = 'clip'").unwrap();
    assert_eq!(page.evaluate(reveal).unwrap(), "350");
}

#[test]
fn scroll_container_conversion_precedes_inline_and_any_scrolling() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<div style='height:600px'></div><p id=part>target</p>", None);
    let script = "const seen = [];
        try {
            part.scrollIntoView({
                get inline() { seen.push('inline'); return 'end' },
                get container() { seen.push('container'); return 'parent' },
                get block() { seen.push('block'); return 'start' },
                get behavior() { seen.push('behavior'); return 'instant' }
            });
        } catch (error) { seen.push(error.name) }
        seen.concat(scrollY).join()";
    assert_eq!(page.evaluate(script).unwrap(), "behavior,block,container,TypeError,0");
}

#[test]
fn fragments_align_each_scrollport_in_its_own_writing_mode() {
    for (writing, expected) in [("vertical-rl", "-185,215,25"), ("vertical-lr", "185,215,25")] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(
            &format!(
                "<!doctype html><style>
                 html {{ scroll-padding-top:10% }}
                 body {{ margin:0; height:1000px }}
                 #port {{ writing-mode:{writing}; width:100px; height:80px;
                          overflow:auto; scroll-padding:0 10% }}
                 section {{ width:200px; height:20px }}
                 #part {{ width:20px; scroll-margin:5px }}
                 </style><div style='height:240px'></div>
                 <div id=port><section></section><section id=part></section><section></section></div>"
            ),
            Some(Url::parse("https://example.test/").unwrap()),
        );
        // The inner port reserves 10px horizontally, the viewport 20px vertically.
        let script = "location.hash = 'part';
            [port.scrollLeft, scrollY, part.getBoundingClientRect().top].join()";
        assert_eq!(page.evaluate(script).unwrap(), expected, "{writing}");
        page.wait();
        let settled = "[port.scrollLeft, scrollY, part.getBoundingClientRect().top].join()";
        assert_eq!(page.evaluate(settled).unwrap(), expected, "{writing}");
    }
}

#[test]
fn rtl_inline_alignment_uses_the_requested_edges_margin_and_padding() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>
         #port { direction:rtl; display:flex; width:100px; overflow:auto; scroll-padding:0 10px 0 7px }
         section { flex:none; width:200px; height:20px }
         #part { width:20px; scroll-margin:0 5px 0 3px }
         </style><div id=port><section></section><section id=part></section><section></section></div>",
        None,
    );
    let script = "part.scrollIntoView({inline:'start'}); const start = port.scrollLeft;
        part.scrollIntoView({inline:'end'}); [start, port.scrollLeft].join()";
    assert_eq!(page.evaluate(script).unwrap(), "-185,-130");
}

#[test]
fn what_gets_the_focus_comes_to_the_center_unless_it_is_seen() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<style>body { margin: 0; height: 2000px } a { position: absolute; height: 20px }</style>
        <a id=a tabindex=0 style='top: 990px'>a</a><a id=b tabindex=0 style='top: 1050px'>b</a>";
    page.load_html(html, None);
    let script = "[a, b].map(link => (link.focus(), scrollY)).join()";
    assert_eq!(page.evaluate(script).unwrap(), "900,900");
}

#[test]
fn tab_keeps_a_sticky_header_in_place_and_reveals_rows_below_it() {
    let mut page = Page::new(240.0, 160.0);
    let rows = "<tr><td></td></tr>".repeat(20);
    page.load_html(
        &format!(
            "<!doctype html><style>body {{margin:0}}
             #port {{height:100px;overflow:auto;scroll-padding-top:20px}}
             table {{border-spacing:0}} th,td {{padding:0;width:120px;height:20px}}
             thead {{position:sticky;top:0;background:white}}
             [tabindex] {{height:20px}}
             </style><div id=port><table>
             <thead><tr><th><div id=sorter tabindex=0></div></th></tr></thead>
             <tbody>{rows}<tr><td><div id=item tabindex=0></div></td></tr>{rows}</tbody>
             </table></div>"
        ),
        None,
    );
    page.wait();
    let tab = |page: &mut Page, shift| {
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        page.evaluate("[document.activeElement.id,port.scrollTop,scrollY].join()").unwrap()
    };
    page.evaluate("item.focus({preventScroll:true}); port.scrollTop = 410").unwrap();
    assert_eq!(tab(&mut page, true), "sorter,410,0");
    // Ten pixels of the row are behind the header.
    assert_eq!(tab(&mut page, false), "item,400,0");
    assert_eq!(page.evaluate("item.getBoundingClientRect().top").unwrap(), "20");
    assert_eq!(tab(&mut page, true), "sorter,400,0");
    assert_eq!(tab(&mut page, false), "item,400,0");
    // Explicit scrolling releases the sticky distance to seek the padded
    // alignment, clamping at the beginning of the grid.
    let explicit = "sorter.scrollIntoView({block:'nearest'}); port.scrollTop";
    assert_eq!(page.evaluate(explicit).unwrap(), "0");
}

#[test]
fn sticky_focus_still_reveals_the_grid_in_a_padded_outer_panel() {
    let mut page = Page::new(240.0, 160.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         #wrap,#port {height:100px;overflow:auto;scroll-padding-top:20px}
         table {border-spacing:0} th,td {padding:0;width:120px}
         th {position:sticky;top:0;height:20px}
         </style><div id=wrap><div style='height:160px'></div><div id=port>
         <table><thead><tr><th id=heading tabindex=0></th></tr></thead>
         <tbody><tr><td style='height:800px'></td></tr></tbody></table></div></div>",
        None,
    );
    page.wait();
    let state = "[port.scrollTop,wrap.scrollTop,heading.getBoundingClientRect().top,scrollY].join()";
    page.evaluate("port.scrollTop = 400; heading.focus({preventScroll:true})").unwrap();
    assert_eq!(page.evaluate(state).unwrap(), "400,0,160,0");
    page.evaluate("heading.blur(); heading.focus()").unwrap();
    assert_eq!(page.evaluate(state).unwrap(), "400,110,50,0");
    page.evaluate("port.scrollTop = 500; heading.focus()").unwrap();
    assert_eq!(page.evaluate(state).unwrap(), "500,110,50,0");
}

#[test]
fn repeated_focus_leaves_the_reader_where_they_scrolled() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { height: 2000px } #field, #host { position: absolute; top: 1000px }</style>
         <input id=field><div id=host></div><button id=other>Other</button>",
        None,
    );
    let script = "
        const root = host.attachShadow({mode:'open', delegatesFocus:true});
        root.innerHTML = '<input><input>';
        const last = root.lastChild, log = [];
        for (const el of [field, last]) {
            el.focus({preventScroll:true});
            el.focus();
            log.push(scrollY);
            other.focus();
            el.focus();
            log.push(scrollY > 0);
            scrollTo(0,0);
            (el === last ? host : field).focus();
            log.push(scrollY);
        }
        log.push(root.activeElement === last);
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "0,true,0,0,true,0,true");
}

#[test]
fn focus_options_apply_only_when_focus_moves() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<style>body { margin: 0 } button { width: 100px; height: 30px }</style>
         <button id=reset>Reset</button><input id=field><div id=editor contenteditable></div>",
        None,
    );
    page.mouse_pressed(5.0, 5.0, 0, Modifiers::default());
    page.mouse_released(5.0, 5.0, 0, Modifiers::default());
    let script = "
        const log = [], ring = el => log.push(el.matches(':focus-visible'));
        ring(reset);
        editor.focus(); ring(editor);
        field.focus({focusVisible:false}); ring(field);
        field.focus({focusVisible:true}); ring(field);
        reset.focus({focusVisible:true}); ring(reset);
        reset.focus({focusVisible:false}); ring(reset);
        editor.focus({focusVisible:false}); ring(editor);
        editor.focus({get preventScroll(){log.push('scroll')}, get focusVisible(){log.push('ring')}});
        log.join()";
    assert_eq!(page.evaluate(script).unwrap(), "false,true,false,false,true,true,false,ring,scroll");
}

#[test]
fn resize_observers_can_restore_or_move_focus_before_fixup() {
    for (action, next) in [("", "BODY"), ("a.hidden=false", "a"), ("b.focus()", "b")] {
        let mut page = Page::new(400.0, 300.0);
        page.load_html("<input id=a><button id=b>Elsewhere</button>", None);
        page.wait();
        let script = format!(
            "const log = [], active = () => document.activeElement.id || document.activeElement.nodeName;
             a.focus();
             requestAnimationFrame(() => {{
                 a.hidden = true;
                 const ro = new ResizeObserver(() => {{
                     ro.disconnect();
                     log.push(active());
                     {action}
                 }});
                 ro.observe(document.documentElement);
                 requestAnimationFrame(() => {{ log.push(active()); document.title='done' }});
             }});"
        );
        page.evaluate(&script).unwrap();
        page.run_until(Duration::from_secs(3), &mut |page| page.title() == "done");
        assert_eq!(page.evaluate("log.join()").unwrap(), format!("a,{next}"), "{action}");
    }
}

#[test]
fn focus_reveals_the_box_after_styles_and_listeners_move_it() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<style>body { margin: 0; height: 2000px }
        #field { position: absolute; top: 0; height: 20px; width: 20px }
        #field:focus-visible { top: 990px }</style><div id=field tabindex=0></div>";
    page.load_html(html, None);
    assert_eq!(page.evaluate("field.getBoundingClientRect().top").unwrap(), "0");
    assert_eq!(page.evaluate("field.focus(); scrollY").unwrap(), "900");
    let script = "field.blur(); field.style.top = '490px'; field.focus(); scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "400");
    let script = "field.blur(); field.onfocus = () => field.style.top = '1490px';
        field.focus({preventScroll:true}); scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "400");
    let script = "field.blur(); field.style.top = '490px'; field.focus(); scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "1400");
}

#[test]
fn focus_measures_again_after_scrolling_an_inner_box() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<style>body { margin: 0; height: 2000px }
        #port { position: absolute; top: 950px; height: 100px; width: 100px; overflow: auto }
        #field { height: 20px; width: 20px }</style>
        <div id=port><div style='height:490px'></div><div id=field tabindex=0></div>
        <div style='height:500px'></div></div>";
    page.load_html(html, None);
    let script = "field.focus(); [port.scrollTop, scrollY, field.getBoundingClientRect().top].join()";
    assert_eq!(page.evaluate(script).unwrap(), "450,900,90");
}

#[test]
fn scripts_hear_of_scrolling_once_a_frame() {
    let mut page = Page::new(200.0, 200.0);
    let script = "<script>log = []; for (const kind of ['scroll', 'scrollend'])
        addEventListener(kind, e => log.push(kind + ' ' + (e.target.id || 'page')), true)</script>";
    page.load_html(&format!("{TALL}</div>{script}"), None);
    page.wait();
    for _ in 0..3 {
        wheel(&mut page, 50.0, 50.0, 10.0);
    }
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "scroll box,scrollend box");
}

/// Pages measure boxes like that whenever they are scrolled.
#[test]
fn boxes_that_show_for_a_moment_do_not_count_as_scrolling() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><body style='margin:0'><div style='height:100px'></div>
         <div id=hidden style='display:none;height:50px'></div><div style='height:2000px'></div>",
        None,
    );
    page.wait();
    let script = "log = []; high = [];
        measure = () => {
            hidden.style.display = 'block'; high.push(scrollY); hidden.style.display = 'none'; scrollY };
        addEventListener('scroll', () => { log.push('scroll'); if (log.length < 50) measure() });
        addEventListener('scrollend', () => log.push('end')); scrollTo(0, 500)";
    page.evaluate(script).unwrap();
    page.wait();
    page.wait();
    assert_eq!(page.evaluate("[log, high, scrollY].join()").unwrap(), "scroll,end,550,500");
    // Those that stay have it scroll after all.
    page.evaluate("measure(); hidden.style.display = 'block'; measure = () => 0; scrollY").unwrap();
    page.wait();
    let last = "[log.slice(2, 4), high.length, scrollY].join()";
    assert_eq!(page.evaluate(last).unwrap(), "scroll,end,2,550");
}

#[test]
fn programmatic_scroll_events_keep_target_order_and_coalesce_per_frame() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><body style='height:2000px'>
         <div id=box style='height:80px;overflow:auto'><div style='height:1500px'></div></div>",
        None,
    );
    page.wait();
    page.evaluate(
        "const log = [];
         for (const type of ['scroll', 'scrollend']) {
             window.addEventListener(type, e => {
                 const target = e.target === document ? 'page' : e.target.id;
                 log.push([type, target, e.bubbles, e.cancelable].join(':'));
             }, true);
         }
         box.scrollTop = 10; scrollTo(0, 20); box.scrollTop = 30; scrollTo(0, 40); 0",
    )
    .unwrap();
    page.wait();
    let expected = "scroll:box:false:false,scroll:page:true:false,\
                    scrollend:box:false:false,scrollend:page:true:false";
    assert_eq!(page.evaluate("log.join()").as_deref(), Ok(expected));
    // Cancel both glides before their first movement. Neither offset changes.
    page.evaluate(
        "log.length = 0;
         for (const target of [box, window]) {
             target.scrollTo({top:500, behavior:'smooth'});
             target.scrollTo({top:target === box ? 30 : 40, behavior:'instant'});
         } 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("[box.scrollTop, scrollY, log.length].join()").as_deref(), Ok("30,40,0"));
}

#[test]
fn scrollend_does_not_wait_for_an_unrelated_smooth_scroll() {
    for (instant, smooth) in [("window", "box"), ("box", "window")] {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(
            "<!doctype html><body style='height:2000px'>
             <div id=box style='height:80px;overflow:auto'><div style='height:1500px'></div></div>",
            None,
        );
        page.wait();
        let script = format!(
            "const fast = {instant}, slow = {smooth}, log = [];
             const offset = t => t === window ? scrollY : t.scrollTop;
             fast.addEventListener('scrollend', () => {{
                 log.push('fast', offset(fast), offset(slow) < 900);
                 slow.scrollTo({{top:123, behavior:'instant'}});
             }});
             slow.addEventListener('scrollend', () => log.push('slow', offset(slow)));
             slow.scrollTo({{top:900, behavior:'smooth'}});
             fast.scrollTo(0, 60); 0"
        );
        page.evaluate(&script).unwrap();
        page.wait();
        assert_eq!(page.evaluate("log.join()").as_deref(), Ok("fast,60,true,slow,123"), "{instant}");
    }
}

#[test]
fn scrollbars_show_while_scrolling_and_can_be_dragged() {
    let mut page = Page::new(200.0, 100.0);
    page.set_shows_scrollbars(true);
    page.load_html("<body style='margin:0;height:1000px'>", None);
    let white = [255; 4];
    assert_eq!(pixel(&mut page, 195, 10), white);
    wheel(&mut page, 50.0, 50.0, 1.0);
    assert_ne!(pixel(&mut page, 195, 10), white);
    let mouse = Modifiers::default();
    page.mouse_moved(195.0, 10.0, mouse);
    page.mouse_pressed(195.0, 10.0, 0, mouse);
    page.mouse_moved(120.0, 300.0, mouse);
    assert_eq!(page.scroll(), 900.0);
    page.mouse_moved(120.0, 10.0, mouse);
    assert!(page.scroll() < 20.0);
    page.mouse_released(120.0, 10.0, 0, mouse);
    page.mouse_moved(120.0, 300.0, mouse);
    assert!(page.scroll() < 20.0);
    // They go away by themselves.
    page.run_until(std::time::Duration::from_secs(10), &mut |page| pixel(page, 195, 10) == white);
    assert_eq!(pixel(&mut page, 195, 10), white);
    assert!(!page.needs_drawing());
}

#[test]
fn pages_can_hide_scrollbars_the_way_webkit_has() {
    let shows = |css: &str| {
        let mut page = Page::new(200.0, 100.0);
        page.set_shows_scrollbars(true);
        let html = format!("<style>body{{margin:0;height:1000px}} {css}</style><body class=a>");
        page.load_html(&html, None);
        wheel(&mut page, 50.0, 50.0, 1.0);
        pixel(&mut page, 195, 10) != [255; 4]
    };
    assert!(shows(""));
    for css in [
        "::-webkit-scrollbar{display:none}",
        ".a::-webkit-scrollbar{width:0}",
        "html{--w:0px} html::-webkit-scrollbar{width:var(--w);height:9px}",
    ] {
        assert!(!shows(css), "{css}");
    }
    for css in [
        // Only the one that goes across is that low.
        "::-webkit-scrollbar{height:0}",
        "::-webkit-scrollbar{display:none} .a::-webkit-scrollbar,html::-webkit-scrollbar{display:block}",
        ".b::-webkit-scrollbar{display:none}",
        "::-webkit-scrollbar-button{display:none}",
        // The standard goes first.
        "html{scrollbar-width:thin;scrollbar-color:red blue} ::-webkit-scrollbar{display:none}",
    ] {
        assert!(shows(css), "{css}");
    }
}

#[test]
fn pages_can_color_scrollbars_the_way_webkit_has() {
    let pixels = |css: &str, points: &[[usize; 2]]| -> Vec<[u8; 4]> {
        let mut page = Page::new(200.0, 100.0);
        page.set_shows_scrollbars(true);
        let html = format!("<style>body{{margin:0;height:400px}} {css}</style>");
        page.load_html(&html, None);
        wheel(&mut page, 50.0, 50.0, 1.0);
        points.iter().map(|[x, y]| pixel(&mut page, *x, *y)).collect()
    };
    let (red, blue, white) = ([255, 0, 0, 255], [0, 0, 255, 255], [255; 4]);
    let bar = "::-webkit-scrollbar{width:16px} ::-webkit-scrollbar-thumb{background:red}";
    // All of the thumb, the track below it and what is next to the bar.
    let places = [[185, 12], [198, 12], [190, 80], [182, 12]];
    assert_eq!(pixels(bar, &places), [red, red, white, white]);
    let track = format!("{bar} ::-webkit-scrollbar-track{{background:#00f}}");
    assert_eq!(pixels(&track, &places), [red, red, blue, white]);
    // A border that nobody sees makes it thinner.
    let thin = format!(
        "{bar} ::-webkit-scrollbar-thumb{{border:4px solid transparent;background-clip:content-box}}"
    );
    assert_eq!(pixels(&thin, &[[185, 12], [198, 12], [192, 12]]), [white, white, red]);
    // States that say something about the bar are valid, in lists as well.
    let listed = "::-webkit-scrollbar-thumb:horizontal,::-webkit-scrollbar{width:16px} \
                  ::-webkit-scrollbar-thumb:hover{background:lime} ::-webkit-scrollbar-thumb{background:red}";
    assert_eq!(pixels(listed, &places), [red, red, white, white]);
    // The standard goes first.
    let both = format!("{track} html{{scrollbar-color:lime white}}");
    assert_eq!(pixels(&both, &[[195, 12], [185, 12]]), [[0, 255, 0, 255], white]);
}

#[test]
fn pages_can_color_the_parts_of_gauges() {
    let (red, blue, lime) = ([255, 0, 0, 255], [0, 0, 255, 255], [0, 255, 0, 255]);
    let pixels = |css: &str, tag: &str| {
        let mut page = Page::new(200.0, 100.0);
        let html = format!(
            "<style>body{{margin:0}} {tag}{{display:block;width:100px;height:20px}} {css}</style>\
             <{tag} value=.5 min=0 low=.6 high=.8 optimum=.9></{tag}>"
        );
        page.load_html(&html, None);
        [25, 75].map(|x| pixel(&mut page, x, 10))
    };
    let parts = "::-webkit-progress-bar{background:blue} ::-webkit-progress-value{background:red}";
    assert_eq!(pixels(&format!("progress{{appearance:none}} {parts}"), "progress"), [red, blue]);
    assert_eq!(
        pixels(&format!("progress{{-webkit-appearance:none;border:0}} {parts}"), "progress"),
        [red, blue]
    );
    // They are only for those that do not look like the system's.
    assert!(!pixels(parts, "progress").contains(&red));
    let levels = "meter{appearance:none} ::-webkit-meter-bar{background:blue} \
                  ::-webkit-meter-optimum-value{background:red} ::-webkit-meter-even-less-good-value{background:lime}";
    assert_eq!(pixels(levels, "meter"), [lime, blue]);
}

#[test]
fn gestures_stay_with_what_they_started_on() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(TALL, None);
    let start = std::time::Instant::now();
    let turn = |page: &mut Page, by, after| {
        page.wheel_turned_at(50.0, 50.0, [0.0, by], Modifiers::default(), start + after)
    };
    let pause = std::time::Duration::from_millis(200);
    page.wheel_started_at(start);
    assert!(turn(&mut page, 1000.0, pause / 4));
    assert!(!turn(&mut page, 10.0, pause / 2));
    page.wheel_started_at(start + pause * 2);
    assert!(turn(&mut page, 10.0, pause * 2));
    assert_eq!(page.scroll(), 10.0);
}

#[test]
fn keys_scroll_where_the_mouse_was_pressed() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(TALL, None);
    assert!(page.scroll_by_key([0.0, 1.0], true));
    assert_eq!(page.scroll(), 175.0);
    page.scroll_to(0.0);
    page.click(50.0, 50.0);
    assert!(page.scroll_by_key([0.0, 40.0], false));
    assert_eq!((page.evaluate("box.scrollTop").unwrap().as_str(), page.scroll()), ("40", 0.0));
}

#[test]
fn focused_panel_keys_follow_block_flow_and_use_the_padded_scrollport() {
    use spook_engine::BlockKey::{End, Home, PageDown, PageUp};

    for (writing, sign) in [("vertical-lr", 1), ("vertical-rl", -1)] {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(
            &format!(
                "<style>body {{margin:0}}
                #wrap {{overflow:auto; width:200px; height:120px; scroll-padding:10px 0 30px}}
                #pane {{overflow:auto; writing-mode:{writing}; width:120px; height:60px;
                         border:4px solid; scroll-padding-block:10% 28px}}
                #tile {{width:420px; height:100px}}
                </style><div id=wrap><div id=pane tabindex=0><div id=tile></div></div>
                <div style='height:500px'></div></div>"
            ),
            None,
        );
        page.wait();
        page.evaluate("pane.focus(); pane.scrollTop = 15").unwrap();
        let position = "[pane.scrollLeft,pane.scrollTop,wrap.scrollTop].join()";
        // 120px minus 12px and 28px of padding leaves an 80px page with 10px overlap.
        for (key, x, y) in [
            (PageDown, 70, 0),
            (End, 300, 0),
            (PageUp, 230, 0),
            (Home, 0, 0),
            (End, 300, 0),
            (PageDown, 300, 70),
        ] {
            assert!(page.scroll_block_by_key(key), "{writing} {key:?}");
            assert_eq!(page.evaluate(position).unwrap(), format!("{},15,{y}", x * sign), "{writing} {key:?}");
        }
        page.evaluate("pane.style.overscrollBehaviorX = 'contain'").unwrap();
        assert!(!page.scroll_block_by_key(PageDown));
        assert_eq!(page.evaluate("wrap.scrollTop").unwrap(), "70");
    }
}

#[test]
fn page_keys_use_the_panel_around_a_focused_descendant() {
    use spook_engine::BlockKey::{End, Home, PageDown, PageUp};

    let mut page = Page::new(300.0, 250.0);
    page.load_html(
        "<style>#pane {height:120px; overflow:auto; scroll-padding:20px 0}
         #tile {height:400px}</style><div id=pane><div id=tile><button id=inside>Go</button></div></div>",
        None,
    );
    page.wait();
    page.evaluate("inside.focus()").unwrap();
    for (key, y) in [(PageDown, "70"), (End, "280"), (PageUp, "210"), (Home, "0")] {
        assert!(page.scroll_block_by_key(key));
        assert_eq!(page.evaluate("pane.scrollTop").unwrap(), y);
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "inside");
    }
}

#[test]
fn boxes_scroll_sideways_and_backwards() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>div { width: 100px; height: 50px; overflow: auto; padding: 10px } p { flex: none; margin: 0;
        width: 300px; height: 200px }</style><div id=a><p></p></div><div id=b dir=rtl><p></p></div>
        <div id=c style='display:flex;flex-direction:column-reverse'><p></p></div>",
        None,
    );
    let measured = "[a, b, c].map(e => { e.scrollTo(-999, -999); const least = [e.scrollLeft, e.scrollTop];
        e.scrollTo(999, 999); return [...least, e.scrollLeft, e.scrollTop, e.scrollWidth, e.scrollHeight] }).join('|')";
    let expected = "0,0,200,150,320,220|-200,0,0,150,320,220|0,-150,200,0,320,220";
    assert_eq!(page.evaluate(measured).unwrap(), expected);
}

#[test]
fn vertical_text_scrolls_to_the_left() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>#a { writing-mode: vertical-rl; width: 100px; height: 50px; overflow: auto }
        p { margin: 0; width: 300px; height: 80px }</style><div id=a><p></p></div>",
        None,
    );
    let measured = "a.scrollTo(-999, 999); [a.scrollLeft, a.scrollTop, a.scrollWidth, a.scrollHeight].join()";
    assert_eq!(page.evaluate(measured).unwrap(), "-200,30,300,80");
}

#[test]
fn only_what_can_be_reached_counts_for_scrolling() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>div { width: 100px; height: 100px } .box { overflow: auto }</style>
        <div class=box id=a><div style='transform: translate(300px, -300px)'></div></div>
        <div class=box id=b><div style='contain: layout; height: 0'><p style='height: 500px'></p></div></div>
        <div class=box id=c style='display: flex; padding: 10px'><div style='height: 150px; flex: none'></div></div>",
        None,
    );
    let measured = "[a, b, c].map(e => [e.scrollWidth, e.scrollHeight]).join('|')";
    assert_eq!(page.evaluate(measured).unwrap(), "100,100|100,100|120,170");
}

/// Lets a page scroll until it rests, and returns all places it was at.
fn places(page: &mut Page) -> Vec<f32> {
    let mut places = vec![page.scroll()];
    while places.len() < 1000 && page.evaluate("rests").unwrap() != "1" {
        std::thread::sleep(std::time::Duration::from_millis(1));
        page.poll();
        places.push(page.scroll());
    }
    places.dedup();
    places
}

#[test]
fn smooth_scrolling_takes_a_moment() {
    let html = "<style>html { scroll-behavior: smooth } body { margin: 0; height: 5000px }
        #a { position: absolute; top: 700px }</style><div id=a></div>
        <script>let rests = 0; addEventListener('scrollend', () => rests++)</script>";
    let load = || {
        let mut page = Page::new(200.0, 200.0);
        page.load_html(html, None);
        page.wait();
        page
    };
    for script in ["scrollTo(0, 700)", "a.scrollIntoView()", "scrollBy({ top: 700, behavior: 'smooth' })"] {
        let mut page = load();
        // It is not there at once, and never goes too far or back.
        assert_eq!(page.evaluate(&format!("{script}; scrollY")).unwrap(), "0", "{script}");
        let places = places(&mut page);
        assert_eq!((places[0], places[places.len() - 1]), (0.0, 700.0), "{script}");
        assert!(places.is_sorted(), "{places:?}");
    }
    let mut page = load();
    assert_eq!(page.evaluate("scrollTo({ top: 700, behavior: 'instant' }); scrollY").unwrap(), "700");
    // Scrolling at once ends what takes a moment.
    page.evaluate("scrollTo(0, 0); scrollTo({ top: 300, behavior: 'instant' })").unwrap();
    assert_eq!(places(&mut page), [300.0]);
    assert!(page.evaluate("scrollTo({ behavior: 'fast' })").is_err());
    let mut page = load();
    page.set_needs(Needs { less_motion: true, ..Needs::default() });
    let script = "scrollTo(0, 700); [scrollY, matchMedia('(prefers-reduced-motion)').matches].join()";
    assert_eq!(page.evaluate(script).unwrap(), "700,true");
    page.load_html("<iframe id=f srcdoc=\"<body style='height: 900px'>\"></iframe>", None);
    page.wait();
    let script = "f.contentWindow.matchMedia('(prefers-reduced-motion)').matches";
    assert_eq!(page.evaluate(script).unwrap(), "true");
}

#[test]
fn keys_scroll_smoothly() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<body style='margin: 0; height: 5000px'><script>let rests = 0;
        addEventListener('scrollend', () => rests++)</script>",
        None,
    );
    page.wait();
    page.set_keys_glide(true);
    // Each one counts, wherever the page is by then.
    assert!(page.scroll_by_key([0.0, 40.0], false) && page.scroll_by_key([0.0, 40.0], false));
    assert_eq!(page.scroll(), 0.0);
    assert_eq!(places(&mut page).last(), Some(&80.0));
}

#[test]
fn scrolling_ends_where_boxes_want_to_be() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>html { scroll-snap-type: y mandatory } body { margin: 0 }
        section { height: 150px; scroll-snap-align: start } #tall { height: 900px }</style>
        <section id=a></section><section id=b></section><section id=tall></section><section></section>
        <script>let rests = 0; addEventListener('scrollend', () => rests++)</script>",
        None,
    );
    page.wait();
    // The wheel can go anywhere, but it does not stay there.
    assert!(wheel(&mut page, 5.0, 5.0, 90.0));
    assert_eq!(page.scroll(), 90.0);
    let places = places(&mut page);
    assert_eq!((places[0], places[places.len() - 1]), (90.0, 150.0));
    // Keys always get somewhere, and tall boxes can be read.
    page.scroll_by_key([0.0, 40.0], false);
    assert_eq!(page.scroll(), 300.0);
    page.scroll_by_key([0.0, 40.0], false);
    assert_eq!(page.scroll(), 340.0);
    page.scroll_by_key([0.0, -400.0], false);
    assert_eq!(page.scroll(), 0.0);
    // Places move, and the page goes along.
    assert_eq!(page.evaluate("scrollTo(0, 140); scrollY").unwrap(), "150");
    assert_eq!(page.evaluate("a.style.height = '70px'; scrollY").unwrap(), "70");
}

fn nested_snap_page() -> Page {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>
         html, #port { scroll-snap-type:y mandatory } body { margin:0 }
         section { height:200px; scroll-snap-align:start }
         #port { height:100px; overflow:auto }
         #port div { height:100px; scroll-snap-align:start }
         </style>
         <section><div id=port><div></div><div id=b></div><div id=c></div></div></section>
         <section id=next></section><section id=last></section><script>1</script>",
        None,
    );
    page.wait();
    page
}

#[test]
fn repeated_panel_keys_coalesce_before_chaining_to_the_page() {
    use spook_engine::BlockKey::PageDown;
    let mut page = nested_snap_page();
    page.evaluate("port.tabIndex = 0; port.focus()").unwrap();
    page.wait();
    page.evaluate(
        "const log = [];
         for (const kind of ['scrollsnapchanging','scroll','scrollsnapchange','scrollend']) {
             window.addEventListener(kind, e => {
                 const owner = e.target === document ? 'page' : e.target.id;
                 log.push(owner + ':' + kind + (e.snapTargetBlock ? ':' + e.snapTargetBlock.id : ''));
             }, true);
         }",
    )
    .unwrap();
    assert!(page.scroll_block_by_key(PageDown));
    assert!(page.scroll_block_by_key(PageDown));
    page.wait();
    assert_eq!(
        page.evaluate("log.splice(0).join()").unwrap(),
        "port:scrollsnapchanging:c,port:scroll,port:scrollsnapchange:c,port:scrollend"
    );
    page.evaluate("port.style.overscrollBehaviorY = 'contain'").unwrap();
    assert!(!page.scroll_block_by_key(PageDown));
    page.wait();
    assert_eq!(page.evaluate("log.length").unwrap(), "0");
    page.evaluate("port.style.overscrollBehaviorY = 'auto'").unwrap();
    assert!(page.scroll_block_by_key(PageDown));
    page.wait();
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "page:scrollsnapchanging:next,page:scroll,page:scrollsnapchange:next,page:scrollend"
    );
    assert_eq!(
        page.evaluate("[port.scrollTop,scrollY,document.activeElement.id].join()").unwrap(),
        "200,200,port"
    );
}

#[test]
fn vertical_panel_keys_report_block_targets_and_only_page_steps_obey_snap_stop() {
    use spook_engine::BlockKey::{End, Home, PageDown, PageUp};
    for (writing, sign, glide) in [("vertical-lr", 1, false), ("vertical-rl", -1, true)] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(
            &format!(
                "<!doctype html><style>
             #wrap {{overflow:auto; height:120px}}
             #port {{width:100px; height:80px; overflow:auto; writing-mode:{writing};
                     scroll-snap-type:block mandatory; scroll-padding-block-end:20px}}
             section {{width:40px; height:80px; scroll-snap-align:start; scroll-snap-stop:always}}
             </style><div id=wrap><div id=port tabindex=0><section id=a></section><section id=b></section>
             <section id=c></section><section id=d></section><div style='width:60px;height:80px'></div></div>
             <div style='height:400px'></div></div><script>port.focus()</script>"
            ),
            None,
        );
        page.wait();
        page.set_keys_glide(glide);
        page.evaluate(
            "const log = [];
             port.onscrollsnapchanging = port.onscrollsnapchange = e =>
                 log.push(e.type, e.snapTargetBlock?.id, e.snapTargetInline === null);
             port.onscrollend = () => log.push('end');
             wrap.onscroll = () => log.push('outer'); 0",
        )
        .unwrap();
        // A 70px page step crosses a mandatory stop at 40px. End and
        // Home instead name the far edge, passing the intervening stops.
        for (key, id, x) in [(PageDown, "b", 40), (End, "d", 120), (PageUp, "c", 80), (Home, "a", 0)] {
            assert!(page.scroll_block_by_key(key), "{writing} {key:?}");
            page.wait();
            assert_eq!(
                page.evaluate("[port.scrollLeft,log.splice(0).join()].join()").unwrap(),
                format!("{},scrollsnapchanging,{id},true,scrollsnapchange,{id},true,end", sign * x),
                "{writing} {key:?}"
            );
        }
    }
}

#[test]
fn simultaneous_snap_scrolls_keep_document_and_element_queue_order() {
    let mut page = nested_snap_page();
    page.evaluate(
        "const log = [];
         for (const kind of ['scrollsnapchanging', 'scroll', 'scrollsnapchange', 'scrollend']) {
             window.addEventListener(kind, e => {
                 const name = e.target === document ? 'page' : e.target.id;
                 log.push(name + ':' + kind + (e.snapTargetBlock ? ':' + e.snapTargetBlock.id : ''));
             }, true);
         }
         port.scrollTop = 100; scrollTo(0,200); port.scrollTop = 200; 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "port:scrollsnapchanging:c,page:scrollsnapchanging:next,port:scroll,page:scroll,\
         port:scrollsnapchange:c,page:scrollsnapchange:next,port:scrollend,page:scrollend"
    );
}

#[test]
fn an_element_scrollend_can_redirect_a_pending_viewport_snap() {
    let mut page = nested_snap_page();
    page.evaluate(
        "const log = [];
         document.onscrollsnapchanging = e => log.push('aim:' + e.snapTargetBlock.id);
         document.onscrollsnapchange = e => log.push('page:' + e.snapTargetBlock.id);
         document.onscrollend = () => log.push('page-end:' + scrollY);
         port.onscrollsnapchange = e => log.push('port:' + e.snapTargetBlock.id);
         port.onscrollend = () => {
             log.push('port-end:' + port.scrollTop);
             scrollTo({top:200, behavior:'instant'});
         };
         scrollTo({top:400, behavior:'smooth'}); port.scrollTop = 100; 0",
    )
    .unwrap();
    page.wait();
    // A glide can be redirected before its first movement. If the original
    // prediction was sent, it must never appear as a settled target.
    let log = page.evaluate("log.join()").unwrap();
    assert_eq!(
        log.strip_prefix("aim:last,").unwrap_or(&log),
        "port:b,port-end:100,aim:next,page:next,page-end:200"
    );
}

#[test]
fn snap_events_report_the_smooth_destination_once_before_scrollend() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html(
        "<!doctype html><style>html { scroll-snap-type:y mandatory } body { margin:0 }
         section { height:200px; scroll-snap-align:start }</style>
         <section id=a></section><section id=b></section><section id=c></section><script>1</script>",
        None,
    );
    page.wait();
    page.evaluate(
        "const log = [];
         function record(e) {
             log.push(e.type, e.snapTargetBlock.id, e.snapTargetInline === null,
                 e instanceof SnapEvent && e.isTrusted && e.target === document && e.bubbles);
         }
         window.addEventListener('scrollsnapchanging', record);
         window.addEventListener('scrollsnapchange', record);
         window.addEventListener('scrollend', () => log.push('end', scrollY));
         scrollTo({top:400, behavior:'smooth'}); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "scrollsnapchanging,c,true,true,scrollsnapchange,c,true,true,end,400"
    );
}

#[test]
fn snap_events_coalesce_and_report_layout_changes_without_movement() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>#port { display:flex; width:100px; overflow:auto; scroll-snap-type:x mandatory }
         section { flex:none; width:100px; height:50px; scroll-snap-align:start }</style>
         <div id=port><section id=a></section><section id=b></section><section id=c></section></div>
         <script>1</script>",
        None,
    );
    page.wait();
    page.evaluate(
        "const log = [];
         port.onscrollsnapchanging = port.onscrollsnapchange = e => {
             log.push(e.type, e.snapTargetInline?.id || 'none', e.snapTargetBlock === null,
                 e.target === port && !e.bubbles && !e.cancelable);
         };
         port.onscrollend = () => log.push('end');
         port.scrollLeft = 100; port.scrollLeft = 200; 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("log.join()").unwrap(),
        "scrollsnapchanging,c,true,true,scrollsnapchange,c,true,true,end"
    );
    page.evaluate("log.length = 0; port.scrollLeft = 199; 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.length").unwrap(), "0");
    page.evaluate("port.style.scrollSnapType = 'none'; port.offsetWidth").unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("[port.scrollLeft, log.join()].join()").unwrap(),
        "200,scrollsnapchanging,none,true,true,scrollsnapchange,none,true,true"
    );
}

#[test]
fn movement_inside_one_oversized_snap_target_only_fires_scrollend() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html(
        "<!doctype html><style>#port { height:100px; overflow:auto; scroll-snap-type:y mandatory }
         section { height:600px; scroll-snap-align:start }</style>
         <div id=port><section id=story></section><section></section></div><script>1</script>",
        None,
    );
    page.wait();
    page.evaluate(
        "const log = [];
         port.onscrollsnapchange = port.onscrollsnapchanging = port.onscrollend = e => log.push(e.type);
         port.scrollTop = 150; 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("[port.scrollTop, log.join()].join()").unwrap(), "150,scrollend");
}

#[test]
fn snap_event_constructor_accepts_nullable_nodes_only() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html("<p id=part>Target</p>", None);
    let script = "const e = new SnapEvent('scrollsnapchange', {snapTargetBlock:part});
        let error;
        try { new SnapEvent('scrollsnapchanging', {snapTargetInline:{}}) }
        catch (ex) { error = ex.name }
        [e instanceof Event, e.snapTargetBlock === part, e.snapTargetInline === null,
         e.isTrusted, error].join()";
    assert_eq!(page.evaluate(script).unwrap(), "true,true,true,false,TypeError");
}

#[test]
fn scroll_snap_follows_the_section_when_the_page_gets_shorter() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html(
        "<style>html { scroll-snap-type: y mandatory } body { margin: 0 }
        section { height: 200px; scroll-snap-align: start } #lead { height: 900px }</style>
        <section id=lead></section><section></section><section id=active></section><section></section>",
        None,
    );
    assert_eq!(page.evaluate("scrollTo(0, 1100); scrollY").unwrap(), "1100");
    // The new maximum is 600, but the section we were looking at is now at 400.
    let script = "lead.style.height = '200px';
        const position = () => [scrollY, active.getBoundingClientRect().top].join(); position()";
    assert_eq!(page.evaluate(script).unwrap(), "400,0");
    let script = "document.body.insertBefore(document.createElement('section'), active); position()";
    assert_eq!(page.evaluate(script).unwrap(), "600,0");
}

#[test]
fn scroll_snap_keeps_the_visible_part_of_an_oversized_panel() {
    let mut page = Page::new(240.0, 240.0);
    page.load_html(
        "<style>body { margin: 0 } #reader { height: 200px; overflow: auto;
        scroll-snap-type: y mandatory; scroll-padding: 10% 0 }
        section { height: 100px; scroll-snap-align: start }
        #story { height: 600px; scroll-margin-top: 10px }</style>
        <div id=reader><section id=lead></section><section id=story></section>
        <section></section><section></section></div>",
        None,
    );
    let script = "reader.scrollTop = 190; reader.scrollBy(0, 40);
        const position = () => [reader.scrollTop, story.getBoundingClientRect().top].join(); position()";
    assert_eq!(page.evaluate(script).unwrap(), "230,-130");
    assert_eq!(page.evaluate("lead.style.height = '400px'; position()").unwrap(), "530,-130");
    // Keep the padded snapport inside the story, until the story fits again.
    assert_eq!(page.evaluate("story.style.height = '300px'; position()").unwrap(), "520,-120");
    assert_eq!(page.evaluate("story.style.height = '100px'; position()").unwrap(), "370,30");
}

#[test]
fn scroll_snap_ignores_a_card_that_moved_to_another_row() {
    let mut page = Page::new(240.0, 240.0);
    page.load_html(
        "<style>#port { position: relative; overflow: auto; scroll-snap-type: x mandatory }
        div { width: 100px; height: 100px }
        #port > div { position: absolute; top: 0; scroll-snap-align: start }</style>
        <div id=port><div style='left: 0'></div><div id=card style='left: 100px'></div>
        <div style='left: 220px'></div></div>",
        None,
    );
    assert_eq!(page.evaluate("port.scrollLeft = 100; port.scrollLeft").unwrap(), "100");
    let script = "card.style.top = '160px'; [port.scrollLeft, port.scrollTop].join()";
    assert_eq!(page.evaluate(script).unwrap(), "0,0");
}

#[test]
fn scroll_snap_stays_with_the_box_that_was_chosen() {
    let mut page = Page::new(300.0, 300.0);
    page.load_html(
        "<style>#port { position: relative; width: 200px; height: 200px; overflow: auto;
         scroll-snap-type: both mandatory }
         #port div { position: absolute; scroll-snap-align: start; width: 50px; height: 50px }
         #port #space { width: 2000px; height: 2000px; scroll-snap-align: none }
         #a { top: 500px } #b { left: 100px; top: 100px }</style>
         <div id=port tabindex=0><div id=space></div><div id=a tabindex=0></div>
         <div id=b tabindex=0><div id=c></div></div></div>",
        None,
    );
    let mut run = |script: &str| {
        let script = format!("{script}; port.scrollLeft + ',' + port.scrollTop");
        page.evaluate(&script).unwrap()
    };
    let place = "const put = (box, x, y) => { box.style.left = x + 'px'; box.style.top = y + 'px' }";
    // Of two boxes in one place, the inner one counts.
    assert_eq!(run(place), "100,100");
    assert_eq!(run("put(c, 0, 30)"), "100,130");
    // It stays the one if another one comes there, also if that has the focus.
    assert_eq!(run("put(c, 0, 0); port.scrollTo(0, 500); a.focus({ preventScroll: true })"), "0,500");
    assert_eq!(run("port.scrollTo(100, 100)"), "100,100");
    assert_eq!(run("put(a, 100, 100); a.offsetTop; put(b, 100, 120)"), "100,120");
    // Another focus chooses again.
    assert_eq!(run("put(a, 100, 120)"), "100,120");
    assert_eq!(run("port.focus({ preventScroll: true }); put(b, 100, 170)"), "100,120");
}

#[test]
fn scroll_snap_follows_the_better_of_two_boxes_that_go_apart() {
    let mut page = Page::new(300.0, 300.0);
    page.load_html(
        "<style>#port { position: relative; width: 200px; height: 200px; overflow: auto;
         scroll-snap-type: both mandatory }
         #port div { position: absolute; scroll-snap-align: start; width: 50px; height: 50px }
         #a { left: 150px; top: 0 } #b { left: 0; top: 150px }
         #port #space { width: 2000px; height: 2000px; scroll-snap-align: none }</style>
         <div id=port><div id=space></div><div id=a tabindex=0></div><div id=b tabindex=0></div></div>",
        None,
    );
    let mut run = |script: &str| {
        let script = format!("{script}; port.scrollLeft + ',' + port.scrollTop");
        page.evaluate(&script).unwrap()
    };
    // Only boxes that were laid out can go apart.
    assert_eq!(run(""), "0,0");
    assert_eq!(run("a.style.left = '300px'"), "300,0");
    let back = "a.style.left = ''; port.scrollTo(0, 0)";
    assert_eq!(run(&format!("{back}; b.focus({{ preventScroll: true }}); a.style.left = '300px'")), "0,150");
    // Without the box that it was at, it goes to the next one, wherever that is.
    assert_eq!(run("b.style.scrollSnapAlign = 'none'"), "300,0");
    // It can stay where it is in a large box that wants to be at another side.
    assert_eq!(run("a.style.width = a.style.height = '300px'"), "300,0");
    assert_eq!(run("a.style.scrollSnapAlign = 'end'"), "300,0");
}

#[test]
fn scroll_snap_glides_to_another_box_only() {
    let mut page = Page::new(300.0, 300.0);
    page.load_html(
        "<style>#port { width: 200px; height: 100px; overflow: auto; scroll-behavior: smooth;
         scroll-snap-type: x mandatory } #row { display: flex; width: 800px; height: 50px }
         #row div { flex: 1 }</style>
         <div id=port><div id=row><div id=a></div><div id=b></div></div></div><script>1</script>",
        None,
    );
    page.wait();
    let start = "b.style.scrollSnapAlign = 'start'; port.scrollLeft < 100";
    assert_eq!(page.evaluate(start).unwrap(), "true");
    for _ in 0..200 {
        if page.evaluate("port.scrollLeft").unwrap() == "400" {
            break;
        }
        page.wait();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(page.evaluate("port.scrollLeft").unwrap(), "400");
    // The same box takes it along at once.
    assert_eq!(page.evaluate("a.style.flex = '0 0 300px'; port.scrollLeft").unwrap(), "300");
}

fn carousel() -> Page {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<style>body { margin: 0 }
        #rows, section { width: 300px; height: 100px; overflow: auto }
        #rows { scroll-snap-type: y mandatory }
        section { scroll-snap-align: start }
        #cards { display: flex; scroll-snap-type: x mandatory; scroll-padding: 0 10% }
        #cards > div { flex: none; width: 100px; height: 100px;
        scroll-snap-align: start; scroll-margin-left: 10px }
        #second { scroll-snap-stop: always }</style>
        <div id=rows><section></section><section id=cards>
        <div></div><div id=second tabindex=0></div><div id=third></div>
        <div id=fourth tabindex=0></div><div></div><div></div></section><section></section></div>",
        Some(Url::parse("https://example.test/").unwrap()),
    );
    page
}

#[test]
fn scroll_snap_reveals_the_named_card_in_the_nearest_scroller() {
    let mut page = carousel();
    // Nearest-edge scrolling alone would only scroll 30px and snap to a neighbor.
    let script = "third.scrollIntoView();
        [cards.scrollLeft, third.getBoundingClientRect().left, rows.scrollTop, scrollY].join()";
    assert_eq!(page.evaluate(script).unwrap(), "160,40,100,0");
    // The second card can already be seen in full.
    let script = "cards.scrollLeft = 0; second.scrollIntoView(); cards.scrollLeft";
    assert_eq!(page.evaluate(script).unwrap(), "60");
    // Only a directed scroll has to stop at the intervening card.
    let script = "cards.scrollLeft = 0; cards.scrollBy(270, 0); cards.scrollLeft";
    assert_eq!(page.evaluate(script).unwrap(), "60");
    assert_eq!(page.evaluate("cards.scrollTo(270, 0); cards.scrollLeft").unwrap(), "260");
    let script = "cards.scrollLeft = 0; location.hash = 'fourth'; [cards.scrollLeft, rows.scrollTop].join()";
    assert_eq!(page.evaluate(script).unwrap(), "260,100");
}

#[test]
fn a_conditional_reveal_and_an_explicit_alignment_treat_a_padded_row_differently() {
    let mut page = carousel();
    let script = "third.scrollIntoViewIfNeeded(false);
        const before = [cards.scrollLeft, rows.scrollTop];
        third.scrollIntoView({block:'start', inline:'nearest'});
        [...before, cards.scrollLeft, rows.scrollTop].join()";
    assert_eq!(page.evaluate(script).unwrap(), "0,100,160,100");
}

#[test]
fn scroll_snap_conditional_reveals_leave_visible_cards_in_place() {
    let mut page = carousel();
    for action in ["focus()", "scrollIntoViewIfNeeded()", "scrollIntoViewIfNeeded(false)"] {
        let visible = format!("cards.scrollLeft = 0; second.{action}; cards.scrollLeft");
        assert_eq!(page.evaluate(&visible).unwrap(), "0", "{action}");
        let hidden = format!("fourth.{action}; cards.scrollLeft");
        assert_eq!(page.evaluate(&hidden).unwrap(), "260", "{action}");
    }
}

#[test]
fn a_small_focus_correction_keeps_the_nearest_snap_on_either_axis() {
    for (axis, flow, offset, size) in
        [("x", "row", "scrollLeft", "width"), ("y", "column", "scrollTop", "height")]
    {
        for action in ["focus()", "scrollIntoViewIfNeeded()", "scrollIntoViewIfNeeded(false)"] {
            let mut page = Page::new(400.0, 240.0);
            page.load_html(
                &format!(
                    "<!doctype html><style>#cards {{display:flex;flex-direction:{flow};overflow:auto;
                     width:100px;height:100px;scroll-snap-type:{axis} mandatory}}
                     #cards div {{flex:0 0 32px;scroll-snap-align:start;margin:0 8px 8px 0}}</style>
                     <div id=cards><div></div><div></div><div id=part tabindex=0></div>
                     <div></div><div></div><div></div></div>"
                ),
                None,
            );
            // The third card extends 12px beyond the scrollport. The first
            // snap position is still the closest one after the resize.
            let script = format!(
                "part.{action}; let before=cards.{offset}; cards.style.{size}='101px';
                 let after=cards.{offset}; part.scrollIntoView({{inline:'start',block:'start'}});
                 [before,after,cards.{offset}].join()"
            );
            assert_eq!(page.evaluate(&script).unwrap(), "0,0,80", "{axis} {action}");
        }
    }
}

#[test]
fn scroll_snap_reveals_an_edited_field_after_scrolling_away() {
    for field in ["<input id=field>", "<textarea id=field></textarea>"] {
        let mut page = Page::new(400.0, 200.0);
        let html = "<style>#cards { display: flex; width: 300px; overflow: auto;
            scroll-snap-type: x mandatory }
            #cards > * { flex: none; width: 100px; min-width: 0; height: 50px; box-sizing: border-box;
            scroll-snap-align: start }</style><div id=cards><div></div><div></div><div></div>";
        page.load_html(&format!("{html}{field}<div></div><div></div></div>"), None);
        let script = "field.focus(); cards.scrollLeft = 0; cards.scrollLeft";
        assert_eq!(page.evaluate(script).unwrap(), "0", "{field}");
        page.key_pressed(&Key { key: "a".into(), ..Key::default() });
        assert_eq!(page.evaluate("[field.value, cards.scrollLeft].join()").unwrap(), "a,300", "{field}");
    }
}

#[test]
fn what_is_seen_stays_in_its_place() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } p { margin: 0; height: 100px } #box { height: 100px; overflow: auto }</style>
        <p id=a></p><div><p></p><p id=b></p></div><div id=box><p id=c></p><p></p><p></p></div>
        <p style='height: 900px'></p>",
        None,
    );
    // The page and a box in it, each for itself.
    let script = "scrollTo(0, 150); box.scrollTop = 120; a.style.height = '170px'; c.style.height = '110px';
        const places = () => [scrollY, box.scrollTop].join(); places()";
    assert_eq!(page.evaluate(script).unwrap(), "220,130");
    // What is further down does not matter, and at the top nothing moves.
    assert_eq!(page.evaluate("b.style.height = '500px'; places()").unwrap(), "220,130");
    assert_eq!(page.evaluate("scrollTo(0, 0); a.style.height = '300px'; places()").unwrap(), "0,130");
    // Paper has other places, but nobody scrolls there.
    page.evaluate("scrollTo(0, 350)").unwrap();
    page.print([300.0, 300.0]);
    assert_eq!(page.evaluate("places()").unwrap(), "350,130");
    // Pages can do without.
    let script = "scrollTo(0, 350); document.body.style.overflowAnchor = 'none';
        places(); a.style.height = '10px'; places()";
    assert_eq!(page.evaluate(script).unwrap(), "350,130");
    assert_eq!(page.evaluate("CSS.supports('overflow-anchor', 'none')").unwrap(), "true");
}

#[test]
fn what_is_read_stays_while_the_window_is_dragged() {
    // Boxes as high as the window, and a rule for narrow ones.
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } p { margin: 0; height: 100px } #all { min-height: 100vh }
        header { height: 50vh } nav { height: 40px }
        @media (max-width: 150px) { nav { position: fixed; top: 0 } #all { padding-top: 10px } }</style>
        <div id=all><header></header><nav></nav><p></p><p></p><p></p><p></p><p></p><p></p><p></p></div>",
        None,
    );
    page.evaluate("scrollTo(0, 340)").unwrap();
    for (width, height, expected) in [(200.0, 300.0, "390"), (100.0, 300.0, "360"), (200.0, 200.0, "340")] {
        page.resize(width, height);
        assert_eq!(page.evaluate("scrollY").unwrap(), expected, "{width} {height}");
    }
    // Rows of four cards, then three, and four again. The first card that is
    // seen is in the middle of its row meanwhile.
    page.load_html(
        &format!(
            "<style>body {{ margin: 0 }} b {{ float: left; width: 50px; height: 50px }}</style>{}",
            "<b></b>".repeat(80)
        ),
        None,
    );
    page.evaluate("scrollTo(0, 500)").unwrap();
    for (width, expected) in [(150.0, "650"), (200.0, "500"), (150.0, "650"), (200.0, "500")] {
        page.resize(width, 200.0);
        assert_eq!(page.evaluate("scrollY").unwrap(), expected, "{width}");
    }
    // One long text, of which 20 letters fit in a line, then 15, 13 and 20.
    page.load_html(
        &format!(
            "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}
            body {{ margin: 0; font: 10px/1 square; word-break: break-all }}</style>{}",
            square_font(),
            "a".repeat(2000)
        ),
        None,
    );
    page.wait();
    page.evaluate("scrollTo(0, 500)").unwrap();
    for (width, expected) in [(150.0, "660"), (130.0, "760"), (200.0, "500")] {
        page.resize(width, 200.0);
        assert_eq!(page.evaluate("scrollY").unwrap(), expected, "{width}");
    }
}

#[test]
fn a_parser_inserted_cached_image_keeps_both_decodes_across_a_same_source_write() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         document.open();
         document.write(`<img id=photo src='/cached.svg'>`);
         document.close();
         const photo = document.getElementById('photo');
         log.push(photo.complete, photo.naturalWidth);
         photo.onload = () => log.push('load');
         const record = name => photo.decode().then(() => log.push(name), e => log.push(e.name));
         record('before');
         photo.src = '/cached.svg';
         record('after');
         Promise.resolve().then(() => log.push('microtask')); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "true,25,microtask,load,before,after");
}

#[test]
fn cached_script_image_decodes_do_not_revive_after_a_same_task_round_trip() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [], photo = new Image();
         photo.onload = () => log.push('load:' + photo.naturalWidth);
         photo.src = '/cached.svg';
         document.body.append(photo);
         const record = name => photo.decode().then(() => log.push(name), e => log.push(e.name));
         record('stale');
         photo.src = '/small.svg';
         photo.src = '/cached.svg';
         record('current');
         photo.src = photo.src;
         Promise.resolve().then(() => log.push('microtask')); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "microtask,load:25,EncodingError,current");
}

#[test]
fn an_earlier_cached_load_can_supersede_another_images_decode() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         first.onload = () => {
             log.push('first'); second.src = '/small.svg';
             second.decode().then(() => log.push('current'));
         };
         second.onload = () => log.push('second:' + second.naturalWidth);
         first.src = '/cached.svg'; second.src = '/cached.svg';
         second.decode().then(() => log.push('stale'), e => log.push(e.name)); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "first,EncodingError,second:20,current");
}

#[test]
fn decoding_without_a_source_rejects_from_a_microtask() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         new Image().decode().catch(e => log.push(e.name));
         Promise.resolve().then(() => log.push('marker')); 0",
    )
    .unwrap();
    assert_eq!(page.evaluate("log.join()").unwrap(), "marker,EncodingError");
}

#[test]
fn an_image_handler_can_cancel_another_completion_in_the_same_batch() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         first.onload = () => { log.push('first'); second.src = '/next.svg' };
         second.onload = () => log.push('second:' + second.naturalWidth);
         first.src = '/cached.svg'; second.src = '/cached.svg'; 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "first,second:40");
}

#[test]
fn replacing_an_empty_source_cancels_its_queued_error() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         first.onload = first.onerror = e => log.push(e.type);
         first.src = '';
         Promise.resolve().then(() => first.src = '/next.svg'); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "load");
}

#[test]
fn decoding_a_superseded_request_rejects_even_if_the_url_returns() {
    let mut page = replacement_images();
    page.evaluate(
        "const log = [];
         first.src = '/next.svg';
         first.decode().then(() => log.push('stale'), e => log.push(e.name));
         Promise.resolve().then(() => {
             first.src = '/cached.svg'; first.src = '/next.svg';
             first.decode().then(() => log.push('current'));
         }); 0",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "EncodingError,current");
}

#[test]
fn a_broken_or_removed_image_cannot_lend_dimensions_to_a_later_request() {
    for broken in [false, true] {
        let mut page = replacement_images();
        let state = "[first.complete,first.naturalWidth,first.naturalHeight,first.offsetHeight].join()";
        assert_eq!(page.evaluate(state).unwrap(), "true,20,10,10");
        page.evaluate("const log = []; first.onload = first.onerror = e => log.push(e.type)").unwrap();
        let replace = if broken {
            page.evaluate("first.src = '/broken.svg'").unwrap();
            page.wait();
            let failed = "[log,first.complete,first.naturalWidth,first.naturalHeight].join()";
            assert_eq!(page.evaluate(failed).unwrap(), "error,true,0,0");
            "first.src = '/next.svg'"
        } else {
            // No intervening layout should be needed to discard the old size.
            "first.removeAttribute('src'); first.src = '/next.svg'"
        };
        assert_eq!(page.evaluate(&format!("{replace}; {state}")).unwrap(), "false,0,0,0");
        page.wait();
        assert_eq!(page.evaluate(state).unwrap(), "true,40,30,30");
        assert_eq!(page.evaluate("log.join()").unwrap(), if broken { "error,load" } else { "load" });
    }
}

#[test]
fn replacing_a_local_image_with_a_foreign_image_still_taints_the_canvas() {
    let mut page = replacement_images();
    let foreign = serve(&[("/", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='25'/>")]);
    page.evaluate(&format!("first.src = '{foreign}'")).unwrap();
    page.wait();
    let script = "const ctx = document.createElement('canvas').getContext('2d');
        ctx.drawImage(first,0,0);
        try { ctx.getImageData(0,0,1,1); 'readable' } catch (e) { [first.naturalWidth,e.name].join() }";
    assert_eq!(page.evaluate(script).unwrap(), "50,SecurityError");
}

#[test]
fn a_foreign_pattern_taints_the_canvas_as_soon_as_it_is_its_style() {
    let mut page = replacement_images();
    let foreign = serve(&[("/", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='25'/>")]);
    page.evaluate(&format!("first.src = '{foreign}'")).unwrap();
    page.wait();
    let script = "['fillStyle', 'strokeStyle', 'none'].map(name => {
            const ctx = document.createElement('canvas').getContext('2d');
            const pattern = ctx.createPattern(first, 'repeat');
            if (name in ctx) { ctx[name] = pattern; ctx[name] = 'red' }
            try { ctx.getImageData(0,0,1,1); return 'readable' } catch (e) { return e.name }
        }).join()";
    assert_eq!(page.evaluate(script).unwrap(), "SecurityError,SecurityError,readable");
}

#[test]
fn filters_do_not_show_where_pixels_of_a_foreign_picture_are() {
    let mut page = replacement_images();
    let picture =
        "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'><rect width='50' height='50'/></svg>";
    let foreign = serve(Box::leak(Box::new([("/", SVG, picture)])));
    page.evaluate(&format!("first.src = '{foreign}'")).unwrap();
    page.wait();
    // Scripts cannot read these canvases, so they are looked at.
    let script = "var picture = first; document.body.innerHTML = `<style>body { margin: 0 } canvas { display: block }</style>
        <svg width=0 height=0 style='position:absolute'>
        <filter id=own><feDisplacementMap in=SourceGraphic in2=SourceAlpha scale=100 /></filter>
        <filter id=paint><feDisplacementMap in=SourceGraphic in2=FillPaint scale=100 /></filter></svg>`;
        for (const [filter, taint] of [['own', 'draw'], ['paint', 'style'], ['own', 'none']]) {
            const canvas = document.body.appendChild(document.createElement('canvas'));
            canvas.width = canvas.height = 50;
            const ctx = canvas.getContext('2d');
            if (taint == 'draw') ctx.drawImage(picture, 0, 0);
            ctx.fillStyle = taint == 'style' ? ctx.createPattern(picture, 'repeat') : 'lime';
            ctx.clearRect(0, 0, 50, 50);
            ctx.strokeStyle = 'lime'; ctx.lineWidth = 50; ctx.filter = `url(#${filter})`;
            ctx.strokeRect(0, 0, 50, 50);
        } 0";
    page.evaluate(script).unwrap();
    page.wait();
    let mut pixels = vec![0; 240 * 160 * 4];
    assert!(page.render(&mut pixels, 240, 160, 1.0));
    let colors = [25, 75, 125].map(|y: usize| pixels[(y * 240 + 40) * 4..][..3].to_vec());
    assert_eq!(colors, [[0, 255, 0], [0, 255, 0], [255; 3]]);
}

fn replacement_images() -> Page {
    let url = serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style>img {display:block}</style>
             <img id=first src='/small.svg'><img id=second src='/small.svg'><img src='/cached.svg'>",
        ),
        ("/small.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'/>"),
        ("/cached.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='25' height='15'/>"),
        ("/next.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='30'/>"),
        ("/broken.svg", SVG, "not an image"),
    ]);
    let mut page = Page::new(240.0, 160.0);
    page.navigate(url);
    page.wait();
    page
}

#[test]
fn nested_history_retry_preserves_the_photo_on_the_restored_axis() {
    let mut page = pending_photo_restore();
    // The wider replacement makes the saved x reachable. Its extra height
    // also moves the photo down 80px, which anchoring compensates for.
    assert_eq!(page.evaluate("late.src = '/wide.svg'; position()").unwrap(), "10,0,350,-40,0");
    page.wait();
    assert_eq!(page.evaluate("position()").unwrap(), "90,120,430,-40,0");
}

#[test]
fn pending_photo_restore_yields_to_manual_mode_and_wheel_input() {
    for manual in [true, false] {
        let mut page = pending_photo_restore();
        if manual {
            page.evaluate("history.scrollRestoration = 'manual'").unwrap();
        } else {
            assert!(wheel(&mut page, 50.0, 50.0, 30.0));
        }
        page.evaluate("late.src = '/wide.svg'").unwrap();
        page.wait();
        // Neither case should restart horizontal restoration. Normal image
        // anchoring still preserves the reader's chosen vertical position.
        let expected = if manual { "90,0,430,-40,0" } else { "90,0,460,-70,0" };
        assert_eq!(page.evaluate("position()").unwrap(), expected, "manual={manual}");
    }
}

fn pending_photo_restore() -> Page {
    let url = serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style>body {margin:0} img {display:block}
             #feed {width:200px;height:100px;overflow:auto}</style>
             <div id=feed><div style='height:300px'></div><img id=late src='/small.svg'>
             <img id=photo src='/small.svg' width=180 height=240>
             <div id=tail style='width:500px;height:800px'></div></div>",
        ),
        ("/small.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'/>"),
        ("/wide.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='500' height='90'/>"),
    ]);
    let mut page = Page::new(240.0, 160.0);
    page.navigate(url);
    page.wait();
    let setup = "const position = () => [late.offsetHeight,feed.scrollLeft,feed.scrollTop,
                     photo.getBoundingClientRect().top,scrollY].join();
                 feed.scrollLeft = 120; feed.scrollTop = 350; position()";
    assert_eq!(page.evaluate(setup).unwrap(), "10,120,350,-40,0");
    page.evaluate("history.pushState(1,'','/detail'); tail.style.width = 'auto'; feed.scrollTo(0,0)")
        .unwrap();
    page.go_back();
    page.poll();
    assert_eq!(page.evaluate("position()").unwrap(), "10,0,350,-40,0");
    page
}

#[test]
fn late_image_growth_keeps_the_visible_photo_in_place() {
    let url = serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style>body { margin:0 } img { display:block }</style>
             <div style='height:300px'></div><img id=late src='/small.svg'>
             <img id=photo src='/small.svg' width=160 height=240><div style='height:800px'></div>",
        ),
        ("/small.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'/>"),
        ("/large.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='90'/>"),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    let setup = "history.scrollRestoration = 'manual'; scrollTo(0,350);
        const position = () => [late.offsetHeight, scrollY, photo.getBoundingClientRect().top].join();
        position()";
    assert_eq!(page.evaluate(setup).unwrap(), "10,350,-40");
    page.evaluate("late.src = '/large.svg'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("position()").unwrap(), "90,430,-40");

    // An explicit move after the resize wins, including on a manual traversal.
    page.evaluate("history.pushState(null, '', '#next'); scrollTo(0,500); 0").unwrap();
    page.wait();
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate("position()").unwrap(), "90,500,-110");
}

#[test]
fn late_image_growth_skips_excluded_photos_inside_contents_wrappers() {
    for rule in ["position:sticky;top:0", "position:fixed", "overflow-anchor:none"] {
        let mut page = wrapped_image_feed(rule);
        // The first five visible pixels belong to an excluded image. Keep
        // the next photo at y=5 as the first image grows by 80px.
        assert_eq!(page.evaluate("late.src = '/large.svg'; position()").unwrap(), "10,205,5,0", "{rule}");
        page.wait();
        assert_eq!(page.evaluate("position()").unwrap(), "90,285,5,0", "{rule}");
    }
}

#[test]
fn ordinary_contents_wrappers_preserve_the_first_visible_image_anchor() {
    let mut page = wrapped_image_feed("position:relative");
    // The first image is eligible. Its top stays put while the next photo moves.
    assert_eq!(page.evaluate("late.src = '/large.svg'; position()").unwrap(), "10,205,5,0");
    page.wait();
    assert_eq!(page.evaluate("position()").unwrap(), "90,205,85,0");
}

fn wrapped_image_feed(rule: &str) -> Page {
    let url = serve(&[
        (
            "/",
            HTML,
            "<!doctype html><style>body {margin:0} #feed {height:100px;overflow:auto}
             section,article {display:contents} img {display:block}</style>
             <div id=feed><div style='height:200px'></div>
             <section id=wrapper><article><img id=late src='/small.svg'></article></section>
             <article><img id=photo src='/small.svg' width=160 height=180></article>
             <div style='height:500px'></div></div>",
        ),
        ("/small.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'/>"),
        ("/large.svg", SVG, "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='90'/>"),
    ]);
    let mut page = Page::new(240.0, 160.0);
    page.navigate(url);
    page.wait();
    let setup = format!(
        "wrapper.style.cssText = '{rule}'; feed.scrollTop = 205;
         const position = () => [late.offsetHeight,feed.scrollTop,photo.getBoundingClientRect().top,scrollY].join();
         position()"
    );
    assert_eq!(page.evaluate(&setup).unwrap(), "10,205,5,0", "{rule}");
    page
}

#[test]
fn expanding_a_list_above_a_photo_respects_scroll_boundaries_and_opt_out() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html(
        "<!doctype html><style>body { margin:0 } #port { height:100px; overflow:auto }
         #photo { display:block; width:100px; height:180px }</style>
         <div id=port><div id=lead style='height:200px'></div>
         <img id=photo src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'/>\">
         <div style='height:800px'></div></div>",
        None,
    );
    page.wait();
    let script = "port.scrollTop = 225;
        const position = () => [port.scrollTop, photo.getBoundingClientRect().top, scrollY].join();
        lead.style.height = '260px'; position()";
    assert_eq!(page.evaluate(script).unwrap(), "285,-25,0");
    let explicit = "lead.style.height = '300px'; port.scrollTop = 320; position()";
    assert_eq!(page.evaluate(explicit).unwrap(), "320,-20,0");
    let disabled = "port.style.overflowAnchor = 'none'; position();
        lead.style.height = '340px'; position()";
    assert_eq!(page.evaluate(disabled).unwrap(), "320,20,0");
    let start = "port.style.overflowAnchor = 'auto'; port.scrollTop = 0;
        lead.style.height = '400px'; position()";
    assert_eq!(page.evaluate(start).unwrap(), "0,400,0");
    // Snap alignment still follows the photo even with anchoring disabled.
    let snap = "port.style.overflowAnchor = 'none'; port.style.scrollSnapType = 'y mandatory';
        photo.style.height = '80px'; photo.style.scrollSnapAlign = 'start';
        port.scrollTop = 400; position(); lead.style.height = '460px'; position()";
    assert_eq!(page.evaluate(snap).unwrap(), "460,0,0");
}

#[test]
fn visible_sticky_header_does_not_restart_panel_scrolling() {
    let mut page = Page::new(320.0, 240.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         #panel {height:100px; overflow:auto}
         #bar {position:sticky; top:0; height:20px}
         </style><div id=panel><div id=bar></div><div style='height:500px'></div></div>",
        None,
    );
    page.evaluate("panel.scrollTop = 240").unwrap();
    page.wait();
    page.evaluate(
        "const log = [];
         panel.onscroll = panel.onscrollend = e => log.push(e.type);
         bar.scrollIntoView({block:'nearest'});
         bar.scrollIntoView();
         bar.scrollIntoView({block:'nearest',behavior:'smooth'})",
    )
    .unwrap();
    page.wait();
    let state = "[panel.scrollTop,bar.getBoundingClientRect().top,log.length].join()";
    assert_eq!(page.evaluate(state).unwrap(), "240,0,0");
}

#[test]
fn repeated_start_alignment_does_not_scroll_behind_an_inset_sticky_heading() {
    let mut page = Page::new(320.0, 240.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         #panel {height:100px; overflow:auto}
         #bar {position:sticky; top:10px; height:20px}
         </style><div id=panel><div id=bar><div id=label style='height:20px'></div></div>
         <div style='height:500px'></div></div>",
        None,
    );
    let script = "panel.scrollTop = 200;
                  bar.scrollIntoView(); label.scrollIntoView(); bar.scrollIntoView();
                  [panel.scrollTop,label.getBoundingClientRect().top].join()";
    assert_eq!(page.evaluate(script).unwrap(), "200,10");
}

#[test]
fn sticky_reveal_moves_only_the_outer_panel_that_clips_it() {
    let mut page = Page::new(320.0, 240.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         #wrap {height:120px; overflow:auto}
         #panel {height:100px; overflow:auto}
         #bar {position:sticky; top:0; height:20px}
         </style><div id=wrap><div style='height:180px'></div><div id=panel>
         <div id=bar><div id=label style='height:20px'></div></div>
         <div style='height:500px'></div></div></div>",
        None,
    );
    for target in ["bar", "label"] {
        let script = format!(
            "wrap.scrollTop = 0; panel.scrollTop = 240;
             {target}.scrollIntoView({{block:'nearest'}});
             {target}.scrollIntoView({{block:'nearest'}});
             [panel.scrollTop,wrap.scrollTop,bar.getBoundingClientRect().top,scrollY].join()"
        );
        assert_eq!(page.evaluate(&script).unwrap(), "240,80,100,0", "{target}");
    }
}

#[test]
fn sticky_reveal_checks_scroll_margin_against_the_padded_port() {
    for behavior in ["instant", "smooth"] {
        let mut page = Page::new(320.0, 240.0);
        page.load_html(
            "<!doctype html><style>body {margin:0}
             #wrap {height:120px; overflow:auto}
             #panel {height:100px; overflow:auto; scroll-padding-top:8px}
             #bar {position:sticky; top:12px; height:20px; scroll-margin-top:4px}
             </style><div id=wrap><div style='height:180px'></div><div id=panel>
             <div style='height:50px'></div><div id=bar></div><div style='height:500px'></div></div></div>",
            None,
        );
        let visible = "panel.scrollTop = 240; bar.scrollIntoView({block:'nearest'});
                       [panel.scrollTop,wrap.scrollTop].join()";
        assert_eq!(page.evaluate(visible).unwrap(), "240,92");
        // The extra padding requires releasing the header from its sticky
        // inset. Only the last 12px of the inner scroll move the header.
        page.evaluate(&format!(
            "panel.style.scrollPaddingTop = '20px';
             bar.scrollIntoView({{block:'nearest',behavior:'{behavior}'}})"
        ))
        .unwrap();
        page.wait();
        let position = "[panel.scrollTop,wrap.scrollTop,bar.getBoundingClientRect().top].join()";
        assert_eq!(page.evaluate(position).unwrap(), "26,104,100", "{behavior}");
    }
}

#[test]
fn text_that_is_seen_stays_where_it_is() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0; height: 4000px; width: 200px; font-size: 100px; line-height: 100px }
         i { display: inline-block }</style><p style='margin:0'>abc <b>def</b> ghi</p><span id=s><i>a</i><br><br><i>b</i></span>",
        None,
    );
    let script =
        "p = document.querySelector('p'); scrollTo(0, 150); p.firstChild.data = 'abcd efg '; scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "250");
    // What was in the box is gone, but the box is not.
    let script = "p.before(document.createElement('hr')); p.textContent = 'x'; scrollY > 250";
    assert_eq!(page.evaluate(script).unwrap(), "true");
    let script = "p.previousSibling.remove(); p.remove(); scrollTo(0, 150); s.firstChild.style.lineHeight = '150px'; scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "200");
}

#[test]
fn boxes_that_leave_the_flow_do_not_scroll_the_page() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } main { height: 4000px; overflow: hidden }
         #a { height: 50px; width: 9px } #c { height: 400px }</style>
         <main><div id=a></div><div id=b></div><div id=c></div></main>",
        None,
    );
    let script = "const run = (from, to) => {
            a.style.position = from; b.style.height = 0; scrollTo(0, 200); scrollY;
            a.style.position = to; b.style.height = '25px'; return scrollY;
        };
        [run('static', 'fixed'), run('fixed', 'static'), run('static', 'relative'), run('fixed', 'absolute')].join()";
    assert_eq!(page.evaluate(script).unwrap(), "200,200,225,225");
}

#[test]
fn feed_anchoring_skips_excluded_ancestors_without_boxes() {
    for (rule, expected) in [
        ("position:sticky;top:0", "260,40"),
        ("position:fixed;top:0", "260,40"),
        ("overflow-anchor:none", "260,40"),
        ("position:relative", "200,100"),
    ] {
        let mut page = Page::new(240.0, 200.0);
        page.load_html(
            &format!(
                "<!doctype html><style>body {{margin:0}}
                 #feed {{height:160px;overflow:auto}}
                 section,article {{display:contents}} section {{{rule}}}
                 #ad {{height:20px;overflow-anchor:none}}
                 </style><div id=feed><div style='height:200px'></div>
                 <section><article><div style='height:20px'></div></article></section>
                 <div id=ad></div><div id=story style='height:30px'></div>
                 <div style='height:500px'></div></div>"
            ),
            None,
        );
        let setup = "feed.scrollTop = 200;
            const state = () => [feed.scrollTop,story.getBoundingClientRect().top].join(); state()";
        assert_eq!(page.evaluate(setup).unwrap(), "200,40", "{rule}");
        assert_eq!(page.evaluate("ad.style.height = '80px'; state()").unwrap(), expected, "{rule}");
    }
}

#[test]
fn inline_elements_keep_the_page_from_staying_with_what_is_in_them() {
    let mut page = Page::new(800.0, 600.0);
    page.load_html(
        "<!doctype html><style>#a { margin-bottom: 50px } #b { overflow-anchor: none }
         #c { margin-bottom: 300vh }</style>
         <span>out of view</span><div id=a></div>
         <span id=b>excluded subtree <span>[nested inline]</span></span>
         <div id=c></div>",
        None,
    );
    let script = "scrollTo(0, 50); a.style = 'margin-bottom: 100px'; scrollY";
    assert_eq!(page.evaluate(script).unwrap(), "50");
}

#[test]
fn boxes_without_a_height_are_nothing_to_stay_with() {
    for (rule, expected) in [("overflow-anchor: none", "50"), ("color: red", "100")] {
        let mut page = Page::new(400.0, 300.0);
        page.load_html(
            &format!(
                "<!doctype html><style>body {{ margin: 0 }} #a {{ margin-bottom: 100px }} #b {{ {rule} }}
                 #c {{ margin-bottom: 2000px }}</style>
                 <span>out of view</span><div id=a></div><span id=b>text <i>more</i></span><div id=c></div>"
            ),
            None,
        );
        let script = "scrollTo(0, 50); scrollY; a.style.marginBottom = '150px'; scrollY";
        assert_eq!(page.evaluate(script).unwrap(), expected, "{rule}");
    }
}

#[test]
fn revealing_a_sticky_box_on_one_axis_preserves_the_other() {
    let mut page = Page::new(320.0, 240.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         #panel {width:100px; height:100px; overflow:auto}
         #bar {position:sticky; top:0; margin-left:160px; width:20px; height:20px}
         </style><div id=panel><div style='width:300px;height:500px'><div id=bar></div></div></div>",
        None,
    );
    let script = "panel.scrollTop = 200; bar.scrollIntoView({inline:'nearest',block:'nearest'});
                  [panel.scrollLeft,panel.scrollTop].join()";
    assert_eq!(page.evaluate(script).unwrap(), "80,200");
}

#[test]
fn an_excluded_wrapper_does_not_disable_its_nested_feed_anchor() {
    let mut page = Page::new(240.0, 200.0);
    page.load_html(
        "<!doctype html><style>body {margin:0}
         section {display:contents;overflow-anchor:none}
         #feed {height:120px;overflow:auto}
         </style><section><div id=feed><div id=lead style='height:200px'></div>
         <div id=story style='height:40px'></div><div style='height:500px'></div></div></section>",
        None,
    );
    let script = "feed.scrollTop = 210; lead.style.height = '250px';
        [feed.scrollTop,story.getBoundingClientRect().top,scrollY].join()";
    assert_eq!(page.evaluate(script).unwrap(), "260,-10,0");
}

#[test]
fn sticky_boxes_scroll_to_where_they_belong() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0 } h1 { position: sticky; top: 0; bottom: 0; height: 20px; margin: 0 }
        section { height: 300px }</style><h1></h1><section></section><h1 id=a></h1><section></section>",
        None,
    );
    assert_eq!(page.evaluate("a.scrollIntoView(); scrollY").unwrap(), "320");
}

#[test]
fn typing_reveals_a_sticky_input_at_its_normal_position() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<div id=port style='height:100px;overflow:auto;scroll-padding:20px'>
         <input id=field style='position:sticky;top:0'><div style='height:500px'></div></div>",
        None,
    );
    let script = "field.focus(); port.scrollTop = 300;
        field.addEventListener('beforeinput', e => e.preventDefault(), {once:true});
        port.scrollTop";
    assert_eq!(page.evaluate(script).unwrap(), "300");
    let key = Key { key: "A".into(), ..Key::default() };
    page.key_pressed(&key);
    assert_eq!(page.evaluate("[field.value, port.scrollTop].join()").unwrap(), ",300");
    page.key_pressed(&key);
    assert_eq!(page.evaluate("[field.value, port.scrollTop].join()").unwrap(), "A,0");
}

#[test]
fn typing_reveals_a_textarea_only_while_it_keeps_focus() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<div id=port style='height:100px;overflow:auto'>
         <textarea id=field style='display:block'></textarea><div style='height:500px'></div></div>
         <button id=other>Next</button>",
        None,
    );
    let script = "field.focus(); port.scrollTop = 300; port.scrollTop";
    assert_eq!(page.evaluate(script).unwrap(), "300");
    let key = Key { key: "a".into(), ..Key::default() };
    page.key_pressed(&key);
    assert_eq!(page.evaluate("[field.value, port.scrollTop].join()").unwrap(), "a,0");
    page.evaluate("port.scrollTop = 300; field.oninput = () => other.focus()").unwrap();
    page.key_pressed(&key);
    assert_eq!(page.evaluate("[field.value, port.scrollTop].join()").unwrap(), "aa,300");
}

#[test]
fn elements_come_into_view_if_needed() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>body { margin: 0; height: 5000px } p { position: absolute; margin: 0; height: 20px }</style>
        <p id=a style='top: 1000px'></p><p id=b style='top: 1095px'></p>",
        None,
    );
    let script = "const log = []; for (const [node, center] of [[a], [a], [b], [a, false], [b, false]]) {
        node.scrollIntoViewIfNeeded(center); log.push(scrollY); } log.join()";
    // To the middle if it is out of sight, or else as far as it takes.
    assert_eq!(page.evaluate(script).unwrap(), "910,910,915,915,915");
    assert_eq!(page.evaluate("scrollTo(0, 0); a.scrollIntoViewIfNeeded(false); scrollY").unwrap(), "820");
}

#[test]
fn round_corners_let_the_mouse_through() {
    let mut page = Page::new(200.0, 200.0);
    let css =
        "body { margin: 0 } div { width: 100px; height: 100px } #a { overflow: auto; border-radius: 50px }";
    page.load_html(
        &format!(
            "<style>{css}</style><div id=a><p style='height: 900px'></p></div><p style='height: 900px'>"
        ),
        None,
    );
    assert_ne!(page.element_id_at(5.0, 5.0).as_deref(), Some("a"));
    assert!(wheel(&mut page, 5.0, 5.0, 10.0));
    assert_eq!((page.scroll(), page.evaluate("a.scrollTop").unwrap().as_str()), (10.0, "0"));
}

#[test]
fn focus_that_scripts_move_shows_only_without_the_mouse() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<style>body { margin: 0 } * { height: 20px }</style><button id=a></button><div id=c></div>
        <div id=b tabindex=0></div>";
    let moves = "a.focus(); document.activeElement.blur(); b.focus(); b.matches(':focus-visible')";
    page.load_html(html, None);
    assert_eq!(page.evaluate(moves).unwrap(), "true");
    for (y, shows) in [(5.0, "false"), (195.0, "true")] {
        page.load_html(html, None);
        page.mouse_pressed(5.0, y, 0, Modifiers::default());
        page.mouse_released(5.0, y, 0, Modifiers::default());
        assert_eq!(page.evaluate(moves).unwrap(), shows, "{y}");
    }
    page.load_html(html, None);
    page.mouse_pressed(5.0, 5.0, 0, Modifiers::default());
    page.key_pressed(&Key { key: "x".into(), ..Key::default() });
    assert_eq!(page.evaluate(moves).unwrap(), "true");
}

#[test]
fn corners_rounder_than_there_is_room_can_be_clicked() {
    let mut page = Page::new(200.0, 200.0);
    for radius in ["9999px", "1e30px", "50% / 20px", "20px"] {
        let html = format!(
            "<style>body {{ margin: 0 }} a {{ display: block; width: 120px; height: 40px;
            border-radius: {radius} }}</style><a id=a onclick=\"document.title = 'yes'\"></a>"
        );
        page.load_html(&html, None);
        // Pages with scripts are not there at once.
        page.wait();
        for x in [15.0, 60.0, 105.0] {
            assert_eq!(page.element_id_at(x, 20.0).as_deref(), Some("a"), "{radius} at {x}");
        }
        assert_ne!(page.element_id_at(1.0, 1.0).as_deref(), Some("a"), "{radius}");
        page.mouse_pressed(60.0, 20.0, 0, Modifiers::default());
        page.mouse_released(60.0, 20.0, 0, Modifiers::default());
        assert_eq!(page.evaluate("document.title").unwrap(), "yes", "{radius}");
    }
}

#[test]
fn padding_and_empty_tracks_count_for_scrolling() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<style>div { width: 50px; height: 50px; padding: 5px }</style><div id=a><p style='margin: 0;
        height: 90px'></p></div><div id=b style='display: grid; overflow: auto; grid: 80px 20px / 70px 30px'></div>",
        None,
    );
    let measured = "[a, b].map(e => [e.scrollWidth, e.scrollHeight]).join('|')";
    assert_eq!(page.evaluate(measured).unwrap(), "60,100|110,110");
    page.load_html(
        "<div id=a style='width: 20px; padding: 10px 20px'><p style='margin: -5px -7px; height: 20px'></p></div>",
        None,
    );
    assert_eq!(page.evaluate("[a.scrollWidth, a.scrollHeight].join()").unwrap(), "60,30");
    page.load_html("<div id=a><p style='margin: 20px 0; height: 20px'></p></div>", None);
    assert_eq!(page.evaluate("a.scrollHeight - a.clientHeight").unwrap(), "0");
}

#[test]
fn menus_in_empty_elements_beside_blocks_can_be_scrolled_to() {
    let mut page = Page::new(200.0, 200.0);
    let measured =
        "[a.scrollWidth, a.scrollHeight, (a.scrollTo(999, 999), a.scrollLeft), a.scrollTop].join()";
    let mut check = |inside: &str, expected: &str| {
        page.load_html(
            &format!(
                "<!DOCTYPE html><style>#a {{ width: 100px; height: 50px; overflow: auto }} p {{ margin: 0;
                height: 20px }} i {{ position: absolute; width: 150px; height: 90px }}</style>
                <div id=a><p></p>{inside}</div>"
            ),
            None,
        );
        assert_eq!(page.evaluate(measured).unwrap(), expected, "{inside}");
    };
    check("<span style='position: relative'><i></i></span><p></p>", "150,110,50,60");
    check("<b><span style='position: relative'><i></i></span></b><p></p>", "150,110,50,60");
    // The elements themselves are nowhere.
    check("<span></span><p></p>", "100,50,0,0");
    check("<b><span style='position: relative; left: 300px'></span></b><p></p>", "100,50,0,0");
    check(
        "<p style='margin-bottom: 60px'></p><b><span></span></b><p style='margin-top: -80px'></p>",
        "100,50,0,0",
    );
}

/// How much further than the window a page scrolls, to the side and down.
fn page_room(root: &str, body: &str) -> String {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!DOCTYPE html><html {root}><style>body, p {{ margin: 0 }} p {{ height: 20px }}
        .a {{ position: absolute }} .r {{ position: relative }}
        .off {{ position: absolute; width: 1px; height: 1px; margin: -1px; padding: 0; overflow: hidden;
        clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0 }}</style><body>{body}"
    );
    page.load_html(&html, None);
    let room = "(e => [e.scrollWidth - e.clientWidth, e.scrollHeight - e.clientHeight].join())\
        (document.documentElement)";
    page.evaluate(room).unwrap()
}

#[test]
fn what_is_hidden_beside_a_page_leaves_nothing_to_scroll_to() {
    // As long texts that are measured, and what only screen readers get.
    for hidden in [
        "<div class=a style='left: -9999px'>Skip</div>",
        "<div class=a style='left: -9999px; width: 100px; height: 900px'></div>",
        "<div class=a style='left: -9999px; width: 100px'><div style='height: 900px'></div></div>",
        "<div class=a style='left: -9999px'><div class=a style='width: 100px; height: 900px'></div></div>",
        "<div class=a style='left: -9999px; width: 100px; height: 900px; overflow: hidden'></div>",
        "<div class=a style='top: -9999px; left: 0; width: 900px; height: 20px'></div>",
        "<span class=off>Some text that is longer than the window is wide</span>",
        "<p><a href=x><span class=off>Some text that is longer than the window is wide</span></a></p>",
        "<div class=r><span class=off style='margin: 0; right: 0; bottom: 0'>Text</span></div>",
    ] {
        assert_eq!(page_room("", &format!("<p></p>{hidden}<p></p>")), "0,0", "{hidden}");
        // Others do not make it count.
        let menu = "<div class=a style='top: 9px; left: 9px; width: 50px; height: 50px'></div>";
        assert_eq!(page_room("", &format!("{menu}{hidden}{menu}")), "0,0", "{hidden}");
        // Neither do empty elements around it.
        let empty = format!("<p></p><span class=r>{hidden}</span><p></p>");
        if !hidden.contains("900px") && !hidden.starts_with("<p>") {
            assert_eq!(page_room("", &empty), "0,0", "{empty}");
        }
    }
    // What reaches into the window counts, as does what is in it.
    let partly = "<div class=a style='left: -50px; width: 100px; height: 300px'></div>";
    assert_eq!(page_room("", partly), "0,100");
    let inside = "<div class=a style='left: -99px; width: 9px'><div class=a style='left: 150px; width: 9px;
        height: 300px'></div></div>";
    assert_eq!(page_room("", inside), "0,100");
}

#[test]
fn boxes_are_not_wider_for_what_is_relative_to_others() {
    // As tooltips in labels, which scripts measure to see if they are cut off.
    let size = |label: &str| {
        let mut page = Page::new(200.0, 200.0);
        let html = format!(
            "<!DOCTYPE html><style>#a {{ width: 50px; height: 10px }} i {{ position: absolute; left: 0; top: 0;
            width: 90px; height: 30px }} b {{ display: block; width: 60px }}</style>{label}"
        );
        page.load_html(&html, None);
        page.evaluate("[a.scrollWidth, a.scrollHeight].join()").unwrap()
    };
    assert_eq!(size("<div id=a><i></i></div>"), "50,10");
    assert_eq!(size("<div id=a><b><i></i></b></div>"), "60,10");
    assert_eq!(size("<div id=a style='position: relative'><b><i></i></b></div>"), "90,30");
    assert_eq!(size("<div id=a><b style='position: relative'><i></i></b></div>"), "90,30");
}

#[test]
fn pages_from_right_to_left_hide_things_on_the_right() {
    let tall = |side: &str| format!("<div class=a style='{side}: -999px; width: 99px; height: 300px'></div>");
    assert_eq!(page_room("dir=rtl", &tall("right")), "0,0");
    // This is where they scroll to.
    assert_eq!(page_room("dir=rtl", &tall("left")), "999,100");
    assert_eq!(page_room("dir=rtl", "<p></p><span class=off>Text</span>"), "0,0");
}

#[test]
fn only_menus_that_are_not_there_leave_no_room() {
    for (how, expected) in [
        ("visibility: hidden", "50,30"),
        ("opacity: 0", "50,30"),
        ("pointer-events: none", "50,30"),
        ("display: none", "0,0"),
        ("position: fixed", "0,0"),
    ] {
        let menu = |height: u32| {
            format!("<i class=a style='left: 150px; width: 100px; height: {height}px; {how}'></i>")
        };
        for body in [
            menu(230),
            format!("<div class=r>{}</div>", menu(230)),
            format!("<p></p><span class=r>{}</span><p></p>", menu(210)),
        ] {
            assert_eq!(page_room("", &body), expected, "{body}");
        }
    }
}

#[test]
fn badges_over_corners_leave_room_only_after_the_end() {
    let card = |width: u32, at: &str| {
        format!(
            "<div class=r style='width: {width}px; height: 50px'><i class=a style='{at}; width: 16px; height: 16px'></i></div>"
        )
    };
    assert_eq!(page_room("", &card(100, "top: -8px; right: -8px")), "0,0");
    assert_eq!(page_room("", &card(200, "top: -8px; right: -8px")), "8,0");
    assert_eq!(page_room("", &card(200, "top: -8px; left: -8px")), "0,0");
    // The room is there without scrollbars too.
    let mut page = Page::new(200.0, 200.0);
    let html = "<!DOCTYPE html><style>body { margin: 0; overflow: hidden } p { height: 900px; margin: 0 }</style><p></p>";
    page.load_html(html, None);
    assert!(!wheel(&mut page, 50.0, 50.0, 40.0));
    assert_eq!(page.evaluate("[scrollY, document.documentElement.scrollHeight].join()").unwrap(), "0,900");
}

#[test]
fn frames_hear_that_scrolling_ended() {
    let mut page = Page::new(300.0, 300.0);
    let inner = "<!DOCTYPE html><p style='height: 900px'></p>
        <script>onscrollend = () => parent.postMessage(scrollY, '*')</script>";
    let html = format!(
        "<style>body {{ margin: 0 }} iframe {{ width: 100px; height: 100px; border: 0 }}</style>
        <iframe srcdoc=\"{inner}\"></iframe><script>let ended = []; onmessage = e => ended.push(e.data)</script>"
    );
    page.load_html(&html, None);
    page.wait();
    assert!(wheel(&mut page, 50.0, 50.0, 40.0));
    // Nothing else wakes the page.
    page.run_until(std::time::Duration::from_secs(5), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("ended.join()").unwrap(), "40");
}

#[test]
fn formulas_show_in_inline_elements() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<body style='margin:0;font-size:10px'><em><math><mspace width='30px' height='30px' \
         style='background:red'></mspace></math></em>",
        None,
    );
    assert_eq!(pixel(&mut page, 15, 15), [255, 0, 0, 255]);
}

/// Draws a scene that is 200 pixels wide and high.
fn picture_of(page: &Page, scene: &spook_engine::Scene) -> Vec<u8> {
    let mut pixels = vec![0; 200 * 200 * 4];
    assert!(page.rasterizer().draw(scene, &mut pixels, 200, 200, 1.0));
    pixels
}

#[test]
fn pictures_scroll_ahead_just_like_their_page() {
    let mut page = Page::new(200.0, 200.0);
    let stripes = "background: repeating-linear-gradient(red, blue 37px, lime 90px)";
    page.load_html(
        &format!(
            "<style>body {{ margin: 0; height: 900px; {stripes} }} div {{ overflow: auto }}
            #outer {{ height: 120px; width: 150px; background: white }}
            #inner {{ height: 60px; width: 100px; margin: 20px }} #inner p {{ height: 200px; width: 300px; {stripes} }}
            #own {{ height: 50px; overscroll-behavior: contain }} #own p {{ height: 90px; {stripes} }}
            h1 {{ position: sticky; top: 5px; height: 10px; margin: 0; background: black }}
            nav {{ position: fixed; right: 0; bottom: 0; width: 20px; height: 20px; background: navy }}</style>
            <div id=outer><h1></h1><div id=inner><h1></h1><p></p></div><p style='height: 90px'></p></div>
            <h1></h1><div id=own><p></p></div><nav></nav>"
        ),
        None,
    );
    let turns: [(f32, f32, [f32; 2]); 12] = [
        (60.0, 60.0, [0.0, 50.0]),
        (60.0, 60.0, [40.0, 100.0]),
        (60.0, 60.0, [500.0, 0.0]),
        (60.0, 60.0, [0.0, 30.0]),
        (60.0, 60.0, [0.0, 90.0]),
        (60.0, 60.0, [0.0, 25.0]),
        (190.0, 190.0, [0.0, -10.0]),
        (30.0, 130.0, [0.0, 10.0]),
        (30.0, 130.0, [0.0, 500.0]),
        (30.0, 130.0, [0.0, 10.0]),
        (190.0, 100.0, [0.0, 5000.0]),
        (190.0, 100.0, [0.0, -4000.0]),
    ];
    for is_gesture in [false, true] {
        let mut scene = page.scene(1.0);
        let mut ahead = page.ahead().unwrap();
        for (index, (x, y, by)) in turns.into_iter().enumerate() {
            let at = std::time::Instant::now();
            if is_gesture && index % 3 == 0 {
                ahead.wheel_started(at);
                page.wheel_started_at(at);
            }
            // Half of them come from a page that knows of all turns before.
            if index % 2 == 0 {
                (scene, ahead) = (page.scene(1.0), page.ahead().unwrap());
            }
            let has_moved = ahead.wheel_turned(x, y, by, at);
            ahead.apply(&mut scene);
            assert_eq!(page.wheel_turned_at(x, y, by, Modifiers::default(), at), has_moved, "turn {index}");
            let now = page.scene(1.0);
            assert_eq!(scene.scroll, now.scroll, "turn {index}");
            assert!(picture_of(&page, &scene) == picture_of(&page, &now), "turn {index} looks different");
        }
        page.scroll_to(0.0);
    }
}

#[test]
fn what_may_stop_the_wheel_is_not_scrolled_ahead() {
    let mut page = Page::new(200.0, 200.0);
    let mut can_scroll = |html: &str| {
        page.load_html(html, None);
        page.wait();
        let turn = |mut ahead: spook_engine::Ahead, x| {
            ahead.wheel_turned(x, 50.0, [0.0, 20.0], std::time::Instant::now())
        };
        [50.0, 150.0].map(|x| page.ahead().is_some_and(|ahead| turn(ahead, x)))
    };
    // Something as high as the page on its left side.
    let tall = "<body style='margin: 0; height: 900px'>
        <div id=box style='width: 100px; height: 900px'><p style='height: 500px'></p></div>";
    let listens = |options: &str| {
        format!("{tall}<script>box.addEventListener('wheel', e => e.preventDefault(){options})</script>")
    };
    assert_eq!(can_scroll(&listens(", { passive: true }")), [true, true]);
    // Only what is in the box has to wait.
    assert_eq!(can_scroll(&listens("")), [false, true]);
    // Listeners of the whole page are passive unless they say otherwise.
    let script = |script: &str| format!("{tall}<script>{script}</script>");
    assert_eq!(can_scroll(&script("addEventListener('wheel', () => 1)")), [true, true]);
    assert_eq!(can_scroll(&script("addEventListener('wheel', () => 1, { passive: false })")), [false, false]);
    assert_eq!(can_scroll(&script("box.onwheel = () => false")), [false, true]);
    // Those that are gone stop nothing.
    assert_eq!(can_scroll(&script("box.onwheel = () => false; box.onwheel = null")), [true, true]);
    let removed = "const no = e => e.preventDefault();
        box.addEventListener('wheel', no); box.removeEventListener('wheel', no)";
    assert_eq!(can_scroll(&script(removed)), [true, true]);
}

#[test]
fn wheel_events_can_be_canceled_only_where_a_listener_may() {
    let mut page = Page::new(200.0, 200.0);
    let mut turn = |script: &str| {
        let html = format!(
            "<body style='margin: 0; height: 900px'><div id=box style='height: 100px'></div>
             <script>const seen = [], note = e => seen.push(e.type, e.cancelable), stop = e => {{
                 note(e); e.preventDefault() }}; {script}</script>"
        );
        page.load_html(&html, None);
        page.wait();
        let scrolled = wheel(&mut page, 50.0, 50.0, 20.0);
        (page.evaluate("seen.join()").unwrap(), scrolled)
    };
    let mut check = |script: &str, seen: &str, scrolled: bool| {
        assert_eq!(turn(script), (seen.to_owned(), scrolled), "{script}");
    };
    for kind in ["wheel", "mousewheel"] {
        let [free, held] = [false, true].map(|can| format!("{kind},{can}"));
        // Those of the whole page are passive by themselves.
        for target in ["window", "document", "document.body"] {
            check(&format!("{target}.addEventListener('{kind}', stop)"), &free, true);
            let active = format!("{target}.addEventListener('{kind}', stop, {{ passive: false }})");
            check(&active, &held, false);
        }
        check(&format!("box.addEventListener('{kind}', stop, {{ passive: true }})"), &free, true);
        check(&format!("box.addEventListener('{kind}', stop)"), &held, false);
        let removed = format!(
            "box.addEventListener('{kind}', stop); box.removeEventListener('{kind}', stop);
             addEventListener('{kind}', note)"
        );
        check(&removed, &free, true);
    }
    // One listener for each name on the same target hears of a turn once.
    let both = "for (const kind of ['wheel', 'mousewheel']) box.addEventListener(kind, note)";
    check(both, "wheel,true", true);
    // What scripts send themselves has no other name.
    let own = "box.addEventListener('mousewheel', note); box.dispatchEvent(new WheelEvent('wheel'));
               seen.push('sent')";
    check(own, "sent,mousewheel,true", true);
}

#[test]
fn frames_scroll_on_their_own() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<body style='margin: 0; height: 900px'><iframe srcdoc='<p style=height:900px>'
        style='width: 100px; height: 100px; border: 0'></iframe>";
    page.load_html(html, None);
    page.wait();
    let mut ahead = page.ahead().unwrap();
    let at = std::time::Instant::now();
    assert!(!ahead.wheel_turned(50.0, 50.0, [0.0, 20.0], at));
    assert!(ahead.wheel_turned(150.0, 150.0, [0.0, 20.0], at));
}

/// Pictures drawn in parts are the same except for shapes that the edge of a
/// part cuts. Of those, pixels at the outline can be covered a bit more or less,
/// so they have a color between those around them, whatever the fonts are.
fn assert_same_picture(parts: &[u8], whole: &[u8], width: usize, what: &str) {
    let height = whole.len() / 4 / width;
    let mut count = 0;
    for (at, (part, right)) in parts.iter().zip(whole).enumerate() {
        // Groups of a single thing are rounded in another way.
        if part.abs_diff(*right) < 2 {
            continue;
        }
        count += 1;
        let (x, y, channel) = (at / 4 % width, at / 4 / width, at % 4);
        let (mut least, mut most) = (255, 0);
        for y in y.saturating_sub(2)..(y + 3).min(height) {
            for x in x.saturating_sub(2)..(x + 3).min(width) {
                let near = whole[(y * width + x) * 4 + channel];
                (least, most) = (near.min(least), near.max(most));
            }
        }
        // Thin lines cover no pixel as a whole.
        let is_between = *part >= least.saturating_sub(32) && *part <= most.saturating_add(32);
        assert!(least != most && is_between, "{what}: {part} instead of {right} at {x}, {y}");
    }
    assert!(count < whole.len() / 1000, "{what}: {count} are different");
}

#[test]
fn frames_that_reuse_the_last_one_are_the_same() {
    let mut page = Page::new(400.0, 500.0);
    let rows = "<section><h2>Heading</h2><p>Some words with <a href=x>a link</a> that go on for a while.</p>
        <svg width=20 height=20><path d='M2 2 L18 9 L4 18 Z' fill=teal stroke=red stroke-width=2 /></svg>
        <b></b><i>faded <u>text</u></i><em></em></section>"
        .repeat(12);
    page.load_html(
        &format!(
            "<style>body {{ margin: 0; background: #fafafa; font: 13.3px/16.7px serif }} h2 {{ position: sticky; top: 24px;
            margin: 0; line-height: 22.3px; background: #ffd; box-shadow: 0 2px 5px gray }} b {{ display: block; height: 33.3px;
            background: linear-gradient(45deg, red, blue); border-radius: 9px; margin: 3.3px }}
            i {{ opacity: .5; background: lime }} em {{ display: block; height: 12px; filter: blur(2px); background: navy }}
            header {{ position: fixed; top: 0; left: 0; width: 100%; height: 24px; background: #fff8;
            backdrop-filter: blur(3px) }} #box {{ height: 70px; overflow: auto; border: 1.5px solid }}
            canvas {{ display: block }}</style>
            <header>Top <svg width=16 height=16><circle cx=8 cy=8 r=6 fill=none stroke=black /></svg></header>
            <div id=box>{rows}</div><canvas id=c width=50 height=20></canvas>{rows}<p style='width: 500px'>wide</p>
            <script>c.getContext('2d').fillRect(3, 3, 20, 9)</script>"
        ),
        None,
    );
    page.wait();
    page.set_shows_scrollbars(true);
    for (scale, threads) in [(1.0, 1), (2.0, 1), (2.0, 4)] {
        let (width, height) = (400 * scale as u32, 500 * scale as u32);
        let mut drawn = 0;
        let mut rasterizer = page.rasterizer().on_threads(threads);
        let mut alone = page.rasterizer();
        let mut old = page.scene(scale);
        let mut pixels = vec![0; (width * height * 4) as usize];
        rasterizer.draw(&old, &mut pixels, width, height, scale);
        let turns = [
            (150.0, [0.0, 30.0]),
            (150.0, [0.0, 7.3]),
            (150.0, [0.0, 0.25]),
            (60.0, [0.0, 41.0]),
            (150.0, [13.0, 0.0]),
            (150.0, [-5.0, 60.6]),
            (150.0, [0.0, -22.0]),
            (150.0, [0.0, 120.0]),
            (150.0, [0.0, 900.0]),
            (150.0, [0.0, -45.5]),
        ];
        for (index, (y, by)) in turns.into_iter().enumerate() {
            page.wheel_turned(100.0, y, by, Modifiers::default());
            if index == 2 {
                page.evaluate("c.getContext('2d').fillRect(30, 0, 9, 15)").unwrap();
            }
            let new = page.scene(scale);
            assert!(rasterizer.redraw(&old, &new, &mut pixels, width, height, scale));
            drawn += rasterizer.drawn();
            let mut whole = vec![0; pixels.len()];
            alone.draw(&new, &mut whole, width, height, scale);
            assert_same_picture(&pixels, &whole, width as usize, &format!("turn {index} at {scale}"));
            old = new;
        }
        // This page has much that does not move along.
        let all = u64::from(width * height) * turns.len() as u64;
        assert!(drawn * 3 < all * 2, "{drawn} of {all} were drawn");
        page.scroll_to(0.0);
    }
}

#[test]
fn empty_addresses_in_styles_stay_empty() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<style>#a { background-image: url('') } #b { background-image: url(x.png) }</style>
        <p id=a><p id=b><p id=c style='background-image: url(\"\")'>";
    page.load_html(html, Some(Url::parse("https://example.test/dir/page").unwrap()));
    let script = "[a, b, c].map(e => getComputedStyle(e).backgroundImage).join()";
    let expected = r#"url(""),url("https://example.test/dir/x.png"),url("")"#;
    assert_eq!(page.evaluate(script).unwrap(), expected);
}

#[test]
fn solid_parts_that_stay_are_not_drawn_again() {
    let mut page = Page::new(600.0, 500.0);
    let rows: String = (0..60).map(|row| format!("<p>Row {row} with some words</p><hr>")).collect();
    let files: String = (0..40).map(|file| format!("<li id=f{file}>file {file}</li>")).collect();
    page.load_html(
        &format!(
            "<style>body {{ margin: 0; font: 14px/20px serif }} hr {{ margin: 0; height: 9px; background: teal }}
            header, footer {{ position: fixed; left: 0; width: 100%; height: 40px; background: white; z-index: 2 }}
            header {{ top: 0; border-bottom: 1px solid }} footer {{ bottom: 0; background: #323232; color: white }}
            main {{ display: flex }} nav {{ position: sticky; top: 41px; width: 180px; height: 400px; overflow: auto;
            background: #f6f8fa }} li {{ list-style: none }} li.on {{ background: gold }}
            article {{ flex: 1; padding-top: 60px }} .high {{ position: absolute; z-index: 5; left: 90px; top: 700px;
            width: 200px; height: 90px; background: #f008 }} .soft {{ position: absolute; z-index: 6; left: 20px;
            top: 1100px; width: 90px; height: 50px; backdrop-filter: blur(4px) }} aside {{ position: fixed; z-index: 3;
            right: 40px; bottom: 60px; width: 160px; height: 120px; background: white; border: 1px solid }}
            aside b {{ position: absolute; inset: 20px; background: #0f08; filter: blur(2px) }}</style>
            <header>A title</header><main><nav>{files}</nav><article>{rows}</article></main>
            <div class=high></div><div class=soft></div><aside>Note<b></b></aside><footer>Below</footer>"
        ),
        None,
    );
    page.wait();
    page.set_shows_scrollbars(true);
    for (scale, threads) in [(1.0, 1), (2.0, 3), (1.5, 1)] {
        let (width, height) = ((600.0 * scale) as u32, (500.0 * scale) as u32);
        let (mut rasterizer, mut alone) = (page.rasterizer().on_threads(threads), page.rasterizer());
        let mut old = page.scene(scale);
        let mut pixels = vec![0; (width * height * 4) as usize];
        rasterizer.draw(&old, &mut pixels, width, height, scale);
        let mut plain = Vec::new();
        for turn in 0..60 {
            let by = [60.0, 7.3, -40.0, 90.0, 0.4, 25.0][turn % 6];
            page.wheel_turned(400.0, 200.0, [0.0, by], Modifiers::default());
            let change = match turn % 10 {
                3 => format!("f{}.classList.toggle('on')", turn % 7),
                5 => "document.querySelector('nav').scrollTop += 13".to_owned(),
                7 => "document.querySelector('header').firstChild.data += '.'".to_owned(),
                9 => "document.querySelector('footer').hidden ^= true".to_owned(),
                _ => String::new(),
            };
            page.evaluate(&change).unwrap();
            let new = page.scene(scale);
            assert!(rasterizer.redraw(&old, &new, &mut pixels, width, height, scale));
            if change.is_empty() {
                plain.push(rasterizer.drawn() as f32 / (width * height) as f32);
            }
            let mut whole = vec![0; pixels.len()];
            alone.draw(&new, &mut whole, width, height, scale);
            assert_same_picture(&pixels, &whole, width as usize, &format!("turn {turn} at {scale}"));
            old = new;
        }
        // The header, the list, the note and the footer are half of the page.
        plain.sort_by(f32::total_cmp);
        assert!(plain[plain.len() / 2] < 0.3, "{plain:?}");
        page.scroll_to(0.0);
    }
}

#[test]
fn pages_do_not_rest_before_scripts_hear_of_scrolling() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(&format!("{TALL}<script>let heard = 0; box.onscroll = () => heard++</script>"), None);
    page.wait();
    assert!(page.is_at_rest());
    page.evaluate("box.scrollTop = 9").unwrap();
    assert!(!page.is_at_rest());
    page.run_until(std::time::Duration::from_secs(5), &mut |page| page.is_at_rest());
    assert_eq!(page.evaluate("heard").unwrap(), "1");
}

#[test]
fn svg_pictures_draw_the_pictures_in_them() {
    let mut page = Page::new(200.0, 100.0);
    let svg = |content: &str| {
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>{content}</svg>")
    };
    let inner = svg("<rect width='20' height='20' fill='lime'/>").replace('\'', "%27").replace('<', "%3C");
    let outer = svg(&format!("<image href='data:image/svg+xml,{inner}' width='10' height='20'/>"))
        .replace('%', "%25");
    page.load_html(&format!("<body style='margin:0'><img src=\"data:image/svg+xml,{outer}\">"), None);
    page.wait();
    assert_eq!(pixel(&mut page, 5, 10), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 15, 10), [255, 255, 255, 255]);
}

#[test]
fn svg_letters_have_places_of_their_own() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<body style='margin:0'><svg width=200 height=100 style='display:block'>
         <text id=a x='10' y=50>abcd</text>
         <text id=b x='10' y=50 style='direction:rtl;unicode-bidi:bidi-override;text-anchor:end'>abcd</text>
         <text id=c x='10' y=50 dx='0 5 7'>abcd</text></svg>
         <script>
         const near = (a, b) => Math.abs(a - b) < 0.1;
         const start = (t, n) => t.getStartPositionOfChar(n).x, end = (t, n) => t.getEndPositionOfChar(n).x;
         const range = document.createRange();
         range.setStart(a.firstChild, 1);
         range.setEnd(a.firstChild, 3);
         const box = range.getBoundingClientRect();
         const good = [
             near(start(a, 1), end(a, 0)), end(a, 3) > start(a, 3),
             near(start(b, 1), end(b, 0)), end(b, 3) < start(b, 3), near(end(b, 3), 10),
             near(start(c, 1), start(a, 1) + 5), near(start(c, 3), start(a, 3) + 12),
             near(box.left, start(a, 1)), near(box.right, start(a, 3)),
         ];
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("good.map(Number).join('')").unwrap(), "111111111");
}

#[test]
fn pages_with_frames_reuse_what_is_drawn() {
    let mut page = Page::new(200.0, 200.0);
    let html = "<body style='margin: 0; height: 900px'><iframe srcdoc='<p id=p style=height:900px>'
        style='width: 100px; height: 50px; border: 0'></iframe>";
    page.load_html(html, None);
    page.wait();
    let (mut rasterizer, mut pixels) = (page.rasterizer(), vec![0; 200 * 200 * 4]);
    let mut old = page.scene(1.0);
    rasterizer.draw(&old, &mut pixels, 200, 200, 1.0);
    let mut share = |page: &mut Page| {
        let new = page.scene(1.0);
        rasterizer.redraw(&old, &new, &mut pixels, 200, 200, 1.0);
        old = new;
        rasterizer.drawn() as f32 / 40_000.0
    };
    page.scroll_to(20.0);
    assert_eq!(share(&mut page), 0.1);
    // What is in the frame scrolls, but nothing of that shows.
    assert!(wheel(&mut page, 50.0, 10.0, 15.0));
    assert_eq!(share(&mut page), 0.0);
    page.evaluate("document.querySelector('iframe').contentDocument.body.style.background = 'red'").unwrap();
    // 30 pixels of its 50 are in view.
    assert!(share(&mut page) < 0.08);
    assert_eq!(pixels[..3], [255, 0, 0]);
}

#[test]
fn frames_of_pages_that_change_are_the_same() {
    let mut page = Page::new(300.0, 400.0);
    let rows: String = (0..30)
        .map(|row| {
            format!(
                "<section id=s{row}><p>Row {row} has <b>some</b> words</p><div class=half><i></i><i class=two></i></div>
                <div class=clip><u></u></div></section>"
            )
        })
        .collect();
    page.load_html(
        &format!(
            "<style>body {{ margin: 0; font: 13px/15px serif }} section {{ height: 61px; border-bottom: 1px solid }}
            p {{ margin: 0 }} .half {{ opacity: .5; height: 20px }}
            i {{ display: block; width: 40px; height: 14px; background: green }}
            .two {{ margin: -9px 0 0 20px; background: red }}
            .clip {{ overflow: hidden; width: 60px; height: 12px }} u {{ display: block; width: 90px; height: 30px;
            background: linear-gradient(90deg, blue, yellow) }} .blur {{ filter: blur(3px) }} .odd {{ filter: url(#f) }}
            nav {{ position: fixed; top: 0; right: 0; width: 80px; height: 40px; background: #0f08;
            backdrop-filter: blur(2px) }}</style>
            <svg width=0 height=0 style='position: absolute'><filter id=f><feOffset dx=6 dy=4 /></filter></svg>
            <nav>Menu</nav><main id=main style='overflow: hidden'>{rows}</main>
            <script>let row = n => document.getElementById('s' + n)</script>"
        ),
        None,
    );
    page.wait();
    // How far to scroll, what else to change, and how much of the picture may
    // be new.
    let steps = [
        (0.0, "row(1).querySelector('b').textContent = 'other'", 0.1),
        (0.0, "row(2).style.background = 'pink'", 0.3),
        (20.0, "row(3).querySelector('i').remove()", 0.4),
        // Two groups become one, and the other way around.
        (
            0.0,
            "row(4).querySelector('.half').innerHTML = '<div class=half><i></i></div><i class=two></i>'",
            0.3,
        ),
        (0.0, "row(4).querySelector('.half').innerHTML = '<i></i><i class=two></i>'", 0.3),
        (
            0.0,
            "row(4).querySelector('.half').outerHTML = `<div class=half style='height: 0'><i></i></div>
             <div class=half><i class=two style='margin-top: 5px'></i></div>`",
            0.7,
        ),
        (0.0, "row(3).querySelector('.clip').style.width = '80px'", 0.2),
        (0.0, "row(3).querySelector('.clip').style.borderRadius = '6px'", 0.2),
        (30.0, "row(5).className = 'blur'", 0.6),
        (0.0, "row(5).querySelector('b').textContent = 'another'", 0.5),
        (0.0, "row(5).className = 'odd'", 0.5),
        (-10.0, "row(5).querySelector('b').textContent = 'one more'", 0.5),
        (0.0, "row(4).style.transform = 'translate(30px, 9px)'", 0.4),
        (0.0, "row(4).style.transform = 'rotate(3deg)'", 0.5),
        (12.0, "row(4).querySelector('.clip').style.height = '20px'", 0.5),
        // All that follows moves down, and more than that is below.
        (0.0, "row(3).before('A line'); main.append('More')", 1.0),
        (40.0, "main.append('And more')", 0.4),
        (0.0, "row(6).after(row(4))", 1.0),
        (0.0, "document.querySelector('nav').textContent = ''", 0.1),
        (0.0, "document.querySelector('nav').remove()", 0.1),
        (0.0, "document.body.style.background = 'gray'", 1.0),
        (0.0, "", 0.0),
    ];
    let (width, height, scale) = (600, 800, 2.0);
    for threads in [1, 3] {
        let mut rasterizer = page.rasterizer().on_threads(threads);
        let mut alone = page.rasterizer();
        let mut old = page.scene(scale);
        let mut pixels = vec![0; (width * height * 4) as usize];
        rasterizer.draw(&old, &mut pixels, width, height, scale);
        let mut turned = None;
        for (by, script, share) in steps {
            if threads > 1 && script.contains("nav") {
                continue;
            }
            if script.contains("transform") {
                turned = Some(std::time::Instant::now());
            }
            if !script.is_empty() {
                page.evaluate(&format!("{{ {script} }}"))
                    .unwrap_or_else(|error| panic!("{script}: {error:?}"));
            }
            page.scroll_to(page.scroll() + by);
            let new = page.scene(scale);
            rasterizer.redraw(&old, &new, &mut pixels, width, height, scale);
            let drawn = rasterizer.drawn() as f32 / (width * height) as f32;
            let mut whole = vec![0; pixels.len()];
            alone.draw(&new, &mut whole, width, height, scale);
            assert_same_picture(&pixels, &whole, width as usize, script);
            // A box that was turned is drawn once more with the first change after
            // it came to rest, as from then on it is drawn like all others again.
            let rests = turned.is_some_and(|at| at.elapsed() > Duration::from_secs(3));
            let share = share + if rests { 0.24 } else { 0.0 };
            assert!(threads > 1 || drawn <= share, "{script}: {drawn} is new");
            old = new;
        }
    }
}

#[test]
fn pages_are_dark_if_they_and_the_user_like_that() {
    let corner = |page: &mut Page| {
        let mut pixels = vec![0; 20 * 20 * 4];
        page.render(&mut pixels, 20, 20, 1.0);
        pixels[0]
    };
    let mut page = Page::new(20.0, 20.0);
    page.set_prefers_dark(true);
    page.load_html("<p>plain", None);
    assert_eq!(corner(&mut page), 255);
    page.load_html(
        "<head><meta name=color-scheme content='light dark'></head><script>said = '';
        matchMedia('(prefers-color-scheme: dark)').onchange = event => said += event.matches</script>",
        None,
    );
    page.wait();
    assert_eq!(corner(&mut page), 0x12);
    // All of it is drawn again, not only what is new in it.
    let (mut rasterizer, mut pixels) = (page.rasterizer(), vec![0; 20 * 20 * 4]);
    let old = page.scene(1.0);
    rasterizer.draw(&old, &mut pixels, 20, 20, 1.0);
    page.set_prefers_dark(false);
    page.wait();
    rasterizer.redraw(&old, &page.scene(1.0), &mut pixels, 20, 20, 1.0);
    assert!(pixels.iter().all(|value| *value == 255));
    assert_eq!(corner(&mut page), 255);
    assert_eq!(page.evaluate("said").unwrap(), "false");
    // Frames of another kind are not seen through.
    page.load_html(
        "<style>* { margin: 0; border: 0 } :root { color-scheme: dark }</style>
        <iframe srcdoc='light' style='display: block'></iframe>",
        None,
    );
    page.wait();
    assert_eq!(corner(&mut page), 255);
    page.load_html(
        "<style>* { margin: 0; border: 0 } :root { color-scheme: dark; background: #123456 }</style>
        <iframe srcdoc='<style>:root { color-scheme: dark }</style>' style='display: block'></iframe>",
        None,
    );
    page.wait();
    assert_eq!(corner(&mut page), 0x12);
}

#[test]
fn pages_do_not_go_to_their_source() {
    let file = std::env::temp_dir().join(format!("spook-source-{}.html", std::process::id()));
    std::fs::write(&file, "<title>Page</title><p>One\n<b>two").unwrap();
    let url = Url::from_file_path(&file).unwrap();
    let source = spook_engine::source_of(&url).unwrap();
    let mut page = Page::new(300.0, 200.0);
    page.navigate(source.clone());
    page.wait();
    assert_eq!(
        page.evaluate("document.body.textContent").unwrap_or_default(),
        "<title>Page</title><p>One<b>two"
    );
    page.navigate(url);
    page.wait();
    page.evaluate(&format!("location = '{source}'")).unwrap();
    page.wait();
    assert_eq!(page.title(), "Page");
    _ = std::fs::remove_file(file);
}

#[test]
fn headers_that_blur_do_not_make_side_bars_expensive() {
    let mut page = Page::new(400.0, 400.0);
    let rows = "<p>Some words that go on</p>".repeat(90);
    let html = format!(
        "<style>body {{ margin: 0; font: 13px/15px serif }} p {{ margin: 0 0 5px 90px }}
        header, nav {{ position: fixed; left: 0; top: 0; width: 100%; height: 40px; background: #fffa }}
        header {{ backdrop-filter: blur(24px) }} nav {{ top: 39px; width: 80px; height: 361px; background: #eef }}
        </style>{rows}<nav>Side</nav><header>Top</header>"
    );
    page.load_html(&html, None);
    page.wait();
    let mut rasterizer = page.rasterizer();
    let (mut pixels, mut whole) = (vec![0; 400 * 400 * 4], vec![0; 400 * 400 * 4]);
    let mut old = page.scene(1.0);
    rasterizer.draw(&old, &mut pixels, 400, 400, 1.0);
    for to in [20.0, 65.0, 30.0] {
        page.scroll_to(to);
        let new = page.scene(1.0);
        rasterizer.redraw(&old, &new, &mut pixels, 400, 400, 1.0);
        assert!(rasterizer.drawn() < 400 * 400 / 2, "{} pixels are new", rasterizer.drawn());
        page.rasterizer().draw(&new, &mut whole, 400, 400, 1.0);
        assert_same_picture(&pixels, &whole, 400, &format!("at {to}"));
        old = new;
    }
}

#[test]
fn pages_are_printed() {
    let html = "<style>@page{size:200px 100px;margin:10px;background:lime} @page b{size:100px}
        @media print{p{background:blue}} body{margin:0} p{margin:0;height:80px}</style>
        <p></p><p style='page:b'></p><script>let sizes = 0; onresize = () => sizes++</script>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    page.wait();
    let mut rasterizer = page.rasterizer();
    let sheets = page.print([300.0, 300.0]);
    assert_eq!(sheets.iter().map(|sheet| sheet.size).collect::<Vec<_>>(), [[200.0, 100.0], [100.0, 100.0]]);
    let mut pixels = vec![0; 200 * 100 * 4];
    let scene = spook_engine::Scene::new(sheets[0].list.clone(), spook_css::Color::WHITE, [0.0; 2]);
    assert!(rasterizer.draw(&scene, &mut pixels, 200, 100, 1.0));
    let at = |x: usize, y: usize| &pixels[(y * 200 + x) * 4..][..3];
    assert_eq!((at(5, 50), at(15, 50)), (&[0, 255, 0][..], &[0, 0, 255][..]));
    // The page on the screen is as it was, and scripts did not notice.
    assert_eq!(pixel(&mut page, 15, 50), [255; 4]);
    page.wait();
    assert_eq!(page.evaluate("sizes + ' ' + innerWidth").unwrap(), "0 200");
}

#[test]
fn letter_spacing_is_right_of_letters_in_both_directions() {
    for direction in ["ltr", "rtl"] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!(
                "<style>body{{margin:0}} bdo{{position:absolute;left:0;top:0;font:20px/30px monospace;
                 letter-spacing:40px}}</style><bdo dir={direction}>M</bdo>"
            ),
            None,
        );
        let mut has_ink = |from: u32, to: u32| {
            (from..to).any(|x| (0..30).any(|y| pixel(&mut page, x as _, y as _) != [255; 4]))
        };
        assert!(has_ink(0, 15), "{direction}");
        assert!(!has_ink(20, 60), "{direction}");
    }
}

#[test]
fn animations_do_not_follow_the_page_on_paper() {
    let html = "<style>@page{size:200px 100px;margin:0} body{margin:0;height:1000px}
        @keyframes move{to{transform:translateY(50px)}}
        p{margin:0;height:20px;background:lime;animation:move linear;animation-timeline:scroll()}</style><p></p>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    page.wait();
    page.evaluate("scrollTo(0, 450)").unwrap();
    page.wait();
    let moved = "getComputedStyle(document.querySelector('p')).transform";
    assert_eq!(page.evaluate(moved).unwrap(), "matrix(1, 0, 0, 1, 0, 25)");
    let mut rasterizer = page.rasterizer();
    let sheets = page.print([200.0, 100.0]);
    let mut pixels = vec![0; 200 * 100 * 4];
    let scene = spook_engine::Scene::new(sheets[0].list.clone(), spook_css::Color::WHITE, [0.0; 2]);
    assert!(rasterizer.draw(&scene, &mut pixels, 200, 100, 1.0));
    let at = |y: usize| [0, 1, 2].map(|part| pixels[(y * 200 + 50) * 4 + part]);
    assert_eq!((at(10), at(35)), ([0, 255, 0], [255; 3]));
    assert_eq!(page.evaluate(moved).unwrap(), "matrix(1, 0, 0, 1, 0, 25)");
}

#[test]
fn margins_of_printed_pages_have_boxes() {
    let html = "<style>@page{size:200px 100px;margin:20px;
            @top-left{content:'';background:red;width:10px;height:10px}
            @bottom-center{content:counter(page) '/' counter(pages);background:lime}
            @left-middle{content:'';background:blue;margin-right:-10px;z-index:-1}
            @right-middle{content:'';background:blue;margin-left:-10px}
            @top-right{background:red}}
        body{margin:0} p{margin:0;height:60px;background:yellow}</style><p></p><p></p>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(html, None);
    page.wait();
    let mut rasterizer = page.rasterizer();
    let sheets = page.print([200.0, 100.0]);
    assert_eq!(sheets.len(), 2);
    let mut pixels = vec![0; 200 * 100 * 4];
    let scene = spook_engine::Scene::new(sheets[1].list.clone(), spook_css::Color::WHITE, [0.0; 2]);
    assert!(rasterizer.draw(&scene, &mut pixels, 200, 100, 1.0));
    let at = |x: usize, y: usize| [0, 1, 2].map(|part| pixels[(y * 200 + x) * 4 + part]);
    // Centered in the height of the margin, at the start of the side.
    assert_eq!((at(25, 10), at(35, 10), at(25, 2)), ([255, 0, 0], [255; 3], [255; 3]));
    assert_eq!((at(30, 90), at(170, 10)), ([0, 255, 0], [255; 3]));
    // One is behind the content of the page, and the other above.
    assert_eq!((at(10, 50), at(25, 50)), ([0, 0, 255], [255, 255, 0]));
    assert_eq!((at(190, 50), at(175, 50)), ([0, 0, 255], [0, 0, 255]));
}

/// The page stays usable while a picture loads that only shows on paper.
#[test]
fn printing_does_not_keep_the_page_waiting() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (ask, asked) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut line, mut path) = (String::new(), String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if path.is_empty() {
                    path = line.split(' ').nth(1).unwrap().to_owned();
                }
                line.clear();
            }
            let (head, body) = if path == "/a.svg" {
                let _ = ask.send(());
                let _ = held.recv_timeout(Duration::from_secs(60));
                let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='350'/>";
                ("200 OK\r\nContent-Type: image/svg+xml", picture)
            } else {
                (
                    HTML,
                    "<style>@page{size:100px;margin:0} body{margin:0} @media print{p::after{display:block;content:url(a.svg)}}</style><p>x</p>
                    <script>let told = 0; onbeforeprint = () => told++; onafterprint = () => told--</script>",
                )
            };
            let length = body.len();
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            );
        }
    });
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    assert!(asked.try_recv().is_err());
    page.start_printing([300.0, 300.0]);
    for _ in 0..5 {
        page.poll();
        assert!(page.printed().is_none());
        let seen = "told + ' ' + matchMedia('print').matches + ' ' + (document.querySelector('p').offsetHeight < 50)";
        assert_eq!(page.evaluate(seen).unwrap(), "0 false true");
    }
    // The first try found that this is needed.
    asked.recv_timeout(Duration::from_secs(10)).unwrap();
    release.send(()).unwrap();
    let mut sheets = None;
    page.run_until(Duration::from_secs(60), &mut |page| {
        sheets = sheets.take().or_else(|| page.printed());
        sheets.is_some()
    });
    assert!(sheets.is_some_and(|sheets| sheets.len() >= 4));
    assert!(page.printed().is_none());
    // Nothing more is needed, so this is done at once.
    page.start_printing([300.0, 300.0]);
    page.poll();
    assert!(page.printed().is_some());
}

#[test]
fn printed_pages_change_like_others() {
    let html = "<style>body{margin:0} #c{columns:2;height:90px} p{margin:0;height:30px} .on{display:flex}
        @media print{p{height:70px} #c{columns:3} .gone{display:none}}</style>
        <div id=c><p>a<p class=gone>b<p>c<p>d</div><p id=last>e</p>";
    let change = "document.querySelector('#c').className = 'on'; document.querySelector('p').remove();
        document.querySelector('.gone').append('more')";
    let places = "JSON.stringify([...document.querySelectorAll('*')].map(e => [...e.getClientRects()]))";
    let run = |prints: bool| {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(html, None);
        page.wait();
        let print = |page: &mut Page| prints.then(|| page.print([300.0, 300.0]).len());
        let mut seen = vec![page.evaluate(places).unwrap()];
        print(&mut page);
        seen.push(page.evaluate(places).unwrap());
        page.evaluate(change).unwrap();
        print(&mut page);
        page.evaluate("document.querySelector('#last').textContent = 'other'").unwrap();
        seen.push(page.evaluate(places).unwrap());
        seen.push(format!("{:?}", pixel(&mut page, 5, 5)));
        seen
    };
    assert_eq!(run(true), run(false));
}

#[test]
fn line_breaks_have_a_box_where_their_line_goes_on() {
    let mut page = Page::new(400.0, 400.0);
    let modes = ["horizontal-tb", "vertical-rl", "vertical-lr"];
    let boxes = modes.iter().flat_map(|mode| {
        ["ltr", "rtl"].map(|direction| {
            format!("<div style='writing-mode:{mode};direction:{direction}'>\n<br class=b>\n</div>")
        })
    });
    page.load_html(
        &format!(
            "<!doctype html><style>div{{position:absolute;top:0;left:0;width:200px;height:100px;
             font:20px/20px monospace}}</style>{}<p id=host contenteditable></p>",
            boxes.collect::<String>()
        ),
        None,
    );
    page.wait();
    // Where it is along the line, whether it has no length there, and whether
    // it is on the first line.
    let places = "[...document.querySelectorAll('.b')].map((b, i) => {
        const all = b.getClientRects(), r = all[0];
        const first = i < 2 ? r.top < 20 : i < 4 ? r.left > 150 && r.left < 200 : r.left < 20;
        return [all.length, i < 2 ? r.left : r.top, i < 2 ? r.width : r.height, first].join();
    }).join(' ')";
    assert_eq!(
        page.evaluate(places).unwrap(),
        "1,0,0,true 1,200,0,true 1,0,0,true 1,100,0,true 1,0,0,true 1,100,0,true"
    );
    assert_eq!(page.evaluate("host.getClientRects().length").unwrap(), "1");
}

#[test]
fn links_around_blocks_are_where_the_block_is() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body{margin:20px}
         a{outline:4px solid red;box-shadow:0 0 0 8px red;border-bottom:2px solid red}</style>
         <section><a id=link><div style='height:50px'></div></a></section><b id=empty></b>",
        None,
    );
    page.wait();
    let rects = "[...link.getClientRects()].map(r => [r.x, r.y, r.width, r.height].join()).join(' ')";
    assert_eq!(page.evaluate(rects).unwrap(), "20,20,0,0 20,20,160,50 20,70,0,0");
    let state = "[link.offsetTop, link.offsetWidth, link.offsetHeight, empty.getClientRects().length,
        empty.offsetTop, empty.offsetParent === document.body].join()";
    assert_eq!(page.evaluate(state).unwrap(), "20,160,50,1,70,true");
    // Nothing is painted around what has no size.
    for y in [17, 72] {
        assert_eq!(pixel(&mut page, 17, y), pixel(&mut page, 199, 99), "{y}");
    }
}

/// Cards are often links that cover all of it with their `::after`.
#[test]
fn boxes_of_elements_leave_their_pseudo_elements_out() {
    let mut page = Page::new(400.0, 400.0);
    page.load_html(
        "<style>body{margin:0;font:20px/20px monospace} div{position:relative;width:300px;height:50px}
        a::after{content:'x'} .all::after{position:absolute;inset:0} .side::after{float:right}
        .block{display:block;height:30px} .block::after{display:block;height:45px}</style>
        <div><a class=all>link</a></div><div><a class=side>link</a></div><div><a class=block>link</a></div>
        <div><b>link</b></div>",
        None,
    );
    page.wait();
    let sizes = |page: &mut Page, of: &str| {
        let each =
            "(e => [e.getBoundingClientRect().width, e.offsetHeight, e.getClientRects().length].join())";
        page.evaluate(&format!("[...document.querySelectorAll('{of}')].map{each}.join(' ')")).unwrap()
    };
    let text = sizes(&mut page, "b");
    assert_eq!(sizes(&mut page, ".all, .side"), format!("{text} {text}"));
    assert_eq!(sizes(&mut page, ".block"), "300,30,1");
    // They still belong to the element where it matters.
    let hit = "[[290, 45], [299, 55]].map(at => document.elementFromPoint(...at).className).join()";
    assert_eq!(page.evaluate(hit).as_deref(), Ok("all,side"));
}

/// Text must not jump when a picture comes.
#[test]
fn pictures_have_their_room_before_they_come() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (release, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let (mut line, mut path) = (String::new(), String::new());
            while reader.read_line(&mut line).unwrap() > 2 {
                if path.is_empty() {
                    path = line.split(' ').nth(1).unwrap().to_owned();
                }
                line.clear();
            }
            let (head, body) = match path.as_str() {
                "/" => (
                    HTML,
                    "<style>* { margin: 0 } #b { height: auto } p { font: 10px/10px sans-serif }</style>
                     <p>x<img id=a src=a.svg width=60 height=30>y<p><img id=b src=a.svg width=60 height=30
                     alt='text that needs several lines in here'><p id=end>z<p><img id=c src=none alt=text>",
                ),
                "/a.svg" => (
                    "200 OK\r\nContent-Type: image/svg+xml",
                    "<svg xmlns='http://www.w3.org/2000/svg' width='120' height='60'/>",
                ),
                _ => ("404 Not Found", ""),
            };
            if path != "/" {
                let _ = held.recv();
            }
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let mut page = Page::new(200.0, 200.0);
    page.navigate(url);
    let sizes = "typeof c == 'undefined' ? '' :
        [a, b].map(i => i.offsetWidth + 'x' + i.offsetHeight).join() + ' ' + end.offsetTop";
    let is_there = |page: &mut Page| page.evaluate(sizes).is_ok_and(|sizes| !sizes.is_empty());
    page.run_until(std::time::Duration::from_secs(20), &mut |page| is_there(page));
    let before = page.evaluate(sizes).unwrap();
    assert!(before.starts_with("60x30,60x30 "), "{before}");
    assert_eq!(page.evaluate("[a.complete, c.offsetWidth].join()"), Ok("false,0".into()));
    drop(release);
    page.wait();
    assert_eq!(page.evaluate("[a.complete, a.naturalWidth].join()"), Ok("true,120".into()));
    assert_eq!(page.evaluate(sizes), Ok(before));
    // One that failed is its text.
    assert_eq!(page.evaluate("c.offsetWidth > 5"), Ok("true".into()));
}

/// Pictures that only look different need no layout.
#[test]
fn pictures_of_the_same_size_change_no_boxes() {
    use spook_engine::timing::{Stage, take};
    let url = serve(&[
        ("/", HTML, "<div id=a style='width: 50px; height: 50px'></div><img id=b>"),
        (
            "/a.svg",
            SVG,
            "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><path d='M0 0h9v9H0'/></svg>",
        ),
    ]);
    let mut page = Page::new(200.0, 100.0);
    page.navigate(url);
    page.wait();
    page.evaluate("a.style.background = 'url(a.svg)'").unwrap();
    assert_eq!(pixel(&mut page, 20, 20), [255; 4]);
    take();
    page.wait();
    assert_eq!(pixel(&mut page, 20, 20), [0, 0, 0, 255]);
    let spent = take();
    assert_eq!((spent.count[Stage::Layout as usize], spent.count[Stage::Paint as usize] > 0), (0, true));
    page.evaluate("b.src = 'a.svg'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("b.offsetWidth"), Ok("9".into()));
}

const SVG: &str = "200 OK\r\nContent-Type: image/svg+xml";

/// Scripts can ask in between for what the next change makes different.
#[test]
fn frames_in_frames_know_their_size_at_once() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<style>body { margin: 0; height: 900px } iframe { border: 0; width: 50%; height: 50% }</style>
        <iframe id=a style='position: absolute; top: 100px; height: 200px'></iframe><script>
        const style = '<style>body { margin: 0 } iframe { border: 0; width: 50%; height: 50px }';
        a.contentDocument.body.innerHTML = style + '</style><iframe></iframe>';
        const b = a.contentDocument.querySelector('iframe');
        b.contentDocument.body.innerHTML = style + ' p { width: 50vw } @media (min-width: 80px) { p { height: 7px } }</style><p></p>';
        const p = b.contentDocument.querySelector('p');
        const all = () => [a.contentWindow.innerWidth, b.contentWindow.innerWidth, p.offsetWidth,
            p.offsetHeight, b.contentWindow.matchMedia('(min-width: 80px)').matches].join();
        </script>",
        None,
    );
    page.wait();
    let mut ask = |script: &str| page.evaluate(script).unwrap();
    assert_eq!(ask("all()"), "200,100,50,7,true");
    // The outer frame, the inner one, a rule, and a frame that is gone for a moment.
    let changes = "[() => a.style.width = '100px', () => b.style.width = '90px', () => b.style.width = '',
        () => a.style.width = '', () => a.style.padding = '0 10px', () => a.style.padding = '',
        () => a.style.display = 'none', () => a.style.display = ''].map(change => (change(), all())).join(' ')";
    assert_eq!(
        ask(changes),
        "100,50,25,0,false 100,90,45,7,true 100,50,25,0,false 200,100,50,7,true \
         200,100,50,7,true 200,100,50,7,true 0,0,0,0,false 200,100,50,7,true"
    );
    // Scrolling moves frames, but does not resize them.
    assert_eq!(ask("scrollTo(0, 60); a.getBoundingClientRect().top + ',' + all()"), "40,200,100,50,7,true");
    // The window, also as it is when zoomed.
    page.resize(200.0, 150.0);
    assert_eq!(page.evaluate("all()").unwrap(), "100,50,25,0,false");
    page.set_scale(2.0);
    page.resize(400.0, 300.0);
    assert_eq!(page.evaluate("all()").unwrap(), "200,100,50,7,true");
}

#[test]
fn frames_find_their_own_elements_at_a_point() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<body style='margin:0'><b id=outer style='display:block;height:100px'></b>
         <iframe srcdoc=\"<!doctype html><body style='margin:0'><p id=inner style='margin:0;height:50px'>text\"></iframe>",
        None,
    );
    page.run_until(std::time::Duration::from_secs(5), &mut |page| {
        page.evaluate("!!frames[0].document.getElementById('inner')").as_deref() == Ok("true")
    });
    let found = page.evaluate(
        "const inside = frames[0].document;
         [document, inside].map(d => d.elementFromPoint(5, 5).id)
             + ' ' + inside.caretPositionFromPoint(1, 5).offsetNode.data",
    );
    assert_eq!(found.as_deref(), Ok("outer,inner text"));
}

#[test]
fn frames_of_the_same_origin_have_the_encoding_of_the_page() {
    let page_text = "<meta charset=utf-8><iframe src='/plain'></iframe><iframe src='/plain' sandbox=allow-scripts></iframe>
        <script>onmessage = e => (window.seen ??= []).push(e.data)</script>";
    let inside = "<script>parent.postMessage(document.characterSet, '*')</script>";
    let url = serve(Box::leak(Box::new([
        ("/", "200 OK\r\nContent-Type: text/html", page_text),
        ("/plain", "200 OK\r\nContent-Type: text/html", inside),
    ])));
    let mut page = Page::new(200.0, 200.0);
    page.navigate(url);
    // The other one is a stranger.
    page.run_until(std::time::Duration::from_secs(5), &mut |page| {
        page.evaluate("window.seen?.toSorted().join()").as_deref() == Ok("UTF-8,windows-1252")
    });
    assert_eq!(page.evaluate("window.seen?.toSorted().join()").as_deref(), Ok("UTF-8,windows-1252"));
}

#[test]
fn what_scrolling_leads_to_does_not_wait() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<div style='height: 900px'></div><script>onscroll = () => setTimeout(() => {
        document.title = 'heard' })</script>";
    page.load_html(html, None);
    page.wait();
    page.evaluate("scrollTo(0, 50); ''").unwrap();
    let start = std::time::Instant::now();
    page.wait();
    assert_eq!(page.evaluate("document.title").unwrap(), "heard");
    // Pages that nothing wakes are given up on after a minute.
    assert!(start.elapsed().as_secs() < 40, "{:?}", start.elapsed());
}

#[test]
fn current_scroll_marker_style_tracks_scrolling_clicks_and_group_removal() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; overflow:auto; scroll-marker-group:before}
        main::scroll-marker-group {display:flex; height:20px}
        section {height:40px}
        section::scroll-marker:target-current {background:blue}
        section::scroll-marker {content:""; width:20px; height:20px; background:lime}
        </style><main id=panel><section></section><section></section><section></section></main>
        <script>
        function color(i) {return getComputedStyle(panel.children[i], '::scroll-marker').backgroundColor}
        </script>"#,
        None,
    );
    page.wait();
    let supports = "CSS.supports('selector(section::scroll-marker:target-current)')";
    assert_eq!(page.evaluate(supports).unwrap(), "true");
    assert_eq!(page.evaluate("color(0)").unwrap(), "rgb(0, 0, 255)");
    assert_eq!(page.evaluate("color(1)").unwrap(), "rgb(0, 255, 0)");
    assert_eq!(pixel(&mut page, 10, 10), [0, 0, 255, 255]);
    page.evaluate("panel.scrollTop=80").unwrap();
    assert_eq!(pixel(&mut page, 50, 10), [0, 0, 255, 255]);
    assert_eq!(page.evaluate("color(0)").unwrap(), "rgb(0, 255, 0)");
    page.click(30.0, 10.0);
    assert_eq!(page.evaluate("color(1)").unwrap(), "rgb(0, 0, 255)");
    assert_eq!(page.evaluate("color(2)").unwrap(), "rgb(0, 255, 0)");
    page.evaluate("panel.style.scrollMarkerGroup='none'; panel.scrollTop=0").unwrap();
    assert_eq!(page.evaluate("color(1)").unwrap(), "");
    page.evaluate("panel.style.scrollMarkerGroup='before'").unwrap();
    assert_eq!(page.evaluate("color(1)").unwrap(), "rgb(0, 255, 0)");
    assert_eq!(page.evaluate("color(0)").unwrap(), "rgb(0, 0, 255)");
}

#[test]
fn column_markers_follow_fragmentation_and_scroll_destination() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:120px; height:40px; columns:2; column-gap:0; column-fill:auto;
              overflow:auto; scroll-marker-group:before}
        main::scroll-marker-group {display:flex; height:16px; background:blue}
        main::column::scroll-marker:target-current {background:lime}
        main::column::scroll-marker {content:""; width:16px; height:16px; background:red}
        section {height:40px; break-inside:avoid}
        </style><main id=deck><section></section><section></section><section></section>
        <section id=tail></section></main>"#,
        None,
    );
    page.wait();
    assert_eq!(pixel(&mut page, 8, 8), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 56, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 72, 8), [0, 0, 255, 255]);
    page.evaluate("deck.scrollLeft = 60").unwrap();
    assert_eq!(pixel(&mut page, 24, 8), [0, 255, 0, 255]);
    page.evaluate("tail.remove()").unwrap();
    assert_eq!(pixel(&mut page, 56, 8), [0, 0, 255, 255]);
}

#[test]
fn targeted_inline_boxes_share_their_column_marker() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {
            width:120px; height:40px; overflow:auto; columns:2; column-gap:0; column-fill:auto;
            scroll-marker-group:after; font-size:0;
            &::scroll-marker-group {display:flex; height:16px}
            &::column::scroll-marker {content:""; width:16px; height:16px; background:red}
            &::column::scroll-marker:target-current {background:lime}
        }
        span {display:inline-block; width:30px; height:40px; vertical-align:top}
        </style><main id=deck><span></span><span></span><span></span><span></span>
        <span></span><span></span></main>"#,
        None,
    );
    page.wait();
    for index in [2, 3, 4, 5, 1] {
        let script = format!("deck.children[{index}].scrollIntoView({{inline:'center'}})");
        page.evaluate(&script).unwrap();
        for column in 0..3 {
            let color = if column == index / 2 { [0, 255, 0, 255] } else { [255, 0, 0, 255] };
            assert_eq!(pixel(&mut page, 8 + 16 * column, 48), color, "item {index}, column {column}");
        }
    }
}

#[test]
fn nearest_sticky_reveal_preserves_an_outer_marker_until_its_group_is_reached() {
    for framed in [false, true] {
        let mut page = Page::new(200.0, 100.0);
        let panel = if framed {
            r#"<iframe id=panel srcdoc="<!doctype html><body style='margin:0'>
               <div id=bar style='position:sticky;top:0;height:10px'></div>
               <div style='height:300px'></div>"></iframe>"#
        } else {
            r#"<section id=panel><div id=bar style="position:sticky;top:0;height:10px"></div>
               <div style="height:300px"></div></section>"#
        };
        page.load_html(
            &format!(
                r#"<!doctype html><style>
            body {{margin:0}}
            main {{width:100px; height:40px; columns:2; column-gap:0; column-fill:auto;
                   overflow:auto; scroll-marker-group:before}}
            main::scroll-marker-group {{display:flex; height:20px}}
            main::column::scroll-marker {{content:""; width:20px; height:20px; background:red}}
            main::column::scroll-marker:target-current {{background:lime}}
            section,iframe {{display:block; border:0; height:40px; width:50px; break-inside:avoid}}
            #panel {{overflow:auto}}
            </style><main id=deck><section></section><section></section>{panel}</main>"#
            ),
            Some(Url::parse("https://example.test/").unwrap()),
        );
        page.wait();
        page.click(30.0, 10.0);
        let setup = if framed {
            "const win = panel.contentWindow, heading = win.document.getElementById('bar');
             win.scrollTo(0,120); const position = () => win.scrollY"
        } else {
            "const heading = bar; panel.scrollTop = 120; const position = () => panel.scrollTop"
        };
        page.evaluate(setup).unwrap();
        page.wait();
        for (container, x) in [("nearest", 30), ("all", 50)] {
            let script = format!(
                "heading.scrollIntoView({{block:'nearest',container:'{container}'}});
                 [position(),deck.scrollLeft].join()"
            );
            assert_eq!(page.evaluate(&script).unwrap(), "120,50", "{framed} {container}");
            assert_eq!(pixel(&mut page, x, 10), [0, 255, 0, 255], "{framed} {container}");
        }
    }
}

#[test]
fn column_clicks_distinguish_targets_with_the_same_clamped_offset() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; columns:2; column-gap:0; column-fill:auto;
              overflow:auto; scroll-marker-group:before}
        main::scroll-marker-group {display:flex; height:20px}
        main::column::scroll-marker {content:""; width:20px; height:20px; background:red}
        main::column::scroll-marker:target-current {background:lime}
        section {height:40px}
        </style><main id=deck><section></section><section></section><section></section></main>"#,
        None,
    );
    page.wait();
    page.click(30.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "50");
    assert_eq!(pixel(&mut page, 30, 10), [0, 255, 0, 255]);
    page.click(50.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "50");
    assert_eq!(pixel(&mut page, 50, 10), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 30, 10), [255, 0, 0, 255]);
}

#[test]
fn targeted_scroll_prefers_a_preceding_element_marker_only_in_its_column() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:120px; height:40px; columns:2; column-gap:0; column-fill:auto;
              overflow:auto; scroll-marker-group:before}
        main::scroll-marker-group {height:16px; display:flex}
        section {height:20px}
        main::column::scroll-marker, .marked::scroll-marker {
            content:""; width:16px; height:16px; background:red
        }
        main::column::scroll-marker:target-current {background:lime}
        .marked::scroll-marker:target-current {background:blue}
        </style><main><section></section><section></section>
        <section id=markedSlide class=marked></section><section id=next></section>
        <section id=other></section><section class=marked></section></main>"#,
        None,
    );
    page.wait();
    page.evaluate("next.scrollIntoView()").unwrap();
    let color = "getComputedStyle(markedSlide,'::scroll-marker').backgroundColor";
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 0, 255)");
    page.evaluate("other.scrollIntoView()").unwrap();
    assert_eq!(page.evaluate(color).unwrap(), "rgb(255, 0, 0)");
    assert_eq!(pixel(&mut page, 40, 8), [0, 255, 0, 255]);
}

#[test]
fn marker_hits_expose_the_origin_without_activating_its_link() {
    let mut page = Page::new(200.0, 120.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; overflow:auto; scroll-marker-group:before}
        main::scroll-marker-group {display:flex; height:20px; gap:10px}
        a {display:block; height:40px}
        a::scroll-marker {content:""; width:20px; height:20px}
        </style><main id=panel><a></a><a id=slide href='#unexpected'></a></main>
        <script>let seen = ''; panel.onclick = e => seen = e.target.id</script>"#,
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("document.elementFromPoint(35, 10).id").unwrap(), "slide");
    assert_eq!(page.evaluate("document.elementFromPoint(25, 10).id").unwrap(), "panel");
    page.click(35.0, 10.0);
    assert_eq!(page.evaluate("[seen,panel.scrollTop,location.hash].join(':')").unwrap(), "slide:40:");
}

#[test]
fn marker_interactivity_follows_the_group_instead_of_the_slide() {
    let mut page = Page::new(200.0, 120.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; overflow:auto; scroll-marker-group:before links}
        main::scroll-marker-group {display:block; height:40px}
        main.off::scroll-marker-group {interactivity:inert}
        section {height:40px; interactivity:inert}
        section::scroll-marker {content:"X"; display:block; width:20px; height:20px}
        </style><main id=panel class=off><section></section><section id=slide></section></main>
        <button id=last>Last</button>"#,
        None,
    );
    page.wait();
    let state = "getComputedStyle(slide,'::scroll-marker').interactivity";
    assert_eq!(page.evaluate(state).unwrap(), "inert");
    page.click(10.0, 30.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "0");
    page.evaluate("panel.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "last");
    page.evaluate("panel.className=''").unwrap();
    assert_eq!(page.evaluate(state).unwrap(), "auto");
    page.click(10.0, 30.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "40");
}

#[test]
fn inherited_interactivity_can_be_overridden_live() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><div style='interactivity:inert'><button id=child>Button</button></div>",
        None,
    );
    page.wait();
    let check = "child.focus(); [getComputedStyle(child).interactivity,document.activeElement===child,
        document.elementFromPoint(12,12)===child].join(':')";
    assert_eq!(page.evaluate(check).unwrap(), "inert:false:false");
    page.evaluate("child.style.interactivity='auto'").unwrap();
    assert_eq!(page.evaluate(check).unwrap(), "auto:true:true");
}

#[test]
fn carousel_marker_click_respects_cancellation_and_scrolls_the_originating_slide() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; overflow:auto; scroll-marker-group:before links}
        main::scroll-marker-group {display:flex; height:20px; gap:5px}
        section {height:40px}
        section::scroll-marker {content:""; width:20px; height:20px; background:green}
        </style><main id=panel><section></section><section></section><section></section></main>"#,
        None,
    );
    page.wait();
    page.evaluate("panel.addEventListener('click', e=>e.preventDefault(), {once:true})").unwrap();
    page.click(35.0, 10.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "0");
    page.click(35.0, 10.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "40");
    page.click(22.0, 10.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "40");
    page.click(60.0, 10.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "80");
    page.click(10.0, 10.0);
    assert_eq!(page.evaluate("panel.scrollTop").unwrap(), "0");
}

#[test]
fn carousel_groups_paint_as_siblings_and_keep_markers_out_of_slide_geometry() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:40px; overflow:auto; scroll-marker-group:before links}
        main::scroll-marker-group {display:flex; width:100px; height:20px; gap:5px; background:blue}
        section {height:40px; background:white}
        section::scroll-marker {content:""; width:20px; height:20px; background:red}
        #two::scroll-marker {background:lime}
        </style><main id=panel><section></section><section id=two></section></main>"#,
        None,
    );
    page.wait();
    assert_eq!(pixel(&mut page, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 22, 10), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 35, 10), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("panel.offsetTop + ',' + two.getClientRects().length").unwrap(), "20,1");
    page.evaluate("panel.scrollTop=40").unwrap();
    assert_eq!(pixel(&mut page, 35, 10), [0, 255, 0, 255]);
    page.evaluate("panel.style.scrollMarkerGroup='after links'").unwrap();
    assert_eq!(page.evaluate("panel.offsetTop").unwrap(), "0");
    assert_eq!(pixel(&mut page, 35, 50), [0, 255, 0, 255]);
    page.evaluate("two.remove()").unwrap();
    assert_eq!(pixel(&mut page, 35, 50), [0, 0, 255, 255]);
}

#[test]
fn scroll_marker_group_computes_specified_keywords_in_canonical_order() {
    let mut page = Page::new(700.0, 600.0);
    page.load_html("<main id=host><div id=slide></div></main>", None);
    page.wait();
    let computed = "getComputedStyle(host).scrollMarkerGroup";
    assert_eq!(page.evaluate(computed).unwrap(), "none");
    for (value, expected) in [
        ("before", "before"),
        ("after", "after"),
        ("tabs", "tabs"),
        ("links", "links"),
        ("TaBs BEFORE", "before tabs"),
        ("after links", "after links"),
    ] {
        page.evaluate(&format!("host.style.scrollMarkerGroup='{value}'")).unwrap();
        assert_eq!(page.evaluate("host.style.scrollMarkerGroup").unwrap(), expected);
        assert_eq!(page.evaluate(computed).unwrap(), expected);
    }
    for invalid in ["before after", "after tab", "tabs links", "none links", "after, tabs"] {
        let check = format!("CSS.supports('scroll-marker-group','{invalid}')");
        assert_eq!(page.evaluate(&check).unwrap(), "false", "{invalid}");
    }
    let child = "getComputedStyle(slide).scrollMarkerGroup";
    assert_eq!(page.evaluate(child).unwrap(), "none");
    page.evaluate("slide.style.scrollMarkerGroup='inherit'").unwrap();
    assert_eq!(page.evaluate(child).unwrap(), "after links");
}

fn carousel_key(page: &mut Page, name: &str, shift: bool) -> String {
    let modifiers = Modifiers { shift, ..Modifiers::default() };
    let key = Key { key: name.into(), modifiers, ..Key::default() };
    page.key_pressed(&key);
    page.key_released(&key);
    page.evaluate("document.activeElement.id").unwrap()
}

fn keyboard_columns(mode: &str, extra: &str) -> Page {
    keyboard_columns_in(Page::new(400.0, 300.0), mode, extra)
}

fn keyboard_columns_in(mut page: Page, mode: &str, extra: &str) -> Page {
    let html = format!(
        r#"<!doctype html><style>
        body {{margin:0}}
        #start {{position:absolute; left:200px}}
        main {{width:120px; height:40px; columns:2; column-gap:0; column-fill:auto;
              overflow:auto; scroll-marker-group:before {mode}}}
        main::scroll-marker-group {{display:flex; height:20px}}
        main::column::scroll-marker, .mixed #second::scroll-marker {{
            content:""; width:20px; height:20px; background:red
        }}
        .mixed #second::scroll-marker:target-current {{background:lime}}
        section {{height:40px; break-inside:avoid}}
        {extra}
        </style><button id=start>Start</button><main id=deck class=mixed>
        <section><button id=a>A</button></section><section id=second><button id=b>B</button></section>
        <section><button id=c>C</button></section><section><button id=d>D</button></section>
        </main><button id=end>End</button>"#
    );
    page.load_html(&html, None);
    page.wait();
    page.evaluate("start.focus()").unwrap();
    page
}

#[test]
fn column_links_traverse_both_directions_and_resume_at_column_content() {
    let mut page = keyboard_columns("links", "");
    // Four column markers, then the element marker, then the panel controls.
    for expected in ["deck", "deck", "deck", "deck", "deck", "a"] {
        assert_eq!(carousel_key(&mut page, "Tab", false), expected);
    }
    for expected in ["deck", "deck", "deck", "deck", "deck", "start"] {
        assert_eq!(carousel_key(&mut page, "Tab", true), expected);
    }
    for _ in 0..2 {
        assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    }
    carousel_key(&mut page, "Enter", false);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "60");
    assert_eq!(carousel_key(&mut page, "Tab", false), "b");
    page.evaluate("deck.style.scrollMarkerGroup='after links'; end.focus()").unwrap();
    // Enter from the end on the element marker and step back to the last column.
    for _ in 0..2 {
        assert_eq!(carousel_key(&mut page, "Tab", true), "deck");
    }
    carousel_key(&mut page, " ", false);
    assert_eq!(carousel_key(&mut page, "Tab", false), "d");
}

#[test]
fn overflowing_column_group_reveals_each_keyboard_target_at_the_deck_scroll_limit() {
    let mut page = keyboard_columns_in(
        Page::new(200.0, 100.0),
        "tabs",
        "
        #start {left:130px}
        main::scroll-marker-group {width:40px; overflow:auto}
        main::column::scroll-marker, .mixed #second::scroll-marker {flex:none}
        main::column::scroll-marker:target-current {background:lime}",
    );
    carousel_key(&mut page, "Tab", false);
    for (key, x, left) in [
        ("ArrowRight", 30, "60"),
        ("ArrowRight", 30, "120"),
        ("ArrowRight", 30, "120"),
        ("ArrowLeft", 10, "120"),
        ("Home", 10, "0"),
    ] {
        carousel_key(&mut page, key, false);
        assert_eq!(pixel(&mut page, x, 10), [0, 255, 0, 255], "{key}");
        assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), left);
    }
}

fn wheel_markers(extra: &str, height: f32) -> Page {
    let mut page = Page::new(200.0, height);
    page.load_html(
        &format!(
            r#"<!doctype html><style>
        body {{margin:0}}
        #outer {{width:160px; height:90px; overflow:auto}}
        main {{width:100px; height:40px; overflow:auto; scroll-marker-group:before tabs}}
        main::scroll-marker-group {{display:flex; width:40px; height:20px; overflow:auto}}
        section {{height:40px}}
        section::scroll-marker {{content:""; flex:none; width:20px; height:20px; background:red}}
        #third::scroll-marker {{background:lime}}
        #last::scroll-marker {{background:blue}}
        {extra}
        </style><div id=outer><main id=deck><section></section><section></section>
        <section id=third></section><section></section><section id=last></section></main>
        <div style="height:400px"></div></div>"#
        ),
        None,
    );
    page.wait();
    page
}

#[test]
fn column_marker_wheel_does_not_scroll_the_host_under_the_same_node() {
    let mut page = keyboard_columns(
        "tabs",
        "
        main::scroll-marker-group {width:40px; overflow:auto}
        main::column::scroll-marker, .mixed #second::scroll-marker {flex:none}",
    );
    assert!(page.wheel_turned(10.0, 10.0, [40.0, 0.0], Modifiers::default()));
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "0");
    page.click(10.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "120");
    assert_eq!(carousel_key(&mut page, "Tab", false), "c");
}

#[test]
fn marker_wheel_clamps_signed_deltas_and_clicks_the_shifted_marker() {
    let mut page = wheel_markers("", 100.0);
    let turn = |p: &mut Page, dx| p.wheel_turned(10.0, 10.0, [dx, 0.0], Modifiers::default());
    assert!(turn(&mut page, 13.0));
    assert_eq!(pixel(&mut page, 26, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 28, 10), [0, 255, 0, 255]);
    assert!(turn(&mut page, 500.0));
    assert_eq!(pixel(&mut page, 30, 10), [0, 0, 255, 255]);
    assert!(!turn(&mut page, 1.0));
    assert!(turn(&mut page, -20.0));
    page.evaluate("outer.style.width = '150px'").unwrap();
    assert_eq!(pixel(&mut page, 10, 10), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "0");
    page.click(10.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "80");
}

#[test]
fn vertical_group_chains_at_the_boundary_to_its_outer_box() {
    for (policy, chains) in [("auto", true), ("contain", false)] {
        let mut page = wheel_markers(
            &format!(
                "main::scroll-marker-group {{flex-direction:column; height:40px; overscroll-behavior-y:{policy}}}"
            ),
            100.0,
        );
        // The first turn is over the empty half of the group.
        assert!(wheel(&mut page, 30.0, 10.0, 300.0));
        assert_eq!(pixel(&mut page, 10, 30), [0, 0, 255, 255]);
        assert_eq!(page.evaluate("outer.scrollTop").unwrap(), "0");
        assert_eq!(wheel(&mut page, 10.0, 10.0, 7.0), chains);
        assert_eq!(page.evaluate("outer.scrollTop").unwrap(), if chains { "7" } else { "0" });
        assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "0");
        assert!(wheel(&mut page, 10.0, 10.0, -500.0));
        assert_eq!(page.evaluate("outer.scrollTop").unwrap(), if chains { "7" } else { "0" });
    }
}

#[test]
fn canceled_marker_wheel_and_diagonal_axes_are_independent() {
    let mut page = wheel_markers("", 100.0);
    page.evaluate("deck.onwheel = e => e.preventDefault()").unwrap();
    let turn = |p: &mut Page| p.wheel_turned(10.0, 10.0, [20.0, 5.0], Modifiers::default());
    assert!(!turn(&mut page));
    assert_eq!(pixel(&mut page, 30, 10), [255, 0, 0, 255]);
    page.evaluate("deck.onwheel = null").unwrap();
    assert!(turn(&mut page));
    assert_eq!(pixel(&mut page, 30, 10), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("[outer.scrollTop,deck.scrollTop].join()").unwrap(), "5,0");
}

#[test]
fn marker_edge_gestures_follow_the_groups_inline_axis_in_both_renderers() {
    for (axis, style) in [
        (0, "overscroll-behavior-inline:contain"),
        (1, "writing-mode:vertical-lr; width:20px; height:40px; overscroll-behavior-inline:none"),
    ] {
        let mut page = wheel_markers(&format!("main::scroll-marker-group {{{style}}}"), 200.0);
        let mut scene = page.scene(1.0);
        let mut ahead = page.ahead().unwrap();
        let start = std::time::Instant::now();
        ahead.wheel_started(start);
        page.wheel_started_at(start);
        // Reverse over the deck after starting against the group's leading edge.
        // The group, not the deck, must still own the gesture.
        for (ms, y, delta, moved) in [(0, 10.0, -15.0, false), (10, 50.0, 40.0, true)] {
            let at = start + std::time::Duration::from_millis(ms);
            let mut by = [0.0; 2];
            by[axis] = delta;
            assert_eq!(ahead.wheel_turned(10.0, y, by, at), moved);
            ahead.apply(&mut scene);
            let predicted = picture_of(&page, &scene);
            assert_eq!(page.wheel_turned_at(10.0, y, by, Modifiers::default(), at), moved);
            let actual = page.scene(1.0);
            assert!(predicted == picture_of(&page, &actual), "axis {axis}, delta {delta}");
        }
        assert_eq!(page.evaluate("[outer.scrollTop,deck.scrollTop].join()").unwrap(), "0,0");
        page.click(10.0, 10.0);
        assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "80");
    }
}

#[test]
fn auto_marker_axis_chains_to_the_contained_outer_box_in_both_renderers() {
    let mut page = wheel_markers(
        "#outer {overscroll-behavior-y:contain}
         main::scroll-marker-group {writing-mode:vertical-lr; width:20px; height:40px;
                                    overscroll-behavior-block:none}",
        200.0,
    );
    let mut scene = page.scene(1.0);
    let mut ahead = page.ahead().unwrap();
    let start = std::time::Instant::now();
    ahead.wheel_started(start);
    page.wheel_started_at(start);
    // The vertical inline axis is auto. Both boxes are at their leading
    // boundary, so the outer box owns the reversal even over a marker.
    for (ms, dy, moved) in [(0, -10.0, false), (10, 12.0, true)] {
        let at = start + std::time::Duration::from_millis(ms);
        let by = [0.0, dy];
        assert_eq!(ahead.wheel_turned(10.0, 10.0, by, at), moved);
        ahead.apply(&mut scene);
        let predicted = picture_of(&page, &scene);
        assert_eq!(page.wheel_turned_at(10.0, 10.0, by, Modifiers::default(), at), moved);
        let actual = page.scene(1.0);
        assert!(predicted == picture_of(&page, &actual));
    }
    assert_eq!(page.evaluate("[outer.scrollTop,deck.scrollTop].join()").unwrap(), "12,0");
}

#[test]
fn marker_gesture_scrolls_ahead_without_mutating_the_page() {
    let mut page = wheel_markers("", 200.0);
    let mut scene = page.scene(1.0);
    let mut ahead = page.ahead().unwrap();
    let at = std::time::Instant::now();
    ahead.wheel_started(at);
    page.wheel_started_at(at);
    for y in [10.0, 50.0] {
        let by = [20.0, 0.0];
        let original = page.scene(1.0);
        let before = picture_of(&page, &original);
        assert!(ahead.wheel_turned(10.0, y, by, at));
        ahead.apply(&mut scene);
        let now = page.scene(1.0);
        assert!(before == picture_of(&page, &now));
        assert!(page.wheel_turned_at(10.0, y, by, Modifiers::default(), at));
        let now = page.scene(1.0);
        assert!(picture_of(&page, &scene) == picture_of(&page, &now));
    }
}

fn overflowing_markers() -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        r#"<!doctype html><style>
        body {margin:0}
        main {width:100px; height:50px; overflow:auto; scroll-marker-group:before tabs}
        main::scroll-marker-group {display:flex; width:60px; height:20px; overflow:hidden}
        main.small::scroll-marker-group {width:20px}
        main.snap::scroll-marker-group {scroll-snap-type:x mandatory}
        section {height:50px}
        section::scroll-marker {content:""; flex:none; width:20px; height:20px;
            background:red; scroll-snap-align:center}
        #third::scroll-marker {background:lime}
        #last::scroll-marker {background:blue}
        </style><main id=deck><section></section><section></section><section id=third></section>
        <section></section><section id=last></section></main>"#,
        None,
    );
    page.wait();
    page
}

#[test]
fn marker_reveal_tracks_scroll_and_resize_without_target_current_rules() {
    let mut page = overflowing_markers();
    page.evaluate("deck.scrollTop = 200").unwrap();
    assert_eq!(pixel(&mut page, 50, 10), [0, 0, 255, 255]);
    page.evaluate("deck.className = 'small'").unwrap();
    assert_eq!(pixel(&mut page, 10, 10), [0, 0, 255, 255]);
    assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "200");
    page.evaluate("deck.scrollTop = 100").unwrap();
    assert_eq!(pixel(&mut page, 10, 10), [0, 255, 0, 255]);
}

#[test]
fn marker_group_snaps_visible_marker_to_center_and_moves_hit_targets() {
    let mut page = overflowing_markers();
    page.evaluate("deck.className = 'snap'; deck.scrollTop = 100").unwrap();
    assert_eq!(pixel(&mut page, 30, 10), [0, 255, 0, 255]);
    page.click(50.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollTop").unwrap(), "150");
    assert_eq!(pixel(&mut page, 50, 10), [0, 0, 255, 255]);
}

#[test]
fn mixed_column_tabs_wrap_and_only_visit_the_active_panel() {
    let mut page = keyboard_columns("tabs", "");
    let color = "getComputedStyle(second,'::scroll-marker').backgroundColor";
    assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    assert_eq!(carousel_key(&mut page, "End", false), "deck");
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 255, 0)");
    assert_eq!(carousel_key(&mut page, "Tab", false), "b");
    assert_eq!(carousel_key(&mut page, "Tab", false), "end");
    assert_eq!(carousel_key(&mut page, "Tab", true), "b");
    assert_eq!(carousel_key(&mut page, "Tab", true), "deck");
    assert_eq!(carousel_key(&mut page, "ArrowRight", false), "deck");
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "0");
    assert_eq!(page.evaluate(color).unwrap(), "rgb(255, 0, 0)");
    carousel_key(&mut page, "ArrowLeft", false);
    assert_eq!(page.evaluate(color).unwrap(), "rgb(0, 255, 0)");
    carousel_key(&mut page, "Home", false);
    carousel_key(&mut page, "ArrowDown", false);
    carousel_key(&mut page, "ArrowRight", false);
    assert_eq!(carousel_key(&mut page, "Tab", false), "c");
    assert_eq!(carousel_key(&mut page, "Tab", false), "end");
}

#[test]
fn column_tab_keys_follow_inline_and_block_directions() {
    for (css, forward, back, position, offset) in [
        ("main {direction:rtl}", "ArrowLeft", "ArrowRight", "deck.scrollLeft", "-60"),
        (
            "main {writing-mode:vertical-rl; width:40px; height:120px}
          section {width:40px; height:auto}",
            "ArrowDown",
            "ArrowUp",
            "deck.scrollTop",
            "60",
        ),
        (
            "main::scroll-marker-group {writing-mode:vertical-rl}",
            "ArrowLeft",
            "ArrowRight",
            "deck.scrollLeft",
            "60",
        ),
    ] {
        let mut page = keyboard_columns("tabs", css);
        assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
        carousel_key(&mut page, "Home", false);
        assert_eq!(carousel_key(&mut page, forward, false), "deck");
        assert_eq!(page.evaluate(position).unwrap(), offset, "{css}");
        carousel_key(&mut page, back, false);
        assert_eq!(page.evaluate(position).unwrap(), "0", "{css}");
    }
}

#[test]
fn tab_focus_rechecks_carousel_interactivity_after_blur() {
    let mut page = keyboard_columns("tabs", "");
    page.evaluate(
        "let entries = 0; deck.onfocus = () => entries++;
         start.onblur = () => deck.style.interactivity = 'inert'",
    )
    .unwrap();
    carousel_key(&mut page, "Tab", false);
    assert_eq!(page.evaluate("entries").unwrap(), "0");
    assert_eq!(page.evaluate("document.activeElement === deck").unwrap(), "false");
}

fn fragmented_panels(mode: &str) -> Page {
    let mut page = keyboard_columns(mode, "");
    page.evaluate(
        "deck.className = '';
         const wrapper = document.createElement('article');
         wrapper.id = 'shared'; wrapper.tabIndex = 0;
         while (deck.firstChild) wrapper.appendChild(deck.firstChild);
         deck.appendChild(wrapper); start.focus()",
    )
    .unwrap();
    assert_eq!(page.evaluate("shared.getClientRects().length > 1").unwrap(), "true");
    page
}

#[test]
fn a_fragmented_tab_stop_belongs_to_each_column_it_occupies() {
    let mut page = fragmented_panels("tabs");
    assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    assert_eq!(carousel_key(&mut page, "ArrowRight", false), "deck");
    assert_eq!(carousel_key(&mut page, "Tab", false), "shared");
    assert_eq!(carousel_key(&mut page, "Tab", false), "b");
    assert_eq!(carousel_key(&mut page, "Tab", false), "end");
    assert_eq!(carousel_key(&mut page, "Tab", true), "b");
    assert_eq!(carousel_key(&mut page, "Tab", true), "shared");
    assert_eq!(carousel_key(&mut page, "Tab", true), "deck");
}

#[test]
fn column_links_resume_inside_a_continuing_wrapper() {
    let mut page = fragmented_panels("links");
    for _ in 0..3 {
        assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    }
    carousel_key(&mut page, "Enter", false);
    assert_eq!(carousel_key(&mut page, "Tab", false), "c");
}

#[test]
fn column_pointer_focus_continues_with_tab_keys() {
    let mut page = keyboard_columns("tabs", "");
    page.click(30.0, 10.0);
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "deck");
    assert_eq!(page.evaluate("deck.matches(':focus-visible')").unwrap(), "false");
    page.evaluate("let ring; deck.onkeydown = () => ring = deck.matches(':focus-visible')").unwrap();
    assert_eq!(carousel_key(&mut page, "ArrowRight", false), "deck");
    assert_eq!(page.evaluate("ring").unwrap(), "true");
    assert_eq!(carousel_key(&mut page, "Tab", false), "c");
}

#[test]
fn column_navigation_rechecks_mode_and_group_inertness() {
    let mut page = keyboard_columns("links", "main.off::scroll-marker-group {interactivity:inert}");
    for _ in 0..2 {
        assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    }
    page.evaluate("deck.style.scrollMarkerGroup='before tabs'").unwrap();
    // Links traversal did not activate the second marker. Tabs start at the selected first one.
    carousel_key(&mut page, "ArrowRight", false);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "60");
    page.evaluate("deck.classList.add('off')").unwrap();
    carousel_key(&mut page, "Home", false);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "60");
    assert_eq!(carousel_key(&mut page, "Tab", false), "a");
}

#[test]
fn column_activation_respects_blur_and_focus_mutations() {
    let mut page = keyboard_columns("links", "");
    page.evaluate("deck.onblur=()=>end.focus()").unwrap();
    carousel_key(&mut page, "Tab", false);
    carousel_key(&mut page, "Tab", false);
    assert_eq!(carousel_key(&mut page, "Enter", false), "end");
    assert_eq!(carousel_key(&mut page, "Tab", false), "start");

    let mut page = keyboard_columns("tabs", "");
    page.evaluate("deck.onfocus=()=>second.remove()").unwrap();
    page.click(30.0, 10.0);
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "0");
    page.evaluate("deck.onfocus=null; start.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    page.evaluate("deck.onkeydown=()=>deck.remove()").unwrap();
    carousel_key(&mut page, "ArrowRight", false);
    assert_eq!(carousel_key(&mut page, "Tab", false), "end");
}

#[test]
fn changed_column_focus_does_not_transfer_activation() {
    let mut page = keyboard_columns("links", "");
    for _ in 0..2 {
        assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    }
    page.evaluate("deck.onkeydown=()=>second.remove()").unwrap();
    assert_eq!(carousel_key(&mut page, "Enter", false), "deck");
    assert_eq!(page.evaluate("deck.scrollLeft").unwrap(), "0");
    page.evaluate("deck.onkeydown=null; start.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    page.evaluate("let hits=0; end.onclick=()=>hits++; deck.onkeydown=()=>end.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Enter", false), "end");
    assert_eq!(page.evaluate("hits").unwrap(), "0");
    page.evaluate("deck.onkeydown=null; start.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "deck");
    page.evaluate("deck.style.scrollMarkerGroup='none'").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "a");
}

#[test]
fn carousel_marker_group_follows_live_placement_around_grid_order() {
    let mut page = Page::new(700.0, 600.0);
    page.load_html(
        r#"<style>
        main {display:grid; grid-auto-flow:column; width:120px; height:100px;
              overflow-x:auto; reading-flow:grid-order; scroll-marker-group:before}
        main div {width:100px; height:100px}
        main div::scroll-marker {content:"*"}
        .off div::scroll-marker {content:none}
        </style>
        <button id=start>Start</button>
        <main id=panel>
          <div id=a tabindex=0 style="order:2"></div>
          <div id=b tabindex=0 style="order:3"></div>
          <div id=c tabindex=0 style="order:1"></div>
        </main><button id=end>End</button>"#,
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("getComputedStyle(a,'::scroll-marker').content").unwrap(), "\"*\"");
    page.evaluate("start.focus()").unwrap();
    // The default mode is links. All three markers expose the same DOM
    // focus anchor, followed by the slides in grid reading order.
    for expected in ["panel", "panel", "panel", "c", "a", "b", "end"] {
        assert_eq!(carousel_key(&mut page, "Tab", false), expected);
    }
    for expected in ["b", "a", "c", "panel", "panel", "panel", "start"] {
        assert_eq!(carousel_key(&mut page, "Tab", true), expected);
    }
    page.evaluate("panel.style.scrollMarkerGroup='after'").unwrap();
    for expected in ["c", "a", "b", "panel", "panel", "panel", "end"] {
        assert_eq!(carousel_key(&mut page, "Tab", false), expected);
    }
    page.evaluate("panel.className='off'").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", true), "b");
}

#[test]
fn carousel_marker_modes_navigate_targets_and_active_panel() {
    let mut page = Page::new(700.0, 600.0);
    page.load_html(
        r#"<style>
        main {height:60px; overflow:auto; scroll-marker-group:before links}
        section {height:60px}
        section::scroll-marker {content:"*"}
        </style>
        <button id=start>Start</button>
        <main id=panel>
          <section><button id=a>A</button></section>
          <section><button id=b>B</button></section>
          <section><button id=c>C</button></section>
        </main><button id=end>End</button>"#,
        None,
    );
    page.wait();
    page.evaluate("start.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "panel");
    assert_eq!(carousel_key(&mut page, "Tab", false), "panel");
    carousel_key(&mut page, "Enter", false);
    assert_eq!(page.evaluate("panel.scrollTop > 0").unwrap(), "true");
    assert_eq!(carousel_key(&mut page, "Tab", false), "b");
    page.evaluate("panel.style.scrollMarkerGroup='before tabs'; panel.scrollTop=0; start.focus()").unwrap();
    assert_eq!(carousel_key(&mut page, "Tab", false), "panel");
    assert_eq!(carousel_key(&mut page, "ArrowDown", false), "panel");
    assert_eq!(carousel_key(&mut page, "Tab", false), "b");
    assert_eq!(carousel_key(&mut page, "Tab", false), "end");
}

#[test]
fn keyboard_scroll_regions_follow_overflow_and_child_focusability() {
    let mut page = Page::new(700.0, 600.0);
    page.load_html(
        r#"<button id=start>Start</button>
        <div id=panel style="height:40px;overflow:scroll"><div id=item style="height:25px"></div></div>
        <button id=end>End</button>"#,
        None,
    );
    page.wait();
    let press = |page: &mut Page, shift| {
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        page.evaluate("document.activeElement.id").unwrap()
    };
    let focus = "start.focus(); panel.focus(); document.activeElement.id";
    assert_eq!(page.evaluate(focus).unwrap(), "start");
    page.evaluate("item.style.height='120px'").unwrap();
    assert_eq!(page.evaluate(focus).unwrap(), "panel");
    assert_eq!(page.evaluate("panel.tabIndex").unwrap(), "-1");
    assert_eq!(press(&mut page, false), "end");
    assert_eq!(press(&mut page, true), "panel");
    page.evaluate("item.innerHTML='<button id=child>Go</button>'; panel.style.overflow='auto'").unwrap();
    assert_eq!(page.evaluate(focus).unwrap(), "panel");
    page.evaluate("start.focus()").unwrap();
    assert_eq!(press(&mut page, false), "child");
    assert_eq!(press(&mut page, true), "start");
    page.evaluate("child.disabled=true").unwrap();
    assert_eq!(press(&mut page, false), "panel");
    for mode in ["hidden", "clip"] {
        page.evaluate(&format!("panel.style.overflow='{mode}'")).unwrap();
        assert_eq!(page.evaluate(focus).unwrap(), "start");
        assert_eq!(press(&mut page, false), "end");
    }
}

#[test]
fn reading_order_tracks_live_layout_without_moving_controls() {
    let mut page = Page::new(700.0, 600.0);
    page.load_html(
        r#"<button id=start>Start</button>
        <div id=box style="display:flex; flex-direction:row-reverse; reading-flow:flex-visual">
          <input id=a tabindex=1><select id=b style="reading-order:calc(-1.5)"></select>
          <textarea id=c></textarea><a href='#' id=d>Next</a>
        </div><button id=end>End</button>"#,
        None,
    );
    page.wait();
    let press = |page: &mut Page, shift| {
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        page.evaluate("document.activeElement.id").unwrap()
    };
    assert_eq!(page.evaluate("getComputedStyle(b).readingOrder").unwrap(), "-1");
    page.evaluate("start.focus(); window.leftBefore = a.getBoundingClientRect().left").unwrap();
    for expected in ["b", "d", "c", "a", "end"] {
        assert_eq!(press(&mut page, false), expected);
    }
    page.evaluate("box.style.readingFlow = 'source-order'; c.style.readingOrder = '-2'").unwrap();
    assert_eq!(page.evaluate("a.getBoundingClientRect().left === leftBefore").unwrap(), "true");
    for expected in ["d", "a", "b", "c", "start"] {
        assert_eq!(press(&mut page, true), expected);
    }
}

#[test]
fn grid_lanes_reads_overlapping_spanner_through_its_second_lane() {
    for (axis, size, cross) in [("column", "block", "inline"), ("row", "inline", "block")] {
        let mut page = Page::new(700.0, 600.0);
        page.load_html(
            &format!(
                r#"<style>
                main {{ display:grid-lanes; reading-flow:grid-lanes-flow; place-content:start;
                        grid-template-{axis}s:repeat(3,60px); {cross}-size:180px }}
                div {{ {size}-size:20px }}
                </style>
                <div id=before tabindex=0></div>
                <main>
                  <div id=a tabindex=0 style="grid-{axis}:1"></div>
                  <div id=b tabindex=0 style="grid-{axis}:1; {size}-size:100px"></div>
                  <div id=s tabindex=0 style="grid-{axis}:1/span 2; margin-{size}-start:-100px"></div>
                  <div id=c tabindex=0 style="grid-{axis}:3"></div>
                  <div id=d tabindex=0 style="grid-{axis}:3"></div>
                  <div id=e tabindex=0 style="grid-{axis}:2"></div>
                </main>
                <div id=after tabindex=0></div>"#
            ),
            None,
        );
        page.wait();
        page.evaluate("document.getElementById('before').focus()").unwrap();
        for shift in [false, true] {
            let modifiers = Modifiers { shift, ..Modifiers::default() };
            let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
            let order = if shift {
                ["e", "b", "d", "c", "s", "a", "before"]
            } else {
                ["a", "s", "c", "d", "b", "e", "after"]
            };
            for expected in order {
                page.key_pressed(&key);
                page.key_released(&key);
                assert_eq!(page.evaluate("document.activeElement.id").unwrap(), expected, "{axis}");
            }
        }
    }
}

#[test]
fn tab_moves_through_nested_frames_in_both_directions() {
    let mut page = Page::new(700.0, 600.0);
    let html = r#"
        <input id=first>
        <iframe hidden srcdoc="<input id=hidden>"></iframe>
        <iframe inert srcdoc="<input id=inert>"></iframe>
        <iframe tabindex="-1" srcdoc="<input id=skipped>"></iframe>
        <iframe id=outer srcdoc="
            <button id=last>OK</button>
            <input id=high tabindex=1>
            <iframe id=nested tabindex=2 srcdoc='<input id=deep>'></iframe>
        "></iframe>
        <iframe id=empty srcdoc="<p>Text only</p>"></iframe>
        <input id=after>
    "#;
    page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
    page.wait();
    let press = |page: &mut Page, shift| {
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        page.evaluate(
            "(() => { let el = document.activeElement, path = [];
             while (el?.id) { path.push(el.id); el = el.contentDocument?.activeElement }
             return path.join('/') })()",
        )
        .unwrap()
    };
    let order = ["first", "outer/high", "outer/nested/deep", "outer/last", "empty", "after"];
    for expected in order {
        assert_eq!(press(&mut page, false), expected);
    }
    for expected in order.iter().rev().skip(1) {
        assert_eq!(press(&mut page, true), *expected);
    }
}

#[test]
fn tab_uses_slot_order_without_stopping_on_the_insertion_points() {
    let html = "<input id=before><div id=host><input id=second slot=b><input id=first slot=a></div>\
        <input id=after>";
    let setup = "const root=host.attachShadow({mode:'open'});
        root.innerHTML='<slot tabindex=2 name=b></slot><slot tabindex=1 name=a></slot>'";
    check_tab_after(html, &format!("{setup}; first.focus()"), "before", "second");
    check_tab_after(html, &format!("{setup}; second.focus()"), "first", "after");
    let mut page = Page::new(500.0, 400.0);
    page.load_html("<div id=wrap tabindex=0 style='display:contents'>Settings</div>", None);
    assert_eq!(page.evaluate("wrap.focus(); document.activeElement.id").unwrap(), "wrap");
}

#[test]
fn boxes_around_a_modal_dialog_do_not_hold_what_is_fixed_in_it() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html(
        "<style>body {margin:0} #around {margin:60px} #f {position:fixed;top:5px;left:7px;width:9px;height:9px}
         #d {transform:none}</style>
         <div id=around><dialog id=d>Text<div id=f></div></dialog></div>",
        None,
    );
    page.evaluate("d.showModal()").unwrap();
    let place = "(r => [r.x, r.y].join())(f.getBoundingClientRect())";
    for style in
        ["", "contain: layout", "transform: translate(30px, 40px)", "will-change: transform", "scale: 1"]
    {
        page.evaluate(&format!("around.style = '{style}'")).unwrap();
        assert_eq!(page.evaluate(place).unwrap(), "7,5", "{style}");
    }
    // The dialog itself still does.
    page.evaluate("d.style = 'transform: translate(0); margin: 0; border: 0; inset: 20px auto auto 10px'")
        .unwrap();
    assert_eq!(page.evaluate(place).unwrap(), "17,25");
}

#[test]
fn backdrops_have_nothing_in_them() {
    let mut page = Page::new(100.0, 50.0);
    page.load_html(
        "<style>#d {left:0;margin:0;border:0;padding:0;width:9px;height:9px} #d::backdrop {
         content:'MMMMMMMM';background:#00f;color:#f00;font:40px/50px sans-serif}</style><dialog id=d></dialog>",
        None,
    );
    page.evaluate("d.showModal()").unwrap();
    page.wait();
    let mut pixels = vec![0; 100 * 50 * 4];
    assert!(page.render(&mut pixels, 100, 50, 1.0));
    assert!(pixels.as_chunks::<4>().0.iter().skip(50 * 100 / 2).all(|pixel| pixel[0] == 0));
}

#[test]
fn what_shows_on_top_always_has_a_box() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html(
        "<style>#d,#d::backdrop {display:contents} #d {width:90px;height:40px;padding:0;border:0}</style>
         <dialog id=d></dialog>",
        None,
    );
    let displays = "[getComputedStyle(d), getComputedStyle(d, '::backdrop')].map(s => s.display).join()";
    page.evaluate("d.showModal()").unwrap();
    assert_eq!(page.evaluate(displays).unwrap(), "block,block");
    assert_eq!(page.evaluate("[d.offsetWidth, d.offsetHeight].join()").unwrap(), "90,40");
    page.evaluate("d.close()").unwrap();
    assert_eq!(page.evaluate("getComputedStyle(d).display").unwrap(), "contents");
}

#[test]
fn a_custom_field_can_find_a_form_parsed_after_its_upgrade() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html(
        "<address-field form=contact></address-field><script>
         const seen = [];
         customElements.define('address-field', class extends HTMLElement {
            static formAssociated = true;
            connectedCallback() { seen.push('connected') }
            formAssociatedCallback(form) { seen.push(form?.id || 'none') }
         });
         seen.push('script');
         </script><form id=contact></form><script>seen.push('done')</script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("seen.join()").unwrap(), "connected,script,contact,done");
}

#[test]
fn defining_a_component_reveals_its_editor_for_keyboard_input() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html(
        "<style>my-editor:not(:defined), my-editor:defined + span {display:none}</style>\
         <button id=start>Start</button><my-editor><input id=edit></my-editor><span id=wait>Loading</span>",
        None,
    );
    assert!(page.element_rect("edit").is_none());
    assert!(page.element_rect("wait").is_some());
    page.evaluate("start.focus(); customElements.define('my-editor', class extends HTMLElement {})").unwrap();
    assert!(page.element_rect("edit").is_some());
    assert!(page.element_rect("wait").is_none());
    let tab = Key { key: "Tab".into(), ..Key::default() };
    page.key_pressed(&tab);
    page.key_released(&tab);
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "edit");
}

#[test]
fn label_focus_forwards_only_if_the_label_cannot_take_focus() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html(
        "<label id=titleText for=field>Address</label><input id=field>\
         <label id=wrap tabindex=''><span><input id=inner></span></label>",
        None,
    );
    let setup = "const ids = [];
        function visit(label) { label.focus({focusVisible:true}); ids.push(document.activeElement.id) }
        visit(titleText); visit(wrap); wrap.tabIndex=-1; visit(wrap);
        titleText.tabIndex=0; visit(titleText);
        titleText.hidden=true; visit(titleText);
        wrap.removeAttribute('tabindex'); inner.disabled=true; visit(wrap);
        titleText.htmlFor='missing'; visit(titleText);
        ids.join()";
    assert_eq!(page.evaluate(setup).unwrap(), "field,inner,wrap,titleText,field,field,field");
}

#[test]
fn a_slot_with_its_own_box_can_be_a_tab_stop_before_its_contents() {
    let html = "<input id=before><div id=host><input id=field></div><input id=after>";
    let setup = "const root=host.attachShadow({mode:'open'});
        root.innerHTML='<style>slot { display:inline-block }</style><slot tabindex=0></slot>'";
    check_tab_after(html, &format!("{setup}; before.focus()"), "after", "host");
    check_tab_after(html, &format!("{setup}; field.focus()"), "host", "after");
    let change = format!("{setup}; field.focus(); root.lastChild.style.display='contents'");
    check_tab_after(html, &change, "before", "after");
}

#[test]
fn a_delegating_host_blurs_its_shadow_editor_but_not_slotted_fields() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html("<div id=host><input id=light></div>", None);
    let setup = "const root=host.attachShadow({mode:'open',delegatesFocus:true});
        root.innerHTML='<span></span><slot></slot>';
        const inner=root.firstChild.attachShadow({mode:'closed',delegatesFocus:true});
        inner.innerHTML='<input>'; let count=0;
        inner.firstChild.onblur=()=>count++;
        host.focus(); [document.activeElement===host,inner.activeElement===inner.firstChild].join()";
    assert_eq!(page.evaluate(setup).unwrap(), "true,true");
    let blur =
        "host.blur(); host.blur(); [document.activeElement===document.body,!root.activeElement,count].join()";
    assert_eq!(page.evaluate(blur).unwrap(), "true,true,1");
    assert_eq!(page.evaluate("light.focus(); host.blur(); document.activeElement.id").unwrap(), "light");
}

#[test]
fn blurring_a_component_in_an_iframe_leaves_the_frame_active() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html("<iframe id=f srcdoc='<div></div>'></iframe>", None);
    page.wait();
    let setup = "const d=f.contentDocument, host=d.querySelector('div');
        const root=host.attachShadow({mode:'open',delegatesFocus:true});
        root.innerHTML='<input>'; host.focus(); host.blur();
        [document.activeElement===f,d.activeElement===d.body,!root.activeElement].join()";
    assert_eq!(page.evaluate(setup).unwrap(), "true,true,true");
}

#[test]
fn clicks_in_delegating_components_focus_the_field_without_moving_its_caret() {
    for display in ["block", "contents"] {
        let mut page = Page::new(600.0, 400.0);
        let html = format!(
            "<div id=host tabindex=0 style='display:{display}'><span id=here>Account</span>\
             <input id=light></div>"
        );
        page.load_html(&html, None);
        let setup = "const root=host.attachShadow({mode:'open',delegatesFocus:true});
            root.innerHTML='<slot></slot><input value=draft>'; const field=root.lastChild;
            field.setSelectionRange(1,3)";
        page.evaluate(setup).unwrap();
        page.wait();
        click_here(&mut page);
        let state = "[document.activeElement===host,root.activeElement===field,field.selectionStart,field.selectionEnd].join()";
        assert_eq!(page.evaluate(state).unwrap(), "true,true,1,3", "{display}");
        type_text(&mut page, "o");
        assert_eq!(page.evaluate("field.value").unwrap(), "doft");
        let pos = page.evaluate("const a=light.getBoundingClientRect(); [a.x+3,a.y+3].join()").unwrap();
        let (x, y) = pos.split_once(',').unwrap();
        page.click(x.parse().unwrap(), y.parse().unwrap());
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "light");
    }
}

#[test]
fn a_click_on_component_text_can_focus_a_select_without_opening_it() {
    let mut page = Page::new(500.0, 400.0);
    page.load_html("<div id=host></div>", None);
    page.evaluate(
        "const root=host.attachShadow({mode:'open',delegatesFocus:true});
         root.innerHTML='<span>City</span><select><option>Paris<option>Oslo</select>';
         const here=root.firstChild; 0",
    )
    .unwrap();
    page.wait();
    click_here(&mut page);
    assert_eq!(page.evaluate("root.activeElement===root.lastChild").unwrap(), "true");
    assert!(page.choice_request().is_none());
}

#[test]
fn tab_continues_at_the_click_inside_a_focused_panel() {
    let html = "<button id=above>Above</button><section id=panel tabindex=0>\
        <button id=prev>Previous</button><span id=here>Help</span><input id=next>\
        </section><button id=below>Below</button>";
    for (change, previous, next) in [
        ("", "prev", "next"),
        ("here.remove()", "prev", "next"),
        ("prev.remove()", "above", "next"),
        ("next.remove()", "prev", "below"),
        ("panel.moveBefore(here, prev)", "above", "prev"),
        ("next.focus()", "prev", "below"),
    ] {
        check_tab_after_click(html, change, previous, next);
    }
}

#[test]
fn a_click_in_a_numbered_control_preserves_its_place_in_the_tab_order() {
    let html = "<input tabindex=1 id=prev><input tabindex=2 id=other>\
        <div tabindex=1 id=panel><span id=here>Pick a setting</span></div>\
        <input tabindex=2 id=last><input id=next tabindex=1>";
    check_tab_after_click(html, "", "prev", "next");
}

#[test]
fn clicking_inside_a_panel_respects_focus_chosen_by_its_listener() {
    let html = "<input id=prev><input id=correct><input id=next>\
        <div tabindex=0 id=panel onfocus='correct.focus()'><span id=here>Help</span></div>";
    check_tab_after_click(html, "correct.blur()", "prev", "next");
}

#[test]
fn redirected_clicks_do_not_select_text_or_open_a_picker_in_the_old_control() {
    for control in [
        "<input id=here value=hello>",
        "<textarea id=here>hello</textarea>",
        "<select id=here><option>London<option>Paris</select>",
    ] {
        let mut page = Page::new(720.0, 600.0);
        page.load_html(&format!("{control}<input id=other>"), None);
        page.wait();
        page.evaluate("here.onfocus=()=>other.focus(); here.setSelectionRange?.(2,4); 0").unwrap();
        click_here(&mut page);
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "other");
        assert!(page.choice_request().is_none());
        let state = "here.tagName==='SELECT' ? here.selectedIndex : here.selectionEnd-here.selectionStart";
        let expected = if control.starts_with("<select") { "0" } else { "2" };
        assert_eq!(page.evaluate(state).unwrap(), expected, "{control}");
    }
}

fn click_here(page: &mut Page) {
    let pos = page.evaluate("const r=here.getBoundingClientRect(); [r.x+3,r.y+3].join()").unwrap();
    let (x, y) = pos.split_once(',').unwrap();
    page.click(x.parse().unwrap(), y.parse().unwrap());
}

#[track_caller]
fn check_tab_after_click(html: &str, change: &str, previous: &str, next: &str) {
    check_tab(html, change, previous, next, click_here);
}

#[test]
fn tab_resumes_where_a_control_or_its_container_was_removed() {
    for (html, change) in [
        ("<input id=edit>", "edit.focus(); edit.remove()"),
        ("<section id=row><button id=edit>Edit</button></section>", "edit.focus(); row.remove()"),
        ("<section id=row><input id=edit></section>", "edit.focus(); edit.remove(); row.remove()"),
        ("<input id=edit>", "edit.focus(); edit.blur(); edit.remove()"),
        (
            "<iframe id=child srcdoc='<input>'></iframe>",
            "child.contentDocument.querySelector('input').focus(); child.remove()",
        ),
        (
            "<div id=host></div>",
            "const root=host.attachShadow({mode:'open'}); root.innerHTML='<input>'; \
             root.firstChild.focus(); root.firstChild.remove()",
        ),
        (
            "<div id=host></div>",
            "const root=host.attachShadow({mode:'open'}); root.innerHTML='<input>'; \
             root.firstChild.focus(); host.remove()",
        ),
    ] {
        let html = format!(
            "<button id=first>First</button><button id=prev>Previous</button>{html}\
             <button id=next>Next</button><button id=last>Last</button>"
        );
        check_tab_after(&html, change, "prev", "next");
    }
}

#[test]
fn tab_uses_the_current_neighbors_of_a_removed_control() {
    let html = "<button id=first>First</button><div id=prior><input id=prev></div>\
        <button id=left></button><input id=edit><button id=right></button>\
        <input id=next><div id=end></div><button id=last>Last</button>";
    for (update, previous, next) in [
        ("left.remove(); right.remove()", "prev", "next"),
        ("end.moveBefore(left, null); end.moveBefore(right, null)", "prev", "next"),
        (
            "right.remove(); left.remove(); prior.insertAdjacentHTML('beforeend','<input id=added>')",
            "added",
            "next",
        ),
        (
            "left.remove(); right.replaceWith(Object.assign(document.createElement('input'),{id:'replacement'}))",
            "prev",
            "replacement",
        ),
        ("left.remove(); right.remove(); next.focus()", "prev", "last"),
    ] {
        let change = format!("edit.focus(); edit.remove(); {update}");
        check_tab_after(html, &change, previous, next);
    }
}

#[test]
fn removing_a_slotted_input_preserves_its_place_in_the_rendered_order() {
    let html = "<button id=first>First</button><div id=host>\
        <button id=next slot=c></button><div slot=b id=row><input id=edit></div>\
        <button id=prev slot=a></button></div><button id=last>Last</button>";
    let change = "host.attachShadow({mode:'open'}).innerHTML = '<slot name=a></slot><slot name=b></slot><slot name=c></slot>';
        edit.focus(); row.remove()";
    check_tab_after(html, change, "prev", "next");
}

#[track_caller]
fn check_tab_after(html: &str, change: &str, previous: &str, next: &str) {
    check_tab(html, change, previous, next, |_| {});
}

#[track_caller]
fn check_tab(html: &str, change: &str, previous: &str, next: &str, setup: fn(&mut Page)) {
    for (shift, expected) in [(false, next), (true, previous)] {
        let mut page = Page::new(720.0, 600.0);
        page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
        page.wait();
        setup(&mut page);
        page.evaluate(&format!("{change}; ''")).unwrap();
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let key = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), expected, "{change}, shift={shift}");
    }
}

#[test]
fn focus_events_belong_to_their_own_document() {
    let mut page = Page::new(500.0, 400.0);
    let html = r#"<input id=main><iframe id=frame srcdoc="<input id=a><input id=b>"></iframe>"#;
    page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
    page.wait();
    let script = "
        const child = frame.contentWindow, log = [];
        for (const w of [window, child]) {
            for (const kind of ['focus', 'blur']) w.document.addEventListener(kind, e => {
                if (e.view !== w || !(e instanceof w.FocusEvent)) log.push('wrong window');
                log.push([e.type, e.target.id, e.relatedTarget?.id || '-'].join(':'));
            }, true);
        }
        main.focus();
        child.document.getElementById('a').focus();
        child.document.getElementById('b').focus();
        main.focus();
        log.join(',')";
    assert_eq!(
        page.evaluate(script).unwrap(),
        "focus:main:-,blur:main:-,focus:a:-,blur:a:b,focus:b:a,blur:b:-,focus:main:-"
    );
}

#[test]
fn fragment_scroll_and_focus_choose_the_same_spelling_and_element() {
    let mut page = Page::new(400.0, 200.0);
    let html = "<!doctype html><body style='height:2200px'>
        <a name='café' style='position:absolute;top:300px'>Earlier anchor</a>
        <div id='café' tabindex=-1 style='position:absolute;top:900px'>ID</div>
        <a name='a%20b' id=literal tabindex=-1 style='position:absolute;top:1200px'>Literal</a>
        <div id='a b' tabindex=-1 style='position:absolute;top:1500px'>Decoded</div>";
    page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
    for (fragment, expected) in [("caf%C3%A9", "café:900"), ("a%20b", "literal:1200")] {
        let script = format!("location.hash='{fragment}'; document.activeElement.id + ':' + scrollY");
        assert_eq!(page.evaluate(&script).unwrap(), expected);
    }
}

#[test]
fn tab_from_a_fragment_outside_tab_order_uses_the_nearest_tree_neighbors() {
    for target in [
        "<h2 id=section>Heading</h2>",
        "<a name=section>Named anchor</a>",
        "<h2 id=section tabindex=-1>Focusable heading</h2>",
    ] {
        let html = format!(
            "<button id=old>Old</button><input id=prev tabindex=2><button disabled>Skip</button>\
             {target}<section inert><input></section><input id=next tabindex=1><button id=tail>Tail</button>"
        );
        check_tab_after(&html, "old.focus(); location.hash='section'", "prev", "next");
    }
}

#[test]
fn empty_and_encoded_top_fragments_go_to_the_start_unless_top_is_an_id() {
    let mut page = Page::new(400.0, 200.0);
    let html = "<!doctype html><body style='height:2200px'>
        <div id='' style='position:absolute;top:700px'>Empty</div>
        <div id='top' style='position:absolute;top:1200px'>Named top</div>";
    page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
    for (fragment, expected) in [("%74op", "1200"), ("%54oP", "0"), ("#", "0")] {
        let script = format!("scrollTo(0,500); location.hash='{fragment}'; scrollY");
        assert_eq!(page.evaluate(&script).unwrap(), expected, "{fragment}");
    }
}

#[test]
fn tab_from_a_heading_uses_tree_neighbors_then_the_live_reading_flow() {
    let html = "<div style='reading-flow:source-order'>\
        <button id=prev>Previous</button><h2 id=section>Section</h2>\
        <button id=next style='reading-order:-1'>Next</button><button id=tail>Tail</button></div>";
    for (shift, expected) in [(false, ["next", "prev"]), (true, ["prev", "next"])] {
        let mut page = Page::new(720.0, 600.0);
        page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
        page.wait();
        page.evaluate("location.hash='section'").unwrap();
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let tab = Key { key: "Tab".into(), modifiers, ..Key::default() };
        for id in expected {
            page.key_pressed(&tab);
            page.key_released(&tab);
            assert_eq!(page.evaluate("document.activeElement.id").unwrap(), id);
        }
    }
}

#[test]
fn anchor_navigation_recognizes_implicit_scroll_stops_in_reading_scopes() {
    let html = "<div style='reading-flow:source-order'>\
        <button id=prev>Previous</button>\
        <div id=panel style='height:40px;overflow:auto'><div style='height:200px'>Text</div></div>\
        <button id=next style='reading-order:-1'>Next</button></div><button id=end>End</button>";
    check_tab_after(html, "location.hash='panel'", "prev", "end");
    let html = "<div id=prev style='height:40px;overflow:auto'><div style='height:200px'>A</div></div>\
        <h2 id=section>Section</h2>\
        <div id=next style='height:40px;overflow:auto'><div style='height:200px'>B</div></div>";
    check_tab_after(html, "location.hash='section'", "prev", "next");
}

#[test]
fn tab_from_a_sequential_fragment_keeps_numbered_order() {
    let html = "<input id=prev tabindex=1><button>Before</button><input id=target tabindex=2>\
        <button>After</button><input id=next tabindex=3>";
    check_tab_after(html, "location.hash='target'", "prev", "next");
}

#[test]
fn tab_from_an_anchor_enters_neighboring_frames_in_their_own_order() {
    let html = "<button>Above</button>\
        <iframe id=prev tabindex=2 srcdoc='<input id=last><input id=first tabindex=1>'></iframe>\
        <h2 id=section>Section</h2>\
        <iframe id=next tabindex=1 srcdoc='<input id=last><input id=first tabindex=1>'></iframe>\
        <button>Below</button>";
    for (shift, expected) in [(false, "next/first"), (true, "prev/last")] {
        let mut page = Page::new(720.0, 600.0);
        page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
        page.wait();
        page.evaluate("location.hash='section'").unwrap();
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        let tab = Key { key: "Tab".into(), modifiers, ..Key::default() };
        page.key_pressed(&tab);
        page.key_released(&tab);
        let active = "const f=document.activeElement; f.id+'/'+f.contentDocument.activeElement.id";
        assert_eq!(page.evaluate(active).unwrap(), expected);
    }
}

#[test]
fn fragment_tab_uses_live_shadow_tree_order_then_resumes_sequential_order() {
    let html = "<button id=above>Above</button><main id=section><div id=host></div></main>\
        <input id=next tabindex=2><button id=tail>Tail</button>";
    let mut page = Page::new(500.0, 300.0);
    page.load_html(html, Some(Url::parse("https://example.org/").unwrap()));
    page.wait();
    page.evaluate(
        "location.hash='section'; const root=host.attachShadow({mode:'open'});
         root.innerHTML='<input id=first tabindex=3><input id=second tabindex=1>'; 0",
    )
    .unwrap();
    let tab = Key { key: "Tab".into(), ..Key::default() };
    page.key_pressed(&tab);
    page.key_released(&tab);
    assert_eq!(page.evaluate("root.activeElement.id").unwrap(), "first");
    page.key_pressed(&tab);
    page.key_released(&tab);
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "tail");
}

#[test]
fn links_that_skip_something_do_so_for_the_keyboard() {
    let mut page = Page::new(400.0, 300.0);
    let html = "<a id=skip href=#main>Skip</a><a id=menu href=x>Menu</a><div id=main><p>Text</p>
        <a id=first href=y>First</a></div><a id=last href=z>Last</a><h2 id=end tabindex=-1>End</h2>";
    page.load_html(html, Some(Url::parse("http://a.test/").unwrap()));
    let press = |page: &mut Page, key: &str, shift: bool| {
        let modifiers = Modifiers { shift, ..Modifiers::default() };
        page.key_pressed(&Key { key: key.into(), modifiers, ..Key::default() });
        page.evaluate("document.activeElement.id").unwrap()
    };
    assert_eq!(press(&mut page, "Tab", false), "skip");
    press(&mut page, "Enter", false);
    page.wait();
    // The part itself cannot have the focus, but what comes after it can.
    assert_eq!(page.evaluate("[location.hash, document.activeElement.id].join()").unwrap(), "#main,");
    assert_eq!(press(&mut page, "Tab", false), "first");
    // Where something had the focus is also a place to go on from.
    page.evaluate("document.activeElement.blur(); ''").unwrap();
    assert_eq!(press(&mut page, "Tab", false), "last");
    page.evaluate("location.hash = 'end'; ''").unwrap();
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "end");
    assert_eq!(press(&mut page, "Tab", true), "last");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn history_shortcuts_leave_the_caret_alone_unless_cancelled() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html("<input id=q value=abcdef>", None);
    page.wait();
    page.evaluate("q.focus(); q.setSelectionRange(3,3)").unwrap();
    let press = |page: &mut Page, key: &str, alt| {
        let modifiers = Modifiers { alt, ..Modifiers::default() };
        page.key_pressed(&Key { key: key.into(), modifiers, ..Key::default() })
    };
    for key in ["ArrowLeft", "ArrowRight"] {
        assert!(press(&mut page, key, true));
        assert_eq!(page.evaluate("q.selectionStart").unwrap(), "3");
    }
    assert!(!press(&mut page, "ArrowLeft", false));
    assert_eq!(page.evaluate("q.selectionStart").unwrap(), "2");
    page.evaluate("q.onkeydown = e => e.preventDefault(); 0").unwrap();
    assert!(!press(&mut page, "ArrowRight", true));
    assert_eq!(page.evaluate("q.selectionStart").unwrap(), "2");
}

#[test]
fn pages_have_keys_for_what_is_in_them() {
    let mut page = Page::new(400.0, 300.0);
    let html = "<button accesskey='s x' onclick='this.title += 1'>Save</button><input id=q accesskey=Q>
        <a id=one href=#1 accesskey=m>1</a><a id=two href=#2 accesskey=m>2</a>
        <button accesskey=h hidden onclick='document.title = 1'>Hidden</button><p accesskey=long id=p>";
    page.load_html(html, None);
    page.wait();
    let is_mac = cfg!(target_os = "macos");
    let press = |page: &mut Page, letter: &str| {
        let modifiers = Modifiers { alt: true, control: is_mac, ..Modifiers::default() };
        let code = format!("Key{}", letter.to_uppercase());
        page.key_pressed(&Key { key: letter.into(), code, modifiers, ..Key::default() })
    };
    assert!(!press(&mut page, "s"));
    let script =
        "const save = document.querySelector('button'); save.title + (document.activeElement == save)";
    assert_eq!(page.evaluate(script).unwrap(), "1true");
    press(&mut page, "q");
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "q");
    // One key for more than one thing only goes from one to the next.
    for id in ["one", "two", "one"] {
        press(&mut page, "m");
        assert_eq!(page.evaluate("document.activeElement.id + location.hash").unwrap(), id);
    }
    // Others are still for the browser.
    assert!(press(&mut page, "h") && press(&mut page, "z"));
    let labels = page.evaluate("[q.accessKeyLabel, p.accessKeyLabel].join()").unwrap();
    assert_eq!(labels, if is_mac { "⌃⌥Q," } else { "Alt+Q," });
}

#[test]
fn pages_are_tidied_up_until_nothing_is_left_to_free() {
    let mut page = Page::new(100.0, 100.0);
    page.load_html("<p>text<script>let kept = [1, 2, 3]</script>", None);
    page.wait();
    assert!(page.tidies_at().is_some());
    page.tidy_up();
    assert_eq!(page.tidies_at(), None);
    assert_eq!(page.evaluate("kept.join()").as_deref(), Ok("1,2,3"));
    page.evaluate("for (let i = 0; i < 100000; i++) [i, { i }]; 1").unwrap();
    page.wait();
    assert!(page.tidies_at().is_some(), "there is new garbage");
}

#[test]
fn moving_pages_are_not_tidied_up() {
    let mut page = Page::new(100.0, 100.0);
    let html = "<style>@keyframes a { to { opacity: 0 } } p { animation: a 1s infinite }</style>
        <p>text<script>1</script>";
    page.load_html(html, None);
    page.run_until(Duration::from_millis(300), &mut |_| false);
    assert_eq!(page.tidies_at(), None);
    page.set_hidden(true);
    assert!(page.tidies_at().is_some(), "nobody sees it move");
}

#[test]
fn the_same_address_again_is_not_another_place_to_go_back_to() {
    let mut page = Page::new(100.0, 100.0);
    for name in ["one", "two", "two", "two"] {
        page.navigate(
            Url::parse(&format!("data:text/html,<title>{name}</title><script>1</script>")).unwrap(),
        );
        page.wait();
    }
    assert_eq!(page.evaluate("history.length").as_deref(), Ok("2"));
    page.go_back();
    page.wait();
    assert_eq!(page.title(), "one");
    assert!(!page.can_go_back());
    page.go_forward();
    page.wait();
    assert_eq!(page.title(), "two");
    assert!(!page.can_go_forward());
}

#[test]
fn only_controls_have_an_appearance_of_their_own() {
    let mut page = Page::new(800.0, 600.0);
    let html = "<!doctype html><style>.bare { all: unset }</style>
        <p></p><button></button><button class=bare></button><input type=checkbox><progress></progress>";
    page.load_html(html, None);
    let script = "[...document.body.children].map((e) => getComputedStyle(e).appearance).join()";
    assert_eq!(page.evaluate(script).as_deref(), Ok("none,auto,none,auto,auto"));
}

#[test]
fn outlines_stop_in_the_middle_in_each_direction() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<!doctype html><style>body { margin: 0 } div { width: 160px; height: 80px; background: red;
        outline: 40px solid lime; outline-offset: -80px }</style><div id=t></div>";
    page.load_html(html, None);
    let colors = [[35, 40], [45, 5], [45, 75], [70, 20], [115, 40], [125, 40], [80, 90]]
        .map(|[x, y]| pixel(&mut page, x, y)[..3].to_vec());
    let (red, lime, white) = (vec![255, 0, 0], vec![0, 255, 0], vec![255; 3]);
    assert_eq!(colors, [&red, &lime, &lime, &lime, &lime, &red, &white].map(Clone::clone));
    for (width, wanted) in [("0", "0px"), ("0.1px", "1px"), ("2.75px", "2px"), ("medium", "3px")] {
        let script = format!("t.style.outline = 'blue {width} dotted'; getComputedStyle(t).outline");
        assert_eq!(page.evaluate(&script), Ok(format!("{wanted} dotted rgb(0, 0, 255)")));
    }
}

#[test]
fn appearance_keeps_its_word_and_has_an_old_name() {
    let mut page = Page::new(800.0, 600.0);
    page.load_html(
        "<!doctype html><style>b { -webkit-appearance: Checkbox }</style><button id=n></button><b id=b></b>",
        None,
    );
    let mut run = |script: &str| page.evaluate(script).unwrap();
    for name in ["none", "textfield", "menulist-button", "progress-bar"] {
        let script = format!(
            "n.style.appearance = '{name}'; getComputedStyle(n).appearance + n.style.webkitAppearance"
        );
        assert_eq!(run(&script), format!("{name}{name}"));
    }
    // What is not valid changes nothing.
    assert_eq!(run("n.style.appearance = 'caret'; n.style.appearance"), "progress-bar");
    let sheet = "document.styleSheets[0].cssRules[0].cssText + getComputedStyle(b).webkitAppearance";
    assert_eq!(run(sheet), "b { appearance: checkbox; }checkbox");
    assert_eq!(
        run("n.style.setProperty('-webkit-appearance', 'var(--a)'); n.style.cssText"),
        "appearance: var(--a);"
    );
    assert_eq!(run("n.style.removeProperty('-webkit-appearance'); n.style.cssText + n.style.length"), "0");
}

#[test]
fn properties_with_two_names_are_one_property() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<div id=n style='word-wrap:break-word;overflow-wrap:break-word'></div>", None);
    let mut run = |script: &str| page.evaluate(script).unwrap();
    assert_eq!(run("n.style.cssText"), "overflow-wrap: break-word;");
    assert_eq!(run("n.style.wordWrap + getComputedStyle(n).wordWrap"), "break-wordbreak-word");
    // What scripts set with one name, they can change and take away with the other.
    let script = "n.style.cssText = ''; n.style.transform = 'scale(2)'; n.style.webkitTransform = 'none';";
    assert_eq!(run(&format!("{script} n.style.cssText")), "transform: none;");
    assert_eq!(run("n.style.webkitTransform = ''; n.style.length + n.style.transform"), "0");
    for name in ["flex", "order", "transition", "filter", "user-select", "mask", "columns", "border-radius"] {
        let script = format!(
            "n.style.setProperty('-webkit-{name}', 'inherit'); \
             n.style.getPropertyValue('{name}') + n.style.getPropertyValue('-webkit-{name}')"
        );
        assert_eq!(run(&script), "inheritinherit", "{name}");
    }
    // These are not the same with and without a prefix.
    let script =
        "n.style.cssText = '-webkit-mask-composite: xor; -webkit-text-stroke-width: 2px'; n.style[0]";
    assert_eq!(run(script), "-webkit-mask-composite");
}

#[test]
fn blocks_in_inline_boxes_fill_the_line() {
    let mut page = Page::new(800.0, 600.0);
    let html = "<!doctype html><div style='width: 200px; justify-items: right'><span id=around
        style='justify-items: center'> <div id=t style='min-width: 50px; height: 9px'></div> </span></div>";
    page.load_html(html, None);
    for script in ["t.offsetWidth + ''", "around.style.color = 'red'; t.offsetWidth + ''"] {
        assert_eq!(page.evaluate(script).as_deref(), Ok("200"), "{script}");
    }
}

#[test]
fn details_have_a_box_around_all_but_their_summary() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>body{margin:0;font-size:10px;line-height:20px} ::details-content{background:#0f0}\
                #a::details-content::before{content:'x';display:block;height:10px;background:#00f}</style>\
                <details id=a open>text<summary id=s>a</summary><p id=p style='margin:0'>b</p></details>\
                <details id=b><summary>a</summary><p id=q>b</p></details>";
    page.load_html(html, None);
    // The summary comes first, wherever it is.
    assert_eq!(page.evaluate("s.getBoundingClientRect().top").as_deref(), Ok("0"));
    assert_eq!(pixel(&mut page, 150, 10), [255, 255, 255, 255]);
    assert_eq!(pixel(&mut page, 150, 25), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 150, 40), [0, 255, 0, 255]);
    assert_eq!(page.evaluate("[p.offsetTop, a.offsetHeight].join()").as_deref(), Ok("50,70"));
    // A closed one has no room for the rest.
    assert_eq!(page.evaluate("[b.offsetHeight, q.offsetHeight].join()").as_deref(), Ok("20,0"));
    let look = "[a, b].map(d => getComputedStyle(d, '::details-content').contentVisibility).join()";
    assert_eq!(page.evaluate(look).as_deref(), Ok("visible,hidden"));
    page.evaluate("b.open = true").unwrap();
    assert_eq!(page.evaluate("q.offsetHeight").as_deref(), Ok("20"));
    let changes = "const old = s; old.remove(); a.append(old); a.prepend(document.createElement('summary'));\
                   getComputedStyle(old).display";
    assert_eq!(page.evaluate(changes).as_deref(), Ok("block"));
}

#[test]
fn bullets_and_triangles_from_other_fonts_make_no_line_higher() {
    let mut page = Page::new(400.0, 300.0);
    let html = format!(
        "<style>@font-face{{font-family:Square;src:url('data:font/woff,{}')}}\
         *{{margin:0}} body{{font:20px square}}</style><p id=p>aa</p>\
         <details id=d><summary id=s>aa</summary></details>\
         <ul><li id=a>aa</li><li id=b style='list-style:circle inside'>aa</li>\
         <li id=c style='list-style:square inside'>aa</li></ul>",
        square_font()
    );
    page.load_html(&html, None);
    page.wait();
    let heights = "[p, s, a, b, c].map(e => e.offsetHeight).join()";
    assert_eq!(page.evaluate(heights).as_deref(), Ok("20,20,20,20,20"));
    page.evaluate("d.open = true").unwrap();
    assert_eq!(page.evaluate(heights).as_deref(), Ok("20,20,20,20,20"));
}

#[test]
fn details_without_a_summary_open_from_the_one_they_show() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<style>body{margin:0;font-size:10px;line-height:20px}</style>\
                <details id=a><p id=p style='margin:0'>b</p></details>";
    page.load_html(html, None);
    let state = "[a.open, a.offsetHeight].join()";
    assert_eq!(page.evaluate(state).as_deref(), Ok("false,20"));
    page.click(3.0, 10.0);
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,40"));
    // Only what stands in for the summary is one.
    page.click(100.0, 30.0);
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,40"));
    page.evaluate("a.onclick = event => event.preventDefault()").unwrap();
    page.click(100.0, 10.0);
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,40"));
    page.evaluate("a.onclick = null").unwrap();
    page.click(100.0, 10.0);
    assert_eq!(page.evaluate(state).as_deref(), Ok("false,20"));
    // All of it counts, up to its edges, and also where nothing is written.
    for (x, y, expected) in [(100.0, 0.0, "true,40"), (199.0, 19.5, "false,20")] {
        page.mouse_moved(x, y, Modifiers::default());
        page.mouse_pressed(x, y, 0, Modifiers::default());
        assert!(!page.mouse_released(x, y, 0, Modifiers::default()));
        assert_eq!(page.evaluate(state).as_deref(), Ok(expected));
    }
}

#[test]
fn what_closed_details_and_until_found_elements_hide_is_not_there() {
    let mut page = Page::new(200.0, 100.0);
    let html = "<!doctype html><details id=d><summary id=s>one</summary>two <button id=a>three</button></details>\
                <div hidden=until-found><button id=b>four</button></div><button id=c>five</button>";
    page.load_html(html, None);
    let state = "[a, b, c].map(e => { document.activeElement.blur(); e.focus();\
                 return [e.checkVisibility(), document.activeElement === e].join() }).join(' ')";
    assert_eq!(page.evaluate(state).as_deref(), Ok("false,false false,false true,true"));
    assert_eq!(page.evaluate("d.innerText").as_deref(), Ok("one"));
    assert_eq!(page.evaluate("s.checkVisibility()").as_deref(), Ok("true"));
    page.evaluate("d.open = true; b.parentNode.hidden = false").unwrap();
    assert_eq!(page.evaluate(state).as_deref(), Ok("true,true true,true true,true"));
    assert_eq!(page.evaluate("d.innerText").as_deref(), Ok("one\ntwo three"));
}

#[test]
fn offset_parents_are_what_boxes_are_placed_in() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } .f { position: fixed; top: 5px; left: 6px }
         .o { margin: 10px; border: 2px solid }</style>
         <div class=o><i class=f></i></div>
         <div class=o id=moved style='transform: translateX(10px)'><p><i class=f></i></p></div>
         <div class=o id=faded style='filter: opacity(25%)'><p><i class=f></i></p></div>
         <div class=o id=kept style='contain: paint'><p><i class=f></i></p></div>
         <div class=o style='position: relative'><i class=f></i></div>",
        None,
    );
    page.wait();
    assert_eq!(
        page.evaluate(
            "[...document.querySelectorAll('i')]
                .map(i => [i.offsetParent?.id, i.offsetTop, i.offsetLeft].join()).join('|')"
        )
        .unwrap(),
        ",5,6|moved,5,6|faded,5,6|kept,5,6|,5,6"
    );
    // Only the root element has none for being `<html>`.
    let html = "document.documentElement.style.position = 'relative';
        const html = document.createElement('html'), body = document.createElement('body');
        html.append(body); document.documentElement.append(html);
        [document.documentElement.offsetParent === null, html.offsetParent === document.documentElement,
            document.body.offsetParent === null, body.offsetParent === null].join()";
    assert_eq!(page.evaluate(html).unwrap(), "true,true,true,true");
}

/// As in `resize-observer/notify.html`, `observe-012.html` to `observe-017.html`
/// and `calculate-depth-for-node.html`.
#[test]
fn sizes_leave_out_transforms_and_observers_hear_of_them_along_the_lines() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>
             #a { width: 60px; height: 20px; border: 2px solid; padding: 1px; writing-mode: vertical-rl }
             .turned { transform: scale(2) rotate(90deg) }
         </style>
         <div id=around><div id=a></div></div><span id=b>text</span><p id=c hidden></p>
         <script>
         const log = [];
         onerror = text => { log.push(text) };
         const size = list => Object.isFrozen(list) && list[0].inlineSize + 'x' + list[0].blockSize;
         const seen = new ResizeObserver(entries => log.push(...entries.map(entry => [entry.target.id,
             entry.contentRect.width, size(entry.contentBoxSize), size(entry.borderBoxSize)].join(' '))));
         [a, b, c].forEach(element => seen.observe(element));
         const sizes = () => [a.offsetWidth, a.offsetHeight, a.clientWidth, a.clientHeight].join();
         </script>",
        None,
    );
    page.wait();
    let is = |page: &mut Page, script: &str, value: &str| {
        assert_eq!(page.evaluate(script).as_deref(), Ok(value), "{script}");
    };
    // Inline boxes and what does not show have no size, which is told once.
    is(&mut page, "log.splice(0).join()", "a 60 20x60 26x66,b 0 0x0 0x0,c 0 0x0 0x0");
    is(&mut page, "around.className = 'turned'; sizes()", "66,26,62,22");
    is(&mut page, "a.className = 'turned'; sizes()", "66,26,62,22");
    is(&mut page, "a.getBoundingClientRect().width", "264");
    page.wait();
    is(&mut page, "log.length", "0");
    page.evaluate("a.style.writingMode = 'horizontal-tb'").unwrap();
    page.wait();
    is(&mut page, "log.splice(0).join()", "a 60 60x20 66x26");
    // What is in a shadow tree is deeper than its host, so it is told as well.
    let script = "const host = document.body.appendChild(document.createElement('div'));
        new ResizeObserver(() => {
            if (host.shadowRoot) return;
            const child = host.attachShadow({ mode: 'open' }).appendChild(document.createElement('div'));
            new ResizeObserver(() => log.push('child')).observe(child);
        }).observe(host)";
    page.evaluate(script).unwrap();
    page.wait();
    is(&mut page, "log.join()", "child");
}

#[test]
fn mouse_events_say_where_they_are_in_what_is_positioned() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0; height: 900px } div { height: 20px }</style>
         <div id=a></div><div id=b style='margin-left: 10px; position: relative'><div id=c></div></div>
         <script>
             const at = node => {
                 const event = new MouseEvent('click', { clientX: 15, clientY: 25 });
                 node.dispatchEvent(event);
                 return [event.layerX, event.layerY].join();
             };
         </script>",
        None,
    );
    page.wait();
    assert_eq!(page.evaluate("[a, b, c].map(at).join(' ')").as_deref(), Ok("15,25 5,5 5,5"));
    assert_eq!(page.evaluate("scrollTo(0, 10); [a, c].map(at).join(' ')").as_deref(), Ok("15,35 5,15"));
}

#[test]
fn parts_of_fields_have_computed_styles() {
    let mut page = Page::new(200.0, 100.0);
    let css = "input { background: green } ::placeholder, ::file-selector-button { background: inherit }";
    page.load_html(&format!("<style>{css}</style><input id=a placeholder=x><input id=b type=file>"), None);
    for (id, part) in [("a", "::placeholder"), ("b", "::file-selector-button")] {
        let script = format!("getComputedStyle({id}, '{part}').backgroundColor");
        assert_eq!(page.evaluate(&script).unwrap(), "rgb(0, 128, 0)");
    }
}
