//! Encoders, decoders, and what goes in and comes out, as scripts see them.

#[allow(dead_code)]
mod common;

use common::Page;

/// Helpers for the scripts of all tests.
const PRELUDE: &str = "<script>
    const log = (...values) => console.log(values.map(String).join(' '));
    const fails = async run => {
        try { await run(); return 'nothing'; } catch (error) { return error.name; }
    };
    const gray = (width, height, extra) => {
        const data = new Uint8Array(width * height * 3 / 2).map((_, at) => at < width * height ? at : 128);
        return new VideoFrame(data, {format: 'I420', codedWidth: width, codedHeight: height,
            timestamp: 0, ...extra});
    };
    const sound = (timestamp, frames = 960, extra) => new AudioData({format: 'f32', sampleRate: 48000,
        numberOfFrames: frames, numberOfChannels: 1, timestamp,
        data: new Float32Array(frames).map((_, at) => Math.sin(at / 10) / 2), ...extra});
    const codec = (Kind, list, name = 'codec') => new Kind({
        output: (...output) => list.push(output), error: error => log(name, error.name)});
    const canvas = (width, height, ...colors) => {
        const canvas = new OffscreenCanvas(width, height);
        const context = canvas.getContext('2d');
        colors.forEach((color, at) => {
            context.fillStyle = color;
            context.fillRect(at * width / colors.length, 0, width / colors.length, height);
        });
        return canvas;
    };
    const pixel = (image, x, y) => {
        const context = new OffscreenCanvas(64, 64).getContext('2d');
        context.drawImage(image, 0, 0);
        return [...context.getImageData(x, y, 1, 1).data].join();
    };
</script>";

/// What a script says that may wait for promises.
fn run_with(source: &str, resources: &[(&str, &str)]) -> String {
    Page::new(PRELUDE, resources)
        .run(&format!("(async () => {{ {source} }})().catch(error => log('failed', error, error.stack))"))
}

fn run(source: &str) -> String {
    run_with(source, &[])
}

#[test]
fn frames_give_back_their_bytes() {
    let said = run("const frame = gray(4, 4, {duration: 7, visibleRect: {x: 2, y: 0, width: 2, height: 4}});
        log(frame.format, frame.codedWidth, frame.displayWidth, frame.timestamp, frame.duration);
        log(frame.visibleRect.x, frame.visibleRect === frame.visibleRect, frame.colorSpace.matrix);
        const to = new Uint8Array(20).fill(9);
        const layout = [{offset: 1, stride: 3}, {offset: 13, stride: 2}, {offset: 17, stride: 1}];
        log(frame.allocationSize(), frame.allocationSize({layout}));
        log(JSON.stringify(await frame.copyTo(to, {layout})), to);
        log(await fails(() => frame.copyTo(new Uint8Array(3))));
        log(await fails(() => frame.copyTo(to, {rect: {x: 1, y: 0, width: 1, height: 1}})));
        log(await fails(() => frame.copyTo(to, {format: 'NV12'})));
        const colors = new Uint8Array(32);
        await frame.copyTo(colors, {format: 'BGRX'});
        log(colors[3], colors[0] === colors[1]);
        const copy = frame.clone();
        frame.close();
        log(frame.format, frame.codedWidth, frame.visibleRect, frame.timestamp, copy.format);
        log(await fails(() => frame.clone()), await fails(() => frame.copyTo(to)));");
    let expected = "I420 2 2 0 7\n0 true bt709\n12 19\n\
        [{\"offset\":1,\"stride\":3},{\"offset\":13,\"stride\":2},{\"offset\":17,\"stride\":1}] \
        9,2,3,9,6,7,9,10,11,9,14,15,9,128,9,128,9,128,128,9\n\
        TypeError\nTypeError\nNotSupportedError\n255 true\nnull 0 null 0 I420\n\
        InvalidStateError InvalidStateError";
    assert_eq!(said, expected);
}

#[test]
fn frames_need_sensible_sizes() {
    let said = run("for (const extra of [{codedWidth: 0}, {displayWidth: 3}, {displayWidth: 0, displayHeight: 1},
            {timestamp: undefined}, {format: 'I421'}, {visibleRect: {x: 0, y: 0, width: 9, height: 1}},
            {visibleRect: {x: 1, y: 0, width: 2, height: 2}}, {codedWidth: 8},
            {layout: [{offset: 0, stride: 1}]}]) {
            log(await fails(() => gray(4, 4, extra)));
        }
        const buffer = new ArrayBuffer(24), init = {format: 'I420', codedWidth: 4, codedHeight: 4, timestamp: 1};
        log(await fails(() => new VideoFrame(buffer, {...init, transfer: [buffer, buffer]})), buffer.byteLength);
        log(new VideoFrame(buffer, {...init, transfer: [buffer]}).codedWidth, buffer.byteLength);
        log(await fails(() => new VideoFrame(new OffscreenCanvas(2, 2))),
            await fails(() => new VideoFrame(new OffscreenCanvas(0, 2), {timestamp: 1})));");
    let errors = "TypeError\n".repeat(9);
    assert_eq!(said, format!("{errors}DataCloneError 24\n4 0\nTypeError InvalidStateError"));
}

