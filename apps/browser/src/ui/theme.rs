//! Colors and what else all parts of the interface have in common.

use super::styles;
use std::fmt::Display;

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

    /// The start of every part.
    pub fn head(self, own: impl Display) -> String {
        let colors = if self.is_dark() { styles::DARK } else { styles::LIGHT };
        // What is different with more contrast: texts have at least 7:1 to what is behind them, and lines and the caret
        // 3:1.
        let sharper: &dyn Display = match self {
            Self::Light | Self::Dark => &"",
            Self::SharpLight => &styles::SHARP_LIGHT,
            Self::SharpDark => &styles::SHARP_DARK,
        };
        format!("<style>{colors}{sharper}{}{own}</style>", styles::SHARED)
    }
}
