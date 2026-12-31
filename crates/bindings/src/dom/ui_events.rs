//! Interfaces of events that the browser sends:
//! <https://w3c.github.io/uievents/>, <https://w3c.github.io/pointerevents/>
//! and the events of HTML.

use super::events::{self, COALESCED, Event, PREDICTED, event};
use crate::webidl::Field::{
    Any, Bool, Double, Long, Object, Of, OneOf, Required, RequiredOf, Str, Time, Undefined,
};
use crate::webidl::Member::{self, Const, Field, Get, Method};
use crate::webidl::{Cx, Interface};
use spook_dom::NodeId;
use spook_js::{JsResult, Value};
use std::f64::consts::{FRAC_PI_2, PI};

fn field_number(cx: &mut Cx, name: &str) -> JsResult<f64> {
    Ok(cx.state::<Event>()?.field(name).as_number().unwrap_or(0.0))
}

pub const UI_EVENT: Interface = event(
    "UIEvent",
    &[
        Field("view", Object),
        Field("detail", Long(0)),
        Field("which", Long(0)),
        Get("sourceCapabilities", |_| Ok(Value::Null)),
        Method("initUIEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let kind = cx.string(0)?;
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                let view = cx.arg(3);
                event.set_field("view", if view.is_undefined() { Value::Null } else { view });
                event.set_field("detail", f64::from(cx.long(4)?).into());
            }
            Ok(Value::Undefined)
        }),
    ],
);

/// The modifier keys that mouse and keyboard events know.
const MODIFIERS: [(&str, &str); 4] =
    [("Alt", "altKey"), ("Control", "ctrlKey"), ("Meta", "metaKey"), ("Shift", "shiftKey")];

fn modifier_state(cx: &mut Cx) -> JsResult {
    let (event, name) = (cx.state::<Event>()?, cx.string(0)?);
    let field = MODIFIERS.iter().find(|(known, _)| *known == name).map(|(_, field)| event.field(field));
    let other = event.field(&format!("modifier{name}"));
    Ok((field == Some(Value::TRUE) || other == Value::TRUE).into())
}

pub const MOUSE_EVENT: Interface = event(
    "MouseEvent",
    &[
        Field("altKey", Bool),
        Field("ctrlKey", Bool),
        Field("metaKey", Bool),
        Field("shiftKey", Bool),
        Field("modifierAltGraph", Bool),
        Field("modifierCapsLock", Bool),
        Field("modifierFn", Bool),
        Field("modifierNumLock", Bool),
        Field("screenX", Double(0.0)),
        Field("screenY", Double(0.0)),
        Field("clientX", Double(0.0)),
        Field("clientY", Double(0.0)),
        Field("movementX", Double(0.0)),
        Field("movementY", Double(0.0)),
        Field("button", Long(0)),
        Field("buttons", Long(0)),
        Field("relatedTarget", Object),
        Get("x", |cx| Ok(field_number(cx, "clientX")?.into())),
        Get("y", |cx| Ok(field_number(cx, "clientY")?.into())),
        Get("pageX", |cx| Ok((field_number(cx, "clientX")? + cx.view().scroll()[0]).into())),
        Get("pageY", |cx| Ok((field_number(cx, "clientY")? + cx.view().scroll()[1]).into())),
        Get("layerX", |cx| layer_offset(cx, 0)),
        Get("layerY", |cx| layer_offset(cx, 1)),
        Get("offsetX", |cx| offset(cx, 0)),
        Get("offsetY", |cx| offset(cx, 1)),
        Method("getModifierState", 1, modifier_state),
        Method("initMouseEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let kind = cx.string(0)?;
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                let view = cx.arg(3);
                event.set_field("view", if view.is_undefined() { Value::Null } else { view });
                for (index, name) in
                    ["detail", "screenX", "screenY", "clientX", "clientY"].into_iter().enumerate()
                {
                    event.set_field(name, f64::from(cx.long(4 + index)?).into());
                }
                for (index, name) in ["ctrlKey", "altKey", "shiftKey", "metaKey"].into_iter().enumerate() {
                    event.set_field(name, cx.bool(9 + index).into());
                }
                event.set_field("button", f64::from(cx.long(13)?).into());
                let related = cx.arg(14);
                event.set_field("relatedTarget", if related.is_undefined() { Value::Null } else { related });
            }
            Ok(Value::Undefined)
        }),
    ],
)
.extends("UIEvent");

