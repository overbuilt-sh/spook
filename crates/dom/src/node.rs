use std::sync::Arc;

/// Script-independent restoration data. Files never enter session history.
#[derive(Debug, PartialEq, Eq)]
pub enum CustomFormState {
    Text(String),
    List(Vec<(String, String)>),
}

/// A generational handle to a node in one [`Document`](crate::Document).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct NodeId {
    pub(crate) index: u32,
    pub(crate) generation: u32,
}

impl NodeId {
    /// Where the node is among all of them. Another one can take this place
    /// once it is gone.
    pub fn index(self) -> usize {
        self.index as usize
    }

    /// A number that stands for this handle and no other.
    pub fn to_bits(self) -> u64 {
        u64::from(self.generation) << 32 | u64::from(self.index)
    }

    pub fn from_bits(bits: u64) -> Self {
        Self { index: bits as u32, generation: (bits >> 32) as u32 }
    }
}

/// <https://infra.spec.whatwg.org/#namespaces>
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Namespace {
    #[default]
    Html,
    Svg,
    MathMl,
    /// The null namespace.
    None,
    Other(Arc<str>),
}

impl Namespace {
    pub const HTML: &str = "http://www.w3.org/1999/xhtml";
    pub const SVG: &str = "http://www.w3.org/2000/svg";
    pub const MATHML: &str = "http://www.w3.org/1998/Math/MathML";
    pub const XLINK: &str = "http://www.w3.org/1999/xlink";
    pub const XML: &str = "http://www.w3.org/XML/1998/namespace";
    pub const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

    /// An empty string means no namespace.
    pub fn from_uri(uri: &str) -> Self {
        match uri {
            "" => Self::None,
            Self::HTML => Self::Html,
            Self::SVG => Self::Svg,
            Self::MATHML => Self::MathMl,
            other => Self::Other(other.into()),
        }
    }

