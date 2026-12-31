//! Custom properties: <https://drafts.csswg.org/css-variables/>

use super::ComputedStyle;
use super::calls::{Path, address};
pub use super::custom_map::{CustomProperties, Tokens};
use super::custom_map::{Values, note};
use super::effects::{Move, Overlay, Side};
use super::engine::Key;
use super::functions::{Facts, Properties, has_counts, has_references, is_own, substitute, with_counts};
use super::presentation::with_units;
use super::rollback;
use crate::hash::FastMap;
use crate::syntax::container::Numeric;
use crate::syntax::function::Function;
use crate::syntax::{Cursor, Token};
use crate::values::mix::How;
use crate::values::motion::Composite;
use crate::values::registered::{Registration, Syntax};
use crate::values::svg::{SvgColor, SvgProperty, SvgValue};
use crate::values::typed::{Measure, Needs, absolute_length, is_independent};
use crate::values::{
    Declaration, Length, LengthPercentage, Longhand, Unparsed, Value, parse_property, scheme,
    viewport_length, wide_keyword,
};
use spook_dom::NodeId;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::hash::BuildHasher;
use std::rc::Rc;

/// What the values of registered properties are relative to.
pub struct Ground<'a> {
    /// In ascending order of precedence.
    pub declarations: &'a [&'a Declaration],
    /// The same with those that others went back from, and where they are from.
    pub given: &'a [&'a Declaration],
    pub keys: &'a [(Key, &'a Declaration)],
    pub parent: &'a ComputedStyle,
    pub is_root: bool,
    /// The style that some of the declarations make.
    pub style: &'a dyn Fn(&[&Declaration]) -> ComputedStyle,
    /// A length in an element with this style, before any zoom.
    pub length: &'a dyn Fn(&ComputedStyle, &Length) -> LengthPercentage,
}

/// The custom properties of an element.
pub struct Own {
    pub custom: CustomProperties,
    /// Whether one of them is a copy of what the parent does not pass on.
    pub copies_parent: bool,
    /// Properties that depend on themselves by way of units of registered ones.
    pub invalid: Vec<Longhand>,
}

/// Works out the custom properties of an element.
pub fn compute(ground: &Ground, facts: Facts, overlay: Option<&Overlay>) -> Own {
    let parent = &ground.parent.custom;
    let around = parent.inherited();
    let moves = overlay.map_or(&[][..], Overlay::moves);
    let mut specified: FastMap<Rc<str>, &Value> = FastMap::default();
    for declaration in ground.declarations {
        if let Value::Custom(name, value) = &declaration.value {
            specified.insert(name.clone(), value);
        }
    }
    if specified.is_empty() && moves.is_empty() {
        return Own { custom: around, copies_parent: false, invalid: Vec::new() };
    }
    // Properties keep what counts siblings for where they are used.
    let place = facts.place;
    let facts = Facts { place: None, ..facts };
    let mut resolver = Resolver {
        ground,
        specified: &specified,
        moves,
        around: &around,
        facts,
        place,
        done: FastMap::default(),
        path: Path::default(),
        from: std::ptr::null(),
        in_font: false,
        stages: [None, None, None],
        copies_parent: false,
        invalid: Vec::new(),
    };
    let names = specified.keys().chain(moves.iter().map(|moved| &moved.name));
    let mut all: Values = names.map(|name| (name.clone(), resolver.property(name))).collect();
    for (name, done) in &resolver.done {
        if done.has_attributes || around.is_from_attribute(name) {
            all.insert(note(name).into(), done.has_attributes.then(|| Rc::new([]) as Tokens));
        }
    }
    let Resolver { copies_parent, invalid, .. } = resolver;
    Own { custom: around.with(all), copies_parent, invalid }
}

