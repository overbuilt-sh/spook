//! Telling workers which cookies changed, if they want to know:
//! <https://cookiestore.spec.whatwg.org/#CookieStoreManager>

use super::container::{self, Registration};
use super::{Inside, ServiceWorkers, Setting, global};
use crate::dom::events;
use crate::html::cookies::{CHANGE_EVENT, lists};
use crate::post::lock;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, State, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_net::{Changed, Place, ScriptCookies};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

const KIND: &str = "cookiechange";

/// Which cookies a registration wants to hear of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subscription {
    /// Any name if there is none.
    pub name: Option<String>,
    /// Where they are sent.
    pub url: Url,
}

/// How workers hear of changes, once one of them wants to.
#[derive(Default)]
pub struct Watch {
    is_on: AtomicBool,
    /// Whether changes were not looked at yet.
    has_news: AtomicBool,
    /// Whether someone looks at them, and workers do not have their events yet.
    is_telling: AtomicBool,
    /// How many of them were. Whoever looks at them holds this, so that workers
    /// hear of them in their order.
    seen: Mutex<u64>,
}

impl Watch {
    /// Whether workers may be about to hear of something. In this order, as news
    /// are taken only after `is_telling` is set.
    pub fn is_busy(&self) -> bool {
        self.has_news.load(Ordering::Acquire) || self.is_telling.load(Ordering::Acquire)
    }
}

impl ServiceWorkers {
    /// Listens to changes of cookies from now on, if someone wants that. Only
    /// this turns it on, and `inside` is locked meanwhile.
    pub(super) fn watch_cookies(self: &Arc<Self>, inside: &Inside) {
        let wanted = inside.life.registrations.values().filter(|own| !own.cookies.is_empty());
        let Some(setting) = wanted.filter_map(|own| inside.settings.get(&own.key)).next() else { return };
        if self.cookies.is_on.load(Ordering::Acquire) {
            return;
        }
        let cookies = setting.home.loader.cookies();
        cookies.changes(&[], &mut lock(&self.cookies.seen));
        // Others wait for `inside` while they hold the number, but only from now on.
        self.cookies.is_on.store(true, Ordering::Release);
        let (all, own) = (Arc::downgrade(self), Arc::downgrade(&cookies));
        cookies.watch(Box::new(move || {
            let (Some(all), Some(cookies)) = (all.upgrade(), own.upgrade()) else { return false };
            // Whoever changed it holds locks, and has better things to do.
            if !all.cookies.has_news.swap(true, Ordering::AcqRel) {
                std::thread::spawn(move || all.cookies_changed(&*cookies, &mut lock(&all.cookies.seen)));
            }
            true
        }));
    }

    /// <https://cookiestore.spec.whatwg.org/#process-cookie-changes>
    fn cookies_changed(self: &Arc<Self>, cookies: &dyn ScriptCookies, seen: &mut u64) {
        self.cookies.is_telling.store(true, Ordering::Release);
        self.cookies.has_news.store(false, Ordering::Release);
        let wanted = self.inside().wanted_cookies();
        let whose: Vec<_> = wanted.iter().map(|wanted| wanted.whose.clone()).collect();
        let changes = cookies.changes(&whose, seen);
        self.change(|inside| {
            for change in changes {
                for worker in inside.listeners(&wanted, &change) {
                    let change = change.clone();
                    self.dispatch(inside, worker, Box::new(|_, _| {}), move |world, _, token| {
                        let make = move |cx: &mut Cx| {
                            let lists = lists(cx, &change);
                            events::create(cx, "ExtendableCookieChangeEvent", KIND, [false; 3], &lists)
                        };
                        global::dispatch(world, token, None, make, |_, _, _| {});
                    });
                }
            }
            self.cookies.is_telling.store(false, Ordering::Release);
            // Pages may have waited to know whether anything comes of this.
            inside.clients.values().for_each(|reach| reach.post.call());
        });
    }

