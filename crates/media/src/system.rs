//! The decoders of macOS for H.264 and AAC: VideoToolbox and AudioToolbox.
//!
//! Both have only a C interface, so this is, with [`press`], the one place of the crate
//! with `unsafe`, see `docs/decisions/0017-video-and-audio.md`. It decides nothing: what
//! comes here was checked in [`crate::mpeg`], and each call takes one frame and is
//! over when that is decoded, so that nothing of ours has to outlive it.
#![allow(unsafe_code)]

pub mod press;

use crate::codec::MAX_PIXELS;
use crate::mpeg::{Aac, Kind, Parameters};
use crate::{Broken, Moment, Picture, Plane, RATE, lock};
use objc2_audio_toolbox::{
    AudioConverterDispose, AudioConverterFillComplexBuffer, AudioConverterNew, AudioConverterRef,
    AudioConverterSetProperty, kAudioConverterDecompressionMagicCookie,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription,
    kAudioFormatFlagIsFloat, kAudioFormatFlagIsPacked, kAudioFormatLinearPCM, kAudioFormatMPEG4AAC,
    kAudioFormatMPEG4AAC_HE, kAudioFormatMPEG4AAC_HE_V2,
};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained};
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMBlockBuffer, CMFormatDescription, CMSampleBuffer,
    CMTime, CMVideoFormatDescriptionCreateFromH264ParameterSets, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord, VTDecompressionSession,
};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null, null_mut};
use std::sync::{Arc, Mutex};

/// Where the system leaves the picture that it was asked for, or an error.
type Slot = Mutex<Option<Result<Picture, i32>>>;

/// Why there is no picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    /// The decoder is gone, as when the computer slept. Another one can go on
    /// with the next frame that decoding can start with.
    Decoder,
    Frame,
}

/// `kVTInvalidSessionErr` and `kVTVideoDecoderMalfunctionErr`.
const GONE: [i32; 2] = [-12_903, -12_911];

/// A decoder of H.264.
pub struct Film {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
    slot: Arc<Slot>,
}

// SAFETY: sessions and descriptions may be used from any thread, and here only
// the one that has this uses them.
unsafe impl Send for Film {}

impl Drop for Film {
    fn drop(&mut self) {
        // SAFETY: nobody calls the session after this. Once it has waited, the
        // system does not call us either, so the slot may go.
        unsafe {
            self.session.wait_for_asynchronous_frames();
            self.session.invalidate();
        }
    }
}

