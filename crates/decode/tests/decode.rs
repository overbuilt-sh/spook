//! Pages and decoders in processes of their own, each in its sandbox, as in the
//! browser.
#![cfg(target_os = "macos")]

use spook_decode::{Decoders, System, serve};
use spook_ipc::{Channel, Error};
use spook_media::{Append, News, Player, Ready, decode_elsewhere, decode_whole};
use std::io;
use std::os::fd::AsFd;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FILM: &[u8] = include_bytes!("../../media/tests/flash-h264-aac.mp4");
const SOUND: &[u8] = include_bytes!("../../media/tests/left-of-six-aac.mp4");
const LIMIT: Duration = Duration::from_secs(20);

fn given() -> Channel {
    Channel::from_handle(io::stdin().as_fd().try_clone_to_owned().unwrap()).unwrap()
}

#[test]
#[ignore = "this is what the other tests start"]
fn be_decoders() {
    spook_sandbox::enter(&[]).unwrap();
    assert!(matches!(serve(given(), System), Error::Closed));
}

#[test]
#[ignore = "this is what the other tests start"]
fn be_pages() {
    spook_sandbox::enter(&[]).unwrap();
    println!("\nalone: {}", decode_whole(SOUND, 48_000.0, 1 << 24).is_ok());
    let given = Mutex::new(Some(given()));
    decode_elsewhere(Box::new(Decoders::new(Box::new(move || given.lock().unwrap().take()))));

    let sound = decode_whole(SOUND, 48_000.0, 1 << 24).unwrap();
    let loud = |channel: &Vec<f32>| channel.iter().any(|value| value.abs() > 0.1);
    println!("\nsound: {:?}", sound.iter().map(loud).collect::<Vec<_>>());

    let (tell, news) = channel();
    let player = Player::new(true, Arc::new(move |new| _ = tell.send(new))).unwrap();
    player.append(0, FILM.to_vec(), Append::default());
    player.finish();
    while news.recv_timeout(LIMIT).unwrap() != News::Ready(Ready::Enough) {}
    let mut light = Vec::new();
    for time in [500_000_000, 1_100_000_000] {
        player.seek(time);
        let start = Instant::now();
        while player.is_seeking() {
            assert!(start.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(2));
        }
        let picture = player.screen().picture(Instant::now()).unwrap();
        let plane = &picture.planes[0];
        light.push(plane.data[plane.stride * (picture.height / 2) + picture.width / 2] > 128);
    }
    println!("\nfilm: {light:?}");
}

fn start(mut command: Command, name: &str, input: Stdio) -> Child {
    command.args([name, "--exact", "--ignored", "--nocapture"]).stdin(input);
    command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

#[test]
fn pages_get_films_and_sound_without_the_system() {
    let (one, two) = std::os::unix::net::UnixStream::pair().unwrap();
    let [one, two] = [one, two].map(|end| Stdio::from(std::os::fd::OwnedFd::from(end)));
    let decoders = start(spook_sandbox::decoders().unwrap(), "be_decoders", one);
    let pages = start(spook_sandbox::command(&[]).unwrap(), "be_pages", two);
    let pages = pages.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&pages.stdout) + String::from_utf8_lossy(&pages.stderr);
    println!("{text}");
    // They end with the pages.
    let decoders = decoders.wait_with_output().unwrap();
    println!("{}", String::from_utf8_lossy(&decoders.stderr));
    assert!(pages.status.success() && decoders.status.success());
    let has = |line: &str| text.lines().any(|one| one == line);
    assert!(has("alone: false"), "pages can decode by themselves");
    assert!(has("sound: [true, false, false, false, false, false]"));
    assert!(has("film: [false, true]"));
}
