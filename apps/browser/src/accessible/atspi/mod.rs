//! The accessibility bus of Linux, where Orca and other programs find what is
//! in our windows: <https://gitlab.gnome.org/GNOME/at-spi2-core/-/tree/main/xml>
//!
//! One thread has everything and answers one message after the other. Others
//! only pass on what comes from the buses. Messages are taken as they are, as
//! there can be as many objects as a page has elements.

mod objects;
mod roles;

use super::scene::{Event, Key, Scene};
use super::{Ask, Tell};
use crate::platform::block_on;
use futures_core::Stream;
use objects::{Objects, Refusal, path_of};
use spook_engine::accessibility::State;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::mpsc::{Receiver, Sender, channel};
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::{
    Connection, MatchRule, Message, MessageStream, ObjectPath, OwnedObjectPath, OwnedVariant, Variant,
};

const BUS: &str = "org.a11y.Bus";
const BUS_PATH: &str = "/org/a11y/bus";
const STATUS: &str = "org.a11y.Status";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
const CACHE: &str = "/org/a11y/atspi/cache";

pub enum Input {
    Tell(Tell),
    /// Whether anything uses the accessibility bus may be different now.
    Status,
    Message(Message),
}

/// Something on the bus: who has it, and where.
type Reference = (String, OwnedObjectPath);

/// Connects to the buses, in the background.
pub fn start(ask: Box<dyn Fn(Ask) + Send>) -> Sender<Input> {
    let (sender, inbox) = channel();
    let own = sender.clone();
    let run = move || {
        // Without a bus there is no screen reader either.
        if let Ok(session) = block_on(Connection::session()) {
            Server { session, own, ask, bus: None, scene: Scene::default() }.run(&inbox);
        }
    };
    if let Err(error) = std::thread::Builder::new().name("accessibility".into()).spawn(run) {
        eprintln!("cannot talk to screen readers: {error}");
    }
    sender
}

struct Server {
    session: Connection,
    own: Sender<Input>,
    ask: Box<dyn Fn(Ask) + Send>,
    /// While something uses it.
    bus: Option<Bus>,
    scene: Scene,
}

struct Bus {
    connection: Connection,
    /// Our name there.
    name: String,
    /// What our application is in.
    parent: Reference,
}

/// Passes on what comes from a bus until that is closed.
fn listen(
    mut stream: MessageStream,
    inbox: Sender<Input>,
    wrap: fn(Message) -> Input,
) -> std::io::Result<()> {
    let run = move || {
        while let Some(message) = block_on(std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx))) {
            let Ok(message) = message else { continue };
            if inbox.send(wrap(message)).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("accessibility bus".into()).spawn(run)?;
    Ok(())
}

impl Server {
    fn run(mut self, inbox: &Receiver<Input>) {
        if let Err(error) = self.watch() {
            // Systems without that service have no screen readers.
            return drop(error);
        }
        self.look();
        while let Ok(input) = inbox.recv() {
            match input {
                Input::Status => self.look(),
                Input::Message(message) => self.answer(&message),
                Input::Tell(tell) => self.take(tell),
            }
        }
    }

    /// Hears when a screen reader starts or ends.
    fn watch(&self) -> Result<(), Box<dyn std::error::Error>> {
        let rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .path(BUS_PATH)
            .interface(PROPERTIES)
            .member("PropertiesChanged")
            .build()?;
        let stream = block_on(MessageStream::for_match_rule(rule, &self.session, None))?;
        listen(stream, self.own.clone(), |_| Input::Status)?;
        Ok(())
    }

    fn status(&self, name: &str) -> zbus::Result<bool> {
        let what = (STATUS, name);
        let call = self.session.call_method(Some(BUS), BUS_PATH, Some(PROPERTIES), "Get", &what);
        let value: OwnedVariant = block_on(call)?.body().deserialize()?;
        Ok(bool::try_from(value).unwrap_or(false))
    }

    /// Connects if something wants to know, and lets go if not.
    fn look(&mut self) {
        let is_wanted =
            ["IsEnabled", "ScreenReaderEnabled"].iter().any(|name| self.status(name).unwrap_or(false));
        if is_wanted == self.bus.is_some() {
            return;
        }
        if is_wanted {
            match self.connect() {
                Ok(bus) => self.bus = Some(bus),
                Err(error) => return eprintln!("cannot connect to the accessibility bus: {error}"),
            }
        } else {
            (self.bus, self.scene) = (None, Scene::default());
        }
        (self.ask)(Ask::Listen(is_wanted));
    }

    fn connect(&self) -> Result<Bus, Box<dyn std::error::Error>> {
        let reply = block_on(self.session.call_method(Some(BUS), BUS_PATH, Some(BUS), "GetAddress", &()))?;
        let address: String = reply.body().deserialize()?;
        let stream = block_on(Builder::address(&*address).build_message_stream())?;
        let connection = Connection::from(&stream);
        listen(stream, self.own.clone(), Input::Message)?;
        let name = connection.unique_name().ok_or("there is no name for us")?.to_string();
        let own = (&*name, ObjectPath::try_from(ROOT)?);
        let socket = Some("org.a11y.atspi.Socket");
        let reply = block_on(connection.call_method(Some(REGISTRY), ROOT, socket, "Embed", &(own,)))?;
        let parent: Reference = reply.body().deserialize()?;
        Ok(Bus { connection, name, parent })
    }

    fn answer(&self, message: &Message) {
        let Some(bus) = &self.bus else { return };
        if message.message_type() != Type::MethodCall {
            return;
        }
        let objects = Objects { scene: &self.scene, name: &bus.name, parent: &bus.parent, ask: &*self.ask };
        let reply = objects
            .answer(message)
            .or_else(|Refusal(name, text)| Message::error(&message.header(), name).build(&text));
        bus.send(reply);
    }

