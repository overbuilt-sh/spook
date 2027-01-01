use super::{
    AttributeMatch, AttributeSelector, BarPart, Combinator, Compound, CueSelector, GaugePart, Namespaces,
    PseudoClass, PseudoElement, Reach, Selector, SelectorList, State,
};
use crate::cssom::write_tokens;
use crate::syntax::{Cursor, Token, tokenize};
use spook_dom::Namespace;
use std::rc::Rc;

const MAX_NESTING: usize = 8;

pub fn valid_view_type(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with("-ua-")
        && !matches!(
            lower.as_str(),
            "" | "none" | "default" | "initial" | "inherit" | "unset" | "revert" | "revert-layer"
        )
}

/// Parses a selector list. One invalid selector invalidates the whole list.
pub fn parse_selector_list(css: &str) -> Option<SelectorList> {
    parse_selectors(Cursor::new(&tokenize(css)), &Namespaces::default())
}

pub fn parse_selectors(cursor: Cursor, namespaces: &Namespaces) -> Option<SelectorList> {
    parse_nested(cursor, Place::with(namespaces))
}

/// Parses the selectors of a rule in another one, which are relative to it
/// unless they say where it goes:
/// <https://drafts.csswg.org/css-nesting/#syntax>
pub fn parse_nested_selectors(
    cursor: Cursor,
    parent: &Rc<SelectorList>,
    parent_has: bool,
    namespaces: &Namespaces,
) -> Option<SelectorList> {
    let place = Place { parent: Some(parent), parent_has, ..Place::with(namespaces) };
    let parse = |part: Cursor| {
        let mut start = part;
        start.skip_whitespace();
        let has_combinator = matches!(start.peek(), Some(Token::Delim('>' | '+' | '~')));
        if !has_combinator && part.tokens().contains(&Token::Delim('&')) {
            return parse_selector(part, place);
        }
        let (combinator, mut selector) = parse_relative(part, place)?;
        let nesting = PseudoClass::Nesting(Some(parent.clone()));
        let around = Compound { pseudo_classes: vec![nesting], ..Compound::default() };
        selector.specificity = selector.specificity.plus(around.specificity());
        selector.ancestry.push((combinator, around));
        Some(selector)
    };
    cursor.split_commas().into_iter().map(parse).collect::<Option<Vec<_>>>().map(SelectorList)
}

/// Parses the selectors of a rule in an `@scope`, or those that say where one
/// ends. They are about what is in its root unless they name that:
/// <https://drafts.csswg.org/css-cascade-6/#scoped-rules>
pub fn parse_scoped_selectors(cursor: Cursor, namespaces: &Namespaces) -> Option<SelectorList> {
    let place = Place::with(namespaces);
    let parse = |part: Cursor| {
        let mut start = part;
        start.skip_whitespace();
        let has_combinator = matches!(start.peek(), Some(Token::Delim('>' | '+' | '~')));
        if !has_combinator && names_scope(part) {
            return parse_selector(part, place);
        }
        let (combinator, mut selector) = parse_relative(part, place)?;
        selector.ancestry.push((combinator, Compound::root()));
        Some(selector)
    };
    cursor.split_commas().into_iter().map(parse).collect::<Option<Vec<_>>>().map(SelectorList)
}

fn names_scope(cursor: Cursor) -> bool {
    let tokens = cursor.tokens();
    let is_scope = |pair: &[Token]| matches!(pair, [Token::Colon, Token::Ident(name)] if name.eq_ignore_ascii_case("scope"));
    tokens.contains(&Token::Delim('&')) || tokens.windows(2).any(is_scope)
}

/// Whether `:has()` is anywhere in selectors.
pub fn uses_has(cursor: Cursor) -> bool {
    cursor.tokens().iter().any(|t| matches!(t, Token::Function(name) if name.eq_ignore_ascii_case("has")))
}

/// Whether all of a selector is supported, even what may be left out:
/// <https://drafts.csswg.org/css-conditional-4/#support-definition-ext>
pub fn supports_selector(cursor: Cursor, namespaces: &Namespaces) -> bool {
    parse_selector(cursor, Place { is_strict: true, ..Place::with(namespaces) }).is_some()
}

/// Where a selector is.
#[derive(Clone, Copy, Default)]
struct Place<'a> {
    depth: usize,
    /// Whether it is somewhere in `:has()`, which cannot be in itself.
    in_has: bool,
    /// Whether nothing is forgiven.
    is_strict: bool,
    /// What `&` stands for.
    parent: Option<&'a Rc<SelectorList>>,
    /// Whether there is a `:has()` in that.
    parent_has: bool,
    /// Those that the style sheet declares.
    namespaces: Option<&'a Namespaces>,
    /// Whether it is directly in `:is()`, `:where()` or `:not()`.
    is_alternative: bool,
}

impl<'a> Place<'a> {
    fn with(namespaces: &'a Namespaces) -> Self {
        Self { namespaces: Some(namespaces), ..Self::default() }
    }

    fn inside(self) -> Option<Self> {
        let depth = self.depth + 1;
        (self.depth < MAX_NESTING).then_some(Self { depth, is_alternative: false, ..self })
    }

    fn default_namespace(self) -> Option<Namespace> {
        self.namespaces?.default.clone()
    }

