//! Where windows were, for going back and forward: <https://html.spec.whatwg.org/multipage/browsing-the-web.html#session-history>
//!
//! A page and all of its frames share one history. Each step in it is a change
//! of one of them, and every window has the entry of the last step that was
//! about it. The host has the steps of the page itself, as they outlive it.

use super::filled::{Filled, filled};
use super::navigable::{self, Navigable, Trip};
use super::script::ReadyState;
use super::{history, navigation};
use crate::embedder::{Entry, Kind, Made, Navigation, Past, State};
use crate::webidl::Cx;
use crate::window::{Origin, Window};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many steps a history has at most. The standard has no limit, but all
/// browsers have this one. What is older goes.
pub const MAX_STEPS: usize = 50;

/// The entries of one window.
#[derive(Default)]
pub struct Entries {
    pub all: RefCell<Vec<Entry>>,
    /// Which one it shows.
    pub at: Cell<usize>,
    /// The steps of a window that a script opened, and the current one.
    steps: RefCell<(Vec<u64>, usize)>,
    /// Steps of frames in documents that it no longer shows. They still count,
    /// until this window goes away or the history does without them.
    left: RefCell<Vec<u64>>,
    /// One snapshot per discarded child document, even if it had several entries.
    edits: RefCell<Vec<Edits>>,
}

/// These stay in the navigable, out of the entries copied for scripts and the host.
pub(super) struct Edits {
    document: u64,
    /// Where the markup was loaded from, before any History API changes.
    address: String,
    pub origin: url::Origin,
    pub controls: Vec<Filled>,
}

impl Edits {
    fn fits(&self, entry: &Entry) -> bool {
        entry.document == self.document
            && entry.origin == self.origin
            && self.address == entry.url[..url::Position::AfterQuery]
    }
}

/// How a new document gets its entry.
#[derive(Clone, Debug, Default)]
pub struct Coming {
    pub kind: Kind,
    /// What `navigation` stores with it.
    pub own: Option<State>,
    /// For a page, whose host knows its entries.
    pub past: Option<Past>,
    pub made: Option<Rc<Made>>,
}

impl Entries {
    pub fn current(&self) -> Option<Entry> {
        self.all.borrow().get(self.at.get()).cloned()
    }

    /// What a document that was shown before was made with.
    pub fn made(&self, kind: &Kind) -> Option<Rc<Made>> {
        let all = self.all.borrow();
        let entry = match kind {
            Kind::Traverse(id) => all.iter().find(|entry| entry.id == *id),
            Kind::Reload => all.get(self.at.get()),
            Kind::New | Kind::Replace => None,
        };
        entry?.made.clone()
    }

    /// Forgets what is over before a step.
    fn forget_before(&self, step: u64) {
        self.left.borrow_mut().retain(|left| *left >= step);
        let mut all = self.all.borrow_mut();
        let over = all.iter().filter(|entry| entry.step <= step).count().saturating_sub(1);
        let over = over.min(self.at.get());
        if over != 0 {
            all.drain(..over);
            self.at.set(self.at.get() - over);
            self.prune_edits(&all);
        }
    }

    /// The steps that this window added to those of the page. A frame starts
    /// on one that was there.
    fn added(&self) -> Vec<u64> {
        let all = self.all.borrow();
        all.iter().skip(1).map(|entry| entry.step).chain(self.left.borrow().iter().copied()).collect()
    }

    /// The host handles the main page. A child loses its document as soon as
    /// another one arrives, so take its edits before sending pagehide.
    pub(super) fn snapshot(&self, cx: &Cx, window: &Window, kind: &Kind) -> Option<Edits> {
        if *kind == Kind::Reload || !window.scripts.can_restore_edits.get() {
            return None;
        }
        if *kind == Kind::Replace {
            let at = self.at.get();
            let survives = |(i, entry): (usize, &Entry)| i != at && entry.document == window.serial;
            if !self.all.borrow().iter().enumerate().any(survives) {
                return None;
            }
        }
        let root = window.document.get();
        if cx.world.info(root).ready.get() != ReadyState::Complete {
            return None;
        }
        let controls = filled(&cx.world.document.borrow(), root);
        if controls.is_empty() {
            return None;
        }
        let address = window.address[..url::Position::AfterQuery].to_owned();
        Some(Edits { document: window.serial, address, origin: window.origin.clone(), controls })
    }

