//! What is used again, and by whom.

use spook_net::policies::{Destination, Policies, Space};
use spook_net::{CacheMode, Client, Cookies, Credentials, Files, Mode, Place, Request, Response, Url};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<String>>>;

/// Starts a server that answers with these headers, and with how many requests
/// it got as the body. A request that names the current tag gets a 304.
fn serve(headers: &'static str) -> (Url, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/a", listener.local_addr().unwrap())).unwrap();
    let seen = Seen::default();
    let noted = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let noted = noted.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                loop {
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") {
                        if reader.read_line(&mut head).unwrap_or(0) == 0 {
                            return;
                        }
                    }
                    let mut noted = noted.lock().unwrap();
                    noted.push(head.to_ascii_lowercase());
                    let body = noted.len().to_string();
                    drop(noted);
                    let is_known = head.to_ascii_lowercase().contains("if-none-match: \"1\"");
                    let answer = match is_known {
                        true => format!("HTTP/1.1 304 Not Modified\r\nX-New: {body}\r\n\r\n"),
                        false => {
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                                body.len()
                            )
                        }
                    };
                    reader.get_mut().write_all(answer.as_bytes()).unwrap();
                }
            });
        }
    });
    (url, seen)
}

fn page(name: &str) -> Url {
    Url::parse(&format!("http://{name}.example/")).unwrap()
}

fn body(client: &Client, request: &Request) -> String {
    String::from_utf8(client.fetch(request).unwrap().body).unwrap()
}

