//! Web Audio through the bindings: buffers, parameters, gain and constant
//! sources rendered by an offline context.

mod common;
use common::Page;

fn page() -> Page {
    Page::new("<!doctype html><body>", &[])
}

fn check(cases: &[(&str, &str)]) {
    let mut page = page();
    for (expression, expected) in cases {
        let source = format!("(async () => {{ console.log(String(await ({expression}))) }})()");
        assert_eq!(page.run(&source), *expected, "{expression}");
    }
}

#[test]
fn buffers_hold_and_share_samples() {
    check(&[
        (
            "(() => { const b = new AudioBuffer({length: 4, sampleRate: 8000}); return [b.length, b.numberOfChannels, b.sampleRate, b.duration].join() })()",
            "4,1,8000,0.0005",
        ),
        (
            "(() => { const b = new AudioBuffer({length: 4, numberOfChannels: 2, sampleRate: 8000});
                const c = b.getChannelData(1); c[2] = 0.25; const out = b.getChannelData(1)[2];
                b.copyToChannel(new Float32Array([1, 2, 3]), 0, 1);
                const copy = new Float32Array(4); b.copyFromChannel(copy, 0, 0);
                return [out, Array.from(copy).join(), c.buffer.byteLength].join('|') })()",
            "0.25|0,1,2,3|16",
        ),
        (
            "(() => { const b = new AudioBuffer({length: 2, sampleRate: 8000});
                const fails = []; for (const f of [() => b.getChannelData(1), () => b.copyFromChannel(new Float32Array(1), 1),
                    () => b.copyToChannel(new Float32Array(1), 1), () => new AudioBuffer({length: 0, sampleRate: 8000}),
                    () => new AudioBuffer({length: 2, sampleRate: 10}), () => new AudioBuffer({length: 2, sampleRate: 8000, numberOfChannels: 0}),
                    () => new AudioBuffer({length: 2, sampleRate: 8000, numberOfChannels: 33})]) {
                    try { f(); fails.push('none') } catch (e) { fails.push(e.name) } }
                return fails.join() })()",
            "IndexSizeError,IndexSizeError,IndexSizeError,NotSupportedError,NotSupportedError,NotSupportedError,NotSupportedError",
        ),
    ]);
}

#[test]
fn an_offline_context_renders_a_gain_of_a_constant() {
    check(&[(
        "(async () => { const ctx = new OfflineAudioContext(1, 256, 8000);
            const src = new ConstantSourceNode(ctx, {offset: 0.5});
            const gain = new GainNode(ctx, {gain: 0.25});
            src.connect(gain).connect(ctx.destination); src.start();
            const rendered = await ctx.startRendering();
            const data = rendered.getChannelData(0);
            return [ctx.state, rendered.length, rendered.sampleRate, data[0], data[255]].join() })()",
        "closed,256,8000,0.125,0.125",
    )]);
}

#[test]
fn parameters_automate_and_chain() {
    check(&[
        (
            "(async () => { const ctx = new OfflineAudioContext(1, 400, 8000);
                const src = new ConstantSourceNode(ctx, {offset: 1});
                const gain = new GainNode(ctx);
                src.connect(gain).connect(ctx.destination); src.start();
                const p = gain.gain; p.setValueAtTime(0, 0); p.linearRampToValueAtTime(1, 0.025); p.setValueAtTime(1, 0.025);
                p.setValueAtTime(0.5, 0.0375);
                return [p === gain.gain, p.defaultValue, p.minValue < 0, p.maxValue > 0, p.cancelScheduledValues(1) === p].join() })()",
            "true,1,true,true,true",
        ),
        (
            "(async () => { const ctx = new OfflineAudioContext(1, 400, 8000);
                const src = new ConstantSourceNode(ctx);
                const gain = new GainNode(ctx);
                src.connect(gain).connect(ctx.destination); src.start();
                gain.gain.setValueAtTime(0, 0).linearRampToValueAtTime(1, 0.025).setValueAtTime(0.25, 0.0375);
                const b = (await ctx.startRendering()).getChannelData(0);
                return [b[0], b[100], b[200], b[299], b[300], b[399]].join('|') })()",
            "0|0.5|1|1|0.25|0.25",
        ),
        (
            "(() => { const ctx = new OfflineAudioContext(1, 128, 8000); const p = new GainNode(ctx).gain;
                const fails = []; const t = (f) => { try { f(); fails.push('none') } catch (e) { fails.push(e.name) } };
                t(() => p.setValueAtTime(NaN, 0)); t(() => p.setValueAtTime(1, Infinity)); t(() => p.setValueAtTime(1, -1));
                t(() => p.exponentialRampToValueAtTime(0, 1)); t(() => p.setValueCurveAtTime(new Float32Array([0]), 0, 1));
                t(() => p.setValueCurveAtTime([0, 1], 0, 0)); t(() => p.setTargetAtTime(1, 0, -1));
                return fails.join() })()",
            "TypeError,TypeError,RangeError,RangeError,InvalidStateError,RangeError,RangeError",
        ),
    ]);
}

