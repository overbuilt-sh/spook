use std::rc::Rc;

use crate::string::JsString;

/// An interned identifier or string of one parsed source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub u32);

/// Every string of one source, stored once. Clones share them.
#[derive(Clone, Debug)]
pub struct Names {
    table: Rc<Table>,
    /// The source has stand-ins for lone surrogates.
    pub has_surrogates: bool,
}

#[derive(Clone, Debug)]
struct Table {
    strings: Vec<JsString>,
    hashes: Vec<u32>,
    /// Open addressing, holding indices into `strings` plus one.
    slots: Vec<u32>,
}

macro_rules! known_names {
    ($($id:ident = $text:literal),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms, dead_code)]
        #[repr(u32)]
        enum Known { $($id),* }
        const KNOWN: &[&str] = &[$($text),*];
        #[allow(dead_code)]
        impl Name { $(pub const $id: Name = Name(Known::$id as u32);)* }
    };
}

known_names! {
    // Reserved words.
    BREAK = "break", CASE = "case", CATCH = "catch", CLASS = "class", CONST = "const", CONTINUE = "continue",
    DEBUGGER = "debugger", DEFAULT = "default", DELETE = "delete", DO = "do", ELSE = "else", ENUM = "enum",
    EXPORT = "export", EXTENDS = "extends", FALSE = "false", FINALLY = "finally", FOR = "for",
    FUNCTION = "function", IF = "if", IMPORT = "import", IN = "in", INSTANCEOF = "instanceof", NEW = "new",
    NULL = "null", RETURN = "return", SUPER = "super", SWITCH = "switch", THIS = "this", THROW = "throw",
    TRUE = "true", TRY = "try", TYPEOF = "typeof", VAR = "var", VOID = "void", WHILE = "while", WITH = "with",
    // Reserved in strict mode.
    IMPLEMENTS = "implements", INTERFACE = "interface", LET = "let", PACKAGE = "package", PRIVATE = "private",
    PROTECTED = "protected", PUBLIC = "public", STATIC = "static", YIELD = "yield",
    // Special in some places.
    AWAIT = "await", ASYNC = "async", OF = "of", GET = "get", SET = "set", AS = "as", FROM = "from",
    EVAL = "eval", ARGUMENTS = "arguments", TARGET = "target", META = "meta", DEFER = "defer", SOURCE = "source", CONSTRUCTOR = "constructor",
    PROTOTYPE = "prototype", PROTO = "__proto__", USE_STRICT = "use strict", UNDEFINED = "undefined",
    EMPTY = "", PRIVATE_CONSTRUCTOR = "#constructor", LENGTH = "length", APPLY = "apply",
    // Bindings that source text cannot name.
    DEFAULT_EXPORT = "*default*", THIS_BINDING = "%this", NEW_TARGET = "%new.target", CALLEE = "%callee",
}

impl Name {
    pub fn is_reserved(self) -> bool {
        self <= Name::WITH
    }

    pub fn is_strict_reserved(self) -> bool {
        (Name::IMPLEMENTS..=Name::YIELD).contains(&self)
    }
}

/// A number that rarely is the same for two strings. Crafted strings only slow
/// down the script that has them.
fn hash(bytes: &[u8]) -> u32 {
    const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut state = bytes.len() as u64;
    let mut add = |word: u64| state = (state.rotate_left(5) ^ word).wrapping_mul(FACTOR);
    let mut rest = bytes;
    while let Some((word, more)) = rest.split_first_chunk::<8>() {
        add(u64::from_le_bytes(*word));
        rest = more;
    }
    if let Some((word, more)) = rest.split_first_chunk::<4>() {
        add(u64::from(u32::from_le_bytes(*word)));
        rest = more;
    }
    add(rest.iter().fold(0, |word, byte| word << 8 | u64::from(*byte)));
    (state >> 32) as u32
}

impl Default for Names {
    fn default() -> Self {
        let table = Table { strings: Vec::new(), hashes: Vec::new(), slots: vec![0; 1024] };
        let mut names = Self { table: Rc::new(table), has_surrogates: false };
        for text in KNOWN {
            names.intern_latin1(text.as_bytes());
        }
        names
    }
}

