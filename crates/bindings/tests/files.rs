//! `navigator.storage.getDirectory()`

mod common;

use common::Page;

const HELP: &str = "const fails = async promise => { try { await promise; return 'works' } catch (error) { return error.name } },
    write = async (file, data, options) => { const to = await file.createWritable(options); await to.write(data); await to.close() },
    read = async file => (await file.getFile()).text(),
    names = async directory => { const all = []; for await (const name of directory.keys()) all.push(name); return all.join() };";

/// Runs the inside of an async function in a page, and returns what it logs.
fn run(script: &str) -> String {
    Page::new("", &[]).run(&format!(
        "(async () => {{ {HELP} const root = await navigator.storage.getDirectory(); {script} }})()
             .catch(error => console.log(String(error)))"
    ))
}

/// The same in a worker.
fn run_in_worker(script: &str) -> String {
    Page::new("", &[]).run(&format!(
        "const inside = async () => {{ {HELP} const root = await navigator.storage.getDirectory(); {script} }};
         const source = `const log = (...all) => postMessage(all.join(' ')); (${{inside}})().catch(log).then(() => postMessage(null))`;
         const worker = new Worker(URL.createObjectURL(new Blob([source])));
         worker.onmessage = ({{ data }}) => data === null ? worker.terminate() : console.log(data)"
    ))
}

#[test]
fn directories_have_files() {
    let log = run("const dir = await root.getDirectoryHandle('dir', { create: true });
         const file = await dir.getFileHandle('note.txt', { create: true });
         await dir.getFileHandle('B', { create: true });
         console.log(root.kind, root.name === '', file.kind, file.name, await names(dir));
         const { name, type, size, lastModified } = await file.getFile();
         console.log(name, type, size, Math.abs(Date.now() - lastModified) < 60000);
         for await (const [name, handle] of dir) console.log(name, handle.kind, await handle.isSameEntry(file));
         console.log(await root.resolve(file), await dir.resolve(dir), await dir.resolve(root));
         console.log(await fails(root.getFileHandle('dir')), await fails(root.getFileHandle('none')), await fails(root.getDirectoryHandle('')),
             await fails(root.getFileHandle('../a', { create: true })), await fails(root.removeEntry('dir')));
         await file.move('new.txt'); await file.move(root);
         console.log(file.name, await names(root), await names(dir));
         await root.removeEntry('dir', { recursive: true }); await file.remove();
         console.log(await names(root) === '', await fails(file.getFile()), await fails(names(dir)));");
    assert_eq!(
        log,
        "directory true file note.txt B,note.txt\nnote.txt text/plain 0 true\nB file false\nnote.txt file true\n\
         [\"dir\", \"note.txt\"] [] null\nTypeMismatchError NotFoundError TypeError TypeError InvalidModificationError\n\
         new.txt dir,new.txt B\ntrue NotFoundError NotFoundError"
    );
}

#[test]
fn files_are_written_as_a_whole() {
    let log = run("const file = await root.getFileHandle('a', { create: true });
         const stream = await file.createWritable();
         console.log(stream instanceof WritableStream, stream.mode);
         await stream.write('hello'); await stream.write({ type: 'write', position: 1, data: new Uint8Array([97]) });
         await stream.seek(7); await stream.write(new Blob(['!'])); await stream.truncate(8);
         console.log((await file.getFile()).size, await fails(file.createWritable({ mode: 'exclusive' })), await fails(file.remove()));
         await stream.close();
         console.log(JSON.stringify(await read(file)));
         await write(file, 'J', { keepExistingData: true }); console.log((await read(file)).slice(0, 5));
         const lost = await file.createWritable(); await lost.write('lost'); await lost.abort();
         const wrong = await file.createWritable();
         console.log(await fails(wrong.write({ type: 'write' })), await fails(wrong.close()), await fails(wrong.write('a')));
         await new Response('piped').body.pipeTo(await file.createWritable({ mode: 'exclusive' }));
         console.log(await read(file), (await navigator.storage.estimate()).usageDetails.fileSystem);
         console.log(file.createSyncAccessHandle, typeof FileSystemSyncAccessHandle);");
    assert_eq!(
        log,
        "true siloed\n0 NoModificationAllowedError NoModificationAllowedError\n\"hallo\\u0000\\u0000!\"\nJallo\n\
         SyntaxError TypeError SyntaxError\npiped 262\nundefined undefined"
    );
}

#[test]
fn workers_write_files_directly() {
    let log = run_in_worker(
        "const file = await root.getFileHandle('a', { create: true });
         const access = await file.createSyncAccessHandle(), bytes = new Uint8Array(4);
         log(access.mode, access.write(new Uint8Array([1, 2, 3])), access.write(new Uint8Array([4]), { at: 5 }), access.getSize());
         log(access.read(bytes, { at: 1 }), bytes, access.read(bytes), access.read(bytes, { at: 100 }));
         access.truncate(2); access.flush();
         log(access.getSize(), await fails(file.createSyncAccessHandle()), await fails(file.createWritable()));
         access.close(); access.close();
         try { access.getSize() } catch (error) { log(error.name) }
         const reading = await Promise.all([1, 2].map(() => file.createSyncAccessHandle({ mode: 'read-only' })));
         try { reading[0].write(bytes) } catch (error) { log(error.name) }
         log(reading[1].read(bytes), await fails(file.createSyncAccessHandle({ mode: 'readwrite-unsafe' })));
         reading.forEach(access => access.close());
         await write(file, 'ab'); log(await read(file));",
    );
    assert_eq!(
        log,
        "readwrite 3 1 6\n4 4,3,0,0 1 0\n2 NoModificationAllowedError NoModificationAllowedError\nInvalidStateError\n\
         NoModificationAllowedError\n2 NoModificationAllowedError\nab"
    );
}

#[test]
fn handles_can_be_passed_on() {
    let log = run("const file = await root.getFileHandle('a', { create: true }); await write(file, 'text');
         const other = structuredClone({ file, root });
         console.log(other.file !== file, await other.file.isSameEntry(file), await read(other.file), other.root.kind);
         const id = await file.getUniqueId();
         console.log(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id),
             id === await other.file.getUniqueId(), id === await root.getUniqueId());
         const opened = await new Promise(done => { const request = indexedDB.open('d');
             request.onupgradeneeded = () => request.result.createObjectStore('s'); request.onsuccess = () => done(request.result) });
         const store = () => opened.transaction('s', 'readwrite').objectStore('s');
         await new Promise(done => store().put(file, 1).onsuccess = done);
         const kept = await new Promise(done => store().get(1).onsuccess = event => done(event.target.result));
         console.log(await read(kept));");
    assert_eq!(log, "true true text directory\ntrue true false\ntext");
}

#[test]
fn clearing_removes_files() {
    let mut page = Page::new("", &[]);
    let make = "navigator.storage.getDirectory().then(async root => {
        const file = await root.getFileHandle('a', { create: true }); globalThis.stream = await file.createWritable();
        await stream.write('abc'); console.log('written') })";
    assert_eq!(page.run(make), "written");
    let stores = spook_bindings::Embedder::stores(&*page.host);
    let key = stores.sizes().into_keys().next().unwrap();
    stores.clear(&key);
    let log = page.run(
        "stream.close().catch(error => console.log(error.name))
         .then(() => navigator.storage.estimate()).then(({ usage }) => console.log(usage))",
    );
    assert!(log.ends_with("NotFoundError\n0"), "{log}");
}
