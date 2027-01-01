//! What opens next to a control of a page: a calendar, colors, or what is wrong
//! with its value.

use super::calendar::Calendar;
use super::colors::{self, Colors};
use super::offers::Offers;
use super::{Theme, escape, icon, icons};

/// What something that the user did leads to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// What goes into the control.
    pub value: Option<String>,
    pub closes: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Popup {
    Calendar(Calendar),
    Colors(Colors),
    /// What fits to the text that the user types.
    Offers(Offers),
    /// Something is wrong, which the user reads while going on.
    Problem(String),
}

impl Popup {
    pub fn width(&self) -> f32 {
        match self {
            Self::Calendar(calendar) => calendar.width(),
            Self::Colors(_) => colors::WIDTH,
            Self::Offers(offers) => offers.width(),
            Self::Problem(_) => 300.0,
        }
    }

    /// Whether keys and the mouse are only for this.
    pub fn is_modal(&self) -> bool {
        !matches!(self, Self::Offers(_) | Self::Problem(_))
    }

    /// Whether a key is for this. The page gets the others.
    pub fn takes(&self, key: &str) -> bool {
        match self {
            Self::Offers(offers) => offers.takes(key),
            _ => self.is_modal(),
        }
    }

    /// Whether it is still there after the user typed something.
    pub fn stays(&self, key: &str) -> bool {
        matches!(self, Self::Offers(_)) && !matches!(key, "Tab" | "Enter")
    }

    /// Whether something is moved over with the button held.
    pub fn is_dragged(&self, id: &str) -> bool {
        matches!(self, Self::Colors(_)) && Colors::is_dragged(id)
    }

    /// The mouse is on an element, at a place in it from 0 to 1 each.
    pub fn press(&mut self, id: &str, at: [f32; 2]) -> Outcome {
        match self {
            Self::Calendar(calendar) => calendar.press(id),
            Self::Colors(colors) => colors.press(id, at),
            Self::Offers(offers) => offers.press(id),
            Self::Problem(_) => Outcome { value: None, closes: true },
        }
    }

    pub fn key(&mut self, key: &str, is_far: bool) -> Outcome {
        match self {
            _ if matches!(key, "Escape" | "Tab") => Outcome { value: None, closes: true },
            Self::Calendar(calendar) => calendar.key(key),
            Self::Colors(colors) => colors.key(key, is_far),
            Self::Offers(offers) => offers.key(key),
            Self::Problem(_) => Outcome::default(),
        }
    }

    /// Text was pasted or dictated.
    pub fn write(&mut self, text: &str) -> Outcome {
        match self {
            Self::Colors(colors) => colors.write(text),
            _ => Outcome::default(),
        }
    }

    /// The element that the keys are on.
    pub fn focused(&self) -> Option<String> {
        match self {
            Self::Calendar(calendar) => Some(calendar.focused()),
            Self::Colors(_) => Some("field".to_owned()),
            Self::Offers(offers) => offers.focused(),
            Self::Problem(_) => None,
        }
    }

    pub fn html(&self, theme: Theme) -> String {
        match self {
            Self::Calendar(calendar) => calendar.html(theme),
            Self::Colors(colors) => colors.html(theme),
            Self::Offers(offers) => offers.html(theme),
            Self::Problem(message) => {
                const STYLE: &str = "\
                    body{background:var(--pane)}\
                    .row{gap:9px;padding:9px 12px;align-items:flex-start}\
                    svg{flex:none;color:var(--warn);margin-top:1px}\
                    .said{white-space:pre-line;overflow-wrap:anywhere;min-width:0}";
                format!(
                    "{}<div class=row role=alert>{}<div class=said>{}</div></div>",
                    theme.head(STYLE),
                    icon(icons::WARNING),
                    message.lines().map(escape).collect::<Vec<_>>().join("\n")
                )
            }
        }
    }
}
