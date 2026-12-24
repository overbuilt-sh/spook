use crate::heap::{Atom, AtomKind, Heap};
use crate::string::JsString;

macro_rules! names {
    ($($id:ident = $text:literal),* ; symbols: $($symbol:ident = $description:literal),* $(,)?) => {
        /// Property names and symbols the engine itself uses.
        #[derive(Clone, Copy, Debug)]
        pub struct Names { $(pub $id: Atom,)* $(pub $symbol: Atom,)* }

        impl Names {
            pub fn new(heap: &mut Heap) -> Self {
                Self {
                    $($id: heap.intern(&JsString::from($text)),)*
                    $($symbol: heap.new_symbol(
                        Some(JsString::from($description)),
                        AtomKind::Symbol { has_description: true, registered: false },
                    ),)*
                }
            }

            pub fn all(&self) -> Vec<Atom> {
                vec![$(self.$id,)* $(self.$symbol,)*]
            }

            /// Well-known symbols with the name they have on `Symbol`.
            pub fn symbols(&self) -> Vec<(&'static str, Atom)> {
                vec![$((&$description["Symbol.".len()..], self.$symbol),)*]
            }
        }
    };
}

names! {
    empty = "", length = "length", name = "name", prototype = "prototype", constructor = "constructor",
    message = "message", stack = "stack", cause = "cause", errors = "errors", error = "error",
    suppressed = "suppressed",
    value = "value", done = "done", next = "next", return_ = "return", throw = "throw", get = "get", init = "init",
    set = "set", has = "has", add = "add", keys = "keys", size = "size", then = "then", resolve = "resolve",
    writable = "writable", enumerable = "enumerable", configurable = "configurable",
    to_string = "toString", value_of = "valueOf", to_json = "toJSON", join = "join", callee = "callee",
    caller = "caller", arguments = "arguments",
    raw = "raw", index = "index", input = "input", groups = "groups", indices = "indices", exec = "exec",
    flags = "flags", last_index = "lastIndex", source = "source", unicode = "unicode",
    unicode_sets = "unicodeSets", global = "global", ignore_case = "ignoreCase", multiline = "multiline",
    dot_all = "dotAll", sticky = "sticky", has_indices = "hasIndices",
    proxy = "proxy", revoke = "revoke", apply = "apply", construct = "construct",
    get_prototype_of = "getPrototypeOf", set_prototype_of = "setPrototypeOf",
    is_extensible = "isExtensible", prevent_extensions = "preventExtensions",
    get_own_property_descriptor = "getOwnPropertyDescriptor", define_property = "defineProperty",
    delete_property = "deleteProperty", own_keys = "ownKeys",
    default = "default", promise = "promise", reject = "reject", status = "status", reason = "reason",
    with = "with", type_ = "type", max_byte_length = "maxByteLength", mode = "mode", padding = "padding",
    undefined = "undefined", star_default = "*default*", raw_json = "rawJSON",
    proto = "__proto__", object = "object", async_ = "async", iterator = "iterator",
    boolean = "boolean", number = "number", string = "string", symbol = "symbol", bigint = "bigint",
    function = "function";
    symbols: sym_iterator = "Symbol.iterator", sym_async_iterator = "Symbol.asyncIterator",
    sym_has_instance = "Symbol.hasInstance", sym_to_primitive = "Symbol.toPrimitive",
    sym_to_string_tag = "Symbol.toStringTag", sym_species = "Symbol.species",
    sym_is_concat_spreadable = "Symbol.isConcatSpreadable", sym_unscopables = "Symbol.unscopables",
    sym_match = "Symbol.match", sym_match_all = "Symbol.matchAll", sym_replace = "Symbol.replace",
    sym_search = "Symbol.search", sym_split = "Symbol.split", sym_dispose = "Symbol.dispose",
    sym_async_dispose = "Symbol.asyncDispose",
}
