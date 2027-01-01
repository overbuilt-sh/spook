//! What the mouse can hit has to be what is drawn.

use spook_engine::{MouseCursor, Page, Url};

const SIZE: [u32; 2] = [200, 160];

/// Draws a page whose element `t` is red, and nothing else, and says where the
/// mouse finds something else than what is drawn.
fn differences(css: &str, body: &str, scroll: &str) -> Vec<String> {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    let html = format!(
        "<!doctype html><style>body {{ margin: 0; font: 20px/20px sans-serif }} #t {{ background: red;
        color: transparent }} {css}</style>{body}"
    );
    page.load_html(&html, None);
    page.wait();
    page.evaluate(&format!("{scroll};''")).unwrap();
    page.wait();
    let mut pixels = vec![0; (SIZE[0] * SIZE[1] * 4) as usize];
    assert!(page.render(&mut pixels, SIZE[0], SIZE[1], 1.0));
    let color = |x: u32, y: u32| {
        let at = ((y * SIZE[0] + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    };
    let (mut wrong, mut red) = (Vec::new(), 0);
    for y in 1..SIZE[1] - 1 {
        // Some points of each line are enough, others than in the line above.
        for x in (1 + y * 4 % 11..SIZE[0] - 1).step_by(11) {
            // Edges are up to rounding.
            let own = color(x, y);
            let is_edge = (y - 1..=y + 1).any(|b| (x - 1..=x + 1).any(|a| color(a, b) != own));
            if is_edge {
                continue;
            }
            let is_drawn = own == [255, 0, 0];
            red += u32::from(is_drawn);
            let is_hit = page.element_id_at(x as f32 + 0.5, y as f32 + 0.5).as_deref() == Some("t");
            if is_drawn != is_hit {
                wrong.push(format!("{x},{y} is {own:?}, hit: {is_hit}"));
            }
        }
    }
    assert!(red > 5, "nothing is red with {css} {body}");
    wrong
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    let mut failed = String::new();
    for (css, body) in cases {
        let wrong = differences(css, body, "");
        if !wrong.is_empty() {
            failed +=
                &format!("{css} {body}\n    {} points, as {:?}\n", wrong.len(), &wrong[..wrong.len().min(3)]);
        }
    }
    assert!(failed.is_empty(), "\n{failed}");
}

const BOX: &str = "<div id=t></div>";

#[test]
fn round_corners() {
    let radii = [
        "9999px",
        "1e30px",
        "50%",
        "50% / 20%",
        "30% 70% 70% 30% / 30% 30% 70% 70%",
        "80px 20px / 10px 60px",
        // Only one side is too short for these.
        "10px 10px 10px 10px / 100px 10px 10px 100px",
        "150px 40px 5px 5px / 20px",
        "0 0 200px 0",
        "40px 0 / 0 40px",
        "9999px 0 0 9999px",
    ];
    let css = radii.map(|radii| format!("#t {{ width: 150px; height: 70px; border-radius: {radii} }}"));
    check(&css.each_ref().map(|css| (css.as_str(), BOX)));
    let css = radii.map(|radii| format!("#t {{ margin: 9px; border: solid red; border-width: 20px 3px 0 30px; width: 90px; height: 40px; border-radius: {radii} }}"));
    check(&css.each_ref().map(|css| (css.as_str(), BOX)));
}

#[test]
fn corner_shape_clips_and_hits_agree() {
    let nested = "<div class=a><div id=t></div></div>";
    check(&[
        (
            "#t { width: 140px; height: 100px; border-radius: 40% / 35%;
                  corner-shape: bevel notch scoop squircle; transform: translate(9px, 5px) }",
            BOX,
        ),
        (
            ".a { width: 140px; height: 110px; overflow: hidden; border: 5px solid blue;
                  border-radius: 35px; corner-shape: notch bevel superellipse(-2) superellipse(0.5) }
             #t { height: 150px }",
            nested,
        ),
        (
            ".a { width: 100px; height: 100px; clip-path: border-box;
                  border-radius: 50%; corner-shape: bevel } #t { height: 150px }",
            nested,
        ),
    ]);
}

