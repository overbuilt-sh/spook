//! The cameras, microphones and screens of the system. No device opens before the user
//! agreed twice: in our own question for the site, and in that of the system.

#[cfg(all(target_os = "macos", not(test)))]
pub use super::{
    capture::{can_open, list, open},
    screen::share,
};
#[cfg(not(any(target_os = "macos", test)))]
pub use none::{can_open, list, open, share};
#[cfg(test)]
pub use tests::{can_open, list, open, share};

/// Known gap: Linux has PipeWire for this, and Windows its own.
#[cfg(not(any(target_os = "macos", test)))]
mod none {
    use spook_engine::TellDevices;
    use spook_engine::media::{Opening, Sharing, Unshared};

    /// Whether pages may ask for them.
    pub fn can_open() -> bool {
        false
    }

    pub fn list(tell: TellDevices) {
        tell(Vec::new());
    }

    pub fn open(opening: Opening) {
        (opening.answer)(Err("There are no devices".to_owned()));
    }

    /// Has the user choose something of the screen for a page.
    pub fn share(sharing: Sharing) {
        (sharing.answer)(Err(Unshared::Impossible));
    }
}

/// Devices that are not there. Tests never open real ones.
#[cfg(test)]
mod tests {
    use spook_engine::TellDevices;
    use spook_engine::media::{Device, DeviceKind, Live, Mode, Opening, Picture, RATE, Shared, Sharing};
    use std::sync::Arc;

    pub fn can_open() -> bool {
        true
    }

    pub fn list(tell: TellDevices) {
        let modes = vec![Mode { size: [64, 48], rate: 30.0 }];
        let device = |id: &str, kind| Device {
            id: id.to_owned(),
            group: String::new(),
            name: format!("Made-up {id}"),
            is_default: true,
            kind,
        };
        tell(vec![
            device("camera", DeviceKind::Camera { modes, facing: None }),
            device("microphone", DeviceKind::Microphone { rate: RATE, channels: 1, can_clean: false }),
        ]);
    }

    pub fn open(opening: Opening) {
        if let Some(Mode { size: [width, height], .. }) = opening.mode {
            let picture = Picture::black(width as usize, height as usize);
            opening.source.feeder().give(&Live::Picture(Arc::new(picture)));
        }
        (opening.answer)(Ok(format!("Made-up {}", opening.device)));
    }

    pub fn share(sharing: Sharing) {
        sharing.source.feeder().give(&Live::Picture(Arc::new(Picture::black(64, 48))));
        (sharing.answer)(Ok(Shared { is_window: true, size: [64, 48] }));
    }
}
