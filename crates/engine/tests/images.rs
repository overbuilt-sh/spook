//! Which pictures elements show, and when they load.

use spook_engine::Page;
use std::time::Duration;

/// The address of a square picture.
fn square(color: &str, side: u32) -> String {
    let size = format!("width='{side}'%20height='{side}'");
    format!(
        "data:image/svg+xml,<svg%20xmlns='http://www.w3.org/2000/svg'%20{size}%20style='background:{color}'/>"
    )
}

#[track_caller]
fn wait_for(page: &mut Page, script: &str, wanted: &str) {
    let mut last = Ok(String::new());
    page.run_until(Duration::from_secs(5), &mut |page| {
        last = page.evaluate(script);
        last.as_deref() == Ok(wanted)
    });
    assert_eq!(last.as_deref(), Ok(wanted));
}

fn pixel(page: &mut Page, scale: u32) -> [u8; 4] {
    let (width, height) = (200 * scale, 100 * scale);
    let mut pixels = vec![0; (width * height * 4) as usize];
    assert!(page.render(&mut pixels, width, height, scale as f32));
    pixels[..4].try_into().unwrap()
}

const SHOWN: &str = "i = document.querySelector('img');
    [i.complete, decodeURI(i.currentSrc).match(/background:(\\w+)/)?.[1], i.naturalWidth, i.width].join(' ')";

#[test]
fn the_screen_decides_which_picture_is_shown() {
    let (red, lime, blue) = (square("red", 10), square("lime", 20), square("blue", 40));
    let html = format!(
        "<body style='margin:0'><picture><source media='(min-width:300px)' srcset=\"{red}\">
         <source type='image/unknown' srcset=\"{red}\"><img srcset=\"{lime} 1x, {blue} 2x\" src=\"{red}\"></picture>
         <script>loads = 0; document.querySelector('img').onload = () => loads++</script>"
    );
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&html, None);
    wait_for(&mut page, SHOWN, "true lime 20 20");
    wait_for(&mut page, "loads", "1");
    assert_eq!(pixel(&mut page, 1), [0, 255, 0, 255]);
    // The other one takes its place as soon as it is there.
    page.set_scale(2.0);
    wait_for(&mut page, SHOWN, "true blue 20 20");
    wait_for(&mut page, "loads", "2");
    assert_eq!(pixel(&mut page, 2), [0, 0, 255, 255]);
    page.resize(400.0, 100.0);
    wait_for(&mut page, SHOWN, "true red 10 10");
    page.evaluate("document.querySelector('source').remove()").unwrap();
    wait_for(&mut page, SHOWN, "true blue 20 20");
}

/// Shows red for 50 ms, and then lime.
const MOVING: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABQAAAAUCAIAAAAC64paAAAACGFjVEwAAAACAAAAAYSKo+YA\
    AAAaZmNUTAAAAAAAAAAUAAAAFAAAAAAAAAAAADID6AAAXgDO0gAAABpJREFUeNpj+M/AQDZiGNU8qnlU86jmgdUMADHNjoCEC4uMAAAA\
    GmZjVEwAAAABAAAAFAAAABQAAAAAAAAAAAAyA+gAAMVzJAYAAAAdZmRBVAAAAAJ42mNg+M9APhrVPKp5VPOo5oHVDACjP46AuU/2QQAA\
    AABJRU5ErkJggg==";

#[test]
fn animated_pictures_play_where_somebody_sees_them() {
    let (red, lime) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let play = |page: &mut Page, until: [u8; 4]| {
        let mut last = [0; 4];
        page.run_until(Duration::from_secs(5), &mut |page| {
            last = pixel(page, 1);
            last == until
        });
        assert_eq!(last, until);
    };
    for shown in [
        format!("<img src='{MOVING}'>"),
        format!("<div style='width:50px;height:50px;background:url({MOVING})'></div>"),
    ] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(&format!("<body style='margin:0'>{shown}"), None);
        play(&mut page, lime);
        // That was the last one.
        page.run_until(Duration::from_millis(200), &mut |_| false);
        assert!(page.is_at_rest());
        assert_eq!(pixel(&mut page, 1), lime);
    }
    // It waits for the user.
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        &format!("<body style='margin:0'><div style='height:2000px'></div><img src='{MOVING}'><p style='height:90px'>"),
        None,
    );
    page.wait();
    pixel(&mut page, 1);
    page.run_until(Duration::from_millis(300), &mut |_| false);
    page.scroll_to(2000.0);
    assert_eq!(pixel(&mut page, 1), red);
    play(&mut page, lime);
    // Canvases always get the one that is there for others.
    let draw = "canvas = document.createElement('canvas').getContext('2d');
        canvas.drawImage(document.querySelector('img'), 0, 0); canvas.getImageData(1, 1, 1, 1).data.join()";
    assert_eq!(page.evaluate(draw).as_deref(), Ok("255,0,0,255"));
}

