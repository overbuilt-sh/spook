//! Finds counter styles by name.

use crate::syntax::parse_counter_styles;
use crate::values::ListStyle;
use crate::values::counter_style::CounterStyle;
use std::collections::HashMap;
use std::rc::Rc;

/// Styles that extend or fall back to each other more often are broken.
const MAX_STEPS: usize = 16;

type Named = HashMap<Rc<str>, Rc<CounterStyle>>;

thread_local! {
    /// The user agent's own styles.
    static PREDEFINED: Named = parse_counter_styles(include_str!("counter_styles.css"));
}

/// All counter styles that a document can use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterStyles {
    own: Named,
}

impl CounterStyles {
    pub(crate) fn add(&mut self, name: Rc<str>, style: Rc<CounterStyle>) {
        self.own.insert(fold(&name), style);
    }

    fn named(&self, name: &str) -> Option<Rc<CounterStyle>> {
        let name = fold(name);
        self.own.get(&name).cloned().or_else(|| PREDEFINED.with(|styles| styles.get(&name).cloned()))
    }

    /// The name of a style as rules have it.
    pub(crate) fn usual_name(name: &str) -> Rc<str> {
        fold(name)
    }

    /// A style by name with everything it extends filled in, or `decimal`.
    fn find(&self, name: &str) -> Rc<CounterStyle> {
        let mut chain = Vec::new();
        let mut names = vec![fold(name)];
        let mut current = self.named(name);
        while let Some(style) = current.take() {
            let next = style.extends().filter(|_| chain.len() < MAX_STEPS).map(|name| fold(name));
            chain.push(style);
            let Some(next) = next else { break };
            // All styles that extend each other in a circle extend `decimal`.
            if let Some(first) = names.iter().position(|name| *name == next) {
                chain.truncate(first + 1);
                break;
            }
            current = self.named(&next);
            names.push(next);
        }
        let mut found = match chain.pop() {
            Some(last) if last.extends().is_none() => last,
            last => {
                let decimal = self.named("decimal").unwrap_or_default();
                last.map_or(decimal.clone(), |last| last.extend(&decimal).into())
            }
        };
        while let Some(style) = chain.pop() {
            found = style.extend(&found).into();
        }
        found
    }

    /// Writes a number the way `counter()` does.
    pub fn write(&self, style: &ListStyle, value: i32) -> String {
        let mut style = match style {
            ListStyle::None => return String::new(),
            ListStyle::Text(text) => return text.to_string(),
            ListStyle::Symbols(style) => style.clone(),
            ListStyle::Named(name) if &**name == "decimal" => return value.to_string(),
            ListStyle::Named(name) => self.find(name),
        };
        for _ in 0..MAX_STEPS {
            if let Some(text) = style.write(value) {
                return text;
            }
            style = self.find(style.fallback());
        }
        value.to_string()
    }

    /// The text of a list item's marker.
    pub fn marker(&self, style: &ListStyle, value: i32) -> Option<String> {
        let known = match style {
            ListStyle::None => return None,
            ListStyle::Text(text) => return Some(text.to_string()),
            ListStyle::Symbols(style) => style.clone(),
            ListStyle::Named(name) if &**name == "disc" => return Some("• ".to_owned()),
            ListStyle::Named(name) if &**name == "decimal" => return Some(format!("{value}. ")),
            ListStyle::Named(name) => self.find(name),
        };
        let [prefix, suffix] = known.affixes();
        Some(format!("{prefix}{}{suffix}", self.write(style, value)))
    }
}

/// The names of predefined styles ignore case, unlike those of authors.
fn fold(name: &str) -> Rc<str> {
    let lower = name.to_ascii_lowercase();
    if PREDEFINED.with(|styles| styles.contains_key(&*lower)) { lower.into() } else { name.into() }
}
