//! Which cameras and microphones there are, and how pages get to use them:
//! <https://w3c.github.io/mediacapture-main/#enumerating-devices>,
//! <https://w3c.github.io/mediacapture-main/#local-content>

use super::constraints::{self, Constraints, Settings, Word};
use super::track::{self, Track, overconstrained, text};
use super::{is_allowed, stream};
use crate::dom::events;
use crate::html::permission_status::{Permission, Permit, permit};
use crate::jobs;
use crate::streams::{new_promise, reject, resolve};
use crate::webidl::Member::{Async, Get, Handler, Method, Secure};
use crate::webidl::{Cx, Interface, Member, State, interface};
use crate::world::World;
use spook_js::{JsResult, Value, Vm};
use spook_media::{Device, DeviceKind, Facing, LiveSource, Mode, Opening, RATE};
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::rc::Rc;
use std::sync::Arc;

/// Longer names of devices are nonsense.
const LONGEST_NAME: usize = 500;

/// What a window knows of devices.
#[derive(Default)]
struct Devices {
    /// Whether it used a camera, and a microphone. Only then does it get to know
    /// which there are.
    has_used: [Cell<bool>; 2],
    /// Makes the names of groups, which differ in each document.
    salt: [u8; 16],
}

impl State for Devices {}

fn devices(cx: &mut Cx) -> JsResult {
    cx.cached("mediaDevices", |cx| {
        let mut own = Devices::default();
        // Without chance, the names of the site still differ from those of others.
        let _ = getrandom::fill(&mut own.salt);
        cx.create("MediaDevices", own)
    })
}

/// `navigator.mediaDevices`
pub const OF_NAVIGATOR: Member = Secure(&Get("mediaDevices", devices));

/// Tells windows that a device was plugged in or taken out.
pub fn devices_changed(vm: &mut Vm, world: &Rc<World>) {
    for window in world.open_windows() {
        let realm = window.realm;
        world.task(vm, |cx| {
            cx.in_realm(realm, |cx| {
                let key = cx.vm.key("navigator");
                let global = cx.vm.global();
                let Ok(navigator) = cx.vm.get(global, key) else { return };
                let own = cx.world.platform(cx.vm, navigator).and_then(|navigator| {
                    let cache = navigator.cache.borrow();
                    cache.iter().find(|(name, _)| *name == "mediaDevices").map(|(_, value)| *value)
                });
                if let Some(own) = own {
                    events::fire(cx, own, "devicechange", false, false);
                }
            });
        });
    }
}

/// A device as a page may see it.
#[derive(Clone)]
struct Seen {
    device: Device,
    id: String,
    group: String,
}

impl Seen {
    /// Gives devices names that no other site and no later visitor can use to
    /// tell who this is.
    fn new(cx: &Cx, own: &Devices, device: Device) -> Self {
        let window = cx.window();
        let secret = cx.world.embedder.device_secret();
        let key = window.storage_key().unwrap_or_default();
        let name = |salt: &[u8], id: &str| {
            let kind = match device.kind {
                DeviceKind::Camera { .. } => "camera",
                DeviceKind::Microphone { .. } => "microphone",
                DeviceKind::Speaker => "speaker",
            };
            let kind = if salt.is_empty() { kind } else { "" };
            let parts =
                [&secret[..], salt, key.as_bytes(), &[0], kind.as_bytes(), &[0], id.as_bytes()].concat();
            let mut name = String::new();
            for byte in spook_crypto::digest(spook_crypto::Hash::Sha256, &parts) {
                let _ = write!(name, "{byte:02x}");
            }
            name
        };
        let group = if device.group.is_empty() { &device.id } else { &device.group };
        let (id, group) = (name(&[], &device.id), name(&own.salt, group));
        Self { device, id, group }
    }

    fn is_camera(&self) -> bool {
        matches!(self.device.kind, DeviceKind::Camera { .. })
    }

