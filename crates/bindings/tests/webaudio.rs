//! Web Audio as scripts see it. What the nodes do with samples is tested in
//! `spook-webaudio`.

#[allow(dead_code)]
mod common;

use common::Page;
use spook_bindings::Rest;
use spook_bindings::input::{self, Key};
use std::time::{Duration, Instant};

/// Helpers for the scripts of all tests.
const PRELUDE: &str = "<script>
    const log = (...values) => console.log(values.map(String).join(' '));
    const offline = (channels, length) => new OfflineAudioContext(channels, length, 8192);
    const fails = async run => {
        try { await run(); return 'nothing'; } catch (error) { return error.name; }
    };
    const one = (context, value = 1) => {
        const source = new ConstantSourceNode(context, {offset: value});
        source.start();
        return source;
    };
</script>";

fn page() -> Page {
    Page::new(PRELUDE, &[])
}

/// What a script says that may wait for promises.
fn run(source: &str) -> String {
    page().run(&format!("(async () => {{ {source} }})().catch(error => log('failed', error))"))
}

#[test]
fn offline_contexts_render_exactly() {
    let said = run("const context = offline(2, 300);
        const gain = new GainNode(context, {gain: 0.5});
        const {destination} = context;
        log(one(context, 3).connect(gain) === gain, gain.connect(destination) === destination);
        context.onstatechange = () => log(context.state);
        context.oncomplete = event => log('complete', event.renderedBuffer.length);
        const promise = context.startRendering();
        log(context.state, context.length);
        const buffer = await promise;
        log(context.state, buffer.numberOfChannels, buffer.length, buffer.sampleRate);
        log(buffer.getChannelData(1).every(sample => sample === 1.5), context.currentTime * 8192);
        log(await fails(() => context.startRendering()));");
    let expected = "true true\nrunning 300\nrunning\nclosed 2 300 8192\ntrue 384\nInvalidStateError\nclosed\n\
        complete 300";
    assert_eq!(said, expected);
}

#[test]
fn parameters_follow_their_events() {
    let said = run("const context = offline(1, 8);
        const source = one(context);
        const {offset} = source;
        log(offset === source.offset, offset.value, offset.defaultValue, offset.automationRate);
        source.connect(context.destination);
        log(offset.setValueAtTime(0, 0).linearRampToValueAtTime(4, 4 / 8192) === offset);
        offset.setValueCurveAtTime([8, 6], 5 / 8192, 2 / 8192);
        log(await fails(() => offset.setValueAtTime(1, 6 / 8192)));
        log(await fails(() => offset.setValueAtTime(1, -1)), await fails(() => offset.value = NaN));
        log((await context.startRendering()).getChannelData(0));");
    assert_eq!(said, "true 1 1 a-rate\ntrue\nNotSupportedError\nRangeError TypeError\n0,1,2,3,4,8,7,6");
}

#[test]
fn graphs_change_while_rendering_is_suspended() {
    let said = run("const context = offline(1, 512);
        const source = one(context);
        context.suspend(200 / 8192).then(() => {
            log(context.state, context.currentTime * 8192);
            source.connect(context.destination);
            context.resume();
        });
        log(await fails(() => context.suspend(250 / 8192)), await fails(() => context.suspend(1)));
        log(await fails(() => context.suspend(-1)), await fails(() => context.resume()));
        const samples = (await context.startRendering()).getChannelData(0);
        log(samples.indexOf(1), samples.lastIndexOf(0));");
    let expected = "InvalidStateError InvalidStateError\nInvalidStateError InvalidStateError\n\
        suspended 256\n256 255";
    assert_eq!(said, expected);
}

#[test]
fn long_renderings_come_in_parts_and_can_be_closed() {
    let said = run("const context = new OfflineAudioContext({sampleRate: 8192, renderSizeHint: 100});
        log(context.length, context.renderQuantumSize, context.destination.channelCount);
        one(context).connect(context.destination);
        const parts = await Promise.all([context.startRendering(150), context.startRendering()]);
        log(parts.map(part => part.length), context.state);
        const late = context.startRendering(1e6);
        const suspended = context.suspend(1000);
        const closed = context.close();
        log(await fails(() => late), await fails(() => suspended));
        await closed;
        log(context.state, await fails(() => context.close()));");
    let expected = "null 100 1\n200,100 running\nAbortError InvalidStateError\nclosed InvalidStateError";
    assert_eq!(said, expected);
}

#[test]
fn buffers_keep_what_is_played() {
    let said = run("const context = offline(1, 4);
        const buffer = new AudioBuffer({length: 4, sampleRate: 8192});
        const data = buffer.getChannelData(0);
        log(data === buffer.getChannelData(0), buffer.duration * 8192, data);
        buffer.copyToChannel(new Float32Array([1, 2, 3]), 0, 1);
        const part = new Float32Array(2);
        buffer.copyFromChannel(part, 0, 2);
        log(data, part);
        const source = new AudioBufferSourceNode(context, {buffer});
        source.connect(context.destination);
        source.onended = () => log('ended');
        source.start();
        // Whoever still has the array cannot change the sound any more.
        log(data.length, buffer.getChannelData(0) === data);
        buffer.getChannelData(0)[1] = 9;
        log(await fails(() => source.buffer = buffer), await fails(() => source.start()));
        log(await fails(() => source.buffer = {}), await fails(() => buffer.getChannelData(2)));
        log((await context.startRendering()).getChannelData(0), buffer.getChannelData(0));");
    let expected = "true 4 0,0,0,0\n0,1,2,3 2,3\n0 false\nInvalidStateError InvalidStateError\n\
        TypeError IndexSizeError\nended\n0,1,2,3 0,9,2,3";
    assert_eq!(said, expected);
}

#[test]
fn nodes_say_what_they_are() {
    let said = run("const context = offline(1, 1);
        const tell = node => log(node.constructor.name, node.numberOfInputs, node.numberOfOutputs,
            node.channelCount, node.channelCountMode, node.channelInterpretation, node.context === context);
        for (const name of ['Analyser', 'BiquadFilter', 'BufferSource', 'ChannelMerger', 'ChannelSplitter',
            'ConstantSource', 'Convolver', 'Delay', 'DynamicsCompressor', 'Gain', 'Oscillator', 'Panner',
            'ScriptProcessor', 'StereoPanner', 'WaveShaper']) tell(context['create' + name]());
        tell(context.createIIRFilter([1], [1]));
        tell(context.destination);
        log(await fails(() => new GainNode({})), await fails(() => new AudioNode(context)));
        log(await fails(() => new GainNode(context, {channelCount: 0})));
        log(await fails(() => context.createGain().connect(offline(1, 1).destination)));
        log(await fails(() => context.createGain().connect(context.destination, 1)));
        log(await fails(() => context.createGain().disconnect(context.destination)));");
    let expected = "AnalyserNode 1 1 2 max speakers true
BiquadFilterNode 1 1 2 max speakers true
AudioBufferSourceNode 0 1 2 max speakers true
ChannelMergerNode 6 1 1 explicit speakers true
ChannelSplitterNode 1 6 6 explicit discrete true
ConstantSourceNode 0 1 2 max speakers true
ConvolverNode 1 1 2 clamped-max speakers true
DelayNode 1 1 2 max speakers true
DynamicsCompressorNode 1 1 2 clamped-max speakers true
GainNode 1 1 2 max speakers true
OscillatorNode 0 1 2 max speakers true
PannerNode 1 1 2 clamped-max speakers true
ScriptProcessorNode 1 1 2 explicit speakers true
StereoPannerNode 1 1 2 clamped-max speakers true
WaveShaperNode 1 1 2 max speakers true
IIRFilterNode 1 1 2 max speakers true
AudioDestinationNode 1 1 1 explicit speakers true
TypeError TypeError
NotSupportedError
InvalidAccessError
IndexSizeError
InvalidAccessError";
    assert_eq!(said, expected);
}

#[test]
fn only_what_works_is_there() {
    let mut page = page();
    let missing = "['MediaStreamAudioSourceNode', 'MediaStreamAudioDestinationNode', 'AudioSinkInfo', \
        'AudioWorkletGlobalScope', 'AudioWorkletProcessor', 'WorkletGlobalScope']";
    assert_eq!(page.eval(&format!("{missing}.filter(name => name in window)")), "");
    assert_eq!(page.eval("'setSinkId' in AudioContext.prototype"), "false");
}

#[test]
fn script_processors_make_sound_a_buffer_later() {
    let said = run("const context = offline(1, 768);
        const script = context.createScriptProcessor(256, 1, 1);
        script.onaudioprocess = ({playbackTime, inputBuffer, outputBuffer}) => {
            log(playbackTime * 8192, inputBuffer.getChannelData(0)[255]);
            outputBuffer.getChannelData(0).fill(playbackTime * 8192);
        };
        one(context, 7).connect(script).connect(context.destination);
        const samples = (await context.startRendering()).getChannelData(0);
        log(samples[255], samples[256], samples[511], samples[512]);");
    // Rendering waits for each answer, so the page never comes too late.
    assert_eq!(said, "512 7\n768 7\n1024 7\n0 512 512 768");
}

#[test]
fn analysers_and_filters_tell_what_they_know() {
    let said = run("const context = offline(1, 2048);
        const analyser = new AnalyserNode(context, {fftSize: 32, smoothingTimeConstant: 0});
        one(context, 0.5).connect(analyser);
        await context.startRendering();
        const samples = new Uint8Array(3), loud = new Float32Array(17);
        analyser.getByteTimeDomainData(samples);
        analyser.getFloatFrequencyData(loud);
        log(samples, analyser.frequencyBinCount, loud[0] > -20, loud[16]);
        const filter = new BiquadFilterNode(offline(1, 1), {type: 'highpass'});
        const sizes = new Float32Array(2), angles = new Float32Array(2);
        filter.getFrequencyResponse(new Float32Array([0, 5000]), sizes, angles);
        log(sizes[0], sizes[1]);
        log(await fails(() => filter.getFrequencyResponse(sizes, sizes, new Float32Array(1))));
        filter.type = 'nothing';
        log(filter.type, await fails(() => analyser.fftSize = 33));");
    assert_eq!(said, "192,192,192 16 true 0\n0 NaN\nInvalidAccessError\nhighpass IndexSizeError");
}

#[test]
fn pages_cannot_ask_for_too_much() {
    let said = run("log(await fails(() => offline(33, 1)), await fails(() => offline(1, 0)));
        log(await fails(() => new AudioBuffer({length: 2 ** 31, sampleRate: 8192})));
        const context = new OfflineAudioContext(32, 2 ** 32 - 1, 8192);
        log(await fails(() => context.startRendering()));
        const nodes = [];
        log(await fails(() => { for (;;) nodes.push(context.createGain()); }), nodes.length);
        log(await fails(() => new OfflineAudioContext({sampleRate: 8192, renderSizeHint: 49153})));");
    let expected = "NotSupportedError NotSupportedError\nNotSupportedError\nNotSupportedError\n\
        NotSupportedError 32766\nNotSupportedError";
    assert_eq!(said, expected);
}

#[test]
fn unreachable_nodes_are_collected_but_not_what_plays() {
    let mut page = page();
    page.run(
        "context = offline(1, 81920);
        (() => {
            const quiet = context.createGain();
            one(context).connect(context.destination);
            nodes = [quiet, one(context), context.createBufferSource()].map(node => new WeakRef(node));
            const buffer = new AudioBuffer({length: 1, sampleRate: 8192});
            const source = new AudioBufferSourceNode(context, {buffer});
            source.onended = () => log('ended');
            source.start(9);
        })();",
    );
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    // What was started may still have to tell that it ended.
    assert_eq!(page.eval("nodes.map(node => node.deref() === undefined)"), "true,false,true");
    let said = page.run(
        "context.startRendering().then(buffer => {
            const samples = buffer.getChannelData(0);
            log(samples[0], samples[81919]);
        })",
    );
    assert_eq!(said, "ended\n1 1");
}

#[test]
fn contexts_end_with_their_document() {
    let mut page = Page::new(&format!("{PRELUDE}<iframe></iframe>"), &[]);
    let said = page.run(
        "(async () => {
            const frame = document.querySelector('iframe');
            const context = new frame.contentWindow.OfflineAudioContext(1, 1, 8192);
            const Kind = frame.contentWindow.OfflineAudioContext;
            const {DOMException} = frame.contentWindow;
            log(context.state);
            frame.remove();
            log(context.state);
            const error = await context.startRendering().catch(error => error);
            log(error.name, error instanceof DOMException, await fails(() => new Kind(1, 1, 8192)));
        })()",
    );
    assert_eq!(said, "suspended\nclosed\nInvalidStateError true InvalidStateError");
}

#[test]
fn files_are_decoded_at_the_rate_of_the_context() {
    let said = run("const file = samples => {
            const data = new DataView(new ArrayBuffer(44 + samples.length * 2));
            const text = (at, word) => [...word].forEach((c, i) => data.setUint8(at + i, c.charCodeAt(0)));
            text(0, 'RIFF'), text(8, 'WAVEfmt '), text(36, 'data');
            data.setUint32(4, 36 + samples.length * 2, true), data.setUint32(16, 16, true);
            data.setUint16(20, 1, true), data.setUint16(22, 1, true), data.setUint32(24, 8192, true);
            data.setUint32(28, 16384, true), data.setUint16(32, 2, true), data.setUint16(34, 16, true);
            data.setUint32(40, samples.length * 2, true);
            samples.forEach((sample, index) => data.setInt16(44 + index * 2, sample, true));
            return data.buffer;
        };
        const context = offline(1, 1), bytes = file([0, 16384, -16384, 0]);
        const promise = context.decodeAudioData(bytes, buffer => log('callback', buffer.length));
        log(bytes.byteLength, await fails(() => context.decodeAudioData(bytes)));
        const buffer = await promise;
        log(buffer.numberOfChannels, buffer.sampleRate, buffer.getChannelData(0));
        const faster = new OfflineAudioContext(1, 1, 16384);
        log((await faster.decodeAudioData(file(Array(100).fill(0)))).length);
        const told = error => log('callback', error.name);
        log(await fails(() => context.decodeAudioData(new ArrayBuffer(9), null, told)));
        log(await fails(() => context.decodeAudioData({})));");
    let mut lines: Vec<&str> = said.lines().collect();
    // Which of the callback and the promise comes first is up to the promise.
    lines.sort_unstable();
    let expected = [
        "0 DataCloneError",
        "1 8192 0,0.5,-0.5,0",
        "200",
        "EncodingError",
        "TypeError",
        "callback 4",
        "callback EncodingError",
    ];
    assert_eq!(lines, expected);
}

/// Runs a script until it says something, which other threads have a part in.
fn run_until(page: &mut Page, source: &str, last: &str) -> String {
    page.run(&format!("(async () => {{ {source} }})().catch(error => log('failed', error))"));
    let end = Instant::now() + Duration::from_secs(60);
    while !page.log().ends_with(last) {
        assert!(Instant::now() < end, "it only says {:?}", page.log());
        std::thread::sleep(Duration::from_millis(2));
        page.settle();
    }
    page.log()
}

#[test]
fn audio_contexts_run_suspend_and_close() {
    let mut page = page();
    let source = "const context = new AudioContext();
        log(context.state, context.sampleRate, context.renderQuantumSize, context.baseLatency > 0);
        await new Promise(resolve => context.onstatechange = resolve);
        log(context.state, context.destination.maxChannelCount);
        const source = one(context);
        source.connect(context.destination);
        source.stop(0.02);
        await new Promise(resolve => source.onended = resolve);
        const {contextTime, performanceTime} = context.getOutputTimestamp();
        log(context.currentTime >= 0.02, contextTime <= context.currentTime, performanceTime > 0);
        const suspended = context.suspend();
        log(context.state);
        await suspended;
        const time = context.currentTime;
        await new Promise(resolve => setTimeout(resolve, 20));
        log(context.state, context.currentTime === time);
        await context.resume();
        log(context.state);
        await context.close();
        log(context.state, await fails(() => context.resume()), await fails(() => context.close()));
        log('done');";
    let expected = "suspended 48000 128 true\nrunning 2\ntrue true true\nrunning\nsuspended true\nrunning\n\
        closed InvalidStateError InvalidStateError\ndone";
    assert_eq!(run_until(&mut page, source, "done"), expected);
}

#[test]
fn audio_contexts_take_options() {
    let said = run("const make = options => new AudioContext(options);
        const quick = make(), slow = make({latencyHint: 'playback', sampleRate: 3000, renderSizeHint: 1000});
        log(slow.sampleRate, slow.renderQuantumSize, slow.baseLatency > quick.baseLatency);
        log(await fails(() => make({latencyHint: 'foo'})), await fails(() => make('foo')));
        log(await fails(() => make({sampleRate: 1})), await fails(() => make({renderSizeHint: 0})));
        const all = [];
        log(await fails(() => { for (;;) all.push(make()); }), all.length);
        await quick.close();
        log(make().state);");
    let expected = "3000 1000 true\nTypeError TypeError\nNotSupportedError NotSupportedError\n\
        NotSupportedError 98\nsuspended";
    assert_eq!(said, expected);
}

#[test]
fn time_goes_on_while_nothing_plays() {
    let mut page = page();
    let source = "context = new AudioContext();
        await context.resume();
        const {gain} = context.createGain();
        gain.setValueAtTime(5, context.currentTime + 0.01);
        await new Promise(resolve => setTimeout(resolve, 50));
        log(context.currentTime > 0.04, gain.value);";
    assert_eq!(run_until(&mut page, source, "5"), "true 5");
    // It costs nothing: the page waits for others, and only that.
    assert_eq!(page.world.rest(), Rest::Forever);
}

#[test]
fn sound_waits_for_the_user() {
    let mut page = page();
    page.host.is_quiet.set(true);
    let said = page.run(
        "context = new AudioContext();
        context.onstatechange = () => log('now', context.state);
        context.resume().then(() => log('resumed', context.state));
        one(context).connect(context.destination);",
    );
    assert_eq!(said, "");
    assert_eq!(page.eval("[context.state, context.currentTime]"), "suspended,0");
    page.host.log.borrow_mut().clear();
    let world = page.world.clone();
    input::key_pressed(&mut page.vm, &world, &Key { key: "a".into(), ..Key::default() });
    page.settle();
    assert_eq!(page.log(), "resumed running\nnow running");
}

#[test]
fn only_contexts_that_play_stay() {
    let mut page = page();
    page.run(
        "(() => {
            const [playing, quiet, suspended] = [1, 2, 3].map(() => new AudioContext());
            one(playing).connect(playing.destination);
            one(suspended).connect(suspended.destination);
            suspended.suspend();
            contexts = [playing, quiet, suspended].map(context => new WeakRef(context));
        })();",
    );
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval("contexts.map(context => context.deref() === undefined)"), "false,true,true");
}

#[test]
fn audio_contexts_end_with_their_document() {
    let mut page = Page::new(&format!("{PRELUDE}<iframe></iframe>"), &[]);
    let said = page.run(
        "(async () => {
            const frame = document.querySelector('iframe');
            const {AudioContext} = frame.contentWindow;
            const context = new AudioContext();
            await context.resume();
            one(context).connect(context.destination);
            log(context.state);
            frame.remove();
            const time = context.currentTime;
            await new Promise(resolve => setTimeout(resolve, 20));
            log(context.state, context.currentTime === time);
            log(await fails(() => context.suspend()), await fails(() => new AudioContext()));
        })()",
    );
    assert_eq!(said, "running\nclosed true\nInvalidStateError InvalidStateError");
}

/// Four seconds of sound that is -0.5 all the time, in a WAV file that is text.
fn beep() -> (String, String) {
    let mut file = b"RIFF\x24\x7F\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    file.extend(b"\x40\x1F\0\0\x40\x1F\0\0\x01\0\x08\0data\0\x7F\0\0");
    file.resize(44 + 0x7F00, 0x40);
    ("audio/wav".to_owned(), String::from_utf8(file).unwrap())
}

/// Has scripts wait until the last samples of an analyser are about some value.
const LISTEN: &str = "const wait = time => new Promise(resolve => setTimeout(resolve, time));
    const listen = context => {
        const analyser = new AnalyserNode(context, {fftSize: 32}), samples = new Float32Array(32);
        const last = () => (analyser.getFloatTimeDomainData(samples), samples);
        const until = async value => {
            while (!last().every(sample => Math.abs(sample - value) < 0.01)) await wait(5);
            log('hears', value);
        };
        return {analyser, last, until};
    };";

fn page_with_beep() -> Page {
    let page = page();
    for address in ["https://example.org/dir/beep.wav", "https://other.org/beep.wav"] {
        page.host.resources.insert(address.to_owned(), beep());
    }
    page
}

#[test]
fn elements_play_into_a_graph() {
    let mut page = page_with_beep();
    let source = format!(
        "{LISTEN}
        const audio = new Audio('beep.wav'), context = new AudioContext();
        audio.loop = true;
        const source = context.createMediaElementSource(audio);
        log(source.mediaElement === audio, source.numberOfInputs, source.numberOfOutputs);
        const make = (context, options) => fails(() => new MediaElementAudioSourceNode(context, options));
        log(await make(context, {{mediaElement: audio}}), await make(context, {{}}));
        log(await make(offline(1, 1), {{mediaElement: new Audio()}}));
        const {{analyser, until}} = listen(context);
        source.connect(analyser);
        await audio.play();
        await until(-0.5);
        audio.volume = 0.5;
        await until(-0.25);
        audio.muted = true;
        await until(0);
        audio.muted = false;
        await until(-0.25);
        audio.currentTime = 3.9;
        audio.playbackRate = 2;
        while (audio.currentTime > 3) await wait(5);
        await until(-0.25);
        audio.pause();
        await until(0);
        const time = audio.currentTime;
        await wait(20);
        log(audio.currentTime === time);
        // It goes on without sound while the context does not.
        await context.suspend();
        await audio.play();
        while (audio.currentTime < time + 0.05) await wait(5);
        await context.resume();
        await until(-0.25);
        await context.close();
        const later = audio.currentTime;
        while (audio.currentTime < later + 0.05 && audio.currentTime >= later) await wait(5);
        audio.pause();
        log('done');"
    );
    let expected = "true 0 1\nInvalidStateError TypeError\nTypeError\nhears -0.5\nhears -0.25\nhears 0\n\
        hears -0.25\nhears -0.25\nhears 0\ntrue\nhears -0.25\ndone";
    assert_eq!(run_until(&mut page, &source, "done"), expected);
}

#[test]
fn elements_from_elsewhere_are_silent_in_a_graph() {
    let mut page = page_with_beep();
    let source = format!(
        "{LISTEN}
        const context = new AudioContext();
        const play = async mode => {{
            const audio = new Audio();
            audio.crossOrigin = mode;
            audio.src = 'https://other.org/beep.wav';
            const {{analyser, last, until}} = listen(context);
            context.createMediaElementSource(audio).connect(analyser);
            await audio.play();
            if (mode !== null) await until(-0.5);
            while (audio.currentTime < 0.3) {{
                await wait(2);
                if (mode === null && last().some(sample => sample !== 0)) return log('leaks');
            }}
            log('plays');
            audio.pause();
        }};
        await play(null);
        await play('anonymous');
        log('done');"
    );
    assert_eq!(run_until(&mut page, &source, "done"), "plays\nhears -0.5\nplays\ndone");
}

#[test]
fn elements_keep_their_graph_while_they_play() {
    let mut page = page_with_beep();
    let source = "await (async () => {
            const audio = new Audio('beep.wav'), context = new AudioContext();
            audio.loop = true;
            context.createMediaElementSource(audio).connect(context.destination);
            await audio.play();
            all = [audio, context].map(object => new WeakRef(object));
        })();
        log('done');";
    run_until(&mut page, source, "done");
    let gone = "all.map(object => object.deref() === undefined)";
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval(gone), "false,false");
    page.run("all[0].deref().pause()");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.eval("all[0].deref() === undefined"), "true");
}
