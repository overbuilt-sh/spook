//! Elements that play a stream of what happens now:
//! <https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements>
//!
//! Known gap: one that ended does not start again with a new track.

use super::playing::{self, Media};
use crate::capture::{Stream, Track};
use crate::webidl::Cx;
use spook_js::{JsResult, Value};
use spook_media::{Live, Picture, Player, Taker};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub fn get(cx: &mut Cx) -> JsResult {
    super::known(cx, Value::Null, |media| {
        media.stream.get().map(Value::from).or(media.given.get()).unwrap_or(Value::Null)
    })
}

pub fn set(cx: &mut Cx) -> JsResult {
    let value = cx.arg(0);
    let is_stream = cx.state_of::<Stream>(value).is_some();
    if !is_stream && !value.is_nullish() && !cx.is(value, "MediaSource") {
        return cx.type_error("That is not something to play");
    }
    let media = super::media(cx)?;
    // The element keeps it.
    cx.set_cached("srcObject", if value.is_nullish() { Value::Null } else { value });
    media.stream.set(value.as_object().filter(|_| is_stream));
    media.given.set(Some(value).filter(|value| !is_stream && !value.is_nullish()));
    playing::load(cx, &media);
    Ok(Value::Undefined)
}

fn stream(cx: &Cx, media: &Media) -> Option<Rc<Stream>> {
    cx.state_of::<Stream>(media.stream.get()?.into())
}

/// Starts to play the stream of an element.
pub fn open(cx: &mut Cx, media: &Rc<Media>) {
    media.address.borrow_mut().clear();
    let player = Arc::new(Player::live(playing::teller(cx, media)));
    playing::begin(cx, media, player);
    playing::stream_opened(cx, media);
    follow(cx, media);
}

/// Has the player hear and see all tracks that there are now, and no others.
fn follow(cx: &mut Cx, media: &Rc<Media>) {
    let (Some(stream), Some(player)) = (stream(cx, media), media.player()) else { return };
    let tracks: Vec<_> = stream.tracks(cx).into_iter().filter(|(_, track)| track.is_live()).collect();
    // Only the first pictures are shown, but everything is heard.
    let film = tracks.iter().position(|(_, track)| track.is_video && media.is_seen.get());
    let is_used = |at: usize, track: &Track| !track.is_video || Some(at) == film;
    let used: Vec<_> = tracks.iter().enumerate().filter(|(at, (_, track))| is_used(*at, track)).collect();
    let voices: Vec<u64> =
        used.iter().filter(|(_, (_, track))| !track.is_video).map(|(_, (_, track))| track.number()).collect();
    player.expect([film.is_some(), !voices.is_empty()]);
    player.set_voices(&voices);
    let mut takers = media.takers.borrow_mut();
    takers.retain(|(number, _)| used.iter().any(|(_, (_, track))| track.number() == *number));
    for (_, (_, track)) in used {
        let number = track.number();
        if !takers.iter().any(|(known, _)| *known == number)
            && let Some(taker) = take(track, Arc::downgrade(&player))
        {
            takers.push((number, taker));
        }
    }
    drop(takers);
    playing::hear_it(cx, media);
}

/// Gives a player what comes from a track, or nothing but black and silence
/// while that is turned off.
fn take(track: &Track, player: Weak<Player>) -> Option<Taker> {
    let (number, is_enabled) = (track.number(), track.is_enabled.clone());
    let black: Mutex<Option<Arc<Picture>>> = Mutex::default();
    let taker = track.source()?.take(move |live| {
        let Some(player) = player.upgrade() else { return };
        let is_enabled = is_enabled.load(Ordering::Relaxed);
        match live {
            Live::Picture(picture) if is_enabled => player.show(picture),
            Live::Picture(picture) => {
                let mut black = black.lock().unwrap_or_else(PoisonError::into_inner);
                let is_right =
                    |black: &Arc<Picture>| [black.width, black.height] == [picture.width, picture.height];
                if !black.as_ref().is_some_and(is_right) {
                    *black = Some(Arc::new(Picture::black(picture.width, picture.height)));
                }
                black.iter().for_each(|black| player.show(black));
            }
            Live::Sound(moments) if is_enabled => player.hear(number, moments),
            Live::Sound(moments) => player.hear(number, &vec![[0.0; 2]; moments.len()]),
            Live::Quiet(_) | Live::End => {}
        }
    });
    Some(taker)
}

/// The tracks of some streams changed, or ended.
pub fn streams_changed(cx: &mut Cx, is_changed: impl Fn(&Stream) -> bool) {
    for media in cx.world.players.streaming() {
        let Some(stream) = stream(cx, &media).filter(|stream| is_changed(stream)) else { continue };
        let is_over = !stream
            .tracks(cx)
            .iter()
            .any(|(_, track)| track.is_live() && (media.is_seen.get() || !track.is_video));
        if is_over {
            playing::end_soon(cx, &media);
        } else {
            follow(cx, &media);
        }
    }
}
