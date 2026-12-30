use super::answers::{Outline, Value};
use super::notices::{Notice, notices};
use crate::accessible::Act;
use crate::accessible::scene::{Event, Key, Place, Scene, Window};
use spook_engine::Page;
use std::ops::Range;

const PAGE: &str = "<style>*{margin:0}</style><nav aria-label=Main><a href=x>One <b>two</b></a></nav>\
    <h2>Title</h2><div><p>First <b>words</b>.</p><p>Then 🏠 more</p></div>\
    <input value='a🏠b' aria-label=Field><button aria-pressed=true>Go</button>\
    <input type=range min=0 max=100 value=40 aria-label=Loud>\
    <table><tr><th>A<th>B<tr><td>1<td id=cell>2</table><p id=l role=status>old</p>";

fn scene(page: &mut Page) -> (Scene, Vec<Event>) {
    let mut scene = Scene::default();
    let place = Place { surface: 7, corner: [10.0, 50.0], zoom: 1.0, is_page: true };
    let window = Window {
        id: 1,
        has_focus: true,
        size: [800.0, 600.0],
        surfaces: vec![place],
        focus: Some(7),
        ..Window::default()
    };
    let events = scene.take(vec![(7, page.read_accessible())], Some(window));
    (scene, events)
}

fn page() -> Page {
    let mut page = Page::new(700.0, 500.0);
    page.load_html(PAGE, None);
    page
}

fn text(value: Option<Value>) -> String {
    match value {
        Some(Value::Text(text) | Value::Rich(text)) => text,
        other => format!("{other:?}"),
    }
}

fn role(outline: Outline, key: Key) -> String {
    text(outline.attribute(key, "AXRole"))
}

fn find(outline: Outline, wanted: &str) -> Key {
    let mut next = outline.children(Key::Window(1));
    while let Some(key) = next.pop() {
        if role(outline, key) == wanted {
            return key;
        }
        next.extend(outline.children(key).into_iter().rev());
    }
    panic!("there is no {wanted}");
}

fn look(from: Option<Key>, way: &str, kind: &str) -> Value {
    let mut entries = vec![
        ("AXDirection".to_owned(), Value::Text(way.to_owned())),
        ("AXSearchKey".to_owned(), Value::Text(kind.to_owned())),
        ("AXResultsLimit".to_owned(), Value::Count(1)),
    ];
    entries.extend(from.map(|from| ("AXStartElement".to_owned(), Value::Item(from))));
    Value::Map(entries)
}

#[test]
fn locked_sliders_report_values_without_offering_adjustments() {
    for lock in ["disabled", "aria-readonly=true", "aria-disabled=true"] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(&format!("<input type=range value=23 {lock}>"), None);
        let (scene, _) = scene(&mut page);
        let outline = Outline(&scene);
        let slider = find(outline, "AXSlider");
        assert_eq!(outline.attribute(slider, "AXValue"), Some(Value::Number(23.0)));
        assert!(!outline.can_set(slider, "AXValue"));
        for action in ["AXIncrement", "AXDecrement"] {
            assert!(!outline.actions(slider).contains(&action));
            assert_eq!(outline.action(slider, action), None);
        }
    }
}

#[test]
fn things_have_attributes() {
    let mut page = page();
    let (scene, _) = scene(&mut page);
    let outline = Outline(&scene);
    let web = find(outline, "AXWebArea");
    assert_eq!(outline.children(Key::Window(1)), [web]);
    assert_eq!(outline.focus(), Some(web));
    assert_eq!(outline.attribute(web, "AXFocused"), Some(Value::Flag(true)));
    assert_eq!(outline.attribute(web, "AXParent"), Some(Value::Window(1)));
    let nav = outline.children(web)[0];
    assert_eq!(text(outline.attribute(nav, "AXSubrole")), "AXLandmarkNavigation");
    assert_eq!(text(outline.attribute(nav, "AXDescription")), "Main");
    let link = find(outline, "AXLink");
    assert_eq!(text(outline.attribute(link, "AXTitle")), "One two");
    assert_eq!(outline.attribute(link, "AXParent"), Some(Value::Item(nav)));
    assert_eq!(outline.attribute(find(outline, "AXHeading"), "AXValue"), Some(Value::Count(2)));
    let button = find(outline, "AXCheckBox");
    assert_eq!(outline.attribute(button, "AXValue"), Some(Value::Count(1)));
    assert_eq!(outline.action(button, "AXPress"), Some(Act::Press));
    let slider = find(outline, "AXSlider");
    assert_eq!(outline.action(slider, "AXIncrement"), Some(Act::StepRange { increase: true }));
    assert_eq!(outline.action(slider, "AXDecrement"), Some(Act::StepRange { increase: false }));
    // What is listed is there, and nothing else is.
    for key in [web, nav, link, button, slider] {
        assert!(outline.names(key).contains(&"AXRole"));
        assert!(!outline.names(key).contains(&"AXRows"));
    }
}