    /// What does not say a type is as if it had a `*`, unless it is about a host:
    /// <https://drafts.csswg.org/selectors/#universal-selector>
    fn imply_type(self, compound: &mut Compound) {
        let is_host = |pseudo: &PseudoClass| {
            matches!(pseudo, PseudoClass::Host(_) | PseudoClass::HostContext(_) | PseudoClass::Nesting(_))
        };
        if !compound.pseudo_classes.iter().any(is_host) {
            compound.namespace = self.default_namespace();
        }
    }
}

/// Whether a compound starts with a type or a `*`.
fn has_type(cursor: &Cursor) -> bool {
    matches!(cursor.peek(), Some(Token::Ident(_) | Token::Delim('*' | '|')))
}

fn parse_nested(cursor: Cursor, place: Place) -> Option<SelectorList> {
    let parts = cursor.split_commas();
    // Pages have ten thousands of these, most with a single selector. Collecting
    // them would leave room for four.
    let mut selectors = Vec::with_capacity(parts.len());
    for part in parts {
        selectors.push(parse_selector(part, place)?);
    }
    Some(SelectorList(selectors))
}

/// The same, but leaves out what is not valid:
/// <https://drafts.csswg.org/selectors/#forgiving-selector>
fn parse_forgiving(cursor: Cursor, place: Place) -> Option<SelectorList> {
    if place.is_strict {
        return parse_nested(cursor, place);
    }
    let selectors = cursor.split_commas().into_iter().filter_map(|c| parse_selector(c, place));
    let mut selectors: Vec<_> = selectors.collect();
    selectors.shrink_to_fit();
    Some(SelectorList(selectors))
}

/// <https://drafts.csswg.org/selectors/#relative>
fn parse_relative(mut cursor: Cursor, place: Place) -> Option<(Combinator, Selector)> {
    cursor.skip_whitespace();
    let combinator = match cursor.peek() {
        Some(Token::Delim('>')) => Combinator::Child,
        Some(Token::Delim('+')) => Combinator::NextSibling,
        Some(Token::Delim('~')) => Combinator::SubsequentSibling,
        _ => Combinator::Descendant,
    };
    if combinator != Combinator::Descendant {
        cursor.next();
    }
    Some((combinator, parse_selector(cursor, place)?))
}

fn parse_selector(mut cursor: Cursor, place: Place) -> Option<Selector> {
    cursor.skip_whitespace();
    let mut highlight = None;
    let mut is_typed = has_type(&cursor);
    let mut subject = parse_compound(&mut cursor, place, &mut highlight)?;
    let mut ancestry = Vec::new();
    loop {
        let spaced = cursor.skip_whitespace();
        let combinator = match cursor.peek() {
            None => break,
            Some(Token::Delim('>')) => Combinator::Child,
            Some(Token::Delim('+')) => Combinator::NextSibling,
            Some(Token::Delim('~')) => Combinator::SubsequentSibling,
            Some(_) if spaced => Combinator::Descendant,
            Some(_) => return None,
        };
        if combinator != Combinator::Descendant {
            cursor.next();
            cursor.skip_whitespace();
        }
        // Nothing is inside of a pseudo-element.
        if subject.pseudo_element.is_some() || subject.reach.is_some() {
            return None;
        }
        let is_next_typed = has_type(&cursor);
        let next = parse_compound(&mut cursor, place, &mut highlight)?;
        let mut around = std::mem::replace(&mut subject, next);
        if !std::mem::replace(&mut is_typed, is_next_typed) {
            place.imply_type(&mut around);
        }
        ancestry.push((combinator, around));
    }
    if place.depth > 0 && (subject.pseudo_element.is_some() || subject.reach.is_some()) {
        return None;
    }
    // Alternatives leave the namespace to what is around them.
    if !is_typed && !place.is_alternative {
        place.imply_type(&mut subject);
    }
    ancestry.reverse();
    ancestry.shrink_to_fit();
    let specificity = ancestry.iter().fold(subject.specificity(), |sum, (_, c)| sum.plus(c.specificity()));
    Some(Selector { subject, highlight, ancestry, specificity })
}