    /// Calls `look` with what a registration wants to hear of.
    fn with_cookies<T>(
        self: &Arc<Self>,
        registration: u64,
        look: impl FnOnce(&mut Vec<Subscription>) -> T,
    ) -> Option<T> {
        // What happened so far is for those who wanted to hear of it by now, and
        // nobody looks at what comes next before this is done.
        let mut seen = self.cookies.is_on.load(Ordering::Acquire).then(|| lock(&self.cookies.seen));
        if let Some(seen) = &mut seen {
            let cookies = {
                let inside = self.inside();
                let own = inside.life.registrations.get(&registration)?;
                inside.settings.get(&own.key)?.home.loader.cookies()
            };
            self.cookies_changed(&*cookies, seen);
        }
        self.change(|inside| {
            let own = inside.life.registrations.get_mut(&registration)?;
            let before = own.cookies.clone();
            let result = look(&mut own.cookies);
            if own.cookies != before {
                inside.life.touch(registration);
                self.watch_cookies(inside);
            }
            Some(result)
        })
    }
}

/// Something that a registration has to see to hear of a change.
struct Wanted {
    registration: u64,
    whose: (Url, Place),
    /// None if this is its scope.
    subscription: Option<Subscription>,
}

impl Inside {
    /// What registrations want to hear of. The scope of each comes first.
    fn wanted_cookies(&self) -> Vec<Wanted> {
        let mut wanted = Vec::new();
        for (id, own) in self.life.registrations.iter().filter(|(_, own)| !own.cookies.is_empty()) {
            let Some(Setting { place, .. }) = self.settings.get(&own.key) else { continue };
            let whose = |url: &Url| (url.clone(), place.clone());
            wanted.push(Wanted { registration: *id, whose: whose(&own.scope), subscription: None });
            wanted.extend(own.cookies.iter().map(|subscription| Wanted {
                registration: *id,
                whose: whose(&subscription.url),
                subscription: Some(subscription.clone()),
            }));
        }
        wanted
    }

    /// The workers that want to hear of a change.
    fn listeners(&self, wanted: &[Wanted], change: &Changed) -> Vec<u64> {
        let seen = || change.seen_by.iter().filter_map(|index| wanted.get(*index));
        let scopes = seen().filter(|wanted| wanted.subscription.is_none());
        let listening = scopes.filter(|scope| {
            seen().filter(|wanted| wanted.registration == scope.registration).any(|wanted| {
                let name = wanted.subscription.as_ref().map(|subscription| &subscription.name);
                name.is_some_and(|name| name.as_ref().is_none_or(|name| *name == change.cookie.name))
            })
        });
        listening.filter_map(|scope| self.life.registrations.get(&scope.registration)?.active).collect()
    }
}

/// The state of a `CookieStoreManager`: its registration.
struct Manager(Value);

