//! Unpacking web fonts: <https://www.w3.org/TR/WOFF/> and
//! <https://www.w3.org/TR/WOFF2/>
//!
//! Known gap: collections of fonts in WOFF2.

use std::io::Read;

/// The largest font worth unpacking, in bytes.
const MAX_SIZE: usize = 1 << 26;

type Tag = [u8; 4];

pub struct Table {
    pub tag: Tag,
    pub data: Vec<u8>,
}

/// Reads numbers off the front of some bytes.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn size(&mut self) -> Option<usize> {
        Some(self.u32()? as usize)
    }

    fn tag(&mut self) -> Option<Tag> {
        self.take(4)?.try_into().ok()
    }

    /// <https://www.w3.org/TR/WOFF2/#DataTypes>
    fn base128(&mut self) -> Option<usize> {
        let mut value = 0u32;
        for index in 0..5 {
            let byte = self.u8()?;
            if (index == 0 && byte == 0x80) || value & 0xfe00_0000 != 0 {
                return None;
            }
            value = value << 7 | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Some(value as usize);
            }
        }
        None
    }

    /// `255UInt16`, a small number in one to three bytes.
    fn short(&mut self) -> Option<usize> {
        Some(match self.u8()? {
            253 => usize::from(self.u16()?),
            254 => usize::from(self.u8()?) + 506,
            255 => usize::from(self.u8()?) + 253,
            small => usize::from(small),
        })
    }
}

/// Turns a web font into a plain one. Those that are plain already stay as they
/// are, and broken ones give `None`.
pub fn unpack(data: Vec<u8>) -> Option<Vec<u8>> {
    match data.get(..4)? {
        b"wOFF" => woff(&data),
        b"wOF2" => woff2(&data),
        _ => Some(data),
    }
}

fn woff(data: &[u8]) -> Option<Vec<u8>> {
    let mut header = Reader(data.get(4..44)?);
    let flavor = header.tag()?;
    let length = header.size()?;
    let count = header.u16()?;
    if length != data.len() || count == 0 || header.u16()? != 0 {
        return None;
    }
    let mut directory = Reader(data.get(44..)?);
    let mut tables = Vec::new();
    let mut total = 0;
    for _ in 0..count {
        let tag = directory.tag()?;
        let [offset, packed, size] = [directory.size()?, directory.size()?, directory.size()?];
        directory.u32()?;
        total += size;
        if packed > size || total > MAX_SIZE {
            return None;
        }
        let source = data.get(offset..offset.checked_add(packed)?)?;
        let mut data = Vec::new();
        if packed == size {
            data.extend_from_slice(source);
        } else {
            flate2::read::ZlibDecoder::new(source).take(size as u64 + 1).read_to_end(&mut data).ok()?;
            if data.len() != size {
                return None;
            }
        }
        tables.push(Table { tag, data });
    }
    Some(assemble(flavor, tables))
}

/// The tables that WOFF2 has short names for.
const KNOWN: &[u8; 252] =
    b"cmapheadhheahmtxmaxpnameOS/2postcvt fpgmglyflocaprepCFF VORGEBDTEBLCgasphdmxkernLTSHPCLT\
VDMXvheavmtxBASEGDEFGPOSGSUBEBSCJSTFMATHCBDTCBLCCOLRCPALSVG sbixacntavarbdatblocbslncvarfdscfeatfmtxfvargvar\
hstyjustlcarmortmorxopbdproptrakZapfSilfGlatGlocFeatSill";

struct Entry {
    tag: Tag,
    size: usize,
    packed: usize,
    transformed: bool,
}