fn parse_compound(cursor: &mut Cursor, place: Place, highlight: &mut Option<Rc<str>>) -> Option<Compound> {
    let mut compound = Compound::default();
    if has_type(cursor) {
        compound.namespace = match parse_prefix(cursor, place)? {
            Prefix::Missing => place.default_namespace(),
            Prefix::Any => None,
            Prefix::Of(namespace) => Some(namespace),
        };
    }
    let mut any = true;
    match cursor.peek() {
        Some(Token::Ident(name)) => compound.tag = Some(name.clone()),
        Some(Token::Delim('*')) => {}
        _ => any = false,
    }
    if any {
        cursor.next();
    }
    loop {
        match cursor.peek() {
            // Only the state of something elsewhere is known.
            Some(Token::Hash(..) | Token::Delim('.' | '&') | Token::OpenSquare)
                if compound.reach.is_some() || compound.pseudo_element.is_some() =>
            {
                return None;
            }
            Some(Token::Hash(id, true)) => {
                compound.ids.push(id.clone());
                cursor.next();
            }
            Some(Token::Delim('.')) => {
                cursor.next();
                let Some(Token::Ident(class)) = cursor.next() else { return None };
                compound.classes.push(class.clone());
            }
            Some(Token::OpenSquare) => {
                cursor.next();
                compound.attributes.push(parse_attribute(cursor.block(&Token::CloseSquare), place)?);
            }
            Some(Token::Delim('&')) => {
                if place.in_has && place.parent_has {
                    return None;
                }
                cursor.next();
                compound.pseudo_classes.push(PseudoClass::Nesting(place.parent.cloned()));
            }
            Some(Token::Colon) => {
                cursor.next();
                if matches!(
                    compound.pseudo_element,
                    Some(PseudoElement::ScrollMarker | PseudoElement::ColumnMarker)
                ) && matches!(cursor.peek(), Some(Token::Ident(name)) if name.eq_ignore_ascii_case("target-current"))
                {
                    cursor.next();
                    compound.current_marker = true;
                    continue;
                }
                if let Some(PseudoElement::Bar(part)) = &mut compound.pseudo_element
                    && let Some(Token::Ident(name)) = cursor.peek()
                    && let Some(now) = bar_in_state(*part, name)
                {
                    cursor.next();
                    *part = now;
                    continue;
                }
                if let Some(reach) = parse_reach(cursor, place)? {
                    if compound.pseudo_element.is_some() || compound.reach.replace(reach.into()).is_some() {
                        return None;
                    }
                    any = true;
                    continue;
                }
                // Nothing can come after these, not even a state.
                let ends = matches!(cursor.tokens(), [Token::Colon, Token::Ident(name), ..]
                    if ["selection", "target-text", "spelling-error", "grammar-error"]
                        .iter()
                        .any(|end| name.eq_ignore_ascii_case(end)));
                if let Some(element) =
                    parse_pseudo_element(cursor, place, highlight, &mut compound.cue_selector)?
                {
                    if matches!(compound.reach.as_deref(), Some(Reach::ViewTransition { .. })) {
                        return None;
                    }
                    if matches!(
                        compound.pseudo_element,
                        Some(PseudoElement::DetailsContent | PseudoElement::Picker)
                    ) {
                        let nests = matches!(
                            element,
                            PseudoElement::Before
                                | PseudoElement::After
                                | PseudoElement::Marker
                                | PseudoElement::FirstLetter
                                | PseudoElement::FirstLine
                                | PseudoElement::TargetText
                                | PseudoElement::Bar(_)
                                | PseudoElement::Gauge(_)
                                | PseudoElement::SpinButton
                                | PseudoElement::FileButton
                                | PseudoElement::SliderTrack
                                | PseudoElement::SliderThumb
                                | PseudoElement::Other
                        );
                        // This does not show there yet.
                        let nested = match element {
                            PseudoElement::TargetText
                            | PseudoElement::Bar(_)
                            | PseudoElement::Gauge(_)
                            | PseudoElement::SpinButton
                            | PseudoElement::FileButton
                            | PseudoElement::SliderTrack
                            | PseudoElement::SliderThumb => PseudoElement::Other,
                            element => element,
                        };
                        if !nests || compound.nested.replace(nested).is_some() {
                            return None;
                        }
                        continue;
                    }
                    // Known gap: this has no style of its own.
                    if element == PseudoElement::Marker
                        && matches!(
                            compound.pseudo_element,
                            Some(PseudoElement::Before | PseudoElement::After)
                        )
                    {
                        if compound.nested.replace(PseudoElement::Other).is_some() {
                            return None;
                        }
                        continue;
                    }
                    if compound.nested.is_some() || compound.pseudo_element.replace(element).is_some() {
                        return None;
                    }
                    if ends || element == PseudoElement::Highlight || compound.cue_selector.is_some() {
                        return Some(compound);
                    }
                } else {
                    let pseudo = parse_pseudo(cursor, place)?;
                    if compound.pseudo_element == Some(PseudoElement::FileButton) && !is_about_itself(&pseudo)
                    {
                        return None;
                    }
                    // The select element says whether its picker is open.
                    if compound.pseudo_element == Some(PseudoElement::Picker)
                        && matches!(pseudo, PseudoClass::State(State::PopoverOpen))
                    {
                        return None;
                    }
                    let reach = compound.reach.as_deref_mut().filter(|_| compound.pseudo_element.is_none());
                    match reach {
                        Some(Reach::Part { state, .. }) if is_about_itself(&pseudo) => state.push(pseudo),
                        // What is around all groups never has others next to it.
                        Some(Reach::ViewTransition { kind, only_child, .. })
                            if matches!(pseudo, PseudoClass::OnlyChild) && kind != "view-transition" =>
                        {
                            *only_child = true;
                        }
                        Some(_) => return None,
                        None => compound.pseudo_classes.push(pseudo),
                    }
                }
            }
            _ => {
                compound.ids.shrink_to_fit();
                compound.classes.shrink_to_fit();
                compound.attributes.shrink_to_fit();
                compound.pseudo_classes.shrink_to_fit();
                return any.then_some(compound);
            }
        }
        any = true;
    }
}

/// What a part of a scroll bar becomes with a pseudo-class after it, which says
/// something about the bar: <https://webkit.org/blog/363/styling-scrollbars/>
fn bar_in_state(part: BarPart, name: &str) -> Option<BarPart> {
    match name.to_ascii_lowercase().as_str() {
        "hover" | "active" if matches!(part, BarPart::Thumb | BarPart::HoveredThumb) => {
            Some(BarPart::HoveredThumb)
        }
        "hover" | "active" | "horizontal" | "vertical" | "decrement" | "increment" | "start" | "end"
        | "double-button" | "single-button" | "no-button" | "corner-present" | "window-inactive" => {
            Some(BarPart::Rest)
        }
        _ => None,
    }
}

