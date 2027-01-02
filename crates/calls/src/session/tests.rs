use super::*;
use crate::sdp::Setup;
use std::cell::Cell;

thread_local!(static NUMBER: Cell<u32> = const { Cell::new(1000) });

/// Different ones each time, which is all that counts here.
fn fresh() -> Credentials {
    thread_local!(static COUNT: Cell<u32> = const { Cell::new(0) });
    COUNT.set(COUNT.get() + 1);
    Credentials { fragment: format!("name{}", COUNT.get()), password: format!("{:024}", COUNT.get()) }
}

fn side() -> Session {
    Session::new(Identity {
        id: 7,
        source_name: "someone".to_owned(),
        fingerprint: Fingerprint { algorithm: "sha-256".to_owned(), bytes: vec![7; 32] },
        fresh,
        number: || NUMBER.with(|it| it.replace(it.get() + 1)),
        abilities: Abilities::new(false),
        max_message: 262_144,
    })
}

fn add_track(side: &mut Session, media: Media, stream: &str) -> u32 {
    let key = side.add(media, Direction::Both, vec![stream.to_owned()], "track".to_owned());
    side.transceiver_mut(key).unwrap().is_from_track = true;
    key
}

/// One offer and its answer. Gives what both have to tell scripts.
fn exchange(one: &mut Session, other: &mut Session) -> (Vec<Change>, Vec<Change>) {
    let offer = one.create_offer(false).unwrap();
    let mut first = one.set_local(Kind::Offer, &offer).unwrap();
    let mut second = other.set_remote(Kind::Offer, &offer).unwrap();
    let answer = other.create_answer().unwrap();
    second.extend(other.set_local(Kind::Answer, &answer).unwrap());
    first.extend(one.set_remote(Kind::Answer, &answer).unwrap());
    assert_eq!((one.state(), other.state()), (Signaling::Stable, Signaling::Stable));
    (first, second)
}

#[test]
fn both_sides_agree() {
    let (mut one, mut other) = (side(), side());
    let sound = add_track(&mut one, Media::Audio, "stream");
    one.want_data();
    assert!(one.needs_negotiation());
    let (first, second) = exchange(&mut one, &mut other);
    assert_eq!(first, []);
    assert_eq!(second, [Change::Added(1), Change::Receives(1)]);
    assert!(!one.needs_negotiation() && !other.needs_negotiation());

    assert_eq!(one.transceiver(sound).unwrap().current, Some(Direction::Send));
    let theirs = &other.transceivers()[0];
    assert_eq!((theirs.current, theirs.mid.as_deref()), (Some(Direction::Receive), Some("0")));
    assert_eq!(theirs.remote_streams, ["stream"]);
    let answer = &other.current_local.as_ref().unwrap().description;
    assert!(answer.sections.iter().all(|it| it.setup == Some(Setup::Active) && !it.is_rejected));
    assert_eq!(answer.bundles, [["0", "1"]]);
}

#[test]
fn a_track_of_the_other_side_uses_the_same_section() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Video, "a");
    add_track(&mut other, Media::Video, "b");
    let (first, second) = exchange(&mut one, &mut other);
    assert_eq!((first, second), (vec![Change::Receives(1)], vec![Change::Receives(1)]));
    assert_eq!(one.transceivers()[0].current, Some(Direction::Both));
}

#[test]
fn what_ends_is_told() {
    let (mut one, mut other) = (side(), side());
    let key = add_track(&mut one, Media::Audio, "a");
    exchange(&mut one, &mut other);
    one.transceiver_mut(key).unwrap().direction = Direction::Neither;
    assert!(one.needs_negotiation());
    assert_eq!(exchange(&mut one, &mut other).1, [Change::Ends(1)]);
    one.transceiver_mut(key).unwrap().direction = Direction::Both;
    assert_eq!(exchange(&mut one, &mut other).1, [Change::Receives(1)]);
}

#[test]
fn the_place_of_a_stopped_one_is_used_again() {
    let (mut one, mut other) = (side(), side());
    let key = add_track(&mut one, Media::Audio, "a");
    add_track(&mut one, Media::Video, "a");
    exchange(&mut one, &mut other);
    one.stop(key);
    assert!(one.needs_negotiation());
    let (first, second) = exchange(&mut one, &mut other);
    assert_eq!(first, [Change::Stopped(1)]);
    assert_eq!(second, [Change::Ends(1), Change::Stopped(1)]);
    assert_eq!((one.transceivers().len(), other.transceivers().len()), (1, 1));

    add_track(&mut one, Media::Video, "b");
    exchange(&mut one, &mut other);
    let mids: Vec<_> = one
        .current_local
        .as_ref()
        .unwrap()
        .description
        .sections
        .iter()
        .map(|it| it.mid.clone().unwrap())
        .collect();
    assert_eq!(mids, ["2", "1"]);
}

