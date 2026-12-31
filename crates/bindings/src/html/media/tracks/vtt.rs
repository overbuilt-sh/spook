//! Cues and regions: <https://w3c.github.io/webvtt/#api>

use super::cues;
use crate::webidl::Member::{Attr, Get, Handler, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_html::webvtt;
use spook_js::{JsResult, JsString, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};

/// A Web IDL enum attribute. Assigning an unknown keyword leaves it alone.
struct Keyword {
    choices: &'static [&'static str],
    value: Cell<&'static str>,
}

impl Keyword {
    fn new(choices: &'static [&'static str], initial: &'static str) -> Self {
        Self { choices, value: Cell::new(initial) }
    }

    fn get(&self, cx: &mut Cx) -> JsResult {
        cx.new_string(self.value.get())
    }

    fn set(&self, cx: &mut Cx) -> JsResult {
        let text = cx.string(0)?;
        let Some(choice) = self.choices.iter().copied().find(|choice| *choice == text) else {
            return Ok(Value::Undefined);
        };
        let old = self.value.replace(choice);
        if old != choice
            && let Some(cue) = cx.state_of::<Cue>(cx.this)
        {
            cue.redraw(cx);
        }
        Ok(Value::Undefined)
    }
}

fn percentage(cx: &mut Cx) -> JsResult<f64> {
    let number = cx.double(0)?;
    if !(0.0..=100.0).contains(&number) {
        return cx.throw("IndexSizeError", "A percentage must be between 0 and 100");
    }
    Ok(number)
}

/// `(double or AutoKeyword)`. Only a JS Number selects the numeric member
/// of the union. A number of lines can be negative or fractional.
fn set_auto(cx: &mut Cx, field: fn(&Cue) -> &Cell<Option<f64>>, is_percent: bool) -> JsResult {
    let value = if cx.arg(0).as_number().is_some() {
        Some(if is_percent { percentage(cx)? } else { cx.double(0)? })
    } else if cx.string(0)? == "auto" {
        None
    } else {
        return cx.type_error("Expected a number or 'auto'");
    };
    let cue = cx.state::<Cue>()?;
    if field(&cue).replace(value) != value {
        cue.redraw(cx);
    }
    Ok(Value::Undefined)
}

fn auto(cx: &mut Cx, field: fn(&Cue) -> &Cell<Option<f64>>) -> JsResult {
    let cue = cx.state::<Cue>()?;
    match field(&cue).get() {
        Some(value) => Ok(value.into()),
        None => cx.new_string("auto"),
    }
}

pub(super) struct Cue {
    /// The associated document, even when another window calls getCueAsHTML.
    document: Value,
    pub(super) track: Cell<Value>,
    pub(super) id: RefCell<JsString>,
    pub(super) start: Cell<f64>,
    pub(super) end: Cell<f64>,
    pub(super) pause: Cell<bool>,
    region: Cell<Value>,
    vertical: Keyword,
    snap: Cell<bool>,
    line: Cell<Option<f64>>,
    line_align: Keyword,
    position: Cell<Option<f64>>,
    position_align: Keyword,
    size: Cell<f64>,
    align: Keyword,
    pub(super) text: RefCell<JsString>,
}

impl State for Cue {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.document);
        tracer.value(self.track.get());
        tracer.value(self.region.get());
        tracer.add_bytes(size_of::<Self>() + (self.id.borrow().len() + self.text.borrow().len()) * 2);
    }
}

/// An end time may be unbounded. A start time is always finite.
fn end_time(cx: &mut Cx, time: f64) -> JsResult<f64> {
    if time.is_nan() || time == f64::NEG_INFINITY {
        return cx.type_error("Invalid cue end time");
    }
    Ok(time)
}

fn set_time(cx: &mut Cx, end: bool) -> JsResult {
    let time = if end {
        let value = cx.vm.to_number(cx.arg(0))?;
        end_time(cx, value)?
    } else {
        cx.double(0)?
    };
    let cue = cx.state::<Cue>()?;
    let field = if end { &cue.end } else { &cue.start };
    if field.replace(time) != time {
        cues::retime(cx, &cue);
    }
    Ok(Value::Undefined)
}