#[test]
fn pages_say_where_pictures_move() {
    let (red, lime) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    let show = |page: &mut Page, millis: u64| {
        page.run_until(Duration::from_millis(millis), &mut |page| {
            pixel(page, 1);
            false
        });
        pixel(page, 1)
    };
    let behind = format!("width:50px;height:50px;background:url({MOVING})");
    for (html, shown) in [
        (format!("<img src='{MOVING}' style='image-animation:paused'>"), red),
        (format!("<img src='{MOVING}' style='image-animation:stopped'>"), red),
        (format!("<img src='{MOVING}' style='image-animation:running'>"), lime),
        (format!("<div style='{behind};image-animation:paused'></div>"), red),
        (format!("<video poster='{MOVING}' style='image-animation:paused;display:block'></video>"), red),
        // The background of the page follows the root.
        (format!("<style>body{{{behind};image-animation:paused}}</style>"), lime),
        (
            format!("<style>html{{image-animation:stopped}}body{{{behind};image-animation:normal}}</style>"),
            red,
        ),
    ] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(&format!("<!doctype html><body style='margin:0'>{html}"), None);
        page.wait();
        assert_eq!(show(&mut page, 500), shown, "{html}");
        assert!(page.is_at_rest(), "{html}");
    }
    // One that stops keeps the frame that shows, and another one goes on.
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("<!doctype html><body style='margin:0'><img id=a src='{MOVING}'>"), None);
    page.wait();
    assert_eq!(show(&mut page, 500), lime);
    for (motion, shown) in [("paused", lime), ("stopped", red), ("paused", red), ("normal", lime)] {
        page.evaluate(&format!("a.style.imageAnimation = '{motion}'")).unwrap();
        assert_eq!(show(&mut page, 200), shown, "{motion}");
    }
    let read = "a.setAttribute('image-animation', 'paused'); getComputedStyle(a).imageAnimation";
    assert_eq!(page.evaluate(read).as_deref(), Ok("normal"));
}

#[test]
fn calculated_media_limits_reselect_images_at_the_inclusive_breakpoint() {
    let mut page = Page::new(280.0, 200.0);
    let (small, large) = (square("red", 120), square("lime", 240));
    page.load_html(
        &format!(
            "<img sizes='(min-width: calc(50vw + 150px)) calc(100vw - 100px), 100px'
             srcset=\"{small} 120w, {large} 240w\">"
        ),
        None,
    );
    wait_for(&mut page, SHOWN, "true red 100 100");
    page.resize(300.0, 200.0);
    wait_for(&mut page, SHOWN, "true lime 200 200");
    page.resize(299.0, 200.0);
    wait_for(&mut page, SHOWN, "true red 100 100");
    page.evaluate("i.sizes = 'calc(50% + 180px), 90px'").unwrap();
    wait_for(&mut page, SHOWN, "true red 90 90");
}

#[test]
fn lazy_auto_sizes_follow_the_content_box_after_layout_changes() {
    let mut page = Page::new(240.0, 300.0);
    let (small, large) = (square("red", 120), square("lime", 240));
    page.load_html(
        &format!(
            "<!doctype html><img id=photo loading=lazy sizes='AUTO, 220px'
             style='display:block;box-sizing:border-box;width:50vw;padding:10px;height:80px'
             srcset=\"{small} 120w, {large} 240w\">"
        ),
        None,
    );
    let state = "[photo.complete, photo.currentSrc.includes('lime'), photo.naturalWidth].join()";
    wait_for(&mut page, state, "true,false,100");
    page.evaluate("const log = []; photo.onload = () => log.push(photo.naturalWidth); 0").unwrap();
    page.resize(400.0, 300.0);
    wait_for(&mut page, state, "true,true,180");
    wait_for(&mut page, "log.join()", "180");
    page.evaluate("photo.style.width = '100px'").unwrap();
    wait_for(&mut page, state, "true,false,80");
    wait_for(&mut page, "log.join()", "180,80");
    page.evaluate("photo.style.width = '110px'").unwrap();
    wait_for(&mut page, state, "true,false,90");
    page.evaluate("photo.style.height = '70px'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "180,80");
}

#[test]
fn a_cached_fallback_does_not_override_the_rendered_auto_width() {
    let mut page = Page::new(400.0, 300.0);
    let (small, large) = (square("red", 120), square("lime", 240));
    page.load_html(&format!("<img id=warm src=\"{large}\">"), None);
    page.wait();
    page.evaluate(&format!(
        "const photo = new Image();
         photo.loading = 'lazy'; photo.width = 90; photo.height = 60;
         photo.sizes = 'auto, 220px'; photo.srcset = \"{small} 120w, {large} 240w\";
         warm.replaceWith(photo);
         let decoded = ''; photo.decode().then(() => decoded = 'ok', e => decoded = e.name); 0"
    ))
    .unwrap();
    wait_for(&mut page, SHOWN, "true red 90 90");
    wait_for(&mut page, "decoded", "ok");
}

#[test]
fn nothing_in_a_picture_is_far_away() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><body style='margin:0'><img src=\"data:image/svg+xml,<svg \
         xmlns='http://www.w3.org/2000/svg' width='90' height='90'><foreignObject width='90' height='90'>\
         <div xmlns='http://www.w3.org/1999/xhtml' style='content-visibility:auto'>\
         <div style='height:50px;background:lime'></div></div></foreignObject></svg>\">",
        None,
    );
    wait_for(&mut page, "'' + document.querySelector('img').complete", "true");
    page.wait();
    assert_eq!(pixel(&mut page, 1), [0, 255, 0, 255]);
}