/// A directory of its own that goes away in the end.
struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("spook-cache-{name}-{}", std::process::id())))
    }

    fn client(&self, may_write: bool) -> Client {
        Client::with_cache(Arc::new(Cookies::default()), &self.0, may_write).unwrap()
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn fresh_answers_are_used_again_by_the_same_site() {
    let (url, seen) = serve("Cache-Control: max-age=100\r\nSet-Cookie: a=b\r\n");
    let client = Client::default();
    let own = Request::get(url.clone(), page("a"));
    assert_eq!((body(&client, &own), body(&client, &own)), ("1".into(), "1".into()));
    // Another site could tell what the first did.
    let other = Request::get(url.clone(), page("b"));
    assert_eq!((body(&client, &other), body(&client, &other)), ("2".into(), "2".into()));
    // And what came with cookies is not for those who ask without.
    let plain = Request { credentials: Credentials::Omit, ..own.clone() };
    assert_eq!((body(&client, &plain), body(&client, &plain)), ("3".into(), "3".into()));
    // Another session has nothing to do with this one.
    assert_eq!(body(&Client::default(), &own), "4");
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[test]
fn old_answers_are_asked_about() {
    let (url, seen) = serve("Cache-Control: no-cache\r\nETag: \"1\"\r\nX-New: 0\r\n");
    let client = Client::default();
    let request = Request::get(url, page("a"));
    body(&client, &request);
    let again: Response = client.fetch(&request).unwrap();
    assert_eq!((again.status, again.body.as_slice(), again.header("x-new")), (200, &b"1"[..], Some("2")));
    assert!(seen.lock().unwrap()[1].contains("if-none-match: \"1\"\r\n"));
    // Who asks like that sees the answer to it.
    let own = Request { headers: vec![("If-None-Match".into(), "\"1\"".into())], ..request };
    assert_eq!(client.fetch(&own).unwrap().status, 304);
}

#[test]
fn requests_choose_what_they_want() {
    let (url, _) = serve("Cache-Control: max-age=100\r\n");
    let client = Client::default();
    let with = |cache| Request { cache, ..Request::get(url.clone(), page("a")) };
    assert!(client.fetch(&with(CacheMode::OnlyIfCached)).is_err());
    assert_eq!(body(&client, &with(CacheMode::NoStore)), "1");
    assert_eq!(body(&client, &with(CacheMode::Default)), "2");
    assert_eq!(body(&client, &with(CacheMode::NoCache)), "3");
    assert_eq!(body(&client, &with(CacheMode::ForceCache)), "3");
    assert_eq!(body(&client, &with(CacheMode::Reload)), "4");
    assert_eq!(body(&client, &with(CacheMode::OnlyIfCached)), "4");
    // What was sent there may have changed it.
    let post = Request { method: "POST".into(), ..with(CacheMode::Default) };
    assert_eq!((body(&client, &post), body(&client, &with(CacheMode::Default))), ("5".into(), "6".into()));
}

#[test]
fn answers_depend_on_headers_they_name() {
    let (url, _) = serve("Cache-Control: max-age=100\r\nVary: Accept-Language, Cookie\r\n");
    let client = Client::default();
    let request = Request::get(url.clone(), url.clone());
    let german = Request { headers: vec![("Accept-Language".into(), "de".into())], ..request.clone() };
    assert_eq!((body(&client, &request), body(&client, &german)), ("1".into(), "2".into()));
    assert_eq!(body(&client, &german), "2");
}

#[test]
fn servers_say_which_parts_of_a_query_do_not_matter() {
    let (url, _) = serve("Cache-Control: max-age=100\r\nNo-Vary-Search: params=(\"from\")\r\n");
    let client = Client::default();
    let with = |query: &str, method: &str| {
        let url = url.join(query).unwrap();
        body(&client, &Request { method: method.into(), ..Request::get(url, page("a")) })
    };
    assert_eq!((with("?id=1&from=a", "GET"), with("?from=b&id=1", "GET")), ("1".into(), "1".into()));
    assert_eq!((with("?id=2&from=a", "GET"), with("?id=1", "GET")), ("2".into(), "1".into()));
    // What was sent there may have changed the others as well.
    assert_eq!((with("?id=1&from=c", "POST"), with("?id=1", "GET")), ("3".into(), "4".into()));
    assert_eq!(with("?id=2", "GET"), "2");
}

#[test]
fn what_is_on_its_way_is_not_asked_for_again() {
    let ask = |headers, destination| {
        let (url, seen) = serve(headers);
        let client = Client::default();
        let (sender, answers) = channel();
        let loading: Vec<_> = (0..4)
            .map(|_| {
                let sender = sender.clone();
                let request = Request { destination, ..Request::get(url.clone(), page("a")) };
                client.load(request, move |answer| sender.send(answer.unwrap().body).unwrap())
            })
            .collect();
        for _ in &loading {
            answers.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        seen.lock().unwrap().len()
    };
    assert_eq!(ask("Cache-Control: max-age=60\r\n", Destination::Style), 1);
    // What may not be kept is for one of them only.
    assert_eq!(ask("Cache-Control: no-store\r\n", Destination::Style), 4);
    // Scripts may mean to ask several times.
    assert_eq!(ask("Cache-Control: no-store\r\n", Destination::Empty), 4);
}

#[test]
fn who_asks_can_be_content_with_an_old_answer() {
    let (url, seen) = serve("Cache-Control: max-age=0\r\n");
    let client = Client::default();
    let ask = |seconds| {
        let good_for = Duration::from_secs(seconds);
        client.fetch(&Request { good_for, ..Request::get(url.clone(), page("a")) }).unwrap();
        seen.lock().unwrap().len()
    };
    assert_eq!([ask(60), ask(60), ask(0), ask(60)], [1, 1, 2, 2]);
}

#[test]
fn some_old_answers_do_until_there_is_a_new_one() {
    let (url, seen) = serve("Cache-Control: max-age=0, stale-while-revalidate=100\r\n");
    let client = Client::default();
    let request = Request::get(url, page("a"));
    assert_eq!((body(&client, &request), body(&client, &request)), ("1".into(), "1".into()));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(body(&client, &request), "2");
}

#[test]
fn answers_outlast_the_session_only_with_a_profile() {
    let directory = Directory::new("outlast");
    let (url, _) = serve("Cache-Control: max-age=100\r\nETag: \"\u{1f}\"\r\n");
    let request = Request::get(url.clone(), page("a"));
    let client = directory.client(true);
    assert_eq!(body(&client, &request), "1");
    client.finish();
    let reader = directory.client(false);
    assert_eq!(body(&reader, &request), "1");
    assert_eq!(body(&reader, &Request::get(url.clone(), page("b"))), "2");
    assert_eq!(body(&reader, &Request { credentials: Credentials::Omit, ..request.clone() }), "3");
    // That one did not write.
    drop(reader);
    assert_eq!(body(&directory.client(false), &Request::get(url.clone(), page("b"))), "4");
    // What was changed is not found again.
    body(&client, &Request { method: "DELETE".into(), ..request.clone() });
    client.finish();
    assert_eq!(body(&directory.client(false), &request), "6");
}

#[cfg(unix)]
#[test]
fn only_the_user_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let directory = Directory::new("private");
    let (url, _) = serve("Cache-Control: max-age=100\r\n");
    let client = directory.client(true);
    body(&client, &Request::get(url, page("a")));
    client.finish();
    let mode = |path: PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(directory.0.clone()), 0o700);
    let files: Vec<_> = std::fs::read_dir(&directory.0).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    assert_eq!(mode(files[0].path()), 0o600);
}

#[test]
fn incomplete_answers_are_not_kept() {
    let (url, _) = serve("Cache-Control: max-age=100\r\nContent-Encoding: gzip\r\n");
    let client = Client::default();
    let request = Request::get(url, page("a"));
    assert!(client.fetch(&request).is_err());
    let stored = Request { cache: CacheMode::OnlyIfCached, ..request };
    assert!(client.fetch(&stored).is_err());
}

#[test]
fn permission_is_asked_for_once() {
    let (url, seen) = serve(
        "Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: x-a\r\nAccess-Control-Max-Age: 100\r\n",
    );
    let client = Client::default();
    let ask = |site: &str, header: &str| {
        let headers = vec![(header.to_owned(), "1".to_owned())];
        let request = Request {
            mode: Mode::Cors,
            credentials: Credentials::Omit,
            headers,
            ..Request::get(url.clone(), page(site))
        };
        let is_allowed = client.fetch(&request).is_ok();
        let all: Vec<String> = seen.lock().unwrap().drain(..).collect();
        (is_allowed, all.iter().map(|head| head.split(' ').next().unwrap().to_owned()).collect::<Vec<_>>())
    };
    let both = ["options".to_owned(), "get".to_owned()];
    assert_eq!(ask("a", "X-A"), (true, both.to_vec()));
    assert_eq!(ask("a", "X-A"), (true, vec!["get".to_owned()]));
    // Neither for others, nor for anything else.
    assert_eq!(ask("b", "X-A"), (true, both.to_vec()));
    assert_eq!(ask("a", "X-B"), (false, vec!["options".to_owned()]));
}

#[test]
fn frames_of_other_sites_have_their_own() {
    let (url, _) = serve("Cache-Control: max-age=100\r\n");
    let client = Client::default();
    let place = |top: &str, is_foreign| Place { is_foreign, ..Place::top(&page(top)) };
    let from = |place| Request { place: Some(place), ..Request::get(url.clone(), page("frame")) };
    let get = |place| body(&client, &from(place));
    assert_eq!((get(place("a", false)), get(place("a", false))), ("1".into(), "1".into()));
    // It could find out what the page around it has loaded.
    assert_eq!((get(place("a", true)), get(place("a", true))), ("2".into(), "2".into()));
    // Nor does it learn what it did elsewhere, or as a page itself.
    assert_eq!(get(place("b", true)), "3");
    assert_eq!(get(place("frame", false)), "4");
}

#[test]
fn servers_can_have_their_answers_forgotten() {
    let (url, _) = serve("Cache-Control: max-age=100\r\n");
    let (clearing, _) = serve("Clear-Site-Data: \"cache\"\r\nCache-Control: max-age=100\r\n");
    let client = Client::default();
    let own = Request::get(url.clone(), page("a"));
    body(&client, &own);
    // Others cannot do that.
    body(&client, &Request::get(clearing.clone(), page("a")));
    assert_eq!(body(&client, &own), "1");
    let first = Request::get(clearing.clone(), page("a"));
    body(&client, &Request { url: clearing.join("/b").unwrap(), ..first.clone() });
    assert_ne!(body(&client, &first), "1");
}

#[test]
fn what_is_removed_is_gone_from_the_disk() {
    let directory = Directory::new("clear");
    let (url, _) = serve("Cache-Control: max-age=100\r\n");
    let [a, b] = ["a", "b"].map(|name| Request::get(url.clone(), page(name)));
    let client = directory.client(true);
    assert_eq!((body(&client, &a), body(&client, &b)), ("1".into(), "2".into()));
    client.finish();
    drop(client);
    // This has nothing in memory yet.
    let client = directory.client(true);
    client.clear_cache(|site, _| site == "http://a.example");
    assert_eq!((body(&client, &a), body(&client, &b)), ("3".into(), "2".into()));
    client.finish();
    drop(client);
    let client = directory.client(true);
    client.clear_cache(|_, url| url.path() == "/a");
    client.finish();
    let files = std::fs::read_dir(&directory.0).unwrap();
    let text = files.map(|file| std::fs::read(file.unwrap().path()).unwrap()).collect::<Vec<_>>().concat();
    assert!(!String::from_utf8_lossy(&text).contains("127.0.0.1"));
}

#[test]
fn known_answers_are_held_to_what_servers_allow() {
    let headers = "Cache-Control: max-age=100\r\nCross-Origin-Resource-Policy: same-origin\r\n";
    let (url, seen) = serve(headers);
    let client = Client::default();
    let place = Some(Place::top(&page("a")));
    let credentials = Credentials::Include;
    let own = Request { place: place.clone(), credentials, ..Request::get(url.clone(), url.clone()) };
    assert_eq!(body(&client, &own), "1");
    let known = client.fetch(&own).unwrap();
    assert!(known.times.is_cached && known.times.protocol.is_empty());
    let foreign = Request { place, credentials, mode: Mode::NoCors, ..Request::get(url.clone(), page("a")) };
    assert!(client.fetch(&foreign).is_err());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn data_of_others_is_not_for_pages_that_cannot_read_it() {
    let (url, _) = serve("Content-Type: application/json\r\nX-Content-Type-Options: nosniff\r\n");
    let client = Client::default();
    let request = Request { mode: Mode::NoCors, ..Request::get(url.clone(), page("a")) };
    assert!(client.fetch(&request).is_err());
    let (sender, events) = std::sync::mpsc::channel();
    let _loading = client.start(request, move |event| sender.send(event).unwrap());
    assert!(matches!(events.recv().unwrap(), spook_net::Event::End(Err(_))));
    assert_eq!(body(&client, &Request::get(url.clone(), url)), "3");
}

#[test]
fn answers_remember_where_they_are_from() {
    let (url, seen) = serve("Cache-Control: max-age=100\r\n");
    let directory = Directory::new("space");
    let request = |space| {
        let policies = Policies::default();
        policies.set_space(space);
        let place = Some(Place::top(&page("a")));
        Request { policies: Some(policies.into()), place, ..Request::get(url.clone(), url.clone()) }
    };
    let client = directory.client(true);
    assert_eq!(client.fetch(&request(Space::Loopback)).unwrap().space, Space::Loopback);
    // What is known is no way around what the network does not allow.
    assert!(client.fetch(&request(Space::Public)).is_err());
    client.finish();
    drop(client);
    let client = directory.client(true);
    assert!(client.fetch(&request(Space::Local)).is_err());
    let known = client.fetch(&request(Space::Loopback)).unwrap();
    assert!(known.times.is_cached);
    assert_eq!((known.space, known.policies().space()), (Space::Loopback, Space::Loopback));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn files_are_not_kept() {
    let (url, seen) = serve("Cache-Control: max-age=100\r\n");
    let client = Client::default();
    let request = Request { files: Files::Always, ..Request::get(url, None) };
    for count in ["1", "2"] {
        let response = client.fetch(&request).unwrap();
        let mut body = String::new();
        response.rest.unwrap().take().unwrap().read_to_string(&mut body).unwrap();
        assert_eq!((body.as_str(), response.body.len()), (count, 0));
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
}
