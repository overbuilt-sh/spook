//! Whether the user did something with a page, which some features wait for:
//! <https://html.spec.whatwg.org/multipage/interaction.html#tracking-user-activation>

use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, interface};
use crate::window::Window;
use crate::world::World;
use spook_js::Value;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the page can still act on it.
const TRANSIENT: Duration = Duration::from_secs(5);

/// What a window knows about its user.
#[derive(Default)]
pub struct User {
    last: Cell<Option<Instant>>,
    /// The time of the activation that was used to stay in the way of the user.
    used: Cell<Option<Instant>>,
    is_used_up: Cell<bool>,
    pub wants_gamepads: Cell<bool>,
}

impl User {
    pub fn is_active(&self) -> bool {
        self.last.get().is_some_and(|last| last.elapsed() < TRANSIENT) && !self.is_used_up.get()
    }

    /// <https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation>
    pub fn has_been_active(&self) -> bool {
        self.last.get().is_some()
    }

    /// <https://html.spec.whatwg.org/multipage/interaction.html#history-action-activation>
    pub fn has_unused(&self) -> bool {
        self.last.get() != self.used.get()
    }
}

/// The windows around a window, from the inside.
fn around(cx: &Cx, window: &Rc<Window>) -> Vec<Rc<Window>> {
    let outer = |window: &Rc<Window>| cx.world.window_for(window.navigable.container?);
    std::iter::successors(outer(window), outer).collect()
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#activation-notification>
pub fn notify(cx: &Cx, window: &Rc<Window>) {
    let mut windows = around(cx, window);
    let is_inside = |other: &Rc<Window>| {
        other.origin == window.origin && around(cx, other).iter().any(|w| Rc::ptr_eq(w, window))
    };
    windows.extend(cx.world.open_windows().into_iter().filter(is_inside));
    windows.push(window.clone());
    for window in windows {
        window.user.last.set(Some(Instant::now()));
        window.user.is_used_up.set(false);
        window.close_watchers.user_did_something();
    }
    crate::webaudio::activated(cx);
}

/// Something used the activation up, so nothing else can:
/// <https://html.spec.whatwg.org/multipage/interaction.html#consume-user-activation>
pub fn use_up(world: &World) -> bool {
    let active: Vec<_> = world.open_windows().into_iter().filter(|w| w.user.is_active()).collect();
    active.iter().for_each(|window| window.user.is_used_up.set(true));
    !active.is_empty()
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#consume-history-action-user-activation>
pub fn use_up_history(cx: &Cx) {
    cx.world.open_windows().iter().for_each(|window| window.user.used.set(window.user.last.get()));
}

pub const USER_ACTIVATION: Interface = interface("UserActivation").members(&[
    Get("hasBeenActive", |cx| Ok(cx.window().user.has_been_active().into())),
    Get("isActive", |cx| Ok(cx.window().user.is_active().into())),
]);

pub fn user_activation(cx: &mut Cx) -> spook_js::JsResult<Value> {
    cx.cached("userActivation", |cx| cx.create("UserActivation", ()))
}
