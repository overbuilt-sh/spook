//! The newer algorithms: <https://wicg.github.io/webcrypto-modern-algos/>

use spook_crypto::{
    Argon2, Digest, DigestName, Generated, Key, KeyData, KeyFormat, Name, Operation, Params, Request, Usages,
    can, decapsulate, decrypt, derive, encapsulate, encrypt, export, generate, import, public_of, sign,
    verify,
};

fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2).map(|at| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).unwrap()).collect()
}

fn ask(name: Name, params: Params) -> Request {
    Request { name, params }
}

fn bytes(from: u8, to: u8) -> Vec<u8> {
    (from..=to).collect()
}

fn secret(name: Name, params: Params, secret: &[u8], usages: Usages) -> Key {
    let secret = KeyData::Bytes(secret.to_vec());
    import(KeyFormat::RawSecret, &secret, &ask(name, params), false, usages).unwrap()
}

fn content(data: KeyData) -> Vec<u8> {
    match data {
        KeyData::Bytes(bytes) => bytes,
        KeyData::Jwk(_) => panic!("this has no bytes"),
    }
}

#[test]
fn hashes_of_the_sponge() {
    let sha3 = Digest::plain(DigestName::Sha3_256).make(b"abc").unwrap();
    assert_eq!(sha3, hex("3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"));

    // The first sample of NIST for each.
    let data = [0, 1, 2, 3];
    let mut asked = Digest::plain(DigestName::CShake128);
    (asked.length, asked.customization) = (256, b"Email Signature".to_vec());
    let made = asked.make(&data).unwrap();
    assert_eq!(made, hex("c1c36925b6409a04f1b504fcbca9d82b4017277cb5ed2b2065fc1d3814d5aaf5"));
    // Bits are counted from the lowest one.
    asked.length = 11;
    assert_eq!(asked.make(&data).unwrap(), [0xc1, 0xc3 & 0b111]);

    let key = secret(Name::Kmac128, Params::KmacKey(None), &bytes(0x40, 0x5f), Usages::SIGN);
    let asked = ask(Name::Kmac128, Params::Kmac { length: 256, customization: Vec::new() });
    let code = sign(&asked, &key, &data).unwrap();
    assert_eq!(code, hex("e5780b0d3ea6f7d3a429c5706aa43a00fadbd7d49628839e3187243f456ee14e"));

    // <https://www.rfc-editor.org/rfc/rfc9861#section-5>
    let mut asked = Digest { length: 256, ..Digest::plain(DigestName::Kt128) };
    let made = asked.make(b"").unwrap();
    assert_eq!(made, hex("1ac2d450fc3b4205d19da7bfca1b37513c0803577ac7167f06fe2ce1f0ef39e5"));
    asked = Digest { separation: Some(6), length: 256, ..Digest::plain(DigestName::TurboShake128) };
    let made = asked.make(&[0xff]).unwrap();
    assert_eq!(made, hex("8ec9c66465ed0d4a6c35d13506718d687a25cb05c74cca1e42501abd83874a67"));
    asked.separation = Some(0x80);
    assert!(asked.make(b"").is_err());
}

