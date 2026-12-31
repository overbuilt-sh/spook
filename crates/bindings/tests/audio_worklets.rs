//! Scripts that make sound on threads of their own.

mod common;

use common::{Page, STRESS};
use std::time::{Duration, Instant};

const PRELUDE: &str = "<script>
    const log = (...values) => console.log(values.map(String).join(' '));
    const offline = length => new OfflineAudioContext(1, length, 8192);
    const fails = async run => {
        try { await run(); return 'nothing'; } catch (error) { return error.name; }
    };
    const render = async context => (await context.startRendering()).getChannelData(0);
</script>";

fn page(resources: &[(&str, &str)]) -> Page {
    Page::new(PRELUDE, resources)
}

/// Runs a script that may wait for promises until it says `done`, and returns
/// what it said before that.
fn run_in(page: &mut Page, source: &str) -> String {
    page.run(&format!("(async () => {{ {source}; log('done'); }})().catch(error => log('failed', error))"));
    let end = Instant::now() + Duration::from_secs(60);
    while !page.log().ends_with("done") {
        assert!(Instant::now() < end, "it only says {:?}", page.log());
        std::thread::sleep(Duration::from_millis(2));
        page.settle();
    }
    page.log().trim_end_matches("done").trim_end().to_owned()
}

/// The same in a page that has a module `w.js`.
fn run(module: &str, source: &str) -> String {
    run_in(&mut page(&[("w.js", module)]), source)
}

const GAIN: &str = "registerProcessor('gain', class extends AudioWorkletProcessor {
    static get parameterDescriptors() {
        return [{name: 'gain', defaultValue: 2, minValue: 0, maxValue: 10},
            {name: 'add', automationRate: 'k-rate'}];
    }
    process([input], [output], {gain, add}) {
        for (const [c, channel] of output.entries())
            for (let i = 0; i < channel.length; i++)
                channel[i] = input[c][i] * (gain.length > 1 ? gain[i] : gain[0]) + add[0];
        this.port.postMessage(`${gain.length} ${add.length}`);
        return false;
    }
});";

#[test]
fn processors_render_exactly() {
    let said = run(
        GAIN,
        "const context = offline(256);
        log(context.audioWorklet === context.audioWorklet, await context.audioWorklet.addModule('w.js'));
        const node = new AudioWorkletNode(context, 'gain', {parameterData: {add: 0.5, other: 1}});
        const {parameters} = node, gain = parameters.get('gain');
        log(parameters.size, [...parameters.keys()], gain.maxValue, gain.automationRate);
        log(parameters.get('add').automationRate, parameters.has('other'), parameters.get('other'));
        gain.setValueAtTime(1, 130 / 8192);
        const source = new ConstantSourceNode(context, {offset: 3});
        source.start();
        source.connect(node).connect(context.destination);
        node.port.onmessage = ({data}) => log('lengths', data);
        const samples = await render(context);
        log(samples[0], samples[129], samples[130], samples[255])",
    );
    let expected = "true undefined\n2 gain,add 10 a-rate\nk-rate false undefined\nlengths 1 1\n\
        lengths 128 1\n6.5 6.5 3.5 3.5";
    assert_eq!(said, expected);
}

#[test]
fn scopes_have_only_what_worklets_have() {
    let module = "const names = ['self', 'window', 'fetch', 'setTimeout', 'addEventListener', 'performance',
            'Blob', 'WebSocket', 'MessageChannel', 'CSS', 'SharedArrayBuffer', 'MessagePort', 'URL',
            'TextDecoder', 'AudioWorkletProcessor', 'WorkletGlobalScope', 'WebAssembly', 'console'];
        port.postMessage(names.filter(name => name in globalThis).join(' '));
        port.postMessage([String(globalThis), sampleRate, renderQuantumSize, currentFrame].join(' '));";
    let said = run(
        module,
        "const {audioWorklet} = offline(1);
        audioWorklet.port.onmessage = ({data}) => log(data);
        await audioWorklet.addModule('w.js');
        log(typeof AudioWorkletGlobalScope, typeof AudioWorkletProcessor)",
    );
    let expected = "MessagePort URL TextDecoder AudioWorkletProcessor WorkletGlobalScope WebAssembly console\n\
        [object AudioWorkletGlobalScope] 8192 128 0\nundefined undefined";
    assert_eq!(said, expected);
}

