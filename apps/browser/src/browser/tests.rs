use super::*;
use crate::powers::Power;
use crate::search::Engine;
use crate::settings::Appearance;
use spook_engine::{FailureKind, Place, SiteData, parse_address};
use std::io::Read as _;
use std::sync::Arc;

const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };
const LIMIT: Duration = Duration::from_secs(20);

fn shared() -> Rc<Shared> {
    Shared::new(
        Pages::start(Arc::new(|| {}), None, None).unwrap(),
        Settings::default(),
        History::default(),
        Bookmarks::default(),
    )
}

fn browser_with(shared: Rc<Shared>) -> Browser {
    let mut browser = Browser::new(shared, false);
    browser.new_tab();
    browser.resize(900.0, 600.0, 1.0, BAR);
    browser
}

fn browser() -> Browser {
    browser_with(shared())
}

fn draw(browser: &mut Browser) {
    let (width, height) = (browser.size.0 * browser.scale, browser.size.1 * browser.scale);
    let mut pixels = vec![0; width as usize * height as usize * 4];
    browser.draw(&mut pixels, width as u32, height as u32);
}

/// Takes in news until something is so.
fn until(browser: &mut Browser, is_done: impl Fn(&Browser) -> bool) {
    let end = Instant::now() + LIMIT;
    while !is_done(browser) {
        assert!(Instant::now() < end, "this never happened");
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
            let found = match browser.menu.is_some() {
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
    browser.navigate(parse_address(address).unwrap());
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
    let mut browser = Browser::new(shared(), false);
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
    browser.mouse_moved(x + 2000.0, y, none);
    draw(&mut browser);
    browser.mouse_released(0, none);
    let order: Vec<_> = browser.tabs.iter().map(|tab| tab.id).collect();
    assert_eq!(order, [ids[1], ids[2], ids[0]]);
    assert_eq!(browser.tabs.active().id, ids[0]);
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
    browser.navigate(parse_address(&page("composed.html", html)).unwrap());
    until(&mut browser, |b| b.tabs.active().title() == "ready");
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
    let busy = "<title>busy</title><script>onclick = () => { const end = Date.now() + 1500; while (Date.now() < end); }</script>";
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
    let look = strip::Look {
        theme: Theme::Light,
        tabs: &browser.tabs,
        places: &places,
        width: 900.0,
        bar: BAR,
        scroll: 0.0,
        dragged: None,
        down: None,
        turn: 0,
        is_private: false,
    };
    let html = strip::html(&look);
    assert!(html.contains("&lt;b id=new-tab&gt;&quot;&#39;x"));
}

#[test]
fn addresses_are_suggested_from_what_is_known() {
    let mut browser = browser();
    let visit = |browser: &Browser, address: &str, title: &str| {
        browser.shared.history.borrow_mut().visit(&Url::parse(address).unwrap(), title, true);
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
    let mut private = Browser::new(browser.shared.clone(), true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    go(&mut private, &address, "Seen");
    assert_eq!(browser.shared.history.borrow().len(), 0);
}

#[test]
fn bookmarks_are_made_changed_and_shown() {
    let mut browser = browser();
    let address = page("star.html", "<title>Star</title>");
    go(&mut browser, &address, "Star");
    let url = parse_address(&address).unwrap();
    click(&mut browser, "star");
    let id = browser.shared.bookmarks.borrow().of(&url).unwrap().id;
    type_text(&mut browser, "Sun");
    choose(&mut browser, &Command::Done);
    assert_eq!(browser.shared.bookmarks.borrow().get(id).unwrap().title, "Sun");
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
    assert_eq!(browser.shared.bookmarks.borrow().list.len(), 1);
    click(&mut browser, "star");
    choose(&mut browser, &Command::DeleteBookmark(id));
    assert!(browser.shared.bookmarks.borrow().get(id).is_none());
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
    assert!(browser.shared.settings.borrow().zooms.is_empty());
}

/// `SPOOK_PICTURES=directory cargo test -p spook-browser -- --ignored pictures`
/// draws the window in several ways, for people to look at.
#[test]
#[ignore = "writes files for people to look at"]
fn pictures() {
    let directory = std::path::PathBuf::from(std::env::var("SPOOK_PICTURES").unwrap());
    let save = |browser: &mut Browser, name: &str, sizes: &[(f32, f32, f32)]| {
        for (width, height, scale) in sizes {
            for theme in [Theme::Light, Theme::Dark] {
                browser.theme = theme;
                let menu = browser.menu.take();
                browser.resize(*width, *height, *scale, BAR);
                browser.menu = menu;
                let (w, h) = ((width * scale) as u32, (height * scale) as u32);
                let mut pixels = vec![0; w as usize * h as usize * 4];
                browser.await_frame();
                // Frames only follow once the window has used the last one.
                for _ in 0..3 {
                    browser.draw(&mut pixels, w, h);
                    let end = Instant::now() + Duration::from_millis(40);
                    until(browser, |_| Instant::now() > end);
                }
                browser.draw(&mut pixels, w, h);
                let theme = if theme.is_dark() { "dark" } else { "light" };
                let file = directory.join(format!("{name}-{width}x{height}@{scale}-{theme}.png"));
                let file = std::io::BufWriter::new(std::fs::File::create(file).unwrap());
                let mut encoder = png::Encoder::new(file, w, h);
                encoder.set_color(png::ColorType::Rgba);
                encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
            }
        }
    };
    let usual = [(1100.0, 720.0, 2.0)];
    let mut browser = browser();
    save(&mut browser, "new", &[(1100.0, 720.0, 2.0), (460.0, 420.0, 1.0)]);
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
        let mut history = browser.shared.history.borrow_mut();
        history.visit(&Url::parse(address).unwrap(), title, true);
    };
    add("https://en.wikipedia.org/wiki/Ghost", "Ghost - Wikipedia");
    add("https://news.example.com/world/2026", "World news from today");
    add("https://www.example.org/", "Example Domain");
    add("https://mail.example.net/inbox", "Inbox");
    browser.shared.bookmarks.borrow_mut().import(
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
    browser.shared.settings.borrow_mut().permissions = permissions.into();
    save(&mut browser, "settings", &[(1100.0, 980.0, 2.0), (460.0, 420.0, 1.0)]);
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
    browser.navigate(pasting_server());
    until(&mut browser, |browser| browser.tabs.active().title() == "0");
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
        downloads.start(download, files.clone(), false, Arc::new(|| {}));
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
        let mut history = browser.shared.history.borrow_mut();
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
    const TEXT: &str = "<title>Keeps</title><script>localStorage.name = 'Ann'</script>";
    let url = server(|_| answer("200 OK", TEXT));
    go(&mut browser, url.as_str(), "Keeps");
    browser.run(Command::Screen(Screen::Settings));
    let count = |browser: &Browser| browser.library.stored.as_ref().map(Vec::len);
    until(&mut browser, |b| count(b) == Some(1));
    assert_eq!(browser.library.stored.as_ref().unwrap()[0].site, "127.0.0.1");
    browser.resize(900.0, 900.0, 1.0, BAR);
    choose(&mut browser, &Command::ForgetSite(Some("127.0.0.1".into())));
    until(&mut browser, |b| count(b) == Some(0));
    // Private windows have their own.
    let mut private = Browser::new(browser.shared.clone(), true);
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

/// Everything in a directory, as one text.
fn contents(directory: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        all += &path.to_string_lossy();
        if path.is_dir() {
            all += &contents(&path);
        } else {
            all += &String::from_utf8_lossy(&std::fs::read(&path).unwrap());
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
    let shared = Shared::new(pages, Settings::default(), History::default(), Bookmarks::default());
    let url = server(|_| answer("200 OK", TEXT));
    let mut usual = browser_with(shared.clone());
    go(&mut usual, url.join("usual").unwrap().as_str(), "done");
    let mut private = Browser::new(shared.clone(), true);
    private.new_tab();
    private.resize(900.0, 600.0, 1.0, BAR);
    go(&mut private, url.join("private").unwrap().as_str(), "done");
    private.run(Command::ZoomIn);
    private.close();
    shared.pages.save();
    let kept =
        contents(&directory) + &shared.history.borrow().to_text() + &shared.settings.borrow().to_text();
    assert!(kept.contains("marker-usual") && kept.contains("/usual"));
    assert!(!kept.contains("marker-private") && !kept.contains("/private\""), "{kept}");
    assert_eq!(shared.settings.borrow().zooms.len(), 0);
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
    browser.navigate(pasting_server());
    let title = |title: &'static str| move |browser: &Browser| browser.tabs.active().title() == title;
    until(&mut browser, title("0"));
    let permissions = |browser: &Browser| browser.shared.settings.borrow().permissions.clone();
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
    browser.navigate(site.clone());
    until(&mut browser, |b| b.tabs.active().title() == "0");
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
    let sites: Vec<String> = browser.shared.settings.borrow().permissions.keys().cloned().collect();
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
    browser.set_reduces_motion(true);
    until(&mut browser, |b| b.tabs.active().title() == "Less");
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
    assert!(!browser.shared.history.borrow().to_text().contains("view-source"));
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
    browser.navigate(curious_server());
    until(&mut browser, |b| b.tabs.active().title() == "0");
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
    let said = browser.shared.settings.borrow().permissions.clone();
    let said: Vec<_> = said.into_values().flatten().collect();
    assert_eq!(said, [("geolocation".into(), true), ("notifications".into(), true)]);
}

#[test]
fn what_nobody_decided_is_not_asked_again_on_the_page() {
    let mut browser = browser();
    browser.navigate(curious_server());
    until(&mut browser, |b| b.tabs.active().title() == "0");
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().wants.len() == 2);
    browser.run(Command::Answer(false));
    choose(&mut browser, &Command::NeverAllow);
    until(&mut browser, |b| b.tabs.active().title() == "0 1 1 denied error");
    click_page(&mut browser);
    until(&mut browser, |b| b.tabs.active().title().matches('1').count() == 4);
    assert!(!is_asked(&browser));
    // Only what was decided is kept.
    let said = browser.shared.settings.borrow().permissions.clone();
    assert_eq!(said.into_values().flatten().collect::<Vec<_>>(), [("notifications".into(), false)]);
    browser.run(Command::Reload);
    until(&mut browser, |b| b.tabs.active().title() == "0");
}

#[test]
fn what_private_windows_allow_ends_with_them() {
    let browser = browser();
    let url = curious_server();
    for _ in 0..2 {
        let mut private = Browser::new(browser.shared.clone(), true);
        private.new_tab();
        private.resize(900.0, 600.0, 1.0, BAR);
        private.navigate(url.clone());
        until(&mut private, |b| b.tabs.active().title() == "0");
        click_page(&mut private);
        until(&mut private, |b| b.tabs.active().wants.len() == 2);
        std::thread::sleep(Duration::from_millis(600));
        choose(&mut private, &Command::Answer(true));
        until(&mut private, |b| b.seekers.len() == 2);
        assert!(browser.shared.settings.borrow().permissions.is_empty());
        private.close();
        browser.shared.forget_private();
    }
}