#[test]
fn clips_in_clips() {
    let nested = "<div class=a><div class=b><div id=t></div></div></div>";
    check(&[
        ("div { overflow: hidden } .a { width: 150px; height: 100px; border-radius: 9999px } #t { height: 300px }", nested),
        (
            "div { overflow: hidden } .a { width: 150px; height: 100px; border-radius: 50% / 20% }
            .b { margin: 20px 0 0 30px; height: 150px; border-radius: 80px 0 } #t { height: 300px }",
            nested,
        ),
        (
            ".a { overflow: hidden; width: 90px; height: 90px; border: 15px solid blue; border-radius: 100px }
            .b { overflow: clip; border-radius: 30px; margin: 10px } #t { height: 300px }",
            nested,
        ),
        // One axis stays open.
        (".a { overflow-x: clip; width: 90px; height: 40px; border-radius: 40px } #t { width: 300px; height: 100px }", nested),
        // This one is not in the clip.
        (".a { overflow: hidden; width: 90px; height: 40px } #t { position: absolute; width: 120px; height: 90px }", nested),
        (".a { overflow: hidden; position: relative; width: 90px; height: 40px } #t { position: absolute; width: 120px; height: 90px }", nested),
        (".a { contain: paint; width: 90px; height: 40px; border-radius: 20px } #t { width: 120px; height: 90px }", nested),
        ("#t { position: absolute; width: 90px; height: 90px; clip: rect(10px, 60px, 50px, 20px) }", BOX),
        (".a { overflow: hidden; width: 100px; height: 60px; border-radius: 30px; transform: rotate(20deg) translate(30px, 20px) } #t { height: 90px; border-radius: 9999px }", nested),
    ]);
}

#[test]
fn clip_paths() {
    let css = [
        "inset(10px 20px 5px 30px)",
        "inset(10px round 9999px)",
        "inset(0 round 60px 10px / 20px)",
        "circle(30px at 50px 40px)",
        "ellipse(50% 30%)",
        "polygon(0 0, 100% 50%, 0 100%)",
        "polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, 30px 20px, 90px 20px, 90px 50px, 30px 50px, 30px 20px)",
        "path('M 10 10 Q 100 0 90 70 Z')",
        "border-box",
        "padding-box",
        "content-box",
        "url(#c)",
    ]
    .map(|path| format!("#t {{ width: 120px; height: 60px; margin: 10px; padding: 9px; border: 6px solid red; border-radius: 40px; clip-path: {path} }}"));
    let body = "<div id=t></div><svg width=0 height=0 style='position: absolute'><clipPath id=c><circle cx=50 cy=40 r=30 /></clipPath></svg>";
    check(&css.each_ref().map(|css| (css.as_str(), body)));
}

#[test]
fn transforms() {
    let own = [
        "transform: rotate(30deg)",
        "transform: scale(0.5, 1.5)",
        "transform: skewX(20deg); border-radius: 9999px",
        "rotate: 45deg; scale: 0.7; translate: 10px 20px",
        "transform: rotate(90deg); transform-origin: 30px 40px",
        "transform: scale(-1, 1) translateX(20px); clip-path: polygon(0 0, 100% 50%, 0 100%)",
        "transform: perspective(200px) rotateX(40deg)",
        "zoom: 1.5",
        "offset-path: path('M 90 70 L 160 120'); offset-distance: 30%",
        "position: relative; left: 30px; top: 20px; opacity: 0.999",
        "filter: hue-rotate(0deg); margin: 9px",
        "will-change: transform; border-radius: 9999px",
    ];
    let css = own.map(|css| format!("#t {{ width: 90px; height: 60px; margin: 30px; {css} }}"));
    check(&css.each_ref().map(|css| (css.as_str(), BOX)));
    let nested = "<div class=a><div class=b><div id=t></div></div></div>";
    check(&[
        (
            ".a { transform: rotate(20deg) } .b { transform: scale(0.8) translate(20px, 9px); overflow: hidden; height: 60px } #t { width: 90px; height: 90px; rotate: -45deg }",
            nested,
        ),
        (
            ".a { transform: translate(20px, 30px) } #t { position: fixed; top: 10px; left: 20px; width: 90px; height: 60px }",
            nested,
        ),
        (".a { zoom: 0.5 } .b { zoom: 3 } #t { width: 60px; height: 40px; border-radius: 9999px }", nested),
        (
            ".a { perspective: 200px } #t { width: 90px; height: 90px; margin: 20px; transform: rotateY(50deg) }",
            nested,
        ),
        (
            "#t { width: 60px; height: 40px; margin: 40px; writing-mode: vertical-rl; border-radius: 30px 0 }",
            BOX,
        ),
    ]);
}