#[test]
fn images_in_svg_do_not_load_again_when_they_come_to_the_page() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html("<svg id=svg></svg>", None);
    let image = square("red", 20);
    page.evaluate(&format!(
        "const photo = document.createElementNS('http://www.w3.org/2000/svg', 'image');
         const log = []; photo.onload = () => log.push('load');
         photo.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', \"{image}\");
         photo.decode().then(() => log.push('decoded'), e => log.push(e.name)); svg.append(photo); 0"
    ))
    .unwrap();
    wait_for(&mut page, "log.sort().join()", "decoded,load");
    page.evaluate("svg.append(photo); 0").unwrap();
    page.wait();
    assert_eq!(page.evaluate("log.join()").unwrap(), "decoded,load");
}

#[test]
fn an_unrendered_lazy_image_uses_the_cached_fallback_until_it_has_a_box() {
    let mut page = Page::new(400.0, 300.0);
    let (small, large) = (square("red", 120), square("lime", 240));
    page.load_html(&format!("<img id=warm src=\"{small}\">"), None);
    page.wait();
    page.evaluate(&format!(
        "const photo = new Image(); photo.hidden = true;
         photo.loading = 'lazy'; photo.width = 200; photo.height = 60;
         photo.sizes = 'auto, 100px'; photo.srcset = \"{small} 120w, {large} 240w\";
         warm.replaceWith(photo); 0"
    ))
    .unwrap();
    wait_for(&mut page, "photo.naturalWidth", "100");
    page.evaluate("photo.hidden = false").unwrap();
    wait_for(&mut page, SHOWN, "true lime 200 200");
}

#[test]
fn picture_sources_without_sizes_inherit_the_images_fallback_list() {
    let mut page = Page::new(400.0, 300.0);
    let (small, large) = (square("red", 120), square("lime", 240));
    for (loading, sizes) in [("eager", "auto, 100px"), ("lazy", " auto, 100px")] {
        page.load_html(
            &format!(
                "<picture><source srcset=\"{small} 120w, {large} 240w\">
                 <img loading='{loading}' sizes='{sizes}' width=200 height=60></picture>"
            ),
            None,
        );
        wait_for(&mut page, SHOWN, "true red 100 200");
    }
}

#[test]
fn editing_a_picture_descriptor_resizes_the_cached_image_and_following_content() {
    let mut page = Page::new(200.0, 160.0);
    let image = square("lime", 120);
    page.load_html(
        &format!(
            "<!doctype html><style>body {{margin:0}} img {{display:block}}</style>
             <picture><source id=offer srcset=\"{image} 1x\"><img id=photo></picture><div id=after></div>"
        ),
        None,
    );
    page.wait();
    let setup = "const url = photo.currentSrc;
        const sizes = () => [photo.currentSrc === url, photo.naturalWidth, photo.naturalHeight,
            photo.offsetWidth, photo.offsetHeight, after.getBoundingClientRect().top].join();
        sizes()";
    assert_eq!(page.evaluate(setup).unwrap(), "true,120,120,120,120,120");
    for (descriptor, side) in [("2x", 60), ("1.5x", 80), ("1x", 120)] {
        let edit = format!("offer.srcset = url + ' {descriptor}'; 0");
        page.evaluate(&edit).unwrap();
        page.wait();
        let expected = format!("true,{side},{side},{side},{side},{side}");
        assert_eq!(page.evaluate("sizes()").unwrap(), expected, "{descriptor}");
    }
}