pub const CUE: Interface = interface("TextTrackCue").extends("EventTarget").members(&[
    Get("track", |cx| Ok(cx.state::<Cue>()?.track.get())),
    Attr(
        "id",
        |cx| {
            let cue = cx.state::<Cue>()?;
            Ok(cx.vm.new_js_string(cue.id.borrow().clone()))
        },
        |cx| {
            let id = cx.vm.to_js_string(cx.arg(0))?;
            cx.state::<Cue>()?.id.replace(id);
            Ok(Value::Undefined)
        },
    ),
    Attr("startTime", |cx| Ok(cx.state::<Cue>()?.start.get().into()), |cx| set_time(cx, false)),
    Attr("endTime", |cx| Ok(cx.state::<Cue>()?.end.get().into()), |cx| set_time(cx, true)),
    Attr(
        "pauseOnExit",
        |cx| Ok(cx.state::<Cue>()?.pause.get().into()),
        |cx| {
            cx.state::<Cue>()?.pause.set(cx.bool(0));
            Ok(Value::Undefined)
        },
    ),
    Handler("onenter"),
    Handler("onexit"),
]);

fn new_cue(cx: &mut Cx) -> JsResult {
    let (start, end) = (cx.double(0)?, cx.vm.to_number(cx.arg(1))?);
    let text = cx.vm.to_js_string(cx.arg(2))?;
    let end = end_time(cx, end)?;
    let document = cx.wrap(cx.window().document.get())?;
    cx.construct(Cue::new(document, start, end, text, webvtt::Settings::default()))
}

impl Cue {
    pub(super) fn caption_region(
        &self,
        cx: &Cx,
        node: NodeId,
        subscriptions: &mut Vec<Subscription>,
    ) -> Option<webvtt::CaptionRegion> {
        let object = self.region.get();
        let identity = object.as_object()?.to_bits();
        let region = cx.state_of::<Region>(object)?;
        region.subscribe(node, subscriptions);
        Some(webvtt::CaptionRegion {
            identity,
            width: region.width.get(),
            lines: region.lines.get(),
            region_anchor: [region.region_x.get(), region.region_y.get()],
            viewport_anchor: [region.viewport_x.get(), region.viewport_y.get()],
        })
    }

    pub(super) fn settings(&self) -> webvtt::Settings {
        webvtt::Settings {
            region: None,
            vertical: self.vertical.value.get(),
            snap_to_lines: self.snap.get(),
            line: self.line.get(),
            line_align: self.line_align.value.get(),
            position: self.position.get(),
            position_align: self.position_align.value.get(),
            size: self.size.get(),
            align: self.align.value.get(),
        }
    }

    fn redraw(&self, cx: &mut Cx) {
        if let Some(track) = cx.state_of::<super::Track>(self.track.get())
            && track.mode.get() == "showing"
        {
            super::timeline::redraw(cx, &track);
        }
    }

    fn new(document: Value, start: f64, end: f64, text: JsString, settings: webvtt::Settings) -> Self {
        Self {
            document,
            track: Cell::new(Value::Null),
            id: RefCell::new(JsString::empty()),
            start: Cell::new(start),
            end: Cell::new(end),
            pause: Cell::new(false),
            region: Cell::new(Value::Null),
            vertical: Keyword::new(&["", "rl", "lr"], settings.vertical),
            snap: Cell::new(settings.snap_to_lines),
            line: Cell::new(settings.line),
            line_align: Keyword::new(&["start", "center", "end"], settings.line_align),
            position: Cell::new(settings.position),
            position_align: Keyword::new(
                &["auto", "line-left", "center", "line-right"],
                settings.position_align,
            ),
            size: Cell::new(settings.size),
            align: Keyword::new(&["center", "start", "end", "left", "right"], settings.align),
            text: RefCell::new(text),
        }
    }

    pub(super) fn from_file(document: Value, source: webvtt::Cue, regions: &[Value]) -> Self {
        let region = source.settings.region.and_then(|i| regions.get(i));
        let text = JsString::from(source.text.as_str());
        let cue = Self::new(document, source.start, source.end, text, source.settings);
        cue.id.replace(JsString::from(source.id.as_str()));
        cue.region.set(region.copied().unwrap_or(Value::Null));
        cue
    }
}

