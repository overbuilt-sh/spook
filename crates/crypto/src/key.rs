//! Keys: how they are made, read and written.

use crate::curves::{self, ED25519, X25519};
use crate::{Curve, Hash, Jwk, Name, Params, Request, Result, WRONG_PARAMS};
use crate::{data, not_supported, operation, random, rsa_keys, syntax};
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Public,
    Private,
    Secret,
}

impl KeyKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
            Self::Secret => "secret",
        }
    }
}

/// What a key may be used for, as a set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usages(pub(crate) u16);

impl Usages {
    pub const ENCRYPT: Self = Self(1);
    pub const DECRYPT: Self = Self(1 << 1);
    pub const SIGN: Self = Self(1 << 2);
    pub const VERIFY: Self = Self(1 << 3);
    pub const DERIVE_KEY: Self = Self(1 << 4);
    pub const DERIVE_BITS: Self = Self(1 << 5);
    pub const WRAP_KEY: Self = Self(1 << 6);
    pub const UNWRAP_KEY: Self = Self(1 << 7);

    /// No key can do the last four yet, but scripts may name them.
    const NAMES: [&'static str; 12] = [
        "encrypt",
        "decrypt",
        "sign",
        "verify",
        "deriveKey",
        "deriveBits",
        "wrapKey",
        "unwrapKey",
        "encapsulateKey",
        "encapsulateBits",
        "decapsulateKey",
        "decapsulateBits",
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::NAMES.iter().position(|known| *known == name).map(|at| Self(1 << at))
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Self::NAMES.into_iter().enumerate().filter(move |(at, _)| self.0 & 1 << at != 0).map(|(_, name)| name)
    }

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    const fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// What keys of an algorithm can do at all.
    fn of(name: Name, kind: KeyKind) -> Self {
        const DERIVE: Usages = Usages::DERIVE_KEY.with(Usages::DERIVE_BITS);
        const WRAP: Usages = Usages::WRAP_KEY.with(Usages::UNWRAP_KEY);
        match (name, kind) {
            (Name::AesCbc | Name::AesCtr | Name::AesGcm, _) => Self::ENCRYPT.with(Self::DECRYPT).with(WRAP),
            (Name::AesKw, _) => WRAP,
            (Name::Hmac, _) => Self::SIGN.with(Self::VERIFY),
            (Name::Hkdf | Name::Pbkdf2, _) | (Name::Ecdh | Name::X25519, KeyKind::Private) => DERIVE,
            (Name::Ecdh | Name::X25519, _) => Self(0),
            (Name::RsaOaep, KeyKind::Public) => Self::ENCRYPT.with(Self::WRAP_KEY),
            (Name::RsaOaep, _) => Self::DECRYPT.with(Self::UNWRAP_KEY),
            (Name::RsaPkcs1 | Name::RsaPss | Name::Ecdsa | Name::Ed25519, KeyKind::Public) => Self::VERIFY,
            (Name::RsaPkcs1 | Name::RsaPss | Name::Ecdsa | Name::Ed25519, _) => Self::SIGN,
        }
    }

    fn check(self, name: Name, kind: KeyKind) -> Result<()> {
        if Self::of(name, kind).has(self) {
            return Ok(());
        }
        Err(syntax("Keys of this kind cannot be used for this"))
    }
}

/// What scripts see as `algorithm` of a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Aes {
        name: Name,
        bits: u16,
    },
    Hmac {
        hash: Hash,
        bits: u32,
    },
    /// HKDF or PBKDF2.
    Derive(Name),
    Rsa {
        name: Name,
        bits: u32,
        exponent: Vec<u8>,
        hash: Hash,
    },
    Ec {
        name: Name,
        curve: Curve,
    },
    Ed25519,
    X25519,
}

impl Algorithm {
    pub fn name(&self) -> Name {
        match self {
            Self::Aes { name, .. } | Self::Derive(name) | Self::Rsa { name, .. } | Self::Ec { name, .. } => {
                *name
            }
            Self::Hmac { .. } => Name::Hmac,
            Self::Ed25519 => Name::Ed25519,
            Self::X25519 => Name::X25519,
        }
    }
}

/// The key itself.
#[derive(Clone)]
pub(crate) enum Material {
    Secret(Zeroizing<Vec<u8>>),
    RsaPublic(rsa_keys::PublicKey),
    RsaPrivate(Box<rsa_keys::PrivateKey>),
    /// A point on a curve. Those of NIST are in the format of SEC1.
    Public(Vec<u8>),
    /// A secret number, and the point that belongs to it.
    Private {
        secret: Zeroizing<Vec<u8>>,
        point: Vec<u8>,
    },
}

