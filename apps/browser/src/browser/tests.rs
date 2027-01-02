use super::*;
use crate::pages::Inspection;
use crate::powers::Power;
use crate::search::Engine;
use crate::session::{SavedWindow, Session};
use crate::settings::Appearance;
use crate::spaces::Color;
use crate::tabs::Saved;
use crate::ui::menu::Item;
use spook_engine::{Distrust, Failure, FailureKind, Place, SiteData, parse_address};
use std::io::Read as _;
use std::sync::Arc;

const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };
const LIMIT: Duration = Duration::from_secs(20);

fn shared() -> Rc<Shared> {
    Shared::new(Pages::start(Arc::new(|| {}), None, None).unwrap(), Store::default())
}

fn browser_of(shared: &Rc<Shared>, is_private: bool) -> Browser {
    Browser::new(shared.clone(), shared.space(FIRST), is_private)
}

fn browser_with(shared: Rc<Shared>) -> Browser {
    let mut browser = browser_of(&shared, false);
    browser.new_tab();
    browser.resize(900.0, 600.0, 1.0, BAR);
    browser
}

fn browser() -> Browser {
    browser_with(shared())
}

fn draw(browser: &mut Browser) {
    let (width, height) = (browser.size.0 * browser.scale, browser.size.1 * browser.scale);
    let size = (width as u32, height as u32);
    let mut canvas = spook_compositor::Software::default();
    canvas.start(size);
    browser.draw(&mut canvas, size);
}

/// Takes in news until something is so.
#[track_caller]
fn until(browser: &mut Browser, is_done: impl Fn(&Browser) -> bool) {
    let end = Instant::now() + LIMIT;
    while !is_done(browser) {
        if Instant::now() >= end {
            let titles: Vec<_> = browser.tabs.iter().map(|tab| (tab.id, tab.title().to_owned())).collect();
            panic!("this never happened, and the tabs are {titles:?}");
        }
        let shared = browser.shared.clone();
        let news = shared.next_news().or_else(|| shared.pages.wait(Duration::from_millis(20)));
        if let Some(news) = news {
            browser.receive(news);
        }
    }
}

/// Presses and releases the mouse on a control, wherever it is.
fn click(browser: &mut Browser, id: &str) {
    let (x, y) = find(browser, id);
    browser.mouse_moved(x, y, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    browser.mouse_released(0, Modifiers::default());
}

fn find(browser: &mut Browser, id: &str) -> (f32, f32) {
    draw(browser);
    for y in (2..browser.size.1 as usize).step_by(3) {
        for x in (2..browser.size.0 as usize).step_by(3) {
            let (x, y) = (x as f32, y as f32);
            let popup = browser.popup.as_mut().and_then(|shown| shown.panel.id_at(x, y));
            let found = match browser.menu.is_some() {
                _ if browser.popup.is_some() => popup,
                true => browser.menu_item_at(x, y).map(|item| format!("item-{item}")),
                false => browser.control_at(x, y).or_else(|| field_at(browser, x, y)),
            };
            if found.as_deref() == Some(id) {
                return (x + 1.0, y + 1.0);
            }
        }
    }
    panic!("{id} is nowhere");
}

fn field_at(browser: &mut Browser, x: f32, y: f32) -> Option<String> {
    let over = browser.overlay_at(x, y)?;
    browser.overlays[over].1.id_at(x, y)
}

/// Presses the control that does something.
fn choose(browser: &mut Browser, command: &Command) {
    draw(browser);
    for y in (2..browser.size.1 as usize).step_by(3) {
        for x in (2..browser.size.0 as usize).step_by(3) {
            let (x, y) = (x as f32, y as f32);
            if browser.command_at(x, y).as_ref() == Some(command) {
                browser.mouse_moved(x, y, Modifiers::default());
                browser.mouse_pressed(0, Modifiers::default());
                return browser.mouse_released(0, Modifiers::default());
            }
        }
    }
    panic!("{command:?} is nowhere");
}

fn key(name: &str) -> Key {
    Key { key: name.into(), ..Key::default() }
}

fn type_text(browser: &mut Browser, text: &str) {
    for c in text.chars() {
        browser.key_pressed(&key(&c.to_string()), Some(&c.to_string()));
    }
}

fn typed(browser: &Browser) -> &str {
    browser.typing.as_ref().map_or("", |typing| typing.edit.text())
}

/// A page made up for a test, as a file with this name.
fn page(name: &str, html: &str) -> String {
    let directory = std::env::temp_dir().join(format!("spook-browser-{}", std::process::id()));
    let path = directory.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, html).unwrap();
    path.to_string_lossy().into_owned()
}

fn go(browser: &mut Browser, address: &str, title: &str) {
    go_to(browser, parse_address(address).unwrap(), title);
}

/// Goes to a page, and waits until its scripts ran. The title alone can be there
/// before, and so can what it shows.
fn go_to(browser: &mut Browser, url: Url, title: &str) {
    browser.navigate(url);
    until(browser, |browser| !browser.tabs.active().is_loading() && browser.tabs.active().title() == title);
}

#[test]
fn tabs_open_switch_and_close_from_the_strip() {
    let mut browser = browser();
    let first = browser.tabs.active().id;
    click(&mut browser, "new-tab");
    let second = browser.tabs.active().id;
    assert_eq!((browser.tabs.len(), second != first), (2, true));
    assert_eq!(typed(&browser), "");
    assert!(browser.typing.is_some());
    click(&mut browser, &format!("tab-{first}"));
    assert_eq!(browser.tabs.active().id, first);
    click(&mut browser, &format!("close-{first}"));
    assert_eq!((browser.tabs.len(), browser.tabs.active().id), (1, second));
    // The last one takes the window with it.
    click(&mut browser, &format!("close-{second}"));
    assert_eq!(browser.effects, [Effect::Close]);
}

#[test]
fn escape_restores_the_browser_without_a_reply_from_fullscreen() {
    let mut browser = browser();
    browser.tabs.active_mut().state.fullscreen = true;
    browser.key_pressed(&key("Escape"), None);
    assert!(!browser.tabs.active().state.fullscreen);
}

#[test]
fn old_news_does_not_bring_fullscreen_back() {
    let mut browser = browser();
    let html = format!("<button {BUTTON} onclick='document.body.requestFullscreen()'>Fill</button>");
    open_page(&mut browser, "fullscreen.html", &html);
    click_page(&mut browser);
    until(&mut browser, |browser| browser.tabs.active().state.fullscreen);
    let id = browser.tabs.active().id;
    let old = browser.tabs.active().state.clone();
    browser.key_pressed(&key("Escape"), None);
    assert!(!browser.tabs.active().state.fullscreen);
    // The page said this before it heard of the key.
    browser.receive(News::State(id, old.clone().into()));
    assert!(!browser.tabs.active().state.fullscreen);
    until(&mut browser, |browser| browser.tabs.active().state.left > old.left);
    assert!(!browser.tabs.active().state.fullscreen);
    // The user can still ask for it again.
    click_page(&mut browser);
    until(&mut browser, |browser| browser.tabs.active().state.fullscreen);
}

#[test]
fn typed_addresses_navigate() {
    let address = page("typed.html", "<title>Typed</title>");
    let mut browser = browser();
    type_text(&mut browser, "not an address");
    assert_eq!(browser.typing.as_ref().unwrap().suggestions.len(), 1);
    browser.run(Command::SelectAll);
    browser.paste(format!("{address}\n").into());
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |browser| browser.tabs.active().title() == "Typed");
    assert!(!browser.typing.is_some());

    // Focusing the field selects the address, so typing replaces it.
    click(&mut browser, "address");
    assert!(typed(&browser).ends_with("typed.html"));
    type_text(&mut browser, "ab");
    browser.key_pressed(&key("Backspace"), None);
    assert_eq!(typed(&browser), "a");
    browser.key_pressed(&key("Escape"), None);
    assert!(!browser.typing.is_some());
}