struct Resolver<'a> {
    ground: &'a Ground<'a>,
    specified: &'a FastMap<Rc<str>, &'a Value>,
    /// What animations and transitions do to them.
    moves: &'a [Move],
    /// What is there without any declarations.
    around: &'a CustomProperties,
    facts: Facts<'a>,
    place: Option<&'a dyn Fn() -> [usize; 2]>,
    done: FastMap<Rc<str>, Done>,
    /// The properties being worked out.
    path: Path,
    /// The value that is, which tells the tree that it is from.
    from: *const Value,
    /// Whether that is for the font itself, whose units are those of the parent.
    in_font: bool,
    /// The style with only what the font takes, and the same with the height
    /// of lines or with the colors of the text and of controls.
    stages: [Option<Rc<ComputedStyle>>; 3],
    copies_parent: bool,
    invalid: Vec<Longhand>,
}

#[derive(Clone)]
struct Done {
    tokens: Option<Tokens>,
    /// Whether any of it is from an attribute.
    has_attributes: bool,
}

/// What stands for the stages among the names of properties. No page can use
/// these.
const STAGES: [&str; 3] = ["(font", "(line", "(accent"];
const FONT: usize = 0;
const LINE: usize = 1;
const ACCENT: usize = 2;

/// Whether units or colors depend on a property.
pub fn is_in_stage(property: Longhand) -> bool {
    use Longhand as L;
    matches!(
        property,
        L::ColorScheme
            | L::Zoom
            | L::Direction
            | L::WritingMode
            | L::TextOrientation
            | L::MathStyle
            | L::MathDepth
            | L::FontSize
            | L::FontFamily
            | L::FontWeight
            | L::FontStyle
            | L::FontStretch
    )
}

