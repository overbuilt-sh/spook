//! Microphones without what the loudspeakers play, and without noise. macOS takes
//! both out itself: its voice unit knows what goes to the loudspeakers, whoever
//! plays it, so our own sound does not have to go through it.

use coreaudio::audio_unit::audio_format::LinearPcmFlags;
use coreaudio::audio_unit::macos_helpers::get_default_device_id;
use coreaudio::audio_unit::render_callback::action_flags::ActionFlags;
use coreaudio::audio_unit::render_callback::{Args, data};
use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};
use objc2_audio_toolbox::{
    AUVoiceIOOtherAudioDuckingConfiguration, AUVoiceIOOtherAudioDuckingLevel,
    kAUVoiceIOProperty_OtherAudioDuckingConfiguration, kAudioOutputUnitProperty_CurrentDevice,
};
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectID, AudioObjectPropertyAddress, AudioObjectPropertySelector,
    kAudioDevicePropertyDeviceIsAlive, kAudioHardwarePropertyTranslateUIDToDevice,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
};
use objc2_core_foundation::CFString;
use spook_engine::media::{Live, LiveSource, Moment, RATE};
use std::ptr::NonNull;
use std::sync::{Arc, Weak};

const GONE: &str = "The device is not there anymore";

/// Whether pages are told of this. Known gap: nobody tried it on a real Mac yet,
/// so it is only there for those who want to do that.
pub fn is_on() -> bool {
    std::env::var_os("SPOOK_VOICE").is_some_and(|value| value == "1")
}

/// A microphone that is on until this is dropped.
pub struct Voice {
    microphone: AudioObjectID,
    source: Weak<LiveSource>,
    /// What the loudspeakers were when the unit started.
    speakers: Option<AudioObjectID>,
    unit: Option<AudioUnit>,
}

impl Voice {
    /// Starts the microphone that AVFoundation gives this name.
    pub fn start(name: &str, source: &Arc<LiveSource>) -> Result<Self, String> {
        let microphone = find(name).ok_or(GONE)?;
        let speakers = get_default_device_id(false);
        let source = Arc::downgrade(source);
        let unit = start(microphone, speakers, &source).map_err(|error| error.to_string())?;
        Ok(Self { microphone, source, speakers, unit: Some(unit) })
    }

    /// Goes on with other loudspeakers once they change. Returns whether the
    /// microphone is still there.
    pub fn keep_up(&mut self) -> bool {
        if read(self.microphone, kAudioDevicePropertyDeviceIsAlive, None) != Some(1) {
            return false;
        }
        let speakers = get_default_device_id(false);
        if self.unit.is_none() || speakers != self.speakers {
            // Two at once could hear each other.
            self.unit = None;
            self.speakers = speakers;
            // Devices can take a while until they are ready, so this tries again.
            self.unit = start(self.microphone, speakers, &self.source).ok();
        }
        true
    }
}

fn start(
    microphone: AudioObjectID,
    speakers: Option<AudioObjectID>,
    source: &Weak<LiveSource>,
) -> Result<AudioUnit, coreaudio::Error> {
    let mut unit = AudioUnit::new_uninitialized(IOType::VoiceProcessingIO)?;
    let current = kAudioOutputUnitProperty_CurrentDevice;
    unit.set_property(current, Scope::Global, Element::Input, Some(&microphone))?;
    if let Some(speakers) = speakers {
        unit.set_property(current, Scope::Global, Element::Output, Some(&speakers))?;
    }
    // It only knows one channel.
    let format = StreamFormat {
        sample_rate: f64::from(RATE),
        sample_format: SampleFormat::F32,
        flags: LinearPcmFlags::IS_FLOAT | LinearPcmFlags::IS_PACKED,
        channels: 1,
    };
    unit.set_stream_format(format, Scope::Output, Element::Input)?;
    unit.set_stream_format(format, Scope::Input, Element::Output)?;
    // Other sound would become much quieter. Before macOS 14 this cannot be set.
    let others = AUVoiceIOOtherAudioDuckingConfiguration {
        mEnableAdvancedDucking: 0,
        mDuckingLevel: AUVoiceIOOtherAudioDuckingLevel::Min,
    };
    let ducking = kAUVoiceIOProperty_OtherAudioDuckingConfiguration;
    _ = unit.set_property(ducking, Scope::Global, Element::Output, Some(&others));

    let source = source.clone();
    unit.set_input_callback(move |args: Args<data::Interleaved<f32>>| {
        let source = source.upgrade().ok_or(())?;
        let sound: Arc<[Moment]> = args.data.buffer.iter().map(|one| [*one; 2]).collect();
        source.feeder().give(&Live::Sound(sound));
        Ok(())
    })?;
    // It always plays as well, and we have nothing for it.
    unit.set_render_callback(|mut args: Args<data::Raw>| {
        args.flags.insert(ActionFlags::OUTPUT_IS_SILENCE);
        Ok(())
    })?;
    unit.initialize()?;
    unit.start()?;
    Ok(unit)
}

/// The number of a device, which is 0 if there is none.
fn find(name: &str) -> Option<AudioObjectID> {
    let name = CFString::from_str(name);
    let system = AudioObjectID::try_from(kAudioObjectSystemObject).ok()?;
    read(system, kAudioHardwarePropertyTranslateUIDToDevice, Some(&name)).filter(|device| *device != 0)
}

/// Reads one of the two things above, which both are a `u32`.
#[allow(unsafe_code)]
fn read(from: AudioObjectID, what: AudioObjectPropertySelector, of: Option<&CFString>) -> Option<u32> {
    let address = AudioObjectPropertyAddress {
        mSelector: what,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let of_size = if of.is_some() { size_of::<&CFString>() as u32 } else { 0 };
    let of_at = of.as_ref().map_or(std::ptr::null(), |of| std::ptr::from_ref(of).cast());
    // SAFETY: All of these live until this is over, both sizes are those of what
    // they belong to, and a reference to a string is what the system calls one.
    let status = unsafe {
        AudioObjectGetPropertyData(
            from,
            NonNull::from(&address),
            of_size,
            of_at,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && size as usize == size_of::<u32>()).then_some(value)
}
