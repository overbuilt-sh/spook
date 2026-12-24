//! ML-DSA and ML-KEM, and the latter together with a curve.
//! <https://wicg.github.io/webcrypto-modern-algos/#ml-kem>

use crate::hashes::{Digest, DigestName, shake256};
use crate::key::Material;
use crate::{Name, Result, WRONG_KEY, WRONG_PARAMS, data, operation, random};
use aws_lc_rs::agreement::{self, PrivateKey, UnparsedPublicKey, X25519};
use aws_lc_rs::encoding::AsRawBytes;
use aws_lc_rs::kem;
use aws_lc_rs::signature::{
    KeyPair, ML_DSA_44, ML_DSA_44_SIGNING, ML_DSA_65, ML_DSA_65_SIGNING, ML_DSA_87, ML_DSA_87_SIGNING,
    ParsedPublicKey, PqdsaKeyPair, PqdsaSigningAlgorithm, PqdsaVerificationAlgorithm, PqdsaVerifier,
};
#[expect(deprecated)]
use ml_kem::ExpandedKeyEncoding;
use ml_kem::{DecapsulationKey, MlKem512, MlKem768, MlKem1024};
use pkcs8::der::asn1::{BitStringRef, OctetStringRef};
use pkcs8::der::{Decode, Encode, Reader, SliceReader, Tag};
use pkcs8::spki::AlgorithmIdentifierRef;
use pkcs8::{ObjectIdentifier, PrivateKeyInfoRef, SubjectPublicKeyInfoRef};
use zeroize::Zeroizing;

const INVALID: crate::Fault = data("This is no key for this algorithm");
const NOT_WRITTEN: crate::Fault = operation("The key could not be written");
const NO_CIPHERTEXT: crate::Fault = operation("This was not encapsulated for this kind of key");

/// `[0] IMPLICIT`
const SEED_TAG: u8 = 0x80;

/// The longest context of a signature.
pub const MAX_CONTEXT: usize = 255;

type Signing = (&'static PqdsaSigningAlgorithm, &'static PqdsaVerificationAlgorithm);

fn signing(name: Name) -> Result<Signing> {
    match name {
        Name::MlDsa44 => Ok((&ML_DSA_44_SIGNING, &ML_DSA_44)),
        Name::MlDsa65 => Ok((&ML_DSA_65_SIGNING, &ML_DSA_65)),
        Name::MlDsa87 => Ok((&ML_DSA_87_SIGNING, &ML_DSA_87)),
        _ => Err(WRONG_PARAMS),
    }
}

/// How ML-KEM is put together with a curve:
/// <https://www.ietf.org/archive/id/draft-irtf-cfrg-concrete-hybrid-kems-04.html>
struct Hybrid {
    lattice: Name,
    curve: &'static agreement::Algorithm,
    /// The length of numbers and of points of the curve.
    sizes: (usize, usize),
    /// How many bytes of the seed are for the curve.
    seed: usize,
    label: &'static [u8],
}

fn hybrid(name: Name) -> Option<Hybrid> {
    let (lattice, curve, sizes, seed, label): (_, _, _, _, &[u8]) = match name {
        Name::MlKem768P256 => (Name::MlKem768, &agreement::ECDH_P256, (32, 65), 128, b"MLKEM768-P256"),
        Name::MlKem768X25519 => (Name::MlKem768, &X25519, (32, 32), 32, br"\.//^\"),
        Name::MlKem1024P384 => (Name::MlKem1024, &agreement::ECDH_P384, (48, 97), 48, b"MLKEM1024-P384"),
        _ => return None,
    };
    Some(Hybrid { lattice, curve, sizes, seed, label })
}

fn encapsulating(name: Name) -> Result<&'static kem::Algorithm> {
    match name {
        Name::MlKem512 => Ok(&kem::ML_KEM_512),
        Name::MlKem768 => Ok(&kem::ML_KEM_768),
        Name::MlKem1024 => Ok(&kem::ML_KEM_1024),
        _ => Err(WRONG_PARAMS),
    }
}

