//! Which names nodes may have: <https://dom.spec.whatwg.org/#namespaces>

use crate::webidl::Cx;
use spook_dom::Namespace;
use spook_js::JsResult;

fn is_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// <https://dom.spec.whatwg.org/#valid-element-local-name>
pub fn is_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {
            !name.contains(|c| is_space(c) || matches!(c, '\0' | '/' | '>'))
        }
        Some(c) if matches!(c, ':' | '_') || !c.is_ascii() => {
            chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || !c.is_ascii())
        }
        _ => false,
    }
}

/// <https://dom.spec.whatwg.org/#valid-attribute-local-name>
pub fn is_attribute_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(|c| is_space(c) || matches!(c, '\0' | '/' | '=' | '>'))
}

fn is_prefix(name: &str) -> bool {
    !name.is_empty() && !name.contains(|c| is_space(c) || matches!(c, '\0' | '/' | '>'))
}

/// A namespace, prefix and local name:
/// <https://dom.spec.whatwg.org/#validate-and-extract>
pub fn extract(
    cx: &mut Cx,
    namespace: Option<String>,
    qualified: &str,
    is_element: bool,
) -> JsResult<(Option<String>, Option<String>, String)> {
    let namespace = namespace.filter(|n| !n.is_empty());
    let (prefix, local) = match qualified.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, qualified),
    };
    if prefix.is_some_and(|p| !is_prefix(p)) {
        return cx.throw("InvalidCharacterError", "The prefix is not valid");
    }
    if !(if is_element { is_element_name(local) } else { is_attribute_name(local) }) {
        return cx.throw("InvalidCharacterError", "The name is not valid");
    }
    let is_xmlns = qualified == "xmlns" || prefix == Some("xmlns");
    let is_wrong = (prefix.is_some() && namespace.is_none())
        || (prefix == Some("xml") && namespace.as_deref() != Some(Namespace::XML))
        || (is_xmlns != (namespace.as_deref() == Some(Namespace::XMLNS)));
    if is_wrong {
        return cx.throw("NamespaceError", "The prefix does not go with the namespace");
    }
    Ok((namespace, prefix.map(str::to_owned), local.to_owned()))
}
