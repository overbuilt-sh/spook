//! Keyframes that scripts give:
//! <https://drafts.csswg.org/web-animations/#processing-a-keyframes-argument>

use super::timeline::{read_edge, text_of, write_edge};
use super::timing::{choice, easing, easing_text};
use crate::cssom::declaration::property_for;
use crate::embedder::Embedder;
use crate::webidl::Cx;
use spook_animation::{Animation, Content, Handle};
use spook_css::easing::Easing;
use spook_css::motion::{COMPOSITES, Composite};
use spook_css::timeline::{RangePoint, keyframe_point_of};
use spook_css::{ComputedStyle, Declaration, Keyframe, declarations_for, lone_style, longhands, value_text};
use spook_js::{Flags, JsResult, ObjectId, Value};
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Given {
    /// As the script said it, if it did.
    offset: Option<f64>,
    /// The place in a part of a timeline that it said instead.
    range: Option<RangePoint>,
    computed: f64,
    easing: Option<Easing>,
    composite: Option<Composite>,
    /// Names as scripts write them, and values.
    values: Vec<(String, String)>,
}

/// Whether a property cannot be animated.
fn is_fixed(name: &str) -> bool {
    const FIXED: [&str; 8] = [
        "contain",
        "direction",
        "text-combine-upright",
        "text-orientation",
        "unicode-bidi",
        "will-change",
        "writing-mode",
        "container-type",
    ];
    let starts = ["animation", "transition", "scroll-timeline", "view-timeline", "timeline-scope"];
    starts.iter().any(|start| name.starts_with(start)) || FIXED.contains(&name)
}

/// The property for the name of an attribute, if it can be animated.
fn property(key: &str) -> Option<String> {
    let name = match key {
        "cssOffset" => "offset".to_owned(),
        // These are something else here.
        "offset" | "float" | "easing" | "composite" => return None,
        _ if key.starts_with("--") => key.to_owned(),
        _ if key.contains('-') => return None,
        _ => property_for(key)?,
    };
    (!is_fixed(&name)).then_some(name)
}

