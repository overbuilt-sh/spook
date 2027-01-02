//! Cameras and microphones of macOS, through AVFoundation. macOS asks the user as
//! well when the first of each kind opens.

use super::Request;
use super::voice::{self, Voice};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureAudioDataOutput, AVCaptureAudioDataOutputSampleBufferDelegate,
    AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceFormat, AVCaptureDeviceInput,
    AVCaptureDevicePosition, AVCaptureDeviceWasConnectedNotification,
    AVCaptureDeviceWasDisconnectedNotification, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVFrameRateRange, AVMediaType, AVMediaTypeAudio,
    AVMediaTypeVideo,
};
use objc2_avf_audio::{
    AVFormatIDKey, AVLinearPCMBitDepthKey, AVLinearPCMIsBigEndianKey, AVLinearPCMIsFloatKey,
    AVLinearPCMIsNonInterleaved, AVSampleRateKey,
};
use objc2_core_audio_types::kAudioFormatLinearPCM;
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMSampleBuffer, CMVideoFormatDescriptionGetDimensions,
};
use objc2_core_video::{kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange};
use objc2_foundation::{NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObject, NSString};
use spook_engine::TellDevices;
use spook_engine::media::{
    Device, DeviceKind, Facing, Feeder, Live, LiveSource, Mode, Opening, RATE, picture_in, sound_in,
};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Once, OnceLock};
use std::time::Duration;

type Send = Arc<dyn Fn(Request) + std::marker::Send + Sync>;

/// How often to look whether a device that is open is still there.
const CHECK: Duration = Duration::from_secs(1);
/// What a frame rate may be less by, as cameras say 30.00003 and the like.
const NEARLY: f64 = 0.01;

const GONE: &str = "The device is not there anymore";

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Feeder]
    struct Taker;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Taker {}

    // SAFETY: The method has the type that the protocol wants.
    #[allow(unsafe_code)]
    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Taker {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn take(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            let live = match picture_in(sample) {
                Some(picture) => Some(Live::Picture(Arc::new(picture))),
                None => sound_in(sample).map(|sound| Live::Sound(sound.into())),
            };
            if let Some(live) = live {
                self.ivars().give(&live);
            }
        }
    }

    // SAFETY: It wants the same method, which is there already.
    #[allow(unsafe_code)]
    unsafe impl AVCaptureAudioDataOutputSampleBufferDelegate for Taker {}
);

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Send]
    struct Watcher;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Watcher {}

    // SAFETY: This takes what observers get, and any thread may call it.
    #[allow(unsafe_code)]
    impl Watcher {
        #[unsafe(method(changed:))]
        fn changed(&self, _: &NSNotification) {
            (self.ivars())(Request::Devices);
        }
    }
);

static SEND: OnceLock<Send> = OnceLock::new();

/// Tells when a device comes or goes, once a page wanted to know of them.
pub fn listen(send: Send) {
    _ = SEND.set(send);
}

#[allow(unsafe_code)]
fn watch() {
    static ONCE: Once = Once::new();
    let Some(send) = SEND.get() else { return };
    ONCE.call_once(|| {
        let watcher = Watcher::alloc().set_ivars(send.clone());
        // SAFETY: This is how objects are made that NSObject is the parent of.
        let watcher: Retained<Watcher> = unsafe { msg_send![super(watcher), init] };
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: These are constants.
        let names =
            unsafe { [AVCaptureDeviceWasConnectedNotification, AVCaptureDeviceWasDisconnectedNotification] };
        for name in names {
            // SAFETY: It has this method, which takes a notification.
            unsafe { center.addObserver_selector_name_object(&watcher, sel!(changed:), Some(name), None) };
        }
        // The center does not keep it, and it is needed until the end.
        std::mem::forget(watcher);
    });
}

/// Whether pages may ask for them. Without a bundle, macOS would end the
/// program, as nothing says what it wants them for.
pub fn can_open() -> bool {
    super::notices::is_application()
}