impl Names {
    pub fn get(&self, name: Name) -> &JsString {
        &self.table.strings[name.0 as usize]
    }

    pub fn len(&self) -> usize {
        self.table.strings.len()
    }

    pub fn intern_latin1(&mut self, bytes: &[u8]) -> Name {
        let hash = hash(bytes);
        self.table
            .find(hash, |s| matches!(s, JsString::Latin1(s) if **s == *bytes))
            .unwrap_or_else(|slot| self.insert(slot, hash, JsString::from_latin1(bytes)))
    }

    pub fn intern(&mut self, string: JsString) -> Name {
        let string = if self.has_surrogates { crate::string::decode_source(&string) } else { string };
        let hash = match &string {
            JsString::Latin1(bytes) => hash(bytes),
            JsString::Utf16(units) => units
                .iter()
                .fold(0u32, |hash, unit| (hash.rotate_left(5) ^ u32::from(*unit)).wrapping_mul(0x9E37_79B9)),
        };
        self.table.find(hash, |s| *s == string).unwrap_or_else(|slot| self.insert(slot, hash, string))
    }

    /// Gives back spare room.
    pub fn finish(&mut self) {
        let table = Rc::make_mut(&mut self.table);
        table.strings.shrink_to_fit();
        table.hashes.shrink_to_fit();
    }

    fn insert(&mut self, slot: usize, hash: u32, string: JsString) -> Name {
        // Only the names of a function that is parsed again are shared, and it adds none.
        Rc::make_mut(&mut self.table).insert(slot, hash, string)
    }
}

/// Names without what belongs to one thread: the strings one after another.
pub struct LooseNames {
    latin1: Vec<u8>,
    /// Where each ends in `latin1`, or those that do not fit in there.
    strings: Vec<Result<usize, Vec<u16>>>,
    hashes: Vec<u32>,
    slots: Vec<u32>,
    has_surrogates: bool,
}

impl From<Names> for LooseNames {
    fn from(names: Names) -> Self {
        let has_surrogates = names.has_surrogates;
        let Table { strings, hashes, slots } = Rc::unwrap_or_clone(names.table);
        let mut latin1 = Vec::new();
        let strings = strings.iter().map(|string| match string {
            JsString::Latin1(bytes) => {
                latin1.extend_from_slice(bytes);
                Ok(latin1.len())
            }
            JsString::Utf16(units) => Err(units.to_vec()),
        });
        let strings = strings.collect();
        Self { latin1, strings, hashes, slots, has_surrogates }
    }
}

impl From<LooseNames> for Names {
    fn from(loose: LooseNames) -> Self {
        let mut start = 0;
        let strings = loose.strings.into_iter().map(|string| match string {
            Ok(end) => JsString::from_latin1(&loose.latin1[std::mem::replace(&mut start, end)..end]),
            Err(units) => JsString::Utf16(units.into()),
        });
        let table = Table { strings: strings.collect(), hashes: loose.hashes, slots: loose.slots };
        Self { table: Rc::new(table), has_surrogates: loose.has_surrogates }
    }
}

impl Table {
    /// The matching name, or the empty slot where it belongs.
    fn find(&self, hash: u32, matches: impl Fn(&JsString) -> bool) -> Result<Name, usize> {
        let mask = self.slots.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            match self.slots[slot] {
                0 => return Err(slot),
                entry => {
                    let index = entry as usize - 1;
                    if self.hashes[index] == hash && matches(&self.strings[index]) {
                        return Ok(Name(entry - 1));
                    }
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    fn insert(&mut self, slot: usize, hash: u32, string: JsString) -> Name {
        self.strings.push(string);
        self.hashes.push(hash);
        // Source length is limited, so this fits.
        let entry = self.strings.len() as u32;
        self.slots[slot] = entry;
        if self.strings.len() * 2 > self.slots.len() {
            let mask = self.slots.len() * 2 - 1;
            self.slots = vec![0; mask + 1];
            for (index, hash) in self.hashes.iter().enumerate() {
                let mut slot = *hash as usize & mask;
                while self.slots[slot] != 0 {
                    slot = (slot + 1) & mask;
                }
                self.slots[slot] = index as u32 + 1;
            }
        }
        Name(entry - 1)
    }
}
