//! Keys on elliptic curves: ECDSA and ECDH on those of NIST, Ed25519 and X25519.

use crate::key::{Algorithm, Key, KeyKind, Material};
use crate::{Curve, Hash, Result, WRONG_KEY, data, no_access, operation, random};
use aws_lc_rs::agreement;
use aws_lc_rs::digest::Digest;
use aws_lc_rs::encoding::{AsBigEndian, AsDer, EcPrivateKeyBin, Pkcs8V1Der, PublicKeyX509Der};
use aws_lc_rs::signature::{
    self, EcdsaCurve, EcdsaKeyPair, EcdsaSignatureFormat, EcdsaSigningAlgorithm, Ed25519KeyPair, KeyPair,
    ParsedPublicKey, UnparsedPublicKey, VerificationAlgorithm,
};
use pkcs8::der::asn1::{BitStringRef, OctetStringRef};
use pkcs8::der::{Decode, Encode};
use pkcs8::spki::AlgorithmIdentifierRef;
use pkcs8::{ObjectIdentifier, PrivateKeyInfoRef, SubjectPublicKeyInfoRef};
use zeroize::Zeroizing;

const INVALID: crate::Fault = data("This is no key for this curve");

const NOT_WRITTEN: crate::Fault = operation("The key could not be written");

/// <https://www.rfc-editor.org/rfc/rfc5480#section-2.1>
const EC: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");

fn id_of(curve: Curve) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(match curve {
        Curve::P256 => "1.2.840.10045.3.1.7",
        Curve::P384 => "1.3.132.0.34",
        Curve::P521 => "1.3.132.0.35",
    })
}

fn agreement(curve: Curve) -> &'static agreement::Algorithm {
    match curve {
        Curve::P256 => &agreement::ECDH_P256,
        Curve::P384 => &agreement::ECDH_P384,
        Curve::P521 => &agreement::ECDH_P521,
    }
}

fn signature(curve: Curve, hash: Hash) -> Result<&'static EcdsaSigningAlgorithm> {
    let curve = match curve {
        Curve::P256 => EcdsaCurve::P256,
        Curve::P384 => EcdsaCurve::P384,
        Curve::P521 => EcdsaCurve::P521,
    };
    EcdsaSigningAlgorithm::get(curve, large(hash).digest(), EcdsaSignatureFormat::Fixed)
        .ok_or(crate::not_supported("This curve cannot sign this hash"))
}

/// The library makes no signatures of SHA-1. A signature is made of the number
/// that the hash is, so that of SHA-256 with zeros in front is the same.
fn large(hash: Hash) -> Hash {
    if hash == Hash::Sha1 { Hash::Sha256 } else { hash }
}

fn digest(hash: Hash, data: &[u8]) -> Result<Digest> {
    let algorithm = large(hash).digest();
    let made = crate::digest(hash, data);
    let mut bytes = vec![0; algorithm.output_len() - made.len()];
    bytes.extend(made);
    Digest::import_less_safe(&bytes, algorithm).map_err(|_| WRONG_KEY)
}

/// Both numbers of a private key.
fn private(key: &agreement::PrivateKey) -> Result<Material> {
    let secret: EcPrivateKeyBin = key.as_be_bytes().map_err(|_| INVALID)?;
    let point = key.compute_public_key().map_err(|_| INVALID)?;
    Ok(Material::Private { secret: Zeroizing::new(secret.as_ref().to_vec()), point: point.as_ref().to_vec() })
}

pub fn generate(curve: Curve) -> Result<Material> {
    private(&agreement::PrivateKey::generate(agreement(curve)).map_err(|_| crate::NO_RANDOM)?)
}

/// A point in the format of SEC1, compressed or not.
pub fn from_raw(curve: Curve, bytes: &[u8]) -> Result<Material> {
    if !matches!(bytes.first(), Some(2..=4)) {
        return Err(INVALID);
    }
    // The other formats have the point as it should be stored.
    let algorithm = signature(curve, Hash::Sha256)?.verification_algorithm();
    let key = ParsedPublicKey::new(algorithm, bytes).map_err(|_| INVALID)?;
    let der: PublicKeyX509Der = key.as_der().map_err(|_| INVALID)?;
    let info = SubjectPublicKeyInfoRef::from_der(der.as_ref()).map_err(|_| INVALID)?;
    let point = info.subject_public_key.as_bytes().filter(|point| point.len() == curve.size() * 2 + 1);
    Ok(Material::Public(point.ok_or(INVALID)?.to_vec()))
}

fn check_algorithm(algorithm: &AlgorithmIdentifierRef, curve: Curve) -> Result<()> {
    algorithm.assert_oids(EC, id_of(curve)).map_err(|_| INVALID)
}

pub fn from_spki(curve: Curve, bytes: &[u8]) -> Result<Material> {
    let info = SubjectPublicKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    check_algorithm(&info.algorithm, curve)?;
    from_raw(curve, info.subject_public_key.as_bytes().ok_or(INVALID)?)
}

