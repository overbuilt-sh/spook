//! What is made from secrets alone: HMAC, HKDF and PBKDF2.

use crate::{Hash, Name, Params, Request, Result, WRONG_PARAMS, operation};
use aws_lc_rs::{hkdf, hmac, pbkdf2};
use std::num::NonZeroU32;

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
        (Name::Hkdf | Name::Pbkdf2, _) => Ok(None),
        _ => Err(WRONG_PARAMS),
    }
}
