//! A camera and a microphone that are not there: pictures that change, and a tone.

use spook_engine::media::{
    Device, DeviceKind, Facing, Feeder, Live, Mode, Opening, Picture, RATE, Shared, Sharing,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn all() -> Vec<Device> {
    let sizes = [[640, 480], [1280, 720], [320, 240]];
    let modes = sizes.map(|size| Mode { size, rate: 30.0 }).to_vec();
    let device = |id: &str, name: &str, kind| Device {
        id: id.to_owned(),
        group: String::new(),
        name: name.to_owned(),
        is_default: true,
        kind,
    };
    vec![
        device("camera", "Test camera", DeviceKind::Camera { modes, facing: Some(Facing::User) }),
        device(
            "microphone",
            "Test microphone",
            DeviceKind::Microphone { rate: RATE, channels: 1, can_clean: false },
        ),
    ]
}

pub fn open(opening: Opening) {
    let feeder = opening.source.feeder();
    let run = move || match opening.mode {
        Some(mode) => film(&feeder, mode),
        None => hum(&feeder),
    };
    let name = if opening.mode.is_some() { "Test camera" } else { "Test microphone" };
    let result = std::thread::Builder::new().name("device".into()).spawn(run);
    // Nobody else holds the source until it has a track.
    let source = opening.source;
    (opening.answer)(result.map(|_| name.to_owned()).map_err(|error| error.to_string()));
    drop(source);
}

/// A screen that is not there, as if the user always agreed.
pub fn share(sharing: Sharing) {
    let feeder = sharing.source.feeder();
    let size = [1280, 720];
    let run = move || film(&feeder, Mode { size, rate: 30.0 });
    // Without a thread it has no pictures.
    _ = std::thread::Builder::new().name("screen".into()).spawn(run);
    (sharing.answer)(Ok(Shared { is_window: false, size }));
}

/// Gives something again and again until nobody wants more.
fn repeat(pause: Duration, mut make: impl FnMut(usize) -> bool) {
    let start = Instant::now();
    for at in 0.. {
        if !make(at) {
            return;
        }
        std::thread::sleep((pause * (at as u32 + 1)).saturating_sub(start.elapsed()));
    }
}

fn film(feeder: &Feeder, mode: Mode) {
    let [width, height] = mode.size.map(|side| side as usize);
    repeat(Duration::from_secs_f64(1.0 / mode.rate), |at| {
        let mut picture = Picture::black(width, height);
        // A gray that gets lighter and darker again, with a line that moves.
        let light = 60 + (at % 120).abs_diff(60) as u8 * 2;
        picture.planes[0].data.fill(light);
        let row = at * 4 % height;
        picture.planes[0].data[row * width..][..width].fill(235);
        feeder.give(&Live::Picture(Arc::new(picture)))
    });
}

fn hum(feeder: &Feeder) {
    const COUNT: usize = RATE as usize / 100;
    repeat(Duration::from_millis(10), |at| {
        let moment = |index: usize| {
            let time = (at * COUNT + index) as f64 / f64::from(RATE);
            [(time * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.25; 2]
        };
        feeder.give(&Live::Sound((0..COUNT).map(moment).collect()))
    });
}
