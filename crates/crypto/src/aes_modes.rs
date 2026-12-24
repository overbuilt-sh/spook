//! AES in the modes CBC, CTR, GCM and KW.

use crate::{Name, Params, Request, Result, WRONG_KEY, WRONG_PARAMS, operation, sealing};
use aes::Aes192;
use aes::cipher::{BlockCipherEncrypt, BlockSizeUser};
use aes_gcm::AesGcm;
use aes_gcm::aead::consts::{
    U1, U2, U3, U4, U5, U6, U7, U8, U9, U10, U11, U12, U13, U14, U15, U16, U20, U24, U32, U64, U128,
};
use aes_gcm::aead::{AeadInOut, KeyInit};
use aes_kw::AesKw;
use aws_lc_rs::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::cipher::{
    self, DecryptionContext, EncryptingKey, EncryptionContext, PaddedBlockDecryptingKey,
    PaddedBlockEncryptingKey, UnboundCipherKey,
};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::key_wrap::{self, AesKek, KeyWrap};

/// Runs the same code with the type of the cipher for the length of a key.
macro_rules! with_aes {
    ($key:expr, $kind:ident => $body:expr) => {
        match $key.len() {
            16 => {
                type $kind = aes::Aes128;
                $body
            }
            24 => {
                type $kind = aes::Aes192;
                $body
            }
            32 => {
                type $kind = aes::Aes256;
                $body
            }
            _ => Err(WRONG_KEY),
        }
    };
}

pub(crate) use with_aes;

pub fn encrypt(key: &[u8], request: &Request, data: &[u8]) -> Result<Vec<u8>> {
    match (request.name, &request.params) {
        (_, Params::Cbc { iv }) => {
            let cipher = PaddedBlockEncryptingKey::cbc_pkcs7(cipher(key)?).map_err(|_| WRONG_KEY)?;
            let mut out = data.to_vec();
            let context = EncryptionContext::Iv128(block(iv)?.into());
            cipher.less_safe_encrypt(&mut out, context).map_err(|_| FAILED)?;
            Ok(out)
        }
        (_, Params::Ctr { counter, length }) => count(key, counter, *length, data),
        (Name::AesOcb | Name::ChaCha20, Params::Gcm { iv, data: more, tag }) => {
            sealing::seal(request.name, key, iv, more, *tag, data)
        }
        (_, Params::Gcm { iv, data: more, tag }) => {
            let size = tag_size(*tag)?;
            let mut out = data.to_vec();
            let tag = seal(key, iv, more, &mut out)?;
            out.extend_from_slice(&tag[..size]);
            Ok(out)
        }
        (Name::AesKw, _) => {
            if data.len() < 16 || !data.len().is_multiple_of(8) {
                return Err(operation("AES-KW needs at least 16 bytes, and a multiple of 8"));
            }
            let mut out = vec![0; data.len() + 8];
            if let Some(cipher) = wrapping(key) {
                cipher.wrap(data, &mut out).map_err(|_| FAILED)?;
            } else {
                let cipher = AesKw::<Aes192>::new_from_slice(key).map_err(|_| WRONG_KEY)?;
                cipher.wrap_key(data, &mut out).map_err(|_| FAILED)?;
            }
            Ok(out)
        }
        _ => Err(WRONG_PARAMS),
    }
}

const FAILED: crate::Fault = operation("This was not encrypted with this key and these parameters");
const WRONG_BLOCK: crate::Fault = operation("The initial block must have 16 bytes");

pub fn decrypt(key: &[u8], request: &Request, data: &[u8]) -> Result<Vec<u8>> {
    match (request.name, &request.params) {
        (_, Params::Cbc { iv }) => {
            let cipher = PaddedBlockDecryptingKey::cbc_pkcs7(cipher(key)?).map_err(|_| WRONG_KEY)?;
            let context = DecryptionContext::Iv128(block(iv)?.into());
            let mut out = data.to_vec();
            if out.is_empty() {
                return Err(FAILED);
            }
            let length = cipher.decrypt(&mut out, context).map_err(|_| FAILED)?.len();
            out.truncate(length);
            Ok(out)
        }
        (_, Params::Ctr { counter, length }) => count(key, counter, *length, data),
        (Name::AesOcb | Name::ChaCha20, Params::Gcm { iv, data: more, tag }) => {
            sealing::open(request.name, key, iv, more, *tag, data)
        }
        (_, Params::Gcm { iv, data: more, tag }) => {
            let size = tag_size(*tag)?;
            let (content, tag) = data.split_at_checked(data.len().wrapping_sub(size)).ok_or(FAILED)?;
            let mut out = content.to_vec();
            match <[u8; 16]>::try_from(tag) {
                Ok(tag) => open(key, iv, more, &mut out, &tag)?,
                Err(_) => {
                    // The libraries have no short tags of every length, but they are
                    // the first bytes of the long one. Encrypting once gives back
                    // the text, and twice its tag.
                    seal(key, iv, more, &mut out)?;
                    let expected = seal(key, iv, more, &mut out.clone())?;
                    if verify_slices_are_equal(&expected[..size], tag).is_err() {
                        return Err(FAILED);
                    }
                }
            }
            Ok(out)
        }
        (Name::AesKw, _) => {
            if data.len() < 24 || !data.len().is_multiple_of(8) {
                return Err(FAILED);
            }
            let mut out = vec![0; data.len() - 8];
            if let Some(cipher) = wrapping(key) {
                cipher.unwrap(data, &mut out).map_err(|_| FAILED)?;
            } else {
                let cipher = AesKw::<Aes192>::new_from_slice(key).map_err(|_| WRONG_KEY)?;
                cipher.unwrap_key(data, &mut out).map_err(|_| FAILED)?;
            }
            Ok(out)
        }
        _ => Err(WRONG_PARAMS),
    }
}