/// A `CryptoKey`.
#[derive(Clone)]
pub struct Key {
    pub kind: KeyKind,
    pub algorithm: Algorithm,
    pub is_extractable: bool,
    pub usages: Usages,
    pub(crate) material: Material,
}

impl std::fmt::Debug for Key {
    /// Without its secrets.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key")
            .field("kind", &self.kind)
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyFormat {
    Raw,
    Spki,
    Pkcs8,
    Jwk,
}

#[derive(Debug)]
pub enum KeyData {
    Bytes(Vec<u8>),
    Jwk(Box<Jwk>),
}

#[derive(Debug)]
pub enum Generated {
    Secret(Key),
    /// The public one, then the private one.
    Pair(Key, Key),
}

fn aes(name: Name, length: usize) -> Option<Algorithm> {
    matches!(length, 16 | 24 | 32).then(|| Algorithm::Aes { name, bits: length as u16 * 8 })
}

fn rsa_algorithm(name: Name, hash: Hash, key: &rsa_keys::PublicKey) -> Algorithm {
    Algorithm::Rsa { name, bits: key.bits(), exponent: key.exponent().to_vec(), hash }
}

/// <https://w3c.github.io/webcrypto/#SubtleCrypto-method-generateKey>
pub fn generate(request: &Request, is_extractable: bool, usages: Usages) -> Result<Generated> {
    let name = request.name;
    let is_secret = matches!(request.params, Params::Length(_) | Params::Hmac { .. });
    let all = if is_secret {
        Usages::of(name, KeyKind::Secret)
    } else {
        Usages::of(name, KeyKind::Public).with(Usages::of(name, KeyKind::Private))
    };
    if !all.has(usages) {
        return Err(syntax("Keys of this kind cannot be used for this"));
    }
    // The last step in the specification, but making keys takes long.
    let nothing = |usages: Usages| usages.is_empty().then_some(syntax("The key would be of no use"));
    let private_usages = usages.and(Usages::of(name, KeyKind::Private));
    let useless = nothing(if is_secret { usages } else { private_usages });

    let (algorithm, material) = match &request.params {
        Params::Length(bits) => {
            let Some(algorithm) = aes(name, usize::from(*bits) / 8).filter(|_| bits.is_multiple_of(8)) else {
                return Err(operation("AES keys have 128, 192 or 256 bits"));
            };
            (algorithm, Material::Secret(Zeroizing::new(random(usize::from(*bits) / 8)?)))
        }
        Params::Hmac { hash, length } => {
            let bits = length.unwrap_or(hash.block_bits());
            if bits == 0 {
                return Err(operation("The key would have no bits"));
            }
            let secret = Zeroizing::new(random(bits.div_ceil(8) as usize)?);
            (Algorithm::Hmac { hash: *hash, bits }, Material::Secret(secret))
        }
        Params::RsaGenerate { bits, exponent, hash } => {
            if !matches!(&exponent[exponent.iter().take_while(|byte| **byte == 0).count()..], [3] | [1, 0, 1])
            {
                return Err(operation("The public exponent must be 3 or 65537"));
            }
            if let Some(fault) = useless {
                return Err(fault);
            }
            let key = rsa_keys::PrivateKey::generate(*bits, exponent)?;
            let algorithm = rsa_algorithm(name, *hash, &key.public);
            (algorithm, Material::RsaPrivate(Box::new(key)))
        }
        Params::Curve(curve) => {
            let curve = Curve::from_name(curve).ok_or(NO_CURVE)?;
            (Algorithm::Ec { name, curve }, curves::generate(curve)?)
        }
        Params::Plain if name == Name::Ed25519 => (Algorithm::Ed25519, curves::generate_25519(ED25519)?),
        Params::Plain if name == Name::X25519 => (Algorithm::X25519, curves::generate_25519(X25519)?),
        _ => return Err(WRONG_PARAMS),
    };
    if let Some(fault) = useless {
        return Err(fault);
    }
    let public = match &material {
        Material::Secret(_) => {
            return Ok(Generated::Secret(Key {
                kind: KeyKind::Secret,
                algorithm,
                is_extractable,
                usages,
                material,
            }));
        }
        Material::RsaPrivate(key) => Material::RsaPublic(key.public.clone()),
        Material::Private { point, .. } => Material::Public(point.clone()),
        Material::RsaPublic(_) | Material::Public(_) => return Err(WRONG_PARAMS),
    };
    let public = Key {
        kind: KeyKind::Public,
        algorithm: algorithm.clone(),
        is_extractable: true,
        usages: usages.and(Usages::of(name, KeyKind::Public)),
        material: public,
    };
    let private = Key { kind: KeyKind::Private, algorithm, is_extractable, usages: private_usages, material };
    Ok(Generated::Pair(public, private))
}

const NO_CURVE: crate::Fault = not_supported("There is no such curve");
const WRONG_FORMAT: crate::Fault = not_supported("Keys of this kind have no such format");

/// <https://w3c.github.io/webcrypto/#SubtleCrypto-method-importKey>
pub fn import(
    format: KeyFormat,
    key: &KeyData,
    request: &Request,
    is_extractable: bool,
    usages: Usages,
) -> Result<Key> {
    let name = request.name;
    let kind = match (name, format, key) {
        (Name::AesCbc | Name::AesCtr | Name::AesGcm | Name::AesKw, ..)
        | (Name::Hmac | Name::Hkdf | Name::Pbkdf2, ..) => KeyKind::Secret,
        (_, KeyFormat::Pkcs8, _) => KeyKind::Private,
        (_, KeyFormat::Jwk, KeyData::Jwk(jwk)) if jwk.d.is_some() => KeyKind::Private,
        _ => KeyKind::Public,
    };
    let (algorithm, material) = match (&request.params, name) {
        (Params::Plain, Name::Hkdf | Name::Pbkdf2) => {
            let (KeyFormat::Raw, KeyData::Bytes(bytes)) = (format, key) else { return Err(WRONG_FORMAT) };
            usages.check(name, kind)?;
            if is_extractable {
                return Err(syntax("Keys of this kind can never be extracted"));
            }
            (Algorithm::Derive(name), Material::Secret(Zeroizing::new(bytes.clone())))
        }
        (Params::Plain, Name::Ed25519 | Name::X25519) => {
            import_25519(format, key, name, kind, usages, is_extractable)?
        }
        (Params::Plain, _) => {
            usages.check(name, kind)?;
            let secret = secret(format, key, "enc", usages, is_extractable)?;
            let algorithm = aes(name, secret.len()).ok_or(data("AES keys have 128, 192 or 256 bits"))?;
            if let KeyData::Jwk(jwk) = key {
                let mode = name.name().trim_start_matches("AES-");
                jwk.check_alg(&[&format!("A{}{mode}", secret.len() * 8)])?;
            }
            (algorithm, Material::Secret(secret))
        }
        (Params::Hmac { hash, length }, _) => {
            usages.check(name, kind)?;
            let mut secret = secret(format, key, "sig", usages, is_extractable)?;
            if let KeyData::Jwk(jwk) = key {
                jwk.check_alg(&[&format!("HS{}", hash.digits())])?;
            }
            let all = u32::try_from(secret.len() * 8).map_err(|_| data("The key is too long"))?;
            let bits = length.unwrap_or(all);
            if all == 0 || bits > all || bits <= all - 8 {
                return Err(data("The key does not have this length"));
            }
            if let Some(last) = secret.last_mut().filter(|_| !bits.is_multiple_of(8)) {
                *last &= 0xff << (8 - bits % 8);
            }
            (Algorithm::Hmac { hash: *hash, bits }, Material::Secret(secret))
        }
        (Params::Hash(hash), _) => import_rsa(format, key, name, *hash, kind, usages, is_extractable)?,
        (Params::Curve(curve), _) => {
            import_ec(format, key, name, Curve::from_name(curve), kind, usages, is_extractable)?
        }
        _ => return Err(WRONG_PARAMS),
    };
    if usages.is_empty() && kind != KeyKind::Public {
        return Err(syntax("The key would be of no use"));
    }
    Ok(Key { kind, algorithm, is_extractable, usages, material })
}

/// The bytes of a secret key.
fn secret(
    format: KeyFormat,
    key: &KeyData,
    purpose: &str,
    usages: Usages,
    is_extractable: bool,
) -> Result<Zeroizing<Vec<u8>>> {
    match (format, key) {
        (KeyFormat::Raw, KeyData::Bytes(bytes)) => Ok(Zeroizing::new(bytes.clone())),
        (KeyFormat::Jwk, KeyData::Jwk(jwk)) => {
            jwk.check("oct", purpose, usages, is_extractable)?;
            Jwk::decode(&jwk.k)
        }
        _ => Err(WRONG_FORMAT),
    }
}

/// The names of RSA with a hash in JWK.
fn rsa_alg(name: Name, hash: Hash) -> String {
    match (name, hash) {
        (Name::RsaPkcs1, _) => format!("RS{}", hash.digits()),
        (Name::RsaPss, _) => format!("PS{}", hash.digits()),
        (_, Hash::Sha1) => "RSA-OAEP".to_owned(),
        _ => format!("RSA-OAEP-{}", hash.digits()),
    }
}

fn import_rsa(
    format: KeyFormat,
    key: &KeyData,
    name: Name,
    hash: Hash,
    kind: KeyKind,
    usages: Usages,
    is_extractable: bool,
) -> Result<(Algorithm, Material)> {
    if format == KeyFormat::Raw {
        return Err(WRONG_FORMAT);
    }
    usages.check(name, kind)?;
    let invalid = data("This is no RSA key");
    let material = match key {
        KeyData::Jwk(jwk) => {
            let purpose = if name == Name::RsaOaep { "enc" } else { "sig" };
            jwk.check("RSA", purpose, usages, is_extractable)?;
            jwk.check_alg(&[&rsa_alg(name, hash)])?;
            if kind == KeyKind::Private {
                Material::RsaPrivate(Box::new(rsa_keys::PrivateKey::from_jwk(jwk)?))
            } else {
                Material::RsaPublic(rsa_keys::PublicKey::from_jwk(jwk)?)
            }
        }
        KeyData::Bytes(bytes) if kind == KeyKind::Private => {
            Material::RsaPrivate(Box::new(rsa_keys::PrivateKey::from_pkcs8(bytes)?))
        }
        KeyData::Bytes(bytes) => Material::RsaPublic(rsa_keys::PublicKey::from_spki(bytes)?),
    };
    let algorithm = match &material {
        Material::RsaPrivate(key) => rsa_algorithm(name, hash, &key.public),
        Material::RsaPublic(key) => rsa_algorithm(name, hash, key),
        _ => return Err(invalid),
    };
    Ok((algorithm, material))
}

fn import_ec(
    format: KeyFormat,
    key: &KeyData,
    name: Name,
    curve: Option<Curve>,
    kind: KeyKind,
    usages: Usages,
    is_extractable: bool,
) -> Result<(Algorithm, Material)> {
    let purpose = if name == Name::Ecdsa { "sig" } else { "enc" };
    // An unknown curve is found before wrong usages only for some formats, but
    // both are never wrong at once in practice.
    let curve = curve.ok_or(NO_CURVE)?;
    usages.check(name, kind)?;
    let material = match key {
        KeyData::Jwk(jwk) => {
            jwk.check("EC", purpose, usages, is_extractable)?;
            if jwk.crv.as_deref() != Some(curve.name()) {
                return Err(data("The key is for another curve"));
            }
            if name == Name::Ecdsa {
                jwk.check_alg(&[ec_alg(curve)])?;
            }
            let (x, y) = (Jwk::decode(&jwk.x)?, Jwk::decode(&jwk.y)?);
            let d = jwk.d.is_some().then(|| Jwk::decode(&jwk.d)).transpose()?;
            curves::from_numbers(curve, &x, &y, d.as_ref().map(|d| d.as_slice()))?
        }
        KeyData::Bytes(bytes) => match format {
            KeyFormat::Raw => curves::from_raw(curve, bytes)?,
            KeyFormat::Spki => curves::from_spki(curve, bytes)?,
            _ => curves::from_pkcs8(curve, bytes)?,
        },
    };
    Ok((Algorithm::Ec { name, curve }, material))
}

fn ec_alg(curve: Curve) -> &'static str {
    match curve {
        Curve::P256 => "ES256",
        Curve::P384 => "ES384",
        Curve::P521 => "ES512",
    }
}

