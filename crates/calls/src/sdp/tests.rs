use super::*;

const HEAD: &str = "v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n";
const PRINT: &str =
    "19:E2:1C:3B:4B:9F:81:E6:B8:5C:F4:A5:A8:D8:73:04:BB:05:2F:70:9F:04:A9:0E:05:E9:26:33:E8:70:88:A2";

/// An offer as other browsers make it.
fn offer() -> String {
    format!(
        "{HEAD}a=group:BUNDLE 0 1 2\r\na=extmap-allow-mixed\r\na=msid-semantic: WMS\r\n\
         m=audio 9 UDP/TLS/RTP/SAVPF 111 0 126\r\nc=IN IP4 0.0.0.0\r\na=rtcp:9 IN IP4 0.0.0.0\r\n\
         a=candidate:1 1 udp 2113937151 192.0.2.1 58041 typ host\r\n\
         a=ice-ufrag:thC8\r\na=ice-pwd:iXTqDpjVVeUYQgZbGbPpZVnS\r\na=ice-options:trickle\r\n\
         a=fingerprint:SHA-256 {PRINT}\r\na=setup:actpass\r\na=mid:0\r\n\
         a=extmap:1/sendonly urn:ietf:params:rtp-hdrext:ssrc-audio-level\r\na=sendrecv\r\n\
         a=msid:stream track\r\na=rtcp-mux\r\na=rtcp-rsize\r\na=rtpmap:111 opus/48000/2\r\n\
         a=rtcp-fb:111 transport-cc\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n\
         a=rtpmap:126 telephone-event/8000\r\na=ssrc:3570614608 cname:4TOk42mSjXCkVIa6\r\n\
         a=ssrc:3570614608 msid:stream track\r\n\
         m=video 0 UDP/TLS/RTP/SAVPF 96 97\r\na=bundle-only\r\na=ice-ufrag:thC8\r\n\
         a=ice-pwd:iXTqDpjVVeUYQgZbGbPpZVnS\r\na=mid:1\r\na=sendonly\r\na=rtpmap:96 VP8/90000\r\n\
         a=rtcp-fb:* nack pli\r\na=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=96\r\na=rid:hi send\r\na=rid:lo send\r\n\
         a=simulcast:send hi;~lo\r\n\
         m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=ice-ufrag:thC8\r\n\
         a=ice-pwd:iXTqDpjVVeUYQgZbGbPpZVnS\r\na=mid:2\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n"
    )
}

#[test]
fn an_offer_is_understood() {
    let offer = Description::read(&offer()).unwrap();
    assert_eq!((offer.id, offer.version), (4_611_731_400_430_051_336, 2));
    assert_eq!(offer.bundles, [["0", "1", "2"]]);
    let [audio, video, data] = offer.sections.as_slice() else { panic!("three sections") };

    let codecs: Vec<_> = audio.codecs.iter().map(|it| (it.payload, it.name.as_str(), it.channels)).collect();
    assert_eq!(codecs, [(111, "opus", 2), (0, "PCMU", 1), (126, "telephone-event", 1)]);
    assert_eq!(audio.codecs[0].parameters.as_deref(), Some("minptime=10;useinbandfec=1"));
    assert_eq!(audio.sources, [(3_570_614_608, Some("4TOk42mSjXCkVIa6".to_owned()))]);
    assert_eq!(audio.streams, [("stream".to_owned(), Some("track".to_owned()))]);
    assert_eq!((audio.fingerprints[0].algorithm.as_str(), audio.fingerprints[0].bytes[1]), ("sha-256", 0xE2));
    assert_eq!((audio.setup, audio.candidates.len()), (Some(Setup::Either), 1));
    assert_eq!(audio.extensions[0].direction, Some(Direction::Send));

    assert!(video.is_bundle_only && !video.is_rejected);
    assert!(video.codecs.iter().all(|it| it.feedback == ["nack pli"]));
    let layers: Vec<_> = video.layers.iter().map(|it| (it.id.as_str(), it.is_sent, it.is_paused)).collect();
    assert_eq!(layers, [("hi", true, false), ("lo", true, true)]);

    assert_eq!((data.sctp_port, data.max_message), (Some(5000), Some(262_144)));
}

#[test]
fn what_is_written_reads_the_same() {
    let offer = Description::read(&offer()).unwrap();
    let text = offer.to_string();
    assert_eq!(Description::read(&text).unwrap(), offer);
    assert!(text.lines().all(|line| !line.is_empty()));
}

