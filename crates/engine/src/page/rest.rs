//! Giving memory back while nobody uses the page.

use super::{Page, Scripts};
use crate::timing::{Stage, measure};
use std::time::{Duration, Instant};

/// How long a page has to stand still before.
const STILL: Duration = Duration::from_secs(1);

impl Page {
    /// From when on [`Self::tidy_up`] is worth it, if it is at all.
    pub fn tidies_at(&self) -> Option<Instant> {
        let vm = &self.shown.scripts.as_ref()?.vm;
        let is_worth_it = !self.shown.is_tidy || vm.has_much_new();
        let is_moving = !self.tabs.is_hidden.get() && self.shown.view.next_motion().is_some();
        if !is_worth_it || is_moving || self.loading.is_some() || !self.shown.is_complete() {
            return None;
        }
        let last = self.shown.last_frame.as_ref().map_or(self.shown.started, |(time, _)| *time);
        Some(last + STILL)
    }

    /// Frees what scripts do not need anymore, as they may not allocate enough
    /// to have that done for a long time. All of it is one pause, of 100 ms and
    /// more for large pages, so this is for when the user does nothing.
    pub fn tidy_up(&mut self) {
        let Some(Scripts { vm, .. }) = &mut self.shown.scripts else { return };
        measure(Stage::Script, || vm.collect_at_rest());
        self.shown.is_tidy = true;
    }
}
