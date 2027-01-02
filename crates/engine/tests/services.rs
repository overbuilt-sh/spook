//! Pages whose network, cookies and stored data are somewhere else.

use spook_engine::{Areas, Browser, Page, Services};
use spook_net::policies::Space;
use spook_net::ports;
use spook_net::{
    Changed, Cookie, Done, Ended, Error, Event, EventStream, Limits, Loading, Loads, Place, Request,
    Response, ScriptCookie, ScriptCookies, Socket, StreamNews, Tell, TellSocket, TellStream, Url,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HTML: &str = "<script>
    document.cookie = 'a=1';
    localStorage.b = 'x' + (localStorage.b ?? '');
    document.title = document.cookie;
    fetch('/gone').catch(() => document.title += ' gone');
</script>";

/// Answers everything itself, and notes what it is asked.
#[derive(Default)]
struct StandIn {
    asked: Mutex<Vec<String>>,
    areas: Mutex<HashMap<String, String>>,
    keeps: bool,
}

impl StandIn {
    fn note(&self, text: String) {
        self.asked.lock().unwrap().push(text);
    }

    fn answer(&self, request: Request) -> Result<Response, Error> {
        self.note(format!("load {}", request.url));
        if request.url.path() != "/" {
            return Err(Error::Network("there is nothing".into()));
        }
        Ok(Response::found(request.url, "text/html", HTML.into()))
    }
}

impl Loads for StandIn {
    fn load(&self, request: Request, done: Done) -> Loading {
        done(self.answer(request));
        Loading::new(|| ())
    }

    fn start(&self, request: Request, mut tell: Tell) -> Loading {
        let result = self.answer(request).map(|mut response| {
            let body = std::mem::take(&mut response.body);
            tell(Event::Start(Box::new(response)));
            tell(Event::Data(body.into()));
        });
        tell(Event::End(result));
        Loading::new(|| ())
    }

    fn preconnect(&self, _: &Url, _: Option<&Place>, _: bool, _: Space) {}

    fn prepare_name(&self, _: &Url, _: Option<&Place>) {}

    fn open_socket(&self, _: Request, _: String, _: Vec<String>, _: Limits, _: TellSocket) -> Socket {
        Socket::new(|_| ())
    }

    fn open_ports(&self, _: ports::Settings, _: ports::Tell) -> ports::Ports {
        ports::Ports::new(|_| ())
    }

    fn listen(&self, _: Request, _: Ended, mut tell: TellStream) -> EventStream {
        tell(StreamNews::Failed);
        EventStream::new(Loading::new(|| ()))
    }

    fn storage_to_clear(&self, _: &dyn Fn(&str) -> bool) -> Vec<String> {
        Vec::new()
    }
}

impl ScriptCookies for StandIn {
    fn text(&self, url: &Url, _: &Place) -> String {
        format!("from {}", url.host_str().unwrap())
    }

    fn list(&self, _: &Url, _: &Place) -> Vec<ScriptCookie> {
        Vec::new()
    }

    fn set(&self, _: &Url, _: &Place, text: &str) -> bool {
        self.note(format!("set {text}"));
        true
    }

    fn changes(&self, _: &[(Url, Place)], _: &mut u64) -> Vec<Changed> {
        Vec::new()
    }

    fn watch(&self, _: Box<dyn Fn() -> bool + Send>) {}
}

impl Areas for StandIn {
    fn read(&self, key: &str) -> String {
        self.areas.lock().unwrap().get(key).cloned().unwrap_or_default()
    }

    fn write(&self, key: &str, text: String) {
        self.areas.lock().unwrap().insert(key.to_owned(), text);
    }

    fn forget(&self, key: &str) {
        self.areas.lock().unwrap().remove(key);
    }

    fn sizes(&self) -> HashMap<String, u64> {
        HashMap::new()
    }
}

impl Browser for StandIn {
    fn cookies(&self, _: &Url) -> Vec<Cookie> {
        Vec::new()
    }

    fn remove_cookies(&self, _: &str) {}

    fn count_cookies(&self) -> BTreeMap<String, usize> {
        BTreeMap::new()
    }

    fn forget_site(&self, _: &str) {}

    fn sign_in(&self, _: &Url, _: &str, _: &str) {}

    fn note_challenge(&self, _: &Url) -> bool {
        false
    }

    fn keeps_data(&self) -> bool {
        self.keeps
    }

    fn save(&self, _: bool) -> Option<Instant> {
        None
    }

    fn finish(&self) {}
}

fn page(stand_in: &Arc<StandIn>) -> Page {
    let (network, cookies) = (stand_in.clone(), stand_in.clone());
    let (areas, browser) = (stand_in.clone(), stand_in.clone());
    Page::with_services(200.0, 100.0, Services { network, cookies, areas, archives: None, browser })
}

fn wait_for(page: &mut Page, title: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while page.title() != title {
        assert!(Instant::now() < end, "the title is {}", page.title());
        page.poll();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn pages_only_have_what_they_are_given() {
    let stand_in = Arc::new(StandIn { keeps: true, ..StandIn::default() });
    let mut first = page(&stand_in);
    first.navigate(Url::parse("https://example.org/").unwrap());
    wait_for(&mut first, "from example.org gone");
    first.save();
    let asked = stand_in.asked.lock().unwrap().join("\n");
    for expected in ["load https://example.org/", "set a=1", "load https://example.org/gone"] {
        assert!(asked.contains(expected), "{expected} is not in {asked}");
    }
    let areas = stand_in.areas.lock().unwrap().clone();
    assert_eq!(areas.keys().collect::<Vec<_>>(), ["https://example.org"]);
    assert_eq!(areas["https://example.org"], "b\tx\n");

    // Another page finds what this one left.
    let mut second = page(&stand_in);
    second.navigate(Url::parse("https://example.org/").unwrap());
    wait_for(&mut second, "from example.org gone");
    assert_eq!(second.evaluate("localStorage.b").as_deref(), Ok("xx"));
}
