//! What state things are in: <https://w3c.github.io/aria/#states_and_properties>

use crate::native::shows_several;
use crate::{Reader, Role};
use serde::{Deserialize, Serialize};
use spook_dom::forms::range::Slider;
use spook_dom::{Element, NodeId};

/// Something that is so or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Busy,
    /// Where the user is among several, such as pages or steps.
    Current,
    Disabled,
    /// It holds text that the user can change.
    Editable,
    /// It can be opened and closed.
    Expandable,
    Expanded,
    Focusable,
    HasPopup,
    Horizontal,
    Invalid,
    /// Nothing outside of it can be used.
    Modal,
    Multiline,
    /// What it holds is secret.
    Protected,
    ReadOnly,
    Required,
    Selectable,
    Selected,
    /// More than one thing in it can be chosen.
    TakesSeveral,
    Vertical,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct States(u32);

impl States {
    pub fn has(self, state: State) -> bool {
        self.0 & (1 << state as u32) != 0
    }

    pub fn set(&mut self, state: State, is_so: bool) {
        self.0 = self.0 & !(1 << state as u32) | u32::from(is_so) << state as u32;
    }
}

impl std::fmt::Debug for States {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "States({:b})", self.0)
    }
}

/// How something is checked or pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    Off,
    On,
    Mixed,
}

impl Mark {
    fn from_author(word: &str) -> Option<Self> {
        match word.to_ascii_lowercase().as_str() {
            "true" => Some(Self::On),
            "false" => Some(Self::Off),
            "mixed" => Some(Self::Mixed),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::On => "true",
            Self::Mixed => "mixed",
        }
    }
}

/// A value on a scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Range {
    /// `None` if nobody knows how far something is.
    pub now: Option<f64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Keyboard increment for a native range or number input.
    #[serde(default)]
    pub increment: Option<f64>,
}

