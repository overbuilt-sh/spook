//! Streams, and the bodies made of them.

mod common;
use common::Page;

fn check(cases: &[(&str, &str)]) {
    let mut page = Page::new("<!doctype html><body>", &[("data.json", "{\"a\": [1]}")]);
    page.run(
        "globalThis.all = async s => { const list = []; for await (const c of s) list.push(c); return list };
        globalThis.of = (...list) => new ReadableStream({ start(c) { list.forEach(v => c.enqueue(v)); c.close() } });
        globalThis.bytes = (...list) => new ReadableStream({ type: 'bytes',
            start(c) { list.forEach(v => c.enqueue(new Uint8Array(v))); c.close() } });
        globalThis.fails = f => { try { f() } catch (e) { return e.name } }",
    );
    for (expression, expected) in cases {
        let source = format!("(async () => {{ console.log(String(await ({expression}))) }})()");
        assert_eq!(page.run(&source), *expected, "{expression}");
    }
}

#[test]
fn chunks_are_read() {
    check(&[
        ("all(of(1, 2, 3))", "1,2,3"),
        ("all(ReadableStream.from([1, Promise.resolve(2)]))", "1,2"),
        ("fails(() => ReadableStream.from('text'))", "TypeError"),
        (
            "(async () => { const s = of(1, 2), r = s.getReader(); await r.read(); r.releaseLock(); return [s.locked, await all(s)] })()",
            "false,2",
        ),
        (
            "(async () => { let why; const s = new ReadableStream({ cancel(r) { why = r } }); await s.cancel('no'); return why })()",
            "no",
        ),
        (
            "(async () => { let why; const s = new ReadableStream({ pull(c) { c.enqueue(1) }, cancel() { why = 'left' } }); for await (const c of s) break; return why + s.locked })()",
            "leftfalse",
        ),
        ("all(new ReadableStream({ pull() { throw new Error('broken') } })).catch(e => e.message)", "broken"),
        ("new ReadableStream({}, new CountQueuingStrategy({ highWaterMark: 1 })).locked", "false"),
        ("fails(() => new ReadableStream({}, { highWaterMark: -1 }))", "RangeError"),
        ("Promise.all(of(1, 2).tee().map(all)).then(l => l.join(';'))", "1,2;1,2"),
    ]);
}

#[test]
fn bytes_are_read_into_buffers() {
    check(&[
        ("all(bytes([1, 2], [3])).then(l => l.map(c => c.length))", "2,1"),
        (
            "bytes([1, 2], [3]).getReader({ mode: 'byob' }).read(new Uint8Array(9), { min: 3 }).then(r => r.value)",
            "1,2,3",
        ),
        (
            "bytes([1, 2, 3, 4]).getReader({ mode: 'byob' }).read(new Uint16Array(1)).then(r => r.value[0] + ' ' + r.value.buffer.byteLength)",
            "513 2",
        ),
        ("bytes([1]).getReader({ mode: 'byob' }).read(new Uint16Array(1)).catch(e => e.name)", "TypeError"),
        (
            "(async () => { const v = new Uint8Array(2); await bytes([1]).getReader({ mode: 'byob' }).read(v); return v.length })()",
            "0",
        ),
        ("fails(() => of(1).getReader({ mode: 'byob' }))", "TypeError"),
        ("bytes([1]).getReader({ mode: 'byob' }).read(new Uint8Array(0)).catch(e => e.name)", "TypeError"),
    ]);
}

#[test]
fn chunks_are_written_and_piped() {
    check(&[
        (
            "(async () => { const seen = []; await of(1, 2).pipeTo(new WritableStream({ write(c) { seen.push(c) }, close() { seen.push('end') } })); return seen })()",
            "1,2,end",
        ),
        (
            "(async () => { let why; const w = new WritableStream({ abort(r) { why = r } }); await w.abort('no'); return why })()",
            "no",
        ),
        (
            "of(1).pipeTo(new WritableStream({ write() { throw new Error('full') } })).catch(e => e.message)",
            "full",
        ),
        (
            "all(of(1, 2).pipeThrough(new TransformStream({ transform(c, t) { t.enqueue(c); t.enqueue(-c) }, flush(t) { t.enqueue('end') } })))",
            "1,-1,2,-2,end",
        ),
        (
            "(() => { const w = new WritableStream({}, new ByteLengthQueuingStrategy({ highWaterMark: 5 })).getWriter(); w.write(new Uint8Array(3)); return w.desiredSize })()",
            "2",
        ),
        (
            "(() => { const c = new AbortController(); const p = new ReadableStream().pipeTo(new WritableStream(), { signal: c.signal }); c.abort(); return p })().catch(e => e.name)",
            "AbortError",
        ),
    ]);
}

