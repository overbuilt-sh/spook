//! Keys of the window system as pages know them.

use spook_engine::{Key, Modifiers};
use winit::event::KeyEvent;
use winit::keyboard::{Key as Logical, NamedKey, PhysicalKey};

/// Both name nearly all keys as <https://w3c.github.io/uievents-key/> and
/// <https://w3c.github.io/uievents-code/> do.
pub fn pressed(event: &KeyEvent, modifiers: Modifiers) -> Option<Key> {
    let key = match &event.logical_key {
        Logical::Character(text) => text.to_string(),
        Logical::Named(NamedKey::Space) => " ".into(),
        Logical::Named(NamedKey::Super) => "Meta".into(),
        Logical::Named(name) => format!("{name:?}"),
        Logical::Dead(_) => "Dead".into(),
        Logical::Unidentified(_) => return None,
    };
    let code = match event.physical_key {
        PhysicalKey::Code(code) => format!("{code:?}").replace("Super", "Meta"),
        PhysicalKey::Unidentified(_) => String::new(),
    };
    Some(Key { key, code, repeat: event.repeat, modifiers })
}
