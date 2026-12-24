//! What is made from secrets alone: HMAC, HKDF, PBKDF2 and Argon2.

use crate::key::kmac_bits;
use crate::{Argon2, Hash, Name, Params, Request, Result, WRONG_PARAMS, operation};
use argon2::{AssociatedData, ParamsBuilder, Version};
use aws_lc_rs::{hkdf, hmac, pbkdf2};
use std::num::NonZeroU32;
use std::sync::{Mutex, PoisonError};

fn code(hash: Hash) -> hmac::Algorithm {
    match hash {
        Hash::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        Hash::Sha256 => hmac::HMAC_SHA256,
        Hash::Sha384 => hmac::HMAC_SHA384,
        Hash::Sha512 => hmac::HMAC_SHA512,
    }
}

pub fn sign(hash: Hash, secret: &[u8], data: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(code(hash), secret), data).as_ref().to_vec()
}

pub fn verify(hash: Hash, secret: &[u8], signature: &[u8], data: &[u8]) -> bool {
    // This takes the same time wherever the difference is.
    hmac::verify(&hmac::Key::new(code(hash), secret), data, signature).is_ok()
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

pub fn hkdf(hash: Hash, secret: &[u8], salt: &[u8], info: &[u8], length: usize) -> Result<Vec<u8>> {
    let algorithm = match hash {
        Hash::Sha1 => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
        Hash::Sha256 => hkdf::HKDF_SHA256,
        Hash::Sha384 => hkdf::HKDF_SHA384,
        Hash::Sha512 => hkdf::HKDF_SHA512,
    };
    let too_long = |_| operation("HKDF gives at most 255 times the length of its hash");
    let key = hkdf::Salt::new(algorithm, salt).extract(secret);
    let info = [info];
    let made = key.expand(&info, Length(length)).map_err(too_long)?;
    let mut out = vec![0; length];
    if length > 0 {
        made.fill(&mut out).map_err(too_long)?;
    }
    Ok(out)
}

pub fn pbkdf2(hash: Hash, secret: &[u8], salt: &[u8], iterations: u32, length: usize) -> Result<Vec<u8>> {
    let algorithm = match hash {
        Hash::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
        Hash::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
        Hash::Sha384 => pbkdf2::PBKDF2_HMAC_SHA384,
        Hash::Sha512 => pbkdf2::PBKDF2_HMAC_SHA512,
    };
    let iterations = NonZeroU32::new(iterations).ok_or(operation("PBKDF2 needs at least one iteration"))?;
    let mut out = vec![0; length];
    if length > 0 {
        pbkdf2::derive(algorithm, iterations, salt, secret, &mut out);
    }
    Ok(out)
}

/// Pages must not take all memory of the system. This is what the standard
/// recommends first: <https://www.rfc-editor.org/rfc/rfc9106#section-4>
const MAX_MEMORY: u32 = 1 << 21;

/// `length` is in bytes.
fn argon2_params(asked: &Argon2, length: usize) -> Result<argon2::Params> {
    if asked.version.is_some_and(|version| version != 0x13) {
        return Err(operation("Argon2 has no such version"));
    }
    if asked.memory > MAX_MEMORY {
        return Err(operation("This is more memory than pages may use"));
    }
    let wrong = |_| operation("Argon2 cannot use these parameters");
    if asked.nonce.len() < argon2::MIN_SALT_LEN {
        return Err(operation("The nonce must have at least 8 bytes"));
    }
    let data = AssociatedData::new(&asked.data).map_err(wrong)?;
    let mut builder = ParamsBuilder::new();
    builder.m_cost(asked.memory).t_cost(asked.passes).p_cost(asked.parallelism);
    builder.output_len(length).data(data).build().map_err(wrong)
}

pub fn check_argon2(asked: &Argon2, length: usize) -> Result<()> {
    argon2_params(asked, length).map(drop)
}

pub fn argon2(name: Name, asked: &Argon2, secret: &[u8], length: usize) -> Result<Vec<u8>> {
    let params = argon2_params(asked, length)?;
    let kind = match name {
        Name::Argon2d => argon2::Algorithm::Argon2d,
        Name::Argon2i => argon2::Algorithm::Argon2i,
        Name::Argon2id => argon2::Algorithm::Argon2id,
        _ => return Err(WRONG_PARAMS),
    };
    // Nor may many at once.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let failed = |_| operation("Argon2 failed");
    let hasher = argon2::Argon2::new_with_secret(&asked.secret, kind, Version::V0x13, params);
    let mut out = vec![0; length];
    hasher.map_err(failed)?.hash_password_into(secret, &asked.nonce, &mut out).map_err(failed)?;
    Ok(out)
}

/// How many bits a derived key of this kind takes. `None` for as many as there
/// are: <https://w3c.github.io/webcrypto/#dfn-get-key-length>
pub fn key_length(request: &Request) -> Result<Option<u32>> {
    match (request.name, &request.params) {
        (_, Params::Length(length @ (128 | 192 | 256))) => Ok(Some(u32::from(*length))),
        (_, Params::Length(_)) => Err(operation("AES keys have 128, 192 or 256 bits")),
        (_, Params::Hmac { length: Some(0), .. }) => {
            Err(crate::Fault { name: "TypeError", message: "The key would have no bits" })
        }
        (_, Params::Hmac { hash, length }) => Ok(Some(length.unwrap_or(hash.block_bits()))),
        (name, Params::KmacKey(length)) => Ok(Some(kmac_bits(name, *length))),
        (Name::ChaCha20, _) => Ok(Some(256)),
        (name, _) if name.is_deriving() => Ok(None),
        _ => Err(WRONG_PARAMS),
    }
}