/// The lengths of public keys and of what is encapsulated for them.
fn sizes(name: Name) -> Result<(usize, usize)> {
    Ok(match name {
        Name::MlDsa44 => (1312, 0),
        Name::MlDsa65 => (1952, 0),
        Name::MlDsa87 => (2592, 0),
        Name::MlKem512 => (800, 768),
        Name::MlKem768 => (1184, 1088),
        Name::MlKem1024 => (1568, 1568),
        _ => {
            let hybrid = hybrid(name).ok_or(WRONG_PARAMS)?;
            let ((public, sent), (_, point)) = (sizes(hybrid.lattice)?, hybrid.sizes);
            (public + point, sent + point)
        }
    })
}

/// The length of the bytes that private keys are made of.
fn seed_size(name: Name) -> usize {
    if name.is_encapsulating() && !name.is_hybrid() { 64 } else { 32 }
}

/// Both keys of ML-KEM as bytes. AWS-LC can make them from a seed, but does not
/// offer that in Rust.
fn expand(name: Name, seed: &[u8]) -> Result<(Zeroizing<Vec<u8>>, Vec<u8>)> {
    let seed = seed.try_into().map_err(|_| INVALID)?;
    // Nothing else reads the long format, which only goes to the other library.
    #[expect(deprecated)]
    let long = match name {
        Name::MlKem512 => DecapsulationKey::<MlKem512>::from_seed(seed).to_expanded_bytes().to_vec(),
        Name::MlKem768 => DecapsulationKey::<MlKem768>::from_seed(seed).to_expanded_bytes().to_vec(),
        Name::MlKem1024 => DecapsulationKey::<MlKem1024>::from_seed(seed).to_expanded_bytes().to_vec(),
        _ => return Err(WRONG_PARAMS),
    };
    // The public key is before its hash and the last half of the seed.
    let end = long.len() - 64;
    let public = long[end - sizes(name)?.0..end].to_vec();
    Ok((Zeroizing::new(long), public))
}

/// The private keys of both parts, and the public ones after each other.
struct Parts {
    lattice: Zeroizing<Vec<u8>>,
    curve: PrivateKey,
    public: Vec<u8>,
}

impl Hybrid {
    /// `expandDecapsKeyG`
    fn expand(&self, seed: &[u8]) -> Result<Parts> {
        let all = shake256(seed, 64 + self.seed);
        let (lattice, curve) = all.split_at(64);
        let (lattice, mut public) = expand(self.lattice, lattice)?;
        // The first number that is not zero and below the order of the curve.
        let mut numbers = curve.chunks_exact(self.sizes.0);
        let key = numbers.find_map(|number| PrivateKey::from_private_key(self.curve, number).ok());
        let curve = key.ok_or(operation("This seed gives no key"))?;
        public.extend(curve.compute_public_key().map_err(|_| INVALID)?.as_ref());
        Ok(Parts { lattice, curve, public })
    }

    /// `C2PRICombiner`, with the shared secret of the curve still to be made.
    fn combine(
        &self,
        secret: &[u8],
        own: &PrivateKey,
        other: &[u8],
        sent: &[u8],
        public: &[u8],
    ) -> Result<Vec<u8>> {
        let failed = operation("The point gives no secret");
        agreement::agree(own, UnparsedPublicKey::new(self.curve, other), failed, |shared| {
            let all = Zeroizing::new([secret, shared, sent, public, self.label].concat());
            Digest::plain(DigestName::Sha3_256).make(&all)
        })
    }
}

/// The key pair that belongs to a seed.
pub fn from_seed(name: Name, seed: &[u8]) -> Result<Material> {
    if seed.len() != seed_size(name) {
        return Err(data("The seed does not have the length for this algorithm"));
    }
    let point = if let Some(hybrid) = hybrid(name) {
        hybrid.expand(seed)?.public
    } else if name.is_encapsulating() {
        expand(name, seed)?.1
    } else {
        let key = PqdsaKeyPair::from_seed(signing(name)?.0, seed).map_err(|_| INVALID)?;
        key.public_key().as_ref().to_vec()
    };
    Ok(Material::Private { secret: Zeroizing::new(seed.to_vec()), point })
}