    /// Unload handlers and the commit itself can change which entries survive.
    pub(super) fn remember(&self, edits: Edits) {
        if self.all.borrow().iter().any(|entry| edits.fits(entry)) {
            self.edits.borrow_mut().push(edits);
        }
    }

    fn prune_edits(&self, all: &[Entry]) {
        self.edits.borrow_mut().retain(|edits| all.iter().any(|entry| edits.fits(entry)));
    }

    /// Take the old document's snapshot before commit assigns the new serial
    /// to all its entries. A redirect to another address discards it too.
    pub(super) fn take_edits(&self, source: &Origin) -> Option<Edits> {
        let Kind::Traverse(id) = &source.coming.kind else { return None };
        let mut saved = self.edits.borrow_mut();
        if saved.is_empty() {
            return None;
        }
        let all = self.all.borrow();
        let entry = all.iter().find(|entry| entry.id == *id)?;
        let at = saved.iter().position(|edits| edits.document == entry.document)?;
        let edits = saved.swap_remove(at);
        let direct = source.load.as_ref().is_none_or(|load| load.is_direct);
        (direct && entry.url == source.url && edits.fits(entry)).then_some(edits)
    }

    pub(super) fn forget_edits(&self) {
        self.edits.take();
    }

    /// The place of the entry with an ID.
    fn place_of(&self, id: &str) -> Option<usize> {
        self.all.borrow().iter().position(|entry| entry.id == id)
    }
}

/// A number that no other document has, in any page.
pub fn next_serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn is_page(cx: &Cx, top: &Rc<Navigable>) -> bool {
    Rc::ptr_eq(top, &cx.world.main())
}

/// The step that a page or an opened window is at, with all of its frames.
fn step_of(cx: &Cx, top: &Rc<Navigable>) -> u64 {
    if is_page(cx, top) {
        return cx.world.step.get();
    }
    let steps = top.entries.steps.borrow();
    steps.0.get(steps.1).copied().unwrap_or(0)
}

/// How many steps there are, for `history.length`.
pub fn length(cx: &Cx, navigable: &Rc<Navigable>) -> usize {
    let top = navigable.top();
    if is_page(cx, &top) {
        return cx.world.embedder.history_length();
    }
    top.entries.steps.borrow().0.len().max(1)
}

/// The windows of a page, itself first.
fn all_in(cx: &Cx, top: &Rc<Navigable>) -> Vec<Rc<Navigable>> {
    let all = cx.world.navigables.borrow();
    let mut inside: Vec<_> = all.iter().filter(|other| Rc::ptr_eq(&other.top(), top)).cloned().collect();
    inside.sort_by_key(|navigable| navigable.around().count());
    inside
}

fn known_steps(inside: &[Rc<Navigable>]) -> Vec<u64> {
    let mut steps = Vec::new();
    for navigable in inside {
        steps.extend(navigable.entries.all.borrow().iter().map(|entry| entry.step));
        steps.extend(navigable.entries.left.borrow().iter());
    }
    steps.sort_unstable();
    steps.dedup();
    steps
}

/// A frame goes away, with all that is inside. Only the entries after the
/// first one added steps to the joint history. Keep step numbers stable for
/// other documents.
///
/// If that is because the document around it does, the steps stay with the
/// entry of that document:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#document-state-nested-histories>
pub(super) fn discard_frame(cx: &Cx, frame: &Rc<Navigable>) {
    let top = frame.top();
    if frame.is_top() || top.is_closed.get() {
        return;
    }
    let inside = all_in(cx, &top);
    let is_removed = |other: &&Rc<Navigable>| {
        Rc::ptr_eq(other, frame) || other.around().any(|around| Rc::ptr_eq(&around, frame))
    };
    let mut steps: Vec<_> =
        inside.iter().filter(is_removed).flat_map(|removed| removed.entries.added()).collect();
    if steps.is_empty() {
        return;
    }
    let around = frame.around().next();
    if let Some(around) = around.filter(|n| n.window().is_some_and(|window| window.is_leaving.get())) {
        around.entries.left.borrow_mut().extend(steps);
        return;
    }
    steps.sort_unstable();
    steps.dedup();
    let current = step_of(cx, &top);
    let mut live = known_steps(&inside);
    live.retain(|step| steps.binary_search(step).is_err());
    let previous = |step| {
        let end = live.partition_point(|&known| known <= step);
        live[..end].last().copied().unwrap_or(step)
    };
    // A sibling may have been inserted while the removed frame was current.
    for other in &inside {
        if let Some(first) = other.entries.all.borrow_mut().first_mut() {
            first.step = previous(first.step);
        }
    }
    if is_page(cx, &top) {
        cx.world.step.set(previous(current));
        cx.world.embedder.navigate(Navigation::ForgetInside { steps, current });
    } else {
        let mut joint = top.entries.steps.borrow_mut();
        joint.0.retain(|step| steps.binary_search(step).is_err());
        joint.1 = joint.0.partition_point(|&step| step <= current).saturating_sub(1);
    }
}

