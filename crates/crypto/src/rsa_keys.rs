//! RSA, with the paddings PKCS#1 v1.5, PSS and OAEP.
//!
//! AWS-LC does what it can. It has no keys below 2048 bits, no long exponents
//! and no signatures of SHA-1, so the `rsa` crate does those. Which of them it is
//! depends on the length of the key, its public exponent and the hash, and on
//! nothing that is secret.

use crate::{Hash, Jwk, Result, data, operation};
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{self as aws, KeySize};
use aws_lc_rs::signature::{
    self, ParsedPublicKey, RsaKeyPair, RsaParameters, RsaPssSaltLength, RsaSignatureEncoding,
    RsaSignaturePadding, VerificationAlgorithm,
};
use getrandom::SysRng;
use pkcs1::{RsaPrivateKeyRef, RsaPublicKeyRef};
use pkcs8::der::asn1::{AnyRef, BitStringRef, OctetStringRef, UintRef};
use pkcs8::der::{Decode, Encode};
use pkcs8::spki::AlgorithmIdentifierRef;
use pkcs8::{ObjectIdentifier, PrivateKeyInfoRef, SubjectPublicKeyInfoRef};
use rsa::traits::{PrivateKeyParts, PublicKeyParts};
use rsa::{BoxedUint, Oaep, Pkcs1v15Sign, Pss};
use sha2::Digest;
use zeroize::Zeroizing;

const INVALID: crate::Fault = data("These are not the numbers of an RSA key");
const NOT_WRITTEN: crate::Fault = operation("The key could not be written");
const NOT_MADE: crate::Fault = operation("There are no RSA keys of this kind");
const TOO_SHORT: crate::Fault = operation("The key is too short for this");
const TOO_LONG: crate::Fault = operation("This is too long for the key");
const FAILED: crate::Fault = operation("This was not encrypted for this key");

/// <https://www.rfc-editor.org/rfc/rfc8017#appendix-A.1>
const RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");

type Secret = Zeroizing<Vec<u8>>;

/// The numbers of a key, without zeros in front.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    n: Vec<u8>,
    e: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PrivateKey {
    pub public: PublicKey,
    d: Secret,
    p: Secret,
    q: Secret,
    dp: Secret,
    dq: Secret,
    qi: Secret,
}

fn trim(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.iter().take_while(|byte| **byte == 0).count()..]
}

fn uint(bytes: &[u8]) -> Result<UintRef<'_>> {
    UintRef::new(bytes).map_err(|_| INVALID)
}

/// A number with the smallest precision that has room for it.
fn number(bytes: &[u8]) -> Result<BoxedUint> {
    let bits = u32::try_from(bytes.len() * 8).map_err(|_| INVALID)?;
    BoxedUint::from_be_slice(bytes, bits).map_err(|_| INVALID)
}

impl PublicKey {
    fn new(n: &[u8], e: &[u8]) -> Result<Self> {
        let key = Self { n: trim(n).to_vec(), e: trim(e).to_vec() };
        if key.is_common() {
            key.parsed()?;
        } else {
            key.rare()?;
        }
        Ok(key)
    }

    pub fn bits(&self) -> u32 {
        self.n.first().map_or(0, |first| self.n.len() as u32 * 8 - first.leading_zeros())
    }

    pub fn exponent(&self) -> &[u8] {
        &self.e
    }

    /// Whether AWS-LC has keys like this one.
    fn is_common(&self) -> bool {
        (2048..=8192).contains(&self.bits()) && (self.e.len() <= 4 || matches!(&self.e[..], [1, _, _, _, _]))
    }

    /// In the format of PKCS#1.
    fn der(&self) -> Result<Vec<u8>> {
        let key = RsaPublicKeyRef { modulus: uint(&self.n)?, public_exponent: uint(&self.e)? };
        key.to_der().map_err(|_| NOT_WRITTEN)
    }