#[test]
fn offers_can_be_taken_back() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "a");
    let offer = one.create_offer(false).unwrap();
    one.set_local(Kind::Offer, "").unwrap();
    assert_eq!(one.set_local(Kind::Rollback, ""), Ok(vec![]));
    assert_eq!((one.state(), one.transceivers()[0].mid.as_ref()), (Signaling::Stable, None));
    assert!(matches!(one.set_local(Kind::Rollback, ""), Err(Fault::State(_))));

    other.set_remote(Kind::Offer, &offer).unwrap();
    assert_eq!(other.set_remote(Kind::Rollback, ""), Ok(vec![Change::Ends(1), Change::Removed(1)]));
    assert!(other.transceivers().is_empty() && other.remote().is_none());
}

#[test]
fn whoever_gives_way_takes_the_other_offer() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "a");
    add_track(&mut other, Media::Video, "b");
    one.set_local(Kind::Offer, "").unwrap();
    other.set_local(Kind::Offer, "").unwrap();
    let offer = one.local().unwrap().description.to_string();
    other.set_remote(Kind::Offer, &offer).unwrap();
    other.set_local(Kind::Answer, "").unwrap();
    one.set_remote(Kind::Answer, &other.local().unwrap().description.to_string()).unwrap();
    assert!(!one.needs_negotiation() && other.needs_negotiation());
    exchange(&mut other, &mut one);
    assert_eq!((one.transceivers().len(), other.transceivers().len()), (2, 2));
}

#[test]
fn new_ways_need_new_names() {
    let (mut one, mut other) = (side(), side());
    one.want_data();
    exchange(&mut one, &mut other);
    let (first, second) = (one.credentials().clone(), other.credentials().clone());
    exchange(&mut one, &mut other);
    assert_eq!((one.credentials(), other.credentials()), (&first, &second));
    one.restart();
    assert!(one.needs_negotiation());
    exchange(&mut one, &mut other);
    assert!(!one.needs_negotiation());
    assert!(one.credentials() != &first && other.credentials() != &second);
}

#[test]
fn what_does_not_fit_is_refused() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "a");
    assert!(matches!(one.create_answer(), Err(Fault::State(_))));
    assert!(matches!(one.set_remote(Kind::Answer, ""), Err(Fault::State(_))));
    assert!(matches!(one.set_remote(Kind::Offer, "nonsense"), Err(Fault::Syntax(_))));
    let offer = one.create_offer(false).unwrap();
    for (old, new) in [
        ("a=ice-ufrag:name", "a=ice-ufrag:other"),
        ("a=mid:0", "a=mid:7"),
        ("a=fingerprint:sha-256 07", "a=fingerprint:sha-256 08"),
        ("opus/48000", "other/48000"),
        ("a=rtcp-mux\r\n", ""),
    ] {
        assert!(offer.contains(old), "{old}: {offer}");
        assert_eq!(one.set_local(Kind::Offer, &offer.replace(old, new)), Err(Fault::Modified), "{old}");
    }
    one.set_local(Kind::Offer, &offer).unwrap();

    let without =
        |start: &str| offer.split_inclusive('\n').filter(|it| !it.starts_with(start)).collect::<String>();
    for start in ["a=fingerprint", "a=rtcp-mux"] {
        assert!(matches!(other.set_remote(Kind::Offer, &without(start)), Err(Fault::Access(_))), "{start}");
    }
    assert_eq!(other.state(), Signaling::Stable);
    other.set_remote(Kind::Offer, &offer).unwrap();
    other.set_local(Kind::Answer, "").unwrap();
    let answer = other.local().unwrap().description.to_string();
    assert!(matches!(
        one.set_remote(Kind::Answer, &answer.replace("a=mid:0", "a=mid:9")),
        Err(Fault::Access(_))
    ));
    one.set_remote(Kind::Answer, &answer).unwrap();
}

#[test]
fn nothing_in_common_rejects_only_that_section() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Video, "a");
    one.want_data();
    let offer = one.create_offer(false).unwrap().replace("VP8", "AV2");
    other.set_remote(Kind::Offer, &offer).unwrap();
    let answer = other.create_answer().unwrap();
    let answer = Description::read(&answer).unwrap();
    assert_eq!(answer.sections.iter().map(|it| it.is_rejected).collect::<Vec<_>>(), [true, false]);
    assert_eq!(answer.bundles, [["1"]]);
}

#[test]
fn who_answers_stays_the_same_until_ice_starts_again() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "stream");
    exchange(&mut one, &mut other);
    let (known, strange) =
        (format!("sha-256 {}", ["07"; 32].join(":")), format!("sha-256 {}", ["08"; 32].join(":")));
    let offer = one.create_offer(false).unwrap();
    assert!(offer.contains(&known));
    let changed = offer.replace(&known, &strange);
    assert!(matches!(other.set_remote(Kind::Offer, &changed), Err(Fault::Access(_))));
    // With new names, it may be somebody else, and both have new ones then.
    other.restart();
    assert!(other.needs_negotiation());
    let changed = one.create_offer(true).unwrap().replace(&known, &strange);
    other.set_remote(Kind::Offer, &changed).unwrap();
    let answer = other.create_answer().unwrap();
    other.set_local(Kind::Answer, &answer).unwrap();
    assert!(!other.needs_negotiation());
}

