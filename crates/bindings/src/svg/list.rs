//! Lists that show attributes:
//! <https://svgwg.org/svg2-draft/types.html#ListInterfaces>

use super::animated::attribute_text;
use super::values::{self, Transform, product};
use super::{Data, Home, Side, home, make, put, raw, read, set_home};
use crate::dom::mutation;
use crate::html::custom_elements;
use crate::webidl::Member::{self, ArrayLike, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::svg::{leading_number, numbers};
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListKind {
    Numbers,
    Lengths(Side),
    Points,
    Transforms,
    /// With what is between them.
    Words(&'static str),
}

pub struct List {
    pub element: Value,
    pub kind: ListKind,
    attribute: &'static str,
    fixed: bool,
    items: RefCell<Vec<Value>>,
    /// The document's version and the attribute when the items were made.
    seen: RefCell<Option<Option<String>>>,
    version: Cell<Option<(u64, u64)>>,
}

impl State for List {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
        self.items.borrow().iter().for_each(|item| tracer.value(*item));
    }
}

impl ListKind {
    pub fn side(self) -> Side {
        if let Self::Lengths(side) = self { side } else { Side::Both }
    }

    fn interface(self) -> &'static str {
        match self {
            Self::Numbers => "SVGNumberList",
            Self::Lengths(_) => "SVGLengthList",
            Self::Points => "SVGPointList",
            Self::Transforms => "SVGTransformList",
            Self::Words(_) => "SVGStringList",
        }
    }

    /// The items that an attribute has, or none if one of them is wrong.
    fn parse(self, text: &str) -> Vec<Data> {
        match self {
            Self::Numbers => numbers(text).unwrap_or_default().into_iter().map(Data::Number).collect(),
            Self::Lengths(_) => {
                let words = text.split([' ', '\t', '\n', '\r', '\x0c', ',']).filter(|word| !word.is_empty());
                words.map(values::length).collect::<Option<_>>().unwrap_or_default()
            }
            Self::Points => points(text).unwrap_or_default(),
            Self::Transforms => Transform::parse(text).into_iter().map(Data::Transform).collect(),
            Self::Words(separator) => {
                let word = |word: &str| Data::Word(word.trim_ascii().into());
                match separator {
                    " " => text.split_ascii_whitespace().map(word).collect(),
                    // Nothing between two of them counts as well.
                    _ => text.split(',').map(word).collect(),
                }
            }
        }
    }

    fn holds(self, data: &Data) -> bool {
        matches!(
            (self, data),
            (Self::Numbers, Data::Number(_))
                | (Self::Lengths(_), Data::Length(..))
                | (Self::Points, Data::Point(_))
                | (Self::Transforms, Data::Transform(_))
                | (Self::Words(_), Data::Word(_))
        )
    }
}

/// Points. A coordinate without another does not count.
fn points(text: &str) -> Option<Vec<Data>> {
    let mut points = Vec::new();
    let (mut rest, mut first) = (text.trim_ascii(), None);
    while !rest.is_empty() {
        let (number, after) = leading_number(rest)?;
        rest = after.trim_ascii_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_ascii_start();
        match first.take() {
            None => first = Some(number),
            Some(x) => points.push(Data::Point([f64::from(x), f64::from(number)])),
        }
    }
    Some(points)
}

pub fn create(cx: &mut Cx, element: Value, attribute: &'static str, kind: ListKind, fixed: bool) -> JsResult {
    let list = List {
        element,
        kind,
        attribute,
        fixed,
        items: RefCell::default(),
        seen: RefCell::default(),
        version: Cell::new(None),
    };
    cx.create(kind.interface(), list)
}

/// A member of an element that is such a list.
pub fn member(
    cx: &mut Cx,
    name: &'static str,
    attribute: &'static str,
    kind: ListKind,
    fixed: bool,
) -> JsResult {
    cx.cached(name, |cx| create(cx, cx.this, attribute, kind, fixed))
}

