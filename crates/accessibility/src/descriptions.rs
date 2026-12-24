//! What else there is to say about something, for those who want to know more:
//! <https://w3c.github.io/accname/#mapping_additional_nd_description>

use crate::names::{Walk, Way, flat};
use crate::reader::Showing;
use crate::{Reader, Role};
use spook_dom::{Namespace, NodeId};

impl Reader<'_> {
    /// `name` is the name, as nothing is said twice.
    pub fn description(&self, node: NodeId, name: &str) -> String {
        if !self.linked(node, "aria-describedby").is_empty() {
            return self.referred(node, "aria-describedby");
        }
        if let Some(text) = self.words(node, "aria-description") {
            return flat(&text);
        }
        let Some(element) = self.element(node) else { return String::new() };
        let part = |child: Option<NodeId>| {
            let shown = child.filter(|child| self.showing(*child) == Showing::Yes)?;
            Some(self.read(shown, Way::Reference, &mut Walk::default()))
        };
        let native = match element.name.as_str() {
            "desc" => None,
            _ if element.namespace == Namespace::Svg => {
                self.svg_child(node, "desc").map(|desc| self.source.document.text_content(desc))
            }
            "table" => part(self.child_named(node, "caption")),
            "input" if self.role(node) == Role::Button => element.attr("value").map(str::to_owned),
            _ => None,
        };
        let title = element.attr("title").map(str::to_owned);
        let found = [native, title].into_iter().flatten().map(|text| flat(&text));
        found.into_iter().find(|text| !text.is_empty() && text != name).unwrap_or_default()
    }
}