fn as_html(cx: &mut Cx) -> JsResult {
    let cue = cx.state::<Cue>()?;
    let Some(owner) = cx.node_of(cue.document) else { return cx.type_error("Missing document") };
    let text = cue.text.borrow().to_string();
    let fragment = {
        let mut document = cx.world.document.borrow_mut();
        let fragment = spook_html::parse_cue_text(&mut document, owner, &text);
        if text.is_empty() {
            let outer = document.set_current(owner);
            let empty = document.create_text("");
            document.set_current(outer);
            document.append(fragment, empty);
        }
        fragment
    };
    cx.wrap(fragment)
}

pub const VTT_CUE: Interface =
    interface("VTTCue").extends("TextTrackCue").constructor(3, new_cue).members(&[
        Attr(
            "region",
            |cx| Ok(cx.state::<Cue>()?.region.get()),
            |cx| {
                let region = cx.arg(0);
                if !region.is_nullish() && !cx.is(region, "VTTRegion") {
                    return cx.type_error("Expected a VTTRegion or null");
                }
                let cue = cx.state::<Cue>()?;
                let region = if region.is_nullish() { Value::Null } else { region };
                if cue.region.replace(region) != region {
                    cue.redraw(cx);
                }
                Ok(Value::Undefined)
            },
        ),
        Attr("vertical", |cx| cx.state::<Cue>()?.vertical.get(cx), |cx| cx.state::<Cue>()?.vertical.set(cx)),
        Attr(
            "snapToLines",
            |cx| Ok(cx.state::<Cue>()?.snap.get().into()),
            |cx| {
                let cue = cx.state::<Cue>()?;
                let snap = cx.bool(0);
                if cue.snap.replace(snap) != snap {
                    cue.redraw(cx);
                }
                Ok(Value::Undefined)
            },
        ),
        Attr("line", |cx| auto(cx, |cue| &cue.line), |cx| set_auto(cx, |cue| &cue.line, false)),
        Attr(
            "lineAlign",
            |cx| cx.state::<Cue>()?.line_align.get(cx),
            |cx| cx.state::<Cue>()?.line_align.set(cx),
        ),
        Attr("position", |cx| auto(cx, |cue| &cue.position), |cx| set_auto(cx, |cue| &cue.position, true)),
        Attr(
            "positionAlign",
            |cx| cx.state::<Cue>()?.position_align.get(cx),
            |cx| cx.state::<Cue>()?.position_align.set(cx),
        ),
        Attr(
            "size",
            |cx| Ok(cx.state::<Cue>()?.size.get().into()),
            |cx| {
                let size = percentage(cx)?;
                let cue = cx.state::<Cue>()?;
                if cue.size.replace(size) != size {
                    cue.redraw(cx);
                }
                Ok(Value::Undefined)
            },
        ),
        Attr("align", |cx| cx.state::<Cue>()?.align.get(cx), |cx| cx.state::<Cue>()?.align.set(cx)),
        Attr(
            "text",
            |cx| {
                let cue = cx.state::<Cue>()?;
                Ok(cx.vm.new_js_string(cue.text.borrow().clone()))
            },
            |cx| {
                let text = cx.vm.to_js_string(cx.arg(0))?;
                let cue = cx.state::<Cue>()?;
                cue.text.replace(text);
                cue.redraw(cx);
                Ok(Value::Undefined)
            },
        ),
        Method("getCueAsHTML", 0, as_html),
    ]);

/// Owned by one displayed sample. Neither end roots a JS object.
pub(super) struct Subscription {
    region: Weak<Region>,
    node: NodeId,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(region) = self.region.upgrade() {
            region.viewers.borrow_mut().remove(&self.node);
        }
    }
}

pub(super) struct Region {
    viewers: RefCell<BTreeSet<NodeId>>,
    id: RefCell<JsString>,
    width: Cell<f64>,
    lines: Cell<u32>,
    region_x: Cell<f64>,
    region_y: Cell<f64>,
    viewport_x: Cell<f64>,
    viewport_y: Cell<f64>,
    scroll: Keyword,
}

impl State for Region {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.add_bytes(size_of::<Self>() + self.id.borrow().len() * 2);
        tracer.add_bytes(self.viewers.borrow().len() * size_of::<NodeId>());
    }
}

