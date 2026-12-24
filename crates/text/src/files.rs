//! Reads fonts from files, and only what is needed of them. Those with all
//! Chinese letters or all emoji are huge.

use crate::database::SharedData;
use crate::woff::{Table, assemble};
use memmap2::Mmap;
use skrifa::raw::{FontRef, TableProvider};
use skrifa::{Font, MetadataProvider, Tag};
use std::cmp::Reverse;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// More tables or fonts in one file than this are not real.
const MAX_COUNT: u32 = 4096;
/// How often a picture may name another one.
const MAX_NAMED: usize = 8;
/// What says which characters a font has.
const CHARACTERS: [[u8; 4]; 3] = [*b"cmap", *b"head", *b"maxp"];
/// What says where a picture goes.
const PLACES: [[u8; 4]; 6] = [*b"head", *b"hhea", *b"hmtx", *b"maxp", *b"loca", *b"glyf"];

/// A font in a file that may hold more of them.
pub struct FontFile {
    file: File,
    flavor: [u8; 4],
    /// The name of each table, where it starts and how long it is.
    tables: Vec<([u8; 4], u64, usize)>,
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn read_at(file: &mut File, at: u64, count: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = vec![0; count];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

impl FontFile {
    /// How many fonts are in a file, if it is one.
    pub fn count(path: &Path) -> u32 {
        let start = File::open(path).ok().and_then(|mut file| read_at(&mut file, 0, 12));
        match start {
            Some(start) if start.starts_with(b"ttcf") => number(&start, 8).unwrap_or(0).min(MAX_COUNT),
            Some(_) => 1,
            None => 0,
        }
    }

    pub fn open(path: &Path, index: u32) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut start = 0;
        if read_at(&mut file, 0, 4)? == b"ttcf" {
            if index >= MAX_COUNT.min(number(&read_at(&mut file, 8, 4)?, 0)?) {
                return None;
            }
            start = u64::from(number(&read_at(&mut file, 12 + 4 * u64::from(index), 4)?, 0)?);
        }
        let header = read_at(&mut file, start, 12)?;
        let count = usize::from(u16::from_be_bytes([header[4], header[5]]));
        let list = read_at(&mut file, start + 12, 16 * count)?;
        let table = |entry: &[u8; 16]| {
            let (at, length) = (u64::from(number(entry, 8)?), number(entry, 12)?);
            let fits = at + u64::from(length) <= size;
            fits.then_some(([entry[0], entry[1], entry[2], entry[3]], at, length as usize))
        };
        let tables = list.as_chunks().0.iter().filter_map(table).collect();
        Some(Self { file, flavor: [header[0], header[1], header[2], header[3]], tables })
    }

    /// A font with some of the tables.
    pub fn read(&mut self, is_wanted: impl Fn(&[u8; 4]) -> bool) -> Option<Vec<u8>> {
        let mut tables = Vec::new();
        for (tag, at, length) in self.tables.iter().filter(|(tag, ..)| is_wanted(tag)) {
            tables.push(Table { tag: *tag, data: read_at(&mut self.file, *at, *length)? });
        }
        (!tables.is_empty()).then(|| assemble(self.flavor, tables))
    }
}

/// A whole file that the system reads where it is used, and forgets when it
/// needs the room. `None` if this is not safe, or if there are pictures, which
/// [`load`] keeps apart.
#[allow(unsafe_code)]
pub fn map(path: &Path, index: u32) -> Option<SharedData> {
    if FontFile::open(path, index)?.tables.iter().any(|(tag, ..)| tag == b"sbix") {
        return None;
    }
    let as_writer = OpenOptions::new().write(true).open(path);
    if as_writer.err()?.kind() != io::ErrorKind::PermissionDenied {
        return None;
    }
    let file = File::open(path).ok()?;
    // SAFETY: The bytes must not change while they are mapped. This user cannot
    // write to the file, only who installs fonts for all users can, and they
    // put a new file in its place. The mapping itself is only for reading.
    let data = unsafe { Mmap::map(&file) }.ok()?;
    Some(Arc::new(data))
}

/// A font without its pictures, and those.
pub fn load(path: &Path, index: u32) -> Option<(Vec<u8>, Option<Pictures>)> {
    let mut file = FontFile::open(path, index)?;
    let data = file.read(|tag| tag != b"sbix")?;
    let pictures = file.tables.iter().find(|(tag, ..)| tag == b"sbix").copied();
    let pictures = pictures.and_then(|(_, at, length)| Pictures::new(file.file, at, length));
    Some((data, pictures))
}

/// The characters that a font has glyphs for.
pub struct Characters(Vec<u8>);

impl Characters {
    pub fn read(path: &Path, index: u32) -> Option<Self> {
        FontFile::open(path, index)?.read(|tag| CHARACTERS.contains(tag)).map(Self)
    }