#[test]
fn tables_have_rows() {
    let mut page = page();
    let (scene, _) = scene(&mut page);
    let outline = Outline(&scene);
    let table = find(outline, "AXTable");
    assert_eq!(outline.attribute(table, "AXColumnCount"), Some(Value::Count(2)));
    let Some(Value::Items(rows)) = outline.attribute(table, "AXRows") else { panic!("no rows") };
    assert_eq!(outline.children(table), rows);
    assert_eq!(outline.attribute(rows[1], "AXIndex"), Some(Value::Count(1)));
    let cell = outline.children(rows[1])[1];
    assert_eq!(outline.attribute(cell, "AXColumnIndexRange"), Some(Value::Range(1..2)));
    let headers = Value::Items(vec![outline.children(rows[0])[1]]);
    assert_eq!(outline.attribute(cell, "AXColumnHeaderUIElements"), Some(headers));
}

#[test]
fn searches_go_through_the_page() {
    let mut page = page();
    let (scene, _) = scene(&mut page);
    let outline = Outline(&scene);
    let web = find(outline, "AXWebArea");
    let ask = |from, way: &str, kind: &str| match outline.answer(
        web,
        "AXUIElementsForSearchPredicate",
        look(from, way, kind),
    ) {
        Some(Value::Items(found)) => found.first().copied(),
        other => panic!("{other:?}"),
    };
    let (next, last) = ("AXDirectionNext", "AXDirectionPrevious");
    let any = "AXAnyTypeSearchKey";
    let heading = find(outline, "AXHeading");
    assert_eq!(ask(None, next, "AXHeadingSearchKey"), Some(heading));
    assert_eq!(ask(Some(heading), next, "AXHeadingSearchKey"), None);
    // The text of the heading was read with it.
    let first = ask(Some(heading), next, any).unwrap();
    assert_eq!(text(outline.attribute(first, "AXValue")), "First ");
    assert_eq!(ask(Some(first), last, any), Some(heading));
    assert_eq!(ask(Some(heading), last, "AXLinkSearchKey"), Some(find(outline, "AXLink")));
    assert_eq!(ask(None, last, "AXTableSearchKey"), Some(find(outline, "AXTable")));
}

#[test]
fn pages_are_read_by_words_and_lines() {
    let mut page = page();
    let (scene, _) = scene(&mut page);
    let outline = Outline(&scene);
    let web = find(outline, "AXWebArea");
    let ask = |name: &str, given: Value| outline.answer(web, name, given);
    let read = |range: Option<Value>| text(ask("AXStringForTextMarkerRange", range.unwrap()));
    let (start, end) = ("AXStartTextMarker", "AXEndTextMarker");
    let [Some(Value::Marker(start)), Some(Value::Marker(end))] =
        [start, end].map(|name| outline.attribute(web, name))
    else {
        panic!("no markers")
    };
    let all = read(Some(Value::Markers([start, end])));
    assert!(all.starts_with("One two\nTitle\nFirst words.\nThen 🏠 more\na🏠b"), "{all}");

    let item = ask("AXTextMarkerRangeForUIElement", Value::Item(find(outline, "AXHeading")));
    assert_eq!(read(item.clone()), "Title");
    let Some(Value::Markers([_, end])) = item else { panic!("no range") };
    let next = ask("AXNextTextMarkerForTextMarker", Value::Marker(end)).unwrap();
    let marked = |name: &str| ask(name, next.clone());
    assert_eq!(read(marked("AXRightWordTextMarkerRangeForTextMarker")), "First ");
    assert_eq!(read(marked("AXLineTextMarkerRangeForTextMarker")), "First words.\n");
    let Some(Value::Marker(at)) = marked("AXNextWordEndTextMarkerForTextMarker") else { panic!("no end") };
    let Value::Marker(from) = next else { panic!("no marker") };
    assert_eq!(read(Some(Value::Markers([from, at]))), "First");
    let Some(Value::Area([x, y, width, _])) = ask("AXBoundsForTextMarkerRange", Value::Markers([from, at]))
    else {
        panic!("no area")
    };
    assert!(x == 10.0 && y > 50.0 && width > 0.0);
    let middle = ask("AXTextMarkerForPosition", Value::Point([x + 1.0, y + 2.0]));
    assert_eq!(middle, Some(Value::Marker(from)));
}

#[test]
fn fields_count_as_macos_does() {
    let mut page = page();
    let (scene, _) = scene(&mut page);
    let outline = Outline(&scene);
    let field = find(outline, "AXTextField");
    let ask = |name: &str, range: Range<usize>| outline.answer(field, name, Value::Range(range));
    assert_eq!(outline.attribute(field, "AXNumberOfCharacters"), Some(Value::Count(4)));
    assert_eq!(text(ask("AXStringForRange", 1..3)), "🏠");
    assert!(matches!(ask("AXBoundsForRange", 3..4), Some(Value::Area([.., width, _])) if width > 0.0));
    let select = outline.set(field, "AXSelectedTextRange", Value::Range(1..3));
    assert!(matches!(select, Some(Act::Select([from, to])) if (from.at, to.at) == (1, 2)));
    assert_eq!(outline.set(field, "AXValue", Value::Text("c".into())), Some(Act::Write("c".into())));
}

