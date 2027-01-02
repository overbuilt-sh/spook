//! Values as bytes, for databases.

use super::{Object, Part, Stored, Text};
use crate::cssom::geometry;
use crate::dom::exception::{DomException, Limits};
use crate::fetch::blob::Blob;
use crate::files::Locator;
use crate::html::canvas::pixels::Pixels;
use crate::html::canvas::{Bitmap, SPACES};
use spook_crypto::Key;
use spook_css::color_space::Space;
use spook_graphics::surface::Picture;

/// Goes up when the bytes become different.
const FORMAT: u8 = 1;

/// The constructors of views, by their number here.
const VIEWS: [&str; 13] = [
    "DataView",
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
];

struct Writer(Vec<u8>);

impl Writer {
    /// Short for small numbers.
    fn count(&mut self, mut count: usize) {
        while count >= 0x80 {
            self.0.push(count as u8 | 0x80);
            count >>= 7;
        }
        self.0.push(count as u8);
    }

    fn number(&mut self, number: f64) {
        self.0.extend(number.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.0.extend(bytes);
    }

    fn text(&mut self, text: &Text) {
        match text {
            Text::Latin1(bytes) => {
                self.count(bytes.len() * 2);
                self.0.extend(bytes);
            }
            Text::Utf16(units) => {
                self.count(units.len() * 2 + 1);
                units.iter().for_each(|unit| self.0.extend(unit.to_le_bytes()));
            }
        }
    }

    fn optional<T>(&mut self, value: Option<T>, write: impl FnOnce(&mut Self, T)) {
        self.0.push(value.is_some().into());
        if let Some(value) = value {
            write(self, value);
        }
    }

    fn part(&mut self, part: &Part) {
        match part {
            Part::Undefined => self.0.push(0),
            Part::Null => self.0.push(1),
            Part::Bool(false) => self.0.push(2),
            Part::Bool(true) => self.0.push(3),
            Part::Number(number) => {
                let whole = *number as u32;
                if f64::from(whole).to_bits() == number.to_bits() {
                    self.0.push(4);
                    self.count(whole as usize);
                } else {
                    self.0.push(5);
                    self.number(*number);
                }
            }
            Part::String(text) => {
                self.0.push(6);
                self.text(text);
            }
            Part::BigInt(digits) => {
                self.0.push(7);
                self.bytes(digits.as_bytes());
            }
            Part::Object(at) => {
                self.0.push(8);
                self.count(*at);
            }
        }
    }

    fn properties(&mut self, properties: &[(Text, Part)]) {
        self.count(properties.len());
        for (name, part) in properties {
            self.text(name);
            self.part(part);
        }
    }

    /// Says which color space the picture after this has, if it is not the usual one.
    fn space(&mut self, space: Space) {
        if space != Space::Srgb {
            let place = SPACES.iter().position(|known| *known == space);
            self.0.extend([17, place.unwrap_or(0) as u8]);
        }
    }

    fn blob(&mut self, blob: &Blob) {
        self.bytes(blob.bytes.memory().map_or(&[][..], |bytes| &bytes[..]));
        self.bytes(blob.kind.as_bytes());
        self.optional(blob.name.as_ref(), |out, name| out.bytes(name.as_bytes()));
        self.number(blob.modified);
    }

    fn object(&mut self, object: &Object) {
        match object {
            Object::Plain(properties) => {
                self.0.push(0);
                self.properties(properties);
            }
            Object::Array(length, properties) => {
                self.0.push(1);
                self.count(*length as usize);
                self.properties(properties);
            }
            Object::Boxed(part) => {
                self.0.push(2);
                self.part(part);
            }
            Object::Date(time) => {
                self.0.push(3);
                self.number(*time);
            }
            Object::RegExp(source, flags) => {
                self.0.push(4);
                self.text(source);
                self.text(flags);
            }
            Object::Map(entries) => {
                self.0.push(5);
                self.count(entries.len());
                for (key, value) in entries {
                    self.part(key);
                    self.part(value);
                }
            }
            Object::Set(values) => {
                self.0.push(6);
                self.count(values.len());
                values.iter().for_each(|value| self.part(value));
            }
            Object::Error { name, message, cause } => {
                self.0.push(7);
                self.bytes(name.as_bytes());
                self.optional(message.as_ref(), Self::text);
                self.optional(cause.as_ref(), Self::part);
            }
            Object::Buffer(bytes, None) => {
                self.0.push(8);
                self.bytes(bytes);
            }
            Object::Buffer(bytes, Some(max_length)) => {
                self.0.push(18);
                self.count(*max_length);
                self.bytes(bytes);
            }
            Object::View { kind, buffer, offset, length } => {
                self.0.push(9);
                self.0.push(VIEWS.iter().position(|known| known == kind).unwrap_or(0) as u8);
                self.count(*buffer);
                self.count(*offset);
                self.optional(*length, Self::count);
            }
            Object::Exception(exception) => {
                self.0.push(10);
                self.bytes(exception.name.as_bytes());
                self.bytes(exception.message.as_bytes());
                self.optional(exception.limits.quota, Self::number);
                self.optional(exception.limits.requested, Self::number);
            }
            Object::Blob(blob) => {
                self.0.push(11);
                self.blob(blob);
            }
            Object::Files(files) => {
                self.0.push(19);
                self.count(files.len());
                files.iter().for_each(|file| self.blob(file));
            }
            Object::Image(pixels) => {
                self.space(pixels.space);
                self.0.push(12);
                self.count(pixels.width as usize);
                self.count(pixels.height as usize);
                self.bytes(&pixels.bytes);
            }
            Object::Bitmap(bitmap) => {
                self.space(bitmap.picture.space());
                self.0.push(13);
                bitmap.picture.size().iter().for_each(|size| self.count(*size as usize));
                self.bytes(bitmap.picture.bytes());
            }
            Object::Geometry(stored) => {
                let (interface, numbers, is_flat) = stored.parts();
                self.0.push(14);
                self.0.extend([interface, is_flat.into()]);
                self.count(numbers.len());
                numbers.iter().for_each(|number| self.number(*number));
            }
            Object::Key(key) => {
                self.0.push(15);
                self.bytes(&key.to_bytes().unwrap_or_default());
            }
            Object::File(file) => {
                self.0.extend([16, file.is_directory.into()]);
                self.bytes(file.key.as_bytes());
                self.count(file.path.len());
                file.path.iter().for_each(|name| self.bytes(name.as_bytes()));
            }
            // These cannot be stored.
            Object::Shared(..) | Object::Module(..) | Object::Lost | Object::Open => self.0.push(u8::MAX),
            // Only in messages.
            Object::Moved(index) => {
                self.0.push(20);
                self.count(*index);
            }
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        self.0.split_off_first().copied()
    }

    fn flag(&mut self) -> Option<bool> {
        self.byte().map(|byte| byte != 0)
    }

    fn count(&mut self) -> Option<usize> {
        let mut count = 0;
        for shift in (0..usize::BITS).step_by(7) {
            let byte = self.byte()?;
            count |= usize::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Some(count);
            }
        }
        None
    }

    fn number(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.0.split_off(..8)?.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let count = self.count()?;
        self.0.split_off(..count)
    }

    fn string(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }

    fn text(&mut self) -> Option<Text> {
        let count = self.count()?;
        Some(if count % 2 == 0 {
            Text::Latin1(self.0.split_off(..count / 2)?.into())
        } else {
            let units = self.0.split_off(..(count / 2).checked_mul(2)?)?.as_chunks::<2>().0;
            Text::Utf16(units.iter().map(|unit| u16::from_le_bytes(*unit)).collect())
        })
    }

    fn optional<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        if self.flag()? { read(self).map(Some) } else { Some(None) }
    }