#[test]
fn boxes_in_a_shared_space() {
    let nested = "<div class=a><div class=b><div id=t></div></div></div>";
    let base = "div { width: 90px; height: 60px; transform-style: preserve-3d }";
    let all = [
        ".a { perspective: 200px; margin: 30px } #t { transform: translateZ(40px) }",
        // This is behind `.a`, which would be hit first even though nothing
        // of it shows.
        ".a { perspective: 200px; perspective-origin: 0 0; pointer-events: none } .b { transform: translateZ(-90px) } #t { translate: 10px 20px 60px; pointer-events: auto }",
        // One undoes the other.
        ".a { margin: 30px } .b { transform: rotateY(90deg) } #t { transform: rotateY(-90deg) }",
        ".a { margin: 30px } .b { transform: rotateX(180deg) } #t { transform: rotateX(180deg); backface-visibility: hidden }",
        ".a { transform: scale(0.8) } .b { transform: rotateX(30deg) } #t { transform: rotateY(40deg) }",
        ".a { perspective: 300px; margin: 30px } .b { transform: rotateY(50deg); overflow: hidden } #t { rotate: 30deg }",
    ];
    let css = all.map(|css| format!("{base} {css}"));
    check(&css.each_ref().map(|css| (css.as_str(), nested)));
}

#[test]
fn what_is_behind_its_parent_is_not_hit() {
    // A box that starts a 3D space is in it as well, at a depth of zero.
    let mut page = Page::new(200.0, 160.0);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } #a { width: 90px; height: 90px; transform-style: preserve-3d }
         #a > div { width: 60px; height: 30px } #back { transform: translateZ(-10px) }
         #front { transform: translateZ(10px) }</style>
         <div id=a><div id=back></div><div id=front></div></div>",
        None,
    );
    page.wait();
    let hits = [15.0, 45.0, 75.0].map(|y| page.element_id_at(20.5, y).unwrap_or_default());
    assert_eq!(hits, ["a", "front", "a"]);
}

#[test]
fn scrolled_boxes() {
    let tall = "<div class=a><div class=b><div id=t></div><p></p></div></div><p></p>";
    let base = "p { margin: 0; width: 900px; height: 900px } .a { overflow: auto; width: 120px; height: 90px; margin: 10px;
        scrollbar-width: none }";
    let all = [
        (
            "#t { width: 70px; height: 80px; border-radius: 9999px }",
            "scrollTo(5, 6); a.scrollTop = 30; a.scrollLeft = 20",
        ),
        (
            ".a { transform: rotate(10deg) } #t { width: 70px; height: 80px }",
            "scrollTo(5, 6); a.scrollTop = 30",
        ),
        ("#t { position: sticky; top: 20px; width: 70px; height: 30px }", "a.scrollTop = 200"),
        (
            "#t { position: sticky; top: 20px; width: 70px; height: 30px; transform: rotate(10deg) }",
            "a.scrollTop = 200",
        ),
        ("#t { position: fixed; top: 50px; left: 90px; width: 70px; height: 60px }", "scrollTo(40, 300)"),
        (
            "#t { position: fixed; top: 50px; left: 90px; width: 70px; height: 60px; transform: rotate(30deg) }",
            "scrollTo(40, 300)",
        ),
        (
            ".b { position: fixed; top: 9px; left: 90px; width: 70px; height: 90px; overflow: hidden; border-radius: 30px } #t { height: 60px; margin-top: 60px }",
            "scrollTo(40, 300); b.scrollTop = 50",
        ),
        (
            ".a { will-change: transform } #t { position: fixed; top: 20px; left: 30px; width: 170px; height: 60px }",
            "scrollTo(0, 9); a.scrollTop = 7",
        ),
        (
            ".a { position: relative } .b { overflow: auto; height: 60px; clip-path: inset(5px round 30px) } #t { height: 300px }",
            "a.scrollTop = 20; b.scrollTop = 70",
        ),
        (
            "html { zoom: 1.5 } #t { position: fixed; top: 20px; left: 30px; width: 70px; height: 60px }",
            "scrollTo(0, 90)",
        ),
    ];
    let mut failed = String::new();
    for (css, scroll) in all {
        let scroll = format!("const [a, b] = ['.a', '.b'].map(s => document.querySelector(s)); {scroll}");
        let wrong = differences(&format!("{base} {css}"), tall, &scroll);
        if !wrong.is_empty() {
            failed += &format!("{css}\n    {} points, as {:?}\n", wrong.len(), &wrong[..wrong.len().min(3)]);
        }
    }
    assert!(failed.is_empty(), "\n{failed}");
}

