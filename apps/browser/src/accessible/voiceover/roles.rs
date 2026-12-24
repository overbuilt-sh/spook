//! What things are called on macOS. Which name stands for a role is up to
//! <https://w3c.github.io/core-aam/> and <https://w3c.github.io/html-aam/>.

use crate::accessible::scene::is_landmark;
use spook_engine::accessibility::{Node, Role, State};

/// The role and the subrole, and words for people if macOS has none for them.
pub type Kind = (&'static str, &'static str, &'static str);

pub const WEB_AREA: &str = "AXWebArea";

/// `is_page` is for the document of a web page or of a frame in one.
pub fn kind(node: &Node, is_page: bool) -> Kind {
    let has = |state| node.states.has(state);
    let group = |subrole, words| ("AXGroup", subrole, words);
    match node.role {
        Role::Document if is_page => (WEB_AREA, "", "HTML content"),
        Role::Document => group("AXDocument", "document"),
        Role::Alert => group("AXApplicationAlert", "alert"),
        Role::AlertDialog => group("AXApplicationAlertDialog", "alert dialog"),
        Role::Dialog => group("AXApplicationDialog", "dialog"),
        Role::Application => group("AXLandmarkApplication", "application"),
        Role::Article => group("AXDocumentArticle", "article"),
        Role::Banner => group("AXLandmarkBanner", "banner"),
        Role::Complementary => group("AXLandmarkComplementary", "complementary"),
        Role::ContentInfo => group("AXLandmarkContentInfo", "content information"),
        Role::Form => group("AXLandmarkForm", "form"),
        Role::Main => group("AXLandmarkMain", "main"),
        Role::Navigation => group("AXLandmarkNavigation", "navigation"),
        Role::Region => group("AXLandmarkRegion", "region"),
        Role::Search => group("AXLandmarkSearch", "search"),
        role if is_landmark(role) => group("AXLandmarkRegion", "region"),
        Role::Definition => group("AXDefinition", "definition"),
        Role::Term => group("AXTerm", "term"),
        Role::Feed => group("AXApplicationGroup", "feed"),
        Role::Figure => group("", "figure"),
        Role::Log => group("AXApplicationLog", "log"),
        Role::Marquee => group("AXApplicationMarquee", "marquee"),
        Role::Status => group("AXApplicationStatus", "status"),
        Role::Timer => group("AXApplicationTimer", "timer"),
        Role::Math => group("AXDocumentMath", "math"),
        Role::Note | Role::DocNotice | Role::DocTip => group("AXDocumentNote", "note"),
        Role::TabPanel => group("AXTabPanel", "tab panel"),
        Role::Tooltip => group("AXUserInterfaceTooltip", "tooltip"),
        Role::Blockquote => group("AXBlockquote", "blockquote"),
        Role::HtmlAudio => group("AXAudio", "audio playback"),
        Role::HtmlVideo => group("AXVideo", "video playback"),
        Role::HtmlIframe => group("", "frame"),
        Role::Button if node.pressed.is_some() => ("AXCheckBox", "AXToggle", ""),
        Role::Button if has(State::HasPopup) => ("AXPopUpButton", "", ""),
        Role::Button | Role::HtmlInputFile => ("AXButton", "", ""),
        Role::HtmlInputColor => ("AXColorWell", "", ""),
        Role::HtmlSummary => ("AXDisclosureTriangle", "", ""),
        Role::Checkbox => ("AXCheckBox", "", ""),
        Role::Switch => ("AXCheckBox", "AXSwitch", ""),
        Role::Radio => ("AXRadioButton", "", ""),
        Role::RadioGroup => ("AXRadioGroup", "", ""),
        Role::Tab => ("AXRadioButton", "AXTabButton", ""),
        Role::TabList => ("AXTabGroup", "", ""),
        Role::ComboBox if has(State::Editable) => ("AXComboBox", "", ""),
        Role::ComboBox => ("AXPopUpButton", "", ""),
        Role::HtmlInputPassword => ("AXTextField", "AXSecureTextField", ""),
        Role::SearchBox => ("AXTextField", "AXSearchField", ""),
        Role::TextBox if has(State::Multiline) => ("AXTextArea", "", ""),
        Role::TextBox
        | Role::HtmlInputDate
        | Role::HtmlInputDatetimeLocal
        | Role::HtmlInputMonth
        | Role::HtmlInputTime
        | Role::HtmlInputWeek => ("AXTextField", "", ""),
        Role::SpinButton => ("AXIncrementor", "", ""),
        Role::Slider => ("AXSlider", "", ""),
        Role::ScrollBar => ("AXScrollBar", "", ""),
        Role::Meter => ("AXLevelIndicator", "AXMeter", "meter"),
        Role::ProgressBar => ("AXProgressIndicator", "", ""),
        Role::Separator | Role::DocPagebreak => ("AXSplitter", "", ""),
        Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader => ("AXCell", "", ""),
        Role::Row => ("AXRow", "AXTableRow", ""),
        Role::Table | Role::Grid | Role::TreeGrid => ("AXTable", "", ""),
        Role::Tree => ("AXOutline", "", ""),
        Role::TreeItem => ("AXRow", "AXOutlineRow", ""),
        Role::List => ("AXList", "AXContentList", ""),
        Role::ListBox => ("AXList", "", ""),
        Role::Heading | Role::DocSubtitle => ("AXHeading", "", "heading"),
        Role::Image | Role::DocCover | Role::GraphicsSymbol | Role::HtmlCanvas => ("AXImage", "", ""),
        // Drawings with parts are for going through them.
        Role::GraphicsDocument if node.children.is_empty() => ("AXImage", "", ""),
        Role::GraphicsDocument => group("AXDocument", "document"),
        Role::Link | Role::DocBacklink | Role::DocBiblioref | Role::DocGlossref | Role::DocNoteref => {
            ("AXLink", "", "")
        }
        Role::Menu => ("AXMenu", "", ""),
        Role::MenuBar => ("AXMenuBar", "", ""),
        Role::MenuItem | Role::MenuItemCheckbox | Role::MenuItemRadio => ("AXMenuItem", "", ""),
        Role::ToolBar => ("AXToolbar", "", ""),
        Role::Text | Role::Option => ("AXStaticText", "", ""),
        _ => group("", ""),
    }
}

/// Whether something only matters for what is in it.
pub fn is_plain(node: &Node) -> bool {
    let is_for_looks = matches!(
        node.role,
        Role::Generic
            | Role::None
            | Role::Paragraph
            | Role::RowGroup
            | Role::Code
            | Role::Emphasis
            | Role::Strong
            | Role::Mark
            | Role::Time
            | Role::Subscript
            | Role::Superscript
            | Role::Insertion
            | Role::Deletion
            | Role::HtmlAbbr
            | Role::HtmlCite
            | Role::HtmlKbd
            | Role::HtmlLabel
            | Role::HtmlRuby
            | Role::HtmlVar
    );
    is_for_looks && node.name.is_empty() && !node.states.has(State::Focusable)
        || node.role == Role::Text && node.name.trim().is_empty()
}

/// Whether what is in something is read along with it, and not once more.
pub fn is_whole(node: &Node) -> bool {
    node.role.is_leaf()
        || matches!(
            node.role,
            Role::Link
                | Role::Heading
                | Role::MenuItem
                | Role::HtmlSummary
                | Role::DocBacklink
                | Role::DocBiblioref
                | Role::DocGlossref
                | Role::DocNoteref
        )
}

/// Whether something does something when it is pressed.
pub fn is_pressable(node: &Node) -> bool {
    matches!(
        node.role,
        Role::Button
            | Role::Checkbox
            | Role::ComboBox
            | Role::HtmlInputColor
            | Role::HtmlInputFile
            | Role::HtmlSummary
            | Role::Link
            | Role::MenuItem
            | Role::MenuItemCheckbox
            | Role::MenuItemRadio
            | Role::Option
            | Role::Radio
            | Role::Switch
            | Role::Tab
            | Role::TreeItem
    ) || node.states.has(State::Focusable)
}
