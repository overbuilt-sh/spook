//! Animations as time goes on, without a page.

use spook_animation::{
    Animations, Clock, Content, EventKind, Line, LineKind, LineSource, Phase, Place, PlayState, Timing, Watch,
};
use spook_css::easing::Easing;
use spook_css::motion::{Composite, Fill};
use spook_css::timeline::Axis;

fn playing(animations: &mut Animations, duration: f64) -> spook_animation::Handle {
    let timing = Timing { duration, ..Timing::default() };
    let nothing = Content::Keyframes {
        frames: [].into(),
        easing: Easing::Linear,
        composite: Composite::Replace,
        accumulates: false,
    };
    let handle = animations.create(None, timing, nothing);
    animations.change(&handle, |animation, now| animation.play(true, now)).expect("it plays");
    handle
}

#[test]
fn animations_start_pause_and_end() {
    let mut animations = Animations::default();
    animations.advance(100.0);
    let handle = playing(&mut animations, 50.0);
    assert!(handle.borrow().is_pending());
    animations.advance(110.0);
    assert!(!handle.borrow().is_pending());
    let start = handle.borrow().start_time().expect("it has started");
    assert_eq!(handle.borrow().current_time(start + 20.0), Some(20.0));

    animations.change(&handle, |animation, now| animation.pause(now)).expect("it stops");
    animations.advance(120.0);
    let held = handle.borrow().current_time(120.0);
    animations.advance(500.0);
    assert_eq!(handle.borrow().current_time(500.0), held);
    assert_eq!(handle.borrow().play_state(500.0), PlayState::Paused);

    animations.change(&handle, |animation, now| animation.play(true, now)).expect("it goes on");
    animations.advance(510.0);
    animations.advance(1000.0);
    assert_eq!(handle.borrow().play_state(1000.0), PlayState::Finished);
    assert_eq!(handle.borrow().current_time(1000.0), Some(50.0));
}

#[test]
fn only_what_goes_on_needs_frames() {
    let mut animations = Animations::default();
    assert!(animations.is_empty() && animations.next_change(true, &|_| Watch::Closely).is_none());
    playing(&mut animations, 50.0);
    assert!(animations.next_change(true, &|_| Watch::Closely).is_some());
    for time in [10.0, 20.0, 100.0, 200.0] {
        animations.advance(time);
        animations.take_news();
    }
    assert!(animations.next_change(true, &|_| Watch::Closely).is_none());
}

#[test]
fn only_scrolling_moves_what_follows_it() {
    let mut animations = Animations::default();
    let handle = playing(&mut animations, 50.0);
    let line = Line::new(LineKind::Scroll(LineSource::Root, Axis::Block), false);
    animations.change(&handle, |animation, now| animation.set_timeline(Clock::Line(line.clone()), now));
    let mut time = 0.0;
    let mut step = |at: Option<f64>| {
        line.set_place(at.map(|at| Place { at, limits: [0.0, 200.0], subject: None }), false);
        time += 10.0;
        animations.advance(time);
        animations.take_news();
        assert!(animations.next_change(true, &|_| Watch::Closely).is_none(), "{at:?}");
        let animation = handle.borrow();
        (animation.current_time(time), animation.play_state(time), animation.is_pending())
    };
    // It waits for something to scroll.
    assert_eq!(step(None), (None, PlayState::Running, true));
    assert_eq!(step(Some(100.0)), (Some(50.0), PlayState::Running, false));
    assert_eq!(step(Some(200.0)), (Some(100.0), PlayState::Finished, false));
    assert_eq!(step(Some(40.0)), (Some(20.0), PlayState::Running, false));
    assert_eq!(step(None).0, None);
}

#[test]
fn no_number_is_too_large() {
    let numbers = [0.0, -1.0, 1e-300, 1e300, f64::MAX, -f64::MAX];
    for duration in [0.0, 1e-300, 1e300, f64::INFINITY] {
        for (iterations, delay) in [0.0, 1e300, f64::INFINITY].into_iter().zip(numbers) {
            for fill in [Fill::None, Fill::Both] {
                let timing = Timing { duration, iterations, delay, fill, ..Timing::default() };
                for number in numbers {
                    let progress = timing.at(Some(number), false).progress;
                    assert!(
                        progress.is_none_or(|progress| (0.0..=1.0).contains(&progress)),
                        "{timing:?} {number}"
                    );
                }
            }
        }
    }
}

#[test]
fn events_need_an_owner() {
    let mut animations = Animations::default();
    let handle = playing(&mut animations, 50.0);
    let events: Vec<EventKind> =
        [10.0, 100.0].iter().flat_map(|t| animations.advance(*t)).map(|e| e.kind).collect();
    assert!(events.is_empty(), "those of scripts have no events for elements: {events:?}");
    assert_eq!(handle.borrow().moment(100.0).phase, Phase::After);
}

#[test]
fn hidden_animations_need_few_frames() {
    let mut animations = Animations::default();
    playing(&mut animations, 1000.0);
    // It starts at once either way.
    assert_eq!(animations.next_change(true, &|_| Watch::Rarely), Some(0.0));
    animations.advance(10.0);
    animations.take_news();
    assert_eq!(animations.next_change(true, &|_| Watch::Closely), Some(10.0));
    assert_eq!(animations.next_change(true, &|_| Watch::Rarely), Some(210.0));
    // But it ends in time.
    animations.advance(900.0);
    let end = animations.next_change(true, &|_| Watch::Rarely).expect("it ends");
    assert!(end > 900.0 && end <= 1010.0, "{end}");
}
