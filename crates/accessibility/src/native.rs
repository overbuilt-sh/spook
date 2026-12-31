//! Which role something has: <https://w3c.github.io/aria/#host_general_role>

use crate::{Reader, Role};
use spook_dom::{Element, Namespace, NodeData, NodeId};

/// Attributes that matter for all elements, so that authors who set them want
/// the element to be there:
/// <https://w3c.github.io/aria/#conflict_resolution_presentation_none>
const GLOBAL: [&str; 17] = [
    "aria-atomic",
    "aria-braillelabel",
    "aria-brailleroledescription",
    "aria-busy",
    "aria-controls",
    "aria-current",
    "aria-describedby",
    "aria-description",
    "aria-details",
    "aria-flowto",
    "aria-keyshortcuts",
    "aria-label",
    "aria-labelledby",
    "aria-live",
    "aria-owns",
    "aria-relevant",
    "aria-roledescription",
];

impl Reader<'_> {
    pub fn role(&self, node: NodeId) -> Role {
        if self.element(node).is_none() {
            return match self.source.document.data(node) {
                Some(NodeData::Text(_) | NodeData::CData(_)) => Role::Text,
                Some(NodeData::Document(_)) => Role::Document,
                _ => Role::None,
            };
        }
        if let Some(known) = self.roles.borrow().get(&node) {
            return known.unwrap_or(Role::Generic);
        }
        self.roles.borrow_mut().insert(node, None);
        let role = self.find_role(node);
        self.roles.borrow_mut().insert(node, Some(role));
        role
    }

    fn find_role(&self, node: NodeId) -> Role {
        let role = self.author_role(node).unwrap_or_else(|| self.native_role(node));
        // A popover is nothing before it shows.
        let is_closed = |element: &Element| element.attr("popover").is_some() && self.has_no_box(node);
        if role.is_plain() && self.element(node).is_some_and(is_closed) {
            return Role::None;
        }
        // <https://w3c.github.io/html-aam/#minimum-role>
        let is_more = |element: &Element| {
            let has = |name: &str| element.attr(name).is_some();
            element.namespace == Namespace::Html && (has("autofocus") || has("draggable") || has("popover"))
        };
        if role.is_plain() && self.element(node).is_some_and(is_more) { Role::Group } else { role }
    }

    /// The first role that the author gave, if it is one and can be used.
    fn author_role(&self, node: NodeId) -> Option<Role> {
        let words = self.attribute(node, "role")?;
        for word in words.split_ascii_whitespace() {
            match Role::from_author(word) {
                None => {}
                Some(Role::Region | Role::Form) if !self.has_author_name(node) => {}
                Some(Role::None) if self.is_wanted(node) => return None,
                role => return role,
            }
        }
        None
    }

    /// Whether something has to be there, even if its author said it is not.
    fn is_wanted(&self, node: NodeId) -> bool {
        self.is_focusable(node) || GLOBAL.iter().any(|name| self.words(node, name).is_some())
    }

    /// Whether the author gave it a name.
    pub(crate) fn has_author_name(&self, node: NodeId) -> bool {
        self.has_aria_name(node) || self.words(node, "title").is_some()
    }

    fn has_aria_name(&self, node: NodeId) -> bool {
        self.words(node, "aria-label").is_some() || !self.labelled_by(node).is_empty()
    }

    fn native_role(&self, node: NodeId) -> Role {
        let Some(element) = self.element(node) else { return Role::None };
        match element.namespace {
            Namespace::Html => self.html_role(node, element),
            Namespace::Svg => self.svg_role(node, element),
            Namespace::MathMl if element.name == "math" => Role::Math,
            Namespace::MathMl if element.name == "a" && element.link().is_some() => Role::Link,
            _ => Role::Generic,
        }
    }

    /// <https://w3c.github.io/html-aam/#html-element-role-mappings>
    fn html_role(&self, node: NodeId, element: &Element) -> Role {
        let has = |name: &str| element.attr(name).is_some();
        match element.name.as_str() {
            "a" | "area" if has("href") => Role::Link,
            "abbr" => Role::HtmlAbbr,
            "address" | "details" | "fieldset" | "hgroup" | "optgroup" => Role::Group,
            "article" => Role::Article,
            "aside" if self.is_in_section(node, false) && !self.has_author_name(node) => Role::Generic,
            "aside" => Role::Complementary,
            "audio" => Role::HtmlAudio,
            "blockquote" => Role::Blockquote,
            "button" => Role::Button,
            "canvas" => Role::HtmlCanvas,
            "caption" => self.in_table(node, Role::Caption),
            "cite" => Role::HtmlCite,
            "code" => Role::Code,
            "datalist" => Role::ListBox,
            "dd" => Role::Definition,
            "del" | "s" => Role::Deletion,
            "dfn" | "dt" => Role::Term,
            "dialog" => Role::Dialog,
            "dir" | "dl" | "menu" | "ol" | "ul" => Role::List,
            "em" => Role::Emphasis,
            "embed" => Role::HtmlEmbed,
            "figcaption" => Role::Caption,
            "figure" => Role::Figure,
            "footer" if self.is_in_section(node, true) => Role::SectionFooter,
            "footer" => Role::ContentInfo,
            "form" => Role::Form,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Role::Heading,
            "header" if self.is_in_section(node, true) => Role::SectionHeader,
            "header" => Role::Banner,
            "hr" => Role::Separator,
            "iframe" | "frame" => Role::HtmlIframe,
            "img" => self.image_role(node, element),
            "input" => input_role(element),
            "ins" => Role::Insertion,
            "kbd" => Role::HtmlKbd,
            "label" => Role::HtmlLabel,
            "legend" => Role::HtmlLegend,
            "li" if self.is_in_list(node) => Role::ListItem,
            "main" => Role::Main,
            "map" => Role::HtmlMap,
            "mark" => Role::Mark,
            "meter" => Role::Meter,
            "nav" => Role::Navigation,
            "object" => Role::HtmlObject,
            "option" => Role::Option,
            "output" => Role::Status,
            "p" => Role::Paragraph,
            "progress" => Role::ProgressBar,
            "rp" => Role::HtmlRp,
            "rt" => Role::HtmlRt,
            "ruby" => Role::HtmlRuby,
            "search" => Role::Search,
            "section" if self.has_author_name(node) => Role::Region,
            "select" => match shows_several(element) {
                true => Role::ListBox,
                false => Role::ComboBox,
            },
            "strong" => Role::Strong,
            "sub" => Role::Subscript,
            "summary" if self.is_details_summary(node) => Role::HtmlSummary,
            "sup" => Role::Superscript,
            "table" => Role::Table,
            "tbody" | "tfoot" | "thead" => self.in_table(node, Role::RowGroup),
            "td" => self.in_table(node, Role::Cell),
            "textarea" => Role::TextBox,
            "th" => self.in_table(node, self.header_role(node, element)),
            "time" => Role::Time,
            "tr" => self.in_table(node, Role::Row),
            "var" => Role::HtmlVar,
            "video" => Role::HtmlVideo,
            _ => Role::Generic,
        }
    }

    /// Whether something is in a part of the page. `<main>` is one for headers
    /// and footers.
    fn is_in_section(&self, node: NodeId, counts_main: bool) -> bool {
        self.ancestors(node).any(|around| {
            let Some(element) = self.element(around).filter(|e| e.namespace == Namespace::Html) else {
                return false;
            };
            match element.name.as_str() {
                "article" | "aside" | "nav" => true,
                "main" => counts_main,
                "section" => counts_main || self.role(around) != Role::Generic,
                _ => false,
            }
        })
    }

    /// Whether the nearest thing around an item that says anything is a list.
    fn is_in_list(&self, node: NodeId) -> bool {
        let is_list = |node: NodeId| {
            self.element(node).is_some_and(|e| ["dir", "menu", "ol", "ul"].iter().any(|name| e.is_html(name)))
        };
        let around = self.ancestors(node).find(|n| is_list(*n) || !self.role(*n).is_plain());
        around.is_some_and(|around| self.role(around) == Role::List)
    }

    pub(crate) fn is_details_summary(&self, node: NodeId) -> bool {
        self.source.document.parent(node).is_some_and(|parent| {
            self.is_html(parent, "details") && self.child_named(parent, "summary") == Some(node)
        })
    }

    /// The `<table>` that something is a part of.
    pub(crate) fn table_of(&self, node: NodeId) -> Option<NodeId> {
        self.source.document.ancestors(node).find(|around| self.is_html(*around, "table"))
    }

    /// The role of a part of a table, which is only one if the table is.
    fn in_table(&self, node: NodeId, role: Role) -> Role {
        match self.table_of(node).map(|table| self.role(table)) {
            None | Some(Role::Table) => role,
            Some(Role::Grid | Role::TreeGrid) if role == Role::Cell => Role::GridCell,
            Some(Role::Grid | Role::TreeGrid) => role,
            Some(_) => Role::Generic,
        }
    }

    /// Whether a `<th>` is for its column or its row.
    fn header_role(&self, node: NodeId, element: &Element) -> Role {
        match element.attr("scope").unwrap_or("").to_ascii_lowercase().as_str() {
            "col" | "colgroup" => return Role::ColumnHeader,
            "row" | "rowgroup" => return Role::RowHeader,
            _ => {}
        }
        let document = self.source.document;
        let row = document.parent(node);
        let has_data = row.is_some_and(|row| document.children(row).any(|cell| self.is_html(cell, "td")));
        if has_data { Role::RowHeader } else { Role::ColumnHeader }
    }

    fn image_role(&self, node: NodeId, element: &Element) -> Role {
        let has = |name: &str| element.attr(name).is_some_and(|value| !value.trim().is_empty());
        if has("alt") || self.has_aria_name(node) || element.attr("tabindex").is_some() {
            return Role::Image;
        }
        let shows = has("src") || has("srcset") || has("title");
        if element.attr("alt").is_none() && shows { Role::Image } else { Role::None }
    }

    /// <https://w3c.github.io/svg-aam/#mapping_role_table>
    fn svg_role(&self, node: NodeId, element: &Element) -> Role {
        let is_named = || {
            self.has_aria_name(node)
                || self.svg_child(node, "title").is_some()
                || self.svg_child(node, "desc").is_some()
        };
        match element.name.as_str() {
            "svg" => Role::GraphicsDocument,
            "a" if element.link().is_some() => Role::Link,
            "image" => match self.svg_child(node, "title") {
                Some(title) if !self.has_aria_name(node) && self.is_blank(title) => Role::None,
                _ => Role::Image,
            },
            "text" => Role::Group,
            "foreignObject" | "g" if is_named() => Role::Group,
            "use" | "symbol" if is_named() => Role::GraphicsObject,
            "circle" | "ellipse" | "line" | "mesh" | "path" | "polygon" | "polyline" | "rect"
                if is_named() =>
            {
                Role::GraphicsSymbol
            }
            _ => Role::Generic,
        }
    }

    fn is_blank(&self, node: NodeId) -> bool {
        self.source.document.text_content(node).trim().is_empty()
    }

    /// The first child of an SVG element of that name.
    pub(crate) fn svg_child(&self, node: NodeId, name: &str) -> Option<NodeId> {
        let is_it = |element: &Element| element.namespace == Namespace::Svg && element.name == name;
        self.source.document.children(node).find(|child| self.element(*child).is_some_and(is_it))
    }
}

