//! What pages want of cameras and microphones, and which setting fits best:
//! <https://w3c.github.io/mediacapture-main/#constrainable-interface>

use crate::webidl::Cx;
use spook_js::{JsResult, Value};
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq)]
pub enum Word {
    Number(f64),
    Flag(bool),
    Text(String),
}

impl Word {
    pub fn value(&self, cx: &mut Cx) -> Value {
        match self {
            Self::Number(number) => (*number).into(),
            Self::Flag(flag) => (*flag).into(),
            Self::Text(text) => cx.vm.new_string(text),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Whole,
    Number,
    Flag,
    Text,
    FlagOrText,
}

/// All that can be asked for, in the order in which dictionaries are read, and
/// whether cameras and microphones know it.
const KNOWN: [(&str, Kind, [bool; 2]); 20] = [
    ("aspectRatio", Kind::Number, [true, false]),
    ("autoGainControl", Kind::Flag, [false, true]),
    ("channelCount", Kind::Whole, [false, true]),
    ("cursor", Kind::Text, [true, false]),
    ("deviceId", Kind::Text, [true, true]),
    ("displaySurface", Kind::Text, [true, false]),
    ("echoCancellation", Kind::FlagOrText, [false, true]),
    ("facingMode", Kind::Text, [true, false]),
    ("frameRate", Kind::Number, [true, false]),
    ("groupId", Kind::Text, [true, true]),
    ("height", Kind::Whole, [true, false]),
    ("latency", Kind::Number, [false, true]),
    ("logicalSurface", Kind::Flag, [true, false]),
    ("noiseSuppression", Kind::Flag, [false, true]),
    ("resizeMode", Kind::Text, [true, false]),
    ("restrictOwnAudio", Kind::Flag, [false, true]),
    ("sampleRate", Kind::Whole, [false, true]),
    ("sampleSize", Kind::Whole, [false, true]),
    ("suppressLocalAudioPlayback", Kind::Flag, [false, true]),
    ("width", Kind::Whole, [true, false]),
];

pub fn names() -> impl Iterator<Item = &'static str> {
    KNOWN.iter().map(|(name, ..)| *name)
}

/// One or several words. Any of several is right.
#[derive(Clone, Debug, PartialEq)]
struct Words {
    all: Vec<Word>,
    is_list: bool,
}

impl Words {
    fn value(&self, cx: &mut Cx) -> Value {
        let words: Vec<Value> = self.all.iter().map(|word| word.value(cx)).collect();
        match words[..] {
            [word] if !self.is_list => word,
            _ => cx.vm.new_array(words).into(),
        }
    }

    /// How far the nearest of them is, from 0 to 1.
    fn distance(&self, to: &Word) -> f64 {
        let distance = |word: &Word| match (word, to) {
            (Word::Number(a), Word::Number(b)) if a == b => 0.0,
            (Word::Number(a), Word::Number(b)) => (a - b).abs() / a.abs().max(b.abs()),
            _ => f64::from(word != to),
        };
        self.all.iter().map(distance).min_by(f64::total_cmp).unwrap_or(0.0)
    }

    fn has(&self, word: &Word) -> bool {
        self.all.is_empty() || self.all.contains(word)
    }
}

/// What is wanted of one thing.
#[derive(Clone, Debug, Default, PartialEq)]
struct Wish {
    /// Given without saying how much it matters.
    bare: Option<Words>,
    max: Option<f64>,
    min: Option<f64>,
    exact: Option<Words>,
    ideal: Option<Words>,
}

impl Wish {
    fn is_needed(&self) -> bool {
        self.max.is_some() || self.min.is_some() || self.exact.is_some()
    }