#[test]
fn width_density_tracks_the_viewport_even_when_the_url_is_unchanged() {
    let mut page = Page::new(200.0, 200.0);
    let image = "data:image/svg+xml,<svg%20xmlns='http://www.w3.org/2000/svg'%20width='400'%20height='200'/>";
    page.load_html(
        &format!("<img id=photo sizes='50vw' srcset=\"{image} 400w\" style='display:block'>"),
        None,
    );
    page.wait();
    let setup = "const url = photo.currentSrc, loads = [];
        photo.onload = () => loads.push(photo.naturalWidth);
        const state = () => [photo.currentSrc === url, photo.naturalWidth, photo.naturalHeight,
            photo.offsetWidth, photo.offsetHeight].join(); state()";
    assert_eq!(page.evaluate(setup).unwrap(), "true,100,50,100,50");
    page.resize(320.0, 200.0);
    assert_eq!(page.evaluate("state()").unwrap(), "true,160,80,160,80");
    wait_for(&mut page, "loads.join()", "160");
    // Changing only the height leaves 50vw and the selected density alone.
    page.resize(320.0, 240.0);
    page.wait();
    assert_eq!(page.evaluate("loads.join()").unwrap(), "160");
    page.evaluate("photo.sizes = '25vw'").unwrap();
    page.wait();
    assert_eq!(page.evaluate("state()").unwrap(), "true,80,40,80,40");
}

#[test]
fn device_scale_can_select_a_new_density_of_the_same_resource() {
    let mut page = Page::new(200.0, 100.0);
    let image = square("red", 80);
    page.load_html(&format!("<img srcset=\"{image} 1x, {image} 2x\">"), None);
    wait_for(&mut page, SHOWN, "true red 80 80");
    page.set_scale(2.0);
    wait_for(&mut page, SHOWN, "true red 40 40");
    page.set_scale(1.0);
    wait_for(&mut page, SHOWN, "true red 80 80");
}

#[test]
fn pictures_in_frames_follow_the_density_of_the_screen() {
    let (lime, blue) = (square("lime", 20), square("blue", 40));
    let inner = format!("<img srcset=\"{lime} 1x, {blue} 2x\">");
    let html = "<iframe id=f></iframe><script>f.srcdoc = INNER</script>";
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&html.replace("INNER", &format!("`{inner}`")), None);
    let shown = SHOWN.replace("document.", "f.contentDocument.");
    wait_for(&mut page, &shown, "true lime 20 20");
    page.set_scale(2.0);
    wait_for(&mut page, &shown, "true blue 20 20");
    page.set_scale(1.0);
    wait_for(&mut page, &shown, "true lime 20 20");
}

#[test]
fn style_sheets_follow_the_density_of_the_screen() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<style>b { color: red } @media (min-resolution: 1.5dppx) { b { color: lime } }</style><b id=b>b</b>",
        None,
    );
    let state = "getComputedStyle(b).color + matchMedia('(-webkit-min-device-pixel-ratio: 2)').matches";
    assert_eq!(page.evaluate(state).unwrap(), "rgb(255, 0, 0)false");
    page.set_scale(2.0);
    assert_eq!(page.evaluate(state).unwrap(), "rgb(0, 255, 0)true");
}

#[test]
fn picture_type_hints_recognize_supported_png_and_icon_mime_types() {
    // Selection uses the hint before fetching. Use the same decodable
    // resource for both hints to isolate selection from format decoding.
    let (candidate, fallback) = (square("lime", 20), square("red", 10));
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        &format!(
            "<picture><source id=offer type='image/unknown' srcset=\"{candidate}\">
             <img src=\"{fallback}\"></picture>"
        ),
        None,
    );
    wait_for(&mut page, SHOWN, "true red 10 10");
    for kind in ["IMAGE/APNG", "image/vnd.microsoft.icon; version=1"] {
        page.evaluate(&format!("offer.type = '{kind}'")).unwrap();
        wait_for(&mut page, SHOWN, "true lime 20 20");
        page.evaluate("offer.type = 'image/unknown'").unwrap();
        wait_for(&mut page, SHOWN, "true red 10 10");
    }
}

#[test]
fn lazy_pictures_wait_until_the_user_comes_near() {
    let mut page = Page::new(200.0, 100.0);
    let (near, far) = (square("red", 10), square("lime", 10));
    page.load_html(
        &format!(
            "<img loading=lazy src=\"{near}\"><div style='height:5000px'></div>
             <img loading=lazy id=far src=\"{far}\"><script>
             seen = []; for (const i of document.images) i.onload = () => seen.push(i.id || 'near');
             onload = () => seen.push('page')</script>"
        ),
        None,
    );
    wait_for(&mut page, "seen.toSorted().join()", "near,page");
    page.run_until(Duration::from_millis(100), &mut |_| false);
    assert_eq!(page.evaluate("`${seen.length} ${far.complete}`").as_deref(), Ok("2 false"));
    page.scroll_to(4000.0);
    wait_for(&mut page, "`${seen[2]} ${far.complete}`", "far true");
}