fn woff2(data: &[u8]) -> Option<Vec<u8>> {
    let mut reader = Reader(data.get(4..)?);
    let flavor = reader.tag()?;
    let length = reader.size()?;
    let count = reader.u16()?;
    reader.u16()?;
    if length != data.len() || count == 0 || flavor == *b"ttcf" {
        return None;
    }
    reader.u32()?;
    let packed = reader.size()?;
    reader.u32()?;
    let [meta, meta_size, meta_full] = [reader.size()?, reader.size()?, reader.size()?];
    let [private, private_size] = [reader.size()?, reader.size()?];
    let mut entries = Vec::new();
    for _ in 0..count {
        let flags = reader.u8()?;
        let tag = match usize::from(flags & 63) {
            63 => reader.tag()?,
            index => KNOWN[index * 4..index * 4 + 4].try_into().ok()?,
        };
        let is_outline = matches!(&tag, b"glyf" | b"loca");
        let version = flags >> 6;
        let transformed = version != if is_outline { 3 } else { 0 };
        if transformed && version != u8::from(tag == *b"hmtx") {
            return None;
        }
        let size = reader.base128()?;
        let packed = if transformed { reader.base128()? } else { size };
        if transformed && tag == *b"loca" && packed != 0 {
            return None;
        }
        entries.push(Entry { tag, size, packed, transformed });
    }
    let total: usize = entries.iter().map(|entry| entry.packed).sum();
    if total > MAX_SIZE {
        return None;
    }
    let source = reader.take(packed)?;
    // Blocks follow each other with nothing but padding in between.
    let padded = |end: usize| end.next_multiple_of(4);
    let mut end = data.len() - reader.0.len();
    for (start, size) in [(meta, meta_size), (private, private_size)] {
        if (start == 0) != (size == 0) {
            return None;
        }
        if size > 0 {
            if start != padded(end) || data.get(end..start)?.iter().any(|byte| *byte != 0) {
                return None;
            }
            end = start.checked_add(size)?;
        }
    }
    if (meta_size == 0) != (meta_full == 0) || end > data.len() || padded(end) < data.len() {
        return None;
    }

    let mut unpacked = Vec::new();
    let mut packed = source;
    let limit = total as u64 + 1;
    brotli_decompressor::Decompressor::new(&mut packed, 4096).take(limit).read_to_end(&mut unpacked).ok()?;
    if unpacked.len() != total {
        return None;
    }
    let mut rest = Reader(&unpacked);
    let mut tables = Vec::new();
    for entry in &entries {
        tables.push(Table { tag: entry.tag, data: rest.take(entry.packed)?.to_vec() });
    }
    let find = |tag: &Tag| entries.iter().position(|entry| entry.tag == *tag);
    let mut lefts = None;
    match (find(b"glyf"), find(b"loca")) {
        (Some(glyf), Some(loca)) => {
            if entries[glyf].transformed != entries[loca].transformed {
                return None;
            }
            if entries[glyf].transformed {
                let outlines = outlines(&tables[glyf].data)?;
                if entries[loca].size != outlines.loca_size {
                    return None;
                }
                tables[glyf].data = outlines.glyphs;
                tables[loca].data = outlines.places;
                lefts = Some(outlines.lefts);
                // Places are always long now.
                let head = &mut tables[find(b"head")?].data;
                head.get_mut(50..52)?.copy_from_slice(&[0, 1]);
            }
        }
        (None, None) => {}
        _ => return None,
    }
    if let Some(index) = find(b"hmtx").filter(|index| entries[*index].transformed) {
        let count = Reader(tables[find(b"hhea")?].data.get(34..)?).u16()?;
        tables[index].data = metrics(&tables[index].data, usize::from(count), &lefts?)?;
        if tables[index].data.len() != entries[index].size {
            return None;
        }
    }
    Some(assemble(flavor, tables))
}

/// What a transformed `glyf` table turns into.
struct Outlines {
    glyphs: Vec<u8>,
    places: Vec<u8>,
    /// The left edge of each glyph.
    lefts: Vec<i16>,
    /// How large the original `loca` table was.
    loca_size: usize,
}

/// The data of all glyphs, sorted by kind.
struct Streams<'a> {
    contours: Reader<'a>,
    points: Reader<'a>,
    flags: Reader<'a>,
    glyphs: Reader<'a>,
    composites: Reader<'a>,
    boxes: Reader<'a>,
    instructions: Reader<'a>,
}

/// <https://www.w3.org/TR/WOFF2/#glyf_table_format>
fn outlines(data: &[u8]) -> Option<Outlines> {
    let mut reader = Reader(data);
    if reader.u16()? != 0 {
        return None;
    }
    let options = reader.u16()?;
    let count = usize::from(reader.u16()?);
    let is_long = reader.u16()? != 0;
    let mut sizes = [0; 7];
    for size in &mut sizes {
        *size = reader.size()?;
    }
    let mut next = |index: usize| reader.take(sizes[index]).map(Reader);
    let mut streams = Streams {
        contours: next(0)?,
        points: next(1)?,
        flags: next(2)?,
        glyphs: next(3)?,
        composites: next(4)?,
        boxes: next(5)?,
        instructions: next(6)?,
    };
    let overlaps = if options & 1 == 0 { &[][..] } else { reader.take(count.div_ceil(8))? };
    let has_box = streams.boxes.take(4 * count.div_ceil(32))?;
    let bit = |bits: &[u8], index: usize| bits.get(index / 8).is_some_and(|b| b & (0x80 >> (index % 8)) != 0);
    let mut glyphs = Vec::new();
    let mut places = Vec::with_capacity(4 * count + 4);
    let mut lefts = Vec::with_capacity(count);
    for index in 0..count {
        places.extend_from_slice(&u32::try_from(glyphs.len()).ok()?.to_be_bytes());
        let bounds = bit(has_box, index);
        let left = glyph(&mut streams, bounds, bit(overlaps, index), &mut glyphs)?;
        lefts.push(left);
        if glyphs.len() > 4 * MAX_SIZE {
            return None;
        }
        glyphs.resize(glyphs.len().next_multiple_of(4), 0);
    }
    places.extend_from_slice(&u32::try_from(glyphs.len()).ok()?.to_be_bytes());
    let loca_size = (count + 1) * if is_long { 4 } else { 2 };
    Some(Outlines { glyphs, places, lefts, loca_size })
}