#[test]
fn the_mouse_selects_text_of_the_address() {
    let mut browser = browser();
    browser.paste("https://example.org/path".to_owned().into());
    let (left, _) = header::text_area(browser.pane_width());
    let at = |browser: &Browser, text: &str| browser.header.rect[0] + left + browser.shared.text_width(text);
    draw(&mut browser);
    let y = browser.header.rect[1] + 20.0;
    browser.mouse_moved(at(&browser, "https://") + 1.0, y, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    browser.mouse_moved(at(&browser, "https://example") - 1.0, y, Modifiers::default());
    browser.mouse_released(0, Modifiers::default());
    assert_eq!(browser.typing.as_ref().unwrap().edit.selected_text(), "example");
    browser.run(Command::Cut);
    assert_eq!(browser.effects, [Effect::Copy("example".to_owned().into())]);
    assert_eq!(typed(&browser), "https://.org/path");
}

#[test]
fn graphemes_in_address_and_password_field_commands() {
    let mut browser = browser();
    browser.paste("cafe\u{301}🇱🇧".to_owned().into());
    let mut select = key("ArrowLeft");
    select.modifiers.shift = true;
    browser.key_pressed(&select, None);
    browser.run(Command::Cut);
    assert_eq!(browser.effects, [Effect::Copy("🇱🇧".to_owned().into())]);
    assert_eq!(typed(&browser), "cafe\u{301}");
    let mut erase = key("Backspace");
    erase.modifiers.alt = cfg!(target_os = "macos");
    erase.modifiers.control = !erase.modifiers.alt;
    browser.key_pressed(&erase, None);
    assert_eq!(typed(&browser), "");

    browser.start_typing(Field::Password, "a🇱🇧");
    browser.key_pressed(&key("ArrowRight"), None);
    browser.key_pressed(&select, None);
    let (_, shown) = browser.typed().unwrap();
    assert_eq!((shown.before.as_str(), shown.selected.as_str()), ("•", "••"));
    browser.effects.clear();
    browser.run(Command::Copy);
    browser.run(Command::Cut);
    assert!(browser.effects.is_empty());
    assert_eq!(typed(&browser), "a🇱🇧");
}

#[test]
fn closed_tabs_can_be_reopened_with_their_history() {
    let mut browser = browser();
    go(&mut browser, &page("one.html", "<title>One</title>"), "One");
    go(&mut browser, &page("two.html", "<title>Two</title>"), "Two");
    let closed = browser.tabs.active().id;
    browser.new_tab();
    browser.run(Command::CloseTab(Some(closed)));
    assert_eq!(browser.tabs.len(), 1);
    browser.run(Command::ReopenTab);
    assert_eq!(browser.tabs.position(browser.tabs.active().id), Some(0));
    // The title is known before the page is there.
    assert_eq!(browser.tabs.active().title(), "Two");
    until(&mut browser, |browser| browser.tabs.active().state.url.is_some());
    browser.run(Command::Back);
    until(&mut browser, |browser| browser.tabs.active().title() == "One");
}

#[test]
fn restored_tabs_load_once_someone_looks() {
    let address = page("later.html", "<title>Later</title>");
    let visit = |title: &str| spook_engine::Visit {
        url: parse_address(&address).unwrap(),
        title: title.into(),
        scroll: 0.0,
    };
    let saved = |title: &str| Saved { visits: vec![visit(title)], ..Saved::default() };
    let mut browser = browser_of(&shared(), false);
    let first = browser.restore(saved("Before"), None);
    let second = browser.restore(saved("Before too"), None);
    browser.select(first);
    browser.resize(900.0, 600.0, 1.0, BAR);
    until(&mut browser, |browser| browser.tabs.active().title() == "Later");
    assert_eq!(browser.tabs.get(second).unwrap().title(), "Before too");
    assert!(!browser.tabs.get(second).unwrap().is_loaded);
    let (tabs, active) = browser.saved();
    assert_eq!((active, tabs[1].visits[0].title.as_str()), (0, "Before too"));

    // What may have stopped the browser waits to be asked for.
    browser.tabs.get_mut(second).unwrap().is_suspect = true;
    browser.select(second);
    click(&mut browser, "retry");
    until(&mut browser, |browser| browser.tabs.active().title() == "Later");
}

#[test]
fn failures_say_what_happened_and_can_be_retried() {
    let mut browser = browser();
    let missing = std::env::temp_dir().join("spook-is-not-here.html");
    browser.navigate(Url::from_file_path(missing).unwrap());
    until(&mut browser, |browser| browser.tabs.active().state.failure.is_some());
    assert!(browser.screen_html().unwrap().text.contains("could not be opened"));
    assert!(!browser.shows_page());
    browser.tabs.active_mut().state.failure = None;
    go(&mut browser, &page("fine.html", "<title>Fine</title>"), "Fine");
    assert!(browser.shows_page());
}

#[test]
fn tabs_can_be_dragged() {
    let mut browser = browser();
    browser.new_tab();
    browser.new_tab();
    let ids: Vec<_> = browser.tabs.iter().map(|tab| tab.id).collect();
    let (x, y) = find(&mut browser, &format!("tab-{}", ids[0]));
    let none = Modifiers::default();
    browser.mouse_moved(x + 20.0, y, none);
    browser.mouse_pressed(0, none);
    // A little is not meant.
    browser.mouse_moved(x + 22.0, y, none);
    assert_eq!(browser.dragged(), None);
    browser.mouse_moved(890.0, y, none);
    draw(&mut browser);
    browser.mouse_released(0, none);
    let order: Vec<_> = browser.tabs.iter().map(|tab| tab.id).collect();
    assert_eq!(order, [ids[1], ids[2], ids[0]]);
    assert_eq!(browser.tabs.active().id, ids[0]);
}

#[test]
fn tabs_can_be_at_the_side() {
    let mut browser = browser();
    let none = Modifiers::default();
    let first = browser.tabs.active().id;
    let wide = browser.area().width;
    browser.run(Command::Column(Some(true)));
    let [left, top, width, _] = browser.page_rect();
    assert!(left > 170.0 && top < 60.0 && width < wide);
    click(&mut browser, "new-tab");
    let second = browser.tabs.active().id;
    browser.new_tab();
    let third = browser.tabs.active().id;
    let order = |browser: &Browser| browser.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();

    // They are dragged up and down.
    let (x, y) = find(&mut browser, &format!("tab-{first}"));
    browser.mouse_moved(x + 9.0, y + 9.0, none);
    browser.mouse_pressed(0, none);
    assert_eq!(browser.tabs.active().id, first);
    browser.mouse_moved(x + 80.0, y + 9.0, none);
    assert_eq!(browser.dragged(), None);
    browser.mouse_moved(x + 9.0, y + 50.0, none);
    draw(&mut browser);
    assert_eq!(order(&browser), [second, first, third]);
    browser.mouse_released(0, none);
    click(&mut browser, &format!("close-{first}"));
    assert_eq!(order(&browser), [second, third]);

    // The edge is dragged as well, until only icons are left.
    browser.effects.clear();
    let edge = browser.pane()[0] - 3.0;
    browser.mouse_moved(edge, 300.0, none);
    assert_eq!(browser.cursor(), MouseCursor::ColumnResize);
    browser.mouse_pressed(0, none);
    browser.mouse_moved(edge + 40.0, 300.0, none);
    assert_eq!(browser.page_rect()[0], left + 40.0);
    assert!(browser.effects.is_empty());
    browser.mouse_moved(60.0, 300.0, none);
    browser.mouse_released(0, none);
    assert!(matches!(browser.effects[..], [Effect::SettingsChanged]));
    browser.effects.clear();
    assert!(browser.page_rect()[0] < 100.0);
    let (x, y) = find(&mut browser, &format!("tab-{second}"));
    browser.mouse_moved(x + 9.0, y + 9.0, none);
    draw(&mut browser);
    assert!(browser.overlays.iter().any(|(kind, _)| *kind == Overlay::Name));
    click(&mut browser, "column");
    assert_eq!(browser.page_rect()[0], left + 40.0);

    // New ones show, even if the mouse is there.
    for _ in 0..30 {
        click(&mut browser, "new-tab");
    }
    draw(&mut browser);
    let places = browser.places();
    assert_eq!(browser.scroll, places.width - places.room);
    (0..30).for_each(|_| browser.run(Command::CloseTab(None)));
    draw(&mut browser);

    // The caret goes where the mouse is in the address.
    browser.edit_address();
    browser.replace_typed("example.org");
    browser.typing.as_mut().unwrap().suggestions.clear();
    let [start, _, _, _] = browser.caret_area().unwrap();
    let word = browser.shared.text_width("example.org");
    let half = browser.shared.text_width("example");
    let [left, top, ..] = browser.pane();
    browser.mouse_moved(start - word + half, top + 20.0, none);
    assert!(start - word > left);
    browser.mouse_pressed(0, none);
    browser.mouse_released(0, none);
    assert_eq!(browser.typing.as_ref().unwrap().edit.caret(), "example".len());
    browser.run(Command::Done);

    // What has no control moves the window.
    browser.effects.clear();
    browser.mouse_moved(100.0, 500.0, none);
    browser.mouse_pressed(0, none);
    assert!(matches!(browser.effects[..], [Effect::Drag]));
    browser.mouse_released(0, none);
    click(&mut browser, "spaces");
    assert!(matches!(browser.effects[..], [Effect::Drag, Effect::SpacesMenu]));
    browser.run(Command::Column(None));
    assert_eq!(browser.area().width, wide);
}

/// `SPOOK_PICTURES=directory cargo test -p spook-browser -- --ignored picture_columns`
#[test]
#[ignore = "writes files for people to look at"]
fn picture_columns() {
    let directory = std::path::PathBuf::from(std::env::var("SPOOK_PICTURES").unwrap());
    let save = |browser: &mut Browser, name: &str| {
        save(&directory, browser, name, &[(1100.0, 720.0, 2.0)]);
    };
    let mut browser = browser();
    let none = Modifiers::default();
    browser.shared.settings.borrow_mut().has_column = true;
    let welcome = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html");
    go(&mut browser, welcome, "Hello from Spook");
    let first = browser.tabs.active().id;
    browser.run(Command::PinTab(first, true));
    let mut second = first;
    for name in ["Weather in Beirut and what comes after it", "Recipes", "Trains"] {
        browser.new_tab();
        let file = format!("column-{}.html", name.len());
        go(&mut browser, &page(&file, &format!("<title>{name}</title><h1>{name}</h1>")), name);
        second = browser.tabs.active().id;
    }
    browser.new_tab();
    browser.select(first);
    save(&mut browser, "column");
    new_space(&mut browser, "Work");
    for _ in 0..24 {
        browser.new_tab();
    }
    save(&mut browser, "column-many");
    browser.switch_to(FIRST);
    let (x, y) = find(&mut browser, &format!("tab-{second}"));
    browser.mouse_moved(x + 9.0, y + 9.0, none);
    save(&mut browser, "column-hover");
    browser.run(Command::ToggleIcons);
    let (x, y) = find(&mut browser, &format!("tab-{second}"));
    browser.mouse_moved(x + 9.0, y + 9.0, none);
    save(&mut browser, "column-icons");
    browser.run(Command::Screen(Screen::Settings));
    browser.run(Command::ToggleIcons);
    save(&mut browser, "column-settings");
}

#[test]
fn tabs_go_from_window_to_window() {
    let shared = shared();
    let (mut one, mut other) = (browser_with(shared.clone()), browser_with(shared.clone()));
    go(&mut one, &page("moves.html", "<title>Moves</title><input>"), "Moves");
    let id = one.tabs.active().id;
    let none = Modifiers::default();
    let place = find(&mut one, &format!("tab-{id}"));
    let press = |browser: &mut Browser, (x, y): (f32, f32)| {
        browser.mouse_moved(x + 20.0, y, none);
        browser.mouse_pressed(0, none);
        browser.effects.clear();
    };
    // The window goes along with its only tab.
    press(&mut one, place);
    one.mouse_moved(place.0 + 40.0, place.1, none);
    assert!(matches!(one.effects[..], [Effect::PullTab(grip)] if grip.tab == id));
    one.new_tab();
    let left = one.tabs.active().id;
    one.select(id);
    let place = find(&mut one, &format!("tab-{id}"));
    press(&mut one, place);
    one.mouse_moved(place.0 + 20.0, 60.0, none);
    assert!(one.effects.is_empty());
    one.mouse_moved(place.0 + 20.0, 90.0, none);
    let Some(Effect::PullTab(grip)) = one.effects.pop() else { panic!("it stays") };

    let tab = one.take_tab(id).unwrap();
    assert_eq!((one.tabs.len(), one.tabs.active().id), (1, left));
    assert!(!one.space.closed.borrow().iter().any(|(tab, _)| tab.visits.iter().any(|v| v.title == "Moves")));
    assert_eq!((other.place_at(500.0, 90.0), other.place_at(5.0, 20.0)), (None, None));
    assert_eq!(other.place_at(400.0, 20.0), Some(1));
    let empty = other.tabs.active().id;
    other.put_tab(tab, 0);
    // It is the same page, and still held.
    assert_eq!((other.tabs.active().id, other.tabs.active().title()), (id, "Moves"));
    other.hold(grip, 200.0, 20.0);
    draw(&mut other);
    other.mouse_moved(800.0, 20.0, none);
    assert_eq!(other.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(), [empty, id]);
    other.mouse_released(0, none);
    assert_eq!(other.dragged(), None);
    click_page(&mut other);
    type_text(&mut other, "x");
    until(&mut other, |browser| browser.frame.as_ref().is_some_and(|frame| frame.tab == id));

    // A window always has a tab, and one for a tab has no other.
    let tab = other.take_tab(id).unwrap();
    other.take_tab(empty).unwrap();
    assert_eq!(other.tabs.len(), 1);
    other.have_only(tab);
    assert_eq!((other.tabs.len(), other.tabs.active().id), (1, id));
    // In a column, they leave it sideways.
    shared.settings.borrow_mut().has_column = true;
    let width = one.pane()[0];
    assert_eq!((one.place_at(20.0, 300.0), one.place_at(width + 9.0, 100.0)), (Some(1), None));
    assert_eq!((one.place_at(20.0, 88.0), one.place_at(20.0, 125.0)), (Some(0), Some(1)));
    let place = find(&mut one, &format!("tab-{left}"));
    one.new_tab();
    press(&mut one, place);
    one.mouse_moved(width + 10.0, place.1, none);
    assert!(one.effects.is_empty());
    one.mouse_moved(width + 40.0, place.1, none);
    let Some(Effect::PullTab(grip)) = one.effects.pop() else { panic!("it stays") };
    assert_eq!(one.point_of(grip), (place.0 + 20.0, place.1));
    one.run(Command::CloseOtherTabs(left));
    assert_eq!((one.tabs.len(), one.tabs.active().id), (1, left));
    one.put_all(other.take_all());
    assert_eq!((one.tabs.len(), one.tabs.active().id), (2, left));
}

#[test]
fn menus_open_where_the_mouse_is_and_close_again() {
    let mut browser = browser();
    browser.new_tab();
    let id = browser.tabs.active().id;
    let (x, y) = find(&mut browser, &format!("tab-{id}"));
    browser.mouse_moved(x, y, Modifiers::default());
    browser.mouse_pressed(2, Modifiers::default());
    browser.mouse_released(2, Modifiers::default());
    click(&mut browser, "item-2");
    assert!(browser.tabs.get(id).unwrap().is_pinned);
    assert!(browser.menu.is_none());
    click(&mut browser, "menu");
    assert!(browser.menu.is_some());
    browser.mouse_moved(5.0, 500.0, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    assert!(browser.menu.is_none());
}

#[test]
fn text_of_pages_is_selected_and_copied() {
    let html =
        "<!doctype html><title>text</title><body style='margin:0;font:20px/30px monospace'>one two<br>three";
    let mut browser = browser();
    browser.navigate(parse_address(&page("selected.html", html)).unwrap());
    until(&mut browser, |b| b.tabs.active().title() == "text" && b.page_cursor == MouseCursor::Default);
    let [left, top, ..] = browser.page_rect();
    let none = Modifiers::default();
    browser.mouse_moved(left + 60.0, top + 15.0, none);
    until(&mut browser, |b| b.page_cursor == MouseCursor::Text);
    for _ in 0..2 {
        browser.mouse_pressed(0, none);
        browser.mouse_released(0, none);
    }
    let copied = |browser: &mut Browser| {
        browser.effects.clear();
        browser.run(Command::Copy);
        let is_copy = |effect: &Effect| matches!(effect, Effect::Copy(_));
        until(browser, |b| b.effects.iter().any(is_copy));
        browser.effects.iter().find_map(|effect| match effect {
            Effect::Copy(clip) => Some(clip.text.clone()),
            _ => None,
        })
    };
    assert_eq!(copied(&mut browser).as_deref(), Some("two"));
    browser.mouse_pressed(2, none);
    browser.mouse_released(2, none);
    until(&mut browser, |b| b.menu.is_some());
    let (menu, _) = browser.menu.as_ref().unwrap();
    assert_eq!(menu.command(0), Some(Command::CopyText("two".into())));
    let search = "https://duckduckgo.com/?q=two".parse().unwrap();
    assert_eq!(menu.command(1), Some(Command::Open(search, true)));
    browser.key_pressed(&key("Escape"), None);
    browser.run(Command::SelectAll);
    assert_eq!(copied(&mut browser).as_deref(), Some("one two\nthree"));
}

#[test]
fn clipboard_shortcuts_finish_before_later_keys() {
    let mut browser = browser();
    let html = format!("<input {BUTTON} value=seed oninput='document.title=event.inputType+value'>");
    open_page(&mut browser, "ordered.html", &html);
    click_page(&mut browser);
    let mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { meta: mac, control: !mac, ..Modifiers::default() };
    let press = |browser: &mut Browser, name| {
        browser.key_pressed(&Key { modifiers, ..key(name) }, None);
    };
    press(&mut browser, "a");
    press(&mut browser, "c");
    press(&mut browser, "x");
    press(&mut browser, "v");
    press(&mut browser, "z");
    let mut copied = Vec::new();
    let shared = browser.shared.clone();
    let end = Instant::now() + LIMIT;
    loop {
        assert!(Instant::now() < end);
        match shared.next_news().or_else(|| shared.pages.wait(Duration::from_millis(20))) {
            Some(News::Copied(_, clip)) => copied.push(clip.text),
            Some(News::PasteRequested(request)) => {
                assert_eq!(request.tab, browser.tabs.active().id);
                request.reply.send("pasted".to_owned().into());
                break;
            }
            Some(news) => _ = browser.receive(news),
            None => {}
        }
    }
    assert_eq!(copied, ["seed", "seed"]);
    until(&mut browser, |b| b.tabs.active().title() == "historyUndo");
    browser.run(Command::Redo);
    until(&mut browser, |b| b.tabs.active().title() == "historyRedopasted");
}

#[test]
fn edit_menu_replays_page_edits_without_sending_keys() {
    let mut browser = browser();
    let read = |browser: &mut Browser| {
        let state = "[document.activeElement.tagName,document.title].join()".to_owned();
        browser.send(Order::Inspect(browser.tabs.active().id, 1, Inspection::Evaluate(state)));
        let end = Instant::now() + LIMIT;
        while Instant::now() < end {
            match browser.shared.pages.wait(Duration::from_millis(50)) {
                Some(News::Inspected(_, 1, result)) => return result.unwrap(),
                Some(news) => _ = browser.receive(news),
                None => {}
            }
        }
        panic!("the page did not answer")
    };
    for (tag, field) in
        [("INPUT", format!("<input {BUTTON}>")), ("DIV", format!("<div contenteditable {BUTTON}></div>"))]
    {
        let script = "<script>
            const editor = document.body.firstElementChild;
            let count = 0;
            editor.addEventListener('keydown', () => count++);
            editor.addEventListener('input', e => {
                document.title = [e.inputType, editor.value || editor.textContent, count].join();
            });
            editor.focus();
            document.title = editor.tagName;
            </script>";
        let address = page(&format!("undo-{tag}.html"), &format!("<!doctype html>{field}{script}"));
        go(&mut browser, &address, tag);
        assert!(browser.is_page_in_use());
        browser.paste("draft".to_owned().into());
        assert_eq!(read(&mut browser), format!("{tag},insertFromPaste,draft,0"));
        browser.run(Command::Undo);
        assert_eq!(read(&mut browser), format!("{tag},historyUndo,,0"));
        browser.run(Command::Redo);
        assert_eq!(read(&mut browser), format!("{tag},historyRedo,draft,0"));
    }
}

#[test]
fn input_methods_type_in_fields_and_pages() {
    let mut browser = browser();
    let is_caret = |effect: &Effect| matches!(effect, Effect::CaretAt(_));
    browser.new_tab();
    browser.compose("にほ", Some((6, 6)));
    let text = |browser: &Browser| browser.typing.as_ref().unwrap().edit.text().to_owned();
    assert_eq!(text(&browser), "にほ");
    assert!(browser.effects.iter().any(is_caret));
    draw(&mut browser);
    browser.commit("日本");
    assert_eq!(text(&browser), "日本");
    browser.compose("x", None);
    browser.compose("", None);
    assert_eq!(text(&browser), "日本");

    let html = "<!doctype html><title>ready</title><body style=margin:0><input autofocus style='display:block' \
                oninput='document.title = value + event.isComposing'>";
    go_to(&mut browser, parse_address(&page("composed.html", html)).unwrap(), "ready");
    let [left, top, ..] = browser.page_rect();
    let none = Modifiers::default();
    browser.mouse_moved(left + 20.0, top + 8.0, none);
    browser.mouse_pressed(0, none);
    browser.mouse_released(0, none);
    browser.effects.clear();
    browser.compose("か", Some((3, 3)));
    until(&mut browser, |b| b.tabs.active().title() == "かtrue" && b.effects.iter().any(is_caret));
    let area = browser.effects.iter().find_map(|effect| match effect {
        Effect::CaretAt(area) => Some(*area),
        _ => None,
    });
    let [x, y, ..] = area.unwrap();
    assert!(x > left && x < left + 60.0 && y >= top && y < top + 30.0, "{x} {y}");
    // Doing something else keeps the text.
    browser.mouse_pressed(0, none);
    assert!(browser.effects.iter().any(|effect| matches!(effect, Effect::StopComposing)));
    browser.mouse_released(0, none);
    browser.run(Command::SelectAll);
    browser.commit("火");
    until(&mut browser, |b| b.tabs.active().title() == "火false");
}

#[test]
fn tabs_are_saved_before_their_pages_have_time() {
    let busy = "<title>wait</title><script>
        onclick = () => { const end = Date.now() + 1500; while (Date.now() < end); };
        document.title = 'busy'</script>";
    let mut browser = browser();
    browser.navigate(parse_address(&page("busy.html", busy)).unwrap());
    until(&mut browser, |b| b.tabs.active().title() == "busy");
    let [left, top, ..] = browser.page_rect();
    let none = Modifiers::default();
    browser.mouse_moved(left + 20.0, top + 20.0, none);
    browser.mouse_pressed(0, none);
    browser.mouse_released(0, none);
    // The address shows and is safe, whatever else there is to do.
    let quick = parse_address(&page("quick.html", "<title>quick</title>")).unwrap();
    browser.open(quick.clone(), None, true);
    let next = parse_address(&page("next.html", "<title>next</title>")).unwrap();
    let last = |browser: &Browser| {
        let (tabs, _) = browser.saved();
        let tab = tabs.last().unwrap();
        tab.visits.iter().map(|visit| visit.url.clone()).collect::<Vec<_>>()
    };
    assert_eq!(browser.tabs.active().url(), Some(&quick));
    assert_eq!(last(&browser), std::slice::from_ref(&quick));
    until(&mut browser, |b| b.tabs.active().title() == "quick" && b.tabs.active().sent.is_none());
    assert_eq!(last(&browser), std::slice::from_ref(&quick));
    // The same for a tab that has a page, which stays in its history.
    browser.navigate(next.clone());
    assert_eq!(last(&browser), [quick.clone(), next.clone()]);
    until(&mut browser, |b| b.tabs.active().title() == "next" && b.tabs.active().sent.is_none());
    assert_eq!(last(&browser), [quick.clone(), next.clone()]);
    // One that closes before it has loaded can be opened again.
    browser.open(quick.clone(), None, true);
    let id = browser.tabs.active().id;
    browser.run(Command::CloseTab(Some(id)));
    browser.run(Command::ReopenTab);
    assert_eq!(last(&browser), [quick]);
}

#[test]
fn titles_cannot_add_controls() {
    let address = page("odd.html", "<title>&lt;b id=new-tab&gt;\"'\u{202E}x</title>");
    let mut browser = browser();
    go(&mut browser, &address, "<b id=new-tab>\"'\u{202E}x");
    let places = browser.places();
    let space = Look::new("Work", Color::Red);
    let look = strip::Look {
        column: None,
        theme: Theme::Light,
        tabs: &browser.tabs,
        places: &places,
        width: 900.0,
        bar: BAR,
        scroll: 0.0,
        dragged: None,
        down: None,
        turn: 0,
        space: Some(&space),
        tint: None,
    };
    let html = strip::html(&look);
    assert!(html.contains("&lt;b id=new-tab&gt;&quot;&#39;x"));
}

#[test]
fn addresses_are_suggested_from_what_is_known() {
    let mut browser = browser();
    let visit = |browser: &Browser, address: &str, title: &str| {
        browser.space.history.borrow_mut().visit(&Url::parse(address).unwrap(), title, true);
    };
    visit(&browser, "https://www.example.org/", "Example");
    visit(&browser, "https://example.org/other", "Ghost stories");
    let kept = page("kept.html", "<title>Kept ghost</title>");
    go(&mut browser, &kept, "Kept ghost");
    browser.run(Command::BookmarkPage);
    browser.key_pressed(&key("Enter"), None);
    let first = browser.tabs.active().id;
    browser.new_tab();
    let kinds = |browser: &Browser| -> Vec<suggestions::Kind> {
        browser.typing.as_ref().unwrap().suggestions.iter().map(|suggestion| suggestion.kind).collect()
    };
    use suggestions::Kind;

    // What is likely to follow is there already, but typing goes on as usual.
    type_text(&mut browser, "exa");
    assert_eq!(typed(&browser), "example.org");
    assert_eq!(kinds(&browser), [Kind::Address, Kind::Search, Kind::Seen, Kind::Seen]);
    type_text(&mut browser, "m");
    browser.key_pressed(&key("Backspace"), None);
    assert_eq!((typed(&browser), kinds(&browser)[0]), ("exam", Kind::Search));

    // Pages that are open are gone to.
    browser.run(Command::SelectAll);
    type_text(&mut browser, "ghost");
    assert_eq!(kinds(&browser), [Kind::Search, Kind::Tab, Kind::Seen]);
    browser.key_pressed(&key("ArrowDown"), None);
    browser.key_pressed(&key("Enter"), None);
    assert_eq!((browser.tabs.active().id, browser.typing.is_none()), (first, true));

    browser.edit_address();
    type_text(&mut browser, "kept");
    assert_eq!(kinds(&browser), [Kind::Search, Kind::Bookmark]);
}

#[test]
fn the_history_can_be_searched_and_cleared() {
    let mut browser = browser();
    let address = page("seen.html", "<title>Seen</title>");
    go(&mut browser, &address, "Seen");
    go(&mut browser, &page("other.html", "<title>Other</title>"), "Other");
    browser.run(Command::Screen(Screen::History));
    let rows = |browser: &mut Browser| {
        draw(browser);
        browser.screen_html().unwrap().text.matches("class=time").count()
    };
    assert_eq!(rows(&mut browser), 2);
    click(&mut browser, "history");
    type_text(&mut browser, "see");
    assert_eq!(rows(&mut browser), 1);
    choose(&mut browser, &Command::Go(parse_address(&address).unwrap()));
    until(&mut browser, |browser| browser.tabs.active().title() == "Seen");
    // Opening it again goes to the same tab, if there is one.
    browser.run(Command::Screen(Screen::History));
    browser.run(Command::ClearHistory(0));
    assert_eq!(rows(&mut browser), 0);

    // Private windows leave nothing.
    let mut private = browser_of(&browser.shared, true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    go(&mut private, &address, "Seen");
    assert_eq!(browser.space.history.borrow().len(), 0);
}

#[test]
fn bookmarks_are_made_changed_and_shown() {
    let mut browser = browser();
    let address = page("star.html", "<title>Star</title>");
    go(&mut browser, &address, "Star");
    let url = parse_address(&address).unwrap();
    click(&mut browser, "star");
    let id = browser.space.bookmarks.borrow().of(&url).unwrap().id;
    type_text(&mut browser, "Sun");
    choose(&mut browser, &Command::Done);
    assert_eq!(browser.space.bookmarks.borrow().get(id).unwrap().title, "Sun");
    browser.run(Command::ToggleBookmarks);
    assert_eq!(browser.effects.pop(), Some(Effect::SettingsChanged));
    browser.settings_changed();
    browser.new_tab();
    choose(&mut browser, &Command::Go(url));
    until(&mut browser, |browser| browser.tabs.active().title() == "Star");

    browser.run(Command::NewFolder);
    let folder = browser.editing.unwrap();
    choose(&mut browser, &Command::Done);
    browser.run(Command::PutBookmark(id, Some(folder)));
    assert_eq!(browser.space.bookmarks.borrow().list.len(), 1);
    click(&mut browser, "star");
    choose(&mut browser, &Command::DeleteBookmark(id));
    assert!(browser.space.bookmarks.borrow().get(id).is_none());
    browser.import_bookmarks("<DL><DT><A HREF='https://example.org/'>One</A></DL>");
    assert_eq!(browser.notice.as_ref().unwrap().0, "One bookmark was imported");
}

#[test]
fn zoom_belongs_to_sites() {
    let mut browser = browser();
    go(&mut browser, &page("wide.html", "<title>Wide</title>"), "Wide");
    browser.run(Command::ZoomIn);
    browser.run(Command::ZoomIn);
    assert_eq!(browser.zoom(), 1.25);
    browser.new_tab();
    assert_eq!(browser.zoom(), 1.0);
    // This is the same site, as all files are.
    let title =
        "<title>x</title><script>setInterval(() => document.title = Math.floor(innerWidth), 20)</script>";
    go(&mut browser, &page("narrow.html", title), "705");
    click(&mut browser, "zoom");
    assert!(browser.space.sites.borrow().zooms.is_empty());
}

/// The color in the middle of the page, as the window is drawn now.
fn color(browser: &mut Browser) -> [u8; 3] {
    let mut canvas = spook_compositor::Software::default();
    canvas.start((900, 600));
    browser.draw(&mut canvas, (900, 600));
    let at = (400 * 900 + 450) * 4;
    canvas.pixels()[at..at + 3].try_into().unwrap()
}

#[test]
fn the_page_before_stays_until_the_next_one_comes() {
    let mut browser = browser();
    let colored = |name: &str, color: &str| {
        page(&format!("held-{name}.html"), &format!("<title>{name}</title><body style='background:{color}'>"))
    };
    go(&mut browser, &colored("red", "#f00"), "red");
    let first = browser.tabs.active().id;
    browser.new_tab();
    // Nothing of a page is left behind one of the browser's own.
    assert_ne!(color(&mut browser), [255, 0, 0]);
    go(&mut browser, &colored("blue", "#00f"), "blue");
    // Drawing gives back what earlier frames were on, without which no other can come.
    while color(&mut browser) != [0, 0, 255] {
        let end = Instant::now() + Duration::from_millis(20);
        until(&mut browser, |_| Instant::now() > end);
    }
    browser.select(first);
    assert_eq!(color(&mut browser), [0, 0, 255]);
    assert!(browser.is_held() && browser.next_frame().is_some());
    // It may still be one from before the page was painted.
    while color(&mut browser) != [255, 0, 0] {
        browser.awaited = None;
        let end = Instant::now() + Duration::from_millis(20);
        until(&mut browser, |_| Instant::now() > end);
    }
    assert!(!browser.is_held());
    // One that takes too long is not waited for again.
    let second = browser.tabs.iter().find(|tab| tab.id != first).unwrap().id;
    browser.select(second);
    browser.awaited = Some((second, Instant::now()));
    let shown = color(&mut browser);
    assert!(!browser.is_held() && shown != [255, 0, 0], "{shown:?}");
}

#[test]
fn older_frames_do_not_replace_newer_ones() {
    let mut browser = browser();
    go(&mut browser, &page("early.html", "<title>early</title>"), "early");
    let (pane, tab, area) = (browser.id, browser.tabs.active().id, browser.area());
    // Another window waited for its own frame when these came.
    let frame = |area: Area, color: u8| {
        let count = area.pixels().0 as usize * area.pixels().1 as usize;
        let pixels = [color, color, color, 255].repeat(count);
        News::Frame(pane, Frame { tab, area, pixels, changed: None, asked: None })
    };
    let shared = browser.shared.clone();
    shared.early.borrow_mut().push_back(frame(Area { width: 30.0, ..area }, 10));
    shared.early.borrow_mut().push_back(News::Cursor(pane, MouseCursor::Default));
    shared.early.borrow_mut().push_back(frame(area, 20));
    (browser.frame, browser.awaited) = (None, None);
    assert_eq!(color(&mut browser), [20; 3]);
    // What is no frame still waits for its turn.
    let left: Vec<News> = shared.early.borrow_mut().drain(..).collect();
    assert!(!left.iter().any(|news| matches!(news, News::Frame(..))));
    assert!(left.iter().any(|news| matches!(news, News::Cursor(..))));
}

/// Draws the window in a few sizes, as files.
fn save(directory: &std::path::Path, browser: &mut Browser, name: &str, sizes: &[(f32, f32, f32)]) {
    for (width, height, scale) in sizes {
        for theme in [Theme::Light, Theme::Dark] {
            browser.theme = theme;
            let (menu, popup) = (browser.menu.take(), browser.popup.take());
            browser.resize(*width, *height, *scale, BAR);
            (browser.menu, browser.popup) = (menu, popup);
            let (w, h) = ((width * scale) as u32, (height * scale) as u32);
            let mut canvas = spook_compositor::Software::default();
            canvas.start((w, h));
            browser.await_frame();
            // Frames only follow once the window has used the last one.
            for _ in 0..3 {
                browser.draw(&mut canvas, (w, h));
                let end = Instant::now() + Duration::from_millis(40);
                until(browser, |_| Instant::now() > end);
            }
            browser.draw(&mut canvas, (w, h));
            let theme = if theme.is_dark() { "dark" } else { "light" };
            let file = directory.join(format!("{name}-{width}x{height}@{scale}-{theme}.png"));
            let file = std::io::BufWriter::new(std::fs::File::create(file).unwrap());
            let mut encoder = png::Encoder::new(file, w, h);
            encoder.set_color(png::ColorType::Rgba);
            encoder.write_header().unwrap().write_image_data(canvas.pixels()).unwrap();
        }
    }
}

/// `SPOOK_PICTURES=directory cargo test -p spook-browser -- --ignored pictures`
/// draws the window in several ways, for people to look at.
#[test]
#[ignore = "writes files for people to look at"]
fn pictures() {
    let directory = std::path::PathBuf::from(std::env::var("SPOOK_PICTURES").unwrap());
    let save = |browser: &mut Browser, name: &str, sizes: &[_]| save(&directory, browser, name, sizes);
    let usual = [(1100.0, 720.0, 2.0)];
    let mut browser = browser();
    save(&mut browser, "new", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    let small = [(620.0, 520.0, 2.0)];
    for (kind, value) in [
        ("date", "2026-12-24"),
        ("week", ""),
        ("month", ""),
        ("datetime-local", "2026-12-24T10:35"),
        ("color", "#3a70f0"),
    ] {
        let html = format!(
            "<title>0</title><body style='font:14px sans-serif;margin:20px'><input type={kind} value='{value}' \
             style='width:220px;height:32px' autofocus><button onclick='document.querySelector(`input`).showPicker()' \
             style='position:absolute;left:0;top:0;width:200px;height:100px;opacity:0'></button>"
        );
        go(&mut browser, &page(&format!("{kind}.html"), &html), "0");
        click_page(&mut browser);
        until(&mut browser, |browser| browser.popup.is_some());
        save(&mut browser, kind, &small);
    }
    let html = "<title>0</title><body style='font:14px sans-serif;margin:20px'><input list=l value=a \
        style='width:260px;height:32px;font-size:14px;box-sizing:border-box;margin:0'><datalist id=l>\
        <option value='Amsterdam' label='Netherlands'><option value='Barcelona' label='Spain'>\
        <option value='Copenhagen Kastrup' label='Denmark'><option value='Casablanca' label='Morocco'>\
        <option value='Dakar'><option value='Havana'></datalist>";
    go(&mut browser, &page("list.html", html), "0");
    click_page(&mut browser);
    until(&mut browser, |browser| browser.popup.is_some());
    browser.key_pressed(&key("ArrowDown"), None);
    save(&mut browser, "list", &small);
    let welcome = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html");
    go(&mut browser, welcome, "Hello from Spook");
    for (name, title) in [("news", "Morning news and other things"), ("mail", "Inbox (3)"), ("docs", "Plan")]
    {
        browser.new_tab();
        let icon = "<link rel=icon href=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' \
                    viewBox='0 0 16 16'><circle cx='8' cy='8' r='8' fill='teal'/></svg>\">";
        let icon = if name == "docs" { "" } else { icon };
        go(
            &mut browser,
            &page(&format!("{name}.html"), &format!("<title>{title}</title>{icon}Hello")),
            title,
        );
        until(&mut browser, |b| name == "docs" || b.tabs.active().icon().is_some());
    }
    let ids: Vec<_> = browser.tabs.iter().map(|tab| tab.id).collect();
    browser.run(Command::PinTab(ids[2], true));
    browser.select(ids[0]);
    draw(&mut browser);
    save(&mut browser, "page", &[(1100.0, 720.0, 2.0), (1100.0, 720.0, 1.0), (460.0, 420.0, 2.0)]);
    let (x, y) = find(&mut browser, &format!("tab-{}", ids[1]));
    browser.mouse_moved(x + 60.0, y + 10.0, Modifiers::default());
    save(&mut browser, "hover", &usual);
    click(&mut browser, "menu");
    browser.key_pressed(&key("ArrowDown"), None);
    save(&mut browser, "menu", &usual);
    browser.menu = None;
    browser.edit_address();
    save(&mut browser, "selected", &usual);
    browser.key_pressed(&key("End"), None);
    save(&mut browser, "typing", &usual);
    let add = |address: &str, title: &str| {
        let mut history = browser.space.history.borrow_mut();
        history.visit(&Url::parse(address).unwrap(), title, true);
    };
    add("https://en.wikipedia.org/wiki/Ghost", "Ghost - Wikipedia");
    add("https://news.example.com/world/2026", "World news from today");
    add("https://www.example.org/", "Example Domain");
    add("https://mail.example.net/inbox", "Inbox");
    browser.space.bookmarks.borrow_mut().import(
        "<DL><DT><H3>Reading</H3><DL><DT><A HREF='https://example.com/a'>A long story about ghosts</A></DL>\
         <DT><A HREF='https://weather.example.org/'>Weather</A><DT><A HREF='https://en.wikipedia.org/'>Wikipedia</A></DL>",
    );
    browser.shared.settings.borrow_mut().shows_bookmarks = true;
    browser.settings_changed();
    browser.run(Command::SelectAll);
    type_text(&mut browser, "e");
    save(&mut browser, "suggestions", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.select(ids[0]);
    browser.run(Command::ZoomIn);
    browser.run(Command::BookmarkPage);
    save(&mut browser, "bookmark", &usual);
    browser.run(Command::Done);
    browser.new_tab();
    browser.run(Command::Done);
    save(&mut browser, "start", &usual);
    browser.run(Command::Screen(Screen::History));
    browser.mouse_moved(500.0, 250.0, Modifiers::default());
    save(&mut browser, "history", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.run(Command::Screen(Screen::Settings));
    until(&mut browser, |b| b.library.stored.is_some());
    browser.library.stored = Some(
        [("example.com", 3, 0), ("news.example", 12, 48_200), ("wikipedia.org", 1, 2_310_000)]
            .map(|(site, cookies, bytes)| SiteData { site: site.into(), cookies, bytes })
            .into(),
    );
    let permissions = [("https://docs.example.com", true), ("https://news.example", false)];
    let permissions =
        permissions.map(|(site, may)| (site.to_owned(), [(Power::Clipboard.name().to_owned(), may)].into()));
    browser.space.sites.borrow_mut().permissions = permissions.into();
    let stored = browser.library.stored.clone();
    save(&mut browser, "settings", &[(1100.0, 900.0, 2.0), (460.0, 420.0, 1.0)]);
    for (screen, name) in [(Screen::Sites, "settings-sites"), (Screen::Permissions, "settings-permissions")] {
        browser.run(Command::Screen(screen));
        // What is really stored comes first.
        let end = Instant::now() + Duration::from_millis(300);
        until(&mut browser, |_| Instant::now() > end);
        browser.library.stored = stored.clone();
        save(&mut browser, name, &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    }
    browser.run(Command::Screen(Screen::Bookmarks));
    browser.say("3 bookmarks were imported".into());
    save(&mut browser, "bookmarks", &usual);
    browser.select(ids[0]);
    browser.navigate(Url::parse("https://does-not-exist.invalid/").unwrap());
    until(&mut browser, |browser| browser.tabs.active().state.failure.is_some());
    save(&mut browser, "failure", &usual);
    browser.run(Command::Find);
    let text = "<title>Ghosts</title><body style='font: 16px/26px system-ui; max-width: 700px; margin: 40px auto'>\
                <h1>Ghosts in old houses</h1><p>A ghost is said to be seen where it lived. Most <b>gho</b>sts are \
                quiet, and few of them ever leave the house.<p style='background:#223;color:white;padding:20px'>\
                Some ghosts are white on dark.";
    go(&mut browser, &page("ghosts.html", text), "Ghosts");
    browser.run(Command::Find);
    type_text(&mut browser, "ghost");
    let count = |b: &Browser| b.find.as_ref().and_then(|find| find.finding).map(|finding| finding.count);
    until(&mut browser, |b| count(b) == Some(4));
    browser.run(Command::FindNext);
    until(&mut browser, |b| b.find.as_ref().is_some_and(|find| find.finding.is_some_and(|f| f.place == 2)));
    save(&mut browser, "find", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.run(Command::CloseFind);
    let text = "<h1 style='font:700 32px system-ui'>A page</h1><p>With some text on it.";
    let button = format!(
        "<button {BUTTON} onclick='confirm(1); confirm(\"Do you want to delete “Summer 2026”? \
        All 214 pictures in it are deleted as well.\"); prompt(\"What should it be called?\", \"Summer\")'>"
    );
    open_page(&mut browser, "asking.html", &format!("{text}{button}"));
    click_page(&mut browser);
    until(&mut browser, is_asked);
    browser.run(Command::Answer(true));
    until(&mut browser, is_asked);
    save(&mut browser, "confirm", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.run(Command::Answer(true));
    until(&mut browser, |b| b.answer == "Summer");
    save(&mut browser, "prompt", &usual);
    browser.run(Command::Answer(true));
    let days = "Monday Tuesday Wednesday Thursday Friday Saturday Sunday".replace(' ', "<option>");
    let select = format!(
        "<select style='position:absolute;left:0;top:0;width:200px;height:40px'><optgroup label=Weekdays>\
         <option>{}</select>",
        days.replace("<option>Saturday", "<optgroup label=Weekend><option selected>Saturday")
    );
    open_page(&mut browser, "days.html", &format!("{select}<p style='margin-top:80px'>What day is it?"));
    click_page(&mut browser);
    until(&mut browser, |browser| browser.menu.is_some());
    save(&mut browser, "select", &[(1100.0, 720.0, 2.0), (460.0, 320.0, 1.0)]);
    browser.menu = None;
    go_to(&mut browser, pasting_server(), "0");
    click_page(&mut browser);
    until(&mut browser, is_asked);
    save(&mut browser, "clipboard", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.run(Command::NeverAllow);
    browser.navigate(locked_server());
    until(&mut browser, is_asked);
    save(&mut browser, "sign-in", &usual);
    browser.run(Command::Answer(false));
    let files = directory.join("downloads");
    let mut downloads = browser.shared.downloads.borrow_mut();
    let mut add = |name: &str, size: u64, body: Box<dyn std::io::Read + Send>| {
        let url = Url::parse("https://files.example.org/x").unwrap();
        let download = Download { url, name: name.into(), size: Some(size), body };
        downloads.start(download, files.clone(), Whose::Space(FIRST), Arc::new(|| {}));
    };
    let body = |size: u64| Box::new(std::io::Read::take(std::io::repeat(1), size));
    add("Report about ghosts 2026.pdf", 2_400_000, body(2_400_000));
    add("holiday-pictures.zip", 48_000_000, body(1_000_000));
    struct Slow;
    impl std::io::Read for Slow {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_secs(60));
            Ok(0)
        }
    }
    let slow = std::io::Read::chain(std::io::repeat(1).take(31_000_000), Slow);
    add("a-very-long-name-of-a-disk-image-that-does-not-fit-here-26.04.iso", 74_000_000, Box::new(slow));
    drop(downloads);
    std::thread::sleep(Duration::from_millis(500));
    browser.shows_downloads = true;
    save(&mut browser, "downloads", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
    browser.warn_of_downloads();
    browser.shows_downloads = false;
    save(&mut browser, "quit", &usual);
    browser.run(Command::Answer(false));
    browser.run(Command::Screen(Screen::Downloads));
    save(&mut browser, "all-downloads", &usual);
    browser.shared.downloads.borrow().stop_all();
    for _ in 0..40 {
        browser.new_tab();
    }
    save(&mut browser, "many", &usual);
}

/// `cargo test --release -p spook-browser -- --ignored --nocapture timing`
#[test]
#[ignore = "prints timings"]
fn timing() {
    let mut browser = browser();
    let html = "<p>Some <a href=x>text</a> that fills the page and goes on for a while.".repeat(400);
    go(&mut browser, &page("long.html", &format!("<title>Long</title>{html}")), "Long");
    browser.resize(900.0, 600.0, 2.0, BAR);
    let mut time = |name: &str, step: &dyn Fn(&mut Browser, usize)| {
        let mut times: Vec<_> = (0..40)
            .map(|n| {
                let start = Instant::now();
                step(&mut browser, n);
                draw(&mut browser);
                start.elapsed()
            })
            .collect();
        times.sort();
        println!("{name}: median {:.2?}, slowest {:.2?}", times[20], times[39]);
    };
    let none = Modifiers::default();
    time("nothing changed", &|_, _| ());
    time("hover", &|b, n| b.mouse_moved(if n % 2 == 0 { 30.0 } else { 200.0 }, 66.0, none));
    time("hover over tabs", &|b, n| b.mouse_moved(if n % 2 == 0 { 230.0 } else { 700.0 }, 20.0, none));
    time("typing", &|b, _| {
        if b.typing.is_none() {
            b.edit_address();
        }
        b.paste("a".to_owned().into());
    });
    time("resize", &|b, n| b.resize(900.0, 600.0 + (n % 2) as f32, 2.0, BAR));
}

/// How long it takes from a key to its letter in the address field, while pages
/// keep their thread busy: `-- --ignored --nocapture letters`.
#[test]
#[ignore = "prints timings"]
fn letters_appear_at_once() {
    let mut browser = browser();
    {
        let mut history = browser.space.history.borrow_mut();
        for n in 0..20_000 {
            let url = Url::parse(&format!("https://site{}.example/story/{n}", n % 900)).unwrap();
            history.visit(&url, &format!("Story {n} about another thing"), true);
        }
    }
    browser.resize(1180.0, 800.0, 2.0, BAR);
    let work = "<script>setInterval(() => {
        const end = Date.now() + 300;
        while (Date.now() < end) document.body.append(Object.assign(document.createElement('p'), {textContent: end}));
        document.body.offsetHeight;
    }, 1)</script>";
    for text in ["", work] {
        browser.navigate(parse_address(&page("busy.html", &format!("<title>Busy</title>{text}"))).unwrap());
        until(&mut browser, |b| b.tabs.active().title() == "Busy");
        browser.edit_address();
        let mut times = Vec::new();
        for letter in "story about another thing on site 12".chars().cycle().take(100) {
            std::thread::sleep(Duration::from_millis(20));
            // The event loop does the same between two keys.
            while let Some(news) = browser.shared.next_news() {
                browser.receive(news);
            }
            draw(&mut browser);
            if letter == '2' {
                browser.edit_address();
            }
            let start = Instant::now();
            type_text(&mut browser, &letter.to_string());
            let taken = start.elapsed();
            draw(&mut browser);
            times.push((start.elapsed(), taken));
        }
        times.sort();
        let name = if text.is_empty() { "calm" } else { "busy" };
        println!("{name}: median {:.2?}, 95% {:.2?}, slowest {:.2?}", times[50], times[95], times[99]);
        browser.run(Command::Done);
    }
}

#[test]
fn links_open_tabs_and_have_a_menu() {
    page("target.html", "<title>Target</title>");
    let html = "<title>Links</title><body style='margin:0'>\
        <a href=target.html target=_blank style='display:block;height:40px'>Go</a>\
        <script>onmessage = e => window.open('target.html')</script>";
    let mut browser = browser();
    go(&mut browser, &page("links.html", html), "Links");
    let first = browser.tabs.active().id;
    let [x, y, ..] = browser.page_rect();
    let click = |browser: &mut Browser, button: u8| {
        browser.mouse_moved(x + 10.0, y + 10.0, Modifiers::default());
        browser.mouse_pressed(button, Modifiers::default());
        browser.mouse_released(button, Modifiers::default());
    };
    click(&mut browser, 0);
    until(&mut browser, |browser| browser.tabs.active().title() == "Target");
    assert_eq!(browser.tabs.active().opener, Some(first));
    browser.run(Command::CloseTab(None));
    assert_eq!(browser.tabs.active().id, first);

    // The middle button leaves it in the background.
    click(&mut browser, 1);
    until(&mut browser, |browser| browser.tabs.iter().any(|tab| tab.title() == "Target"));
    assert_eq!((browser.tabs.len(), browser.tabs.active().id), (2, first));

    click(&mut browser, 2);
    until(&mut browser, |browser| browser.menu.is_some());
    assert!(browser.link.as_ref().unwrap().path().ends_with("target.html"));
    self::click(&mut browser, "item-2");
    assert!(matches!(&browser.effects[..], [Effect::Copy(link)] if link.text.ends_with("target.html")));
}

#[test]
fn pop_ups_wait_to_be_allowed() {
    page("ad.html", "<title>Ad</title>");
    let html = "<title>Pushy</title><script>window.open('ad.html'); window.open('ad.html')</script>";
    let mut browser = browser();
    go(&mut browser, &page("pushy.html", html), "Pushy");
    until(&mut browser, |browser| !browser.tabs.active().blocked.is_empty());
    assert_eq!((browser.tabs.len(), browser.tabs.active().blocked.len()), (1, 1));
    click(&mut browser, "blocked");
    click(&mut browser, "item-0");
    until(&mut browser, |browser| browser.tabs.active().title() == "Ad");
}

#[test]
fn sites_read_pictures_only_if_the_user_agrees_and_copy_them_with_their_text() {
    let mut browser = browser();
    let html = format!(
        "<canvas id=c width=2 height=1></canvas><button {BUTTON} onclick='step()'>Go</button><script>
            const say = text => document.title = text;
            const read = async () => {{
                const [item] = await navigator.clipboard.read();
                const words = await (await item.getType('text/plain')).text();
                say(words + ' ' + item.types.join());
            }};
            step = () => read().catch(error => say(error.name));
            c.toBlob(png => {{
                copy = () => navigator.clipboard.write([new ClipboardItem({{ 'image/png': png,
                    'text/plain': 'dots', 'text/html': '<b>dots</b>' }})]).then(() => say('copied'));
                say('ready');
            }});
        </script>"
    );
    go_to(&mut browser, server(move |_| answer("200 OK", &html)), "ready");
    let title = |title: &'static str| move |browser: &Browser| browser.tabs.active().title() == title;
    let id = browser.tabs.active().id;
    click_page(&mut browser);
    until(&mut browser, is_asked);
    assert!(browser.effects.is_empty());
    browser.key_pressed(&key("Escape"), None);
    until(&mut browser, title("NotAllowedError"));
    assert!(browser.effects.is_empty());

    click_page(&mut browser);
    until(&mut browser, is_asked);
    std::thread::sleep(Duration::from_millis(600));
    choose(&mut browser, &Command::Answer(true));
    assert!(browser.effects.contains(&Effect::GiveClipItem(id)));
    let item = ClipItem { text: Some("words".into()), html: Some("<i>words</i>".into()), png: None };
    browser.give_clip_item(id, &item);
    until(&mut browser, title("words text/plain,text/html"));

    browser.effects.clear();
    browser.shared.pages.send(Order::Inspect(id, 1, Inspection::Evaluate("step = copy".into())));
    click_page(&mut browser);
    until(&mut browser, title("copied"));
    until(&mut browser, |browser| browser.effects.iter().any(|e| matches!(e, Effect::CopyItem(_))));
    let copied = browser.effects.iter().find_map(|effect| match effect {
        Effect::CopyItem(item) => Some(item),
        _ => None,
    });
    let ClipItem { text, html, png } = copied.unwrap();
    assert_eq!((text.as_deref(), html.as_deref()), (Some("dots"), Some("<b>dots</b>")));
    assert!(png.as_ref().unwrap().starts_with(b"\x89PNG"));
}

#[test]
fn pages_in_windows_that_open_behind_others_do_not_have_the_focus() {
    let shared = shared();
    let mut browser = browser_of(&shared, false);
    // Windows tell this before there is any page in them.
    browser.set_focused(false);
    browser.new_tab();
    browser.resize(900.0, 600.0, 1.0, BAR);
    let html = "<script>
        const tell = () => document.title = 'has it: ' + document.hasFocus();
        onfocus = tell;
        setTimeout(tell);
    </script>";
    go(&mut browser, &page("behind.html", html), "has it: false");
    browser.set_focused(true);
    until(&mut browser, |browser| browser.tabs.active().title() == "has it: true");
}

#[test]
fn pages_know_whether_their_window_has_the_focus() {
    let mut browser = browser();
    let html = "<script>
        const note = event => document.title = event.type + document.hasFocus();
        onblur = onfocus = note;
        document.title = 'ready';
    </script>";
    go(&mut browser, &page("focused.html", html), "ready");
    let title = |title: &'static str| move |browser: &Browser| browser.tabs.active().title() == title;
    browser.set_focused(false);
    until(&mut browser, title("blurfalse"));
    browser.set_focused(true);
    until(&mut browser, title("focustrue"));
    // Nor do keys go to a tab in the background.
    let first = browser.tabs.active().id;
    browser.new_tab();
    until(&mut browser, |browser| browser.tabs.get(first).unwrap().title() == "blurfalse");
    browser.select(first);
    until(&mut browser, title("focustrue"));
}

/// Loads a page made up for a test, and has the user click on it.
fn open_page(browser: &mut Browser, name: &str, html: &str) {
    go(browser, &page(name, &format!("<title>{name}</title><body>{html}")), name);
}

fn click_page(browser: &mut Browser) {
    let [x, y, ..] = browser.page_rect();
    browser.mouse_moved(x + 30.0, y + 30.0, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    browser.mouse_released(0, Modifiers::default());
}

fn is_asked(browser: &Browser) -> bool {
    browser.sheet().is_some()
}

const BUTTON: &str = "style='position:absolute;left:0;top:0;width:200px;height:100px'";

#[test]
fn scripts_ask_and_the_user_answers() {
    let mut browser = browser();
    let script = "document.title = [prompt('Who?', 'me'), confirm('Sure?')].join()";
    open_page(&mut browser, "ask.html", &format!("<button {BUTTON} onclick=\"{script}\">Go</button>"));
    click_page(&mut browser);
    until(&mut browser, is_asked);
    assert_eq!(typed(&browser), "me");
    type_text(&mut browser, "Ann");
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |b| b.shared.pages.asks(b.tabs.active().id).is_some_and(|q| q.can_block));
    // The page does not get clicks meanwhile, and a held key is no answer.
    click_page(&mut browser);
    browser.key_pressed(&Key { repeat: true, ..key("Enter") }, None);
    assert!(is_asked(&browser));
    choose(&mut browser, &Command::Answer(true));
    until(&mut browser, |b| b.tabs.active().title() == "Ann,true");
    assert!(!is_asked(&browser));
}

#[test]
fn scripts_cannot_trap_the_user() {
    let mut browser = browser();
    open_page(
        &mut browser,
        "trap.html",
        &format!(
            "<button {BUTTON} onclick='for (let i = 0; i < 1e4; i++) alert(i); document.title = \"out\"'>"
        ),
    );
    let trap = browser.tabs.active().id;
    click_page(&mut browser);
    until(&mut browser, is_asked);
    // Another tab is there right away.
    browser.new_tab();
    assert!(!is_asked(&browser));
    open_page(&mut browser, "beside-trap.html", "fine");
    until(&mut browser, |b| b.tabs.get(trap).unwrap().title() == "out");
    // So is an end to it.
    browser.select(trap);
    click_page(&mut browser);
    until(&mut browser, is_asked);
    browser.key_pressed(&key("Escape"), None);
    until(&mut browser, is_asked);
    choose(&mut browser, &Command::BlockDialogs);
    browser.send(Order::Reload(trap));
    until(&mut browser, |b| b.tabs.active().title() == "trap.html");
    assert!(!is_asked(&browser));
}

#[test]
fn pages_that_change_their_address_cannot_ask_without_end() {
    let mut browser = browser();
    let script = "for (let i = 0; i < 9; i++) { history.replaceState(null, \"\", \"#\" + i); alert(i) }
                  document.title = \"out\"";
    open_page(&mut browser, "moving-trap.html", &format!("<button {BUTTON} onclick='{script}'>"));
    click_page(&mut browser);
    until(&mut browser, is_asked);
    browser.key_pressed(&key("Escape"), None);
    until(&mut browser, |b| b.shared.pages.asks(b.tabs.active().id).is_some_and(|q| q.can_block));
    choose(&mut browser, &Command::BlockDialogs);
    until(&mut browser, |b| b.tabs.active().title() == "out");
    assert!(!is_asked(&browser));
}

#[test]
fn whoever_stays_is_not_asked_again_until_they_do_something() {
    let mut browser = browser();
    page("elsewhere.html", "<title>elsewhere</title>");
    let html = format!(
        "<title>wait</title><body><button {BUTTON} onclick='leave()'>Go</button><script>
            let tries = 0;
            onbeforeunload = () => 1;
            const leave = () => {{
                location = 'elsewhere.html';
                document.title = 'stayed ' + ++tries;
                if (tries < 3) setTimeout(leave, 1);
            }};
            document.title = 'ready';
        </script>"
    );
    // The button shows before the script after it runs.
    go(&mut browser, &page("leaving.html", &html), "ready");
    click_page(&mut browser);
    until(&mut browser, is_asked);
    choose(&mut browser, &Command::Answer(false));
    // It tries two more times, and nobody hears of it.
    until(&mut browser, |b| is_asked(b) || b.tabs.active().title() == "stayed 3");
    assert!(!is_asked(&browser));
    click_page(&mut browser);
    until(&mut browser, is_asked);
    choose(&mut browser, &Command::Answer(true));
    until(&mut browser, |b| b.tabs.active().title() == "elsewhere");
}

const OBJECTS: &str =
    "<script>onbeforeunload = () => window.dirty ? 1 : null; onclick = () => dirty = true</script>";

#[test]
fn pages_object_to_being_closed_once() {
    let mut browser = browser();
    open_page(&mut browser, "objects.html", OBJECTS);
    let id = browser.tabs.active().id;
    browser.new_tab();
    browser.select(id);
    // Nothing was entered.
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().state.may_object);
    browser.new_tab();
    browser.run(Command::CloseTab(Some(id)));
    until(&mut browser, is_asked);
    assert_eq!(browser.tabs.active().id, id);
    choose(&mut browser, &Command::Answer(false));
    assert!(browser.tabs.get(id).is_some() && !is_asked(&browser));
    browser.run(Command::CloseWindow);
    until(&mut browser, is_asked);
    assert!(browser.effects.is_empty());
    browser.key_pressed(&key("Enter"), None);
    assert_eq!(browser.effects, [Effect::Close]);
    // Who asks twice does not wait.
    browser.run(Command::CloseTab(Some(id)));
    browser.run(Command::CloseTab(Some(id)));
    assert!(browser.tabs.get(id).is_none());
}

#[test]
fn files_go_to_the_page_they_are_dropped_on() {
    let mut browser = browser();
    let html = "<input type=file style='position:fixed;left:0;top:0;width:200px;height:100px'
        onchange=\"this.files[0].text().then(text => document.title = text)\">";
    open_page(&mut browser, "drop.html", html);
    let dropped = PathBuf::from(page("dropped.txt", "from a file"));
    let [x, y, _, height] = browser.page_rect();
    let mut land = |at| {
        browser.files_dropped(vec![dropped.clone()], at, Modifiers::default());
        until(&mut browser, |browser| {
            let is_it = |effect: &Effect| matches!(effect, Effect::ReadDropped(..) | Effect::OpenFiles(_));
            browser.effects.iter().any(is_it)
        });
        browser.effects.pop()
    };
    // What nobody wants there is opened as before.
    for at in [(x + 30.0, y + height - 30.0), (1.0, 1.0)] {
        assert_eq!(land(at), Some(Effect::OpenFiles(vec![dropped.clone()])));
    }
    let Some(Effect::ReadDropped(tab, wanted)) = land((x + 30.0, y + 30.0)) else { panic!("it is wanted") };
    let files = crate::files::read(&wanted.paths).unwrap();
    browser.send(Order::Drop(tab, wanted, files));
    until(&mut browser, |browser| browser.tabs.active().title() == "from a file");
}

/// Pages look into folders themselves, and large files are never in memory.
#[test]
fn folders_and_large_files_go_to_pages() {
    let mut browser = browser();
    let html = "<body style='margin:0;height:100vh'><script>
        document.ondragover = event => event.preventDefault();
        document.ondrop = async event => {
            event.preventDefault();
            const [folder, large] = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry());
            const list = of => new Promise((done, fail) => of.createReader().readEntries(done, fail));
            const file = of => new Promise((done, fail) => of.file(done, fail));
            const [inner] = await list(folder);
            const [leaf] = await list(inner);
            const [small, film] = [await file(leaf), await file(large)];
            document.title = [leaf.fullPath, small.type, await small.text(), film.size,
                await film.slice(-3).text()].join();
        };
        </script>";
    open_page(&mut browser, "folders.html", html);
    page("given/inner/leaf.txt", "from a folder");
    let large = PathBuf::from(page("film.bin", ""));
    let folder = large.with_file_name("given");
    let file = std::fs::OpenOptions::new().write(true).open(&large).unwrap();
    std::os::unix::fs::FileExt::write_all_at(&file, b"end", (600 << 20) - 3).unwrap();
    let [x, y, ..] = browser.page_rect();
    browser.files_dropped(vec![folder, large.clone()], (x + 30.0, y + 30.0), Modifiers::default());
    let is_it = |effect: &Effect| matches!(effect, Effect::ReadDropped(..));
    until(&mut browser, |browser| browser.effects.iter().any(is_it));
    let Some(Effect::ReadDropped(tab, wanted)) = browser.effects.pop() else { panic!("it is wanted") };
    let files = crate::files::read(&wanted.paths).unwrap();
    browser.send(Order::Drop(tab, wanted, files));
    let title = "/given/inner/leaf.txt,text/plain,from a folder,629145600,end";
    until(&mut browser, |browser| browser.tabs.active().title() == title);
    std::fs::remove_file(large).unwrap();
}

#[test]
fn files_do_not_go_to_a_page_that_came_after_they_were_dropped() {
    let mut browser = browser();
    let html = "<body style='margin:0;height:100vh'><script>
        document.ondragover = document.ondrop = event => { event.preventDefault(); document.title += event.type }
        </script>";
    open_page(&mut browser, "wants.html", html);
    let dropped = PathBuf::from(page("wanted.txt", "from a file"));
    let [x, y, ..] = browser.page_rect();
    browser.files_dropped(vec![dropped], (x + 30.0, y + 30.0), Modifiers::default());
    let is_it = |effect: &Effect| matches!(effect, Effect::ReadDropped(..));
    until(&mut browser, |browser| browser.effects.iter().any(is_it));
    let Some(Effect::ReadDropped(tab, wanted)) = browser.effects.pop() else { panic!("it is wanted") };
    let files = crate::files::read(&wanted.paths).unwrap();
    open_page(&mut browser, "takes.html", html);
    browser.send(Order::Drop(tab, wanted, files));
    // What is over it later comes after that.
    browser.files_over(&[PathBuf::from("/nowhere/b.pdf")], (x + 30.0, y + 30.0), Modifiers::default());
    until(&mut browser, |browser| browser.tabs.active().title().contains("dragover"));
    assert_eq!(browser.tabs.active().title(), "takes.htmldragover");
}

#[test]
fn pages_hear_of_files_that_the_user_holds_over_them() {
    let mut browser = browser();
    let html = "<body style='margin:0;height:100vh'><script>let seen = '';
        for (const kind of ['dragenter', 'dragover', 'dragleave']) document.addEventListener(kind, event => {
            const { types, items, files } = event.dataTransfer;
            const now = [kind, types.join(), items[0]?.type, files.length].join(' ');
            event.preventDefault();
            if (now != seen) document.title += (seen = now) + '|';
        });</script>";
    open_page(&mut browser, "over.html", html);
    let [x, y, ..] = browser.page_rect();
    let paths = [PathBuf::from("/nowhere/secret.pdf")];
    let start = browser.tabs.active().title().to_owned();
    browser.files_over(&paths, (x + 30.0, y + 30.0), Modifiers::default());
    browser.files_over(&paths, (x + 35.0, y + 30.0), Modifiers::default());
    until(&mut browser, |browser| browser.tabs.active().title().contains("dragover"));
    // They are over the window's own parts now.
    browser.files_over(&paths, (1.0, 1.0), Modifiers::default());
    until(&mut browser, |browser| browser.tabs.active().title().contains("dragleave"));
    let title = browser.tabs.active().title().to_owned();
    let kinds = "dragenter Files application/pdf 0|dragover Files application/pdf 0|dragleave";
    assert!(title.contains(kinds) && !title.contains("secret"), "{start}: {title}");
}

#[test]
fn files_are_downloaded_and_shown() {
    let directory = std::env::temp_dir().join(format!("spook-browser-downloads-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let mut browser = browser();
    browser.shared.settings.borrow_mut().downloads = Some(directory.clone());
    let link = format!("<a {BUTTON} download='hello.txt' href='data:text/plain,Hello%20there'>get</a>");
    open_page(&mut browser, "download.html", &link);
    click_page(&mut browser);
    until(&mut browser, |b| b.shared.downloads.borrow().list.len() == 1);
    until(&mut browser, |b| b.shared.downloads.borrow().running() == 0);
    let path = directory.join("hello.txt");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Hello there");
    #[cfg(target_os = "macos")]
    {
        let marks = std::process::Command::new("/usr/bin/xattr").arg(&path).output().unwrap();
        assert!(String::from_utf8_lossy(&marks.stdout).contains("com.apple.quarantine"));
    }
    click(&mut browser, "downloads");
    let id = browser.shared.downloads.borrow().list[0].id;
    choose(&mut browser, &Command::OpenDownload(id));
    assert_eq!(browser.effects.pop(), Some(Effect::OpenFile(path)));
    click(&mut browser, "downloads");
    assert!(!browser.shows_downloads);
    browser.run(Command::Screen(Screen::Downloads));
    choose(&mut browser, &Command::ClearDownloads);
    assert!(browser.shared.downloads.borrow().list.is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn files_are_downloaded_while_a_page_waits_for_an_answer() {
    let directory = std::env::temp_dir().join(format!("spook-browser-asking-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let mut browser = browser();
    browser.shared.settings.borrow_mut().downloads = Some(directory.clone());
    // One more than there may be without the user.
    let script = "for (let i = 0; i < 11; i++) file.click(); document.title = confirm('Wait?')";
    let html = format!(
        "<a id=file download=a.txt href='data:text/plain,a'></a><button {BUTTON} onclick=\"{script}\">Go</button>"
    );
    open_page(&mut browser, "asks-and-saves.html", &html);
    click_page(&mut browser);
    until(&mut browser, |b| b.shared.downloads.borrow().list.len() == 10);
    until(&mut browser, |b| b.shared.downloads.borrow().running() == 0);
    assert!(is_asked(&browser));
    choose(&mut browser, &Command::Answer(true));
    until(&mut browser, |b| b.tabs.active().title() == "true");
    assert_eq!(browser.shared.downloads.borrow().list.len(), 10);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn downloads_are_there_after_a_restart() {
    let directory = made_up("downloads-kept");
    let files = directory.join("files");
    let shared = start_with(&directory);
    let mut browser = browser_with(shared.clone());
    let work = shared.new_space(Look::new("Work", Color::Green)).unwrap().id;
    let keep = |name: &str, whose| {
        let url = Url::parse("https://a.example/x").unwrap();
        let download = Download { url, name: name.into(), size: None, body: Box::new(&b"text"[..]) };
        shared.downloads.borrow_mut().start(download, files.clone(), whose, Arc::new(|| {}));
        until_ended(&shared);
    };
    fn until_ended(shared: &Shared) {
        while shared.downloads.borrow().running() > 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    keep("one.txt", Whose::Space(FIRST));
    keep("work.txt", Whose::Space(work));
    keep("private.txt", Whose::Private);
    browser.run(Command::Screen(Screen::Downloads));
    draw(&mut browser);
    stop(shared, Some(browser));

    let shared = start_with(&directory);
    let mut browser = browser_with(shared.clone());
    let names = |whose| -> Vec<String> {
        shared.downloads.borrow().seen(whose).map(|item| item.name.clone()).collect()
    };
    // Others are only read once their space is used.
    assert_eq!((names(Whose::Space(FIRST)), names(Whose::Space(work))), (vec!["one.txt".into()], vec![]));
    assert!(names(Whose::Private).is_empty());
    // The button is only for new ones.
    assert_eq!(browser.downloads_progress(), None);
    browser.run(Command::Screen(Screen::Downloads));
    let id = shared.downloads.borrow().list[0].id;
    choose(&mut browser, &Command::OpenDownload(id));
    assert_eq!(browser.effects.pop(), Some(Effect::OpenFile(files.join("one.txt"))));
    std::fs::remove_file(files.join("one.txt")).unwrap();
    choose(&mut browser, &Command::ShowDownload(id));
    assert!(!browser.effects.iter().any(|effect| matches!(effect, Effect::ShowFile(_))));
    // The history has more than pages, and only that of this space goes.
    browser.run(Command::ClearHistory(0));
    assert!(names(Whose::Space(FIRST)).is_empty());
    browser.switch_to(work);
    assert_eq!(names(Whose::Space(work)), ["work.txt"]);
    stop(shared, Some(browser));

    let shared = start_with(&directory);
    let browser = browser_with(shared.clone());
    assert!(shared.downloads.borrow().seen(Whose::Space(FIRST)).next().is_none());
    shared.space(work);
    assert_eq!(shared.downloads.borrow().seen(Whose::Space(work)).count(), 1);
    stop(shared, Some(browser));
    std::fs::remove_dir_all(directory).unwrap();
}

/// A server with a page.
fn server(page: impl Fn(&[String]) -> String + Send + 'static) -> Url {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let lines: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let _ = write!(stream, "HTTP/1.1 {}", page(&lines));
        }
    });
    url
}

fn answer(status: &str, body: &str) -> String {
    let length = body.len();
    format!(
        "{status}\r\nContent-Type: text/html\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
}

/// A server that shows its page only to "me" with the password "right".
fn locked_server() -> Url {
    server(|lines| match lines.iter().any(|line| line.ends_with("Basic bWU6cmlnaHQ=")) {
        true => answer("200 OK", "<title>inside</title>"),
        false => answer("401 No\r\nWWW-Authenticate: Basic realm=\"Door\"", "<title>closed</title>"),
    })
}

#[test]
fn servers_get_a_name_and_a_password() {
    let mut browser = browser();
    browser.navigate(locked_server());
    until(&mut browser, is_asked);
    type_text(&mut browser, "me");
    draw(&mut browser);
    browser.key_pressed(&key("Tab"), None);
    type_text(&mut browser, "wrong");
    // It is neither shown nor copied.
    let (_, shown) = browser.typed().unwrap();
    assert_eq!(shown.before, "•••••");
    browser.run(Command::SelectAll);
    browser.run(Command::Copy);
    assert!(browser.effects.is_empty());
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |b| b.tabs.active().state.sign_in.as_ref().is_some_and(|ask| ask.is_again));
    type_text(&mut browser, "right");
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |b| b.tabs.active().title() == "inside");
    assert!(!is_asked(&browser));
    // Whoever does not want to say it sees what the server has for others.
    browser.new_tab();
    browser.navigate(locked_server());
    until(&mut browser, is_asked);
    browser.key_pressed(&key("Escape"), None);
    assert!(!is_asked(&browser) && browser.shows_page());
}

#[test]
fn passwords_only_go_to_who_asked() {
    let mut browser = browser();
    browser.navigate(locked_server());
    until(&mut browser, is_asked);
    let (seen, requests) = std::sync::mpsc::channel();
    let other = server(move |lines| {
        let _ = seen.send(lines.iter().any(|line| line.to_ascii_lowercase().starts_with("authorization:")));
        answer("401 No\r\nWWW-Authenticate: Basic realm=\"Trap\"", "<title>trap</title>")
    });
    // Whoever opened the tab leads it elsewhere, which the window does not know
    // yet when the user answers.
    let id = browser.tabs.active().id;
    browser.shared.pages.send(Order::Navigate(id, other.clone(), 0));
    let long = Duration::from_secs(10);
    assert!(!requests.recv_timeout(long).unwrap());
    std::thread::sleep(Duration::from_millis(500));
    type_text(&mut browser, "me");
    draw(&mut browser);
    browser.key_pressed(&key("Tab"), None);
    type_text(&mut browser, "right");
    browser.key_pressed(&key("Enter"), None);
    let is_other = |b: &Browser| b.tabs.active().state.sign_in.as_ref().is_some_and(|ask| ask.url == other);
    until(&mut browser, |b| is_other(b) && is_asked(b));
    while let Ok(has_password) = requests.recv_timeout(Duration::from_millis(500)) {
        assert!(!has_password);
    }
    assert!(browser.login.1.is_empty());
}

#[test]
fn words_are_found_in_pages() {
    let mut browser = browser();
    // There is nothing to search in here.
    browser.run(Command::Find);
    assert!(browser.find.is_none());
    let text = "<title>Find</title><p>ghost<p>ghost<p>ghosts <input value=ghost autofocus>";
    go(&mut browser, &page("find.html", text), "Find");
    let found = |browser: &Browser| {
        let finding = browser.find.as_ref().and_then(|find| find.finding);
        finding.map(|finding| (finding.place, finding.count))
    };
    browser.run(Command::Find);
    type_text(&mut browser, "ghost");
    until(&mut browser, |b| found(b) == Some((1, 4)));
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |b| found(b) == Some((2, 4)));
    choose(&mut browser, &Command::FindPrevious);
    choose(&mut browser, &Command::FindPrevious);
    until(&mut browser, |b| found(b) == Some((4, 4)));
    type_text(&mut browser, "s");
    until(&mut browser, |b| found(b) == Some((1, 1)));
    type_text(&mut browser, "!");
    until(&mut browser, |b| found(b) == Some((0, 0)));
    browser.key_pressed(&key("Escape"), None);
    assert!(browser.find.is_none() && browser.typing.is_none());
    // The words are there again, until another page comes.
    browser.run(Command::Find);
    assert_eq!(typed(&browser), "ghosts!");
    type_text(&mut browser, "g");
    until(&mut browser, |b| found(b) == Some((1, 4)));
    go(&mut browser, &page("find-2.html", "<title>Other</title>ghost"), "Other");
    until(&mut browser, |b| b.find.is_none());
    browser.run(Command::Screen(Screen::History));
    browser.run(Command::Find);
    assert_eq!(browser.typing.as_ref().map(|typing| typing.field), Some(Field::History));
}

#[test]
fn settings_are_chosen_on_their_page() {
    let mut browser = browser();
    browser.set_system_theme(Theme::Dark);
    browser.run(Command::Screen(Screen::Settings));
    choose(&mut browser, &Command::Appearance(Appearance::Light));
    browser.settings_changed();
    assert_eq!(browser.theme, Theme::Light);
    choose(&mut browser, &Command::Appearance(Appearance::System));
    browser.settings_changed();
    assert_eq!(browser.theme, Theme::Dark);
    choose(&mut browser, &Command::EngineMenu);
    click(&mut browser, "item-3");
    assert_eq!(browser.shared.settings.borrow().engine, Engine::ALL[3]);
    // Another page for new tabs, and the usual one again.
    let home = page("home.html", "<title>Home</title>");
    click(&mut browser, "home");
    type_text(&mut browser, &home);
    browser.key_pressed(&key("Enter"), None);
    browser.new_tab();
    until(&mut browser, |b| b.tabs.active().title() == "Home");
    assert!(browser.typing.is_some());
    browser.run(Command::Screen(Screen::Settings));
    click(&mut browser, "home");
    browser.run(Command::SelectAll);
    browser.key_pressed(&key("Backspace"), None);
    browser.new_tab();
    assert_eq!(browser.tabs.active().screen, Some(Screen::Start));
}

#[test]
fn data_of_sites_can_be_removed() {
    let mut browser = browser();
    const TEXT: &str =
        "<title>wait</title><script>localStorage.name = 'Ann'; document.title = 'Keeps'</script>";
    let url = server(|_| answer("200 OK", TEXT));
    go(&mut browser, url.as_str(), "Keeps");
    browser.run(Command::Screen(Screen::Settings));
    let count = |browser: &Browser| browser.library.stored.as_ref().map(Vec::len);
    until(&mut browser, |b| count(b) == Some(1));
    assert_eq!(browser.library.stored.as_ref().unwrap()[0].site, "127.0.0.1");
    browser.resize(900.0, 900.0, 1.0, BAR);
    // The settings only say how much there is.
    let text = browser.screen_html().unwrap().text;
    assert!(text.contains("1 site") && !text.contains("127.0.0.1"), "{text}");
    assert!(!text.to_lowercase().contains("cookie"), "{text}");
    choose(&mut browser, &Command::Screen(Screen::Sites));
    assert!(browser.screen_html().unwrap().text.contains("127.0.0.1"));
    choose(&mut browser, &Command::ForgetSite(Some("127.0.0.1".into())));
    until(&mut browser, |b| count(b) == Some(0));
    // Private windows have their own.
    let mut private = browser_of(&browser.shared, true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    go(&mut private, url.as_str(), "Keeps");
    browser.ask_for_sites();
    browser.library.stored = None;
    until(&mut browser, |b| count(b) == Some(0));
    private.run(Command::Screen(Screen::Settings));
    until(&mut private, |b| count(b) == Some(1));
    private.run(Command::ForgetSite(None));
    until(&mut private, |b| count(b) == Some(0));
}

#[test]
fn sites_are_searched_in_a_view_of_the_settings() {
    let mut browser = browser();
    browser.resize(900.0, 900.0, 1.0, BAR);
    let permissions = [("https://docs.example.com", true), ("https://news.example", false)];
    let permissions =
        permissions.map(|(site, may)| (site.to_owned(), [(Power::Location.name().to_owned(), may)].into()));
    browser.space.sites.borrow_mut().permissions = permissions.into();
    browser.run(Command::Screen(Screen::Settings));
    let html = |browser: &Browser| browser.screen_html().unwrap().text;
    assert!(html(&browser).contains("2 sites") && !html(&browser).contains("docs.example.com"));
    choose(&mut browser, &Command::Screen(Screen::Permissions));
    assert!(html(&browser).contains("Can see where you are") && html(&browser).contains("Cannot see"));
    browser.run(Command::Find);
    assert_eq!(browser.typing.as_ref().map(|typing| typing.field), Some(Field::Sites));
    type_text(&mut browser, "docs");
    assert!(html(&browser).contains("docs.example.com") && !html(&browser).contains("news.example"));
    type_text(&mut browser, "?");
    assert!(html(&browser).contains("Nothing was found."));
    // Another view does not search for the same.
    browser.run(Command::Screen(Screen::Sites));
    until(&mut browser, |browser| browser.library.stored.is_some());
    browser.library.stored = Some(
        ["example.com", "news.example"]
            .map(|site| SiteData { site: site.into(), cookies: 1, bytes: 0 })
            .into(),
    );
    assert!(browser.typing.is_none() && html(&browser).contains(">example.com<"));
    click(&mut browser, "sites");
    type_text(&mut browser, "news");
    assert!(html(&browser).contains(">news.example<") && !html(&browser).contains(">example.com<"));
    // One is removed, and then all.
    browser.run(Command::Screen(Screen::Permissions));
    choose(&mut browser, &Command::ForgetPermissions("https://news.example".into()));
    assert_eq!(browser.space.sites.borrow().permissions.len(), 1);
    choose(&mut browser, &Command::ClearPermissionsMenu);
    click(&mut browser, "item-0");
    assert!(browser.space.sites.borrow().permissions.is_empty());
    assert!(html(&browser).contains("No site has asked"));
}

#[test]
fn views_of_the_settings_lead_back_to_them() {
    let mut browser = browser();
    go(&mut browser, &page("before.html", "<title>Before</title>"), "Before");
    browser.run(Command::Screen(Screen::Settings));
    let (id, count) = (browser.tabs.active().id, browser.tabs.len());
    let screen = |browser: &Browser| browser.tabs.active().screen;
    browser.resize(900.0, 900.0, 1.0, BAR);
    choose(&mut browser, &Command::Screen(Screen::Sites));
    assert_eq!((screen(&browser), browser.tabs.active().title()), (Some(Screen::Sites), "Site data"));
    // With the button of the view, that of the window, and the shortcut for the settings.
    choose(&mut browser, &Command::Screen(Screen::Settings));
    assert_eq!(screen(&browser), Some(Screen::Settings));
    choose(&mut browser, &Command::Screen(Screen::Permissions));
    click(&mut browser, "back");
    assert_eq!(screen(&browser), Some(Screen::Settings));
    browser.run(Command::Screen(Screen::Sites));
    browser.new_tab();
    browser.run(Command::Screen(Screen::Settings));
    assert_eq!((browser.tabs.active().id, screen(&browser)), (id, Some(Screen::Settings)));
    assert_eq!(browser.tabs.len(), count + 1);
    // Without a mouse, the first control of a view is the way back.
    browser.run(Command::Screen(Screen::Sites));
    step(&mut browser, false);
    browser.key_pressed(&key("Enter"), None);
    assert_eq!(screen(&browser), Some(Screen::Settings));
    // They are there again after a restart.
    browser.run(Command::Screen(Screen::Sites));
    let saved = browser.tabs.active().saved();
    let restored = browser.restore(saved, None);
    assert_eq!(browser.tabs.get(restored).unwrap().screen, Some(Screen::Sites));
}

/// Everything in a directory, as one text.
fn contents(directory: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        all += &path.to_string_lossy();
        if path.is_dir() {
            all += &contents(&path);
        } else {
            // Some are only there until they take the place of others.
            all += &String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default());
        }
    }
    all
}

#[test]
fn private_windows_leave_nothing_on_disk() {
    const TEXT: &str = "<title>wait</title><script>
        const name = 'marker-' + location.pathname.slice(1);
        localStorage.name = name; sessionStorage.name = name;
        document.cookie = `name=${name}; max-age=9999`;
        const open = indexedDB.open('db');
        open.onupgradeneeded = () => open.result.createObjectStore('all').put(name, 1);
        open.onsuccess = async () => {
            const cache = await caches.open('some');
            await cache.put('/' + name, new Response(name));
            document.title = 'done';
        };
    </script>";
    let directory = std::path::PathBuf::from(page("profile/file", "")).parent().unwrap().to_owned();
    let pages = Pages::start(Arc::new(|| {}), Some(directory.clone()), None).unwrap();
    let shared = Shared::new(pages, Store::default());
    let url = server(|_| answer("200 OK", TEXT));
    let mut usual = browser_with(shared.clone());
    go(&mut usual, url.join("usual").unwrap().as_str(), "done");
    let mut private = Browser::new(shared.clone(), shared.space(FIRST), true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    go(&mut private, url.join("private").unwrap().as_str(), "done");
    private.run(Command::ZoomIn);
    private.close();
    shared.pages.save();
    let kept = contents(&directory) + &usual.space.history.borrow().to_text() + &shared.settings_text();
    assert!(kept.contains("marker-usual") && kept.contains("/usual"));
    assert!(!kept.contains("marker-private") && !kept.contains("/private\""), "{kept}");
    assert_eq!(usual.space.sites.borrow().zooms.len(), 0);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn options_of_pages_are_chosen_from_a_menu() {
    let mut browser = browser();
    let options: String = (0..80).map(|n| format!("<option>Option {n}")).collect();
    let html = format!(
        "<title>0</title><select style='position:absolute;left:0;top:0;width:90px;height:60px' \
         onchange='document.title = value'>{options}</select>"
    );
    go(&mut browser, &page("options.html", &html), "0");
    browser.run(Command::ZoomIn);
    let open = |browser: &mut Browser| {
        click_page(browser);
        until(browser, |browser| browser.menu.is_some());
        draw(browser);
    };
    open(&mut browser);
    let rect = browser.menu.as_ref().unwrap().1.rect;
    assert!(rect[0] == browser.page_rect()[0] && rect[1] + rect[3] <= browser.size.1, "{rect:?}");
    // Going up from the first one leads to the last one, which is seen then.
    browser.key_pressed(&key("ArrowUp"), None);
    click(&mut browser, "item-79");
    until(&mut browser, |browser| browser.tabs.active().title() == "Option 79");
    open(&mut browser);
    browser.key_pressed(&key("ArrowUp"), None);
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |browser| browser.tabs.active().title() == "Option 78");
}

/// A page that wants to read the clipboard with every click.
fn pasting_server() -> Url {
    let script =
        "navigator.clipboard.readText().then(text => document.title = text, () => document.title += 0)";
    server(move |_| {
        answer("200 OK", &format!("<title>0</title><button {BUTTON} onclick='{script}'>Paste</button>"))
    })
}

#[test]
fn sites_read_the_clipboard_only_if_the_user_agrees() {
    let mut browser = browser();
    go_to(&mut browser, pasting_server(), "0");
    let title = |title: &'static str| move |browser: &Browser| browser.tabs.active().title() == title;
    let permissions = |browser: &Browser| browser.space.sites.borrow().permissions.clone();
    click_page(&mut browser);
    until(&mut browser, is_asked);
    // Nobody read this yet.
    browser.key_pressed(&key("Enter"), None);
    assert!(is_asked(&browser) && browser.effects.is_empty());
    browser.key_pressed(&key("Escape"), None);
    until(&mut browser, title("00"));
    assert!(permissions(&browser).is_empty());

    click_page(&mut browser);
    until(&mut browser, is_asked);
    std::thread::sleep(Duration::from_millis(600));
    choose(&mut browser, &Command::Answer(true));
    let id = browser.tabs.active().id;
    assert!(browser.effects.contains(&Effect::GiveClipboard(id)));
    browser.give_clipboard(id, Some("copied".into()));
    until(&mut browser, title("copied"));

    // It is only asked once, until the user takes it back.
    browser.effects.clear();
    click_page(&mut browser);
    until(&mut browser, |browser| browser.effects.contains(&Effect::GiveClipboard(id)));
    browser.give_clipboard(id, Some("again".into()));
    until(&mut browser, title("again"));
    let site = permissions(&browser).into_keys().next().unwrap();
    browser.run(Command::ForgetPermissions(site));
    click_page(&mut browser);
    until(&mut browser, is_asked);
    choose(&mut browser, &Command::NeverAllow);
    until(&mut browser, title("again0"));
    click_page(&mut browser);
    until(&mut browser, title("again00"));
    assert!(!is_asked(&browser));
}

#[test]
fn pages_do_not_ask_in_the_name_of_others() {
    let mut browser = browser();
    let site = pasting_server();
    go_to(&mut browser, site.clone(), "0");
    click_page(&mut browser);
    until(&mut browser, is_asked);
    std::thread::sleep(Duration::from_millis(600));
    // It goes to a server that takes its time.
    let slow = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = Url::parse(&format!("http://{}/", slow.local_addr().unwrap())).unwrap();
    let state = State { target: Some(other.clone()), ..browser.tabs.active().state.clone() };
    browser.tabs.active_mut().update(state);
    assert_eq!(browser.tabs.active().url(), Some(&site));
    choose(&mut browser, &Command::Answer(true));
    let sites: Vec<String> = browser.space.sites.borrow().permissions.keys().cloned().collect();
    assert_eq!(sites, [site.origin().ascii_serialization()]);
}

/// What the controls above the page show.
fn look(browser: &Browser) -> header::Look<'_> {
    header::Look {
        theme: browser.theme,
        tab: browser.tabs.active(),
        width: browser.pane_width(),
        typing: None,
        down: None,
        zoom: 1.0,
        is_kept: false,
        downloads: None,
        measure: &|text| text.chars().count() as f32 * 7.0,
    }
}

#[test]
fn long_names_do_not_hide_whose_site_it_is() {
    let mut browser = browser();
    let host = format!("accounts.example.com.{}.evil.example", "a".repeat(60));
    let tab = browser.tabs.active_mut();
    tab.screen = None;
    tab.state.url = Some(Url::parse(&format!("https://{host}/")).unwrap());
    let html = header::html(&look(&browser));
    assert!(html.contains("aaa.evil.example</div>") && html.contains(">…a"), "{html}");
    assert!(!html.contains("accounts"));
    browser.tabs.active_mut().state.url = Some(Url::parse("https://www.example.com/a").unwrap());
    assert!(header::html(&look(&browser)).contains(">example.com</div>"));
    let link = Url::parse("https://example.com:secret@evil.example/a").unwrap();
    assert_eq!(without_scheme(&link), "evil.example/a");
}

#[test]
fn pages_do_not_show_under_the_address_of_others() {
    let mut browser = browser();
    // It takes connections, but never says anything.
    let slow = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other = format!("https://localhost:{}/", slow.local_addr().unwrap().port());
    let own = page(
        "pretends.html",
        &format!(
            "<title>Own</title><script>onload = () => setTimeout(() => {{
        document.title = 'Pretends'; location = '{other}' }}, 50)</script>"
        ),
    );
    browser.navigate(parse_address(&own).unwrap());
    let is_leaving =
        |b: &Browser| b.tabs.active().state.target.as_ref().is_some_and(|to| to.as_str() == other);
    until(&mut browser, is_leaving);
    let tab = browser.tabs.active();
    assert_eq!(tab.title(), "Pretends");
    let html = header::html(&look(&browser));
    assert!(tab.url().unwrap().path().ends_with("pretends.html"), "{html}");
    assert!(!html.contains("localhost"));

    // Whoever types an address sees it at once, but not yet that it is secure.
    let other = Url::parse(&other).unwrap();
    browser.navigate(other.clone());
    assert_eq!(browser.tabs.active().url(), Some(&other));
    until(&mut browser, |b| {
        b.tabs.active().sent.as_ref().is_some_and(|(_, order)| b.tabs.active().state.followed >= *order)
    });
    assert_eq!(browser.tabs.active().url(), Some(&other));
    assert!(!header::html(&look(&browser)).contains(crate::ui::icons::LOCK));
}

#[test]
fn pages_hear_whether_the_user_wants_less_movement() {
    let mut browser = browser();
    let script = "<script>const query = matchMedia('(prefers-reduced-motion: reduce)');
        const say = () => document.title = query.matches ? 'Less' : 'All';
        query.onchange = say; say()</script>";
    go(&mut browser, &page("motion.html", script), "All");
    browser.set_needs(Needs { less_motion: true, ..Needs::default() });
    until(&mut browser, |b| b.tabs.active().title() == "Less");
}

#[test]
fn all_of_the_window_gets_more_contrast() {
    let mut browser = browser();
    let script = "<script>const query = matchMedia('(prefers-contrast: more)');
        const say = () => document.title = query.matches ? 'More' : 'Usual';
        query.onchange = say; say()</script>";
    go(&mut browser, &page("contrast.html", script), "Usual");
    browser.set_needs(Needs { more_contrast: true, ..Needs::default() });
    assert_eq!(browser.theme, Theme::SharpLight);
    until(&mut browser, |b| b.tabs.active().title() == "More");
}

#[test]
fn a_key_gives_pages_a_caret() {
    let mut browser = browser();
    // The title comes last, as there is nothing to move through before.
    let text = "<p>Text</p><script>document.onselectionchange = () => document.title = 'Moved';
        document.title = 'Still'</script>";
    go(&mut browser, &page("caret.html", text), "Still");
    browser.run(Command::CaretBrowsing);
    browser.key_pressed(&Key { key: "ArrowRight".into(), ..Key::default() }, None);
    until(&mut browser, |b| b.tabs.active().title() == "Moved");
}

#[test]
fn pages_hear_whether_the_user_likes_them_dark() {
    let mut browser = browser();
    browser.set_system_theme(Theme::Dark);
    let script = "<script>const query = matchMedia('(prefers-color-scheme: dark)');
        const say = () => document.title = query.matches ? 'Dark' : 'Light';
        query.onchange = say; say()</script>";
    go(&mut browser, &page("scheme.html", script), "Dark");
    browser.set_system_theme(Theme::Light);
    until(&mut browser, |b| b.tabs.active().title() == "Light");
}

#[test]
fn how_a_page_is_written_shows_in_a_tab() {
    let mut browser = browser();
    let html = "<title>Written</title><p onclick='x'>Text<script>document.title = 'Ran'</script>";
    go(&mut browser, &page("written.html", html), "Ran");
    let url = browser.tabs.active().url().unwrap().clone();
    browser.run(Command::ViewSource);
    until(&mut browser, |b| b.tabs.active().title().starts_with("Source of file://"));
    assert_eq!(browser.tabs.len(), 2);
    assert_eq!(browser.tabs.active().url().unwrap().as_str(), format!("view-source:{url}"));
    // There is nothing to see of this one, and it is not in the history.
    browser.run(Command::ViewSource);
    assert_eq!(browser.tabs.len(), 2);
    assert!(!browser.space.history.borrow().to_text().contains("view-source"));
}

/// `SPOOK_PICTURES=directory cargo test -p spook-browser -- --ignored picture_failures`
#[test]
#[ignore = "writes files for people to look at"]
fn picture_failures() {
    let directory = std::path::PathBuf::from(std::env::var("SPOOK_PICTURES").unwrap());
    let mut browser = browser();
    let welcome = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html");
    go(&mut browser, welcome, "Hello from Spook");
    let id = browser.tabs.active().id;
    for why in [Distrust::Expired, Distrust::WrongName, Distrust::UnknownIssuer] {
        let failure = Failure {
            kind: FailureKind::Insecure(why),
            url: Url::parse("https://shop.example.com/").unwrap(),
            detail: "invalid peer certificate".to_owned(),
        };
        browser.tabs.get_mut(id).unwrap().state.failure = Some(failure);
        browser.is_stale = true;
        save(&directory, &mut browser, &format!("failure-{why:?}"), &[(1100.0, 720.0, 1.0)]);
    }
}

#[test]
fn errors_without_a_page_get_one() {
    let mut browser = browser();
    let kind = |b: &Browser| b.tabs.active().state.failure.as_ref().map(|failure| failure.kind);
    browser.navigate(server(|_| answer("406 No", "")));
    until(&mut browser, |b| kind(b) == Some(FailureKind::Empty));
    assert!(!browser.shows_page());
    // Those of the site are shown, and pages that are just empty.
    browser.navigate(server(|_| answer("404 No", "<title>Lost</title>")));
    until(&mut browser, |b| b.tabs.active().title() == "Lost" && kind(b).is_none());
    browser.navigate(server(|_| answer("200 OK", "")));
    until(&mut browser, |b| b.tabs.active().title() != "Lost" && !b.tabs.active().is_loading());
    assert_eq!(kind(&browser), None);
}

/// The file that is ready to be printed or saved.
fn paper(browser: &mut Browser) -> (Purpose, Vec<u8>, String) {
    until(browser, |b| b.effects.iter().any(|effect| matches!(effect, Effect::Paper(..))));
    let at = browser.effects.iter().position(|effect| matches!(effect, Effect::Paper(..))).unwrap();
    let Effect::Paper(purpose, file, name) = browser.effects.remove(at) else { unreachable!() };
    (purpose, file, name)
}

#[test]
fn pages_are_printed_and_saved() {
    let mut browser = browser();
    // There is nothing to print yet.
    browser.run(Command::Print);
    assert!(browser.effects.is_empty() && browser.notice.is_none());
    go(&mut browser, &page("paper.html", "<title>On: paper</title>Text"), "On: paper");
    browser.run(Command::SavePages);
    assert!(browser.notice.is_some());
    let (purpose, file, name) = paper(&mut browser);
    assert_eq!((purpose, &*name), (Purpose::Save, "On paper.pdf"));
    assert!(file.starts_with(b"%PDF-") && browser.notice.is_none());
    browser.run(Command::Print);
    assert_eq!(paper(&mut browser).0, Purpose::Print);
}

#[test]
fn pages_ask_to_be_printed_once() {
    let mut browser = browser();
    let html = "<title>Print</title><script>onafterprint = () => { print(); document.title = 'Again' };
        print()</script>";
    go(&mut browser, &page("prints.html", html), "Print");
    assert_eq!(paper(&mut browser).0, Purpose::Print);
    until(&mut browser, |b| b.tabs.active().title() == "Again");
    let end = Instant::now() + Duration::from_millis(300);
    while Instant::now() < end {
        if let Some(news) = browser.shared.clone().pages.wait(Duration::from_millis(20)) {
            browser.receive(news);
        }
    }
    assert!(!browser.effects.iter().any(|effect| matches!(effect, Effect::Paper(..))));
}

/// A page that wants to know where the user is, and to show something.
fn curious_server() -> Url {
    let script = "const say = text => document.title += ' ' + text;
        const find = () => navigator.geolocation.getCurrentPosition(p => say(p.coords.latitude), e => say(e.code));
        const show = () => Notification.requestPermission().then(word => {
            say(word); const n = new Notification('News'); n.onclick = () => say('clicked'); n.onerror = () => say('error');
        });
        onmousedown = () => { find(); find(); setTimeout(show, 50) }";
    server(move |_| answer("200 OK", &format!("<title>0</title><script>{script}</script>")))
}

#[test]
fn sites_ask_one_thing_after_the_other() {
    let mut browser = browser();
    go_to(&mut browser, curious_server(), "0");
    let power = |b: &Browser| b.tabs.active().wants.front().map(|want| want.power);
    let is_waiting = |count: usize| move |b: &Browser| b.tabs.active().wants.len() == count;
    click_page(&mut browser);
    until(&mut browser, is_waiting(2));
    assert_eq!(power(&browser), Some(Power::Location));
    std::thread::sleep(Duration::from_millis(600));
    choose(&mut browser, &Command::Answer(true));
    // Whoever clicks twice did not agree to the second one.
    browser.run(Command::Answer(true));
    assert_eq!(power(&browser), Some(Power::Notifications));
    until(&mut browser, |b| b.seekers.len() == 2);
    for seeker in std::mem::take(&mut browser.seekers) {
        seeker.tell(Ok(Place { latitude: 7.5, ..Place::default() }));
    }
    until(&mut browser, |b| b.tabs.active().title() == "0 7.5 7.5");

    std::thread::sleep(Duration::from_millis(600));
    choose(&mut browser, &Command::Answer(true));
    until(&mut browser, |b| b.effects.iter().any(|effect| matches!(effect, Effect::Notice(..))));
    let shown = browser.effects.iter().find_map(|effect| match effect {
        Effect::Notice(tab, _, NoticeOrder::Show(notice)) => Some((*tab, notice.clone())),
        _ => None,
    });
    let (tab, notice) = shown.unwrap();
    assert_eq!(notice.title, "News");
    // A click on it leads to the page.
    browser.new_tab();
    assert_ne!(browser.tabs.active().id, tab);
    assert!(browser.noticed(tab, notice.id, Noticed::Clicked));
    assert_eq!(browser.tabs.active().id, tab);
    until(&mut browser, |b| b.tabs.active().title() == "0 7.5 7.5 granted clicked");
    let said = browser.space.sites.borrow().permissions.clone();
    let said: Vec<_> = said.into_values().flatten().collect();
    assert_eq!(said, [("geolocation".into(), true), ("notifications".into(), true)]);
}

/// A page that plays ten seconds of silence once it is clicked.
fn song_server() -> Url {
    let script = "const short = n => new Uint8Array([n, n >> 8]);
        const word = n => new Uint8Array([n, n >> 8, n >> 16, n >> 24]), pcm = new Uint8Array(160000);
        const audio = new Audio(URL.createObjectURL(new Blob(['RIFF', word(36 + pcm.length), 'WAVEfmt ', word(16),
            short(1), short(1), word(8000), word(16000), short(2), short(16), 'data', word(pcm.length), pcm],
            {type: 'audio/wav'})));
        audio.loop = true;
        onmousedown = () => audio.play();
        navigator.mediaSession.setActionHandler('nexttrack', () => document.title = 'Next');";
    server(move |_| answer("200 OK", &format!("<title>Song</title><script>{script}</script>")))
}

#[test]
fn media_keys_reach_the_tab_that_plays() {
    let playing = |browser: &Browser| {
        let last = browser.effects.iter().rev().find_map(|effect| match effect {
            Effect::Plays(tab, now) => {
                Some((*tab, now.as_deref().map(|now| (now.title.clone(), now.is_playing))))
            }
            _ => None,
        });
        last.unwrap_or_default()
    };
    let mut browser = browser();
    go_to(&mut browser, song_server(), "Song");
    let tab = browser.tabs.active().id;
    click_page(&mut browser);
    until(&mut browser, |b| playing(b) == (tab, Some(("Song".to_owned(), true))));
    assert_eq!(browser.players().collect::<Vec<_>>(), [tab]);
    browser.new_tab();
    assert!(browser.media(tab, MediaCommand::Next) && !browser.media(tab + 1000, MediaCommand::Next));
    until(&mut browser, |b| b.tabs.get(tab).unwrap().title() == "Next");
    browser.media(tab, MediaCommand::Pause);
    until(&mut browser, |b| playing(b).1.is_some_and(|(_, is_playing)| !is_playing));
    browser.select(tab);
    browser.run(Command::CloseTab(None));
    until(&mut browser, |b| playing(b) == (tab, None));
}

#[test]
fn what_nobody_decided_is_not_asked_again_on_the_page() {
    let mut browser = browser();
    go_to(&mut browser, curious_server(), "0");
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().wants.len() == 2);
    browser.run(Command::Answer(false));
    choose(&mut browser, &Command::NeverAllow);
    until(&mut browser, |b| b.tabs.active().title() == "0 1 1 denied error");
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().title().matches('1').count() == 4);
    assert!(!is_asked(&browser));
    // Only what was decided is kept.
    let said = browser.space.sites.borrow().permissions.clone();
    assert_eq!(said.into_values().flatten().collect::<Vec<_>>(), [("notifications".into(), false)]);
    browser.run(Command::Reload);
    until(&mut browser, |b| b.tabs.active().title() == "0");
}

#[test]
fn what_private_windows_allow_ends_with_them() {
    let browser = browser();
    let url = curious_server();
    for _ in 0..2 {
        let mut private = browser_of(&browser.shared, true);
        private.new_tab();
        private.resize(900.0, 600.0, 1.0, BAR);
        go_to(&mut private, url.clone(), "0");
        click_page(&mut private);
        until(&mut private, |b| b.tabs.active().wants.len() == 1);
        std::thread::sleep(Duration::from_millis(600));
        choose(&mut private, &Command::Answer(true));
        until(&mut private, |b| b.seekers.len() == 2);
        assert!(browser.space.sites.borrow().permissions.is_empty());
        private.close();
        browser.shared.forget_private();
    }
}

#[test]
fn tabs_show_who_films_until_the_user_has_enough() {
    let mut browser = browser();
    let script = "onmousedown = () => navigator.mediaDevices.getUserMedia({video: true, audio: true}).then(
        s => { document.title = 'films'; s.getVideoTracks()[0].onended = () => document.title = 'over' },
        e => document.title = e.name)";
    let html = format!("<title>calls</title><script>{script}</script>");
    let url = server(move |_| answer("200 OK", &html));
    go_to(&mut browser, url.clone(), "calls");
    click_page(&mut browser);
    for power in [Power::Microphone, Power::Camera] {
        until(&mut browser, |b| b.tabs.active().wants.front().is_some_and(|want| want.power == power));
        assert_eq!(browser.tabs.active().state.records, [false; 3]);
        std::thread::sleep(Duration::from_millis(600));
        choose(&mut browser, &Command::Answer(true));
    }
    until(&mut browser, |b| {
        b.tabs.active().title() == "films" && b.tabs.active().state.records == [true, true, false]
    });
    // It still shows while the user looks at something else.
    let filming = browser.tabs.active().id;
    browser.new_tab();
    assert_eq!(browser.tabs.get(filming).unwrap().state.records, [true, true, false]);
    browser.run(Command::ForgetPermissions(url.origin().ascii_serialization()));
    until(&mut browser, |b| b.tabs.get(filming).is_some_and(|tab| tab.state.records == [false; 3]));
    until(&mut browser, |b| b.tabs.get(filming).is_some_and(|tab| tab.title() == "over"));
}

#[test]
fn tabs_show_that_the_screen_is_shared() {
    let mut browser = browser();
    let script = "onmousedown = () => navigator.mediaDevices.getDisplayMedia().then(
        s => { track = s.getTracks()[0]; document.title = track.label; onmousedown = () => track.stop() },
        e => document.title = e.name)";
    let html = format!("<title>calls</title><script>{script}</script>");
    let url = server(move |_| answer("200 OK", &html));
    go_to(&mut browser, url, "calls");
    click_page(&mut browser);
    until(&mut browser, |b| {
        b.tabs.active().title() == "Window" && b.tabs.active().state.records == [false, false, true]
    });
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().state.records == [false; 3]);
}

