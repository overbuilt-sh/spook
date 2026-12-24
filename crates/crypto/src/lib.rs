//! The algorithms and key formats of the Web Cryptography API. The mathematics
//! come from AWS-LC, and from RustCrypto where that lacks something;
//! this only puts them together as the specification asks. See `docs/decisions/0011-web-crypto.md`.
//!
//! <https://w3c.github.io/webcrypto/> and <https://wicg.github.io/webcrypto-modern-algos/>

#[macro_use]
mod algorithm;
mod aes_modes;
mod curves;
mod hashes;
mod jwk;
mod key;
mod lattices;
mod rsa_keys;
mod saved;
mod sealing;
mod secrets;
mod support;

pub use algorithm::{Argon2, Curve, Hash, Name, Operation, Params, Request, Shape};
pub use hashes::{Digest, DigestName};
pub use jwk::{Jwk, Member};
use key::Material;
pub use key::{
    Algorithm, Generated, Key, KeyData, KeyFormat, KeyKind, Usages, export, generate, import, public_of,
};
pub use secrets::key_length;
pub use support::{can, can_import_shared, has_public_keys};

/// Why something could not be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The name of a `DOMException`.
    pub name: &'static str,
    pub message: &'static str,
}

pub type Result<T> = std::result::Result<T, Fault>;

const fn data(message: &'static str) -> Fault {
    Fault { name: "DataError", message }
}

const fn operation(message: &'static str) -> Fault {
    Fault { name: "OperationError", message }
}

const fn no_access(message: &'static str) -> Fault {
    Fault { name: "InvalidAccessError", message }
}

const fn not_supported(message: &'static str) -> Fault {
    Fault { name: "NotSupportedError", message }
}

const fn syntax(message: &'static str) -> Fault {
    Fault { name: "SyntaxError", message }
}

const NO_RANDOM: Fault = operation("The system has no random numbers");
const WRONG_KEY: Fault = no_access("The key does not fit this operation");
const WRONG_PARAMS: Fault = not_supported("The algorithm does not do this");

fn random(length: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    getrandom::fill(&mut bytes).map_err(|_| NO_RANDOM)?;
    Ok(bytes)
}

pub fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
    aws_lc_rs::digest::digest(hash.digest(), data).as_ref().to_vec()
}

/// Whether a request fits a key: <https://w3c.github.io/webcrypto/#SubtleCrypto-method-encrypt>
fn check(request: &Request, key: &Key, usage: Usages) -> Result<()> {
    if request.name != key.algorithm.name() || !key.usages.has(usage) {
        return Err(WRONG_KEY);
    }
    Ok(())
}

pub fn encrypt(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    check(request, key, Usages::ENCRYPT)?;
    encrypt_with(request, key, data)
}

pub fn decrypt(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    check(request, key, Usages::DECRYPT)?;
    decrypt_with(request, key, data)
}

/// Encrypts an exported key.
pub fn wrap(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    check(request, key, Usages::WRAP_KEY)?;
    encrypt_with(request, key, data)
}

pub fn unwrap(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    check(request, key, Usages::UNWRAP_KEY)?;
    decrypt_with(request, key, data)
}

/// Whether `wrap` would even begin, before the key to wrap is looked at.
pub fn check_wrap(request: &Request, key: &Key) -> Result<()> {
    check(request, key, Usages::WRAP_KEY)
}

pub fn check_unwrap(request: &Request, key: &Key) -> Result<()> {
    check(request, key, Usages::UNWRAP_KEY)
}

fn encrypt_with(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    match (&key.material, &key.algorithm, &request.params) {
        (Material::RsaPublic(rsa), Algorithm::Rsa { hash, .. }, Params::Oaep { label }) => {
            rsa.encrypt(*hash, label, data)
        }
        (Material::Secret(secret), ..) => aes_modes::encrypt(secret, request, data),
        _ => Err(WRONG_KEY),
    }
}

fn decrypt_with(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    match (&key.material, &key.algorithm, &request.params) {
        (Material::RsaPrivate(rsa), Algorithm::Rsa { hash, .. }, Params::Oaep { label }) => {
            rsa.decrypt(*hash, label, data)
        }
        (Material::Secret(secret), ..) => aes_modes::decrypt(secret, request, data),
        _ => Err(WRONG_KEY),
    }
}

pub fn sign(request: &Request, key: &Key, data: &[u8]) -> Result<Vec<u8>> {
    check(request, key, Usages::SIGN)?;
    match (&key.material, &key.algorithm, &request.params) {
        (Material::RsaPrivate(rsa), Algorithm::Rsa { hash, .. }, Params::Pss { salt }) => {
            rsa.sign(*hash, Some(*salt), data)
        }
        (Material::RsaPrivate(rsa), Algorithm::Rsa { hash, .. }, _) => rsa.sign(*hash, None, data),
        (Material::Private { secret, point }, Algorithm::Ec { curve, .. }, Params::Hash(hash)) => {
            curves::sign(*curve, *hash, secret, point, data)
        }
        (Material::Private { secret, .. }, Algorithm::Ed25519, _) => curves::sign_ed25519(secret, data),
        (Material::Secret(secret), Algorithm::Hmac { hash, .. }, _) => Ok(secrets::sign(*hash, secret, data)),
        (
            Material::Secret(secret),
            Algorithm::Kmac { name, bits },
            Params::Kmac { length, customization },
        ) => Ok(hashes::kmac(*name == Name::Kmac256, secret, *bits, customization, *length, data)),
        (Material::Private { secret, .. }, Algorithm::Named(name), Params::Context(context)) => {
            support::check_context(context)?;
            lattices::sign(*name, secret, context, data)
        }
        _ => Err(WRONG_KEY),
    }
}