/// Tells which there are. This asks for nothing, and turns nothing on.
pub fn list(tell: TellDevices) {
    // The system can take a while the first time. Without a thread, the page
    // never hears of it, which is what it would do as well if nobody answered.
    _ = std::thread::Builder::new().name("devices".into()).spawn(move || {
        watch();
        tell(all());
    });
}

#[allow(unsafe_code)]
fn kind_of(is_camera: bool) -> Option<&'static AVMediaType> {
    // SAFETY: These are constants.
    unsafe { if is_camera { AVMediaTypeVideo } else { AVMediaTypeAudio } }
}

#[allow(unsafe_code)]
fn all() -> Vec<Device> {
    let mut all = Vec::new();
    for is_camera in [true, false] {
        let Some(kind) = kind_of(is_camera) else { continue };
        // What takes its place needs the kinds of cameras by name, and macOS 11
        // does not know all of these.
        // SAFETY: This is one of the kinds that it knows.
        #[expect(deprecated, reason = "the other way is not there in macOS 11")]
        let (found, first) = unsafe {
            (AVCaptureDevice::devicesWithMediaType(kind), AVCaptureDevice::defaultDeviceWithMediaType(kind))
        };
        // SAFETY: This only reads what the device is.
        let id = |device: &AVCaptureDevice| unsafe { device.uniqueID() }.to_string();
        let first = first.map(|device| id(&device));
        let describe = |device: Retained<AVCaptureDevice>| {
            let id = id(&device);
            Device {
                is_default: first.as_ref() == Some(&id),
                id,
                group: String::new(),
                // SAFETY: This only reads what the device is.
                name: unsafe { device.localizedName() }.to_string(),
                kind: if is_camera { camera(&device) } else { microphone(&device) },
            }
        };
        let mut found: Vec<Device> = found.iter().map(describe).collect();
        // Pages that do not care get the first one.
        found.sort_by_key(|device| !device.is_default);
        all.extend(found);
    }
    all
}

/// The ways in which a camera films, with what sets them.
#[allow(unsafe_code)]
fn ways(
    device: &AVCaptureDevice,
) -> Vec<(Mode, Retained<AVCaptureDeviceFormat>, Retained<AVFrameRateRange>)> {
    let mut ways = Vec::new();
    // SAFETY: These only read what the device is.
    unsafe {
        for format in device.formats().iter() {
            let size = CMVideoFormatDescriptionGetDimensions(&format.formatDescription());
            let size = [size.width, size.height].map(|side| u32::try_from(side).unwrap_or(0));
            for range in format.videoSupportedFrameRateRanges().iter() {
                ways.push((Mode { size, rate: range.maxFrameRate() }, format.clone(), range));
            }
        }
    }
    ways
}

#[allow(unsafe_code)]
fn camera(device: &AVCaptureDevice) -> DeviceKind {
    let mut modes: Vec<Mode> = Vec::new();
    for (mode, ..) in ways(device) {
        match modes.iter_mut().find(|known| known.size == mode.size) {
            Some(known) => known.rate = known.rate.max(mode.rate),
            None => modes.push(mode),
        }
    }
    // Pages that do not care get the first one, and expect no large pictures.
    modes.sort_by_key(|mode| [[640, 480], [1280, 720]].map(|usual| mode.size != usual));
    // SAFETY: This only reads what the device is.
    let facing = match unsafe { device.position() } {
        AVCaptureDevicePosition::Front => Some(Facing::User),
        AVCaptureDevicePosition::Back => Some(Facing::Environment),
        _ => None,
    };
    DeviceKind::Camera { modes, facing }
}

#[allow(unsafe_code)]
fn microphone(device: &AVCaptureDevice) -> DeviceKind {
    // SAFETY: These only read what the device is, and the form is part of the
    // format, which stays until this is over.
    let channels = unsafe {
        device.formats().firstObject().and_then(|format| {
            let format = format.formatDescription();
            Some(CMAudioFormatDescriptionGetStreamBasicDescription(&format).as_ref()?.mChannelsPerFrame)
        })
    };
    // Whatever it has comes to us in this rate.
    DeviceKind::Microphone { rate: RATE, channels: channels.unwrap_or(1), can_clean: voice::is_on() }
}

