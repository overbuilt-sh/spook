//! Path data: <https://svgwg.org/svg2-draft/paths.html#PathData>

use std::fmt::Write;

/// A command and its numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// The letter, which is small if points are relative to the last one.
    pub command: u8,
    numbers: [f32; 7],
}

/// How many numbers a command has.
pub fn count(command: u8) -> Option<usize> {
    Some(match command.to_ascii_uppercase() {
        b'Z' => 0,
        b'H' | b'V' => 1,
        b'M' | b'L' | b'T' => 2,
        b'Q' | b'S' => 4,
        b'C' => 6,
        b'A' => 7,
        _ => return None,
    })
}

impl Segment {
    /// `None` if there is no such command, or if the numbers do not fit.
    pub fn new(command: u8, values: &[f32]) -> Option<Self> {
        let count = count(command)?;
        let is_flag = |n: f32| n == 0.0 || n == 1.0;
        let is_arc = command.eq_ignore_ascii_case(&b'A');
        if values.len() != count
            || values.iter().any(|n| !n.is_finite())
            || is_arc && !(is_flag(values[3]) && is_flag(values[4]))
        {
            return None;
        }
        let mut numbers = [0.0; 7];
        numbers[..count].copy_from_slice(values);
        let command = if command == b'z' { b'Z' } else { command };
        Some(Self { command, numbers })
    }

    pub fn values(&self) -> &[f32] {
        &self.numbers[..count(self.command).unwrap_or(0)]
    }

    pub fn values_mut(&mut self) -> &mut [f32] {
        &mut self.numbers[..count(self.command).unwrap_or(0)]
    }

    pub fn is_relative(&self) -> bool {
        self.command.is_ascii_lowercase()
    }
}

struct Scanner<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn skip_spaces(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.position += 1;
        }
    }

    /// Skips the space between two numbers, which can have a comma.
    fn separator(&mut self) {
        self.skip_spaces();
        if self.peek() == Some(b',') {
            self.position += 1;
            self.skip_spaces();
        }
    }

    /// Numbers may touch: `1.5.5-2` is three of them.
    fn number(&mut self) -> Option<f32> {
        let start = self.position;
        let mut end = start;
        let at = |i: usize| self.bytes.get(i).copied();
        let digits = |mut i: usize| {
            while at(i).is_some_and(|b| b.is_ascii_digit()) {
                i += 1;
            }
            i
        };
        if matches!(at(end), Some(b'+' | b'-')) {
            end += 1;
        }
        let whole = digits(end);
        let mut has_digits = whole > end;
        end = whole;
        if at(end) == Some(b'.') {
            let part = digits(end + 1);
            has_digits = part > end + 1;
            end = part;
        }
        if !has_digits {
            return None;
        }
        if matches!(at(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(at(end + 1), Some(b'+' | b'-')));
            let part = digits(end + 1 + sign);
            if part > end + 1 + sign {
                end = part;
            }
        }
        self.position = end;
        let value: f32 = std::str::from_utf8(&self.bytes[start..end]).ok()?.parse().ok()?;
        value.is_finite().then_some(value)
    }

    /// Flags are single digits that need nothing between them.
    fn flag(&mut self) -> Option<f32> {
        let flag = match self.peek()? {
            b'0' => 0.0,
            b'1' => 1.0,
            _ => return None,
        };
        self.position += 1;
        Some(flag)
    }
}

/// The commands of path data. An error ends them, without what it is in.
pub struct Segments<'a> {
    scanner: Scanner<'a>,
    /// The last command, which more numbers repeat.
    last: Option<u8>,
    failed: bool,
}

pub fn segments(data: &str) -> Segments<'_> {
    Segments { scanner: Scanner { bytes: data.as_bytes(), position: 0 }, last: None, failed: false }
}

impl Segments<'_> {
    fn read(&mut self) -> Option<Segment> {
        let scanner = &mut self.scanner;
        let letter = scanner.peek().filter(u8::is_ascii_alphabetic);
        let command = match letter {
            Some(letter) => {
                scanner.position += 1;
                scanner.skip_spaces();
                letter
            }
            // Further points after the first are for lines.
            None => match self.last? {
                b'M' => b'L',
                b'm' => b'l',
                b'Z' => return None,
                last => last,
            },
        };
        let count = count(command)?;
        if self.last.is_none() && !matches!(command, b'M' | b'm') {
            return None;
        }
        let command = if command == b'z' { b'Z' } else { command };
        let is_arc = matches!(command, b'A' | b'a');
        let mut numbers = [0.0; 7];
        for (index, number) in numbers.iter_mut().take(count).enumerate() {
            if index > 0 {
                scanner.separator();
            }
            *number = if is_arc && matches!(index, 3 | 4) { scanner.flag()? } else { scanner.number()? };
        }
        self.last = Some(command);
        // A comma is only between numbers.
        scanner.skip_spaces();
        if count > 0 && scanner.peek() == Some(b',') {
            let before = scanner.position;
            scanner.separator();
            if scanner.peek().is_none_or(|b| b.is_ascii_alphabetic()) {
                scanner.position = before;
            }
        }
        Some(Segment { command, numbers })
    }
}

