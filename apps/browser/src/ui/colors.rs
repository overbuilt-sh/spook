//! Choosing a color for a page.

use super::Theme;
use crate::ui::popup::Outcome;
use std::fmt::Write;

const SWATCHES: [&str; 14] = [
    "#000000", "#5f6368", "#9aa0a6", "#ffffff", "#d93025", "#f28b22", "#fbd304", "#1e8e3e", "#12b5cb",
    "#1a73e8", "#5b3fd6", "#a142f4", "#e52592", "#8d5a34",
];

pub const WIDTH: f32 = 244.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Colors {
    /// What can be chosen at once.
    swatches: Vec<String>,
    /// From 0 to 360.
    hue: f32,
    /// From 0 to 1, as is the next.
    saturation: f32,
    brightness: f32,
    /// What was typed of a new color.
    typed: Option<String>,
}

fn read(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |at: usize| u8::from_str_radix(&digits[at..=at], 16).ok();
    match digits.len() {
        3 => Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17]),
        6 => Some([0, 2, 4].map(|at| u8::from_str_radix(&digits[at..at + 2], 16).unwrap_or(0))),
        _ => None,
    }
}

impl Colors {
    /// `offers` are the colors that the page has for it.
    pub fn new(value: &str, offers: impl Iterator<Item = String>) -> Self {
        /// Three rows.
        const MOST: usize = 21;
        let mut swatches: Vec<String> = offers.filter(|color| read(color).is_some()).take(MOST).collect();
        if swatches.is_empty() {
            swatches = SWATCHES.map(str::to_owned).to_vec();
        }
        let mut colors = Self { swatches, hue: 0.0, saturation: 0.0, brightness: 0.0, typed: None };
        colors.set(read(value).unwrap_or_default());
        colors
    }

    fn set(&mut self, color: [u8; 3]) {
        let [r, g, b] = color.map(|part| f32::from(part) / 255.0);
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let range = most - least;
        // Grays keep the hue, so that it is still there when going back.
        if range > 0.0 {
            let part = match () {
                () if most == r => ((g - b) / range).rem_euclid(6.0),
                () if most == g => (b - r) / range + 2.0,
                () => (r - g) / range + 4.0,
            };
            self.hue = part * 60.0;
        }
        self.saturation = if most > 0.0 { range / most } else { 0.0 };
        self.brightness = most;
    }

    pub fn value(&self) -> String {
        let part = |offset: f32| {
            let at = (offset + self.hue / 60.0).rem_euclid(6.0);
            let less = at.min(4.0 - at).clamp(0.0, 1.0);
            let part = self.brightness * (1.0 - self.saturation * less);
            (part * 255.0).round() as u8
        };
        format!("#{:02x}{:02x}{:02x}", part(5.0), part(3.0), part(1.0))
    }

    fn give(&self, closes: bool) -> Outcome {
        Outcome { value: Some(self.value()), closes }
    }

    /// Whether something is moved over with the button held.
    pub fn is_dragged(id: &str) -> bool {
        matches!(id, "field" | "hue")
    }

    /// The mouse is at a place in an element, each from 0 to 1.
    pub fn press(&mut self, id: &str, [x, y]: [f32; 2]) -> Outcome {
        self.typed = None;
        match id {
            "field" => (self.saturation, self.brightness) = (x, 1.0 - y),
            "hue" => self.hue = x * 360.0,
            "done" => return Outcome { value: None, closes: true },
            _ => match id.strip_prefix("swatch-").and_then(|at| at.parse::<usize>().ok()) {
                Some(at) => self.set(self.swatches.get(at).and_then(|color| read(color)).unwrap_or_default()),
                None => return Outcome::default(),
            },
        }
        self.give(false)
    }

    pub fn key(&mut self, key: &str, is_far: bool) -> Outcome {
        let step = if is_far { 0.1 } else { 0.01 };
        match key {
            "Enter" => return Outcome { value: None, closes: true },
            "ArrowLeft" => self.saturation -= step,
            "ArrowRight" => self.saturation += step,
            "ArrowUp" => self.brightness += step,
            "ArrowDown" => self.brightness -= step,
            "PageUp" => self.hue = (self.hue + 10.0).rem_euclid(360.0),
            "PageDown" => self.hue = (self.hue - 10.0).rem_euclid(360.0),
            "Backspace" => {
                let mut typed = self.typed.take().unwrap_or_else(|| self.value());
                typed.pop();
                self.typed = Some(typed);
                return Outcome::default();
            }
            "#" => {
                self.typed = Some("#".to_owned());
                return Outcome::default();
            }
            _ if key.len() == 1 && key.as_bytes()[0].is_ascii_hexdigit() => {
                let mut typed = self.typed.take().filter(|typed| typed.len() < 7).unwrap_or_default();
                if typed.is_empty() {
                    typed.push('#');
                }
                typed += &key.to_ascii_lowercase();
                let color = read(&typed).filter(|_| typed.len() == 7);
                self.typed = Some(typed);
                let Some(color) = color else { return Outcome::default() };
                self.set(color);
                return self.give(false);
            }
            _ => return Outcome::default(),
        }
        self.typed = None;
        self.saturation = self.saturation.clamp(0.0, 1.0);
        self.brightness = self.brightness.clamp(0.0, 1.0);
        self.give(false)
    }