pub fn from_pkcs8(curve: Curve, bytes: &[u8]) -> Result<Material> {
    let info = PrivateKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    check_algorithm(&info.algorithm, curve)?;
    private(&agreement::PrivateKey::from_private_key_der(agreement(curve), bytes).map_err(|_| INVALID)?)
}

/// The coordinates of a public key, and the number of a private one.
pub fn from_numbers(curve: Curve, x: &[u8], y: &[u8], d: Option<&[u8]>) -> Result<Material> {
    let size = curve.size();
    if x.len() != size || y.len() != size || d.is_some_and(|d| d.len() != size) {
        return Err(data("A number does not have the length of this curve"));
    }
    let given = [&[4], x, y].concat();
    let Some(d) = d else { return from_raw(curve, &given) };
    let key = agreement::PrivateKey::from_private_key(agreement(curve), d).map_err(|_| INVALID)?;
    match private(&key)? {
        Material::Private { point, .. } if point != given => Err(OTHER_KEY),
        made => Ok(made),
    }
}

const OTHER_KEY: crate::Fault = data("The private key belongs to another public one");

pub fn to_spki(curve: Curve, point: &[u8]) -> Result<Vec<u8>> {
    let curve = id_of(curve);
    let algorithm = AlgorithmIdentifierRef { oid: EC, parameters: Some((&curve).into()) };
    let subject_public_key = BitStringRef::from_bytes(point).map_err(|_| NOT_WRITTEN)?;
    SubjectPublicKeyInfoRef { algorithm, subject_public_key }.to_der().map_err(|_| NOT_WRITTEN)
}

pub fn to_pkcs8(curve: Curve, secret: &[u8]) -> Result<Vec<u8>> {
    let key = agreement::PrivateKey::from_private_key(agreement(curve), secret).map_err(|_| NOT_WRITTEN)?;
    let der: Pkcs8V1Der = key.as_der().map_err(|_| NOT_WRITTEN)?;
    Ok(der.as_ref().to_vec())
}

pub fn sign(curve: Curve, hash: Hash, secret: &[u8], point: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let key = EcdsaKeyPair::from_private_key_and_public_key(signature(curve, hash)?, secret, point);
    let made = key.map_err(|_| WRONG_KEY)?.sign_digest(&digest(hash, data)?);
    Ok(made.map_err(|_| operation("The key could not sign this"))?.as_ref().to_vec())
}

pub fn verify(curve: Curve, hash: Hash, point: &[u8], signed: &[u8], data: &[u8]) -> Result<bool> {
    let algorithm = signature(curve, hash)?.verification_algorithm();
    Ok(algorithm.verify_digest_sig(point, &digest(hash, data)?, signed).is_ok())
}

/// <https://www.rfc-editor.org/rfc/rfc8410>
pub const ED25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.112");
pub const X25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.110");

/// The private key of these is any 32 bytes.
pub fn from_seed(id: ObjectIdentifier, seed: &[u8]) -> Result<Material> {
    let seed: Zeroizing<[u8; 32]> = Zeroizing::new(seed.try_into().map_err(|_| INVALID)?);
    let point = if id == ED25519 {
        let key = Ed25519KeyPair::from_seed_unchecked(&seed[..]).map_err(|_| INVALID)?;
        key.public_key().as_ref().to_vec()
    } else {
        let key =
            agreement::PrivateKey::from_private_key(&agreement::X25519, &seed[..]).map_err(|_| INVALID)?;
        key.compute_public_key().map_err(|_| INVALID)?.as_ref().to_vec()
    };
    Ok(Material::Private { secret: Zeroizing::new(seed.to_vec()), point })
}

pub fn generate_25519(id: ObjectIdentifier) -> Result<Material> {
    from_seed(id, &Zeroizing::new(random(32)?))
}

pub fn from_raw_25519(bytes: &[u8]) -> Result<Material> {
    if bytes.len() != 32 {
        return Err(INVALID);
    }
    Ok(Material::Public(bytes.to_vec()))
}

pub fn from_spki_25519(id: ObjectIdentifier, bytes: &[u8]) -> Result<Material> {
    let info = SubjectPublicKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    if info.algorithm.oid != id || info.algorithm.parameters.is_some() {
        return Err(INVALID);
    }
    from_raw_25519(info.subject_public_key.as_bytes().ok_or(INVALID)?)
}

pub fn from_pkcs8_25519(id: ObjectIdentifier, bytes: &[u8]) -> Result<Material> {
    let info = PrivateKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    if info.algorithm.oid != id || info.algorithm.parameters.is_some() {
        return Err(INVALID);
    }
    let seed = <&OctetStringRef>::from_der(info.private_key.as_bytes()).map_err(|_| INVALID)?;
    from_seed(id, seed.as_bytes())
}