/// Whether a `<select>` is a list, and not a button that opens one.
pub(crate) fn shows_several(element: &Element) -> bool {
    let size = element.attr("size").and_then(|size| size.trim().parse::<u32>().ok());
    element.attr("multiple").is_some() || size.is_some_and(|size| size > 1)
}

fn input_role(element: &Element) -> Role {
    let has_choices = element.attr("list").is_some();
    match element.input_type() {
        "text" | "search" | "tel" | "url" | "email" if has_choices => Role::ComboBox,
        "button" | "image" | "reset" | "submit" => Role::Button,
        "checkbox" if element.attr("switch").is_some() => Role::Switch,
        "checkbox" => Role::Checkbox,
        "color" => Role::HtmlInputColor,
        "date" => Role::HtmlInputDate,
        "datetime-local" => Role::HtmlInputDatetimeLocal,
        "file" => Role::HtmlInputFile,
        "hidden" => Role::None,
        "month" => Role::HtmlInputMonth,
        "number" => Role::SpinButton,
        "password" => Role::HtmlInputPassword,
        "radio" => Role::Radio,
        "range" => Role::Slider,
        "search" => Role::SearchBox,
        "time" => Role::HtmlInputTime,
        "week" => Role::HtmlInputWeek,
        _ => Role::TextBox,
    }
}
