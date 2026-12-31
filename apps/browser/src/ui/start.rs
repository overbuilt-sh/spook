//! The page of new tabs.

use super::{Html, LOGO, Theme, styles, tile};
use crate::commands::Command;
use crate::tabs::name_of;
use spook_engine::Url;

pub struct Look<'a> {
    pub is_private: bool,
    /// Where the user goes often.
    pub sites: &'a [Url],
    pub knows_risks: bool,
}

pub fn html(out: &mut Html, theme: Theme, look: &Look) {
    let (title, text) = if look.is_private {
        ("Private window", "Spook forgets what you do here once its private windows are closed.")
    } else {
        ("Where to?", "Search or type an address above.")
    };
    out.add(&theme.head(styles::START));
    out.add(&format!("<div class=start><div class=big>{LOGO}</div><h1>{title}</h1><p>{text}</p>"));
    if !look.sites.is_empty() {
        out.add("<div class=sites>");
        for url in look.sites {
            out.start("site", "role=link", Command::Go(url.clone())).add(&tile(None, Some(url), ""));
            out.add("<div class=cut>").say(name_of(url)).end().end();
        }
        out.end();
    }
    if !look.knows_risks {
        out.add(
            "<div class='row note'><p><b>Spook is an experiment.</b> Nobody has checked yet how safe it is, so \
             please do not type passwords here that matter to you.</p>",
        );
        out.button("I see", "", Command::KnowRisks).end();
    }
    out.end();
}
