//! <https://www.w3.org/TR/pointerlock-2/>

use super::capture;
use super::input::Mouse;
use crate::dom::events;
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::{JsResult, Value, Vm};
use spook_net::policies::Sandbox;
use std::rc::Rc;

// Keep the ordinary pointer position and the lock in the same space.
#[derive(Clone, Copy, Default)]
pub(super) enum Pointer {
    #[default]
    Away,
    At(f64, f64),
    Waiting(NodeId, f32, f32),
    Locked(NodeId, f32, f32),
}

impl Pointer {
    pub(super) fn free(self) -> bool {
        matches!(self, Self::Away | Self::At(..))
    }

    pub(super) fn position(self) -> Option<(f64, f64)> {
        match self {
            Self::Away => None,
            Self::At(x, y) => Some((x, y)),
            Self::Waiting(_, x, y) | Self::Locked(_, x, y) => Some((x.into(), y.into())),
        }
    }

    pub(super) fn target(self) -> Option<NodeId> {
        if let Self::Locked(node, ..) = self { Some(node) } else { None }
    }

    pub(super) fn update(self, world: &World, mouse: Mouse) {
        if self.free() {
            world.input.pointer.set(Self::At(mouse.x, mouse.y));
        }
    }
}

pub fn requested(world: &World) -> bool {
    !world.input.pointer.get().free()
}

fn event(cx: &mut Cx, document: NodeId, kind: &'static str) {
    let Ok(target) = cx.wrap(document) else { return };
    cx.queue(vec![target], move |cx, values| {
        events::fire(cx, values[0], kind, false, false);
    });
}

pub fn element(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let target = cx.world.input.pointer.get().target();
    let seen = target.map(|n| events::retarget(cx, n, Some(root)));
    let seen = seen.filter(|&n| cx.world.document.borrow().root_of(n) == root);
    cx.wrap_opt(seen)
}

/// The browser only tells the user that the site of the page has the pointer.
fn is_foreign(window: &Window) -> bool {
    let top = window.navigable.top().window();
    window.navigable.container.is_some() && top.is_none_or(|top| top.origin != window.origin)
}

const PROMISE: &str = "pendingPointerLock";

pub fn request(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let dict = cx.dict(0)?;
    let raw = cx.member_bool(dict, "unadjustedMovement")?;
    let document = cx.world.info_document(node);
    let pointer = cx.world.input.pointer.get();
    let window = cx.world.window_for(document);
    let error = match window {
        None => Some("WrongDocumentError"),
        Some(ref w) if !super::is_shown(cx, node) || w.document.get() != document => {
            Some("WrongDocumentError")
        }
        Some(ref w) if !w.user.is_active() && pointer.target().is_none() => Some("NotAllowedError"),
        Some(ref w) if !w.sandbox.allows(Sandbox::POINTER_LOCK) || is_foreign(w) => Some("SecurityError"),
        _ if raw => Some("NotSupportedError"),
        _ if matches!(pointer, Pointer::Waiting(..)) => Some("InvalidStateError"),
        _ => None,
    };
    if let Some(name) = error {
        event(cx, document, "pointerlockerror");
        return cx.throw(name, "Cannot lock the pointer");
    }
    let (x, y) = pointer.position().unwrap_or_default();
    if pointer.target().is_some() {
        cx.world.input.pointer.set(Pointer::Locked(node, x as f32, y as f32));
        event(cx, document, "pointerlockchange");
        return Ok(Value::Undefined);
    }
    let owner = cx.wrap(document)?;
    let promise = cx.vm.new_host_promise().into();
    cx.set_cached_in(owner, PROMISE, promise);
    cx.world.input.pointer.set(Pointer::Waiting(node, x as f32, y as f32));
    Ok(promise)
}

fn finish(cx: &mut Cx, grant: bool) {
    let pointer = cx.world.input.pointer.get();
    let (Pointer::Waiting(node, x, y) | Pointer::Locked(node, x, y)) = pointer else { return };
    let document = cx.world.info_document(node);
    let granted = grant && super::is_shown(cx, node);
    cx.world.input.pointer.set(if granted {
        Pointer::Locked(node, x, y)
    } else {
        Pointer::At(x.into(), y.into())
    });
    if granted {
        // <https://w3c.github.io/pointerevents/#implicit-release-of-pointer-capture>
        capture::end(cx, Mouse { x: x.into(), y: y.into(), ..Mouse::default() });
    }
    if matches!(pointer, Pointer::Waiting(..)) {
        let Ok(owner) = cx.wrap(document) else { return };
        let Some(platform) = cx.world.platform(cx.vm, owner) else { return };
        let mut cache = platform.cache.borrow_mut();
        let Some(index) = cache.iter().position(|(name, _)| *name == PROMISE) else { return };
        let (_, Value::Object(promise)) = cache.swap_remove(index) else { return };
        drop(cache);
        let result = if granted {
            Ok(Value::Undefined)
        } else {
            Err(cx.new_exception("NotAllowedError", "Pointer lock was refused"))
        };
        cx.vm.settle_promise(promise, result);
        if !granted {
            return event(cx, document, "pointerlockerror");
        }
    }
    event(cx, document, "pointerlockchange");
}

pub fn answer(vm: &mut Vm, world: &Rc<World>, grant: bool) {
    world.task(vm, |cx| finish(cx, grant));
}

pub fn exit(cx: &mut Cx) -> JsResult {
    let document = cx.this_node()?;
    if cx.world.input.pointer.get().target().is_some_and(|n| cx.world.info_document(n) == document) {
        finish(cx, false);
    }
    Ok(Value::Undefined)
}

/// The document of a window goes away, with what has the pointer in it.
pub fn unloading(cx: &mut Cx, window: &Window) {
    if let Pointer::Waiting(node, ..) | Pointer::Locked(node, ..) = cx.world.input.pointer.get()
        && cx.world.info_document(node) == window.document.get()
    {
        finish(cx, false);
    }
}

pub fn removed(cx: &mut Cx, node: NodeId) {
    if matches!(cx.world.input.pointer.get(), Pointer::Waiting(n, ..) | Pointer::Locked(n, ..) if n == node) {
        finish(cx, false);
    }
}