    fn list<T>(&mut self, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        (0..self.count()?).map(|_| item(self)).collect()
    }

    fn part(&mut self) -> Option<Part> {
        Some(match self.byte()? {
            0 => Part::Undefined,
            1 => Part::Null,
            2 => Part::Bool(false),
            3 => Part::Bool(true),
            4 => Part::Number(self.count()? as f64),
            5 => Part::Number(self.number()?),
            6 => Part::String(self.text()?),
            7 => Part::BigInt(self.string()?),
            8 => Part::Object(self.count()?),
            _ => return None,
        })
    }

    fn properties(&mut self) -> Option<Vec<(Text, Part)>> {
        self.list(|from| Some((from.text()?, from.part()?)))
    }

    /// A picture, of which `kind` says what it is kept in.
    fn picture(&mut self, kind: u8, space: Space) -> Option<Object> {
        let [width, height] = [self.count()? as u32, self.count()? as u32];
        let bytes = self.bytes()?;
        match kind {
            12 => Some(Object::Image(Pixels { width, height, space, bytes: bytes.to_vec() })),
            13 => {
                let picture = Picture::from_bytes([width, height], bytes)?.meant_in(space);
                Some(Object::Bitmap(Bitmap { picture, is_clean: true }))
            }
            _ => None,
        }
    }

