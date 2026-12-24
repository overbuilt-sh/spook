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

#[test]
fn newer_algorithms() {
    let mut page = Page::new("", &[]);
    let log = run(
        &mut page,
        "const kem = 'ML-KEM-768', aes = { name: 'AES-GCM', length: 256 };
         const pair = await subtle.generateKey(kem, false, ['encapsulateKey', 'decapsulateKey']);
         const { sharedKey, ciphertext } = await subtle.encapsulateKey(kem, pair.publicKey, aes, true, ['encrypt']);
         const again = await subtle.decapsulateKey(kem, pair.privateKey, ciphertext, aes, true, ['decrypt']);
         console.log(hex(await subtle.exportKey('raw', sharedKey)) === hex(await subtle.exportKey('raw-secret', again)),
             ciphertext.byteLength, again.usages, await fails(subtle.exportKey('raw-seed', pair.privateKey)));
         const copy = structuredClone(pair.privateKey), found = await subtle.getPublicKey(copy, ['encapsulateBits']);
         console.log(copy.extractable, found.type, Object.keys(await subtle.exportKey('jwk', found)).join());
         console.log(hex(await subtle.digest({ name: 'cSHAKE128', outputLength: 32 }, text(''))),
             await fails(subtle.digest('cSHAKE128', text(''))), await fails(subtle.importKey('raw', new Uint8Array(32), 'KMAC256', true, ['sign'])));
         const argon = await subtle.importKey('raw-secret', text('password'), 'Argon2id', false, ['deriveKey']);
         const how = { name: 'Argon2id', nonce: new Uint8Array(16), parallelism: 1, memory: 64, passes: 1 };
         const made = await subtle.deriveKey(how, argon, 'ChaCha20-Poly1305', true, ['encrypt']);
         console.log(JSON.stringify(made.algorithm), (await subtle.exportKey('jwk', made)).alg);",
    );
    assert_eq!(
        log,
        "true 1088 [\"decrypt\"] InvalidAccessError\nfalse public alg,ext,key_ops,kty,pub\n\
         7f9c2ba4 TypeError NotSupportedError\n{\"name\":\"ChaCha20-Poly1305\"} C20P"
    );
}

#[test]
fn pages_can_ask_what_works() {
    let mut page = Page::new("", &[]);
    let log = run(
        &mut page,
        "const can = (...all) => SubtleCrypto.supports(...all) ? 1 : 0, hkdf = more =>
             ({ name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array, info: new Uint8Array, ...more });
         console.log(can('digest', 'SHA3-512'), can('digest', 'cSHAKE128'), can('digest', { name: 'KT128', outputLength: 256 }),
             can('digest', { name: 'SHA-256', future: 1 }), can('fly', 'HMAC'), can('sign', 'HMAC'));
         console.log(can('deriveKey', hkdf(), { name: 'HMAC', hash: 'SHA-256' }), can('deriveBits', hkdf(), 256),
             can('deriveBits', hkdf()), can('deriveBits', hkdf({ hash: { name: 'SHA-256', future: 1 } }), 256));
         console.log(can('wrapKey', 'AES-KW', 'HKDF'), can('unwrapKey', 'AES-KW', 'ML-DSA-44'),
             can('decapsulateKey', 'ML-KEM-512', 'AES-GCM'), can('decapsulateKey', 'ML-KEM-512', 'Ed25519'),
             can('getPublicKey', 'ECDSA'), can('getPublicKey', 'HMAC'));
         console.log(can('sign', { get name() { throw new Error } }), can('encrypt', { name: 'AES-GCM', iv: new Uint8Array(12), tagLength: 8 }));",
    );
    assert_eq!(log, "1 0 1 0 0 1\n1 1 0 0\n0 1 1 0 1 0\n0 0");
}
