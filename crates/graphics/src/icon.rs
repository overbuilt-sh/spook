//! Icon files, which have the same picture in several sizes:
//! <https://learn.microsoft.com/en-us/previous-versions/ms997538(v=msdn.10)>

use crate::Bitmap;

const ENTRY: usize = 16;
/// How large the header of a bitmap in here is at least.
const HEADER: usize = 40;

pub fn is_icon(file: &[u8]) -> bool {
    matches!(file, [0, 0, 1 | 2, 0, ..])
}

/// The picture with the most colors and pixels that can be read. What the list
/// says of them is often wrong, so only its order comes from there.
pub fn read(file: &[u8]) -> Option<Bitmap> {
    let count = usize::from(u16::from_le_bytes([*file.get(4)?, *file.get(5)?]));
    let entries = file.get(6..)?.as_chunks::<ENTRY>().0.iter().take(count);
    // A side of 256 does not fit and is zero.
    let side = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
    let bits = |entry: &[u8; ENTRY]| u16::from_le_bytes([entry[6], entry[7]]);
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_key(|entry| (bits(entry), side(entry[0]) * side(entry[1])));
    entries.into_iter().rev().find_map(|entry| {
        let [length, start] =
            [8, 12].map(|at| u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]));
        let picture = file.get(start as usize..)?;
        if picture.starts_with(b"\x89PNG") {
            return Bitmap::decode_partial(picture);
        }
        // Some lists have the wrong length, or one without the mask.
        let most = u32::try_from(picture.len()).ok()?;
        [length.min(most), most].into_iter().find_map(|length| read_bitmap(picture, length))
    })
}

/// Reads one that is not a PNG file, by way of an icon with nothing else in it.
fn read_bitmap(picture: &[u8], length: u32) -> Option<Bitmap> {
    let header = picture.get(..HEADER)?;
    let number = |at: usize| i32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
    // Its height is that of the picture and of the mask together.
    let side = |length: i32| length.unsigned_abs().min(256) as u8;
    let (width, height) = (side(number(4)), side(number(8) / 2));
    let start = 6 + ENTRY as u32;
    let list = [0, 0, 1, 0, 1, 0, width, height, 0, 0, 1, 0, 32, 0];
    let file = [&list[..], &length.to_le_bytes(), &start.to_le_bytes(), picture].concat();
    Bitmap::decode_as_is(&file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder};

    /// An icon file with these entries: sides, bits and content.
    fn icon(entries: &[(u8, u16, &[u8])]) -> Vec<u8> {
        let mut file = [&[0, 0, 1, 0][..], &(entries.len() as u16).to_le_bytes()].concat();
        let mut start = 6 + ENTRY * entries.len();
        for (side, bits, content) in entries {
            file.extend([*side, *side, 0, 0, 1, 0]);
            file.extend(bits.to_le_bytes());
            file.extend((content.len() as u32).to_le_bytes());
            file.extend((start as u32).to_le_bytes());
            start += content.len();
        }
        entries.iter().for_each(|(_, _, content)| file.extend(*content));
        file
    }

    fn png(pixels: &[u8], side: u32, color: ExtendedColorType) -> Vec<u8> {
        let mut file = Vec::new();
        PngEncoder::new(&mut file).write_image(pixels, side, side, color).unwrap();
        file
    }

    #[test]
    fn icons_can_have_any_kind_of_png_file() {
        // One without alpha, and one of another size than the list says.
        for side in [2, 9] {
            let content = png(&[1, 2, 3].repeat(4), 2, ExtendedColorType::Rgb8);
            let picture = Bitmap::decode(&icon(&[(side, 32, &content)])).unwrap();
            assert_eq!(picture.pixels(), (2, 2, [1, 2, 3, 255].repeat(4)));
        }
        let gray = png(&[7], 1, ExtendedColorType::L8);
        // The best one that is there counts.
        let file = icon(&[(1, 32, &gray), (16, 32, b"damaged"), (16, 8, &gray)]);
        assert_eq!(Bitmap::decode(&file).unwrap().pixels(), (1, 1, vec![7, 7, 7, 255]));
        assert!(Bitmap::decode(&icon(&[(1, 32, b"damaged")])).is_none());
        assert!(Bitmap::decode(&[0, 0, 1, 0]).is_none());
    }

    #[test]
    fn icons_can_say_the_wrong_size_of_a_bitmap() {
        // One blue pixel of 32 bits, and a mask that lets it show.
        let mut bitmap = [40u32, 1, 2].map(u32::to_le_bytes).concat();
        bitmap.extend([1, 0, 32, 0]);
        bitmap.extend([0; 24]);
        bitmap.extend([255, 0, 0, 255]);
        bitmap.extend([0; 4]);
        for side in [1, 48] {
            let picture = Bitmap::decode(&icon(&[(side, 32, &bitmap)])).unwrap();
            assert_eq!(picture.pixels(), (1, 1, vec![0, 0, 255, 255]));
        }
    }
}