/// Gives a new document its entry. Nobody was at the one before if that only
/// belonged to the empty document that windows start with.
pub fn enter(cx: &mut Cx, window: &Rc<Window>, coming: Coming, was_blank: bool) {
    let (navigable, Coming { kind, own, past, made }) = (&window.navigable, coming);
    let from = match past {
        Some(Past { entries, at, step, from }) => {
            cx.world.step.set(step);
            navigable.entries.at.set(at);
            let mut entries = entries;
            if let Some(entry) = entries.get_mut(at) {
                entry.origin.clone_from(&window.origin);
            }
            navigable.entries.all.replace(entries);
            from
        }
        None => {
            let from = navigable.entries.current().filter(|_| !was_blank);
            let info = cx.world.info(window.document.get());
            let entry = Entry {
                origin: window.origin.clone(),
                own,
                made,
                referrer_policy: info.policies().referrer(),
                ..Entry::new(info.url.borrow().clone(), window.serial)
            };
            commit(cx, navigable, &kind, entry);
            from
        }
    };
    if let Some(entry) = navigable.entries.current() {
        *cx.world.info(window.document.get()).state.borrow_mut() = entry.state.clone();
        navigation::began(window, &kind, from, entry);
    }
}

/// Adds or replaces the entry of a window: `entry` has everything but its step.
/// Returns what it became.
pub fn commit(cx: &mut Cx, navigable: &Rc<Navigable>, kind: &Kind, mut entry: Entry) -> Entry {
    let (top, entries) = (navigable.top(), &navigable.entries);
    let now = step_of(cx, &top);
    let is_empty = entries.all.borrow().is_empty();
    let is_new = *kind == Kind::New && !is_empty;
    let place = match kind {
        Kind::New if is_new => {
            // What was ahead is gone, in all windows.
            let inside = all_in(cx, &top);
            let observed: Vec<_> = inside
                .iter()
                .filter(|other| !Rc::ptr_eq(other, navigable))
                .filter_map(|other| {
                    let window = other.window()?;
                    let before = navigation::observed(&window);
                    (!before.is_empty()).then_some((window, before))
                })
                .collect();
            for other in &inside {
                let kept = if Rc::ptr_eq(other, navigable) { entries.at.get() + 1 } else { usize::MAX };
                let mut all = other.entries.all.borrow_mut();
                let shown =
                    all.iter().filter(|entry| entry.step <= now).count().max(other.entries.at.get() + 1);
                let count = shown.min(kept);
                if count < all.len() {
                    all.truncate(count);
                    other.entries.prune_edits(&all);
                }
                other.entries.left.borrow_mut().retain(|step| *step <= now);
            }
            entry.step = now + 1;
            if is_page(cx, &top) {
                cx.world.step.set(entry.step);
            } else {
                let mut steps = top.entries.steps.borrow_mut();
                let at = steps.1;
                steps.0.truncate(at + 1);
                steps.0.push(entry.step);
                let over = steps.0.len().saturating_sub(MAX_STEPS);
                steps.0.drain(..over);
                steps.1 = at + 1 - over;
            }
            // Discarded frames can leave gaps between consecutive steps.
            let used = known_steps(&inside);
            let oldest = used.get((used.len() + 1).saturating_sub(MAX_STEPS)).copied().unwrap_or(0);
            for other in &inside {
                other.entries.forget_before(oldest);
            }
            for (window, before) in observed {
                navigation::forget(cx, &window, &before);
            }
            entries.at.get() + 1
        }
        Kind::Traverse(id) => entries.place_of(id).unwrap_or(entries.at.get()),
        _ => entries.at.get(),
    };
    let mut all = entries.all.borrow_mut();
    if let Some(old) = all.get(place).cloned() {
        entry.step = old.step;
        if entry.origin == old.origin {
            entry.key.clone_from(&old.key);
        }
        if entry.origin == old.origin && matches!(kind, Kind::Traverse(_) | Kind::Reload) {
            // Other entries of the same document now mean the new one.
            for other in all.iter_mut().filter(|other| other.document == old.document) {
                other.document = entry.document;
            }
            (entry.id, entry.state) = (old.id, old.state);
            entry.manual_scroll = old.manual_scroll;
            entry.own = entry.own.or(old.own);
        }
        all[place] = entry.clone();
    } else {
        if is_empty {
            entry.step = now;
            if !is_page(cx, &top) && Rc::ptr_eq(navigable, &top) {
                *entries.steps.borrow_mut() = (vec![now], 0);
            }
        }
        all.push(entry.clone());
    }
    entries.at.set(place.min(all.len() - 1));
    drop(all);
    if is_new && is_page(cx, &top) && !Rc::ptr_eq(navigable, &top) {
        cx.world.embedder.navigate(Navigation::Inside { step: entry.step });
    }
    entry
}

