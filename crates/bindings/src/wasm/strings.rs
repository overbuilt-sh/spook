//! Functions on strings that modules can import without a script in between:
//! <https://webassembly.github.io/spec/js-api/#builtins-js-string>

use super::Machine;
use super::value::reference_to_script;
use spook_js::{JsString, Value, Vm};
use spook_wasm::{Field, FuncType, Heap, RefType, Storage, TypeTable, ValType};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Cast,
    Test,
    FromCharCodeArray,
    IntoCharCodeArray,
    FromCharCode,
    FromCodePoint,
    CharCodeAt,
    CodePointAt,
    Length,
    Concat,
    Substring,
    Equals,
    Compare,
}

const NAMES: [(&str, Builtin); 13] = [
    ("cast", Builtin::Cast),
    ("test", Builtin::Test),
    ("fromCharCodeArray", Builtin::FromCharCodeArray),
    ("intoCharCodeArray", Builtin::IntoCharCodeArray),
    ("fromCharCode", Builtin::FromCharCode),
    ("fromCodePoint", Builtin::FromCodePoint),
    ("charCodeAt", Builtin::CharCodeAt),
    ("codePointAt", Builtin::CodePointAt),
    ("length", Builtin::Length),
    ("concat", Builtin::Concat),
    ("substring", Builtin::Substring),
    ("equals", Builtin::Equals),
    ("compare", Builtin::Compare),
];

/// The sets that a module may ask for. Both have the same functions.
const SETS: [&str; 2] = ["js-string", "js/string"];

impl Builtin {
    /// What an import refers to if these sets are enabled.
    pub fn find(sets: &[String], module: &str, name: &str) -> Option<Self> {
        let set = module.strip_prefix("wasm:")?;
        if !SETS.contains(&set) || !sets.iter().any(|enabled| enabled == set) {
            return None;
        }
        NAMES.iter().find(|(known, _)| *known == name).map(|(_, builtin)| *builtin)
    }

    pub fn ty(self, types: &mut TypeTable) -> FuncType {
        const STRING: ValType = ValType::EXTERN;
        const NEW: ValType = ValType::Ref(RefType::EXTERN.non_null());
        const NUMBER: ValType = ValType::I32;
        let mut units = || {
            let array = types.add_array(Field { storage: Storage::I16, mutable: true });
            ValType::Ref(RefType { nullable: true, heap: Heap::Type(array) })
        };
        let (params, result): (Vec<ValType>, ValType) = match self {
            Self::Cast => (vec![STRING], NEW),
            Self::Test | Self::Length => (vec![STRING], NUMBER),
            Self::FromCharCodeArray => (vec![units(), NUMBER, NUMBER], NEW),
            Self::IntoCharCodeArray => (vec![STRING, units(), NUMBER], NUMBER),
            Self::FromCharCode | Self::FromCodePoint => (vec![NUMBER], NEW),
            Self::CharCodeAt | Self::CodePointAt => (vec![STRING, NUMBER], NUMBER),
            Self::Concat => (vec![STRING, STRING], NEW),
            Self::Substring => (vec![STRING, NUMBER, NUMBER], NEW),
            Self::Equals | Self::Compare => (vec![STRING, STRING], NUMBER),
        };
        FuncType { params: params.into(), results: [result].into() }
    }
}

type Result<T = u64> = std::result::Result<T, &'static str>;

const NO_STRING: &str = "the value is not a string";

fn string(vm: &mut Vm, machine: &Rc<Machine>, bits: u64) -> Result<(Value, JsString)> {
    let value = reference_to_script(vm, machine, bits);
    if !matches!(value, Value::String(_)) {
        return Err(NO_STRING);
    }
    let text = vm.to_js_string(value).map_err(|_| NO_STRING)?;
    Ok((value, text))
}

/// Runs a function with up to three slots.
pub fn run(vm: &mut Vm, machine: &Rc<Machine>, builtin: Builtin, [a, b, c]: [u64; 3]) -> Result {
    let new = |vm: &mut Vm, text: JsString| {
        let value = vm.new_js_string(text);
        Ok(super::value::any_bits(vm, machine, value))
    };
    match builtin {
        Builtin::Cast => string(vm, machine, a).map(|_| a),
        Builtin::Test => Ok(matches!(reference_to_script(vm, machine, a), Value::String(_)).into()),
        Builtin::FromCharCodeArray => {
            let (start, end) = (b as u32, c as u32);
            let units = if start > end { None } else { machine.store.borrow().read_units(a, start, end) };
            new(vm, JsString::from_units(&units.ok_or("the array does not have that range")?))
        }
        Builtin::IntoCharCodeArray => {
            if b == 0 {
                return Err("the array is null");
            }
            let (_, text) = string(vm, machine, a)?;
            let units = (0..text.len()).map(|index| text.at(index).unwrap_or(0));
            if !machine.store.borrow_mut().write_units(b, c as u32, units) {
                return Err("the array is too short");
            }
            Ok(text.len() as u64)
        }
        Builtin::FromCharCode => new(vm, JsString::from_units(&[a as u16])),
        Builtin::FromCodePoint => match a as u32 {
            unit @ 0..=0xffff => new(vm, JsString::from_units(&[unit as u16])),
            point => {
                let c = char::from_u32(point).ok_or("the number is not a code point")?;
                new(vm, JsString::from_units(c.encode_utf16(&mut [0; 2])))
            }
        },
        Builtin::CharCodeAt | Builtin::CodePointAt => {
            let (_, text) = string(vm, machine, a)?;
            let index = b as u32 as usize;
            if index >= text.len() {
                return Err("the position is not in the string");
            }
            Ok(if builtin == Builtin::CodePointAt {
                text.code_point_at(index).map_or(0, |(point, _)| point.into())
            } else {
                text.at(index).unwrap_or(0).into()
            })
        }
        Builtin::Length => Ok(string(vm, machine, a)?.1.len() as u64),
        Builtin::Concat => {
            let ((first, _), (second, _)) = (string(vm, machine, a)?, string(vm, machine, b)?);
            let text = vm.add(first, second).map_err(|_| "the string is too long")?;
            Ok(super::value::any_bits(vm, machine, text))
        }
        Builtin::Substring => {
            let (_, text) = string(vm, machine, a)?;
            let (start, end) = (b as u32 as usize, (c as u32 as usize).min(text.len()));
            new(vm, if start >= end { JsString::empty() } else { text.slice(start, end) })
        }
        Builtin::Equals => {
            let mut text = |bits| if bits == 0 { Ok(None) } else { string(vm, machine, bits).map(Some) };
            let (first, second) = (text(a)?, text(b)?);
            Ok((first.map(|(_, text)| text) == second.map(|(_, text)| text)).into())
        }
        Builtin::Compare => {
            let ((_, first), (_, second)) = (string(vm, machine, a)?, string(vm, machine, b)?);
            Ok(match first.cmp(&second) {
                std::cmp::Ordering::Less => u64::from(u32::MAX),
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            })
        }
    }
}
