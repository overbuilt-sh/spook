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