fn import_25519(
    format: KeyFormat,
    key: &KeyData,
    name: Name,
    kind: KeyKind,
    usages: Usages,
    is_extractable: bool,
) -> Result<(Algorithm, Material)> {
    let is_ed = name == Name::Ed25519;
    let (id, algorithm) = if is_ed { (ED25519, Algorithm::Ed25519) } else { (X25519, Algorithm::X25519) };
    usages.check(name, kind)?;
    let material = match key {
        KeyData::Jwk(jwk) => {
            jwk.check("OKP", if is_ed { "sig" } else { "enc" }, usages, is_extractable)?;
            if jwk.crv.as_deref() != Some(name.name()) {
                return Err(data("The key is for another curve"));
            }
            if is_ed {
                jwk.check_alg(&["Ed25519", "EdDSA"])?;
            }
            let d = jwk.d.is_some().then(|| Jwk::decode(&jwk.d)).transpose()?;
            curves::from_numbers_25519(id, &Jwk::decode(&jwk.x)?, d.as_ref().map(|d| d.as_slice()))?
        }
        KeyData::Bytes(bytes) => match format {
            KeyFormat::Raw => curves::from_raw_25519(bytes)?,
            KeyFormat::Spki => curves::from_spki_25519(id, bytes)?,
            _ => curves::from_pkcs8_25519(id, bytes)?,
        },
    };
    Ok((algorithm, material))
}