/// The mouse's position from the target's padding edge.
fn offset(cx: &mut Cx, axis: usize) -> JsResult {
    let client = field_number(cx, ["clientX", "clientY"][axis])?;
    let target = cx.state::<Event>()?.target.get();
    let Some(node) = cx.node_of(target) else { return Ok(client.into()) };
    let Some(rect) = cx.view_of(node).measured_boxes(node).first().copied() else { return Ok(client.into()) };
    let borders = cx.view_of(node).borders(node);
    let start = if axis == 0 { rect.x + borders[3] } else { rect.y + borders[0] };
    Ok(((client - start) / cx.view_of(node).zoom(node)).into())
}

/// Where the mouse is in the closest element around the target that others are
/// placed in, or else in the page:
/// <https://w3c.github.io/pointerevents/#dom-mouseevent-layerx>
fn layer_offset(cx: &mut Cx, axis: usize) -> JsResult {
    let client = field_number(cx, ["clientX", "clientY"][axis])?;
    let target = cx.state::<Event>()?.target.get();
    let around: Vec<NodeId> = match cx.node_of(target) {
        Some(node) => cx.world.document.borrow().flat_ancestors(node).collect(),
        None => Vec::new(),
    };
    let layer = around.into_iter().find(|node| cx.view_of(*node).holds_absolute(*node));
    let place = layer.and_then(|layer| cx.view_of(layer).measured_boxes(layer).first().copied());
    let start = match place {
        Some(rect) if axis == 0 => rect.x,
        Some(rect) => rect.y,
        None => -cx.view().scroll()[axis],
    };
    Ok((client - start).trunc().into())
}

pub const POINTER_EVENT: Interface = event(
    "PointerEvent",
    &[
        Field("pointerId", Long(0)),
        Field("width", Double(1.0)),
        Field("height", Double(1.0)),
        Field("pressure", Double(0.0)),
        Field("tangentialPressure", Double(0.0)),
        Field("tiltX", Long(0)),
        Field("tiltY", Long(0)),
        Field("twist", Long(0)),
        Field("altitudeAngle", Double(FRAC_PI_2)),
        Field("azimuthAngle", Double(0.0)),
        Field("pointerType", Str("")),
        Field("isPrimary", Bool),
        Field("persistentDeviceId", Long(0)),
        Member::Secure(&Method("getCoalescedEvents", 0, |cx| {
            let event = cx.state::<Event>()?;
            // Each move is told by itself, so it only stands for one like it.
            // Those in lists do not bubble, and stand for nothing.
            let is_move = matches!(event.kind.borrow().as_str(), "pointermove" | "pointerrawupdate");
            if is_move && event.trusted.get() && event.bubbles.get() {
                if event.field(COALESCED) == Value::Null {
                    let part = events::coalesced(cx, &event);
                    event.set_field(COALESCED, part);
                }
                if let Some(part) = cx.state_of::<Event>(event.field(COALESCED)) {
                    part.target.set(event.target.get());
                }
            }
            Ok(listed(cx, &event, COALESCED))
        })),
        Method("getPredictedEvents", 0, |cx| {
            let event = cx.state::<Event>()?;
            Ok(listed(cx, &event, PREDICTED))
        }),
    ],
)
.extends("MouseEvent");

fn listed(cx: &mut Cx, event: &Event, list: &str) -> Value {
    let all = event.fields.borrow().iter().filter(|(name, _)| *name == list).map(|(_, v)| *v).collect();
    cx.vm.new_array(all).into()
}