/// The step that is some steps away from now, if the page knows it.
fn known_step(cx: &Cx, top: &Rc<Navigable>, by: i32) -> Option<u64> {
    let steps = known_steps(&all_in(cx, top));
    let now = step_of(cx, top);
    let at = steps.iter().rposition(|step| *step <= now)?;
    steps.get(at.checked_add_signed(isize::try_from(by).ok()?)?).copied()
}

/// Whether a window is in no sandbox that keeps it from changing what others
/// show, as going to a step would.
fn lets_out(cx: &Cx, source: &Rc<Window>, top: &Rc<Navigable>, step: u64) -> bool {
    source.sandbox.is_open()
        || all_in(cx, top).iter().all(|navigable| {
            let place = navigable.entries.all.borrow().iter().rposition(|entry| entry.step <= step);
            place.is_none_or(|place| place == navigable.entries.at.get())
                || navigable::may_navigate(source, navigable, None)
        })
}

/// Goes some steps back or forward:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#traverse-the-history-by-a-delta>
pub fn traverse_by(cx: &mut Cx, navigable: &Rc<Navigable>, by: i32) {
    let (top, source) = (navigable.top(), cx.window());
    // What is about to be left can no longer choose where to go.
    if source.is_unloading() {
        return;
    }
    if is_page(cx, &top) {
        if !source.sandbox.is_open() {
            let target = known_step(cx, &top, by);
            if !target.is_some_and(|step| lets_out(cx, &source, &top, step)) {
                return;
            }
        }
        return cx.world.embedder.navigate(Navigation::Traverse(by));
    }
    queue_traversal(cx, navigable, move |cx| {
        let target = {
            let steps = top.entries.steps.borrow();
            let place = isize::try_from(by).ok().and_then(|by| steps.1.checked_add_signed(by));
            place.and_then(|place| Some((place, *steps.0.get(place)?)))
        };
        if let Some((_, step)) = target.filter(|_| !top.is_closed.get())
            && lets_out(cx, &source, &top, step)
        {
            go_to(cx, &top, step);
        }
    });
}

/// Goes back or forward in a task. What an earlier traversal queued, such as
/// `hashchange`, comes before that, even if its listeners asked for this one.
/// The host sees to that for the page itself.
pub fn queue_traversal(cx: &Cx, navigable: &Rc<Navigable>, run: impl FnOnce(&mut Cx) + 'static) {
    let world = &cx.world;
    if is_page(cx, &navigable.top()) {
        return world.queue_for(None, Vec::new(), move |cx, _| run(cx));
    }
    world.queue_for(None, Vec::new(), move |cx, _| {
        cx.world.queue_for(None, Vec::new(), move |cx, _| run(cx));
    });
}