    fn parsed(&self) -> Result<ParsedPublicKey> {
        ParsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA256, self.der()?).map_err(|_| INVALID)
    }

    fn rare(&self) -> Result<rsa::PublicKey> {
        rsa::PublicKey::new(number(&self.n)?, number(&self.e)?).map_err(|_| INVALID)
    }

    pub fn from_spki(bytes: &[u8]) -> Result<Self> {
        let info = SubjectPublicKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
        if info.algorithm.oid != RSA {
            return Err(INVALID);
        }
        let key = info.subject_public_key.as_bytes().ok_or(INVALID)?;
        let key = RsaPublicKeyRef::from_der(key).map_err(|_| INVALID)?;
        Self::new(key.modulus.as_bytes(), key.public_exponent.as_bytes())
    }

    pub fn to_spki(&self) -> Result<Vec<u8>> {
        let key = self.der()?;
        let subject_public_key = BitStringRef::from_bytes(&key).map_err(|_| NOT_WRITTEN)?;
        SubjectPublicKeyInfoRef { algorithm: ALGORITHM, subject_public_key }.to_der().map_err(|_| NOT_WRITTEN)
    }

    pub fn from_jwk(jwk: &Jwk) -> Result<Self> {
        Self::new(&Jwk::decode_number(&jwk.n)?, &Jwk::decode_number(&jwk.e)?)
    }

    pub fn to_jwk(&self) -> Jwk {
        Jwk { n: Some(Jwk::encode(&self.n)), e: Some(Jwk::encode(&self.e)), ..Jwk::default() }
    }

    pub fn encrypt(&self, hash: Hash, label: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        if !self.is_common() {
            return self.encrypt_rare(hash, label, data);
        }
        let key = aws::PublicEncryptingKey::from_der(&self.to_spki()?).map_err(|_| INVALID)?;
        let key = aws::OaepPublicEncryptingKey::new(key).map_err(|_| INVALID)?;
        let mut out = vec![0; key.ciphertext_size()];
        let length = key.encrypt(oaep(hash), data, &mut out, Some(label)).map_err(|_| TOO_LONG)?.len();
        out.truncate(length);
        Ok(out)
    }

    fn encrypt_rare(&self, hash: Hash, label: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        let key = self.rare()?;
        with_hash!(hash, D => key.encrypt(&mut SysRng, Oaep::<D>::new_with_label(label), data))
            .map_err(|_| TOO_LONG)
    }

    /// `salt` is the length of that of PSS, or `None` for PKCS#1 v1.5.
    pub fn verify(&self, hash: Hash, salt: Option<u32>, signature: &[u8], data: &[u8]) -> Result<bool> {
        if !self.is_common() {
            return self.verify_rare(hash, salt, signature, data);
        }
        let padding = if salt.is_some() { RsaSignaturePadding::PSS } else { RsaSignaturePadding::PKCS1 };
        let known = match (hash, salt) {
            (Hash::Sha1, None) => Some(&signature::RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY),
            _ => RsaParameters::get(padding, hash.digest(), KeySize::Rsa2048),
        };
        let Some(known) = known else { return self.verify_rare(hash, salt, signature, data) };
        let Some(length) = salt_length(salt) else { return Ok(false) };
        let known = known.copy_with_pss_salt_length(length);
        Ok(known.verify_sig(&self.der()?, data, signature).is_ok())
    }

    fn verify_rare(&self, hash: Hash, salt: Option<u32>, signature: &[u8], data: &[u8]) -> Result<bool> {
        let key = self.rare()?;
        let salt = salt.map(|salt| salt as usize);
        if salt.is_some_and(|salt| salt > self.n.len()) {
            return Ok(false);
        }
        let result = with_hash!(hash, D => match salt {
            Some(salt) => key.verify(Pss::<D>::new_with_salt(salt), &D::digest(data), signature),
            None => key.verify(Pkcs1v15Sign::new::<D>(), &D::digest(data), signature),
        });
        Ok(result.is_ok())
    }
}

const ALGORITHM: AlgorithmIdentifierRef<'static> =
    AlgorithmIdentifierRef { oid: RSA, parameters: Some(AnyRef::NULL) };

fn oaep(hash: Hash) -> &'static aws::OaepAlgorithm {
    match hash {
        Hash::Sha1 => &aws::OAEP_SHA1_MGF1SHA1,
        Hash::Sha256 => &aws::OAEP_SHA256_MGF1SHA256,
        Hash::Sha384 => &aws::OAEP_SHA384_MGF1SHA384,
        Hash::Sha512 => &aws::OAEP_SHA512_MGF1SHA512,
    }
}