/// Finds the angles of a pen from its tilt, or the other way around, if a script
/// only gave one of them:
/// <https://w3c.github.io/pointerevents/#converting-between-tiltx-tilty-and-altitudeangle-azimuthangle>
pub fn complete_angles(fields: &mut [(&'static str, Value)], has_tilt: bool) {
    let get = |name: &str| {
        let value = fields.iter().find(|(known, _)| *known == name).and_then(|(_, v)| v.as_number());
        value.unwrap_or(0.0)
    };
    let found = if has_tilt {
        let [azimuth, altitude] = angles_of(get("tiltX"), get("tiltY"));
        [("azimuthAngle", azimuth), ("altitudeAngle", altitude)]
    } else {
        let [x, y] = tilt_of(get("azimuthAngle"), get("altitudeAngle"));
        [("tiltX", x), ("tiltY", y)]
    };
    for (name, value) in found {
        if let Some((_, field)) = fields.iter_mut().find(|(known, _)| *known == name) {
            *field = value.into();
        }
    }
}

fn angles_of(x: f64, y: f64) -> [f64; 2] {
    let (is_flat, along) = (x.abs() == 90.0 || y.abs() == 90.0, [x.to_radians(), y.to_radians()]);
    let azimuth = match (x, y) {
        (0.0, 0.0) => 0.0,
        (0.0, _) => {
            if y > 0.0 {
                FRAC_PI_2
            } else {
                3.0 * PI / 2.0
            }
        }
        (_, 0.0) => {
            if x < 0.0 {
                PI
            } else {
                0.0
            }
        }
        // A pen that lies on the surface does not tell more.
        _ if is_flat => 0.0,
        _ => along[1].tan().atan2(along[0].tan()).rem_euclid(2.0 * PI),
    };
    let altitude = match (x, y) {
        _ if is_flat => 0.0,
        (0.0, _) => FRAC_PI_2 - along[1].abs(),
        (_, 0.0) => FRAC_PI_2 - along[0].abs(),
        _ => (1.0 / along[0].tan().hypot(along[1].tan())).atan(),
    };
    [azimuth, altitude]
}

fn tilt_of(azimuth: f64, altitude: f64) -> [f64; 2] {
    let (sin, cos) = azimuth.sin_cos();
    // Without the noise of numbers that stand for right angles.
    let [cos, sin] = [cos, sin].map(|part| if part.abs() < 1e-12 { 0.0 } else { part });
    let tilt = |part: f64| {
        let angle = if part == 0.0 { 0.0 } else { (part / altitude.tan()).atan() };
        // There is no negative zero.
        angle.to_degrees().round() + 0.0
    };
    [tilt(cos), tilt(sin)]
}

pub const WHEEL_EVENT: Interface = event(
    "WheelEvent",
    &[
        Const("DOM_DELTA_PIXEL", 0.0),
        Const("DOM_DELTA_LINE", 1.0),
        Const("DOM_DELTA_PAGE", 2.0),
        Field("deltaX", Double(0.0)),
        Field("deltaY", Double(0.0)),
        Field("deltaZ", Double(0.0)),
        Field("deltaMode", Long(0)),
    ],
)
.extends("MouseEvent");

pub const DRAG_EVENT: Interface =
    event("DragEvent", &[Field("dataTransfer", Of("DataTransfer"))]).extends("MouseEvent");

pub const KEYBOARD_EVENT: Interface = event(
    "KeyboardEvent",
    &[
        Const("DOM_KEY_LOCATION_STANDARD", 0.0),
        Const("DOM_KEY_LOCATION_LEFT", 1.0),
        Const("DOM_KEY_LOCATION_RIGHT", 2.0),
        Const("DOM_KEY_LOCATION_NUMPAD", 3.0),
        Field("key", Str("")),
        Field("code", Str("")),
        Field("location", Long(0)),
        Field("altKey", Bool),
        Field("ctrlKey", Bool),
        Field("metaKey", Bool),
        Field("shiftKey", Bool),
        Field("modifierAltGraph", Bool),
        Field("modifierCapsLock", Bool),
        Field("repeat", Bool),
        Field("isComposing", Bool),
        Field("charCode", Long(0)),
        Field("keyCode", Long(0)),
        Method("getModifierState", 1, modifier_state),
        Method("initKeyboardEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let kind = cx.string(0)?;
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                let view = cx.arg(3);
                event.set_field("view", if view.is_undefined() { Value::Null } else { view });
                let key = cx.string_or(4, "")?;
                event.set_field("key", cx.vm.new_string(&key));
                event.set_field("location", f64::from(cx.long(5)?).into());
                for (index, name) in ["ctrlKey", "altKey", "shiftKey", "metaKey"].into_iter().enumerate() {
                    event.set_field(name, cx.bool(6 + index).into());
                }
            }
            Ok(Value::Undefined)
        }),
    ],
)
.extends("UIEvent");