    /// The ways in which it can be opened. The rates are those of the camera, and
    /// lower ones that somebody asked for.
    fn ways(&self, constraints: &Constraints) -> Vec<Way> {
        let names = || vec![("deviceId", text(&self.id)), ("groupId", text(&self.group))];
        match &self.device.kind {
            DeviceKind::Camera { modes, facing } => {
                let rates = constraints.numbers("frameRate");
                let way = |size: [u32; 2], rate: f64| {
                    let [width, height] = size.map(f64::from);
                    let mut settings = names();
                    settings.extend([
                        ("width", Word::Number(width)),
                        ("height", Word::Number(height)),
                        ("aspectRatio", Word::Number(width / height)),
                        ("frameRate", Word::Number(rate)),
                        ("resizeMode", text("none")),
                    ]);
                    settings.extend(facing.map(|facing| ("facingMode", text(facing_word(facing)))));
                    Way { device: self.clone(), mode: Some(Mode { size, rate }), is_clean: false, settings }
                };
                let modes = modes.iter().filter(|mode| mode.size.iter().all(|side| *side > 0));
                let ways = modes.flat_map(|mode| {
                    let lower = rates.iter().copied().filter(|rate| *rate > 0.0 && *rate < mode.rate);
                    std::iter::once(mode.rate).chain(lower).map(|rate| way(mode.size, rate))
                });
                ways.collect()
            }
            DeviceKind::Microphone { channels, can_clean, .. } => {
                let way = |is_clean: bool| {
                    let channels = if is_clean { 1 } else { (*channels).clamp(1, 2) };
                    let mut settings = names();
                    settings.extend([
                        ("sampleRate", Word::Number(f64::from(RATE))),
                        ("sampleSize", Word::Number(16.0)),
                        ("channelCount", Word::Number(f64::from(channels))),
                        // About what devices give at once.
                        ("latency", Word::Number(0.01)),
                        // The system does all of these or none.
                        ("echoCancellation", Word::Flag(is_clean)),
                        ("autoGainControl", Word::Flag(is_clean)),
                        ("noiseSuppression", Word::Flag(is_clean)),
                    ]);
                    Way { device: self.clone(), mode: None, is_clean, settings }
                };
                // Pages that do not care get the first one.
                [true, false].into_iter().filter(|is_clean| *can_clean || !is_clean).map(way).collect()
            }
            DeviceKind::Speaker => Vec::new(),
        }
    }

    /// <https://w3c.github.io/mediacapture-main/#dom-mediatrackcapabilities>
    fn capabilities(&self, cx: &mut Cx) -> Value {
        let ways = self.ways(&Constraints::default());
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        let Some(first) = ways.first() else { return object.into() };
        for (name, word) in &first.settings {
            let value = match word {
                Word::Number(_) => {
                    let numbers = ways.iter().filter_map(|way| match constraints::get(&way.settings, name) {
                        Some(Word::Number(number)) => Some(*number),
                        _ => None,
                    });
                    let max = numbers.clone().fold(0.0, f64::max);
                    // Pictures can be left out.
                    let min = if *name == "frameRate" { 0.0 } else { numbers.fold(max, f64::min) };
                    let range = cx.vm.new_object();
                    cx.hold(&[range.into()]);
                    cx.put(range, "max", max.into());
                    cx.put(range, "min", min.into());
                    range.into()
                }
                Word::Text(_) if matches!(*name, "deviceId" | "groupId") => word.value(cx),
                Word::Text(_) | Word::Flag(_) => {
                    let mut words: Vec<&Word> = Vec::new();
                    for word in ways.iter().filter_map(|way| constraints::get(&way.settings, name)) {
                        if !words.contains(&word) {
                            words.push(word);
                        }
                    }
                    let words = words.into_iter().map(|word| word.value(cx)).collect();
                    cx.vm.new_array(words).into()
                }
            };
            cx.put(object, name, value);
        }
        object.into()
    }
}

fn facing_word(facing: Facing) -> &'static str {
    match facing {
        Facing::User => "user",
        Facing::Environment => "environment",
    }
}

/// One way to open a device.
struct Way {
    device: Seen,
    mode: Option<Mode>,
    is_clean: bool,
    settings: Settings,
}

impl Way {
    fn permission(&self) -> Permission {
        if self.mode.is_some() { Permission::Camera } else { Permission::Microphone }
    }
}

