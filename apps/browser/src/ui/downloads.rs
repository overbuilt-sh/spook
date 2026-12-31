//! What was downloaded: next to the button for it, and on a page of its own.

use super::{Html, Theme, escape, icon, icons};
use crate::commands::Command;
use crate::downloads::{Downloads, Item, Status, size};
use crate::pages::Whose;
use crate::tabs::name_of;
use crate::ui::Screen;

/// How many show next to the button.
const FEW: usize = 5;

const ROWS: &str = "\
    .file{height:48px;padding:0 10px;border-radius:9px;gap:12px}\
    .file:hover{background:var(--hover)}\
    .file.still:hover{background:none}\
    .file .icon:hover{background:var(--down)}\
    .kind{color:var(--dim);flex:none}\
    .kind.done{color:var(--accent)}\
    .about{flex:1;min-width:0}\
    .about .name{line-height:17px}\
    .state{font-size:11.5px;line-height:16px;color:var(--dim)}\
    .state.bad{color:var(--bad)}\
    .track{height:3px;border-radius:2px;background:var(--hover);margin-top:4px;overflow:hidden}\
    .part{height:3px;border-radius:2px;background:var(--accent)}\
    .none{padding:48px 0;text-align:center;color:var(--dim)}";

fn row(out: &mut Html, item: &Item) {
    let status = item.status();
    match &status {
        Status::Done(_) => out.start("row file", "", Command::OpenDownload(item.id)),
        _ => out.add("<div class='row file still'>"),
    };
    let done = if matches!(status, Status::Done(_)) { " done" } else { "" };
    out.add(&format!("<div class='kind{done}'>{}</div>", icon(icons::PAGE)));
    out.add("<div class=about><div class='name cut'>").say(&item.name).end();
    let received = item.received();
    let (class, text) = match &status {
        Status::Running => {
            let text = match item.size() {
                Some(all) => format!("{} of {}", size(received), size(all)),
                None => size(received),
            };
            ("", text)
        }
        Status::Done(_) => ("", format!("{} from {}", size(received), name_of(&item.url))),
        Status::Failed(error) => (" bad", format!("Failed: {error}")),
        Status::Stopped => ("", "Stopped".to_owned()),
    };
    out.add(&format!("<div class='state cut{class}'>{}</div>", escape(&text)));
    if let (Status::Running, Some(part)) = (&status, item.progress()) {
        out.add(&format!("<div class=track role=progressbar aria-valuenow={0:.0}><div class=part style='width:{0:.1}%'></div></div>",
            part * 100.0));
    }
    out.end();
    match status {
        Status::Running => out.icon(icons::CROSS, "Stop", Command::StopDownload(item.id)),
        Status::Done(_) => out.icon(icons::FOLDER, "Show in its folder", Command::ShowDownload(item.id)),
        _ => out,
    };
    out.end();
}

/// The newest ones, for the part next to the button.
pub fn few(out: &mut Html, theme: Theme, all: &Downloads, whose: Whose) {
    const STYLE: &str = "\
        body{background:var(--pane)} .few{padding:6px}\
        .foot{height:34px;border-radius:9px;padding:0 10px;color:var(--soft)}\
        .foot:hover,.foot.down{background:var(--hover);color:var(--text)}\
        .rule{height:1px;margin:5px 10px;background:var(--line)}";
    out.add(&theme.head(&format!("{ROWS}{STYLE}"))).add("<div class=few role=dialog aria-label=Downloads>");
    all.seen(whose).rev().take(FEW).for_each(|item| row(out, item));
    out.add("<div class=rule></div>");
    out.start("row foot", "", Command::Screen(Screen::Downloads)).add("Show all downloads").end().end();
}

/// The page with all of them.
pub fn page(out: &mut Html, theme: Theme, all: &Downloads, whose: Whose) {
    const OWN: &str = ".page .file{margin:0 -10px} .top .button{margin-left:auto}";
    out.add(&theme.head(&format!("{}{ROWS}{OWN}", super::PAGE)));
    out.add("<div class=page><div class='row top'><h1>Downloads</h1>");
    let mut seen = all.seen(whose).rev().peekable();
    let is_empty = seen.peek().is_none();
    if !is_empty {
        out.button("Clear list", "", Command::ClearDownloads);
    }
    out.end();
    seen.for_each(|item| row(out, item));
    if is_empty {
        let until = if whose == Whose::Private { ", until you close all private windows" } else { "" };
        out.add(&format!("<div class=none>Files that you download show up here{until}.</div>"));
    }
    out.end();
}
