//! `crypto.subtle`

mod common;

use common::Page;

/// Runs the inside of an async function, and returns what it logs.
fn run(page: &mut Page, script: &str) -> String {
    page.run(&format!(
        "(async () => {{ const {{ subtle }} = crypto, text = value => new TextEncoder().encode(value),
           hex = buffer => new Uint8Array(buffer).toHex(),
           fails = async promise => {{ try {{ await promise; return 'works' }} catch (error) {{ return error.name }} }};
           {script} }})().catch(error => console.log(String(error)))"
    ))
}

#[test]
fn keys_work_and_travel() {
    let mut page = Page::new("", &[]);
    let log = run(
        &mut page,
        "console.log(hex(await subtle.digest('sha-1', text('abc'))));
         const { publicKey, privateKey } =
             await subtle.generateKey({ name: 'ecdsa', namedCurve: 'P-256' }, false, ['verify', 'sign']);
         console.log(privateKey.type, privateKey.extractable, JSON.stringify(privateKey.algorithm), privateKey.usages);
         const how = { name: 'ECDSA', hash: 'SHA-256' }, signature = await subtle.sign(how, privateKey, text('hi'));
         console.log(await subtle.verify(how, publicKey, signature, text('hi')),
             await subtle.verify(how, publicKey, signature, text('ho')));
         const copy = structuredClone(privateKey);
         console.log(copy !== privateKey, await subtle.verify(how, publicKey, await subtle.sign(how, copy, text('a')), text('a')));
         console.log(Object.keys(await subtle.exportKey('jwk', publicKey)).join());
         const outer = await subtle.generateKey({ name: 'AES-KW', length: 192 }, false, ['wrapKey', 'unwrapKey']);
         const inner = await subtle.generateKey({ name: 'HMAC', hash: 'SHA-512' }, true, ['sign']);
         const wrapped = await subtle.wrapKey('jwk', inner, outer, 'AES-KW');
         const again = await subtle.unwrapKey('jwk', wrapped, outer, 'AES-KW', { name: 'HMAC', hash: 'SHA-512' }, true, ['sign']);
         console.log(again.algorithm.length, hex(await subtle.exportKey('raw', again)) === hex(await subtle.exportKey('raw', inner)));
         const secret = await subtle.importKey('raw', text('password'), 'PBKDF2', false, ['deriveKey']);
         const made = await subtle.deriveKey({ name: 'PBKDF2', hash: 'SHA-256', salt: text('salt'), iterations: 1000 },
             secret, { name: 'AES-GCM', length: 256 }, true, ['encrypt', 'decrypt']);
         const gcm = { name: 'AES-GCM', iv: new Uint8Array(12) }, hidden = await subtle.encrypt(gcm, made, text('hidden'));
         console.log(hidden.byteLength, new TextDecoder().decode(await subtle.decrypt(gcm, made, hidden)));",
    );
    assert_eq!(
        log,
        "a9993e364706816aba3e25717850c26c9cd0d89d\n\
         private false {\"name\":\"ECDSA\",\"namedCurve\":\"P-256\"} [\"sign\"]\n\
         true false\ntrue true\ncrv,ext,key_ops,kty,x,y\n1024 true\n22 hidden"
    );
}

#[test]
fn mistakes_have_the_right_names() {
    let mut page = Page::new("", &[]);
    let log = run(
        &mut page,
        "const aes = usages => subtle.importKey('raw', new Uint8Array(16), 'AES-CBC', false, usages);
         const key = await aes(['encrypt']);
         console.log(await fails(subtle.digest('MD5', text(''))), await fails(subtle.digest({}, text(''))),
             await fails(subtle.digest('SHA-1', 'text')), await fails(aes([])), await fails(aes(['fly'])),
             await fails(subtle.exportKey('raw', key)), await fails(subtle.encrypt('AES-CBC', key, text(''))),
             await fails(subtle.encrypt({ name: 'AES-CBC', iv: text('short') }, key, text(''))),
             await fails(subtle.decrypt({ name: 'AES-CBC', iv: new Uint8Array(16) }, key, text(''))),
             await fails(subtle.importKey('raw', text('short'), 'AES-CBC', false, ['encrypt'])));",
    );
    assert_eq!(
        log,
        "NotSupportedError TypeError TypeError SyntaxError TypeError InvalidAccessError TypeError OperationError \
         InvalidAccessError DataError"
    );
}

/// Keys that may not be extracted stay so, wherever they go.
#[test]
fn hidden_keys_stay_hidden() {
    let mut page = Page::new("", &[]);
    let log = run(
        &mut page,
        "const seen = [], secret = 'c2VjcmV0c2VjcmV0c2VjcmV0', bytes = Uint8Array.fromBase64(secret);
         const outer = await subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'wrapKey', 'unwrapKey']);
         const how = { name: 'AES-GCM', iv: new Uint8Array(12) };
         const wrapped = await subtle.encrypt(how, outer, text(JSON.stringify({ kty: 'oct', k: secret })));
         const parse = JSON.parse;
         JSON.parse = value => { seen.push(value); return parse(value) };
         for (const name of ['alg', 'k', 'ext', 'use', 'key_ops', 'toJSON'])
             Object.defineProperty(Object.prototype, name, { configurable: true, get() { seen.push(this); } });
         const hash = { name: 'HMAC', hash: 'SHA-256' };
         const key = await subtle.unwrapKey('jwk', wrapped, outer, how, hash, false, ['sign']);
         JSON.parse = parse;
         console.log(seen.length);
         for (const name of ['alg', 'k', 'ext', 'use', 'key_ops', 'toJSON']) delete Object.prototype[name];

         const done = request => new Promise((resolve, reject) => {
             request.onsuccess = () => resolve(request.result); request.onerror = () => reject(request.error) });
         const opening = indexedDB.open('keys', 1);
         opening.onupgradeneeded = () => opening.result.createObjectStore('keys');
         const db = await done(opening);
         await done(db.transaction('keys', 'readwrite').objectStore('keys').put({ key }, 1));
         const { key: stored } = await done(db.transaction('keys').objectStore('keys').get(1));
         const code = hex(await subtle.sign('HMAC', key, text('a')));
         for (const copy of [key, structuredClone(key), stored]) {
             const errors = [];
             for (const promise of [subtle.exportKey('raw', copy), subtle.exportKey('jwk', copy),
                 subtle.wrapKey('raw', copy, outer, how), subtle.wrapKey('jwk', copy, outer, how)]
                 // One can fail while another is waited for.
                 .map(promise => { promise.catch(() => {}); return promise }))
                 await promise.catch(error => errors.push(error.name, error.message, error.stack));
             const shown = [String(copy), JSON.stringify(copy), Object.getOwnPropertyNames(copy), ...errors].join();
             console.log(copy.extractable, errors.filter(error => error === 'InvalidAccessError').length,
                 shown.includes(secret) || shown.includes(hex(bytes)), hex(await subtle.sign('HMAC', copy, text('a'))) === code);
         }",
    );
    assert_eq!(log, "0\nfalse 4 false true\nfalse 4 false true\nfalse 4 false true");
}