#[test]
fn changes_are_told() {
    let mut page = page();
    let (mut scene, events) = scene(&mut page);
    let web = find(Outline(&scene), "AXWebArea");
    let first = notices(Outline(&scene), &events);
    let [focus, load] = ["AXFocusedUIElementChanged", "AXLoadComplete"].map(|what| Notice::About(web, what));
    assert!(first.contains(&focus) && first.contains(&load), "{first:?}");
    page.evaluate("l.textContent = 'new words'; ''").unwrap();
    let events = scene.take(vec![(7, page.read_accessible())], None);
    let said = notices(Outline(&scene), &events);
    assert_eq!(said, [Notice::Say { words: "new words".into(), is_urgent: false }]);
}

/// The same through the objects that AppKit has.
#[cfg(target_os = "macos")]
#[test]
#[allow(unsafe_code)]
fn appkit_gets_answers() {
    use super::system::start;
    use crate::accessible::{Ask, Tell};
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSRect, NSString};
    use std::sync::mpsc::channel;

    let mut page = page();
    let (sender, asked) = channel();
    let desk = start(Box::new(move |ask| _ = sender.send(ask)));
    desk.tell(Tell::Updates(7, page.read_accessible()));
    let place = Place { surface: 7, corner: [10.0, 50.0], zoom: 1.0, is_page: true };
    let window = Window { id: 1, surfaces: vec![place], focus: Some(7), ..Window::default() };
    desk.tell(Tell::Window(window, Vec::new()));
    let [web, heading, button, field] = {
        let scene = desk.scene.borrow();
        ["AXWebArea", "AXHeading", "AXCheckBox", "AXTextField"].map(|role| find(Outline(&scene), role))
    }
    .map(|key| desk.element(key));

    // SAFETY: These are the types that AppKit declares for the methods.
    let get = |element: &AnyObject, name: &str| -> Option<Retained<AnyObject>> {
        unsafe { msg_send![element, accessibilityAttributeValue: &*NSString::from_str(name)] }
    };
    let ask = |element: &AnyObject, name: &str, given: &AnyObject| -> Option<Retained<AnyObject>> {
        let name = NSString::from_str(name);
        unsafe { msg_send![element, accessibilityAttributeValue: &*name, forParameter: given] }
    };
    let words = |object: Option<Retained<AnyObject>>| {
        object.and_then(|object| Some(object.downcast_ref::<NSString>()?.to_string())).unwrap_or_default()
    };
    // Whatever is listed can be asked for, and no answer brings anything down.
    for element in [&web, &heading, &button, &field] {
        let names: Retained<NSArray<NSString>> =
            unsafe { msg_send![&**element, accessibilityAttributeNames] };
        assert!(names.len() > 10);
        names.iter().for_each(|name| drop(get(element, &name.to_string())));
    }
    assert_eq!(words(get(&heading, "AXTitle")), "Title");
    let title: Option<Retained<AnyObject>> = unsafe { msg_send![&*heading, accessibilityTitle] };
    assert_eq!(words(title), "Title");
    assert!(!words(get(&button, "AXRoleDescription")).is_empty());
    let frame: NSRect = unsafe { msg_send![&*heading, accessibilityFrame] };
    assert!(frame.size.height > 0.0);

    // Markers go through macOS and come back as they were.
    let range = ask(&web, "AXTextMarkerRangeForUIElement", &heading).expect("no range");
    assert_eq!(words(ask(&web, "AXStringForTextMarkerRange", &range)), "Title");
    let start = get(&web, "AXStartTextMarker").expect("no marker");
    let word = ask(&web, "AXRightWordTextMarkerRangeForTextMarker", &start).expect("no word");
    assert_eq!(words(ask(&web, "AXStringForTextMarkerRange", &word)), "One ");

    let names = ["AXSearchKey", "AXResultsLimit"].map(NSString::from_str);
    let kind = NSString::from_str("AXHeadingSearchKey");
    let limit = NSNumber::new_i64(1);
    let values: [&AnyObject; 2] = [&kind, &limit];
    let search = NSDictionary::from_slices(&[&*names[0], &*names[1]], &values);
    let found = ask(&web, "AXUIElementsForSearchPredicate", &search).expect("nothing found");
    let found = found.downcast_ref::<NSArray>().expect("no list").to_vec();
    assert!(found.len() == 1 && std::ptr::eq(&*found[0], (**heading).as_ref()));

    let is_done: bool = unsafe { msg_send![&*button, accessibilityPerformPress] };
    assert!(is_done && matches!(asked.recv(), Ok(Ask::Do(7, _, Act::Press))));
    // What is gone answers nothing.
    desk.tell(Tell::WindowClosed(1));
    desk.tell(Tell::SurfaceClosed(7));
    desk.tell(Tell::Updates(8, page.read_accessible()));
    assert!(get(&heading, "AXTitle").is_none());
}
