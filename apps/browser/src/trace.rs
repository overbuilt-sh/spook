//! What the threads of a window spend their time on, see [`spook_engine::trace`].

use crate::pages::Order;
use serde::{Deserialize, Serialize};
use spook_engine::timing::{self, Timings};
use spook_engine::{trace, wire};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Rounds without input that are shorter than this are left out.
const SHORT: Duration = Duration::from_millis(4);

/// What the user did that no page knows of yet, and when.
static SENT: Mutex<VecDeque<Asked>> = Mutex::new(VecDeque::new());

/// Something that the user did, and when.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    #[serde(with = "wire::moment")]
    since: Instant,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Kind {
    Press,
    Release,
    Move,
    Wheel,
    Key,
    Go,
    Navigate,
    /// The wheel, followed without the page.
    Ahead,
}

impl Asked {
    /// The wheel turned then, and the page did not answer in time.
    pub fn ahead(since: Instant) -> Self {
        Self { since, kind: Kind::Ahead }
    }
}

impl Kind {
    fn of(order: &Order) -> Option<Self> {
        Some(match order {
            Order::Pressed(..) => Self::Press,
            Order::Released(..) => Self::Release,
            Order::Moved(..) => Self::Move,
            Order::Wheel(..) => Self::Wheel,
            Order::KeyPressed(..) => Self::Key,
            Order::Go(..) => Self::Go,
            Order::Navigate(..) => Self::Navigate,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Release => "release",
            Self::Move => "move",
            Self::Wheel => "wheel",
            Self::Key => "key",
            Self::Go => "go",
            Self::Navigate => "navigate",
            Self::Ahead => "ahead",
        }
    }
}

/// What the user does now, if someone wants to know. The process of the pages
/// hears of it before the order.
pub fn asked(order: &Order) -> Option<Asked> {
    let kind = Kind::of(order).filter(|_| trace::is_on())?;
    Some(Asked { since: Instant::now(), kind })
}

/// Notes that an order for this comes next.
pub fn sent(asked: Asked) {
    if trace::is_on() {
        SENT.lock().unwrap().push_back(asked);
    }
}

/// When that was, once a page hears of it. They come in the same order.
pub fn arrived(order: &Order) -> Option<Asked> {
    Kind::of(order).filter(|_| trace::is_on())?;
    SENT.lock().unwrap().pop_front()
}

/// Notes how long it took until the window showed an answer.
pub fn shown(asked: Option<Asked>) {
    if let Some(Asked { since, kind }) = asked {
        trace::note(format_args!("shown {:.1} {}", since.elapsed().as_secs_f64() * 1000.0, kind.name()));
    }
}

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
        self.input.extend(Kind::of(order).map(Kind::name));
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

/// Notes how long the thread of the windows was busy with a frame.
pub fn put_together(start: Instant) {
    if trace::is_on() {
        trace::note(format_args!("window {:.1}", start.elapsed().as_secs_f64() * 1000.0));
    }
}
