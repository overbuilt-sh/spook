//! What scripts and the engine share.

use crate::embedder::ReferrerPolicy;
use spook_css::{
    DeclarationText, IN_FUNCTION, PAGED, RuleKind, RuleText, SCOPED, Stylesheet, namespace_rules,
    parse_stylesheet_at, rule_texts, write_rule,
};
use spook_dom::NodeId;
use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::rc::{Rc, Weak};
use url::Url;

/// A rule, and those in it.
pub struct Rule {
    pub kind: RuleKind,
    pub prelude: RefCell<String>,
    pub declarations: RefCell<Vec<DeclarationText>>,
    pub rules: RefCell<Vec<Rc<Rule>>>,
    parent: RefCell<Weak<Rule>>,
    /// What an import got.
    pub imported: OnceCell<Rc<ImportedSheet>>,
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
            imported: OnceCell::new(),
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

/// What an import of a sheet got.
pub struct ImportedSheet {
    /// Which of the imports it is.
    pub index: usize,
    /// The at-rules around it besides its media, the innermost first.
    pub wrappers: Vec<String>,
    /// What applies until a script changes something.
    pub rules: Rc<[Rc<Stylesheet>]>,
    /// The sheet, if it could be loaded. Its media are those of the import.
    pub sheet: Option<Rc<ScriptSheet>>,
}

impl ImportedSheet {
    /// What applies now. `media` are those of the sheet that imports it, if
    /// they are not the ones that it was loaded with.
    fn parsed(&self, media: &str, is_moved: bool) -> Rc<[Rc<Stylesheet>]> {
        let Some(sheet) = self.sheet.as_ref().filter(|sheet| is_moved || sheet.is_changed()) else {
            return self.rules.clone();
        };
        let known = sheet.parsed.borrow().clone();
        known.unwrap_or_else(|| {
            let mut parsed = Vec::new();
            self.parse_inside(&ScriptSheet::media_rules(media), &mut parsed);
            let parsed: Rc<[_]> = parsed.into();
            *sheet.parsed.borrow_mut() = Some(parsed.clone());
            parsed
        })
    }

    fn parse_inside(&self, around: &[String], parsed: &mut Vec<Rc<Stylesheet>>) {
        match &self.sheet {
            Some(sheet) => {
                let media = ScriptSheet::media_rules(&sheet.media());
                sheet.parse_inside(&[self.wrappers.as_slice(), media.as_slice(), around].concat(), parsed);
            }
            None => parsed.extend(self.rules.iter().cloned()),
        }
    }

    fn forget(&self) {
        if let Some(sheet) = &self.sheet {
            sheet.parsed.take();
        }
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
    /// What it says to be from when it loads others, if it is not part of the
    /// document.
    pub referrer: Option<(Url, ReferrerPolicy)>,
    /// Whether scripts of the page may see what is in there.
    pub is_readable: bool,
    media: RefCell<String>,
    /// Those that it was loaded with.
    pub first_media: String,
    disabled: Cell<bool>,
    /// The text, until somebody asks for its rules.
    text: RefCell<Rc<str>>,
    rules: RefCell<Option<Vec<Rc<Rule>>>>,
    /// What it imports, once that is there.
    imported: RefCell<Vec<Rc<ImportedSheet>>>,
    /// The imports that were in the text, even if a script removed some since.
    first_imports: RefCell<Vec<Rc<Rule>>>,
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
        referrer: Option<(Url, ReferrerPolicy)>,
        is_readable: bool,
        imported: Vec<Rc<ImportedSheet>>,
    ) -> Rc<Self> {
        let media = Self::usable_media(&media);
        Rc::new(Self {
            constructor: None,
            base,
            address,
            referrer,
            is_readable,
            first_media: media.clone(),
            media: media.into(),
            disabled: Cell::new(false),
            text: text.into(),
            rules: RefCell::default(),
            imported: imported.into(),
            first_imports: RefCell::default(),
            parsed: RefCell::default(),
            is_changed: Cell::new(false),
        })
    }

