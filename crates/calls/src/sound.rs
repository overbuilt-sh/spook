//! Sound as it travels: Opus in packets of 20 ms, and what to do when they come
//! late, in the wrong order or not at all: <https://www.rfc-editor.org/rfc/rfc7587>
//!
//! This has no threads and no clock. Times of packets are in moments, of which there
//! are 48 000 in a second.

use fabric_opus::Decoder;
use opus_pure::{Application, OpusEncoder, RateControl};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// What both ears hear at one time.
pub type Moment = [f32; 2];

const RATE: u64 = 48_000;
/// How many moments a packet of ours has.
const LENGTH: usize = 960;
/// The longest packet that there is, of 120 ms.
const LONGEST: usize = 5760;
/// What a voice takes, and sound for both ears, in bits a second.
const RATES: [i32; 2] = [32_000, 64_000];

/// A packet that is ready to be sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Spoken {
    pub time: u32,
    pub bytes: Vec<u8>,
    /// How loud it is, from 0 for the loudest to -127 for silence.
    pub level: i8,
}

/// Turns sound into packets.
pub struct Speaker {
    encoder: OpusEncoder,
    channels: usize,
    /// What is not enough for a packet yet.
    rest: Vec<f32>,
    time: u32,
}

impl Speaker {
    pub fn new(is_stereo: bool) -> Option<Self> {
        let channels = if is_stereo { 2 } else { 1 };
        let mut encoder = OpusEncoder::new(RATE as i32, channels, Application::Voip).ok()?;
        encoder.bitrate_bps = RATES[channels - 1];
        // Each packet can stand in for the one before.
        encoder.use_inband_fec = true;
        encoder.packet_loss_perc = 10;
        Some(Self { encoder, channels, rest: Vec::new(), time: 0 })
    }

    /// One for what is kept and not sent, with sound for both ears.
    pub fn for_files(rate: u32, is_constant: bool) -> Option<Self> {
        let mut encoder = OpusEncoder::new(RATE as i32, 2, Application::Audio).ok()?;
        encoder.bitrate_bps = i32::try_from(rate).unwrap_or(i32::MAX).clamp(6000, 510_000);
        if is_constant {
            encoder.rate_control = RateControl::Cbr;
        }
        Some(Self { encoder, channels: 2, rest: Vec::new(), time: 0 })
    }

    /// How many moments of the first packet are from before the sound began.
    pub fn delay(&self) -> usize {
        self.encoder.lookahead()
    }

    /// How many bits a second it takes, if that is to be something else.
    pub fn set_rate(&mut self, rate: Option<u32>) {
        let usual = RATES[self.channels - 1];
        let rate = rate.map_or(usual, |rate| i32::try_from(rate).unwrap_or(i32::MAX));
        self.encoder.bitrate_bps = rate.clamp(6000, 256_000);
    }

    /// Takes sound, and gives the packets that are full with it.
    pub fn say(&mut self, moments: &[Moment]) -> Vec<Spoken> {
        for &[left, right] in moments {
            match self.channels {
                1 => self.rest.push(f32::midpoint(left, right)),
                _ => self.rest.extend([left, right]),
            }
        }
        let size = LENGTH * self.channels;
        let mut packets = Vec::new();
        let mut done = 0;
        for part in self.rest.chunks_exact(size) {
            let mut bytes = vec![0; 1275];
            if let Ok(length) = self.encoder.encode(part, LENGTH, &mut bytes) {
                bytes.truncate(length);
                packets.push(Spoken { time: self.time, bytes, level: level(part) });
            }
            self.time = self.time.wrapping_add(LENGTH as u32);
            done += size;
        }
        self.rest.drain(..done);
        packets
    }

    /// Nothing was said for a while. The other side has to know how long that was.
    pub fn pause(&mut self, moments: u32) {
        self.rest.clear();
        self.time = self.time.wrapping_add(moments);
    }
}

/// <https://www.rfc-editor.org/rfc/rfc6464#section-3>
fn level(sound: &[f32]) -> i8 {
    let power = sound.iter().map(|it| it * it).sum::<f32>() / sound.len().max(1) as f32;
    if power > 0.0 { (10.0 * power.log10()).clamp(-127.0, 0.0) as i8 } else { -127 }
}

