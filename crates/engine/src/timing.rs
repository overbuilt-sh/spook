//! Where the time of a frame goes, for tools that look for slow ones.

use std::cell::RefCell;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Script,
    Style,
    Layout,
    /// Making the display list.
    Paint,
    /// Making pixels from it.
    Draw,
}

/// What was done since the last call of [`take`], in the order of [`Stage`].
/// Work that scripts wait for, such as layout, does not count as theirs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub spent: [Duration; 5],
    pub count: [u32; 5],
}

#[derive(Default)]
struct Clock {
    total: Timings,
    /// For each stage that goes on, the time spent in others inside of it.
    inside: Vec<Duration>,
}

thread_local! {
    static CLOCK: RefCell<Clock> = RefCell::default();
}

/// Runs a part of the work and adds its time to a stage.
pub(crate) fn measure<T>(stage: Stage, work: impl FnOnce() -> T) -> T {
    CLOCK.with_borrow_mut(|clock| clock.inside.push(Duration::ZERO));
    let start = Instant::now();
    let result = work();
    let elapsed = start.elapsed();
    CLOCK.with_borrow_mut(|clock| {
        let inside = clock.inside.pop().unwrap_or_default();
        clock.total.spent[stage as usize] += elapsed.saturating_sub(inside);
        clock.total.count[stage as usize] += 1;
        if let Some(around) = clock.inside.last_mut() {
            *around += elapsed;
        }
    });
    result
}

/// What pages on this thread did since this was last called.
pub fn take() -> Timings {
    CLOCK.with_borrow_mut(|clock| std::mem::take(&mut clock.total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inner_stages_do_not_count_twice() {
        let pause = Duration::from_millis(5);
        take();
        let start = Instant::now();
        measure(Stage::Script, || measure(Stage::Layout, || std::thread::sleep(pause)));
        let elapsed = start.elapsed();
        let Timings { spent, count } = take();
        assert_eq!(count, [1, 0, 1, 0, 0]);
        assert!(spent[2] >= pause && spent.iter().sum::<Duration>() <= elapsed);
        assert_eq!(take().count, [0; 5]);
    }
}
