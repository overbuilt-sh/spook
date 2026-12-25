//! The frames of a track that are there, as Media Source Extensions keep them:
//! <https://w3c.github.io/media-source/#track-buffers>

use crate::{Coded, Nanos, SECOND};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

/// From when until when.
pub type Range = [Nanos; 2];

/// Frames are not further apart than this if something is just rounded.
const ROUNDING: Nanos = SECOND / 100;
/// About what a frame takes besides its data.
const OVERHEAD: usize = 200;

#[derive(Default)]
pub struct Buffer {
    /// By when they are decoded.
    frames: BTreeMap<Nanos, Coded>,
    /// The time and the order of each.
    times: BTreeSet<(Nanos, Nanos)>,
    ranges: Vec<Range>,
    /// Whether the ranges have to be found again, see [`Self::settle`].
    is_unsettled: bool,
    bytes: usize,
    /// The longest frame.
    longest: Nanos,
    group: Option<Group>,
    /// Whether frames are thrown away until decoding can start.
    needs_key: bool,
    /// Counts groups.
    runs: u64,
}

/// Frames that came one after the other.
struct Group {
    order: Nanos,
    duration: Nanos,
    /// Where the last of them ends.
    end: Nanos,
}

impl Buffer {
    pub fn ranges(&self) -> &[Range] {
        debug_assert!(!self.is_unsettled);
        &self.ranges
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// How far apart frames can be and still follow each other.
    fn gap(&self) -> Nanos {
        self.longest.max(ROUNDING)
    }

    /// The range with this time in it, or one that starts right after.
    pub fn range_at(&self, time: Nanos) -> Option<Range> {
        debug_assert!(!self.is_unsettled);
        let next = self.ranges.partition_point(|[_, end]| *end <= time);
        // Files often start a little later than at zero.
        self.ranges.get(next).copied().filter(|[start, _]| *start <= time.saturating_add(self.gap()))
    }

    /// What comes next is not related to what came before.
    pub fn start_group(&mut self) {
        self.group = None;
        self.needs_key = true;
        self.runs += 1;
    }

    /// Decoding starts anew with what comes next, which still follows what came
    /// before.
    pub fn need_key(&mut self) {
        self.needs_key = true;
        self.runs += 1;
    }

    /// Whether a frame does not follow the last one:
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing>
    pub fn is_apart(&self, order: Nanos) -> bool {
        self.group.as_ref().is_some_and(|group| {
            order < group.order || order - group.order > (2 * group.duration).max(SECOND / 5)
        })
    }

    /// Adds a frame, in place of those at the same time:
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing>
    ///
    /// Call [`Self::settle`] after the last of them.
    pub fn add(&mut self, mut frame: Coded) {
        if self.is_apart(frame.order) {
            self.start_group();
        }
        if self.needs_key && !frame.is_key {
            return;
        }
        self.needs_key = false;
        let end = frame.time.saturating_add(frame.duration);
        let from = match &self.group {
            Some(group) if group.end > frame.time => None,
            Some(group) => Some(group.end),
            None => Some(frame.time),
        };
        if let Some(from) = from
            .filter(|_| self.is_unsettled || self.ranges.last().is_some_and(|[_, last]| *last > frame.time))
        {
            self.take_out(from, end);
        }
        if let Some(group) = &self.group {
            // Frames that are not shown can have the time of the next one.
            frame.order = frame.order.max(group.order + 1);
        }
        let last = self.group.as_ref().map_or(end, |group| group.end);
        self.group = Some(Group { order: frame.order, duration: frame.duration, end: last.max(end) });
        self.longest = self.longest.max(frame.duration.min(SECOND));
        frame.run = self.runs;
        if !self.is_unsettled {
            self.widen([frame.time, end]);
        }
        self.take(frame.order);
        self.bytes += frame.data.len() + OVERHEAD;
        self.times.insert((frame.time, frame.order));
        self.frames.insert(frame.order, frame);
    }

    /// Adds a frame of a file, of which parts can come more than once. What is
    /// there already stays as it is.
    pub fn add_part(&mut self, mut frame: Coded) {
        if self.needs_key && !frame.is_key {
            return;
        }
        self.needs_key = false;
        if let Some(group) = &self.group {
            frame.order = frame.order.max(group.order + 1);
        }
        let end = frame.time.saturating_add(frame.duration);
        let last = self.group.as_ref().map_or(end, |group| group.end.max(end));
        self.group = Some(Group { order: frame.order, duration: frame.duration, end: last });
        self.longest = self.longest.max(frame.duration.min(SECOND));
        if self.frames.contains_key(&frame.order) {
            return;
        }
        if !self.is_unsettled {
            self.widen([frame.time, end]);
        }
        self.bytes += frame.data.len() + OVERHEAD;
        self.times.insert((frame.time, frame.order));
        self.frames.insert(frame.order, frame);
    }

    /// Until when the frames go that came last. `None` if none came since it
    /// went elsewhere.
    pub fn came_until(&self) -> Option<Nanos> {
        self.group.as_ref().map(|group| group.end)
    }

    /// Whether what comes next goes on where a range ends.
    pub fn grows_at(&self, end: Nanos) -> bool {
        self.came_until().is_some_and(|until| until.saturating_add(ROUNDING) >= end)
    }

    /// Throws away what is not needed to go on from some time. What came last stays
    /// up to its key, as what comes next may need it.
    pub fn forget_before(&mut self, time: Nanos) {
        let came = self.group.as_ref().filter(|group| group.end <= time).map(|group| group.order);
        let key = match came {
            Some(last) => self.frames.range(..=last).rev().find(|(_, frame)| frame.is_key).map(|(at, _)| *at),
            None => self.key_before(time).map(|key| key.order),
        };
        let Some(key) = key else { return self.remove(Nanos::MIN, time) };
        let gone: Vec<Nanos> = self.frames.range(..key).map(|(order, _)| *order).collect();
        self.is_unsettled |= !gone.is_empty();
        gone.into_iter().for_each(|order| self.take(order));
        self.settle();
    }

    /// Throws away what comes last, until about so many bytes are left. A
    /// second after `time` stays.
    pub fn cut(&mut self, bytes: usize, time: Nanos) {
        let mut sum = 0;
        let from = self.frames.values().find(|frame| {
            sum += frame.data.len() + OVERHEAD;
            sum > bytes && frame.is_key && frame.time > time.saturating_add(SECOND)
        });
        if let Some(from) = from.map(|frame| frame.time) {
            self.remove(from, Nanos::MAX);
        }
    }

    fn take(&mut self, order: Nanos) {
        if let Some(frame) = self.frames.remove(&order) {
            self.bytes -= frame.data.len() + OVERHEAD;
            self.times.remove(&(frame.time, order));
        }
    }

    /// Finds the ranges again if frames were taken out. That looks at all of
    /// them, so it is not done for each.
    pub fn settle(&mut self) {
        if !std::mem::take(&mut self.is_unsettled) {
            return;
        }
        self.ranges.clear();
        let mut times: Vec<_> = self.frames.values().map(|frame| [frame.time, frame.duration]).collect();
        times.sort_unstable();
        times.into_iter().for_each(|[time, duration]| self.widen([time, time.saturating_add(duration)]));
    }

    fn widen(&mut self, [start, end]: Range) {
        let gap = self.gap();
        let first = self.ranges.partition_point(|range| range[1].saturating_add(gap) < start);
        let after = self.ranges.partition_point(|range| range[0] <= end.saturating_add(gap));
        if first < after {
            let whole = [self.ranges[first][0].min(start), self.ranges[after - 1][1].max(end)];
            self.ranges.splice(first..after, [whole]);
        } else {
            self.ranges.insert(first, [start, end]);
        }
    }

    /// Takes frames out, and those that cannot be decoded without them:
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-removal>
    pub fn remove(&mut self, from: Nanos, until: Nanos) {
        self.take_out(from, until);
        self.settle();
    }

    fn take_out(&mut self, from: Nanos, until: Nanos) {
        if from >= until {
            return;
        }
        let due = self.times.range((from, Nanos::MIN)..(until, Nanos::MIN));
        let mut gone: Vec<Nanos> = due.map(|(_, order)| *order).collect();
        let Some(last) = gone.iter().max().copied() else { return };
        let after = self.frames.range((Excluded(last), Unbounded));
        gone.extend(after.take_while(|(_, frame)| !frame.is_key).map(|(order, _)| *order));
        if self.group.as_ref().is_some_and(|group| gone.contains(&group.order)) {
            // What comes next cannot be decoded without it.
            self.start_group();
        }
        gone.into_iter().for_each(|order| self.take(order));
        self.is_unsettled = true;
    }

    /// The frame to start decoding with, to be right at some time.
    pub fn key_before(&self, time: Nanos) -> Option<&Coded> {
        let range = self.range_at(time)?;
        // Some are decoded long before they are shown.
        let mut before = self.frames.range(..=time).rev().map(|(_, frame)| frame);
        let key = before.find(|frame| frame.is_key && frame.time <= time);
        key.filter(|key| key.time >= range[0])
            .or_else(|| self.frames.range(range[0]..).next().map(|(_, f)| f))
    }

    /// The frame to decode after another one, unless something is missing in
    /// between.
    pub fn after(&self, order: Nanos, time: Nanos) -> Option<&Coded> {
        let (_, frame) = self.frames.range((Excluded(order), Unbounded)).next()?;
        let range = self.range_at(time);
        (range.is_some_and(|[start, end]| (start..=end).contains(&frame.time))).then_some(frame)
    }

    /// The earliest time that one of the next frames after another one has. They are
    /// not decoded in the order of time, but none waits for more than 16 others.
    pub fn earliest_after(&self, order: Nanos) -> Option<Nanos> {
        let next = self.frames.range((Excluded(order), Unbounded)).take(16);
        next.map(|(_, frame)| frame.time).min()
    }

    /// The last frame between two others that decoding can start with.
    pub fn last_key(&self, after: Nanos, until: Nanos) -> Option<&Coded> {
        if after >= until {
            return None;
        }
        let between = self.frames.range((Excluded(after), std::ops::Bound::Included(until)));
        between.rev().map(|(_, frame)| frame).find(|frame| frame.is_key && frame.time <= until)
    }

    /// When the last frame begins.
    pub fn last(&self) -> Nanos {
        let near = self.frames.values().rev().take(20);
        near.map(|frame| frame.time).max().unwrap_or(0)
    }

    /// Throws away what was played, or else what is played last, until no more
    /// than so many bytes are left. What is around `time` stays:
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-eviction>
    pub fn shrink(&mut self, bytes: usize, time: Nanos) {
        if self.bytes <= bytes {
            return;
        }
        let key = self.key_before(time).map_or(time, |key| key.time);
        // A little stays, as users go back by some seconds.
        for back in [10, 0] {
            if self.bytes > bytes {
                self.remove(Nanos::MIN, key.min(time - back * SECOND));
            }
        }
        while self.bytes > bytes
            && let Some([start, end]) = self.ranges.last().copied()
            && start > time + SECOND
        {
            self.remove(start, end);
        }
    }

    /// When the last frame ends.
    pub fn end(&self) -> Nanos {
        self.ranges.last().map_or(0, |[_, end]| *end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Nanos = SECOND / 1000;

    fn frame(time: i64, is_key: bool, name: u8) -> Coded {
        let time = time * MS;
        Coded {
            track: Default::default(),
            time,
            order: time,
            duration: 40 * MS,
            is_key,
            discard: 0,
            run: 0,
            data: [name].into(),
        }
    }

    fn names(buffer: &Buffer) -> String {
        buffer.frames.values().map(|frame| char::from(frame.data[0])).collect()
    }

    fn filled(times: impl IntoIterator<Item = i64>, name: u8) -> Buffer {
        let mut buffer = Buffer::default();
        times.into_iter().for_each(|at| buffer.add(frame(at, at % 160 == 0, name)));
        buffer.settle();
        buffer
    }

    #[test]
    fn frames_that_follow_each_other_are_one_range() {
        // Rounded to thirds of what they should be.
        let buffer = filled([0, 40, 81, 120, 159], b'a');
        assert_eq!(buffer.ranges(), [[0, 199 * MS]]);
        assert_eq!(buffer.bytes(), 5 * (1 + OVERHEAD));
        let buffer = filled([0, 40, 80, 800, 840, 880], b'a');
        assert_eq!(buffer.ranges(), [[0, 120 * MS], [800 * MS, 920 * MS]]);
        assert_eq!(buffer.range_at(300 * MS), None);
        assert_eq!(buffer.key_before(850 * MS).unwrap().time, 800 * MS);
        assert_eq!(buffer.after(40 * MS, 40 * MS).unwrap().time, 80 * MS);
        assert_eq!(buffer.after(80 * MS, 80 * MS), None);
    }

    #[test]
    fn new_frames_replace_old_ones_and_what_needs_them() {
        let mut buffer = filled((0..480).step_by(40), b'a');
        buffer.start_group();
        // This cannot be decoded.
        buffer.add(frame(120, false, b'x'));
        for time in [160, 200] {
            buffer.add(frame(time, time == 160, b'b'));
        }
        buffer.settle();
        assert_eq!(names(&buffer), "aaaabbaaaa");
        assert_eq!(buffer.ranges(), [[0, 240 * MS], [320 * MS, 480 * MS]]);
        assert_eq!(buffer.bytes(), 10 * (1 + OVERHEAD));
        buffer.remove(0, 100 * MS);
        assert_eq!(names(&buffer), "bbaaaa");
    }

    #[test]
    fn what_was_played_goes_first() {
        const EACH: usize = 1 + OVERHEAD;
        let mut buffer = filled((0..32_000).step_by(40), b'a');
        assert_eq!((buffer.bytes(), buffer.last()), (800 * EACH, 31_960 * MS));
        buffer.shrink(600 * EACH, 20_000 * MS);
        assert_eq!(buffer.ranges(), [[10_080 * MS, 32_000 * MS]]);
        buffer.shrink(400 * EACH, 20_000 * MS);
        assert_eq!(buffer.ranges(), [[20_000 * MS, 32_000 * MS]]);
        // Only what is elsewhere can go then.
        buffer.shrink(100 * EACH, 20_000 * MS);
        assert_eq!(buffer.bytes(), 300 * EACH);
        buffer.shrink(100 * EACH, 0);
        assert_eq!(buffer.bytes(), 0);
    }

    /// Some films have their frames decoded long before they are shown.
    #[test]
    fn what_comes_next_can_follow_what_was_played() {
        let mut buffer = Buffer::default();
        buffer.add_part(frame(0, true, 0));
        for part in 1..20 {
            buffer.add_part(frame(part * 40, part == 10, 0));
        }
        buffer.settle();
        // It played all that is there, and waits for more.
        buffer.forget_before(800 * MS);
        assert_eq!(buffer.ranges(), [[400 * MS, 800 * MS]]);
        buffer.add_part(frame(800, false, 0));
        buffer.settle();
        assert_eq!(buffer.ranges(), [[400 * MS, 840 * MS]]);
    }

    #[test]
    fn nobody_skips_to_what_is_still_to_come() {
        let mut buffer = Buffer::default();
        for (name, order, time) in [(b'a', 0, 80), (b'b', 40, 160), (b'c', 80, 120), (b'd', 120, 200)] {
            let is_key = matches!(name, b'a' | b'd');
            buffer.add(Coded { order: order * MS, ..frame(time, is_key, name) });
        }
        assert!(buffer.last_key(40 * MS, 160 * MS).is_none());
        assert_eq!(buffer.last_key(40 * MS, 200 * MS).unwrap().time, 200 * MS);
        assert_eq!(buffer.earliest_after(0), Some(120 * MS));
    }

    #[test]
    fn frames_that_are_not_shown_stay() {
        let mut buffer = Buffer::default();
        buffer.add(frame(0, true, b'a'));
        for name in *b"bc" {
            buffer.add(frame(40, false, name));
        }
        assert_eq!(names(&buffer), "abc");
    }

    #[test]
    fn frames_in_any_order_take_little_time() {
        let mut buffer = Buffer::default();
        let start = std::time::Instant::now();
        for index in 0..40_000 {
            // Each comes before the last one, and all are close to each other.
            let time = SECOND - index * 20_000;
            buffer.add(Coded { time, order: time, duration: 20_000, ..frame(0, true, b'a') });
        }
        buffer.settle();
        assert_eq!(buffer.ranges(), [[SECOND - 39_999 * 20_000, SECOND + 20_000]]);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }
}