/// `None` if it is longer than any key.
fn salt_length(salt: Option<u32>) -> Option<RsaPssSaltLength> {
    let Some(salt) = salt else { return Some(RsaPssSaltLength::Digest) };
    u16::try_from(salt).ok().map(RsaPssSaltLength::Custom)
}

impl PrivateKey {
    pub fn generate(bits: u32, exponent: &[u8]) -> Result<Self> {
        let size = match (bits, trim(exponent)) {
            (2048, [1, 0, 1]) => KeySize::Rsa2048,
            (3072, [1, 0, 1]) => KeySize::Rsa3072,
            (4096, [1, 0, 1]) => KeySize::Rsa4096,
            (8192, [1, 0, 1]) => KeySize::Rsa8192,
            _ => return Self::generate_rare(bits, exponent),
        };
        let key = RsaKeyPair::generate(size).map_err(|_| NOT_MADE)?;
        let der: Pkcs8V1Der = key.as_der().map_err(|_| NOT_MADE)?;
        Self::from_pkcs8(der.as_ref())
    }

    fn generate_rare(bits: u32, exponent: &[u8]) -> Result<Self> {
        if bits as usize > rsa::PublicKey::MAX_SIZE {
            return Err(NOT_MADE);
        }
        let exponent = number(trim(exponent)).map_err(|_| NOT_MADE)?;
        let key = rsa::PrivateKey::new_with_exp(&mut SysRng, bits as usize, exponent);
        Self::of_rare(&key.map_err(|_| NOT_MADE)?)
    }

    fn of_rare(key: &rsa::PrivateKey) -> Result<Self> {
        let bytes = |number: &BoxedUint| Zeroizing::new(number.to_be_bytes_trimmed_vartime().to_vec());
        let [p, q] = key.primes() else { return Err(INVALID) };
        Ok(Self {
            public: PublicKey { n: trim(&key.n_bytes()).to_vec(), e: trim(&key.e_bytes()).to_vec() },
            d: bytes(key.d()),
            p: bytes(p),
            q: bytes(q),
            dp: bytes(key.dp().ok_or(INVALID)?),
            dq: bytes(key.dq().ok_or(INVALID)?),
            qi: bytes(&key.crt_coefficient().ok_or(INVALID)?),
        })
    }

    /// The same key, if its numbers fit together.
    fn checked(self) -> Result<Self> {
        if self.public.is_common() {
            self.pair()?;
        } else if Self::of_rare(&self.rare()?)? != self {
            return Err(INVALID);
        }
        Ok(self)
    }

    fn pair(&self) -> Result<RsaKeyPair> {
        RsaKeyPair::from_der(&self.der()?).map_err(|_| INVALID)
    }

    fn rare(&self) -> Result<rsa::PrivateKey> {
        let PublicKey { n, e } = &self.public;
        let primes = vec![number(&self.p)?, number(&self.q)?];
        rsa::PrivateKey::from_components(number(n)?, number(e)?, number(&self.d)?, primes)
            .map_err(|_| INVALID)
    }

    /// In the format of PKCS#1.
    fn der(&self) -> Result<Secret> {
        let key = RsaPrivateKeyRef {
            modulus: uint(&self.public.n)?,
            public_exponent: uint(&self.public.e)?,
            private_exponent: uint(&self.d)?,
            prime1: uint(&self.p)?,
            prime2: uint(&self.q)?,
            exponent1: uint(&self.dp)?,
            exponent2: uint(&self.dq)?,
            coefficient: uint(&self.qi)?,
            other_prime_infos: None,
        };
        key.to_der().map(Zeroizing::new).map_err(|_| NOT_WRITTEN)
    }

    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self> {
        let info = PrivateKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
        if info.algorithm.oid != RSA {
            return Err(INVALID);
        }
        let key = RsaPrivateKeyRef::from_der(info.private_key.as_bytes()).map_err(|_| INVALID)?;
        if key.other_prime_infos.is_some() {
            return Err(MORE_PRIMES);
        }
        let secret = |number: UintRef| Zeroizing::new(trim(number.as_bytes()).to_vec());
        let public = PublicKey {
            n: trim(key.modulus.as_bytes()).to_vec(),
            e: trim(key.public_exponent.as_bytes()).to_vec(),
        };
        Self {
            public,
            d: secret(key.private_exponent),
            p: secret(key.prime1),
            q: secret(key.prime2),
            dp: secret(key.exponent1),
            dq: secret(key.exponent2),
            qi: secret(key.coefficient),
        }
        .checked()
    }

