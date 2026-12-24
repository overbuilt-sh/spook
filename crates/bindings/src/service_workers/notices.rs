//! Notifications that belong to a registration, so that its worker hears of
//! them: <https://notifications.spec.whatwg.org/#persistent-notification>
//!
//! Known gap: a page of the site has to be open to show them, and they are gone
//! from the lists once the browser is closed.

use super::container::{self, Registration};
use super::{ClientKind, Inside, ServiceWorkers, global};
use crate::dom::events;
use crate::fetch::body;
use crate::html::notifications::{self, Details, Noticed};
use crate::html::permission_status::{Permission, Permit, permit};
use crate::html::{cross_origin, navigable};
use crate::jobs;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::{JsResult, Value, Vm};
use spook_net::policies::ReferrerPolicy;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// How many a site can have at once. The oldest go first.
const MOST: usize = 64;

/// The numbers of these on all pages have this bit, so that any page knows them
/// that is in the tab once the user does something.
const KEPT: u64 = 1 << 52;

/// One that is shown.
pub struct Kept {
    id: u64,
    key: String,
    registration: u64,
    /// The client whose page shows it.
    client: String,
    details: Arc<Details>,
}

impl Inside {
    /// The window of a storage key that was used last.
    fn window_of(&self, key: &str) -> Option<String> {
        let of_key = self.life.clients.iter().filter(|(_, client)| client.key == key);
        let windows = of_key.filter_map(|(id, _)| {
            let reach = self.clients.get(id)?;
            let is_top = matches!(reach.kind, ClientKind::Window { is_nested: false, .. });
            is_top.then_some(((reach.order.1, reach.order.0), id))
        });
        windows.max().map(|(_, id)| id.clone())
    }

    fn close_notices(&mut self, is_it: impl Fn(&Kept) -> bool) -> usize {
        let closed: Vec<Kept> = self.notices.extract_if(.., |kept| is_it(kept)).collect();
        for kept in &closed {
            if let Some(reach) = self.clients.get(&kept.client) {
                let id = KEPT | kept.id;
                reach.post.send(move |world, _| world.embedder.close_notice(id));
            }
        }
        closed.len()
    }

    /// Another document took the place of one that shows some.
    pub(super) fn hand_notices(&mut self, old: &str, new: &str) {
        for kept in self.notices.iter_mut().filter(|kept| kept.client == old) {
            new.clone_into(&mut kept.client);
        }
    }

    /// Everything of a storage key is forgotten.
    pub(super) fn forget_notices(&mut self, key: &str) {
        self.close_notices(|kept| kept.key == key);
        self.permits.remove(key);
    }
}

impl ServiceWorkers {
    /// Has a page show one. Returns whether there is any that can.
    fn show_notice(&self, key: &str, registration: u64, details: Details) -> bool {
        let mut inside = self.inside();
        let Some(client) = inside.window_of(key) else { return false };
        let is_again = !details.tag.is_empty()
            && inside.close_notices(|k| k.key == key && k.details.tag == details.tag) > 0;
        let of_key: Vec<u64> = inside.notices.iter().filter(|k| k.key == key).map(|k| k.id).collect();
        if of_key.len() >= MOST {
            inside.close_notices(|kept| kept.id == of_key[0]);
        }
        let id = inside.next();
        let mut notice = details.notice(KEPT | id);
        notice.is_silent |= is_again && !details.renotify;
        if let Some(reach) = inside.clients.get(&client) {
            reach.post.send(move |world, _| world.embedder.notify(notice));
        }
        let (key, details) = (key.to_owned(), Arc::new(details));
        inside.notices.push(Kept { id, key, registration, client, details });
        true
    }

    pub(crate) fn close_notice(&self, id: u64) {
        self.inside().close_notices(|kept| kept.id == id);
    }

    /// The user did something with one.
    fn noticed(self: &Arc<Self>, id: u64, what: Noticed) {
        self.change(|inside| {
            let Some(at) = inside.notices.iter().position(|kept| kept.id == id) else { return };
            let kind = match what {
                Noticed::Shown => return,
                Noticed::Failed => {
                    inside.notices.remove(at);
                    return;
                }
                Noticed::Clicked => "notificationclick",
                Noticed::Closed => "notificationclose",
            };
            let (registration, details) =
                (inside.notices[at].registration, inside.notices[at].details.clone());
            if what == Noticed::Closed {
                inside.notices.remove(at);
            }
            let active = inside.life.registrations.get(&registration).and_then(|own| own.active);
            let hears = |worker: &u64| {
                inside.life.workers.get(worker).is_some_and(|worker| worker.events.contains(kind))
            };
            let Some(worker) = active.filter(hears) else { return };
            self.dispatch(inside, worker, Box::new(|_, _| {}), move |world, _, token| {
                fire(world, kind, id, details, token);
            });
        });
    }

    /// Lets a page open a tab for a worker. Returns whether there is one that can.
    fn open_window(&self, worker: u64, url: Url, tell: impl FnOnce(bool) + Send + 'static) -> bool {
        let inside = self.inside();
        let client = inside.life.key_of(worker).and_then(|key| inside.window_of(key));
        let Some(reach) = client.and_then(|client| inside.clients.get(&client)) else { return false };
        reach.post.send(move |world, _| {
            world.queue_for(Some(&world.window_of(0)), Vec::new(), move |cx, _| {
                tell(navigable::open_beside(cx, url, true, ReferrerPolicy::NoReferrer));
            });
        });
        true
    }

