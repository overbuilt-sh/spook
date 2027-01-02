//! Sharing what is on the screen of macOS, through its own picker. Nothing links to
//! ScreenCaptureKit, as Spook starts on systems that do not have it yet: it is loaded
//! before the first use, and its classes are called by name.

use block2::{Block, RcBlock};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, extern_protocol, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
use objc2_foundation::{NSBundle, NSError, NSObject, NSRect, ns_string};
use spook_engine::media::{Feeder, Live, LiveSource, Picture, Shared, Sharing, Unshared, picture_in};
use std::ffi::CStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// The largest pictures, across and down.
const MOST: [f64; 2] = [2560.0, 1600.0];
/// How many come in a second at most.
const RATE: i32 = 30;
/// When the last one comes again if nothing changes. Calls get sharper over time, and
/// somebody who joins later needs one as well.
const REPEAT: Duration = Duration::from_millis(250);
/// How long the system may take to start.
const START: Duration = Duration::from_secs(30);

// What the headers of ScreenCaptureKit call `SCContentSharingPickerMode`,
// `SCShareableContentStyle`, `SCStreamOutputType` and `SCStreamErrorCode`.
const SINGLE_WINDOW: usize = 1;
const SINGLE_DISPLAY: usize = 1 << 4;
const STYLE_WINDOW: isize = 1;
const TYPE_SCREEN: isize = 0;
const USER_DECLINED: isize = -3801;

/// Who waits for the user to choose. The system has one picker for all.
static WAITS: Mutex<Option<Sharing>> = Mutex::new(None);
/// How many are shared. The system shows its menu for that as long as the picker is on.
static RUNNING: AtomicUsize = AtomicUsize::new(0);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

extern_protocol!(
    /// # Safety
    ///
    /// Its methods have to have the types that the system calls them with.
    #[name = "SCContentSharingPickerObserver"]
    #[allow(unsafe_code)]
    unsafe trait PickerObserver: NSObjectProtocol {}
);

extern_protocol!(
    /// # Safety
    ///
    /// Its methods have to have the types that the system calls them with.
    #[name = "SCStreamOutput"]
    #[allow(unsafe_code)]
    unsafe trait StreamOutput: NSObjectProtocol {}
);

extern_protocol!(
    /// # Safety
    ///
    /// Its methods have to have the types that the system calls them with.
    #[name = "SCStreamDelegate"]
    #[allow(unsafe_code)]
    unsafe trait StreamDelegate: NSObjectProtocol {}
);

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    struct Watcher;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Watcher {}

    // SAFETY: These are its methods, with the types that it wants.
    #[allow(unsafe_code)]
    unsafe impl PickerObserver for Watcher {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn cancelled(&self, _: &AnyObject, _: Option<&AnyObject>) {
            answer(Unshared::Refused);
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn chosen(&self, _: &AnyObject, filter: &AnyObject, stream: Option<&AnyObject>) {
            // What is shared already does not change, and nobody shares without a page.
            let waits = if stream.is_none() { lock(&WAITS).take() } else { None };
            let Some(sharing) = waits else { return };
            // SAFETY: It is an object, and stays one for as long as this is there.
            let filter = unsafe { Retained::retain(std::ptr::from_ref(filter).cast_mut()) };
            let Some(filter) = filter.map(Filter) else { return };
            // Without a thread the source is dropped, and the page hears nothing.
            _ = std::thread::Builder::new().name("screen".into()).spawn(move || run(filter, sharing));
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn failed(&self, error: &NSError) {
            answer(reason(error));
        }
    }
);

struct Taking {
    feeder: Feeder,
    last: Mutex<Option<(Arc<Picture>, Instant)>>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Taking]
    struct Taker;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Taker {}

    // SAFETY: This is its method, with the types that it wants.
    #[allow(unsafe_code)]
    unsafe impl StreamOutput for Taker {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn take(&self, _: &AnyObject, sample: &CMSampleBuffer, kind: isize) {
            // There is none in it if nothing changed.
            let Some(picture) = (kind == TYPE_SCREEN).then(|| picture_in(sample)).flatten() else { return };
            let picture = Arc::new(picture);
            *lock(&self.ivars().last) = Some((picture.clone(), Instant::now()));
            self.ivars().feeder.give(&Live::Picture(picture));
        }
    }

    // SAFETY: This is one of its methods, with the types that it wants.
    #[allow(unsafe_code)]
    unsafe impl StreamDelegate for Taker {
        /// Also if the user ends it in the menu of the system.
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &AnyObject, _: &NSError) {
            self.ivars().feeder.give(&Live::End);
        }
    }
);