/// Writes one glyph and returns its left edge.
fn glyph(streams: &mut Streams, has_box: bool, overlaps: bool, out: &mut Vec<u8>) -> Option<i16> {
    let count = streams.contours.u16()?;
    if count == 0 {
        // There is nothing that a box could be around.
        return (!has_box).then_some(0);
    }
    let left = |bounds: &[u8]| i16::from_be_bytes([bounds[0], bounds[1]]);
    if count == 0xffff {
        let bounds = has_box.then(|| streams.boxes.take(8)).flatten()?;
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(bounds);
        let all = streams.composites;
        let mut instructs = false;
        loop {
            let flags = streams.composites.u16()?;
            let words = if flags & 1 != 0 { 4 } else { 2 };
            let scale = match flags {
                _ if flags & 0x08 != 0 => 2,
                _ if flags & 0x40 != 0 => 4,
                _ if flags & 0x80 != 0 => 8,
                _ => 0,
            };
            streams.composites.take(2 + words + scale)?;
            instructs |= flags & 0x100 != 0;
            if flags & 0x20 == 0 {
                break;
            }
        }
        out.extend_from_slice(&all.0[..all.0.len() - streams.composites.0.len()]);
        if instructs {
            let size = streams.glyphs.short()?;
            out.extend_from_slice(&(size as u16).to_be_bytes());
            out.extend_from_slice(streams.instructions.take(size)?);
        }
        return Some(left(bounds));
    }
    let mut ends = Vec::with_capacity(usize::from(count).min(1024));
    let mut total = 0;
    for _ in 0..count {
        total += streams.points.short()?;
        ends.push(u16::try_from(total.checked_sub(1)?).ok()?);
    }
    let mut points = Vec::with_capacity(total);
    for flag in streams.flags.take(total)? {
        points.push((flag & 0x80 == 0, delta(*flag & 0x7f, &mut streams.glyphs)?));
    }
    let size = streams.glyphs.short()?;
    let instructions = streams.instructions.take(size)?;
    out.extend_from_slice(&count.to_be_bytes());
    let start = out.len();
    if has_box {
        out.extend_from_slice(streams.boxes.take(8)?);
    } else {
        let mut at = [0i32; 2];
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for (_, [dx, dy]) in &points {
            at = [at[0] + i32::from(*dx), at[1] + i32::from(*dy)];
            bounds = [bounds[0].min(at[0]), bounds[1].min(at[1]), bounds[2].max(at[0]), bounds[3].max(at[1])];
        }
        for edge in bounds {
            let edge = if points.is_empty() { 0 } else { i16::try_from(edge).ok()? };
            out.extend_from_slice(&edge.to_be_bytes());
        }
    }
    let left = left(&out[start..]);
    ends.iter().for_each(|end| out.extend_from_slice(&end.to_be_bytes()));
    out.extend_from_slice(&(size as u16).to_be_bytes());
    out.extend_from_slice(instructions);
    // Two bytes for every coordinate are simple, and nobody stores this.
    for (index, (on_curve, _)) in points.iter().enumerate() {
        out.push(u8::from(*on_curve) | if index == 0 && overlaps { 0x40 } else { 0 });
    }
    for axis in 0..2 {
        points.iter().for_each(|(_, by)| out.extend_from_slice(&by[axis].to_be_bytes()));
    }
    Some(left)
}

/// How far the next point is away:
/// <https://www.w3.org/TR/WOFF2/#triplet_decoding>
fn delta(flag: u8, data: &mut Reader) -> Option<[i16; 2]> {
    let signed =
        |bit: u8, value: u16| if flag >> bit & 1 != 0 { value as i16 } else { (value as i16).wrapping_neg() };
    let mut byte = || data.u8().map(u16::from);
    let wide = u16::from(flag);
    Some(match flag {
        0..10 => [0, signed(0, ((wide & 14) << 7) + byte()?)],
        10..20 => [signed(0, (((wide - 10) & 14) << 7) + byte()?), 0],
        20..84 => {
            let (high, low) = (wide - 20, byte()?);
            [signed(0, 1 + (high & 0x30) + (low >> 4)), signed(1, 1 + ((high & 0x0c) << 2) + (low & 0x0f))]
        }
        84..120 => {
            let high = wide - 84;
            let x = signed(0, 1 + ((high / 12) << 8) + byte()?);
            [x, signed(1, 1 + (((high % 12) >> 2) << 8) + byte()?)]
        }
        120..124 => {
            let (first, middle, last) = (byte()?, byte()?, byte()?);
            [signed(0, (first << 4) + (middle >> 4)), signed(1, ((middle & 0x0f) << 8) + last)]
        }
        _ => {
            let x = signed(0, (byte()? << 8) + byte()?);
            [x, signed(1, (byte()? << 8) + byte()?)]
        }
    })
}

