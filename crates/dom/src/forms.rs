//! Forms and what is in them: who belongs to which form, values, and what is
//! wrong with them. <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html>

use crate::moments::{self, moment};
use crate::{Document, Element, Namespace, NodeId};

/// What a document has to ask others about values.
#[derive(Clone, Copy, Debug)]
pub struct Judges {
    /// Whether all of a text matches a `pattern`, or `None` if that is not a
    /// valid one.
    pub fits_pattern: fn(&str, &str) -> Option<bool>,
    pub is_address: fn(&str) -> bool,
}

impl Default for Judges {
    fn default() -> Self {
        Self { fits_pattern: |_, _| None, is_address: |_| true }
    }
}

/// What some text controls have at their end for the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    /// Two arrows that count a number up and down.
    Arrows,
    /// Empties a search.
    Clear,
}

impl Sign {
    /// How wide it is, with what keeps it away from the text, in CSS pixels.
    pub const ROOM: f32 = 18.0;
}

/// What can be wrong with a value:
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints>
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    ValueMissing,
    TypeMismatch,
    PatternMismatch,
    TooLong,
    TooShort,
    RangeUnderflow,
    RangeOverflow,
    StepMismatch,
    BadInput,
    CustomError,
}

/// What a script says is wrong with a control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Complaint {
    pub flaws: Vec<Flaw>,
    pub message: String,
}

/// <https://html.spec.whatwg.org/multipage/forms.html#category-listed>
pub fn is_listed(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && matches!(
            element.name.as_str(),
            "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
        )
        || element.is_in_forms()
}

/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-owner>
pub fn owner(document: &Document, node: NodeId) -> Option<NodeId> {
    let element = document.element(node).filter(|e| is_listed(e))?;
    let is_form = |n: &NodeId| document.element(*n).is_some_and(|e| e.is_html("form"));
    if let Some(id) = element.attr("form").filter(|_| document.is_connected(node)) {
        return document.element_by_id(document.root_of(node), id).filter(is_form);
    }
    let parsed = || {
        let form = element.extra.as_ref()?.form?;
        (document.contains(form) && document.root_of(form) == document.root_of(node)).then_some(form)
    };
    document.ancestors(node).find(is_form).or_else(parsed)
}

pub fn listed_with_images(document: &Document, form: NodeId) -> Vec<NodeId> {
    document.descendants(document.root_of(form)).filter(|n| owner(document, *n) == Some(form)).collect()
}

/// The other radio buttons that go with one:
/// <https://html.spec.whatwg.org/multipage/input.html#radio-button-group>
pub fn radio_group(document: &Document, node: NodeId) -> Vec<NodeId> {
    let name_of = |n: NodeId| {
        let element = document.element(n).filter(|e| e.is_html("input") && e.input_type() == "radio")?;
        element.attr("name").filter(|name| !name.is_empty())
    };
    let Some(name) = name_of(node) else { return Vec::new() };
    let form = owner(document, node);
    let fits = |n: &NodeId| *n != node && name_of(*n) == Some(name) && owner(document, *n) == form;
    document.descendants(document.root_of(node)).filter(fits).collect()
}

pub fn is_labelable(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && match element.name.as_str() {
            "input" => element.input_type() != "hidden",
            "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
            _ => element.is_in_forms(),
        }
}

/// <https://html.spec.whatwg.org/multipage/forms.html#concept-submit-button>
pub fn is_submit_button(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    if element.is_html("input") {
        return matches!(element.input_type(), "submit" | "image");
    }
    let kind = element.attr("type").unwrap_or("");
    let is = |known: &str| kind.eq_ignore_ascii_case(known);
    // Without a type, a button that does something else submits nothing.
    let is_other = || element.attr("command").is_some() || element.attr("commandfor").is_some();
    element.is_html("button") && !is("button") && !is("reset") && (is("submit") || !is_other())
}

pub fn access(kind: &str) -> Access {
    match kind {
        "hidden" | "submit" | "image" | "reset" | "button" => Access::Attribute,
        "checkbox" | "radio" => Access::AttributeOrOn,
        "file" => Access::File,
        _ => Access::Value,
    }
}