impl<'a> Resolver<'a> {
    fn registered(&self, name: &str) -> Option<&'a Registration> {
        self.ground.parent.custom.registered(name).filter(|registered| registered.is_typed())
    }

    fn property(&mut self, name: &str) -> Option<Tokens> {
        if let Some(done) = self.done.get(name).cloned() {
            self.path.join(name);
            return done.tokens;
        }
        let moves = self.moves;
        let moved = moves.iter().find(|moved| *moved.name == *name);
        let known = self.specified.get_key_value(name);
        let Some(name) = known.map(|(name, _)| name).or(moved.map(|moved| &moved.name)) else {
            return self.around.get(name).cloned();
        };
        if self.path.is_open(name) {
            self.path.close(name);
            return None;
        }
        let typed = self.registered(name);
        let value = known.map(|(_, value)| *value);
        if let Some(Value::Tokens(tokens)) = value
            && typed.is_none()
            && moved.is_none()
            && !has_references(tokens)
        {
            let done = Done { tokens: Some(tokens.clone()), has_attributes: false };
            self.done.insert(name.clone(), done);
            return Some(tokens.clone());
        }
        let unset = || typed.and_then(|_| self.around.get(name).cloned());
        let mut is_wrong = self.path.is_deep();
        let mut done = Done { tokens: None, has_attributes: false };
        if !is_wrong {
            self.path.enter(name.clone());
            let outer = (self.from, std::mem::take(&mut self.in_font));
            done.tokens = match value {
                Some(value) => self.value(name, typed, value, &mut done.has_attributes),
                None => {
                    done.has_attributes = self.around.is_from_attribute(name);
                    self.around.get(name).cloned()
                }
            };
            for moved in moves.iter().filter(|moved| moved.name == *name) {
                done.tokens = self.moved(moved, typed, done.tokens, &mut done.has_attributes);
            }
            (self.from, self.in_font) = outer;
            is_wrong = self.path.leave();
        }
        if is_wrong {
            (done.tokens, done.has_attributes) = (unset(), false);
        }
        let tokens = done.tokens.clone();
        self.done.insert(name.clone(), done);
        tokens
    }

    /// What a declaration for a property comes to.
    fn value(
        &mut self,
        name: &str,
        typed: Option<&Registration>,
        value: &Value,
        has_attributes: &mut bool,
    ) -> Option<Tokens> {
        let unset = || typed.and_then(|_| self.around.get(name).cloned());
        let mut value = value;
        let mut words = Vec::new();
        let tokens = loop {
            let Value::Tokens(tokens) = value else { return self.word(name, value) };
            if !has_references(tokens) {
                break tokens.clone();
            }
            self.from = value;
            let Some((replaced, has)) = substitute(name, tokens, self) else { return unset() };
            *has_attributes |= has;
            let Some(word) = wide_keyword(Cursor::new(&replaced)) else { break replaced.into() };
            words.push((word, std::ptr::from_ref(value)));
            match rollback::weaker(self.ground.given, self.ground.keys, name, &words) {
                Some(weaker) => value = weaker,
                None => return words.last().and_then(|(word, _)| self.word(name, word)),
            }
        };
        match typed {
            Some(typed) => self.computed(typed, &tokens).or_else(unset),
            None => Some(tokens),
        }
    }

    /// What the words for all properties mean.
    fn word(&mut self, name: &str, value: &Value) -> Option<Tokens> {
        let custom = &self.ground.parent.custom;
        match value {
            Value::Inherit => {
                self.copies_parent |= custom.registered(name).is_some_and(|registered| !registered.inherits);
                custom.get(name).cloned()
            }
            Value::Unset | Value::Revert | Value::RevertLayer | Value::RevertRule => {
                self.around.get(name).cloned()
            }
            _ => custom.registry()?.initial(name).cloned(),
        }
    }

    /// The computed value of a registered property, or `None` if it does not
    /// have the right form.
    fn computed(&mut self, typed: &Registration, tokens: &Tokens) -> Option<Tokens> {
        let computed = self.typed(&typed.syntax, tokens)?;
        // Children often have the same, and can share it.
        Some(if computed == *tokens { tokens.clone() } else { computed })
    }

    /// Resolve tree-dependent numbers here, leaving inherited token streams
    /// intact until a typed property or a numeric comparison consumes them.
    fn measured<T>(
        &mut self,
        value: &[Token],
        compute: impl FnOnce(&[Token], &Measure) -> Option<T>,
    ) -> Option<T> {
        let counted = self.place.filter(|_| has_counts(value)).map(|place| with_counts(value, place()));
        let value = counted.as_deref().unwrap_or(value);
        let (needs, ground) = (Needs::of(value), self.ground);
        let style = if needs.accent {
            Some(self.stage(ACCENT)?)
        } else if self.in_font {
            None
        } else if needs.line || needs.root_line && ground.is_root {
            Some(self.stage(LINE)?)
        } else if needs.font || needs.root_font && ground.is_root {
            Some(self.stage(FONT)?)
        } else {
            None
        };
        let style = style.as_deref().unwrap_or(ground.parent);
        let measure = Measure { length: &|length| (ground.length)(style, length), sides: style.sides() };
        compute(value, &measure)
    }

    /// The style that units are relative to. `None` if it depends on what asks.
    fn stage(&mut self, at: usize) -> Option<Rc<ComputedStyle>> {
        let name = STAGES[at];
        if self.done.contains_key(name) {
            self.path.join(name);
            return self.stages[at].clone();
        }
        if self.path.is_open(name) {
            self.path.close(name);
            return None;
        }
        if self.path.is_deep() {
            return None;
        }
        self.path.enter(name.into());
        self.path.stages += 1;
        let outer = (self.from, self.in_font);
        // What counts siblings is only kept for later in custom properties.
        let facts = self.facts;
        let ground = self.ground;
        let is_wanted = |d: &&&Declaration| match d.property {
            Longhand::LineHeight => at == LINE,
            Longhand::Color | Longhand::Svg(SvgProperty::AccentColor) => at == ACCENT,
            property => is_in_stage(property),
        };
        let mut own: Vec<Declaration> = Vec::new();
        for declaration in ground.declarations.iter().filter(is_wanted) {
            let Value::Unparsed(unparsed) = &declaration.value else {
                own.push((*declaration).clone());
                continue;
            };
            self.facts.place = self.place;
            (self.from, self.in_font) = (address(&declaration.value), is_in_stage(declaration.property));
            let before = self.path.take_mark();
            let result = substitute(&unparsed.property, &unparsed.tokens, self);
            self.facts = facts;
            let mark = self.path.take_mark();
            let is_cyclic = mark.is_some();
            if is_cyclic {
                self.invalid.push(declaration.property);
            }
            self.path.mark(mark);
            self.path.mark(before);
            let mut longhands = Vec::new();
            if let Some((tokens, _)) = result.filter(|_| !is_cyclic) {
                parse_property(&unparsed.property, Cursor::new(&tokens), false, &mut longhands);
            }
            let value = longhands.into_iter().rev().find(|d| d.property == declaration.property);
            let value = value.map_or(Value::Unset, |found| found.value);
            own.push(Declaration { value, ..**declaration });
        }
        (self.from, self.in_font) = outer;
        self.path.stages -= 1;
        self.path.leave();
        let style = Rc::new((ground.style)(&own.iter().collect::<Vec<_>>()));
        self.stages[at] = Some(style.clone());
        self.done.insert(name.into(), Done { tokens: None, has_attributes: false });
        Some(style)
    }

    /// What an animation makes of the value `under` it.
    fn moved(
        &mut self,
        moved: &Move,
        typed: Option<&Registration>,
        under: Option<Tokens>,
        has_attributes: &mut bool,
    ) -> Option<Tokens> {
        let mut of = |side: &Side| match side {
            Side::Under => under.clone(),
            Side::Known(style) => {
                *has_attributes |= style.custom.is_from_attribute(&moved.name);
                style.custom.get(&moved.name).cloned()
            }
            // An animation is in no layer, so that these go back to what is there without it.
            Side::Declared(value, _) if matches!(**value, Value::RevertLayer | Value::RevertRule) => {
                under.clone()
            }
            Side::Declared(value, _) => self.value(&moved.name, typed, value, has_attributes),
        };
        let how = How::Between(moved.at);
        let [mut from, mut to] = [of(&moved.ends[0]), of(&moved.ends[1])];
        let Some(typed) = typed else { return how.either(from, to) };
        let last = moved.before.as_ref().and_then(|(side, count)| Some((of(side)?, *count)));
        // Known gap: the color of the text itself may be on its way, too.
        let currents = [self.ground.parent.color; 2];
        let mix = |a: &Tokens, b: &Tokens, how: How| -> Option<Tokens> {
            typed.syntax.mix(a, b, currents, how).map(Into::into)
        };
        for (value, side) in [&mut from, &mut to].into_iter().zip(&moved.ends) {
            let Side::Declared(_, composite) = side else { continue };
            // Beyond some number nothing sensible is left.
            for (last, _) in last.iter().flat_map(|last| std::iter::repeat_n(last, last.1.min(1000) as usize))
            {
                let Some(sum) = value.as_ref().and_then(|own| mix(last, own, How::Accumulate)) else { break };
                *value = Some(sum);
            }
            let how = match composite {
                Composite::Replace => continue,
                Composite::Add => How::Add,
                Composite::Accumulate => How::Accumulate,
            };
            if let (Some(under), Some(own)) = (&under, &*value)
                && let Some(sum) = mix(under, own, how)
            {
                *value = Some(sum);
            }
        }
        if from == to {
            return from;
        }
        let mixed = from.as_ref().zip(to.as_ref()).and_then(|(from, to)| mix(from, to, how));
        mixed.or_else(|| how.either(from, to))
    }
}

