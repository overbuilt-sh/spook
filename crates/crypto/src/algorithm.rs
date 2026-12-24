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
    AesOcb,
    ChaCha20,
    Kmac128,
    Kmac256,
    Argon2d,
    Argon2i,
    Argon2id,
    MlDsa44,
    MlDsa65,
    MlDsa87,
    MlKem512,
    MlKem768,
    MlKem1024,
    MlKem768P256,
    MlKem768X25519,
    MlKem1024P384,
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
    Export,
    Encapsulate,
    Decapsulate,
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
    /// Of all ciphers that also protect data they do not encrypt.
    Gcm,
    Oaep,
    Pss,
    Public,
    Hkdf,
    Pbkdf2,
    Context,
    /// How long a key of KMAC is.
    KmacKey,
    Kmac,
    Argon2,
}

impl Shape {
    /// The members of the dictionary, besides the name.
    pub fn members(self) -> &'static [&'static str] {
        match self {
            Self::Plain => &[],
            Self::Hash => &["hash"],
            Self::RsaGenerate => &["hash", "modulusLength", "publicExponent"],
            Self::Hmac => &["hash", "length"],
            Self::Length | Self::KmacKey => &["length"],
            Self::Curve => &["namedCurve"],
            Self::Ctr => &["counter", "length"],
            Self::Cbc => &["iv"],
            Self::Gcm => &["additionalData", "iv", "tagLength"],
            Self::Oaep => &["label"],
            Self::Pss => &["saltLength"],
            Self::Public => &["public"],
            Self::Hkdf => &["hash", "info", "salt"],
            Self::Pbkdf2 => &["hash", "iterations", "salt"],
            Self::Context => &["context"],
            Self::Kmac => &["customization", "outputLength"],
            Self::Argon2 => {
                &["associatedData", "memory", "nonce", "parallelism", "passes", "secretValue", "version"]
            }
        }
    }
}

/// The parameters of an operation.
#[derive(Clone, Debug)]
pub enum Params {
    Plain,
    Hash(Hash),
    RsaGenerate {
        bits: u32,
        exponent: Vec<u8>,
        hash: Hash,
    },
    Hmac {
        hash: Hash,
        length: Option<u32>,
    },
    Length(u16),
    Curve(String),
    Ctr {
        counter: Vec<u8>,
        length: u8,
    },
    Cbc {
        iv: Vec<u8>,
    },
    Gcm {
        iv: Vec<u8>,
        data: Vec<u8>,
        tag: Option<u8>,
    },
    Oaep {
        label: Vec<u8>,
    },
    Pss {
        salt: u32,
    },
    Public(Arc<Key>),
    Hkdf {
        hash: Hash,
        salt: Vec<u8>,
        info: Vec<u8>,
    },
    Pbkdf2 {
        hash: Hash,
        salt: Vec<u8>,
        iterations: u32,
    },
    Context(Vec<u8>),
    KmacKey(Option<u32>),
    /// The length is that of the code, in bits.
    Kmac {
        length: u32,
        customization: Vec<u8>,
    },
    Argon2(Argon2),
}

/// <https://wicg.github.io/webcrypto-modern-algos/#argon2-params>
#[derive(Clone, Debug, Default)]
pub struct Argon2 {
    pub nonce: Vec<u8>,
    pub parallelism: u32,
    /// In kibibytes.
    pub memory: u32,
    pub passes: u32,
    pub version: Option<u8>,
    pub secret: Vec<u8>,
    pub data: Vec<u8>,
}

/// An algorithm with its parameters.
#[derive(Clone, Debug)]
pub struct Request {
    pub name: Name,
    pub params: Params,
}

