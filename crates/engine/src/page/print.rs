//! Prints the page while it goes on being on the screen.

use super::{Page, Scripts};
use crate::Sheet;
use crate::view::View;
use spook_bindings::printing;
use spook_css::Viewport;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How often to look for pictures and fonts that only pages need.
const MAX_TRIES: usize = 3;
/// How long to wait for those, and for the page itself.
const PATIENCE: Duration = Duration::from_secs(60);
/// How long scripts have to prepare the page for paper.
const TO_PREPARE: Duration = Duration::from_millis(250);

/// Pages that were asked for, and are not there yet.
pub(super) struct Printing {
    paper: [f32; 2],
    asked: Instant,
    tries: usize,
}

impl Page {
    /// Draws the page as it is on paper of this size, unless it asks for
    /// another one. Waits for what is only needed for that. Hosts with an event
    /// loop use [`Self::start_printing`] instead.
    ///
    /// There are at most 1000 pages, and what does not fit on them is missing.
    pub fn print(&mut self, paper: [f32; 2]) -> Vec<Sheet> {
        self.tell_of_print(false);
        let mut has_to_wait = self.loading.is_some() || !self.shown.is_complete();
        let sheets = self.on_paper(paper, |page, view, is_watched| {
            let mut sheets = Vec::new();
            has_to_wait |= is_watched;
            for _ in 0..MAX_TRIES {
                if has_to_wait {
                    page.wait();
                }
                sheets = view.print(paper);
                if !view.is_loading() {
                    break;
                }
                has_to_wait = true;
            }
            sheets
        });
        self.tell_of_print(true);
        sheets
    }

    /// The same without waiting. The page goes on as usual until all is there
    /// that it needs, and [`Self::printed`] has the pages after some
    /// [`Self::poll`]. Only the last request counts.
    pub fn start_printing(&mut self, paper: [f32; 2]) {
        (self.printing, self.printed) = (Some(Printing { paper, asked: Instant::now(), tries: 0 }), None);
        self.signal.wake();
    }

    /// Takes the pages that were asked for, once they are there.
    pub fn printed(&mut self) -> Option<Vec<Sheet>> {
        self.printed.take()
    }

    pub(super) fn go_on_printing(&mut self) {
        // There is none while this runs, which can lead here again.
        let Some(mut printing) = self.printing.take() else { return };
        let end = printing.asked + PATIENCE;
        let is_late = Instant::now() >= end;
        let is_ready = self.loading.is_none() && self.shown.is_complete() && !self.shown.view.is_loading();
        if !is_ready && !is_late {
            self.shown.view.wake_at(end);
            self.printing = Some(printing);
            return;
        }
        self.tell_of_print(false);
        printing.tries += 1;
        let (sheets, is_loading) = self.on_paper(printing.paper, |page, view, is_watched| {
            if is_watched {
                let is_told = |page: &mut Page| {
                    page.shown.scripts.as_ref().is_none_or(|scripts| !scripts.world.has_view_changed())
                };
                page.run_until(TO_PREPARE, &mut |page| is_told(page));
            }
            (view.print(printing.paper), view.is_loading())
        });
        self.tell_of_print(true);
        if is_loading && !is_late && printing.tries < MAX_TRIES {
            self.printing = Some(printing);
        } else {
            self.printed = Some(sheets);
        }
        self.signal.wake();
    }

    /// Runs something while the page is as on paper, and told whether scripts
    /// may want to know. What was on the screen comes back afterwards.
    fn on_paper<T>(&mut self, paper: [f32; 2], run: impl FnOnce(&mut Self, &Rc<View>, bool) -> T) -> T {
        let screen = self.viewport;
        let view = self.shown.view.clone();
        let on_screen = view.put_away();
        view.window.set(Some([screen.width, screen.height]));
        // The right styles are only known once this is not a screen. Browsers
        // leave half an inch, and tell media queries about the rest.
        let [width, height] = paper.map(|side| (side - 96.0).max(1.0));
        view.viewport.set(Viewport { width, height, paper: Some([width, height]), ..screen });
        self.viewport = view.print_viewport(paper);
        view.viewport.set(self.viewport);
        view.follow_paper();
        let scripts = self.shown.scripts.as_ref();
        let is_watched = scripts.is_some_and(|scripts| scripts.world.watchers.is_any());
        let result = run(self, &view, is_watched);
        // Waiting may have led to another page.
        self.viewport = screen;
        self.shown.view.viewport.set(screen);
        view.viewport.set(screen);
        view.window.set(None);
        if let Some(on_screen) = on_screen {
            view.take_back(on_screen);
        }
        view.follow_paper();
        self.signal.wake();
        result
    }

    /// Lets scripts prepare the page for paper, and undo that afterwards.
    fn tell_of_print(&mut self, is_over: bool) {
        if let Some(Scripts { vm, world }) = &mut self.shown.scripts {
            printing(vm, world, is_over);
            self.after_scripts();
        }
    }
}