const ECHO: &str = "registerProcessor('echo', class extends AudioWorkletProcessor {
    value = 0;
    count = 0;
    constructor(options) {
        super();
        this.port.onmessage = ({data}) => this.value = data;
        this.port.postMessage(JSON.stringify(options));
    }
    process([input], [output]) {
        output[0].fill(this.value);
        Promise.resolve().then(() => this.value++);
        if (++this.count === 3) this.port.postMessage(`${currentTime * 8192} ${input.length}`);
        return true;
    }
});";

#[test]
fn options_and_messages_come_before_the_first_quantum() {
    let said = run(
        ECHO,
        "const context = offline(384);
        await context.audioWorklet.addModule('w.js');
        const options = {outputChannelCount: [1], channelCount: 1, processorOptions: {list: [1]}};
        const node = new AudioWorkletNode(context, 'echo', options);
        node.port.onmessage = ({data}) => log(data);
        node.port.postMessage(7);
        node.connect(context.destination);
        const samples = await render(context);
        log(samples[0], samples[127], samples[128], samples[256])",
    );
    let expected = "{\"channelCount\":1,\"numberOfInputs\":1,\"numberOfOutputs\":1,\
        \"outputChannelCount\":[1],\"processorOptions\":{\"list\":[1]}}\n256 0\n7 7 8 9";
    assert_eq!(said, expected);
}

#[test]
fn messages_come_first_even_if_the_page_renders_while_the_constructor_runs() {
    let module = "registerProcessor('slow', class extends AudioWorkletProcessor {
            value = 0;
            constructor() {
                super();
                const end = Date.now() + 200;
                while (Date.now() < end);
                this.port.onmessage = ({data}) => this.value += data;
            }
            process(_, [[channel]]) { channel.fill(this.value); return true; }
        });";
    let said = run(
        module,
        "const context = offline(256);
        await context.audioWorklet.addModule('w.js');
        const node = new AudioWorkletNode(context, 'slow');
        node.port.postMessage(3);
        node.port.postMessage(4);
        node.connect(context.destination);
        const samples = await render(context);
        log(samples[0], samples[128])",
    );
    assert_eq!(said, "7 7");
}

#[test]
fn processors_answer_while_nothing_is_rendered() {
    let said = run(
        ECHO,
        "const context = new AudioContext();
        await context.suspend();
        await context.audioWorklet.addModule('w.js');
        const node = new AudioWorkletNode(context, 'echo');
        await new Promise(resolve => node.port.onmessage = resolve);
        log(context.state);
        await context.resume();
        await new Promise(resolve => node.port.onmessage = resolve);
        await context.close();
        log(context.state)",
    );
    assert_eq!(said, "suspended\nclosed");
}