pub const FOCUS_EVENT: Interface = event("FocusEvent", &[Field("relatedTarget", Object)]).extends("UIEvent");

pub const INPUT_EVENT: Interface = event(
    "InputEvent",
    &[
        Field("data", Any),
        Field("dataTransfer", Of("DataTransfer")),
        Field("inputType", Str("")),
        Field("isComposing", Bool),
        Method("getTargetRanges", 0, |cx| {
            let event = cx.state::<Event>()?;
            let listener = cx.node_of(event.current_target.get());
            let mut ranges = Vec::new();
            for &(name, value) in event.fields.borrow().iter() {
                if !matches!(name, "scriptTargetRange" | "targetRange") {
                    continue;
                }
                let Some((start, end)) = super::range::static_points(cx, value) else { continue };
                // A range cannot be retargeted to a host: its offsets refer
                // to the original nodes. Both endpoints must be visible.
                if !event.was_dispatched.get()
                    || [start.0, end.0]
                        .into_iter()
                        .all(|node| super::events::retarget(cx, node, listener) == node)
                {
                    ranges.push(value);
                }
            }
            Ok(cx.vm.new_array(ranges).into())
        }),
    ],
)
.extends("UIEvent");

pub const COMPOSITION_EVENT: Interface = event(
    "CompositionEvent",
    &[Field("data", Str("")), Method("initCompositionEvent", 1, |cx| init_text_event(cx, ""))],
)
.extends("UIEvent");

pub const TEXT_EVENT: Interface = Interface {
    constructor: crate::webidl::Constructor::None,
    ..event(
        "TextEvent",
        &[Field("data", Str("")), Method("initTextEvent", 1, |cx| init_text_event(cx, "undefined"))],
    )
    .extends("UIEvent")
};

/// `default` is the text without an argument for it.
fn init_text_event(cx: &mut Cx, default: &str) -> JsResult {
    let event = cx.state::<Event>()?;
    let kind = cx.string(0)?;
    if !event.dispatching.get() {
        event.initialize(&kind, cx.bool(1), cx.bool(2));
        let view = cx.arg(3);
        event.set_field("view", if view.is_undefined() { Value::Null } else { view });
        let data = cx.string_or(4, default)?;
        event.set_field("data", cx.vm.new_string(&data));
    }
    Ok(Value::Undefined)
}

pub const MESSAGE_EVENT: Interface = event(
    "MessageEvent",
    &[
        Field("data", Any),
        Field("origin", Str("")),
        Field("lastEventId", Str("")),
        Field("source", Object),
        Field("ports", Any),
        Method("initMessageEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let kind = cx.string(0)?;
            let (source, ports) = (cx.arg(6), Some(cx.arg(7)).filter(|ports| !ports.is_undefined()));
            check_source(cx, source)?;
            let ports = frozen_ports(cx, ports)?;
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                event.set_field("data", if cx.has(3) { cx.arg(3) } else { Value::Null });
                for (index, name) in [(4, "origin"), (5, "lastEventId")] {
                    let text = cx.string_or(index, "")?;
                    event.set_field(name, cx.vm.new_string(&text));
                }
                event.set_field("source", if cx.has(6) { cx.arg(6) } else { Value::Null });
                event.set_field("ports", ports);
            }
            Ok(Value::Undefined)
        }),
    ],
)
.constructor(1, construct_message)
.everywhere();