#[test]
fn what_is_said_for_all_counts_for_each() {
    let text = format!(
        "{HEAD}a=ice-ufrag:abcd\r\na=ice-pwd:iXTqDpjVVeUYQgZbGbPpZVnS\r\na=fingerprint:sha-256 {PRINT}\r\n\
         a=setup:active\r\na=recvonly\r\nm=audio 9 UDP/TLS/RTP/SAVPF 0\r\nm=audio 0 UDP/TLS/RTP/SAVPF 0\r\na=sendonly\r\n"
    );
    let read = Description::read(&text).unwrap();
    assert!(
        read.sections.iter().all(|it| it.fragment.as_deref() == Some("abcd") && it.fingerprints.len() == 1)
    );
    assert_eq!(
        (read.sections[0].direction, read.sections[1].direction),
        (Direction::Receive, Direction::Send)
    );
    assert!(!read.sections[0].is_rejected && read.sections[1].is_rejected);
}

#[test]
fn errors_name_the_line() {
    let line = |text: &str| Description::read(text).unwrap_err().line;
    assert_eq!(line(""), 1);
    assert_eq!(line("Invalid SDP"), 1);
    assert_eq!(line("v=0\r\ns=-\r\n"), 2);
    assert_eq!(line(&format!("{HEAD}nonsense\r\n")), 5);
    assert_eq!(line(&format!("{HEAD}\r\n")), 5);
    assert_eq!(line(&format!("{HEAD}m=audio 9 UDP/TLS/RTP/SAVPF 0\r\na=fingerprint:sha-256 19:E2\r\n")), 6);
    assert_eq!(line(&format!("{HEAD}m=audio 9 UDP/TLS/RTP/SAVPF 0\r\na=ice-ufrag:abcd\r\n")), 5);
    assert_eq!(line(&format!("{HEAD}m=audio 9 UDP/TLS/RTP/SAVPF opus\r\n")), 5);
}

#[test]
fn there_are_limits() {
    let section = "m=audio 9 UDP/TLS/RTP/SAVPF 0\r\n";
    assert!(Description::read(&format!("{HEAD}{}", section.repeat(MAX_SECTIONS))).is_ok());
    assert!(Description::read(&format!("{HEAD}{}", section.repeat(MAX_SECTIONS + 1))).is_err());
    assert!(
        Description::read(&format!("{HEAD}{section}{}", "a=msid:s t\r\n".repeat(MAX_ITEMS + 1))).is_err()
    );
    assert!(Description::read(&format!("{HEAD}{}", "a=x\r\n".repeat(MAX_LENGTH / 5))).is_err());
}

/// Nothing that comes in may end in a panic, and what is understood has to survive being written.
#[test]
fn damaged_offers_do_no_harm() {
    let whole = offer().into_bytes();
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % below as u64).unwrap()
    };
    let mut understood = 0;
    for _ in 0..20_000 {
        let mut bytes = whole.clone();
        for _ in 0..=random(3) {
            if bytes.is_empty() {
                break;
            }
            let at = random(bytes.len());
            match random(4) {
                0 => bytes[at] = b" :/=~;*-09azA\r\n\xFF"[random(16)],
                1 => drop(bytes.remove(at)),
                2 => bytes.truncate(at.max(1)),
                _ => {
                    let end = (at + random(40)).min(bytes.len());
                    let piece = bytes[at..end].to_vec();
                    let to = random(bytes.len());
                    bytes.splice(to..to, piece);
                }
            }
        }
        if let Ok(read) = Description::read(&String::from_utf8_lossy(&bytes)) {
            understood += 1;
            // Without codecs there is no right way to write a section, as it has to name one.
            if read.sections.iter().all(|it| it.media == Media::Data || !it.codecs.is_empty()) {
                assert_eq!(Description::read(&read.to_string()).as_ref(), Ok(&read));
            }
        }
    }
    assert!(understood > 1000, "{understood}");
}

#[test]
fn candidates_are_added_to_their_section() {
    let text = "v=0\r\nm=audio 9 X 0\r\na=mid:0\r\nm=video 9 X 0\r\na=mid:1";
    let add = |section, has_all| with_candidates(text, section, &["candidate:1".to_owned()], has_all);
    let first = "v=0\r\nm=audio 9 X 0\r\na=mid:0\r\na=candidate:1\r\nm=video 9 X 0\r\na=mid:1";
    assert_eq!(add(0, false), first);
    assert_eq!(add(1, true), format!("{text}\r\na=candidate:1\r\na=end-of-candidates\r\n"));
    assert_eq!(add(2, true), text);
}