    pub fn uri(&self) -> Option<&str> {
        match self {
            Self::Html => Some(Self::HTML),
            Self::Svg => Some(Self::SVG),
            Self::MathMl => Some(Self::MATHML),
            Self::None => None,
            Self::Other(uri) => Some(uri),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attribute {
    /// The qualified name, prefix included.
    pub name: String,
    pub value: String,
    pub namespace: Option<Arc<str>>,
}

impl Attribute {
    /// An attribute without a namespace.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self { name: name.into(), value: value.into(), namespace: None }
    }

    /// Only names in a namespace can have a prefix; otherwise a colon is part
    /// of the local name.
    pub fn prefix(&self) -> Option<&str> {
        self.namespace.as_ref()?;
        self.name.split_once(':').map(|(prefix, _)| prefix)
    }

    pub fn local_name(&self) -> &str {
        match self.prefix() {
            Some(prefix) => &self.name[prefix.len() + 1..],
            None => &self.name,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Element {
    /// The local name. In lower case for elements from the HTML parser, but
    /// for some from SVG.
    pub name: String,
    pub namespace: Namespace,
    pub prefix: Option<Arc<str>>,
    pub attributes: Vec<Attribute>,
    /// What few elements have.
    pub extra: Option<Box<Extra>>,
}

/// <https://html.spec.whatwg.org/multipage/custom-elements.html#valid-custom-element-name>
pub fn is_custom_element_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.contains('-')
        && !name.contains(|c: char| {
            c.is_ascii_uppercase() || matches!(c, '\0' | '\t' | '\n' | '\x0c' | '\r' | ' ' | '/' | '>')
        })
        && !matches!(
            name,
            "annotation-xml"
                | "color-profile"
                | "font-face"
                | "font-face-src"
                | "font-face-uri"
                | "font-face-format"
                | "font-face-name"
                | "missing-glyph"
        )
}

/// What animation elements make of an element:
/// <https://svgwg.org/specs/animations/>
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Animated {
    /// What attributes are for now, without changing them.
    pub attributes: Vec<(String, String)>,
    /// Properties, over those from style sheets.
    pub properties: Vec<(String, String)>,
    /// The transform that `<animateMotion>` adds.
    pub motion: Option<[f32; 6]>,
}

impl Animated {
    pub fn has(&self, attribute: &str) -> bool {
        self.attributes.iter().any(|(name, _)| name == attribute)
    }
}

/// The direction of a text control's selection, independent of its sorted offsets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionDirection {
    #[default]
    None,
    Forward,
    Backward,
}

/// DOMString keys preserve lone surrogates. The insertion number lets live
/// iterators find the next name after arbitrary deletions, including clear().
pub type CustomStates = indexmap::IndexMap<Box<[u16]>, usize>;

/// State of an element that its attributes do not show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    /// The fragment that holds what is inside a `<template>`.
    pub content: Option<NodeId>,
    pub shadow_root: Option<NodeId>,
    /// Attributes that scripts hold as nodes.
    pub attribute_nodes: Vec<NodeId>,
    /// The value of a form control, once it differs from the attribute.
    /// On an output the text is always current, so this saves the default.
    pub value: Option<String>,
    /// Type or range constraint changes can sanitize a clean value. Such
    /// a value still follows the next change to the value attribute.
    pub value_from_type: bool,
    /// Whether a checkbox or radio button is checked, or an option selected,
    /// once that was changed.
    pub checked: Option<bool>,
    /// The option that this is a copy of, in the `<selectedcontent>` of a list
    /// that allows several choices. Its selectedness follows that option.
    pub source_option: Option<NodeId>,
    /// Whether a control stopped following its checked or selected attribute.
    pub dirty_checked: bool,
    pub indeterminate: bool,
    /// The names of the files that were chosen.
    pub files: Box<[String]>,
    /// What the addresses of an `<img>` were relative to when it chose its
    /// picture, once that differs from what they are relative to now.
    pub picture_base: Option<Arc<str>>,
    /// A date may show parts even when its submitted value is empty.
    pub date: Option<Box<crate::forms::date::DateEdit>>,
    /// The valid types on the root of an active view transition.
    pub view_types: Option<Arc<Vec<String>>>,
    /// The value of `nonce`, once it differs from the attribute.
    pub nonce: Option<String>,
    /// How much larger a script made what is in an `<svg>`, and how far it
    /// moved it.
    pub zoom: Option<[f32; 3]>,
    pub animated: Option<Animated>,
    /// Whether the policy of the page forbids what is in its `style` attribute.
    pub has_blocked_style: bool,
    /// The `is` value supplied at creation. Changing an attribute later
    /// cannot change which definition an element or its clone will use.
    pub is_value: Option<Box<str>>,
    /// Whether this custom element has its class.
    pub defined: bool,
    /// Only allocated when the component actually sets a state. Copies made
    /// for incremental style updates share the old membership until a write.
    pub custom_states: Option<Arc<CustomStates>>,
    /// Whether the element has a form-associated custom element definition.
    pub form_associated: bool,
    pub form_state: Option<Arc<CustomFormState>>,
    /// A built-in custom error or any validity flag set by ElementInternals.
    pub custom_invalid: bool,
    /// Length constraints apply only when the user last changed the value.
    pub user_edited: bool,
    /// A committed edit or form submission enables :user-valid/:user-invalid.
    /// Later script changes update that feedback until the next reset.
    pub user_validity: bool,
    /// Selected text in a control, in UTF-16 units.
    pub selection: (u32, u32),
    pub selection_direction: SelectionDirection,
    /// The part of the text in a control that an input method still changes.
    pub composing: Option<(u32, u32)>,
    /// The form a control belongs to because of where the parser found it.
    pub form: Option<NodeId>,
    /// Whether scripts will not run this `<script>` again.
    pub already_started: bool,
    /// The text that this `<script>` may run, if a script set it or changed
    /// what the parser is still reading.
    pub trusted_text: Option<Box<str>>,
    /// Whether the parser of its document made this `<script>`, `<link>` or
    /// `<style>`, and so decides when a script runs.
    pub parser_inserted: bool,
    /// Whether this `<link>` was disabled once and no longer is, so its style
    /// sheet applies even if it is an alternate one.
    pub explicitly_enabled: bool,
    /// Whether its tag had two attributes of the same name.
    pub had_duplicates: bool,
    /// How many lines, and characters in the last of them, came before the text
    /// of this `<style>` in the page.
    pub text_start: (u32, u32),
    /// Whether scripts were told that this `<details>` is open.
    pub told_open: bool,
    /// Whether this shows as a popover.
    pub popover_open: bool,
    /// Whether the page shows the options of this `<select>`.
    pub picker_open: bool,
    /// Whether this is a dialog that blocks the rest of the page.
    pub modal: bool,
    pub fullscreen: bool,
    /// How a film or sound is, once that is not as at first.
    pub media: Option<MediaState>,
    /// Whether this is a frame that is fullscreen by itself, and not only as
    /// something in it is.
    pub fullscreen_frame: bool,
    /// Whether this `<object>` shows a document in a window of its own, and
    /// not what is inside of it.
    pub holds_document: bool,
    /// Whether the server said that what this `<object>` shows is a picture,
    /// which its address did not tell.
    pub shows_picture: bool,
}

/// What selectors can ask about a film or sound:
/// <https://html.spec.whatwg.org/multipage/semantics-other.html#selector-playing>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaState {
    pub plays: bool,
    pub is_seeking: bool,
    pub is_muted: bool,
    /// Whether it would play if more of it was there.
    pub is_buffering: bool,
    pub is_stalled: bool,
}

impl Element {
    pub fn new(name: impl Into<String>, attributes: Vec<Attribute>) -> Self {
        let mut element = Self { name: name.into(), attributes, ..Self::default() };
        if let Some(is) = element.attr("is").map(Box::from) {
            element.extra_mut().is_value = Some(is);
        }
        element
    }