/// The best way to open one of these, or the name of what none of them can do.
fn choose(devices: &[Seen], is_camera: bool, wanted: &Constraints) -> Result<Option<Way>, &'static str> {
    for name in ["deviceId", "groupId"] {
        if wanted.longest(name) > LONGEST_NAME {
            return Err(name);
        }
    }
    let ways = devices.iter().filter(|seen| seen.is_camera() == is_camera).flat_map(|seen| seen.ways(wanted));
    wanted.select(is_camera, ways.collect(), |way| &way.settings)
}

/// A device that is open, as all tracks of it know it.
pub struct Input {
    device: Seen,
    pub name: String,
    /// How it is open: with which pictures, and whether without echo.
    how: Cell<(Option<Mode>, bool)>,
    pub settings: RefCell<Settings>,
}

impl Input {
    pub fn capabilities(&self, cx: &mut Cx) -> Value {
        self.device.capabilities(cx)
    }

    /// <https://w3c.github.io/mediacapture-main/#dom-mediastreamtrack-applyconstraints>
    pub fn apply(
        self: &Rc<Self>,
        cx: &mut Cx,
        promise: Value,
        track: Value,
        source: Arc<LiveSource>,
        wanted: Constraints,
    ) {
        let way = match choose(std::slice::from_ref(&self.device), self.device.is_camera(), &wanted) {
            Ok(Some(way)) => way,
            Ok(None) => return resolve(cx, promise, Value::Undefined),
            Err(name) => {
                let error = overconstrained(cx, name);
                return reject(cx, promise, error);
            }
        };
        let own = self.clone();
        let how = (way.mode, way.is_clean);
        let done = move |cx: &mut Cx, values: &[Value], result: Result<String, String>| {
            if let Err(why) = result {
                let error = cx.new_exception("OperationError", &why);
                return reject(cx, values[0], error);
            }
            own.how.set(how);
            own.settings.replace(way.settings);
            if let Some(track) = cx.state_of::<Track>(values[1]) {
                track.constraints.replace(wanted);
            }
            resolve(cx, values[0], Value::Undefined);
        };
        if how == self.how.get() {
            return cx.queue(vec![promise, track], move |cx, values| done(cx, values, Ok(String::new())));
        }
        let answer = Box::new(jobs::expect(cx, vec![promise, track], done));
        let device = self.device.device.id.clone();
        let (mode, is_clean) = how;
        cx.world.embedder.open_device(Opening { device, mode, is_clean, source, answer });
    }
}

const KINDS: [(bool, Permission, Feature); 2] =
    [(false, Permission::Microphone, Feature::MICROPHONE), (true, Permission::Camera, Feature::CAMERA)];

/// What a page wants: whether it is a camera, and how it should be.
type Wanted = Vec<(bool, Constraints)>;

/// <https://w3c.github.io/mediacapture-main/#dom-mediadevices-getusermedia>
fn get_user_media(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let mut wanted: Wanted = Vec::new();
    for (name, is_camera) in [("audio", false), ("video", true)] {
        match cx.member(options, name)? {
            Some(value @ (Value::Object(_) | Value::Null)) => {
                wanted.push((is_camera, Constraints::read(cx, value)?))
            }
            Some(value) if cx.vm.to_boolean(value) => wanted.push((is_camera, Constraints::default())),
            _ => {}
        }
    }
    if wanted.is_empty() {
        return cx.type_error("Neither sound nor pictures are wanted");
    }
    if cx.window().is_closed.get() {
        return cx.throw("InvalidStateError", "The window is closed");
    }
    // Who may not have them does not hear what there is.
    let is_wanted = |kind: bool| wanted.iter().any(|(is_camera, _)| *is_camera == kind);
    if KINDS.iter().any(|(kind, permission, _)| is_wanted(*kind) && permit(cx, *permission) == Permit::Denied)
    {
        return cx.throw("NotAllowedError", DENIED);
    }
    let promise = new_promise(cx);
    let answer = jobs::expect(cx, vec![promise, cx.this], move |cx, values, all: Vec<Device>| {
        let Some(own) = cx.state_of::<Devices>(values[1]) else { return };
        let all: Vec<Seen> = all.into_iter().map(|device| Seen::new(cx, &own, device)).collect();
        let mut ways = Vec::new();
        for (is_camera, wanted) in wanted {
            match choose(&all, is_camera, &wanted) {
                Ok(Some(way)) => ways.push((way, wanted)),
                Ok(None) => {
                    let error = cx.new_exception("NotFoundError", "There is no such device");
                    return reject(cx, values[0], error);
                }
                Err(name) => {
                    // That tells what the devices are like.
                    let permission = if is_camera { Permission::Camera } else { Permission::Microphone };
                    let may_know = permit(cx, permission) == Permit::Granted;
                    let error = overconstrained(cx, if may_know { name } else { "" });
                    return reject(cx, values[0], error);
                }
            }
        }
        ask(cx, values, ways);
    });
    cx.world.embedder.list_devices(Box::new(answer));
    Ok(promise)
}

