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
    /// How many of them were. Whoever looks at them holds this, so that workers
    /// hear of them in their order.
    seen: Mutex<u64>,
}

impl Watch {
    pub fn has_news(&self) -> bool {
        self.has_news.load(Ordering::Acquire)
    }
}

impl ServiceWorkers {
    /// Listens to changes of cookies from now on, if someone wants that.
    pub(super) fn watch_cookies(self: &Arc<Self>, inside: &Inside) {
        let wanted = inside.life.registrations.values().filter(|own| !own.cookies.is_empty());
        let Some(setting) = wanted.filter_map(|own| inside.settings.get(&own.key)).next() else { return };
        if self.cookies.is_on.swap(true, Ordering::Relaxed) {
            return;
        }
        let cookies = setting.home.loader.cookies();
        cookies.changes(&[], &mut lock(&self.cookies.seen));
        let (all, own) = (Arc::downgrade(self), Arc::downgrade(&cookies));
        cookies.watch(Box::new(move || {
            let (Some(all), Some(cookies)) = (all.upgrade(), own.upgrade()) else { return false };
            // Whoever changed it holds locks, and has better things to do.
            if !all.cookies.has_news.swap(true, Ordering::AcqRel) {
                std::thread::spawn(move || all.cookies_changed(&*cookies));
            }
            true
        }));
    }

    /// <https://cookiestore.spec.whatwg.org/#process-cookie-changes>
    fn cookies_changed(self: &Arc<Self>, cookies: &dyn ScriptCookies) {
        let mut seen = lock(&self.cookies.seen);
        self.cookies.has_news.store(false, Ordering::Release);
        let wanted = self.inside().wanted_cookies();
        let whose: Vec<_> = wanted.iter().map(|wanted| wanted.whose.clone()).collect();
        let changes = cookies.changes(&whose, &mut seen);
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