/// Why a window cannot go to one of its entries.
pub enum Blocked {
    Missing,
    /// It would move something else, which its sandbox does not allow.
    Sandbox,
}

/// Takes a window to its entry with a key, by as few steps as possible.
pub fn traverse_to(cx: &mut Cx, window: &Rc<Window>, key: &str) -> Result<(), Blocked> {
    let navigable = &window.navigable;
    let top = navigable.top();
    let (at, is_exact) = {
        let all = navigable.entries.all.borrow();
        let place = all.iter().position(|entry| entry.key == key).ok_or(Blocked::Missing)?;
        // Going back, the last step at which this window was there is nearest.
        let next = all.get(place + 1).map(|next| next.step);
        next.filter(|_| place < navigable.entries.at.get())
            .map_or((all[place].step, true), |next| (next, false))
    };
    let steps = match is_page(cx, &top) {
        true => known_steps(&all_in(cx, &top)),
        false => top.entries.steps.borrow().0.clone(),
    };
    let step = match is_exact {
        true => steps.iter().find(|step| **step >= at),
        false => steps.iter().rfind(|step| **step < at),
    };
    if step.is_some_and(|step| !lets_out(cx, window, &top, *step)) {
        return Err(Blocked::Sandbox);
    }
    if is_page(cx, &top) {
        let is_own = Rc::ptr_eq(navigable, &top);
        let target = if is_own {
            Navigation::TraverseTo(key.to_owned())
        } else {
            Navigation::TraverseToStep { step: at, before: !is_exact }
        };
        cx.world.embedder.navigate(target);
        return Ok(());
    }
    go_to(cx, &top, *step.ok_or(Blocked::Missing)?);
    Ok(())
}

/// Something kept a page and its frames from going to a step. Scripts that asked
/// for that hear of it, unless whatever intercepted it still thinks about it.
pub fn refused(cx: &mut Cx, top: &Rc<Navigable>, step: u64) {
    if top.window().is_some_and(|window| navigation::holds_traversal(&window)) {
        return;
    }
    for navigable in all_in(cx, top) {
        let key = {
            let all = navigable.entries.all.borrow();
            all.iter().rfind(|entry| entry.step <= step).map(|entry| entry.key.clone())
        };
        if let (Some(key), Some(window)) = (key, navigable.window()) {
            navigation::refused(cx, &window, &key);
        }
    }
}

/// Shows in every window what it showed at a step:
/// <https://html.spec.whatwg.org/multipage/browsing-the-web.html#apply-the-history-step>
///
/// Returns whether that is allowed. The page itself, whose documents the host
/// has, is there already.
pub fn go_to(cx: &mut Cx, top: &Rc<Navigable>, step: u64) -> bool {
    let changes: Vec<(Rc<Navigable>, Entry)> = {
        let inside = all_in(cx, top).into_iter().filter(|other| !is_page(cx, other));
        let target = |navigable: Rc<Navigable>| {
            let entry = {
                let all = navigable.entries.all.borrow();
                let place = all.iter().rposition(|entry| entry.step <= step)?;
                (place != navigable.entries.at.get()).then(|| all[place].clone())?
            };
            Some((navigable, entry))
        };
        inside.filter_map(target).collect()
    };
    // The one around decides for all, and only it can object.
    if let Some((_, entry)) = changes.iter().find(|(navigable, _)| navigable.is_top())
        && !navigation::may_traverse(cx, top, entry)
    {
        refused(cx, top, step);
        return false;
    }
    let mut agreed = Vec::with_capacity(changes.len());
    for (navigable, entry) in changes {
        let stays = navigable.window().is_none_or(|window| window.serial == entry.document);
        if stays || crate::window::may_leave(cx, &navigable) {
            agreed.push((navigable, entry));
        } else if navigable.is_top() {
            refused(cx, top, step);
            return false;
        } else if let Some(window) = navigable.window() {
            navigation::refused(cx, &window, &entry.key);
        }
    }
    // Frames only hear of it once nothing that goes away objects.
    for (navigable, entry) in agreed.iter().filter(|(navigable, _)| !navigable.is_top()) {
        navigation::may_traverse(cx, navigable, entry);
    }
    if is_page(cx, top) {
        cx.world.step.set(step);
    } else {
        let mut steps = top.entries.steps.borrow_mut();
        if let Some(place) = steps.0.iter().position(|known| *known == step) {
            steps.1 = place;
        }
    }
    for (navigable, entry) in agreed {
        let Some(window) = navigable.window().filter(|_| !navigable.is_closed.get()) else { continue };
        if !navigation::is_wanted(&window, &entry.id) {
            continue;
        }
        // navigate and earlier popstate handlers can truncate forward history.
        // Never apply a discarded snapshot or load its URL in a surviving frame.
        let Some(place) = navigable.entries.place_of(&entry.id) else { continue };
        let entry = navigable.entries.all.borrow()[place].clone();
        if entry.document == window.serial {
            // Going back or forward takes the place of what was on its way.
            navigable::call_off(cx, &navigable);
            let from = navigable.entries.current();
            navigable.entries.at.set(place);
            cx.in_realm(window.realm, |cx| history::traversed(cx, &entry, from.as_ref()));
        } else {
            let trip = Trip { kind: Some(Kind::Traverse(entry.id.clone())), ..Trip::default() };
            cx.in_realm(window.realm, |cx| navigable::load_entry(cx, &navigable, entry.url, trip));
        }
    }
    true
}