impl Film {
    pub fn new(parameters: &Parameters) -> Result<Self, Broken> {
        const NONE: Broken = Broken("macOS has no decoder for these pictures");
        let sets = || parameters.sequences.iter().chain(&parameters.pictures);
        let mut starts: Vec<NonNull<u8>> = sets().map(|set| NonNull::from(&set[..]).cast()).collect();
        let mut lengths: Vec<usize> = sets().map(Vec::len).collect();
        let (Some(start), Some(length)) = (starts.first_mut(), lengths.first_mut()) else { return Err(NONE) };
        let mut format: *const CMFormatDescription = null();
        // SAFETY: both lists have as many entries as is said, each start has as
        // many bytes as its length says, and they are copied before this returns.
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets().count(),
                NonNull::from(start),
                NonNull::from(length),
                4,
                NonNull::from(&mut format),
            )
        };
        let format = NonNull::new(format.cast_mut()).filter(|_| status == 0).ok_or(NONE)?;
        // SAFETY: what is created is ours to release.
        let format = unsafe { CFRetained::from_raw(format) };

        let kind = CFNumber::new_i32(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange as i32);
        // SAFETY: the name is a constant of the system.
        let name = unsafe { kCVPixelBufferPixelFormatTypeKey };
        let wanted = CFDictionary::from_slices(&[name], &[&*kind]);
        let slot = Arc::new(Slot::default());
        let output = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(keep),
            decompressionOutputRefCon: Arc::as_ptr(&slot).cast_mut().cast(),
        };
        let mut session: *mut VTDecompressionSession = null_mut();
        // SAFETY: the record is copied. The slot that it points to lives as long as
        // the session is used, see `drop`.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                None,
                Some(wanted.as_opaque()),
                &output,
                NonNull::from(&mut session),
            )
        };
        let session = NonNull::new(session).filter(|_| status == 0).ok_or(NONE)?;
        // SAFETY: what is created is ours to release.
        let session = unsafe { CFRetained::from_raw(session) };
        Ok(Self { session, format, slot })
    }

    /// Decodes the slices of a frame, each after its length in 4 bytes.
    pub fn decode(&mut self, slices: &[u8]) -> Result<Picture, Lost> {
        let sample = self.wrap(slices).ok_or(Lost::Frame)?;
        *lock(&self.slot) = None;
        // SAFETY: without flags, the system calls `keep` before this returns.
        let status = unsafe {
            self.session.decode_frame(&sample, VTDecodeFrameFlags::empty(), null_mut(), null_mut())
        };
        let lost = |status| if GONE.contains(&status) { Lost::Decoder } else { Lost::Frame };
        if status != 0 {
            return Err(lost(status));
        }
        lock(&self.slot).take().unwrap_or(Err(0)).map_err(lost)
    }

    fn wrap(&self, slices: &[u8]) -> Option<CFRetained<CMSampleBuffer>> {
        if slices.is_empty() {
            return None;
        }
        let mut block: *mut CMBlockBuffer = null_mut();
        // SAFETY: without a place for it, the system makes one of this length.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                null_mut(),
                slices.len(),
                None,
                null(),
                0,
                slices.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            )
        };
        let block = NonNull::new(block).filter(|_| status == 0)?;
        // SAFETY: what is created is ours to release.
        let block = unsafe { CFRetained::from_raw(block) };
        // SAFETY: the block has just this length, and the bytes are copied.
        let status = unsafe {
            CMBlockBuffer::replace_data_bytes(NonNull::from(slices).cast(), &block, 0, slices.len())
        };
        if status != 0 {
            return None;
        }
        let (mut sample, size): (*mut CMSampleBuffer, usize) = (null_mut(), slices.len());
        // SAFETY: there is one frame with one size and no times. The block and the
        // description are kept by the sample itself.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                0,
                null(),
                1,
                &size,
                NonNull::from(&mut sample),
            )
        };
        let sample = NonNull::new(sample).filter(|_| status == 0)?;
        // SAFETY: what is created is ours to release.
        Some(unsafe { CFRetained::from_raw(sample) })
    }
}

/// Copies a picture that the system has decoded.
unsafe extern "C-unwind" fn keep(
    slot: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
    // SAFETY: this is the slot of a `Film`, which lives longer than its session.
    let slot = unsafe { &*slot.cast_const().cast::<Slot>() };
    // SAFETY: the picture stays until this returns, if there is one.
    let image = unsafe { image.as_ref() };
    // Nothing may unwind into the system.
    let picture = catch_unwind(AssertUnwindSafe(|| match image {
        Some(image) if status == 0 => copy(image).ok_or(0),
        _ => Err(status),
    }));
    *lock(slot) = Some(picture.unwrap_or(Err(0)));
}

/// The picture that a camera gave, if it is in the format that [`copy`] knows.
pub fn picture_in(sample: &CMSampleBuffer) -> Option<Picture> {
    // SAFETY: this only reads what the sample consists of.
    copy(&*unsafe { sample.image_buffer() }?)
}

/// The sound that a microphone gave, if that is what [`RATE`] and [`Moment`] say,
/// with any number of channels one after the other.
pub fn sound_in(sample: &CMSampleBuffer) -> Option<Vec<Moment>> {
    // SAFETY: this only reads what the sample consists of.
    let (format, data) = unsafe { (sample.format_description()?, sample.data_buffer()?) };
    // SAFETY: this is part of the format, which stays until this returns.
    let form = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&format).as_ref() }?;
    let channels = form.mChannelsPerFrame as usize;
    if form.mFormatID != kAudioFormatLinearPCM
        || form.mFormatFlags & kAudioFormatFlagIsFloat == 0
        || form.mBitsPerChannel != 32
        || form.mSampleRate != f64::from(RATE)
        || channels == 0
        || form.mBytesPerFrame as usize != channels * 4
    {
        return None;
    }
    // SAFETY: this only reads a number.
    let mut bytes = vec![0_u8; unsafe { data.data_length() }];
    let start = NonNull::new(bytes.as_mut_ptr().cast())?;
    // SAFETY: there is room for as much as it has.
    if unsafe { data.copy_data_bytes(0, bytes.len(), start) } != 0 {
        return None;
    }
    let value = |bytes: &[u8]| bytes.try_into().map_or(0.0, f32::from_ne_bytes);
    let moment = |bytes: &[u8]| {
        let left = value(&bytes[..4]);
        [left, if channels > 1 { value(&bytes[4..8]) } else { left }]
    };
    Some(bytes.chunks_exact(channels * 4).map(moment).collect())
}