#[test]
fn pages_hear_of_errors() {
    let module = "const make = (name, body) => registerProcessor(name, body);
        make('constructor', class extends AudioWorkletProcessor { constructor() { throw 'bad'; } });
        make('process', class extends AudioWorkletProcessor {
            process(_, [[channel]]) { channel.fill(1); if (currentFrame > 0) throw new TypeError('worse'); }
        });
        make('nothing', class extends AudioWorkletProcessor {});
        make('two', class extends AudioWorkletProcessor {
            constructor() { super(); new AudioWorkletProcessor(); }
        });
        make('other', class { constructor() { return {}; } });
        make('fine', class extends AudioWorkletProcessor { process() {} });";
    let said = run(
        module,
        "const context = offline(384);
        await context.audioWorklet.addModule('w.js');
        const source = new ConstantSourceNode(context), said = [];
        source.start();
        const failed = (name, options) => new Promise(resolve => {
            const node = new AudioWorkletNode(context, name, options);
            node.onprocessorerror = event => {
                const {type, message, filename, lineno, colno} = event;
                said.push([name, event instanceof ErrorEvent, type, message.split(':')[0],
                    filename.endsWith('/w.js') && lineno > 0 && colno > 0].join(' '));
                resolve();
            };
            source.connect(node);
            if (name === 'process') node.connect(context.destination);
        });
        await failed('constructor');
        await failed('two');
        await failed('other');
        await failed('fine', {processorOptions: {blob: new Blob([])}});
        const late = [failed('process'), failed('nothing')];
        const samples = await render(context);
        await Promise.all(late);
        log('', said.sort().join('|'), samples[0], samples[128], samples[383])",
    );
    let last = said.lines().last().unwrap_or_default().trim_start();
    let kind = |text: &str| text.split('|').map(str::to_owned).collect::<Vec<_>>();
    let parts = kind(last);
    assert_eq!(parts.len(), 6, "{said}");
    assert_eq!(parts[0], "constructor true processorerror Uncaught \"bad\" true");
    assert!(parts[1].starts_with("fine true processorerror"), "{said}");
    assert!(parts[2].starts_with("nothing true processorerror Uncaught TypeError"), "{said}");
    assert!(parts[3].starts_with("other true processorerror Uncaught TypeError"), "{said}");
    assert_eq!(parts[4], "process true processorerror Uncaught TypeError true");
    // Its last quantum before the error is heard.
    assert_eq!(parts[5], "two true processorerror Uncaught TypeError true 1 0 0");
}

#[test]
fn modules_that_do_not_run_reject() {
    let mut page = page(&[
        ("w.js", "import './a.js'; registerProcessor('b', class extends AudioWorkletProcessor {});"),
        ("a.js", "registerProcessor('a', class extends AudioWorkletProcessor {});"),
        ("syntax.js", "class {"),
        ("bare.js", "import 'bare';"),
        ("nested.js", "import './missing.js';"),
        ("throws.js", "registerProcessor('late', class extends AudioWorkletProcessor {}); throw 1;"),
        (
            "wrong.js",
            "const names = [], two = [{name: 'x'}, {name: 'x'}];
            const add = (name, maker) => {
                try { registerProcessor(name, maker); names.push('fine') } catch (e) { names.push(e.name) }
            };
            const of = list => class extends AudioWorkletProcessor { static parameterDescriptors = list };
            add('', of([])); add('a', of([])); add('c', {}); add('c', () => {}); add('c', of(two));
            add('c', of([{}])); add('c', of([{name: 'x', minValue: 1}])); add('c', of([{name: 'x'}]));
            port.postMessage(names.join(' '));",
        ),
    ]);
    let said = run_in(
        &mut page,
        "const context = offline(1), {audioWorklet} = context;
        const node = name => fails(() => new AudioWorkletNode(context, name));
        log(await node('a'), await fails(() => new AudioWorkletNode(context)));
        await audioWorklet.addModule('w.js');
        await audioWorklet.addModule('w.js');
        log(await node('a'), await node('b'), await node('c'));
        for (const name of ['missing.js', 'nested.js', 'syntax.js', 'bare.js', 'http://['])
            log(name, await fails(() => audioWorklet.addModule(name)));
        audioWorklet.port.onmessage = ({data}) => log(data);
        await audioWorklet.addModule('wrong.js');
        const both = options => fails(() => new AudioWorkletNode(context, 'c', options));
        log(await both({numberOfInputs: 0, numberOfOutputs: 0}), await both({outputChannelCount: [0]}),
            await both({outputChannelCount: [1, 1]}), await both({processorOptions: {f() {}}}));
        await audioWorklet.addModule('throws.js');
        log(await node('late'))",
    );
    let expected = [
        "InvalidStateError TypeError",
        "nothing nothing InvalidStateError",
        "missing.js AbortError",
        "nested.js AbortError",
        "syntax.js SyntaxError",
        "bare.js TypeError",
        "http://[ SyntaxError",
        "NotSupportedError NotSupportedError TypeError TypeError NotSupportedError TypeError \
         InvalidStateError fine",
        "NotSupportedError NotSupportedError IndexSizeError DataCloneError",
    ];
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(lines[..expected.len()], expected, "{said}");
    assert!(lines[expected.len()].starts_with("error: Uncaught 1"), "{said}");
    assert_eq!(lines.last(), Some(&"nothing"));
}