#[test]
fn an_observer_can_load_a_picture_just_beyond_nested_scrollports() {
    let mut page = Page::new(320.0, 260.0);
    let picture = square("lime", 10);
    page.load_html(
        &format!(
            "<!doctype html><body style='margin:0'>
             <div style='overflow:auto;width:120px;height:100px'>
               <div style='height:24px'></div>
               <div id=tray style='overflow:auto;width:100px;height:80px'>
                 <div style='height:112px'></div>
                 <img id=tile width=40 height=40 style='display:block' data-src=\"{picture}\">
               </div>
             </div>
             <script>
             const seen = [];
             new IntersectionObserver(([entry]) => {{
                 seen.push([entry.isIntersecting, entry.intersectionRect.height, entry.intersectionRatio].join(':'));
                 if (entry.isIntersecting && !tile.hasAttribute('src')) tile.src = tile.dataset.src;
             }}, {{scrollMargin: '0px 0px 20px', threshold: [0, 0.5]}}).observe(tile);
             </script>"
        ),
        None,
    );
    wait_for(&mut page, "seen.join()", "false:0:0");
    assert_eq!(page.evaluate("tile.hasAttribute('src')").as_deref(), Ok("false"));
    // At y=112 the picture is beyond both scrollports. The outer one limits it to 8px.
    page.evaluate("tray.scrollTop = 24").unwrap();
    wait_for(&mut page, "seen.join()", "false:0:0,true:8:0.2");
    wait_for(&mut page, "tile.naturalWidth", "10");
    page.evaluate("tray.scrollTop = 36").unwrap();
    wait_for(&mut page, "seen.join()", "false:0:0,true:8:0.2,true:20:0.5");
    page.evaluate("tray.scrollTop = 0").unwrap();
    wait_for(&mut page, "seen.join()", "false:0:0,true:8:0.2,true:20:0.5,false:0:0");
}

#[test]
fn only_scrolling_roots_combine_the_two_observer_margins() {
    let mut page = Page::new(320.0, 400.0);
    page.load_html(
        "<!doctype html><style>
         section { width:100px; height:100px; border:5px solid }
         div { height:40px }
         </style>
         <section id=scrolling style='overflow:auto'><div style='height:110px'></div><div></div></section>
         <section id=clipped style='overflow:clip'><div style='height:110px'></div><div></div></section>
         <section id=visible><div style='height:100px'></div><div></div></section>
         <script>
         const seen = [];
         for (const root of document.querySelectorAll('section')) {
             const rootMargin = root.id === 'scrolling' ? '0px 0px 10%' : '0px';
             new IntersectionObserver(([e]) => {
                 seen.push([root.id, e.rootBounds.height, e.intersectionRect.height, e.isIntersecting].join(':'));
             }, {root, rootMargin, scrollMargin: '0px 0px 20%'}).observe(root.lastElementChild);
         }
         </script>",
        None,
    );
    wait_for(
        &mut page,
        "seen.toSorted().join()",
        "clipped:100:0:false,scrolling:130:20:true,visible:110:5:true",
    );
}

/// Tells what an observer hears: whether it is seen, where, and the root's size.
const HEARD: &str = "const seen = [], tell = entries => { for (const e of entries) {
    const r = e.intersectionRect, b = e.rootBounds;
    seen.push([e.isIntersecting, r.x, r.y, r.width, r.height, b && b.width, b && b.height].join(':')) } };";

#[test]
fn targets_in_frames_are_seen_through_the_window_of_the_page() {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><body style='margin:0'><div style='height:300px'></div>
         <iframe id=frame style='display:block;width:100px;height:100px;border:5px solid;padding:3px'
           srcdoc=\"<body style='margin:0;padding-top:20px'><div style='width:50px;height:50px'></div>\"></iframe>
         <div style='height:300px'></div>
         <script>{HEARD} frame.onload = () =>
             new IntersectionObserver(tell).observe(frame.contentDocument.querySelector('div'))</script>"
    );
    page.load_html(&html, None);
    wait_for(&mut page, "seen.join()", "false:0:0:0:0:200:200");
    // The frame's content begins 308px down, and the target 20px below that.
    page.evaluate("scrollTo(0, 150)").unwrap();
    wait_for(&mut page, "seen.slice(1).join()", "true:0:20:50:22:200:200");
    page.evaluate("scrollTo(0, 0)").unwrap();
    wait_for(&mut page, "seen.slice(2).join()", "false:0:0:0:0:200:200");
}