/// Gives a list the items of its attribute, and keeps their objects:
/// <https://svgwg.org/svg2-draft/types.html#TermSynchronizeList>
pub fn sync(cx: &mut Cx, object: Value) -> JsResult<Rc<List>> {
    let Some(list) = cx.state_of::<List>(object) else { return cx.type_error("Illegal invocation") };
    let version = {
        let document = cx.world.document.borrow();
        (document.version(), document.animation_version())
    };
    if list.version.replace(Some(version)) == Some(version) {
        return Ok(list);
    }
    let Some(element) = cx.node_of(list.element) else { return Ok(list) };
    let text = attribute_text(cx, element, list.attribute, list.fixed);
    if list.seen.borrow().as_ref() == Some(&text) {
        return Ok(list);
    }
    let new = text.as_deref().map(|text| list.kind.parse(text)).unwrap_or_default();
    *list.seen.borrow_mut() = Some(text);
    let gone = {
        let mut items = list.items.borrow_mut();
        let count = items.len().min(new.len());
        items.split_off(count)
    };
    gone.into_iter().for_each(|item| set_home(cx, item, Home::default()));
    let is_words = matches!(list.kind, ListKind::Words(_));
    for (index, data) in new.into_iter().enumerate() {
        let known = list.items.borrow().get(index).copied();
        if let (Some(item), false) = (known, is_words) {
            put(cx, item, data);
            continue;
        }
        let item = make(cx, data, Home { owner: object, fixed: list.fixed })?;
        let mut items = list.items.borrow_mut();
        match items.get_mut(index) {
            Some(place) => *place = item,
            None => items.push(item),
        }
    }
    Ok(list)
}

/// Writes the attribute after an item changed.
pub fn save(cx: &mut Cx, object: Value) -> JsResult<()> {
    let Some(list) = cx.state_of::<List>(object) else { return Ok(()) };
    let mut texts = Vec::with_capacity(list.items.borrow().len());
    for item in list.items.borrow().iter() {
        texts.push(match item {
            Value::String(_) => cx.text(*item)?,
            item => raw(cx, *item).map(|data| data.text()).unwrap_or_default(),
        });
    }
    let text = texts.join(if let ListKind::Words(separator) = list.kind { separator } else { " " });
    // The items are those of the new value already.
    *list.seen.borrow_mut() = Some(Some(text.clone()));
    if let Some(element) = cx.node_of(list.element) {
        mutation::set_attr(cx, element, list.attribute, &text);
    }
    Ok(())
}

/// The item that an argument gives, or a copy if it is in a list already.
fn new_item(cx: &mut Cx, kind: ListKind, item: Value) -> JsResult {
    if matches!(kind, ListKind::Words(_)) {
        let text = cx.text(item)?;
        return cx.new_string(&text);
    }
    let is_changeable = kind != ListKind::Points || cx.is(item, "DOMPoint");
    if !raw(cx, item).is_some_and(|data| kind.holds(&data) && is_changeable) {
        return cx.type_error("The item has another type");
    }
    if home(cx, item).unwrap_or_default().owner.is_undefined() {
        return Ok(item);
    }
    let data = read(cx, item)?;
    make(cx, data, Home::default())
}

fn this_list(cx: &mut Cx) -> JsResult<Rc<List>> {
    sync(cx, cx.this)
}

/// This list, if it can be changed.
fn changeable(cx: &mut Cx) -> JsResult<Rc<List>> {
    let list = this_list(cx)?;
    Home { owner: cx.this, fixed: list.fixed }.check(cx)?;
    Ok(list)
}

fn check_index(cx: &mut Cx, list: &List, index: usize) -> JsResult<()> {
    if index >= list.items.borrow().len() {
        return cx.throw("IndexSizeError", "There is no such item");
    }
    Ok(())
}

/// Puts an item that belongs nowhere into the list. `replaces` is how many go.
fn place(cx: &mut Cx, list: &List, item: Value, index: usize, replaces: usize) -> JsResult {
    set_home(cx, item, Home { owner: cx.this, fixed: false });
    let gone: Vec<Value> = list.items.borrow_mut().splice(index..index + replaces, [item]).collect();
    gone.into_iter().for_each(|item| set_home(cx, item, Home::default()));
    save(cx, cx.this)?;
    Ok(item)
}

fn clear(cx: &mut Cx, list: &List) {
    let gone = list.items.take();
    gone.into_iter().for_each(|item| set_home(cx, item, Home::default()));
}

fn kind_of(cx: &mut Cx) -> JsResult<ListKind> {
    Ok(cx.state::<List>()?.kind)
}

fn count(cx: &mut Cx) -> JsResult {
    Ok((this_list(cx)?.items.borrow().len() as f64).into())
}

fn replace(cx: &mut Cx, item: Value, index: usize) -> JsResult {
    let list = changeable(cx)?;
    check_index(cx, &list, index)?;
    let item = new_item(cx, list.kind, item)?;
    place(cx, &list, item, index, 1)
}