#[test]
fn private_windows_do_not_tell_what_a_space_allows() {
    let browser = browser();
    let url = curious_server();
    let all = Power::ALL.map(|power| (power.name().to_owned(), true));
    let site = url.origin().ascii_serialization();
    browser.space.sites.borrow_mut().permissions.insert(site, all.into());
    browser.shared.tell_permits(&browser.space);
    let mut private = browser_of(&browser.shared, true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    private.navigate(url);
    until(&mut private, |b| b.tabs.active().title() == "0");
    click_page(&mut private);
    // The system would write down what notifications say.
    // The question may come after that on a busy machine.
    until(&mut private, |b| b.tabs.active().title() == "0 denied error" && !b.tabs.active().wants.is_empty());
    assert!(private.seekers.is_empty());
    let wants: Vec<_> = private.tabs.active().wants.iter().map(|want| want.power).collect();
    assert_eq!(wants, [Power::Location]);
}

#[test]
fn private_windows_do_not_know_the_zoom_of_earlier_ones() {
    let browser = browser();
    let url = server(|_| {
        answer("200 OK", "<script>(onresize = () => document.title = `${innerWidth}`)()</script>")
    });
    let width = |zooms: bool| {
        let mut private = browser_of(&browser.shared, true);
        private.new_tab();
        private.resize(900.0, 600.0, 1.0, BAR);
        private.navigate(url.clone());
        until(&mut private, |b| !b.tabs.active().is_loading() && b.tabs.active().url().is_some());
        // Pages get their size once it is known which site it is.
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            if let Some(news) = browser.shared.pages.wait(Duration::from_millis(20)) {
                private.receive(news);
            }
        }
        let width = private.tabs.active().title().to_owned();
        if zooms {
            private.run(Command::ZoomIn);
        }
        private.close();
        browser.shared.forget_private();
        width
    };
    assert_eq!(width(true), width(false));
}

