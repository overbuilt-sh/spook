//! `caches`

mod common;

use common::Page;

const SECRET: &str = "what others answer to someone who is logged in";

/// Runs the inside of an async function in a page, and returns what it logs.
fn run(script: &str) -> String {
    let mut page = Page::new("", &[("a.txt", "a"), ("b.txt", "b")]);
    let other = "https://other.example/account".to_owned();
    page.host.resources.insert(other, ("text/secret".to_owned(), SECRET.to_owned()));
    page.run(&format!(
        "(async () => {{ const cache = await caches.open('v1'), other = 'https://other.example/account',
           fails = async promise => {{ try {{ await promise; return 'works' }} catch (error) {{ return error.name }} }};
           {script} }})().catch(error => console.log(String(error)))"
    ))
}

#[test]
fn caches_keep_responses() {
    let log = run("await cache.addAll(['a.txt', new Request('b.txt', { headers: { 'X-Mine': '1' } })]);
         await cache.put('/made', new Response('made', { status: 201, headers: { 'X-Made': 'yes' } }));
         const found = await cache.match('a.txt#top');
         console.log(found.url, found.type, found.status, found.headers.get('X-Own'), await found.text());
         const made = await caches.match('/made');
         console.log(made.type, made.status, made.headers.get('x-made'), await made.text());
         const keys = await cache.keys();
         console.log(keys.map(key => new URL(key.url).pathname).join(), keys[1].headers.get('x-mine'), Object.isFrozen(keys));
         console.log(await cache.delete('b.txt'), await cache.delete('b.txt'), (await cache.matchAll()).length);
         console.log(await caches.has('v1'), await caches.delete('v1'), await caches.has('v1'), (await cache.keys()).length);
         const { usageDetails } = await navigator.storage.estimate();
         console.log(usageDetails.caches > 0);");
    assert_eq!(
        log,
        "https://example.org/dir/a.txt basic 200 1 a\ndefault 201 yes made\n/dir/a.txt,/dir/b.txt,/made 1 true\n\
         true false 2\ntrue true false 2\ntrue"
    );
}

#[test]
fn some_things_are_not_stored() {
    let log = run("const used = new Response('a'); await used.text();
         for (const [request, response] of [
             ['a.txt', used], ['a.txt', new Response('', { status: 206 })],
             ['a.txt', new Response('', { headers: { Vary: 'a, *' } })], ['data:,a', new Response('')],
             [new Request('a.txt', { method: 'POST' }), new Response('')], ['a.txt', {}],
             ['a.txt', new Response(new ReadableStream({ start(it) { it.error(new RangeError('mine')) } }))],
         ]) console.log(await fails(cache.put(request, response)));
         console.log(await fails(cache.add('missing')), await fails(cache.addAll(['a.txt', 'missing'])));
         console.log(await fails(cache.addAll(['a.txt', 'a.txt#2'])), (await cache.keys()).length);
         const control = new AbortController(), adding = cache.add(new Request('a.txt', { signal: control.signal }));
         control.abort();
         console.log(await fails(adding), await fails(cache.add(new Request('a.txt', { signal: control.signal }))));");
    let types = "TypeError\n".repeat(6);
    assert_eq!(
        log,
        format!("{types}RangeError\nTypeError TypeError\nInvalidStateError 0\nAbortError AbortError")
    );
}

/// Scripts may store what others answered, but not see it.
#[test]
fn responses_of_others_stay_hidden() {
    let log = run("const response = await fetch(other, { mode: 'no-cors' }), copy = response.clone();
         await cache.put(other, response);
         await cache.put('/own', copy);
         const { usageDetails } = await navigator.storage.estimate();
         console.log(usageDetails.caches >= 8 << 20);
         console.log(await fails(cache.add(new Request(other, { mode: 'no-cors' }))));
         for (const found of [response, copy, await cache.match(other), await caches.match('/own'), (await cache.matchAll())[1].clone()]) {
             const seen = [];
             for (const name in found) if (typeof found[name] !== 'function') seen.push(String(found[name]));
             seen.push(JSON.stringify([...found.headers]), await fails(new Response(found.body).json()));
             seen.push(JSON.stringify(await found.text()), (await found.blob()).size, (await found.arrayBuffer()).byteLength);
             console.log(seen.join());
         }");
    let hidden = "opaque,,false,0,false,,[object Headers],null,false,[],SyntaxError,\"\",0,0";
    let mut lines = log.lines();
    assert_eq!((lines.next(), lines.next()), (Some("true"), Some("TypeError")), "{log}");
    for line in lines {
        assert_eq!(line, hidden);
    }
    assert!(!log.contains("secret") && log.lines().count() == 7);
}