fn copy(image: &CVPixelBuffer) -> Option<Picture> {
    let (width, height) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
    if CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        || CVPixelBufferGetPlaneCount(image) != 2
        || width.checked_mul(height).is_none_or(|size| size == 0 || size > MAX_PIXELS)
    {
        return None;
    }
    // SAFETY: it is unlocked below, on every way.
    if unsafe { CVPixelBufferLockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return None;
    }
    let rows = |plane: usize, wide: usize, high: usize| {
        let start = NonNull::new(CVPixelBufferGetBaseAddressOfPlane(image, plane))?;
        let stride = CVPixelBufferGetBytesPerRowOfPlane(image, plane);
        if stride < wide || CVPixelBufferGetHeightOfPlane(image, plane) < high {
            return None;
        }
        // The last row may be shorter than the others.
        let length = stride.checked_mul(high - 1)?.checked_add(wide)?;
        // SAFETY: while it is locked, a plane has this many rows with this
        // distance, and nobody writes to it.
        let bytes = unsafe { std::slice::from_raw_parts(start.as_ptr().cast_const().cast::<u8>(), length) };
        Some(bytes.chunks(stride).map(move |row| &row[..wide]))
    };
    let half = [width.div_ceil(2), height.div_ceil(2)];
    let planes = || {
        let mut light = Vec::with_capacity(width * height);
        rows(0, width, height)?.for_each(|row| light.extend_from_slice(row));
        let [mut blue, mut red] = [0; 2].map(|_| Vec::with_capacity(half[0] * half[1]));
        for row in rows(1, half[0] * 2, half[1])? {
            blue.extend(row.iter().step_by(2));
            red.extend(row.iter().skip(1).step_by(2));
        }
        Some([(light, width), (blue, half[0]), (red, half[0])].map(|(data, stride)| Plane { data, stride }))
    };
    let planes = planes();
    // SAFETY: it was locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
    Some(Picture { width, height, planes: planes?, halved: [true; 2], ..Picture::default() })
}

/// A decoder of AAC.
pub struct Voice {
    converter: AudioConverterRef,
    channels: usize,
    /// The packet that is decoded. The system may look at it until it asks for
    /// another one, so it stays here.
    packet: Vec<u8>,
}

// SAFETY: a converter may be used from any thread, but only by one at a time,
// and whoever has this has the only one.
unsafe impl Send for Voice {}

impl Drop for Voice {
    fn drop(&mut self) {
        // SAFETY: it was made in `new`, and nobody uses it after this.
        unsafe { AudioConverterDispose(self.converter) };
    }
}

/// What we say if there is no other packet yet. Zero would mean that none comes.
const NO_MORE: i32 = i32::from_be_bytes(*b"more");
/// More than a packet can have.
const MOMENTS: usize = 4096;

/// A packet, for whoever asks for it once.
struct Feed {
    description: AudioStreamPacketDescription,
    data: *mut c_void,
    is_taken: bool,
}

impl Voice {
    /// `config` is what AAC says about itself, of which `aac` was read.
    pub fn new(aac: &Aac, config: &[u8]) -> Result<Self, Broken> {
        const NONE: Broken = Broken("macOS has no decoder for this sound");
        let (id, length) = match aac.kind {
            Kind::Simple => (kAudioFormatMPEG4AAC, 1024),
            Kind::HighEfficiency => (kAudioFormatMPEG4AAC_HE, 2048),
            Kind::HighEfficiency2 => (kAudioFormatMPEG4AAC_HE_V2, 2048),
        };
        let mut from = AudioStreamBasicDescription {
            mSampleRate: aac.rate.into(),
            mFormatID: id,
            mFormatFlags: 0,
            mBytesPerPacket: 0,
            mFramesPerPacket: length,
            mBytesPerFrame: 0,
            mChannelsPerFrame: aac.channels,
            mBitsPerChannel: 0,
            mReserved: 0,
        };
        let mut to = AudioStreamBasicDescription {
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 4 * aac.channels,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4 * aac.channels,
            mBitsPerChannel: 32,
            ..from
        };
        let mut converter: AudioConverterRef = null_mut();
        // SAFETY: both descriptions are complete, and are copied.
        let status = unsafe {
            AudioConverterNew(NonNull::from(&mut from), NonNull::from(&mut to), NonNull::from(&mut converter))
        };
        if status != 0 || converter.is_null() {
            return Err(NONE);
        }
        let voice = Self { converter, channels: aac.channels as usize, packet: Vec::new() };
        let cookie = describe(config).ok_or(NONE)?;
        // SAFETY: the bytes have the length that is said, and are copied.
        let status = unsafe {
            AudioConverterSetProperty(
                converter,
                kAudioConverterDecompressionMagicCookie,
                cookie.len() as u32,
                NonNull::from(&cookie[..]).cast(),
            )
        };
        if status == 0 { Ok(voice) } else { Err(NONE) }
    }

