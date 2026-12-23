//! Known results, and keys that are written and read again.

use spook_crypto::{
    Curve, Generated, Hash, Key, KeyData, KeyFormat, Name, Params, Request, Usages, decrypt, derive, digest,
    encrypt, export, generate, import, sign, unwrap, verify, wrap,
};
use std::sync::Arc;

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|at| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).unwrap()).collect()
}

fn ask(name: Name, params: Params) -> Request {
    Request { name, params }
}

fn secret(name: Name, params: Params, bytes: &[u8], usages: Usages) -> Key {
    import(KeyFormat::Raw, &KeyData::Bytes(bytes.to_vec()), &ask(name, params), false, usages).unwrap()
}

const CIPHER: Usages = Usages::ENCRYPT.with(Usages::DECRYPT);
const SIGNATURE: Usages = Usages::SIGN.with(Usages::VERIFY);

#[test]
fn hashes_and_what_is_made_of_them() {
    let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(digest(Hash::Sha256, b"abc"), hex(expected));

    // <https://www.rfc-editor.org/rfc/rfc4231#section-4.3>
    let params = Params::Hmac { hash: Hash::Sha256, length: None };
    let (key, asked) = (secret(Name::Hmac, params, b"Jefe", SIGNATURE), ask(Name::Hmac, Params::Plain));
    let code = sign(&asked, &key, b"what do ya want for nothing?").unwrap();
    assert_eq!(code, hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"));
    assert_eq!(verify(&asked, &key, &code, b"what do ya want for nothing?"), Ok(true));
    assert_eq!(verify(&asked, &key, &code[..31], b"what do ya want for nothing?"), Ok(false));

    // <https://www.rfc-editor.org/rfc/rfc5869#appendix-A.1>
    let key = secret(Name::Hkdf, Params::Plain, &[0x0b; 22], Usages::DERIVE_BITS);
    let (salt, info) = (hex("000102030405060708090a0b0c"), hex("f0f1f2f3f4f5f6f7f8f9"));
    let asked = ask(Name::Hkdf, Params::Hkdf { hash: Hash::Sha256, salt, info });
    let bits = derive(&asked, &key, Some(42 * 8), false).unwrap();
    let expected = "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865";
    assert_eq!(bits, hex(expected));
    assert!(derive(&asked, &key, Some(255 * 32 * 8 + 8), false).is_err());
    assert!(derive(&asked, &key, Some(8), true).is_err(), "the key is not for this");

    // <https://www.rfc-editor.org/rfc/rfc6070>
    let key = secret(Name::Pbkdf2, Params::Plain, b"password", Usages::DERIVE_BITS);
    let params = Params::Pbkdf2 { hash: Hash::Sha1, salt: b"salt".to_vec(), iterations: 4096 };
    let bits = derive(&ask(Name::Pbkdf2, params), &key, Some(160), false).unwrap();
    assert_eq!(bits, hex("4b007901b765489abead49d926f721d065a429c1"));
}

#[test]
fn counters_start_over_within_their_bits() {
    let key = secret(Name::AesCtr, Params::Plain, &[7; 16], CIPHER);
    let count = |counter: &[u8], length, data: &[u8]| {
        encrypt(&ask(Name::AesCtr, Params::Ctr { counter: counter.to_vec(), length }), &key, data)
    };
    // The second block of 4 bits that are full has the same counter as the first
    // of 4 bits that are empty.
    let full = count(&[0xff; 16], 4, &[0; 32]).unwrap();
    let mut empty = [0xff; 16];
    empty[15] = 0xf0;
    assert_eq!(full[16..], count(&empty, 4, &[0; 16]).unwrap());
    assert_eq!(full[..16], count(&[0xff; 16], 128, &[0; 16]).unwrap());
    assert!(count(&empty, 4, &[0; 16 * 16]).is_ok());
    assert!(count(&empty, 4, &[0; 16 * 16 + 1]).is_err());
}

#[test]
fn tags_can_be_short() {
    // The fourth test case of the paper that defines GCM.
    let key = secret(Name::AesGcm, Params::Plain, &hex("feffe9928665731c6d6a8f9467308308"), CIPHER);
    let text = hex(concat!(
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72",
        "1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39"
    ));
    let more = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
    for (iv, tag) in [
        ("cafebabefacedbaddecaf888", "5bc94fbc3221a5db94fae95ae7121a47"),
        ("cafebabefacedbad", "3612d2e79e3b0785561be14aaca2fccb"),
    ] {
        for size in [32, 64, 96, 128] {
            let params = Params::Gcm { iv: hex(iv), data: more.clone(), tag: Some(size) };
            let asked = ask(Name::AesGcm, params);
            let mut made = encrypt(&asked, &key, &text).unwrap();
            assert_eq!(made[text.len()..], hex(tag)[..usize::from(size) / 8]);
            assert_eq!(decrypt(&asked, &key, &made).unwrap(), text);
            *made.last_mut().unwrap() ^= 1;
            assert!(decrypt(&asked, &key, &made).is_err());
        }
    }
}

/// Writes and reads a key in all formats that it has, and as it is stored.
fn copies(key: &Key, asked: &Request) -> Vec<Key> {
    let mut all = vec![Key::from_bytes(&key.to_bytes().unwrap()).unwrap()];
    for format in [KeyFormat::Raw, KeyFormat::Spki, KeyFormat::Pkcs8, KeyFormat::Jwk] {
        if let Ok(data) = export(format, key) {
            all.push(import(format, &data, asked, true, key.usages).unwrap());
        }
    }
    assert!(all.len() >= 3, "{key:?}");
    for copy in &all {
        assert_eq!((copy.kind, &copy.algorithm, copy.usages), (key.kind, &key.algorithm, key.usages));
    }
    all
}

#[test]
fn signatures_hold_after_keys_were_written_and_read() {
    let hash = Hash::Sha256;
    let rsa = Params::RsaGenerate { bits: 1024, exponent: vec![1, 0, 1], hash };
    let curve = |curve: Curve| Params::Curve(curve.name().to_owned());
    for (name, params, imported, signed) in [
        (Name::RsaPkcs1, rsa.clone(), Params::Hash(hash), Params::Plain),
        (Name::RsaPss, rsa, Params::Hash(hash), Params::Pss { salt: 20 }),
        (Name::Ecdsa, curve(Curve::P256), curve(Curve::P256), Params::Hash(Hash::Sha512)),
        (Name::Ecdsa, curve(Curve::P384), curve(Curve::P384), Params::Hash(Hash::Sha1)),
        (Name::Ecdsa, curve(Curve::P521), curve(Curve::P521), Params::Hash(Hash::Sha1)),
        (Name::Ed25519, Params::Plain, Params::Plain, Params::Plain),
    ] {
        let Ok(Generated::Pair(public, private)) = generate(&ask(name, params), true, SIGNATURE) else {
            panic!("{name:?}")
        };
        let (imported, signed) = (ask(name, imported), ask(name, signed));
        for private in copies(&private, &imported) {
            let mut signature = sign(&signed, &private, b"text").unwrap();
            for public in copies(&public, &imported) {
                assert_eq!(verify(&signed, &public, &signature, b"text"), Ok(true), "{name:?}");
                assert_eq!(verify(&signed, &public, &signature, b"next"), Ok(false), "{name:?}");
            }
            signature[3] ^= 1;
            assert_eq!(verify(&signed, &public, &signature, b"text"), Ok(false), "{name:?}");
        }
    }
}

#[test]
fn both_sides_agree_on_a_secret() {
    for (name, params) in [
        (Name::Ecdh, Params::Curve("P-256".to_owned())),
        (Name::Ecdh, Params::Curve("P-521".to_owned())),
        (Name::X25519, Params::Plain),
    ] {
        let asked = ask(name, params);
        let pair = || match generate(&asked, true, Usages::DERIVE_BITS) {
            Ok(Generated::Pair(public, private)) => (Arc::new(public), private),
            other => panic!("{other:?}"),
        };
        let ((public_a, private_a), (public_b, private_b)) = (pair(), pair());
        let agree = |mine: &Key, theirs: &Arc<Key>, length| {
            derive(&ask(name, Params::Public(theirs.clone())), mine, length, false)
        };
        let all = agree(&private_a, &public_b, None).unwrap();
        assert_eq!(all, agree(&copies(&private_b, &asked)[0], &public_a, None).unwrap());
        let few = agree(&private_a, &public_b, Some(12)).unwrap();
        assert_eq!(few, [all[0], all[1] & 0xf0]);
        assert!(agree(&private_a, &public_b, Some(all.len() as u32 * 8 + 1)).is_err());
        assert!(agree(&private_a, &Arc::new(private_b), None).is_err());
    }
    // A point of small order.
    let import = |bytes: Vec<u8>, format, usages| {
        import(format, &KeyData::Bytes(bytes), &ask(Name::X25519, Params::Plain), true, usages).unwrap()
    };
    let private = [hex("302e020100300506032b656e04220420"), vec![5; 32]].concat();
    let private = import(private, KeyFormat::Pkcs8, Usages::DERIVE_BITS);
    let zero = Arc::new(import(vec![0; 32], KeyFormat::Raw, Usages::default()));
    assert!(derive(&ask(Name::X25519, Params::Public(zero)), &private, None, false).is_err());
}

#[test]
fn keys_travel_in_others() {
    // <https://www.rfc-editor.org/rfc/rfc3394#section-4.1>
    let usages = Usages::WRAP_KEY.with(Usages::UNWRAP_KEY);
    let bytes = hex("000102030405060708090A0B0C0D0E0F");
    let (key, asked) = (secret(Name::AesKw, Params::Plain, &bytes, usages), ask(Name::AesKw, Params::Plain));
    let content = hex("00112233445566778899AABBCCDDEEFF");
    let mut wrapped = wrap(&asked, &key, &content).unwrap();
    assert_eq!(wrapped, hex("1FA68B0A8112B447AEF34BD8FB5A7B829D3E862371D2CFE5"));
    assert_eq!(unwrap(&asked, &key, &wrapped).unwrap(), content);
    wrapped[0] ^= 1;
    assert!(unwrap(&asked, &key, &wrapped).is_err());

    let hash = Hash::Sha256;
    let params = Params::RsaGenerate { bits: 1024, exponent: vec![0, 1, 0, 1], hash };
    let made = generate(&ask(Name::RsaOaep, params), true, CIPHER.with(usages)).unwrap();
    let Generated::Pair(public, private) = made else { panic!() };
    assert_eq!(public.usages, Usages::ENCRYPT.with(Usages::WRAP_KEY));
    let asked = ask(Name::RsaOaep, Params::Oaep { label: b"label".to_vec() });
    let wrapped = wrap(&asked, &public, &content).unwrap();
    for private in copies(&private, &ask(Name::RsaOaep, Params::Hash(hash))) {
        assert_eq!(unwrap(&asked, &private, &wrapped).unwrap(), content);
    }
    let other = ask(Name::RsaOaep, Params::Oaep { label: Vec::new() });
    assert!(unwrap(&other, &private, &wrapped).is_err());
    assert!(wrap(&asked, &public, &[0; 200]).is_err());
}

#[test]
fn wrong_keys_and_uses_are_refused() {
    let plain = |name| ask(name, Params::Plain);
    let fault = |request: &Request, bytes: &[u8], usages, is_extractable| {
        let data = KeyData::Bytes(bytes.to_vec());
        import(KeyFormat::Raw, &data, request, is_extractable, usages).unwrap_err().name
    };
    assert_eq!(fault(&plain(Name::AesCbc), &[0; 15], CIPHER, true), "DataError");
    assert_eq!(fault(&plain(Name::AesCbc), &[0; 16], Usages::SIGN, true), "SyntaxError");
    assert_eq!(fault(&plain(Name::AesCbc), &[0; 16], Usages::default(), true), "SyntaxError");
    assert_eq!(fault(&plain(Name::Hkdf), &[0; 16], Usages::DERIVE_BITS, true), "SyntaxError");
    let curve = ask(Name::Ecdsa, Params::Curve("P-256".to_owned()));
    assert_eq!(fault(&curve, &[4; 65], Usages::VERIFY, true), "DataError");

    let key = secret(Name::AesCbc, Params::Plain, &[0; 16], Usages::ENCRYPT);
    assert_eq!(export(KeyFormat::Raw, &key).unwrap_err().name, "InvalidAccessError");
    let asked = ask(Name::AesCbc, Params::Cbc { iv: vec![0; 16] });
    assert!(encrypt(&asked, &key, b"text").is_ok());
    assert_eq!(decrypt(&asked, &key, b"text").unwrap_err().name, "InvalidAccessError");
}

#[test]
fn curves_give_known_results() {
    let read = |name, format, bytes: Vec<u8>, usages| {
        import(format, &KeyData::Bytes(bytes), &ask(name, Params::Plain), true, usages).unwrap()
    };
    let pkcs8 = |id: u8, seed: &str| {
        [&hex("302e020100300506032b65")[..], &[id], &hex("04220420"), &hex(seed)].concat()
    };

    // <https://www.rfc-editor.org/rfc/rfc8032#section-7.1>, the second test
    let seed = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
    let point = hex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c");
    let expected = hex(concat!(
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da",
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
    ));
    let asked = ask(Name::Ed25519, Params::Plain);
    let private = read(Name::Ed25519, KeyFormat::Pkcs8, pkcs8(0x70, seed), Usages::SIGN);
    let public = read(Name::Ed25519, KeyFormat::Raw, point, Usages::VERIFY);
    assert_eq!(sign(&asked, &private, &[0x72]).unwrap(), expected);
    assert_eq!(verify(&asked, &public, &expected, &[0x72]), Ok(true));
    assert_eq!(verify(&asked, &public, &expected[..63], &[0x72]), Ok(false));
    // This would be valid for any text.
    let weak = read(Name::Ed25519, KeyFormat::Raw, [&[1][..], &[0; 31]].concat(), Usages::VERIFY);
    assert_eq!(verify(&asked, &weak, &[&[1][..], &[0; 63]].concat(), b"any"), Ok(false));

    // <https://www.rfc-editor.org/rfc/rfc7748#section-6.1>
    let seed = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    let private = read(Name::X25519, KeyFormat::Pkcs8, pkcs8(0x6e, seed), Usages::DERIVE_BITS);
    let other = hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let other = Arc::new(read(Name::X25519, KeyFormat::Raw, other, Usages::default()));
    let shared = derive(&ask(Name::X25519, Params::Public(other)), &private, None, false).unwrap();
    assert_eq!(shared, hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"));
}
