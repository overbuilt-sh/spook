//! <https://www.rfc-editor.org/rfc/rfc8288#section-3>

use spook_dom::Attribute;

/// The links in a header, each as the attributes of the element that would say
/// the same.
pub fn parse(mut text: &str) -> Vec<Vec<Attribute>> {
    let mut links = Vec::new();
    while let Some(start) = text.find('<') {
        text = &text[start + 1..];
        let Some(end) = text.find('>') else { break };
        let mut attributes = vec![attribute("href", &text[..end])];
        text = text[end + 1..].trim_start();
        while let Some(rest) = text.strip_prefix(';') {
            let rest = rest.trim_start();
            let end = rest.find(['=', ';', ',']).unwrap_or(rest.len());
            let name = rest[..end].trim().to_ascii_lowercase();
            text = &rest[end..];
            let value = match text.strip_prefix('=') {
                Some(rest) => value(rest.trim_start(), &mut text),
                None => String::new(),
            };
            text = text.trim_start();
            // The first one counts.
            if !name.is_empty() && name != "href" && !attributes.iter().any(|a: &Attribute| a.name == *name) {
                attributes.push(attribute(&name, &value));
            }
        }
        links.push(attributes);
    }
    links
}

/// Reads a value, in quotes or not, and moves `rest` behind it.
fn value<'a>(text: &'a str, rest: &mut &'a str) -> String {
    let Some(quoted) = text.strip_prefix('"') else {
        let end = text.find([';', ',']).unwrap_or(text.len());
        *rest = &text[end..];
        return text[..end].trim().to_owned();
    };
    let (mut value, mut chars) = (String::new(), quoted.char_indices());
    *rest = "";
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => {
                *rest = &quoted[at + 1..];
                break;
            }
            '\\' => value.extend(chars.next().map(|(_, c)| c)),
            c => value.push(c),
        }
    }
    value
}

fn attribute(name: &str, value: &str) -> Attribute {
    Attribute::new(name, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_read() {
        let text = "</a,b.css>; rel=preload; as=\"style\"; REL=x;crossorigin , <c>;rel=\"a \\\"b;\", <broken";
        let links = parse(text);
        let pairs = |at: usize| -> Vec<String> {
            links[at].iter().map(|a| format!("{}={}", &*a.name, &*a.value)).collect()
        };
        assert_eq!(links.len(), 2);
        assert_eq!(pairs(0), ["href=/a,b.css", "rel=preload", "as=style", "crossorigin="]);
        assert_eq!(pairs(1), ["href=c", "rel=a \"b;"]);
    }
}
