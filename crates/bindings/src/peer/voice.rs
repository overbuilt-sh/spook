//! The sound of one transceiver, on the thread of the connections.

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
    pub lost: u64,
    /// The last packet that came: its source, time and loudness, and when that was.
    pub last: Option<(u32, u32, Option<i8>, Instant)>,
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
}

pub struct Voice {
    wanted: Wanted,
    speaker: Option<Speaker>,
    /// When the last sound was sent.
    spoke: Option<Instant>,
    /// What comes, and the source that it comes from.
    listener: Option<(u32, Listener)>,
}

pub fn lock(tally: &Mutex<Tally>) -> MutexGuard<'_, Tally> {
    tally.lock().unwrap_or_else(PoisonError::into_inner)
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
        {
            let mut tally = lock(&self.wanted.tally);
            tally.received += 1;
            tally.bytes_received += bytes.len() as u64;
            tally.last = Some((source, time as u32, level, now));
        }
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
        lock(&self.wanted.tally).lost = listener.lost;
        if let Some(ear) = self.wanted.ear.as_ref().filter(|_| !sound.is_empty()) {
            ear.give(&Live::Sound(sound.into()));
        }
        listener.next()
    }
}
