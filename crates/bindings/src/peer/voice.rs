//! The sound of one transceiver, on the thread of the connections.

use super::line::Mouth;
use super::sight::{Easel, Seen};
use spook_calls::link::{Flow, Link};
use spook_calls::sound::{Listener, Speaker};
use spook_media::{Feeder, Live, Moment};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// After this long without sound, what comes next is not its continuation.
const BREAK: Duration = Duration::from_millis(200);

/// What went through a transceiver. Scripts can ask for it.
#[derive(Clone, Debug, Default)]
pub struct Tally {
    pub sent: u64,
    pub bytes_sent: u64,
    pub received: u64,
    pub bytes_received: u64,
    /// How many never came, as far as their numbers show.
    pub lost: u64,
    span: Option<Span>,
    /// How much later or sooner packets come than the ones before, in moments:
    /// <https://www.rfc-editor.org/rfc/rfc3550#section-6.4.1>
    pub jitter: f64,
    /// How much sound was passed on, and its energy, as scripts count that.
    pub heard: Volume,
    /// The same for what was sent.
    pub spoken: Volume,
    /// How long all moments waited together, in seconds.
    pub waited: f64,
    pub invented: u64,
    pub gaps: u64,
    /// The last packet that came: its source, time and loudness, and when that was.
    pub last: Option<(u32, u32, Option<i8>, Instant)>,
    pub seen: Seen,
}

impl Tally {
    /// Counts a packet with its source, number and time, of which there are `clock` in
    /// a second.
    pub fn count(
        &mut self,
        now: Instant,
        [source, number, time]: [u64; 3],
        level: Option<i8>,
        length: usize,
        clock: f64,
    ) {
        let (source, time) = (source as u32, time as u32);
        self.received += 1;
        self.bytes_received += length as u64;
        let new = Span { source, first: number, last: number, count: 0 };
        let span = self.span.get_or_insert(new);
        if span.source != source {
            *span = new;
        }
        (span.first, span.last) = (span.first.min(number), span.last.max(number));
        span.count += 1;
        self.lost = (span.last - span.first + 1).saturating_sub(span.count);
        if let Some((_, before, _, then)) = self.last.filter(|it| it.0 == source) {
            let passed = now.saturating_duration_since(then).as_secs_f64() * clock;
            let step = time.wrapping_sub(before).cast_signed();
            let change = (passed - f64::from(step)).abs();
            // After silence, the time in packets may not have gone on.
            if change < clock {
                self.jitter += (change - self.jitter) / 16.0;
            }
        }
        self.last = Some((source, time, level, now));
    }
}

/// The packets of one source: their lowest and highest number, and how many came.
#[derive(Clone, Copy, Debug)]
struct Span {
    source: u32,
    first: u64,
    last: u64,
    count: u64,
}

/// <https://w3c.github.io/webrtc-stats/#dom-rtcaudiosourcestats-totalaudioenergy>
#[derive(Clone, Copy, Debug, Default)]
pub struct Volume {
    pub moments: u64,
    pub energy: f64,
    /// That of the last part, from 0 to 1.
    pub level: f64,
}

impl Volume {
    fn add(&mut self, moments: &[Moment]) {
        let loudest = moments.iter().flatten().fold(0.0, |most: f32, it| most.max(it.abs()));
        self.level = f64::from(loudest.min(1.0));
        self.moments += moments.len() as u64;
        self.energy += self.level * self.level * moments.len() as f64 / 48_000.0;
    }
}

/// What a page wants of a transceiver.
pub struct Wanted {
    pub key: u32,
    pub flow: Flow,
    /// Takes what comes, unless the page does not want it anymore.
    pub ear: Option<Feeder>,
    /// How many bits a second sound may take.
    pub rate: Option<u32>,
    /// How long packets should wait at least.
    pub delay: Duration,
    pub tally: Arc<Mutex<Tally>>,
    /// What encodes pictures, if this side sends some.
    pub easel: Option<Arc<Easel>>,
    pub mouth: Mouth,
}

pub struct Voice {
    wanted: Wanted,
    speaker: Option<Speaker>,
    /// When the last sound was sent.
    spoke: Option<Instant>,
    /// What comes, and the source that it comes from.
    listener: Option<(u32, Listener)>,
}

pub fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Voice {
    /// Goes on with what was there before.
    pub fn new(wanted: Wanted, before: Option<Self>) -> Self {
        let (mut speaker, mut spoke, mut listener) = (None, None, None);
        if let Some(before) = before {
            if before.wanted.flow.is_stereo == wanted.flow.is_stereo {
                speaker = before.speaker;
            }
            spoke = before.spoke;
            listener = before.listener.filter(|_| wanted.flow.receives);
        }
        if let Some(speaker) = &mut speaker {
            speaker.set_rate(wanted.rate);
        }
        if let Some((_, listener)) = &mut listener {
            listener.set_delay(wanted.delay);
        }
        Self { wanted, speaker, spoke, listener }
    }

    pub const fn key(&self) -> u32 {
        self.wanted.key
    }

    pub const fn flow(&self) -> &Flow {
        &self.wanted.flow
    }

    pub fn speak(&mut self, link: &mut Link, moments: &[Moment], now: Instant) {
        let Wanted { flow, rate, tally, .. } = &self.wanted;
        if flow.sends.is_none() {
            return;
        }
        if self.speaker.is_none() {
            self.speaker = Speaker::new(flow.is_stereo);
            if let Some(speaker) = &mut self.speaker {
                speaker.set_rate(*rate);
            }
        }
        let Some(speaker) = &mut self.speaker else { return };
        lock(tally).spoken.add(moments);
        let pause = self.spoke.replace(now).map(|spoke| now.saturating_duration_since(spoke));
        if let Some(pause) = pause.filter(|pause| *pause > BREAK) {
            // Times in packets start again after a day anyway.
            speaker.pause((pause.as_millis() as u64 * 48) as u32);
        }
        for spoken in speaker.say(moments) {
            let mut tally = lock(tally);
            tally.sent += 1;
            tally.bytes_sent += spoken.bytes.len() as u64;
            drop(tally);
            link.say(&flow.mid, spoken, now);
        }
    }

    /// Takes a packet, and returns whether it is the first one.
    pub fn came(
        &mut self,
        now: Instant,
        source: u32,
        number: u64,
        time: u64,
        level: Option<i8>,
        bytes: Vec<u8>,
    ) -> bool {
        let packet = [source.into(), number, time];
        lock(&self.wanted.tally).count(now, packet, level, bytes.len(), 48_000.0);
        let is_first = self.listener.is_none();
        if self.listener.as_ref().is_none_or(|it| it.0 != source) {
            let Some(mut listener) = Listener::new(now) else { return false };
            listener.set_delay(self.wanted.delay);
            self.listener = Some((source, listener));
        }
        if let Some((_, listener)) = &mut self.listener {
            listener.came(now, number, time, bytes);
        }
        is_first
    }

    /// Passes on what is to be heard by now, and returns when there is more.
    pub fn play(&mut self, now: Instant) -> Option<Instant> {
        let (_, listener) = self.listener.as_mut()?;
        let sound = listener.listen(now);
        if !sound.is_empty() {
            let mut tally = lock(&self.wanted.tally);
            tally.heard.add(&sound);
            tally.waited += listener.delay() * sound.len() as f64;
            (tally.invented, tally.gaps) = (listener.invented, listener.gaps);
        }
        if let Some(ear) = self.wanted.ear.as_ref().filter(|_| !sound.is_empty()) {
            ear.give(&Live::Sound(sound.into()));
        }
        listener.next()
    }
}
