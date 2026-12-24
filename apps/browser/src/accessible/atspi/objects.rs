//! Answers to what programs on the accessibility bus ask about our objects.

use super::{CACHE, PROPERTIES, ROOT, Reference, roles};
use crate::accessible::scene::{Key, Scene, is_field};
use crate::accessible::text::{Unit, line, part, slice};
use crate::accessible::{Act, Ask};
use spook_engine::accessibility::{Details, Id, Node, Role, State};
use std::collections::HashMap;
use std::ops::Range;
use zbus::message::Body;
use zbus::{Message, ObjectPath, OwnedObjectPath, Variant};

const NULL: &str = "/org/a11y/atspi/null";
const PREFIX: &str = "org.a11y.atspi.";
/// Whoever wants more at once has to ask again.
const MAX_MATCHES: usize = 10_000;

/// A row of a table, and its cells with the columns that they start in.
type Row = (Key, Vec<(usize, Key)>);

/// Why something is not answered: the name of the error, and more about it.
pub struct Refusal(pub &'static str, pub String);

impl From<zbus::Error> for Refusal {
    fn from(error: zbus::Error) -> Self {
        Self("org.freedesktop.DBus.Error.InvalidArgs", error.to_string())
    }
}

type Answer = Result<Message, Refusal>;

/// Something in the form that caches keep: itself, its application, its parent,
/// which child it is, how many it has, its interfaces, name, role, description
/// and states.
pub type Item = (Reference, Reference, Reference, i32, i32, Vec<&'static str>, String, u32, String, Vec<u32>);

/// What programs want to find:
/// <https://gitlab.gnome.org/GNOME/at-spi2-core/-/blob/main/xml/Collection.xml>
type Rule = (Vec<i32>, i32, HashMap<String, String>, i32, Vec<i32>, i32, Vec<String>, i32, bool);

/// Where something is on the bus.
pub fn path_of(key: Key) -> String {
    match key {
        Key::App => ROOT.to_owned(),
        Key::Window(id) => format!("/org/a11y/atspi/accessible/w{id}"),
        Key::Node(surface, Id { node, part }) => {
            format!("/org/a11y/atspi/accessible/{surface}/{node}/{part}")
        }
    }
}

fn key_of(path: &str) -> Option<Key> {
    if path == ROOT {
        return Some(Key::App);
    }
    let rest = path.strip_prefix("/org/a11y/atspi/accessible/")?;
    if let Some(window) = rest.strip_prefix('w') {
        return Some(Key::Window(window.parse().ok()?));
    }
    let mut numbers = rest.split('/');
    let surface = numbers.next()?.parse().ok()?;
    let id = Id { node: numbers.next()?.parse().ok()?, part: numbers.next()?.parse().ok()? };
    numbers.next().is_none().then_some(Key::Node(surface, id))
}

/// All that is there, and who wants something done.
pub struct Objects<'a> {
    pub scene: &'a Scene,
    /// Our name on the bus.
    pub name: &'a str,
    /// What our application is in.
    pub parent: &'a Reference,
    pub ask: &'a dyn Fn(Ask),
}

/// One question, and what it is about.
struct Call<'a> {
    message: &'a Message,
    body: Body,
    key: Key,
    member: &'a str,
}

impl Call<'_> {
    fn reply<T: serde::Serialize + zbus::DynamicType>(&self, value: &T) -> Answer {
        Ok(Message::method_return(&self.message.header()).build(value)?)
    }

    fn unknown(&self) -> Answer {
        Err(Refusal("org.freedesktop.DBus.Error.UnknownMethod", format!("there is no {}", self.member)))
    }

    /// The first argument, or both of two numbers.
    fn number(&self) -> Result<i32, Refusal> {
        Ok(self.body.deserialize()?)
    }

    fn two<T: zbus::Type + for<'d> serde::Deserialize<'d>>(&self) -> Result<(i32, T), Refusal> {
        Ok(self.body.deserialize()?)
    }
}