#[test]
fn boxes_in_pieces() {
    let words = "<div class=a>aaaa <span id=t>bbbb cccc dddd eeee ffff gggg</span> hhhh</div>";
    // Text can be hit beyond the corners of its box, so these have none.
    let pieces = "<div class=a><div id=t></div></div>";
    check(&[
        (".a { width: 120px; line-height: 40px }", words),
        (".a { width: 120px; line-height: 40px } #t { position: relative; left: 20px; top: 9px }", words),
        (".a { width: 120px; line-height: 40px; writing-mode: vertical-rl }", words),
        (
            ".a { width: 120px } #t { display: inline-block; width: 60px; height: 50px; border-radius: 50% }",
            pieces,
        ),
        (".a { columns: 3; column-gap: 20px; height: 60px } #t { height: 150px }", pieces),
        (
            ".a { columns: 2; column-gap: 20px; height: 90px } #t { height: 150px; border-radius: 30px }",
            pieces,
        ),
        (
            ".a { columns: 2; column-gap: 20px; height: 90px } #t { height: 150px; border-radius: 9999px }",
            pieces,
        ),
        (
            ".a { columns: 2; column-gap: 20px; height: 90px }
            #t { height: 150px; border-radius: 30px; box-decoration-break: clone }",
            pieces,
        ),
    ]);
}

#[test]
fn what_is_on_top() {
    let two = "<div id=t></div><div class=b></div>";
    let table = "<table><tr><td>a<td id=t>b<tr><td>c<td>d</table>";
    check(&[
        (
            "#t { width: 90px; height: 90px } .b { margin: -50px 0 0 40px; width: 90px; height: 90px; background: blue }",
            two,
        ),
        (
            "#t { width: 90px; height: 90px; position: relative } .b { margin: -50px 0 0 40px; width: 90px; height: 90px; background: blue }",
            two,
        ),
        (
            "#t { width: 90px; height: 90px } .b { margin: -50px 0 0 40px; width: 90px; height: 90px; background: blue; border-radius: 9999px }",
            two,
        ),
        (
            "#t { width: 90px; height: 90px } .b { position: absolute; top: 20px; left: 20px; width: 90px; height: 90px; background: blue; clip-path: circle(20px) }",
            two,
        ),
        (
            "#t { width: 90px; height: 90px } .b { position: relative; z-index: -1; margin: -50px 0 0 40px; width: 90px; height: 90px; background: blue }",
            two,
        ),
        (
            "#t { width: 90px; height: 90px; float: left } .b { width: 150px; height: 60px; background: blue }",
            two,
        ),
        ("#t { width: 90px; height: 90px } .b { position: absolute; inset: 0; pointer-events: none }", two),
        ("#t { width: 90px; height: 90px } .b { position: absolute; inset: 0; visibility: hidden }", two),
        ("#t { width: 90px; height: 90px } .b { position: absolute; inset: 0; transform: scale(0) }", two),
        ("td { width: 40px; height: 30px } table { border-collapse: collapse }", table),
        ("td { width: 40px; height: 30px; border-radius: 15px }", table),
    ]);
}