#[test]
fn ciphers() {
    let usages = Usages::ENCRYPT.with(Usages::DECRYPT);
    let gcm = |iv: Vec<u8>, data, tag| Params::Gcm { iv, data, tag };

    // <https://www.rfc-editor.org/rfc/rfc7253#appendix-A>
    let key = secret(Name::AesOcb, Params::Plain, &bytes(0, 15), usages);
    let asked = ask(Name::AesOcb, gcm(hex("bbaa99887766554433221101"), bytes(0, 7), None));
    let hidden = encrypt(&asked, &key, &bytes(0, 7)).unwrap();
    assert_eq!(hidden, hex("6820b3657b6f615a5725bda0d3b4eb3a257c9af1f8f03009"));
    assert_eq!(decrypt(&asked, &key, &hidden).unwrap(), bytes(0, 7));
    for (iv, tag) in [(6, 64), (12, 96), (15, 128)] {
        let asked = ask(Name::AesOcb, gcm(vec![1; iv], Vec::new(), Some(tag)));
        let mut hidden = encrypt(&asked, &key, b"some text").unwrap();
        assert_eq!(hidden.len(), 9 + usize::from(tag) / 8);
        assert_eq!(decrypt(&asked, &key, &hidden).unwrap(), b"some text");
        hidden[3] ^= 1;
        assert!(decrypt(&asked, &key, &hidden).is_err() && decrypt(&asked, &key, &hidden[..5]).is_err());
    }

    // <https://www.rfc-editor.org/rfc/rfc8439#section-2.8.2>
    let key = secret(Name::ChaCha20, Params::Plain, &bytes(0x80, 0x9f), usages);
    let more = hex("50515253c0c1c2c3c4c5c6c7");
    let asked = ask(Name::ChaCha20, gcm(hex("070000004041424344454647"), more, None));
    let text =
        b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, \
        sunscreen would be it.";
    let mut hidden = encrypt(&asked, &key, text).unwrap();
    assert_eq!(hidden[..8], hex("d31a8d34648e60db"));
    assert_eq!(hidden[text.len()..], hex("1ae10b594f09e26a7e902ecbd0600691"));
    assert_eq!(decrypt(&asked, &key, &hidden).unwrap(), text);
    hidden[0] ^= 1;
    assert!(decrypt(&asked, &key, &hidden).is_err());
}

#[test]
fn passwords() {
    // <https://www.rfc-editor.org/rfc/rfc9106#section-5.3>
    let key = secret(Name::Argon2id, Params::Plain, &[1; 32], Usages::DERIVE_BITS);
    let asked = Argon2 {
        nonce: vec![2; 16],
        parallelism: 4,
        memory: 32,
        passes: 3,
        version: Some(0x13),
        secret: vec![3; 8],
        data: vec![4; 12],
    };
    let with = |asked: Argon2| ask(Name::Argon2id, Params::Argon2(asked));
    let made = derive(&with(asked.clone()), &key, Some(256), false).unwrap();
    assert_eq!(made, hex("0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"));
    // Nobody can make us use all memory.
    let greedy = with(Argon2 { memory: u32::MAX, ..asked.clone() });
    assert!(derive(&greedy, &key, Some(256), false).is_err());
    assert!(!can(Operation::DeriveBits, &greedy, Some(256)));
    let asked = with(asked);
    assert!(can(Operation::DeriveBits, &asked, Some(256)) && !can(Operation::DeriveBits, &asked, None));
}

fn pair(name: Name, usages: Usages) -> (Key, Key) {
    match generate(&ask(name, Params::Plain), true, usages).unwrap() {
        Generated::Pair(public, private) => (public, private),
        Generated::Secret(_) => panic!("there must be two"),
    }
}

/// Writes and reads both keys in all formats, and as they are stored.
fn travel(name: Name, public: &Key, private: &Key) {
    let is_hybrid = matches!(name, Name::MlKem768P256 | Name::MlKem768X25519 | Name::MlKem1024P384);
    let raw = |key: &Key, format| content(export(format, key).unwrap());
    for (key, own, container) in
        [(public, KeyFormat::RawPublic, KeyFormat::Spki), (private, KeyFormat::RawSeed, KeyFormat::Pkcs8)]
    {
        let expected = raw(key, own);
        for format in [own, container, KeyFormat::Jwk] {
            let made = export(format, key);
            if format == container && is_hybrid {
                assert_eq!(made.unwrap_err().name, "NotSupportedError");
                continue;
            }
            let again = import(format, &made.unwrap(), &ask(name, Params::Plain), true, key.usages).unwrap();
            assert_eq!((again.kind, raw(&again, own)), (key.kind, expected.clone()));
        }
        let stored = Key::from_bytes(&key.to_bytes().unwrap()).unwrap();
        assert_eq!((stored.usages, raw(&stored, own)), (key.usages, expected.clone()));
        let short = KeyData::Bytes(expected[1..].to_vec());
        let refused = import(own, &short, &ask(name, Params::Plain), true, key.usages);
        assert_eq!(refused.unwrap_err().name, "DataError");
        assert!(export(KeyFormat::Raw, key).is_err());
    }
    let again = public_of(private, public.usages).unwrap();
    assert_eq!(raw(&again, KeyFormat::RawPublic), raw(public, KeyFormat::RawPublic));
}