    fn allows(&self, word: Option<&Word>) -> bool {
        let Some(word) = word else { return !self.is_needed() };
        let is_within = match word {
            Word::Number(number) => {
                self.min.is_none_or(|min| *number >= min) && self.max.is_none_or(|max| *number <= max)
            }
            _ => true,
        };
        is_within && self.exact.as_ref().is_none_or(|exact| exact.has(word))
    }
}

/// Things that are wanted together.
#[derive(Clone, Debug, Default, PartialEq)]
struct Set(Vec<(&'static str, Wish)>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Constraints {
    basic: Set,
    /// Further ones, each only if it is possible after those before.
    advanced: Option<Vec<Set>>,
}

/// How a device can be set, by name.
pub type Settings = Vec<(&'static str, Word)>;

pub fn get<'a>(settings: &'a Settings, name: &str) -> Option<&'a Word> {
    settings.iter().find(|(known, _)| *known == name).map(|(_, word)| word)
}

fn word(cx: &mut Cx, value: Value, kind: Kind) -> JsResult<Word> {
    Ok(match kind {
        Kind::Whole => {
            let number = cx.vm.to_number(value)?;
            Word::Number(if number.is_nan() { 0.0 } else { number.clamp(0.0, 4_294_967_295.0).round() })
        }
        Kind::Number => Word::Number(cx.finite(value)?),
        Kind::Flag => Word::Flag(cx.vm.to_boolean(value)),
        Kind::FlagOrText if matches!(value, Value::Bool(_)) => Word::Flag(cx.vm.to_boolean(value)),
        Kind::Text | Kind::FlagOrText => Word::Text(cx.text(value)?),
    })
}

fn words(cx: &mut Cx, value: Value, kind: Kind) -> JsResult<Words> {
    if kind == Kind::Text && matches!(value, Value::Object(_)) && !cx.vm.iterator_method(value)?.is_nullish()
    {
        let values = cx.vm.values_of(value)?;
        cx.hold(&values);
        let all = values.into_iter().map(|value| word(cx, value, kind)).collect::<JsResult<_>>()?;
        return Ok(Words { all, is_list: true });
    }
    Ok(Words { all: vec![word(cx, value, kind)?], is_list: false })
}

fn wish(cx: &mut Cx, value: Value, kind: Kind) -> JsResult<Wish> {
    let is_list = kind == Kind::Text
        && matches!(value, Value::Object(_))
        && !cx.vm.iterator_method(value)?.is_nullish();
    if is_list || !matches!(value, Value::Object(_) | Value::Null) {
        return Ok(Wish { bare: Some(words(cx, value, kind)?), ..Wish::default() });
    }
    let dict = cx.to_dict(value)?;
    let mut wish = Wish::default();
    if matches!(kind, Kind::Whole | Kind::Number) {
        for (name, slot) in [("max", &mut wish.max), ("min", &mut wish.min)] {
            if let Some(value) = cx.member(dict, name)?
                && let Word::Number(number) = word(cx, value, kind)?
            {
                *slot = Some(number);
            }
        }
    }
    for (name, slot) in [("exact", &mut wish.exact), ("ideal", &mut wish.ideal)] {
        *slot = cx.member(dict, name)?.map(|value| words(cx, value, kind)).transpose()?;
    }
    Ok(wish)
}

impl Set {
    fn read(cx: &mut Cx, value: Value) -> JsResult<Self> {
        let dict = cx.to_dict(value)?;
        let mut all = Vec::new();
        for (name, kind, _) in KNOWN {
            if let Some(value) = cx.member(dict, name)? {
                all.push((name, wish(cx, value, kind)?));
            }
        }
        Ok(Self(all))
    }

    fn write(&self, cx: &mut Cx) -> spook_js::ObjectId {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        for (name, wish) in &self.0 {
            if let Some(bare) = &wish.bare {
                let value = bare.value(cx);
                cx.put(object, name, value);
                continue;
            }
            let inner = cx.vm.new_object();
            cx.put(object, name, inner.into());
            for (name, number) in [("max", wish.max), ("min", wish.min)] {
                if let Some(number) = number {
                    cx.put(inner, name, number.into());
                }
            }
            for (name, words) in [("exact", &wish.exact), ("ideal", &wish.ideal)] {
                if let Some(words) = words {
                    let value = words.value(cx);
                    cx.put(inner, name, value);
                }
            }
        }
        object
    }

