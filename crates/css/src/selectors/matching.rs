use super::{AttributeMatch, AttributeSelector, Combinator, Compound, PseudoClass, Selector};
use spook_dom::{Document, Element, NodeId};

/// Why a match failed, so that callers stop retrying when no other ancestor or
/// sibling could succeed. This keeps matching linear in the depth of the tree
/// for each combinator instead of exponential in the selector's length.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Matched,
    /// This candidate failed; another ancestor or sibling might not.
    Failed,
    /// Ran out of siblings; only a different ancestor could help.
    NoSibling,
    /// Ran out of ancestors; nothing can match.
    NoAncestor,
}

pub fn matches(selector: &Selector, document: &Document, id: NodeId) -> bool {
    matches_compound(&selector.subject, document, id)
        && match_ancestry(&selector.ancestry, document, id) == Outcome::Matched
}

fn match_ancestry(ancestry: &[(Combinator, Compound)], document: &Document, id: NodeId) -> Outcome {
    let Some(((combinator, compound), rest)) = ancestry.split_first() else {
        return Outcome::Matched;
    };
    let sibling = matches!(combinator, Combinator::NextSibling | Combinator::SubsequentSibling);
    let mut current = id;
    loop {
        let next =
            if sibling { document.previous_element(current) } else { document.parent_element(current) };
        let Some(next) = next else {
            return if sibling { Outcome::NoSibling } else { Outcome::NoAncestor };
        };
        current = next;
        let outcome = if matches_compound(compound, document, current) {
            match_ancestry(rest, document, current)
        } else {
            Outcome::Failed
        };
        match (outcome, combinator) {
            (Outcome::Matched | Outcome::NoAncestor, _) => return outcome,
            (_, Combinator::Child | Combinator::NextSibling) => return outcome,
            (Outcome::NoSibling, Combinator::SubsequentSibling) => return outcome,
            _ => {}
        }
    }
}

fn matches_compound(compound: &Compound, document: &Document, id: NodeId) -> bool {
    let Some(element) = document.element(id) else { return false };
    compound.tag.as_ref().is_none_or(|t| *t == element.name)
        && compound.ids.iter().all(|i| element.attr("id") == Some(i))
        && compound.classes.iter().all(|c| element.has_class(c))
        && compound.attributes.iter().all(|a| matches_attribute(a, element))
        && compound.pseudo_classes.iter().all(|p| matches_pseudo(p, document, id, element))
}

fn matches_attribute(selector: &AttributeSelector, element: &Element) -> bool {
    let Some(actual) = element.attr(&selector.name) else { return false };
    let (actual, expected) = if selector.ignore_case {
        (actual.to_ascii_lowercase(), selector.value.to_ascii_lowercase())
    } else {
        (actual.to_owned(), selector.value.clone())
    };
    let expected = expected.as_str();
    match selector.operator {
        AttributeMatch::Exists => true,
        AttributeMatch::Equals => actual == expected,
        AttributeMatch::Includes => actual.split_ascii_whitespace().any(|w| w == expected),
        AttributeMatch::DashMatch => {
            actual.strip_prefix(expected).is_some_and(|r| r.is_empty() || r.starts_with('-'))
        }
        AttributeMatch::Prefix => !expected.is_empty() && actual.starts_with(expected),
        AttributeMatch::Suffix => !expected.is_empty() && actual.ends_with(expected),
        AttributeMatch::Substring => !expected.is_empty() && actual.contains(expected),
    }
}

fn matches_pseudo(pseudo: &PseudoClass, document: &Document, id: NodeId, element: &Element) -> bool {
    match pseudo {
        PseudoClass::Never => false,
        PseudoClass::Lang(ranges) => {
            let language = language(document, id).unwrap_or_default().to_ascii_lowercase();
            ranges.iter().any(|range| speaks(&language, range))
        }
        PseudoClass::Root => document.parent(id) == Some(document.root()),
        PseudoClass::Empty => document
            .children(id)
            .all(|c| document.element(c).is_none() && document.text(c).is_none_or(str::is_empty)),
        PseudoClass::Link => matches!(element.name.as_str(), "a" | "area") && element.attr("href").is_some(),
        PseudoClass::OnlyChild => {
            document.previous_element(id).is_none() && document.next_element(id).is_none()
        }
        PseudoClass::Nth { a, b, from_end, of_type } => {
            let step = |n: &NodeId| {
                if *from_end { document.next_element(*n) } else { document.previous_element(*n) }
            };
            let siblings = std::iter::successors(step(&id), step);
            let index = 1 + siblings
                .filter(|n| !of_type || document.element(*n).is_some_and(|e| e.name == element.name))
                .count() as i64;
            let (a, offset) = (i64::from(*a), index - i64::from(*b));
            if a == 0 { offset == 0 } else { offset % a == 0 && offset / a >= 0 }
        }
        PseudoClass::Not(list) => !list.0.iter().any(|s| matches(s, document, id)),
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.0.iter().any(|s| matches(s, document, id)),
    }
}

/// The language of an element's text, which is that of the nearest element
/// that says so: <https://html.spec.whatwg.org/multipage/dom.html#language>
pub fn language(document: &Document, id: NodeId) -> Option<&str> {
    let declared = |id: NodeId| {
        let element = document.element(id)?;
        element.attr("xml:lang").or_else(|| element.attr("lang"))
    };
    std::iter::once(id).chain(document.ancestors(id)).find_map(declared)
}

/// Whether a language is in a range:
/// <https://drafts.csswg.org/selectors/#lang-pseudo>
fn speaks(language: &str, range: &str) -> bool {
    if language.is_empty() || range.is_empty() {
        return language.is_empty() && range.is_empty();
    }
    let mut tags = language.split('-');
    let mut wanted = range.split('-');
    let (first, tag) = (wanted.next(), tags.next());
    if first != tag && first != Some("*") {
        return false;
    }
    // Tags in between do not matter, unless they start an extension.
    wanted.all(|wanted| {
        wanted == "*"
            || tags.by_ref().take_while(|tag| *tag == wanted || tag.len() > 1).any(|tag| tag == wanted)
    })
}
