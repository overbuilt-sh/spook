//! Where the user is, from macOS, which asks them as well the first time.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_core_location::{
    CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate, kCLLocationAccuracyBest,
    kCLLocationAccuracyHundredMeters,
};
use objc2_foundation::{NSArray, NSError, NSObject};
use spook_engine::{NoPlace, Place, Seeker};
use std::cell::{Cell, OnceCell, RefCell};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How old a place may be for those who ask now, in milliseconds. macOS tells
/// what it knew before first.
const FRESH: f64 = 60_000.0;
/// How long macOS may go without any idea before pages hear of it.
const PATIENCE: Duration = Duration::from_secs(10);
/// How often to see whether anybody still wants to know, in seconds.
const CHECK: f64 = 2.0;
/// Who follows the user hears of a new place after this many meters.
const STEP: f64 = 10.0;

struct Finder {
    manager: Retained<CLLocationManager>,
    seekers: RefCell<Vec<(Seeker, Instant)>>,
    is_running: Cell<bool>,
    /// Whether macOS had no idea when it was asked last.
    is_lost: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Finder]
    struct Delegate;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: The methods have the types that the protocol wants.
    #[allow(unsafe_code)]
    unsafe impl CLLocationManagerDelegate for Delegate {
        #[unsafe(method(locationManager:didUpdateLocations:))]
        fn found(&self, _: &CLLocationManager, places: &NSArray<CLLocation>) {
            let Some(place) = places.lastObject() else { return };
            self.ivars().is_lost.set(false);
            self.tell(place_of(&place));
        }

        #[unsafe(method(locationManager:didFailWithError:))]
        fn failed(&self, _: &CLLocationManager, _: &NSError) {
            // It goes on trying, and says separately if it may not.
            self.ivars().is_lost.set(true);
        }

        #[unsafe(method(locationManagerDidChangeAuthorization:))]
        fn decided(&self, _: &CLLocationManager) {
            self.start();
        }
    }

    #[allow(unsafe_code)]
    impl Delegate {
        #[unsafe(method(check))]
        fn check(&self) {
            let finder = self.ivars();
            finder.seekers.borrow_mut().retain(|(seeker, _)| seeker.is_wanted());
            if finder.is_lost.get() {
                self.give_up(NoPlace::Unavailable, |seeker, since| {
                    seeker.after == f64::NEG_INFINITY && since.elapsed() > PATIENCE
                });
            }
            if finder.seekers.borrow().is_empty() {
                self.stop();
            } else {
                self.check_later();
            }
        }
    }
);

#[allow(unsafe_code)]
impl Delegate {
    fn status(&self) -> CLAuthorizationStatus {
        // SAFETY: This has no conditions.
        unsafe { self.ivars().manager.authorizationStatus() }
    }

    fn check_later(&self) {
        let nothing: Option<&AnyObject> = None;
        // SAFETY: This is the declared type of the method, and there is a
        // method `check` that takes nothing.
        let () =
            unsafe { msg_send![self, performSelector: sel!(check), withObject: nothing, afterDelay: CHECK] };
    }

    /// Looks for the user, or asks whether it may.
    fn start(&self) {
        let finder = self.ivars();
        if finder.seekers.borrow().is_empty() {
            return;
        }
        let status = self.status();
        if status == CLAuthorizationStatus::NotDetermined {
            // SAFETY: This has no conditions.
            unsafe { finder.manager.requestWhenInUseAuthorization() };
            return;
        }
        if status == CLAuthorizationStatus::Denied || status == CLAuthorizationStatus::Restricted {
            self.stop();
            return self.give_up(NoPlace::Denied, |_, _| true);
        }
        let is_exact = finder.seekers.borrow().iter().any(|(seeker, _)| seeker.is_exact);
        // SAFETY: These are constants, and the rest has no conditions.
        unsafe {
            let accuracy = if is_exact { kCLLocationAccuracyBest } else { kCLLocationAccuracyHundredMeters };
            finder.manager.setDesiredAccuracy(accuracy);
            finder.manager.setDistanceFilter(STEP);
            finder.manager.startUpdatingLocation();
        }
        if !finder.is_running.replace(true) {
            self.check_later();
        }
    }