#[test]
fn what_is_seen_of_targets_in_scaled_frames_is_in_their_own_lengths() {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><body style='margin:0;padding-top:150px'>
         <iframe id=frame style='display:block;width:100px;height:100px;border:0;transform:scale(.5);
             transform-origin:0 0' srcdoc=\"<body style='margin:0'><div style='height:100px'></div>\"></iframe>
         <script>{HEARD} frame.onload = () => new IntersectionObserver(tell, {{ threshold: [0, .5, 1] }})
             .observe(frame.contentDocument.querySelector('div'))</script>"
    );
    page.load_html(&html, None);
    wait_for(&mut page, "seen.join()", "true:0:0:100:100:200:200");
    page.evaluate("frame.style.transform = 'scale(2)'").unwrap();
    wait_for(&mut page, "seen.slice(1).join()", "true:0:0:100:25:200:200");
}

#[test]
fn margins_and_root_bounds_stay_from_frames_of_other_origins() {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><body style='margin:0'><div style='height:300px'></div>
         <iframe sandbox=allow-scripts style='display:block;width:100px;height:100px;border:0'
           srcdoc=\"<body style='margin:0'><div style='width:50px;height:50px'></div><script>
             {HEARD} new IntersectionObserver(entries => {{ tell(entries); parent.postMessage(seen.at(-1), '*') }},
                 {{ rootMargin: '500px', scrollMargin: '500px' }}).observe(document.querySelector('div'))
             </script>\"></iframe><div style='height:300px'></div>
         <script>const heard = []; onmessage = e => heard.push(e.data)</script>"
    );
    page.load_html(&html, None);
    wait_for(&mut page, "heard.join()", "false:0:0:0:0::");
    page.evaluate("scrollTo(0, 130)").unwrap();
    wait_for(&mut page, "heard.slice(1).join()", "true:0:0:50:30::");
}

#[test]
fn targets_smaller_than_layout_can_tell_are_seen_in_part() {
    let mut page = Page::new(200.0, 200.0);
    let html =
        "<!doctype html><svg id=box width=1 height=1 viewBox='0 0 1000 1000'
             style='position:absolute;top:0;left:0'><rect id=tile y=-3 width=4 height=4 /></svg>
         <script>const ratios = [];
             new IntersectionObserver(entries => entries.forEach(e => ratios.push(e.intersectionRatio.toFixed(2))),
                 { root: box, threshold: [0, .25, .5, .7, 1] }).observe(tile)</script>";
    page.load_html(html, None);
    wait_for(&mut page, "ratios.join()", "0.25");
    for (at, heard) in [(-2, "0.50"), (-1, "0.75"), (-4, "0.00"), (0, "1.00")] {
        page.evaluate(&format!("ratios.length = 0; tile.setAttribute('y', {at})")).unwrap();
        wait_for(&mut page, "ratios.join()", heard);
    }
}

#[test]
fn targets_count_from_the_first_threshold_and_until_they_are_removed() {
    let mut page = Page::new(200.0, 200.0);
    let html = format!(
        "<!doctype html><body style='margin:0'><div id=tray style='overflow:auto;width:100px;height:100px'>
           <div style='height:80px'></div><div id=tile style='width:50px;height:50px'></div></div>
         <script>{HEARD} const kept = tile;
             new IntersectionObserver(tell, {{ root: tray, threshold: .5 }}).observe(tile)</script>"
    );
    page.load_html(&html, None);
    wait_for(&mut page, "seen.join()", "false:0:80:50:20:100:100");
    page.evaluate("tray.scrollTop = 20").unwrap();
    wait_for(&mut page, "seen.slice(1).join()", "true:0:60:50:40:100:100");
    page.evaluate("kept.remove()").unwrap();
    wait_for(&mut page, "seen.slice(2).join()", "false:0:0:0:0:0:0");
    // It is still watched when it comes back.
    page.evaluate("tray.prepend(kept)").unwrap();
    page.evaluate("tray.scrollTop = 0").unwrap();
    wait_for(&mut page, "seen.slice(3).join()", "true:0:0:50:50:100:100");
}

#[test]
fn intersections_have_times_of_the_window_that_made_the_observer() {
    let mut page = Page::new(200.0, 200.0);
    page.load_html(
        "<!doctype html><p id=text>Text</p><script>
         let found = '';
         setTimeout(() => {
             const frame = document.body.appendChild(document.createElement('iframe')), own = frame.contentWindow;
             new own.IntersectionObserver(([e]) => found = e.time <= own.performance.now()).observe(text);
         }, 200)</script>",
        None,
    );
    wait_for(&mut page, "found", "true");
}

#[test]
fn an_absolute_descendant_can_bypass_the_observer_root() {
    let mut page = Page::new(320.0, 240.0);
    page.load_html(
        "<!doctype html><body style='margin:0'>
         <div id=tray style='overflow:auto;width:100px;height:100px'>
           <div style='position:absolute;top:105px;left:0'>
             <div id=tile style='width:40px;height:40px'></div>
           </div>
         </div>
         <script>
         const seen = [];
         new IntersectionObserver(([e]) => seen.push(e.isIntersecting),
             {root: tray, scrollMargin: '10px'}).observe(tile);
         </script>",
        None,
    );
    wait_for(&mut page, "seen.join()", "false");
    page.evaluate("tray.style.position = 'relative'").unwrap();
    wait_for(&mut page, "seen.join()", "false,true");
}

