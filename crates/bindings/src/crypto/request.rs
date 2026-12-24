//! What scripts say about algorithms and keys.

use super::CryptoKey;
use crate::webidl::Cx;
use spook_crypto::{Argon2, Digest, DigestName, Hash, Jwk, KeyFormat, Name, Operation};
use spook_crypto::{Params, Request, Shape, Usages};
use spook_js::{JsResult, ObjectId, Value};

/// A required member of a dictionary.
fn required(cx: &mut Cx, object: Option<ObjectId>, name: &str) -> JsResult {
    match cx.member(object, name)? {
        Some(value) => Ok(value),
        None => cx.type_error(&format!("The algorithm has no {name}")),
    }
}

/// `[EnforceRange]` for numbers up to `most`.
fn whole(cx: &mut Cx, value: Value, most: usize) -> JsResult<u32> {
    match cx.whole(value)? {
        number if number <= most => Ok(number as u32),
        _ => cx.type_error("The number is out of range"),
    }
}

const LONG: usize = u32::MAX as usize;

/// `unsigned long? length`
pub fn nullable_length(cx: &mut Cx, index: usize) -> JsResult<Option<u32>> {
    match cx.arg(index) {
        Value::Undefined | Value::Null => Ok(None),
        value => whole(cx, value, LONG).map(Some),
    }
}

/// Throws if a value has no bytes, or shares them with other threads.
pub fn check_bytes(cx: &mut Cx, value: Value) -> JsResult<()> {
    let is_shared = |cx: &Cx| {
        let object = value.as_object()?;
        Some(cx.vm.is_shared_buffer(object))
    };
    if cx.vm.buffer_source_range(value).is_none() || is_shared(cx) == Some(true) {
        return cx.type_error("This must be an ArrayBuffer or a view of one");
    }
    Ok(())
}

pub fn bytes(cx: &mut Cx, value: Value) -> JsResult<Vec<u8>> {
    check_bytes(cx, value)?;
    Ok(cx.vm.buffer_source_bytes(value).unwrap_or_default())
}

fn required_bytes(cx: &mut Cx, object: Option<ObjectId>, name: &str) -> JsResult<Vec<u8>> {
    let value = required(cx, object, name)?;
    bytes(cx, value)
}

fn optional_bytes(cx: &mut Cx, object: Option<ObjectId>, name: &str) -> JsResult<Vec<u8>> {
    let value = cx.member(object, name)?;
    Ok(value.map(|value| bytes(cx, value)).transpose()?.unwrap_or_default())
}

fn required_whole(cx: &mut Cx, object: Option<ObjectId>, name: &str) -> JsResult<u32> {
    let value = required(cx, object, name)?;
    whole(cx, value, LONG)
}

/// `[EnforceRange] octet`
fn optional_byte(cx: &mut Cx, object: Option<ObjectId>, name: &str) -> JsResult<Option<u8>> {
    let value = cx.member(object, name)?;
    Ok(value.map(|value| whole(cx, value, 255)).transpose()?.map(|number| number as u8))
}

/// The name in an `AlgorithmIdentifier`, and the dictionary if it is one.
fn identify(cx: &mut Cx, value: Value) -> JsResult<(String, Option<ObjectId>)> {
    if let Value::Object(object) = value {
        let name = required(cx, Some(object), "name")?;
        return Ok((cx.text(name)?, Some(object)));
    }
    Ok((cx.text(value)?, None))
}

fn unknown<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("NotSupportedError", "This algorithm is not known for this operation")
}

/// The hash that another algorithm uses.
pub fn hash(cx: &mut Cx, value: Value) -> JsResult<Hash> {
    let (name, _) = identify(cx, value)?;
    match Hash::from_name(&name) {
        Some(hash) => Ok(hash),
        None => unknown(cx),
    }
}

/// The same for making a digest, which can have parameters of its own.
pub fn digest(cx: &mut Cx, value: Value) -> JsResult<Digest> {
    let (name, from) = identify(cx, value)?;
    let Some(name) = DigestName::from_name(&name) else { return unknown(cx) };
    let mut digest = Digest::plain(name);
    for member in name.members() {
        match *member {
            "customization" => digest.customization = optional_bytes(cx, from, member)?,
            "functionName" => digest.function = optional_bytes(cx, from, member)?,
            "domainSeparation" => digest.separation = optional_byte(cx, from, member)?,
            _ => digest.length = required_whole(cx, from, member)?,
        }
    }
    Ok(digest)
}

