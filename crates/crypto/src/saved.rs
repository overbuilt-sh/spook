//! Keys as bytes that can be stored, such as in IndexedDB.

use crate::key::Material;
use crate::{Algorithm, Curve, Hash, Key, KeyData, KeyFormat, KeyKind, Name, Params, Request, Usages};
use crate::{export, import};

const FORMAT: u8 = 1;

impl Key {
    /// The bytes have the secret in the clear, also of keys that scripts may not
    /// extract, as they do in other browsers.
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        let place = |found: Option<usize>| found.and_then(|at| u8::try_from(at).ok());
        let name = self.algorithm.name();
        let (hash, detail) = match &self.algorithm {
            Algorithm::Rsa { hash, .. } => (Some(*hash), 0),
            Algorithm::Hmac { hash, bits } => (Some(*hash), *bits),
            Algorithm::Kmac { bits, .. } => (None, *bits),
            Algorithm::Ec { curve, .. } => (None, Curve::ALL.iter().position(|known| known == curve)? as u32),
            _ => (None, 0),
        };
        let mut bytes = vec![
            FORMAT,
            place(Name::ALL.iter().position(|known| *known == name))?,
            place(Hash::ALL.iter().position(|known| Some(*known) == hash)).unwrap_or(0),
            self.kind as u8,
            u8::from(self.is_extractable),
        ];
        bytes.extend(self.usages.0.to_le_bytes());
        bytes.extend(detail.to_le_bytes());
        match &self.material {
            Material::Secret(secret) => bytes.extend(secret.iter()),
            Material::Public(point) if name.is_modern() => bytes.extend(point),
            Material::Private { secret, .. } if name.is_modern() => bytes.extend(secret.iter()),
            _ => {
                let format = if self.kind == KeyKind::Public { KeyFormat::Spki } else { KeyFormat::Pkcs8 };
                match export(format, &Self { is_extractable: true, ..self.clone() }).ok()? {
                    KeyData::Bytes(content) => bytes.extend(content),
                    KeyData::Jwk(_) => return None,
                }
            }
        }
        Some(bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let ([FORMAT, name, hash, kind, is_extractable, low, high], rest) = bytes.split_first_chunk()? else {
            return None;
        };
        let (detail, content) = rest.split_first_chunk()?;
        let detail = u32::from_le_bytes(*detail);
        let name = *Name::ALL.get(usize::from(*name))?;
        let hash = *Hash::ALL.get(usize::from(*hash))?;
        let params = match name {
            Name::Hmac => Params::Hmac { hash, length: Some(detail) },
            Name::Kmac128 | Name::Kmac256 => Params::KmacKey(Some(detail)),
            Name::RsaPkcs1 | Name::RsaPss | Name::RsaOaep => Params::Hash(hash),
            Name::Ecdsa | Name::Ecdh => Params::Curve(Curve::ALL.get(detail as usize)?.name().to_owned()),
            _ => Params::Plain,
        };
        let format = match *kind {
            0 if name.is_modern() => KeyFormat::RawPublic,
            1 if name.is_modern() => KeyFormat::RawSeed,
            0 => KeyFormat::Spki,
            1 => KeyFormat::Pkcs8,
            _ => KeyFormat::RawSecret,
        };
        let content = KeyData::Bytes(content.to_vec());
        import(
            format,
            &content,
            &Request { name, params },
            *is_extractable != 0,
            Usages(u16::from_le_bytes([*low, *high])),
        )
        .ok()
    }
}