    pub fn contains(&self, c: char) -> bool {
        FontRef::new(&self.0).is_ok_and(|font| font.charmap().map(c).is_some())
    }

    pub fn has_form(&self, c: char, selector: char) -> bool {
        FontRef::new(&self.0).is_ok_and(|font| font.charmap().map_variant(c, selector).is_some())
    }
}

/// The pictures of a font, which stay in its file:
/// <https://learn.microsoft.com/en-us/typography/opentype/spec/sbix>
#[derive(Clone)]
pub struct Pictures {
    file: Arc<Mutex<File>>,
    start: u64,
    length: u64,
    header: [u8; 4],
    /// Where those of each size are, from the largest size.
    sizes: Vec<u32>,
}

impl Pictures {
    fn new(file: File, start: u64, length: usize) -> Option<Self> {
        let file = Arc::new(Mutex::new(file));
        let mut new = Self { file, start, length: length as u64, header: [0; 4], sizes: Vec::new() };
        let header = new.read(0, 8)?;
        new.header.copy_from_slice(&header[..4]);
        let count = number(&header, 4)?.min(MAX_COUNT) as usize;
        let mut sizes = Vec::new();
        for offset in new.read(8, 4 * count)?.as_chunks().0 {
            let offset = u32::from_be_bytes(*offset);
            if let Some(size) = new.read(offset.into(), 2) {
                sizes.push((Reverse([size[0], size[1]]), offset));
            }
        }
        sizes.sort_by_key(|(size, _)| *size);
        new.sizes = sizes.into_iter().map(|(_, offset)| offset).collect();
        Some(new)
    }

