//! How large the metadata of a photo says that it is, if it has more or fewer
//! pixels than that:
//! <https://html.spec.whatwg.org/multipage/images.html#preparing-an-image-for-presentation>

/// The properties in there that matter here, by their numbers in EXIF.
const X_RESOLUTION: u16 = 0x011a;
const Y_RESOLUTION: u16 = 0x011b;
const RESOLUTION_UNIT: u16 = 0x0128;
/// Where the second list starts, which has the size.
const MORE: u16 = 0x8769;
const WIDTH: u16 = 0xa002;
const HEIGHT: u16 = 0xa003;

/// How many bytes each property takes.
const ENTRY: usize = 12;

struct Reader<'a> {
    bytes: &'a [u8],
    is_little: bool,
}

/// The size from EXIF metadata for a picture with this many pixels. `None` if it
/// does not have one that fits its resolution.
pub fn size(exif: &[u8], pixels: [u32; 2]) -> Option<[f32; 2]> {
    let is_little = match exif.get(..4)? {
        b"II\x2a\0" => true,
        b"MM\0\x2a" => false,
        _ => return None,
    };
    let reader = Reader { bytes: exif, is_little };
    let main = reader.long(4)? as usize;
    let more = reader.whole(main, MORE)? as usize;
    // In dots per inch. Centimeters do not count.
    if reader.whole(main, RESOLUTION_UNIT)? != 2 {
        return None;
    }
    let mut size = [0.0; 2];
    for (axis, (resolution, side)) in [(X_RESOLUTION, WIDTH), (Y_RESOLUTION, HEIGHT)].into_iter().enumerate()
    {
        let resolution = reader.ratio(main, resolution)?;
        let side = reader.whole(more, side)?;
        if resolution <= 0.0 || side == 0 {
            return None;
        }
        // Editors that scale a photo can leave its old metadata in there.
        if (f64::from(pixels[axis]) * 72.0 / resolution).round() != f64::from(side) {
            return None;
        }
        size[axis] = side as f32;
    }
    Some(size)
}

impl Reader<'_> {
    fn short(&self, at: usize) -> Option<u16> {
        let bytes = self.bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.is_little { u16::from_le_bytes(bytes) } else { u16::from_be_bytes(bytes) })
    }

    fn long(&self, at: usize) -> Option<u32> {
        let bytes = self.bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.is_little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
    }

    /// The kind of a property in the list that starts at `list`, and where its
    /// value is.
    fn find(&self, list: usize, tag: u16) -> Option<(u16, usize)> {
        let count = usize::from(self.short(list)?);
        let start = list + 2;
        let at = (0..count).map(|index| start + index * ENTRY).find(|at| self.short(*at) == Some(tag))?;
        Some((self.short(at + 2)?, at + 8))
    }

    fn whole(&self, list: usize, tag: u16) -> Option<u32> {
        match self.find(list, tag)? {
            (3, at) => self.short(at).map(u32::from),
            (4, at) => self.long(at),
            _ => None,
        }
    }

    fn ratio(&self, list: usize, tag: u16) -> Option<f64> {
        let (5, at) = self.find(list, tag)? else { return None };
        let at = self.long(at)? as usize;
        let [top, bottom] = [self.long(at)?, self.long(at.checked_add(4)?)?];
        (bottom != 0).then(|| f64::from(top) / f64::from(bottom))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Metadata with a resolution, its unit and a size.
    pub(crate) fn metadata(resolution: [[u32; 2]; 2], unit: u16, size: [u16; 2], turned: u8) -> Vec<u8> {
        let mut bytes = b"MM\0\x2a\0\0\0\x08".to_vec();
        let entry = |tag: u16, kind: u16, value: [u8; 4]| {
            [&tag.to_be_bytes()[..], &kind.to_be_bytes(), &1u32.to_be_bytes(), &value].concat()
        };
        let short = |n: u16| {
            let [high, low] = n.to_be_bytes();
            [high, low, 0, 0]
        };
        // The first list has five properties, and the second one two.
        let more = 8 + 2 + 5 * ENTRY as u32 + 4;
        let ratios = more + 2 + 2 * ENTRY as u32 + 4;
        bytes.extend(5u16.to_be_bytes());
        bytes.extend(entry(0x0112, 3, short(turned.into())));
        bytes.extend(entry(X_RESOLUTION, 5, ratios.to_be_bytes()));
        bytes.extend(entry(Y_RESOLUTION, 5, (ratios + 8).to_be_bytes()));
        bytes.extend(entry(RESOLUTION_UNIT, 3, short(unit)));
        bytes.extend(entry(MORE, 4, more.to_be_bytes()));
        bytes.extend([0; 4]);
        bytes.extend(2u16.to_be_bytes());
        bytes.extend(entry(WIDTH, 3, short(size[0])));
        bytes.extend(entry(HEIGHT, 3, short(size[1])));
        bytes.extend([0; 4]);
        bytes.extend(resolution.as_flattened().iter().flat_map(|n| n.to_be_bytes()));
        bytes
    }

    #[test]
    fn a_size_has_to_fit_the_resolution() {
        let sized = |resolution, unit, to| size(&metadata(resolution, unit, to, 1), [10, 20]);
        assert_eq!(sized([[36, 1]; 2], 2, [20, 40]), Some([20.0, 40.0]));
        assert_eq!(sized([[36, 1], [144, 1]], 2, [20, 10]), Some([20.0, 10.0]));
        assert_eq!(sized([[72_000_000, 2_000_000]; 2], 2, [20, 40]), Some([20.0, 40.0]));
        assert_eq!(sized([[36, 1]; 2], 2, [20, 30]), None);
        assert_eq!(sized([[36, 1]; 2], 3, [20, 40]), None);
        assert_eq!(sized([[36, 0]; 2], 2, [20, 40]), None);
        assert_eq!(sized([[0, 1]; 2], 2, [0, 0]), None);
    }

    #[test]
    fn damaged_metadata_says_nothing() {
        let whole = metadata([[36, 1]; 2], 2, [20, 40], 1);
        for end in 0..whole.len() {
            assert_eq!(size(&whole[..end], [10, 20]), None, "{end}");
        }
        let mut far = whole;
        far[4..8].fill(0xff);
        assert_eq!(size(&far, [10, 20]), None);
    }
}
