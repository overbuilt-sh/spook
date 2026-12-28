//! The iteration protocols.

use super::*;
use crate::heap::{ArrayIterator, IterationKind, Layout};

#[derive(Clone, Copy, Debug)]
pub(crate) struct IteratorRecord {
    pub iterator: Value,
    pub next: Value,
}

impl Vm {
    /// `GetIterator` for synchronous iteration.
    pub(crate) fn get_iterator(&mut self, value: Value) -> JsResult<IteratorRecord> {
        let method = if value.is_nullish() {
            Value::Undefined
        } else {
            self.get_method(value, self.names.sym_iterator)?
        };
        if method.is_undefined() {
            let what = self.describe(value);
            return self.throw_type(&format!("{what} is not iterable"));
        }
        self.iterator_from_method(value, method)
    }

    /// `GetIteratorFromMethod`
    pub(crate) fn iterator_from_method(&mut self, value: Value, method: Value) -> JsResult<IteratorRecord> {
        let iterator = self.call(method, value, &[])?;
        let Value::Object(object) = iterator else {
            return self.throw_type("Result of the Symbol.iterator method is not an object");
        };
        let next = self.get(object, self.names.next)?;
        Ok(IteratorRecord { iterator, next })
    }

    pub(crate) fn get_async_iterator(&mut self, value: Value) -> JsResult<IteratorRecord> {
        let method = if value.is_nullish() {
            Value::Undefined
        } else {
            self.get_method(value, self.names.sym_async_iterator)?
        };
        if !method.is_undefined() {
            return self.iterator_from_method(value, method);
        }
        let sync = self.get_iterator(value)?;
        let prototype = self.intrinsics().async_from_sync_iterator_prototype;
        let kind = Kind::AsyncFromSyncIterator { iterator: sync.iterator.into(), next: sync.next.into() };
        let wrapper = self.heap.new_object(Some(prototype), kind);
        let next = self.get(wrapper, self.names.next)?;
        Ok(IteratorRecord { iterator: wrapper.into(), next })
    }

    /// The next value, or `None` when finished.
    pub(crate) fn iterator_step(&mut self, record: IteratorRecord) -> JsResult<Option<Value>> {
        if let Some(result) = self.fast_array_step(record) {
            return Ok(result);
        }
        let result = self.call(record.next, record.iterator, &[])?;
        let Value::Object(result) = result else {
            let what = self.describe(result);
            return self.throw_type(&format!("Iterator result {what} is not an object"));
        };
        self.iterator_result(result)
    }

    /// The value of an iterator result, or `None` if it says it is done.
    pub(crate) fn iterator_result(&mut self, result: ObjectId) -> JsResult<Option<Value>> {
        let done = self.get(result, self.names.done)?;
        if self.to_boolean(done) {
            return Ok(None);
        }
        Ok(Some(self.get(result, self.names.value)?))
    }

    /// Steps through an ordinary array without creating result objects.
    #[inline]
    fn fast_array_step(&mut self, record: IteratorRecord) -> Option<Option<Value>> {
        let (Value::Object(iterator), Value::Object(next)) = (record.iterator, record.next) else {
            return None;
        };
        if next != self.intrinsics().array_iterator_next {
            return None;
        }
        let Kind::ArrayIterator(state) = &self.heap[iterator].kind else { return None };
        let ArrayIterator { target: Some(target), index, kind: IterationKind::Values } = **state else {
            return None;
        };
        let array = &self.heap[target];
        let Kind::Array { length, .. } = array.kind else { return None };
        let value = if index >= u64::from(length) {
            None
        } else {
            let (value, flags) = array.elements.get(index as u32)?;
            if flags.is_accessor() {
                return None;
            }
            Some(value)
        };
        if let Kind::ArrayIterator(state) = &mut self.heap[iterator].kind {
            state.index += 1;
            if value.is_none() {
                state.target = None;
            }
        }
        Some(value)
    }

    /// `IteratorClose` for a normal completion.
    pub(crate) fn iterator_close(&mut self, iterator: Value) -> JsResult<()> {
        let method = self.get_method(iterator, self.names.return_)?;
        if method.is_undefined() {
            return Ok(());
        }
        if !self.call(method, iterator, &[])?.is_object() {
            return self.throw_type("Iterator return result is not an object");
        }
        Ok(())
    }

    /// `IteratorClose` because of `error`, which wins over errors while closing.
    pub(crate) fn close_after_error<T>(&mut self, iterator: Value, error: Error) -> JsResult<T> {
        if let Error::Exception(value) = error {
            self.keep(value);
            let method = self.get_method(iterator, self.names.return_);
            let result = match method {
                Ok(Value::Undefined) => Ok(Value::Undefined),
                Ok(method) => self.call(method, iterator, &[]),
                Err(e) => Err(e),
            };
            if let Err(Error::Terminated) = result {
                return Err(Error::Terminated);
            }
        }
        Err(error)
    }

    /// Calls `body` with each value, closing the iterator if it fails.
    pub(crate) fn iterate(
        &mut self,
        record: IteratorRecord,
        mut body: impl FnMut(&mut Self, Value) -> JsResult<()>,
    ) -> JsResult<()> {
        while let Some(value) = self.iterator_step(record)? {
            self.tick()?;
            if let Err(error) = body(self, value) {
                return self.close_after_error(record.iterator, error);
            }
        }
        Ok(())
    }

    pub(crate) fn collect_iterable(&mut self, value: Value) -> JsResult<Vec<Value>> {
        self.convert_sequence(value, |_, item| Ok(item))
    }

    /// Web IDL converts each item before requesting the next one. A conversion
    /// error propagates directly, without invoking the iterator's `return`.
    /// <https://webidl.spec.whatwg.org/#create-sequence-from-iterable>
    pub fn convert_sequence<T>(
        &mut self,
        value: Value,
        mut convert: impl FnMut(&mut Self, Value) -> JsResult<T>,
    ) -> JsResult<Vec<T>> {
        let record = self.get_iterator(value)?;
        let mut list = Vec::new();
        while let Some(value) = self.iterator_step(record)? {
            self.tick()?;
            list.push(convert(self, value)?);
        }
        Ok(list)
    }

    /// An object `{ value, done }`.
    pub(crate) fn iterator_object(&mut self, value: Value, done: bool) -> Value {
        let prototype = self.intrinsics().object_prototype;
        let properties = [(self.names.value, value, Flags::ALL), (self.names.done, done.into(), Flags::ALL)];
        self.heap.new_object_of(Layout::IteratorResult, prototype, Kind::Ordinary, &properties).into()
    }

    pub(crate) fn new_array_iterator(&mut self, target: ObjectId, kind: IterationKind) -> Value {
        let prototype = self.intrinsics().array_iterator_prototype;
        let state = ArrayIterator { target: Some(target), index: 0, kind };
        self.heap.new_object(Some(prototype), Kind::ArrayIterator(Box::new(state))).into()
    }
}
