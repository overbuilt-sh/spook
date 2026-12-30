//! What a film or sound tells the controls of the browser, and what those do:
//! <https://html.spec.whatwg.org/multipage/media.html#user-interface>

use super::playing::{self, Media};
use crate::dom::mutation;
use crate::html::input::Key;
use crate::html::{focus, html_name, user_activation};
use crate::webidl::Cx;
use crate::world::World;
use spook_dom::NodeId;
use spook_js::Vm;
use std::rc::Rc;

/// What the controls show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub is_film: bool,
    pub is_playing: bool,
    pub has_sound: bool,
    /// In seconds.
    pub position: f64,
    /// Where it can go to. Empty if nobody knows.
    pub range: [f64; 2],
    /// Until when it is there already.
    pub buffered: f64,
    /// Zero if it is muted.
    pub volume: f64,
}

/// What a user can do with them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Toggle,
    /// To a part of the whole, from 0 to 1.
    Seek(f64),
    /// By so many seconds.
    Move(f64),
    Mute,
    Volume(f64),
    /// Only to use it, for what the host does.
    Touch,
}

/// Has all that have controls show how they are. Returns whether one of them
/// goes on by itself.
pub fn show(world: &World) -> bool {
    let mut goes_on = false;
    for (node, media) in world.players.all() {
        goes_on |= show_one(world, node, &media);
    }
    goes_on
}

fn show_one(world: &World, node: NodeId, media: &Media) -> bool {
    let Some(window) = world.window_for(node) else { return false };
    let is_film = {
        let document = world.document.borrow();
        let element = document.element(node).filter(|element| element.attr("controls").is_some());
        element.map(|element| element.is_html("video"))
    };
    let look = is_film.map(|is_film| Look { is_film, ..media.look() });
    window.view.show_controls(node, look);
    look.is_some_and(|look| look.is_playing)
}

/// A resize or paint can follow script before the next periodic update.
pub(crate) fn changed(world: &World, node: NodeId) {
    if let Some(media) = world.players.of(node) {
        show_one(world, node, &media);
    }
}

/// Does what a user wants.
pub fn act(vm: &mut Vm, world: &Rc<World>, node: NodeId, act: Act) {
    world.task(vm, |cx| {
        if let Some(window) = cx.world.window_for(node) {
            user_activation::notify(cx, &window);
        }
        focus::set(cx, Some(node), false);
        run(cx, node, act);
    });
}

pub fn run(cx: &mut Cx, node: NodeId, act: Act) {
    let Ok(media) = playing::media(cx, node) else { return };
    let set_volume = |cx: &mut Cx, media: &Rc<Media>, volume: f64| {
        media.volume.set(volume.clamp(0.0, 1.0));
        playing::set_muted(cx, media, false);
        playing::volume_changed(cx, media);
    };
    match act {
        Act::Toggle => playing::toggle(cx, &media),
        Act::Seek(share) => {
            let [start, end] = media.look().range;
            playing::seek(cx, &media, start + (end - start) * share.clamp(0.0, 1.0));
        }
        Act::Move(by) => {
            let to = media.position() + by;
            playing::seek(cx, &media, to);
        }
        // Without any volume, there is nothing to hear when it is not muted.
        Act::Mute if !media.is_muted() && media.volume.get() == 0.0 => set_volume(cx, &media, 0.5),
        Act::Mute => playing::set_muted(cx, &media, !media.is_muted()),
        Act::Volume(volume) => set_volume(cx, &media, volume),
        Act::Touch => {}
    }
}

/// What a key does while a film or sound with controls has the focus.
pub fn key(cx: &mut Cx, node: NodeId, key: &Key) -> bool {
    let modifiers = key.modifiers;
    let is_plain = !(modifiers.control || modifiers.meta || modifiers.alt || modifiers.shift);
    let is_one = matches!(html_name(cx, node).as_str(), "audio" | "video");
    if !is_one || !is_plain || mutation::attr(cx, node, "controls").is_none() {
        return false;
    }
    let volume = cx.world.players.of(node).map_or(1.0, |media| media.look().volume);
    let act = match key.key.as_str() {
        " " if key.repeat => return true,
        " " | "Enter" => Act::Toggle,
        "ArrowLeft" => Act::Move(-5.0),
        "ArrowRight" => Act::Move(5.0),
        "ArrowUp" => Act::Volume(volume + 0.1),
        "ArrowDown" => Act::Volume(volume - 0.1),
        "Home" => Act::Seek(0.0),
        "End" => Act::Seek(1.0),
        _ => return false,
    };
    run(cx, node, act);
    true
}
