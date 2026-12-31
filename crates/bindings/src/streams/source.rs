//! What readable streams get their chunks from:
//! <https://streams.spec.whatwg.org/#underlying-source-api>

use super::{bytes, crossing, invoke, iterable, promise_of, resolved, tee, transform};
use crate::fetch::arriving::Arriving;
use crate::html::websocket_stream;
use crate::webidl::Cx;
use spook_js::{Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Default)]
pub enum Source {
    /// Nothing more will come.
    #[default]
    None,
    /// An object of a script and its methods, which may be undefined.
    Script { object: Value, pull: Value, cancel: Value },
    /// One of the two branches of a stream.
    Tee(Value, usize),
    /// An iterator and its `next` method.
    Iterator(Value, Value),
    /// The writable side of a `TransformStream`.
    Transform(Value),
    /// Bytes that are there already, and how many of them were taken.
    Bytes(Arc<[u8]>, Rc<Cell<usize>>),
    /// A `WebSocketStream`.
    Socket(Value),
    /// What comes from another window or worker.
    Crossing(Value),
    /// The body of an answer.
    Arriving(Rc<Arriving>),
}

impl Source {
    pub fn trace(&self, tracer: &mut Tracer) {
        match self {
            Self::None => {}
            Self::Script { object, pull, cancel } => {
                [object, pull, cancel].into_iter().for_each(|v| tracer.value(*v));
            }
            Self::Tee(value, _) | Self::Transform(value) | Self::Socket(value) | Self::Crossing(value) => {
                tracer.value(*value);
            }
            Self::Iterator(iterator, next) => {
                tracer.value(*iterator);
                tracer.value(*next);
            }
            Self::Bytes(bytes, _) => tracer.add_bytes(bytes.len()),
            Self::Arriving(arriving) => arriving.trace(tracer),
        }
    }

    /// Asks for more. Returns a promise for when that is done.
    pub fn pull(&self, cx: &mut Cx, controller: Value) -> Value {
        match self {
            Self::None => resolved(cx, Value::Undefined),
            Self::Script { object, pull, .. } => invoke(cx, *pull, *object, &[controller]),
            Self::Tee(tee, branch) => tee::pull(cx, *tee, *branch),
            Self::Iterator(iterator, next) => iterable::pull(cx, controller, *iterator, *next),
            Self::Transform(stream) => transform::pull(cx, *stream),
            Self::Crossing(crossing) => crossing::pull(cx, *crossing),
            Self::Socket(socket) => {
                let result = websocket_stream::pull(cx, *socket);
                promise_of(cx, result)
            }
            Self::Bytes(all, taken) => {
                let result = bytes::pull_from(cx, controller, all, taken).map(|()| Value::Undefined);
                promise_of(cx, result)
            }
            Self::Arriving(arriving) => {
                arriving.feed(cx);
                resolved(cx, Value::Undefined)
            }
        }
    }

    /// Says that nobody wants any more. Returns a promise for when that is done.
    pub fn cancel(&self, cx: &mut Cx, reason: Value) -> Value {
        match self {
            Self::None | Self::Bytes(..) => resolved(cx, Value::Undefined),
            Self::Arriving(arriving) => {
                arriving.stop();
                resolved(cx, Value::Undefined)
            }
            Self::Script { object, cancel, .. } => invoke(cx, *cancel, *object, &[reason]),
            Self::Tee(tee, branch) => tee::cancel(cx, *tee, *branch, reason),
            Self::Iterator(iterator, _) => iterable::cancel(cx, *iterator, reason),
            Self::Transform(stream) => transform::cancel(cx, *stream, reason),
            Self::Crossing(crossing) => crossing::give_up(cx, *crossing, reason),
            Self::Socket(socket) => websocket_stream::abandon(cx, *socket, reason),
        }
    }
}