#[test]
fn signatures_of_lattices() {
    for name in [Name::MlDsa44, Name::MlDsa65, Name::MlDsa87] {
        let (public, private) = pair(name, Usages::SIGN.with(Usages::VERIFY));
        travel(name, &public, &private);
        let with = |context: &[u8]| ask(name, Params::Context(context.to_vec()));
        let signature = sign(&with(b"here"), &private, b"text").unwrap();
        assert_eq!(verify(&with(b"here"), &public, &signature, b"text"), Ok(true));
        assert_eq!(verify(&with(b"there"), &public, &signature, b"text"), Ok(false));
        assert_eq!(verify(&with(b"here"), &public, &signature, b"test"), Ok(false));
        assert_eq!(sign(&with(&[0; 256]), &private, b"").unwrap_err().name, "OperationError");
    }
}

#[test]
fn secrets_for_the_owner_of_a_key() {
    let usages = Usages::ENCAPSULATE_BITS.with(Usages::DECAPSULATE_BITS);
    for (name, length) in [
        (Name::MlKem512, 768),
        (Name::MlKem768, 1088),
        (Name::MlKem1024, 1568),
        (Name::MlKem768P256, 1153),
        (Name::MlKem768X25519, 1120),
        (Name::MlKem1024P384, 1665),
    ] {
        let (public, private) = pair(name, usages);
        travel(name, &public, &private);
        let asked = ask(name, Params::Plain);
        let (secret, sent) = encapsulate(&asked, &public, false).unwrap();
        assert_eq!((secret.len(), sent.len()), (32, length));
        assert_eq!(decapsulate(&asked, &private, &sent, false).as_ref(), Ok(&secret));
        // Something else gives another secret, not a mistake, except for a point
        // that is not on its curve.
        let changed = [&[sent[0] ^ 1], &sent[1..]].concat();
        assert_ne!(decapsulate(&asked, &private, &changed, false).unwrap(), secret);
        assert!(decapsulate(&asked, &private, &sent[1..], false).is_err());
        assert!(decapsulate(&asked, &private, &sent, true).is_err(), "the key is not for this");
        assert!(encapsulate(&asked, &private, false).is_err());
    }
}

/// The start of a test vector:
/// <https://www.ietf.org/archive/id/draft-irtf-cfrg-concrete-hybrid-kems-04.html#appendix-B.1>
#[test]
fn seeds_give_the_same_keys_everywhere() {
    let seed = KeyData::Bytes(vec![0; 32]);
    let asked = ask(Name::MlKem768P256, Params::Plain);
    let private = import(KeyFormat::RawSeed, &seed, &asked, false, Usages::DECAPSULATE_BITS).unwrap();
    let public = public_of(&private, Usages::default()).unwrap();
    let made = content(export(KeyFormat::RawPublic, &public).unwrap());
    assert_eq!(made[..22], hex("3d209f716752f6408e7f89bceef97ac3885300453779"));
}

/// <https://www.rfc-editor.org/rfc/rfc9881#section-6>
#[test]
fn private_keys_need_their_seed() {
    for name in [Name::MlDsa44, Name::MlKem768] {
        let usages = if name == Name::MlDsa44 { Usages::SIGN } else { Usages::DECAPSULATE_KEY };
        let (_, private) = pair(name, usages);
        let whole = content(export(KeyFormat::Pkcs8, &private).unwrap());
        let read = |bytes: Vec<u8>| {
            let read =
                import(KeyFormat::Pkcs8, &KeyData::Bytes(bytes), &ask(name, Params::Plain), false, usages);
            read.map(drop).map_err(|fault| fault.name)
        };
        assert_eq!(read(whole.clone()), Ok(()));
        // The long form alone, but of a length that is wrong.
        let seed = content(export(KeyFormat::RawSeed, &private).unwrap());
        let mut other = whole.clone();
        let at = other.len() - seed.len() - 2;
        other[at] = 4;
        assert_eq!(read(other), Err("DataError"));
        assert_eq!(read(whole[..whole.len() - 1].to_vec()), Err("DataError"));
    }
}
