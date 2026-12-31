//! `indexedDB`, and how much a page stores.

mod common;

use common::Page;

/// Waits for requests, and opens a database with a store of fruits.
const HELPERS: &str = "<script>
    const done = request => new Promise((resolve, reject) => {
        request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error) });
    const over = tx => new Promise(resolve => {
        tx.oncomplete = () => resolve('complete'); tx.onabort = () => resolve('abort ' + tx.error?.name) });
    const open = (version, upgrade) => { const request = indexedDB.open('db', version);
        request.onupgradeneeded = event => upgrade?.(request.result, request.transaction, event);
        return done(request) };
    const fruits = () => open(1, db => {
        const store = db.createObjectStore('fruits', { keyPath: 'id', autoIncrement: true });
        store.createIndex('color', 'color'); store.createIndex('tags', 'tags', { multiEntry: true });
        store.createIndex('name', 'name', { unique: true });
        for (const [name, color, ...tags] of [['apple', 'red', 'a', 'b'], ['cherry', 'red', 'b'],
            ['lemon', 'yellow', 'a']]) store.add({ name, color, tags }) });
    const show = (...values) => console.log(...values.map(value => JSON.stringify(value)));
</script>";

/// What a script logs that may wait.
fn log(script: &str) -> String {
    let source = format!(
        "{HELPERS}<script>(async () => {{ {script} }})().catch(error => console.log('failed', String(error)))</script>"
    );
    Page::new(&source, &[]).log()
}