/// Packets wait at least this long, so that those that are a bit late still count.
const LEAST_DELAY: i64 = 20 * 48;
/// What is later than this is lost.
const MOST_DELAY: i64 = 200 * 48;
/// The most that scripts can ask for.
const MOST_WANTED: i64 = 4000 * 48;
/// How long it is remembered how late packets were.
const MEMORY: Duration = Duration::from_secs(4);
/// How many packets in a row are made up before there is silence.
const MOST_MADE_UP: u32 = 5;
const MAX_WAITING: usize = 200;
/// What is further away than this belongs to something new, in packets and moments.
const FAR: (u64, u64) = (1000, 5 * RATE);

struct Packet {
    time: u64,
    bytes: Vec<u8>,
}

/// Turns packets into sound without holes.
pub struct Listener {
    decoder: Decoder,
    start: Instant,
    waiting: BTreeMap<u64, Packet>,
    /// The number and time of the packet that is next.
    next: Option<(u64, u64)>,
    /// How much later than its own time each of the last packets came.
    late: VecDeque<(Instant, i64)>,
    /// What to add to the time of a packet to have the one when it is heard.
    shift: i64,
    /// The least that packets have to wait, as scripts can want more.
    least: i64,
    /// How long the last packet was.
    length: usize,
    made_up: u32,
    /// How many packets were lost, and how many were heard.
    pub lost: u64,
    pub heard: u64,
    /// How many moments were made up, and how often that began.
    pub invented: u64,
    pub gaps: u64,
}

impl Listener {
    pub fn new(now: Instant) -> Option<Self> {
        Some(Self {
            decoder: Decoder::new(2).ok()?,
            start: now,
            waiting: BTreeMap::new(),
            next: None,
            late: VecDeque::new(),
            shift: 0,
            least: LEAST_DELAY,
            length: LENGTH,
            made_up: 0,
            lost: 0,
            heard: 0,
            invented: 0,
            gaps: 0,
        })
    }

    /// Scripts can ask to wait longer, for fewer holes.
    pub fn set_delay(&mut self, delay: Duration) {
        let wanted = i64::try_from(delay.as_millis()).unwrap_or(i64::MAX).saturating_mul(48);
        self.least = wanted.clamp(LEAST_DELAY, MOST_WANTED);
    }

    fn moments(&self, now: Instant) -> i64 {
        let passed = now.saturating_duration_since(self.start).as_micros();
        i64::try_from(passed * u128::from(RATE) / 1_000_000).unwrap_or(i64::MAX)
    }

    /// Takes a packet. Numbers and times go on without starting at zero again.
    pub fn came(&mut self, now: Instant, number: u64, time: u64, bytes: Vec<u8>) {
        if let Some((next, due)) = self.next {
            if number.abs_diff(next) > FAR.0 || time.abs_diff(due) > FAR.1 {
                self.waiting.clear();
                self.late.clear();
                self.next = None;
                self.made_up = 0;
                self.decoder.reset();
            } else if number < next && time >= due {
                // It was not lost. Nobody spoke for a while, and now somebody does.
                self.lost = self.lost.saturating_sub(next - number);
                self.next = Some((number, due));
            }
        }
        let Ok(own) = i64::try_from(time) else { return };
        let is_first = self.late.is_empty();
        self.late.push_back((now, self.moments(now).saturating_sub(own)));
        while self.late.front().is_some_and(|it| now.saturating_duration_since(it.0) > MEMORY) {
            self.late.pop_front();
        }
        let soonest = self.late.iter().map(|it| it.1).min().unwrap_or_default();
        let latest = self.late.iter().map(|it| it.1).max().unwrap_or_default();
        let wanted = soonest + (latest - soonest + LEAST_DELAY / 2).min(MOST_DELAY).max(self.least);
        // Waiting longer is needed at once. Less is nicer, but nobody should hear the change.
        self.shift = if is_first { wanted } else { wanted.max(self.shift - 48) };
        // Even one that is too late says how long to wait for the others.
        if self.next.is_some_and(|(next, _)| number < next) {
            return;
        }
        self.waiting.insert(number, Packet { time, bytes });
        if self.waiting.len() > MAX_WAITING {
            self.waiting.pop_first();
        }
    }