    fn stop(&self) {
        // SAFETY: This has no conditions.
        unsafe { self.ivars().manager.stopUpdatingLocation() };
        self.ivars().is_running.set(false);
        self.ivars().is_lost.set(false);
    }

    /// Tells a place to those who do not know it, and who can use it.
    fn tell(&self, place: Place) {
        let now =
            SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |time| time.as_secs_f64() * 1000.0);
        let is_for = |seeker: &Seeker| place.time > seeker.after && now - place.time < FRESH;
        if place.accuracy >= 0.0 {
            let mut seekers = self.ivars().seekers.borrow_mut();
            let told: Vec<_> = seekers.extract_if(.., |(seeker, _)| is_for(seeker)).collect();
            drop(seekers);
            told.into_iter().for_each(|(seeker, _)| seeker.tell(Ok(place)));
        }
    }

    fn give_up(&self, why: NoPlace, is_over: impl Fn(&Seeker, &Instant) -> bool) {
        let mut seekers = self.ivars().seekers.borrow_mut();
        let told: Vec<_> = seekers.extract_if(.., |(seeker, since)| is_over(seeker, since)).collect();
        drop(seekers);
        told.into_iter().for_each(|(seeker, _)| seeker.tell(Err(why)));
    }
}

#[allow(unsafe_code)]
fn place_of(place: &CLLocation) -> Place {
    // SAFETY: These only read what the place consists of.
    unsafe {
        let coordinate = place.coordinate();
        // What is not known is negative.
        let known = |value: f64| Some(value).filter(|value| *value >= 0.0);
        let altitude_accuracy = known(place.verticalAccuracy()).filter(|accuracy| *accuracy > 0.0);
        Place {
            latitude: coordinate.latitude,
            longitude: coordinate.longitude,
            accuracy: place.horizontalAccuracy(),
            altitude: altitude_accuracy.map(|_| place.altitude()),
            altitude_accuracy,
            heading: known(place.course()),
            speed: known(place.speed()),
            time: place.timestamp().timeIntervalSince1970() * 1000.0,
        }
    }
}

thread_local! {
    static DELEGATE: OnceCell<Retained<Delegate>> = const { OnceCell::new() };
}

/// Tells a page where the user is, once that is known.
#[allow(unsafe_code)]
pub fn locate(seeker: Seeker) {
    let Some(main) = MainThreadMarker::new() else { return seeker.tell(Err(NoPlace::Unavailable)) };
    DELEGATE.with(|delegate| {
        let delegate = delegate.get_or_init(|| {
            // SAFETY: This is the main thread, which has a run loop.
            let manager = unsafe { CLLocationManager::new() };
            let finder = Finder {
                manager: manager.clone(),
                seekers: RefCell::default(),
                is_running: Cell::default(),
                is_lost: Cell::default(),
            };
            let delegate = Delegate::alloc(main).set_ivars(finder);
            // SAFETY: This is how objects are made that NSObject is the parent of.
            let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
            // SAFETY: The delegate lives as long as the thread.
            unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            delegate
        });
        let is_new = seeker.after == f64::NEG_INFINITY;
        let finder = delegate.ivars();
        finder.seekers.borrow_mut().push((seeker, Instant::now()));
        if is_new && finder.is_running.get() {
            // SAFETY: These have no conditions.
            let known = unsafe { finder.manager.location() };
            if let Some(place) = known {
                delegate.tell(place_of(&place));
            }
            // Someone who does not move is only found again by a new search.
            // SAFETY: This has no conditions.
            unsafe { finder.manager.stopUpdatingLocation() };
        }
        delegate.start();
    });
}
