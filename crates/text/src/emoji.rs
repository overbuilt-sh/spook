//! The sizes of emoji on macOS, where small ones are larger than the letters
//! next to them. Measured with Core Text.

/// How much larger they are at a size in CSS pixels.
pub fn scale(size: f32) -> f32 {
    match size {
        ..=16.0 => 1.25,
        ..24.0 => (size + 24.0) / 2.0 / size,
        _ => 1.0,
    }
}

/// Where an emoji of a width starts, and where the next one does.
pub fn placed(size: f32, width: f32) -> (f32, f32) {
    // The `trak` table of the font, at sizes and in ems.
    const SPACES: [(f32, f32); 5] = [(0.0, 0.0), (9.0, 0.0575), (16.0, 0.0575), (22.0, 0.0375), (29.0, 0.0)];
    let between = |ends: &[(f32, f32)]| {
        let [(low, from), (high, to)] = [ends[0], ends[1]];
        (size <= high).then_some(from + (to - from) * (size - low) / (high - low))
    };
    let space = SPACES.windows(2).find_map(between).unwrap_or(0.0) * size;
    (space / 2.0, (width + space * scale(size)).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_emoji_are_as_large_as_on_macos() {
        let core_text = [
            (8.0, 11.0),
            (9.0, 12.0),
            (10.0, 13.0),
            (11.0, 15.0),
            (12.0, 16.0),
            (13.0, 17.0),
            (14.0, 19.0),
            (15.0, 20.0),
            (16.0, 21.0),
            (17.0, 22.0),
            (18.0, 22.0),
            (20.0, 23.0),
            (21.0, 23.0),
            (22.0, 24.0),
            (24.0, 25.0),
            (25.0, 26.0),
            (26.0, 26.0),
            (28.0, 28.0),
            (32.0, 32.0),
            (100.0, 100.0),
        ];
        for (size, width) in core_text {
            assert_eq!(placed(size, size * scale(size)).1, width, "{size}");
        }
        assert_eq!(scale(20.0), 1.1);
    }
}