/// Opens the menu of all spaces, as the window would have it done.
fn open_spaces(browser: &mut Browser) {
    click(browser, "spaces");
    assert_eq!(browser.effects.pop(), Some(Effect::SpacesMenu));
    let count = |space: &Rc<Space>| (space.id, browser.tabs_in(space.id));
    let counts = browser.shared.spaces().iter().map(count).collect();
    browser.open_spaces_menu(&counts);
}

fn menu_entry(browser: &Browser, name: &str) -> String {
    let (menu, _) = browser.menu.as_ref().expect("a menu");
    let is_it = |item: &Item| matches!(item, Item::Entry { label, .. } if label == name);
    format!("item-{}", menu.items.iter().position(is_it).expect(name))
}

fn new_space(browser: &mut Browser, name: &str) -> SpaceId {
    open_spaces(browser);
    let entry = menu_entry(browser, "New Space…");
    click(browser, &entry);
    type_text(browser, name);
    browser.key_pressed(&key("Enter"), None);
    browser.space.id
}

#[test]
fn swiping_the_spaces_control_switches_once_in_either_layout() {
    let mut browser = browser();
    let first = browser.space.id;
    let tab = browser.tabs.active().id;
    let work = new_space(&mut browser, "Work");
    let last = new_space(&mut browser, "Other");
    for column in [false, true] {
        browser.shared.settings.borrow_mut().has_column = column;
        let (x, y) = find(&mut browser, "spaces");
        browser.mouse_moved(x, y, Modifiers::default());
        assert!(browser.swipe_space([20.0, 2.0], true, false));
        assert_eq!(browser.space.id, last);
        assert!(browser.swipe_space([32.0, 0.0], false, false));
        assert_eq!((browser.space.id, browser.tabs.active().id), (first, tab));
        assert!(browser.swipe_space([180.0, 0.0], false, true));
        // Momentum immediately following finger lift.
        assert!(browser.swipe_space([100.0, 0.0], true, false));
        assert_eq!(browser.space.id, first);
        assert!(browser.swipe_space([60.0, 0.0], true, false));
        assert_eq!(browser.space.id, work);
        assert!(browser.swipe_space([60.0, 0.0], true, false));
        assert_eq!(browser.space.id, last);
        assert!(browser.swipe_space([-60.0, 0.0], true, false));
        assert_eq!(browser.space.id, work);
        assert!(browser.swipe_space([60.0, 0.0], true, false));
        assert_eq!(browser.space.id, last);
    }
}