/// `new MessageEvent(type, options)`
fn construct_message(cx: &mut Cx) -> JsResult {
    let options = cx.dict(1)?;
    let ports = cx.member(options, "ports")?;
    let source = cx.member(options, "source")?.unwrap_or(Value::Null);
    let ports = frozen_ports(cx, ports)?;
    check_source(cx, source)?;
    let event = super::events::construct(cx)?;
    if let Some(state) = cx.state_of::<Event>(event) {
        state.set_field("ports", ports);
    }
    Ok(event)
}

/// The list of ports of a message, which always is the same object.
fn frozen_ports(cx: &mut Cx, given: Option<Value>) -> JsResult {
    let mut ports = Vec::new();
    if let Some(given) = given {
        if !given.is_object() {
            return cx.type_error("The ports are no list");
        }
        ports = cx.vm.values_of(given)?;
        if !ports.iter().all(|port| cx.is(*port, "MessagePort")) {
            return cx.type_error("The ports are not all a MessagePort");
        }
    }
    let ports = cx.vm.new_array(ports);
    cx.hold(&[ports.into()]);
    cx.freeze(ports)?;
    Ok(ports.into())
}

/// <https://html.spec.whatwg.org/multipage/comms.html#messageeventsource>
fn check_source(cx: &mut Cx, source: Value) -> JsResult<()> {
    let is_window = source.as_object().is_some_and(|object| {
        crate::html::cross_origin::proxied(cx.vm, object).is_some()
            || cx.world.window_by(cx.vm, object).is_some()
    });
    if source.is_nullish()
        || is_window
        || ["MessagePort", "ServiceWorker"].iter().any(|kind| cx.is(source, kind))
    {
        return Ok(());
    }
    cx.type_error("The source is no window, port or service worker")
}

pub const ERROR_EVENT: Interface = event(
    "ErrorEvent",
    &[
        Field("message", Str("")),
        Field("filename", Str("")),
        Field("lineno", Long(0)),
        Field("colno", Long(0)),
        Field("error", Undefined),
    ],
)
.everywhere();

pub const REJECTION_EVENT: Interface =
    event("PromiseRejectionEvent", &[Field("promise", Required), Field("reason", Undefined)]).everywhere();

pub const HASH_CHANGE_EVENT: Interface =
    event("HashChangeEvent", &[Field("oldURL", Str("")), Field("newURL", Str(""))]);

pub const POP_STATE_EVENT: Interface =
    event("PopStateEvent", &[Field("state", Any), Field("hasUAVisualTransition", Bool)]);

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-pageswapevent-interface>
///
/// No view transition goes from one document to another yet.
pub const PAGE_SWAP_EVENT: Interface =
    event("PageSwapEvent", &[Field("activation", Object), Field("viewTransition", Object)]);

/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-pagerevealevent-interface>
pub const PAGE_REVEAL_EVENT: Interface = event("PageRevealEvent", &[Field("viewTransition", Object)]);

pub const PAGE_TRANSITION_EVENT: Interface = event("PageTransitionEvent", &[Field("persisted", Bool)]);

/// <https://w3c.github.io/webappsec-csp/#violation-events>
pub const SECURITY_POLICY_VIOLATION_EVENT: Interface = event(
    "SecurityPolicyViolationEvent",
    &[
        Field("documentURI", Str("")),
        Field("referrer", Str("")),
        Field("blockedURI", Str("")),
        Field("violatedDirective", Str("")),
        Field("effectiveDirective", Str("")),
        Field("originalPolicy", Str("")),
        Field("sourceFile", Str("")),
        Field("sample", Str("")),
        Field("disposition", OneOf(&["enforce", "report"])),
        Field("statusCode", Long(0)),
        Field("lineNumber", Long(0)),
        Field("columnNumber", Long(0)),
    ],
)
.everywhere();

pub const BEFORE_UNLOAD_EVENT: Interface = Interface {
    constructor: crate::webidl::Constructor::None,
    ..event(
        "BeforeUnloadEvent",
        &[Member::Attr(
            "returnValue",
            |cx| {
                let value = cx.state::<Event>()?.field("returnValue");
                if value == Value::Null { cx.new_string("") } else { Ok(value) }
            },
            |cx| {
                let text = cx.string(0)?;
                let value = cx.vm.new_string(&text);
                cx.state::<Event>()?.set_field("returnValue", value);
                Ok(Value::Undefined)
            },
        )],
    )
};

