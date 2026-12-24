//! The objects that AppKit asks. All that they do is to turn what comes from
//! AppKit into a [`Value`], and what [`Outline`] answers into objects.
//!
//! This is the one place here that needs unsafe code: `objc2` has no other way
//! to declare a class. No pointer is kept anywhere, and everything that comes
//! from AppKit is looked at before it is taken for something.
//!
//! Elements answer to the older names of attributes as well as to the newer
//! methods, as VoiceOver uses both. They are no `NSAccessibilityElement`,
//! which has answers of its own that get in the way.
#![allow(unsafe_code)]

use super::answers::{Marker, Outline, Value};
use super::system::{Desk, desk};
use crate::accessible::Ask;
use crate::accessible::scene::Key;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, NSObjectProtocol, Sel};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibilityActionDescription, NSAccessibilityPostNotification,
    NSAccessibilityPostNotificationWithUserInfo, NSAccessibilityRoleDescription, NSView, NSWindow,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSNumber, NSObject, NSPoint, NSRange, NSRect, NSSize,
    NSString, NSURL, NSValue,
};
use spook_engine::accessibility::{Id, Spot};
use std::cell::Cell;
use std::ffi::{CString, c_void};
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};

type Object = Retained<AnyObject>;

pub struct State {
    key: Key,
    desk: Weak<Desk>,
    is_gone: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "SpookAccessibilityElement"]
    #[ivars = State]
    pub struct Element;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Element {}

    // SAFETY: All of these have the types that <AppKit/NSAccessibility.h> and
    // <AppKit/NSAccessibilityProtocols.h> declare.
    impl Element {
        #[unsafe(method_id(accessibilityAttributeNames))]
        fn names(&self) -> Retained<NSArray<NSString>> {
            strings(self.with(|outline, key| outline.names(key)).unwrap_or_default())
        }

        #[unsafe(method_id(accessibilityAttributeValue:))]
        fn attribute(&self, name: &NSString) -> Option<Object> {
            self.get(&name.to_string())
        }

        #[unsafe(method_id(accessibilityParameterizedAttributeNames))]
        fn questions(&self) -> Retained<NSArray<NSString>> {
            strings(self.with(|outline, key| outline.questions(key)).unwrap_or_default())
        }

        #[unsafe(method_id(accessibilityAttributeValue:forParameter:))]
        fn answer(&self, name: &NSString, given: Option<&AnyObject>) -> Option<Object> {
            given.and_then(|given| self.ask(&name.to_string(), given))
        }

        #[unsafe(method(accessibilityIsAttributeSettable:))]
        fn can_set(&self, name: &NSString) -> bool {
            self.with(|outline, key| outline.can_set(key, &name.to_string())).unwrap_or(false)
        }

        #[unsafe(method(accessibilitySetValue:forAttribute:))]
        fn set(&self, value: Option<&AnyObject>, name: &NSString) {
            let Some(value) = value.and_then(|value| self.read(value)) else { return };
            self.set_value(&name.to_string(), value);
        }

        #[unsafe(method_id(accessibilityActionNames))]
        fn actions(&self) -> Retained<NSArray<NSString>> {
            strings(self.with(|outline, key| outline.actions(key)).unwrap_or_default())
        }

        #[unsafe(method_id(accessibilityActionDescription:))]
        fn describe(&self, name: &NSString) -> Option<Retained<NSString>> {
            NSAccessibilityActionDescription(name)
        }

        #[unsafe(method(accessibilityPerformAction:))]
        fn act(&self, name: &NSString) {
            self.perform(&name.to_string());
        }

        #[unsafe(method(accessibilityIsIgnored))]
        fn is_ignored(&self) -> bool {
            !self.is_there()
        }

        // Without this, AppKit goes down from the window for every question.
        #[unsafe(method(accessibilityShouldUseUniqueId))]
        fn has_unique_id(&self) -> bool {
            self.is_there()
        }

        #[unsafe(method(accessibilityNotifiesWhenDestroyed))]
        fn tells_when_gone(&self) -> bool {
            true
        }

        #[unsafe(method(shouldGroupAccessibilityChildren))]
        fn groups_children(&self) -> bool {
            false
        }

        #[unsafe(method_id(accessibilityHitTest:))]
        fn hit(&self, point: NSPoint) -> Option<Object> {
            self.place().and_then(|(desk, window)| hit(&desk, window, point))
        }

        #[unsafe(method_id(accessibilityFocusedUIElement))]
        fn focus(&self) -> Option<Object> {
            self.ivars().desk.upgrade().and_then(|desk| focus(&desk))
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_element(&self) -> bool {
            self.is_there()
        }

        #[unsafe(method_id(accessibilityRole))]
        fn role(&self) -> Option<Object> {
            self.get("AXRole")
        }

        #[unsafe(method_id(accessibilitySubrole))]
        fn subrole(&self) -> Option<Object> {
            self.get("AXSubrole")
        }

        #[unsafe(method_id(accessibilityRoleDescription))]
        fn role_description(&self) -> Option<Object> {
            self.get("AXRoleDescription")
        }

        #[unsafe(method_id(accessibilityTitle))]
        fn title(&self) -> Option<Object> {
            self.get("AXTitle")
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn label(&self) -> Option<Object> {
            self.get("AXDescription")
        }

        #[unsafe(method_id(accessibilityHelp))]
        fn help(&self) -> Option<Object> {
            self.get("AXHelp")
        }

        #[unsafe(method_id(accessibilityValue))]
        fn value(&self) -> Option<Object> {
            self.get("AXValue")
        }

        #[unsafe(method_id(accessibilityValueDescription))]
        fn value_description(&self) -> Option<Object> {
            self.get("AXValueDescription")
        }

        #[unsafe(method_id(accessibilityPlaceholderValue))]
        fn placeholder(&self) -> Option<Object> {
            self.get("AXPlaceholderValue")
        }

        #[unsafe(method_id(accessibilityMinValue))]
        fn least(&self) -> Option<Object> {
            self.get("AXMinValue")
        }

        #[unsafe(method_id(accessibilityMaxValue))]
        fn most(&self) -> Option<Object> {
            self.get("AXMaxValue")
        }

        #[unsafe(method_id(accessibilityURL))]
        fn address(&self) -> Option<Object> {
            self.get("AXURL")
        }

        #[unsafe(method_id(accessibilityIdentifier))]
        fn identifier(&self) -> Option<Object> {
            self.get("AXDOMIdentifier")
        }

        #[unsafe(method_id(accessibilityParent))]
        fn parent(&self) -> Option<Object> {
            self.get("AXParent")
        }

        #[unsafe(method_id(accessibilityWindow))]
        fn window(&self) -> Option<Object> {
            self.get("AXWindow")
        }

        #[unsafe(method_id(accessibilityTopLevelUIElement))]
        fn top(&self) -> Option<Object> {
            self.get("AXTopLevelUIElement")
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn children(&self) -> Option<Object> {
            self.get("AXChildren")
        }

        #[unsafe(method_id(accessibilityChildrenInNavigationOrder))]
        fn children_in_order(&self) -> Option<Object> {
            self.get("AXChildren")
        }

        #[unsafe(method_id(accessibilityVisibleChildren))]
        fn visible_children(&self) -> Option<Object> {
            self.get("AXChildren")
        }

        #[unsafe(method_id(accessibilitySelectedChildren))]
        fn selected_children(&self) -> Option<Object> {
            self.get("AXSelectedChildren")
        }

        #[unsafe(method_id(accessibilityRows))]
        fn rows(&self) -> Option<Object> {
            self.get("AXRows")
        }

        #[unsafe(method_id(accessibilityTabs))]
        fn tabs(&self) -> Option<Object> {
            self.get("AXTabs")
        }

        #[unsafe(method_id(accessibilitySelectedText))]
        fn selected_text(&self) -> Option<Object> {
            self.get("AXSelectedText")
        }

        #[unsafe(method(accessibilityFrame))]
        fn frame(&self) -> NSRect {
            let area = self.with(|outline, key| outline.0.area(key)).flatten();
            let place = self.place().and_then(|(desk, window)| desk.view(window));
            area.map_or(NSRect::ZERO, |area| on_screen(place.as_deref(), area))
        }

        #[unsafe(method(isAccessibilityFocused))]
        fn is_focused(&self) -> bool {
            self.is("AXFocused")
        }

        #[unsafe(method(isAccessibilityEnabled))]
        fn is_enabled(&self) -> bool {
            self.is("AXEnabled")
        }

        #[unsafe(method(isAccessibilitySelected))]
        fn is_selected(&self) -> bool {
            self.is("AXSelected")
        }

        #[unsafe(method(isAccessibilityExpanded))]
        fn is_expanded(&self) -> bool {
            self.is("AXExpanded")
        }

        #[unsafe(method(isAccessibilityModal))]
        fn is_modal(&self) -> bool {
            self.is("AXModal")
        }

        #[unsafe(method(setAccessibilityFocused:))]
        fn set_focused(&self, is_focused: bool) {
            self.set_value("AXFocused", Value::Flag(is_focused));
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn press(&self) -> bool {
            self.perform("AXPress")
        }

        #[unsafe(method(accessibilityPerformIncrement))]
        fn increment(&self) -> bool {
            self.perform("AXIncrement")
        }

        #[unsafe(method(accessibilityPerformDecrement))]
        fn decrement(&self) -> bool {
            self.perform("AXDecrement")
        }
    }
);

impl Element {
    pub fn new(key: Key, desk: &Rc<Desk>) -> Retained<Self> {
        let state = State { key, desk: Rc::downgrade(desk), is_gone: Cell::new(false) };
        let new = Self::alloc().set_ivars(state);
        // SAFETY: This is how objects are made that NSObject is the parent of.
        unsafe { msg_send![super(new), init] }
    }

    /// Asks the scene, unless this is not there any more.
    fn with<T>(&self, run: impl FnOnce(Outline, Key) -> T) -> Option<T> {
        let state = self.ivars();
        let desk = state.desk.upgrade().filter(|_| !state.is_gone.get())?;
        let scene = desk.scene.borrow();
        scene.exists(state.key).then(|| run(Outline(&scene), state.key))
    }

    fn is_there(&self) -> bool {
        self.with(|_, _| ()).is_some()
    }

    fn place(&self) -> Option<(Rc<Desk>, u64)> {
        let window = self.with(|outline, key| outline.0.window_of(key).map(|window| window.id))??;
        Some((self.ivars().desk.upgrade()?, window))
    }

    fn get(&self, name: &str) -> Option<Object> {
        let value = self.with(|outline, key| outline.attribute(key, name))?;
        if value.is_none() && name == "AXRoleDescription" {
            let kind = self.with(|outline, key| outline.kind(key))?;
            let [role, subrole] = [kind.0, kind.1].map(NSString::from_str);
            let subrole = Some(&*subrole).filter(|subrole| !subrole.is_empty());
            return NSAccessibilityRoleDescription(&role, subrole).map(object);
        }
        self.write(value?)
    }

    fn ask(&self, name: &str, given: &AnyObject) -> Option<Object> {
        let given = self.read(given)?;
        let answer = self.with(|outline, key| outline.answer(key, name, given))??;
        self.write(answer)
    }

    fn is(&self, name: &str) -> bool {
        self.with(|outline, key| outline.attribute(key, name)).flatten() == Some(Value::Flag(true))
    }

    fn set_value(&self, name: &str, value: Value) {
        let act = self.with(|outline, key| outline.set(key, name, value)).flatten();
        if let (Some(act), Some(desk), Key::Node(surface, id)) =
            (act, self.ivars().desk.upgrade(), self.ivars().key)
        {
            desk.ask(Ask::Do(surface, id, act));
        }
    }

    fn perform(&self, name: &str) -> bool {
        let act = self.with(|outline, key| {
            outline.actions(key).contains(&name).then(|| outline.action(key, name)).flatten()
        });
        let (Some(act), Some(desk), Key::Node(surface, id)) =
            (act.flatten(), self.ivars().desk.upgrade(), self.ivars().key)
        else {
            return false;
        };
        desk.ask(Ask::Do(surface, id, act));
        true
    }

    /// Lets go of what AppKit knows about this, which it does not do by itself.
    pub fn retire(&self) {
        #[link(name = "AppKit", kind = "framework")]
        unsafe extern "C-unwind" {
            fn NSAccessibilityUnregisterUniqueIdForUIElement(element: &AnyObject);
        }
        post(self, "AXUIElementDestroyed");
        self.ivars().is_gone.set(true);
        // SAFETY: It takes any object that can have such an id, and does nothing
        // if this has none.
        unsafe { NSAccessibilityUnregisterUniqueIdForUIElement(self) };
    }

    /// Makes the object that stands for an answer.
    fn write(&self, value: Value) -> Option<Object> {
        let desk = self.ivars().desk.upgrade()?;
        let view = || self.place().and_then(|(desk, window)| desk.view(window));
        Some(match value {
            Value::Text(text) => object(NSString::from_str(&text)),
            Value::Rich(text) => object(NSAttributedString::from_nsstring(&NSString::from_str(&text))),
            Value::Number(number) => object(NSNumber::new_f64(number)),
            Value::Count(number) => object(NSNumber::new_i64(number)),
            Value::Flag(is_so) => object(NSNumber::new_bool(is_so)),
            Value::Address(address) => object(NSURL::URLWithString(&NSString::from_str(&address))?),
            Value::Item(key) => object(desk.element(key)),
            Value::Items(keys) => {
                let elements: Vec<_> = keys.into_iter().map(|key| desk.element(key)).collect();
                object(NSArray::from_retained_slice(&elements))
            }
            Value::Range(range) => {
                object(NSValue::new(NSRange::new(range.start, range.end.saturating_sub(range.start))))
            }
            Value::Corner(area) => object(NSValue::new(on_screen(view().as_deref(), area).origin)),
            Value::Size(area) => object(NSValue::new(on_screen(view().as_deref(), area).size)),
            Value::Area(area) => object(NSValue::new(on_screen(view().as_deref(), area))),
            Value::Window(id) => object(desk.view(id)?.window()?),
            Value::Marker(marker) => markers::write(marker)?,
            Value::Markers(both) => markers::write_range(both)?,
            Value::Many(_) | Value::Map(_) | Value::Point(_) => return None,
        })
    }

    /// Finds out what AppKit asks with.
    fn read(&self, given: &AnyObject) -> Option<Value> {
        if let Some(text) = given.downcast_ref::<NSString>() {
            return Some(Value::Text(text.to_string()));
        }
        if let Some(text) = given.downcast_ref::<NSAttributedString>() {
            return Some(Value::Text(text.string().to_string()));
        }
        // Those are values too, so they go first.
        if let Some(number) = given.downcast_ref::<NSNumber>() {
            let (whole, real) = (number.as_i64(), number.as_f64());
            return Some(if whole as f64 == real { Value::Count(whole) } else { Value::Number(real) });
        }
        if let Some(value) = given.downcast_ref::<NSValue>() {
            let view = self.place().and_then(|(desk, window)| desk.view(window));
            if let Some(range) = value.get_range() {
                return Some(Value::Range(range.location..range.location.checked_add(range.length)?));
            }
            if let Some(point) = value.get_point() {
                return Some(Value::Point(in_window(view.as_deref(), point)));
            }
            let rect = value.get_rect()?;
            let corners = [rect.min(), rect.max()].map(|corner| in_window(view.as_deref(), corner));
            let [[a, b], [c, d]] = corners;
            return Some(Value::Area([a.min(c), b.min(d), (a - c).abs(), (b - d).abs()]));
        }
        if let Some(element) = given.downcast_ref::<Self>() {
            return Some(Value::Item(element.ivars().key));
        }
        if let Some(list) = given.downcast_ref::<NSArray>() {
            return Some(Value::Many(list.iter().filter_map(|one| self.read(&one)).collect()));
        }
        if let Some(entries) = given.downcast_ref::<NSDictionary>() {
            let (names, values) = entries.to_vecs();
            let entries = names.iter().zip(&values).filter_map(|(name, value)| {
                Some((name.downcast_ref::<NSString>()?.to_string(), self.read(value)?))
            });
            return Some(Value::Map(entries.collect()));
        }
        markers::read(given)
    }
}

fn object<T: Message>(object: Retained<T>) -> Object {
    // SAFETY: Every object is one of these.
    unsafe { Retained::cast_unchecked(object) }
}

fn strings(names: Vec<&'static str>) -> Retained<NSArray<NSString>> {
    let names: Vec<_> = names.into_iter().map(NSString::from_str).collect();
    NSArray::from_retained_slice(&names)
}

/// Where a part of a window is on the screen, from the corner at the bottom.
fn on_screen(view: Option<&NSView>, [x, y, width, height]: [f32; 4]) -> NSRect {
    let area = NSRect::new(NSPoint::new(x.into(), y.into()), NSSize::new(width.into(), height.into()));
    let place = view.and_then(|view| Some((view, view.window()?)));
    place.map_or(area, |(view, window)| {
        window.convertRectToScreen(view.convertRect_toView(flip(view, area), None))
    })
}

fn in_window(view: Option<&NSView>, point: NSPoint) -> [f32; 2] {
    let place = view.and_then(|view| Some((view, view.window()?)));
    let point = place.map_or(point, |(view, window)| {
        let point = view.convertPoint_fromView(window.convertPointFromScreen(point), None);
        flip(view, NSRect::new(point, NSSize::ZERO)).origin
    });
    [point.x as f32, point.y as f32]
}

/// Places in a view start at the bottom, unless it says that it is flipped.
fn flip(view: &NSView, mut area: NSRect) -> NSRect {
    if !view.isFlipped() {
        area.origin.y = view.bounds().size.height - area.origin.y - area.size.height;
    }
    area
}

pub fn post(element: &Element, what: &str) {
    // SAFETY: The element answers to all that AppKit could ask it.
    unsafe { NSAccessibilityPostNotification(element, &NSString::from_str(what)) };
}

/// Has these words read.
pub fn say(window: &NSWindow, words: &str, is_urgent: bool) {
    let names = ["AXAnnouncementKey", "AXPriorityKey"].map(NSString::from_str);
    let (low, high) = (10, 90);
    let values =
        [object(NSString::from_str(words)), object(NSNumber::new_i64(if is_urgent { high } else { low }))];
    let more = NSDictionary::from_retained_objects(&[&*names[0], &*names[1]], &values);
    let what = NSString::from_str("AXAnnouncementRequested");
    // SAFETY: Windows can have notifications, and both values have the types
    // that this one is documented to have.
    unsafe { NSAccessibilityPostNotificationWithUserInfo(window, &what, Some(&more)) };
}

fn focus(desk: &Rc<Desk>) -> Option<Object> {
    let key = Outline(&desk.scene.borrow()).focus()?;
    Some(object(desk.element(key)))
}

fn hit(desk: &Rc<Desk>, window: u64, point: NSPoint) -> Option<Object> {
    let place = in_window(desk.view(window).as_deref(), point);
    let key = Outline(&desk.scene.borrow()).at(window, place)?;
    Some(object(desk.element(key)))
}

/// Has a view of winit answer for what is drawn in it. It becomes one of a class
/// that only differs in the three methods for that.
pub fn open(view: &NSView) {
    const NAME: &str = "SpookAccessibleView";
    let before = AnyObject::class(view);
    let Ok(name) = CString::new(NAME) else { return };
    if before.name() == name.as_c_str() {
        return;
    }
    let class = AnyClass::get(&name).or_else(|| {
        let mut builder = ClassBuilder::new(&name, before)?;
        // SAFETY: These have the types that NSAccessibility.h declares.
        unsafe {
            builder.add_method(sel!(accessibilityChildren), view_children as extern "C-unwind" fn(_, _) -> _);
            builder.add_method(
                sel!(accessibilityFocusedUIElement),
                view_focus as extern "C-unwind" fn(_, _) -> _,
            );
            builder.add_method(sel!(accessibilityHitTest:), view_hit as extern "C-unwind" fn(_, _, _) -> _);
        }
        Some(builder.register())
    });
    let Some(class) = class.filter(|class| class.superclass() == Some(before)) else { return };
    // SAFETY: The new class is a subclass of the one that the view has, without
    // any variables, and its methods have the types of those they are in place
    // of. Views are only touched on this thread.
    unsafe { AnyObject::set_class(view, class) };
}

/// The window that a view is for, once there is something in it.
fn known(view: &NSView) -> Option<(Rc<Desk>, u64)> {
    let desk = desk()?;
    desk.listen();
    let window = desk.window_of(view)?;
    let is_there = desk.scene.borrow().window(window).is_some();
    is_there.then_some((desk, window))
}

extern "C-unwind" fn view_children(view: &NSView, _: Sel) -> *mut AnyObject {
    let elements: Vec<_> = known(view).map_or_else(Vec::new, |(desk, window)| {
        let keys = Outline(&desk.scene.borrow()).children(Key::Window(window));
        keys.into_iter().map(|key| desk.element(key)).collect()
    });
    Retained::autorelease_return(object(NSArray::from_retained_slice(&elements)))
}

extern "C-unwind" fn view_focus(view: &NSView, _: Sel) -> *mut AnyObject {
    let found = known(view).and_then(|(desk, _)| focus(&desk));
    Retained::autorelease_return(found.unwrap_or_else(|| object(view.retain())))
}

extern "C-unwind" fn view_hit(view: &NSView, _: Sel, point: NSPoint) -> *mut AnyObject {
    let found = known(view).and_then(|(desk, window)| hit(&desk, window, point));
    Retained::autorelease_return(found.unwrap_or_else(|| object(view.retain())))
}

/// Places in texts, which macOS keeps for us as a few bytes.
mod markers {
    use super::{AnyObject, Id, Marker, NonNull, Object, Retained, Spot, Value, c_void, ptr};

    type Ref = *const c_void;

    // As in <HIServices/AXTextMarker.h> and <CoreFoundation/CFBase.h>.
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXTextMarkerGetTypeID() -> usize;
        fn AXTextMarkerCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
        fn AXTextMarkerGetLength(marker: Ref) -> isize;
        fn AXTextMarkerGetBytePtr(marker: Ref) -> *const u8;
        fn AXTextMarkerRangeGetTypeID() -> usize;
        fn AXTextMarkerRangeCreate(allocator: Ref, start: Ref, end: Ref) -> Ref;
        fn AXTextMarkerRangeCopyStartMarker(range: Ref) -> Ref;
        fn AXTextMarkerRangeCopyEndMarker(range: Ref) -> Ref;
        fn CFGetTypeID(object: Ref) -> usize;
    }

    /// The surface, the two parts of the id and the character.
    const LENGTH: usize = 8 + 8 + 1 + 4;

    /// Takes over an object that was made for us.
    fn own(made: Ref) -> Option<Object> {
        // SAFETY: Functions with Create or Copy in their name give an object
        // that is ours to release, or null. Those of CoreFoundation are objects
        // of Objective-C too.
        unsafe { Retained::from_raw(made.cast_mut().cast()) }
    }

    fn as_ref(object: &AnyObject) -> Ref {
        ptr::from_ref(object).cast()
    }

    pub fn write(Marker { surface, spot }: Marker) -> Option<Object> {
        let mut bytes = Vec::with_capacity(LENGTH);
        bytes.extend(surface.to_ne_bytes());
        bytes.extend(spot.id.node.to_ne_bytes());
        bytes.push(spot.id.part);
        bytes.extend(spot.at.to_ne_bytes());
        // SAFETY: It copies as many bytes as there are.
        own(unsafe { AXTextMarkerCreate(ptr::null(), bytes.as_ptr(), bytes.len() as isize) })
    }

    pub fn write_range(both: [Marker; 2]) -> Option<Object> {
        let [start, end] = both.map(write);
        // SAFETY: Both are markers, which the range keeps.
        own(unsafe { AXTextMarkerRangeCreate(ptr::null(), as_ref(&*start?), as_ref(&*end?)) })
    }

    pub fn read(given: &AnyObject) -> Option<Value> {
        // SAFETY: Every object of Objective-C has a type for CoreFoundation, and
        // the others have no conditions.
        let (kind, marker, range) =
            unsafe { (CFGetTypeID(as_ref(given)), AXTextMarkerGetTypeID(), AXTextMarkerRangeGetTypeID()) };
        if kind == marker {
            return read_marker(given).map(Value::Marker);
        }
        if kind != range {
            return None;
        }
        // SAFETY: This is a range, as its type says.
        let [start, end] = unsafe {
            [AXTextMarkerRangeCopyStartMarker(as_ref(given)), AXTextMarkerRangeCopyEndMarker(as_ref(given))]
        }
        .map(own);
        Some(Value::Markers([read_marker(&*start?)?, read_marker(&*end?)?]))
    }

    /// `given` has to be a marker. Others than ours have no meaning here.
    fn read_marker(given: &AnyObject) -> Option<Marker> {
        // SAFETY: This is a marker, which has as many bytes as it says for as
        // long as it is there.
        let bytes = unsafe {
            let length = usize::try_from(AXTextMarkerGetLength(as_ref(given))).ok()?;
            let start = NonNull::new(AXTextMarkerGetBytePtr(as_ref(given)).cast_mut())?;
            std::slice::from_raw_parts(start.as_ptr(), length)
        };
        let bytes: &[u8; LENGTH] = bytes.try_into().ok()?;
        let long = |at: usize| Some(u64::from_ne_bytes(bytes[at..at + 8].try_into().ok()?));
        let id = Id { node: long(8)?, part: bytes[16] };
        let at = u32::from_ne_bytes(bytes[17..].try_into().ok()?);
        Some(Marker { surface: long(0)?, spot: Spot { id, at } })
    }
}