#[test]
fn reversing_a_content_gesture_over_spaces_does_not_claim_the_swipe() {
    for column in [false, true] {
        let mut browser = browser();
        let first = browser.space.id;
        let work = new_space(&mut browser, "Work");
        browser.shared.settings.borrow_mut().has_column = column;
        let (x, y) = find(&mut browser, "spaces");
        browser.mouse_moved(400.0, 300.0, Modifiers::default());
        assert!(!browser.swipe_space([-15.0, 0.0], true, false));
        browser.mouse_moved(x, y, Modifiers::default());
        assert!(!browser.swipe_space([80.0, 0.0], false, false));
        assert_eq!(browser.space.id, work);
        // A fresh swipe starting on the control still switches exactly once.
        assert!(browser.swipe_space([60.0, 0.0], true, false));
        assert!(browser.swipe_space([90.0, 0.0], false, true));
        assert_eq!(browser.space.id, first);
    }
}

#[test]
fn page_navigation_keys_leave_the_next_space_swipe_available() {
    let mut browser = browser();
    let first = browser.space.id;
    let work = new_space(&mut browser, "Work");
    browser.mouse_moved(400.0, 300.0, Modifiers::default());
    for name in ["PageDown", "End", "PageUp", "Home"] {
        browser.key_pressed(&key(name), None);
        assert_eq!(browser.space.id, work, "{name}");
    }
    let (x, y) = find(&mut browser, "spaces");
    browser.mouse_moved(x, y, Modifiers::default());
    assert!(browser.swipe_space([60.0, 0.0], true, false));
    assert_eq!(browser.space.id, first);
}