    /// Brings the tab of a client to the front. Returns whether it is there.
    fn focus_client(&self, client: &str) -> bool {
        let inside = self.inside();
        let Some(reach) = inside.clients.get(client) else { return false };
        let client = client.to_owned();
        reach.post.send(move |world, _| {
            let Some(window) = container::window_of(world, &client) else { return };
            let own = window.navigable.clone();
            world.queue_for(Some(&window), Vec::new(), move |cx, _| cross_origin::bring_forward(cx, &own));
        });
        true
    }
}

fn fire(world: &Rc<World>, kind: &'static str, id: u64, details: Arc<Details>, token: u64) {
    if let Some(own) = global::service(world).filter(|_| kind == "notificationclick") {
        own.user.act();
    }
    let make = move |cx: &mut Cx| {
        let notification = notifications::kept(cx, details, id).unwrap_or(Value::Null);
        cx.hold(&[notification]);
        let action = cx.vm.new_string("");
        let fields = [("notification", notification), ("action", action)];
        events::create(cx, "NotificationEvent", kind, [false; 3], &fields)
    };
    global::dispatch(world, token, None, make, |_, _, _| {});
}

/// The user did something with a notification. Returns whether it is one of these.
pub fn noticed(world: &World, id: u64, what: Noticed) -> bool {
    let is_kept = id & KEPT != 0;
    if is_kept {
        world.embedder.service_workers().noticed(id & !KEPT, what);
    }
    is_kept
}

/// Lets the workers of a page know whether they may show notifications.
pub fn tell_permit(window: &Window, permit: Permit) {
    if let Some(key) = window.storage_key().filter(|_| window.is_secure && window.navigable.is_top()) {
        window.view.service_workers().inside().permits.insert(key, permit);
    }
}

/// What the user said to the site of a service worker, or `None` elsewhere.
pub fn permit_inside(world: &World) -> Option<Permit> {
    let own = global::service(world)?;
    let inside = own.all.inside();
    let known = inside.life.key_of(own.id).and_then(|key| inside.permits.get(key));
    Some(known.copied().unwrap_or(Permit::Denied))
}

/// `registration.showNotification(title, options)`
pub fn show(cx: &mut Cx) -> JsResult {
    let own = cx.state::<Registration>()?;
    let details = notifications::read(cx, true)?;
    let (key, all) = container::all(cx)?;
    if !own.is_active() {
        return cx.type_error("The registration has no active worker");
    }
    if permit(cx, Permission::Notifications) != Permit::Granted {
        return cx.type_error("The user did not allow notifications");
    }
    if !all.show_notice(&key, own.id, details) {
        return cx.type_error("No page of the site is open to show the notification");
    }
    Ok(Value::Undefined)
}

/// `registration.getNotifications({ tag })`
pub fn list(cx: &mut Cx) -> JsResult {
    let own = cx.state::<Registration>()?;
    let options = cx.dict(0)?;
    let tag = cx.member_string(options, "tag")?.unwrap_or_default();
    let (_, all) = container::all(cx)?;
    let found: Vec<(u64, Arc<Details>)> = {
        let inside = all.inside();
        let of_own = inside.notices.iter().filter(|kept| kept.registration == own.id);
        let fitting = of_own.filter(|kept| tag.is_empty() || kept.details.tag == tag);
        fitting.map(|kept| (kept.id, kept.details.clone())).collect()
    };
    let mut objects = Vec::new();
    for (id, details) in found {
        let object = notifications::kept(cx, details, id)?;
        cx.hold(&[object]);
        objects.push(object);
    }
    Ok(cx.vm.new_array(objects).into())
}

/// `clients.openWindow(url)`. It does not wait for the new page, so nobody gets
/// to know which client that is.
pub fn open_window(cx: &mut Cx) -> JsResult {
    let address = cx.string(0)?;
    let url = cx.world.resolve(cx.window().document.get(), &address);
    let Some(url) = url.filter(|url| !matches!(url.scheme(), "about" | "view-source")) else {
        return cx.type_error("The address is not one that a window can go to");
    };
    let world = cx.world.clone();
    let Some(own) = global::service(&world).filter(|own| own.user.use_up()) else {
        return cx.throw("InvalidAccessError", "Only the user can open a window");
    };
    let promise = cx.vm.new_host_promise().into();
    let tell = jobs::expect(cx, vec![promise], |cx, values, is_open: bool| {
        let result = if is_open { Ok(Value::Null) } else { cx.type_error("The window could not be opened") };
        body::settle(cx, values[0], result);
    });
    if !own.all.open_window(own.id, url, tell) {
        return cx.type_error("No page of the site is open");
    }
    Ok(promise)
}

/// `client.focus()`
pub fn focus(cx: &mut Cx, client: &str) -> JsResult<()> {
    let world = cx.world.clone();
    match global::service(&world).filter(|own| own.user.use_up()) {
        None => cx.throw("InvalidAccessError", "Only the user can move the focus"),
        Some(own) if own.all.focus_client(client) => Ok(()),
        Some(_) => cx.type_error("The window is closed"),
    }
}

/// What the user did last with a notification of a worker.
#[derive(Default)]
pub struct Acted(Cell<Option<Instant>>);

impl Acted {
    /// How long a worker may take to open something because of that.
    const TRANSIENT: Duration = Duration::from_secs(5);

    fn act(&self) {
        self.0.set(Some(Instant::now()));
    }

    /// Whether the user did something just now that nothing was opened for.
    fn use_up(&self) -> bool {
        self.0.take().is_some_and(|last| last.elapsed() < Self::TRANSIENT)
    }
}

/// Tells the workers of the page what the user says now.
pub fn permits_changed(vm: &mut Vm, world: &Rc<World>) {
    world.task(vm, |cx| {
        for window in cx.world.open_windows() {
            tell_permit(&window, window.view.permit(Permission::Notifications));
        }
    });
}
