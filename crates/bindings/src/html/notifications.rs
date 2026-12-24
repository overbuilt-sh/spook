//! Messages that the system shows: <https://notifications.spec.whatwg.org/>
//!
//! Known gaps: workers have none, pictures are not shown, and any `lang` is taken
//! for a language.

use super::permission_status::{Permission, Permit, permit};
use super::structured_clone;
use crate::dom::events;
use crate::jobs;
use crate::webidl::Member::{Get, Handler, Method, Static, StaticGet};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::SystemTime;

/// What the system should show.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Notice {
    /// Its number on the page.
    pub id: u64,
    pub title: String,
    pub body: String,
    pub is_silent: bool,
}

/// What became of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Noticed {
    Shown,
    Clicked,
    Closed,
    Failed,
}

struct Notification {
    /// None until it is shown.
    id: Cell<Option<u64>>,
    is_closed: Cell<bool>,
    title: String,
    words: [(&'static str, String); 6],
    tag: String,
    timestamp: f64,
    renotify: bool,
    silent: Option<bool>,
    stays: bool,
    data: Value,
}

impl State for Notification {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.data);
    }
}

/// Those that are shown. They stay until they are closed, as they can be
/// clicked until then.
#[derive(Default)]
pub struct Notices {
    all: RefCell<BTreeMap<u64, (ObjectId, u32, String)>>,
    last: Cell<u64>,
}

impl Notices {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.all.borrow().values().for_each(|(object, ..)| tracer.object(*object));
    }

    /// Nobody hears of those of a closed window, but they are still shown.
    pub fn close(&self, realm: Option<u32>) {
        self.all.borrow_mut().retain(|_, (_, own, _)| realm.is_some_and(|realm| *own != realm));
    }
}

/// Whether this is a page of its own, or one of the same site in it.
fn is_own(cx: &Cx) -> bool {
    cx.world.open_windows().first().is_some_and(|top| top.origin == cx.window().origin)
}

pub fn is_allowed(cx: &Cx) -> bool {
    cx.window().is_secure && is_own(cx)
}

fn word(permit: Permit) -> &'static str {
    match permit {
        Permit::Ask => "default",
        Permit::Granted => "granted",
        Permit::Denied => "denied",
    }
}

fn request_permission(cx: &mut Cx) -> JsResult {
    let callback = if cx.arg(0).is_undefined() { Value::Null } else { cx.function(0)? };
    let promise: Value = cx.vm.new_host_promise().into();
    let done = |cx: &mut Cx, values: &[Value], permit: Permit| {
        let Ok(word) = cx.new_string(word(permit)) else { return };
        cx.hold(&[word]);
        if values[1] != Value::Null {
            cx.call_back(values[1], Value::Undefined, &[word]);
        }
        crate::fetch::body::settle(cx, values[0], Ok(word));
    };
    let now = permit(cx, Permission::Notifications);
    // Sites that ask before the user did anything only want to be a nuisance.
    if now == Permit::Ask && cx.window().user.is_active() {
        let tell = jobs::expect(cx, vec![promise, callback], done);
        cx.world.embedder.ask_permit(Permission::Notifications, Box::new(tell));
    } else {
        cx.queue(vec![promise, callback], move |cx, values| done(cx, values, now));
    }
    Ok(promise)
}

fn construct(cx: &mut Cx) -> JsResult {
    let title = cx.string(0)?;
    let options = cx.dict(1)?;
    let mut text = |name: &'static str| -> JsResult<(&'static str, String)> {
        Ok((name, cx.member_string(options, name)?.unwrap_or_default()))
    };
    let (dir, lang, body) = (text("dir")?, text("lang")?, text("body")?);
    let (_, tag) = text("tag")?;
    let (mut image, mut icon, mut badge) = (text("image")?, text("icon")?, text("badge")?);
    let dir = match dir.1.as_str() {
        "" => ("dir", "auto".to_owned()),
        "auto" | "ltr" | "rtl" => dir,
        _ => return cx.type_error("There is no such direction"),
    };
    let document = cx.window().document.get();
    for (_, address) in [&mut image, &mut icon, &mut badge] {
        if !address.is_empty() {
            *address = cx.world.resolve(document, address).map(String::from).unwrap_or_default();
        }
    }
    let timestamp = match cx.member(options, "timestamp")? {
        Some(time) => cx.vm.to_number(time)?.trunc(),
        None => {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
            now.map_or(0.0, |time| time.as_millis() as f64)
        }
    };
    let renotify = cx.member_bool(options, "renotify")?;
    let silent = cx.member(options, "silent")?.filter(|silent| !silent.is_nullish());
    let silent = silent.map(|silent| cx.vm.to_boolean(silent));
    let stays = cx.member_bool(options, "requireInteraction")?;
    let data = match cx.member(options, "data")? {
        Some(data) => {
            let stored = structured_clone::store(cx, data, &[])?;
            structured_clone::load(cx, &stored)?
        }
        None => Value::Null,
    };
    cx.hold(&[data]);
    if let Some(actions) = cx.member(options, "actions")?
        && !cx.vm.values_of(actions)?.is_empty()
    {
        return cx.type_error("Only service workers can show notifications with actions");
    }
    if renotify && tag.is_empty() {
        return cx.type_error("Only a notification with a tag can take the place of another");
    }
    let words = [dir, lang, body, image, icon, badge];
    let is_silent = silent == Some(true);
    let notice = Notice { id: 0, title: title.clone(), body: words[2].1.clone(), is_silent };
    let (id, is_closed) = Default::default();
    let object = cx.construct(Notification {
        id,
        is_closed,
        title,
        words,
        tag,
        timestamp,
        renotify,
        silent,
        stays,
        data,
    })?;
    cx.queue(vec![object], move |cx, values| show(cx, values[0], notice));
    Ok(object)
}

