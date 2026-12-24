use super::*;
use spook_engine::parse_address;
use std::sync::Arc;

const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };
const LIMIT: Duration = Duration::from_secs(20);

fn shared() -> Rc<Shared> {
    Shared::new(
        Pages::start(Arc::new(|| {}), None).unwrap(),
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
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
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
    browser.insert(&format!("{address}\n"));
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
    browser.insert("https://example.org/path");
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
    assert_eq!(browser.effects, [Effect::Copy("example".into())]);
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
                until(browser, |_| true);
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
    browser.run(Command::Screen(Screen::Bookmarks));
    browser.say("3 bookmarks were imported".into());
    save(&mut browser, "bookmarks", &usual);
    browser.select(ids[0]);
    browser.navigate(Url::parse("https://does-not-exist.invalid/").unwrap());
    until(&mut browser, |browser| browser.tabs.active().state.failure.is_some());
    save(&mut browser, "failure", &usual);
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
        b.insert("a");
    });
    time("resize", &|b, n| b.resize(900.0, 600.0 + (n % 2) as f32, 2.0, BAR));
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
    self::click(&mut browser, "item-1");
    assert!(matches!(&browser.effects[..], [Effect::Copy(link)] if link.ends_with("target.html")));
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