#[test]
fn vertical_scroll_and_swipes_started_elsewhere_leave_spaces_alone() {
    let mut browser = browser();
    let work = new_space(&mut browser, "Work");
    let (x, y) = find(&mut browser, "spaces");
    browser.mouse_moved(400.0, 300.0, Modifiers::default());
    assert!(!browser.swipe_space([10.0, 0.0], true, false));
    browser.mouse_moved(x, y, Modifiers::default());
    assert!(!browser.swipe_space([90.0, 0.0], false, false));
    assert!(!browser.swipe_space([12.0, 40.0], true, false));
    assert!(!browser.swipe_space([90.0, 0.0], false, false));
    open_spaces(&mut browser);
    assert!(!browser.swipe_space([90.0, 0.0], true, false));
    assert_eq!(browser.space.id, work);
}

#[test]
fn spaces_are_made_and_chosen_from_the_strip() {
    let mut browser = browser();
    let first = browser.space.id;
    let tab = browser.tabs.active().id;
    let work = new_space(&mut browser, "Work");
    assert_ne!(work, first);
    assert_eq!((&*browser.space.look.borrow().name, browser.tabs.len()), ("Work", 1));
    assert_ne!(browser.tabs.active().id, tab);
    browser.new_tab();
    open_spaces(&mut browser);
    let entry = menu_entry(&browser, "Personal");
    click(&mut browser, &entry);
    assert_eq!((browser.space.id, browser.tabs.active().id, browser.tabs_in(work)), (first, tab, 2));
    // The same with keys.
    browser.run(Command::NextSpace);
    assert_eq!(browser.space.id, work);
    browser.run(Command::PreviousSpace);
    assert_eq!(browser.space.id, first);
    // Another name and color.
    browser.run(Command::EditSpace);
    type_text(&mut browser, " Home  sweet home ");
    choose(&mut browser, &Command::SpaceColor(Color::Green));
    choose(&mut browser, &Command::KeepSpace);
    assert_eq!(*browser.space.look.borrow(), Look::new("Home sweet home", Color::Green));
    // Giving up changes nothing.
    browser.run(Command::NewSpace);
    browser.key_pressed(&key("Escape"), None);
    assert!(browser.naming.is_none());
    assert_eq!(browser.shared.spaces().len(), 2);
    // Private windows have none.
    let mut private = Browser::new(browser.shared.clone(), browser.space.clone(), true);
    private.new_tab();
    private.run(Command::SpacesMenu);
    private.run(Command::NextSpace);
    private.run(Command::NewSpace);
    assert!(private.effects.is_empty() && private.naming.is_none() && private.space.id == first);
}

#[test]
fn tabs_of_other_spaces_go_on_and_stay_there() {
    let url = server(|lines| {
        let own = lines[0].split(' ').nth(1).unwrap_or("").to_owned();
        answer(
            "200 OK",
            &format!(
                "<title>wait</title><script>const known = document.cookie; document.cookie = 'known=1';
                 document.title = '{own} ' + (known || 'new');
                 let count = 0; onmessage = () => document.title = 'again';
                 setInterval(() => document.title = '{own} ' + (known || 'new') + ++count, 50);
                 if (location.pathname == '/opens') setTimeout(() => document.links[0].click(), 700)
                 </script><a href='/opened' target=_blank>x</a>"
            ),
        )
    });
    let mut browser = browser();
    let first = browser.space.id;
    let go = |browser: &mut Browser, path: &str| {
        browser.navigate(url.join(path).unwrap());
        let start = format!("/{path} ");
        until(browser, |browser| browser.tabs.active().title().starts_with(&start));
        browser.tabs.active().title().to_owned()
    };
    assert!(go(&mut browser, "one").contains("new"));
    assert!(go(&mut browser, "two").contains("known=1"));
    let kept = browser.tabs.active().id;
    // Someone else, for the same site.
    let work = new_space(&mut browser, "Work");
    assert!(go(&mut browser, "three").contains("new"));
    let number = |browser: &Browser| {
        let title = &browser.any_tab(kept).unwrap().state.title;
        title.rsplit("known=1").next().unwrap().parse::<u64>().unwrap_or(0)
    };
    let before = number(&browser);
    until(&mut browser, |browser| number(browser) > before + 2);
    let before = number(&browser);
    browser.switch_to(first);
    // It was not loaded again.
    assert!(browser.tabs.active().id == kept && number(&browser) >= before);
    assert!(browser.tabs.active().state.visits.len() == 2);
    // Neither the history nor what was closed or chosen is known there.
    browser.run(Command::ZoomIn);
    browser.run(Command::BookmarkPage);
    browser.new_tab();
    browser.close_tab_now(browser.tabs.active().id);
    browser.restore(Saved { visits: vec![], ..Saved::default() }, None);
    browser.switch_to(work);
    assert_eq!(browser.zoom(), 1.0);
    let history = browser.space.history.borrow().to_text();
    assert!(history.contains("/three") && !history.contains("/one"), "{history}");
    assert!(browser.space.bookmarks.borrow().list.is_empty());
    assert!(browser.space.closed.borrow().is_empty());
    browser.edit_address();
    type_text(&mut browser, "one");
    let suggested = &browser.typing.as_ref().unwrap().suggestions;
    assert!(suggested.iter().all(|one| !one.detail.contains("/one")), "{suggested:?}");
}