    fn blob(&mut self) -> Option<Blob> {
        Some(Blob {
            bytes: self.bytes()?.into(),
            kind: self.string()?,
            name: self.optional(Self::string)?,
            modified: self.number()?,
        })
    }

    fn object(&mut self) -> Option<Object> {
        Some(match self.byte()? {
            0 => Object::Plain(self.properties()?),
            1 => Object::Array(self.count()? as u32, self.properties()?),
            2 => Object::Boxed(self.part()?),
            3 => Object::Date(self.number()?),
            4 => Object::RegExp(self.text()?, self.text()?),
            5 => Object::Map(self.list(|from| Some((from.part()?, from.part()?)))?),
            6 => Object::Set(self.list(Self::part)?),
            7 => Object::Error {
                name: self.string()?,
                message: self.optional(Self::text)?,
                cause: self.optional(Self::part)?,
            },
            8 => Object::Buffer(self.bytes()?.to_vec(), None),
            9 => Object::View {
                kind: VIEWS.get(usize::from(self.byte()?))?,
                buffer: self.count()?,
                offset: self.count()?,
                length: self.optional(Self::count)?,
            },
            10 => Object::Exception(DomException {
                closing: Default::default(),
                constraint: String::new(),
                call: None,
                name: self.string()?,
                message: self.string()?,
                limits: Limits {
                    quota: self.optional(Self::number)?,
                    requested: self.optional(Self::number)?,
                },
            }),
            11 => Object::Blob(self.blob()?),
            kind @ (12 | 13) => self.picture(kind, Space::Srgb)?,
            14 => {
                let (interface, is_flat) = (self.byte()?, self.flag()?);
                let numbers = self.list(Self::number)?;
                Object::Geometry(geometry::Stored::from_parts(interface, &numbers, is_flat)?)
            }
            15 => Object::Key(Key::from_bytes(self.bytes()?)?.into()),
            16 => {
                let is_directory = self.flag()?;
                Object::File(Locator { is_directory, key: self.string()?, path: self.list(Self::string)? })
            }
            17 => {
                let space = *SPACES.get(usize::from(self.byte()?))?;
                let kind = self.byte()?;
                self.picture(kind, space)?
            }
            18 => {
                let (max_length, bytes) = (self.count()?, self.bytes()?);
                Object::Buffer(bytes.to_vec(), Some(max_length).filter(|most| *most >= bytes.len()))
            }
            19 => Object::Files(self.list(Self::blob)?),
            20 => Object::Moved(self.count()?),
            _ => return None,
        })
    }
}