    /// How long packets wait now, in seconds.
    pub fn delay(&self) -> f64 {
        let soonest = self.late.iter().map(|it| it.1).min().unwrap_or(self.shift);
        (self.shift - soonest).max(0) as f64 / RATE as f64
    }

    fn is_due(&self, now: i64, time: u64) -> bool {
        i64::try_from(time).is_ok_and(|time| time.saturating_add(self.shift) <= now)
    }

    /// When there is something to hear next.
    pub fn next(&self) -> Option<Instant> {
        let first = self.waiting.first_key_value().map(|(_, it)| it.time);
        let time = match self.next {
            Some((_, time)) if self.made_up < MOST_MADE_UP => first.map_or(time, |first| first.min(time)),
            _ => first?,
        };
        let at = u64::try_from(i64::try_from(time).ok()?.saturating_add(self.shift)).unwrap_or(0);
        // One more, as this is rounded down.
        Some(self.start + Duration::from_micros(at.saturating_mul(1_000_000) / RATE + 1000))
    }

    /// The sound that is to be heard by now, as far as it was not given before.
    pub fn listen(&mut self, now: Instant) -> Vec<Moment> {
        let now = self.moments(now);
        let mut sound = Vec::new();
        loop {
            let first = self.waiting.first_key_value().map(|(number, it)| (*number, it.time));
            let is_lost = self.next.is_some_and(|(next, _)| first.is_none_or(|first| first.0 != next));
            if !is_lost || self.made_up >= MOST_MADE_UP {
                let Some((number, time)) = first.filter(|first| self.is_due(now, first.1)) else { break };
                let Some(packet) = self.waiting.remove(&number) else { break };
                let found = self.decoder.decode(&packet.bytes).unwrap_or_default();
                self.heard += 1;
                self.made_up = 0;
                if (1..=LONGEST).contains(&(found.len() / 2)) {
                    self.length = found.len() / 2;
                }
                self.next = Some((number + 1, time + self.length as u64));
                add(&mut sound, &found);
                continue;
            }
            let Some((next, time)) = self.next.filter(|next| self.is_due(now, next.1)) else { break };
            // The one after it may say it again, in less detail.
            let after = self.waiting.get(&(next + 1)).map(|it| it.bytes.as_slice());
            let found = match after {
                Some(bytes) => self.decoder.decode_fec(bytes, self.length),
                None => self.decoder.conceal(self.length),
            };
            add(&mut sound, &found.unwrap_or_default());
            self.lost += 1;
            self.gaps += u64::from(self.made_up == 0);
            self.invented += self.length as u64;
            self.made_up += 1;
            self.next = Some((next + 1, time + self.length as u64));
        }
        sound
    }
}