const ENDLESS: &str = "registerProcessor('endless', class extends AudioWorkletProcessor {
    process() { this.port.postMessage('up'); for (;;); }
});";

#[test]
fn endless_processors_keep_nobody_waiting() {
    // The page only settles once their threads have ended.
    let said = run(
        ENDLESS,
        "for (const context of [offline(256), new AudioContext()]) {
            await context.audioWorklet.addModule('w.js');
            const node = new AudioWorkletNode(context, 'endless');
            const up = new Promise(resolve => node.port.onmessage = resolve);
            const rendered = context.startRendering ? fails(() => context.startRendering()) : '';
            await up;
            const time = context.currentTime;
            // Everything else works, in the graph and in other contexts.
            node.connect(new GainNode(context)).connect(context.destination);
            log((await render(offline(9))).length);
            await context.close();
            log(context.state, context.currentTime === time, await rendered);
            log(await fails(() => context.audioWorklet.addModule('w.js')));
        }",
    );
    let expected = "9\nclosed true AbortError\nInvalidStateError\n9\nclosed true \nInvalidStateError";
    assert_eq!(said, expected);
}

#[test]
fn processors_end_with_their_document() {
    let mut page = Page::new(&format!("{PRELUDE}<iframe></iframe>"), &[("w.js", ENDLESS)]);
    let said = run_in(
        &mut page,
        "const frame = document.querySelector('iframe'), inner = frame.contentWindow;
        for (const context of [new inner.OfflineAudioContext(1, 128, 8192), new inner.AudioContext()]) {
            await context.audioWorklet.addModule('w.js');
            const node = new inner.AudioWorkletNode(context, 'endless');
            const up = new Promise(resolve => node.port.onmessage = resolve);
            context.startRendering?.();
            await up;
            log('up');
        }
        frame.remove()",
    );
    assert_eq!(said, "up\nup");
}

#[test]
fn arrays_are_frozen_and_used_again() {
    STRESS.set(50);
    let module = "registerProcessor('arrays', class extends AudioWorkletProcessor {
        process(...all) {
            const [inputs, outputs, parameters] = all, [[channel]] = outputs;
            const same = this.all?.every((one, index) => one === all[index]);
            const frozen = [inputs, inputs[0], outputs, outputs[0], parameters].every(Object.isFrozen);
            this.port.postMessage([same, frozen, channel.length, channel[0]].join(' '));
            this.all = all;
            channel.fill(1);
            if (currentFrame === 128) this.port.postMessage('sent', [channel.buffer]);
            return true;
        }
    });";
    let said = run(
        module,
        "const context = offline(384);
        await context.audioWorklet.addModule('w.js');
        const node = new AudioWorkletNode(context, 'arrays');
        node.port.onmessage = ({data}) => log(data);
        node.connect(context.destination);
        const samples = await render(context);
        log(samples[0], samples[128], samples[256])",
    );
    // What was sent away is not heard.
    let expected = " true 128 0\ntrue true 128 0\nsent\nfalse true 128 0\n1 0 1";
    assert_eq!(said, expected.trim_start_matches('\n'));
}

#[test]
fn nodes_go_once_their_processor_rests() {
    let module = "for (const goesOn of [true, false])
        registerProcessor(String(goesOn), class extends AudioWorkletProcessor {
            process() { return goesOn; }
        });";
    let mut page = page(&[("w.js", module)]);
    run_in(
        &mut page,
        "context = offline(256);
        await context.audioWorklet.addModule('w.js');
        (() => {
            all = [true, false].map(name => new WeakRef(new AudioWorkletNode(context, name)));
        })();
        await context.startRendering()",
    );
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval("all.map(node => node.deref() === undefined)"), "false,true");
}