enum Prefix {
    Missing,
    /// `*|name`
    Any,
    /// `ns|name`, or `|name` for what is in no namespace.
    Of(Namespace),
}

/// Reads the namespace before a name, which has to be declared:
/// <https://drafts.csswg.org/selectors/#type-nmsp>
fn parse_prefix(cursor: &mut Cursor, place: Place) -> Option<Prefix> {
    let (length, prefix) = match cursor.tokens() {
        // This is the operator of an attribute.
        [_, Token::Delim('|'), Token::Delim('='), ..] => return Some(Prefix::Missing),
        [Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => (1, Prefix::Of(Namespace::None)),
        [Token::Delim('*'), Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => (2, Prefix::Any),
        [Token::Ident(name), Token::Delim('|'), Token::Ident(_) | Token::Delim('*'), ..] => {
            (2, Prefix::Of(place.namespaces?.find(name)?.clone()))
        }
        [Token::Ident(_), Token::Delim('|'), ..] => return None,
        _ => return Some(Prefix::Missing),
    };
    for _ in 0..length {
        cursor.next();
    }
    Some(prefix)
}

fn parse_attribute(mut cursor: Cursor, place: Place) -> Option<AttributeSelector> {
    cursor.skip_whitespace();
    // The default is not for attributes.
    let namespace = match parse_prefix(&mut cursor, place)? {
        Prefix::Missing => Some(Namespace::None),
        Prefix::Any => None,
        Prefix::Of(namespace) => Some(namespace),
    };
    let Some(Token::Ident(name)) = cursor.next() else { return None };
    let mut selector = AttributeSelector {
        name: name.clone(),
        namespace,
        operator: AttributeMatch::Exists,
        value: String::new(),
        ignore_case: false,
        ignore_case_in_html: false,
    };
    cursor.skip_whitespace();
    let Some(token) = cursor.next() else { return Some(selector) };
    selector.operator = match token {
        Token::Delim('=') => AttributeMatch::Equals,
        Token::Delim('~') => AttributeMatch::Includes,
        Token::Delim('|') => AttributeMatch::DashMatch,
        Token::Delim('^') => AttributeMatch::Prefix,
        Token::Delim('$') => AttributeMatch::Suffix,
        Token::Delim('*') => AttributeMatch::Substring,
        _ => return None,
    };
    if selector.operator != AttributeMatch::Equals && !cursor.eat(&Token::Delim('=')) {
        return None;
    }
    cursor.skip_whitespace();
    let (Token::Ident(value) | Token::String(value)) = cursor.next()? else { return None };
    selector.value.clone_from(value);
    cursor.skip_whitespace();
    match cursor.next() {
        None => {
            let is_plain = matches!(selector.namespace, None | Some(Namespace::None));
            let is_old = CASELESS.contains(&&*selector.name.to_ascii_lowercase());
            selector.ignore_case_in_html = is_plain && is_old;
        }
        Some(Token::Ident(flag)) if flag.eq_ignore_ascii_case("i") => selector.ignore_case = true,
        Some(Token::Ident(flag)) if flag.eq_ignore_ascii_case("s") => {}
        Some(_) => return None,
    }
    Some(selector)
}

/// Attributes of HTML elements whose values are the same in any case, unless a
/// selector says otherwise:
/// <https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors>
const CASELESS: [&str; 46] = [
    "accept",
    "accept-charset",
    "align",
    "alink",
    "axis",
    "bgcolor",
    "charset",
    "checked",
    "clear",
    "codetype",
    "color",
    "compact",
    "declare",
    "defer",
    "dir",
    "direction",
    "disabled",
    "enctype",
    "face",
    "frame",
    "hreflang",
    "http-equiv",
    "lang",
    "language",
    "link",
    "media",
    "method",
    "multiple",
    "nohref",
    "noresize",
    "noshade",
    "nowrap",
    "readonly",
    "rel",
    "rev",
    "rules",
    "scope",
    "scrolling",
    "selected",
    "shape",
    "target",
    "text",
    "type",
    "valign",
    "valuetype",
    "vlink",
];

/// Whether a pseudo-class says nothing about what is around an element:
/// <https://drafts.csswg.org/css-shadow-parts/#part>
fn is_about_itself(pseudo: &PseudoClass) -> bool {
    match pseudo {
        PseudoClass::Lang(_) | PseudoClass::Dir(_) | PseudoClass::State(_) | PseudoClass::Never => true,
        PseudoClass::Link | PseudoClass::Heading(_) | PseudoClass::CustomState(_) => true,
        PseudoClass::Is(list) | PseudoClass::Where(list) | PseudoClass::Not(list) => {
            list.0.iter().all(|selector| {
                let own = &selector.subject;
                let is_bare = own.tag.is_none()
                    && own.namespace.is_none()
                    && own.ids.is_empty()
                    && own.classes.is_empty();
                is_bare
                    && own.attributes.is_empty()
                    && selector.ancestry.is_empty()
                    && own.pseudo_classes.iter().all(is_about_itself)
            })
        }
        _ => false,
    }
}

/// Reads what follows the first colon if it leads to other trees. The outer
/// `None` means that it is not valid.
fn parse_reach(cursor: &mut Cursor, place: Place) -> Option<Option<Reach>> {
    let mut ahead = *cursor;
    if !ahead.eat(&Token::Colon) {
        return Some(None);
    }
    let token = ahead.next();
    if matches!(token, Some(Token::Ident(name)) if name.eq_ignore_ascii_case("view-transition")) {
        *cursor = ahead;
        return Some(Some(Reach::ViewTransition {
            kind: "view-transition".into(),
            name: None,
            classes: Vec::new(),
            only_child: false,
        }));
    }
    let Some(Token::Function(name)) = token else { return Some(None) };
    let mut body = ahead.block(&Token::CloseParen);
    let reach = match name.to_ascii_lowercase().as_str() {
        "slotted" => Reach::Slotted(parse_one_compound(body, place.inside()?)?),
        "view-transition-group"
        | "view-transition-group-children"
        | "view-transition-image-pair"
        | "view-transition-old"
        | "view-transition-new" => transition_selector(name.to_ascii_lowercase(), body)?,
        "part" => {
            let mut names = Vec::new();
            body.trim();
            while !body.is_empty() {
                let Some(Token::Ident(name)) = body.next() else { return None };
                names.push(name.clone());
                body.skip_whitespace();
            }
            (!names.is_empty()).then_some(Reach::Part { names, state: Vec::new() })?
        }
        _ => return Some(None),
    };
    *cursor = ahead;
    Some(Some(reach))
}

/// A selector for one element, whatever is around it.
fn parse_one_compound(cursor: Cursor, place: Place) -> Option<SelectorList> {
    let list = parse_nested(cursor, place)?;
    (list.0.len() == 1 && list.0[0].ancestry.is_empty()).then_some(list)
}

/// Reads what follows the first colon if it is a pseudo-element. The outer
/// `None` means that it is not valid.
fn parse_pseudo_element(
    cursor: &mut Cursor,
    place: Place,
    highlight: &mut Option<Rc<str>>,
    cue_selector: &mut Option<CueSelector>,
) -> Option<Option<PseudoElement>> {
    let mut ahead = *cursor;
    let double = ahead.eat(&Token::Colon);
    let element = match ahead.next()? {
        Token::Ident(name) => match name.to_ascii_lowercase().as_str() {
            "before" => PseudoElement::Before,
            "after" => PseudoElement::After,
            "first-letter" => PseudoElement::FirstLetter,
            "first-line" => PseudoElement::FirstLine,
            "marker" if double => PseudoElement::Marker,
            "column" if double => {
                if !ahead.eat(&Token::Colon)
                    || !ahead.eat(&Token::Colon)
                    || !matches!(ahead.next(), Some(Token::Ident(n)) if n.eq_ignore_ascii_case("scroll-marker"))
                {
                    return None;
                }
                PseudoElement::ColumnMarker
            }
            "scroll-marker" if double => PseudoElement::ScrollMarker,
            "scroll-marker-group" if double => PseudoElement::ScrollMarkerGroup,
            "backdrop" if double => PseudoElement::Backdrop,
            "details-content" if double => PseudoElement::DetailsContent,
            "picker-icon" if double => PseudoElement::PickerIcon,
            "checkmark" if double => PseudoElement::Checkmark,
            "placeholder" | "-webkit-input-placeholder" if double => PseudoElement::Placeholder,
            "selection" if double => PseudoElement::Selection,
            name if double && !place.is_strict && name.starts_with("-webkit-scrollbar") => {
                PseudoElement::Bar(match name {
                    "-webkit-scrollbar" => BarPart::Whole,
                    "-webkit-scrollbar-thumb" => BarPart::Thumb,
                    "-webkit-scrollbar-track" => BarPart::Track,
                    _ => BarPart::Rest,
                })
            }
            "-webkit-progress-bar" | "-webkit-meter-bar" if double && !place.is_strict => {
                PseudoElement::Gauge(GaugePart::Rail)
            }
            "-webkit-progress-value" if double && !place.is_strict => PseudoElement::Gauge(GaugePart::Value),
            "-webkit-meter-optimum-value" if double && !place.is_strict => {
                PseudoElement::Gauge(GaugePart::Best)
            }
            "-webkit-meter-suboptimum-value" if double && !place.is_strict => {
                PseudoElement::Gauge(GaugePart::Middling)
            }
            "-webkit-meter-even-less-good-value" if double && !place.is_strict => {
                PseudoElement::Gauge(GaugePart::Worst)
            }
            "target-text" if double => PseudoElement::TargetText,
            "cue" if double => PseudoElement::Cue,
            "file-selector-button" | "-webkit-file-upload-button" if double => PseudoElement::FileButton,
            "-webkit-slider-runnable-track" if double => PseudoElement::SliderTrack,
            "-webkit-slider-thumb" if double => PseudoElement::SliderThumb,
            "search-text" | "spelling-error" | "grammar-error" if double => PseudoElement::Other,
            "-webkit-inner-spin-button" if double => PseudoElement::SpinButton,
            // Nothing shows these, but they do not make selectors wrong.
            name if double && name.starts_with("-webkit-") && !place.is_strict => PseudoElement::Other,
            _ => return if double { None } else { Some(None) },
        },
        Token::Function(name) if double => {
            let mut body = ahead.block(&Token::CloseParen);
            match name.to_ascii_lowercase().as_str() {
                "picker" => {
                    body.trim();
                    match body.tokens() {
                        [Token::Ident(name)] if name.eq_ignore_ascii_case("select") => PseudoElement::Picker,
                        _ => return None,
                    }
                }
                "highlight" => {
                    body.trim();
                    if matches!(body.tokens(), [Token::Delim('*')]) {
                        *cursor = ahead;
                        return Some(Some(PseudoElement::Highlight));
                    }
                    let name = custom_ident(&mut body)?;
                    if !body.is_empty() || name.eq_ignore_ascii_case("revert-rule") {
                        return None;
                    }
                    *highlight = Some(name.into());
                    PseudoElement::Highlight
                }
                "cue" => {
                    body.trim();
                    if let [Token::Delim('.'), Token::Ident(class)] = body.tokens() {
                        *cue_selector = Some(CueSelector::Class(class.as_str().into()));
                        PseudoElement::Cue
                    } else if let [Token::Colon, Token::Ident(state)] = body.tokens() {
                        if state.eq_ignore_ascii_case("past") {
                            *cue_selector = Some(CueSelector::Past);
                            PseudoElement::Cue
                        } else if state.eq_ignore_ascii_case("future") {
                            *cue_selector = Some(CueSelector::Future);
                            PseudoElement::Cue
                        } else {
                            PseudoElement::Other
                        }
                    } else if let Some(selector) = cue_tag(body).or_else(|| cue_voice(body)) {
                        *cue_selector = Some(selector);
                        PseudoElement::Cue
                    } else if body.eat(&Token::Colon)
                        && matches!(body.peek(), Some(Token::Function(n)) if n.eq_ignore_ascii_case("lang"))
                        && let Some(PseudoClass::Lang(ranges)) = parse_pseudo(&mut body, Place::default())
                        && body.is_empty()
                        && ranges.len() <= 8
                        && ranges.iter().all(|range| range.len() <= 255)
                    {
                        *cue_selector = Some(CueSelector::Language(ranges.into()));
                        PseudoElement::Cue
                    } else {
                        PseudoElement::Other
                    }
                }
                _ => return None,
            }
        }
        _ => return Some(None),
    };
    *cursor = ahead;
    Some(Some(element))
}

// WebVTT §8.1 names the cue objects, not the HTML fragment returned by
// getCueAsHTML(). Accept a type and at most one adjacent class.
fn cue_tag(body: Cursor) -> Option<CueSelector> {
    let (name, class) = match body.tokens() {
        [Token::Ident(name)] => (name, None),
        [Token::Ident(name), Token::Delim('.'), Token::Ident(class)] if class.len() <= 255 => {
            (name, Some(class.as_str().into()))
        }
        _ => return None,
    };
    match name.as_str() {
        "b" | "i" | "u" | "ruby" | "rt" | "lang" | "c" | "v" => {
            Some(CueSelector::Tag { name: name.as_str().into(), class })
        }
        _ => None,
    }
}

fn cue_voice(mut body: Cursor) -> Option<CueSelector> {
    let Token::Ident(tag) = body.next()? else { return None };
    if tag != "v" || !body.eat(&Token::OpenSquare) {
        return None;
    }
    let attr = parse_attribute(body.block(&Token::CloseSquare), Place::default())?;
    if !body.is_empty()
        || attr.name != "voice"
        || attr.operator != AttributeMatch::Equals
        || attr.value.len() > 255
    {
        return None;
    }
    Some(CueSelector::Voice { name: attr.value.into(), ignore_case: attr.ignore_case })
}

fn custom_ident(cursor: &mut Cursor) -> Option<String> {
    let Token::Ident(name) = cursor.next()? else { return None };
    (!matches!(
        name.to_ascii_lowercase().as_str(),
        "default" | "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ))
    .then(|| name.clone())
}

/// The pseudo-element that scripts ask for the style of, in small letters and
/// without colons in front, or `None` if there is no such one:
/// <https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle>
pub fn pseudo_element_name(css: &str) -> Option<String> {
    let tokens = tokenize(css);
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    if !cursor.eat(&Token::Colon) {
        return None;
    }
    let mut ahead = cursor;
    ahead.eat(&Token::Colon);
    if let Some(Reach::ViewTransition { kind, name, classes, .. }) =
        parse_reach(&mut cursor, Place::default())?
    {
        let name = match name {
            Some(name) if classes.is_empty() => format!("{kind}({})", write_tokens(&[Token::Ident(name)])),
            None if kind == "view-transition" => kind,
            _ => return None,
        };
        return cursor.is_empty().then_some(name);
    }
    let mut highlight = None;
    parse_pseudo_element(&mut cursor, Place::default(), &mut highlight, &mut None)??;
    if !cursor.is_empty() {
        return None;
    }
    match (highlight, ahead.next()?) {
        (Some(name), _) => Some(format!("highlight({name})")),
        (None, Token::Function(name)) if name.eq_ignore_ascii_case("picker") => Some("picker(select)".into()),
        // All of them together are not one with a style.
        (None, Token::Function(name)) if name.eq_ignore_ascii_case("highlight") => None,
        (None, Token::Ident(name) | Token::Function(name)) => Some(name.to_ascii_lowercase()),
        _ => None,
    }
}

/// Web Animations targets one concrete picture or group, never a selector
/// matching several of them. CSS closes an open function at end of input.
pub fn named_view_pseudo(css: &str) -> Option<(String, String)> {
    let tokens = tokenize(css);
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    if !cursor.eat(&Token::Colon) {
        return None;
    }
    let Reach::ViewTransition { kind, name: Some(name), classes, .. } =
        parse_reach(&mut cursor, Place::default())??
    else {
        return None;
    };
    (classes.is_empty() && cursor.is_empty()).then_some((kind, name))
}

fn transition_selector(kind: String, mut body: Cursor) -> Option<Reach> {
    body.trim();
    let name = if body.eat(&Token::Delim('*')) || matches!(body.peek(), Some(Token::Delim('.'))) {
        None
    } else {
        Some(custom_ident(&mut body)?)
    };
    let mut classes = Vec::new();
    while body.eat(&Token::Delim('.')) {
        classes.push(custom_ident(&mut body)?);
    }
    body.is_empty().then_some(Reach::ViewTransition { kind, name, classes, only_child: false })
}

#[test]
fn view_transition_selectors() {
    let specificity = |css| parse_selector_list(css).unwrap().0[0].specificity;
    assert_eq!(specificity("::view-transition-old(*)"), specificity("*"));
    assert_eq!(specificity("::view-transition-new(.card)"), specificity("p"));
    assert_eq!(specificity("::view-transition-old(hero):only-child"), specificity("p:only-child"));
    for arg in ["*", " root ", ".card", "*.card.large", "name.card"] {
        assert!(parse_selector_list(&format!("::view-transition-old({arg})")).is_some());
    }
    for arg in ["", ".", "foo .bar", ". bar", "a,b", "initial", "a.DEFAULT", "**", "#id"] {
        assert!(parse_selector_list(&format!("::view-transition-new({arg})")).is_none());
    }
    assert!(parse_selector_list("::view-transition-unknown(*)").is_none());
    assert!(parse_selector_list("::view-transition").is_some());
    assert!(parse_selector_list("::view-transition:only-child").is_none());
}

fn parse_pseudo(cursor: &mut Cursor, place: Place) -> Option<PseudoClass> {
    match cursor.next()? {
        Token::Ident(name) => {
            let name = name.to_ascii_lowercase();
            let nth = |a, b, from_end, of_type| PseudoClass::Nth { a, b, from_end, of_type, of: None };
            Some(match name.as_str() {
                "root" => PseudoClass::Root,
                "empty" => PseudoClass::Empty,
                "link" | "any-link" | "-webkit-any-link" => PseudoClass::Link,
                "first-child" => nth(0, 1, false, false),
                "last-child" => nth(0, 1, true, false),
                "first-of-type" => nth(0, 1, false, true),
                "last-of-type" => nth(0, 1, true, true),
                "only-child" => PseudoClass::OnlyChild,
                "only-of-type" => PseudoClass::OnlyOfType,
                "heading" => PseudoClass::Heading(Vec::new()),
                "visited" => PseudoClass::Never,
                "host" => PseudoClass::Host(None),
                "has-slotted" => PseudoClass::HasSlotted,
                "hover" => PseudoClass::State(State::Hover),
                "active" => PseudoClass::State(State::Active),
                "focus" => PseudoClass::State(State::Focus),
                "focus-visible" => PseudoClass::State(State::FocusVisible),
                "focus-within" => PseudoClass::State(State::FocusWithin),
                "target" => PseudoClass::State(State::Target),
                "checked" => PseudoClass::State(State::Checked),
                "default" => PseudoClass::State(State::Default),
                "indeterminate" => PseudoClass::State(State::Indeterminate),
                "enabled" => PseudoClass::State(State::Enabled),
                "disabled" => PseudoClass::State(State::Disabled),
                "placeholder-shown" => PseudoClass::State(State::PlaceholderShown),
                "read-write" => PseudoClass::State(State::ReadWrite),
                "read-only" => PseudoClass::State(State::ReadOnly),
                "required" => PseudoClass::State(State::Required),
                "optional" => PseudoClass::State(State::Optional),
                "valid" => PseudoClass::State(State::Valid),
                "invalid" => PseudoClass::State(State::Invalid),
                "user-valid" => PseudoClass::State(State::UserValid),
                "user-invalid" => PseudoClass::State(State::UserInvalid),
                "in-range" => PseudoClass::State(State::InRange),
                "out-of-range" => PseudoClass::State(State::OutOfRange),
                "popover-open" => PseudoClass::State(State::PopoverOpen),
                "active-view-transition" => PseudoClass::ViewTypes(None),
                "modal" => PseudoClass::State(State::Modal),
                "fullscreen" | "-webkit-full-screen" => PseudoClass::State(State::Fullscreen),
                "open" => PseudoClass::State(State::Open),
                "playing" => PseudoClass::State(State::Playing),
                "paused" => PseudoClass::State(State::Paused),
                "seeking" => PseudoClass::State(State::Seeking),
                "muted" => PseudoClass::State(State::Muted),
                "buffering" => PseudoClass::State(State::Buffering),
                "stalled" => PseudoClass::State(State::Stalled),
                // Nothing fills in forms for users, or shows videos on their own.
                "autofill" | "-webkit-autofill" | "picture-in-picture" => PseudoClass::Never,
                // Pages can always change it here.
                "volume-locked" => PseudoClass::Never,
                "defined" => PseudoClass::State(State::Defined),
                "scope" => PseudoClass::State(State::Scope),
                _ => return None,
            })
        }
        Token::Function(name) => {
            let body = cursor.block(&Token::CloseParen);
            let inside = place.inside()?;
            let alternative = Place { is_alternative: true, ..inside };
            Some(match name.to_ascii_lowercase().as_str() {
                "host" => PseudoClass::Host(Some(parse_one_compound(body, inside)?)),
                "host-context" => PseudoClass::HostContext(parse_one_compound(body, inside)?),
                "state" => {
                    let mut body = body;
                    body.trim();
                    let [Token::Ident(name)] = body.tokens() else { return None };
                    PseudoClass::CustomState(name.encode_utf16().collect())
                }
                "active-view-transition-type" => {
                    let mut args = body;
                    args.trim();
                    let mut types = Vec::new();
                    if !matches!(args.tokens(), [Token::Delim('*')]) {
                        for mut arg in args.split_commas() {
                            arg.trim();
                            let [Token::Ident(name)] = arg.tokens() else { return None };
                            if !valid_view_type(name) {
                                return None;
                            }
                            types.push(name.clone());
                        }
                    }
                    PseudoClass::ViewTypes(Some(types))
                }
                "heading" => {
                    let level = |mut part: Cursor| {
                        part.trim();
                        let Some(Token::Number(n)) = part.next() else { return None };
                        (part.is_empty() && n.fract() == 0.0 && *n >= 1.0).then_some(*n as u32)
                    };
                    PseudoClass::Heading(body.split_commas().into_iter().map(level).collect::<Option<_>>()?)
                }
                "lang" => PseudoClass::Lang(
                    body.split_commas()
                        .into_iter()
                        .map(|mut part| {
                            part.trim();
                            let (Token::Ident(range) | Token::String(range)) = part.next()? else {
                                return None;
                            };
                            part.is_empty().then(|| range.to_ascii_lowercase())
                        })
                        .collect::<Option<_>>()?,
                ),
                "dir" => {
                    let mut body = body;
                    body.trim();
                    let Some(Token::Ident(direction)) = body.next() else { return None };
                    match direction.to_ascii_lowercase().as_str() {
                        _ if !body.is_empty() => return None,
                        "ltr" => PseudoClass::Dir(false),
                        "rtl" => PseudoClass::Dir(true),
                        _ => PseudoClass::Never,
                    }
                }
                "not" => PseudoClass::Not(parse_nested(body, alternative)?),
                "is" => PseudoClass::Is(parse_forgiving(body, alternative)?),
                // What there was before it, which forgives nothing.
                "-webkit-any" => PseudoClass::Is(parse_nested(body, alternative)?),
                "where" => PseudoClass::Where(parse_forgiving(body, alternative)?),
                "has" if !place.in_has => {
                    let inside = Place { in_has: true, ..inside };
                    let relative = body.split_commas().into_iter().map(|c| parse_relative(c, inside));
                    PseudoClass::Has(relative.map(|one| one.map(Rc::new)).collect::<Option<_>>()?)
                }
                name @ ("nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type") => {
                    let mut body = body;
                    let (a, b, has_list) = parse_nth(&mut body)?;
                    let of_type = name.ends_with("type");
                    let of = match has_list {
                        true if of_type => return None,
                        true => Some(parse_nested(body, inside)?),
                        false => None,
                    };
                    PseudoClass::Nth { a, b, from_end: name.contains("last"), of_type, of }
                }
                _ => return None,
            })
        }
        _ => None,
    }
}

/// The digits of a number. Those that the tokenizer has cut off are as large as
/// they get. A sign that stands alone comes before that.
fn uncut(n: f32) -> String {
    match () {
        () if n >= 1e9 => i32::MAX.to_string(),
        () if n <= -1e9 => i32::MIN.to_string(),
        () => n.to_string(),
    }
}

/// <https://drafts.csswg.org/css-syntax/#anb-microsyntax>
///
/// The tokenizer splits `2n+1` and `2n-1` differently, so the tokens are
/// written back out as text and read from that. Stops after `of`, and returns
/// whether that was there.
pub(crate) fn parse_nth(cursor: &mut Cursor) -> Option<(i32, i32, bool)> {
    let mut text = String::new();
    let mut has_list = false;
    while let Some(token) = cursor.next() {
        match token {
            Token::Whitespace => {}
            Token::Ident(name) if !text.is_empty() && name.eq_ignore_ascii_case("of") => {
                has_list = true;
                break;
            }
            Token::Ident(name) => text.push_str(&name.to_ascii_lowercase()),
            Token::Number(n) if text.ends_with('n') && *n >= 0.0 => {
                text.push_str(&format!("+{}", uncut(*n)));
            }
            Token::Number(n) => text.push_str(&uncut(*n)),
            Token::Dimension(n, unit) => text.push_str(&format!("{}{unit}", uncut(*n))),
            Token::Delim(c @ ('+' | '-')) => text.push(*c),
            _ => return None,
        }
    }
    match text.as_str() {
        "even" => return Some((2, 0, has_list)),
        "odd" => return Some((2, 1, has_list)),
        _ => {}
    }
    let whole = |text: &str| {
        let number = text.parse::<i128>().ok()?;
        Some(number.clamp(i32::MIN.into(), i32::MAX.into()) as i32)
    };
    let Some((a, b)) = text.split_once('n') else { return Some((0, whole(&text)?, has_list)) };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        _ => whole(a)?,
    };
    let b = if b.is_empty() { 0 } else { whole(b.trim_start_matches('+'))? };
    Some((a, b, has_list))
}
