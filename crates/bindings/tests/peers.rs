//! `RTCPeerConnection`, with both sides in one page and real packets between them.

mod common;

use common::Page;

/// Connects `a` and `b`, which scripts make, and offers again when they need to.
const CONNECT: &str = "
    function connect(a, b) {
        for (const [one, other] of [[a, b], [b, a]])
            one.onicecandidate = ({ candidate }) => other.addIceCandidate(candidate);
    }
    async function agree(a, b) {
        await a.setLocalDescription();
        await b.setRemoteDescription(a.localDescription);
        await b.setLocalDescription();
        await a.setRemoteDescription(b.localDescription);
    }
    const a = new RTCPeerConnection(), b = new RTCPeerConnection();
    connect(a, b);";

fn run(code: &str) -> String {
    Page::new("", &[])
        .run(&format!("{CONNECT}(async () => {{ {code} }})().catch(e => console.log(String(e)))"))
}

#[test]
fn two_pages_send_each_other_messages() {
    let log = run("
        const own = a.createDataChannel('chat', { protocol: 'p', maxRetransmits: 9 });
        console.log(own.readyState, own.id, own.binaryType, a.sctp);
        b.ondatachannel = ({ channel }) => {
            console.log(channel.label, channel.protocol, channel.maxRetransmits, channel.readyState);
            channel.onmessage = ({ data }) => {
                channel.send(typeof data === 'string' ? data + '!' : new Uint8Array([data.byteLength, 7]));
            };
        };
        const heard = [];
        own.onmessage = ({ data }) => {
            heard.push(typeof data === 'string' ? data : new Uint8Array(data).join());
            if (heard.length < 3) return;
            console.log(heard.join(' '), own.bufferedAmount, own.id % 2);
            console.log(a.connectionState, a.sctp.state, a.sctp.maxMessageSize, a.sctp.transport.state);
            const ice = a.sctp.transport.iceTransport, pair = ice.getSelectedCandidatePair();
            console.log(pair === ice.getSelectedCandidatePair(), pair.local.type, pair.remote.type);
            own.close();
            console.log(own.readyState);
        };
        own.onclose = () => console.log(own.readyState);
        own.onopen = () => { own.send('Grüße'); own.send(new Uint8Array(50)); own.send(new Blob(['abc'])) };
        await agree(a, b);
    ");
    assert_eq!(
        log,
        "connecting null arraybuffer null\nchat p 9 open\nGrüße! 50,7 3,7 0 1\n\
         connected connected 65536 connected\ntrue host host\nclosing\nclosed"
    );
}

#[test]
fn addresses_are_no_page_s_business() {
    let log = run("
        a.createDataChannel('');
        const all = [];
        a.onicecandidate = ({ candidate }) => {
            if (candidate?.candidate) return all.push(candidate);
            if (candidate) return;
            const text = JSON.stringify(all) + a.localDescription.sdp;
            console.log(all.length > 0, all.every(it => /^[0-9a-f-]{36}\\.local$/.test(it.address)));
            console.log(all[0].type, all[0].protocol, all[0].component, all[0].sdpMid, all[0].sdpMLineIndex);
            const numbers = text.match(/\\d+\\.\\d+\\.\\d+\\.\\d+/g).filter(it => !/^(0\\.0\\.0\\.0|127\\.0\\.0\\.1)$/.test(it));
            console.log(numbers.length, a.iceGatheringState, a.localDescription.sdp.includes(all[0].candidate));
        };
        await a.setLocalDescription();
    ");
    assert_eq!(log, "true true\nhost udp rtp 0 0\n0 complete true");
}

#[test]
fn the_end_of_one_side_ends_the_channels_of_the_other() {
    let log = run("
        const own = a.createDataChannel('x', { negotiated: true, id: 4 });
        const other = b.createDataChannel('x', { negotiated: true, id: 4 });
        other.onopen = () => a.close();
        own.onclose = () => console.log('never');
        other.onerror = ({ error }) =>
            console.log(error instanceof RTCError, error.name, error.errorDetail, other.readyState);
        other.onclose = () => console.log('closed', own.readyState, a.connectionState);
        await agree(a, b);
    ");
    assert_eq!(log, "true OperationError sctp-failure closed\nclosed closed closed");
}

#[test]
fn a_connection_finds_new_ways() {
    let log = run("
        const own = a.createDataChannel('x');
        const other = new Promise(done => b.ondatachannel = event => done(event.channel));
        const opened = new Promise(done => own.onopen = done);
        await agree(a, b);
        const channel = await other;
        await opened;
        const name = () => a.localDescription.sdp.match(/ice-ufrag:(\\S+)/)[1];
        const before = name();
        a.onnegotiationneeded = async () => {
            await agree(a, b);
            console.log(before !== name(), a.signalingState);
            channel.onmessage = ({ data }) => console.log(data, a.iceConnectionState !== 'failed');
            own.send('still here');
        };
        a.restartIce();
    ");
    assert_eq!(log, "true stable\nstill here true");
}

#[test]
fn wrong_use_is_told() {
    let log = run("
        const fails = async (f) => { try { await f(); console.log('fine') } catch (e) { console.log(e.name) } };
        await fails(() => new RTCPeerConnection({ iceServers: [{ urls: 'http://a.example' }] }));
        await fails(() => new RTCPeerConnection({ iceServers: [{ urls: 'turn:a.example' }] }));
        await fails(() => a.createDataChannel('', { negotiated: true }));
        await fails(() => a.createDataChannel('', { maxRetransmits: 1, maxPacketLifeTime: 1 }));
        await fails(() => a.createAnswer());
        await fails(() => a.addIceCandidate({ candidate: 'x', sdpMid: '0' }));
        await fails(() => a.addIceCandidate({ candidate: 'x' }));
        await fails(() => a.setRemoteDescription({ type: 'offer', sdp: 'nonsense' }));
        a.createDataChannel('');
        const offer = await a.createOffer();
        await fails(() => a.setLocalDescription({ type: 'offer', sdp: offer.sdp.replace('ice-ufrag:', 'ice-ufrag:x') }));
        await fails(() => a.setLocalDescription(offer));
        a.close();
        await fails(() => a.createOffer());
        console.log(a.signalingState, a.iceConnectionState, a.connectionState);
    ");
    assert_eq!(
        log,
        "SyntaxError\nInvalidAccessError\nTypeError\nTypeError\nInvalidStateError\nInvalidStateError\n\
         TypeError\nOperationError\nInvalidModificationError\nfine\nInvalidStateError\nclosed closed closed"
    );
}

#[test]
fn a_policy_turns_calls_off() {
    let html = "<meta http-equiv=Content-Security-Policy content=\"webrtc 'block'\">";
    let log = Page::new(html, &[]).run(&format!(
        "{CONNECT} a.createDataChannel('');
         a.oniceconnectionstatechange = () => console.log(a.iceConnectionState, a.connectionState);
         let count = 0;
         a.addEventListener('icecandidate', ({{ candidate }}) => count += !!candidate?.candidate);
         a.onicegatheringstatechange = () => console.log(a.iceGatheringState, count);
         agree(a, b)"
    ));
    assert_eq!(log, "gathering 0\ncomplete 0\nfailed failed");
}

#[test]
fn an_offer_gives_way_to_that_of_the_other_side() {
    let log = run("
        for (const it of [a, b]) { it.createDataChannel('x'); it.onicecandidate = null }
        await a.setLocalDescription();
        await b.setLocalDescription();
        console.log(a.sctp.state, b.sctp.maxChannels);
        a.onsignalingstatechange = () => console.log(a.signalingState);
        await a.setRemoteDescription(b.localDescription);
        await a.setRemoteDescription({ type: 'rollback' });
        console.log(a.sctp, a.iceGatheringState);
        try { await a.setLocalDescription({ type: 'rollback' }) } catch (error) { console.log(error.name) }
    ");
    assert_eq!(log, "connecting null\nstable\nhave-remote-offer\nstable\nnull new\nInvalidStateError");
}

#[test]
fn wrong_certificates_end_in_failure() {
    let log = run("
        a.createDataChannel('x');
        const ends = [a, b].map(it => new Promise(done => it.onconnectionstatechange = () =>
            it.connectionState === 'failed' && done()));
        await a.setLocalDescription();
        const sdp = a.localDescription.sdp.replace(/(sha-256 )(..:..)/, '$100:00');
        await b.setRemoteDescription({ type: 'offer', sdp });
        await b.setLocalDescription();
        await a.setRemoteDescription(b.localDescription);
        await Promise.all(ends);
        console.log('failed');
    ");
    assert_eq!(log, "failed");
}

#[test]
fn transceivers_follow_offers_and_answers() {
    let log = run("
        const own = a.addTransceiver('audio', { streams: [new MediaStream()] });
        console.log(own.mid, own.direction, own.currentDirection, own.sender.track, own.receiver.track.muted);
        b.ontrack = ({ track, streams, receiver, transceiver }) => {
            console.log(track.kind, track.muted, streams.length, receiver === transceiver.receiver,
                transceiver.direction, b.getTransceivers()[0] === transceiver, Object.isFrozen(streams));
            streams[0].onremovetrack = event => console.log('left', event.track === track);
            track.onmute = () => console.log('mute');
            track.onended = () => console.log('ended');
        };
        await agree(a, b);
        console.log(own.mid, own.currentDirection, b.getTransceivers()[0].currentDirection);
        console.log(own.sender.transport === own.receiver.transport, own.sender.transport.state);
        b.getTransceivers()[0].direction = 'sendrecv';
        await agree(b, a);
        console.log(own.currentDirection);
        own.direction = 'inactive';
        await agree(a, b);
        console.log(own.currentDirection);
        own.stop();
        console.log(own.direction, own.currentDirection, own.receiver.track.readyState);
        await agree(a, b);
        console.log(own.currentDirection, own.mid, a.getTransceivers().length, b.getSenders().length);
    ");
    assert_eq!(
        log,
        "null sendrecv null null true\naudio true 1 true recvonly true true\n0 sendonly recvonly\n\
         true new\nsendrecv\nleft true\ninactive\nstopped inactive live\nended\nstopped null 0 0"
    );
}

#[test]
fn parameters_and_codecs_can_be_read_and_set() {
    let log = run("
        const fails = async (f) => { try { await f(); console.log('fine') } catch (e) { console.log(e.name) } };
        const { sender, receiver } = a.addTransceiver('audio', { sendEncodings: [{ maxBitrate: 20000 }] });
        const parameters = sender.getParameters();
        console.log(parameters.encodings.length, parameters.encodings[0].maxBitrate, parameters.codecs.length);
        parameters.encodings[0].active = false;
        await fails(() => sender.setParameters(parameters));
        await fails(() => sender.setParameters(parameters));
        console.log(sender.getParameters().encodings[0].active);
        await fails(() => sender.setParameters({ ...sender.getParameters(), transactionId: 'x' }));
        await fails(() => a.addTransceiver('video', { sendEncodings: [{ scaleResolutionDownBy: 0.5 }] }));
        await fails(() => a.addTransceiver('smell'));
        await fails(() => sender.replaceTrack(null));
        await fails(() => sender.replaceTrack(receiver.track));
        await fails(() => a.addTrack(receiver.track));
        await fails(() => { receiver.jitterBufferTarget = 5000 });
        const { codecs } = RTCRtpSender.getCapabilities('audio');
        console.log(codecs.map(it => `${it.mimeType} ${it.clockRate} ${it.channels}`).join());
        await fails(() => a.getTransceivers()[0].setCodecPreferences(codecs));
        await fails(() => a.getTransceivers()[0].setCodecPreferences([{ mimeType: 'audio/x', clockRate: 1 }]));
        await agree(a, b);
        console.log(receiver.getParameters().codecs[0].payloadType, sender.getParameters().rtcp.cname.length);
        b.onicecandidate = null;
        a.close();
        console.log(receiver.track.readyState, a.getSenders().length, a.getTransceivers()[0].direction);
    ");
    assert_eq!(
        log,
        "1 20000 0\nfine\nInvalidStateError\nfalse\nInvalidModificationError\nRangeError\nTypeError\n\
         fine\nfine\nInvalidAccessError\nRangeError\naudio/opus 48000 2\nfine\nInvalidModificationError\n\
         111 16\nended 0 stopped"
    );
}