pub fn from_numbers_25519(id: ObjectIdentifier, x: &[u8], d: Option<&[u8]>) -> Result<Material> {
    let public = from_raw_25519(x)?;
    let Some(d) = d else { return Ok(public) };
    let made = from_seed(id, d)?;
    match &made {
        Material::Private { point, .. } if point == x => Ok(made),
        _ => Err(OTHER_KEY),
    }
}

pub fn to_spki_25519(id: ObjectIdentifier, point: &[u8]) -> Result<Vec<u8>> {
    let subject_public_key = BitStringRef::from_bytes(point).map_err(|_| NOT_WRITTEN)?;
    let algorithm = AlgorithmIdentifierRef { oid: id, parameters: None };
    SubjectPublicKeyInfoRef { algorithm, subject_public_key }.to_der().map_err(|_| NOT_WRITTEN)
}

pub fn to_pkcs8_25519(id: ObjectIdentifier, secret: &[u8]) -> Result<Vec<u8>> {
    let inner = OctetStringRef::new(secret).and_then(|secret| secret.to_der()).map(Zeroizing::new);
    let inner = inner.map_err(|_| NOT_WRITTEN)?;
    let algorithm = AlgorithmIdentifierRef { oid: id, parameters: None };
    let key = OctetStringRef::new(&inner).map_err(|_| NOT_WRITTEN)?;
    PrivateKeyInfoRef::new(algorithm, key).to_der().map_err(|_| NOT_WRITTEN)
}

pub fn sign_ed25519(secret: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let key = Ed25519KeyPair::from_seed_unchecked(secret).map_err(|_| WRONG_KEY)?;
    let made = key.try_sign(data).map_err(|_| operation("The key could not sign this"))?;
    Ok(made.as_ref().to_vec())
}

/// All ways to write a point of small order, without the bit for its sign. Its
/// owner could make signatures that are valid for any text.
const SMALL: [[u8; 32]; 7] = [
    near_zero(0),
    near_zero(1),
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98, 0xf0, 0xd5,
        0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53, 0xfc, 0x05,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67, 0x0f, 0x2a,
        0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac, 0x03, 0x7a,
    ],
    near_prime(0xec),
    near_prime(0xed),
    near_prime(0xee),
];

const fn near_zero(first: u8) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[0] = first;
    bytes
}

/// The prime of the field is `2^255 - 19`, which ends with 0xed.
const fn near_prime(first: u8) -> [u8; 32] {
    let mut bytes = [0xff; 32];
    bytes[0] = first;
    bytes[31] = 0x7f;
    bytes
}

/// Everybody knows the point, so this may take longer for some.
fn is_small(point: &[u8]) -> bool {
    let is_same = |known: &[u8; 32]| point[..31] == known[..31] && point[31] & 0x7f == known[31];
    point.len() == 32 && SMALL.iter().any(is_same)
}

/// Points of small order are refused:
/// <https://wicg.github.io/webcrypto-secure-curves/#ed25519-operations-verify>
pub fn verify_ed25519(point: &[u8], signature: &[u8], data: &[u8]) -> bool {
    let Some((commitment, _)) = signature.split_first_chunk::<32>() else { return false };
    !is_small(point)
        && !is_small(commitment)
        && UnparsedPublicKey::new(&signature::ED25519, point).verify(data, signature).is_ok()
}

/// The secret that two pairs of keys share, from the private key of one and the
/// public key of the other.
pub fn agree(private: &Key, public: &Key) -> Result<Vec<u8>> {
    if public.kind != KeyKind::Public {
        return Err(no_access("The other key must be a public one"));
    }
    if private.algorithm != public.algorithm {
        return Err(no_access("The keys are of different kinds"));
    }
    let (Material::Private { secret, .. }, Material::Public(point)) = (&private.material, &public.material)
    else {
        return Err(WRONG_KEY);
    };
    let algorithm = match private.algorithm {
        Algorithm::Ec { curve, .. } => agreement(curve),
        Algorithm::X25519 => &agreement::X25519,
        _ => return Err(WRONG_KEY),
    };
    let secret = agreement::PrivateKey::from_private_key(algorithm, secret).map_err(|_| WRONG_KEY)?;
    let public = agreement::UnparsedPublicKey::new(algorithm, point);
    // With a point of small order, everyone would have the same secret.
    let failed = operation("The other key gives no secret");
    agreement::agree(&secret, public, failed, |shared| Ok(shared.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::VerifyingKey;

    #[test]
    fn points_of_small_order_are_known() {
        for mut point in SMALL {
            for sign in [0, 0x80] {
                point[31] = point[31] & 0x7f | sign;
                assert!(is_small(&point));
                // Some have no point with this sign.
                assert!(VerifyingKey::from_bytes(&point).is_ok_and(|key| key.is_weak()) || sign != 0);
            }
        }
        for seed in 0..50 {
            let Ok(Material::Private { point, .. }) = from_seed(ED25519, &[seed; 32]) else { panic!() };
            assert!(!is_small(&point));
        }
    }
}
