//! What the threads of a window spend their time on, see [`spook_engine::trace`].

use crate::pages::Order;
use spook_engine::timing::{self, Timings};
use spook_engine::trace;
use std::time::{Duration, Instant};

/// Rounds without input that are shorter than this are left out.
const SHORT: Duration = Duration::from_millis(4);

/// One round of the thread of the pages.
pub struct Round {
    start: Instant,
    input: Vec<&'static str>,
}

impl Round {
    /// Returns nothing unless someone wants to know.
    pub fn start() -> Option<Self> {
        trace::is_on().then(|| {
            timing::take();
            Self { start: Instant::now(), input: Vec::new() }
        })
    }

    pub fn follows(&mut self, order: &Order) {
        self.input.extend(match order {
            Order::Pressed(..) => Some("press"),
            Order::Released(..) => Some("release"),
            Order::Moved(..) => Some("move"),
            Order::Wheel(..) => Some("wheel"),
            Order::KeyPressed(..) | Order::Insert(..) => Some("key"),
            Order::Go(..) => Some("go"),
            Order::Navigate(..) => Some("navigate"),
            _ => None,
        });
    }

    pub fn end(self) {
        let took = self.start.elapsed();
        if took < SHORT && self.input.is_empty() {
            return;
        }
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let Timings { spent, count } = timing::take();
        let [script, style, layout, paint, _] = spent.map(ms);
        let other = ms(took) - script - style - layout - paint;
        trace::note(format_args!(
            "round {:.1} script {script:.1} style {style:.1}/{} layout {layout:.1}/{} paint {paint:.1}/{} \
             other {other:.1} input {}",
            ms(took),
            count[1],
            count[2],
            count[3],
            self.input.join(",")
        ));
    }
}

/// Notes how long a frame took to draw.
pub fn drew(start: Instant, pixels: u64) {
    if trace::is_on() {
        trace::note(format_args!("draw {:.1} pixels {pixels}", start.elapsed().as_secs_f64() * 1000.0));
    }
}
