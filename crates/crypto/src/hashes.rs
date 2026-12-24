//! Hashes with parameters, and those that make as many bits as one asks for.
//! <https://wicg.github.io/webcrypto-modern-algos/#sha3>

use crate::{Hash, Result, operation};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest;
use cshake::CShake;
use k12::CustomRefKt;
use k12::digest::{ExtendableOutput, Update, XofReader};
use keccak::{Keccak, State1600};
use sponge_cursor::SpongeCursor;

/// How many bytes each step takes in, for 128 and for 256 bits of security.
const LARGE: usize = 168;
const SMALL: usize = 136;

/// The names that `digest` knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestName {
    Sha(Hash),
    Sha3_256,
    Sha3_384,
    Sha3_512,
    CShake128,
    CShake256,
    TurboShake128,
    TurboShake256,
    Kt128,
    Kt256,
}

/// What to make of some bytes.
#[derive(Clone, Debug)]
pub struct Digest {
    pub name: DigestName,
    /// How many bits to make, if one may choose.
    pub length: u32,
    pub function: Vec<u8>,
    pub customization: Vec<u8>,
    pub separation: Option<u8>,
}

impl DigestName {
    const MODERN: [(&'static str, Self); 9] = [
        ("SHA3-256", Self::Sha3_256),
        ("SHA3-384", Self::Sha3_384),
        ("SHA3-512", Self::Sha3_512),
        ("cSHAKE128", Self::CShake128),
        ("cSHAKE256", Self::CShake256),
        ("TurboSHAKE128", Self::TurboShake128),
        ("TurboSHAKE256", Self::TurboShake256),
        ("KT128", Self::Kt128),
        ("KT256", Self::Kt256),
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        let modern = || Self::MODERN.iter().find(|(known, _)| known.eq_ignore_ascii_case(name));
        Hash::from_name(name).map(Self::Sha).or_else(|| Some(modern()?.1))
    }

    /// The members of the dictionary, besides the name.
    pub fn members(self) -> &'static [&'static str] {
        match self {
            Self::Sha(_) | Self::Sha3_256 | Self::Sha3_384 | Self::Sha3_512 => &[],
            Self::CShake128 | Self::CShake256 => &["customization", "functionName", "outputLength"],
            Self::TurboShake128 | Self::TurboShake256 => &["domainSeparation", "outputLength"],
            Self::Kt128 | Self::Kt256 => &["customization", "outputLength"],
        }
    }
}

impl Digest {
    pub fn plain(name: DigestName) -> Self {
        Self { name, length: 0, function: Vec::new(), customization: Vec::new(), separation: None }
    }

    /// Whether it can be made at all.
    pub fn check(&self) -> Result<()> {
        use DigestName as Name;
        if matches!(self.name, Name::TurboShake128 | Name::TurboShake256 | Name::Kt128 | Name::Kt256)
            && (self.length == 0 || !self.length.is_multiple_of(8))
        {
            return Err(operation("The length must be a multiple of 8 bits, and not zero"));
        }
        if self.separation.is_some_and(|byte| !(0x01..=0x7f).contains(&byte)) {
            return Err(operation("The domain separation must be from 0x01 to 0x7F"));
        }
        Ok(())
    }

    pub fn make(&self, data: &[u8]) -> Result<Vec<u8>> {
        self.check()?;
        let fixed = |algorithm| Ok(digest::digest(algorithm, data).as_ref().to_vec());
        let separation = self.separation.unwrap_or(0x1f);
        Ok(match self.name {
            DigestName::Sha(hash) => crate::digest(hash, data),
            DigestName::Sha3_256 => return fixed(&digest::SHA3_256),
            DigestName::Sha3_384 => return fixed(&digest::SHA3_384),
            DigestName::Sha3_512 => return fixed(&digest::SHA3_512),
            DigestName::CShake128 => {
                cshake::<LARGE>(&self.function, &self.customization, &[data], self.length)
            }
            DigestName::CShake256 => {
                cshake::<SMALL>(&self.function, &self.customization, &[data], self.length)
            }
            DigestName::TurboShake128 => turbo_shake::<LARGE>(separation, data, self.bytes()),
            DigestName::TurboShake256 => turbo_shake::<SMALL>(separation, data, self.bytes()),
            DigestName::Kt128 => kangaroo::<LARGE>(&self.customization, data, self.bytes()),
            DigestName::Kt256 => kangaroo::<SMALL>(&self.customization, data, self.bytes()),
        })
    }