const DENIED: &str = "The user, or the page around this one, does not want this";

fn refuse(cx: &mut Cx, values: &[Value]) {
    let error = cx.new_exception("NotAllowedError", DENIED);
    reject(cx, values[0], error);
}

/// Asks for all that the user did not decide yet, one after the other.
fn ask(cx: &mut Cx, values: &[Value], ways: Vec<(Way, Constraints)>) {
    for (way, _) in &ways {
        let permission = way.permission();
        match permit(cx, permission) {
            Permit::Granted => {}
            Permit::Denied => return refuse(cx, values),
            Permit::Ask => {
                let tell = jobs::expect(cx, values.to_vec(), move |cx, values, permit| match permit {
                    Permit::Granted => ask(cx, values, ways),
                    _ => refuse(cx, values),
                });
                return cx.world.embedder.ask_permit(permission, Box::new(tell));
            }
        }
    }
    open(cx, values, ways);
}

/// Opens all of them at once.
fn open(cx: &mut Cx, values: &[Value], ways: Vec<(Way, Constraints)>) {
    cx.world.tracks.has_recorded.set(true);
    let sources: Vec<_> = ways.iter().map(|_| LiveSource::new()).collect();
    let openings: Vec<_> =
        ways.iter().map(|(way, _)| (way.device.device.id.clone(), way.mode, way.is_clean)).collect();
    // What is left to do once the last one answered.
    let names = Rc::new(RefCell::new(vec![String::new(); ways.len()]));
    let rest = Rc::new(Cell::new(Some((ways, sources.clone()))));
    let left = Rc::new(Cell::new(sources.len()));
    for (at, ((device, mode, is_clean), source)) in openings.into_iter().zip(sources).enumerate() {
        let (rest, left, names) = (rest.clone(), left.clone(), names.clone());
        let answer = jobs::expect(cx, values.to_vec(), move |cx, values, result: Result<String, String>| {
            left.set(left.get() - 1);
            if let Ok(name) = &result {
                names.borrow_mut()[at].clone_from(name);
            }
            if let Err(why) = result {
                // This also closes what was opened already.
                if rest.take().is_some() {
                    let error = cx.new_exception("NotReadableError", &why);
                    reject(cx, values[0], error);
                }
            } else if left.get() == 0
                && let Some((ways, sources)) = rest.take()
            {
                // The user may have changed their mind in the meantime.
                let may = |way: &Way| permit(cx, way.permission()) == Permit::Granted;
                if !ways.iter().all(|(way, _)| may(way)) {
                    return refuse(cx, values);
                }
                let result = hand_over(cx, values[1], ways, sources, names.take());
                crate::fetch::body::settle(cx, values[0], result);
            }
        });
        let answer = Box::new(answer);
        cx.world.embedder.open_device(Opening { device, mode, is_clean, source, answer });
    }
}

/// Makes a stream of what was opened.
fn hand_over(
    cx: &mut Cx,
    own: Value,
    ways: Vec<(Way, Constraints)>,
    sources: Vec<Arc<LiveSource>>,
    names: Vec<String>,
) -> JsResult {
    let own = cx.state_of::<Devices>(own);
    let mut tracks = Vec::new();
    for (((way, wanted), source), name) in ways.into_iter().zip(sources).zip(names) {
        let is_camera = way.device.is_camera();
        if let Some(own) = &own {
            own.has_used[usize::from(!is_camera)].set(true);
        }
        let input = Input {
            name,
            device: way.device,
            how: Cell::new((way.mode, way.is_clean)),
            settings: RefCell::new(way.settings),
        };
        let track = track::make(cx, is_camera, source, Some(Rc::new(input)), wanted)?;
        cx.hold(&[track]);
        tracks.extend(track.as_object());
    }
    stream::make(cx, tracks)
}

