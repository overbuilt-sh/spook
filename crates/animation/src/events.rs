//! What pages hear about animations from their styles:
//! <https://drafts.csswg.org/css-animations/#event-dispatch>,
//! <https://drafts.csswg.org/css-transitions/#event-dispatch>

use crate::animation::{Handle, Source};
use crate::timing::Phase;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Run,
    Start,
    Iteration,
    End,
    Cancel,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub animation: Handle,
    pub kind: EventKind,
    /// How long it played, in milliseconds.
    pub elapsed: f64,
    /// When this happened. Those without a time come first.
    pub at: Option<f64>,
}

/// Finds what happened to an animation since the last time.
pub(crate) fn collect(handle: &Handle, now: f64, events: &mut Vec<Event>) {
    let mut animation = handle.borrow_mut();
    let is_transition = match animation.source {
        Source::Script => return,
        Source::Style(_) => false,
        Source::Transition(_) => true,
    };
    let moment = animation.moment(now);
    if let Some(current) = animation.current_time(now) {
        animation.played = current - animation.timing.delay;
    }
    let iteration = moment.iteration.unwrap_or(0.0);
    let (before, last) = std::mem::replace(&mut animation.told, (moment.phase, iteration));
    if (before, last) == (moment.phase, iteration) {
        return;
    }
    let whole = animation.timing.active_duration();
    let first = (-animation.timing.delay).min(whole).max(0.0);
    use EventKind::{Cancel, End, Iteration, Run, Start};
    use Phase::{Active, After, Before, Idle};
    let mut add = |kind, elapsed: f64| {
        let at = match kind {
            Cancel => None,
            // Going back, it starts again where it ended.
            _ if (before, moment.phase) == (After, Before) => animation.time_of(animation.timing.delay),
            _ => animation.time_of(animation.timing.delay + elapsed),
        };
        events.push(Event { animation: handle.clone(), kind, elapsed, at });
    };
    if is_transition && before == Idle && moment.phase != Idle {
        add(Run, first);
    }
    match (before, moment.phase) {
        (Idle | Before, Active) => add(Start, first),
        (Idle | Before, After) => {
            add(Start, first);
            add(End, whole);
        }
        (After, Active) => add(Start, whole),
        (After, Before) => {
            add(Start, whole);
            add(End, first);
        }
        (Active, Before) => add(End, first),
        (Active, After) => add(End, whole),
        (Active, Active) if !is_transition => {
            let turn = if iteration > last { iteration } else { last };
            add(Iteration, (turn - animation.timing.iteration_start) * animation.timing.duration);
        }
        (Before | Active, Idle) => add(Cancel, animation.canceled_at.unwrap_or(animation.played).max(0.0)),
        _ => {}
    }
}
