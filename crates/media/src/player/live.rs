//! Playing what comes as it happens. This has no threads, as whoever gives the
//! pictures and sounds has some, and nothing waits longer than it has to.

use super::{Clock, News, Player, Ready, Shared, Shown, State};
use crate::resample::Moment;
use crate::{Limits, Nanos, Picture, RATE, Sound, lock};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How much sound has to be there before some is heard, so that what comes a bit
/// late leaves no holes.
const CUSHION: usize = RATE as usize / 25;
/// More than this is late, and left out.
const LATEST: Duration = Duration::from_millis(250);

/// The sound of one track. Each has a clock of its own, as that is what plays it.
struct Voice {
    track: u64,
    clock: Arc<Clock>,
    /// What waits to be enough.
    cushion: Vec<Moment>,
}

#[derive(Default)]
pub(super) struct Stage(Mutex<Inside>);

#[derive(Default)]
struct Inside {
    /// Whether pictures will come, and sound.
    expects: [bool; 2],
    has_started: bool,
    size: [u32; 2],
    told: Option<Instant>,
    voices: Vec<Voice>,
    volume: f32,
}

impl Player {
    /// Plays what [`Player::show`] and [`Player::hear`] are given.
    pub fn live(tell: impl Fn(News, Option<u64>) + Send + Sync + 'static) -> Self {
        let clock = Arc::<Clock>::default();
        clock.set_limit(Nanos::MAX);
        let shared = Shared {
            state: Mutex::new(State { rate: 1.0, is_watched: true, ..State::default() }),
            changed: Condvar::new(),
            clock,
            shown: Mutex::new(Shown::default()),
            tell: Arc::new(tell),
        };
        let stage = Stage(Mutex::new(Inside { volume: 1.0, ..Inside::default() }));
        Self { shared: Arc::new(shared), limits: Limits::default(), stage: Some(stage) }
    }

    /// Says whether pictures and sound will come. It starts with the first of what
    /// matters most.
    pub fn expect(&self, expects: [bool; 2]) {
        if let Some(stage) = &self.stage {
            lock(&stage.0).expects = expects;
        }
    }

    pub fn show(&self, picture: &Arc<Picture>) {
        let Some(stage) = &self.stage else { return };
        let is_playing = lock(&self.shared.state).is_playing;
        let is_first = {
            let mut shown = lock(&self.shared.shown);
            shown.total += 1;
            let is_first = shown.now.is_none();
            if is_playing || is_first {
                shown.now = Some(picture.clone());
                shown.size = Some([picture.width, picture.height].map(|side| side as u32));
                shown.media_time = self.shared.clock.now(Instant::now()).max(0);
                shown.record_presentation();
            }
            is_first
        };
        let size = [picture.width, picture.height].map(|side| side as u32);
        let is_new = (is_playing || is_first) && std::mem::replace(&mut lock(&stage.0).size, size) != size;
        if !self.start(Some(size)) && is_new {
            (self.shared.tell)(News::Size(size), None);
        }
        self.tell_time();
    }

    pub fn hear(&self, track: u64, moments: &[Moment]) {
        let Some(stage) = &self.stage else { return };
        if lock(&self.shared.state).is_playing {
            let mut inside = lock(&stage.0);
            if let Some(voice) = inside.voices.iter_mut().find(|voice| voice.track == track) {
                let waiting = voice.clock.waiting();
                if waiting.is_zero() {
                    voice.cushion.extend(moments);
                    if voice.cushion.len() >= CUSHION {
                        voice.clock.add_sound(&voice.cushion);
                        voice.cushion.clear();
                    }
                } else if waiting < LATEST {
                    voice.clock.add_sound(moments);
                }
            }
        }
        if !lock(&stage.0).expects[0] {
            self.start(None);
        }
        self.tell_time();
    }

    /// Returns whether it was not ready before.
    fn start(&self, size: Option<[u32; 2]>) -> bool {
        let Some(stage) = &self.stage else { return false };
        let has_sound = {
            let mut inside = lock(&stage.0);
            if std::mem::replace(&mut inside.has_started, true) {
                return false;
            }
            inside.expects[1]
        };
        let tell = |news| (self.shared.tell)(news, None);
        tell(News::Duration(None));
        tell(News::Started { size, has_sound });
        tell(News::Ready(Ready::Enough));
        tell(News::Picture);
        self.run_live();
        true
    }

    fn tell_time(&self) {
        let Some(stage) = &self.stage else { return };
        if !lock(&self.shared.state).is_playing {
            return;
        }
        let now = Instant::now();
        let mut inside = lock(&stage.0);
        if inside.told.is_none_or(|told| now - told >= super::TIME) {
            inside.told = Some(now);
            drop(inside);
            (self.shared.tell)(News::Time, None);
        }
    }