    fn take(&mut self, tell: Tell) {
        let Some(bus) = &self.bus else { return };
        let events = match tell {
            Tell::Window(window, updates) => self.scene.take(updates, Some(window)),
            Tell::WindowClosed(id) => self.scene.remove_window(id),
            Tell::Updates(surface, updates) => self.scene.take(vec![(surface, updates)], None),
            Tell::SurfaceClosed(surface) => return self.scene.remove_surface(surface),
        };
        for event in events {
            bus.signal(&self.scene, event, &*self.ask);
        }
    }
}

impl Bus {
    fn send(&self, message: zbus::Result<Message>) {
        // Whoever asked may be gone, and so may the bus.
        let _ = message.and_then(|message| block_on(self.connection.send(&message)));
    }

    /// Sends one of the events that all look the same.
    fn emit(&self, key: Key, [class, member]: [&str; 2], detail: &str, numbers: [i32; 2], value: Variant) {
        let interface = format!("org.a11y.atspi.Event.{class}");
        let more: HashMap<&str, Variant> = HashMap::new();
        let body = (detail, numbers[0], numbers[1], value, more);
        self.send(Message::signal(path_of(key), interface, member).build(&body));
    }

    fn state(&self, key: Key, name: &str, is_so: bool) {
        self.emit(key, ["Object", "StateChanged"], name, [is_so.into(), 0], Variant::from(0));
    }

    fn property(&self, key: Key, name: &str, value: Variant) {
        self.emit(key, ["Object", "PropertyChange"], name, [0, 0], value);
    }

    fn signal(&self, scene: &Scene, event: Event, ask: &dyn Fn(Ask)) {
        let objects = Objects { scene, name: &self.name, parent: &self.parent, ask };
        match event {
            Event::WindowOpened(id) => {
                self.emit(Key::Window(id), ["Window", "Create"], "", [0, 0], Variant::from(0));
            }
            Event::WindowClosed(id) => {
                self.emit(Key::Window(id), ["Window", "Destroy"], "", [0, 0], Variant::from(0));
                self.state(Key::Window(id), "defunct", true);
            }
            Event::Active(id, is_active) => {
                let member = if is_active { "Activate" } else { "Deactivate" };
                self.emit(Key::Window(id), ["Window", member], "", [0, 0], Variant::from(0));
                self.state(Key::Window(id), "active", is_active);
            }
            Event::Focused(key) => self.state(key, "focused", true),
            Event::Unfocused(key) => self.state(key, "focused", false),
            Event::Renamed(key) => {
                self.property(key, "accessible-name", Variant::from(objects.name(key)));
            }
            Event::Described(key) => {
                let text = scene.node(key).map(|node| node.description.clone()).unwrap_or_default();
                self.property(key, "accessible-description", Variant::from(text));
            }
            Event::Changed(key) => {
                let now = scene.node(key).and_then(|node| node.range?.now);
                if let Some(now) = now {
                    self.property(key, "accessible-value", Variant::from(now));
                }
            }
            Event::Rewritten { key, at, old, new } => {
                for (what, text) in [("delete", old), ("insert", new)] {
                    if !text.is_empty() {
                        let numbers = [at as i32, text.chars().count() as i32];
                        self.emit(key, ["Object", "TextChanged"], what, numbers, Variant::from(text));
                    }
                }
            }
            Event::Switched(key, State::Disabled, is_so) => {
                self.state(key, "enabled", !is_so);
                self.state(key, "sensitive", !is_so);
            }
            Event::Switched(key, state, is_so) => {
                if let Some((_, name)) = roles::state(state) {
                    self.state(key, name, is_so);
                }
            }
            Event::Caret(key, at) => {
                self.emit(key, ["Object", "TextCaretMoved"], "", [at as i32, 0], Variant::from(0));
            }
            Event::Selected(key) => {
                self.emit(key, ["Object", "TextSelectionChanged"], "", [0, 0], Variant::from(0));
            }
            Event::Marked(key) => {
                if let Some(node) = scene.node(key) {
                    self.state(key, roles::mark(node).1, super::scene::is_on(node));
                }
            }
            Event::Added(parent, index, child) => {
                self.introduce(&objects, child);
                let numbers = [index as i32, 0];
                let child = Variant::new(objects.reference(child));
                self.emit(parent, ["Object", "ChildrenChanged"], "add", numbers, child);
            }
            Event::Removed(parent, index, child) => {
                let numbers = [index as i32, 0];
                let reference = objects.reference(child);
                let gone = Variant::new(reference.clone());
                self.emit(parent, ["Object", "ChildrenChanged"], "remove", numbers, gone);
                if !scene.exists(child) {
                    let signal = Message::signal(CACHE, "org.a11y.atspi.Cache", "RemoveAccessible");
                    self.send(signal.build(&(reference,)));
                }
            }
            Event::Loaded(key) => {
                self.introduce(&objects, key);
                if scene.is_in_page(key) {
                    self.emit(key, ["Document", "LoadComplete"], "", [0, 0], Variant::from(0));
                }
            }
        }
    }

    /// Tells all about something and what is in it, so that nobody has to ask
    /// for each of them.
    fn introduce(&self, objects: &Objects, key: Key) {
        for item in objects.items(key) {
            let signal = Message::signal(CACHE, "org.a11y.atspi.Cache", "AddAccessible");
            self.send(signal.build(&(item,)));
        }
    }
}
