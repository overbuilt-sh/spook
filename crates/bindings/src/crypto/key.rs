//! <https://w3c.github.io/webcrypto/#cryptokey-interface>

use crate::html::structured_clone::new_buffer;
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, State, interface};
use spook_crypto::{Algorithm, Hash, Key};
use spook_js::{JsResult, Value};
use std::sync::Arc;

pub struct CryptoKey(pub Arc<Key>);

impl State for CryptoKey {}

fn hash_object(cx: &mut Cx, hash: Hash) -> JsResult {
    let (object, name) = (cx.vm.new_object(), cx.vm.new_string(hash.name()));
    cx.put(object, "name", name);
    Ok(object.into())
}

fn algorithm(cx: &mut Cx) -> JsResult {
    let key = cx.state::<CryptoKey>()?;
    let object = cx.vm.new_object();
    let name = cx.vm.new_string(key.0.algorithm.name().name());
    cx.put(object, "name", name);
    match &key.0.algorithm {
        Algorithm::Aes { bits, .. } => cx.put(object, "length", u32::from(*bits).into()),
        Algorithm::Kmac { bits, .. } => cx.put(object, "length", (*bits).into()),
        Algorithm::Hmac { hash, bits } => {
            let hash = hash_object(cx, *hash)?;
            cx.put(object, "hash", hash);
            cx.put(object, "length", (*bits).into());
        }
        Algorithm::Rsa { bits, exponent, hash, .. } => {
            cx.put(object, "modulusLength", (*bits).into());
            let buffer = new_buffer(cx, exponent.clone())?;
            let constructor = cx.vm.builtin("Uint8Array")?;
            let exponent = cx.vm.construct_object(constructor, &[buffer])?;
            cx.put(object, "publicExponent", exponent);
            let hash = hash_object(cx, *hash)?;
            cx.put(object, "hash", hash);
        }
        Algorithm::Ec { curve, .. } => {
            let curve = cx.vm.new_string(curve.name());
            cx.put(object, "namedCurve", curve);
        }
        Algorithm::Derive(_) | Algorithm::Named(_) | Algorithm::Ed25519 | Algorithm::X25519 => {}
    }
    Ok(object.into())
}

fn usages(cx: &mut Cx) -> JsResult {
    let key = cx.state::<CryptoKey>()?;
    let names = key.0.usages.names().map(|name| cx.vm.new_string(name)).collect::<Vec<Value>>();
    Ok(cx.vm.new_array(names).into())
}

pub const CRYPTO_KEY: Interface = interface("CryptoKey").everywhere().secure().members(&[
    Get("type", |cx| {
        let key = cx.state::<CryptoKey>()?;
        cx.new_string(key.0.kind.name())
    }),
    Get("extractable", |cx| Ok(cx.state::<CryptoKey>()?.0.is_extractable.into())),
    Get("algorithm", |cx| cx.cached("algorithm", algorithm)),
    Get("usages", |cx| cx.cached("usages", usages)),
]);