fn add(sound: &mut Vec<Moment>, both: &[f32]) {
    sound.extend(both.as_chunks::<2>().0);
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(20);

    /// A tone of 440 Hz, and the packets with it.
    fn tone(count: usize, is_stereo: bool) -> Vec<Spoken> {
        let at = |index: usize| (index as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() / 2.0;
        let moments: Vec<Moment> = (0..count * LENGTH).map(|index| [at(index), 0.0]).collect();
        let mut speaker = Speaker::new(is_stereo).unwrap();
        // Microphones do not know how long packets are.
        moments.chunks(441).flat_map(|part| speaker.say(part)).collect()
    }

    /// Hears packets that come at the given times, in milliseconds after they were sent.
    fn hear(packets: &[Spoken], came: impl Fn(usize) -> Option<u64>) -> (Listener, Vec<Moment>) {
        let start = Instant::now();
        let mut listener = Listener::new(start).unwrap();
        let mut all = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            if let Some(late) = came(index) {
                all.push((index as u64 * 20 + late, index, packet));
            }
        }
        all.sort_by_key(|it| it.0);
        let (mut all, mut sound) = (all.into_iter().peekable(), Vec::new());
        for passed in 0..packets.len() as u64 * 20 + 400 {
            let now = start + Duration::from_millis(passed);
            while let Some((_, index, packet)) = all.next_if(|it| it.0 <= passed) {
                listener.came(
                    now,
                    70_000 + index as u64,
                    5000 + u64::from(packet.time),
                    packet.bytes.clone(),
                );
            }
            sound.extend(listener.listen(now));
        }
        (listener, sound)
    }

    /// How loud a part is.
    fn loudness(sound: &[Moment]) -> f32 {
        (sound.iter().map(|it| it[0] * it[0]).sum::<f32>() / sound.len() as f32).sqrt()
    }

    #[test]
    fn sound_survives_the_way() {
        let packets = tone(50, true);
        assert_eq!(packets.len(), 50);
        assert!(packets.iter().all(|it| it.bytes.len() < 500 && (-16..=-8).contains(&it.level)));
        let (listener, sound) = hear(&packets, |_| Some(30));
        assert_eq!((listener.heard, listener.lost), (50, MOST_MADE_UP.into()));
        // Half as loud as it can be, and only on the left.
        let middle = &sound[10 * LENGTH..40 * LENGTH];
        assert!((loudness(middle) - 0.354).abs() < 0.03, "{}", loudness(middle));
        let right = (middle.iter().map(|it| it[1] * it[1]).sum::<f32>() / middle.len() as f32).sqrt();
        assert!(right < 0.03, "{right}");
        // The tone is the same one.
        let crossings = middle.windows(2).filter(|it| it[0][0] < 0.0 && it[1][0] >= 0.0).count();
        assert!((262..=266).contains(&crossings), "{crossings}");
    }

    #[test]
    fn late_and_mixed_up_packets_are_heard() {
        let packets = tone(100, false);
        let (listener, sound) = hear(&packets, |index| Some([10, 45, 20, 5][index % 4]));
        // A few at the start may be too late, until it is known how late they come.
        assert!(listener.heard >= 97, "{}", listener.heard);
        assert!(sound.len() >= 100 * LENGTH);
        assert!(sound[20 * LENGTH..90 * LENGTH].chunks(LENGTH).all(|part| loudness(part) > 0.15));
    }

    #[test]
    fn lost_packets_leave_no_holes() {
        let packets = tone(100, false);
        let (listener, sound) = hear(&packets, |index| (index % 10 != 5).then_some(10));
        assert_eq!((listener.heard, listener.lost), (90, 10 + u64::from(MOST_MADE_UP)));
        assert!(sound[10 * LENGTH..90 * LENGTH].chunks(LENGTH).all(|part| loudness(part) > 0.1));
    }

    #[test]
    fn silence_ends_when_somebody_speaks_again() {
        let mut packets = tone(100, false);
        // The other side was quiet for a second, and says so with the time alone.
        packets[50..].iter_mut().for_each(|it| it.time += 48_000);
        let start = Instant::now();
        let mut listener = Listener::new(start).unwrap();
        let mut sound = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            let now = start + STEP * index as u32 + if index < 50 { Duration::ZERO } else { STEP * 50 };
            sound.extend(listener.listen(now));
            listener.came(now, index as u64, packet.time.into(), packet.bytes.clone());
        }
        sound.extend(listener.listen(start + STEP * 160));
        assert_eq!(listener.heard, 100);
        assert!(listener.next().is_none());
        // Something new after a break, with other numbers, is heard as well.
        let now = start + STEP * 200;
        listener.came(now, 1 << 20, 1 << 40, packets[0].bytes.clone());
        assert_eq!(listener.listen(now + STEP * 3 / 2).len(), LENGTH);
    }

    #[test]
    fn nonsense_is_silence() {
        let start = Instant::now();
        let mut listener = Listener::new(start).unwrap();
        for number in 0..1000_u64 {
            let bytes = (0..number % 60).map(|it| (it * 37 + number * 101) as u8).collect();
            listener.came(start, number, number * 960, bytes);
            listener.listen(start + STEP * number as u32);
        }
        assert!(listener.waiting.len() <= MAX_WAITING);
    }
}