    pub fn to_pkcs8(&self) -> Result<Vec<u8>> {
        let key = self.der()?;
        let key = OctetStringRef::new(&key).map_err(|_| NOT_WRITTEN)?;
        PrivateKeyInfoRef::new(ALGORITHM, key).to_der().map_err(|_| NOT_WRITTEN)
    }

    pub fn from_jwk(jwk: &Jwk) -> Result<Self> {
        if jwk.has_other_primes {
            return Err(MORE_PRIMES);
        }
        let public =
            PublicKey { n: Jwk::decode_number(&jwk.n)?.to_vec(), e: Jwk::decode_number(&jwk.e)?.to_vec() };
        let [d, p, q] = [&jwk.d, &jwk.p, &jwk.q].map(Jwk::decode_number);
        let [dp, dq, qi] = [&jwk.dp, &jwk.dq, &jwk.qi].map(Jwk::decode_number);
        Self { public, d: d?, p: p?, q: q?, dp: dp?, dq: dq?, qi: qi? }.checked()
    }

    pub fn to_jwk(&self) -> Jwk {
        let text = |number: &Secret| Some(Jwk::encode(number));
        Jwk {
            d: text(&self.d),
            p: text(&self.p),
            q: text(&self.q),
            dp: text(&self.dp),
            dq: text(&self.dq),
            qi: text(&self.qi),
            ..self.public.to_jwk()
        }
    }

    pub fn decrypt(&self, hash: Hash, label: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        if !self.public.is_common() {
            return self.decrypt_rare(hash, label, data);
        }
        let der = Zeroizing::new(self.to_pkcs8()?);
        let key = aws::PrivateDecryptingKey::from_pkcs8(&der).map_err(|_| INVALID)?;
        let key = aws::OaepPrivateDecryptingKey::new(key).map_err(|_| INVALID)?;
        let mut out = vec![0; key.min_output_size()];
        let length = key.decrypt(oaep(hash), data, &mut out, Some(label)).map_err(|_| FAILED)?.len();
        out.truncate(length);
        Ok(out)
    }

    fn decrypt_rare(&self, hash: Hash, label: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        let key = self.rare()?;
        with_hash!(hash, D => key.decrypt_blinded(&mut SysRng, Oaep::<D>::new_with_label(label), data))
            .map_err(|_| FAILED)
    }

    /// `salt` is the length of that of PSS, or `None` for PKCS#1 v1.5.
    pub fn sign(&self, hash: Hash, salt: Option<u32>, data: &[u8]) -> Result<Vec<u8>> {
        let padding = if salt.is_some() { RsaSignaturePadding::PSS } else { RsaSignaturePadding::PKCS1 };
        let known = RsaSignatureEncoding::get(padding, hash.digest()).filter(|_| self.public.is_common());
        let Some(known) = known else { return self.sign_rare(hash, salt, data) };
        let known = known.copy_with_pss_salt_length(salt_length(salt).ok_or(TOO_SHORT)?);
        let key = self.pair()?;
        let mut out = vec![0; key.public_modulus_len()];
        key.sign(&known, &SystemRandom::new(), data, &mut out).map_err(|_| TOO_SHORT)?;
        Ok(out)
    }

    fn sign_rare(&self, hash: Hash, salt: Option<u32>, data: &[u8]) -> Result<Vec<u8>> {
        let salt = salt.map(|salt| salt as usize);
        // It is made before anything looks at its length.
        if salt.is_some_and(|salt| salt > self.public.n.len()) {
            return Err(TOO_SHORT);
        }
        let key = self.rare()?;
        with_hash!(hash, D => match salt {
            Some(salt) => {
                key.sign_with_rng(&mut SysRng, Pss::<D>::new_blinded_with_salt(salt), &D::digest(data))
            }
            None => key.sign_with_rng(&mut SysRng, Pkcs1v15Sign::new::<D>(), &D::digest(data)),
        })
        .map_err(|_| TOO_SHORT)
    }
}

