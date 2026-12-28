//! <https://w3c.github.io/gamepad/>

use crate::dom::events;
use crate::webidl::Member::{Field, Get};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use spook_js::{JsResult, Value, Vm};
use spook_net::policies::Feature;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A sample from the browser, after the user has operated this controller.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Sample {
    pub axes: Vec<f32>,
    pub buttons: Vec<f32>,
    pub standard: bool,
}

struct Pad {
    index: usize,
    connected: Cell<bool>,
    time: Cell<f64>,
    sample: RefCell<Sample>,
}

impl State for Pad {}

struct Button(f32);
impl State for Button {}

pub const BUTTON: Interface = interface("GamepadButton").secure().members(&[
    Get("pressed", |cx| Ok((cx.state::<Button>()?.0 >= 0.5).into())),
    Get("touched", |cx| Ok((cx.state::<Button>()?.0 > 0.0).into())),
    Get("value", |cx| Ok(f64::from(cx.state::<Button>()?.0).into())),
]);

pub const EVENT: Interface =
    events::event("GamepadEvent", &[Field("gamepad", crate::webidl::Field::Required)]).secure();

pub const GAMEPAD: Interface = interface("Gamepad").secure().members(&[
    Get("id", |cx| cx.new_string("Gamepad")),
    Get("index", |cx| Ok((cx.state::<Pad>()?.index as f64).into())),
    Get("connected", |cx| Ok(cx.state::<Pad>()?.connected.get().into())),
    Get("timestamp", |cx| Ok(cx.state::<Pad>()?.time.get().into())),
    Get("mapping", |cx| {
        let standard = cx.state::<Pad>()?.sample.borrow().standard;
        cx.new_string(if standard { "standard" } else { "" })
    }),
    Get("axes", |cx| {
        cx.cached("axes", |cx| {
            let pad = cx.state::<Pad>()?;
            let axes = pad.sample.borrow().axes.iter().map(|&v| f64::from(v).into()).collect();
            let array = cx.vm.new_array(axes);
            cx.freeze(array)?;
            Ok(array.into())
        })
    }),
    Get("buttons", |cx| {
        cx.cached("buttons", |cx| {
            let pad = cx.state::<Pad>()?;
            let mut buttons = Vec::new();
            for &value in &pad.sample.borrow().buttons {
                buttons.push(cx.create("GamepadButton", Button(value))?);
            }
            let array = cx.vm.new_array(buttons);
            cx.freeze(array)?;
            Ok(array.into())
        })
    }),
]);

const SLOTS: [&str; 4] = ["pad0", "pad1", "pad2", "pad3"];

fn slot(cx: &Cx, key: &str) -> Value {
    let Some(platform) = cx.world.platform(cx.vm, cx.window().this.into()) else { return Value::Null };
    platform.cache.borrow().iter().find(|(name, _)| *name == key).map_or(Value::Null, |(_, value)| *value)
}

pub fn subscribe(cx: &Cx) -> bool {
    let window = cx.window();
    let allowed = window.is_secure
        && window.navigable.container.is_none()
        && cx.policies().permits(Feature::GAMEPAD, None);
    window.user.wants_gamepads.set(allowed);
    allowed
}

pub fn get(cx: &mut Cx) -> JsResult {
    if !subscribe(cx) {
        return cx.throw("SecurityError", "Gamepads are not allowed in this document");
    }
    let pads = SLOTS.map(|key| slot(cx, key));
    Ok(cx.vm.new_array(pads.to_vec()).into())
}

pub fn update(vm: &mut Vm, world: &Rc<World>, index: usize, sample: Option<Sample>) {
    let Some(&key) = SLOTS.get(index) else { return };
    world.task(vm, |cx| {
        let window = cx.window();
        if !window.user.wants_gamepads.get() {
            return;
        }
        let target = window.this.into();
        let previous = slot(cx, key);
        let old = cx.state_of::<Pad>(previous);
        let (kind, object) = match (old, sample) {
            (None, None) => return,
            (Some(pad), Some(sample)) => {
                pad.time.set(window.now());
                pad.sample.replace(sample);
                if let Some(platform) = cx.world.platform(cx.vm, previous) {
                    platform.cache.borrow_mut().clear();
                }
                return;
            }
            (Some(pad), None) => {
                pad.connected.set(false);
                cx.set_cached_in(target, key, Value::Null);
                ("gamepaddisconnected", previous)
            }
            (None, Some(sample)) => {
                let pad = Pad {
                    index,
                    connected: Cell::new(true),
                    time: Cell::new(window.now()),
                    sample: RefCell::new(sample),
                };
                let Ok(object) = cx.create("Gamepad", pad) else { return };
                cx.set_cached_in(target, key, object);
                ("gamepadconnected", object)
            }
        };
        let event = events::create(cx, "GamepadEvent", kind, [false; 3], &[("gamepad", object)]);
        events::dispatch(cx, target, event);
    });
}
