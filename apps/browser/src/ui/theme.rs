//! Colors and what else all parts of the interface have in common.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Light,
    Dark,
    /// With more contrast.
    SharpLight,
    SharpDark,
}

type Color = [u8; 3];

impl Theme {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::SharpDark)
    }

    /// The same with more contrast.
    pub fn sharp(self) -> Self {
        if self.is_dark() { Self::SharpDark } else { Self::SharpLight }
    }

    /// What is around the page.
    pub fn chrome(self) -> Color {
        if self.is_dark() { [0x1b, 0x1b, 0x1e] } else { [0xf8, 0xf8, 0xfa] }
    }

    /// The part of the window that holds the page.
    pub fn pane(self) -> Color {
        if self.is_dark() { [0x25, 0x25, 0x29] } else { [0xff, 0xff, 0xff] }
    }

    pub fn border(self) -> Color {
        match self {
            Self::Light => [0xe3, 0xe3, 0xe7],
            Self::Dark => [0x38, 0x38, 0x3e],
            Self::SharpLight => [0x6e, 0x6e, 0x76],
            Self::SharpDark => [0x9a, 0x9a, 0xa4],
        }
    }

    pub fn accent(self) -> Color {
        match self {
            Self::Light => [0x7c, 0x5c, 0xff],
            Self::Dark => [0xa4, 0x8b, 0xff],
            Self::SharpLight => [0x4a, 0x26, 0xd9],
            Self::SharpDark => [0xc9, 0xba, 0xff],
        }
    }

    pub fn shadow(self) -> f32 {
        if self.is_dark() { 0.3 } else { 0.06 }
    }

    fn variables(self) -> &'static str {
        if self.is_dark() {
            "--chrome:#1b1b1e;--pane:#252529;--line:#38383e;--text:#ededf0;--soft:#b9b9c1;--dim:#92929b;\
             --off:#54545b;--track:#26262b;--active:#3a3a41;--active-line:#4a4a52;--hover:#34343a;--down:#414149;\
             --field:#303036;--field-hover:#37373e;--accent:#a48bff;--on-accent:#1b1b1e;--mark:#4d3f8a;--warn:#f0a35e;--bad:#ff8a80"
        } else {
            "--chrome:#f8f8fa;--pane:#ffffff;--line:#e3e3e7;--text:#1d1d1f;--soft:#55555b;--dim:#73737a;\
             --off:#c6c6cb;--track:#eeeef1;--active:#ffffff;--active-line:#d9dbe0;--hover:#e9e9ed;--down:#dedee3;\
             --field:#f2f2f5;--field-hover:#ebebef;--accent:#7c5cff;--on-accent:#ffffff;--mark:#dcd2ff;--warn:#a65a00;--bad:#c4302b"
        }
    }

    /// What is different with more contrast: texts have at least 7:1 to what is
    /// behind them, and lines and the caret 3:1.
    fn sharper(self) -> &'static str {
        match self {
            Self::Light | Self::Dark => "",
            Self::SharpLight => {
                "--line:#6e6e76;--text:#000000;--soft:#2c2c30;--dim:#3f3f45;--off:#76767e;--active-line:#55555b;\
                 --field:#ffffff;--field-hover:#f2f2f5;--accent:#4a26d9;--warn:#6b3a00;--bad:#8f1713;\
                 --edge:#6e6e76"
            }
            Self::SharpDark => {
                "--line:#9a9aa4;--text:#ffffff;--soft:#e8e8ec;--dim:#d2d2d9;--off:#8c8c96;--active-line:#b9b9c1;\
                 --field:#1b1b1e;--field-hover:#252529;--accent:#c9baff;--warn:#ffc48f;--bad:#ffb8b2;\
                 --edge:#9a9aa4"
            }
        }
    }

    /// The start of every part.
    pub fn head(self, own: &str) -> String {
        format!("<style>:root{{{};{}}}{SHARED}{own}</style>", self.variables(), self.sharper())
    }
}

const SHARED: &str = include_str!("styles/shared.css");