/// The value of any control as text.
pub fn value(document: &Document, node: NodeId) -> String {
    let Some(element) = document.element(node) else { return String::new() };
    let attribute = element.attr("value").unwrap_or("");
    match element.name.as_str() {
        "input" => match access(element.input_type()) {
            Access::Value => sanitize(element, &document.control_value(node)),
            Access::Attribute => attribute.to_owned(),
            Access::AttributeOrOn => element.attr("value").unwrap_or("on").to_owned(),
            Access::File => String::new(),
        },
        "textarea" => document.control_value(node).replace("\r\n", "\n").replace('\r', "\n"),
        "select" => {
            document.selected_options(node).first().map(|n| option_value(document, *n)).unwrap_or_default()
        }
        "output" => document.text_content(node),
        _ => attribute.to_owned(),
    }
}

/// <https://html.spec.whatwg.org/multipage/input.html#value-sanitization-algorithm>
pub fn sanitize(element: &Element, value: &str) -> String {
    let line = || value.replace(['\n', '\r'], "");
    let trimmed = |text: &str| text.trim_matches(|c: char| c.is_ascii_whitespace()).to_owned();
    let checked = |fits: bool| if fits { value.to_owned() } else { String::new() };
    match element.input_type() {
        "text" | "search" | "tel" | "password" => line(),
        "url" => trimmed(&line()),
        "email" if element.attr("multiple").is_some() => {
            line().split(',').map(trimmed).collect::<Vec<_>>().join(",")
        }
        "email" => trimmed(&line()),
        "number" => checked(number(value).is_some()),
        "range" => {
            let (min, max) = range_limits(element);
            let default = if max < min { min } else { min + (max - min) / 2.0 };
            let wanted = number(value).unwrap_or(default).clamp(min, max.max(min));
            let step = step_of(element).unwrap_or(0.0);
            let base = element.attr("min").and_then(number).unwrap_or(0.0);
            let stepped = if step > 0.0 {
                let snapped = base + ((wanted - base) / step).round() * step;
                if snapped > max.max(min) { snapped - step } else { snapped }
            } else {
                wanted
            };
            plain(stepped)
        }
        "color" => {
            let is_color = value.len() == 7
                && value.starts_with('#')
                && value[1..].bytes().all(|b| b.is_ascii_hexdigit());
            if is_color { value.to_ascii_lowercase() } else { "#000000".to_owned() }
        }
        kind @ ("date" | "month" | "week" | "time" | "datetime-local") => {
            let normal = value.replacen(' ', "T", 1);
            let fits = moment(kind, &normal).is_some();
            if fits && kind == "datetime-local" { normal } else { checked(fits) }
        }
        _ => value.to_owned(),
    }
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#valid-floating-point-number>
pub fn number(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match digits.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (digits, None),
    };
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let is_valid = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.is_empty() || all_digits(whole)) && all_digits(fraction),
        None => all_digits(mantissa),
    } && exponent.is_none_or(|e| all_digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    if is_valid { text.parse().ok().filter(|n: &f64| n.is_finite()) } else { None }
}

/// The value of a control as a number, for kinds that have one.
pub fn as_number(element: &Element, text: &str) -> Option<f64> {
    match element.input_type() {
        "number" | "range" => number(text),
        kind => moment(kind, text),
    }
}

pub fn has_number(kind: &str) -> bool {
    matches!(kind, "number" | "range" | "date" | "month" | "week" | "time" | "datetime-local")
}

pub fn range_limits(element: &Element) -> (f64, f64) {
    let read = |name: &str| element.attr(name).and_then(number);
    (read("min").unwrap_or(0.0), read("max").unwrap_or(100.0))
}

/// <https://html.spec.whatwg.org/multipage/input.html#concept-input-step>
pub fn step_of(element: &Element) -> Option<f64> {
    let (scale, default) = match element.input_type() {
        "date" => (86_400_000.0, 1.0),
        "week" => (604_800_000.0, 1.0),
        "time" | "datetime-local" => (1000.0, 60.0),
        _ => (1.0, 1.0),
    };
    let given = element.attr("step");
    if given.is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    Some(given.and_then(number).filter(|n| *n > 0.0).unwrap_or(default) * scale)
}

pub fn step_base(element: &Element) -> f64 {
    let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
    let default = if element.input_type() == "week" { -259_200_000.0 } else { 0.0 };
    read("min").or_else(|| read("value")).unwrap_or(default)
}

/// Whether `readonly` means something for an element.
pub fn can_be_readonly(element: &Element) -> bool {
    element.is_text_control() || element.is_dated() || element.is_in_forms()
}