#[test]
fn an_offer_fits_again_after_that_of_the_other_side_is_taken_back() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "one");
    add_track(&mut other, Media::Video, "other");
    let (own, theirs) = (one.create_offer(false).unwrap(), other.create_offer(false).unwrap());
    one.set_remote(Kind::Offer, &theirs).unwrap();
    one.create_answer().unwrap();
    one.set_remote(Kind::Rollback, "").unwrap();
    one.set_local(Kind::Offer, &own).unwrap();
    other.set_remote(Kind::Offer, &own).unwrap();
}

#[test]
fn who_begins_stays_the_same() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "stream");
    let setup = |it: &Session| it.current_local.as_ref().unwrap().description.sections[0].setup;
    exchange(&mut one, &mut other);
    assert_eq!(setup(&other), Some(Setup::Active));
    for _ in 0..2 {
        exchange(&mut other, &mut one);
        assert_eq!(setup(&one), Some(Setup::Passive));
    }
    exchange(&mut one, &mut other);
    assert_eq!(setup(&other), Some(Setup::Active));
}

/// Pages change the text, as there was no other way for long.
#[test]
fn scripts_can_edit_what_this_side_says() {
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Audio, "a");
    let offer = one.create_offer(false).unwrap();
    let edited = offer.replace("useinbandfec=1", "useinbandfec=1;stereo=1").replace("sendrecv", "sendonly");
    assert_ne!(edited, offer);
    one.set_local(Kind::Offer, &edited).unwrap();
    assert_eq!(&*one.local().unwrap().text, edited);
    other.set_remote(Kind::Offer, &edited).unwrap();

    // A first answer that wants nothing yet, and then the last one.
    let answer = other.create_answer().unwrap();
    let first = answer.replace("recvonly", "inactive");
    assert_ne!(first, answer);
    other.set_local(Kind::Pranswer, &first).unwrap();
    one.set_remote(Kind::Pranswer, &first).unwrap();
    assert_eq!(one.transceivers()[0].current, Some(Direction::Neither));
    let last = other.create_answer().unwrap();
    other.set_local(Kind::Answer, &last).unwrap();
    one.set_remote(Kind::Answer, &last).unwrap();
    assert_eq!(one.transceivers()[0].current, Some(Direction::Send));
    // It cannot send more than it said.
    let offer = other.create_offer(false).unwrap().replace("recvonly", "sendrecv");
    assert_eq!(other.set_local(Kind::Offer, &offer), Err(Fault::Modified));
}

#[test]
fn numbers_of_extensions_keep_what_they_mean() {
    let uris = |side: &Session, at: usize| {
        let section = &side.local().unwrap().description.sections[at];
        section.extensions.iter().map(|it| (it.id, it.uri.clone())).collect::<Vec<_>>()
    };
    // As Firefox has them.
    let swapped = |text: &str| {
        let text = text.replace("a=extmap:3 ", "a=extmap:x ").replace("a=extmap:4 ", "a=extmap:3 ");
        text.replace("a=extmap:x ", "a=extmap:7 ")
    };
    // With data alone, the usual ones count, and others that come later are left out.
    let (mut one, mut other) = (side(), side());
    one.want_data();
    exchange(&mut one, &mut other);
    other.numbers();
    add_track(&mut one, Media::Video, "a");
    let offer = swapped(&one.create_offer(false).unwrap());
    other.set_remote(Kind::Offer, &offer).unwrap();
    let answer = other.create_answer().unwrap();
    other.set_local(Kind::Answer, &answer).unwrap();
    assert_eq!(uris(&other, 1).iter().map(|it| it.0).collect::<Vec<_>>(), [2]);

    // If they came first, all later sections have them too.
    let (mut one, mut other) = (side(), side());
    add_track(&mut one, Media::Video, "a");
    other.set_remote(Kind::Offer, &swapped(&one.create_offer(false).unwrap())).unwrap();
    let answer = other.create_answer().unwrap();
    other.set_local(Kind::Answer, &answer).unwrap();
    other.numbers();
    let first = uris(&other, 0);
    assert_eq!(first.iter().map(|it| it.0).collect::<Vec<_>>(), [2, 7, 3]);
    add_track(&mut other, Media::Video, "b");
    add_track(&mut other, Media::Video, "c");
    let offer = other.create_offer(false).unwrap();
    other.set_local(Kind::Offer, &offer).unwrap();
    assert_eq!(uris(&other, 1), first);
}