/// Opens one for as long as somebody has its source. The page may do that, but
/// the system can still say no.
pub fn open(opening: Opening) {
    let Opening { device, mode, is_clean, source, answer } = opening;
    let run = move || {
        let may = allow(mode.is_some());
        // The page may be gone by the time the user answered.
        if Arc::strong_count(&source) < 2 {
            return;
        }
        let running = may.and_then(|()| match is_clean {
            true => Voice::start(&device, &source).map(On::Voice),
            false => Running::start(&device, mode, &source).map(On::Plain),
        });
        let mut running = match running {
            Ok(running) => running,
            Err(why) => return answer(Err(why)),
        };
        let (stop, stopped) = channel::<()>();
        let feeder = source.feeder();
        source.keep(stop);
        answer(Ok(name_of(&device)));
        drop(source);
        // This ends at once when the other side is dropped with the source.
        while stopped.recv_timeout(CHECK) == Err(RecvTimeoutError::Timeout) {
            if !running.keep_up() {
                feeder.give(&Live::End);
            }
        }
    };
    // Without a thread, the source is dropped, and nothing opens.
    _ = std::thread::Builder::new().name("device".into()).spawn(run);
}

/// What the user knows a device as.
#[allow(unsafe_code)]
fn name_of(id: &str) -> String {
    // SAFETY: This only reads what the device is.
    let name = unsafe {
        AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)).map(|device| device.localizedName())
    };
    name.map(|name| name.to_string()).unwrap_or_default()
}

/// Waits until the user told macOS whether this program may use these.
#[allow(unsafe_code)]
fn allow(is_camera: bool) -> Result<(), String> {
    let name = if is_camera { "camera" } else { "microphone" };
    let kind = kind_of(is_camera).ok_or(GONE)?;
    // SAFETY: This is one of the two kinds that it knows.
    let may = match unsafe { AVCaptureDevice::authorizationStatusForMediaType(kind) } {
        AVAuthorizationStatus::Authorized => true,
        AVAuthorizationStatus::NotDetermined => {
            let (tell, told) = channel();
            let block = RcBlock::new(move |may: objc2::runtime::Bool| _ = tell.send(may.as_bool()));
            // SAFETY: The kind is as above, and the block can be called by any
            // thread, as it only sends something.
            unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(kind, &block) };
            drop(block);
            told.recv().unwrap_or(false)
        }
        _ => false,
    };
    if may { Ok(()) } else { Err(format!("macOS does not let Spook use the {name}")) }
}

/// A device that is on, in one of the two ways.
enum On {
    Plain(Running),
    Voice(Voice),
}

impl On {
    /// Returns whether it is still there.
    fn keep_up(&mut self) -> bool {
        match self {
            Self::Plain(running) => running.is_there(),
            Self::Voice(voice) => voice.keep_up(),
        }
    }
}

/// A device that is on until this is dropped.
struct Running {
    session: Retained<AVCaptureSession>,
    device: Retained<AVCaptureDevice>,
    /// The session does not keep it.
    _taker: Retained<Taker>,
}