#[test]
fn texts_are_coded_in_pieces() {
    check(&[
        (
            "all(of('a\\uD83D', '\\uDE00', '\\uD83D').pipeThrough(new TextEncoderStream())).then(l => l.join(';'))",
            "97;240,159,152,128;239,191,189",
        ),
        ("all(bytes([0xEF, 0xBB], [0xBF, 0xC3], [0xA9]).pipeThrough(new TextDecoderStream()))", "é"),
        (
            "all(bytes([0xC3]).pipeThrough(new TextDecoderStream('utf-8', { fatal: true }))).catch(e => e.name)",
            "TypeError",
        ),
        ("all(new Blob(['hé']).textStream())", "hé"),
    ]);
}

#[test]
fn bytes_are_compressed() {
    check(&[
        (
            "Promise.all(['deflate', 'deflate-raw', 'gzip', 'brotli'].map(f => new Response(new Blob(['ab'.repeat(50000)]).stream().pipeThrough(new CompressionStream(f)).pipeThrough(new DecompressionStream(f))).text().then(t => t === 'ab'.repeat(50000))))",
            "true,true,true,true",
        ),
        (
            "all(bytes([1, 2, 3]).pipeThrough(new DecompressionStream('gzip'))).catch(e => e.name)",
            "TypeError",
        ),
        ("(() => { try { new CompressionStream('zip') } catch (e) { return e.name } })()", "TypeError"),
    ]);
}

#[test]
fn bodies_are_streams() {
    check(&[
        ("new Response().body", "null"),
        ("all(new Response('hi').body)", "104,105"),
        ("new Response(bytes([104], [105])).text()", "hi"),
        ("new Response(of('text')).text().catch(e => e.name)", "TypeError"),
        ("fetch('data.json').then(r => all(r.body)).then(l => l[0].length)", "10"),
        (
            "(() => { const r = new Response('hi'), { body } = r, before = r.bodyUsed; r.text(); return [before, r.bodyUsed, body.locked, r.body === body] })()",
            "false,true,true,true",
        ),
        (
            "(() => { const r = new Response('hi'); r.text(); return [r.bodyUsed, r.body.locked] })()",
            "true,true",
        ),
        (
            "(async () => { const r = new Response(bytes([104])), c = r.clone(); return [await r.text(), await c.text()] })()",
            "h,h",
        ),
        (
            "(() => { const r = new Response('hi'); r.body.getReader(); return fails(() => r.clone()) })()",
            "TypeError",
        ),
        ("fails(() => new Request('x', { method: 'POST', body: of() }))", "TypeError"),
        (
            "(async () => { const a = new Request('x', { method: 'POST', body: bytes([104]), duplex: 'half' }), b = new Request(a); return [a.bodyUsed, await b.text()] })()",
            "true,h",
        ),
        ("fails(() => navigator.sendBeacon('x', of()))", "TypeError"),
    ]);
}

#[test]
fn uploads_wait_for_the_whole_stream() {
    let mut page = Page::new("", &[("data.json", "{}")]);
    page.run(
        "const body = new ReadableStream({ async pull(c) {
            this.n = (this.n ?? 0) + 1; await null; c.enqueue(new Uint8Array([64 + this.n])); if (this.n > 2) c.close() } });
        fetch('data.json', { method: 'POST', body, duplex: 'half' })",
    );
    let bodies: Vec<_> = page.host.resources.1.lock().unwrap().iter().map(|r| r.body.clone()).collect();
    assert_eq!(bodies.last().unwrap().as_ref().unwrap().read().unwrap(), b"ABC");
}