impl State for Manager {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

/// `registration.cookies`
pub fn manager(cx: &mut Cx) -> JsResult {
    let own = cx.this;
    cx.create("CookieStoreManager", Manager(own))
}

fn with<T>(cx: &mut Cx, look: impl FnOnce(&mut Vec<Subscription>) -> T) -> JsResult<Option<T>> {
    let own = cx.state::<Manager>()?.0;
    let Some(id) = cx.state_of::<Registration>(own).map(|own| own.id) else { return Ok(None) };
    let (_, all) = container::all(cx)?;
    Ok(all.with_cookies(id, look))
}

/// The argument of the methods.
fn given(cx: &mut Cx) -> JsResult<Vec<Subscription>> {
    let own = cx.state::<Manager>()?.0;
    let Some(scope) = cx.state_of::<Registration>(own).map(|own| own.scope.clone()) else {
        return Ok(Vec::new());
    };
    let list = cx.arg(0);
    if !list.is_object() {
        return cx.type_error("The subscriptions are no list");
    }
    let mut all = Vec::new();
    for entry in cx.vm.values_of(list)? {
        cx.hold(&[entry]);
        if !matches!(entry, Value::Object(_) | Value::Undefined | Value::Null) {
            return cx.type_error("A subscription is no object");
        }
        let entry = entry.as_object();
        let name = cx.member_string(entry, "name")?.map(|name| name.trim_matches([' ', '\t']).to_owned());
        let url = match cx.member_string(entry, "url")? {
            Some(address) => cx.world.resolve(cx.window().document.get(), &address),
            None => Some(scope.clone()),
        };
        let Some(url) = url.filter(|url| url.as_str().starts_with(scope.as_str())) else {
            return cx.type_error("The address is not within the scope of the registration");
        };
        all.push(Subscription { name, url });
    }
    Ok(all)
}

pub const MANAGER: Interface = interface("CookieStoreManager").with_service_workers().secure().members(&[
    Async("subscribe", 1, |cx| {
        let given = given(cx)?;
        with(cx, |own| {
            for wanted in given {
                if !own.contains(&wanted) {
                    own.push(wanted);
                }
            }
        })?;
        Ok(Value::Undefined)
    }),
    Async("getSubscriptions", 0, |cx| {
        let mut list = Vec::new();
        for Subscription { name, url } in with(cx, |own| own.clone())?.unwrap_or_default() {
            let object = cx.vm.new_object();
            cx.hold(&[object.into()]);
            if let Some(name) = name {
                let name = cx.vm.new_string(&name);
                cx.put(object, "name", name);
            }
            let url = cx.vm.new_string(url.as_str());
            cx.put(object, "url", url);
            list.push(object.into());
        }
        Ok(cx.vm.new_array(list).into())
    }),
    Async("unsubscribe", 1, |cx| {
        let given = given(cx)?;
        with(cx, |own| own.retain(|known| !given.contains(known)))?;
        Ok(Value::Undefined)
    }),
]);

pub const EVENT: Interface = Interface { name: "ExtendableCookieChangeEvent", ..CHANGE_EVENT }
    .within("ServiceWorkerGlobalScope")
    .extends("ExtendableEvent");

#[cfg(test)]
mod tests {
    use super::super::{Home, lifecycle};
    use super::*;
    use crate::embedder::{Loader, Request, Response};
    use crate::post::Commons;
    use spook_net::policies::Space;
    use spook_net::{Access, Cookies, Limits, Socket, TellSocket};

    struct Nothing;

    impl Loader for Nothing {
        fn load(&self, _: Request, _: Box<dyn FnOnce(Result<Response, String>) + Send>) {}
        fn open_socket(&self, _: Request, _: String, _: Vec<String>, _: Limits, _: TellSocket) -> Socket {
            Socket::new(|_| ())
        }
        fn wake(&self) {}
    }

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    /// Adds a registration, whose worker has the same number, in a document at a
    /// place that wants to hear of a name, or any, at an address.
    fn add(inside: &mut Inside, id: u64, scope: &str, place: Place, name: Option<&str>, wanted: &str) {
        let (key, scope) = (id.to_string(), url(scope));
        let mut own = lifecycle::Registration::new(key.clone(), scope.clone(), Default::default());
        own.cookies.push(Subscription { name: name.map(str::to_owned), url: url(wanted) });
        own.active = Some(id);
        inside.life.registrations.insert(id, own);
        let home = Home {
            loader: Arc::new(Nothing),
            region: Default::default(),
            limits: Default::default(),
            stores: Default::default(),
        };
        let (space, origin) = (Space::Public, scope.origin());
        inside
            .settings
            .insert(key, Setting { home, place, space, origin, commons: Commons::new(Default::default()) });
    }