    /// Decodes a packet, and adds what is heard, for each speaker in turn.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), Broken> {
        const WRONG: Broken = Broken("a packet of AAC is broken");
        let size = u32::try_from(packet.len()).map_err(|_| WRONG)?;
        self.packet.clear();
        self.packet.extend_from_slice(packet);
        let mut feed = Feed {
            description: AudioStreamPacketDescription {
                mStartOffset: 0,
                mVariableFramesInPacket: 0,
                mDataByteSize: size,
            },
            data: self.packet.as_mut_ptr().cast(),
            is_taken: packet.is_empty(),
        };
        let mut sound = vec![0f32; MOMENTS * self.channels];
        // Once would do, but it is over only when it asks for more.
        for _ in 0..4 {
            let mut count = MOMENTS as u32;
            let mut list = AudioBufferList {
                mNumberBuffers: 1,
                mBuffers: [AudioBuffer {
                    mNumberChannels: self.channels as u32,
                    mDataByteSize: (4 * sound.len()) as u32,
                    mData: sound.as_mut_ptr().cast(),
                }],
            };
            // SAFETY: there is room for as many moments as is said. The feed, and
            // the packet that it points to, stay where they are until it returns.
            let status = unsafe {
                AudioConverterFillComplexBuffer(
                    self.converter,
                    Some(give),
                    (&raw mut feed).cast(),
                    NonNull::from(&mut count),
                    NonNull::from(&mut list),
                    null_mut(),
                )
            };
            if status != 0 && status != NO_MORE {
                return Err(WRONG);
            }
            out.extend(sound.iter().take(count as usize * self.channels));
            if status == NO_MORE {
                return Ok(());
            }
        }
        Err(WRONG)
    }
}

/// Gives the system the packet that it asks for.
unsafe extern "C-unwind" fn give(
    _: AudioConverterRef,
    count: NonNull<u32>,
    list: NonNull<AudioBufferList>,
    description: *mut *mut AudioStreamPacketDescription,
    feed: *mut c_void,
) -> i32 {
    // SAFETY: this is the feed of `decode`, which waits for this. The other places
    // are for us to write to, and the last of them may be missing.
    unsafe {
        let feed = &mut *feed.cast::<Feed>();
        if std::mem::replace(&mut feed.is_taken, true) {
            count.write(0);
            return NO_MORE;
        }
        count.write(1);
        let buffer = &raw mut (*list.as_ptr()).mBuffers[0];
        (*buffer).mDataByteSize = feed.description.mDataByteSize;
        (*buffer).mData = feed.data;
        if !description.is_null() {
            description.write(&raw mut feed.description);
        }
    }
    0
}

/// Puts what AAC says about itself into the descriptors that the system wants
/// around it: ISO/IEC 14496-1, 7.2.6.
fn describe(config: &[u8]) -> Option<Vec<u8>> {
    let part = |tag: u8, content: &[&[u8]]| {
        let content = content.concat();
        let length = u8::try_from(content.len()).ok().filter(|length| *length < 0x80)?;
        Some([&[tag, 0x80, 0x80, 0x80, length], &content[..]].concat())
    };
    // Sound of MPEG-4, with buffers and rates that nobody knows.
    let kind = [0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let decoder = part(4, &[&kind, &part(5, &[config])?])?;
    part(3, &[&[0, 0, 0], &decoder, &part(6, &[&[2]])?])
}