pub fn generate(name: Name) -> Result<Material> {
    from_seed(name, &Zeroizing::new(random(seed_size(name))?))
}

pub fn from_raw(name: Name, bytes: &[u8]) -> Result<Material> {
    if bytes.len() != sizes(name)?.0 {
        return Err(INVALID);
    }
    Ok(Material::Public(bytes.to_vec()))
}

/// `None` if there is no format with an identifier for these keys.
fn id(name: Name) -> Option<ObjectIdentifier> {
    Some(ObjectIdentifier::new_unwrap(match name {
        Name::MlDsa44 => "2.16.840.1.101.3.4.3.17",
        Name::MlDsa65 => "2.16.840.1.101.3.4.3.18",
        Name::MlDsa87 => "2.16.840.1.101.3.4.3.19",
        Name::MlKem512 => "2.16.840.1.101.3.4.4.1",
        Name::MlKem768 => "2.16.840.1.101.3.4.4.2",
        Name::MlKem1024 => "2.16.840.1.101.3.4.4.3",
        _ => return None,
    }))
}

fn check_algorithm(name: Name, algorithm: &AlgorithmIdentifierRef) -> Result<()> {
    if id(name) != Some(algorithm.oid) || algorithm.parameters.is_some() {
        return Err(INVALID);
    }
    Ok(())
}

pub fn from_spki(name: Name, bytes: &[u8]) -> Result<Material> {
    let info = SubjectPublicKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    check_algorithm(name, &info.algorithm)?;
    from_raw(name, info.subject_public_key.as_bytes().ok_or(INVALID)?)
}

/// The long form of a private key.
fn expanded(name: Name, seed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if name.is_encapsulating() {
        return Ok(expand(name, seed)?.0);
    }
    let key = PqdsaKeyPair::from_seed(signing(name)?.0, seed).map_err(|_| INVALID)?;
    let bytes = key.private_key().as_raw_bytes().map_err(|_| INVALID)?;
    Ok(Zeroizing::new(bytes.as_ref().to_vec()))
}

/// The key is a seed, the long form that is made of it, or both:
/// <https://www.rfc-editor.org/rfc/rfc9881#section-6>
pub fn from_pkcs8(name: Name, bytes: &[u8]) -> Result<Material> {
    let info = PrivateKeyInfoRef::from_der(bytes).map_err(|_| INVALID)?;
    check_algorithm(name, &info.algorithm)?;
    let inner = info.private_key.as_bytes();
    let mut reader = SliceReader::new(inner).map_err(|_| INVALID)?;
    let first = Tag::peek(&reader).map_err(|_| INVALID)?;
    match first {
        Tag::OctetString => {
            let long = <&OctetStringRef>::from_der(inner).map_err(|_| INVALID)?;
            let length = expanded(name, &vec![0; seed_size(name)])?.len();
            if long.as_bytes().len() != length {
                return Err(INVALID);
            }
            Err(crate::not_supported("Private keys need their seed"))
        }
        Tag::Sequence => {
            type Both<'a> = (&'a OctetStringRef, &'a OctetStringRef);
            let read = reader
                .sequence(|inside| -> pkcs8::der::Result<Both> { Ok((inside.decode()?, inside.decode()?)) });
            let (seed, long) = read.map_err(|_| INVALID)?;
            reader.finish().map_err(|_| INVALID)?;
            let made = from_seed(name, seed.as_bytes())?;
            if !crate::hashes::is_same(&expanded(name, seed.as_bytes())?, long.as_bytes()) {
                return Err(data("The seed belongs to another key"));
            }
            Ok(made)
        }
        // Its tag stands for that of the bytes, which have no other.
        _ => match inner {
            [SEED_TAG, length, seed @ ..] if seed.len() == usize::from(*length) => from_seed(name, seed),
            _ => Err(INVALID),
        },
    }
}

