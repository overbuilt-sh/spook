//! The bar that searches in a page.

use super::{Html, Theme, icons};
use crate::browser::Field;
use crate::commands::Command;
use spook_engine::Finding;

pub const HEIGHT: f32 = 44.0;
/// The room for the count, at the end of the field.
pub const COUNT: f32 = 72.0;

const STYLE: &str = "\
    body{background:var(--pane)}\
    .find{height:44px;padding:0 7px 0 8px;gap:2px;box-sizing:border-box}\
    .input{flex:1;min-width:0;margin-right:4px}\
    .count{flex:none;margin-left:8px;line-height:26px;font-size:12px;color:var(--dim)}\
    .count.none{color:var(--bad)}";

/// `finding` is there once the page has looked.
pub fn html(out: &mut Html, theme: Theme, query: &str, finding: Option<Finding>) {
    let count = match finding.filter(|_| !query.is_empty()) {
        None => String::new(),
        Some(Finding { count: 0, .. }) => "<div class='count none'>None</div>".to_owned(),
        Some(Finding { place, count }) => format!("<div class=count>{place} of {count}</div>"),
    };
    let can_step = finding.is_some_and(|finding| finding.count > 0);
    out.add(&theme.head(STYLE)).add("<div class='row find'>");
    out.field_with(Field::Find, query, "Find in page", &count);
    for (icon, command) in [(icons::UP, Command::FindPrevious), (icons::DOWN, Command::FindNext)] {
        if can_step {
            out.icon(icon, command);
        } else {
            out.add("<div class='icon off'>").add(&super::icon(icon)).end();
        }
    }
    out.icon(icons::CROSS, Command::CloseFind).end();
}