const MORE_PRIMES: crate::Fault = crate::not_supported("Keys with more than two primes are not supported");

#[cfg(test)]
mod tests {
    use super::*;

    const HASHES: [Hash; 4] = Hash::ALL;

    /// What one library makes, the other has to understand.
    #[test]
    fn both_libraries_agree() {
        for key in [PrivateKey::generate(2048, &[1, 0, 1]), PrivateKey::generate(2048, &[3])] {
            let (key, text) = (key.unwrap(), b"text");
            let public = &key.public;
            assert!(public.is_common());
            assert!(PrivateKey::of_rare(&key.rare().unwrap()).unwrap() == key);
            for hash in HASHES {
                let made = key.sign(hash, None, text).unwrap();
                assert_eq!(made, key.sign_rare(hash, None, text).unwrap());
                let longest = 256 - hash.digest().output_len() as u32 - 2;
                for salt in [None, Some(0), Some(20), Some(longest)] {
                    for mut made in
                        [key.sign(hash, salt, text), key.sign_rare(hash, salt, text)].map(Result::unwrap)
                    {
                        for (text, is_right) in [(text, true), (b"next", false)] {
                            assert_eq!(public.verify(hash, salt, &made, text), Ok(is_right));
                            assert_eq!(public.verify_rare(hash, salt, &made, text), Ok(is_right));
                        }
                        if let Some(salt) = salt {
                            let other = Some(salt ^ 1);
                            assert_eq!(public.verify(hash, other, &made, text), Ok(false));
                            assert_eq!(public.verify_rare(hash, other, &made, text), Ok(false));
                        }
                        made.pop();
                        assert_eq!(public.verify(hash, salt, &made, text), Ok(false));
                        assert_eq!(public.verify_rare(hash, salt, &made, text), Ok(false));
                    }
                }
                for salt in [longest + 1, 70_000] {
                    assert_eq!(key.sign(hash, Some(salt), text), Err(TOO_SHORT));
                    assert_eq!(key.sign_rare(hash, Some(salt), text), Err(TOO_SHORT));
                }

                let longest = 256 - 2 * hash.digest().output_len() - 2;
                for (label, length) in [(&b""[..], 0), (b"label", 7), (b"", longest)] {
                    let text = vec![7; length];
                    let made = [public.encrypt(hash, label, &text), public.encrypt_rare(hash, label, &text)];
                    for mut made in made.map(Result::unwrap) {
                        assert_eq!(key.decrypt(hash, label, &made).unwrap(), text);
                        assert_eq!(key.decrypt_rare(hash, label, &made).unwrap(), text);
                        assert_eq!(key.decrypt(hash, b"other", &made), Err(FAILED));
                        assert_eq!(key.decrypt_rare(hash, b"other", &made), Err(FAILED));
                        made[9] ^= 1;
                        assert_eq!(key.decrypt(hash, label, &made), Err(FAILED));
                        assert_eq!(key.decrypt_rare(hash, label, &made), Err(FAILED));
                    }
                }
                let text = vec![7; longest + 1];
                assert_eq!(public.encrypt(hash, b"", &text), Err(TOO_LONG));
                assert_eq!(public.encrypt_rare(hash, b"", &text), Err(TOO_LONG));
            }
        }
    }

    #[test]
    fn numbers_have_to_fit_together() {
        for bits in [1024, 2048] {
            let key = PrivateKey::generate(bits, &[1, 0, 1]).unwrap();
            assert_eq!((key.public.bits(), key.public.is_common()), (bits, bits == 2048));
            assert!(key.clone().checked().is_ok());
            let change: [fn(&mut PrivateKey) -> &mut Secret; 6] =
                [|k| &mut k.d, |k| &mut k.p, |k| &mut k.q, |k| &mut k.dp, |k| &mut k.dq, |k| &mut k.qi];
            for change in change {
                let mut other = key.clone();
                *change(&mut other).last_mut().unwrap() ^= 2;
                assert!(other.checked().is_err());
            }
        }
        assert!(PublicKey::new(&[0xff; 100], &[3]).is_err());
        assert!(PublicKey::new(&[0xff; 1025], &[3]).is_err());
        assert!(PublicKey::new(&[0xff; 256], &[2]).is_err());
    }
}