/// Whether a control is checked at all.
pub fn is_candidate(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node) else { return false };
    let is_kind = match element.name.as_str() {
        "input" => !matches!(element.input_type(), "hidden" | "reset" | "button"),
        "button" => {
            !matches!(element.attr("type").map(str::to_ascii_lowercase).as_deref(), Some("reset" | "button"))
        }
        "select" | "textarea" => true,
        _ => element.is_in_forms(),
    };
    let in_list =
        || document.ancestors(node).any(|n| document.element(n).is_some_and(|e| e.is_html("datalist")));
    is_kind
        && !document.is_disabled(node)
        && !(can_be_readonly(element) && element.attr("readonly").is_some())
        && !in_list()
}

fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else { return false };
    let is_atom = |c: char| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c);
    let is_label = |label: &str| {
        (1..=63).contains(&label.len())
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    !local.is_empty() && local.chars().all(is_atom) && domain.split('.').all(is_label)
}

pub fn option_value(document: &Document, option: NodeId) -> String {
    let value = document.element(option).and_then(|e| e.attr("value")).map(str::to_owned);
    value.unwrap_or_else(|| option_text(document, option))
}

/// What an option is called.
pub fn option_text(document: &Document, option: NodeId) -> String {
    let in_script = |n: NodeId| {
        document
            .ancestors(n)
            .take_while(|a| *a != option)
            .any(|a| document.element(a).is_some_and(|e| e.name == "script"))
    };
    let text: String =
        document.descendants(option).filter(|n| !in_script(*n)).filter_map(|n| document.text(n)).collect();
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

/// How `input.value` works for a kind:
/// <https://html.spec.whatwg.org/multipage/input.html#dom-input-value>
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Value,
    Attribute,
    AttributeOrOn,
    File,
}

/// All that is wrong with a control, whether or not that keeps its form from
/// being sent.
pub fn flaws(document: &Document, node: NodeId) -> Vec<Flaw> {
    let mut found = Vec::new();
    let Some(element) = document.element(node) else { return found };
    let extra = element.extra.as_deref();
    if let Some(complaint) = extra.and_then(|extra| extra.complaint.as_deref()) {
        found.extend(&complaint.flaws);
    }
    if element.namespace != Namespace::Html {
        return found;
    }
    let kind = match element.name.as_str() {
        "input" => element.input_type(),
        name @ ("select" | "textarea") => name,
        _ => return found,
    };
    let text = value(document, node);
    let is_required = element.attr("required").is_some();
    let is_mutable =
        || !document.is_disabled(node) && !(can_be_readonly(element) && element.attr("readonly").is_some());
    let is_missing = match kind {
        "checkbox" => is_required && !element.is_checked(),
        "radio" => {
            !element.is_checked() && {
                let is = |n: NodeId, test: fn(&Element) -> bool| document.element(n).is_some_and(test);
                let group = radio_group(document, node);
                (is_required || group.iter().any(|n| is(*n, |e| e.attr("required").is_some())))
                    && !group.iter().any(|n| is(*n, Element::is_checked))
            }
        }
        "file" => is_required && extra.is_none_or(|extra| extra.files.is_empty()),
        "select" => is_required && text.is_empty(),
        "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button" => false,
        _ => is_required && text.is_empty() && is_mutable(),
    };
    // Some of a date or number is there, but it is none yet.
    let is_unfinished = extra.is_some_and(|extra| {
        extra.draft.is_some()
            || (kind == "number" && text.is_empty() && extra.value.as_ref().is_some_and(|v| !v.is_empty()))
    });
    if is_unfinished {
        found.push(Flaw::BadInput);
    }
    if is_missing {
        found.push(Flaw::ValueMissing);
    }
    if text.is_empty() {
        return found;
    }
    let is_wrong = match kind {
        "url" => !(document.judges().is_address)(&text),
        "email" if element.attr("multiple").is_some() => !text.split(',').all(is_email),
        "email" => !is_email(&text),
        _ => false,
    };
    if is_wrong {
        found.push(Flaw::TypeMismatch);
    }
    if matches!(kind, "text" | "search" | "url" | "tel" | "email" | "password")
        && let Some(pattern) = element.attr("pattern")
    {
        let fits = |text: &str| (document.judges().fits_pattern)(pattern, text) != Some(false);
        let is_list = kind == "email" && element.attr("multiple").is_some();
        if !(if is_list { text.split(',').all(fits) } else { fits(&text) }) {
            found.push(Flaw::PatternMismatch);
        }
    }
    // Lengths only count for what the user typed.
    if element.is_text_control() && kind != "number" && extra.is_some_and(|extra| extra.is_typed) {
        if limit(element, "maxlength").is_some_and(|max| length(&text) > max) {
            found.push(Flaw::TooLong);
        }
        if limit(element, "minlength").is_some_and(|min| length(&text) < min) {
            found.push(Flaw::TooShort);
        }
    }
    if has_number(kind)
        && let Some(number) = as_number(element, &text)
    {
        let (min, max) = limits(element);
        let (is_low, is_high) = (min.is_some_and(|min| number < min), max.is_some_and(|max| number > max));
        // From the evening to the morning, for example.
        let is_reversed = kind == "time" && min.zip(max).is_some_and(|(min, max)| min > max);
        if is_low && (!is_reversed || is_high) {
            found.push(Flaw::RangeUnderflow);
        }
        if is_high && (!is_reversed || is_low) {
            found.push(Flaw::RangeOverflow);
        }
        if let Some(step) = step_of(element) {
            let steps = (number - step_base(element)) / step;
            if (steps - steps.round()).abs() > 1e-7 {
                found.push(Flaw::StepMismatch);
            }
        }
    }
    found
}

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn limit(element: &Element, name: &str) -> Option<usize> {
    element.attr(name).and_then(integer).and_then(|n| usize::try_from(n).ok())
}

