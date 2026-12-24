//! AES-OCB and ChaCha20-Poly1305, which also protect data they do not encrypt.
//! <https://wicg.github.io/webcrypto-modern-algos/#aes-ocb>

use crate::aes_modes::with_aes;
use crate::{Name, Result, WRONG_KEY, WRONG_PARAMS, operation};
use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ocb3::Ocb3;
use ocb3::aead::array::typenum::{U6, U7, U8, U9, U10, U11, U12, U13, U14, U15, U16};
use ocb3::aead::{self, AeadInOut, KeyInit};

const TOO_LONG: crate::Fault = operation("This is too long for the algorithm");
const FAILED: crate::Fault = operation("This was not encrypted with this key and these parameters");

/// Whether there can be such an initial vector, and a tag of so many bits.
pub fn check(name: Name, iv: &[u8], tag: Option<u8>) -> Result<()> {
    let (lengths, tags): (_, &[u8]) = match name {
        // The library refuses shorter ones: <https://eprint.iacr.org/2023/326>
        Name::AesOcb => (6..=15, &[64, 96, 128]),
        _ => (12..=12, &[128]),
    };
    if !lengths.contains(&iv.len()) {
        return Err(operation("Initial vectors cannot have this length"));
    }
    if !tags.contains(&tag.unwrap_or(128)) {
        return Err(operation("Tags cannot have this length"));
    }
    Ok(())
}

pub fn seal(name: Name, key: &[u8], iv: &[u8], more: &[u8], tag: Option<u8>, text: &[u8]) -> Result<Vec<u8>> {
    check(name, iv, tag)?;
    if name == Name::AesOcb {
        return ocb(key, iv, more, tag, text, true);
    }
    let (cipher, nonce) = chacha(key, iv)?;
    let mut out = text.to_vec();
    cipher.seal_in_place_append_tag(nonce, Aad::from(more), &mut out).map_err(|_| TOO_LONG)?;
    Ok(out)
}

pub fn open(name: Name, key: &[u8], iv: &[u8], more: &[u8], tag: Option<u8>, text: &[u8]) -> Result<Vec<u8>> {
    check(name, iv, tag)?;
    if name == Name::AesOcb {
        return ocb(key, iv, more, tag, text, false);
    }
    let (cipher, nonce) = chacha(key, iv)?;
    let mut out = text.to_vec();
    let length = cipher.open_in_place(nonce, Aad::from(more), &mut out).map_err(|_| FAILED)?.len();
    out.truncate(length);
    Ok(out)
}

fn chacha(key: &[u8], iv: &[u8]) -> Result<(LessSafeKey, Nonce)> {
    let key = UnboundKey::new(&CHACHA20_POLY1305, key).map_err(|_| WRONG_KEY)?;
    let nonce = Nonce::try_assume_unique_for_key(iv).map_err(|_| WRONG_PARAMS)?;
    Ok((LessSafeKey::new(key), nonce))
}

/// The length of a tag also changes everything else, so each has its own type.
fn ocb(
    key: &[u8],
    iv: &[u8],
    more: &[u8],
    tag: Option<u8>,
    text: &[u8],
    is_sealing: bool,
) -> Result<Vec<u8>> {
    macro_rules! with_length {
        ($cipher:ident, $($length:literal $size:ident)*) => {
            match (iv.len(), tag.unwrap_or(128)) {
                $(
                    ($length, 64) => run::<Ocb3<$cipher, $size, U8>>(key, iv, more, text, is_sealing),
                    ($length, 96) => run::<Ocb3<$cipher, $size, U12>>(key, iv, more, text, is_sealing),
                    ($length, _) => run::<Ocb3<$cipher, $size, U16>>(key, iv, more, text, is_sealing),
                )*
                _ => Err(WRONG_PARAMS),
            }
        };
    }
    with_aes!(key, Aes => {
        with_length!(Aes, 6 U6 7 U7 8 U8 9 U9 10 U10 11 U11 12 U12 13 U13 14 U14 15 U15)
    })
}

fn run<Cipher: AeadInOut + KeyInit>(
    key: &[u8],
    iv: &[u8],
    more: &[u8],
    text: &[u8],
    is_sealing: bool,
) -> Result<Vec<u8>> {
    let cipher = Cipher::new_from_slice(key).map_err(|_| WRONG_KEY)?;
    let iv = <&aead::Nonce<Cipher>>::try_from(iv).map_err(|_| WRONG_PARAMS)?;
    if is_sealing {
        let mut out = text.to_vec();
        let tag = cipher.encrypt_inout_detached(iv, more, out.as_mut_slice().into()).map_err(|_| TOO_LONG)?;
        out.extend_from_slice(&tag);
        return Ok(out);
    }
    let length = text.len().checked_sub(size_of::<aead::Tag<Cipher>>()).ok_or(FAILED)?;
    let (content, tag) = text.split_at(length);
    let (mut out, tag) = (content.to_vec(), tag.try_into().map_err(|_| FAILED)?);
    cipher.decrypt_inout_detached(iv, more, out.as_mut_slice().into(), tag).map_err(|_| FAILED)?;
    Ok(out)
}