/// <https://w3c.github.io/webcrypto/#SubtleCrypto-method-exportKey>
pub fn export(format: KeyFormat, key: &Key) -> Result<KeyData> {
    if matches!(key.algorithm, Algorithm::Derive(_)) {
        return Err(WRONG_FORMAT);
    }
    if !key.is_extractable {
        return Err(crate::no_access("The key may not be extracted"));
    }
    if format == KeyFormat::Jwk {
        return to_jwk(key).map(|jwk| KeyData::Jwk(Box::new(jwk)));
    }
    let wrong_kind = crate::no_access("The format is for another kind of key");
    let bytes = match (format, &key.material, &key.algorithm) {
        (KeyFormat::Raw, Material::Secret(secret), _) => secret.to_vec(),
        (_, Material::Secret(_), _)
        | (KeyFormat::Raw, Material::RsaPublic(_) | Material::RsaPrivate(_), _) => {
            return Err(WRONG_FORMAT);
        }
        (KeyFormat::Raw, Material::Public(point), _) => point.clone(),
        (KeyFormat::Spki, Material::RsaPublic(key), _) => key.to_spki()?,
        (KeyFormat::Pkcs8, Material::RsaPrivate(key), _) => key.to_pkcs8()?,
        (KeyFormat::Spki, Material::Public(point), algorithm) => match algorithm {
            Algorithm::Ec { curve, .. } => curves::to_spki(*curve, point)?,
            Algorithm::Ed25519 => curves::to_spki_25519(ED25519, point)?,
            _ => curves::to_spki_25519(X25519, point)?,
        },
        (KeyFormat::Pkcs8, Material::Private { secret, .. }, algorithm) => match algorithm {
            Algorithm::Ec { curve, .. } => curves::to_pkcs8(*curve, secret)?,
            Algorithm::Ed25519 => curves::to_pkcs8_25519(ED25519, secret)?,
            _ => curves::to_pkcs8_25519(X25519, secret)?,
        },
        _ => return Err(wrong_kind),
    };
    Ok(KeyData::Bytes(bytes))
}