    #[test]
    fn workers_hear_only_of_cookies_that_they_see() {
        const APP: &str = "https://a.example.org/app/";
        let within = |top: &str| Place::top(&url(top)).inside(&url(APP));
        let mut inside = Inside::default();
        add(&mut inside, 1, APP, Place::top(&url(APP)), None, APP);
        add(&mut inside, 2, APP, within("https://other.org/"), None, APP);
        let (sibling, insecure) = ("https://b.example.org/", "http://a.example.org/");
        add(&mut inside, 3, sibling, Place::top(&url(sibling)), None, sibling);
        add(&mut inside, 4, insecure, Place::top(&url(insecure)), None, insecure);
        add(&mut inside, 5, APP, Place::top(&url(APP)), Some("named"), "https://a.example.org/app/deep/");

        let (jar, mut seen) = (Cookies::default(), 0);
        let mut set = |from: &str, access: Access, cookie: &str| {
            assert!(jar.set(&url(from), cookie, &access), "{cookie}");
            let wanted = inside.wanted_cookies();
            let whose: Vec<_> = wanted.iter().map(|wanted| wanted.whose.clone()).collect();
            let changes = ScriptCookies::changes(&jar, &whose, &mut seen);
            // What nobody sees does not even get here.
            assert!(changes.iter().all(|change| !change.seen_by.is_empty()));
            let name = cookie.split('=').next().unwrap();
            assert!(changes.iter().all(|change| change.cookie.name == name), "{cookie}");
            let heard =
                changes.iter().flat_map(|change| inside.listeners(&wanted, change)).collect::<Vec<_>>();
            (heard, changes.len())
        };
        let server = |from: &str| Access::user(&url(from));
        for (from, cookie, expected) in [
            // Servers keep these from scripts, also when they go.
            (APP, "h1=1; Path=/; HttpOnly", vec![]),
            (APP, "h1=2; Path=/; HttpOnly", vec![]),
            (APP, "h1=; Path=/; HttpOnly; Max-Age=0", vec![]),
            (APP, "h2=1; Path=/; Domain=example.org; HttpOnly", vec![]),
            (APP, "named=1; Path=/app/deep; HttpOnly", vec![]),
            // Hosts, and all below a domain.
            (APP, "a1=1; Path=/", vec![1, 4]),
            (APP, "a2=1; Path=/; Domain=example.org", vec![1, 3, 4]),
            (sibling, "a3=1; Path=/", vec![3]),
            ("https://example.org/", "a4=1; Path=/", vec![]),
            ("https://deep.a.example.org/", "a5=1; Path=/", vec![]),
            ("https://other.org/", "a6=1; Path=/", vec![]),
            // Paths: that of the scope counts as well as the one that is wanted.
            (APP, "b1=1; Path=/app", vec![1]),
            (APP, "b2=1; Path=/ap", vec![]),
            (APP, "b3=1; Path=/app/deep", vec![]),
            (APP, "named=1; Path=/app", vec![1, 5]),
            (APP, "named=1; Path=/app/deep/", vec![]),
            (APP, "c1=1; Path=/; Secure", vec![1]),
            // Only these get to other sites.
            (APP, "d1=1; Path=/; Secure; SameSite=Strict", vec![1]),
            (APP, "d2=1; Path=/; Secure; SameSite=None", vec![1, 2]),
        ] {
            let (heard, count) = set(from, server(from), cookie);
            assert_eq!(heard, expected, "{cookie} from {from}");
            assert!(count == 0 || !cookie.contains("HttpOnly"), "{cookie}");
        }
        let split = "Path=/; Secure; SameSite=None; Partitioned";
        for (place, expected) in [
            (Place::top(&url(APP)), vec![1]),
            (within("https://other.org/"), vec![2]),
            (within("https://third.org/"), vec![]),
        ] {
            let access = Access::script(&url(APP), &place);
            assert_eq!(set(APP, access, &format!("e1=1; {split}")).0, expected, "{place:?}");
        }
        assert_eq!(set(APP, server(APP), &format!("e2=1; {split}; HttpOnly")), (vec![], 0));
    }
}
