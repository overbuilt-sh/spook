//! Keys and key paths, from and to scripts.

use super::names;
use crate::html::structured_clone::{DEEPEST, Found, MOST_KEYS, new_buffer};
use crate::webidl::Cx;
use spook_databases::{Key, KeyPath};
use spook_js::{Flags, JsResult, PropertyKey, Shape, Value, is_id_continue, is_id_start};

/// What a value is as a key. `Nothing` stands for values of the wrong type, and
/// `Invalid` for those that are not a key all the same.
/// <https://w3c.github.io/IndexedDB/#convert-a-value-to-a-key>
pub fn convert(cx: &mut Cx, value: Value) -> JsResult<Found> {
    convert_inside(cx, value, &mut Vec::new(), &mut 0)
}

fn convert_inside(cx: &mut Cx, value: Value, around: &mut Vec<Value>, count: &mut usize) -> JsResult<Found> {
    *count += 1;
    let object = match value {
        Value::Number(number) if number.is_nan() => return Ok(Found::Invalid),
        Value::Number(number) => return Ok(Found::Key(Key::Number(number))),
        Value::String(_) => return Ok(Found::Key(Key::String(names::units(cx, value)?))),
        Value::Object(object) => object,
        _ => return Ok(Found::Nothing),
    };
    match cx.vm.shape(object) {
        Shape::Date(time) if time.is_nan() => Ok(Found::Invalid),
        Shape::Date(time) => Ok(Found::Key(Key::Date(time))),
        Shape::ArrayBuffer | Shape::View(..) => {
            if cx.vm.is_detached(value) {
                return Ok(Found::Invalid);
            }
            Ok(cx
                .vm
                .buffer_source_bytes(value)
                .map_or(Found::Nothing, |bytes| Found::Key(Key::Binary(bytes))))
        }
        Shape::Array(length) => {
            if around.contains(&value) || around.len() >= DEEPEST || length as usize > MOST_KEYS {
                return Ok(Found::Invalid);
            }
            around.push(value);
            let mut keys = Vec::new();
            for index in 0..length {
                let key = PropertyKey::Index(index);
                if *count > MOST_KEYS || cx.vm.plain_property(object, key).is_none() {
                    return Ok(Found::Invalid);
                }
                let item = cx.vm.get(object, key)?;
                match convert_inside(cx, item, around, count)? {
                    Found::Key(key) => keys.push(key),
                    _ => return Ok(Found::Invalid),
                }
            }
            around.pop();
            Ok(Found::Key(Key::Array(keys)))
        }
        _ => Ok(Found::Nothing),
    }
}

/// A key that a script has to give.
pub fn required(cx: &mut Cx, value: Value) -> JsResult<Key> {
    match convert(cx, value)? {
        Found::Key(key) => Ok(key),
        _ => cx.throw("DataError", "This is not a valid key"),
    }
}

/// <https://w3c.github.io/IndexedDB/#convert-a-key-to-a-value>
pub fn value(cx: &mut Cx, key: &Key) -> JsResult {
    Ok(match key {
        Key::Number(number) => (*number).into(),
        Key::Date(time) => {
            let constructor = cx.vm.builtin("Date")?;
            cx.vm.construct_object(constructor, &[(*time).into()])?
        }
        Key::String(units) => names::text(cx, units),
        Key::Binary(bytes) => new_buffer(cx, bytes.clone())?,
        Key::Array(keys) => {
            let values = keys.iter().map(|key| value(cx, key)).collect::<JsResult<Vec<_>>>()?;
            let array = cx.vm.new_array(Vec::new());
            for (index, value) in values.into_iter().enumerate() {
                cx.vm.define_value(array, PropertyKey::Index(index as u32), value, Flags::ALL);
            }
            array.into()
        }
    })
}

/// Reads a `keyPath`: <https://w3c.github.io/IndexedDB/#valid-key-path>
pub fn read_path(cx: &mut Cx, value: Value) -> JsResult<KeyPath> {
    Ok(match names::one_or_many(cx, value)? {
        Ok(path) => KeyPath::One(path),
        Err(paths) => KeyPath::Many(paths),
    })
}

fn is_valid_part(path: &[u16]) -> bool {
    path.is_empty()
        || path.split(|unit| *unit == u16::from(b'.')).all(|name| {
            let mut characters = char::decode_utf16(name.iter().copied());
            characters.next().is_some_and(|first| first.is_ok_and(is_id_start))
                && characters.all(|next| next.is_ok_and(is_id_continue))
        })
}

pub fn is_valid(path: &KeyPath) -> bool {
    match path {
        KeyPath::None => true,
        KeyPath::One(path) => is_valid_part(path),
        KeyPath::Many(paths) => !paths.is_empty() && paths.iter().all(|path| is_valid_part(path)),
    }
}

/// The `keyPath` that this object shows, always the same one.
pub fn show_path(cx: &mut Cx, path: &KeyPath) -> JsResult {
    cx.cached("keyPath", |cx| {
        Ok(match path {
            KeyPath::None => Value::Null,
            KeyPath::One(path) => names::text(cx, path),
            KeyPath::Many(paths) => {
                let paths = paths.iter().map(|path| names::text(cx, path)).collect();
                cx.vm.new_array(paths).into()
            }
        })
    })
}
