use crate::hash::FastMap;
use crate::heap::{Atom, Marker, ObjectId, Trace};
use crate::host::{HostData, Tracer};
use crate::regexp::Captures;
use crate::string::JsString;
use crate::value::{Packed, Value};
use std::rc::Rc;

macro_rules! intrinsics {
    ($($id:ident),* $(,)?) => {
        /// The built-in objects of one realm.
        #[derive(Clone, Debug)]
        pub struct Intrinsics { $(pub $id: ObjectId,)* }

        impl Intrinsics {
            /// Placeholders, to be filled in while the realm is set up.
            pub fn new() -> Self {
                Self { $($id: ObjectId::DANGLING,)* }
            }

            fn all(&self) -> Vec<ObjectId> {
                [$(self.$id,)*].into_iter().filter(|id| *id != ObjectId::DANGLING).collect()
            }
        }
    };
}

intrinsics! {
    object, object_prototype, object_to_string, function, function_prototype, throw_type_error, no_callee,
    function_has_instance, array, array_species,
    array_prototype, array_values, array_to_string, iterator, iterator_prototype,
    array_iterator_prototype, array_iterator_next, string_iterator_prototype, map_iterator_prototype,
    set_iterator_prototype, regexp_string_iterator_prototype, iterator_helper_prototype,
    wrapped_iterator_prototype, async_iterator_prototype, async_from_sync_iterator_prototype,
    generator_function, generator_function_prototype, generator_prototype, async_function,
    async_function_prototype, async_generator_function, async_generator_function_prototype,
    async_generator_prototype, string, string_prototype, number, number_prototype, boolean,
    boolean_prototype, symbol, symbol_prototype, bigint, bigint_prototype, error, error_prototype,
    type_error, type_error_prototype, range_error, range_error_prototype, syntax_error,
    syntax_error_prototype, reference_error, reference_error_prototype, eval_error,
    eval_error_prototype, uri_error, uri_error_prototype, aggregate_error, aggregate_error_prototype,
    suppressed_error, suppressed_error_prototype, compile_error, compile_error_prototype, link_error,
    link_error_prototype, runtime_error, runtime_error_prototype, suspend_error, suspend_error_prototype, regexp, regexp_prototype, regexp_exec, date,
    date_prototype, map, map_prototype, map_set, set, set_prototype, set_add, weak_map,
    weak_map_prototype, weak_set, weak_set_prototype, weak_ref, weak_ref_prototype,
    finalization_registry, finalization_registry_prototype, promise, promise_prototype, promise_then,
    promise_resolve, proxy, reflect, json, math, atomics, array_buffer, array_buffer_prototype,
    shared_array_buffer, shared_array_buffer_prototype, typed_array, typed_array_prototype,
    typed_array_length, data_view,
    data_view_prototype, int8_array, int8_array_prototype, uint8_array, uint8_array_prototype,
    uint8_clamped_array, uint8_clamped_array_prototype, int16_array, int16_array_prototype,
    uint16_array, uint16_array_prototype, int32_array, int32_array_prototype, uint32_array,
    uint32_array_prototype, float16_array, float16_array_prototype, float32_array,
    float32_array_prototype, float64_array, float64_array_prototype, bigint64_array,
    bigint64_array_prototype, biguint64_array, biguint64_array_prototype, disposable_stack,
    disposable_stack_prototype, async_disposable_stack, async_disposable_stack_prototype, eval,
    intl_locale_prototype, intl_number_format_prototype, intl_date_time_format_prototype, intl_relative_time_format_prototype, intl_display_names_prototype, intl_duration_format_prototype, intl_segmenter_prototype, intl_segments_prototype, intl_segment_iterator_prototype, intl_collator_prototype, intl_list_format_prototype,
    intl_plural_rules_prototype, abstract_module_source, abstract_module_source_prototype, temporal, temporal_instant_prototype, temporal_zoned_date_time_prototype,
    temporal_plain_date_prototype, temporal_plain_time_prototype, temporal_plain_date_time_prototype,
    temporal_plain_year_month_prototype, temporal_plain_month_day_prototype, temporal_duration_prototype,
}

/// A variable that a script declared with `let`, `const` or `class`.
#[derive(Clone, Copy, Debug)]
pub struct Lexical {
    pub value: Value,
    pub is_constant: bool,
}

/// A global object with its own set of built-ins.
#[derive(Debug)]
pub struct Realm {
    pub global: ObjectId,
    /// What `this` is at the top level.
    pub global_this: ObjectId,
    pub intrinsics: Intrinsics,
    pub lexicals: Vec<Lexical>,
    pub lexical_names: FastMap<Atom, u32>,
    /// What `RegExp.prototype` held at first, to notice changes.
    pub regexp_slots: Vec<Packed>,
    /// The last match of a plain regular expression, for `RegExp.$1` and the like.
    pub last_match: Option<(JsString, Captures)>,
    /// What a script set `RegExp.input` to since.
    pub last_input: Option<JsString>,
    /// Built-ins written in JavaScript that were used already, by their source.
    pub scripted: Vec<(&'static str, Value)>,
    /// The key under which old uses of `Intl` keep their object.
    pub intl_fallback: Option<Atom>,
    pub status: RealmStatus,
    /// Whether nobody can keep its global object from getting more properties.
    pub stays_extensible: bool,
    /// What the host keeps along with it.
    pub host: HostPart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RealmStatus {
    /// Stays, whether or not anything refers to it.
    Kept,
    /// Goes once none of its functions can be reached.
    Released,
    /// Its place can be used again.
    Gone,
}

#[derive(Default)]
pub struct HostPart(pub Option<Rc<dyn HostData>>);

impl std::fmt::Debug for HostPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostPart")
    }
}

impl Realm {
    /// One without any of its objects yet.
    pub fn new() -> Self {
        Self {
            global: ObjectId::DANGLING,
            global_this: ObjectId::DANGLING,
            intrinsics: Intrinsics::new(),
            lexicals: Vec::new(),
            lexical_names: FastMap::default(),
            regexp_slots: Vec::new(),
            last_match: None,
            last_input: None,
            scripted: Vec::new(),
            intl_fallback: None,
            status: RealmStatus::Kept,
            stays_extensible: false,
            host: HostPart::default(),
        }
    }
}

impl Trace for Realm {
    fn trace(&self, m: &mut Marker<'_>) {
        for id in self.intrinsics.all() {
            m.object(id);
        }
        m.object(self.global);
        m.object(self.global_this);
        self.intl_fallback.iter().for_each(|s| m.atom(*s));
        self.scripted.iter().for_each(|(_, f)| m.value(*f));
        self.lexicals.iter().for_each(|l| m.value(l.value));
        self.lexical_names.keys().for_each(|n| m.atom(*n));
        if let Some(host) = &self.host.0 {
            host.trace(&mut Tracer(m));
        }
    }
}