#[test]
fn decode_rejects_after_the_images_frame_is_removed_or_navigated() {
    for change in ["frame.remove()", "frame.srcdoc = '<p>replacement</p>'"] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html("<iframe id=frame srcdoc='<body></body>'></iframe>", None);
        page.wait();
        let image = square("red", 20);
        page.evaluate(&format!(
            "const old = frame.contentDocument, photo = old.createElement('img');
             photo.src = \"{image}\"; 0"
        ))
        .unwrap();
        wait_for(&mut page, "photo.naturalWidth", "20");
        page.evaluate(&format!("{change}; 0")).unwrap();
        page.wait();
        page.evaluate(
            "let result = '';
             photo.decode().then(() => result = 'loaded', e => result = e.name); 0",
        )
        .unwrap();
        wait_for(&mut page, "result", "EncodingError");
    }
}

#[test]
fn canvases_give_jpeg_files() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><canvas id=c width=32 height=16></canvas><canvas id=empty width=0></canvas><img id=photo>
         <script>
         const pen = c.getContext('2d'), log = [];
         pen.fillStyle = 'rgba(0, 0, 255, 0.5)';
         pen.fillRect(0, 0, 32, 16);
         const url = (...rest) => c.toDataURL(...rest), usual = url('ImAge/jpEg');
         photo.src = usual;
         c.toBlob(b => log.push(b.type), 'image/jpeg', 0.5);
         new OffscreenCanvas(5, 5).convertToBlob({ type: 'image/jpeg' }).then(b => log.push(b.type));
         </script>",
        None,
    );
    wait_for(&mut page, "log.toSorted().join()", "image/jpeg,image/jpeg");
    wait_for(&mut page, "photo.naturalWidth", "32");
    // Black is under it.
    let drawn = "pen.clearRect(0, 0, 32, 16); pen.drawImage(photo, 0, 0);
        const [r, g, b, a] = pen.getImageData(9, 9, 1, 1).data; [r < 9, g < 9, Math.abs(b - 128) < 9, a].join()";
    assert_eq!(page.evaluate(drawn).as_deref(), Ok("true,true,true,255"));
    let kinds = "for (let x = 0; x < 32; x++) { pen.fillStyle = `hsl(${x * 40} 90% 50%)`; pen.fillRect(x, x % 9, 1, 9) }
        const now = url('image/jpeg');
        [[2], [-0.1], ['0.1'], [null], [NaN]].every(([q]) => url('image/jpeg', q) === now) + ' '
        + (url('image/jpeg', 0.1).length < now.length && now.length < url('image/jpeg', 1).length) + ' '
        + [url(), url('image/jpg'), url(null)].every(u => u.startsWith('data:image/png;')) + ' '
        + empty.toDataURL('image/jpeg')";
    assert_eq!(page.evaluate(kinds).as_deref(), Ok("true true true data:,"));
}

#[test]
fn lazy_frames_wait_until_the_user_comes_near() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<div style='height:5000px'></div><iframe loading=lazy srcdoc='<p>inside'></iframe>
         <script>onload = () => isLoaded = true; const text = () => frames[0].document.body.textContent</script>",
        None,
    );
    wait_for(&mut page, "isLoaded", "true");
    page.run_until(Duration::from_millis(100), &mut |_| false);
    assert_eq!(page.evaluate("text()").as_deref(), Ok(""));
    page.evaluate("document.querySelector('iframe').loading = 'eager'").unwrap();
    wait_for(&mut page, "text()", "inside");
}

#[test]
fn frames_hear_of_changes_that_scripts_make_in_a_frame() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<iframe style='width:100px' srcdoc='<p>x'></iframe><script>
         const f = document.querySelector('iframe'); widths = [];
         f.onload = () => {
             f.contentWindow.onresize = () => widths.push(f.contentWindow.innerWidth);
             requestAnimationFrame(() => f.style.width = '150px');
         }</script>",
        None,
    );
    wait_for(&mut page, "widths.join()", "150");
}

#[test]
fn a_lazy_frame_that_goes_elsewhere_does_not_load_what_it_waited_for() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<div style='height:5000px'></div><iframe loading=lazy srcdoc='<p>first'></iframe><script>
         loads = 0; const f = document.querySelector('iframe'); f.onload = () => loads++;
         f.contentWindow.location.href = 'data:text/html,second'</script>",
        None,
    );
    wait_for(&mut page, "loads", "1");
    page.scroll_to(4900.0);
    page.run_until(Duration::from_millis(200), &mut |_| false);
    assert_eq!(page.evaluate("loads").as_deref(), Ok("1"));
}