impl Iterator for Segments<'_> {
    type Item = Segment;

    fn next(&mut self) -> Option<Segment> {
        self.scanner.skip_spaces();
        if self.failed || self.scanner.peek().is_none() {
            return None;
        }
        let segment = self.read();
        self.failed = segment.is_none();
        segment
    }
}

/// All commands, unless there is an error.
pub fn checked(data: &str) -> Option<Vec<Segment>> {
    let mut all = segments(data);
    let list = all.by_ref().collect();
    (!all.failed).then_some(list)
}

/// Follows where commands go.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pen {
    pub at: [f32; 2],
    start: [f32; 2],
}

impl Pen {
    /// The command with points that are not relative, whose end is where the
    /// next one starts.
    pub fn absolute(&mut self, mut segment: Segment) -> Segment {
        let [x, y] = if segment.is_relative() { self.at } else { [0.0; 2] };
        segment.command = segment.command.to_ascii_uppercase();
        let numbers = &mut segment.numbers;
        match segment.command {
            b'Z' => self.at = self.start,
            b'H' => {
                numbers[0] += x;
                self.at[0] = numbers[0];
            }
            b'V' => {
                numbers[0] += y;
                self.at[1] = numbers[0];
            }
            b'A' => {
                numbers[5] += x;
                numbers[6] += y;
                self.at = [numbers[5], numbers[6]];
            }
            command => {
                let count = count(command).unwrap_or(0);
                for pair in numbers[..count].as_chunks_mut::<2>().0 {
                    pair[0] += x;
                    pair[1] += y;
                    self.at = [pair[0], pair[1]];
                }
            }
        }
        if segment.command == b'M' {
            self.start = self.at;
        }
        segment
    }
}

/// The same path without relative points.
pub fn absolute(segments: impl IntoIterator<Item = Segment>) -> Vec<Segment> {
    let mut pen = Pen::default();
    segments.into_iter().map(|segment| pen.absolute(segment)).collect()
}

/// The same path, this many times as large.
pub fn zoomed(data: &str, by: f32) -> String {
    let zoom = |mut segment: Segment| {
        let is_arc = segment.command.eq_ignore_ascii_case(&b'A');
        let numbers = segment.numbers.iter_mut().enumerate();
        // An angle and two flags.
        numbers.filter(|(index, _)| !is_arc || !(2..5).contains(index)).for_each(|(_, n)| *n *= by);
        segment
    };
    text(&segments(data).map(zoom).collect::<Vec<_>>())
}

pub fn text(segments: &[Segment]) -> String {
    let mut out = String::new();
    for segment in segments {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push(char::from(segment.command));
        for number in segment.values() {
            // There is no negative zero, and writing to a string cannot fail.
            let _ = write!(out, " {}", number + 0.0);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(data: &str) -> String {
        text(&segments(data).collect::<Vec<_>>())
    }

    #[test]
    fn data_ends_at_the_first_mistake() {
        assert_eq!(round("M10-20.5.5 3L"), "M 10 -20.5 L 0.5 3");
        assert_eq!(round("m1,1 2,2z l3 3"), "m 1 1 l 2 2 Z l 3 3");
        assert_eq!(round("M0 0a5 5 0 1010 10"), "M 0 0 a 5 5 0 1 0 10 10");
        assert_eq!(round("M0 0 L 15. 20"), "M 0 0");
        assert_eq!(round("L 1 1"), "");
        assert!(checked("M 1 1").is_some() && checked("M 1 1,").is_none() && checked("M 1 1 z z").is_some());
    }

    #[test]
    fn points_can_be_made_absolute() {
        let path = checked("m 10 20 l 20 30 Z l 50 60 h 5 a 1 2 0 0 1 3 4").unwrap();
        assert_eq!(text(&absolute(path)), "M 10 20 L 30 50 Z L 60 80 H 65 A 1 2 0 0 1 68 84");
    }
}