pub const SUBMIT_EVENT: Interface = event("SubmitEvent", &[Field("submitter", Of("HTMLElement"))]);

pub const FORM_DATA_EVENT: Interface = event("FormDataEvent", &[Field("formData", RequiredOf("FormData"))]);

pub const SNAP_EVENT: Interface =
    event("SnapEvent", &[Field("snapTargetBlock", Object), Field("snapTargetInline", Object)]);

pub const VISIBILITY_STATE_EVENT: Interface =
    event("ContentVisibilityAutoStateChangeEvent", &[Field("skipped", Bool)]);

pub const TOGGLE_EVENT: Interface = event(
    "ToggleEvent",
    &[Field("oldState", Str("")), Field("newState", Str("")), Field("source", Of("Element"))],
);

pub const COMMAND_EVENT: Interface =
    event("CommandEvent", &[Field("command", Str("")), Field("source", Of("Element"))]);

pub const STORAGE_EVENT: Interface = event(
    "StorageEvent",
    &[
        Field("key", Any),
        Field("oldValue", Any),
        Field("newValue", Any),
        Field("url", Str("")),
        Field("storageArea", Object),
        Method("initStorageEvent", 1, |cx| {
            let event = cx.state::<Event>()?;
            let kind = cx.string(0)?;
            if !event.dispatching.get() {
                event.initialize(&kind, cx.bool(1), cx.bool(2));
                for (index, name) in [(3, "key"), (4, "oldValue"), (5, "newValue")] {
                    let text = cx.nullable_string(index)?;
                    event.set_field(name, cx.nullable(text.as_deref())?);
                }
                let url = cx.string_or(6, "")?;
                event.set_field("url", cx.vm.new_string(&url));
                event.set_field("storageArea", if cx.has(7) { cx.arg(7) } else { Value::Null });
            }
            Ok(Value::Undefined)
        }),
    ],
);

pub const PROGRESS_EVENT: Interface = event(
    "ProgressEvent",
    &[Field("lengthComputable", Bool), Field("loaded", Double(0.0)), Field("total", Double(0.0))],
)
.everywhere();

pub const ANIMATION_EVENT: Interface = event(
    "AnimationEvent",
    &[
        Field("animationName", Str("")),
        Field("elapsedTime", Double(0.0)),
        Field("pseudoElement", Str("")),
        Field("animation", Object),
    ],
);

pub const TRANSITION_EVENT: Interface = event(
    "TransitionEvent",
    &[
        Field("propertyName", Str("")),
        Field("elapsedTime", Double(0.0)),
        Field("pseudoElement", Str("")),
        Field("animation", Object),
    ],
);

pub const PLAYBACK_EVENT: Interface =
    event("AnimationPlaybackEvent", &[Field("currentTime", Time), Field("timelineTime", Time)]);

pub const MEDIA_QUERY_EVENT: Interface =
    event("MediaQueryListEvent", &[Field("media", Str("")), Field("matches", Bool)]);

pub const FONTS_EVENT: Interface = event("FontFaceSetLoadEvent", &[Field("fontfaces", Object)]).everywhere();

pub const CLOSE_EVENT: Interface =
    event("CloseEvent", &[Field("wasClean", Bool), Field("code", Long(0)), Field("reason", Str(""))])
        .everywhere();

pub const CLIPBOARD_EVENT: Interface = event("ClipboardEvent", &[Field("clipboardData", Of("DataTransfer"))]);

pub const TRACK_EVENT: Interface = event("TrackEvent", &[Field("track", Object)]);

pub const DEVICE_MOTION_EVENT: Interface = event(
    "DeviceMotionEvent",
    &[
        Field("acceleration", Object),
        Field("accelerationIncludingGravity", Object),
        Field("rotationRate", Object),
        Field("interval", Double(0.0)),
    ],
);

pub const DEVICE_ORIENTATION_EVENT: Interface = event(
    "DeviceOrientationEvent",
    &[Field("alpha", Any), Field("beta", Any), Field("gamma", Any), Field("absolute", Bool)],
);