fn to_jwk(key: &Key) -> Result<Jwk> {
    let (point, d) = match &key.material {
        Material::Public(point) => (Some(point), None),
        Material::Private { secret, point } => (Some(point), Some(Jwk::encode(secret))),
        _ => (None, None),
    };
    let mut jwk = match (&key.material, &key.algorithm, point) {
        (Material::Secret(secret), algorithm, _) => {
            let alg = match algorithm {
                Algorithm::Aes { name, bits } => format!("A{bits}{}", name.name().trim_start_matches("AES-")),
                Algorithm::Hmac { hash, .. } => format!("HS{}", hash.digits()),
                _ => return Err(WRONG_FORMAT),
            };
            Jwk { kty: Some("oct".into()), k: Some(Jwk::encode(secret)), alg: Some(alg), ..Jwk::default() }
        }
        (material, Algorithm::Rsa { name, hash, .. }, _) => {
            let numbers = match material {
                Material::RsaPrivate(key) => key.to_jwk(),
                Material::RsaPublic(key) => key.to_jwk(),
                _ => return Err(WRONG_FORMAT),
            };
            Jwk { kty: Some("RSA".into()), alg: Some(rsa_alg(*name, *hash)), ..numbers }
        }
        (_, Algorithm::Ec { curve, .. }, Some(point)) => {
            let (x, y) = point[1..].split_at(curve.size());
            Jwk {
                kty: Some("EC".into()),
                crv: Some(curve.name().into()),
                x: Some(Jwk::encode(x)),
                y: Some(Jwk::encode(y)),
                d,
                ..Jwk::default()
            }
        }
        (_, algorithm, Some(point)) => Jwk {
            kty: Some("OKP".into()),
            crv: Some(algorithm.name().name().into()),
            alg: (*algorithm == Algorithm::Ed25519).then(|| "Ed25519".into()),
            x: Some(Jwk::encode(point)),
            d,
            ..Jwk::default()
        },
        _ => return Err(WRONG_FORMAT),
    };
    jwk.key_ops = Some(key.usages.names().map(str::to_owned).collect());
    jwk.ext = Some(key.is_extractable);
    Ok(jwk)
}
