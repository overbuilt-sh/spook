//! Where the user is: <https://w3c.github.io/geolocation/>. The host asks the
//! user, and finds out.
//!
//! Known gap: `accuracyMode` is not known.

use super::permission_status::{Permission, Permit, permit};
use crate::jobs;
use crate::webidl::Member::{Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use crate::world::World;
use spook_js::{JsResult, Tracer, Value};
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// A place on earth, in degrees and meters.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    /// Clockwise from north.
    pub heading: Option<f64>,
    /// In a second.
    pub speed: Option<f64>,
    /// When it was found, in milliseconds since 1970.
    pub time: f64,
}

/// Why nobody knows where the user is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NoPlace {
    /// The user, or the system, does not want pages to know.
    Denied,
    Unavailable,
}

const DENIED: f64 = 1.0;
const UNAVAILABLE: f64 = 2.0;
const TIMEOUT: f64 = 3.0;

type Answer = Box<dyn FnOnce(Result<Place, NoPlace>) + Send>;

/// A page that waits for the place of the user.
pub struct Seeker {
    /// Whether it is worth some effort.
    pub is_exact: bool,
    /// Older places than this are known already.
    pub after: f64,
    is_wanted: Arc<AtomicBool>,
    answer: Answer,
}

impl Seeker {
    /// Somebody who waits for it as long as `is_wanted` is true.
    pub fn new(
        is_exact: bool,
        after: f64,
        is_wanted: Arc<AtomicBool>,
        answer: impl FnOnce(Result<Place, NoPlace>) + Send + 'static,
    ) -> Self {
        Self { is_exact, after, is_wanted, answer: Box::new(answer) }
    }

    /// Whether the page still waits. If nobody does, there is no need to look,
    /// but it still has to be told something.
    pub fn is_wanted(&self) -> bool {
        self.is_wanted.load(Ordering::Relaxed)
    }

    pub fn tell(self, result: Result<Place, NoPlace>) {
        (self.answer)(result);
    }
}