/// <https://w3c.github.io/mediacapture-main/#dom-mediadevices-enumeratedevices>
fn enumerate(cx: &mut Cx) -> JsResult {
    let promise = new_promise(cx);
    let answer = jobs::expect(cx, vec![promise, cx.this], |cx, values, all: Vec<Device>| {
        let result = list(cx, values[1], all);
        crate::fetch::body::settle(cx, values[0], result);
    });
    cx.world.embedder.list_devices(Box::new(answer));
    Ok(promise)
}

fn list(cx: &mut Cx, own: Value, all: Vec<Device>) -> JsResult {
    let Some(own) = cx.state_of::<Devices>(own) else { return Ok(Value::Undefined) };
    let all: Vec<Seen> = all.into_iter().map(|device| Seen::new(cx, &own, device)).collect();
    let mut infos = Vec::new();
    for (is_camera, _, feature) in KINDS {
        let of_kind = |seen: &&Seen| match seen.device.kind {
            DeviceKind::Speaker => false,
            _ => seen.is_camera() == is_camera,
        };
        let known = own.has_used[usize::from(!is_camera)].get();
        // Others only hear whether there is any.
        let most = if !is_allowed(cx, feature) {
            0
        } else if known {
            usize::MAX
        } else {
            1
        };
        for seen in all.iter().filter(of_kind).take(most) {
            let seen = known.then(|| seen.clone());
            let info = cx.create("InputDeviceInfo", Info { is_camera, seen })?;
            cx.hold(&[info]);
            infos.push(info);
        }
    }
    Ok(cx.vm.new_array(infos).into())
}

struct Info {
    is_camera: bool,
    /// `None` while the page may only know that there is one.
    seen: Option<Seen>,
}

impl State for Info {}

/// Gives one of the texts of a device.
type Text = fn(&Info) -> &str;

/// The members of device information, by name.
const TEXTS: [(&str, Text); 4] = [
    ("deviceId", |info| info.seen.as_ref().map_or("", |seen| &seen.id)),
    ("kind", |info| if info.is_camera { "videoinput" } else { "audioinput" }),
    ("label", |info| info.seen.as_ref().map_or("", |seen| &seen.device.name)),
    ("groupId", |info| info.seen.as_ref().map_or("", |seen| &seen.group)),
];

fn info(cx: &mut Cx, index: usize) -> JsResult {
    let info = cx.state::<Info>()?;
    cx.new_string(TEXTS[index].1(&info))
}

pub const DEVICE_INFO: Interface = interface("MediaDeviceInfo").secure().members(&[
    Get("deviceId", |cx| info(cx, 0)),
    Get("kind", |cx| info(cx, 1)),
    Get("label", |cx| info(cx, 2)),
    Get("groupId", |cx| info(cx, 3)),
    Method("toJSON", 0, |cx| {
        let info = cx.state::<Info>()?;
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        for (name, get) in TEXTS {
            let text = cx.new_string(get(&info))?;
            cx.put(object, name, text);
        }
        Ok(object.into())
    }),
]);

pub const INPUT_INFO: Interface = interface("InputDeviceInfo").extends("MediaDeviceInfo").secure().members(
    &[Method("getCapabilities", 0, |cx| {
        let info = cx.state::<Info>()?;
        Ok(match &info.seen {
            Some(seen) => seen.capabilities(cx),
            None => cx.vm.new_object().into(),
        })
    })],
);

pub const MEDIA_DEVICES: Interface = interface("MediaDevices").extends("EventTarget").secure().members(&[
    Handler("ondevicechange"),
    Async("enumerateDevices", 0, enumerate),
    Method("getSupportedConstraints", 0, |cx| {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        constraints::names().for_each(|name| cx.put(object, name, Value::TRUE));
        Ok(object.into())
    }),
    Async("getUserMedia", 0, get_user_media),
    Async("getDisplayMedia", 0, super::screen::get_display_media),
]);