    fn bytes(&self) -> usize {
        self.length as usize / 8
    }
}

/// Leaves only the first bits of the last byte, which are its lowest ones:
/// <https://wicg.github.io/webcrypto-modern-algos/#keccak-bit-strings>
pub fn keep_bits(bytes: &mut [u8], bits: u32) {
    if let Some(last) = bytes.last_mut().filter(|_| !bits.is_multiple_of(8)) {
        *last &= (1 << (bits % 8)) - 1;
    }
}

/// <https://nvlpubs.nist.gov/nistpubs/SpecialPublications/NIST.SP.800-185.pdf>
fn cshake<const RATE: usize>(function: &[u8], customization: &[u8], parts: &[&[u8]], bits: u32) -> Vec<u8> {
    let mut hasher = CShake::<RATE>::new_with_function_name(function, customization);
    parts.iter().for_each(|part| hasher.update(part));
    let mut out = vec![0; bits.div_ceil(8) as usize];
    hasher.finalize_xof().read(&mut out);
    keep_bits(&mut out, bits);
    out
}

/// SHAKE256, which is what cSHAKE256 without names is.
pub fn shake256(data: &[u8], length: usize) -> zeroize::Zeroizing<Vec<u8>> {
    let mut hasher = CShake::<SMALL>::default();
    hasher.update(data);
    let mut out = zeroize::Zeroizing::new(vec![0; length]);
    hasher.finalize_xof().read(&mut out);
    out
}

fn kangaroo<const RATE: usize>(customization: &[u8], data: &[u8], length: usize) -> Vec<u8>
where
    for<'a> CustomRefKt<'a, RATE>: ExtendableOutput + Update,
{
    let mut hasher = <CustomRefKt<'_, RATE>>::new_customized(customization);
    hasher.update(data);
    let mut out = vec![0; length];
    hasher.finalize_xof().read(&mut out);
    out
}

/// The crate for this must know the separation when it is compiled, and there are
/// 127 of them. This does the same with the same parts:
/// <https://www.rfc-editor.org/rfc/rfc9861#section-2.2>
fn turbo_shake<const RATE: usize>(separation: u8, data: &[u8], length: usize) -> Vec<u8> {
    let mut out = vec![0; length];
    Keccak::new().with_p1600::<12>(|step| {
        let (mut state, mut place) = (State1600::default(), SpongeCursor::<RATE>::default());
        place.absorb_u64_le(&mut state, step, data);
        let at = place.pos();
        state[at / 8] ^= u64::from(separation) << (8 * (at % 8));
        state[RATE / 8 - 1] ^= 1 << 63;
        SpongeCursor::<RATE>::default().squeeze_read_u64_le(&mut state, step, &mut out);
    });
    out
}

/// A number and its length in bytes, which comes first or last.
fn encode(number: u64, is_length_first: bool) -> Vec<u8> {
    let all = number.to_be_bytes();
    let bytes = &all[(number.leading_zeros() as usize / 8).min(7)..];
    let length = [bytes.len() as u8];
    if is_length_first { [&length, bytes].concat() } else { [bytes, &length].concat() }
}

/// KMAC, which is cSHAKE of the key, the text and the length of the code. `bits`
/// is the length of the key.
pub fn kmac(is_long: bool, key: &[u8], bits: u32, customization: &[u8], length: u32, data: &[u8]) -> Vec<u8> {
    let rate = if is_long { SMALL } else { LARGE };
    let mut start = encode(rate as u64, true);
    start.extend(encode(u64::from(bits), true));
    start.extend(key);
    start.resize(start.len().next_multiple_of(rate), 0);
    let start = zeroize::Zeroizing::new(start);
    let parts = [&start[..], data, &encode(u64::from(length), false)];
    if is_long {
        cshake::<SMALL>(b"KMAC", customization, &parts, length)
    } else {
        cshake::<LARGE>(b"KMAC", customization, &parts, length)
    }
}

pub fn is_same(one: &[u8], other: &[u8]) -> bool {
    verify_slices_are_equal(one, other).is_ok()
}
