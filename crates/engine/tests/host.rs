//! What browsers learn of pages and do with them.

use spook_engine::{FailureKind, Page, Picture, Url, Visit};
use std::path::PathBuf;

/// Files for a test, in a directory of their own.
fn files(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("spook-host-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    for (name, text) in files {
        std::fs::write(directory.join(name), text).unwrap();
    }
    directory
}

fn url(directory: &std::path::Path, name: &str) -> Url {
    Url::from_file_path(directory.join(name)).unwrap()
}

fn open(page: &mut Page, url: Url) {
    page.navigate(url);
    page.wait();
}

const SQUARE: &str =
    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 8 8'><rect width='8' height='8' fill='red'/></svg>";

/// The color in the middle of a picture.
fn middle(picture: &Picture) -> [u8; 4] {
    let (width, height, pixels) = picture.pixels();
    let at = (height as usize / 2 * width as usize + width as usize / 2) * 4;
    pixels[at..][..4].try_into().unwrap()
}

#[test]
fn sites_have_icons() {
    let page_html = "<title>One</title><link rel='shortcut icon' href=icon.svg>";
    let directory = files("icons", &[("one.html", page_html), ("two.html", "Two"), ("icon.svg", SQUARE)]);
    let mut page = Page::new(100.0, 100.0);
    open(&mut page, url(&directory, "one.html"));
    assert_eq!(page.icon(), None);
    page.set_wants_icons(true);
    open(&mut page, url(&directory, "one.html"));
    for _ in 0..500 {
        if page.icon().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            page.poll();
        }
    }
    assert_eq!(page.icon().map(middle), Some([255, 0, 0, 255]));
    // The next page has none, and does not keep this one.
    open(&mut page, url(&directory, "two.html"));
    assert_eq!(page.icon(), None);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn histories_can_be_restored() {
    let directory = files("restore", &[("a.html", "<title>A</title>"), ("b.html", "<title>B</title>")]);
    let mut page = Page::new(100.0, 100.0);
    open(&mut page, url(&directory, "a.html"));
    open(&mut page, url(&directory, "b.html"));
    let (visits, current) = page.visits();
    let titles: Vec<&str> = visits.iter().map(|visit| visit.title.as_str()).collect();
    assert_eq!((titles, current), (vec!["A", "B"], 1));

    let mut page = page.sibling();
    page.restore(visits.clone(), current);
    assert_eq!(page.visits(), (visits, 1));
    assert_eq!(page.url(), None);
    page.reload();
    page.wait();
    assert_eq!((page.title(), page.can_go_back()), ("B", true));
    page.go_back();
    page.wait();
    assert_eq!((page.title(), page.can_go_forward()), ("A", true));
    page.navigate_instead(url(&directory, "b.html"));
    page.wait();
    assert_eq!((page.title(), page.can_go_back()), ("B", false));
    std::fs::remove_dir_all(directory).unwrap();

    // Nothing is there to load.
    page.restore(Vec::<Visit>::new(), 7);
    assert_eq!(page.visits().1, 0);
}

#[test]
fn failures_have_kinds() {
    let mut page = Page::new(100.0, 100.0);
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    for (address, kind) in [
        (format!("http://127.0.0.1:{port}/"), FailureKind::Refused),
        ("file:///spook/is/not/here".to_owned(), FailureKind::File),
        ("gopher://example.org/".to_owned(), FailureKind::Unsupported),
    ] {
        open(&mut page, Url::parse(&address).unwrap());
        let failure = page.failure().unwrap();
        assert_eq!((failure.kind, failure.url.as_str()), (kind, address.as_str()), "{}", failure.detail);
    }
    page.load_html("fine", None);
    assert_eq!(page.failure(), None);
}

#[test]
fn hosts_give_pictures_to_their_own_pages() {
    let mut page = Page::new(10.0, 10.0);
    let picture = page.draw_svg(SQUARE, 8).unwrap();
    assert_eq!(middle(&picture), [255, 0, 0, 255]);
    page.set_picture("icon", Some(picture));
    let html = "<body style='margin:0'><img src='picture:icon' width=10 height=10>";
    let color = |page: &mut Page| {
        page.load_html(html, None);
        page.wait();
        let mut pixels = vec![0; 400];
        page.render(&mut pixels, 10, 10, 1.0);
        [pixels[220], pixels[221]]
    };
    assert_eq!(color(&mut page.sibling()), [255, 0]);
    // Other sessions do not see it.
    assert_eq!(color(&mut page.private_sibling()), [255, 255]);
    page.set_picture("icon", None);
    assert_eq!(color(&mut page), [255, 255]);
}
