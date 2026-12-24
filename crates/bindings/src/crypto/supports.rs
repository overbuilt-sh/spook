//! <https://wicg.github.io/webcrypto-modern-algos/#SubtleCrypto-method-supports>

use super::request;
use crate::webidl::Cx;
use spook_crypto::{self as crypto, Operation, Request, Shape};
use spook_js::{Error, JsResult, Value};

/// What can be asked for. Digests are not here, as they have no `Operation`.
fn operation(name: &str) -> Option<Operation> {
    Some(match name {
        "encrypt" => Operation::Encrypt,
        "decrypt" => Operation::Decrypt,
        "sign" => Operation::Sign,
        "verify" => Operation::Verify,
        "generateKey" => Operation::Generate,
        "deriveBits" => Operation::DeriveBits,
        "importKey" => Operation::Import,
        "exportKey" => Operation::Export,
        "wrapKey" => Operation::Wrap,
        "unwrapKey" => Operation::Unwrap,
        "encapsulateKey" | "encapsulateBits" => Operation::Encapsulate,
        "decapsulateKey" | "decapsulateBits" => Operation::Decapsulate,
        _ => return None,
    })
}

/// `false` where something was thrown.
fn quiet(result: JsResult<bool>) -> JsResult<bool> {
    match result {
        Err(Error::Exception(_)) => Ok(false),
        other => other,
    }
}

pub fn supports(cx: &mut Cx) -> JsResult {
    let (name, algorithm, more) = (cx.string(0)?, cx.arg(1), cx.arg(2));
    // The third argument is a length or another algorithm.
    let is_length = matches!(more, Value::Undefined | Value::Null) || more.as_number().is_some();
    if is_length {
        let length = request::nullable_length(cx, 2)?;
        return quiet(with_length(cx, &name, algorithm, length)).map(Value::from);
    }
    if !more.is_object() {
        cx.string(2)?;
    }
    quiet(with_other(cx, &name, algorithm, more)).map(Value::from)
}

fn with_other(cx: &mut Cx, name: &str, algorithm: Value, other: Value) -> JsResult<bool> {
    let is_fine = match name {
        "deriveKey" => {
            let import = request::normalize(cx, other, Operation::Import)?;
            let length = request::normalize(cx, other, Operation::KeyLength)?;
            let is_known = crypto::can(Operation::Import, &import, None)
                && has_only_known(cx, other, &length, Operation::KeyLength)?;
            return match crypto::key_length(&length) {
                Ok(length) if is_known => with_length(cx, "deriveBits", algorithm, length),
                _ => Ok(false),
            };
        }
        "wrapKey" => can(cx, Operation::Export, other, None)?,
        "unwrapKey" => can(cx, Operation::Import, other, None)?,
        "encapsulateKey" | "decapsulateKey" => {
            let import = request::normalize(cx, other, Operation::Import)?;
            has_only_known(cx, other, &import, Operation::Import)?
                && crypto::can(Operation::Import, &import, None)
                && crypto::can_import_shared(&import)
        }
        _ => true,
    };
    Ok(is_fine && with_length(cx, name, algorithm, None)?)
}

fn with_length(cx: &mut Cx, name: &str, algorithm: Value, length: Option<u32>) -> JsResult<bool> {
    match name {
        "digest" => {
            let digest = request::digest(cx, algorithm)?;
            Ok(digest.check().is_ok() && has_only(cx, algorithm, digest.name.members())?)
        }
        "getPublicKey" => {
            let asked = request::normalize(cx, algorithm, Operation::Export)?;
            Ok(has_only_known(cx, algorithm, &asked, Operation::Export)?
                && crypto::has_public_keys(asked.name))
        }
        _ => match operation(name) {
            Some(operation) => can(cx, operation, algorithm, length),
            None => Ok(false),
        },
    }
}

/// <https://wicg.github.io/webcrypto-modern-algos/#check-support-for-an-algorithm>
fn can(cx: &mut Cx, operation: Operation, algorithm: Value, length: Option<u32>) -> JsResult<bool> {
    let asked = request::normalize(cx, algorithm, operation)?;
    Ok(has_only_known(cx, algorithm, &asked, operation)? && crypto::can(operation, &asked, length))
}

fn has_only_known(cx: &mut Cx, algorithm: Value, asked: &Request, operation: Operation) -> JsResult<bool> {
    let members = asked.name.shape(operation).map_or(&[][..], Shape::members);
    has_only(cx, algorithm, members)
}

/// Whether we know all members, as one that we do not could change the meaning.
fn has_only(cx: &mut Cx, algorithm: Value, members: &[&str]) -> JsResult<bool> {
    let Some(object) = algorithm.as_object() else { return Ok(true) };
    for key in cx.vm.own_keys(object)? {
        if cx.vm.is_symbol(key) {
            continue;
        }
        let name = cx.vm.key_name(key).to_string();
        if name != "name" && !members.contains(&name.as_str()) {
            return Ok(false);
        }
        if name == "hash" {
            let hash = cx.vm.get(object, key)?;
            if !has_only(cx, hash, &[])? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
