//! The encoder of macOS for H.264, which most computers have as hardware. Like the
//! decoders next to it, each call takes one picture and is over when that is done.

use crate::lock;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetH264ParameterSetAtIndex, kCMTimeInvalid,
    kCMVideoCodecType_H264,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeightOfPlane, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AverageBitRate,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTEncodeFrameOptionKey_ForceKeyFrame, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{NonNull, null, null_mut};
use std::sync::{Arc, Mutex};

/// Where the system leaves what it has encoded: whether nothing before is needed
/// for it, and its units, each after its length in 4 bytes.
type Slot = Mutex<Option<(bool, Vec<u8>)>>;

/// How many pictures there are at most until one that needs no other. Others ask
/// for those when they need one.
const FAR: i32 = 100_000;
/// The largest side.
const MAX_SIDE: usize = 4096;
/// The kind of a unit that is part of a picture which needs no other.
const KEY: u8 = 5;

/// An encoder of H.264 for pictures of one size.
pub struct Press {
    session: CFRetained<VTCompressionSession>,
    slot: Arc<Slot>,
    size: [usize; 2],
    /// How many bits and pictures there are in a second.
    rates: [u32; 2],
    /// Which picture comes next.
    number: i64,
}

// SAFETY: sessions may be used from any thread, and here only the one that has this
// uses it.
unsafe impl Send for Press {}

impl Drop for Press {
    fn drop(&mut self) {
        // SAFETY: nobody calls the session after this. Once it has waited, the
        // system does not call us either, so the slot may go.
        unsafe {
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
        }
    }
}

impl Press {
    pub fn new(size: [u32; 2]) -> Option<Self> {
        let size = size.map(|it| it as usize);
        if size.iter().any(|it| !(2..=MAX_SIDE).contains(it) || it % 2 != 0) {
            return None;
        }
        let slot = Arc::new(Slot::default());
        let mut session: *mut VTCompressionSession = null_mut();
        // SAFETY: the slot lives as long as the session is used, see `drop`.
        let status = unsafe {
            VTCompressionSession::create(
                None,
                size[0] as i32,
                size[1] as i32,
                kCMVideoCodecType_H264,
                None,
                None,
                None,
                Some(keep),
                Arc::as_ptr(&slot).cast_mut().cast(),
                NonNull::from(&mut session),
            )
        };
        let session = NonNull::new(session).filter(|_| status == 0)?;
        // SAFETY: what is created is ours to release.
        let session = unsafe { CFRetained::from_raw(session) };
        let press = Self { session, slot, size, rates: [0; 2], number: 0 };
        // SAFETY: these names are constants of the system.
        let (profile_key, profile, order, far, real_time) = unsafe {
            (
                kVTCompressionPropertyKey_ProfileLevel,
                kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kVTCompressionPropertyKey_MaxKeyFrameInterval,
                kVTCompressionPropertyKey_RealTime,
            )
        };
        // Others were promised this profile, and pictures in the order they came.
        let is_set = press.set(profile_key, profile) && press.set(order, CFBoolean::new(false));
        // These only make it better.
        press.set(real_time, CFBoolean::new(true));
        press.set(far, &CFNumber::new_i32(FAR));
        is_set.then_some(press)
    }

    fn set(&self, name: &CFString, value: &CFType) -> bool {
        // SAFETY: each name here comes with the kind of value that it is for.
        unsafe { VTSessionSetProperty(&self.session, name, Some(value)) == 0 }
    }