    /// Those that this kind of device knows. Others do not matter for it.
    fn known(&self, is_camera: bool) -> impl Iterator<Item = &(&'static str, Wish)> {
        let is_known = move |name: &str| {
            let known = KNOWN.iter().find(|(known, ..)| *known == name);
            known.is_some_and(|(_, _, by)| by[usize::from(!is_camera)])
        };
        self.0.iter().filter(move |(name, _)| is_known(name))
    }

    /// The same, but nothing in it is only a preference.
    fn strict(&self) -> Self {
        let strict = |wish: &Wish| Wish { exact: wish.bare.clone().or(wish.exact.clone()), ..wish.clone() };
        Self(self.0.iter().map(|(name, wish)| (*name, strict(wish))).collect())
    }
}

impl Constraints {
    /// Reads a `MediaTrackConstraints`.
    pub fn read(cx: &mut Cx, value: Value) -> JsResult<Self> {
        let basic = Set::read(cx, value)?;
        let dict = cx.to_dict(value)?;
        let advanced = match cx.member(dict, "advanced")? {
            Some(list) => {
                let values = cx.vm.values_of(list)?;
                cx.hold(&values);
                Some(values.into_iter().map(|value| Set::read(cx, value)).collect::<JsResult<_>>()?)
            }
            None => None,
        };
        Ok(Self { basic, advanced })
    }

    pub fn write(&self, cx: &mut Cx) -> Value {
        let object = self.basic.write(cx);
        if let Some(advanced) = &self.advanced {
            let sets: Vec<Value> = advanced.iter().map(|set| set.write(cx).into()).collect();
            let sets = cx.vm.new_array(sets);
            cx.put(object, "advanced", sets.into());
        }
        object.into()
    }

    /// The numbers that are named for something, which are worth a try if a
    /// device can be set to anything.
    pub fn numbers(&self, wanted: &str) -> Vec<f64> {
        let sets = std::iter::once(&self.basic).chain(self.advanced.iter().flatten());
        let wishes = sets.flat_map(|set| &set.0).filter(|(name, _)| *name == wanted);
        let numbers = wishes.flat_map(|(_, wish)| {
            let words =
                [&wish.bare, &wish.exact, &wish.ideal].into_iter().flatten().flat_map(|words| &words.all);
            let numbers =
                words.filter_map(|word| if let Word::Number(number) = word { Some(*number) } else { None });
            numbers.chain(wish.min).chain(wish.max).collect::<Vec<_>>()
        });
        numbers.collect()
    }

    /// Whether this could find out what the user has before they chose something.
    pub fn is_strict(&self) -> bool {
        let is_needed = |wish: &Wish| wish.min.is_some() || wish.exact.is_some();
        self.advanced.is_some() || self.basic.0.iter().any(|(_, wish)| is_needed(wish))
    }

    /// The length of the longest text for something.
    pub fn longest(&self, wanted: &str) -> usize {
        let sets = std::iter::once(&self.basic).chain(self.advanced.iter().flatten());
        let wishes = sets.flat_map(|set| &set.0).filter(|(name, _)| *name == wanted);
        let words = wishes.flat_map(|(_, wish)| [&wish.bare, &wish.exact, &wish.ideal]).flatten();
        let length = |word: &Word| if let Word::Text(text) = word { text.encode_utf16().count() } else { 0 };
        words.flat_map(|words| &words.all).map(length).max().unwrap_or(0)
    }