impl Taker {
    fn repeat(&self) {
        let last = lock(&self.ivars().last).clone();
        if let Some((picture, came)) = last
            && came.elapsed() >= REPEAT
        {
            self.ivars().feeder.give(&Live::Picture(picture));
        }
    }
}

/// Tells whoever waits that there is nothing for it.
fn answer(why: Unshared) {
    let waits = lock(&WAITS).take();
    if let Some(sharing) = waits {
        (sharing.answer)(Err(why));
    }
    rest();
}

fn reason(error: &NSError) -> Unshared {
    match error.code() {
        USER_DECLINED => Unshared::Refused,
        _ => Unshared::Failed(error.localizedDescription().to_string()),
    }
}

/// A class of ScreenCaptureKit, or `None` if this system does not have it.
#[allow(unsafe_code)]
fn class(name: &CStr) -> Option<&'static AnyClass> {
    static IS_LOADED: OnceLock<bool> = OnceLock::new();
    let is_loaded = *IS_LOADED.get_or_init(|| {
        let path = ns_string!("/System/Library/Frameworks/ScreenCaptureKit.framework");
        // SAFETY: This is a part of the system, and nothing of ours takes its names.
        NSBundle::bundleWithPath(path).is_some_and(|bundle| unsafe { bundle.load() })
    });
    if is_loaded { AnyClass::get(name) } else { None }
}

/// The picker, which macOS has since version 14.
#[allow(unsafe_code)]
fn picker() -> Option<Retained<AnyObject>> {
    let class = class(c"SCContentSharingPicker")?;
    // SAFETY: The class has this property, and it is never nil.
    Some(unsafe { msg_send![class, sharedPicker] })
}

/// Has the user choose a screen or window for a page.
pub fn share(sharing: Sharing) {
    if !super::notices::is_application() || class(c"SCContentSharingPicker").is_none() {
        return (sharing.answer)(Err(Unshared::Impossible));
    }
    // Who asked before gets nothing, as there is only one picker.
    let before = lock(&WAITS).replace(sharing);
    if let Some(before) = before {
        (before.answer)(Err(Unshared::Refused));
    }
    DispatchQueue::main().exec_async(|| {
        if present().is_none() {
            answer(Unshared::Impossible);
        }
    });
}

#[allow(unsafe_code)]
fn present() -> Option<()> {
    static ONCE: Once = Once::new();
    let (picker, configuration) = (picker()?, class(c"SCContentSharingPickerConfiguration")?);
    // SAFETY: All of these are there if the class is, and have these types. This is the
    // main thread, and the picker needs the observer until the end.
    unsafe {
        ONCE.call_once(|| {
            let watcher: Retained<Watcher> = msg_send![super(Watcher::alloc().set_ivars(())), init];
            let () = msg_send![&*picker, addObserver: &*watcher];
            std::mem::forget(watcher);
        });
        let configuration: Retained<AnyObject> = msg_send![configuration, new];
        let () = msg_send![&*configuration, setAllowedPickerModes: SINGLE_WINDOW | SINGLE_DISPLAY];
        let () = msg_send![&*configuration, setAllowsChangingSelectedContent: false];
        let () = msg_send![&*picker, setDefaultConfiguration: &*configuration];
        let () = msg_send![&*picker, setActive: true];
        let () = msg_send![&*picker, present];
    }
    Some(())
}

/// Turns the picker off if nobody needs it.
#[allow(unsafe_code)]
fn rest() {
    DispatchQueue::main().exec_async(|| {
        if RUNNING.load(Ordering::Relaxed) == 0
            && lock(&WAITS).is_none()
            && let Some(picker) = picker()
        {
            // SAFETY: It has this property.
            unsafe { msg_send![&*picker, setActive: false] }
        }
    });
}

/// What the user chose.
struct Filter(Retained<AnyObject>);

// SAFETY: Nothing changes it once the picker made it, and any thread may count who
// has an object.
#[allow(unsafe_code)]
unsafe impl Send for Filter {}