#[test]
fn frames() {
    let inside = "<style>body { margin: 0 } #t { width: 90px; height: 70px; margin: 9px; background: red;
        border-radius: 9999px } p { height: 900px }</style><div id=t></div><p></p>";
    let body = format!("<iframe srcdoc=\"{inside}\"></iframe><p></p>");
    let base =
        "iframe { width: 130px; height: 90px; border: 5px solid blue; padding: 7px } p { height: 900px }";
    let mut failed = String::new();
    for css in [
        "",
        "iframe { border-radius: 9999px }",
        "iframe { transform: rotate(20deg) }",
        "iframe { transform: scale(0.5); transform-origin: 0 0; border-radius: 40px }",
        "iframe { zoom: 0.7 }",
        "iframe { position: fixed; top: 20px; left: 30px }",
        "body { transform: translate(20px, 30px) scale(0.8) }",
    ] {
        for scroll in ["", "scrollTo(0, 12)", "frames[0].scrollTo(0, 15)"] {
            let wrong = differences(&format!("{base} {css}"), &body, scroll);
            if !wrong.is_empty() {
                failed += &format!(
                    "{css} {scroll}\n    {} points, as {:?}\n",
                    wrong.len(),
                    &wrong[..wrong.len().min(3)]
                );
            }
        }
    }
    assert!(failed.is_empty(), "\n{failed}");
}