/// <https://w3c.github.io/webcrypto/#dfn-normalize-an-algorithm>
pub fn normalize(cx: &mut Cx, value: Value, operation: Operation) -> JsResult<Request> {
    let (name, from) = identify(cx, value)?;
    let known = Name::from_name(&name).and_then(|name| Some((name, name.shape(operation)?)));
    let Some((name, shape)) = known else { return unknown(cx) };
    // Members are read in alphabetical order.
    let hash_of = |cx: &mut Cx| {
        let value = required(cx, from, "hash")?;
        hash(cx, value)
    };
    let params = match shape {
        Shape::Plain => Params::Plain,
        Shape::Hash => Params::Hash(hash_of(cx)?),
        Shape::RsaGenerate => {
            let hash = hash_of(cx)?;
            let bits = required_whole(cx, from, "modulusLength")?;
            let exponent = required(cx, from, "publicExponent")?;
            let is_array = exponent
                .as_object()
                .is_some_and(|object| matches!(cx.vm.shape(object), spook_js::Shape::View("Uint8Array", ..)));
            if !is_array {
                return cx.type_error("The exponent must be a Uint8Array");
            }
            Params::RsaGenerate { bits, exponent: bytes(cx, exponent)?, hash }
        }
        Shape::Hmac => {
            let hash = hash_of(cx)?;
            let length = cx.member(from, "length")?;
            Params::Hmac { hash, length: length.map(|length| whole(cx, length, LONG)).transpose()? }
        }
        Shape::Length => {
            let length = required(cx, from, "length")?;
            Params::Length(whole(cx, length, usize::from(u16::MAX))? as u16)
        }
        Shape::Curve => {
            let curve = required(cx, from, "namedCurve")?;
            Params::Curve(cx.text(curve)?)
        }
        Shape::Ctr => {
            let counter = required_bytes(cx, from, "counter")?;
            let length = required(cx, from, "length")?;
            Params::Ctr { counter, length: whole(cx, length, 255)? as u8 }
        }
        Shape::Cbc => Params::Cbc { iv: required_bytes(cx, from, "iv")? },
        Shape::Gcm => {
            let data = optional_bytes(cx, from, "additionalData")?;
            let iv = required_bytes(cx, from, "iv")?;
            Params::Gcm { iv, data, tag: optional_byte(cx, from, "tagLength")? }
        }
        Shape::Oaep => Params::Oaep { label: optional_bytes(cx, from, "label")? },
        Shape::Pss => Params::Pss { salt: required_whole(cx, from, "saltLength")? },
        Shape::Public => {
            let public = required(cx, from, "public")?;
            match cx.state_of::<CryptoKey>(public) {
                Some(key) => Params::Public(key.0.clone()),
                None => return cx.type_error("The other key must be a CryptoKey"),
            }
        }
        Shape::Hkdf => {
            let (hash, info) = (hash_of(cx)?, required_bytes(cx, from, "info")?);
            Params::Hkdf { hash, salt: required_bytes(cx, from, "salt")?, info }
        }
        Shape::Pbkdf2 => {
            let hash = hash_of(cx)?;
            let iterations = required_whole(cx, from, "iterations")?;
            Params::Pbkdf2 { hash, salt: required_bytes(cx, from, "salt")?, iterations }
        }
        Shape::Context => Params::Context(optional_bytes(cx, from, "context")?),
        Shape::KmacKey => {
            let length = cx.member(from, "length")?;
            Params::KmacKey(length.map(|length| whole(cx, length, LONG)).transpose()?)
        }
        Shape::Kmac => {
            let customization = optional_bytes(cx, from, "customization")?;
            Params::Kmac { length: required_whole(cx, from, "outputLength")?, customization }
        }
        Shape::Argon2 => Params::Argon2(Argon2 {
            data: optional_bytes(cx, from, "associatedData")?,
            memory: required_whole(cx, from, "memory")?,
            nonce: required_bytes(cx, from, "nonce")?,
            parallelism: required_whole(cx, from, "parallelism")?,
            passes: required_whole(cx, from, "passes")?,
            secret: optional_bytes(cx, from, "secretValue")?,
            version: optional_byte(cx, from, "version")?,
        }),
    };
    Ok(Request { name, params })
}

pub fn format(cx: &mut Cx, index: usize) -> JsResult<KeyFormat> {
    match cx.string(index)?.as_str() {
        "raw" => Ok(KeyFormat::Raw),
        "raw-public" => Ok(KeyFormat::RawPublic),
        "raw-private" => Ok(KeyFormat::RawPrivate),
        "raw-seed" => Ok(KeyFormat::RawSeed),
        "raw-secret" => Ok(KeyFormat::RawSecret),
        "spki" => Ok(KeyFormat::Spki),
        "pkcs8" => Ok(KeyFormat::Pkcs8),
        "jwk" => Ok(KeyFormat::Jwk),
        _ => cx.type_error("There is no such format of keys"),
    }
}

fn strings(cx: &mut Cx, list: Value) -> JsResult<Vec<String>> {
    if !list.is_object() {
        return cx.type_error("This must be a list");
    }
    let values = cx.vm.values_of(list)?;
    values.into_iter().map(|value| cx.text(value)).collect()
}

pub fn usages(cx: &mut Cx, index: usize) -> JsResult<Usages> {
    let mut all = Usages::default();
    for name in strings(cx, cx.arg(index))? {
        match Usages::from_name(&name) {
            Some(usage) => all = all.with(usage),
            None => return cx.type_error("There is no such use for keys"),
        }
    }
    Ok(all)
}

/// <https://w3c.github.io/webcrypto/#dfn-JsonWebKey>
pub fn jwk(cx: &mut Cx, object: ObjectId) -> JsResult<Jwk> {
    const NAMES: [&str; 20] = [
        "alg", "crv", "d", "dp", "dq", "e", "ext", "k", "key_ops", "kty", "n", "oth", "p", "priv", "pub",
        "q", "qi", "use", "x", "y",
    ];
    let mut jwk = Jwk::default();
    for name in NAMES {
        let Some(value) = cx.member(Some(object), name)? else { continue };
        match name {
            "ext" => jwk.ext = Some(cx.vm.to_boolean(value)),
            "key_ops" => jwk.key_ops = Some(strings(cx, value)?),
            "oth" => jwk.has_other_primes = true,
            _ => {
                let text = cx.text(value)?;
                if let Some(member) = jwk.text(name) {
                    *member = Some(text);
                }
            }
        }
    }
    Ok(jwk)
}