impl Objects<'_> {
    pub fn reference(&self, key: Key) -> Reference {
        let path = ObjectPath::from_string_unchecked(path_of(key));
        (self.name.to_owned(), path.into())
    }

    fn or_null(&self, key: Option<Key>) -> Reference {
        key.map_or_else(null, |key| self.reference(key))
    }

    fn all(&self, keys: impl IntoIterator<Item = Key>) -> Vec<Reference> {
        keys.into_iter().map(|key| self.reference(key)).collect()
    }

    pub fn answer(&self, message: &Message) -> Answer {
        let header = message.header();
        let path = header.path().map_or("", |path| path.as_str());
        let interface = header.interface().map_or("", |interface| interface.as_str());
        let member = header.member().map_or("", |member| member.as_str());
        let body = message.body();
        if interface == "org.freedesktop.DBus.Peer" && member == "Ping" {
            return Ok(Message::method_return(&header).build(&())?);
        }
        let key = if path == CACHE { Some(Key::App) } else { key_of(path) };
        let Some(key) = key.filter(|key| self.scene.exists(*key)) else {
            return Err(Refusal("org.freedesktop.DBus.Error.UnknownObject", format!("{path} is not there")));
        };
        let call = Call { message, body, key, member };
        if interface == PROPERTIES {
            return self.properties(&call);
        }
        let node = self.scene.node(key);
        match (interface.strip_prefix(PREFIX).unwrap_or(""), node) {
            ("Cache", _) if path == CACHE && member == "GetItems" => call.reply(&(self.items(Key::App),)),
            ("Accessible", _) => self.accessible(&call),
            ("Application", _) if key == Key::App => match member {
                "GetLocale" => call.reply(&""),
                _ => call.unknown(),
            },
            ("Component", _) if key != Key::App => self.component(&call),
            ("Action", Some(node)) => self.action(&call, node),
            ("Text", Some(node)) => self.text(&call, node),
            ("EditableText", Some(node)) if is_editable(node) => self.edit(&call),
            ("Hypertext", Some(_)) => self.hypertext(&call),
            ("Hyperlink", Some(node)) => match member {
                "GetObject" => call.reply(&(self.reference(key),)),
                "GetURI" => call.reply(&details(node).map_or("", |details| &details.address)),
                "IsValid" => call.reply(&true),
                _ => call.unknown(),
            },
            ("Document", Some(_)) => self.document(&call),
            ("Collection", _) => self.collection(&call),
            ("Table" | "TableCell" | "Selection", Some(node)) => self.grid(&call, node, interface),
            ("Value", Some(_)) => call.unknown(),
            _ => call.unknown(),
        }
    }

    // What something is.

    pub fn name(&self, key: Key) -> String {
        match key {
            Key::App => "Spook".to_owned(),
            Key::Window(id) => self.scene.window(id).map(|window| window.title.clone()).unwrap_or_default(),
            Key::Node(..) => self.scene.node(key).map(|node| node.name.clone()).unwrap_or_default(),
        }
    }

    fn role(&self, key: Key) -> u32 {
        match key {
            Key::App => roles::APPLICATION,
            Key::Window(_) => roles::FRAME,
            Key::Node(..) => {
                self.scene.node(key).map_or(0, |node| roles::number(node, self.scene.is_in_page(key)))
            }
        }
    }

    fn states(&self, key: Key) -> Vec<u32> {
        let mut states = match key {
            Key::App => vec![roles::ENABLED, roles::SENSITIVE, roles::VISIBLE],
            Key::Window(_) => vec![roles::ENABLED, roles::SENSITIVE, roles::VISIBLE, roles::SHOWING],
            Key::Node(..) => match self.scene.node(key) {
                Some(node) => roles::states(node),
                None => vec![roles::DEFUNCT],
            },
        };
        let window = self.scene.window_of(key);
        if let Key::Window(_) = key
            && window.is_some_and(|window| window.has_focus)
        {
            states.push(roles::ACTIVE);
        }
        let is_seen = |[x, y, width, height]: [f32; 4]| {
            window.is_some_and(|window| {
                x < window.size[0] && y < window.size[1] && x + width > 0.0 && y + height > 0.0
            })
        };
        if matches!(key, Key::Node(..)) && self.scene.area(key).is_some_and(is_seen) {
            states.push(roles::SHOWING);
        }
        if self.scene.focus() == Some(key) {
            states.push(roles::FOCUSED);
        }
        roles::bits(&states)
    }

    fn parent(&self, key: Key) -> Reference {
        if key == Key::App { self.parent.clone() } else { self.or_null(self.scene.parent(key)) }
    }

    fn interfaces(&self, key: Key) -> Vec<&'static str> {
        let mut found = vec!["org.a11y.atspi.Accessible", "org.a11y.atspi.Collection"];
        let node = match key {
            Key::App => {
                found.push("org.a11y.atspi.Application");
                return found;
            }
            Key::Window(_) => {
                found.push("org.a11y.atspi.Component");
                return found;
            }
            Key::Node(..) => self.scene.node(key),
        };
        let Some(node) = node else { return found };
        found.extend(["org.a11y.atspi.Component", "org.a11y.atspi.Hyperlink"]);
        if action_of(node).is_some() {
            found.push("org.a11y.atspi.Action");
        }
        if node.range.is_some() {
            found.push("org.a11y.atspi.Value");
        }
        if node.role != Role::Image {
            found.extend(["org.a11y.atspi.Text", "org.a11y.atspi.Hypertext"]);
        }
        if is_editable(node) {
            found.push("org.a11y.atspi.EditableText");
        }
        match node.role {
            Role::Document if self.scene.is_in_page(key) => found.push("org.a11y.atspi.Document"),
            Role::Table | Role::Grid | Role::TreeGrid => found.push("org.a11y.atspi.Table"),
            Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader => {
                found.push("org.a11y.atspi.TableCell");
            }
            Role::ListBox | Role::ComboBox | Role::Menu | Role::TabList | Role::Tree => {
                found.push("org.a11y.atspi.Selection");
            }
            _ => {}
        }
        found
    }

    /// What a screen reader wants to know that has no place elsewhere:
    /// <https://w3c.github.io/core-aam/#mapping_state-property_table>
    fn attributes(&self, key: Key) -> HashMap<&'static str, String> {
        let mut found = HashMap::from([("toolkit", "Spook".to_owned())]);
        let Some((node, details)) = self.scene.node(key).and_then(|node| Some((node, details(node)?))) else {
            return found;
        };
        let mut add = |name, value: &str| {
            if !value.is_empty() {
                found.insert(name, value.to_owned());
            }
        };
        if let Some(level) = node.level {
            add("level", &level.to_string());
        }
        if let Some([at, of]) = node.place {
            add("posinset", &at.to_string());
            add("setsize", &of.to_string());
        }
        // Whatever has a tag is part of a web page for Orca.
        if self.scene.is_in_page(key) {
            add("tag", &details.element);
            add("id", &details.name_in_page);
            let role = node.role.name();
            if !role.starts_with("html-") && !node.role.is_plain() {
                add("xml-roles", role);
            }
        }
        add("roledescription", &details.role_description);
        add("placeholder-text", &details.placeholder);
        add("keyshortcuts", &details.shortcuts);
        add("sort", &details.sort);
        add("autocomplete", &details.autocomplete);
        for (name, number) in ["colindex", "rowindex"].into_iter().zip(details.cells) {
            let is_cell = details.spans.is_some() || node.role == Role::Row;
            let name = if is_cell {
                name
            } else if name == "colindex" {
                "colcount"
            } else {
                "rowcount"
            };
            if let Some(number) = number {
                add(name, &number.to_string());
            }
        }
        add("live", &details.live);
        // This also goes for all that is inside.
        let mut around = Some(key);
        while let Some(now) = around {
            if let Some(details) = self.scene.node(now).and_then(self::details).filter(|d| !d.live.is_empty())
            {
                add("container-live", &details.live);
                add("container-atomic", &details.is_atomic.to_string());
                break;
            }
            around = self.scene.parent(now);
        }
        found
    }

    fn relations(&self, key: Key) -> Vec<(u32, Vec<Reference>)> {
        const LABELLED_BY: u32 = 2;
        const CONTROLLER_FOR: u32 = 3;
        const FLOWS_TO: u32 = 10;
        const EMBEDS: u32 = 13;
        const DESCRIBED_BY: u32 = 18;
        const ERROR_MESSAGE: u32 = 21;
        let Key::Node(surface, _) = key else {
            let page = if let Key::Window(id) = key { self.scene.page_in(id) } else { None };
            return page.map(|page| (EMBEDS, vec![self.reference(page)])).into_iter().collect();
        };
        let Some(details) = self.scene.node(key).and_then(details) else { return Vec::new() };
        let all = [
            (LABELLED_BY, &details.labels),
            (CONTROLLER_FOR, &details.controls),
            (FLOWS_TO, &details.flows_to),
            (DESCRIBED_BY, &details.descriptions),
            (ERROR_MESSAGE, &details.errors),
        ];
        let known = |ids: &[Id]| {
            let keys = ids.iter().map(|id| Key::Node(surface, *id));
            self.all(keys.filter(|key| self.scene.exists(*key)))
        };
        let found = all.map(|(kind, ids)| (kind, known(ids)));
        found.into_iter().filter(|(_, targets)| !targets.is_empty()).collect()
    }

    fn accessible(&self, call: &Call) -> Answer {
        let key = call.key;
        match call.member {
            "GetChildAtIndex" => {
                let index = usize::try_from(call.number()?).ok();
                let child = index.and_then(|index| self.scene.children(key).get(index).copied());
                call.reply(&(self.or_null(child),))
            }
            "GetChildren" => call.reply(&(self.all(self.scene.children(key)),)),
            "GetIndexInParent" => call.reply(&self.scene.index(key).map_or(-1, |index| index as i32)),
            "GetRelationSet" => call.reply(&(self.relations(key),)),
            "GetRole" => call.reply(&self.role(key)),
            "GetRoleName" | "GetLocalizedRoleName" => {
                let name = match key {
                    Key::App => "application",
                    Key::Window(_) => "frame",
                    Key::Node(..) => self.scene.node(key).map_or("", |node| node.role.name()),
                };
                call.reply(&name)
            }
            "GetState" => call.reply(&(self.states(key),)),
            "GetAttributes" => call.reply(&(self.attributes(key),)),
            "GetApplication" => call.reply(&(self.reference(Key::App),)),
            "GetInterfaces" => call.reply(&(self.interfaces(key),)),
            _ => call.unknown(),
        }
    }

    /// Something and all that is in it.
    pub fn items(&self, key: Key) -> Vec<Item> {
        let mut found = Vec::new();
        let mut next = vec![(key, self.scene.index(key).map_or(-1, |index| index as i32), self.parent(key))];
        while let Some((key, index, parent)) = next.pop() {
            let children = self.scene.children(key);
            let own = self.reference(key);
            let description = self.scene.node(key).map(|node| node.description.clone()).unwrap_or_default();
            found.push((
                own.clone(),
                self.reference(Key::App),
                parent,
                index,
                children.len() as i32,
                self.interfaces(key),
                self.name(key),
                self.role(key),
                description,
                self.states(key),
            ));
            let children = children.into_iter().enumerate().rev();
            next.extend(children.map(|(index, child)| (child, index as i32, own.clone())));
        }
        found
    }

    // Properties.

    fn property(&self, key: Key, interface: &str, name: &str) -> Option<Variant<'static>> {
        let node = self.scene.node(key);
        let text = |text: &str| Variant::from(text.to_owned());
        let number = |number: usize| Variant::from(number as i32);
        Some(match (interface.strip_prefix(PREFIX)?, name) {
            (_, "version") => Variant::from(1u32),
            ("Accessible", "Name") => Variant::from(self.name(key)),
            ("Accessible", "Description") => text(node.map_or("", |node| &node.description)),
            ("Accessible", "HelpText") => text(""),
            ("Accessible", "Parent") => Variant::new(self.parent(key)),
            ("Accessible", "ChildCount") => number(self.scene.children(key).len()),
            ("Accessible", "Locale") => text(node.and_then(details).map_or("", |details| &details.language)),
            ("Accessible", "AccessibleId") => {
                text(node.and_then(details).map_or("", |details| &details.name_in_page))
            }
            ("Application", "ToolkitName") => text("Spook"),
            ("Application", "Version" | "ToolkitVersion") => text(env!("CARGO_PKG_VERSION")),
            ("Application", "AtspiVersion") => text("2.1"),
            ("Application", "InterfaceVersion") => Variant::from(1u32),
            ("Application", "Id") => Variant::from(0),
            ("Action", "NActions") => number(usize::from(action_of(node?).is_some())),
            ("Text", "CharacterCount") => number(self.scene.content(key).text.chars().count()),
            ("Text", "CaretOffset") => Variant::from(self.scene.caret_in(key).map_or(-1, |at| at as i32)),
            ("Value", "MinimumValue") => Variant::from(node?.range?.min.unwrap_or(f64::MIN)),
            ("Value", "MaximumValue") => Variant::from(node?.range?.max.unwrap_or(f64::MAX)),
            ("Value", "CurrentValue") => Variant::from(node?.range?.now.unwrap_or(0.0)),
            ("Value", "MinimumIncrement") => Variant::from(0.0),
            ("Value", "Text") => text(&node?.value),
            ("Hyperlink", "NAnchors") => Variant::from(1),
            ("Hyperlink", "StartIndex") => number(self.place_in_text(key)?),
            ("Hyperlink", "EndIndex") => number(self.place_in_text(key)? + 1),
            ("Document", "CurrentPageNumber" | "PageCount") => Variant::from(-1),
            ("Selection", "NSelectedChildren") => number(self.chosen(key).len()),
            ("Table", "NRows") => number(self.rows(key).len()),
            ("Table", "NColumns") => {
                number(self.rows(key).iter().map(|row| self.width(row)).max().unwrap_or(0))
            }
            ("Table", "Caption") => {
                let is_caption = |key: &Key| self.is(*key, Role::Caption);
                Variant::new(self.or_null(self.scene.children(key).into_iter().find(is_caption)))
            }
            ("Table", "Summary") => Variant::new(null()),
            ("Table", "NSelectedRows") => {
                number(self.rows(key).iter().filter(|(row, _)| self.is_chosen(*row)).count())
            }
            ("Table", "NSelectedColumns") => number(0),
            ("TableCell", "ColumnSpan") => Variant::from(self.spans(key)[0]),
            ("TableCell", "RowSpan") => Variant::from(self.spans(key)[1]),
            ("TableCell", "Position") => {
                let [column, row] = self.position(key).map_or([-1, -1], |(_, at)| at.map(|at| at as i32));
                Variant::new((row, column))
            }
            ("TableCell", "Table") => Variant::new(self.or_null(self.position(key).map(|(table, _)| table))),
            _ => return None,
        })
    }

    fn properties(&self, call: &Call) -> Answer {
        const NAMES: [(&str, &[&str]); 9] = [
            (
                "Accessible",
                &["Name", "Description", "Parent", "ChildCount", "Locale", "AccessibleId", "HelpText"],
            ),
            (
                "Application",
                &["ToolkitName", "Version", "ToolkitVersion", "AtspiVersion", "InterfaceVersion", "Id"],
            ),
            ("Action", &["NActions"]),
            ("Text", &["CharacterCount", "CaretOffset"]),
            ("Value", &["MinimumValue", "MaximumValue", "MinimumIncrement", "CurrentValue", "Text"]),
            ("Hyperlink", &["NAnchors", "StartIndex", "EndIndex"]),
            ("Selection", &["NSelectedChildren"]),
            ("Table", &["NRows", "NColumns", "Caption", "Summary", "NSelectedRows", "NSelectedColumns"]),
            ("TableCell", &["ColumnSpan", "RowSpan", "Position", "Table"]),
        ];
        match call.member {
            "Get" => {
                let (interface, name): (String, String) = call.body.deserialize()?;
                match self.property(call.key, &interface, &name) {
                    Some(value) => call.reply(&(value,)),
                    None => Err(Refusal(
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        format!("there is no {interface}.{name}"),
                    )),
                }
            }
            "GetAll" => {
                let interface: String = call.body.deserialize()?;
                let own = NAMES.iter().find(|(own, _)| interface.strip_prefix(PREFIX) == Some(own));
                let names = own.map_or(&[][..], |(_, names)| names);
                let value = |name: &&'static str| Some((*name, self.property(call.key, &interface, name)?));
                let all: HashMap<&str, Variant> = names.iter().filter_map(value).collect();
                call.reply(&(all,))
            }
            "Set" => {
                let (interface, name, value): (String, String, Variant) = call.body.deserialize()?;
                if let ("org.a11y.atspi.Value", "CurrentValue", Variant::F64(value)) =
                    (&*interface, &*name, value)
                {
                    self.act(call.key, Act::SetValue(value));
                }
                // Our own number is the only one there can be.
                call.reply(&())
            }
            _ => call.unknown(),
        }
    }

    // Doing something.

    fn act(&self, key: Key, act: Act) -> bool {
        let Key::Node(surface, id) = key else { return false };
        (self.ask)(Ask::Do(surface, id, act));
        true
    }

    fn action(&self, call: &Call, node: &Node) -> Answer {
        let name = action_of(node);
        let shortcut = details(node).map_or("", |details| &details.shortcuts);
        match call.member {
            "GetActions" => {
                let actions: Vec<_> = name.map(|name| (name, "", shortcut)).into_iter().collect();
                call.reply(&(actions,))
            }
            "GetName" | "GetLocalizedName" => {
                call.reply(&name.filter(|_| call.number().is_ok_and(|index| index == 0)).unwrap_or(""))
            }
            "GetDescription" => call.reply(&""),
            "GetKeyBinding" => call.reply(&shortcut),
            "DoAction" => {
                let is_known = call.number()? == 0 && name.is_some();
                call.reply(&(is_known && self.act(call.key, Act::Press)))
            }
            _ => call.unknown(),
        }
    }

    // Places.

    /// Where something is, in the way that was asked for: on the screen, in the
    /// window, or in what is around it.
    fn extents(&self, key: Key, kind: u32) -> [i32; 4] {
        let Some([x, y, width, height]) = self.scene.area(key) else { return [-1, -1, -1, -1] };
        let [left, top] = self.corner(key, kind);
        [x + left, y + top, width, height].map(|side| side.round() as i32)
    }

    /// What has to be added to a place in the window.
    fn corner(&self, key: Key, kind: u32) -> [f32; 2] {
        match kind {
            0 => self.scene.window_of(key).map_or([0.0; 2], |window| window.corner),
            2 => {
                let around = self.scene.parent(key).and_then(|parent| self.scene.area(parent));
                around.map_or([0.0; 2], |[x, y, ..]| [-x, -y])
            }
            _ => [0.0; 2],
        }
    }

    fn at(&self, key: Key, x: i32, y: i32, kind: u32) -> Option<Key> {
        let [left, top] = self.corner(key, kind);
        self.scene.at(key, x as f32 - left, y as f32 - top)
    }

    fn component(&self, call: &Call) -> Answer {
        let key = call.key;
        match call.member {
            "Contains" => {
                let (x, y, kind): (i32, i32, u32) = call.body.deserialize()?;
                let [left, top, width, height] = self.extents(key, kind);
                call.reply(&(x >= left && y >= top && x < left + width && y < top + height))
            }
            "GetAccessibleAtPoint" => {
                let (x, y, kind): (i32, i32, u32) = call.body.deserialize()?;
                call.reply(&(self.or_null(self.at(key, x, y, kind)),))
            }
            "GetExtents" => {
                let [x, y, width, height] = self.extents(key, call.body.deserialize()?);
                call.reply(&((x, y, width, height),))
            }
            "GetPosition" => {
                let [x, y, ..] = self.extents(key, call.body.deserialize()?);
                call.reply(&(x, y))
            }
            "GetSize" => {
                let [.., width, height] = self.extents(key, 1);
                call.reply(&(width, height))
            }
            "GetLayer" => call.reply(&if matches!(key, Key::Window(_)) { 7u32 } else { 3 }),
            "GetMDIZOrder" => call.reply(&-1i16),
            "GetAlpha" => call.reply(&1.0),
            "GrabFocus" => {
                let can = self.scene.node(key).is_some_and(|node| node.states.has(State::Focusable));
                call.reply(&(can && self.act(key, Act::Focus)))
            }
            "ScrollTo" | "ScrollToPoint" => call.reply(&self.act(key, Act::Reveal)),
            "SetExtents" | "SetPosition" | "SetSize" => call.reply(&false),
            _ => call.unknown(),
        }
    }

    // Text.

    fn text(&self, call: &Call, node: &Node) -> Answer {
        let content = self.scene.content(call.key);
        let text = if node.states.has(State::Protected) { &node.value } else { &content.text };
        let length = text.chars().count();
        let part = |text: &str, at: usize, unit: Unit| match unit {
            Unit::Line => line(text, at, &self.scene.line_starts(call.key)),
            unit => part(text, at, unit),
        };
        let select = |from: i32, to: i32| {
            let spots = [from, to]
                .map(|at| self.scene.spot(call.key, usize::try_from(at).unwrap_or(length).min(length)));
            let [Some(from), Some(to)] = spots else { return false };
            self.act(call.key, Act::Select([from, to]))
        };
        // -1 is the end.
        let place = |at: i32| usize::try_from(at).map_or(length, |at| at.min(length));
        let cut = |range: Range<usize>| (slice(text, range.clone()), range.start as i32, range.end as i32);
        match call.member {
            "GetText" => {
                let (from, to): (i32, i32) = call.body.deserialize()?;
                call.reply(&slice(text, place(from.max(0))..place(to)))
            }
            "GetStringAtOffset" => {
                let (at, unit) = call.two::<u32>()?;
                let units = [Unit::Character, Unit::Word, Unit::Sentence, Unit::Line, Unit::All];
                let unit = units.get(unit as usize).copied().unwrap_or(Unit::All);
                call.reply(&cut(part(text, place(at), unit)))
            }
            "GetTextAtOffset" | "GetTextBeforeOffset" | "GetTextAfterOffset" => {
                let (at, unit) = call.two::<u32>()?;
                let unit = match unit {
                    0 => Unit::Character,
                    1 | 2 => Unit::Word,
                    3 | 4 => Unit::Sentence,
                    _ => Unit::Line,
                };
                let now = part(text, place(at), unit);
                let range = match call.member {
                    "GetTextBeforeOffset" if now.start == 0 => 0..0,
                    "GetTextBeforeOffset" => part(text, now.start - 1, unit),
                    "GetTextAfterOffset" if now.end == length => length..length,
                    "GetTextAfterOffset" => part(text, now.end, unit),
                    _ => now,
                };
                call.reply(&cut(range))
            }
            "GetCharacterAtOffset" => {
                let at = usize::try_from(call.number()?).ok();
                call.reply(&at.and_then(|at| text.chars().nth(at)).map_or(0, |c| c as i32))
            }
            "GetAttributes" => {
                let nothing: HashMap<&str, &str> = HashMap::new();
                call.reply(&(nothing, 0, length as i32))
            }
            "GetAttributeRun" => {
                let nothing: HashMap<&str, &str> = HashMap::new();
                call.reply(&(nothing, 0, length as i32))
            }
            "GetDefaultAttributes" | "GetDefaultAttributeSet" => call.reply(&(HashMap::<&str, &str>::new(),)),
            "GetAttributeValue" => call.reply(&""),
            "GetCharacterExtents" => {
                let (at, kind) = call.two::<u32>()?;
                let [x, y, width, height] = self.extents_of(call.key, place(at)..place(at) + 1, kind);
                call.reply(&(x, y, width, height))
            }
            "GetRangeExtents" => {
                let (from, to, kind): (i32, i32, u32) = call.body.deserialize()?;
                let [x, y, width, height] = self.extents_of(call.key, place(from.max(0))..place(to), kind);
                call.reply(&(x, y, width, height))
            }
            "GetOffsetAtPoint" => {
                let (x, y, kind): (i32, i32, u32) = call.body.deserialize()?;
                let [left, top] = self.corner(call.key, kind);
                let found = self.scene.character_at(call.key, x as f32 - left, y as f32 - top);
                call.reply(&found.map_or(-1, |at| at as i32))
            }
            "GetNSelections" => call.reply(&i32::from(self.scene.selected_in(call.key).is_some())),
            "GetSelection" => {
                let first = call.number()? == 0;
                let (from, to) = self.scene.selected_in(call.key).filter(|_| first).unwrap_or_default();
                call.reply(&(from as i32, to as i32))
            }
            "SetCaretOffset" => {
                let at = call.number()?;
                call.reply(&select(at, at))
            }
            "AddSelection" => {
                let (from, to): (i32, i32) = call.body.deserialize()?;
                call.reply(&(self.scene.selected_in(call.key).is_none() && select(from, to)))
            }
            "SetSelection" => {
                let (index, from, to): (i32, i32, i32) = call.body.deserialize()?;
                call.reply(&(index == 0 && select(from, to)))
            }
            "RemoveSelection" => {
                let selected =
                    self.scene.selected_in(call.key).filter(|_| call.number().is_ok_and(|at| at == 0));
                call.reply(&selected.is_some_and(|(_, to)| select(to as i32, to as i32)))
            }
            "ScrollSubstringTo" | "ScrollSubstringToPoint" => call.reply(&self.act(call.key, Act::Reveal)),
            _ => call.unknown(),
        }
    }

    /// Where a part of the text of something is.
    fn extents_of(&self, key: Key, part: Range<usize>, kind: u32) -> [i32; 4] {
        let Some([x, y, width, height]) = self.scene.area_of(key, part.start, part.end) else {
            return self.extents(key, kind);
        };
        let [left, top] = self.corner(key, kind);
        [x + left, y + top, width, height].map(|side| side.round() as i32)
    }

    fn edit(&self, call: &Call) -> Answer {
        let text = self.scene.content(call.key).text;
        let write = |text: String| self.act(call.key, Act::Write(text));
        let place = |at: i32| usize::try_from(at).unwrap_or(usize::MAX);
        match call.member {
            "SetTextContents" => call.reply(&write(call.body.deserialize()?)),
            "InsertText" => {
                let (at, new, length): (i32, String, i32) = call.body.deserialize()?;
                let new = slice(&new, 0..place(length));
                let [before, after] = [slice(&text, 0..place(at)), slice(&text, place(at)..usize::MAX)];
                call.reply(&write(before + &new + &after))
            }
            "DeleteText" => {
                let (from, to): (i32, i32) = call.body.deserialize()?;
                let [before, after] = [slice(&text, 0..place(from)), slice(&text, place(to)..usize::MAX)];
                call.reply(&write(before + &after))
            }
            "CopyText" => call.reply(&()),
            "CutText" | "PasteText" => call.reply(&false),
            _ => call.unknown(),
        }
    }

    /// Which character stands for something in what is around it.
    fn place_in_text(&self, key: Key) -> Option<usize> {
        let around = self.scene.content(self.scene.parent(key)?);
        around.children.iter().find(|(_, child)| *child == key).map(|(at, _)| *at)
    }

    fn hypertext(&self, call: &Call) -> Answer {
        let content = self.scene.content(call.key);
        match call.member {
            "GetNLinks" => call.reply(&(content.children.len() as i32)),
            "GetLink" => {
                let index = usize::try_from(call.number()?).ok();
                let link = index.and_then(|index| content.children.get(index)).map(|(_, child)| *child);
                call.reply(&(self.or_null(link),))
            }
            "GetLinkIndex" => {
                let at = call.number()?;
                let index = content.children.iter().position(|(place, _)| *place as i32 == at);
                call.reply(&index.map_or(-1, |index| index as i32))
            }
            _ => call.unknown(),
        }
    }

    fn document(&self, call: &Call) -> Answer {
        let node = self.scene.node(call.key);
        let address = node.and_then(details).map_or("", |details| &details.address);
        let title = node.map_or("", |node| &node.name);
        let all = HashMap::from([("DocURL", address), ("Title", title), ("MimeType", "text/html")]);
        match call.member {
            "GetLocale" => call.reply(&node.and_then(details).map_or("", |details| &details.language)),
            "GetAttributes" => call.reply(&(all,)),
            "GetAttributeValue" => {
                let name: String = call.body.deserialize()?;
                let found = all.iter().find(|(known, _)| known.eq_ignore_ascii_case(&name));
                call.reply(&found.map_or("", |(_, value)| *value))
            }
            "GetTextSelections" => call.reply(&(Vec::<(Reference, i32, Reference, i32, bool)>::new(),)),
            "SetTextSelections" => call.reply(&false),
            _ => call.unknown(),
        }
    }

    // Finding things.

    fn collection(&self, call: &Call) -> Answer {
        let (rule, order, count, near): (Rule, u32, i32, Option<(Key, bool)>) = match call.member {
            "GetMatches" => {
                let (rule, order, count, _): (Rule, u32, i32, bool) = call.body.deserialize()?;
                (rule, order, count, None)
            }
            "GetMatchesTo" => {
                let (from, rule, order, _, _, count, _): (OwnedObjectPath, Rule, u32, u32, bool, i32, bool) =
                    call.body.deserialize()?;
                (rule, order, count, key_of(from.as_str()).map(|key| (key, false)))
            }
            "GetMatchesFrom" => {
                let (from, rule, order, _, count, _): (OwnedObjectPath, Rule, u32, u32, i32, bool) =
                    call.body.deserialize()?;
                (rule, order, count, key_of(from.as_str()).map(|key| (key, true)))
            }
            "GetActiveDescendant" => return call.reply(&(null(),)),
            _ => return call.unknown(),
        };
        let mut found = Vec::new();
        let mut next = self.scene.children(call.key);
        next.reverse();
        // Whether they come after the place that was asked for.
        let mut is_after = false;
        while let Some(key) = next.pop() {
            if let Some((near, _)) = near
                && near == key
            {
                is_after = true;
            } else if near.is_none_or(|(_, after)| after == is_after) && self.fits(key, &rule) {
                found.push(key);
            }
            next.extend(self.scene.children(key).into_iter().rev());
        }
        const BACKWARDS: [u32; 3] = [4, 5, 6];
        if BACKWARDS.contains(&order) {
            found.reverse();
        }
        let count = usize::try_from(count).ok().filter(|count| *count > 0).unwrap_or(MAX_MATCHES);
        found.truncate(count.min(MAX_MATCHES));
        call.reply(&(self.all(found),))
    }

    fn fits(&self, key: Key, rule: &Rule) -> bool {
        let (states, states_kind, attributes, attributes_kind, roles, roles_kind, interfaces, kind, inverted) =
            rule;
        let bit = |words: &[i32], bit: u32| {
            words.get(bit as usize / 32).is_some_and(|word| *word as u32 & 1 << (bit % 32) != 0)
        };
        let own = self.states(key).iter().map(|word| *word as i32).collect::<Vec<_>>();
        let wanted: Vec<bool> = (0..64).filter(|n| bit(states, *n)).map(|n| bit(&own, n)).collect();
        let own = self.role(key);
        // Something only has one role.
        let role: Vec<bool> =
            (0..32 * roles.len() as u32).filter(|n| bit(roles, *n)).map(|n| n == own).collect();
        let own = if attributes.is_empty() { HashMap::new() } else { self.attributes(key) };
        let has = |(name, values): (&String, &String)| {
            let own = own.get(&**name);
            // Several values are separated by colons, which are escaped in them.
            own.is_some_and(|own| values.split(':').any(|value| value == own))
        };
        let attributes: Vec<bool> = attributes.iter().map(has).collect();
        let own = if interfaces.is_empty() { Vec::new() } else { self.interfaces(key) };
        let has = |name: &String| own.iter().any(|own| own.ends_with(&**name));
        let interfaces: Vec<bool> = interfaces.iter().map(has).collect();
        let is_match = matches(&wanted, *states_kind)
            && matches(&attributes, *attributes_kind)
            && matches(&role, *roles_kind)
            && matches(&interfaces, *kind);
        is_match != *inverted
    }

    // Lists and tables.

    fn is(&self, key: Key, role: Role) -> bool {
        self.scene.node(key).is_some_and(|node| node.role == role)
    }

    fn is_chosen(&self, key: Key) -> bool {
        self.scene.node(key).is_some_and(|node| node.states.has(State::Selected))
    }

    fn chosen(&self, key: Key) -> Vec<Key> {
        self.scene.children(key).into_iter().filter(|child| self.is_chosen(*child)).collect()
    }

    fn spans(&self, key: Key) -> [i32; 2] {
        let spans = self.scene.node(key).and_then(details).and_then(|details| details.spans);
        spans.unwrap_or([1, 1]).map(|span| span as i32)
    }

    /// The rows of a table, with their cells and in which column these start.
    fn rows(&self, table: Key) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut next = self.scene.children(table);
        next.reverse();
        while let Some(key) = next.pop() {
            if self.is(key, Role::Row) {
                rows.push(key);
            } else if self.is(key, Role::RowGroup) {
                next.extend(self.scene.children(key).into_iter().rev());
            }
        }
        // How many more rows the cells above go on for, by column.
        let mut above: Vec<usize> = Vec::new();
        let lay_out = |row: Key| {
            let mut cells = Vec::new();
            let mut column = 0;
            for cell in self.scene.children(row).into_iter().filter(|key| self.is_cell(*key)) {
                while above.get(column).is_some_and(|rows| *rows > 0) {
                    column += 1;
                }
                let [columns, rows] = self.spans(cell).map(|span| span as usize);
                cells.push((column, cell));
                above.resize(above.len().max(column + columns), 0);
                above[column..column + columns].fill(rows);
                column += columns;
            }
            above.iter_mut().for_each(|rows| *rows = rows.saturating_sub(1));
            (row, cells)
        };
        rows.into_iter().map(lay_out).collect()
    }

    fn is_cell(&self, key: Key) -> bool {
        self.scene.node(key).is_some_and(|node| {
            matches!(node.role, Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader)
        })
    }

    /// How many columns a row has.
    fn width(&self, (_, cells): &Row) -> usize {
        cells.last().map_or(0, |(column, cell)| column + self.spans(*cell)[0] as usize)
    }

    /// The table that a cell is in, and its column and row.
    fn position(&self, cell: Key) -> Option<(Key, [usize; 2])> {
        let mut table = self.scene.parent(cell)?;
        while !self
            .scene
            .node(table)
            .is_some_and(|node| matches!(node.role, Role::Table | Role::Grid | Role::TreeGrid))
        {
            table = self.scene.parent(table)?;
        }
        let find = |(row, (_, cells)): (usize, &Row)| {
            cells.iter().find(|(_, key)| *key == cell).map(|(column, _)| [*column, row])
        };
        let place = self.rows(table).iter().enumerate().find_map(find)?;
        Some((table, place))
    }

    /// The cell that covers a place in a table.
    fn cell_at(&self, rows: &[Row], row: i32, column: i32) -> Option<Key> {
        let (row, column) = (usize::try_from(row).ok()?, usize::try_from(column).ok()?);
        let above = rows.get(..=row)?.iter().enumerate().rev();
        above.into_iter().find_map(|(at, (_, cells))| {
            let covers = |(start, cell): &&(usize, Key)| {
                let [columns, rows] = self.spans(*cell).map(|span| span as usize);
                column >= *start && column < start + columns && row < at + rows
            };
            cells.iter().find(covers).map(|(_, cell)| *cell)
        })
    }

    /// The headers over a cell, or those before it in its row.
    fn headers(&self, table: Key, [column, row]: [usize; 2], role: Role) -> Vec<Key> {
        let rows = self.rows(table);
        let places: Vec<(usize, usize)> = match role {
            Role::ColumnHeader => (0..row).map(|row| (row, column)).collect(),
            _ => (0..column).map(|column| (row, column)).collect(),
        };
        let mut found = Vec::new();
        for (row, column) in places {
            let cell = self.cell_at(&rows, row as i32, column as i32);
            found.extend(cell.filter(|cell| self.is(*cell, role) && !found.contains(cell)));
        }
        found
    }

    fn grid(&self, call: &Call, node: &Node, interface: &str) -> Answer {
        let key = call.key;
        if interface.ends_with("Selection") {
            return self.selection(call);
        }
        if interface.ends_with("TableCell") {
            let Some((table, place)) = self.position(key) else { return call.unknown() };
            let [columns, rows] = self.spans(key);
            return match call.member {
                "GetRowColumnSpan" => call.reply(&(true, place[1] as i32, place[0] as i32, rows, columns)),
                "GetColumnHeaderCells" => {
                    call.reply(&(self.all(self.headers(table, place, Role::ColumnHeader)),))
                }
                "GetRowHeaderCells" => call.reply(&(self.all(self.headers(table, place, Role::RowHeader)),)),
                _ => call.unknown(),
            };
        }
        if !matches!(node.role, Role::Table | Role::Grid | Role::TreeGrid) {
            return call.unknown();
        }
        let rows = self.rows(key);
        let width = rows.iter().map(|row| self.width(row)).max().unwrap_or(0).max(1) as i32;
        let place = |index: i32| (index.max(0) / width, index.max(0) % width);
        match call.member {
            "GetAccessibleAt" => {
                let (row, column) = call.two::<i32>()?;
                call.reply(&(self.or_null(self.cell_at(&rows, row, column)),))
            }
            "GetIndexAt" => {
                let (row, column) = call.two::<i32>()?;
                call.reply(&(row * width + column))
            }
            "GetRowAtIndex" => call.reply(&place(call.number()?).0),
            "GetColumnAtIndex" => call.reply(&place(call.number()?).1),
            "GetRowDescription" | "GetColumnDescription" => call.reply(&""),
            "GetRowExtentAt" | "GetColumnExtentAt" => {
                let (row, column) = call.two::<i32>()?;
                let spans = self.cell_at(&rows, row, column).map_or([0, 0], |cell| self.spans(cell));
                call.reply(&spans[usize::from(call.member == "GetRowExtentAt")])
            }
            "GetRowHeader" | "GetColumnHeader" => {
                let at = usize::try_from(call.number()?).unwrap_or(0);
                let (role, end) = match call.member {
                    "GetRowHeader" => (Role::RowHeader, [width as usize, at]),
                    _ => (Role::ColumnHeader, [at, rows.len()]),
                };
                call.reply(&(self.or_null(self.headers(key, end, role).first().copied()),))
            }
            "GetSelectedRows" => {
                let chosen = rows.iter().enumerate().filter(|(_, (row, _))| self.is_chosen(*row));
                call.reply(&(chosen.map(|(index, _)| index as i32).collect::<Vec<_>>(),))
            }
            "GetSelectedColumns" => call.reply(&(Vec::<i32>::new(),)),
            "IsRowSelected" => {
                let row = usize::try_from(call.number()?).ok().and_then(|at| rows.get(at));
                call.reply(&row.is_some_and(|(row, _)| self.is_chosen(*row)))
            }
            "IsSelected" => {
                let (row, column) = call.two::<i32>()?;
                let cell = self.cell_at(&rows, row, column);
                call.reply(&cell.is_some_and(|cell| self.is_chosen(cell)))
            }
            "IsColumnSelected"
            | "AddRowSelection"
            | "AddColumnSelection"
            | "RemoveRowSelection"
            | "RemoveColumnSelection" => call.reply(&false),
            "GetRowColumnExtentsAtIndex" => {
                let (row, column) = place(call.number()?);
                let cell = self.cell_at(&rows, row, column);
                let [columns, rows] = cell.map_or([0, 0], |cell| self.spans(cell));
                let is_chosen = cell.is_some_and(|cell| self.is_chosen(cell));
                call.reply(&(cell.is_some(), row, column, rows, columns, is_chosen))
            }
            _ => call.unknown(),
        }
    }

    fn selection(&self, call: &Call) -> Answer {
        let children = self.scene.children(call.key);
        let child = |index: i32| usize::try_from(index).ok().and_then(|index| children.get(index)).copied();
        match call.member {
            "GetSelectedChild" => {
                let index = usize::try_from(call.number()?).ok();
                let found = index.and_then(|index| self.chosen(call.key).get(index).copied());
                call.reply(&(self.or_null(found),))
            }
            "IsChildSelected" => {
                call.reply(&child(call.number()?).is_some_and(|child| self.is_chosen(child)))
            }
            "SelectChild" | "DeselectChild" => {
                let wants = call.member == "SelectChild";
                let child = child(call.number()?).filter(|child| self.is_chosen(*child) != wants);
                call.reply(&child.is_some_and(|child| self.act(child, Act::Press)))
            }
            "DeselectSelectedChild" | "SelectAll" | "ClearSelection" => call.reply(&false),
            _ => call.unknown(),
        }
    }
}