/// The attributes of an object that are about properties, in order.
fn properties(cx: &mut Cx, object: ObjectId) -> JsResult<Vec<(String, String, Value)>> {
    let mut found = Vec::new();
    for key in cx.vm.own_keys(object)? {
        if cx.vm.is_symbol(key) {
            continue;
        }
        let name = cx.vm.key_name(key).to_string();
        let Some(property) = property(&name) else { continue };
        if cx.vm.plain_property(object, key).is_none_or(|(_, flags)| flags.0 & Flags::ENUMERABLE.0 != 0) {
            found.push((name, property, key));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut values = Vec::with_capacity(found.len());
    for (name, property, key) in found {
        let value = cx.vm.get(object, key)?;
        cx.hold(&[value]);
        values.push((name, property, value));
    }
    Ok(values)
}

fn composite(cx: &mut Cx, value: Value) -> JsResult<Option<Composite>> {
    let name = cx.text(value)?;
    if name == "auto" { Ok(None) } else { choice(cx, &COMPOSITES, &name).map(Some) }
}

/// Where a keyframe is, as a share of all or in a part of a timeline.
fn offset(cx: &mut Cx, value: Value) -> JsResult<(Option<f64>, Option<RangePoint>)> {
    if value.is_nullish() {
        return Ok((None, None));
    }
    let is_value = cx.is(value, "CSSStyleValue");
    if value.as_object().is_some() && !is_value {
        let point = read_edge(cx, value, 0.0)?.filter(RangePoint::is_for_keyframes);
        return match point {
            Some(point) => Ok((None, Some(point))),
            None => cx.type_error("The offset is not a percentage of a part of a timeline"),
        };
    }
    if is_value || matches!(value, Value::String(_)) {
        let text = text_of(cx, value)?;
        if let Some(share) = spook_css::share(&text) {
            return Ok((Some(share), None));
        }
        if let Some(point) = keyframe_point_of(&text) {
            return Ok((None, Some(point)));
        }
    }
    Ok((Some(cx.finite(value)?), None))
}

/// The items of a list, or a single one.
fn items(cx: &mut Cx, value: Option<Value>) -> JsResult<Vec<Value>> {
    let Some(value) = value else { return Ok(Vec::new()) };
    if value.as_object().is_some() && !cx.vm.iterator_method(value)?.is_nullish() {
        let values = cx.vm.values_of(value)?;
        cx.hold(&values);
        return Ok(values);
    }
    Ok(vec![value])
}

pub fn read(cx: &mut Cx, value: Value) -> JsResult<Vec<Given>> {
    if value.is_nullish() {
        return Ok(Vec::new());
    }
    let Some(object) = value.as_object() else { return cx.type_error("The keyframes are not an object") };
    let mut frames = if cx.vm.iterator_method(value)?.is_nullish() {
        by_property(cx, object)?
    } else {
        one_by_one(cx, value)?
    };
    let offsets: Vec<f64> = frames.iter().filter_map(|frame| frame.offset).collect();
    if !offsets.is_sorted() || offsets.iter().any(|offset| !(0.0..=1.0).contains(offset)) {
        return cx.type_error("The offsets of the keyframes are not in order from 0 to 1");
    }
    place(&mut frames);
    Ok(frames)
}

fn one_by_one(cx: &mut Cx, value: Value) -> JsResult<Vec<Given>> {
    let mut frames = Vec::new();
    let mut curves = Vec::new();
    let items = cx.vm.values_of(value)?;
    cx.hold(&items);
    for item in items {
        let mut frame = Given::default();
        let mut curve = None;
        match item.as_object() {
            Some(item) => {
                if let Some(value) = cx.member(Some(item), "composite")? {
                    frame.composite = composite(cx, value)?;
                }
                curve = cx.member_string(Some(item), "easing")?;
                if let Some(value) = cx.member(Some(item), "offset")? {
                    (frame.offset, frame.range) = offset(cx, value)?;
                }
                for (name, property, value) in properties(cx, item)? {
                    let value = cx.text(value)?;
                    if let Some(value) = value_text(&property, &value) {
                        frame.values.push((name, value));
                    }
                }
            }
            None if item.is_nullish() => {}
            None => return cx.type_error("The keyframe is not an object"),
        }
        frames.push(frame);
        curves.push(curve);
    }
    for (frame, curve) in frames.iter_mut().zip(curves) {
        frame.easing = curve.map(|curve| easing(cx, &curve)).transpose()?;
    }
    Ok(frames)
}

/// Keyframes from an object with a list of values for each property.
fn by_property(cx: &mut Cx, object: ObjectId) -> JsResult<Vec<Given>> {
    let whole = Some(object);
    let given = cx.member(whole, "composite")?;
    let mut composites = Vec::new();
    for value in items(cx, given)? {
        composites.push(composite(cx, value)?);
    }
    let given = cx.member(whole, "easing")?;
    let mut curves = Vec::new();
    for value in items(cx, given)? {
        curves.push(cx.text(value)?);
    }
    let given = cx.member(whole, "offset")?;
    let mut offsets = Vec::new();
    for value in items(cx, given)? {
        offsets.push(offset(cx, value)?);
    }
    let mut frames: Vec<Given> = Vec::new();
    for (name, property, value) in properties(cx, object)? {
        let values = items(cx, Some(value))?;
        let last = values.len().saturating_sub(1);
        for (index, value) in values.into_iter().enumerate() {
            let value = cx.text(value)?;
            let computed = if last == 0 { 1.0 } else { index as f64 / last as f64 };
            let place = frames.binary_search_by(|frame| frame.computed.total_cmp(&computed));
            let place = place.unwrap_or_else(|place| {
                frames.insert(place, Given { computed, ..Given::default() });
                place
            });
            if let Some(value) = value_text(&property, &value) {
                frames[place].values.push((name.clone(), value));
            }
        }
    }
    for (frame, offset) in frames.iter_mut().zip(offsets) {
        (frame.offset, frame.range) = offset;
    }
    // All have to be valid, also those that no keyframe is left for.
    let mut easings = Vec::new();
    for curve in curves {
        easings.push(easing(cx, &curve)?);
    }
    for (index, frame) in frames.iter_mut().enumerate() {
        frame.easing = easings.get(index % easings.len().max(1)).cloned();
        frame.composite = composites.get(index % composites.len().max(1)).copied().flatten();
    }
    Ok(frames)
}

/// <https://drafts.csswg.org/web-animations/#compute-missing-keyframe-offsets>
fn place(frames: &mut [Given]) {
    // Only a timeline knows where the others are.
    let mut frames: Vec<&mut Given> = frames.iter_mut().filter(|frame| frame.range.is_none()).collect();
    let count = frames.len();
    let mut offsets: Vec<Option<f64>> = frames.iter().map(|frame| frame.offset).collect();
    if let Some(last) = offsets.last_mut() {
        last.get_or_insert(1.0);
    }
    if count > 1 {
        offsets[0].get_or_insert(0.0);
    }
    let mut before = 0;
    for index in 0..count {
        let Some(end) = offsets[index] else { continue };
        let start = offsets[before].unwrap_or(end);
        for (step, between) in offsets[before..index].iter_mut().enumerate().skip(1) {
            let share = step as f64 / (index - before) as f64;
            *between = Some(start + (end - start) * share);
        }
        before = index;
    }
    for (frame, offset) in frames.iter_mut().zip(offsets) {
        frame.computed = offset.unwrap_or(1.0);
    }
}

/// What the engine works with.
pub fn frames(given: &[Given]) -> Rc<[Keyframe]> {
    let one = |given: &Given| {
        let mut values: Vec<(String, &str)> =
            given.values.iter().filter_map(|(name, value)| Some((property(name)?, value.as_str()))).collect();
        // Longhands are stronger than shorthands, and small ones than large ones.
        let size = |name: &str| longhands(name).map_or(1, |all| all.len());
        values.sort_by_key(|(name, _)| std::cmp::Reverse(size(name)));
        let declarations: Vec<Declaration> =
            values.iter().flat_map(|(name, value)| declarations_for(name, value)).collect();
        Keyframe {
            offset: if given.range.is_some() { f64::INFINITY } else { given.computed },
            range: given.range.clone(),
            easing: given.easing.clone(),
            composite: given.composite,
            declarations: declarations.into(),
        }
    };
    given.iter().map(one).collect()
}

/// The name of the attribute for a property.
fn attribute(name: &str) -> String {
    match name {
        _ if name.starts_with("--") => return name.to_owned(),
        "float" => return "cssFloat".to_owned(),
        "offset" => return "cssOffset".to_owned(),
        _ => {}
    }
    let mut words = name.trim_start_matches('-').split('-');
    let mut attribute = words.next().unwrap_or_default().to_owned();
    for word in words {
        let (first, rest) = word.split_at(word.chars().next().map_or(0, char::len_utf8));
        attribute.push_str(&first.to_uppercase());
        attribute.push_str(rest);
    }
    attribute
}

/// The keyframes of an animation from a style, with what they are at the ends
/// if it `is_whole`:
/// <https://drafts.csswg.org/css-animations-2/#keyframes>
pub fn of_style(view: &dyn Embedder, animation: &Animation, is_whole: bool) -> Vec<Given> {
    let target = animation.target;
    let style = |more: &[Declaration]| target.and_then(|target| view.style_with(target, more));
    let given = |offset: f64, easing: &Easing, values| Given {
        offset: Some(offset),
        range: None,
        computed: offset,
        easing: Some(easing.clone()),
        composite: None,
        values,
    };
    let (frames, usual) = match &animation.content {
        Content::None => return Vec::new(),
        Content::Transition { property, from, to } => {
            let Some(name) = &property.full_name() else { return Vec::new() };
            let end = |offset, style: &ComputedStyle| {
                let value = style.value_text(name).unwrap_or_default();
                given(offset, &Easing::Linear, vec![(attribute(name), value)])
            };
            return vec![end(0.0, from), end(1.0, to)];
        }
        Content::Keyframes { frames, easing, .. } => (frames, easing),
    };
    let base = style(&[]);
    let mut all: Vec<Given> = Vec::new();
    // The last one to set something at some point is the one that counts.
    for frame in frames.iter().rev() {
        let easing = frame.easing.as_ref().unwrap_or(usual);
        let is_there = |found: &Given| {
            (found.computed, &found.range) == (frame.offset, &frame.range)
                && found.easing.as_ref() == Some(easing)
                && found.composite == frame.composite
        };
        let at = all.iter().position(is_there).unwrap_or_else(|| {
            let (range, composite) = (frame.range.clone(), frame.composite);
            let new = Given { range, composite, ..given(frame.offset, easing, Vec::new()) };
            // Those that only a timeline can place come after all others.
            let at = all.iter().position(|found| found.computed >= frame.offset).unwrap_or(all.len());
            all.insert(at, new);
            at
        });
        if frame.declarations.is_empty() {
            continue;
        }
        let own = style(&frame.declarations).unwrap_or_else(|| lone_style(&frame.declarations).into());
        for declaration in frame.declarations.iter().rev() {
            let declaration = match &base {
                Some(base) if declaration.logical => declaration.placed(base.writing, base.rtl),
                _ => declaration.clone(),
            };
            let Some(name) = declaration.property.name().filter(|name| !is_fixed(name)) else { continue };
            let key = attribute(name);
            let is_set = |found: &Given| {
                found.computed == frame.offset && found.values.iter().any(|(known, _)| *known == key)
            };
            let is_known = match frame.range {
                None => all.iter().any(is_set),
                Some(_) => is_set(&all[at]),
            };
            if !is_known && let Some(value) = own.value_text(name) {
                all[at].values.push((key, value));
            }
        }
    }
    if all.iter().all(|frame| frame.values.is_empty()) {
        return Vec::new();
    }
    for frame in &mut all {
        if let Some(point) = frame.range.as_ref() {
            (frame.offset, frame.computed) = (None, animation.place_of(point).unwrap_or(f64::INFINITY));
        }
    }
    let ranged = all.iter().position(|frame| frame.range.is_some()).unwrap_or(all.len());
    all[ranged..].sort_by(|a, b| a.computed.total_cmp(&b.computed));
    // What nobody can reach has no ends either.
    let mut names: Vec<String> = Vec::new();
    for (name, _) in all.iter().filter(|frame| frame.computed.is_finite()).flat_map(|frame| &frame.values) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    let Some(base) = base.filter(|_| is_whole) else {
        all.retain(|frame| !frame.values.is_empty());
        return all;
    };
    for end in [0.0, 1.0] {
        let is_set = |name: &String| {
            let is_there = |frame: &&Given| match (&frame.range, end == 0.0) {
                (None, _) => frame.computed == end,
                (Some(_), true) => frame.computed <= end,
                (Some(_), false) => frame.computed.is_finite() && frame.computed >= end,
            };
            let mut there = all.iter().filter(is_there).flat_map(|frame| &frame.values);
            there.any(|(known, _)| known == name)
        };
        let value = |name: &String| Some((name.clone(), base.value_text(&property(name)?)?));
        let missing: Vec<_> = names.iter().filter(|name| !is_set(name)).filter_map(value).collect();
        if missing.is_empty() {
            continue;
        }
        let is_usual = |frame: &&mut Given| {
            frame.computed == end
                && frame.range.is_none()
                && frame.easing.as_ref() == Some(usual)
                && frame.composite.is_none()
        };
        if let Some(frame) = all.iter_mut().find(is_usual) {
            frame.values.extend(missing);
        } else {
            let is_before = |frame: &Given| frame.range.is_none() && frame.computed <= end;
            let at = all.iter().rposition(is_before).map_or(0, |at| at + 1);
            all.insert(at, Given { composite: Some(Composite::Replace), ..given(end, usual, missing) });
        }
    }
    all
}

/// Writes keyframes of an animation:
/// <https://drafts.csswg.org/web-animations/#dom-keyframeeffect-getkeyframes>
pub fn write(cx: &mut Cx, given: &[Given], animation: &Handle) -> JsResult {
    let mut objects = Vec::with_capacity(given.len());
    for frame in given {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        let (offset, computed) = match &frame.range {
            None => (frame.offset.map_or(Value::Null, Value::from), Some(frame.computed)),
            Some(point) => (write_edge(cx, &Some(point.clone()))?, animation.borrow().place_of(point)),
        };
        cx.put(object, "offset", offset);
        cx.put(object, "computedOffset", computed.map_or(Value::Null, Value::from));
        let easing = cx.vm.new_string(&frame.easing.as_ref().map_or("linear".to_owned(), easing_text));
        cx.put(object, "easing", easing);
        let composite = frame.composite.and_then(|own| COMPOSITES.iter().find(|(_, known)| *known == own));
        let composite = cx.vm.new_string(composite.map_or("auto", |(name, _)| *name));
        cx.put(object, "composite", composite);
        for (name, value) in &frame.values {
            let value = cx.vm.new_string(value);
            cx.put(object, name, value);
        }
        objects.push(object.into());
    }
    Ok(cx.vm.new_array(objects).into())
}