fn show(cx: &mut Cx, object: Value, notice: Notice) {
    let (Value::Object(id), Some(own)) = (object, cx.state_of::<Notification>(object)) else { return };
    if permit(cx, Permission::Notifications) != Permit::Granted {
        events::fire(cx, object, "error", false, false);
        return;
    }
    // A script can change its mind right away.
    if own.is_closed.get() {
        events::fire(cx, object, "close", false, false);
        return;
    }
    let world = cx.world.clone();
    let number = world.notices.last.get() + 1;
    world.notices.last.set(number);
    own.id.set(Some(number));
    // One takes the place of another with the same tag.
    let same = |(_, (_, _, tag)): &(&u64, &(ObjectId, u32, String))| !tag.is_empty() && *tag == own.tag;
    let before = world.notices.all.borrow().iter().find(same).map(|(id, _)| *id);
    let mine = (id, cx.window().realm, own.tag.clone());
    world.notices.all.borrow_mut().insert(number, mine);
    if let Some(before) = before {
        world.embedder.close_notice(before);
        tell(cx, before, Noticed::Closed);
    }
    let is_silent = notice.is_silent || before.is_some() && !own.renotify;
    world.embedder.notify(Notice { id: number, is_silent, ..notice });
}

fn tell(cx: &mut Cx, id: u64, what: Noticed) {
    let known = cx.world.notices.all.borrow().get(&id).cloned();
    let Some((object, realm, _)) = known else { return };
    cx.hold(&[object.into()]);
    let kind = match what {
        Noticed::Shown => "show",
        Noticed::Clicked => "click",
        Noticed::Closed => "close",
        Noticed::Failed => "error",
    };
    if matches!(what, Noticed::Closed | Noticed::Failed) {
        cx.world.notices.all.borrow_mut().remove(&id);
    }
    cx.in_realm(realm, |cx| events::fire(cx, object.into(), kind, false, kind == "click"));
}

/// Tells a page what became of what it showed.
pub fn noticed(vm: &mut Vm, world: &Rc<World>, id: u64, what: Noticed) {
    world.task(vm, |cx| {
        if what == Noticed::Clicked {
            // The page may open something now.
            let realm = cx.world.notices.all.borrow().get(&id).map(|(_, realm, _)| *realm);
            if let Some(realm) = realm {
                let window = cx.world.window_of(realm);
                super::user_activation::notify(cx, &window);
            }
        }
        tell(cx, id, what);
    });
}

fn text_of(cx: &mut Cx, name: &str) -> JsResult {
    let own = cx.state::<Notification>()?;
    let text = own.words.iter().find(|(known, _)| *known == name).map_or("", |(_, text)| text);
    cx.new_string(text)
}

pub const NOTIFICATION: Interface =
    interface("Notification").extends("EventTarget").constructor(1, construct).members(&[
        StaticGet("permission", |cx| {
            let permit = permit(cx, Permission::Notifications);
            cx.new_string(word(permit))
        }),
        StaticGet("maxActions", |_| Ok(0.0.into())),
        Static("requestPermission", 0, |cx| {
            let result = request_permission(cx);
            crate::webidl::promise_for(cx.vm, result)
        }),
        Handler("onclick"),
        Handler("onshow"),
        Handler("onerror"),
        Handler("onclose"),
        Get("title", |cx| {
            let own = cx.state::<Notification>()?;
            cx.new_string(&own.title)
        }),
        Get("dir", |cx| text_of(cx, "dir")),
        Get("lang", |cx| text_of(cx, "lang")),
        Get("body", |cx| text_of(cx, "body")),
        Get("image", |cx| text_of(cx, "image")),
        Get("icon", |cx| text_of(cx, "icon")),
        Get("badge", |cx| text_of(cx, "badge")),
        Get("tag", |cx| {
            let own = cx.state::<Notification>()?;
            cx.new_string(&own.tag)
        }),
        Get("timestamp", |cx| Ok(cx.state::<Notification>()?.timestamp.into())),
        Get("renotify", |cx| Ok(cx.state::<Notification>()?.renotify.into())),
        Get("silent", |cx| Ok(cx.state::<Notification>()?.silent.map_or(Value::Null, Value::Bool))),
        Get("requireInteraction", |cx| Ok(cx.state::<Notification>()?.stays.into())),
        Get("data", |cx| Ok(cx.state::<Notification>()?.data)),
        Get("actions", |cx| {
            cx.cached("actions", |cx| {
                let list = cx.vm.new_array(Vec::new());
                cx.freeze(list)?;
                Ok(list.into())
            })
        }),
        Method("close", 0, |cx| {
            let own = cx.state::<Notification>()?;
            own.is_closed.set(true);
            if let Some(id) = own.id.get().filter(|id| cx.world.notices.all.borrow().contains_key(id)) {
                cx.world.embedder.close_notice(id);
                cx.queue(Vec::new(), move |cx, _| tell(cx, id, Noticed::Closed));
            }
            Ok(Value::Undefined)
        }),
    ]);