/// Adds the left edges that a transformed `hmtx` table leaves out, as they are
/// those of the glyphs.
fn metrics(data: &[u8], count: usize, lefts: &[i16]) -> Option<Vec<u8>> {
    let mut reader = Reader(data);
    let flags = reader.u8()?;
    if flags & !3 != 0 || flags & 3 == 0 || count == 0 || count > lefts.len() {
        return None;
    }
    let widths = reader.take(2 * count)?;
    let [first, rest] = [(1, count), (2, lefts.len() - count)]
        .map(|(bit, count)| if flags & bit == 0 { reader.take(2 * count).map(Some) } else { Some(None) });
    let (first, rest) = (first?, rest?);
    let mut out = Vec::new();
    for (index, left) in lefts.iter().enumerate() {
        let (given, at) = if index < count { (first, 2 * index) } else { (rest, 2 * (index - count)) };
        if index < count {
            out.extend_from_slice(&widths[at..at + 2]);
        }
        match given {
            Some(given) => out.extend_from_slice(&given[at..at + 2]),
            None => out.extend_from_slice(&left.to_be_bytes()),
        }
    }
    reader.0.is_empty().then_some(out)
}

/// Makes a plain font file. Nothing here reads its checksums.
pub fn assemble(flavor: Tag, mut tables: Vec<Table>) -> Vec<u8> {
    tables.sort_by_key(|table| table.tag);
    let count = tables.len() as u16;
    let size = |table: &Table| table.data.len().next_multiple_of(4);
    // Fonts can have many megabytes, and stay. Growing would double that.
    let mut out = Vec::with_capacity(12 + 16 * tables.len() + tables.iter().map(size).sum::<usize>());
    out.extend_from_slice(&flavor);
    out.extend_from_slice(&count.to_be_bytes());
    let power = count.ilog2() as u16;
    for number in [16 << power, power, (count - (1 << power)).wrapping_mul(16)] {
        out.extend_from_slice(&u16::to_be_bytes(number));
    }
    let mut offset = 12 + 16 * tables.len();
    for table in &tables {
        out.extend_from_slice(&table.tag);
        for number in [0, offset, table.data.len()] {
            out.extend_from_slice(&(number as u32).to_be_bytes());
        }
        offset += size(table);
    }
    for table in tables {
        out.extend_from_slice(&table.data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_numbers_have_several_forms() {
        let base128 = |bytes: &[u8]| Reader(bytes).base128();
        assert_eq!(base128(&[0x3f]), Some(63));
        assert_eq!(base128(&[0x81, 0x00]), Some(128));
        assert_eq!(base128(&[0x80, 0x01]), None);
        assert_eq!(base128(&[0xff, 0xff, 0xff, 0xff, 0x7f]), None);
        let short = |bytes: &[u8]| Reader(bytes).short();
        assert_eq!([short(&[252]), short(&[255, 0]), short(&[254, 0])], [Some(252), Some(253), Some(506)]);
        assert_eq!(short(&[253, 1, 0]), Some(256));
    }

    #[test]
    fn points_are_packed_in_many_ways() {
        let read = |flag: u8, bytes: &[u8]| delta(flag, &mut Reader(bytes));
        assert_eq!(read(1, &[5]), Some([0, 5]));
        assert_eq!(read(10, &[5]), Some([-5, 0]));
        assert_eq!(read(23, &[0x12]), Some([2, 3]));
        assert_eq!(read(127, &[1, 0, 0, 9]), Some([256, 9]));
        assert_eq!(read(127, &[1]), None);
    }

    #[test]
    fn broken_fonts_do_no_harm() {
        assert!(unpack(Vec::new()).is_none());
        assert!(unpack(b"wOF2".to_vec()).is_none());
        let mut data = b"wOF2\0\x01\0\0\0\0\0\x40\xff\xff\0\0".to_vec();
        data.resize(64, 0xff);
        assert!(unpack(data).is_none());
        assert_eq!(unpack(b"\0\x01\0\0rest".to_vec()).as_deref(), Some(&b"\0\x01\0\0rest"[..]));
    }
}
