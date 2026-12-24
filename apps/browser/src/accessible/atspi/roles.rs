//! What things are called on the accessibility bus. The numbers are those of
//! <https://gitlab.gnome.org/GNOME/at-spi2-core/-/blob/main/atspi/atspi-constants.h>,
//! and which one stands for a role is up to <https://w3c.github.io/core-aam/>.

use crate::accessible::scene::is_field;
use spook_engine::accessibility::{Mark, Node, Role, State};

pub const APPLICATION: u32 = 75;
pub const FRAME: u32 = 23;
const PANEL: u32 = 39;
const LANDMARK: u32 = 110;
const STATIC: u32 = 116;
const TOGGLE_BUTTON: u32 = 62;

pub fn number(node: &Node, is_in_page: bool) -> u32 {
    match node.role {
        Role::Alert => 101,
        Role::AlertDialog => 2,
        Role::Application | Role::HtmlEmbed | Role::HtmlObject => 78,
        Role::Article => 109,
        Role::Blockquote => 105,
        Role::Button if node.pressed.is_some() => TOGGLE_BUTTON,
        Role::Button | Role::HtmlInputFile | Role::HtmlInputColor => 43,
        Role::Caption => 81,
        Role::Cell | Role::GridCell => 56,
        Role::Checkbox => 7,
        Role::ColumnHeader => 57,
        Role::ComboBox => 11,
        Role::Comment | Role::Note | Role::DocNotice | Role::DocTip => 97,
        Role::Definition => 108,
        Role::Deletion => 125,
        Role::Dialog => 16,
        // The interface is no document that someone reads.
        Role::Document | Role::GraphicsDocument if is_in_page => 95,
        Role::Heading | Role::DocSubtitle => 83,
        Role::Image | Role::DocCover | Role::GraphicsSymbol => 27,
        Role::Insertion => 126,
        Role::Link | Role::DocBacklink | Role::DocBiblioref | Role::DocGlossref | Role::DocNoteref => 88,
        Role::List => 31,
        Role::ListBox => 98,
        Role::ListItem | Role::Option | Role::DocBiblioentry | Role::DocEndnote => 32,
        Role::Log => 111,
        Role::Mark => 127,
        Role::Marquee => 112,
        Role::Math => 113,
        Role::Menu => 33,
        Role::MenuBar => 34,
        Role::MenuItem => 35,
        Role::MenuItemCheckbox => 8,
        Role::MenuItemRadio => 45,
        Role::Meter => 103,
        Role::Paragraph => 73,
        Role::ProgressBar => 42,
        Role::Radio => 44,
        Role::Row => 90,
        Role::RowHeader => 58,
        Role::ScrollBar => 48,
        Role::SectionFooter => 72,
        Role::SectionHeader => 71,
        Role::Separator | Role::DocPagebreak => 50,
        Role::Slider => 51,
        Role::SpinButton => 52,
        Role::Status => 54,
        Role::Subscript => 119,
        Role::Suggestion => 128,
        Role::Superscript => 120,
        Role::Switch | Role::HtmlSummary => TOGGLE_BUTTON,
        Role::Tab => 37,
        Role::Table | Role::Grid => 55,
        Role::TabList => 38,
        Role::TabPanel => 49,
        Role::Term => 122,
        Role::TextBox | Role::SearchBox => 79,
        Role::Timer => 115,
        Role::ToolBar => 63,
        Role::Tooltip => 64,
        Role::Tree => 65,
        Role::TreeGrid => 66,
        Role::TreeItem => 91,
        Role::DocFootnote => 124,
        Role::HtmlAudio => 106,
        Role::HtmlVideo => 107,
        Role::HtmlCanvas => 6,
        Role::HtmlIframe => 28,
        Role::HtmlInputPassword => 40,
        Role::HtmlInputDate
        | Role::HtmlInputDatetimeLocal
        | Role::HtmlInputMonth
        | Role::HtmlInputTime
        | Role::HtmlInputWeek => 12,
        Role::HtmlLabel | Role::HtmlLegend => 29,
        Role::Text
        | Role::Code
        | Role::Emphasis
        | Role::Strong
        | Role::Time
        | Role::HtmlAbbr
        | Role::HtmlCite
        | Role::HtmlKbd
        | Role::HtmlRp
        | Role::HtmlRt
        | Role::HtmlRuby
        | Role::HtmlVar => STATIC,
        role if is_landmark(role) => LANDMARK,
        _ => PANEL,
    }
}

/// Whether something is a part of a page that people go to directly.
fn is_landmark(role: Role) -> bool {
    matches!(
        role,
        Role::Banner
            | Role::Complementary
            | Role::ContentInfo
            | Role::Form
            | Role::Main
            | Role::Navigation
            | Role::Region
            | Role::Search
            | Role::DocAcknowledgments
            | Role::DocAfterword
            | Role::DocAppendix
            | Role::DocBibliography
            | Role::DocChapter
            | Role::DocConclusion
            | Role::DocCredits
            | Role::DocEndnotes
            | Role::DocEpilogue
            | Role::DocErrata
            | Role::DocForeword
            | Role::DocGlossary
            | Role::DocIndex
            | Role::DocIntroduction
            | Role::DocPagelist
            | Role::DocPart
            | Role::DocPreface
            | Role::DocPrologue
            | Role::DocToc
    )
}

