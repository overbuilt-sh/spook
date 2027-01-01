//! `navigator.permissions`: <https://w3c.github.io/permissions/>. What does not
//! exist here is denied. Workers know what the window that started them may do.

use super::{geolocation, notifications, storage_access};
use crate::capture;
use crate::dom::events;
use crate::service_workers;
use crate::webidl::Member::{Async, Get, Handler};
use crate::webidl::{Cx, Interface, State, interface};
use crate::workers;
use crate::world::World;
use spook_js::{JsResult, ObjectId, Tracer, Value, Vm};
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

const NAMES: &[&str] = &[
    "accelerometer",
    "ambient-light-sensor",
    "background-fetch",
    "background-sync",
    "bluetooth",
    "camera",
    "display-capture",
    "geolocation",
    "gyroscope",
    "magnetometer",
    "microphone",
    "midi",
    "nfc",
    "notifications",
    "persistent-storage",
    "push",
    "screen-wake-lock",
    "speaker-selection",
    "storage-access",
    "xr-spatial-tracking",
];

/// What sites may only do if the user agrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Permission {
    Location,
    Notifications,
    Camera,
    Microphone,
}

/// What the user said about it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Permit {
    /// Nothing yet.
    #[default]
    Ask,
    Granted,
    Denied,
}

/// Takes the answer of the user.
pub type TellPermit = Box<dyn FnOnce(Permit) + Send>;

/// What a window or worker may do, for the workers that it starts.
#[derive(Clone, Copy, Debug)]
pub struct Permits {
    location: Permit,
    notifications: Permit,
    camera: Permit,
    microphone: Permit,
}

impl Permits {
    pub const NONE: Self = Self {
        location: Permit::Denied,
        notifications: Permit::Denied,
        camera: Permit::Denied,
        microphone: Permit::Denied,
    };

    pub fn of(cx: &Cx) -> Self {
        Self {
            location: permit(cx, Permission::Location),
            notifications: permit(cx, Permission::Notifications),
            camera: permit(cx, Permission::Camera),
            microphone: permit(cx, Permission::Microphone),
        }
    }

    fn get(self, permission: Permission) -> Permit {
        match permission {
            Permission::Location => self.location,
            Permission::Notifications => self.notifications,
            Permission::Camera => self.camera,
            Permission::Microphone => self.microphone,
        }
    }
}

/// Whether a document or worker may do it.
pub fn permit(cx: &Cx, permission: Permission) -> Permit {
    if permission == Permission::Notifications
        && let Some(permit) = service_workers::permit_inside(&cx.world)
    {
        return permit;
    }
    if let Some(inside) = cx.world.inside() {
        return inside.permits.get().get(permission);
    }
    let is_allowed = match permission {
        Permission::Location => geolocation::is_allowed(cx),
        Permission::Notifications => notifications::is_allowed(cx),
        Permission::Camera => capture::is_allowed(cx, Feature::CAMERA),
        Permission::Microphone => capture::is_allowed(cx, Feature::MICROPHONE),
    };
    if is_allowed { cx.world.embedder.permit(permission) } else { Permit::Denied }
}

struct Status {
    name: String,
    state: Cell<&'static str>,
}

/// Those that can change, with their windows. The oldest are forgotten if a
/// script asks again and again.
#[derive(Default)]
pub struct Statuses(RefCell<VecDeque<(ObjectId, u32, Permission)>>);

const MOST: usize = 256;

impl Statuses {
    pub fn trace(&self, tracer: &mut Tracer) {
        self.0.borrow().iter().for_each(|(object, ..)| tracer.object(*object));
    }

    /// Forgets those of a window, or all of them.
    pub fn close(&self, realm: Option<u32>) {
        self.0.borrow_mut().retain(|(_, own, _)| realm.is_some_and(|realm| *own != realm));
    }
}

/// Tells scripts if the user said something else than before.
pub fn permits_changed(vm: &mut Vm, world: &Rc<World>) {
    service_workers::permits_changed(vm, world);
    tell(vm, world);
}

/// Tells the scripts of this thread, and those of the workers that it started.
pub fn tell(vm: &mut Vm, world: &Rc<World>) {
    let known: Vec<_> = world.statuses.0.borrow().iter().copied().collect();
    for (object, realm, permission) in known {
        world.task(vm, |cx| {
            cx.in_realm(realm, |cx| {
                let Some(status) = cx.state_of::<Status>(object.into()) else { return };
                let state = word(permit(cx, permission));
                if status.state.replace(state) != state {
                    events::fire(cx, object.into(), "change", false, false);
                }
            });
        });
    }
    world.task(vm, capture::permits_changed);
    world.task(vm, workers::permits_changed);
}

impl State for Status {}

fn word(permit: Permit) -> &'static str {
    match permit {
        Permit::Ask => "prompt",
        Permit::Granted => "granted",
        Permit::Denied => "denied",
    }
}

fn query(cx: &mut Cx) -> JsResult {
    let descriptor = cx.dict(0)?;
    let Some(name) = cx.member_string(descriptor, "name")? else {
        return cx.type_error("The permission has no name");
    };
    let permission = match name.as_str() {
        "geolocation" => Some(Permission::Location),
        "notifications" => Some(Permission::Notifications),
        "camera" => Some(Permission::Camera),
        "microphone" => Some(Permission::Microphone),
        _ => None,
    };
    if let Some(permission) = permission {
        let state = Cell::new(word(permit(cx, permission)));
        let status = cx.create("PermissionStatus", Status { name, state })?;
        if let Value::Object(object) = status {
            let mut known = cx.world.statuses.0.borrow_mut();
            if known.len() == MOST {
                known.pop_front();
            }
            known.push_back((object, cx.window().realm, permission));
        }
        return Ok(status);
    }
    let state = match name.as_str() {
        // Workers have neither a clipboard nor a frame that could ask.
        "clipboard-write" | "clipboard-read" | "storage-access" if cx.world.inside().is_some() => "denied",
        // The user has to click first, but is not asked.
        "clipboard-write" => "granted",
        // What the user said before is up to the host.
        "clipboard-read" => "prompt",
        "storage-access" if storage_access::may_ask(cx, &cx.window()) => "granted",
        name if NAMES.contains(&name) => "denied",
        _ => return cx.type_error("There is no permission with this name"),
    };
    cx.create("PermissionStatus", Status { name, state: Cell::new(state) })
}

pub const PERMISSIONS: Interface = interface("Permissions").everywhere().members(&[Async("query", 1, query)]);

pub const PERMISSION_STATUS: Interface =
    interface("PermissionStatus").everywhere().extends("EventTarget").members(&[
        Get("name", |cx| {
            let status = cx.state::<Status>()?;
            cx.new_string(&status.name)
        }),
        Get("state", |cx| {
            let status = cx.state::<Status>()?;
            cx.new_string(status.state.get())
        }),
        Handler("onchange"),
    ]);

pub fn permissions(cx: &mut Cx) -> JsResult {
    cx.cached("permissions", |cx| cx.create("Permissions", ()))
}
