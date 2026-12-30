//! <https://w3c.github.io/webvtt/#webvtt-parser-algorithm>

use super::clock_parts;
use std::collections::HashMap;

// Limit both decoding work and the number of platform objects a small file
// full of empty cues could create. A limit rejects the whole resource.
pub const MAX_FILE_BYTES: usize = 4 << 20;
const MAX_CUES: usize = 16_384;
const MAX_REGIONS: usize = 256;
const MAX_STYLE_BLOCKS: usize = 16;
const MAX_STYLE_BYTES: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum FileError {
    InvalidSignature,
    TooLarge,
}

#[derive(Debug, Default)]
pub struct File {
    pub cues: Vec<Cue>,
    pub regions: Vec<Region>,
    /// Complete pre-cue sheets in source order. Never concatenate blocks:
    /// an unterminated CSS construct must not consume the following sheet.
    pub styles: Vec<String>,
}

#[derive(Debug)]
pub struct Cue {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub settings: Settings,
    /// Unparsed, including any cue markup.
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Index in the file's region list.
    pub region: Option<usize>,
    pub vertical: &'static str,
    pub snap_to_lines: bool,
    pub line: Option<f64>,
    pub line_align: &'static str,
    pub position: Option<f64>,
    pub position_align: &'static str,
    pub size: f64,
    pub align: &'static str,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            region: None,
            vertical: "",
            snap_to_lines: true,
            line: None,
            line_align: "start",
            position: None,
            position_align: "auto",
            size: 100.0,
            align: "center",
        }
    }
}

#[derive(Debug)]
pub struct Region {
    pub id: String,
    pub width: f64,
    pub lines: u32,
    pub region_anchor: [f64; 2],
    pub viewport_anchor: [f64; 2],
    pub scroll: &'static str,
}