#[test]
fn frames_are_drawn_as_they_are_turned() {
    let said = run("const source = canvas(4, 2, 'red', 'blue');
        const frame = new VideoFrame(source, {timestamp: 5, rotation: 90});
        log(frame.format, frame.codedWidth, frame.displayWidth, frame.displayHeight, frame.rotation);
        log(pixel(frame, 0, 0), pixel(frame, 0, 3), pixel(frame, 2, 0));
        const again = new VideoFrame(frame, {rotation: 90, flip: true, alpha: 'discard'});
        log(again.format, again.displayWidth, again.rotation, again.flip, again.timestamp);
        log(pixel(again, 0, 0), pixel(again, 3, 0));
        const large = new VideoFrame(source, {timestamp: 0, displayWidth: 16, displayHeight: 8});
        const bitmap = await createImageBitmap(large);
        log(bitmap.width, bitmap.height, pixel(bitmap, 15, 7), pixel(large, 15, 7), pixel(large, 16, 7));
        large.close();
        log(await fails(() => pixel(large, 0, 0)), await fails(() => createImageBitmap(large)));");
    let expected = "RGBA 4 2 4 90\n255,0,0,255 0,0,255,255 0,0,0,0\nRGBX 4 180 true 5\n\
        255,0,0,255 0,0,255,255\n16 8 0,0,255,255 0,0,255,255 0,0,0,0\n\
        InvalidStateError InvalidStateError";
    assert_eq!(said, expected);
}

#[test]
fn sound_is_copied_in_other_formats() {
    let said = run("const data = new AudioData({format: 's16-planar', sampleRate: 8000, numberOfFrames: 3,
            numberOfChannels: 2, timestamp: -5, data: new Int16Array([0, 16384, -32768, 1, 2, 3])});
        log(data.format, data.duration, data.timestamp, data.numberOfFrames);
        const own = new Int16Array(2), floats = new Float32Array(6);
        data.copyTo(own, {planeIndex: 1, frameOffset: 1});
        data.copyTo(floats, {planeIndex: 0, format: 'f32'});
        log(own, [...floats].map(it => it.toFixed(2)), data.allocationSize({planeIndex: 0, format: 'u8'}));
        log(await fails(() => data.copyTo(own, {planeIndex: 2})),
            await fails(() => data.copyTo(own, {planeIndex: 0, frameOffset: 3})),
            await fails(() => data.copyTo(new Int16Array(1), {planeIndex: 0})));
        data.close();
        log(data.format, data.numberOfFrames, data.timestamp, await fails(() => data.clone()));");
    let expected = "s16-planar 375 -5 3\n2,3 0.00,0.00,0.50,0.00,-1.00,0.00 6\n\
        RangeError RangeError RangeError\nnull 0 -5 InvalidStateError";
    assert_eq!(said, expected);
}