impl Name {
    /// Stored keys have places in this list, so new ones belong at its end.
    pub(crate) const ALL: [Self; 30] = [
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
        Self::AesOcb,
        Self::ChaCha20,
        Self::Kmac128,
        Self::Kmac256,
        Self::Argon2d,
        Self::Argon2i,
        Self::Argon2id,
        Self::MlDsa44,
        Self::MlDsa65,
        Self::MlDsa87,
        Self::MlKem512,
        Self::MlKem768,
        Self::MlKem1024,
        Self::MlKem768P256,
        Self::MlKem768X25519,
        Self::MlKem1024P384,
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
            Self::AesOcb => "AES-OCB",
            Self::ChaCha20 => "ChaCha20-Poly1305",
            Self::Kmac128 => "KMAC128",
            Self::Kmac256 => "KMAC256",
            Self::Argon2d => "Argon2d",
            Self::Argon2i => "Argon2i",
            Self::Argon2id => "Argon2id",
            Self::MlDsa44 => "ML-DSA-44",
            Self::MlDsa65 => "ML-DSA-65",
            Self::MlDsa87 => "ML-DSA-87",
            Self::MlKem512 => "ML-KEM-512",
            Self::MlKem768 => "ML-KEM-768",
            Self::MlKem1024 => "ML-KEM-1024",
            Self::MlKem768P256 => "MLKEM768-P256",
            Self::MlKem768X25519 => "MLKEM768-X25519",
            Self::MlKem1024P384 => "MLKEM1024-P384",
        }
    }

    pub(crate) fn is_signed_with_lattices(self) -> bool {
        matches!(self, Self::MlDsa44 | Self::MlDsa65 | Self::MlDsa87)
    }

    /// Whether keys of this encapsulate other keys.
    pub(crate) fn is_encapsulating(self) -> bool {
        self.is_hybrid() || matches!(self, Self::MlKem512 | Self::MlKem768 | Self::MlKem1024)
    }

    pub(crate) fn is_hybrid(self) -> bool {
        matches!(self, Self::MlKem768P256 | Self::MlKem768X25519 | Self::MlKem1024P384)
    }

    /// Whether keys only serve to make others.
    pub(crate) fn is_deriving(self) -> bool {
        matches!(self, Self::Hkdf | Self::Pbkdf2 | Self::Argon2d | Self::Argon2i | Self::Argon2id)
    }

    /// Whether there is one key, and not one for each side.
    pub(crate) fn is_symmetric(self) -> bool {
        self.is_deriving()
            || matches!(self, Self::AesCbc | Self::AesCtr | Self::AesGcm | Self::AesKw | Self::AesOcb)
            || matches!(self, Self::Hmac | Self::ChaCha20 | Self::Kmac128 | Self::Kmac256)
    }

    /// Whether this came with the formats that say what they are, and does not
    /// know the one that is only called "raw".
    pub(crate) fn is_modern(self) -> bool {
        self.is_signed_with_lattices()
            || self.is_encapsulating()
            || matches!(self, Self::AesOcb | Self::ChaCha20 | Self::Kmac128 | Self::Kmac256)
            || matches!(self, Self::Argon2d | Self::Argon2i | Self::Argon2id)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|known| known.name().eq_ignore_ascii_case(name))
    }

    /// The parameters of an operation, or `None` if this algorithm does not have
    /// it: <https://w3c.github.io/webcrypto/#algorithm-overview> and
    /// <https://wicg.github.io/webcrypto-modern-algos/>
    pub fn shape(self, operation: Operation) -> Option<Shape> {
        use Operation as Op;
        let is_cipher = matches!(operation, Op::Encrypt | Op::Decrypt | Op::Wrap | Op::Unwrap);
        let is_signature = matches!(operation, Op::Sign | Op::Verify);
        Some(match (self, operation) {
            (_, Op::Export) if !self.is_deriving() => Shape::Plain,
            (_, Op::Encapsulate | Op::Decapsulate) if self.is_encapsulating() => Shape::Plain,
            (Self::AesCbc, _) if is_cipher => Shape::Cbc,
            (Self::AesCtr, _) if is_cipher => Shape::Ctr,
            (Self::AesGcm | Self::AesOcb | Self::ChaCha20, _) if is_cipher => Shape::Gcm,
            (Self::AesKw, Op::Wrap | Op::Unwrap) => Shape::Plain,
            (Self::AesCbc | Self::AesCtr | Self::AesGcm | Self::AesKw | Self::AesOcb, _) => match operation {
                Op::Generate | Op::KeyLength => Shape::Length,
                Op::Import => Shape::Plain,
                _ => return None,
            },
            (Self::ChaCha20, Op::Generate | Op::Import | Op::KeyLength) => Shape::Plain,
            (Self::Kmac128 | Self::Kmac256, Op::Generate | Op::Import | Op::KeyLength) => Shape::KmacKey,
            (Self::Kmac128 | Self::Kmac256, _) if is_signature => Shape::Kmac,
            (Self::Hmac, Op::Generate | Op::Import | Op::KeyLength) => Shape::Hmac,
            (Self::Hmac | Self::Ed25519 | Self::RsaPkcs1, _) if is_signature => Shape::Plain,
            (_, Op::Import | Op::KeyLength) if self.is_deriving() => Shape::Plain,
            (Self::Hkdf, Op::DeriveBits) => Shape::Hkdf,
            (Self::Pbkdf2, Op::DeriveBits) => Shape::Pbkdf2,
            (Self::Argon2d | Self::Argon2i | Self::Argon2id, Op::DeriveBits) => Shape::Argon2,
            (_, _) if is_signature && self.is_signed_with_lattices() => Shape::Context,
            (Self::RsaPkcs1 | Self::RsaPss | Self::RsaOaep, Op::Generate) => Shape::RsaGenerate,
            (Self::RsaPkcs1 | Self::RsaPss | Self::RsaOaep, Op::Import) => Shape::Hash,
            (Self::RsaPss, _) if is_signature => Shape::Pss,
            (Self::RsaOaep, _) if is_cipher => Shape::Oaep,
            (Self::Ecdsa | Self::Ecdh, Op::Generate | Op::Import) => Shape::Curve,
            (Self::Ecdsa, _) if is_signature => Shape::Hash,
            (Self::Ecdh | Self::X25519, Op::DeriveBits) => Shape::Public,
            (Self::Ed25519 | Self::X25519, Op::Generate | Op::Import) => Shape::Plain,
            (_, Op::Generate | Op::Import) if self.is_signed_with_lattices() || self.is_encapsulating() => {
                Shape::Plain
            }
            _ => return None,
        })
    }
}