#[test]
fn records_are_kept_by_key() {
    let output = log("const db = await fruits(), store = db.transaction('fruits').objectStore('fruits');
        show(await done(store.get(2)), await done(store.count()), await done(store.get(9)) === undefined);
        show((await done(store.getAll(IDBKeyRange.lowerBound(1, true)))).map(fruit => fruit.name));
        show(await done(store.getAllKeys()), [...db.objectStoreNames], [...store.indexNames]);");
    assert_eq!(
        output,
        "{\"name\":\"cherry\",\"color\":\"red\",\"tags\":[\"b\"],\"id\":2} 3 true\n\
         [\"cherry\",\"lemon\"]\n[1,2,3] [\"fruits\"] [\"color\",\"name\",\"tags\"]"
    );
}

#[test]
fn indexes_find_records_and_keep_them_apart() {
    let output = log("const db = await fruits(), tx = db.transaction('fruits', 'readwrite');
        const store = tx.objectStore('fruits');
        show(await done(store.index('color').getAllKeys('red')), await done(store.index('tags').count('a')));
        const request = store.add({ name: 'apple' });
        request.onerror = event => { event.preventDefault(); show(request.error.name) };
        show(await over(tx));
        const again = db.transaction('fruits', 'readwrite');
        again.objectStore('fruits').add({ name: 'plum' }); again.objectStore('fruits').add({ name: 'apple' });
        show(await over(again));
        show(await done(db.transaction('fruits').objectStore('fruits').count()));");
    assert_eq!(output, "[1,2] 2\n\"ConstraintError\"\n\"complete\"\n\"abort ConstraintError\"\n3");
}

#[test]
fn cursors_walk_and_change() {
    let output = log("const db = await fruits(), tx = db.transaction('fruits', 'readwrite'), seen = [];
        const request = tx.objectStore('fruits').index('color').openCursor(null, 'prev');
        request.onsuccess = () => { const cursor = request.result; if (!cursor) return;
            seen.push([cursor.key, cursor.primaryKey]);
            if (cursor.primaryKey === 2) cursor.delete();
            else cursor.update({ ...cursor.value, seen: true });
            cursor.continue() };
        show(await over(tx), seen);
        show((await done(db.transaction('fruits').objectStore('fruits').getAll())).map(f => [f.id, f.seen]));");
    assert_eq!(output, "\"complete\" [[\"yellow\",3],[\"red\",2],[\"red\",1]]\n[[1,true],[3,true]]");
}

#[test]
fn versions_change_while_nobody_else_is_there() {
    let output = log("const first = await fruits();
        first.onversionchange = event => { show(event.oldVersion, event.newVersion); first.close() };
        const second = await open(2, (db, tx, event) => { show(event.oldVersion, db.version);
            tx.objectStore('fruits').name = 'food'; db.createObjectStore('more') });
        show([...second.objectStoreNames], await done(second.transaction('food').objectStore('food').count()));
        second.close();
        await open(3, (db, tx) => { db.deleteObjectStore('food'); tx.abort() }).catch(e => show(e.name));
        await open(1).catch(error => show(error.name));
        show((await open()).version, await indexedDB.databases());");
    assert_eq!(
        output,
        "1 2\n1 2\n[\"food\",\"more\"] 3\n\"AbortError\"\n\"VersionError\"\n2 [{\"name\":\"db\",\"version\":2}]"
    );
}

#[test]
fn requests_wait_for_each_other_in_turn() {
    let output = log("const said = [], first = await open(1);
        const wait = (token, request) => new Promise(resolve => {
            request.onblocked = () => said.push(token + ' blocked');
            request.onsuccess = () => { said.push(token + ' done'); resolve();
                const db = request.result; if (!db) return;
                db.onversionchange = () => { said.push(token + ' asked'); setTimeout(() => db.close(), 0) } } });
        const all = [wait('open', indexedDB.open('db', 2)), wait('delete', indexedDB.deleteDatabase('db')),
            wait('again', indexedDB.open('db', 3)), wait('last', indexedDB.deleteDatabase('db'))];
        first.close(); await Promise.all(all); show(said)");
    assert_eq!(
        output,
        "[\"open done\",\"open asked\",\"delete blocked\",\"delete done\",\"again done\",\"again asked\",\
         \"last blocked\",\"last done\"]"
    );
}

#[test]
fn transactions_end_when_nothing_follows() {
    let output = log("const db = await fruits(), tx = db.transaction('fruits', 'readwrite');
        const store = tx.objectStore('fruits'); store.clear(); show(await over(tx));
        try { store.get(1) } catch (error) { show(error.name) }
        const other = db.transaction('fruits', 'readwrite'); other.objectStore('fruits').put({ name: 'fig' });
        db.onabort = event => show('bubbled', event.target === other); other.abort(); show(await over(other));
        show(await done(db.transaction('fruits').objectStore('fruits').count()));");
    assert_eq!(
        output,
        "\"complete\"\n\"TransactionInactiveError\"\n\"abort undefined\"\n\"bubbled\" true\n0"
    );
}

#[test]
fn values_and_keys_of_many_kinds_survive() {
    let output = log("const db = await open(1, db => db.createObjectStore('any'));
        const tx = db.transaction('any', 'readwrite'), store = tx.objectStore('any');
        const value = { map: new Map([[1, new Set(['x'])]]), date: new Date(5), blob: new Blob(['text']),
            bytes: new Uint8Array([1, 2]), big: 10n ** 30n, re: /a/gi }; value.self = value;
        store.put(value, 'value');
        for (const key of [[1, 'a'], new Date(3), 'b', -1, new Uint8Array([7]), Infinity]) store.put(0, key);
        const found = await done(store.get('value')), keys = await done(store.getAllKeys());
        console.log(found.self === found, found.map.get(1).has('x'), +found.date, await found.blob.text(),
            found.bytes, found.big, found.re);
        console.log(keys.map(key => key instanceof ArrayBuffer ? 'bytes' : key instanceof Date ? 'date'
            : String(key)).join(' '));
        try { db.transaction('any', 'readwrite').objectStore('any').put(0, {}) } catch (e) { show(e.name) }");
    assert!(output.starts_with("true true 5 text "), "{output}");
    assert!(output.ends_with("-1 Infinity date b value bytes 1,a\n\"DataError\""), "{output}");
}

#[test]
fn pages_learn_how_much_they_store() {
    let output = log("const before = (await navigator.storage.estimate()).usage, db = await fruits();
        const { usage, quota, usageDetails } = await navigator.storage.estimate();
        show(usage > before, quota > usage, usageDetails.indexedDB === usage, await navigator.storage.persist());");
    assert_eq!(output, "true true true false");
}

#[test]
fn what_fails_leaves_nothing_behind() {
    let output = log("const db = await fruits(), tx = db.transaction('fruits', 'readwrite');
        const store = tx.objectStore('fruits');
        store.add({ name: 'apple' }).onerror = event => event.preventDefault();
        show(await done(store.add({ name: 'fig' })));
        const request = indexedDB.open('other', 1);
        request.onupgradeneeded = () => { request.result.close();
            request.transaction.oncomplete = () => console.log('complete') };
        request.onerror = async () => { console.log(request.error.name);
            show((await indexedDB.databases()).map(info => info.name).sort()) }");
    assert_eq!(output, "4\ncomplete\nAbortError\n[\"db\",\"other\"]");
}
