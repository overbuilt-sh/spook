//! What scripts and the engine share.

use spook_css::{
    DeclarationText, IN_FUNCTION, PAGED, RuleKind, RuleText, SCOPED, Stylesheet, namespace_rules,
    parse_stylesheet_at, rule_texts, write_rule,
};
use spook_dom::NodeId;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::{Rc, Weak};
use url::Url;

/// A rule, and those in it.
pub struct Rule {
    pub kind: RuleKind,
    pub prelude: RefCell<String>,
    pub declarations: RefCell<Vec<DeclarationText>>,
    pub rules: RefCell<Vec<Rc<Rule>>>,
    parent: RefCell<Weak<Rule>>,
    /// Those of a sheet are parsed one by one, so that adding one does not
    /// take longer the more there are.
    parsed: RefCell<Option<Rc<Stylesheet>>>,
    /// The text it had, until a script changes it.
    source: RefCell<Option<String>>,
}

impl Rule {
    pub fn new(text: RuleText) -> Rc<Self> {
        let rule = Rc::new(Self {
            kind: text.kind,
            prelude: text.prelude.into(),
            declarations: text.declarations.into(),
            rules: RefCell::default(),
            parent: RefCell::default(),
            parsed: RefCell::default(),
            source: Some(text.source).filter(|source| !source.is_empty()).into(),
        });
        let rules: Vec<Rc<Self>> = text.rules.into_iter().map(Self::new).collect();
        rules.iter().for_each(|inner| inner.set_parent(Some(&rule)));
        *rule.rules.borrow_mut() = rules;
        rule
    }

    pub fn parent(&self) -> Option<Rc<Self>> {
        self.parent.borrow().upgrade()
    }

    /// The selectors that rules in this one are relative to, if they are.
    pub fn selectors(self: Rc<Self>) -> Option<String> {
        let mut around = Some(self);
        while let Some(rule) = around {
            match rule.kind {
                RuleKind::Style => return Some(rule.prelude.borrow().clone()),
                RuleKind::Scope => return Some(SCOPED.to_owned()),
                RuleKind::Page => return Some(PAGED.to_owned()),
                RuleKind::Function => return Some(IN_FUNCTION.to_owned()),
                _ => around = rule.parent(),
            }
        }
        None
    }

    pub fn set_parent(&self, parent: Option<&Rc<Self>>) {
        *self.parent.borrow_mut() = parent.map(Rc::downgrade).unwrap_or_default();
    }

    /// Whether a style rule is around it.
    pub fn is_nested(&self) -> bool {
        self.parent().is_some_and(|parent| {
            matches!(parent.kind, RuleKind::Style | RuleKind::Scope) || parent.is_nested()
        })
    }

    /// Forgets the text of the rule and of those around it.
    pub fn touch(&self) {
        self.source.take();
        self.parsed.take();
        if let Some(parent) = self.parent() {
            parent.touch();
        }
    }

    pub fn text(&self) -> String {
        let rules: Vec<String> = self.rules.borrow().iter().map(|rule| rule.text()).collect();
        write_rule(self.kind, &self.prelude.borrow(), &self.declarations.borrow(), &rules)
    }
}

/// A style sheet that a script made or asked for.
pub struct ScriptSheet {
    /// The document whose script made it with `new`.
    pub constructor: Option<NodeId>,
    /// What addresses in there are relative to.
    pub base: Option<Url>,
    /// Where it was loaded from.
    pub address: Option<Url>,
    /// Whether scripts of the page may see what is in there.
    pub is_readable: bool,
    media: RefCell<String>,
    disabled: Cell<bool>,
    /// The text, until somebody asks for its rules.
    text: RefCell<Rc<str>>,
    rules: RefCell<Option<Vec<Rc<Rule>>>>,
    /// What it imports.
    imported: Rc<[Rc<Stylesheet>]>,
    parsed: RefCell<Option<Rc<[Rc<Stylesheet>]>>>,
    is_changed: Cell<bool>,
}

impl ScriptSheet {
    /// A sheet that was loaded, with what `imported` got it.
    pub fn loaded(
        text: Rc<str>,
        media: String,
        base: Option<Url>,
        address: Option<Url>,
        is_readable: bool,
        imported: Rc<[Rc<Stylesheet>]>,
    ) -> Rc<Self> {
        Rc::new(Self {
            constructor: None,
            base,
            address,
            is_readable,
            media: Self::usable_media(&media).into(),
            disabled: Cell::new(false),
            text: text.into(),
            rules: RefCell::default(),
            imported,
            parsed: RefCell::default(),
            is_changed: Cell::new(false),
        })
    }

    pub(super) fn constructed(document: NodeId, base: Url, media: String, disabled: bool) -> Rc<Self> {
        Rc::new(Self {
            constructor: Some(document),
            base: Some(base),
            address: None,
            is_readable: true,
            media: Self::usable_media(&media).into(),
            disabled: Cell::new(disabled),
            text: RefCell::new("".into()),
            rules: RefCell::default(),
            imported: Rc::new([]),
            parsed: RefCell::default(),
            is_changed: Cell::new(true),
        })
    }

