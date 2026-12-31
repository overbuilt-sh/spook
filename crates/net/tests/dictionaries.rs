//! What answers are compressed with, and for whom.

use spook_net::{Client, Credentials, Mode, Request, Url};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// The requests that came, with their headers.
type Seen = Arc<Mutex<Vec<String>>>;

const TEXT: &str = "This is a test dictionary.\n";
/// Its hash as a header has it.
const HASH: &str = ":U5abz16WDg7b8KS93msLPpOB4Vbef1uRzoORYkJw9BY=:";
/// The dictionary compressed with itself.
const SHARED: &[u8] = b"\xffDCB\x53\x96\x9b\xcf\x5e\x96\x0e\x0e\xdb\xf0\xa4\xbd\xde\x6b\x0b\x3e\
    \x93\x81\xe1\x56\xde\x7f\x5b\x91\xce\x83\x91\x62\x42\x70\xf4\x16\
    \xa1\xd0\x00\xc0\x2f\x01\x10\xc4\x84\x0a\x05";

/// Starts a server with a dictionary for everything on it, something that is
/// compressed with that, and some that lead elsewhere or clear what is there.
fn serve() -> (Url, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let seen = Seen::default();
    let noted = seen.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let head: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let Some(path) = head.first().and_then(|line| line.split(' ').nth(1)) else { continue };
            let use_it = "Use-As-Dictionary: match=\"/*\", id=\"one\"\r\nCache-Control: max-age=99\r\n\
                          Vary: accept-encoding, available-dictionary\r\nAccess-Control-Allow-Origin: *\r\n";
            let clears = |what: &str| format!("Clear-Site-Data: \"{what}\"\r\n");
            let (headers, body) = match path {
                "/dictionary" => (use_it.to_owned(), TEXT.as_bytes()),
                "/closed" => (use_it.replace("Access-Control-Allow-Origin: *\r\n", ""), TEXT.as_bytes()),
                "/shared" => ("Content-Encoding: dcb\r\n".to_owned(), SHARED),
                "/clear-cookies" => (clears("cookies"), &b""[..]),
                "/clear-storage" => (clears("storage"), &b""[..]),
                "/clear-cache" => (clears("cache"), &b""[..]),
                _ => (String::new(), &b"text"[..]),
            };
            let start = format!(
                "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            noted.lock().unwrap().push(head.join("\n"));
            let _ = stream.write_all(&[start.as_bytes(), body].concat());
        }
    });
    (url, seen)
}

fn header(seen: &Seen, name: &str) -> Option<String> {
    let seen = seen.lock().unwrap();
    let mut lines = seen.last().unwrap().lines().filter_map(|line| line.split_once(": "));
    lines.find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.to_owned())
}

#[test]
fn answers_go_on_from_what_the_server_sent_before() {
    let (url, seen) = serve();
    let client = Client::default();
    let ask = |path: &str| client.fetch(&Request::get(url.join(path).unwrap(), url.clone()));
    let offered = || header(&seen, "available-dictionary");
    // Nobody can read this without one.
    assert!(ask("/shared").is_err());
    assert_eq!((offered(), header(&seen, "dictionary-id")), (None, None));
    assert_eq!(header(&seen, "accept-encoding").as_deref(), Some("gzip, deflate, br, zstd"));
    assert_eq!(ask("/dictionary").unwrap().body, TEXT.as_bytes());
    assert_eq!(ask("/shared").unwrap().body, TEXT.as_bytes());
    assert_eq!(offered().as_deref(), Some(HASH));
    assert_eq!(header(&seen, "dictionary-id").as_deref(), Some("\"one\""));
    assert_eq!(header(&seen, "accept-encoding").as_deref(), Some("gzip, deflate, br, zstd, dcb, dcz"));
    // It is still in the cache, although the request would be another one now.
    let count = seen.lock().unwrap().len();
    assert_eq!(ask("/dictionary").unwrap().body, TEXT.as_bytes());
    assert_eq!(seen.lock().unwrap().len(), count);
    // Parts are of what a file is without any of this.
    let headers = vec![("Range".to_owned(), "bytes=0-1".to_owned())];
    client.fetch(&Request { headers, ..Request::get(url.join("/a").unwrap(), url.clone()) }).unwrap();
    assert_eq!((offered(), header(&seen, "accept-encoding").as_deref()), (None, Some("identity")));
}

#[test]
fn dictionaries_go_with_the_cookies_and_the_cache() {
    let (url, seen) = serve();
    for (path, stays) in [("/clear-storage", true), ("/clear-cookies", false), ("/clear-cache", false)] {
        let client = Client::default();
        let ask = |path: &str| client.fetch(&Request::get(url.join(path).unwrap(), url.clone())).unwrap();
        ask("/dictionary");
        ask(path);
        assert_eq!(header(&seen, "available-dictionary").as_deref(), Some(HASH));
        ask("/a");
        assert_eq!(header(&seen, "available-dictionary").is_some(), stays, "{path}");
    }
}

#[test]
fn pages_need_to_be_allowed_to_read_what_is_shared() {
    let (url, seen) = serve();
    let page = Url::parse("https://a.example/").unwrap();
    let get = |path: &str, mode, credentials| Request {
        mode,
        credentials,
        ..Request::get(url.join(path).unwrap(), page.clone())
    };
    let is_offered = |client: &Client, mode, credentials| {
        let _ = client.fetch(&get("/a", mode, credentials));
        header(&seen, "available-dictionary").is_some()
    };
    // What the page cannot read is no dictionary, and is not compressed with one.
    let client = Client::default();
    let _ = client.fetch(&get("/dictionary", Mode::NoCors, Credentials::Omit));
    assert!(!is_offered(&client, Mode::Cors, Credentials::Omit));
    let client = Client::default();
    client.fetch(&get("/dictionary", Mode::Cors, Credentials::Omit)).unwrap();
    assert!(is_offered(&client, Mode::Cors, Credentials::Omit));
    assert!(!is_offered(&client, Mode::NoCors, Credentials::Omit));
    // Nor does it tell a server who asks without cookies.
    assert!(!is_offered(&client, Mode::Cors, Credentials::Include));
    // Neither does asking for it again when it is in the cache already.
    let client = Client::default();
    let _ = client.fetch(&get("/closed", Mode::NoCors, Credentials::Omit));
    assert!(client.fetch(&get("/closed", Mode::Cors, Credentials::Omit)).is_err());
    assert!(!is_offered(&client, Mode::Cors, Credentials::Omit));
    // And a page that others can change gets none of it.
    let open = Url::parse("http://a.example/").unwrap();
    let client = Client::default();
    let request = Request::get(url.join("/dictionary").unwrap(), open);
    client.fetch(&Request { mode: Mode::Cors, credentials: Credentials::Omit, ..request.clone() }).unwrap();
    let other = Request { url: url.join("/a").unwrap(), mode: Mode::Cors, ..request };
    let _ = client.fetch(&other);
    assert_eq!(header(&seen, "available-dictionary"), None);
}