    /// Takes a pasted or a dictated color.
    pub fn write(&mut self, text: &str) -> Outcome {
        let Some(color) = read(text.trim()) else { return Outcome::default() };
        self.typed = None;
        self.set(color);
        self.give(false)
    }

    pub fn html(&self, theme: Theme) -> String {
        const STYLE: &str = "\
            body{background:var(--pane)}\
            .all{padding:12px}\
            .area{position:relative;height:140px;border-radius:8px}\
            .hue{position:relative;height:14px;border-radius:7px;margin:12px 0;background:linear-gradient(to right,\
                #f00,#ff0 16.67%,#0f0 33.33%,#0ff 50%,#00f 66.67%,#f0f 83.33%,#f00)}\
            .knob{position:absolute;width:12px;height:12px;margin:-8px;border:2px solid white;border-radius:8px;\
                box-shadow:0 0 2px rgb(0 0 0/60%),inset 0 0 2px rgb(0 0 0/40%)}\
            .hue .knob{top:7px}\
            .swatches{display:grid;grid-template-columns:repeat(7,1fr);gap:6px;margin-bottom:12px}\
            .swatch{height:24px;border-radius:6px;box-shadow:inset 0 0 0 1px rgb(128 128 128/45%)}\
            .foot{gap:8px}\
            .now{width:28px;height:28px;border-radius:8px;box-shadow:inset 0 0 0 1px rgb(128 128 128/45%)}\
            .code{flex:1;font-variant-numeric:tabular-nums}";
        let value = self.value();
        let mut html = theme.head(STYLE);
        let _ = write!(
            html,
            "<div class=all><div class=area id=field role=application aria-label='Color {value}' \
             style='background:linear-gradient(to top,#000,rgb(0 0 0/0%)),\
             linear-gradient(to right,#fff,rgb(255 255 255/0%)),hsl({:.1} 100% 50%)'>\
             <div class=knob style='left:{:.2}%;top:{:.2}%;background:{value}'></div></div>\
             <div class=hue id=hue role=slider aria-label=Hue aria-valuemin=0 aria-valuemax=360 \
             aria-valuenow={:.0}><div class=knob style='left:{:.2}%;background:hsl({:.1} 100% 50%)'></div></div>\
             <div class=swatches>",
            self.hue,
            self.saturation * 100.0,
            (1.0 - self.brightness) * 100.0,
            self.hue,
            self.hue / 3.6,
            self.hue
        );
        for (index, color) in self.swatches.iter().enumerate() {
            let color = super::escape(color);
            let _ = write!(
                html,
                "<div class=swatch id=swatch-{index} role=button aria-label='{color}' \
                 style='background:{color}'></div>"
            );
        }
        let typed = self.typed.as_deref();
        let caret = if typed.is_some() { "<span style='color:var(--accent)'>|</span>" } else { "" };
        let _ = write!(
            html,
            "</div><div class='row foot'><div class=now style='background:{value}'></div>\
             <div class=code>{}{caret}</div>\
             <div class='button main' id=done role=button>Done</div></div></div>",
            super::escape(typed.unwrap_or(&value))
        );
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_stay_the_same_when_read_and_written() {
        for color in SWATCHES.into_iter().chain(["#123456", "#fedcba", "#00ff80", "#ff00ff"]) {
            assert_eq!(Colors::new(color, std::iter::empty()).value(), color);
        }
    }

    #[test]
    fn colors_are_typed_and_pointed_at() {
        let mut colors = Colors::new("#000000", ["#123", "red;"].map(str::to_owned).into_iter());
        assert_eq!(colors.swatches, ["#123"]);
        for key in ["#", "3", "A", "7", "0", "f"] {
            assert_eq!(colors.key(key, false), Outcome::default());
        }
        assert_eq!(colors.key("0", false).value.as_deref(), Some("#3a70f0"));
        assert_eq!(colors.press("field", [1.0, 0.0]).value.as_deref().map(str::len), Some(7));
        colors.press("hue", [0.0, 0.0]);
        assert_eq!(colors.value(), "#ff0000");
        assert_eq!(colors.write(" #0f0 ").value.as_deref(), Some("#00ff00"));
    }
}
