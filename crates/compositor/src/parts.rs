//! Which parts of a window changed.

use std::collections::VecDeque;

/// From the left and the top to the right and the bottom, in pixels.
pub type Area = [usize; 4];

/// With more parts than this, it is quicker to take everything.
const MANY: usize = 48;
/// How many frames are remembered. Systems have fewer buffers than that.
const FRAMES: usize = 4;

pub fn cut(a: Area, b: Area) -> Area {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

pub fn is_empty([left, top, right, bottom]: Area) -> bool {
    left >= right || top >= bottom
}

/// Areas that do not overlap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts(Vec<Area>);

impl Parts {
    pub fn whole(area: Area) -> Self {
        Self(if is_empty(area) { Vec::new() } else { vec![area] })
    }

    pub fn iter(&self) -> impl Iterator<Item = Area> {
        self.0.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn is_much(&self) -> bool {
        self.0.len() > MANY
    }

    pub(crate) fn within(&self, area: Area) -> impl Iterator<Item = Area> {
        self.0.iter().map(move |part| cut(*part, area)).filter(|part| !is_empty(*part))
    }

    /// Adds an area. Returns the parts of it that were not there yet.
    pub(crate) fn add(&mut self, area: Area) -> Vec<Area> {
        let mut new = if is_empty(area) { Vec::new() } else { vec![area] };
        for known in &self.0 {
            new = new.into_iter().flat_map(|part| without(part, *known)).collect();
        }
        self.0.extend(&new);
        new
    }
}

/// What is left of an area without another one.
fn without(area: Area, other: Area) -> Vec<Area> {
    let hole = cut(area, other);
    if is_empty(hole) {
        return vec![area];
    }
    let [left, top, right, bottom] = area;
    let around = [
        [left, top, right, hole[1]],
        [left, hole[3], right, bottom],
        [left, hole[1], hole[0], hole[3]],
        [hole[2], hole[1], right, hole[3]],
    ];
    around.into_iter().filter(|part| !is_empty(*part)).collect()
}

/// What the last frames changed, for buffers that still have an older one.
#[derive(Debug, Default)]
pub struct Past {
    size: (u32, u32),
    /// The newest comes first.
    frames: VecDeque<Parts>,
}

impl Past {
    /// Notes what a new frame changed.
    pub fn note(&mut self, size: (u32, u32), changed: Parts) {
        if size != self.size {
            // Buffers of another size have nothing that is of use.
            (self.size, self.frames) = (size, VecDeque::new());
        }
        self.frames.push_front(changed);
        self.frames.truncate(FRAMES);
    }

    /// What a buffer lacks that has the frame from this many frames ago, where 1
    /// is the one before the newest. That is everything for 0, and if it is not
    /// known.
    pub fn since(&self, age: usize) -> Parts {
        let whole = Parts::whole([0, 0, self.size.0 as usize, self.size.1 as usize]);
        // The first frame of a size is whole, so nothing older counts.
        if age == 0 || age >= self.frames.len() {
            return whole;
        }
        let mut all = Parts::default();
        for part in self.frames.iter().take(age).flat_map(Parts::iter) {
            all.add(part);
            if all.is_much() {
                return whole;
            }
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_never_overlap() {
        let mut parts = Parts::default();
        assert_eq!(parts.add([2, 2, 6, 6]), [[2, 2, 6, 6]]);
        assert!(parts.add([3, 3, 5, 5]).is_empty());
        parts.add([0, 4, 9, 5]);
        parts.add([5, 0, 7, 9]);
        parts.add([8, 8, 8, 9]);
        let mut count = [[0; 10]; 10];
        for [left, top, right, bottom] in parts.iter() {
            (top..bottom).for_each(|y| (left..right).for_each(|x| count[y][x] += 1));
        }
        for (y, row) in count.iter().enumerate() {
            for (x, count) in row.iter().enumerate() {
                let is_in = |[left, top, right, bottom]: Area| {
                    (left..right).contains(&x) && (top..bottom).contains(&y)
                };
                let expected = [[2, 2, 6, 6], [0, 4, 9, 5], [5, 0, 7, 9]].into_iter().any(is_in);
                assert_eq!(*count, i32::from(expected), "at {x}, {y}");
            }
        }
    }

    #[test]
    fn older_buffers_get_what_they_lack() {
        let mut past = Past::default();
        let whole = Parts::whole([0, 0, 9, 9]);
        past.note((9, 9), whole.clone());
        // Whatever a buffer says about its age, nothing is known of before.
        assert_eq!([0, 1, 2].map(|age| past.since(age)), [whole.clone(), whole.clone(), whole.clone()]);
        past.note((9, 9), Parts::whole([1, 1, 2, 2]));
        past.note((9, 9), Parts::whole([4, 4, 5, 5]));
        assert_eq!(past.since(1), Parts::whole([4, 4, 5, 5]));
        assert_eq!(past.since(2).iter().collect::<Vec<_>>(), [[4, 4, 5, 5], [1, 1, 2, 2]]);
        assert_eq!([0, 3, 9].map(|age| past.since(age)), [whole.clone(), whole.clone(), whole]);
        past.note((9, 8), Parts::whole([0, 0, 9, 8]));
        assert_eq!(past.since(1), Parts::whole([0, 0, 9, 8]));
    }
}