#[test]
fn constant_sources_start_stop_and_end() {
    check(&[(
        "(async () => { const ctx = new OfflineAudioContext(1, 128, 1000 * 8);
            const src = new ConstantSourceNode(ctx, {offset: 1});
            let ended = 0; src.onended = () => ended++;
            src.connect(ctx.destination); src.start(0); src.stop(0.005);
            let state = '';
            ctx.oncomplete = (e) => { state = 'complete:' + e.renderedBuffer.length };
            const b = (await ctx.startRendering()).getChannelData(0);
            return [b[0], b[39], b[40], b[127], ended, state].join('|') })()",
        "1|1|0|0|1|complete:128",
    )]);
}

#[test]
fn suspending_lets_a_script_change_the_graph() {
    check(&[(
        "(async () => { const ctx = new OfflineAudioContext(1, 512, 128000);
            const src = new ConstantSourceNode(ctx, {offset: 0.25}); const gain = new GainNode(ctx);
            src.connect(gain).connect(ctx.destination); src.start();
            const states = [ctx.state];
            ctx.onstatechange = () => states.push(ctx.state);
            const done = ctx.startRendering();
            await ctx.suspend(0.001);
            gain.gain.value = 0.5;
            await ctx.resume();
            const b = await done;
            const d = b.getChannelData(0);
            return [d[0], d[127], d[128], d[511], ctx.currentTime, states.join(',')].join('|') })()",
        "0.25|0.25|0.125|0.125|0.004|suspended,running,suspended,running,closed",
    )]);
}

#[test]
fn bad_calls_throw_as_the_spec_says() {
    check(&[
        (
            "(() => { const ctx = new OfflineAudioContext(1, 128, 8000); const fails = [];
                const t = (f) => { try { f(); fails.push('none') } catch (e) { fails.push(e.name) } };
                t(() => new GainNode()); t(() => new GainNode({})); t(() => new AudioBuffer({length: 1}));
                t(() => { const a = new GainNode(ctx), b = new GainNode(new OfflineAudioContext(1, 64, 8000)); a.connect(b) });
                t(() => { const a = new GainNode(ctx); a.disconnect() }); t(() => new GainNode(ctx, {gain: NaN}));
                return fails.join() })()",
            "TypeError,TypeError,TypeError,InvalidAccessError,none,TypeError",
        ),
        (
            "(async () => { const ctx = new OfflineAudioContext(1, 64, 8000);
                const a = await ctx.startRendering();
                return [ctx.state, a.length].join() })()",
            "closed,64",
        ),
        (
            "(async () => { const ctx = new OfflineAudioContext(1, 64, 8000);
                const first = ctx.startRendering(); const second = ctx.startRendering().catch(e => e.name);
                const a = await first;
                return [a.length, await second].join() })()",
            "64,InvalidStateError",
        ),
    ]);
}

#[test]
fn the_destination_and_node_attributes_are_there() {
    check(&[(
        "(() => { const ctx = new OfflineAudioContext(2, 128, 8000);
            const src = new ConstantSourceNode(ctx); const ctx2 = src.context;
            return [ctx.destination === ctx.destination, ctx.destination.numberOfInputs, ctx.destination.numberOfOutputs,
                ctx.destination.maxChannelCount, ctx.destination.channelCount, ctx.destination.channelCountMode,
                ctx.destination.channelInterpretation, src.numberOfInputs, src.numberOfOutputs, src.channelCount,
                src.channelCountMode, src.channelInterpretation, ctx2 === ctx, ctx.sampleRate, ctx.length].join() })()",
        "true,1,1,2,2,explicit,speakers,0,1,2,max,speakers,true,8000,128",
    )]);
}
