//! Style sheets that were parsed before. The pages of a site mostly share theirs.

use crate::network::Network;
use crate::sheets::StyleText;
use spook_css::{Stylesheet, parse_stylesheet_at};
use spook_net::Place;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

/// Smaller ones are parsed faster than found.
const MIN_LENGTH: usize = 4 << 10;
/// How much text there may be in all of them.
const MAX_LENGTH: usize = 8 << 20;

struct Known {
    /// Sites could find out what others have loaded, so each has its own.
    place: Place,
    text: StyleText,
    sheet: Rc<Stylesheet>,
    /// The addresses in there.
    mentions: Vec<String>,
}

/// The last ones were used last.
#[derive(Default)]
pub struct ParsedSheets(RefCell<VecDeque<Known>>);

impl ParsedSheets {
    pub fn clear(&self) {
        self.0.take();
    }

    /// Parses a style sheet, unless it is known.
    pub fn parse(&self, text: &StyleText, network: &Network) -> Rc<Stylesheet> {
        let length = text.css.len();
        let is_kept = network.place.top.is_some() && (MIN_LENGTH..=MAX_LENGTH).contains(&length);
        let mut all = self.0.borrow_mut();
        let is_it = |known: &Known| known.text == *text && known.place == network.place;
        let known = match all.iter().position(is_it).filter(|_| is_kept).and_then(|at| all.remove(at)) {
            Some(known) => known,
            None => parse(text, network),
        };
        if let Some((referrer, policy)) = &text.referrer {
            known.mentions.iter().for_each(|address| network.mentioned(address, referrer, *policy));
        }
        let sheet = known.sheet.clone();
        if is_kept {
            all.push_back(known);
            let mut length: usize = all.iter().map(|known| known.text.css.len()).sum();
            while length > MAX_LENGTH {
                length -= all.pop_front().map_or(length, |known| known.text.css.len());
            }
        }
        sheet
    }
}

fn parse(text: &StyleText, network: &Network) -> Known {
    let mentions = RefCell::new(Vec::new());
    let absolute = |address: &str| {
        let address = text.base.as_ref()?.join(address).ok()?.to_string();
        if text.referrer.is_some() {
            mentions.borrow_mut().push(address.clone());
        }
        Some(address)
    };
    let sheet = Rc::new(parse_stylesheet_at(&text.css, &absolute));
    Known { place: network.place.clone(), text: text.clone(), sheet, mentions: mentions.take() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_net::Url;
    use spook_net::policies::ReferrerPolicy;

    #[test]
    fn sites_only_share_with_themselves() {
        let all = ParsedSheets::default();
        let url = |text: &str| Url::parse(text).unwrap();
        let session = crate::network::Session::default();
        let of = |page: &str| Network::new(&session).at(Place::top(&url(page)));
        let text = |base: &str| StyleText {
            css: format!("a {{ background: url(b.png) }} /* {} */", "x".repeat(MIN_LENGTH)),
            base: Some(url(base)),
            referrer: Some((url(base), ReferrerPolicy::NoReferrer)),
            is_readable: true,
        };
        let count = || all.0.borrow().len();
        let sheet = text("https://c.org/a.css");
        for page in ["https://a.org/", "https://a.org/other"] {
            let network = of(page);
            assert_eq!(all.parse(&sheet, &network).rule_count(), 1);
            assert_eq!(count(), 1);
            // What it mentions is known to each page.
            let request = network.request_of_style(url("https://c.org/b.png"));
            assert_eq!(request.referrer, sheet.base);
        }
        all.parse(&sheet, &of("https://b.org/"));
        assert_eq!(count(), 2);
        // The same text means something else elsewhere.
        all.parse(&text("https://c.org/d/a.css"), &of("https://a.org/"));
        assert_eq!(count(), 3);
        let large = StyleText { css: " ".repeat(MAX_LENGTH - 1), ..sheet };
        all.parse(&large, &of("https://a.org/"));
        assert_eq!(count(), 1);
    }
}