const MEMBERS: &[Member] = &[
    Get("length", count),
    Get("numberOfItems", count),
    Method("clear", 0, |cx| {
        let list = changeable(cx)?;
        clear(cx, &list);
        save(cx, cx.this)?;
        Ok(Value::Undefined)
    }),
    Method("initialize", 1, |cx| {
        let kind = kind_of(cx)?;
        let item = new_item(cx, kind, cx.arg(0))?;
        let list = changeable(cx)?;
        clear(cx, &list);
        place(cx, &list, item, 0, 0)
    }),
    Method("getItem", 1, |cx| {
        let index = cx.ulong(0)? as usize;
        let list = this_list(cx)?;
        check_index(cx, &list, index)?;
        let item = list.items.borrow()[index];
        Ok(item)
    }),
    Method("insertItemBefore", 2, |cx| {
        let kind = kind_of(cx)?;
        let (item, index) = (new_item(cx, kind, cx.arg(0))?, cx.ulong(1)? as usize);
        let list = changeable(cx)?;
        let index = index.min(list.items.borrow().len());
        place(cx, &list, item, index, 0)
    }),
    Method("replaceItem", 2, |cx| {
        let kind = kind_of(cx)?;
        // The type of both counts before anything else.
        let (item, index) = (cx.arg(0), cx.ulong(1)? as usize);
        new_item(cx, kind, item)?;
        replace(cx, item, index)
    }),
    Method("removeItem", 1, |cx| {
        let index = cx.ulong(0)? as usize;
        let list = changeable(cx)?;
        check_index(cx, &list, index)?;
        let item = list.items.borrow_mut().remove(index);
        set_home(cx, item, Home::default());
        save(cx, cx.this)?;
        Ok(item)
    }),
    Method("appendItem", 1, |cx| {
        let kind = kind_of(cx)?;
        let item = new_item(cx, kind, cx.arg(0))?;
        let list = changeable(cx)?;
        let end = list.items.borrow().len();
        place(cx, &list, item, end, 0)
    }),
    ArrayLike,
];

const fn list(name: &'static str) -> Interface {
    interface(name).class(|| Rc::new(Indexed)).mixins(&[MEMBERS])
}

pub const NUMBER_LIST: Interface = list("SVGNumberList");
pub const LENGTH_LIST: Interface = list("SVGLengthList");
pub const POINT_LIST: Interface = list("SVGPointList");
pub const STRING_LIST: Interface = list("SVGStringList");
pub const TRANSFORM_LIST: Interface = list("SVGTransformList").members(&[
    Method("createSVGTransformFromMatrix", 0, |cx| {
        let data = values::from_argument(cx)?;
        make(cx, data, Home::default())
    }),
    Method("consolidate", 0, |cx| {
        let list = changeable(cx)?;
        let items = list.items.borrow().clone();
        let transforms: Vec<Transform> = items
            .iter()
            .filter_map(|item| match raw(cx, *item) {
                Some(Data::Transform(transform)) => Some(transform),
                _ => None,
            })
            .collect();
        if transforms.is_empty() {
            return Ok(Value::Null);
        }
        let transform = Data::Transform(Transform::from_matrix(product(&transforms)));
        let item = make(cx, transform, Home::default())?;
        clear(cx, &list);
        place(cx, &list, item, 0, 0)
    }),
]);

struct Indexed;

fn with_list<T>(
    vm: &mut Vm,
    object: ObjectId,
    run: impl FnOnce(&mut Cx) -> JsResult<T>,
) -> JsResult<Option<T>> {
    let Some(world) = world_of(vm) else { return Ok(None) };
    let mut cx = Cx::new(vm, &world);
    cx.this = object.into();
    run(&mut cx).map(Some)
}

impl HostClass for Indexed {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let item =
            with_list(vm, object, |cx| Ok(this_list(cx)?.items.borrow().get(index as usize).copied()))?;
        Ok(item.flatten().map(|item| (item, Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        with_list(vm, object, |cx| {
            custom_elements::enter(cx);
            let result = kind_of(cx).and_then(|kind| {
                new_item(cx, kind, value)?;
                replace(cx, value, index as usize)
            });
            custom_elements::leave(cx);
            result.map(|_| true)
        })
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let count = with_list(vm, object, |cx| Ok(this_list(cx)?.items.borrow().len() as u32))?;
        Ok((0..count.unwrap_or(0)).map(PropertyKey::Index).collect())
    }
}