impl From<webvtt::Region> for Region {
    fn from(source: webvtt::Region) -> Self {
        Self {
            viewers: RefCell::default(),
            id: RefCell::new(JsString::from(source.id.as_str())),
            width: Cell::new(source.width),
            lines: Cell::new(source.lines),
            region_x: Cell::new(source.region_anchor[0]),
            region_y: Cell::new(source.region_anchor[1]),
            viewport_x: Cell::new(source.viewport_anchor[0]),
            viewport_y: Cell::new(source.viewport_anchor[1]),
            scroll: Keyword::new(&["", "up"], source.scroll),
        }
    }
}

impl Region {
    fn subscribe(self: &Rc<Self>, node: NodeId, subscriptions: &mut Vec<Subscription>) {
        if self.viewers.borrow_mut().insert(node) {
            subscriptions.push(Subscription { region: Rc::downgrade(self), node });
        }
    }

    fn redraw(&self, cx: &mut Cx) {
        // Queueing can allocate and collect another viewer's timeline.
        let nodes: Vec<_> = self.viewers.borrow().iter().copied().collect();
        for node in nodes {
            super::timeline::redraw_video(cx, node);
        }
    }
}

fn set_region(cx: &mut Cx, field: fn(&Region) -> &Cell<f64>) -> JsResult {
    let number = percentage(cx)?;
    let region = cx.state::<Region>()?;
    if field(&region).replace(number) != number {
        region.redraw(cx);
    }
    Ok(Value::Undefined)
}

pub const REGION: Interface = interface("VTTRegion")
    .constructor(0, |cx| cx.construct(Region::from(webvtt::Region::default())))
    .members(&[
        Attr(
            "id",
            |cx| {
                let region = cx.state::<Region>()?;
                Ok(cx.vm.new_js_string(region.id.borrow().clone()))
            },
            |cx| {
                let id = cx.vm.to_js_string(cx.arg(0))?;
                cx.state::<Region>()?.id.replace(id);
                Ok(Value::Undefined)
            },
        ),
        Attr("width", |cx| Ok(cx.state::<Region>()?.width.get().into()), |cx| set_region(cx, |r| &r.width)),
        Attr(
            "lines",
            |cx| Ok(cx.state::<Region>()?.lines.get().into()),
            |cx| {
                let lines = cx.ulong(0)?;
                let region = cx.state::<Region>()?;
                if region.lines.replace(lines) != lines {
                    region.redraw(cx);
                }
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "regionAnchorX",
            |cx| Ok(cx.state::<Region>()?.region_x.get().into()),
            |cx| set_region(cx, |r| &r.region_x),
        ),
        Attr(
            "regionAnchorY",
            |cx| Ok(cx.state::<Region>()?.region_y.get().into()),
            |cx| set_region(cx, |r| &r.region_y),
        ),
        Attr(
            "viewportAnchorX",
            |cx| Ok(cx.state::<Region>()?.viewport_x.get().into()),
            |cx| set_region(cx, |r| &r.viewport_x),
        ),
        Attr(
            "viewportAnchorY",
            |cx| Ok(cx.state::<Region>()?.viewport_y.get().into()),
            |cx| set_region(cx, |r| &r.viewport_y),
        ),
        Attr("scroll", |cx| cx.state::<Region>()?.scroll.get(cx), |cx| cx.state::<Region>()?.scroll.set(cx)),
    ]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_viewers_follow_live_samples_under_churn() {
        let regions = [(); 8].map(|_| Rc::new(Region::from(webvtt::Region::default())));
        let mut samples: Vec<_> = (0..128).map(|_| Vec::new()).collect();
        for generation in 0..64_u64 {
            for (index, sample) in samples.iter_mut().enumerate() {
                sample.clear();
                let node = NodeId::from_bits((generation << 32) | index as u64);
                let region = &regions[(generation as usize + index) % regions.len()];
                for _ in 0..webvtt::MAX_CAPTION_ROWS {
                    region.subscribe(node, sample);
                }
                assert_eq!(sample.len(), 1);
            }
            for region in &regions {
                assert_eq!(region.viewers.borrow().len(), 16);
            }
        }
        drop(samples);
        for region in regions {
            assert!(region.viewers.borrow().is_empty());
        }
    }

    #[test]
    fn a_live_sample_does_not_keep_a_discarded_region_alive() {
        let mut sample = Vec::new();
        let region = Rc::new(Region::from(webvtt::Region::default()));
        region.subscribe(NodeId::from_bits(1), &mut sample);
        drop(region);
        assert!(sample[0].region.upgrade().is_none());
    }
}