pub fn verify(request: &Request, key: &Key, signature: &[u8], data: &[u8]) -> Result<bool> {
    check(request, key, Usages::VERIFY)?;
    match (&key.material, &key.algorithm, &request.params) {
        (Material::RsaPublic(rsa), Algorithm::Rsa { hash, .. }, Params::Pss { salt }) => {
            rsa.verify(*hash, Some(*salt), signature, data)
        }
        (Material::RsaPublic(rsa), Algorithm::Rsa { hash, .. }, _) => {
            rsa.verify(*hash, None, signature, data)
        }
        (Material::Public(point), Algorithm::Ec { curve, .. }, Params::Hash(hash)) => {
            curves::verify(*curve, *hash, point, signature, data)
        }
        (Material::Public(point), Algorithm::Ed25519, _) => {
            Ok(curves::verify_ed25519(point, signature, data))
        }
        (Material::Secret(secret), Algorithm::Hmac { hash, .. }, _) => {
            Ok(secrets::verify(*hash, secret, signature, data))
        }
        (
            Material::Secret(secret),
            Algorithm::Kmac { name, bits },
            Params::Kmac { length, customization },
        ) => {
            let made = hashes::kmac(*name == Name::Kmac256, secret, *bits, customization, *length, data);
            Ok(hashes::is_same(&made, signature))
        }
        (Material::Public(point), Algorithm::Named(name), Params::Context(context)) => {
            support::check_context(context)?;
            lattices::verify(*name, point, context, signature, data)
        }
        _ => Err(WRONG_KEY),
    }
}

/// Makes `length` bits from a key, or as many as there are. `for_key` tells
/// whether they are to become another key.
/// <https://w3c.github.io/webcrypto/#SubtleCrypto-method-deriveBits>
pub fn derive(request: &Request, key: &Key, length: Option<u32>, for_key: bool) -> Result<Vec<u8>> {
    check(request, key, if for_key { Usages::DERIVE_KEY } else { Usages::DERIVE_BITS })?;
    match (&key.material, &request.params) {
        (Material::Secret(secret), Params::Hkdf { hash, salt, info }) => {
            secrets::hkdf(*hash, secret, salt, info, whole_bytes(length)?)
        }
        (Material::Secret(secret), Params::Pbkdf2 { hash, salt, iterations }) => {
            secrets::pbkdf2(*hash, secret, salt, *iterations, whole_bytes(length)?)
        }
        (Material::Secret(secret), Params::Argon2(asked)) => {
            secrets::argon2(request.name, asked, secret, whole_bytes(length)?)
        }
        (_, Params::Public(other)) => {
            let shared = curves::agree(key, other)?;
            let Some(length) = length else { return Ok(shared) };
            if length as usize > shared.len() * 8 {
                return Err(operation("The keys do not give that many bits"));
            }
            let mut bits = shared;
            bits.truncate(length.div_ceil(8) as usize);
            if let Some(last) = bits.last_mut().filter(|_| !length.is_multiple_of(8)) {
                *last &= 0xff << (8 - length % 8);
            }
            Ok(bits)
        }
        _ => Err(WRONG_KEY),
    }
}

/// Makes the bits of another key, which `target` describes.
/// <https://w3c.github.io/webcrypto/#SubtleCrypto-method-deriveKey>
pub fn derive_for(request: &Request, key: &Key, target: &Request) -> Result<Vec<u8>> {
    check(request, key, Usages::DERIVE_KEY)?;
    derive(request, key, key_length(target)?, true)
}

/// A new secret of 32 bytes, and what the owner of the key needs to get the same.
/// `for_key` tells whether it is to become another key.
/// <https://wicg.github.io/webcrypto-modern-algos/#SubtleCrypto-method-encapsulateBits>
pub fn encapsulate(request: &Request, key: &Key, for_key: bool) -> Result<(Vec<u8>, Vec<u8>)> {
    check(request, key, if for_key { Usages::ENCAPSULATE_KEY } else { Usages::ENCAPSULATE_BITS })?;
    match &key.material {
        Material::Public(point) => lattices::encapsulate(request.name, point),
        _ => Err(WRONG_KEY),
    }
}

/// <https://wicg.github.io/webcrypto-modern-algos/#SubtleCrypto-method-decapsulateBits>
pub fn decapsulate(request: &Request, key: &Key, sent: &[u8], for_key: bool) -> Result<Vec<u8>> {
    check(request, key, if for_key { Usages::DECAPSULATE_KEY } else { Usages::DECAPSULATE_BITS })?;
    match &key.material {
        Material::Private { secret, .. } => lattices::decapsulate(request.name, secret, sent),
        _ => Err(WRONG_KEY),
    }
}

fn whole_bytes(length: Option<u32>) -> Result<usize> {
    match length {
        Some(length) if length.is_multiple_of(8) => Ok(length as usize / 8),
        _ => Err(operation("The length must be a multiple of 8 bits")),
    }
}
