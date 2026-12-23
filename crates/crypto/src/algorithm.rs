//! The names of algorithms, and what each needs to know.

use crate::Key;
use aws_lc_rs::digest;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

/// Runs the same code with the type of a hash, for RSA.
macro_rules! with_hash {
    ($hash:expr, $kind:ident => $body:expr) => {
        match $hash {
            $crate::Hash::Sha1 => {
                type $kind = sha1::Sha1;
                $body
            }
            $crate::Hash::Sha256 => {
                type $kind = sha2::Sha256;
                $body
            }
            $crate::Hash::Sha384 => {
                type $kind = sha2::Sha384;
                $body
            }
            $crate::Hash::Sha512 => {
                type $kind = sha2::Sha512;
                $body
            }
        }
    };
}

impl Hash {
    pub const ALL: [Self; 4] = [Self::Sha1, Self::Sha256, Self::Sha384, Self::Sha512];

    pub fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|hash| hash.name().eq_ignore_ascii_case(name))
    }

    /// How it is written at the end of names in JWK.
    pub(crate) fn digits(self) -> &'static str {
        match self {
            Self::Sha1 => "1",
            Self::Sha256 => "256",
            Self::Sha384 => "384",
            Self::Sha512 => "512",
        }
    }

    /// The same for the library that has most of the algorithms.
    pub(crate) fn digest(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }

    pub(crate) fn block_bits(self) -> u32 {
        if matches!(self, Self::Sha1 | Self::Sha256) { 512 } else { 1024 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
    P521,
}

impl Curve {
    pub(crate) const ALL: [Self; 3] = [Self::P256, Self::P384, Self::P521];

    pub fn name(self) -> &'static str {
        match self {
            Self::P256 => "P-256",
            Self::P384 => "P-384",
            Self::P521 => "P-521",
        }
    }

    /// Unlike those of algorithms, these names are the same only in the same case.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|curve| curve.name() == name)
    }

    /// The length of a coordinate in bytes.
    pub(crate) fn size(self) -> usize {
        match self {
            Self::P256 => 32,
            Self::P384 => 48,
            Self::P521 => 66,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Name {
    AesCbc,
    AesCtr,
    AesGcm,
    AesKw,
    Hmac,
    Hkdf,
    Pbkdf2,
    RsaPkcs1,
    RsaPss,
    RsaOaep,
    Ecdsa,
    Ecdh,
    Ed25519,
    X25519,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Encrypt,
    Decrypt,
    Sign,
    Verify,
    Generate,
    DeriveBits,
    Import,
    KeyLength,
    Wrap,
    Unwrap,
}

/// Which dictionary has the parameters of an operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Plain,
    Hash,
    RsaGenerate,
    Hmac,
    Length,
    Curve,
    Ctr,
    Cbc,
    Gcm,
    Oaep,
    Pss,
    Public,
    Hkdf,
    Pbkdf2,
}

/// The parameters of an operation.
#[derive(Clone, Debug)]
pub enum Params {
    Plain,
    Hash(Hash),
    RsaGenerate { bits: u32, exponent: Vec<u8>, hash: Hash },
    Hmac { hash: Hash, length: Option<u32> },
    Length(u16),
    Curve(String),
    Ctr { counter: Vec<u8>, length: u8 },
    Cbc { iv: Vec<u8> },
    Gcm { iv: Vec<u8>, data: Vec<u8>, tag: Option<u8> },
    Oaep { label: Vec<u8> },
    Pss { salt: u32 },
    Public(Arc<Key>),
    Hkdf { hash: Hash, salt: Vec<u8>, info: Vec<u8> },
    Pbkdf2 { hash: Hash, salt: Vec<u8>, iterations: u32 },
}

/// An algorithm with its parameters.
#[derive(Clone, Debug)]
pub struct Request {
    pub name: Name,
    pub params: Params,
}

impl Name {
    pub(crate) const ALL: [Self; 14] = [
        Self::AesCbc,
        Self::AesCtr,
        Self::AesGcm,
        Self::AesKw,
        Self::Hmac,
        Self::Hkdf,
        Self::Pbkdf2,
        Self::RsaPkcs1,
        Self::RsaPss,
        Self::RsaOaep,
        Self::Ecdsa,
        Self::Ecdh,
        Self::Ed25519,
        Self::X25519,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::AesCbc => "AES-CBC",
            Self::AesCtr => "AES-CTR",
            Self::AesGcm => "AES-GCM",
            Self::AesKw => "AES-KW",
            Self::Hmac => "HMAC",
            Self::Hkdf => "HKDF",
            Self::Pbkdf2 => "PBKDF2",
            Self::RsaPkcs1 => "RSASSA-PKCS1-v1_5",
            Self::RsaPss => "RSA-PSS",
            Self::RsaOaep => "RSA-OAEP",
            Self::Ecdsa => "ECDSA",
            Self::Ecdh => "ECDH",
            Self::Ed25519 => "Ed25519",
            Self::X25519 => "X25519",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.name().eq_ignore_ascii_case(name))
    }

    /// The parameters of an operation, or `None` if this algorithm does not have
    /// it: <https://w3c.github.io/webcrypto/#algorithm-overview>
    pub fn shape(self, operation: Operation) -> Option<Shape> {
        use Operation as Op;
        let is_cipher = matches!(operation, Op::Encrypt | Op::Decrypt | Op::Wrap | Op::Unwrap);
        let is_signature = matches!(operation, Op::Sign | Op::Verify);
        Some(match (self, operation) {
            (Self::AesCbc, _) if is_cipher => Shape::Cbc,
            (Self::AesCtr, _) if is_cipher => Shape::Ctr,
            (Self::AesGcm, _) if is_cipher => Shape::Gcm,
            (Self::AesKw, Op::Wrap | Op::Unwrap) => Shape::Plain,
            (Self::AesCbc | Self::AesCtr | Self::AesGcm | Self::AesKw, _) => match operation {
                Op::Generate | Op::KeyLength => Shape::Length,
                Op::Import => Shape::Plain,
                _ => return None,
            },
            (Self::Hmac, Op::Generate | Op::Import | Op::KeyLength) => Shape::Hmac,
            (Self::Hmac | Self::Ed25519 | Self::RsaPkcs1, _) if is_signature => Shape::Plain,
            (Self::Hkdf | Self::Pbkdf2, Op::Import | Op::KeyLength) => Shape::Plain,
            (Self::Hkdf, Op::DeriveBits) => Shape::Hkdf,
            (Self::Pbkdf2, Op::DeriveBits) => Shape::Pbkdf2,
            (Self::RsaPkcs1 | Self::RsaPss | Self::RsaOaep, Op::Generate) => Shape::RsaGenerate,
            (Self::RsaPkcs1 | Self::RsaPss | Self::RsaOaep, Op::Import) => Shape::Hash,
            (Self::RsaPss, _) if is_signature => Shape::Pss,
            (Self::RsaOaep, _) if is_cipher => Shape::Oaep,
            (Self::Ecdsa | Self::Ecdh, Op::Generate | Op::Import) => Shape::Curve,
            (Self::Ecdsa, _) if is_signature => Shape::Hash,
            (Self::Ecdh | Self::X25519, Op::DeriveBits) => Shape::Public,
            (Self::Ed25519 | Self::X25519, Op::Generate | Op::Import) => Shape::Plain,
            _ => return None,
        })
    }
}