    /// Whether it is no longer what was loaded.
    pub fn is_changed(&self) -> bool {
        self.is_changed.get()
    }

    /// The rules that apply. The same object as before if none changed.
    pub fn parsed(&self) -> Rc<[Rc<Stylesheet>]> {
        let known = self.parsed.borrow().clone();
        known.unwrap_or_else(|| {
            let parsed = self.parse();
            *self.parsed.borrow_mut() = Some(parsed.clone());
            parsed
        })
    }

    fn parse(&self) -> Rc<[Rc<Stylesheet>]> {
        if self.disabled.get() {
            return Rc::new([]);
        }
        let media = self.media.borrow();
        let media = media.trim();
        let absolute = |address: &str| Some(self.base.as_ref()?.join(address).ok()?.to_string());
        let rules = self.rules.borrow();
        // Each rule is on its own here, and does not see those that declare them.
        let namespaces = match rules.as_ref() {
            Some(rules) => Self::namespaces_in(rules),
            None if media.is_empty() => String::new(),
            None => namespace_rules(&self.text.borrow()),
        };
        let parse = |text: &str| match media {
            "" if namespaces.is_empty() => Rc::new(parse_stylesheet_at(text, &absolute)),
            "" => Rc::new(parse_stylesheet_at(&format!("{namespaces}{text}"), &absolute)),
            media => {
                let text = format!("{namespaces}@media {media} {{\n{text}\n}}");
                Rc::new(parse_stylesheet_at(&text, &absolute))
            }
        };
        let imported = self.imported.iter().cloned();
        let Some(rules) = rules.as_ref() else {
            return imported.chain([parse(&self.text.borrow())]).collect();
        };
        let own = rules.iter().map(|rule| {
            let mut parsed = rule.parsed.borrow_mut();
            let parse = || match rule.source.borrow().as_deref() {
                Some(source) => parse(source),
                None => parse(&rule.text()),
            };
            parsed.get_or_insert_with(parse).clone()
        });
        imported.chain(own).collect()
    }

    fn namespaces_in(rules: &[Rc<Rule>]) -> String {
        let is_early = |rule: &&Rc<Rule>| {
            matches!(rule.kind, RuleKind::Import | RuleKind::LayerStatement | RuleKind::Namespace)
        };
        let early = rules.iter().take_while(is_early);
        early.filter(|rule| rule.kind == RuleKind::Namespace).map(|rule| rule.text()).collect()
    }

    /// The rules that declare its namespaces.
    pub(super) fn namespaces(&self) -> String {
        Self::namespaces_in(&self.rules())
    }

    /// Whether nothing is there that could use them.
    pub(super) fn can_change_namespaces(&self) -> bool {
        self.rules().iter().all(|rule| matches!(rule.kind, RuleKind::Import | RuleKind::Namespace))
    }

    pub fn rules(&self) -> Ref<'_, Vec<Rc<Rule>>> {
        drop(self.rules_mut());
        Ref::map(self.rules.borrow(), |rules| rules.as_ref().unwrap_or(const { &Vec::new() }))
    }

    pub fn rules_mut(&self) -> RefMut<'_, Vec<Rc<Rule>>> {
        RefMut::map(self.rules.borrow_mut(), |rules| rules.get_or_insert_with(|| self.split()))
    }

    /// Finds the rules in the text.
    fn split(&self) -> Vec<Rc<Rule>> {
        // The rules have it from now on.
        let mut rules = rule_texts(&self.text.replace("".into()));
        // Imports only count before anything else.
        let is_early = |rule: &RuleText| matches!(rule.kind, RuleKind::Import | RuleKind::LayerStatement);
        let first = rules.iter().position(|rule| !is_early(rule)).unwrap_or(rules.len());
        let mut index = 0;
        rules.retain(|rule| {
            index += 1;
            rule.kind != RuleKind::Import || (index <= first && self.constructor.is_none())
        });
        rules.into_iter().map(Rule::new).collect()
    }

    /// Takes a text in place of the rules.
    pub(super) fn replace(&self, text: &str) {
        self.rules.take();
        *self.text.borrow_mut() = text.into();
    }

    /// A media query that can be put around rules. Others never match.
    pub(super) fn usable_media(media: &str) -> String {
        if media.contains(['{', '}', ';']) { "not all".to_owned() } else { media.to_owned() }
    }

    pub fn media(&self) -> String {
        self.media.borrow().clone()
    }

    pub(super) fn set_media(&self, media: String) {
        *self.media.borrow_mut() = media;
        for rule in self.rules.borrow().iter().flatten() {
            rule.parsed.take();
        }
    }

    /// Takes over the media of its element, which changed.
    pub fn follow(&self, media: &str) {
        self.set_media(Self::usable_media(media));
        self.parsed.take();
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled.get()
    }

    /// Whether it does not apply until a script says so.
    pub fn disable(&self, is_off: bool) {
        self.set_disabled(is_off);
        self.parsed.take();
    }

    pub(super) fn set_disabled(&self, disabled: bool) {
        self.disabled.set(disabled);
    }

    /// Says that the rules are others now.
    pub(super) fn touch(&self) {
        self.is_changed.set(true);
        self.parsed.take();
    }
}