impl Filter {
    #[allow(unsafe_code)]
    fn shared(&self) -> Shared {
        // SAFETY: It has these since macOS 14, as the picker does.
        let (area, scale, style): (NSRect, f32, isize) = unsafe {
            (
                msg_send![&*self.0, contentRect],
                msg_send![&*self.0, pointPixelScale],
                msg_send![&*self.0, style],
            )
        };
        let size = fit([area.size.width, area.size.height].map(|side| side * f64::from(scale)));
        Shared { is_window: style == STYLE_WINDOW, size }
    }
}

/// The size of the pictures of something.
fn fit(size: [f64; 2]) -> [u32; 2] {
    let [width, height] = size.map(|side| side.max(2.0));
    let by = (MOST[0] / width).min(MOST[1] / height).min(1.0);
    // Colors have half the size.
    [width, height].map(|side| ((side * by / 2.0).round() as u32 * 2).max(2))
}

/// Shares it for as long as somebody has the source.
fn run(filter: Filter, sharing: Sharing) {
    let Sharing { source, answer } = sharing;
    RUNNING.fetch_add(1, Ordering::Relaxed);
    let shared = filter.shared();
    // The page may be gone by the time the user chose.
    let stream = if Arc::strong_count(&source) < 2 {
        Err(Unshared::Refused)
    } else {
        Stream::start(&filter, shared.size, &source)
    };
    match stream {
        Ok(stream) => {
            let (stop, stopped) = channel::<()>();
            source.keep(stop);
            answer(Ok(shared));
            drop(source);
            // This ends at once when the other side is dropped with the source.
            while stopped.recv_timeout(REPEAT) == Err(RecvTimeoutError::Timeout) {
                stream.taker.repeat();
            }
        }
        Err(why) => answer(Err(why)),
    }
    RUNNING.fetch_sub(1, Ordering::Relaxed);
    rest();
}

/// Something that is shared until this is dropped.
struct Stream {
    stream: Retained<AnyObject>,
    taker: Retained<Taker>,
}

impl Stream {
    #[allow(unsafe_code)]
    fn start(filter: &Filter, [width, height]: [u32; 2], source: &Arc<LiveSource>) -> Result<Self, Unshared> {
        let (Some(kind), Some(configuration)) = (class(c"SCStream"), class(c"SCStreamConfiguration")) else {
            return Err(Unshared::Impossible);
        };
        let taker = Taker::alloc().set_ivars(Taking { feeder: source.feeder(), last: Mutex::default() });
        let queue = DispatchQueue::new("spook.screen", DispatchQueueAttr::SERIAL);
        let (tell, told) = channel();
        let started = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: It is an error or nil, and there for as long as this runs.
            _ = tell.send(unsafe { error.as_ref() }.map(reason));
        });
        // SAFETY: These classes have all of these since macOS 12.3, with these types. The
        // queue does one thing after the other, and the block can be called by any thread,
        // as it only sends something.
        let stream = unsafe {
            let taker: Retained<Taker> = msg_send![super(taker), init];
            let configuration: Retained<AnyObject> = msg_send![configuration, new];
            let () = msg_send![&*configuration, setWidth: width as usize];
            let () = msg_send![&*configuration, setHeight: height as usize];
            let () = msg_send![&*configuration, setMinimumFrameInterval: CMTime::new(1, RATE)];
            let () = msg_send![
                &*configuration,
                setPixelFormat: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
            ];
            let stream: Allocated<AnyObject> = msg_send![kind, alloc];
            let stream: Retained<AnyObject> = msg_send![
                stream,
                initWithFilter: &*filter.0,
                configuration: &*configuration,
                delegate: &*taker
            ];
            let added: Result<(), Retained<NSError>> = msg_send![
                &*stream,
                addStreamOutput: &*taker,
                type: TYPE_SCREEN,
                sampleHandlerQueue: &*queue,
                error: _
            ];
            added.map_err(|error| reason(&error))?;
            let () = msg_send![&*stream, startCaptureWithCompletionHandler: &*started];
            Self { stream, taker }
        };
        match told.recv_timeout(START) {
            Ok(None) => Ok(stream),
            Ok(Some(why)) => Err(why),
            Err(_) => Err(Unshared::Failed("The system does not start to share".to_owned())),
        }
    }
}

impl Drop for Stream {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let nobody: Option<&Block<dyn Fn(*mut NSError)>> = None;
        // SAFETY: It has this method, which needs nobody to tell. If it stopped already,
        // nothing happens.
        unsafe { msg_send![&*self.stream, stopCaptureWithCompletionHandler: nobody] }
    }
}