    /// Lets time pass if it plays.
    pub(super) fn run_live(&self) {
        let Some(stage) = &self.stage else { return };
        let (is_playing, now) = (lock(&self.shared.state).is_playing, Instant::now());
        let mut inside = lock(&stage.0);
        let runs = is_playing && inside.has_started;
        self.shared.clock.run(runs, now);
        for voice in &mut inside.voices {
            voice.clock.run(is_playing, now);
            if !is_playing {
                // This is old once it goes on.
                voice.clock.jump(0);
                voice.cushion.clear();
            }
        }
        drop(inside);
        if runs {
            // The painter looks again for as long as time passes.
            (self.shared.tell)(News::Picture, None);
        }
    }

    pub(super) fn set_live_volume(&self, volume: f32) {
        if let Some(stage) = &self.stage {
            let mut inside = lock(&stage.0);
            inside.volume = volume;
            inside.voices.iter().for_each(|voice| voice.clock.set_volume(volume));
        }
    }

    /// Has these tracks heard, and no others.
    pub fn set_voices(&self, tracks: &[u64]) {
        let Some(stage) = &self.stage else { return };
        let is_playing = lock(&self.shared.state).is_playing;
        let mut inside = lock(&stage.0);
        inside.voices.retain(|voice| tracks.contains(&voice.track));
        for track in tracks {
            if inside.voices.iter().any(|voice| voice.track == *track) {
                continue;
            }
            let clock = Arc::<Clock>::default();
            clock.use_sound(0);
            clock.set_volume(inside.volume);
            clock.run(is_playing, Instant::now());
            inside.voices.push(Voice { track: *track, clock, cushion: Vec::new() });
        }
    }

    pub(super) fn voice(&self) -> Option<Sound> {
        let inside = lock(&self.stage.as_ref()?.0);
        inside.voices.first().map(|voice| Sound::new(voice.clock.clone()))
    }

    /// All that is to be heard of it.
    pub fn sounds(&self) -> Vec<Sound> {
        match &self.stage {
            Some(stage) => {
                lock(&stage.0).voices.iter().map(|voice| Sound::new(voice.clock.clone())).collect()
            }
            None => vec![self.sound()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player() -> (Player, Arc<Mutex<Vec<News>>>) {
        let news = Arc::<Mutex<Vec<News>>>::default();
        let list = news.clone();
        (Player::live(move |item, _| lock(&list).push(item)), news)
    }

    fn picture(width: usize) -> Arc<Picture> {
        Arc::new(Picture { width, height: 2, ..Picture::default() })
    }

    #[test]
    fn it_starts_with_the_first_picture() {
        let (player, news) = player();
        player.expect([true, true]);
        player.set_voices(&[1]);
        player.hear(1, &[[0.0; 2]; 480]);
        assert!(lock(&news).is_empty());
        player.show(&picture(4));
        assert!(lock(&news).contains(&News::Started { size: Some([4, 2]), has_sound: true }));
        assert_eq!(player.position(), 0);
        // Nothing moves until it plays.
        player.show(&picture(6));
        let shown = |player: &Player| player.screen().picture(Instant::now()).unwrap().width;
        assert_eq!(shown(&player), 4);
        player.play();
        player.show(&picture(6));
        assert_eq!(shown(&player), 6);
        assert!(lock(&news).contains(&News::Size([6, 2])));
        std::thread::sleep(Duration::from_millis(5));
        assert!(player.position() > 0);
        player.pause();
        let position = player.position();
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(player.position(), position);
    }

    #[test]
    fn sound_waits_for_a_cushion_and_never_piles_up() {
        let (player, _) = player();
        player.expect([false, true]);
        player.set_voices(&[7]);
        player.play();
        let sound = player.sounds().remove(0);
        let loud = |sound: &Sound| {
            let mut out = [[0.0; 2]; 480];
            sound.mix_into(&mut out, Instant::now());
            out.iter().filter(|moment| moment[0] != 0.0).count()
        };
        player.hear(7, &[[0.5; 2]; 480]);
        assert_eq!(loud(&sound), 0);
        for _ in 0..3 {
            player.hear(7, &[[0.5; 2]; 480]);
        }
        assert_eq!(loud(&sound), 480);
        for _ in 0..200 {
            player.hear(7, &[[0.5; 2]; 480]);
        }
        assert!(
            lock(&player.stage.as_ref().unwrap().0).voices[0].clock.waiting()
                <= LATEST + Duration::from_millis(10)
        );
        player.set_voices(&[]);
        assert!(player.sounds().is_empty());
    }
}