/// Whether the listeners of the page itself let it go to an entry.
pub fn may_traverse(cx: &mut Cx, entry: &Entry) -> bool {
    let main = cx.world.main();
    let is_current = main.entries.current().is_some_and(|current| current.id == entry.id);
    is_current
        || (navigation::may_traverse(cx, &main, entry)
            && main.window().is_none_or(|window| navigation::is_wanted(&window, &entry.id)))
}

/// Child entries stay with the cached document. A push can cut off their
/// forward history, and the joint history limit can remove earlier steps.
/// Keep the entry covering the first surviving step, even if it began earlier.
pub fn restore_children(cx: &Cx, first: u64, last: u64) {
    let main = cx.world.main();
    for child in all_in(cx, &main).into_iter().filter(|n| !Rc::ptr_eq(n, &main)) {
        let Some(window) = child.window() else { continue };
        let entries = &child.entries;
        let before = navigation::observed(&window);
        entries.forget_before(first);
        entries.left.borrow_mut().retain(|step| *step <= last);
        {
            let mut all = entries.all.borrow_mut();
            let count = all.partition_point(|entry| entry.step <= last).max(entries.at.get() + 1);
            if count < all.len() {
                all.truncate(count);
                entries.prune_edits(&all);
            }
        }
        navigation::forget(cx, &window, &before);
    }
}

/// The host went to another entry of the page itself, or of something in it.
pub fn traversed(cx: &mut Cx, past: Past, reactivated: bool) {
    let main = cx.world.main();
    let from = main.entries.current();
    let Past { entries, at, step, from: outgoing } = past;
    let window = cx.window();
    let before = navigation::observed(&window);
    main.entries.all.replace(entries);
    main.entries.at.set(at);
    // A listener can push a new branch synchronously. It must branch from
    // the destination step, not from the entry we just left.
    cx.world.step.set(step);
    let current = main.entries.current();
    navigation::forget(cx, &window, &before);
    let changed = current.as_ref().filter(|entry| from.as_ref().is_none_or(|from| from.id != entry.id));
    if reactivated {
        // Reuse the cached History object state for the same entry, including
        // child-only steps. A different entry must be visible during pageshow.
        let restored = changed.map(|entry| (entry, history::restore_entry(cx, entry)));
        if let Some(entry) = &current {
            navigation::restore_activation(cx, &window, outgoing, entry.clone());
        }
        crate::window::page_transition(cx, true);
        // A pageshow listener can replace the destination or start a branch.
        if !navigation::is_active(&window)
            || main.entries.current().as_ref().map(|e| &e.id) != current.as_ref().map(|e| &e.id)
        {
            return;
        }
        // The restored list already owns its wrappers and queued disposals.
        if let Some((entry, change)) = restored {
            history::finish_traversal(cx, entry, change);
        }
    } else if let Some(entry) = changed {
        history::traversed(cx, entry, from.as_ref());
    }
    if cx.world.step.get() == step {
        go_to(cx, &main, step);
    }
}