impl Default for Region {
    fn default() -> Self {
        Self {
            id: String::new(),
            width: 100.0,
            lines: 3,
            region_anchor: [0.0, 100.0],
            viewport_anchor: [0.0, 100.0],
            scroll: "",
        }
    }
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn decimal(s: &str) -> bool {
    match s.split_once('.') {
        Some((whole, fraction)) => digits(whole) && digits(fraction),
        None => digits(s),
    }
}

fn percentage(s: &str) -> Option<f64> {
    let s = s.strip_suffix('%')?;
    if !decimal(s) {
        return None;
    }
    s.parse().ok().filter(|n| *n <= 100.0)
}

fn line_number(s: &str) -> Option<f64> {
    if !decimal(s.strip_prefix('-').unwrap_or(s)) {
        return None;
    }
    let number = s.parse::<f64>().ok().filter(|n| n.is_finite())?;
    Some(if number == 0.0 { 0.0 } else { number })
}

fn anchor(s: &str) -> Option<[f64; 2]> {
    let (x, y) = s.split_once(',')?;
    Some([percentage(x)?, percentage(y)?])
}

impl Region {
    fn read(&mut self, line: &str) {
        for setting in line.split_ascii_whitespace() {
            let Some((name, value)) = setting.split_once(':') else { continue };
            match name {
                "id" if !value.is_empty() => value.clone_into(&mut self.id),
                "width" => self.width = percentage(value).unwrap_or(self.width),
                "lines" if digits(value) => self.lines = value.parse().unwrap_or(self.lines),
                "regionanchor" => self.region_anchor = anchor(value).unwrap_or(self.region_anchor),
                "viewportanchor" => self.viewport_anchor = anchor(value).unwrap_or(self.viewport_anchor),
                "scroll" if value == "up" => self.scroll = "up",
                _ => {}
            }
        }
    }
}

fn keyword(s: &str, choices: &[&'static str]) -> Option<&'static str> {
    choices.iter().copied().find(|choice| *choice == s)
}

impl Settings {
    fn parse(s: &str, regions: &HashMap<String, usize>) -> Self {
        let mut cue = Self::default();
        for setting in s.split_ascii_whitespace() {
            let Some((name, value)) = setting.split_once(':') else { continue };
            if value.is_empty() {
                continue;
            }
            match name {
                // WebVTT §6.3 processes settings in order. An empty token is
                // ignored, but an unknown identifier explicitly clears the link.
                "region" => cue.region = regions.get(value).copied(),
                "vertical" => {
                    cue.vertical = keyword(value, &["rl", "lr"]).unwrap_or(cue.vertical);
                    if !cue.vertical.is_empty() {
                        cue.region = None;
                    }
                }
                "line" => {
                    // A repeated coordinate without a suffix changes only
                    // the coordinate, leaving the previous alignment intact.
                    let (line, align) = value.split_once(',').unwrap_or((value, cue.line_align));
                    let Some(align) = keyword(align, &["start", "center", "end"]) else { continue };
                    let snap = !line.ends_with('%');
                    let number = if snap { line_number(line) } else { percentage(line) };
                    if number.is_some() {
                        cue.snap_to_lines = snap;
                        cue.line = number;
                        cue.line_align = align;
                        cue.region = None;
                    }
                }
                "position" => {
                    let (position, align) = match value.split_once(',') {
                        Some((position, align)) => {
                            let Some(align) = keyword(align, &["line-left", "center", "line-right"]) else {
                                continue;
                            };
                            (position, align)
                        }
                        None => (value, cue.position_align),
                    };
                    if let Some(position) = percentage(position) {
                        cue.position = Some(position);
                        cue.position_align = align;
                    }
                }
                "size" => {
                    let Some(size) = percentage(value) else { continue };
                    cue.size = size;
                    if size != 100.0 {
                        cue.region = None;
                    }
                }
                "align" => {
                    let align = keyword(value, &["start", "center", "end", "left", "right"]);
                    cue.align = align.unwrap_or(cue.align);
                }
                _ => {}
            }
        }
        cue
    }
}

pub(super) fn seconds(s: &str) -> Option<f64> {
    let (h, m, s, ms) = clock_parts(s)?;
    let hours = if h.is_empty() { 0 } else { h.parse::<u64>().ok()? };
    let minutes = m.parse::<u64>().ok()?;
    let seconds = s.parse::<u64>().ok()?;
    let rest = minutes * 60_000 + seconds * 1000 + ms.parse::<u64>().ok()?;
    Some(hours.checked_mul(3_600_000)?.checked_add(rest)? as f64 / 1000.0)
}

fn timing(line: &str) -> Option<(f64, f64, &str)> {
    let (start, rest) = line.split_once("-->")?;
    let space = |c: char| c.is_ascii_whitespace();
    let rest = rest.trim_start_matches(space);
    // Consume all millisecond digits. Anything following them belongs to
    // the settings list, even if its first token is malformed.
    let (_, fraction) = rest.split_once('.')?;
    let settings = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    let end = &rest[..rest.len() - settings.len()];
    Some((seconds(start.trim_matches(space))?, seconds(end)?, settings))
}

/// Decode as UTF-8 regardless of the page's encoding. A malformed cue does
/// not invalidate other blocks. No style sheet or cue text is interpreted.
pub fn parse_file(bytes: &[u8]) -> Result<File, FileError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(FileError::TooLarge);
    }
    let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes));
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "\u{fffd}");
    let mut lines = text.split('\n').peekable();
    let Some(header) = lines.next().and_then(|line| line.strip_prefix("WEBVTT")) else {
        return Err(FileError::InvalidSignature);
    };
    if !header.is_empty() && !header.starts_with([' ', '\t']) {
        return Err(FileError::InvalidSignature);
    }
    let body = |line: &&str| !line.is_empty() && !line.contains("-->");
    // A timing line can also end an unterminated header or block.
    // Recover a STYLE marker in a header missing its blank separator only
    // when the header runs straight into the first timing line. Otherwise
    // header comments remain inert.
    let mut marker = None;
    while let Some(line) = lines.peek().filter(|line| body(line)) {
        if line.trim_ascii_end() == "STYLE" && marker.is_none() {
            marker = Some(lines.clone());
        }
        lines.next();
    }
    if lines.peek().is_some_and(|line| line.contains("-->"))
        && let Some(start) = marker
    {
        lines = start;
    }
    let mut file = File::default();
    let mut regions = HashMap::new();
    let mut style_bytes = MAX_STYLE_BYTES;
    while let Some(first) = lines.next() {
        if first.is_empty() {
            continue;
        }
        let (id, line) = if first.contains("-->") {
            ("", first)
        } else if let Some(line) = lines.next_if(|line| line.contains("-->")) {
            (first, line)
        } else {
            // NOTE, STYLE, REGION, or a block without timings.
            // A definition starts on the second nonempty line. The arrow
            // case above takes precedence: REGION can also be a cue id.
            if first.trim_ascii_end() == "STYLE" && file.cues.is_empty() {
                let mut sheet = String::new();
                let mut fits = file.styles.len() < MAX_STYLE_BLOCKS;
                while let Some(line) = lines.next_if(body) {
                    let bytes = line.len() + usize::from(!sheet.is_empty());
                    if !fits || bytes > style_bytes {
                        fits = false;
                        continue;
                    }
                    style_bytes -= bytes;
                    if !sheet.is_empty() {
                        sheet.push('\n');
                    }
                    sheet.push_str(line);
                }
                if fits && !sheet.is_empty() {
                    file.styles.push(sheet);
                }
            } else if first.trim_ascii_end() == "REGION"
                && file.cues.is_empty()
                && lines.peek().is_some_and(body)
            {
                if file.regions.len() >= MAX_REGIONS {
                    return Err(FileError::TooLarge);
                }
                let mut region = Region::default();
                while let Some(line) = lines.next_if(body) {
                    region.read(line);
                }
                // Keep anonymous definitions in file order, but only named
                // regions are addressable. The last duplicate wins.
                if !region.id.is_empty() {
                    regions.insert(region.id.clone(), file.regions.len());
                }
                file.regions.push(region);
            } else {
                while lines.next_if(body).is_some() {}
            }
            continue;
        };
        let Some((start, end, settings)) = timing(line) else {
            while lines.next_if(body).is_some() {}
            continue;
        };
        if file.cues.len() >= MAX_CUES {
            return Err(FileError::TooLarge);
        }
        let settings = Settings::parse(settings, &regions);
        let mut text = String::new();
        while let Some(line) = lines.next_if(body) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line);
        }
        file.cues.push(Cue { id: id.to_owned(), start, end, settings, text });
    }
    Ok(file)
}