pub const ACTIVE: u32 = 1;
const BUSY: u32 = 3;
const CHECKED: u32 = 4;
const COLLAPSED: u32 = 5;
pub const DEFUNCT: u32 = 6;
const EDITABLE: u32 = 7;
pub const ENABLED: u32 = 8;
const EXPANDABLE: u32 = 9;
const EXPANDED: u32 = 10;
const FOCUSABLE: u32 = 11;
pub const FOCUSED: u32 = 12;
const HORIZONTAL: u32 = 14;
const MODAL: u32 = 16;
const MULTI_LINE: u32 = 17;
const MULTISELECTABLE: u32 = 18;
const PRESSED: u32 = 20;
const SELECTABLE: u32 = 22;
const SELECTED: u32 = 23;
pub const SENSITIVE: u32 = 24;
pub const SHOWING: u32 = 25;
const SINGLE_LINE: u32 = 26;
const VERTICAL: u32 = 29;
pub const VISIBLE: u32 = 30;
const INDETERMINATE: u32 = 32;
const REQUIRED: u32 = 33;
const INVALID_ENTRY: u32 = 36;
const SUPPORTS_AUTOCOMPLETION: u32 = 37;
const CHECKABLE: u32 = 41;
const HAS_POPUP: u32 = 42;
const READ_ONLY: u32 = 43;

/// The state on the bus that stands for one of ours, and the name of it there.
/// `None` if it has none, or says the opposite.
pub fn state(state: State) -> Option<(u32, &'static str)> {
    Some(match state {
        State::Busy => (BUSY, "busy"),
        State::Editable => (EDITABLE, "editable"),
        State::Expandable => (EXPANDABLE, "expandable"),
        State::Expanded => (EXPANDED, "expanded"),
        State::Focusable => (FOCUSABLE, "focusable"),
        State::HasPopup => (HAS_POPUP, "has-popup"),
        State::Horizontal => (HORIZONTAL, "horizontal"),
        State::Invalid => (INVALID_ENTRY, "invalid-entry"),
        State::Modal => (MODAL, "modal"),
        State::Multiline => (MULTI_LINE, "multi-line"),
        State::ReadOnly => (READ_ONLY, "read-only"),
        State::Required => (REQUIRED, "required"),
        State::Selectable => (SELECTABLE, "selectable"),
        State::Selected => (SELECTED, "selected"),
        State::TakesSeveral => (MULTISELECTABLE, "multiselectable"),
        State::Vertical => (VERTICAL, "vertical"),
        State::Current => (ACTIVE, "active"),
        State::Disabled | State::Protected => return None,
    })
}

const ALL: [State; 17] = [
    State::Busy,
    State::Current,
    State::Editable,
    State::Expandable,
    State::Expanded,
    State::Focusable,
    State::HasPopup,
    State::Horizontal,
    State::Invalid,
    State::Modal,
    State::Multiline,
    State::ReadOnly,
    State::Required,
    State::Selectable,
    State::Selected,
    State::TakesSeveral,
    State::Vertical,
];

/// The state that something checked or pressed is in, and its name.
pub fn mark(node: &Node) -> (u32, &'static str) {
    match node.checked.or(node.pressed) {
        Some(Mark::Mixed) => (INDETERMINATE, "indeterminate"),
        _ if node.pressed.is_some() => (PRESSED, "pressed"),
        _ => (CHECKED, "checked"),
    }
}

pub fn states(node: &Node) -> Vec<u32> {
    let mut found = vec![VISIBLE];
    if !node.states.has(State::Disabled) {
        found.extend([ENABLED, SENSITIVE]);
    }
    found.extend(ALL.into_iter().filter(|own| node.states.has(*own)).filter_map(|own| Some(state(own)?.0)));
    if node.states.has(State::Expandable) && !node.states.has(State::Expanded) {
        found.push(COLLAPSED);
    }
    if is_field(node) && !node.states.has(State::Multiline) {
        found.push(SINGLE_LINE);
    }
    if node.checked.is_some() {
        found.push(CHECKABLE);
    }
    if !matches!(node.checked.or(node.pressed), None | Some(Mark::Off)) {
        found.push(mark(node).0);
    }
    if node.range.is_some_and(|range| range.now.is_none()) && node.role == Role::ProgressBar {
        found.push(INDETERMINATE);
    }
    let details = node.details.as_ref();
    if details.is_some_and(|details| !matches!(&*details.autocomplete, "" | "none")) {
        found.push(SUPPORTS_AUTOCOMPLETION);
    }
    found
}

/// The two numbers that a set of states is sent as.
pub fn bits(states: &[u32]) -> Vec<u32> {
    let all = states.iter().fold(0u64, |all, state| all | 1 << state);
    vec![all as u32, (all >> 32) as u32]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_bits() {
        assert_eq!(bits(&[ACTIVE, FOCUSED, INVALID_ENTRY]), [1 << 1 | 1 << 12, 1 << 4]);
    }
}
