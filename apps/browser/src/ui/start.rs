//! The page of new tabs.

use super::{Html, LOGO, Theme, tile};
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
    const STYLE: &str = "\
        body{background:var(--pane);white-space:normal}\
        .start{margin:16vh auto 0;max-width:600px;padding:0 20px;text-align:center;color:var(--dim)}\
        .big svg{width:76px;height:76px;margin:0 auto}\
        h1{font-size:15px;line-height:22px;font-weight:600;color:var(--text);margin:18px 0 4px}\
        p{margin:0;line-height:20px}\
        .sites{display:flex;flex-wrap:wrap;justify-content:center;gap:6px;margin-top:34px}\
        .site{width:128px;box-sizing:border-box;padding:16px 10px 12px;border-radius:12px;color:var(--soft);\
              font-size:12px}\
        .site:hover{background:var(--hover);color:var(--text)}\
        .site.down{background:var(--down)}\
        .site .tile{width:40px;height:40px;margin:0 auto 10px}\
        .site .letter{border-radius:11px;font-size:18px;line-height:40px}\
        .note{margin:40px auto 24px;max-width:470px;box-sizing:border-box;border:1px solid var(--line);\
              border-radius:12px;padding:14px 16px;gap:16px;text-align:left}\
        .note p{font-size:12px;line-height:18px;color:var(--soft)}\
        .note b{color:var(--text);font-weight:600}";
    let (title, text) = if look.is_private {
        ("Private window", "Spook forgets what you do here once its private windows are closed.")
    } else {
        ("Where to?", "Search or type an address above.")
    };
    out.add(&theme.head(STYLE));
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