    /// The settings that fit best, or the name of what nothing fits:
    /// <https://w3c.github.io/mediacapture-main/#dfn-selectsettings>. Of those that
    /// fit alike, it is the first.
    pub fn select<T>(
        &self,
        is_camera: bool,
        mut all: Vec<T>,
        settings: impl Fn(&T) -> &Settings,
    ) -> Result<Option<T>, &'static str> {
        let fits = |one: &T, name: &str, wish: &Wish| wish.allows(get(settings(one), name));
        for (name, wish) in self.basic.known(is_camera) {
            let had_any = !all.is_empty();
            all.retain(|one| fits(one, name, wish));
            if had_any && all.is_empty() {
                return Err(*name);
            }
        }
        for set in self.advanced.iter().flatten().map(Set::strict) {
            let fits_all = |one: &T| set.known(is_camera).all(|(name, wish)| fits(one, name, wish));
            if all.iter().any(fits_all) {
                all.retain(fits_all);
            }
        }
        let distance = |one: &T| -> f64 {
            let wishes = self.basic.known(is_camera);
            let far = wishes.filter_map(|(name, wish)| {
                let ideal = wish.ideal.as_ref().or(wish.bare.as_ref())?;
                Some(get(settings(one), name).map_or(1.0, |word| ideal.distance(word)))
            });
            far.sum()
        };
        let mut best: Option<(f64, T)> = None;
        for one in all {
            let distance = distance(&one);
            if best.as_ref().is_none_or(|(least, _)| distance.total_cmp(least) == Ordering::Less) {
                best = Some((distance, one));
            }
        }
        Ok(best.map(|(_, one)| one))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(value: f64) -> Words {
        Words { all: vec![Word::Number(value)], is_list: false }
    }

    fn cameras() -> Vec<Settings> {
        let sizes = [(1280.0, 720.0), (640.0, 480.0), (1920.0, 1080.0)];
        let settings =
            |(width, height)| vec![("width", Word::Number(width)), ("height", Word::Number(height))];
        sizes.map(settings).to_vec()
    }

    fn chosen(
        basic: Vec<(&'static str, Wish)>,
        advanced: Vec<Vec<(&'static str, Wish)>>,
    ) -> Result<f64, &'static str> {
        let advanced = Some(advanced.into_iter().map(Set).collect());
        let best = Constraints { basic: Set(basic), advanced }.select(true, cameras(), |it| it)?;
        match get(&best.unwrap(), "width") {
            Some(Word::Number(width)) => Ok(*width),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_nearest_wins() {
        let ideal = |value| Wish { ideal: Some(number(value)), ..Wish::default() };
        assert_eq!(chosen(vec![], vec![]), Ok(1280.0));
        assert_eq!(chosen(vec![("width", ideal(700.0))], vec![]), Ok(640.0));
        assert_eq!(
            chosen(vec![("width", Wish { bare: Some(number(5000.0)), ..Wish::default() })], vec![]),
            Ok(1920.0)
        );
        let large = Wish { min: Some(1000.0), ..ideal(700.0) };
        assert_eq!(chosen(vec![("width", large)], vec![]), Ok(1280.0));
    }

    #[test]
    fn what_is_needed_has_to_be_there() {
        let exact = |value| Wish { exact: Some(number(value)), ..Wish::default() };
        assert_eq!(chosen(vec![("height", exact(720.0)), ("width", exact(640.0))], vec![]), Err("width"));
        assert_eq!(chosen(vec![("frameRate", exact(30.0))], vec![]), Err("frameRate"));
        // Cameras have no channels, so that does not matter.
        assert_eq!(chosen(vec![("channelCount", exact(9.0))], vec![]), Ok(1280.0));
    }

    #[test]
    fn further_wishes_count_if_they_are_possible() {
        let bare = |value| Wish { bare: Some(number(value)), ..Wish::default() };
        let sets =
            vec![vec![("width", bare(7.0))], vec![("width", bare(1920.0))], vec![("width", bare(640.0))]];
        assert_eq!(chosen(vec![], sets), Ok(1920.0));
    }
}