#[test]
fn what_a_page_opens_stays_in_its_space() {
    let url = server(|lines| match lines[0].contains(" /opened ") {
        true => answer("200 OK", "<title>opened</title><script>document.title += document.cookie</script>"),
        false => answer(
            "200 OK",
            "<title>wait</title><body><script>document.cookie = 'own=1';
             onclick = () => setTimeout(() => open('/opened'), 600);
             document.title = 'opener'</script>",
        ),
    });
    let mut browser = browser();
    let first = browser.space.id;
    go(&mut browser, url.as_str(), "opener");
    draw(&mut browser);
    browser.mouse_moved(400.0, 400.0, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    browser.mouse_released(0, Modifiers::default());
    let work = new_space(&mut browser, "Work");
    until(&mut browser, |browser| browser.tabs_in(first) == 2);
    assert_eq!((browser.space.id, browser.tabs.len()), (work, 1));
    browser.switch_to(first);
    let opened = browser.tabs.iter().last().unwrap().id;
    browser.select(opened);
    until(&mut browser, |browser| browser.tabs.active().title() == "openedown=1");
}

/// A profile that was made up, with what is in it.
fn start_with(directory: &std::path::Path) -> Rc<Shared> {
    // Other tests start processes, which have all open files for a moment.
    let end = Instant::now() + LIMIT;
    let pages = loop {
        let pages = Pages::start(Arc::new(|| {}), Some(directory.to_owned()), None).unwrap();
        if pages.keeps_data {
            break pages;
        }
        assert!(Instant::now() < end, "something still uses it");
    };
    Shared::new(pages, Store::new(Some(directory.to_owned())))
}

/// Writes everything, as at the end of the browser.
fn stop(shared: Rc<Shared>, browser: Option<Browser>) {
    shared.pages.save();
    if let Some(browser) = &browser {
        for space in shared.spaces() {
            let is_shown = space.id == browser.space.id;
            let (tabs, active) = if is_shown { browser.saved() } else { Default::default() };
            let shown = SavedWindow { tabs, active, ..SavedWindow::default() };
            let shown = is_shown.then_some(shown).into_iter();
            space.save(&shared.store.borrow(), shown.chain(browser.away_in(space.id)).collect(), None);
            space.write_downloads(&shared.store.borrow(), &mut shared.downloads.borrow_mut());
        }
        shared.note_current(browser.space.id);
        shared.store.borrow().write(crate::settings::FILE, shared.settings_text());
    }
    drop(shared.store.take());
    drop(browser);
    assert_eq!(Rc::strong_count(&shared), 1);
}

const REMEMBERS: &str = "<title>wait</title><script>
    const known = localStorage.name + document.cookie;
    const name = 'marker' + location.pathname.slice(1);
    localStorage.name = name;
    document.cookie = `name=${name}; max-age=9999`;
    document.title = known;
</script>";

fn made_up(name: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("spook-browser-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    directory
}

#[test]
fn a_profile_from_before_becomes_the_first_space() {
    let url = server(|_| answer("200 OK", REMEMBERS));
    let directory = made_up("before");
    // As earlier versions left it.
    let mut page = spook_engine::Page::with_profile(100.0, 100.0, &directory).unwrap();
    page.navigate(url.join("old").unwrap());
    page.wait();
    page.save();
    drop(page);
    let old = url.join("old").unwrap();
    let session = format!(
        r#"{{"version":1,"running":false,"crashes":0,"windows":[{{"active":1,"tabs":[
            {{"current":0,"visits":[{{"url":"{old}?1","title":"One","scroll":0}}]}},
            {{"current":0,"visits":[{{"url":"{old}","title":"Two","scroll":0}}]}}]}}]}}"#
    );
    let files = [
        ("session.json", session),
        (
            "settings.json",
            r#"{"appearance":"system","bookmarks_bar":false,"downloads":null,"engine":"DuckDuckGo","home":null,"knows_risks":false,"later":1,"permissions":{},"zooms":{"x.example":1.5}}"#.to_owned(),
        ),
        ("history.json", {
            let mut history = History::default();
            history.visit(&old, "Old", true);
            history.to_text()
        }),
    ];
    for (name, text) in &files {
        std::fs::write(directory.join(name), text).unwrap();
    }
    let shared = start_with(&directory);
    let space = shared.space(shared.current());
    assert_eq!((space.id, shared.spaces().len(), space.resting_tabs()), (FIRST, 1, 2));
    assert_eq!(space.history.borrow().len(), 1);
    assert_eq!(space.sites.borrow().zooms.len(), 1);
    let mut browser = Browser::new(shared.clone(), space, false);
    let tab = browser.adopt().unwrap();
    browser.resize(900.0, 600.0, 1.0, BAR);
    browser.select(tab);
    until(&mut browser, |b| b.tabs.active().title() == "markeroldname=markerold");
    new_space(&mut browser, "Work");
    go(&mut browser, url.join("new").unwrap().as_str(), "undefined");
    stop(shared, Some(browser));
    // An earlier version finds all that it knows where it was.
    let session = Session::from_text(&std::fs::read_to_string(directory.join("session.json")).unwrap());
    assert_eq!(session.unwrap().windows[0].tabs.len(), 2);
    let settings = std::fs::read_to_string(directory.join("settings.json")).unwrap();
    assert_eq!(settings, files[1].1);
    let page = spook_engine::Page::with_profile(100.0, 100.0, &directory).unwrap();
    assert_eq!(page.site_data().len(), 1);
    drop(page);
    std::fs::remove_dir_all(directory).unwrap();
}

/// Deletes a space as the window would have it done, and waits for the end of it.
fn delete(browser: &mut Browser, id: SpaceId, next: SpaceId) {
    browser.leave(id, next);
    browser.shared.delete_space(id).unwrap();
    assert_eq!((browser.space.id, browser.tabs_in(id)), (next, 0));
    let end = Instant::now() + LIMIT;
    loop {
        assert!(Instant::now() < end, "it is still there");
        let news = browser.shared.pages.wait(Duration::from_millis(20));
        let is_closed = matches!(news, Some(News::SpaceClosed(closed)) if closed == id);
        if let Some(news) = news.and_then(|news| browser.shared.receive(news)) {
            browser.receive(news);
        }
        if is_closed {
            break;
        }
    }
    // Until the files are gone.
    let (sender, done) = std::sync::mpsc::channel();
    browser.shared.store.borrow().tell(sender);
    done.recv().unwrap();
}

#[test]
fn spaces_come_back_and_go_for_good() {
    let url = server(|_| answer("200 OK", REMEMBERS));
    let directory = made_up("spaces");
    let shared = start_with(&directory);
    let mut browser = browser_with(shared.clone());
    go(&mut browser, url.join("first").unwrap().as_str(), "undefined");
    let work = new_space(&mut browser, "Work");
    go(&mut browser, url.join("work").unwrap().as_str(), "undefined");
    let play = new_space(&mut browser, "Play");
    go(&mut browser, url.join("play").unwrap().as_str(), "undefined");
    browser.switch_to(work);
    stop(shared, Some(browser));

    let shared = start_with(&directory);
    let names: Vec<String> = shared.spaces().iter().map(|space| space.look.borrow().name.clone()).collect();
    assert_eq!((names, shared.current()), (vec!["Personal".into(), "Work".into(), "Play".into()], work));
    let mut browser = Browser::new(shared.clone(), shared.space(work), false);
    let tab = browser.adopt().unwrap();
    browser.resize(900.0, 600.0, 1.0, BAR);
    browser.select(tab);
    until(&mut browser, |b| b.tabs.active().title() == "markerworkname=markerwork");
    // Nothing was read of what is not used yet, and it is not lost by that.
    assert!(!shared.spaces()[2].is_open());
    assert_eq!(shared.spaces()[2].resting_tabs(), 1);

    // The user has to be sure, and to have read it.
    browser.run(Command::EditSpace);
    choose(&mut browser, &Command::AskToDeleteSpace);
    assert_eq!(browser.sheet(), Some(Sheet::DeleteSpace));
    draw(&mut browser);
    browser.condemned = Some((work, Instant::now()));
    browser.run(Command::Answer(true));
    assert!(browser.effects.is_empty() && browser.condemned.is_some());
    browser.run(Command::Answer(false));
    assert!(browser.condemned.is_none());
    browser.run(Command::EditSpace);
    browser.run(Command::AskToDeleteSpace);
    std::thread::sleep(Duration::from_millis(600));
    browser.key_pressed(&key("Enter"), None);
    assert_eq!(browser.effects.pop(), Some(Effect::DeleteSpace(work)));
    delete(&mut browser, work, FIRST);
    let kept = contents(&directory);
    assert!(!kept.contains("markerwork") && kept.contains("markerfirst") && kept.contains("markerplay"));
    assert!(!directory.join(format!("spaces/{work}")).exists());
    // The first one can go as well, although its files are among those for all.
    delete(&mut browser, FIRST, play);
    let kept = contents(&directory);
    assert!(!kept.contains("markerfirst") && kept.contains("markerplay"), "{kept}");
    // Only the last one cannot.
    browser.shared.delete_space(play).unwrap();
    assert_eq!(browser.shared.spaces().len(), 1);
    browser.run(Command::EditSpace);
    let mut html = Html::default();
    browser.naming_html(&mut html, browser.naming.as_ref().unwrap());
    assert!(html.actions.contains(&Command::KeepSpace));
    assert!(!html.actions.contains(&Command::AskToDeleteSpace));
    stop(shared, Some(browser));

    let shared = start_with(&directory);
    let ids: Vec<SpaceId> = shared.spaces().iter().map(|space| space.id).collect();
    assert_eq!(ids, [play]);
    // A new one is not mistaken for one that is gone.
    assert!(shared.new_space(Look::new("Next", Color::Red)).unwrap().id > play);
    stop(shared, None);
    std::fs::remove_dir_all(directory).unwrap();
}

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/profile");
/// Where the saved profile knows its site. No system gives this port to others.
const PROFILE_PORT: u16 = 21783;

/// Serves the site of the saved profile, and counts how often it had to answer
/// what can be kept.
fn keeping_server(port: u16) -> (Url, Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Write};
    let end = Instant::now() + Duration::from_secs(60);
    // Tests of another copy of this can be running.
    let listener = loop {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => break listener,
            Err(error) => assert!(Instant::now() < end, "{error}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let url = format!("http://localhost:{}/", listener.local_addr().unwrap().port());
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let counted = counted.clone();
            std::thread::spawn(move || {
                let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
                let lines: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
                let Some(path) = lines.first().and_then(|line| line.split([' ', '?']).nth(1)) else { return };
                let cookie = lines.iter().find_map(|line| line.split_once("user="));
                let user = cookie.map_or("nobody", |(_, user)| user);
                let (kind, more, body) = match path {
                    "/who" => ("text/plain", String::new(), user.to_owned()),
                    "/answer" => {
                        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        ("text/plain", "Cache-Control: max-age=999999999\r\n".into(), format!("for-{user}"))
                    }
                    "/worker.js" => {
                        ("text/javascript", String::new(), "oninstall = () => skipWaiting()".into())
                    }
                    "/read" | "/report" | "/favicon.ico" => ("text/html", String::new(), SITE.to_owned()),
                    path => {
                        let cookie = format!("Set-Cookie: user={}; Max-Age=9999; HttpOnly\r\n", &path[1..]);
                        ("text/html", cookie, SITE.to_owned())
                    }
                };
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{more}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                );
            });
        }
    });
    (Url::parse(&url).unwrap(), count)
}

const SITE: &str = include_str!("../../tests/profile/site.html");

/// What the site says if all it knows is about one user.
fn all_of(user: &str, place: &str) -> String {
    format!(
        "signed={user} local={user} database={user} cache={user} file={user} worker={user} \
         answer=for-{user} place={place}"
    )
}

fn nothing(place: &str) -> String {
    all_of("none", place).replace("signed=none", "signed=nobody").replace("for-none", "for-nobody")
}

/// Loads a page of the site, and returns what it knows.
fn known_at(browser: &mut Browser, url: &Url) -> String {
    let mut url = url.clone();
    url.set_query(Some(&next_id().to_string()));
    browser.navigate(url.clone());
    until(browser, |b| {
        let state = &b.tabs.active().state;
        let is_there = state.visits.get(state.current).is_some_and(|visit| visit.url == url);
        is_there && ["signed=", "failed: "].iter().any(|start| state.title.starts_with(start))
    });
    browser.tabs.active().title().to_owned()
}

