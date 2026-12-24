use std::hash::Hasher;

use crate::hash::FastHasher;
use crate::string::JsString;

/// An interned identifier or string of one parsed source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(pub u32);

/// Every string of one source, stored once.
#[derive(Debug)]
pub struct Names {
    strings: Vec<JsString>,
    hashes: Vec<u64>,
    /// Open addressing, holding indices into `strings` plus one.
    table: Vec<u32>,
    /// The source has stand-ins for lone surrogates.
    pub has_surrogates: bool,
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
    EMPTY = "", PRIVATE_CONSTRUCTOR = "#constructor",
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

fn hash(units: impl Iterator<Item = u16>) -> u64 {
    let mut hasher = FastHasher::default();
    units.for_each(|u| hasher.write_u16(u));
    hasher.finish()
}

impl Default for Names {
    fn default() -> Self {
        let mut names =
            Self { strings: Vec::new(), hashes: Vec::new(), table: vec![0; 1024], has_surrogates: false };
        for text in KNOWN {
            names.intern_latin1(text.as_bytes());
        }
        names
    }
}

impl Names {
    pub fn get(&self, name: Name) -> &JsString {
        &self.strings[name.0 as usize]
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn intern_latin1(&mut self, bytes: &[u8]) -> Name {
        let hash = hash(bytes.iter().map(|b| u16::from(*b)));
        self.find(hash, |s| matches!(s, JsString::Latin1(s) if **s == *bytes))
            .unwrap_or_else(|slot| self.insert(slot, hash, JsString::from_latin1(bytes)))
    }

    pub fn intern(&mut self, string: JsString) -> Name {
        let string = if self.has_surrogates { crate::string::decode_source(&string) } else { string };
        let hash = hash(string.units());
        self.find(hash, |s| *s == string).unwrap_or_else(|slot| self.insert(slot, hash, string))
    }

    /// Lets go of what finds names. None can be added after this.
    pub fn finish(&mut self) {
        self.strings.shrink_to_fit();
        self.hashes = Vec::new();
        self.table = Vec::new();
    }

    /// The matching name, or the empty table slot where it belongs.
    fn find(&self, hash: u64, matches: impl Fn(&JsString) -> bool) -> Result<Name, usize> {
        let mask = self.table.len() - 1;
        let mut slot = hash as usize & mask;
        loop {
            match self.table[slot] {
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

    fn insert(&mut self, slot: usize, hash: u64, string: JsString) -> Name {
        self.strings.push(string);
        self.hashes.push(hash);
        // Source length is limited, so this fits.
        let entry = self.strings.len() as u32;
        self.table[slot] = entry;
        if self.strings.len() * 2 > self.table.len() {
            let mask = self.table.len() * 2 - 1;
            self.table = vec![0; mask + 1];
            for (index, hash) in self.hashes.iter().enumerate() {
                let mut slot = *hash as usize & mask;
                while self.table[slot] != 0 {
                    slot = (slot + 1) & mask;
                }
                self.table[slot] = index as u32 + 1;
            }
        }
        Name(entry - 1)
    }
}