pub fn to_spki(name: Name, point: &[u8]) -> Result<Vec<u8>> {
    let algorithm = AlgorithmIdentifierRef { oid: id(name).ok_or(NOT_WRITTEN)?, parameters: None };
    let subject_public_key = BitStringRef::from_bytes(point).map_err(|_| NOT_WRITTEN)?;
    SubjectPublicKeyInfoRef { algorithm, subject_public_key }.to_der().map_err(|_| NOT_WRITTEN)
}

pub fn to_pkcs8(name: Name, seed: &[u8]) -> Result<Vec<u8>> {
    // The first alternative, which has a tag of its own. Seeds have at most 64 bytes.
    let inner = Zeroizing::new([&[SEED_TAG, seed.len() as u8], seed].concat());
    let algorithm = AlgorithmIdentifierRef { oid: id(name).ok_or(NOT_WRITTEN)?, parameters: None };
    let key = OctetStringRef::new(&inner).map_err(|_| NOT_WRITTEN)?;
    PrivateKeyInfoRef::new(algorithm, key).to_der().map_err(|_| NOT_WRITTEN)
}

pub fn sign(name: Name, seed: &[u8], context: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let algorithm = signing(name)?.0;
    let key = PqdsaKeyPair::from_seed(algorithm, seed).map_err(|_| WRONG_KEY)?;
    let mut out = vec![0; algorithm.signature_len()];
    let failed = operation("The key could not sign this");
    let length = key.sign_with_context(data, context, &mut out).map_err(|_| failed)?;
    out.truncate(length);
    Ok(out)
}

pub fn verify(name: Name, point: &[u8], context: &[u8], signature: &[u8], data: &[u8]) -> Result<bool> {
    let key = ParsedPublicKey::new(signing(name)?.1, point).map_err(|_| WRONG_KEY)?;
    let verifier = PqdsaVerifier::new(&key).map_err(|_| WRONG_KEY)?;
    Ok(verifier.verify_with_context(data, context, signature).is_ok())
}

/// A secret of 32 bytes, and what the owner of the key needs to get it.
pub fn encapsulate(name: Name, point: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let failed = operation("Nothing can be encapsulated for this key");
    if let Some(hybrid) = hybrid(name) {
        let (lattice, curve) = point.split_at_checked(sizes(hybrid.lattice)?.0).ok_or(failed)?;
        let (secret, mut sent) = encapsulate(hybrid.lattice, lattice)?;
        let own = PrivateKey::generate(hybrid.curve).map_err(|_| crate::NO_RANDOM)?;
        let own_point = own.compute_public_key().map_err(|_| failed)?;
        let made = hybrid.combine(&secret, &own, curve, own_point.as_ref(), curve)?;
        sent.extend(own_point.as_ref());
        return Ok((made, sent));
    }
    let key = kem::EncapsulationKey::new(encapsulating(name)?, point).map_err(|_| failed)?;
    let (sent, secret) = key.encapsulate().map_err(|_| failed)?;
    Ok((secret.as_ref().to_vec(), sent.as_ref().to_vec()))
}

pub fn decapsulate(name: Name, seed: &[u8], sent: &[u8]) -> Result<Vec<u8>> {
    if sent.len() != sizes(name)?.1 {
        return Err(NO_CIPHERTEXT);
    }
    if let Some(hybrid) = hybrid(name) {
        let parts = hybrid.expand(seed)?;
        let (public, length) = sizes(hybrid.lattice)?;
        let (first, point) = sent.split_at(length);
        let secret = Zeroizing::new(decapsulate_with(hybrid.lattice, &parts.lattice, first)?);
        return hybrid.combine(&secret, &parts.curve, point, point, &parts.public[public..]);
    }
    decapsulate_with(name, &expand(name, seed)?.0, sent)
}

fn decapsulate_with(name: Name, key: &[u8], sent: &[u8]) -> Result<Vec<u8>> {
    let key = kem::DecapsulationKey::new(encapsulating(name)?, key).map_err(|_| WRONG_KEY)?;
    let secret = key.decapsulate(sent.into()).map_err(|_| NO_CIPHERTEXT)?;
    Ok(secret.as_ref().to_vec())
}