fn check_counter(counter: &[u8], length: u8) -> Result<u128> {
    let start = u128::from_be_bytes(block(counter)?);
    if !(1..=128).contains(&length) {
        return Err(operation("The counter must have 1 to 128 bits"));
    }
    Ok(start)
}

/// Encrypts or decrypts with a counter in the last `length` bits of the block,
/// which starts over when it is full, without changing the bits before it.
fn count(key: &[u8], counter: &[u8], length: u8, data: &[u8]) -> Result<Vec<u8>> {
    let start = check_counter(counter, length)?;
    let mask = u128::MAX >> (128 - length);
    let blocks = data.len().div_ceil(16) as u128;
    if blocks > 0 && blocks - 1 > mask {
        return Err(operation("The counter would repeat"));
    }
    let before_full = (mask - (start & mask)).saturating_add(1).saturating_mul(16);
    let split = usize::try_from(before_full).unwrap_or(usize::MAX).min(data.len());
    let mut out = data.to_vec();
    let (first, second) = out.split_at_mut(split);
    let cipher = EncryptingKey::ctr(cipher(key)?).map_err(|_| WRONG_KEY)?;
    for (start, part) in [(start, first), (start & !mask, second)] {
        let context = EncryptionContext::Iv128(start.to_be_bytes().into());
        cipher.less_safe_encrypt(part, context).map_err(|_| FAILED)?;
    }
    Ok(out)
}

fn cipher(key: &[u8]) -> Result<UnboundCipherKey> {
    let algorithm = match key.len() {
        16 => &cipher::AES_128,
        24 => &cipher::AES_192,
        32 => &cipher::AES_256,
        _ => return Err(WRONG_KEY),
    };
    UnboundCipherKey::new(algorithm, key).map_err(|_| WRONG_KEY)
}

fn block(bytes: &[u8]) -> Result<[u8; 16]> {
    bytes.try_into().map_err(|_| WRONG_BLOCK)
}

/// The length of a tag in bytes.
fn tag_size(bits: Option<u8>) -> Result<usize> {
    match bits.unwrap_or(128) {
        bits @ (32 | 64 | 96 | 104 | 112 | 120 | 128) => Ok(usize::from(bits / 8)),
        _ => Err(operation("Tags cannot have this length")),
    }
}

/// The key for AES-KW, unless it has 192 bits.
fn wrapping(key: &[u8]) -> Option<AesKek> {
    let algorithm = match key.len() {
        16 => &key_wrap::AES_128,
        32 => &key_wrap::AES_256,
        _ => return None,
    };
    AesKek::new(algorithm, key).ok()
}

/// The key and the initial vector for AWS-LC, which wants 12 bytes.
fn common(key: &[u8], iv: &[u8]) -> Option<(LessSafeKey, Nonce)> {
    let algorithm = match key.len() {
        16 => &aead::AES_128_GCM,
        24 => &aead::AES_192_GCM,
        32 => &aead::AES_256_GCM,
        _ => return None,
    };
    let nonce = Nonce::try_assume_unique_for_key(iv).ok()?;
    Some((LessSafeKey::new(UnboundKey::new(algorithm, key).ok()?), nonce))
}

/// Encrypts in place, and returns the tag. Which library does it depends only on
/// the length of the initial vector.
fn seal(key: &[u8], iv: &[u8], more: &[u8], text: &mut [u8]) -> Result<[u8; 16]> {
    let Some((cipher, nonce)) = common(key, iv) else {
        return with_aes!(key, Aes => seal_rare::<Aes>(key, iv, more, text));
    };
    let tag = cipher.seal_in_place_separate_tag(nonce, Aad::from(more), text).map_err(|_| TOO_LONG)?;
    tag.as_ref().try_into().map_err(|_| TOO_LONG)
}

/// Decrypts in place, if the tag is right.
fn open(key: &[u8], iv: &[u8], more: &[u8], text: &mut [u8], tag: &[u8; 16]) -> Result<()> {
    let Some((cipher, nonce)) = common(key, iv) else {
        return with_aes!(key, Aes => open_rare::<Aes>(key, iv, more, text, tag));
    };
    let opened = cipher.open_in_place_separate_tag(nonce, Aad::from(more), tag, text);
    opened.map(drop).map_err(|_| FAILED)
}