/// The smallest and the largest value, if there are such.
pub fn limits(element: &Element) -> (Option<f64>, Option<f64>) {
    if element.input_type() == "range" {
        let (min, max) = range_limits(element);
        return (Some(min), Some(max));
    }
    let read = |name: &str| element.attr(name).and_then(|v| as_number(element, v));
    (read("min"), read("max"))
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-integers>
pub fn integer(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: i64 = digits[..end].parse().ok()?;
    Some(if negative { -number } else { number })
}

/// Whether the values in a control, form or group of controls are fine, or
/// `None` if nobody checks this.
pub fn is_valid(document: &Document, node: NodeId) -> Option<bool> {
    let element = document.element(node)?;
    let is_fine = |n: NodeId| !is_candidate(document, n) || flaws(document, n).is_empty();
    if element.is_html("form") {
        return Some(document.descendants(document.root_of(node)).all(|n| {
            // Most elements are no controls at all.
            !document.element(n).is_some_and(is_listed) || owner(document, n) != Some(node) || is_fine(n)
        }));
    }
    if element.is_html("fieldset") {
        return Some(document.descendants(node).all(is_fine));
    }
    is_candidate(document, node).then(|| flaws(document, node).is_empty())
}

/// Whether a value is between its limits, or `None` if it has none.
pub fn is_in_range(document: &Document, node: NodeId) -> Option<bool> {
    let element = document.element(node).filter(|e| e.is_html("input") && has_number(e.input_type()))?;
    if limits(element) == (None, None) || !is_candidate(document, node) {
        return None;
    }
    Some(!flaws(document, node).iter().any(|f| matches!(f, Flaw::RangeUnderflow | Flaw::RangeOverflow)))
}

/// <https://html.spec.whatwg.org/multipage/semantics-other.html#selector-default>
pub fn is_default(document: &Document, node: NodeId) -> bool {
    let Some(element) = document.element(node).filter(|e| e.namespace == Namespace::Html) else {
        return false;
    };
    match element.name.as_str() {
        "option" => element.attr("selected").is_some(),
        "input" if matches!(element.input_type(), "checkbox" | "radio") => element.attr("checked").is_some(),
        "input" | "button" if is_submit_button(document, node) => owner(document, node).is_some_and(|form| {
            let mut all = document.descendants(document.root_of(form));
            all.find(|n| is_submit_button(document, *n) && owner(document, *n) == Some(form)) == Some(node)
        }),
        _ => false,
    }
}

/// What to tell the user about the first of the flaws of a control. This is
/// empty if there are none.
pub fn message(document: &Document, node: NodeId) -> String {
    let Some(element) = document.element(node).filter(|_| is_candidate(document, node)) else {
        return String::new();
    };
    let complaint = element.extra.as_ref().and_then(|extra| extra.complaint.as_deref());
    if let Some(complaint) = complaint.filter(|complaint| !complaint.flaws.is_empty()) {
        return complaint.message.clone();
    }
    let Some(flaw) = flaws(document, node).first().copied() else { return String::new() };
    let kind = if element.is_html("input") { element.input_type() } else { element.name.as_str() };
    let text = value(document, node);
    let shown = |name: &str| {
        let value = element.attr(name).unwrap_or(if name == "min" { "0" } else { "100" });
        if element.is_dated() {
            moments::shown(element, value, None, document.formats()).0
        } else {
            value.to_owned()
        }
    };
    let characters = |count: usize| match count {
        1 => "1 character".to_owned(),
        _ => format!("{count} characters"),
    };
    match flaw {
        Flaw::ValueMissing => match kind {
            "checkbox" => "Please check this box.",
            "radio" => "Please choose one of these.",
            "select" => "Please choose one from the list.",
            "file" => "Please choose a file.",
            _ => "Please fill in this field.",
        }
        .to_owned(),
        Flaw::TypeMismatch if kind == "email" => {
            "Please enter an email address, such as name@example.com.".to_owned()
        }
        Flaw::TypeMismatch => "Please enter a full address, such as https://example.com.".to_owned(),
        Flaw::PatternMismatch => match element.attr("title").filter(|title| !title.is_empty()) {
            Some(title) => format!("Please use the requested format: {title}"),
            None => "Please use the requested format.".to_owned(),
        },
        Flaw::TooLong => format!(
            "Please use at most {}. There are {} now.",
            characters(limit(element, "maxlength").unwrap_or(0)),
            length(&text)
        ),
        Flaw::TooShort => format!(
            "Please use at least {}. There {} {} now.",
            characters(limit(element, "minlength").unwrap_or(0)),
            if length(&text) == 1 { "is" } else { "are" },
            length(&text)
        ),
        Flaw::RangeUnderflow if element.is_dated() => format!("Please choose {} or later.", shown("min")),
        Flaw::RangeOverflow if element.is_dated() => format!("Please choose {} or earlier.", shown("max")),
        Flaw::RangeUnderflow => format!("Please enter {} or more.", shown("min")),
        Flaw::RangeOverflow => format!("Please enter {} or less.", shown("max")),
        Flaw::StepMismatch => match as_number(element, &text).zip(step_of(element)) {
            Some((number, step)) if kind == "number" => {
                let base = step_base(element);
                let below = base + ((number - base) / step).floor() * step;
                let max = limits(element).1;
                let [below, above] = [below, below + step].map(plain);
                if max.is_some_and(|max| number + step > max && above.parse().is_ok_and(|n: f64| n > max)) {
                    format!("This value is not possible. The closest one is {below}.")
                } else {
                    format!("This value is not possible. The closest ones are {below} and {above}.")
                }
            }
            _ => "This value is not possible.".to_owned(),
        },
        Flaw::BadInput if element.is_dated() => {
            "Please fill in all of this, with a day that exists.".to_owned()
        }
        Flaw::BadInput => "Please enter a number.".to_owned(),
        Flaw::CustomError => String::new(),
    }
}

/// A number without the digits that only come from binary fractions.
fn plain(number: f64) -> String {
    let text = format!("{number:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".to_owned() } else { text.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_addresses_follow_the_rules() {
        assert_eq!(number("-1.5e2"), Some(-150.0));
        assert_eq!(number("1."), None);
        assert_eq!(number("+1"), None);
        assert!(is_email("a.b+c@example.org"));
        assert!(!is_email("a@-b.c"));
        assert!(!is_email("a"));
    }

    #[test]
    fn messages_say_what_would_be_fine() {
        let told = |attributes: &[(&str, &str)]| {
            let mut document = Document::new();
            let attributes = attributes.iter().map(|(name, value)| crate::Attribute::new(*name, *value));
            let element = Element::new("input", attributes.collect());
            let node = document.create(crate::NodeData::Element(element));
            message(&document, node)
        };
        assert_eq!(told(&[("required", "")]), "Please fill in this field.");
        assert_eq!(told(&[("type", "number"), ("min", "3"), ("value", "2")]), "Please enter 3 or more.");
        let steps = told(&[("type", "number"), ("min", "0"), ("step", "0.1"), ("value", "0.25")]);
        assert_eq!(steps, "This value is not possible. The closest ones are 0.2 and 0.3.");
        assert_eq!(told(&[("type", "number"), ("value", "2")]), "");
    }
}
