//! The bar that searches in a page.

use super::{Html, Theme, icons, styles};
use crate::browser::Field;
use crate::commands::Command;
use spook_engine::Finding;

pub const HEIGHT: f32 = 44.0;
/// The room for the count, at the end of the field.
pub const COUNT: f32 = 72.0;

/// `finding` is there once the page has looked.
pub fn html(out: &mut Html, theme: Theme, query: &str, finding: Option<Finding>) {
    let count = match finding.filter(|_| !query.is_empty()) {
        None => String::new(),
        Some(Finding { count: 0, .. }) => "<div class='count none' role=status>None</div>".to_owned(),
        Some(Finding { place, count }) => format!("<div class=count role=status>{place} of {count}</div>"),
    };
    let can_step = finding.is_some_and(|finding| finding.count > 0);
    out.add(&theme.head(styles::FIND)).add("<div class='row find' role=search aria-label='Find in page'>");
    out.field_with(Field::Find, query, "Find in page", &count);
    let steps = [(icons::UP, "Previous", Command::FindPrevious), (icons::DOWN, "Next", Command::FindNext)];
    for (icon, label, command) in steps {
        if can_step {
            out.icon(icon, label, command);
        } else {
            out.add(&format!("<div class='icon off' role=button aria-label={label} aria-disabled=true>"));
            out.add(&super::icon(icon)).end();
        }
    }
    out.icon(icons::CROSS, "Close", Command::CloseFind).end();
}
