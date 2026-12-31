//! Bodies of answers that are still on their way.

use crate::streams::readable;
use crate::webidl::Cx;
use spook_js::{JsResult, Tracer, Value};
use spook_net::Writer;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Finish = Box<dyn FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>)>;

/// What someone hears who wants every part.
pub enum Part<'a> {
    Bytes(&'a [u8]),
    End(End),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Done,
    /// Something is missing, so nothing of it counts.
    Failed,
    /// The window stopped loading.
    Stopped,
}

type Hear = Rc<dyn Fn(&mut Cx, &[Value], Part)>;

/// Who gets the body without a stream in between.
enum Taker {
    /// All of it at once, with values that are kept until then.
    Whole(Vec<Value>, Finish),
    /// Every part when it comes, and the end.
    Parts(Vec<Value>, Hear),
    /// Someone in another thread, and what to do at the end.
    Writer(Writer, Box<dyn FnOnce(&mut Cx)>),
}

/// What hears that there is more.
type More = Rc<dyn Fn(&mut Cx, Rc<Arriving>)>;

/// The body of an answer that began to arrive.
#[derive(Default)]
pub struct Arriving {
    /// What came, until someone takes it.
    bytes: RefCell<Vec<u8>>,
    /// How it ended, with the reason if it failed.
    end: Cell<Option<Result<(), Value>>>,
    is_stopped: Cell<bool>,
    /// Undefined until a script wants one.
    stream: Cell<Value>,
    /// Whether the stream waits for more.
    is_wanted: Cell<bool>,
    taker: RefCell<Option<Taker>>,
    /// Dropping this stops it.
    loading: RefCell<Option<Box<dyn Any>>>,
    /// Has the next part come, once somebody waits for it.
    more: Option<More>,
    /// Dropped at the end.
    until_end: RefCell<Option<Box<dyn Any>>>,
}

impl Arriving {
    /// One that calls `more` each time that its stream has nothing left. The next
    /// part has to come after that, and not during the call.
    pub fn on_demand(more: impl Fn(&mut Cx, Rc<Self>) + 'static) -> Rc<Self> {
        Rc::new(Self { more: Some(Rc::new(more)), ..Self::default() })
    }