    /// How a film or sound is. It starts out paused, with or without sound.
    pub fn media_state(&self) -> MediaState {
        let known = self.extra.as_ref().and_then(|extra| extra.media);
        known.unwrap_or_else(|| MediaState { is_muted: self.attr("muted").is_some(), ..Default::default() })
    }

    pub fn is_value(&self) -> Option<&str> {
        self.extra.as_ref()?.is_value.as_deref()
    }

    /// The registry key. An autonomous name takes priority over `is`.
    pub fn custom_name(&self) -> Option<&str> {
        if self.namespace != Namespace::Html {
            None
        } else if self.name.contains('-') {
            Some(&self.name)
        } else {
            self.is_value()
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|a| a.name == name).map(|a| a.value.as_str())
    }

    /// The local declaration before inheritance. A literal `xml:lang` in HTML
    /// has no namespace and does not declare a language.
    /// <https://html.spec.whatwg.org/multipage/dom.html#language>
    pub fn declared_language(&self) -> Option<&str> {
        let mut html = None;
        for attribute in &self.attributes {
            match attribute.namespace.as_deref() {
                Some(Namespace::XML) if attribute.local_name() == "lang" => return Some(&attribute.value),
                None if attribute.name == "lang"
                    && matches!(self.namespace, Namespace::Html | Namespace::Svg) =>
                {
                    html = Some(attribute.value.as_str());
                }
                _ => {}
            }
        }
        html
    }

    /// Where a link goes. SVG has an older attribute for that as well:
    /// <https://svgwg.org/svg2-draft/linking.html#XLinkRefAttrs>
    pub fn link(&self) -> Option<&str> {
        let is_old =
            |a: &&Attribute| a.namespace.as_deref() == Some(Namespace::XLINK) && a.local_name() == "href";
        let old = || self.attributes.iter().find(is_old).map(|a| a.value.as_str());
        self.attr("href").or_else(|| old().filter(|_| self.namespace == Namespace::Svg))
    }

    pub fn animated(&self) -> Option<&Animated> {
        self.extra.as_ref()?.animated.as_ref()
    }

    /// An attribute as it is for now, if something animates it.
    pub fn shown_attr(&self, name: &str) -> Option<&str> {
        let is_it = |(known, _): &&(String, String)| known == name;
        let animated = self.animated().and_then(|animated| animated.attributes.iter().find(is_it));
        animated.map(|(_, value)| value.as_str()).or_else(|| self.attr(name))
    }

    /// What identifies it to the policy of its page. Once that was read from the
    /// attribute, the attribute may be hidden.
    pub fn nonce(&self) -> &str {
        let hidden = self.extra.as_ref().and_then(|extra| extra.nonce.as_deref());
        hidden.or_else(|| self.attr("nonce")).unwrap_or("")
    }

    /// The `style` attribute, unless a policy forbids it.
    pub fn style_attribute(&self) -> Option<&str> {
        let is_blocked = self.extra.as_ref().is_some_and(|extra| extra.has_blocked_style);
        self.attr("style").filter(|_| !is_blocked)
    }

    pub fn has_class(&self, class: &str) -> bool {
        let text = self.shown_attr("class").unwrap_or("");
        // Most have none or another one, which their length often tells.
        text.len() >= class.len() && text.split_ascii_whitespace().any(|c| c == class)
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.shown_attr("class").unwrap_or("").split_ascii_whitespace()
    }