impl Running {
    #[allow(unsafe_code)]
    fn start(id: &str, mode: Option<Mode>, source: &Arc<LiveSource>) -> Result<Self, String> {
        let feeder = source.feeder();
        let feeder = match mode {
            Some(mode) => feeder.at_most(mode.rate),
            None => feeder,
        };
        let taker = Taker::alloc().set_ivars(feeder);
        // SAFETY: This is how objects are made that NSObject is the parent of.
        let taker: Retained<Taker> = unsafe { msg_send![super(taker), init] };
        let queue = DispatchQueue::new("spook.device", DispatchQueueAttr::SERIAL);
        // SAFETY: Only this thread has the session, all that is added was asked
        // about first, and the queue does one thing after the other. The settings
        // are of the types that their names want.
        unsafe {
            let device = AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)).ok_or(GONE)?;
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
                .map_err(|error| error.localizedDescription().to_string())?;
            let output: Retained<AVCaptureOutput> = if mode.is_some() {
                let output = AVCaptureVideoDataOutput::new();
                output.setVideoSettings(Some(&picture_settings()));
                output.setAlwaysDiscardsLateVideoFrames(true);
                output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*taker)), Some(&queue));
                output.into_super()
            } else {
                let output = AVCaptureAudioDataOutput::new();
                output.setAudioSettings(Some(&sound_settings()));
                output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*taker)), Some(&queue));
                output.into_super()
            };
            let session = AVCaptureSession::new();
            if !session.canAddInput(&input) || !session.canAddOutput(&output) {
                return Err("The device cannot be used".to_owned());
            }
            session.beginConfiguration();
            session.addInput(&input);
            session.addOutput(&output);
            session.commitConfiguration();
            let running = Self { session, device, _taker: taker };
            match mode {
                Some(mode) => running.start_camera(mode)?,
                None => running.session.startRunning(),
            }
            if running.is_there() { Ok(running) } else { Err("The device does not start".to_owned()) }
        }
    }

    /// Films in this way. The session would choose its own if the camera was not
    /// locked while it starts.
    #[allow(unsafe_code)]
    fn start_camera(&self, mode: Mode) -> Result<(), String> {
        let fits = |(own, ..): &(Mode, _, _)| own.size == mode.size && own.rate >= mode.rate - NEARLY;
        let way = ways(&self.device).into_iter().filter(fits);
        let (_, format, range) = way.min_by(|(a, ..), (b, ..)| a.rate.total_cmp(&b.rate)).ok_or(GONE)?;
        // SAFETY: The camera is locked while it changes, the format is one of its
        // own, and the time is what that format says.
        unsafe {
            self.device.lockForConfiguration().map_err(|error| error.localizedDescription().to_string())?;
            self.device.setActiveFormat(&format);
            self.device.setActiveVideoMinFrameDuration(range.minFrameDuration());
            self.session.startRunning();
            self.device.unlockForConfiguration();
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn is_there(&self) -> bool {
        // SAFETY: These only read something.
        unsafe { self.device.isConnected() && self.session.isRunning() }
    }
}

impl Drop for Running {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: This has no conditions, and waits until the device is off.
        unsafe { self.session.stopRunning() };
    }
}

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

/// What [`picture_in`] can read.
#[allow(unsafe_code)]
fn picture_settings() -> Settings {
    // SAFETY: This is a constant.
    let key: &NSString = unsafe { kCVPixelBufferPixelFormatTypeKey }.as_ref();
    let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
    NSDictionary::from_slices(&[key], &[format.as_ref()])
}

/// What [`sound_in`] can read.
#[allow(unsafe_code)]
fn sound_settings() -> Settings {
    // SAFETY: These are constants.
    let keys = unsafe {
        [
            AVFormatIDKey,
            AVSampleRateKey,
            AVLinearPCMBitDepthKey,
            AVLinearPCMIsFloatKey,
            AVLinearPCMIsBigEndianKey,
            AVLinearPCMIsNonInterleaved,
        ]
    };
    let values = [
        NSNumber::new_u32(kAudioFormatLinearPCM),
        NSNumber::new_f64(f64::from(RATE)),
        NSNumber::new_u32(32),
        NSNumber::new_bool(true),
        NSNumber::new_bool(cfg!(target_endian = "big")),
        NSNumber::new_bool(false),
    ];
    let pairs = keys.iter().zip(&values).filter_map(|(key, value)| {
        let value: &AnyObject = value.as_ref();
        Some(((*key)?, value))
    });
    let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) = pairs.unzip();
    NSDictionary::from_slices(&keys, &values)
}
