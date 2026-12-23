use spook_engine::{Page, Url, parse_address};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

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
    let dir = std::env::temp_dir().join(format!("spook-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret.html"), "<title>secret</title>").unwrap();
    let secret = Url::from_file_path(dir.join("secret.html")).unwrap();
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        &format!("<body style='margin:0'><a style='display:block' href='{secret}'>x</a>"),
        Some(Url::parse("http://127.0.0.1/").unwrap()),
    );
    assert!(page.click(5.0, 5.0));
    page.wait();
    assert_eq!(page.title(), "Can’t open this page");
    // The user may open the same file.
    page.navigate(secret);
    page.wait();
    assert_eq!(page.title(), "secret");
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