#[test]
fn boxes_that_move_alone() {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    // Each place lasts longer than the test waits, and the last one has no area.
    let html = "<!doctype html><style>body { margin: 0 }
        #t { width: 30px; height: 30px; background: red; transform-origin: 0 0; animation: go 1.6s infinite step-end }
        @keyframes go { 0% { transform: none } 25% { transform: translate(100px, 50px) rotate(45deg) }
            50% { transform: translate(60px, 0) scale(2, 1) } 75% { transform: scale(0) } }
        </style><script></script><div id=t></div>";
    page.load_html(html, None);
    page.wait();
    let start = std::time::Instant::now();
    let mut scene = page.played_scene(1.0);
    while scene.tracks.is_empty() {
        assert!(start.elapsed().as_secs() < 20, "it does not move alone");
        page.poll();
        scene = page.played_scene(1.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut rasterizer = page.rasterizer();
    let (mut places, mut checked) = (std::collections::HashSet::new(), 0);
    let start = std::time::Instant::now();
    while places.len() < 4 || checked < 20 {
        assert!(start.elapsed().as_secs() < 20, "only {places:?}");
        std::thread::sleep(std::time::Duration::from_millis(40));
        // Nobody asked the page for anything in between.
        let before = std::time::Instant::now();
        scene.play(before);
        page.catch_up();
        let place = page.evaluate("getComputedStyle(t).transform").unwrap();
        let mut after = scene.clone();
        // The page knows of a jump at once, and a track with its next look.
        after.play(std::time::Instant::now() + std::time::Duration::from_millis(17));
        if !spook_engine::Rasterizer::default().is_same(&scene, &after, SIZE, 1.0) {
            continue;
        }
        let mut pixels = vec![0; (SIZE[0] * SIZE[1] * 4) as usize];
        rasterizer.draw(&scene, &mut pixels, SIZE[0], SIZE[1], 1.0);
        let color = |x: u32, y: u32| pixels[((y * SIZE[0] + x) * 4) as usize + 1];
        let mut wrong = Vec::new();
        for (x, y) in
            (2..SIZE[1] - 2).step_by(9).flat_map(|y| (2..SIZE[0] - 2).step_by(9).map(move |x| (x, y)))
        {
            let own = color(x, y);
            if (y - 2..=y + 2).any(|b| (x - 2..=x + 2).any(|a| color(a, b) != own)) {
                continue;
            }
            let is_hit = page.element_id_at(x as f32 + 0.5, y as f32 + 0.5).as_deref() == Some("t");
            if is_hit != (own == 0) {
                wrong.push([x, y]);
            }
        }
        // On a busy machine it may have jumped meanwhile.
        page.catch_up();
        if page.evaluate("getComputedStyle(t).transform").unwrap() != place {
            continue;
        }
        assert!(wrong.is_empty(), "at {wrong:?} with {place}");
        places.insert(place);
        checked += 1;
    }
}

#[test]
fn late_clicks_go_to_what_showed() {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    let html = "<!doctype html><style>body { margin: 0 }
        #t { width: 30px; height: 30px; background: red; animation: go 0.8s infinite step-end }
        @keyframes go { 50% { transform: translate(100px) } }</style><script>heard = []
        onmousedown = e => heard.push(e.target.id, document.elementFromPoint(e.clientX, e.clientY).id)
        </script><body id=b><div id=t></div>";
    page.load_html(html, None);
    page.wait();
    let start = std::time::Instant::now();
    let mut scene = page.played_scene(1.0);
    while scene.tracks.is_empty() {
        assert!(start.elapsed().as_secs() < 20, "it does not move alone");
        page.poll();
        scene = page.played_scene(1.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Somewhere in the middle of a step, and half a round later.
    let step = std::time::Duration::from_millis(400);
    let then = scene.tracks[0].start + step * 4;
    let x = scene.tracks[0].at(then).transform[4] + 15.0;
    let is_steady = |by| scene.tracks[0].at(then + by).transform[4] + 15.0 == x;
    let then = if is_steady(step / 4) { then + step / 8 } else { then + step / 2 };
    let x = scene.tracks[0].at(then).transform[4] + 15.0;
    std::thread::sleep((then + step).saturating_duration_since(std::time::Instant::now()));
    page.pointed_at(then, [x, 15.0], |page| page.mouse_pressed(x, 15.0, 0, Default::default()));
    assert_eq!(page.evaluate("heard + ''").unwrap(), "t,t");
}

/// Says what `elementsFromPoint` finds at some points, by id or name.
fn found_at(body: &str, points: &str) -> String {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    page.load_html(&format!("<!doctype html><style>body {{ margin: 0 }}</style>{body}"), None);
    page.wait();
    let script = format!(
        "{points}.map(([x, y, root = document]) => root.elementsFromPoint(x, y)
            .map(e => e.id || e.localName).join(' ')).join('|')"
    );
    page.evaluate(&script).unwrap()
}

#[test]
fn everything_at_a_point() {
    let boxes =
        "<style>div { width: 60px; height: 60px } #b, #c, #d { position: absolute; top: 20px; left: 20px }
        #c { pointer-events: none } #d { clip-path: inset(30px 0 0 0) }</style>
        <div id=a></div><div id=b></div><div id=c></div><div id=d></div>";
    // The body is as high as `a`, and the root element is there in any case.
    assert_eq!(
        found_at(boxes, "[[10, 10], [30, 30], [30, 55], [30, 70], [150, 150], [-1, 5], [5, 1000]]"),
        "a body html|b a body html|d b a body html|d b html|html||"
    );
    // An element is there again if something else is between its boxes.
    let around = "<style>#a, #b { position: absolute; width: 60px; height: 60px; top: 0; left: 0 }
        #a::before { content: ''; position: absolute; inset: 0; z-index: 1 }</style>
        <div id=a></div><div id=b></div>";
    assert_eq!(found_at(around, "[[10, 10]]"), "a b a html");
    let pictures = "<svg id=s width=100 height=100 style='display: block'><g id=g>
        <rect id=a width=80 height=80 /><rect id=b x=20 y=20 width=80 height=80 pointer-events=none />
        <rect id=c x=40 y=40 width=60 height=60 /></g></svg>";
    assert_eq!(
        found_at(pictures, "[[10, 10], [30, 30], [50, 50], [95, 10]]"),
        "a s body html|a s body html|c a s body html|s body html"
    );
}

#[test]
fn what_is_in_shadow_trees_at_a_point() {
    let body = "<div id=h><template shadowrootmode=open><style>div { height: 50px }</style>
        <div id=a><div id=b></div></div></template></div>";
    assert_eq!(found_at(body, "[[10, 10], [10, 10, h.shadowRoot]]"), "h body html|b a h body html");
}

#[test]
fn the_table_is_between_its_cells() {
    let table = "<style>table { border-spacing: 20px; pointer-events: auto } td { width: 40px; height: 30px; padding: 0 }
        tr { background: blue }</style><table id=t><tr id=r><td id=a><td id=b></table>";
    assert_eq!(found_at(table, "[[30, 30], [70, 30], [90, 30]]"), "a t body html|t body html|b t body html");
    // What is in a row without a cell is in one that belongs to the row, or to
    // the group if there is no row either.
    let bare = "<div id=t style=display:table;width:100px><div id=g style=display:table-header-group>
        <p id=a style='width:20px;height:20px;margin:0'></p></div><div id=r style=display:table-row>
        <p id=b style='width:20px;height:20px;margin:0'></p></div></div>";
    let points = "[[10, 10], [50, 10], [10, 30], [50, 30]]";
    let expected = "a g t body html|g t body html|b r t body html|r t body html";
    assert_eq!(found_at(bare, points), expected);
}

#[test]
fn areas_are_above_their_image() {
    let image = "<img id=i usemap='x#m' style='display: block; padding: 10px' width=100 height=100
        src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'/>\">";
    let map = "<map id=m><area id=a coords='30,2,2,30'><area id=b shape=circle coords='30,30,20'>
        <area id=c shape=poly coords='60,60,90,60,60,90,1'></map><map name=m><area id=d shape=default></map>";
    let points = "[[13, 13], [11, 11], [35, 35], [55, 45], [75, 75], [98, 98], [5, 5]]";
    let found = found_at(&format!("{image}{map}"), points);
    let expected = "a i|i|a i|b i|c i|i|i".split('|').map(|names| format!("{names} body html"));
    assert_eq!(found, expected.collect::<Vec<_>>().join("|"));
    // Sizes are those of the page, before it is zoomed.
    let zoomed = format!("<div style='zoom: 2'>{image}{map}</div>").replace("; padding: 10px", "");
    assert_eq!(found_at(&zoomed, "[[50, 50], [70, 10]]"), "a i div body html|i div body html");
}

#[test]
fn what_is_in_disabled_controls_hears_of_presses_alone() {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } #around > * { display: block; width: 100px; height: 40px;
         margin: 0; border: 0; padding: 0 } i { display: block; height: 20px }</style>
         <div id=around><button id=b disabled><i id=x></i></button><fieldset id=f disabled><i id=y></i></fieldset></div>
         <script>var log = [];
         for (const element of [around, b, x, f, y])
             for (const kind of ['mousemove', 'mousedown', 'mouseup', 'click'])
                 element.addEventListener(kind, e => log.push(kind + ' ' + element.id))</script>",
        None,
    );
    page.wait();
    let mut heard = |script: &str, at: Option<[f32; 2]>| {
        page.evaluate(&format!("log = []; {script}")).unwrap();
        if let Some([x, y]) = at {
            page.mouse_moved(x, y, Default::default());
            page.click(x, y);
        }
        page.evaluate("log + ''").unwrap()
    };
    let inside = heard("", Some([50.0, 20.0]));
    assert!(inside.contains("mousemove x,mousemove b,mousemove around"), "{inside}");
    assert!(inside.ends_with("mousedown x,mouseup x,click x"), "{inside}");
    let own = heard("", Some([50.0, 35.0]));
    assert!(own.contains("mousemove b,mousemove around"), "{own}");
    assert!(!own.contains("down") && !own.contains("up") && !own.contains("click"), "{own}");
    // A group of controls is none itself.
    let group = heard("", Some([50.0, 50.0]));
    assert!(group.ends_with("click y,click f,click around"), "{group}");
    assert_eq!(heard("f.click()", None), "click f,click around");
    assert_eq!(heard("b.click()", None), "");
}

