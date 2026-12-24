//! What works, before there is a key or data for it.
//! <https://wicg.github.io/webcrypto-modern-algos/#determine-support-from-operation-steps>

use crate::key::{check_exponent, kmac_bits};
use crate::secrets::{check_argon2, key_length};
use crate::{Algorithm, Curve, Hash, Key, KeyData, KeyFormat, KeyKind, Name, Operation, Params, Request};
use crate::{Result, Usages, WRONG_PARAMS, aes_modes, import, lattices, operation, whole_bytes};

/// Whether an operation could succeed. `length` is how many bits to derive.
pub fn can(asked: Operation, request: &Request, length: Option<u32>) -> bool {
    let checked = match asked {
        Operation::Encrypt | Operation::Decrypt | Operation::Wrap | Operation::Unwrap => {
            aes_modes::check(request)
        }
        Operation::Sign | Operation::Verify => match &request.params {
            Params::Context(context) => check_context(context),
            _ => Ok(()),
        },
        Operation::Generate => check_generate(request),
        Operation::Import => match &request.params {
            Params::Hmac { length: Some(0), .. } | Params::KmacKey(Some(0)) => Err(WRONG_PARAMS),
            Params::Curve(curve) => Curve::from_name(curve).map(drop).ok_or(WRONG_PARAMS),
            _ => Ok(()),
        },
        Operation::KeyLength => key_length(request).map(drop),
        Operation::DeriveBits => check_derive(request, length),
        Operation::Export | Operation::Encapsulate | Operation::Decapsulate => Ok(()),
    };
    checked.is_ok()
}

/// Whether the secret of 32 bytes that a key encapsulates can become such a key.
pub fn can_import_shared(request: &Request) -> bool {
    let secret = KeyData::Bytes(vec![0; 32]);
    let usages = Usages::of(request.name, KeyKind::Secret);
    import(KeyFormat::RawSecret, &secret, request, false, usages).is_ok()
}

pub fn has_public_keys(name: Name) -> bool {
    !name.is_symmetric()
}

pub fn check_context(context: &[u8]) -> Result<()> {
    if context.len() > lattices::MAX_CONTEXT {
        return Err(operation("The context has more than 255 bytes"));
    }
    Ok(())
}

fn check_generate(request: &Request) -> Result<()> {
    let is_fine = match &request.params {
        Params::Length(bits) => matches!(bits, 128 | 192 | 256),
        Params::Hmac { length, .. } => *length != Some(0),
        Params::KmacKey(length) => kmac_bits(request.name, *length) != 0,
        Params::Curve(curve) => Curve::from_name(curve).is_some(),
        Params::RsaGenerate { bits, exponent, .. } => {
            (1024..=8192).contains(bits) && check_exponent(exponent).is_ok()
        }
        _ => true,
    };
    if is_fine { Ok(()) } else { Err(WRONG_PARAMS) }
}

fn check_derive(request: &Request, length: Option<u32>) -> Result<()> {
    match &request.params {
        Params::Hkdf { hash, .. } => {
            let size = match hash {
                Hash::Sha1 => 20,
                Hash::Sha256 => 32,
                Hash::Sha384 => 48,
                Hash::Sha512 => 64,
            };
            if whole_bytes(length)? > 255 * size { Err(WRONG_PARAMS) } else { Ok(()) }
        }
        Params::Pbkdf2 { iterations, .. } => {
            whole_bytes(length)?;
            if *iterations == 0 { Err(WRONG_PARAMS) } else { Ok(()) }
        }
        Params::Argon2(asked) => check_argon2(asked, whole_bytes(length)?),
        Params::Public(other) => check_public(request.name, other, length),
        _ => Err(WRONG_PARAMS),
    }
}

fn check_public(name: Name, other: &Key, length: Option<u32>) -> Result<()> {
    let size = match other.algorithm {
        Algorithm::Ec { curve, .. } => curve.size(),
        _ => 32,
    };
    let is_other = other.kind != KeyKind::Public || other.algorithm.name() != name;
    if is_other || length.is_some_and(|length| length as usize > size * 8) {
        return Err(WRONG_PARAMS);
    }
    Ok(())
}