    pub fn known_stream(&self) -> Value {
        self.stream.get()
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.stream.get());
        tracer.add_bytes(self.bytes.borrow().len());
        if let Some(Err(reason)) = self.end.get() {
            tracer.value(reason);
        }
        if let Some(Taker::Whole(values, _) | Taker::Parts(values, _)) = &*self.taker.borrow() {
            values.iter().for_each(|value| tracer.value(*value));
        }
    }

    pub fn keep(&self, loading: Box<dyn Any>) {
        *self.loading.borrow_mut() = Some(loading);
    }

    pub fn keep_until_end(&self, value: Box<dyn Any>) {
        if !self.is_over() {
            *self.until_end.borrow_mut() = Some(value);
        }
    }

    pub fn is_over(&self) -> bool {
        self.end.get().is_some()
    }

    pub fn failure(&self) -> Option<Value> {
        self.end.get()?.err()
    }

    /// Everything, if it came without mistakes and nobody took any of it.
    pub fn whole(&self) -> Option<Vec<u8>> {
        (self.end.get() == Some(Ok(()))).then(|| self.bytes.borrow().clone())
    }

    // What the network says.

    pub fn hear(self: &Rc<Self>, cx: &mut Cx, bytes: &[u8]) {
        if self.is_over() {
            return;
        }
        let writer = self.taker.take();
        if let Some(Taker::Writer(writer, done)) = writer {
            if writer.push(bytes.to_vec()) {
                *self.taker.borrow_mut() = Some(Taker::Writer(writer, done));
            } else {
                self.stop();
                done(cx);
            }
            return;
        }
        let parts = match &writer {
            Some(Taker::Parts(values, hear)) => Some((values.clone(), hear.clone())),
            _ => None,
        };
        *self.taker.borrow_mut() = writer;
        if let Some((values, hear)) = parts {
            cx.hold(&values);
            return hear(cx, &values, Part::Bytes(bytes));
        }
        self.bytes.borrow_mut().extend_from_slice(bytes);
        if self.is_wanted.take() {
            self.feed(cx);
        }
    }

    /// Nothing more comes. If that is because something failed, whoever reads it
    /// gets the reason.
    pub fn finish(&self, cx: &mut Cx, end: Result<(), Value>) {
        if self.is_over() {
            return;
        }
        self.end.set(Some(end));
        self.loading.take();
        self.until_end.take();
        let taker = self.taker.take();
        match taker {
            Some(Taker::Whole(values, finish)) => {
                cx.hold(&values);
                let bytes = self.bytes.take();
                finish(cx, &values, end.map(|()| bytes));
            }
            Some(Taker::Parts(values, hear)) => {
                cx.hold(&values);
                hear(cx, &values, Part::End(self.outcome(end)));
            }
            Some(Taker::Writer(writer, done)) => {
                match end {
                    Ok(()) => writer.end(),
                    Err(_) => writer.fail("the rest of the answer did not come"),
                }
                done(cx);
            }
            None if self.stream.get().is_undefined() => {}
            None => match end {
                Err(reason) => {
                    self.bytes.take();
                    readable::fail(cx, self.stream.get(), reason);
                }
                Ok(()) if self.bytes.borrow().is_empty() => readable::end(cx, self.stream.get()),
                Ok(()) => {}
            },
        }
    }

    /// The window does not load anything more. The reason is for others than scripts
    /// that hear of that apart.
    pub fn give_up(&self, cx: &mut Cx, reason: Value) {
        self.is_stopped.set(!self.is_over());
        self.finish(cx, Err(reason));
    }

    fn outcome(&self, end: Result<(), Value>) -> End {
        match end {
            Ok(()) => End::Done,
            Err(_) if self.is_stopped.get() => End::Stopped,
            Err(_) => End::Failed,
        }
    }

    /// Nobody wants the rest.
    pub fn stop(&self) {
        self.end.set(self.end.get().or(Some(Ok(()))));
        self.loading.take();
        self.until_end.take();
        self.bytes.take();
    }

    // Who reads it.

    pub fn read(
        &self,
        cx: &mut Cx,
        values: Vec<Value>,
        f: impl FnOnce(&mut Cx, &[Value], Result<Vec<u8>, Value>) + 'static,
    ) {
        match self.end.get() {
            Some(end) => f(cx, &values, end.map(|()| self.bytes.take())),
            None => *self.taker.borrow_mut() = Some(Taker::Whole(values, Box::new(f))),
        }
    }

    /// Passes on everything as it comes.
    pub fn listen(&self, cx: &mut Cx, values: Vec<Value>, hear: impl Fn(&mut Cx, &[Value], Part) + 'static) {
        let bytes = self.bytes.take();
        if !bytes.is_empty() {
            hear(cx, &values, Part::Bytes(&bytes));
        }
        match self.end.get() {
            Some(end) => hear(cx, &values, Part::End(self.outcome(end))),
            None => *self.taker.borrow_mut() = Some(Taker::Parts(values, Rc::new(hear))),
        }
    }

    pub fn write(&self, cx: &mut Cx, writer: Writer, done: impl FnOnce(&mut Cx) + 'static) {
        let bytes = self.bytes.take();
        if !bytes.is_empty() {
            writer.push(bytes);
        }
        match self.end.get() {
            Some(Ok(())) => writer.end(),
            Some(Err(_)) => writer.fail("the rest of the answer did not come"),
            None => {
                *self.taker.borrow_mut() = Some(Taker::Writer(writer, Box::new(done)));
                return;
            }
        }
        done(cx);
    }

    pub fn stream(self: &Rc<Self>, cx: &mut Cx) -> JsResult {
        if self.stream.get().is_undefined() {
            let stream = readable::arriving(cx, self.clone())?;
            self.stream.set(stream);
            match self.end.get() {
                Some(Err(reason)) => readable::fail(cx, stream, reason),
                Some(Ok(())) if self.bytes.borrow().is_empty() => readable::end(cx, stream),
                _ => {}
            }
        }
        Ok(self.stream.get())
    }

    /// Passes on what is there, now or once something is.
    pub fn feed(self: &Rc<Self>, cx: &mut Cx) {
        let bytes = self.bytes.take();
        if bytes.is_empty() && !self.is_over() {
            self.is_wanted.set(true);
            if let Some(more) = &self.more {
                more(cx, self.clone());
            }
            return;
        }
        let stream = self.stream.get();
        if !bytes.is_empty() {
            let result = readable::feed(cx, stream, bytes);
            cx.check(result.map(|()| Value::Undefined));
        }
        if self.end.get() == Some(Ok(())) {
            readable::end(cx, stream);
        }
    }
}