impl Reader<'_> {
    fn is(&self, node: NodeId, attribute: &str) -> Option<bool> {
        match self.attribute(node, attribute)?.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    pub fn checked(&self, node: NodeId, role: Role) -> Option<Mark> {
        if !matches!(
            role,
            Role::Checkbox | Role::MenuItemCheckbox | Role::MenuItemRadio | Role::Radio | Role::Switch
        ) && !(matches!(role, Role::Option | Role::TreeItem) && self.words(node, "aria-checked").is_some())
        {
            return None;
        }
        let element = self.element(node)?;
        if element.is_html("input") && matches!(element.input_type(), "checkbox" | "radio") {
            let is_mixed = element.extra.as_ref().is_some_and(|extra| extra.indeterminate);
            let is_mixed = is_mixed && element.input_type() == "checkbox" && role != Role::Switch;
            return Some(match element.is_checked() {
                _ if is_mixed => Mark::Mixed,
                true => Mark::On,
                false => Mark::Off,
            });
        }
        let said = self.words(node, "aria-checked").and_then(|word| Mark::from_author(&word));
        // Only some can be both.
        let can_mix = matches!(role, Role::Checkbox | Role::MenuItemCheckbox | Role::Option | Role::TreeItem);
        Some(said.filter(|mark| can_mix || *mark != Mark::Mixed).unwrap_or(Mark::Off))
    }

    pub fn pressed(&self, node: NodeId, role: Role) -> Option<Mark> {
        Mark::from_author(&self.words(node, "aria-pressed").filter(|_| role == Role::Button)?)
    }

    pub(crate) fn states(&self, node: NodeId, role: Role) -> States {
        let mut states = States::default();
        let Some(element) = self.element(node) else { return states };
        let has = |name: &str| element.attr(name).is_some();
        let is = |name: &str| self.is(node, name) == Some(true);
        let is_field = element.is_text_control();
        let is_control = is_field || element.is_html("input") || element.is_html("select");
        let document = self.source.document;
        states.set(State::Busy, is("aria-busy"));
        let current = self.words(node, "aria-current");
        states.set(State::Current, current.is_some_and(|word| !word.eq_ignore_ascii_case("false")));
        states.set(State::Focusable, self.is_focusable(node));
        // An option's HTML disabledness excludes its select, but it cannot
        // be operated through a disabled control (including a fieldset).
        let owner_disabled = (element.is_html("option") || element.is_html("optgroup"))
            && document.select_of(node).is_some_and(|owner| document.is_disabled(owner));
        let disabled = owner_disabled || document.is_disabled(node) || self.is_disabled_by_author(node);
        states.set(State::Disabled, disabled);
        states.set(State::Modal, is("aria-modal") || element.extra.as_ref().is_some_and(|extra| extra.modal));

        let is_read_only = is_field && has("readonly") || is("aria-readonly");
        states.set(State::ReadOnly, is_read_only);
        let is_written = role == Role::TextBox && self.is(node, "aria-readonly") == Some(false);
        let is_editable = is_field && !has("readonly") || document.is_editing_host(node) || is_written;
        states.set(State::Editable, is_editable);
        states.set(State::Protected, element.is_html("input") && element.input_type() == "password");
        states.set(State::Required, is_control && has("required") || is("aria-required"));
        let invalid = self.words(node, "aria-invalid");
        states.set(State::Invalid, invalid.is_some_and(|word| !word.eq_ignore_ascii_case("false")));
        states.set(State::Multiline, element.is_html("textarea") || is("aria-multiline"));

        let is_choice = matches!(
            role,
            Role::Option
                | Role::Tab
                | Role::TreeItem
                | Role::GridCell
                | Role::ColumnHeader
                | Role::RowHeader
                | Role::Row
        );
        let selected = match element.is_html("option") {
            true => Some(document.is_selected(node)),
            false => self.is(node, "aria-selected").filter(|_| is_choice),
        };
        states.set(State::Selectable, selected.is_some() || matches!(role, Role::Option | Role::Tab));
        states.set(State::Selected, selected == Some(true));
        let takes_several = element.is_html("select") && has("multiple") || is("aria-multiselectable");
        states.set(State::TakesSeveral, takes_several);

        let expanded = self.expanded(node, element);
        states.set(State::Expandable, expanded.is_some());
        states.set(State::Expanded, expanded == Some(true));
        let popup = self.words(node, "aria-haspopup").map(|word| !word.eq_ignore_ascii_case("false"));
        let opens =
            element.is_html("select") && !shows_several(element) || element.is_html("input") && has("list");
        states.set(State::HasPopup, popup.unwrap_or(opens));

        let orientation = self.words(node, "aria-orientation").map(|word| word.to_ascii_lowercase());
        let usual = match role {
            Role::ScrollBar | Role::ListBox | Role::Menu | Role::Tree => Some("vertical"),
            Role::Slider
                if element.is_html("input")
                    && element.input_type() == "range"
                    && self.source.styles.get(&node).is_some_and(|style| style.writing.is_vertical()) =>
            {
                Some("vertical")
            }
            Role::Separator | Role::Slider | Role::TabList | Role::ToolBar | Role::MenuBar => {
                Some("horizontal")
            }
            _ => None,
        };
        let orientation = orientation.as_deref().or(usual);
        states.set(State::Horizontal, orientation == Some("horizontal"));
        states.set(State::Vertical, orientation == Some("vertical"));
        states
    }

    /// `aria-disabled` goes for all that is in an element as well.
    fn is_disabled_by_author(&self, node: NodeId) -> bool {
        std::iter::once(node).chain(self.ancestors(node)).find_map(|node| self.is(node, "aria-disabled"))
            == Some(true)
    }

    fn expanded(&self, node: NodeId, element: &Element) -> Option<bool> {
        if self.is_details_summary(node) {
            let details = self.source.document.parent(node)?;
            return Some(self.element(details)?.attr("open").is_some());
        }
        if let Some(target) = element.attr("popovertarget").filter(|_| element.is_html("button")) {
            let document = self.source.document;
            let popover = document.element_by_id(document.root_of(node), target)?;
            return Some(self.element(popover)?.extra.as_ref().is_some_and(|extra| extra.popover_open));
        }
        if element.is_picker_open() {
            return Some(true);
        }
        self.is(node, "aria-expanded")
    }

    /// Where a value is between others.
    pub(crate) fn range(&self, node: NodeId, role: Role) -> Option<Range> {
        let is_scale = matches!(
            role,
            Role::Meter | Role::ProgressBar | Role::ScrollBar | Role::Slider | Role::SpinButton
        );
        if !is_scale && !(role == Role::Separator && self.is_focusable(node)) {
            return None;
        }
        let element = self.element(node)?;
        let number =
            |name: &str| self.words(node, name)?.parse::<f64>().ok().filter(|number| number.is_finite());
        let range = match element.name.as_str() {
            "input" if element.input_type() == "range" => {
                let slider = Slider::new(element);
                Range {
                    now: Some(slider.sanitize(&self.source.host.value(node))),
                    min: Some(slider.min),
                    max: Some(slider.max),
                    increment: Some(slider.increment()),
                }
            }
            "input" if element.is_number_input() => {
                use spook_dom::forms::number::{parse, step, submitted};
                Range {
                    now: parse(&submitted(&self.source.host.value(node))),
                    min: element.attr("min").and_then(parse),
                    max: element.attr("max").and_then(parse),
                    increment: Some(step(element, 1.0).unwrap_or(1.0)),
                }
            }
            "input" => Range {
                now: self.source.host.value(node).parse().ok(),
                min: number("min"),
                max: number("max"),
                increment: None,
            },
            "progress" | "meter" => {
                let min = number("min").filter(|_| element.name == "meter").unwrap_or(0.0);
                let is_whole = |max: &f64| *max > 0.0 || element.name == "meter";
                let max = number("max").filter(is_whole).unwrap_or(1.0).max(min);
                let now = number("value").or((element.name == "meter").then_some(0.0));
                Range {
                    now: now.map(|now| now.clamp(min, max)),
                    min: Some(min),
                    max: Some(max),
                    increment: None,
                }
            }
            _ => {
                let has_end = role != Role::SpinButton;
                let min = number("aria-valuemin").or(has_end.then_some(0.0));
                let max = number("aria-valuemax").or(has_end.then_some(100.0));
                let middle = (role != Role::ProgressBar && has_end).then(|| match min.zip(max) {
                    Some((min, max)) => min + (max - min) / 2.0,
                    None => 0.0,
                });
                Range { now: number("aria-valuenow").or(middle), min, max, increment: None }
            }
        };
        Some(range)
    }

    /// What something holds, in words.
    pub(crate) fn value(&self, node: NodeId, role: Role) -> String {
        let Some(element) = self.element(node) else { return String::new() };
        if let Some(text) = self.words(node, "aria-valuetext") {
            return text;
        }
        if element.is_html("input") && element.input_type() == "password" {
            return "•".repeat(self.source.host.value(node).chars().count());
        }
        let is_input = element.is_html("input")
            && !matches!(
                element.input_type(),
                "button" | "checkbox" | "image" | "radio" | "reset" | "submit"
            );
        if is_input || element.is_html("textarea") {
            return self.source.host.value(node);
        }
        if element.is_html("select") {
            let names = self.chosen(node).into_iter().map(|option| self.name(option));
            return names.collect::<Vec<_>>().join(", ");
        }
        let is_scale = matches!(
            role,
            Role::Meter | Role::ProgressBar | Role::ScrollBar | Role::Slider | Role::SpinButton
        );
        self.words(node, "aria-valuenow").filter(|_| is_scale).unwrap_or_default()
    }

    /// The level of a heading or of something in a tree.
    pub(crate) fn level(&self, node: NodeId, role: Role) -> Option<u32> {
        let said =
            self.words(node, "aria-level").and_then(|level| level.parse().ok()).filter(|level| *level > 0);
        if role != Role::Heading {
            return said;
        }
        let digit = self.element(node)?.name.strip_prefix('h').and_then(|digit| digit.parse().ok());
        Some(said.or(digit).unwrap_or(2))
    }
}