impl Properties for Resolver<'_> {
    fn get(&mut self, name: &str) -> Option<Tokens> {
        self.property(name)
    }

    fn is_from_attribute(&self, name: &str) -> bool {
        let done = self.done.get(name).map(|done| done.has_attributes);
        done.unwrap_or_else(|| self.around.is_from_attribute(name))
    }

    fn inherited(&mut self, name: &str) -> Option<Tokens> {
        if let Some(asks_parent) = self.facts.asks_parent {
            asks_parent.set(true);
        }
        self.ground.parent.custom.get(name).cloned()
    }

    fn inherits_attribute(&self, name: &str) -> bool {
        self.ground.parent.custom.is_from_attribute(name)
    }

    fn place(&self) -> Option<[usize; 2]> {
        self.place.map(|place| place())
    }

    fn facts(&self) -> Facts<'_> {
        self.facts
    }

    fn initial(&mut self, name: &str) -> Option<Tokens> {
        self.ground.parent.custom.registry()?.initial(name).cloned()
    }

    fn compared(&mut self, name: &str, value: &[Token]) -> Option<Tokens> {
        match self.registered(name) {
            Some(typed) => self.computed(typed, &value.into()),
            None => Some(value.into()),
        }
    }

    fn typed(&mut self, syntax: &Syntax, value: &[Token]) -> Option<Tokens> {
        self.measured(value, |value, measure| syntax.compute(value, measure)).map(Into::into)
    }

    fn numeric(&mut self, value: &[Token]) -> Option<Numeric> {
        self.measured(value, |value, measure| {
            Numeric::read(value, |length| (measure.length)(length).resolve(0.0))
        })
    }

    fn function(&self, name: &str) -> Option<(Rc<Function>, NodeId)> {
        let calls = self.facts.calls?;
        calls.find(name, calls.tree(self.from))
    }

    fn path(&mut self) -> &mut Path {
        &mut self.path
    }
}