#[test]
fn sound_goes_through_an_encoder_and_a_decoder() {
    let said = run("const chunks = [], sounds = [];
        const encoder = codec(AudioEncoder, chunks);
        encoder.configure({codec: 'opus', sampleRate: 48000, numberOfChannels: 1});
        for (let at = 0; at < 5; at++) encoder.encode(sound(1000 + at * 20000));
        log(encoder.state, encoder.encodeQueueSize);
        await encoder.flush();
        const {decoderConfig} = chunks[0][1];
        log(encoder.encodeQueueSize, chunks.length >= 5, chunks.every(([chunk]) => chunk.type === 'key'));
        log(chunks.slice(0, 3).map(([chunk]) => chunk.timestamp), chunks[0][0].duration);
        log(decoderConfig.codec, decoderConfig.sampleRate, decoderConfig.numberOfChannels,
            new TextDecoder().decode(decoderConfig.description).slice(0, 8), chunks[1][1].decoderConfig);
        const decoder = codec(AudioDecoder, sounds);
        decoder.configure(decoderConfig);
        chunks.forEach(([chunk]) => decoder.decode(chunk));
        await decoder.flush();
        log(sounds.length === chunks.length, sounds[1][0].timestamp, sounds[1][0].format);
        const samples = new Float32Array(960);
        sounds[2][0].copyTo(samples, {planeIndex: 0});
        log(Math.max(...samples) > 0.4);
        encoder.encode(sound(0, 960, {sampleRate: 44100}));
        log(await fails(() => encoder.flush()), encoder.state);");
    let expected = "configured 5\n0 true true\n1000,21000,41000 20000\nopus 48000 1 OpusHead undefined\n\
        true 21000 f32\ntrue\ncodec EncodingError\nEncodingError closed";
    assert_eq!(said, expected);
}

#[test]
fn pictures_go_through_an_encoder_and_a_decoder() {
    let said = run("const chunks = [], frames = [];
        const encoder = codec(VideoEncoder, chunks);
        encoder.configure({codec: 'vp8', width: 32, height: 16, displayWidth: 64, displayHeight: 16,
            scalabilityMode: 'L1T2'});
        const source = canvas(64, 32, 'red', 'blue');
        for (let at = 0; at < 4; at++) {
            encoder.encode(new VideoFrame(source, {timestamp: at, duration: 9, rotation: 180}), {keyFrame: at == 3});
        }
        log(await fails(() => encoder.encode(new VideoFrame(source, {timestamp: 9}))));
        await encoder.flush();
        log(chunks.map(([chunk, {svc}]) => chunk.type + chunk.timestamp + svc.temporalLayerId));
        const {decoderConfig} = chunks[0][1];
        log(decoderConfig.codec, decoderConfig.codedWidth, decoderConfig.displayAspectWidth,
            decoderConfig.rotation, decoderConfig.colorSpace.primaries, chunks[1][1].decoderConfig);
        const decoder = codec(VideoDecoder, frames);
        let told = 0;
        decoder.ondequeue = () => told++;
        decoder.configure(decoderConfig);
        log(await fails(() => decoder.decode(chunks[1][0])));
        chunks.forEach(([chunk]) => decoder.decode(chunk));
        await decoder.flush();
        const [frame] = frames[3];
        log(frames.length, told > 0, frame.timestamp, frame.duration, frame.format, frame.codedWidth,
            frame.displayWidth, frame.displayHeight, frame.rotation);
        const [red,, blue] = pixel(frame, 4, 4).split(',');
        log(red < 40, blue > 200);
        decoder.decode(new EncodedVideoChunk({type: 'key', timestamp: 0, data: new Uint8Array(0)}));
        log(await fails(() => decoder.flush()), decoder.state);");
    let expected = "DataError\nkey00,delta11,delta20,key30\nvp8 32 64 180 bt709 undefined\nDataError\n\
        4 true 3 9 I420 32 64 16 180\ntrue true\ncodec EncodingError\nEncodingError closed";
    assert_eq!(said, expected);
}

#[test]
fn codecs_say_when_they_cannot_work() {
    let said = run("const decoder = codec(VideoDecoder, []);
        const chunk = new EncodedVideoChunk({type: 'key', timestamp: 0, data: new Uint8Array(9)});
        log(decoder.state, await fails(() => decoder.decode(chunk)), await fails(() => decoder.flush()));
        log(await fails(() => decoder.configure({codec: ''})), await fails(() => decoder.configure({codec: 'vp8',
            codedWidth: 0, codedHeight: 2})), decoder.state);
        decoder.configure({codec: 'vp8'});
        decoder.decode(chunk);
        const flushed = fails(() => decoder.flush());
        decoder.reset();
        log(decoder.state, decoder.decodeQueueSize, await flushed);
        decoder.configure({codec: 'junk'});
        log(decoder.state, await fails(() => decoder.flush()), decoder.state);
        log(await fails(() => decoder.configure({codec: 'vp8'})), await fails(() => decoder.close()));
        log(await fails(() => new VideoDecoder({output() {}})), await fails(() => VideoDecoder.isConfigSupported({})));");
    let expected = "unconfigured InvalidStateError InvalidStateError\nTypeError TypeError unconfigured\n\
        unconfigured 0 AbortError\ncodec NotSupportedError\nconfigured NotSupportedError closed\n\
        InvalidStateError InvalidStateError\nTypeError TypeError";
    assert_eq!(said, expected);
}

#[test]
fn scripts_hear_what_is_supported() {
    let said = run("const ask = async (Kind, config) => {
            const said = await Kind.isConfigSupported(config);
            return said.supported + JSON.stringify(said.config);
        };
        const sound = {sampleRate: 48000, numberOfChannels: 2};
        log(await ask(VideoDecoder, {codec: 'vp8', rotation: 90, junk: 1}));
        log(await ask(VideoEncoder, {codec: 'vp8', width: 2, height: 2, bitrate: 9, avc: {format: 'annexb', a: 1}}));
        log(await ask(AudioEncoder, {codec: 'opus', ...sound, opus: {usedtx: true}}));
        for (const codec of ['vp8', 'vp9', 'av01.0.04M.08', 'vp09.00.10.08', 'junk']) {
            log(codec, (await VideoDecoder.isConfigSupported({codec})).supported,
                (await VideoEncoder.isConfigSupported({codec, width: 9, height: 9})).supported);
        }
        for (const codec of ['opus', 'mp3', 'pcm-f32', 'flac', 'junk']) {
            log(codec, (await AudioDecoder.isConfigSupported({codec, ...sound})).supported,
                (await AudioEncoder.isConfigSupported({codec, ...sound})).supported);
        }");
    let expected = "true{\"codec\":\"vp8\",\"hardwareAcceleration\":\"no-preference\",\
        \"optimizeForLatency\":false,\"rotation\":90,\"flip\":false}\n\
        true{\"codec\":\"vp8\",\"width\":2,\"height\":2,\"bitrate\":9,\
        \"hardwareAcceleration\":\"no-preference\",\"alpha\":\"discard\",\"bitrateMode\":\"variable\",\
        \"latencyMode\":\"quality\",\"avc\":{\"format\":\"annexb\"}}\n\
        true{\"codec\":\"opus\",\"sampleRate\":48000,\"numberOfChannels\":2,\"bitrateMode\":\"variable\",\
        \"opus\":{\"format\":\"opus\",\"signal\":\"auto\",\"application\":\"audio\",\"frameDuration\":20000,\
        \"complexity\":5,\"packetlossperc\":0,\"useinbandfec\":false,\"usedtx\":true}}\n\
        vp8 true true\nvp9 false false\nav01.0.04M.08 true false\nvp09.00.10.08 true false\njunk false false\n\
        opus true true\nmp3 true false\npcm-f32 true false\nflac false false\njunk false false";
    assert_eq!(said, expected);
}

#[test]
fn frames_and_sound_go_to_workers() {
    let worker = "onmessage = ({data}) => postMessage([data.frame.codedWidth, data.sound.numberOfFrames,
            data.chunk.byteLength, data.frame instanceof VideoFrame].join());
        onmessageerror = () => postMessage('error');";
    let shared = "onconnect = ({ports: [port]}) => {
            port.onmessage = () => port.postMessage('came'); port.onmessageerror = () => port.postMessage('error');
        }";
    let said = run_with(
        "const frame = gray(4, 4), data = sound(0), other = gray(2, 2);
        const chunk = new EncodedVideoChunk({type: 'key', timestamp: 0, data: new Uint8Array(3)});
        const answer = (target, port, ...message) => new Promise(resolve => {
            port.onmessage = ({data}) => resolve(data);
            port.postMessage(...message);
        });
        const worker = new Worker('w.js');
        log(await answer(worker, worker, {frame, sound: data, chunk}, [frame]));
        log(frame.format, data.format, structuredClone(data).numberOfFrames);
        log(await fails(() => structuredClone(frame)), await fails(() => structuredClone(frame, {transfer: [frame]})));
        log(await fails(() => history.pushState(data, '')));
        const {port} = new SharedWorker('s.js');
        log(await answer(port, port, other), await answer(port, port, chunk), await answer(port, port, 1));",
        &[("w.js", worker), ("s.js", shared)],
    );
    let expected =
        "4,960,3,true\nnull f32 960\nDataCloneError DataCloneError\nDataCloneError\nerror error came";
    assert_eq!(said, expected);
}