/// A call of a script that is not over.
struct Request {
    realm: u32,
    success: Value,
    error: Value,
    is_exact: bool,
    timeout: f64,
    max_age: f64,
    is_watch: bool,
    /// The place that it was told last.
    known: f64,
    /// Whoever looks for it now stops if this gets false.
    is_wanted: Arc<AtomicBool>,
    timer: u32,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.is_wanted.store(false, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Requests {
    all: RefCell<BTreeMap<u32, Request>>,
    last: Cell<u32>,
    place: Cell<Option<Place>>,
}

impl Requests {
    pub fn trace(&self, tracer: &mut Tracer) {
        for request in self.all.borrow().values() {
            tracer.value(request.success);
            tracer.value(request.error);
        }
    }

    /// Forgets what a window waits for, or all of them.
    pub fn close(&self, realm: Option<u32>) {
        self.all.borrow_mut().retain(|_, request| realm.is_some_and(|realm| request.realm != realm));
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |time| time.as_secs_f64() * 1000.0)
}

fn request(cx: &mut Cx, is_watch: bool) -> JsResult {
    let success = cx.function(0)?;
    let error = if cx.arg(1).is_nullish() { Value::Null } else { cx.function(1)? };
    let options = cx.dict(2)?;
    let is_exact = cx.member_bool(options, "enableHighAccuracy")?;
    let mut milliseconds = |name, default: f64| -> JsResult<f64> {
        let Some(value) = cx.member(options, name)? else { return Ok(default) };
        let number = cx.vm.to_number(value)?;
        Ok(if number.is_nan() { 0.0 } else { number.clamp(0.0, f64::from(u32::MAX)).round() })
    };
    let max_age = milliseconds("maximumAge", 0.0)?;
    let timeout = milliseconds("timeout", f64::from(u32::MAX))?;
    let requests = &cx.world.requests;
    let id = requests.last.get() + 1;
    requests.last.set(id);
    let request = Request {
        realm: cx.window().realm,
        success,
        error,
        is_exact,
        timeout,
        max_age,
        is_watch,
        known: f64::NEG_INFINITY,
        is_wanted: Arc::default(),
        timer: 0,
    };
    requests.all.borrow_mut().insert(id, request);
    cx.queue(Vec::new(), move |cx, _| begin(cx, id));
    Ok(if is_watch { f64::from(id).into() } else { Value::Undefined })
}

/// Asks for permission if that is needed.
fn begin(cx: &mut Cx, id: u32) {
    match permit(cx, Permission::Location) {
        Permit::Denied => fail(cx, id, DENIED),
        Permit::Granted => seek(cx, id),
        Permit::Ask => {
            let tell = jobs::expect(cx, Vec::new(), move |cx, _, permit| match permit {
                Permit::Granted => seek(cx, id),
                _ => fail(cx, id, DENIED),
            });
            cx.world.embedder.ask_permit(Permission::Location, Box::new(tell));
        }
    }
}

fn seek(cx: &mut Cx, id: u32) {
    let world = cx.world.clone();
    let mut all = world.requests.all.borrow_mut();
    let Some(request) = all.get_mut(&id) else { return };
    let known = world.requests.place.get();
    let is_fresh = |place: &Place| place.time > request.known && now() - place.time <= request.max_age;
    if let Some(place) = known.filter(|place| request.max_age > 0.0 && is_fresh(place)) {
        drop(all);
        return succeed(cx, id, place);
    }
    if request.timeout == 0.0 {
        drop(all);
        return fail(cx, id, TIMEOUT);
    }
    // Who looked before has to stop.
    request.is_wanted.store(false, Ordering::Relaxed);
    let is_wanted = Arc::new(AtomicBool::new(true));
    request.is_wanted = is_wanted.clone();
    let (is_exact, timeout) = (request.is_exact, request.timeout);
    let after = if request.is_watch { request.known } else { f64::NEG_INFINITY };
    drop(all);
    let mine = is_wanted.clone();
    let answer = jobs::expect(cx, Vec::new(), move |cx, _, result: Result<Place, NoPlace>| {
        // It may have been given up since.
        if mine.load(Ordering::Relaxed) {
            match result {
                Ok(place) => {
                    cx.world.requests.place.set(Some(place));
                    succeed(cx, id, place);
                }
                Err(NoPlace::Denied) => fail(cx, id, DENIED),
                Err(NoPlace::Unavailable) => fail(cx, id, UNAVAILABLE),
            }
        }
    });
    // Later places only come once the user moves.
    if timeout < f64::from(u32::MAX) && after == f64::NEG_INFINITY {
        let expire = cx.vm.new_function_from("", 0, move |vm, _| {
            if let Some(world) = world_of(vm) {
                fail(&mut Cx::new(vm, &world), id, TIMEOUT);
            }
            Ok(Value::Undefined)
        });
        let timer = super::timers::start(cx, expire.into(), Vec::new(), timeout, false);
        if let Some(request) = world.requests.all.borrow_mut().get_mut(&id) {
            request.timer = timer;
        }
    }
    cx.world.embedder.locate(Seeker::new(is_exact, after, is_wanted, answer));
}

/// The callback to tell, which is the last time if it is over.
fn callback(world: &World, id: u32, is_over: bool, get: fn(&Request) -> Value) -> Option<Value> {
    let mut all = world.requests.all.borrow_mut();
    let request = all.get_mut(&id)?;
    let timer = std::mem::take(&mut request.timer);
    let callback = get(request);
    if is_over {
        all.remove(&id);
    }
    drop(all);
    world.timers.borrow_mut().retain(|(_, known), _| *known != timer);
    Some(callback)
}

fn succeed(cx: &mut Cx, id: u32, place: Place) {
    let world = cx.world.clone();
    let is_watch = world.requests.all.borrow().get(&id).is_some_and(|request| request.is_watch);
    let Some(callback) = callback(&world, id, !is_watch, |request| request.success) else { return };
    cx.hold(&[callback]);
    if let Some(request) = world.requests.all.borrow_mut().get_mut(&id) {
        request.known = place.time;
    }
    if let Ok(position) = cx.create("GeolocationPosition", place) {
        cx.call_back(callback, Value::Undefined, &[position]);
    }
    // The script may have ended it. The user may have changed their mind.
    if is_watch {
        cx.queue(Vec::new(), move |cx, _| begin(cx, id));
    }
}

fn fail(cx: &mut Cx, id: u32, code: f64) {
    let world = cx.world.clone();
    let goes_on = {
        let all = world.requests.all.borrow();
        let Some(request) = all.get(&id) else { return };
        code == TIMEOUT && request.is_watch && request.timeout > 0.0
    };
    let Some(callback) = callback(&world, id, !goes_on, |request| request.error) else { return };
    cx.hold(&[callback]);
    if callback != Value::Null
        && let Ok(error) = cx.create("GeolocationPositionError", code)
    {
        cx.call_back(callback, Value::Undefined, &[error]);
    }
    if goes_on {
        cx.queue(Vec::new(), move |cx, _| seek(cx, id));
    }
}

struct Geolocation;

impl State for Geolocation {}
impl State for Place {}
impl State for f64 {}

pub const GEOLOCATION: Interface = interface("Geolocation").members(&[
    Method("getCurrentPosition", 1, |cx| request(cx, false)),
    Method("watchPosition", 1, |cx| request(cx, true)),
    Method("clearWatch", 1, |cx| {
        let id = cx.long(0)?;
        let id = u32::try_from(id).unwrap_or(0);
        let is_watch = cx.world.requests.all.borrow().get(&id).is_some_and(|request| request.is_watch);
        if is_watch {
            callback(&cx.world, id, true, |request| request.success);
        }
        Ok(Value::Undefined)
    }),
]);

fn number(cx: &mut Cx, get: fn(&Place) -> Option<f64>) -> JsResult {
    let place = cx.state::<Place>()?;
    Ok(get(&place).map_or(Value::Null, Value::from))
}

fn coordinates(cx: &mut Cx) -> JsResult {
    let place = *cx.state::<Place>()?;
    cx.cached("coords", |cx| cx.create("GeolocationCoordinates", place))
}

fn to_json(cx: &mut Cx, names: &[&str]) -> JsResult {
    let Value::Object(own) = cx.this else { return Ok(Value::Undefined) };
    let object = cx.vm.new_object();
    cx.hold(&[object.into()]);
    for name in names {
        let key = cx.vm.key(name);
        let mut value = cx.vm.get(own, key)?;
        if *name == "coords" {
            let key = cx.vm.key("toJSON");
            let Value::Object(coordinates) = value else { continue };
            let method = cx.vm.get(coordinates, key)?;
            value = cx.vm.call(method, value, &[])?;
        }
        cx.put(object, name, value);
    }
    Ok(object.into())
}

pub const POSITION: Interface = interface("GeolocationPosition").secure().members(&[
    Get("coords", coordinates),
    Get("timestamp", |cx| Ok(cx.state::<Place>()?.time.floor().into())),
    Method("toJSON", 0, |cx| to_json(cx, &["coords", "timestamp"])),
]);

pub const COORDINATES: Interface = interface("GeolocationCoordinates").secure().members(&[
    Get("accuracy", |cx| number(cx, |place| Some(place.accuracy))),
    Get("latitude", |cx| number(cx, |place| Some(place.latitude))),
    Get("longitude", |cx| number(cx, |place| Some(place.longitude))),
    Get("altitude", |cx| number(cx, |place| place.altitude)),
    Get("altitudeAccuracy", |cx| number(cx, |place| place.altitude_accuracy)),
    // Who stands still goes nowhere.
    Get("heading", |cx| number(cx, |place| place.heading.filter(|_| place.speed != Some(0.0)))),
    Get("speed", |cx| number(cx, |place| place.speed)),
    Method("toJSON", 0, |cx| {
        let names = ["accuracy", "latitude", "longitude", "altitude", "altitudeAccuracy", "heading", "speed"];
        to_json(cx, &names)
    }),
]);

pub const POSITION_ERROR: Interface = interface("GeolocationPositionError").members(&[
    Const("PERMISSION_DENIED", DENIED),
    Const("POSITION_UNAVAILABLE", UNAVAILABLE),
    Const("TIMEOUT", TIMEOUT),
    Get("code", |cx| Ok((*cx.state::<f64>()?).into())),
    Get("message", |cx| {
        let code = *cx.state::<f64>()?;
        cx.new_string(match () {
            () if code == DENIED => "The user does not want this",
            () if code == TIMEOUT => "It took too long",
            () => "Nobody knows where this is",
        })
    }),
]);

/// `navigator.geolocation`
pub const OF_NAVIGATOR: crate::webidl::Member =
    Get("geolocation", |cx| cx.cached("geolocation", |cx| cx.create("Geolocation", Geolocation)));

/// Whether a document may ask at all.
pub fn is_allowed(cx: &Cx) -> bool {
    cx.window().is_secure && cx.policies().permits(Feature::GEOLOCATION, None)
}
