//! <https://w3c.github.io/webcrypto/#subtlecrypto-interface>

use super::key::CryptoKey;
use super::request;
use crate::html::structured_clone::new_buffer;
use crate::jobs;
use crate::webidl::Member::Async;
use crate::webidl::{Cx, Interface, interface};
use spook_crypto::{self as crypto, Fault, Generated, Jwk, Key, KeyData, KeyFormat, Operation};
use spook_js::{Error, JsResult, Value};
use std::sync::Arc;

fn throw<T>(cx: &mut Cx, fault: Fault) -> JsResult<T> {
    match fault.name {
        "TypeError" => cx.type_error(fault.message),
        name => cx.throw(name, fault.message),
    }
}

const BROKEN: Fault = Fault { name: "OperationError", message: "The browser failed at this" };

/// A promise for what `make` makes of the result of `work`, which another
/// thread does.
fn promise<T: Send + 'static>(
    cx: &mut Cx,
    work: impl FnOnce() -> crypto::Result<T> + Send + 'static,
    make: impl FnOnce(&mut Cx, T) -> JsResult + 'static,
) -> JsResult {
    let promise = cx.vm.new_host_promise();
    jobs::start(cx, vec![promise.into()], work, |cx, values, result| {
        let result = match result.unwrap_or(Err(BROKEN)) {
            Ok(result) => make(cx, result),
            Err(fault) => throw(cx, fault),
        };
        let result = match result {
            Ok(value) => Ok(value),
            Err(Error::Exception(error)) => Err(error),
            Err(_) => return,
        };
        if let Value::Object(promise) = values[0] {
            cx.vm.settle_promise(promise, result);
        }
    });
    Ok(promise.into())
}

fn key(cx: &mut Cx, index: usize) -> JsResult<Arc<Key>> {
    match cx.state_of::<CryptoKey>(cx.arg(index)) {
        Some(key) => Ok(key.0.clone()),
        None => cx.type_error("The key must be a CryptoKey"),
    }
}

fn key_object(cx: &mut Cx, key: Key) -> JsResult {
    cx.create("CryptoKey", CryptoKey(Arc::new(key)))
}

/// An algorithm, a key and data, for the four operations that have those.
fn apply(
    cx: &mut Cx,
    operation: Operation,
    work: fn(&crypto::Request, &Key, &[u8]) -> crypto::Result<Vec<u8>>,
) -> JsResult {
    let (key, data) = (key(cx, 1)?, cx.arg(2));
    request::check_bytes(cx, data)?;
    let asked = request::normalize(cx, cx.arg(0), operation)?;
    let data = request::bytes(cx, data)?;
    promise(cx, move || work(&asked, &key, &data), new_buffer)
}

fn verify(cx: &mut Cx) -> JsResult {
    let (key, signature, data) = (key(cx, 1)?, cx.arg(2), cx.arg(3));
    request::check_bytes(cx, signature)?;
    request::check_bytes(cx, data)?;
    let asked = request::normalize(cx, cx.arg(0), Operation::Verify)?;
    let (signature, data) = (request::bytes(cx, signature)?, request::bytes(cx, data)?);
    promise(cx, move || crypto::verify(&asked, &key, &signature, &data), |_, is_valid| Ok(is_valid.into()))
}

fn digest(cx: &mut Cx) -> JsResult {
    let data = cx.arg(1);
    request::check_bytes(cx, data)?;
    let hash = request::hash(cx, cx.arg(0))?;
    let data = request::bytes(cx, data)?;
    promise(cx, move || Ok(crypto::digest(hash, &data)), new_buffer)
}

fn generate(cx: &mut Cx) -> JsResult {
    let (is_extractable, usages) = (cx.bool(1), request::usages(cx, 2)?);
    let asked = request::normalize(cx, cx.arg(0), Operation::Generate)?;
    promise(
        cx,
        move || crypto::generate(&asked, is_extractable, usages),
        |cx, made| match made {
            Generated::Secret(key) => key_object(cx, key),
            Generated::Pair(public, private) => {
                let pair = cx.vm.new_object();
                for (name, key) in [("privateKey", private), ("publicKey", public)] {
                    let key = key_object(cx, key)?;
                    cx.put(pair, name, key);
                }
                Ok(pair.into())
            }
        },
    )
}

fn derive_bits(cx: &mut Cx) -> JsResult {
    let (key, length) = (key(cx, 1)?, request::nullable_length(cx, 2)?);
    let asked = request::normalize(cx, cx.arg(0), Operation::DeriveBits)?;
    promise(cx, move || crypto::derive(&asked, &key, length, false), new_buffer)
}

fn derive_key(cx: &mut Cx) -> JsResult {
    let (key, is_extractable, usages) = (key(cx, 1)?, cx.bool(3), request::usages(cx, 4)?);
    let asked = request::normalize(cx, cx.arg(0), Operation::DeriveBits)?;
    let import = request::normalize(cx, cx.arg(2), Operation::Import)?;
    let length = request::normalize(cx, cx.arg(2), Operation::KeyLength)?;
    let work = move || {
        let bits = crypto::derive_for(&asked, &key, &length)?;
        crypto::import(KeyFormat::Raw, &KeyData::Bytes(bits), &import, is_extractable, usages)
    };
    promise(cx, work, key_object)
}