#[test]
fn files_of_pictures_are_decoded_frame_by_frame() {
    // Two frames of a pixel each, for 30 and 40 thousandths of a second, which play six times.
    let said = run("const frame = (time, color) => [0x21, 0xf9, 4, 0, time, 0, 0, 0,
            0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, color, 1, 0];
        const gif = [...new TextEncoder().encode('GIF89a'), 1, 0, 1, 0, 0x80, 0, 0, 255, 0, 0, 0, 0, 255,
            0x21, 0xff, 11, ...new TextEncoder().encode('NETSCAPE2.0'), 3, 1, 5, 0, 0,
            ...frame(3, 0x44), ...frame(4, 0x4c)];
        let controller;
        const data = new ReadableStream({start: it => controller = it});
        const decoder = new ImageDecoder({type: 'image/gif', data});
        controller.enqueue(new Uint8Array(gif));
        await decoder.tracks.ready;
        const track = decoder.tracks[0];
        log(decoder.complete, decoder.tracks.length, track.animated, track.frameCount, track.repetitionCount);
        const {image, complete} = await decoder.decode({frameIndex: 1});
        log(complete, image.timestamp, image.duration, image.codedWidth, pixel(image, 0, 0));
        const third = decoder.decode({frameIndex: 2});
        controller.enqueue(new Uint8Array(frame(3, 0x44)));
        log((await third).image.timestamp, pixel((await third).image, 0, 0), track.frameCount);
        const late = fails(() => decoder.decode({frameIndex: 3}));
        decoder.reset();
        log(await late);
        controller.enqueue(new Uint8Array([0x3b]));
        controller.close();
        await decoder.completed;
        log(decoder.complete, await fails(() => decoder.decode({frameIndex: 3})));
        track.selected = false;
        log(decoder.tracks.selectedIndex, decoder.tracks.selectedTrack, await fails(() => decoder.decode()));
        decoder.close();
        log(decoder.type === '', decoder.tracks.length, await fails(() => decoder.decode()));
        const png = await (await canvas(3, 2, 'lime').convertToBlob()).arrayBuffer();
        const still = new ImageDecoder({type: 'image/png', data: png});
        log((await still.decode()).image.duration, still.tracks.selectedTrack.animated);
        const broken = new ImageDecoder({type: 'image/png', data: png.slice(0, 50)});
        await broken.tracks.ready;
        log(await fails(() => broken.decode()), broken.type === '');
        const junk = new ImageDecoder({type: 'junk/type', data: png});
        log(await fails(() => junk.decode()), await fails(() => junk.tracks.ready),
            await ImageDecoder.isTypeSupported('image/svg+xml'), await fails(() => ImageDecoder.isTypeSupported('')));
        log(await fails(() => new ImageDecoder({type: 'image/png', data: new Uint8Array(0)})));");
    let expected = "false 1 true 2 5\ntrue 30000 40000 1 0,0,255,255\n70000 255,0,0,255 3\nAbortError\n\
        true RangeError\n-1 null InvalidStateError\ntrue 0 InvalidStateError\nnull false\n\
        EncodingError true\nNotSupportedError NotSupportedError false TypeError\nTypeError";
    assert_eq!(said, expected);
}