/// The computed value of something in a property, or `None` if it does not have
/// this form.
pub type Compute<'a> = &'a dyn Fn(Longhand, scheme::Sides, &Syntax, &[Token]) -> Option<Vec<Token>>;

/// An element whose custom properties are known.
pub struct Known<'a> {
    pub custom: &'a CustomProperties,
    pub parent: Option<&'a CustomProperties>,
    pub facts: Facts<'a>,
    pub compute: Option<Compute<'a>>,
}

/// The same while one of its other properties is worked out.
pub struct Working<'a> {
    known: Known<'a>,
    /// What has the value.
    property: Longhand,
    sides: scheme::Sides,
    /// The value, which tells the tree that it is from.
    from: *const Value,
    path: Path,
}

impl<'a> Known<'a> {
    /// For something that is not a property.
    pub fn working(self) -> Working<'a> {
        let (property, sides, path) = (Longhand::All, scheme::Sides::default(), Path::default());
        Working { known: self, property, sides, from: std::ptr::null(), path }
    }
}

impl Working<'_> {
    /// The same value with numbers for what counts siblings.
    fn counted<'v>(&self, value: &'v [Token]) -> Cow<'v, [Token]> {
        match self.known.facts.place.filter(|_| has_counts(value)) {
            Some(place) => Cow::Owned(with_counts(value, place())),
            None => Cow::Borrowed(value),
        }
    }
}

impl Properties for Working<'_> {
    fn get(&mut self, name: &str) -> Option<Tokens> {
        self.known.custom.get(name).cloned()
    }

    fn is_from_attribute(&self, name: &str) -> bool {
        self.known.custom.is_from_attribute(name)
    }

    fn inherited(&mut self, name: &str) -> Option<Tokens> {
        if let Some(asks_parent) = self.known.facts.asks_parent {
            asks_parent.set(true);
        }
        self.known.parent?.get(name).cloned()
    }

    fn inherits_attribute(&self, name: &str) -> bool {
        self.known.parent.is_some_and(|parent| parent.is_from_attribute(name))
    }

    fn place(&self) -> Option<[usize; 2]> {
        self.known.facts.place.map(|place| place())
    }

    fn facts(&self) -> Facts<'_> {
        self.known.facts
    }

    fn initial(&mut self, name: &str) -> Option<Tokens> {
        self.known.custom.registry()?.initial(name).cloned()
    }

    fn compared(&mut self, name: &str, value: &[Token]) -> Option<Tokens> {
        match self.known.custom.registered(name).filter(|registered| registered.is_typed()) {
            // Known gap: units of the font are not known here.
            Some(typed) => {
                let measure = Measure { length: &absolute_length, sides: Default::default() };
                typed.syntax.compute(&self.counted(value), &measure).map(Into::into)
            }
            None => Some(value.into()),
        }
    }

    fn typed(&mut self, syntax: &Syntax, value: &[Token]) -> Option<Tokens> {
        let value = self.counted(value);
        let found = match self.known.compute {
            Some(compute) => compute(self.property, self.sides, syntax, &value),
            None => syntax.compute(&value, &Measure { length: &absolute_length, sides: self.sides }),
        };
        found.map(Into::into)
    }

    fn numeric(&mut self, value: &[Token]) -> Option<Numeric> {
        let value = self.counted(value);
        // The font is not known yet at this stage of the cascade.
        if !is_independent(&value) {
            return None;
        }
        let size = self.known.facts.viewport.map_or([0.0; 2], |v| [v.width, v.height]);
        Numeric::read(&value, |length| viewport_length(length, size).resolve(0.0))
    }

    fn function(&self, name: &str) -> Option<(Rc<Function>, NodeId)> {
        let calls = self.known.facts.calls?;
        calls.find(name, calls.tree(self.from))
    }

    fn path(&mut self) -> &mut Path {
        &mut self.path
    }
}