    fn read(&self, at: u64, count: usize) -> Option<Vec<u8>> {
        let fits = at + count as u64 <= self.length;
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        fits.then(|| read_at(&mut file, self.start + at, count)).flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    /// The largest picture of a glyph, with where it goes in front.
    fn largest(&self, glyph: u32, count: u32) -> Option<(u32, Vec<u8>)> {
        self.sizes.iter().find_map(|size| {
            let mut glyph = glyph;
            // Some only name another one that looks the same.
            for _ in 0..=MAX_NAMED {
                if glyph >= count {
                    return None;
                }
                let start = u64::from(*size);
                let range = self.read(start + 4 + 4 * u64::from(glyph), 8)?;
                let (from, to) = (number(&range, 0)?, number(&range, 4)?);
                let length = to.checked_sub(from).filter(|length| *length > 8)?;
                let picture = self.read(start + u64::from(from), length as usize)?;
                match &picture[4..8] {
                    b"png " => return Some((*size, picture)),
                    b"dupe" => glyph = u16::from_be_bytes(picture.get(8..10)?.try_into().ok()?).into(),
                    _ => return None,
                }
            }
            None
        })
    }

    /// The same font with just the largest picture of one glyph.
    pub fn font(&self, font: &[u8], glyph: u32) -> Option<Font> {
        let whole = FontRef::new(font).ok()?;
        let glyphs = u32::from(whole.maxp().ok()?.num_glyphs());
        let (size, picture) = self.largest(glyph, glyphs)?;
        let mut data = self.header.to_vec();
        data.extend([0, 0, 0, 1, 0, 0, 0, 12]);
        data.extend(self.read(size.into(), 4)?);
        // All glyphs before this one are empty, and so are those after it.
        let start = 4 + 4 * (glyphs + 1);
        let end = start + picture.len() as u32;
        data.extend((0..=glyphs).flat_map(|index| if index > glyph { end } else { start }.to_be_bytes()));
        data.extend(picture);
        let table = |tag: &[u8; 4]| {
            let data = whole.table_data(Tag::new(tag))?;
            Some(Table { tag: *tag, data: data.as_bytes().to_vec() })
        };
        let mut tables: Vec<_> = PLACES.iter().filter_map(table).collect();
        tables.push(Table { tag: *b"sbix", data });
        Font::new(Arc::new(assemble([0, 1, 0, 0], tables)) as SharedData, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{self, ColorGlyph};
    use crate::database::FontDatabase;
    use skrifa::GlyphId;

    /// Fonts of this system must be the same as when read whole.
    #[test]
    fn pieces_equal_the_whole() {
        let mut pictures_seen = 0;
        for (path, index) in FontDatabase::global().some_files() {
            let whole = std::fs::read(&path).unwrap();
            let Some(font) = Font::new(Arc::new(whole) as SharedData, index) else { continue };
            let characters = Characters::read(&path, index).unwrap();
            let samples = ('\0'..='\u{ffff}').step_by(37).chain('\u{1f300}'..='\u{1f64f}');
            for c in samples {
                assert_eq!(characters.contains(c), font.charmap().map_unicode(c).is_some(), "{path:?} {c:?}");
            }
            let (data, pictures) = load(&path, index).unwrap();
            let part = Font::new(Arc::new(data.clone()) as SharedData, 0).unwrap();
            assert_eq!(part.num_glyphs(), font.num_glyphs());
            let Some(pictures) = pictures else { continue };
            for glyph in (0..font.num_glyphs()).step_by(23) {
                let id = GlyphId::new(glyph);
                let show = |glyph| match glyph {
                    Some(ColorGlyph::Picture(png, place)) => Some((png, place)),
                    _ => None,
                };
                let alone = pictures.font(&data, glyph).and_then(|font| show(color::picture(&font, id)));
                pictures_seen += usize::from(alone.is_some());
                assert!(alone == show(color::picture(&font, id)), "{path:?} {glyph}");
            }
        }
        if cfg!(target_os = "macos") {
            assert!(pictures_seen > 50);
        }
    }

    #[test]
    fn files_that_can_change_are_not_mapped() {
        let path = std::env::temp_dir().join(format!("spook-font-own-{}", std::process::id()));
        let data = assemble([0, 1, 0, 0], vec![Table { tag: *b"head", data: vec![7; 5] }]);
        assert_eq!((data.len(), data.capacity()), (36, 36));
        std::fs::write(&path, data).unwrap();
        assert!(map(&path, 0).is_none() && load(&path, 0).is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn fonts_of_a_file_share_it() {
        for (path, index) in FontDatabase::global().some_files() {
            let Some(data) = map(&path, index) else { continue };
            assert!((*data).as_ref() == std::fs::read(&path).unwrap());
        }
    }

    #[test]
    fn broken_files_have_no_font() {
        let path = std::env::temp_dir().join(format!("spook-font-{}", std::process::id()));
        for bytes in [
            &b""[..],
            b"ttcf",
            b"ttcf\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff",
            b"\0\x01\0\0\xff\xff\0\0\0\0\0\0",
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert!(load(&path, 0).is_none() && Characters::read(&path, 0).is_none());
        }
        std::fs::remove_file(path).unwrap();
    }
}