    pub fn is_html(&self, name: &str) -> bool {
        self.namespace == Namespace::Html && self.name == name
    }

    /// Whether this animates another element.
    pub fn is_animation(&self) -> bool {
        self.namespace == Namespace::Svg
            && matches!(self.name.as_str(), "animate" | "animateMotion" | "animateTransform" | "set")
    }

    pub fn qualified_name(&self) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}:{}", self.name),
            None => self.name.clone(),
        }
    }

    /// See [`Extra::picture_base`].
    pub fn picture_base(&self) -> Option<&Arc<str>> {
        self.extra.as_ref()?.picture_base.as_ref()
    }

    pub fn extra_mut(&mut self) -> &mut Extra {
        self.extra.get_or_insert_default()
    }

    /// Whether a shadow root can be attached:
    /// <https://dom.spec.whatwg.org/#valid-shadow-host-name>
    pub fn can_host_shadow(&self) -> bool {
        self.namespace == Namespace::Html
            && (is_custom_element_name(&self.name)
                || matches!(
                    self.name.as_str(),
                    "article"
                        | "aside"
                        | "blockquote"
                        | "body"
                        | "div"
                        | "footer"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "header"
                        | "main"
                        | "nav"
                        | "p"
                        | "section"
                        | "span"
                ))
    }

    /// The key that the page has for this, in lower case:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#assigned-access-key>
    pub fn access_key(&self) -> Option<char> {
        let mut words = self.attr("accesskey")?.split_ascii_whitespace();
        words.find_map(|word| {
            let mut letters = word.chars();
            letters.next().filter(|_| letters.next().is_none())?.to_lowercase().next()
        })
    }

    /// What to press for that, as people write it, or nothing.
    pub fn access_key_label(&self) -> String {
        let held = if cfg!(target_os = "macos") { "⌃⌥" } else { "Alt+" };
        self.access_key().map(|letter| format!("{held}{}", letter.to_uppercase())).unwrap_or_default()
    }

    /// Whether this is an `<object>` or `<embed>` that shows a document now.
    pub fn holds_document(&self) -> bool {
        self.extra.as_ref().is_some_and(|extra| extra.holds_document)
    }

    /// The address of what an `<object>` or `<embed>` shows if that is to be a
    /// document, going by the type it has or else by the address. Others may be
    /// pictures. What is not known counts as a document until the server says
    /// what it is:
    /// <https://html.spec.whatwg.org/multipage/iframe-embed-object.html#the-object-element>
    pub fn embedded_document(&self) -> Option<&str> {
        let is_embed = self.is_html("embed");
        if !is_embed && !self.is_html("object") {
            return None;
        }
        if self.extra.as_ref().is_some_and(|extra| extra.shows_picture) {
            return None;
        }
        let address = self.attr(if is_embed { "src" } else { "data" })?.trim();
        let first = |text: &str, ends: &[char]| {
            text.split(ends).next().unwrap_or_default().trim().to_ascii_lowercase()
        };
        let is_document = |kind: &str| match kind {
            "text/html" | "application/xhtml+xml" => true,
            "application/xml" | "application/json" => true,
            kind => ["text/", "video/", "audio/"].iter().any(|start| kind.starts_with(start)),
        };
        let kind = first(self.attr("type").unwrap_or_default(), &[';']);
        let is_wanted = if !kind.is_empty() {
            is_document(&kind)
        } else if address.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:")) {
            let kind = first(&address[5..], &[';', ',']);
            is_document(&kind) || kind.is_empty()
        } else {
            let path = first(address, &['?', '#']);
            // The last ones are for plugins, of which there are none.
            let others = [
                ".png", ".apng", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp", ".ico", ".svg", ".swf",
                ".pdf", ".mid", ".midi", ".class", ".dcr",
            ];
            !others.iter().any(|ending| path.ends_with(ending))
        };
        (is_wanted && !address.is_empty()).then_some(address)
    }

    /// The kind of an `<input>`, in lower case, or "text" if there is no such kind:
    /// <https://html.spec.whatwg.org/multipage/input.html#attr-input-type>
    pub fn input_type(&self) -> &'static str {
        Self::input_type_from(self.attr("type"))
    }

    /// Resolve both the old and new attribute through the same state table.
    pub fn input_type_from(attribute: Option<&str>) -> &'static str {
        const KINDS: [&str; 22] = [
            "text",
            "hidden",
            "search",
            "tel",
            "url",
            "email",
            "password",
            "date",
            "month",
            "week",
            "time",
            "datetime-local",
            "number",
            "range",
            "color",
            "checkbox",
            "radio",
            "file",
            "submit",
            "image",
            "reset",
            "button",
        ];
        let kind = attribute.unwrap_or("");
        KINDS.into_iter().find(|known| known.eq_ignore_ascii_case(kind)).unwrap_or("text")
    }

    pub fn is_number_input(&self) -> bool {
        self.is_html("input") && self.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("number"))
    }

    /// Whether this is a control for a date or a time.
    pub fn is_dated(&self) -> bool {
        self.is_html("input")
            && matches!(self.input_type(), "date" | "month" | "week" | "time" | "datetime-local")
    }

    pub fn is_email_input(&self) -> bool {
        self.is_html("input") && self.attr("type").is_some_and(|kind| kind.eq_ignore_ascii_case("email"))
    }

    /// Whether this is a control people type text into.
    pub fn is_text_control(&self) -> bool {
        self.is_html("textarea")
            || (self.is_html("input")
                && !matches!(
                    self.input_type(),
                    "hidden"
                        | "range"
                        | "color"
                        | "checkbox"
                        | "radio"
                        | "file"
                        | "submit"
                        | "image"
                        | "reset"
                        | "button"
                ))
    }

    /// Whether this hides what is in it, but only until somebody looks for that:
    /// <https://html.spec.whatwg.org/multipage/interaction.html#attr-hidden-until-found>
    pub fn is_until_found(&self) -> bool {
        self.namespace == Namespace::Html
            && self.attr("hidden").is_some_and(|value| value.eq_ignore_ascii_case("until-found"))
    }

    /// Whether a checkbox or radio button is checked.
    pub fn is_checked(&self) -> bool {
        self.extra.as_ref().and_then(|e| e.checked).unwrap_or_else(|| self.attr("checked").is_some())
    }

    pub fn is_custom_control(&self) -> bool {
        self.extra.as_ref().is_some_and(|extra| extra.form_associated)
    }

    /// Whether the page shows the options of this `<select>` on top of itself.
    /// The box of the `<select>` stays where it is.
    pub fn is_picker_open(&self) -> bool {
        self.extra.as_ref().is_some_and(|extra| extra.picker_open)
    }

    /// Whether this `<select>` shows all of its options without being opened.
    pub fn is_list_box(&self) -> bool {
        self.attr("multiple").is_some()
            || self.attr("size").and_then(|size| size.trim().parse::<u32>().ok()).is_some_and(|size| size > 1)
    }

    /// Which elements match either `:enabled` or `:disabled`.
    pub fn can_be_disabled(&self) -> bool {
        self.namespace == Namespace::Html
            && (matches!(
                self.name.as_str(),
                "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset"
            ) || self.is_custom_control())
    }

    /// Whether the element itself is disabled, not counting a `<fieldset>` around it.
    pub fn is_disabled(&self) -> bool {
        self.attr("disabled").is_some() && self.can_be_disabled()
    }
}

/// <https://dom.spec.whatwg.org/#concept-document-quirks>
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DocumentKind {
    pub mode: Mode,
    /// Whether this is an XML document rather than an HTML document.
    pub xml: bool,
    /// Whether the user can edit all of it: `designMode`.
    pub design: bool,
}

/// How a shadow root was attached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShadowOptions {
    /// Whether scripts can find it from its host.
    pub open: bool,
    pub delegates_focus: bool,
    pub clonable: bool,
    pub serializable: bool,
    pub manual_slots: bool,
    /// Whether it came from markup.
    pub declarative: bool,
    /// Set at attachment, independently of whether the root is open.
    pub available_to_internals: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeData {
    Document(DocumentKind),
    Doctype {
        name: String,
        public_id: String,
        system_id: String,
    },
    Element(Element),
    Text(String),
    /// Text from a CDATA section, in XML only.
    CData(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    Fragment,
    /// An attribute that a script holds as a node. While it has an owner, its
    /// value is that of the owner's attribute.
    Attribute {
        owner: Option<NodeId>,
        attribute: Attribute,
    },
    ShadowRoot {
        host: NodeId,
        options: ShadowOptions,
    },
}
