//! `Intl.Segmenter`, and the objects for the segments of a text.

use std::cell::Cell;

use super::*;
use crate::intl::Choice;
use crate::intl::segment::{Granularity, Segment, SegmentIterator, Segmenter, Segments};

pub(super) fn set_up(vm: &mut Vm, intl: ObjectId) {
    let interface = Interface { name: "Segmenter", length: 0, construct, has_supported_locales: true };
    let prototype = interface.set_up(vm, intl);
    vm.methods(
        prototype,
        &[
            ("resolvedOptions", 0, |vm, call| {
                let segmenter = this_segmenter(vm, call)?;
                let mut out = Properties::new(vm);
                out.text("locale", &segmenter.locale);
                out.text("granularity", segmenter.granularity.name());
                Ok(out.finish())
            }),
            ("segment", 1, |vm, call| {
                let segmenter = this_segmenter(vm, call)?;
                let text = vm.to_js_string(call.arg(vm, 0))?;
                let segments = Service::Segments(Rc::new(segmenter.segment(text)));
                let prototype = vm.intrinsics().intl_segments_prototype;
                Ok(vm.heap.new_object(Some(prototype), new_object(segments)).into())
            }),
        ],
    );
    let segments = vm.new_prototype();
    vm.method(segments, "containing", 1, |vm, call| {
        let segments = this_segments(vm, call)?;
        let position = vm.to_integer(call.arg(vm, 0))?;
        if position < 0.0 || position >= segments.text.len() as f64 {
            return Ok(Value::Undefined);
        }
        let found = segments.containing(position as usize);
        Ok(found.map_or(Value::Undefined, |(start, segment)| segment_object(vm, &segments, start, segment)))
    });
    let iterator = vm.names.sym_iterator;
    vm.method(segments, iterator, 0, |vm, call| {
        let segments = this_segments(vm, call)?;
        let iterator =
            Service::SegmentIterator(Rc::new(SegmentIterator { segments, position: Cell::new(0) }));
        let prototype = vm.intrinsics().intl_segment_iterator_prototype;
        Ok(vm.heap.new_object(Some(prototype), new_object(iterator)).into())
    });
    let parent = vm.intrinsics().iterator_prototype;
    let iterator = vm.heap.new_object(Some(parent), Kind::Ordinary);
    vm.method(iterator, "next", 0, next);
    vm.tag(iterator, "Segmenter String Iterator");
    let intrinsics = vm.intrinsics_mut();
    intrinsics.intl_segmenter_prototype = prototype;
    intrinsics.intl_segments_prototype = segments;
    intrinsics.intl_segment_iterator_prototype = iterator;
}

fn construct(vm: &mut Vm, call: &Call) -> JsResult {
    vm.require_new(call, "Intl.Segmenter")?;
    let prototype = prototype_of(vm, call, |i| i.intl_segmenter_prototype)?;
    let requested = locale_list(vm, call.arg(vm, 0))?;
    let options = Options::new(vm, call.arg(vm, 1))?;
    read_matcher(vm, &options)?;
    let resolved = resolve(vm, &requested, &[]);
    let granularity = options.choice(vm, "granularity")?.unwrap_or(Granularity::Grapheme);
    let segmenter = Rc::new(Segmenter::new(resolved.locale, &resolved.data, granularity));
    Ok(vm.heap.new_object(Some(prototype), new_object(Service::Segmenter(segmenter))).into())
}

fn this_segmenter(vm: &mut Vm, call: &Call) -> JsResult<Rc<Segmenter>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::Segmenter(segmenter) => Some(segmenter),
        _ => None,
    });
    match found {
        Some(segmenter) => Ok(segmenter),
        None => vm.wrong_receiver("Intl.Segmenter.prototype method", call.this()),
    }
}

fn this_segments(vm: &mut Vm, call: &Call) -> JsResult<Rc<Segments>> {
    let found = slots(vm, call.this(), |service| match service {
        Service::Segments(segments) => Some(segments),
        _ => None,
    });
    match found {
        Some(segments) => Ok(segments),
        None => vm.wrong_receiver("%IntlSegmentsPrototype% method", call.this()),
    }
}

fn next(vm: &mut Vm, call: &Call) -> JsResult {
    let found = slots(vm, call.this(), |service| match service {
        Service::SegmentIterator(iterator) => Some(iterator),
        _ => None,
    });
    let Some(iterator) = found else {
        return vm.wrong_receiver("%IntlSegmentIteratorPrototype%.next", call.this());
    };
    let Some((start, segment)) = iterator.segments.containing(iterator.position.get()) else {
        return Ok(vm.iterator_object(Value::Undefined, true));
    };
    iterator.position.set(segment.end);
    let object = segment_object(vm, &iterator.segments, start, segment);
    Ok(vm.iterator_object(object, false))
}

/// `CreateSegmentDataObject`
fn segment_object(vm: &mut Vm, segments: &Segments, start: usize, segment: Segment) -> Value {
    let object = vm.new_object();
    let text = vm.new_js_string(segments.text.slice(start, segment.end));
    vm.put_value(object, "segment", text);
    vm.put_value(object, "index", Value::Number(start as f64));
    let input = vm.new_js_string(segments.text.clone());
    vm.put_value(object, "input", input);
    if segments.granularity == Granularity::Word {
        vm.put_value(object, "isWordLike", segment.is_word_like.into());
    }
    object.into()
}