type Parsed = (Rc<Unparsed>, CustomProperties, Rc<[Declaration]>);

/// Parses declarations again once their `var()`s and the scheme are known. Elements that
/// share custom properties and rules share the result.
pub struct Substitutions {
    parsed: RefCell<FastMap<(*const Unparsed, *const (), scheme::Sides), Parsed>>,
    /// Another number each time, for random choices.
    pub seed: u64,
}

impl Default for Substitutions {
    fn default() -> Self {
        let seed = std::collections::hash_map::RandomState::new().hash_one(0);
        Self { parsed: RefCell::default(), seed }
    }
}

/// More results than this are not worth their memory.
const MAX_PARSED: usize = 50_000;

impl Substitutions {
    /// Lets go of old results if there are many.
    pub fn trim(&mut self) {
        if self.parsed.get_mut().len() > MAX_PARSED {
            self.parsed.get_mut().clear();
        }
    }

    pub fn resolve<'a>(
        &self,
        declaration: &'a Declaration,
        known: &Known,
        sides: scheme::Sides,
    ) -> Cow<'a, Declaration> {
        let Value::Unparsed(unparsed) = &declaration.value else { return Cow::Borrowed(declaration) };
        let custom = known.custom;
        // Keeping both alive in the map keeps their addresses from being reused.
        let key = (Rc::as_ptr(unparsed), custom.address(), sides);
        let find = |longhands: &[Declaration]| {
            let value = longhands.iter().rev().find(|d| d.property == declaration.property);
            // Invalid at computed-value time is the same as `unset`.
            let logical = declaration.logical || value.is_some_and(|d| d.logical);
            let value = value.map_or(Value::Unset, |d| d.value.clone());
            Cow::Owned(Declaration { value, logical, ..*declaration })
        };
        if let Some((.., longhands)) = self.parsed.borrow().get(&key) {
            return find(longhands);
        }
        let is_shared = Cell::new(!is_own(&unparsed.tokens));
        let place = || {
            is_shared.set(false);
            known.facts.place.map_or([1; 2], |place| place())
        };
        let mut longhands = Vec::new();
        let facts = Facts { place: Some(&place), ..known.facts };
        let mut working = Working {
            known: Known { facts, ..*known },
            property: declaration.property,
            sides,
            from: address(&declaration.value),
            path: Path::default(),
        };
        let result = substitute(&unparsed.property, &unparsed.tokens, &mut working);
        if let Some((tokens, _)) = result {
            let system = matches!(
                unparsed.property.as_str(),
                "color" | "background" | "background-color" | "fill" | "stroke"
            ) && scheme::uses_system_color(&tokens, sides.dark);
            let tokens = match scheme::has_two_sides(&unparsed.property, &tokens) {
                true => scheme::one_side(&tokens, sides),
                false => tokens,
            };
            let tokens = if unparsed.is_plain { with_units(tokens) } else { tokens };
            parse_property(&unparsed.property, Cursor::new(&tokens), false, &mut longhands);
            if system {
                for declaration in &mut longhands {
                    if matches!(declaration.property, Longhand::Color | Longhand::BackgroundColor)
                        && let Value::Color(color) = declaration.value
                    {
                        declaration.value = Value::SystemColor(color);
                    }
                    if let Value::Svg(SvgValue::Color(paint) | SvgValue::Server(_, Some(paint))) =
                        &mut declaration.value
                        && let SvgColor::Color(color) = *paint
                    {
                        *paint = SvgColor::System(color);
                    }
                }
            }
        }
        let found = find(&longhands);
        if is_shared.get() {
            self.parsed.borrow_mut().insert(key, (unparsed.clone(), custom.clone(), longhands.into()));
        }
        found
    }
}
