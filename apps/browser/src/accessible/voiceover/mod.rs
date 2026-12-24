//! VoiceOver and other programs that help people on macOS, which ask for our
//! windows through AppKit: <https://developer.apple.com/documentation/appkit/nsaccessibility>
//!
//! What they get to know is worked out in [`answers`], [`search`], [`flow`]
//! and [`notices`], which are the same on every system, so that tests run
//! everywhere. Only [`element`] talks to AppKit. All of it is on the main
//! thread, as AppKit asks nowhere else.

mod answers;
#[cfg(target_os = "macos")]
mod element;
mod flow;
mod notices;
mod roles;
mod search;

#[cfg(target_os = "macos")]
pub use system::{attach, start};

#[cfg(target_os = "macos")]
pub mod system {
    use super::answers::Outline;
    use super::element::{self, Element};
    use super::notices::{Notice, notices};
    use crate::accessible::scene::{Key, Scene};
    use crate::accessible::{Ask, Tell};
    use objc2::rc::{Retained, Weak};
    use objc2_app_kit::NSView;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;
    use winit::window::Window;

    pub struct Desk {
        pub scene: RefCell<Scene>,
        ask: Box<dyn Fn(Ask)>,
        elements: RefCell<HashMap<Key, Retained<Element>>>,
        views: RefCell<HashMap<u64, Weak<NSView>>>,
        is_heard: Cell<bool>,
    }

    thread_local! {
        /// Views only know themselves when AppKit asks them.
        static DESK: RefCell<Option<Rc<Desk>>> = const { RefCell::new(None) };
    }

    pub fn desk() -> Option<Rc<Desk>> {
        DESK.with_borrow(Clone::clone)
    }

    pub fn start(ask: Box<dyn Fn(Ask)>) -> Rc<Desk> {
        let desk = Rc::new(Desk {
            scene: RefCell::default(),
            ask,
            elements: RefCell::default(),
            views: RefCell::default(),
            is_heard: Cell::new(false),
        });
        DESK.set(Some(desk.clone()));
        desk
    }

    /// Has AppKit find what is in a window.
    pub fn attach(desk: &Desk, id: u64, window: &Window) {
        if let Some(view) = crate::platform::title_bar::ns_view(window) {
            element::open(&view);
            desk.views.borrow_mut().insert(id, Weak::from_retained(&view));
        }
    }

    impl Desk {
        /// Something asked for the first time, so there has to be an answer from
        /// now on.
        pub fn listen(&self) {
            if !self.is_heard.replace(true) {
                (self.ask)(Ask::Listen(true));
            }
        }

        pub fn ask(&self, ask: Ask) {
            (self.ask)(ask);
        }

        pub fn view(&self, window: u64) -> Option<Retained<NSView>> {
            self.views.borrow().get(&window)?.load()
        }

        pub fn window_of(&self, view: &NSView) -> Option<u64> {
            let views = self.views.borrow();
            let is_it = |own: &Weak<NSView>| own.load().is_some_and(|own| std::ptr::eq(&*own, view));
            views.iter().find(|(_, own)| is_it(own)).map(|(id, _)| *id)
        }

        /// What stands for something. It is the same one each time.
        pub fn element(self: &Rc<Self>, key: Key) -> Retained<Element> {
            let mut elements = self.elements.borrow_mut();
            elements.entry(key).or_insert_with(|| Element::new(key, self)).clone()
        }

        /// AppKit can ask for more while it hears of something, so nothing may
        /// be borrowed then.
        pub fn tell(self: &Rc<Self>, tell: Tell) {
            let mut scene = self.scene.borrow_mut();
            let events = match tell {
                Tell::Window(window, updates) => scene.take(updates, Some(window)),
                Tell::WindowClosed(id) => {
                    self.views.borrow_mut().remove(&id);
                    scene.remove_window(id)
                }
                Tell::Updates(surface, updates) => scene.take(vec![(surface, updates)], None),
                Tell::SurfaceClosed(surface) => {
                    scene.remove_surface(surface);
                    Vec::new()
                }
            };
            drop(scene);
            let scene = self.scene.borrow();
            let notices = notices(Outline(&scene), &events);
            let gone: Vec<_> = self
                .elements
                .borrow_mut()
                .extract_if(|key, _| !scene.exists(*key))
                .map(|(_, one)| one)
                .collect();
            let window = scene.focus().and_then(|key| scene.window_of(key)).map(|window| window.id);
            drop(scene);
            gone.iter().for_each(|element| element.retire());
            for notice in notices {
                match notice {
                    Notice::About(key, what) => element::post(&self.element(key), what),
                    Notice::Say { words, is_urgent } => {
                        if let Some(window) = window.and_then(|id| self.view(id)?.window()) {
                            element::say(&window, &words, is_urgent);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