impl Object {
    /// The parts inside, all of which may be objects.
    fn parts(&self) -> Vec<&Part> {
        match self {
            Self::Plain(properties) | Self::Array(_, properties) => {
                properties.iter().map(|(_, part)| part).collect()
            }
            Self::Map(entries) => entries.iter().flat_map(|(key, value)| [key, value]).collect(),
            Self::Set(parts) => parts.iter().collect(),
            Self::Boxed(part) | Self::Error { cause: Some(part), .. } => vec![part],
            _ => Vec::new(),
        }
    }
}

impl Stored {
    /// What is on the disk, where it may change. All of it has to be in memory
    /// before [`Self::to_bytes`].
    pub fn files(&mut self) -> impl Iterator<Item = &mut Blob> {
        let blobs = self.objects.iter_mut().flat_map(|object| match object {
            Object::Blob(blob) => std::slice::from_mut(blob),
            Object::Files(files) => files.as_mut_slice(),
            _ => &mut [],
        });
        blobs.filter(|blob| blob.bytes.memory().is_none())
    }

    /// What nobody can read, so that they hear of an error.
    pub fn unreadable() -> Self {
        Self { root: Part::Object(0), objects: vec![Object::Lost] }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Writer(vec![FORMAT]);
        out.part(&self.root);
        out.count(self.objects.len());
        self.objects.iter().for_each(|object| out.object(object));
        out.0
    }

    /// Reads what [`Self::to_bytes`] wrote, or nothing if that is damaged.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut from = Reader(bytes);
        if from.byte()? != FORMAT {
            return None;
        }
        let (root, objects) = (from.part()?, from.list(Reader::object)?);
        let is_there = |part: &Part| !matches!(part, Part::Object(at) if *at >= objects.len());
        let is_whole = objects.iter().all(|object| match object {
            Object::View { buffer, .. } => matches!(objects.get(*buffer), Some(Object::Buffer(..))),
            object => object.parts().into_iter().all(is_there),
        });
        (is_whole && is_there(&root)).then_some(Self { root, objects })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_can_be_saved() {
        let text = |text: &str| Text::Latin1(text.as_bytes().into());
        let image = |space| Pixels { width: 1, height: 1, space, bytes: vec![5, 250, 128, 255] };
        let picture = image(Space::DisplayP3Linear).picture().unwrap();
        let stored = Stored {
            root: Part::Object(0),
            objects: vec![
                Object::Plain(vec![
                    (text("a"), Part::Number(300.0)),
                    (Text::Utf16([0xD800, 1].into()), Part::Number(-0.0)),
                    (text("self"), Part::Object(0)),
                    (text("view"), Part::Object(2)),
                ]),
                Object::Buffer(vec![7; 200], None),
                Object::View { kind: "Int16Array", buffer: 1, offset: 2, length: None },
                Object::Map(vec![(Part::BigInt("12".into()), Part::Undefined)]),
                Object::Error { name: "TypeError".into(), message: None, cause: Some(Part::Null) },
                Object::Buffer(vec![1, 2], Some(300)),
                Object::Files(vec![Blob {
                    bytes: [3, 4].into(),
                    kind: "text/plain".into(),
                    name: Some("a.txt".into()),
                    modified: 5.0,
                }]),
                Object::Image(image(Space::DisplayP3)),
                Object::Image(image(Space::Srgb)),
                Object::Bitmap(Bitmap { picture, is_clean: true }),
            ],
        };
        let bytes = stored.to_bytes();
        let read = Stored::from_bytes(&bytes).unwrap();
        assert_eq!(format!("{read:?}"), format!("{stored:?}"));
        let Some(Object::Bitmap(bitmap)) = read.objects.last() else { panic!("There is no bitmap") };
        assert_eq!(bitmap.picture.space(), Space::DisplayP3Linear);
        for end in 0..bytes.len() {
            assert!(Stored::from_bytes(&bytes[..end]).is_none());
        }
    }
}
