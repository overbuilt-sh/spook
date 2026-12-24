//! Only the active page of a focused window may see a controller, and only
//! after a button press while it is listening.

use crate::pages::TabId;
use spook_engine::Gamepad;
use std::time::{Duration, Instant};

pub struct Devices {
    pub tab: TabId,
    next: Instant,
    previous: [Option<Gamepad>; 4],
    #[cfg(target_os = "linux")]
    ports: [Option<Port>; 4],
    #[cfg(target_os = "linux")]
    scan: Instant,
    #[cfg(target_os = "macos")]
    reader: Option<gilrs::Gilrs>,
}

impl Devices {
    pub fn new(tab: TabId) -> Self {
        Self {
            tab,
            next: Instant::now(),
            previous: Default::default(),
            #[cfg(target_os = "linux")]
            ports: Default::default(),
            #[cfg(target_os = "linux")]
            scan: Instant::now(),
            #[cfg(target_os = "macos")]
            reader: gilrs::Gilrs::new().ok(),
        }
    }

    pub fn read(&mut self, mut send: impl FnMut(usize, Option<Gamepad>)) -> Option<Instant> {
        let now = Instant::now();
        if now < self.next {
            return Some(self.next);
        }
        #[cfg(target_os = "linux")]
        let mut attached = false;
        #[cfg(target_os = "macos")]
        let attached;
        #[cfg(target_os = "linux")]
        for (index, port) in self.ports.iter_mut().enumerate() {
            if port.is_none() && now >= self.scan {
                *port = Port::open(index);
            }
            if let Some(pad) = port {
                attached = true;
                if !pad.read() {
                    *port = None;
                    if self.previous[index].take().is_some() {
                        send(index, None);
                    }
                } else if pad.visible && self.previous[index].as_ref() != Some(&pad.sample) {
                    self.previous[index] = Some(pad.sample.clone());
                    send(index, Some(pad.sample.clone()));
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            use gilrs::{Axis, Button, EventType};
            let reader = self.reader.as_mut()?;
            for _ in 0..128 {
                let Some(event) = reader.next_event() else { break };
                let index = usize::from(event.id);
                let Some(old) = self.previous.get_mut(index) else { continue };
                if matches!(event.event, EventType::Disconnected) {
                    if old.take().is_some() {
                        send(index, None);
                    }
                    continue;
                }
                if old.is_none() && !matches!(event.event, EventType::ButtonPressed(..)) {
                    continue;
                }
                let pad = reader.gamepad(event.id);
                let axes = vec![
                    pad.value(Axis::LeftStickX),
                    -pad.value(Axis::LeftStickY),
                    pad.value(Axis::RightStickX),
                    -pad.value(Axis::RightStickY),
                ];
                let buttons = [
                    Button::South,
                    Button::East,
                    Button::West,
                    Button::North,
                    Button::LeftTrigger,
                    Button::RightTrigger,
                    Button::LeftTrigger2,
                    Button::RightTrigger2,
                    Button::Select,
                    Button::Start,
                    Button::LeftThumb,
                    Button::RightThumb,
                    Button::DPadUp,
                    Button::DPadDown,
                    Button::DPadLeft,
                    Button::DPadRight,
                    Button::Mode,
                ]
                .map(|b| if pad.is_pressed(b) { 1.0 } else { 0.0 })
                .to_vec();
                let sample = Gamepad { axes, buttons, standard: true };
                if old.as_ref() != Some(&sample) {
                    *old = Some(sample.clone());
                    send(index, Some(sample));
                }
            }
            attached = reader.gamepads().next().is_some();
        }
        #[cfg(target_os = "linux")]
        if now >= self.scan {
            self.scan = now + Duration::from_secs(1);
        }
        self.next = now + Duration::from_millis(if attached { 16 } else { 1000 });
        Some(self.next)
    }
}

#[cfg(target_os = "linux")]
struct Port {
    file: std::fs::File,
    sample: Gamepad,
    visible: bool,
}

#[cfg(target_os = "linux")]
impl Port {
    fn open(index: usize) -> Option<Self> {
        use rustix::fs::{Mode, OFlags, open};
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let file = open(format!("/dev/input/js{index}"), flags, Mode::empty()).ok()?;
        Some(Self { file: file.into(), sample: Gamepad::default(), visible: false })
    }

    fn read(&mut self) -> bool {
        use std::io::{ErrorKind, Read};
        let mut bytes = [0; 8 * 128];
        let count = match self.file.read(&mut bytes) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(error) => return matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted),
        };
        for event in bytes[..count].as_chunks::<8>().0 {
            let value = i16::from_ne_bytes([event[4], event[5]]);
            let index = usize::from(event[7]);
            let (list, value) = match event[6] & 0x7f {
                1 => {
                    self.visible |= event[6] == 1 && value != 0;
                    (&mut self.sample.buttons, f32::from(value).clamp(0.0, 1.0))
                }
                2 => (&mut self.sample.axes, (f32::from(value) / 32767.0).max(-1.0)),
                _ => continue,
            };
            if list.len() <= index {
                list.resize(index + 1, 0.0);
            }
            list[index] = value;
        }
        true
    }
}
