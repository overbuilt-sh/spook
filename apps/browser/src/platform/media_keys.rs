//! What plays, in the control center of macOS, and the keys for it.

use super::Request;
use crate::pages::TabId;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send, sel};
use objc2_foundation::{NSDictionary, NSMutableDictionary, NSNumber, NSObject, NSString};
use objc2_media_player::{
    MPChangePlaybackPositionCommandEvent, MPMediaItemPropertyAlbumTitle, MPMediaItemPropertyArtist,
    MPMediaItemPropertyPlaybackDuration, MPMediaItemPropertyTitle, MPNowPlayingInfoCenter,
    MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingInfoPropertyPlaybackRate,
    MPNowPlayingPlaybackState, MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use spook_engine::{MediaCommand, NowPlaying};
use std::cell::{Cell, OnceCell};
use std::sync::Arc;
use std::time::Instant;

type Send = Arc<dyn Fn(Request) + std::marker::Send + Sync>;

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Send]
    struct Target;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Target {}

    // SAFETY: These take and return what the system wants of targets, and may
    // be called by any thread.
    #[allow(unsafe_code)]
    impl Target {
        #[unsafe(method(play:))]
        fn play(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Play)
        }

        #[unsafe(method(pause:))]
        fn pause(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Pause)
        }

        #[unsafe(method(toggle:))]
        fn toggle(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Toggle)
        }

        #[unsafe(method(stop:))]
        fn stop(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Stop)
        }

        #[unsafe(method(goBack:))]
        fn go_back(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Previous)
        }

        #[unsafe(method(goOn:))]
        fn go_on(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Next)
        }

        #[unsafe(method(seekBackward:))]
        fn seek_backward(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Backward(None))
        }

        #[unsafe(method(seekForward:))]
        fn seek_forward(&self, _: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            self.tell(MediaCommand::Forward(None))
        }

        #[unsafe(method(seekTo:))]
        fn seek_to(&self, event: &MPRemoteCommandEvent) -> MPRemoteCommandHandlerStatus {
            let Some(event) = event.downcast_ref::<MPChangePlaybackPositionCommandEvent>() else {
                return MPRemoteCommandHandlerStatus::CommandFailed;
            };
            // SAFETY: This only reads a number.
            self.tell(MediaCommand::To(unsafe { event.positionTime() }))
        }
    }
);

impl Target {
    fn tell(&self, command: MediaCommand) -> MPRemoteCommandHandlerStatus {
        (self.ivars())(Request::Media(command));
        MPRemoteCommandHandlerStatus::Success
    }
}

thread_local! {
    static SEND: OnceCell<Send> = const { OnceCell::new() };
    /// Commands do not keep it alive.
    static TARGET: OnceCell<Retained<Target>> = const { OnceCell::new() };
    static IS_SHOWN: Cell<bool> = const { Cell::new(false) };
}

/// Passes on what the user wants from what plays. This leaves the system alone
/// until something does, or the keys would stop working for other programs.
pub fn listen(send: Send) {
    SEND.with(|own| _ = own.set(send));
}

/// Shows what plays in a tab, or that nothing does.
#[allow(unsafe_code)]
pub fn show_playing(now: Option<&(TabId, NowPlaying)>) {
    if MainThreadMarker::new().is_none() || (now.is_none() && !IS_SHOWN.get()) {
        return;
    }
    IS_SHOWN.set(now.is_some());
    connect();
    let can = now.map(|(_, now)| now.can).unwrap_or_default();
    // SAFETY: This is the main thread, where all of this belongs.
    unsafe {
        let commands = MPRemoteCommandCenter::sharedCommandCenter();
        for command in [commands.playCommand(), commands.pauseCommand(), commands.togglePlayPauseCommand()] {
            command.setEnabled(now.is_some());
        }
        commands.stopCommand().setEnabled(now.is_some());
        commands.previousTrackCommand().setEnabled(can.go_back);
        commands.nextTrackCommand().setEnabled(can.go_on);
        // There is room for only one kind of these.
        commands.skipBackwardCommand().setEnabled(can.seek_backward && !can.go_back);
        commands.skipForwardCommand().setEnabled(can.seek_forward && !can.go_on);
        commands.changePlaybackPositionCommand().setEnabled(can.seek_to);
        let center = MPNowPlayingInfoCenter::defaultCenter();
        center.setNowPlayingInfo(now.map(|(_, now)| describe(now)).as_deref());
        center.setPlaybackState(match now {
            None => MPNowPlayingPlaybackState::Stopped,
            Some((_, now)) if now.is_playing => MPNowPlayingPlaybackState::Playing,
            Some(_) => MPNowPlayingPlaybackState::Paused,
        });
    }
}

/// Known gap: pictures are not loaded.
#[allow(unsafe_code)]
fn describe(now: &NowPlaying) -> Retained<NSDictionary<NSString, AnyObject>> {
    let info = NSMutableDictionary::<NSString, AnyObject>::new();
    // SAFETY: These are constants.
    let (title, artist, album, duration, position, rate) = unsafe {
        (
            MPMediaItemPropertyTitle,
            MPMediaItemPropertyArtist,
            MPMediaItemPropertyAlbumTitle,
            MPMediaItemPropertyPlaybackDuration,
            MPNowPlayingInfoPropertyElapsedPlaybackTime,
            MPNowPlayingInfoPropertyPlaybackRate,
        )
    };
    for (name, text) in [(title, &now.title), (artist, &now.artist), (album, &now.album)] {
        if !text.is_empty() {
            info.insert(name, &NSString::from_str(text));
        }
    }
    if let Some(known) = now.duration {
        info.insert(duration, &NSNumber::new_f64(known));
    }
    info.insert(position, &NSNumber::new_f64(now.position_at(Instant::now())));
    info.insert(rate, &NSNumber::new_f64(if now.is_playing { now.rate } else { 0.0 }));
    Retained::into_super(info)
}

/// Has the keys come here, once.
#[allow(unsafe_code)]
fn connect() {
    let Some(send) = SEND.with(|send| send.get().cloned()) else { return };
    TARGET.with(|own| {
        own.get_or_init(|| {
            let target = Target::alloc().set_ivars(send);
            // SAFETY: This is how objects are made that NSObject is the parent of.
            let target: Retained<Target> = unsafe { msg_send![super(target), init] };
            // SAFETY: The target has all of these methods, for an event each, and
            // lives for as long as the application.
            unsafe {
                let commands = MPRemoteCommandCenter::sharedCommandCenter();
                commands.playCommand().addTarget_action(&target, sel!(play:));
                commands.pauseCommand().addTarget_action(&target, sel!(pause:));
                commands.togglePlayPauseCommand().addTarget_action(&target, sel!(toggle:));
                commands.stopCommand().addTarget_action(&target, sel!(stop:));
                commands.previousTrackCommand().addTarget_action(&target, sel!(goBack:));
                commands.nextTrackCommand().addTarget_action(&target, sel!(goOn:));
                commands.skipBackwardCommand().addTarget_action(&target, sel!(seekBackward:));
                commands.skipForwardCommand().addTarget_action(&target, sel!(seekForward:));
                commands.changePlaybackPositionCommand().addTarget_action(&target, sel!(seekTo:));
            }
            target
        });
    });
}