#[test]
fn a_lazy_frame_that_is_reloaded_still_waits_for_what_it_is_for() {
    for reload in ["location.reload()", "navigation.reload()"] {
        let mut page = Page::new(200.0, 100.0);
        page.load_html(
            &format!(
                "<iframe loading=lazy hidden srcdoc='<p>inside'></iframe><script>
                 loads = 0; failures = 0; onunhandledrejection = () => failures++;
                 const f = document.querySelector('iframe'); f.onload = () => loads++;
                 f.contentWindow.{reload}</script>"
            ),
            None,
        );
        page.run_until(Duration::from_millis(100), &mut |_| false);
        assert_eq!(page.evaluate("[loads, failures].join()").as_deref(), Ok("0,0"), "{reload}");
        page.evaluate("f.hidden = false").unwrap();
        wait_for(&mut page, "loads + frames[0].document.body.textContent", "1inside");
        page.run_until(Duration::from_millis(200), &mut |_| false);
        assert_eq!(page.evaluate("[loads, failures].join()").as_deref(), Ok("1,0"), "{reload}");
    }
}

/// As in `png/progressive/RGB_3x5-progressive.html`, which has masks of single
/// pixels over pictures.
#[test]
fn pixels_of_scaled_pictures_keep_their_edges_if_pages_ask_for_that() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<!doctype html><style>
             body { margin: 0 } canvas, img, div { display: block; width: 100px; height: 10px }
             div { background-size: 100% 100% }
         </style>
         <canvas id=c width=2 height=2></canvas><img id=i><div id=d></div>
         <script>
         const pen = c.getContext('2d');
         pen.fillStyle = '#f00'; pen.fillRect(0, 0, 1, 2);
         pen.fillStyle = '#00f'; pen.fillRect(1, 0, 1, 2);
         i.src = c.toDataURL();
         d.style.backgroundImage = `url(${i.src})`;
         </script>",
        None,
    );
    wait_for(&mut page, "i.complete && i.naturalWidth", "2");
    // Whether all pixels in the middle of a row are one of the two colors.
    let sharp = |page: &mut Page| {
        let mut pixels = vec![0; 200 * 100 * 4];
        page.run_until(Duration::from_millis(50), &mut |_| false);
        page.render(&mut pixels, 200, 100, 1.0);
        [5, 15, 25].map(|y| {
            let row = &pixels[y * 800..y * 800 + 400];
            row.as_chunks::<4>().0.iter().enumerate().all(|(x, pixel)| match x < 50 {
                true => pixel[..3] == [255, 0, 0],
                false => pixel[..3] == [0, 0, 255],
            })
        })
    };
    assert_eq!(sharp(&mut page), [false; 3]);
    for word in ["pixelated", "crisp-edges", "optimizeSpeed"] {
        page.evaluate(&format!("document.body.style.imageRendering = '{word}'")).unwrap();
        assert_eq!(sharp(&mut page), [true; 3], "{word}");
    }
    page.evaluate("document.body.style.imageRendering = 'smooth'").unwrap();
    assert_eq!(sharp(&mut page), [false; 3]);
}

#[test]
fn frames_that_are_gone_have_no_screen() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<!doctype html><iframe id=f></iframe>", None);
    page.wait();
    let read = "(s => [s.width, s.height, s.availWidth, s.availHeight, s.colorDepth].join())";
    page.evaluate("own = f.contentWindow; 0").unwrap();
    assert_eq!(page.evaluate(&format!("{read}(own.screen)")).as_deref(), Ok("200,100,200,100,24"));
    assert_eq!(page.evaluate(&format!("f.remove(); {read}(own.screen)")).as_deref(), Ok("0,0,0,0,24"));
    assert_eq!(page.evaluate(&format!("{read}(screen)")).as_deref(), Ok("200,100,200,100,24"));
}

#[test]
fn addresses_say_when_the_animations_of_a_picture_end() {
    let moving = "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>\
        <rect width='50' height='50' fill='red'><set attributeName='fill' to='lime' begin='3s' dur='0.05s'/></rect></svg>";
    let (red, lime) = ([255, 0, 0, 255], [0, 255, 0, 255]);
    for (range, shown) in [("t=npt:3,3.01", lime), ("t=3", red), ("t=1,2", red)] {
        let mut page = Page::new(200.0, 100.0);
        let address = format!("data:image/svg+xml,{moving}#{range}");
        page.load_html(
            &format!(
                "<body style='margin:0'><div style=\"height:50px;background:url(&quot;{address}&quot;)\">"
            ),
            None,
        );
        page.wait();
        page.run_until(Duration::from_millis(200), &mut |page| {
            pixel(page, 1);
            false
        });
        assert_eq!(pixel(&mut page, 1), shown, "{range}");
    }
}