fn copy_all(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_all(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// The profile was written by the last version without spaces, a37ceabc.
#[test]
fn nothing_of_a_saved_profile_is_lost() {
    let directory = made_up("saved");
    copy_all(&std::path::Path::new(PROFILE).join("a37ceabc"), &directory);
    // Its cookies would end at some point.
    let cookies = std::fs::read_to_string(directory.join("cookies")).unwrap();
    let is_time = |part: &str| part.len() == 10 && part.parse::<u64>().is_ok();
    let later = (std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() + 9999).to_string();
    let cookies: Vec<&str> =
        cookies.split('\t').map(|part| if is_time(part) { &*later } else { part }).collect();
    std::fs::write(directory.join("cookies"), cookies.join("\t")).unwrap();
    let read = |name: &str| std::fs::read_to_string(directory.join(name)).unwrap();
    let (settings, bookmarks) = (read("settings.json"), read("bookmarks.json"));

    let (url, asked) = keeping_server(PROFILE_PORT);
    let shared = start_with(&directory);
    let space = shared.space(shared.current());
    assert_eq!((space.id, shared.spaces().len(), space.resting_tabs()), (FIRST, 1, 2));
    let mut browser = Browser::new(shared.clone(), space.clone(), false);
    let tab = browser.adopt().unwrap();
    browser.resize(900.0, 600.0, 1.0, BAR);
    browser.select(tab);
    let known = all_of("me", "granted");
    until(&mut browser, |b| b.tabs.active().title() == known);
    // It is still signed in, as the server says, which was not asked again for
    // what it had let the browser keep.
    assert_eq!(known_at(&mut browser, &url.join("read").unwrap()), known);
    assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert_eq!(browser.zoom(), 1.5);
    assert_eq!(space.bookmarks.borrow().list.len(), 1);
    assert_eq!(shared.settings.borrow().engine.name(), "Google");
    let seen = space.history.borrow().to_text();
    assert!(seen.contains("/me") && seen.contains("/read"), "{seen}");
    assert_eq!(shared.settings.borrow().downloads.as_deref(), Some("/nowhere/made-up".as_ref()));
    // Another space knows nothing of it, and takes nothing away.
    new_space(&mut browser, "Work");
    assert_eq!(known_at(&mut browser, &url.join("read").unwrap()), nothing("prompt"));
    drop(space);
    stop(shared, Some(browser));
    let same = |one: &str, other: &str| {
        let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(read(one), read(other));
    };
    same(&read("settings.json"), &settings);
    same(&read("bookmarks.json"), &bookmarks);
    let shared = start_with(&directory);
    let mut browser = Browser::new(shared.clone(), shared.space(FIRST), false);
    browser.resize(900.0, 600.0, 1.0, BAR);
    let tab = browser.adopt().unwrap();
    assert_eq!(browser.tabs.len(), 2);
    browser.select(tab);
    until(&mut browser, |b| b.tabs.active().title() == known);
    stop(shared, Some(browser));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_site_knows_someone_else_in_each_space() {
    let (url, _) = keeping_server(0);
    let at = |path: &str| url.join(path).unwrap();
    let directory = made_up("two");
    let shared = start_with(&directory);
    let mut browser = browser_with(shared.clone());
    let origin = url.origin().ascii_serialization();
    let decide = |browser: &Browser, answer: bool| {
        let given = [("geolocation".to_owned(), answer)].into();
        browser.space.sites.borrow_mut().permissions.insert(origin.clone(), given);
        browser.shared.tell_permits(&browser.space);
    };
    decide(&browser, true);
    assert_eq!(known_at(&mut browser, &at("me")), all_of("me", "granted"));
    let work = new_space(&mut browser, "Work");
    assert_eq!(known_at(&mut browser, &at("read")), nothing("prompt"));
    // What a server let it keep for nobody is not for someone.
    decide(&browser, false);
    let theirs = all_of("other", "denied").replace("for-other", "for-nobody");
    assert_eq!(known_at(&mut browser, &at("other")), theirs);
    // Both at once, and again after a restart.
    browser.switch_to(FIRST);
    assert_eq!(known_at(&mut browser, &at("read")), all_of("me", "granted"));
    browser.switch_to(work);
    assert_eq!(known_at(&mut browser, &at("read")), theirs);
    stop(shared, Some(browser));
    let shared = start_with(&directory);
    let mut browser = Browser::new(shared.clone(), shared.space(work), false);
    browser.new_tab();
    browser.resize(900.0, 600.0, 1.0, BAR);
    assert_eq!(known_at(&mut browser, &at("read")), theirs);
    browser.switch_to(FIRST);
    assert_eq!(known_at(&mut browser, &at("read")), all_of("me", "granted"));
    // Only what the other one had goes with it.
    delete(&mut browser, work, FIRST);
    assert!(!directory.join(format!("spaces/{work}")).exists());
    assert_eq!(known_at(&mut browser, &at("read")), all_of("me", "granted"));
    stop(shared, Some(browser));
    let shared = start_with(&directory);
    let mut browser = browser_with(shared.clone());
    assert_eq!(shared.spaces().len(), 1);
    assert_eq!(known_at(&mut browser, &at("read")), all_of("me", "granted"));
    stop(shared, Some(browser));
    std::fs::remove_dir_all(directory).unwrap();
}

/// What a server is told about who asks: which one it is, the path, the cookies
/// and the password.
type Told = Arc<std::sync::Mutex<Vec<[String; 4]>>>;

#[test]
fn servers_see_another_login_in_each_space_and_private_window() {
    const PAGE: &str = "<title>wait</title><body><script>(async () => {
        const own = path => path + location.search;
        const loads = element => new Promise(done => {
            element.onload = element.onerror = done;
            document.body.append(element);
        });
        const image = new Image(), frame = document.createElement('iframe');
        [image.src, frame.src] = [own('/image'), own('/frame')];
        await Promise.all([loads(image), loads(frame)]);
        await fetch(own('/fetch'), { credentials: 'include' });
        navigator.sendBeacon(own('/beacon'), 'x');
        await new Promise(done => new WebSocket(`ws://${location.host}${own('/socket')}`).onclose = done);
        await fetch(own('/end'));
        document.title = 'done' + document.cookie;
    })()</script>";
    let told = Told::default();
    let notes = told.clone();
    let url = server(move |lines| {
        let path = lines[0].split(' ').nth(1).unwrap();
        let header = |name: &str| {
            let line = lines.iter().find(|line| line.to_lowercase().starts_with(name));
            line.and_then(|line| line.split_once(": ")).map_or(String::new(), |(_, value)| value.to_owned())
        };
        // Icons only say which page wants them.
        let referrer = header("referer:");
        let from = |text: &str| text.split_once("?who=").map(|(_, who)| who.to_owned());
        let who = from(path).or_else(|| from(&referrer)).unwrap_or("nobody".to_owned());
        let path = path.split('?').next().unwrap();
        let (cookies, password) = (header("cookie:"), header("authorization:"));
        let is_closed = path == "/door" && password.is_empty();
        notes.lock().unwrap().push([who.clone(), path.to_owned(), cookies, password]);
        let keep = format!("Set-Cookie: id={who}; HttpOnly; Max-Age=9999; Path=/");
        match path {
            "/door" if is_closed => answer("401 No\r\nWWW-Authenticate: Basic realm=\"Door\"", ""),
            "/door" => answer("200 OK", "<title>inside</title>"),
            "/page" => answer(&format!("200 OK\r\n{keep}"), PAGE),
            _ => answer("200 OK", ""),
        }
    });
    let at = |path: &str, who: &str| url.join(&format!("{path}?who={who}")).unwrap();
    let visit = |browser: &mut Browser, who: &str| {
        browser.navigate(at("page", who));
        let own = at("page", who);
        until(browser, |b| b.tabs.active().url() == Some(&own) && b.tabs.active().title() == "done");
    };
    let sign_in = |browser: &mut Browser, who: &str| {
        browser.navigate(at("door", who));
        until(browser, is_asked);
        type_text(browser, who);
        draw(browser);
        browser.key_pressed(&key("Tab"), None);
        type_text(browser, "right");
        browser.key_pressed(&key("Enter"), None);
        until(browser, |b| b.tabs.active().title() == "inside");
    };
    let open_private = |browser: &Browser| {
        let mut private = Browser::new(browser.shared.clone(), browser.space.clone(), true);
        private.new_tab();
        private.resize(900.0, 600.0, 1.0, BAR);
        private
    };
    let mut browser = browser();
    visit(&mut browser, "first");
    sign_in(&mut browser, "first");
    let mut private = open_private(&browser);
    visit(&mut private, "private");
    sign_in(&mut private, "private");
    let work = new_space(&mut browser, "Work");
    visit(&mut browser, "work");
    sign_in(&mut browser, "work");
    // All of them again, while the others are signed in.
    for _ in 0..2 {
        visit(&mut private, "private");
        visit(&mut browser, "work");
        browser.navigate(at("door", "work"));
        until(&mut browser, |b| b.tabs.active().title() == "inside");
        browser.switch_to(FIRST);
        visit(&mut browser, "first");
        browser.navigate(at("door", "first"));
        until(&mut browser, |b| b.tabs.active().title() == "inside");
        browser.switch_to(work);
    }
    private.close();
    browser.shared.forget_private();
    let mut late = open_private(&browser);
    visit(&mut late, "late");
    sign_in(&mut late, "late");

    let told = told.lock().unwrap();
    let mut passwords: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for [who, path, cookies, password] in told.iter() {
        assert!(cookies.is_empty() || *cookies == format!("id={who}"), "{who} at {path}: {cookies}");
        if !password.is_empty() {
            passwords.entry(who).or_default().push(password);
        }
    }
    for path in ["/page", "/image", "/frame", "/fetch", "/beacon", "/socket", "/end"] {
        for who in ["first", "work", "private"] {
            let known =
                |[one, at, cookies, _]: &&[String; 4]| one == who && at == path && !cookies.is_empty();
            assert!(told.iter().filter(known).count() >= 2, "{who} at {path}: {told:?}");
        }
    }
    let mut all: Vec<&str> = passwords.values().flat_map(|all| all.iter().copied()).collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!((passwords.len(), all.len()), (4, 4), "{passwords:?}");
    for own in passwords.values() {
        assert!(own.iter().all(|password| password == &own[0]), "{passwords:?}");
    }
}

#[test]
fn what_was_interrupted_is_finished() {
    let directory = made_up("interrupted");
    let write = |name: &str, text: &str| {
        let path = directory.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("spaces/1/space.json", r#"{"name":"Gone","color":"red"}"#);
    write("spaces/1/gone", "soon");
    write("spaces/1/cookies", "marker");
    write("spaces/2.new/cookies", "marker");
    // Written by a page that was late.
    write("spaces/3/storage/x", "marker");
    write("spaces/4/space.json", r#"{"name":"Kept","color":"green","later":[1]}"#);
    // Nobody can read these, but they are there.
    write("spaces/5/space.json", "{");
    write("spaces/5/history.json", "precious");
    write("spaces/notes.txt", "from elsewhere");
    for _ in 0..2 {
        let shared = start_with(&directory);
        let seen: Vec<(SpaceId, String)> =
            shared.spaces().iter().map(|space| (space.id, space.look.borrow().name.clone())).collect();
        assert_eq!(seen, [(0, "Personal".into()), (4, "Kept".into()), (5, "Space 6".into())]);
        stop(shared, None);
        assert!(!contents(&directory).contains("marker"));
        assert!(
            directory.join("spaces/5/history.json").exists() && directory.join("spaces/notes.txt").exists()
        );
    }
    // The first one is deleted in the same way.
    write("gone", "soon");
    write("history.json", "marker");
    write("cookies", "marker");
    let shared = start_with(&directory);
    assert_eq!(shared.spaces().len(), 2);
    stop(shared, None);
    assert!(!contents(&directory).contains("marker"));
    // An earlier version has used the profile since.
    write("session.json", r#"{"windows":[]}"#);
    let shared = start_with(&directory);
    assert_eq!(shared.spaces().len(), 3);
    stop(shared, None);
    std::fs::remove_dir_all(directory).unwrap();
}

/// `SPOOK_PICTURES=directory cargo test -p spook-browser -- --ignored picture_spaces`
#[test]
#[ignore = "writes files for people to look at"]
fn picture_spaces() {
    let directory = std::path::PathBuf::from(std::env::var("SPOOK_PICTURES").unwrap());
    let save = |browser: &mut Browser, name: &str| {
        save(&directory, browser, name, &[(1100.0, 720.0, 2.0), (460.0, 420.0, 2.0)]);
    };
    let mut browser = browser();
    let welcome = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pages/welcome.html");
    go(&mut browser, welcome, "Hello from Spook");
    browser.new_tab();
    new_space(&mut browser, "Work");
    go(&mut browser, welcome, "Hello from Spook");
    new_space(&mut browser, "Studio and the like");
    browser.switch_to(FIRST + 1);
    // The mouse is somewhere over the page.
    browser.mouse_moved(230.0, 300.0, Modifiers::default());
    save(&mut browser, "space-closed");
    let look = browser.space.look.borrow().clone();
    for color in Color::ALL {
        browser.space.look.borrow_mut().color = color;
        save(&mut browser, &format!("space-{}", color.name()));
    }
    browser.space.look.replace(look);
    let (x, y) = find(&mut browser, "spaces");
    browser.mouse_moved(x + 8.0, y + 8.0, Modifiers::default());
    save(&mut browser, "space-hover");
    open_spaces(&mut browser);
    browser.key_pressed(&key("ArrowDown"), None);
    save(&mut browser, "space-menu");
    browser.menu = None;
    browser.run(Command::NewSpace);
    save(&mut browser, "space-new");
    browser.run(Command::EditSpace);
    save(&mut browser, "space-edit");
    browser.run(Command::AskToDeleteSpace);
    save(&mut browser, "space-delete");
}

/// Presses Tab, and says what has the keys then.
fn step(browser: &mut Browser, is_back: bool) -> String {
    draw(browser);
    let modifiers = Modifiers { shift: is_back, ..Modifiers::default() };
    browser.key_pressed(&Key { modifiers, ..key("Tab") }, None);
    place(browser)
}

fn place(browser: &Browser) -> String {
    let field = browser.typing.as_ref().map(|typing| typing.field.id().to_owned());
    field.or_else(|| browser.stop().map(|stop| stop.id.clone())).unwrap_or_default()
}

#[test]
fn the_interface_can_be_used_without_a_mouse() {
    let mut browser = browser();
    go(&mut browser, &page("keys.html", "<title>Keys</title>"), "Keys");
    assert!(browser.is_page_in_use());
    browser.run(Command::EditAddress);
    assert_eq!(step(&mut browser, false), "menu");
    // What is around the address shows once nobody types there.
    assert_eq!(step(&mut browser, true), "star");
    assert_eq!(step(&mut browser, true), "address");
    let tab = format!("tab-{}", browser.tabs.active().id);
    let mut before = Vec::new();
    while before.last() != Some(&"spaces".to_owned()) {
        before.push(step(&mut browser, true));
        assert!(before.len() < 9, "{before:?}");
    }
    assert!(before.contains(&tab) && before.contains(&"reload".to_owned()), "{before:?}");
    // The page is at both ends.
    assert_eq!(step(&mut browser, true), "");
    assert!(browser.is_page_in_use());
}

#[test]
fn dialogs_give_the_keys_back() {
    let mut browser = browser();
    go(&mut browser, &page("back.html", "<title>Back</title>"), "Back");
    browser.run(Command::EditAddress);
    while place(&browser) != "spaces" {
        step(&mut browser, true);
    }
    browser.run(Command::EditSpace);
    assert_eq!(place(&browser), "space-name");
    let color = browser.naming.as_ref().unwrap().color;
    // Only one of the colors is on the way, and arrows choose another.
    step(&mut browser, false);
    browser.key_pressed(&key("ArrowRight"), None);
    assert_ne!(browser.naming.as_ref().unwrap().color, color);
    let mut seen = Vec::new();
    while place(&browser) != "space-name" {
        seen.push(step(&mut browser, false));
        assert!(browser.naming.is_some() && seen.len() < 9);
    }
    assert_eq!(seen.len(), 3, "Cancel, Done and the name: {seen:?}");
    step(&mut browser, true);
    step(&mut browser, true);
    // That was Cancel.
    browser.key_pressed(&key("Enter"), None);
    assert!(browser.naming.is_none());
    assert_eq!(browser.space.look.borrow().color, color);
    assert_eq!(place(&browser), "spaces");
    browser.key_pressed(&key("Escape"), None);
    assert!(browser.is_page_in_use());
}

#[test]
fn questions_are_not_answered_by_what_has_the_keys_behind_them() {
    let mut browser = browser();
    go(&mut browser, &page("ask.html", "<title>Ask</title>"), "Ask");
    browser.shared.new_space(crate::spaces::Look::new("Other", Color::Red)).unwrap();
    browser.run(Command::EditAddress);
    step(&mut browser, false);
    browser.run(Command::EditSpace);
    browser.run(Command::AskToDeleteSpace);
    assert_eq!(place(&browser), "");
    step(&mut browser, false);
    // The first button is the one that changes nothing.
    browser.key_pressed(&key(" "), None);
    assert!(browser.condemned.is_none() && browser.effects.is_empty());
}

#[test]
fn dates_and_colors_are_chosen_next_to_their_controls() {
    let mut browser = browser();
    let html = "<title>0</title><input type=date id=d value=2026-12-24 onclick='showPicker()' \
        onchange='document.title = value' oninput='seen = value' \
        style='position:absolute;left:0;top:0;width:200px;height:60px'>";
    go(&mut browser, &page("dates.html", html), "0");
    click_page(&mut browser);
    until(&mut browser, |browser| browser.popup.is_some());
    draw(&mut browser);
    let rect = browser.popup.as_ref().unwrap().panel.rect;
    let place = browser.page_rect();
    assert!(rect[0] == place[0].max(8.0) && rect[1] >= place[1] + 60.0, "{rect:?} {place:?}");
    browser.key_pressed(&key("ArrowRight"), None);
    browser.key_pressed(&key("Enter"), None);
    until(&mut browser, |browser| browser.tabs.active().title() == "2026-12-25");
    assert!(browser.popup.is_none());

    let html = "<title>0</title><input type=color value='#ff0000' onchange='document.title = value' \
        style='position:absolute;left:0;top:0;width:200px;height:60px'>";
    go(&mut browser, &page("colors.html", html), "0");
    click_page(&mut browser);
    until(&mut browser, |browser| browser.popup.is_some());
    click(&mut browser, "swatch-0");
    // Pressing somewhere else is the end of it.
    browser.mouse_moved(850.0, 550.0, Modifiers::default());
    browser.mouse_pressed(0, Modifiers::default());
    until(&mut browser, |browser| browser.tabs.active().title() == "#000000");
}

#[test]
fn forms_say_what_is_missing() {
    let mut browser = browser();
    let html = format!(
        "<title>0</title><form><button {BUTTON}>Send</button>\
        <input required style='position:absolute;top:150px;left:0'></form>"
    );
    go(&mut browser, &page("missing.html", &html), "0");
    click_page(&mut browser);
    until(&mut browser, |browser| browser.popup.is_some());
    // It goes with the next key, which the page gets.
    browser.key_pressed(&key("a"), Some("a"));
    assert!(browser.popup.is_none());
}

#[test]
fn suggestions_of_pages_are_chosen_while_typing() {
    let mut browser = browser();
    let html = "<title>0</title><input list=l onchange='document.title = value' \
        style='position:absolute;left:0;top:0;width:200px;height:60px'>\
        <datalist id=l><option>Paris<option>London<option>Lyon</datalist>";
    go(&mut browser, &page("suggestions.html", html), "0");
    click_page(&mut browser);
    until(&mut browser, |browser| browser.popup.is_some());
    // The page still gets what is typed.
    browser.key_pressed(&key("l"), Some("l"));
    let has_two = |browser: &mut Browser| {
        draw(browser);
        let mut panel = browser.popup.as_mut().map(|shown| &mut shown.panel);
        let mut has = |id: &str| panel.as_mut().is_some_and(|panel| panel.rect_of(id).is_some());
        has("offer-1") && !has("offer-2")
    };
    let end = Instant::now() + Duration::from_secs(20);
    while !has_two(&mut browser) {
        assert!(Instant::now() < end);
        let pause = Instant::now() + Duration::from_millis(20);
        until(&mut browser, |_| Instant::now() > pause);
    }
    browser.key_pressed(&key("ArrowDown"), None);
    browser.key_pressed(&key("ArrowDown"), None);
    browser.key_pressed(&key("Enter"), None);
    assert!(browser.popup.is_none());
    until(&mut browser, |browser| browser.tabs.active().title() == "Lyon");
}

/// A page that uses each thing that pages get from the browser or from the system.
fn demanding_server() -> Url {
    let page = r##"<title>uses</title><body><h1>Uses</h1><iframe src="/frame"></iframe><script>
const all = {}, late = ms => new Promise((_, no) => setTimeout(() => no(Error('late')), ms));
const use = async (name, run) => {
    try { all[name] = String(await Promise.race([run(), late(9000)])); } catch (error) { all[name] = '' + error; }
};
const next = (target, kind = 'message') => new Promise(yes => target.addEventListener(kind, yes, { once: true }));
const red = { r: 255, g: 0, b: 0 };
(async () => {
    await use('worker', async () => {
        const worker = new Worker('/worker.js');
        const said = next(worker);
        worker.postMessage(20);
        return (await said).data;
    });
    await use('shared worker', async () => {
        const worker = new SharedWorker('/shared.js');
        const said = next(worker.port);
        worker.port.start();
        return (await said).data;
    });
    await use('service worker', async () => {
        const controlled = next(navigator.serviceWorker, 'controllerchange');
        await navigator.serviceWorker.register('/service.js');
        await controlled;
        return (await fetch('/made-up')).text();
    });
    await use('channel', async () => {
        const channel = new BroadcastChannel('uses');
        const said = next(channel);
        frames[0].postMessage('tell', '*');
        return (await said).data;
    });
    await use('database', async () => {
        const open = indexedDB.open('uses', 1);
        open.onupgradeneeded = () => open.result.createObjectStore('all');
        await next(open, 'success');
        const store = open.result.transaction('all', 'readwrite').objectStore('all');
        store.put({ word: 'kept' }, 1);
        const got = store.get(1);
        await next(got, 'success');
        return got.result.word;
    });
    await use('caches', async () => {
        const cache = await caches.open('uses');
        await cache.put('/stored', new Response('stored'));
        return (await caches.match('/stored')).text();
    });
    await use('own files', async () => {
        const file = await (await navigator.storage.getDirectory()).getFileHandle('a', { create: true });
        const stream = await file.createWritable();
        await stream.write('written');
        await stream.close();
        return (await file.getFile()).text();
    });
    await use('storage', async () => {
        [localStorage.a, sessionStorage.a, document.cookie] = ['b', 'c', 'd=e'];
        return [localStorage.a, sessionStorage.a, document.cookie];
    });
    await use('events', async () => {
        const source = new EventSource('/events');
        const event = await next(source);
        source.close();
        return event.data;
    });
    await use('webgl', async () => {
        const gl = document.createElement('canvas').getContext('webgl'), pixel = new Uint8Array(4);
        // Programs only have it if they were built with that feature.
        if (!gl) return 'none';
        gl.clearColor(1, 0, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
        return pixel;
    });
    await use('pictures', async () => {
        const canvas = document.createElement('canvas'), context = canvas.getContext('2d');
        context.fillStyle = 'red';
        context.fillRect(0, 0, 9, 9);
        const picture = await createImageBitmap(await new Promise(yes => canvas.toBlob(yes)));
        context.clearRect(0, 0, 9, 9);
        context.drawImage(picture, 0, 0);
        return context.getImageData(4, 4, 1, 1).data;
    });
    await use('sound', async () => {
        const audio = new OfflineAudioContext(1, 480, 48000), tone = new ConstantSourceNode(audio);
        tone.connect(audio.destination);
        tone.start();
        return (await audio.startRendering()).getChannelData(0)[100];
    });
    await use('secrets', async () => {
        const hash = await crypto.subtle.digest('SHA-256', new Uint8Array());
        return new Uint8Array(hash)[0] + ' ' + crypto.randomUUID().length;
    });
    await use('assembly', async () => {
        const code = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 127, 3, 2, 1, 0, 7, 5, 1, 1, 97, 0, 0,
            10, 6, 1, 4, 0, 65, 42, 11]);
        return (await WebAssembly.instantiate(code)).instance.exports.a();
    });
    await use('devices', async () => (await navigator.mediaDevices.enumerateDevices()).map(one => one.kind).sort());
    await use('permissions', async () => (await navigator.permissions.query({ name: 'geolocation' })).state);
    await use('gamepad', async () => {
        for (;;) {
            const pad = navigator.getGamepads().find(pad => pad?.buttons[0].pressed);
            if (pad) return pad.id;
            await new Promise(yes => setTimeout(yes, 20));
        }
    });
    await use('region', async () => navigator.languages.length > 0 && !!new Intl.DateTimeFormat().resolvedOptions().timeZone);
    window.found = Object.entries(all).map(([name, text]) => name + ': ' + text).join('\n');
    document.title = 'used';
})();
onclick = () => {
    const other = open('/other');
    onmessage = ({ data }) => {
        // Windows in other tabs cannot be looked into yet.
        other.close();
        document.title = data;
    };
    if (!other) document.title = 'nothing opened';
};
onerror = text => document.title = text;
onpageshow = event => { if (event.persisted) document.title = 'kept'; };
</script>"##;
    server(move |lines| {
        let script = |text: &str| answer("200 OK", text).replace("text/html", "text/javascript");
        let path = lines.first().and_then(|line| line.split(' ').nth(1)).unwrap_or_default();
        match path {
            "/" => answer("200 OK", page),
            "/frame" => answer(
                "200 OK",
                "<script>onmessage = () => new BroadcastChannel('uses').postMessage('from a frame')</script>",
            ),
            "/other" => answer(
                "200 OK",
                "<title>other</title><script>onerror = text => document.title = text;
                onload = () => opener?.postMessage('hello', '*')</script>",
            ),
            "/worker.js" => script("onmessage = event => postMessage(event.data + 1)"),
            "/shared.js" => script("onconnect = event => event.ports[0].postMessage('shared')"),
            "/service.js" => script(
                "oninstall = () => skipWaiting(); onactivate = event => event.waitUntil(clients.claim());
                onfetch = event => { if (event.request.url.endsWith('/made-up')) event.respondWith(new Response('made up')) }",
            ),
            "/events" => answer("200 OK", "data: news\n\n").replace("text/html", "text/event-stream"),
            _ => answer("404 Not Found", ""),
        }
    })
}

/// The list in `docs/decisions/0015-process-isolation.md` goes by this.
#[test]
fn pages_can_use_everything() {
    let mut browser = browser();
    let url = demanding_server();
    browser.navigate(url.clone());
    let is_titled = |title: &'static str| move |b: &Browser| b.tabs.active().title() == title;
    // Only pages that ask for them hear of gamepads.
    until(&mut browser, |b| b.tabs.active().state.gamepads);
    let tab = browser.tabs.active().id;
    let pad = spook_engine::Gamepad { buttons: vec![1.0; 17], axes: vec![0.0; 4], standard: true };
    browser.send(Order::Gamepad(tab, 0, Some(pad)));
    until(&mut browser, is_titled("used"));
    let look = |browser: &mut Browser, script: &str| {
        let id = next_id();
        browser.send(Order::Inspect(tab, id, Inspection::Evaluate(script.to_owned())));
        loop {
            let shared = browser.shared.clone();
            match shared.next_news().or_else(|| shared.pages.wait(LIMIT)).unwrap() {
                News::Inspected(_, own, result) if own == id => return result.unwrap(),
                news => _ = browser.receive(news),
            }
        }
    };
    let expected = "worker: 21\nshared worker: shared\nservice worker: made up\nchannel: from a frame\n\
        database: kept\ncaches: stored\nown files: written\nstorage: b,c,d=e\nevents: news\nwebgl: none\n\
        pictures: 255,0,0,255\nsound: 1\nsecrets: 227 36\nassembly: 42\ndevices: audioinput,videoinput\n\
        permissions: prompt\ngamepad: Gamepad\nregion: true";
    assert_eq!(look(&mut browser, "found"), expected);

    // A page that it opens knows it, and can be closed by it.
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.get(tab).unwrap().title() == "hello" && b.tabs.len() == 1);
    // Going back finds it as it was, if it had no connection to others.
    let plain = server(|_| {
        answer(
            "200 OK",
            "<title>plain</title><script>onpageshow = e => { if (e.persisted) document.title = 'kept' }</script>",
        )
    });
    go_to(&mut browser, plain.clone(), "plain");
    go_to(&mut browser, url.join("/other").unwrap(), "other");
    browser.run(Command::Back);
    until(&mut browser, is_titled("kept"));
}

/// The window of a browser whose pages are in processes of their own.
fn browser_apart() -> Browser {
    browser_with(Shared::new(Pages::apart(Arc::new(|| {}), None, None).unwrap(), Store::default()))
}

#[test]
fn tabs_say_that_their_process_ended_and_can_be_loaded_again() {
    let mut browser = browser_apart();
    let url = server(|_| answer("200 OK", "<title>web</title>"));
    go_to(&mut browser, url.clone(), "web");
    let first = browser.tabs.active().id;
    browser.new_tab();
    go_to(&mut browser, url, "web");
    browser.shared.pages.as_apart().kill();
    until(&mut browser, |b| b.tabs.iter().all(|tab| tab.is_broken));
    draw(&mut browser);
    assert!(!browser.shows_page() && !browser.tabs.active().is_loading());
    browser.run(Command::Reload);
    until(&mut browser, |b| {
        b.shows_page() && b.tabs.active().title() == "web" && !b.tabs.active().is_loading()
    });
    // The other one waits until the user wants it.
    assert!(browser.tabs.get(first).unwrap().is_broken);
    browser.select(first);
    browser.run(Command::Reload);
    until(&mut browser, |b| b.shows_page() && !b.tabs.active().is_broken && !b.tabs.active().is_loading());
}

#[test]
fn screen_readers_hear_of_pages_and_use_them() {
    let mut browser = browser();
    browser.send(Order::Listen(true));
    let html = "<h1>Heading</h1><button onclick='this.textContent = \"Pressed\"'>Press</button>";
    browser.navigate(Url::parse(&format!("data:text/html,{html}")).unwrap());
    let hear = |browser: &mut Browser, name: &str| {
        let end = Instant::now() + LIMIT;
        loop {
            assert!(Instant::now() < end, "nobody heard of {name}");
            let shared = browser.shared.clone();
            match shared.next_news().or_else(|| shared.pages.wait(Duration::from_millis(20))) {
                Some(News::Accessible(tab, updates)) => {
                    let mut nodes = updates.into_iter().flat_map(|update| update.nodes);
                    if let Some(node) = nodes.find(|node| node.name == name) {
                        return (tab, node.id);
                    }
                }
                Some(news) => _ = browser.receive(news),
                None => {}
            }
        }
    };
    let (tab, button) = hear(&mut browser, "Press");
    browser.send(Order::Assist(tab, button, crate::accessible::Act::Press));
    hear(&mut browser, "Pressed");
}