    /// Encodes a picture with two colors at half the size, each plane with the length
    /// of its rows. There may be at most `rate` bits and `frames` pictures in a
    /// second. Returns whether it needs no other, and its units.
    pub fn press(
        &mut self,
        planes: [&[u8]; 3],
        strides: [usize; 2],
        is_key: bool,
        [rate, frames]: [u32; 2],
    ) -> Option<(bool, Vec<u8>)> {
        let image = self.image(planes, strides)?;
        if self.rates != [rate, frames] {
            self.rates = [rate, frames];
            // SAFETY: these names are constants of the system.
            let names = unsafe {
                [kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ExpectedFrameRate]
            };
            for (name, value) in names.into_iter().zip(self.rates) {
                self.set(name, &CFNumber::new_i32(i32::try_from(value).unwrap_or(i32::MAX)));
            }
        }
        // SAFETY: the name is a constant of the system.
        let force = unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame };
        let options = CFDictionary::from_slices(&[force], &[CFBoolean::new(is_key)]);
        self.number += 1;
        // The system shares bits out by these times, so they follow the rate.
        // SAFETY: this only puts numbers together.
        let time = unsafe { CMTime::new(self.number * 90_000 / i64::from(frames.max(1)), 90_000) };
        *lock(&self.slot) = None;
        // SAFETY: the picture is kept by the system as long as it needs that, and
        // after the second call it has called `keep` for it.
        let status = unsafe {
            let status = self.session.encode_frame(
                &image,
                time,
                kCMTimeInvalid,
                Some(options.as_opaque()),
                null_mut(),
                null_mut(),
            );
            if status == 0 { self.session.complete_frames(kCMTimeInvalid) } else { status }
        };
        lock(&self.slot).take().filter(|_| status == 0)
    }

    /// Copies a picture to where the system wants it.
    fn image(
        &self,
        [light, blue, red]: [&[u8]; 3],
        strides: [usize; 2],
    ) -> Option<CFRetained<CVPixelBuffer>> {
        let [width, height] = self.size;
        let half = [width / 2, height / 2];
        let mut image: *mut CVPixelBuffer = null_mut();
        // SAFETY: the system makes one of this size, or says that it did not.
        let status = unsafe {
            CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                None,
                NonNull::from(&mut image),
            )
        };
        let image = NonNull::new(image).filter(|_| status == 0)?;
        // SAFETY: what is created is ours to release.
        let image = unsafe { CFRetained::from_raw(image) };
        let flags = CVPixelBufferLockFlags::empty();
        // SAFETY: it is unlocked below, on every way.
        if unsafe { CVPixelBufferLockBaseAddress(&image, flags) } != 0 {
            return None;
        }
        let fill = |plane: usize,
                    wide: usize,
                    high: usize,
                    write: &dyn Fn(usize, &mut [u8]) -> Option<()>| {
            let start = NonNull::new(CVPixelBufferGetBaseAddressOfPlane(&image, plane))?;
            let stride = CVPixelBufferGetBytesPerRowOfPlane(&image, plane);
            if stride < wide || CVPixelBufferGetHeightOfPlane(&image, plane) < high {
                return None;
            }
            let length = stride.checked_mul(high - 1)?.checked_add(wide)?;
            // SAFETY: while it is locked, a plane has this many rows with this
            // distance, and it was just made, so nobody else knows it. All bytes
            // are fine as they are.
            let bytes = unsafe { std::slice::from_raw_parts_mut(start.as_ptr().cast::<u8>(), length) };
            bytes.chunks_mut(stride).enumerate().try_for_each(|(row, bytes)| write(row, &mut bytes[..wide]))
        };
        let row = |plane: &[u8], stride: usize, row: usize, wide: usize| {
            let start = row.checked_mul(stride)?;
            plane.get(start..start.checked_add(wide)?).map(<[u8]>::to_vec)
        };
        let is_full = fill(0, width, height, &|at, bytes| {
            bytes.copy_from_slice(&row(light, strides[0], at, width)?);
            Some(())
        })
        .and_then(|()| {
            fill(1, half[0] * 2, half[1], &|at, bytes| {
                let (blue, red) = (row(blue, strides[1], at, half[0])?, row(red, strides[1], at, half[0])?);
                for (pair, both) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(blue.into_iter().zip(red)) {
                    *pair = [both.0, both.1];
                }
                Some(())
            })
        });
        // SAFETY: it was locked above with the same flags.
        unsafe { CVPixelBufferUnlockBaseAddress(&image, flags) };
        is_full.map(|()| image)
    }
}