    pub(super) fn constructed(document: NodeId, base: Url, media: String, disabled: bool) -> Rc<Self> {
        Rc::new(Self {
            constructor: Some(document),
            base: Some(base),
            address: None,
            referrer: None,
            is_readable: true,
            media: Self::usable_media(&media).into(),
            first_media: String::new(),
            disabled: Cell::new(disabled),
            text: RefCell::new("".into()),
            rules: RefCell::default(),
            imported: RefCell::default(),
            first_imports: RefCell::default(),
            parsed: RefCell::default(),
            is_changed: Cell::new(true),
        })
    }

    /// Takes in what it imports, which was not there yet.
    pub fn arrive(&self, imported: Vec<Rc<ImportedSheet>>) {
        for import in &imported {
            if let Some(rule) = self.first_imports.borrow().get(import.index) {
                _ = rule.imported.set(import.clone());
            }
        }
        *self.imported.borrow_mut() = imported;
        self.parsed.take();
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
        let absolute = |address: &str| self.absolute(address);
        // Which imports are left is up to the rules.
        if !self.imported.borrow().is_empty() {
            drop(self.rules());
        }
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
        let Some(rules) = rules.as_ref() else { return Rc::new([parse(&self.text.borrow())]) };
        let is_moved = media != self.first_media.trim();
        let mut all = Vec::with_capacity(rules.len());
        for rule in rules {
            if let Some(imported) = rule.imported.get() {
                all.extend(imported.parsed(media, is_moved).iter().cloned());
                continue;
            }
            let mut parsed = rule.parsed.borrow_mut();
            let parse = || match rule.source.borrow().as_deref() {
                Some(source) => parse(source),
                None => parse(&rule.text()),
            };
            all.push(parsed.get_or_insert_with(parse).clone());
        }
        all.into()
    }

    fn absolute(&self, address: &str) -> Option<String> {
        Some(self.base.as_ref()?.join(address).ok()?.to_string())
    }

    fn media_rules(media: &str) -> Vec<String> {
        let media = media.trim();
        if media.is_empty() { Vec::new() } else { vec![format!("media {media}")] }
    }

    /// Parses a sheet that another one imports, whose at-rules are `around` it.
    /// Its rules stay together, as layers without a name are not the same.
    fn parse_inside(&self, around: &[String], parsed: &mut Vec<Rc<Stylesheet>>) {
        if self.disabled.get() {
            return;
        }
        let namespaces = self.namespaces();
        let parse = |css: String| {
            let css = around.iter().fold(css, |css, rule| format!("@{rule} {{\n{css}\n}}"));
            let css = format!("{namespaces}{css}");
            Rc::new(parse_stylesheet_at(&css, &|address: &str| self.absolute(address)))
        };
        let mut own = String::new();
        for rule in self.rules().iter() {
            if let Some(imported) = rule.imported.get() {
                if !own.is_empty() {
                    parsed.push(parse(std::mem::take(&mut own)));
                }
                imported.parse_inside(around, parsed);
                continue;
            }
            match rule.source.borrow().as_deref() {
                Some(source) => own.push_str(source),
                None => own.push_str(&rule.text()),
            }
            own.push('\n');
        }
        parsed.push(parse(own));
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
        let rules: Vec<Rc<Rule>> = rules.into_iter().map(Rule::new).collect();
        let imports = rules.iter().filter(|rule| rule.kind == RuleKind::Import);
        let imports: Vec<Rc<Rule>> = imports.cloned().collect();
        for imported in self.imported.borrow().iter() {
            if let Some(rule) = imports.get(imported.index) {
                _ = rule.imported.set(imported.clone());
            }
        }
        *self.first_imports.borrow_mut() = imports;
        rules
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
            rule.imported.get().inspect(|imported| imported.forget());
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
    pub fn touch(&self) {
        self.is_changed.set(true);
        self.parsed.take();
    }
}