#[test]
fn areas_have_what_the_mouse_does() {
    let mut page = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    page.load_html(
        "<!doctype html><style>body { margin: 0 } #b { cursor: help }</style><map name=m>
         <area id=a shape=rect coords=0,0,50,50 href=#there><area id=b shape=rect coords=50,0,100,50></map>
         <img id=i usemap=#m width=100 height=100 style='display: block'
         src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'/>\">
         <script>var log = [];
         for (const kind of ['mouseover', 'click'])
             document.addEventListener(kind, e => log.push(kind + ' ' + e.target.id));</script>",
        Some(Url::parse("https://example.com/").unwrap()),
    );
    page.wait();
    page.mouse_moved(10.0, 10.0, Default::default());
    assert_eq!(page.evaluate("document.querySelector('area:hover').id").unwrap(), "a");
    assert_eq!(page.cursor_at(10.0, 10.0), MouseCursor::Pointer);
    assert_eq!(page.cursor_at(60.0, 10.0), MouseCursor::Help);
    assert_eq!(page.link_at(10.0, 10.0).unwrap().as_str(), "https://example.com/#there");
    assert!(page.link_at(60.0, 10.0).is_none());
    assert!(page.context_at(10.0, 10.0).picture.is_some());
    page.click(10.0, 10.0);
    page.mouse_moved(10.0, 80.0, Default::default());
    page.wait();
    assert_eq!(page.evaluate("log + ''").unwrap(), "mouseover a,click a,mouseover i");
    assert_eq!(page.evaluate("location.hash").unwrap(), "#there");
}