/// Copies what the system has encoded.
unsafe extern "C-unwind" fn keep(
    slot: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTEncodeInfoFlags,
    sample: *mut CMSampleBuffer,
) {
    // SAFETY: this is the slot of a `Press`, which lives longer than its session.
    let slot = unsafe { &*slot.cast_const().cast::<Slot>() };
    // SAFETY: it stays until this returns, if there is one. There is none for a
    // picture that was left out.
    let sample = unsafe { sample.as_ref() };
    // Nothing may unwind into the system.
    let units = catch_unwind(AssertUnwindSafe(|| units(sample.filter(|_| status == 0)?)));
    *lock(slot) = units.ok().flatten();
}

fn units(sample: &CMSampleBuffer) -> Option<(bool, Vec<u8>)> {
    // SAFETY: this only reads what the sample consists of.
    let data = unsafe { sample.data_buffer() }?;
    // SAFETY: this only reads a number.
    let mut bytes = vec![0_u8; unsafe { data.data_length() }];
    let start = NonNull::new(bytes.as_mut_ptr().cast())?;
    // SAFETY: there is room for as much as it has.
    if bytes.is_empty() || unsafe { data.copy_data_bytes(0, bytes.len(), start) } != 0 {
        return None;
    }
    let mut rest = &bytes[..];
    let mut is_key = false;
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        is_key |= after.first()? & 0x1F == KEY;
        rest = after.get(u32::from_be_bytes(*length) as usize..)?;
    }
    if !is_key {
        return Some((false, bytes));
    }
    // What decoding starts with is not in there, but next to it.
    let mut all = Vec::with_capacity(bytes.len() + 64);
    for index in 0..2 {
        let set = parameters(sample, index)?;
        all.extend_from_slice(&u32::try_from(set.len()).ok()?.to_be_bytes());
        all.extend_from_slice(&set);
    }
    all.append(&mut bytes);
    Some((true, all))
}

/// The parameters of all pictures, and those of each.
fn parameters(sample: &CMSampleBuffer, index: usize) -> Option<Vec<u8>> {
    // SAFETY: this only reads what the sample consists of.
    let format = unsafe { sample.format_description() }?;
    let (mut start, mut length, mut prefix) = (null::<u8>(), 0, 0);
    // SAFETY: there is a place for each number that is asked for.
    let status = unsafe {
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            &format,
            index,
            &raw mut start,
            &raw mut length,
            null_mut(),
            &raw mut prefix,
        )
    };
    if status != 0 || start.is_null() || length == 0 || prefix != 4 {
        return None;
    }
    // SAFETY: these bytes are part of the description, which stays until this returns.
    Some(unsafe { std::slice::from_raw_parts(start, length) }.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Codec, LivePictures};

    #[test]
    #[expect(clippy::assertions_on_constants, reason = "it differs between kinds of computers")]
    fn what_is_encoded_can_be_decoded() {
        let (light, color) = (vec![200; 340 * 180], vec![128; 170 * 90]);
        let Some(mut press) = Press::new([320, 180]) else {
            // The Intel Macs of the CI are virtual and have none. Calls do without it then.
            assert!(cfg!(target_arch = "x86_64"), "every Mac with Apple silicon has an encoder");
            return;
        };
        let mut decoder = LivePictures::new(Codec::H264).unwrap();
        for (at, is_key) in [(0, false), (1, false), (2, true)] {
            let coded = press.press([&light, &color, &color], [340, 170], is_key, [300_000, 30]);
            let (starts, units) = coded.unwrap();
            assert_eq!(starts, at != 1);
            let pictures = decoder.decode(&units).unwrap();
            assert_eq!((pictures[0].width, pictures[0].height), (320, 180));
            assert!(pictures[0].planes[0].data[5000].abs_diff(200) < 5);
        }
        // One that is too short is left out.
        assert!(press.press([&light[..900], &color, &color], [340, 170], false, [300_000, 30]).is_none());
        assert!(Press::new([321, 180]).is_none());
    }
}