#[test]
fn streams_move_elsewhere() {
    let worker = "onmessage = async ({ data: { from, to, both } }) => {
        const w = both.writable.getWriter(), r = both.readable.getReader();
        w.write(1); w.close();
        const first = (await r.read()).value;
        await from.pipeThrough(new TransformStream({ transform(v, c) { c.enqueue(v + first) } })).pipeTo(to);
    }";
    let mut page = Page::new("<!doctype html><body>", &[("w.js", worker)]);
    // All three kinds at once, and to a worker.
    let log = page.run(
        "const from = new ReadableStream({ start(c) { c.enqueue('a'); c.enqueue('b'); c.close() } });
         const to = new WritableStream({ write(v) { console.log(v) }, close() { console.log('end') } });
         const both = new TransformStream({ transform(v, c) { c.enqueue(v * 5) } });
         new Worker('w.js').postMessage({ from, to, both }, [from, to, both]);
         console.log([from.locked, to.locked, both.readable.locked, both.writable.locked].join())",
    );
    assert_eq!(log, "true,true,true,true\na5\nb5\nend");
    let move_ = "const move = (...all) => structuredClone(all, { transfer: all });";
    let run = |page: &mut Page, source: &str| page.run(&format!("(async () => {{ {move_} {source} }})()"));
    // The other side only asks for what is read, and says when that is over.
    let source = "let n = 0;
        const [s] = move(new ReadableStream({ pull(c) { c.enqueue(n++) }, cancel(r) { console.log(r, n) } }));
        const r = s.getReader(); console.log((await r.read()).value); await r.cancel('enough')";
    assert!(run(&mut page, source).starts_with("0\nenough "));
    let source = "const [s] = move(new ReadableStream({ start(c) { c.error(new RangeError('bad')) } }));
        await s.getReader().read().catch(e => console.log(String(e)))";
    assert_eq!(run(&mut page, source), "RangeError: bad");
    // Neither goes on after a chunk that cannot be copied.
    let source = "const [s] = move(new WritableStream({ abort(e) { console.log('abort', e.name) } }));
        const w = s.getWriter(); await w.write(() => {}).catch(e => console.log('write', e.name))";
    assert_eq!(run(&mut page, source), "write DataCloneError\nabort DataCloneError");
    // What is locked stays, also if it is only since another part moved.
    let source = "const t = new TransformStream(), l = new TransformStream(), r = l.readable.getReader();
        for (const f of [() => move(t, t.readable), () => move(l), () => structuredClone(new ReadableStream())])
            try { f(); console.log('moved') } catch (e) { console.log(e.name) }
        console.log(l.writable.locked)";
    assert_eq!(run(&mut page, source), "DataCloneError\nDataCloneError\nDataCloneError\nfalse");
}

/// Nothing that a page does may break more than the page.
#[test]
fn hostile_pages_do_no_harm() {
    check(&[
        // Everything that comes out of the first stream goes through all others at once.
        (
            "(() => { let s = new ReadableStream(), n = 0; try { for (;; n++) [s] = s.tee() } catch (e) { return e.name + (n < 200) } })()",
            "RangeErrortrue",
        ),
        (
            "(async () => { let s = of(1); for (let i = 0; i < 100; i++) [s] = s.tee(); return all(s) })()",
            "1",
        ),
        (
            "(async () => { let s = bytes([1]); const others = []; for (let i = 0; i < 100; i++) { const [a, b] = s.tee(); s = a; others.push(b.cancel()) } const r = s.getReader({ mode: 'byob' }); const c = await r.read(new Uint8Array(1)); await r.cancel(); return c.value })()",
            "1",
        ),
        (
            "(async () => { let s = of(1); for (let i = 0; i < 2000; i++) s = s.pipeThrough(new TransformStream()); return all(s) })()",
            "1",
        ),
        (
            "(async () => { let s = of(1); for (let i = 0; i < 2000; i++) s = ReadableStream.from(s); return all(s) })().catch(e => e.name)",
            "RangeError",
        ),
        (
            "new Response(new ReadableStream({ n: 0, type: 'bytes', pull(c) { c.enqueue(new Uint8Array(1)); if (++this.n > 20000) c.close() } })).text().then(t => t.length)",
            "20001",
        ),
        // The parts of a stream stay together when scripts act at odd times.
        (
            "(async () => { let c; const s = new ReadableStream({ start(x) { c = x } }, { size() { c.error(1); return 1 }, highWaterMark: 5 }); c.enqueue(1); return all(s) })().catch(e => e)",
            "1",
        ),
        (
            "(async () => { let w; const s = new WritableStream({}, { size() { w.releaseLock(); return 1 } }); w = s.getWriter(); return w.write(1) })().catch(e => e.name)",
            "TypeError",
        ),
        (
            "(async () => { let c; const s = new ReadableStream({ type: 'bytes', start(x) { c = x } }); const p = s.getReader({ mode: 'byob' }).read(new Uint8Array(4)); structuredClone(0, { transfer: [c.byobRequest.view.buffer] }); return fails(() => c.byobRequest.respond(1)) })()",
            "TypeError",
        ),
        (
            "all(new ReadableStream({ type: 'bytes', autoAllocateChunkSize: 2 ** 52, pull() {} })).catch(e => e.name)",
            "RangeError",
        ),
    ]);
}

/// Here only the browser runs, and never a script.
#[test]
fn an_endless_pipe_is_stopped() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "ReadableStream.from({ [Symbol.asyncIterator]: () => ({ next: Object }) }).pipeTo(new WritableStream())",
    );
    assert!(log.contains("error"), "{log}");
    assert_eq!(page.eval("1 + 1"), "2");
}