const TOO_LONG: crate::Fault = operation("This is too long for AES-GCM");

/// Runs a function with the type for the length of an initial vector. The crate
/// wants to know it when it is compiled, so this has those that are in use.
macro_rules! with_length {
    ($iv:expr, $kind:ident => $body:expr) => {
        with_length!($iv, $kind => $body, 1 U1 2 U2 3 U3 4 U4 5 U5 6 U6 7 U7 8 U8 9 U9 10 U10 11 U11 12 U12
            13 U13 14 U14 15 U15 16 U16 20 U20 24 U24 32 U32 64 U64 128 U128)
    };
    ($iv:expr, $kind:ident => $body:expr, $($length:literal $size:ident)*) => {
        match $iv.len() {
            $($length => {
                type $kind = $size;
                $body
            })*
            _ => Err(operation("Initial vectors of this length are not supported")),
        }
    };
}

fn seal_rare<Aes>(key: &[u8], iv: &[u8], more: &[u8], text: &mut [u8]) -> Result<[u8; 16]>
where
    Aes: BlockSizeUser<BlockSize = U16> + BlockCipherEncrypt + KeyInit,
{
    with_length!(iv, Size => {
        let cipher = AesGcm::<Aes, Size>::new_from_slice(key).map_err(|_| WRONG_KEY)?;
        let iv = iv.try_into().map_err(|_| WRONG_PARAMS)?;
        let tag = cipher.encrypt_inout_detached(iv, more, text.into());
        tag.map(Into::into).map_err(|_| TOO_LONG)
    })
}

fn open_rare<Aes>(key: &[u8], iv: &[u8], more: &[u8], text: &mut [u8], tag: &[u8; 16]) -> Result<()>
where
    Aes: BlockSizeUser<BlockSize = U16> + BlockCipherEncrypt + KeyInit,
{
    with_length!(iv, Size => {
        let cipher = AesGcm::<Aes, Size>::new_from_slice(key).map_err(|_| WRONG_KEY)?;
        let iv = iv.try_into().map_err(|_| WRONG_PARAMS)?;
        cipher.decrypt_inout_detached(iv, more, text.into(), tag.into()).map_err(|_| FAILED)
    })
}

/// Whether an operation could begin with these parameters, with the right key.
pub fn check(request: &Request) -> Result<()> {
    match &request.params {
        Params::Cbc { iv } => block(iv).map(drop),
        Params::Ctr { counter, length } => check_counter(counter, *length).map(drop),
        Params::Gcm { iv, tag, .. } if request.name == Name::AesGcm => {
            tag_size(*tag)?;
            with_length!(iv, Size => {
                let _: Option<Size> = None;
                Ok(())
            })
        }
        Params::Gcm { iv, tag, .. } => sealing::check(request.name, iv, *tag),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_libraries_agree() {
        for size in [16, 24, 32] {
            let (key, iv) = (vec![size as u8; size], [9; 12]);
            for length in [0, 1, 16, 100, 5000] {
                let text = vec![3; length];
                for more in [&b""[..], b"more"] {
                    let (mut ours, mut theirs) = (text.clone(), text.clone());
                    assert!(common(&key, &iv).is_some());
                    let tag = seal(&key, &iv, more, &mut ours).unwrap();
                    let other = with_aes!(key, Aes => seal_rare::<Aes>(&key, &iv, more, &mut theirs));
                    assert_eq!((tag, &ours), (other.unwrap(), &theirs));
                    let wrong = [&[tag[0] ^ 1], &tag[1..]].concat().try_into().unwrap();
                    assert_eq!(open(&key, &iv, more, &mut ours.clone(), &wrong), Err(FAILED));
                    let refused =
                        with_aes!(key, Aes => open_rare::<Aes>(&key, &iv, more, &mut theirs.clone(), &wrong));
                    assert_eq!(refused, Err(FAILED));
                    open(&key, &iv, more, &mut ours, &tag).unwrap();
                    with_aes!(key, Aes => open_rare::<Aes>(&key, &iv, more, &mut theirs, &tag)).unwrap();
                    assert_eq!((&ours, &theirs), (&text, &text));
                }
            }
            for length in [16, 24, 64] {
                let content = vec![5; length];
                let mut theirs = vec![0; length + 8];
                let made = with_aes!(key, Aes => {
                    let cipher = AesKw::<Aes>::new_from_slice(&key).unwrap();
                    cipher.wrap_key(&content, &mut theirs).map(drop).map_err(|_| FAILED)
                });
                made.unwrap();
                let asked = Request { name: Name::AesKw, params: Params::Plain };
                assert_eq!(wrapping(&key).is_some(), size != 24);
                assert_eq!(encrypt(&key, &asked, &content).unwrap(), theirs);
                assert_eq!(decrypt(&key, &asked, &theirs).unwrap(), content);
                theirs[1] ^= 1;
                assert_eq!(decrypt(&key, &asked, &theirs), Err(FAILED));
            }
        }
    }
}