/// Whether enough of these are so, for one of the ways to match.
fn matches(found: &[bool], kind: i32) -> bool {
    match kind {
        2 => found.is_empty() || found.contains(&true),
        3 => !found.contains(&true),
        // Nothing but nothing would do.
        4 => found.is_empty() || !found.contains(&true),
        _ => !found.contains(&false),
    }
}

fn null() -> Reference {
    (String::new(), ObjectPath::from_string_unchecked(NULL.to_owned()).into())
}

fn details(node: &Node) -> Option<&Details> {
    node.details.as_deref()
}

fn is_editable(node: &Node) -> bool {
    node.states.has(State::Editable)
}

/// What happens when the user presses something, if that does anything.
fn action_of(node: &Node) -> Option<&'static str> {
    Some(match node.role {
        Role::Link => "jump",
        Role::Checkbox | Role::Radio | Role::Switch | Role::MenuItemCheckbox | Role::MenuItemRadio => "check",
        Role::ComboBox => "open",
        Role::Option | Role::Tab | Role::TreeItem => "select",
        _ if is_field(node) => "activate",
        Role::Button | Role::MenuItem | Role::HtmlSummary => "press",
        _ if node.states.has(State::Focusable) => "click",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_objects() {
        for key in [Key::App, Key::Window(3), Key::Node(4, Id { node: u64::MAX, part: 2 })] {
            assert_eq!(key_of(&path_of(key)), Some(key));
            assert!(ObjectPath::try_from(path_of(key)).is_ok());
        }
        assert_eq!(key_of("/org/a11y/atspi/accessible/1/2/3/4"), None);
        assert_eq!(key_of(NULL), None);
    }

    #[test]
    fn rules_match_all_or_any() {
        assert!(matches(&[true, true], 1) && !matches(&[true, false], 1));
        assert!(matches(&[true, false], 2) && !matches(&[false], 2) && matches(&[], 2));
        assert!(matches(&[false], 3) && !matches(&[true, false], 3));
    }
}
