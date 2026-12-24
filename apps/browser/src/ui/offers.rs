//! What a page suggests for a text, below its field.

use super::{Theme, escape};
use crate::ui::popup::Outcome;
use spook_engine::Offer;
use std::fmt::Write;

/// How many can be seen at once.
const ROWS: usize = 8;
const HEIGHT: f32 = 28.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Offers {
    offers: Vec<Offer>,
    /// The one that the arrow keys went to.
    chosen: Option<usize>,
    /// The first one that can be seen.
    first: usize,
    /// How far the wheel turned without moving a whole row.
    turned: f32,
    /// How wide the field is.
    field: f32,
}

impl Offers {
    pub fn new(offers: Vec<Offer>, field: f32) -> Self {
        Self { offers, chosen: None, first: 0, turned: 0.0, field }
    }

    pub fn width(&self) -> f32 {
        self.field.clamp(180.0, 480.0)
    }

    /// Whether a key is for the list and not for the text.
    pub fn takes(&self, key: &str) -> bool {
        matches!(key, "ArrowDown" | "ArrowUp" | "Escape") || key == "Enter" && self.chosen.is_some()
    }

    pub fn key(&mut self, key: &str) -> Outcome {
        let last = self.offers.len() - 1;
        let chosen = match (key, self.chosen) {
            ("Enter", Some(at)) => return self.give(at),
            // Beyond the ends is the text itself.
            ("ArrowDown", None) => Some(0),
            ("ArrowDown", Some(at)) => (at < last).then_some(at + 1),
            ("ArrowUp", None) => Some(last),
            ("ArrowUp", Some(at)) => at.checked_sub(1),
            _ => return Outcome::default(),
        };
        self.chosen = chosen;
        if let Some(at) = chosen {
            self.first = self.first.clamp((at + 1).saturating_sub(ROWS), at);
        }
        Outcome::default()
    }

    pub fn press(&mut self, id: &str) -> Outcome {
        match id.strip_prefix("offer-").and_then(|at| at.parse().ok()) {
            Some(at) => self.give(at),
            None => Outcome::default(),
        }
    }

    fn give(&self, at: usize) -> Outcome {
        let value = self.offers.get(at).map(|offer| offer.value.clone());
        Outcome { closes: value.is_some(), value }
    }

    pub fn scroll(&mut self, by: f32) {
        self.turned += by / HEIGHT;
        let rows = self.turned.trunc();
        self.turned -= rows;
        let last = self.offers.len().saturating_sub(ROWS);
        self.first = self.first.saturating_add_signed(rows as isize).min(last);
    }

    pub fn focused(&self) -> Option<String> {
        self.chosen.map(|at| format!("offer-{at}"))
    }

    pub fn html(&self, theme: Theme) -> String {
        const STYLE: &str = "\
            body{background:var(--pane)}\
            .all{position:relative;padding:5px}\
            .offer{display:flex;align-items:center;gap:12px;height:28px;padding:0 9px;border-radius:6px}\
            .offer:hover{background:var(--hover)}\
            .offer.chosen{background:var(--accent);color:white}\
            .offer.chosen .label{color:white}\
            .value{flex:1 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis}\
            .label{flex:0 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;color:var(--dim)}\
            .bar{position:absolute;right:2px;width:3px;border-radius:2px;background:var(--dim);opacity:.6}";
        let mut html = theme.head(STYLE);
        html += "<div class=all id=offers role=listbox aria-label=Suggestions>";
        let shown = self.offers.iter().enumerate().skip(self.first).take(ROWS);
        for (index, Offer { value, label }) in shown {
            let is_chosen = self.chosen == Some(index);
            let _ = write!(
                html,
                "<div class='offer{}' id=offer-{index} role=option aria-selected={is_chosen}>\
                 <div class=value>{}</div>",
                if is_chosen { " chosen" } else { "" },
                escape(value)
            );
            if label != value {
                let _ = write!(html, "<div class=label>{}</div>", escape(label));
            }
            html += "</div>";
        }
        let count = self.offers.len();
        if count > ROWS {
            let height = HEIGHT * ROWS as f32;
            let part = |rows: usize| height * rows as f32 / count as f32;
            let _ = write!(
                html,
                "<div class=bar style='top:{:.1}px;height:{:.1}px'></div>",
                5.0 + part(self.first),
                part(ROWS)
            );
        }
        html += "</div>";
        html
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_through_all_and_back_to_the_text() {
        let offer = |at: usize| Offer { value: format!("v{at}"), label: format!("Number {at}") };
        let mut offers = Offers::new((0..12).map(offer).collect(), 200.0);
        assert!(!offers.takes("Enter") && !offers.takes("a") && offers.takes("Escape"));
        (0..10).for_each(|_| _ = offers.key("ArrowDown"));
        assert_eq!((offers.chosen, offers.first), (Some(9), 2));
        assert!(offers.takes("Enter"));
        assert_eq!(offers.key("Enter"), Outcome { value: Some("v9".to_owned()), closes: true });
        (0..3).for_each(|_| _ = offers.key("ArrowDown"));
        assert_eq!(offers.chosen, None);
        offers.key("ArrowUp");
        assert_eq!(offers.focused().as_deref(), Some("offer-11"));
        offers.scroll(-1000.0);
        assert!(offers.html(Theme::Light).contains("offer-0 "));
        assert_eq!(offers.press("offer-0").value.as_deref(), Some("v0"));
    }
}