fn import(cx: &mut Cx) -> JsResult {
    let (format, given) = (request::format(cx, 0)?, cx.arg(1));
    let is_bytes = cx.vm.buffer_source_range(given).is_some();
    let jwk = match given {
        _ if is_bytes => {
            request::check_bytes(cx, given)?;
            None
        }
        Value::Object(object) => Some(request::jwk(cx, object)?),
        Value::Undefined | Value::Null => Some(Jwk::default()),
        _ => return cx.type_error("The key must be bytes or an object"),
    };
    let (is_extractable, usages) = (cx.bool(3), request::usages(cx, 4)?);
    let asked = request::normalize(cx, cx.arg(2), Operation::Import)?;
    let data = match jwk {
        Some(jwk) if format == KeyFormat::Jwk => KeyData::Jwk(Box::new(jwk)),
        None if format != KeyFormat::Jwk => KeyData::Bytes(request::bytes(cx, given)?),
        _ => return cx.type_error("The key does not have this format"),
    };
    promise(cx, move || crypto::import(format, &data, &asked, is_extractable, usages), key_object)
}

fn export(cx: &mut Cx) -> JsResult {
    let (format, key) = (request::format(cx, 0)?, key(cx, 1)?);
    promise(
        cx,
        move || crypto::export(format, &key),
        |cx, data| match data {
            KeyData::Bytes(bytes) => new_buffer(cx, bytes),
            KeyData::Jwk(jwk) => {
                let object = cx.vm.new_object();
                for (name, member) in jwk.members() {
                    let value = match member {
                        crypto::Member::Text(text) => cx.vm.new_string(&text),
                        crypto::Member::Flag(flag) => flag.into(),
                        crypto::Member::List(names) => {
                            let names = names.iter().map(|name| cx.vm.new_string(name)).collect();
                            cx.vm.new_array(names).into()
                        }
                    };
                    cx.put(object, name, value);
                }
                Ok(object.into())
            }
        },
    )
}

/// The operation has a name of its own for algorithms that only wrap keys.
/// Others encrypt what was exported, with the same parameters.
fn wrap(cx: &mut Cx) -> JsResult {
    let (format, inner, outer) = (request::format(cx, 0)?, key(cx, 1)?, key(cx, 2)?);
    let asked = request::normalize(cx, cx.arg(3), Operation::Wrap)?;
    let work = move || {
        crypto::check_wrap(&asked, &outer)?;
        let bytes = match crypto::export(format, &inner)? {
            KeyData::Bytes(bytes) => bytes,
            KeyData::Jwk(jwk) => {
                let mut text = jwk.to_json().into_bytes();
                // AES-KW only takes whole blocks, and JSON may have spaces.
                if asked.name == crypto::Name::AesKw {
                    text.resize(text.len().next_multiple_of(8), b' ');
                }
                text
            }
        };
        crypto::wrap(&asked, &outer, &bytes)
    };
    promise(cx, work, new_buffer)
}

fn unwrap(cx: &mut Cx) -> JsResult {
    let (format, wrapped, outer) = (request::format(cx, 0)?, cx.arg(1), key(cx, 2)?);
    request::check_bytes(cx, wrapped)?;
    let (is_extractable, usages) = (cx.bool(5), request::usages(cx, 6)?);
    let asked = request::normalize(cx, cx.arg(3), Operation::Unwrap)?;
    let import = request::normalize(cx, cx.arg(4), Operation::Import)?;
    let wrapped = request::bytes(cx, wrapped)?;
    let work = move || {
        // The bytes must not get to scripts, which may not be allowed to have them.
        let bytes = crypto::unwrap(&asked, &outer, &wrapped)?;
        let data = match format {
            KeyFormat::Jwk => KeyData::Jwk(Box::new(Jwk::from_json(&bytes)?)),
            _ => KeyData::Bytes(bytes),
        };
        crypto::import(format, &data, &import, is_extractable, usages)
    };
    promise(cx, work, key_object)
}

pub const SUBTLE_CRYPTO: Interface = interface("SubtleCrypto").everywhere().secure().members(&[
    Async("encrypt", 3, |cx| apply(cx, Operation::Encrypt, crypto::encrypt)),
    Async("decrypt", 3, |cx| apply(cx, Operation::Decrypt, crypto::decrypt)),
    Async("sign", 3, |cx| apply(cx, Operation::Sign, crypto::sign)),
    Async("verify", 4, verify),
    Async("digest", 2, digest),
    Async("generateKey", 3, generate),
    Async("deriveKey", 5, derive_key),
    Async("deriveBits", 2, derive_bits),
    Async("importKey", 5, import),
    Async("exportKey", 2, export),
    Async("wrapKey", 4, wrap),
    Async("unwrapKey", 7, unwrap),
]);
