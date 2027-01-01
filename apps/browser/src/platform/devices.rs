//! The cameras and microphones of the system.

#[cfg(not(test))]
pub use none::{CAN_OPEN, list, open};
#[cfg(test)]
pub use tests::{CAN_OPEN, list, open};

/// Known gap: nothing can be opened yet.
#[cfg(not(test))]
mod none {
    use spook_engine::TellDevices;
    use spook_engine::media::Opening;

    /// Whether pages may ask for them.
    pub const CAN_OPEN: bool = false;

    pub fn list(tell: TellDevices) {
        tell(Vec::new());
    }

    pub fn open(opening: Opening) {
        (opening.answer)(Err("Cameras and microphones cannot be used yet".to_owned()));
    }
}

/// Devices that are not there. Tests never open real ones.
#[cfg(test)]
mod tests {
    use spook_engine::TellDevices;
    use spook_engine::media::{Device, DeviceKind, Live, Mode, Opening, Picture, RATE};
    use std::sync::Arc;

    pub const CAN_OPEN: bool = true;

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
            device("microphone", DeviceKind::Microphone { rate: RATE, channels: 1 }),
        ]);
    }

    pub fn open(opening: Opening) {
        if let Some(Mode { size: [width, height], .. }) = opening.mode {
            let picture = Picture::black(width as usize, height as usize);
            opening.source.feeder().give(&Live::Picture(Arc::new(picture)));
        }
        (opening.answer)(Ok(()));
    }
}
