//! What pages want from the user: dialogs, files, and names with passwords.

use spook_engine::{
    Choice, ChosenFile, Clip, Dialog, FileRequest, Key, Modifiers, NoPlace, NodeId, NoticeOrder, Noticed,
    Page, Permission, Permit, Place, Url, parse_address,
};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::rc::Rc;

/// Answers with a status line and headers, and a body, by path. Those below
/// `/secret` want a password first.
fn serve(routes: &'static [(&'static str, &'static str, &'static str)]) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let lines = reader.by_ref().lines().map_while(Result::ok);
            let lines: Vec<String> = lines.take_while(|line| !line.is_empty()).collect();
            let Some(path) = lines.first().and_then(|line| line.split(' ').nth(1)) else { continue };
            // This is "me:right".
            let is_known = lines.iter().any(|line| line.ends_with("Basic bWU6cmlnaHQ="));
            let (head, body) = match routes.iter().find(|(route, ..)| *route == path) {
                _ if path.starts_with("/secret") && !is_known => (
                    "401 No\r\nWWW-Authenticate: Basic realm=\"The door\"\r\nContent-Type: text/html",
                    "who?",
                ),
                Some((_, head, body)) => (*head, *body),
                None => ("404 No\r\nContent-Type: text/html", "missing"),
            };
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
}

const HTML: &str = "200 OK\r\nContent-Type: text/html";

type Asked = Rc<RefCell<Vec<Dialog>>>;

/// A page whose user answers all dialogs the same.
fn page(answer: Option<&'static str>) -> (Page, Asked) {
    let asked = Asked::default();
    let mut page = Page::new(300.0, 200.0);
    let list = asked.clone();
    page.set_asker(Some(Rc::new(move |dialog, _| {
        list.borrow_mut().push(dialog.clone());
        answer.map(str::to_owned)
    })));
    page.set_saves_files(true);
    (page, asked)
}

fn text(page: &mut Page) -> String {
    page.evaluate("document.body.textContent").unwrap()
}

#[test]
fn scripts_ask_the_user() {
    let (mut page, asked) = page(Some("Ann"));
    page.load_html("<body>", None);
    page.wait();
    assert_eq!(page.evaluate("alert('Hi'); confirm('Sure?') + prompt('Name?', 'Bob')").unwrap(), "trueAnn");
    let all = [Dialog::Alert("Hi".into()), Dialog::Confirm("Sure?".into())];
    assert_eq!(asked.borrow()[..2], all);
    assert_eq!(asked.borrow()[2], Dialog::Prompt("Name?".into(), "Bob".into()));
    // Nobody hears those of others in frames.
    page.load_html("<iframe srcdoc='<script>alert(1)</script>' sandbox=allow-scripts></iframe>", None);
    page.wait();
    assert_eq!(asked.borrow().len(), 3);
}

#[test]
fn waiting_for_the_user_is_not_the_fault_of_a_script() {
    let mut page = Page::new(300.0, 200.0);
    page.set_asker(Some(Rc::new(|_, _| {
        std::thread::sleep(std::time::Duration::from_millis(5300));
        None
    })));
    page.load_html("<body>", None);
    page.wait();
    let source = "alert(1); let sum = 0; for (let i = 0; i < 1e5; i++) sum += i; sum";
    assert_eq!(page.evaluate(source).unwrap(), "4999950000");
}

const OBJECTS: &str = "<body style='height:200px'>first<script>
    addEventListener('beforeunload', event => { if (window.dirty) event.preventDefault(); })</script>";

#[test]
fn pages_can_object_to_being_left_but_the_user_decides() {
    let url = serve(&[("/", HTML, OBJECTS), ("/b", HTML, "second")]);
    let (mut page, asked) = page(None);
    page.navigate(url.clone());
    page.wait();
    page.evaluate("dirty = true").unwrap();
    assert!(!page.may_object(), "the user did nothing here yet");
    page.click(50.0, 50.0);
    assert!(page.may_object() && page.objects());
    page.navigate(url.join("b").unwrap());
    page.wait();
    assert_eq!(*asked.borrow(), [Dialog::Leave]);
    assert_eq!(text(&mut page).lines().next(), Some("first"));
    page.evaluate("dirty = false").unwrap();
    page.navigate(url.join("b").unwrap());
    page.wait();
    assert_eq!(text(&mut page), "second");
    assert_eq!(asked.borrow().len(), 1);
}

#[test]
fn chosen_files_are_read_and_sent() {
    const SOURCE: &str = "<body style=margin:0><form><input type=file name=f multiple accept='.TXT, image/*'
        style='display:block;width:200px;height:40px'></form><script>
        const input = document.querySelector('input'), log = [];
        for (const kind of ['input', 'change']) input.addEventListener(kind, () => log.push(kind));</script>";
    let (mut page, _) = page(None);
    page.load_html(SOURCE, None);
    page.wait();
    assert_eq!(page.file_request(), None);
    // Without the user, nothing asks.
    page.evaluate("input.click()").unwrap();
    assert_eq!(page.file_request(), None);
    page.click(100.0, 20.0);
    let FileRequest { accept, is_multiple, .. } = page.file_request().unwrap();
    assert_eq!((accept, is_multiple), (vec![".txt".to_owned(), "image/*".to_owned()], true));
    let file = |name: &str, text: &str| ChosenFile {
        name: name.into(),
        kind: "text/plain".into(),
        bytes: text.into(),
        modified: 5.0,
    };
    page.give_files(vec![file("a.txt", "one"), file("b.txt", "three")]);
    page.evaluate(
        "const files = input.files, data = new FormData(document.querySelector('form'));
         (async () => document.title = [log, files.length, files[1].name, files.item(0).size,
            await files[1].text(), files[0].lastModified, input.value, data.getAll('f').length,
            input.files === files, [...files].length, files instanceof FileList].join('|'))()",
    )
    .unwrap();
    page.wait();
    assert_eq!(page.title(), "input,change|2|b.txt|3|three|5|C:\\fakepath\\a.txt|2|true|2|true");
    // It takes them once.
    page.give_files(vec![file("c.txt", "")]);
    assert_eq!(page.evaluate("input.files.length").unwrap(), "2");
    assert_eq!(page.evaluate("input.value = ''; input.files.length").unwrap(), "0");
}

fn wait_for_download(page: &mut Page) -> spook_engine::Download {
    let mut found = Vec::new();
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        found.extend(page.downloads());
        !found.is_empty()
    });
    assert_eq!(found.len(), 1);
    found.remove(0).unwrap()
}

#[test]
fn files_are_saved_while_the_page_stays() {
    const ATTACHED: &str =
        "200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=\"../a b.html\"";
    const LINKS: &str =
        "<body><a id=named href=own download=mine.txt>own</a><a id=blob download=x.txt>blob</a>
        <script>blob.href = URL.createObjectURL(new Blob(['from a script']))</script>";
    let url = serve(&[
        ("/", HTML, LINKS),
        ("/attached", ATTACHED, "<b>saved</b>"),
        ("/archive.zip", "200 OK\r\nContent-Type: application/zip", "PK"),
        ("/own", HTML, "own"),
        ("/nothing", "204 None", ""),
    ]);
    let (mut page, _) = page(None);
    page.navigate(url.clone());
    page.wait();
    let check = |page: &mut Page, name: &str, text: &str| {
        let mut download = wait_for_download(page);
        let mut got = String::new();
        download.body.read_to_string(&mut got).unwrap();
        assert_eq!(
            (download.name.as_str(), download.size, got.as_str()),
            (name, Some(text.len() as u64), text)
        );
        assert_eq!(page.url(), Some(&url));
        assert!(!page.is_loading());
    };
    page.navigate(url.join("attached").unwrap());
    check(&mut page, "a b.html", "<b>saved</b>");
    page.navigate(url.join("archive.zip").unwrap());
    check(&mut page, "archive.zip", "PK");
    page.evaluate("named.click()").unwrap();
    check(&mut page, "mine.txt", "own");
    page.evaluate("blob.click()").unwrap();
    check(&mut page, "x.txt", "from a script");
    page.navigate(url.join("nothing").unwrap());
    page.wait();
    assert_eq!(page.url(), Some(&url));
    page.download(url.join("missing").unwrap());
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.downloads().first().is_some_and(|download| download.is_err())
    });
}

#[test]
fn servers_can_ask_for_a_password() {
    let url = serve(&[("/secret", HTML, "welcome"), ("/secret/b", HTML, "inside"), ("/", HTML, "open")]);
    let (mut page, _) = page(None);
    page.navigate(url.join("secret").unwrap());
    page.wait();
    let ask = page.sign_in().unwrap().clone();
    assert_eq!((ask.realm.as_str(), ask.is_again), ("The door", false));
    assert_eq!(text(&mut page), "who?");
    page.sign_in_as(&ask, "me", "wrong");
    page.wait();
    let again = page.sign_in().unwrap().clone();
    assert!(again.is_again);
    // An answer to something else goes nowhere.
    page.sign_in_as(&ask, "me", "right");
    assert_eq!(page.sign_in(), Some(&again));
    page.sign_in_as(&again, "me", "right");
    page.wait();
    assert_eq!(text(&mut page), "welcome");
    assert!(page.sign_in().is_none() && !page.can_go_back());
    // Other pages of the server get it too, but not those in private.
    let mut private = page.private_sibling();
    private.navigate(url.join("secret/b").unwrap());
    private.wait();
    assert!(private.sign_in().is_some());
    page.navigate(url.join("secret/b").unwrap());
    page.wait();
    assert_eq!(text(&mut page), "inside");
}

#[test]
fn pictures_are_shown_on_their_own() {
    let mut page = Page::new(100.0, 100.0);
    page.mouse_pressed(1.0, 1.0, 0, Modifiers::default());
    let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/browser/assets/spook.svg");
    page.navigate(Url::from_file_path(std::fs::canonicalize(icon).unwrap()).unwrap());
    page.wait();
    assert!(page.failure().is_none() && !page.is_loading());
}

/// The labels of what can be chosen, with a mark for what is.
fn labels(page: &mut Page) -> Vec<String> {
    let request = page.choice_request().unwrap();
    let label = |choice: &Choice| match choice {
        Choice::Group(name) => format!("[{name}]"),
        Choice::Option { label, is_enabled, is_chosen, .. } => {
            format!("{}{label}{}", if *is_enabled { "" } else { "-" }, if *is_chosen { "*" } else { "" })
        }
    };
    request.choices.iter().map(label).collect()
}

fn option(page: &mut Page, wanted: &str) -> NodeId {
    let request = page.choice_request().unwrap();
    let find = |choice: &Choice| match choice {
        Choice::Option { node, label, .. } if label == wanted => Some(*node),
        _ => None,
    };
    request.choices.iter().find_map(find).unwrap()
}

#[test]
fn options_are_chosen_from_a_list() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<style>*{margin:0}</style><div style='height:40px'></div>\
         <select id=s style='display:block;width:100px;height:20px' onchange='count++'><option>One<option selected>Two\
         <optgroup label=More><option disabled>Three<option value=4> Fo\n ur </optgroup><option hidden>Five</select>\
         <select id=list multiple style='display:block'><option>a<option>b<option>c</select>\
         <script>count = 0</script>",
        None,
    );
    page.wait();
    let click = |page: &mut Page, x: f32, y: f32, modifiers| {
        page.mouse_pressed(x, y, 0, modifiers);
        page.mouse_released(x, y, 0, modifiers);
    };
    let none = Modifiers::default();
    click(&mut page, 10.0, 50.0, none);
    assert_eq!(labels(&mut page), ["One", "Two*", "[More]", "-Three", "Fo ur"]);
    assert!(page.choice_request().is_none());
    page.key_pressed(&Key { key: " ".into(), ..Key::default() });
    let four = option(&mut page, "Fo ur");
    page.pick(four);
    assert_eq!(page.evaluate("s.value + count").unwrap(), "41");
    // The same one again changes nothing, and nobody asked for another one.
    click(&mut page, 10.0, 50.0, none);
    let four = option(&mut page, "Fo ur");
    page.pick(four);
    page.evaluate("s.selectedIndex = 0").unwrap();
    page.pick(four);
    assert_eq!(page.evaluate("s.value + count").unwrap(), "One1");

    // All of a longer list is there already.
    let mut press = |name: &str, modifiers| {
        let place = format!(
            "{{ const r = list.options[{name}].getBoundingClientRect(); r.x + 3 + ' ' + (r.y + 3) }}"
        );
        let place = page.evaluate(&place).unwrap();
        let (x, y) = place.split_once(' ').unwrap();
        click(&mut page, x.parse().unwrap(), y.parse().unwrap(), modifiers);
        page.evaluate("[...list.selectedOptions].map(o => o.text).join('')").unwrap()
    };
    assert_eq!(press("1", none), "b");
    assert_eq!(press("2", Modifiers { meta: true, ..none }), "bc");
    assert_eq!(press("1", Modifiers { meta: true, ..none }), "c");
    assert_eq!(press("0", none), "a");
}

#[test]
fn scripts_copy_text_after_a_click() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<style>*{margin:0}</style><p id=p>Some words</p><textarea id=t>a secret</textarea>\
                <script>said = ''; copy = text => navigator.clipboard.writeText(text)\
                .then(() => said += 'yes ', error => said += error.name + ' ')</script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.evaluate("copy('too early')").unwrap();
    assert_eq!(page.evaluate("document.execCommand('copy')").unwrap(), "false");
    assert_eq!(page.copied(), None);
    page.mouse_pressed(200.0, 150.0, 0, Modifiers::default());
    page.mouse_released(200.0, 150.0, 0, Modifiers::default());
    page.evaluate("copy('now')").unwrap();
    assert_eq!(page.copied().map(|clip| clip.text).as_deref(), Some("now"));
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError yes ");
    let copy = |page: &mut Page, before: &str| {
        page.evaluate(&format!("{before}; document.execCommand('copy')")).unwrap();
        page.copied().map(|clip| clip.text)
    };
    assert_eq!(copy(&mut page, "getSelection().selectAllChildren(p)").as_deref(), Some("Some words"));
    assert_eq!(copy(&mut page, "t.focus(); t.setSelectionRange(2, 8)").as_deref(), Some("secret"));
}

#[test]
fn scripts_read_the_clipboard_if_the_host_lets_them() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<script>said = ''; read = () => navigator.clipboard.readText()\
                .then(text => said += text + ' ', error => said += error.name + ' ')</script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.evaluate("read()").unwrap();
    assert!(page.clipboard_requests().is_empty());
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("read(); read()").unwrap();
    let mut requests = page.clipboard_requests();
    assert_eq!(requests.len(), 2);
    requests.pop().unwrap()(None);
    // The answer can come from any thread.
    let tell = requests.pop().unwrap();
    std::thread::spawn(move || tell(Some("words".into()))).join().unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError NotAllowedError words ");
    page.evaluate(
        "said = ''; for (const name of ['clipboard-read', 'camera', 'odd']) navigator.permissions\
        .query({name}).then(status => said += status.state + ' ', error => said += error.name)",
    )
    .unwrap();
    assert_eq!(page.evaluate("said").unwrap(), "prompt denied TypeError");
}

/// A page that notes what it hears, at an address that others cannot change.
fn asking_page(permit: Permit) -> (Page, Rc<Cell<Permit>>) {
    let mut page = Page::new(300.0, 200.0);
    let said = Rc::new(Cell::new(permit));
    let known = said.clone();
    page.set_permits(Some(Rc::new(move |_, url| {
        assert_eq!(url.as_str(), "http://localhost/");
        known.get()
    })));
    let html = "<script>said = ''; say = text => said += text + ' ';
        place = p => say(p.coords.latitude + ',' + p.coords.altitude); wrong = e => say('error' + e.code)</script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    (page, said)
}

/// Goes on until the page said this. A page with a question is never at rest.
#[track_caller]
fn says(page: &mut Page, expected: &str) {
    let mut said = String::new();
    for _ in 0..2000 {
        page.poll();
        said = page.evaluate("said.trim()").unwrap();
        if said == expected {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(said, expected);
}

/// Goes on until the page wants something of the host.
fn next<T>(page: &mut Page, get: fn(&mut Page) -> Vec<T>) -> T {
    for _ in 0..2000 {
        page.poll();
        if let Some(wish) = get(page).pop() {
            return wish;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the page wants nothing")
}

fn place(latitude: f64, time: f64) -> Place {
    Place { latitude, time, accuracy: 10.0, ..Place::default() }
}

#[test]
fn scripts_find_the_user_with_permission() {
    let (mut page, permit) = asking_page(Permit::Ask);
    page.evaluate("navigator.geolocation.getCurrentPosition(place, wrong)").unwrap();
    page.poll();
    // Nobody looks before the user agreed.
    assert!(page.seekers().is_empty());
    let (permission, tell) = next(&mut page, Page::permission_requests);
    assert_eq!(permission, Permission::Location);
    permit.set(Permit::Granted);
    tell(Permit::Granted);
    let seeker = next(&mut page, Page::seekers);
    assert!(seeker.is_wanted() && !seeker.is_exact);
    seeker.tell(Ok(place(52.5, 1000.0)));
    says(&mut page, "52.5,null");

    // Whoever wants to know hears that it changed.
    let watch = "said = ''; navigator.permissions.query({name: 'geolocation'}).then(s => {
        say(s.state); s.onchange = () => say(s.state) })";
    page.evaluate(watch).unwrap();
    says(&mut page, "granted");
    page.permits_changed();
    permit.set(Permit::Ask);
    page.permits_changed();
    says(&mut page, "granted prompt");
    permit.set(Permit::Granted);

    // The next one is not asked about, and can fail.
    page.evaluate("said = ''; navigator.geolocation.getCurrentPosition(place, wrong)").unwrap();
    assert!(page.permission_requests().is_empty());
    next(&mut page, Page::seekers).tell(Err(NoPlace::Unavailable));
    says(&mut page, "error2");
    page.evaluate("said = ''; navigator.geolocation.getCurrentPosition(place, wrong, {timeout: 1})").unwrap();
    says(&mut page, "error3");
    // The host can stop looking.
    assert!(page.seekers().iter().all(|seeker| !seeker.is_wanted()));

    permit.set(Permit::Denied);
    page.evaluate("said = ''; navigator.geolocation.getCurrentPosition(place, wrong)").unwrap();
    says(&mut page, "error1");
    assert!(page.seekers().is_empty() && page.permission_requests().is_empty());
}

#[test]
fn scripts_follow_the_user_until_they_stop() {
    let (mut page, _) = asking_page(Permit::Granted);
    page.evaluate("id = navigator.geolocation.watchPosition(place, wrong)").unwrap();
    next(&mut page, Page::seekers).tell(Ok(place(1.0, 1000.0)));
    says(&mut page, "1,null");
    let later = next(&mut page, Page::seekers);
    assert_eq!(later.after, 1000.0);
    later.tell(Ok(place(2.0, 2000.0)));
    says(&mut page, "1,null 2,null");
    let later = next(&mut page, Page::seekers);
    page.evaluate("navigator.geolocation.clearWatch(id)").unwrap();
    assert!(!later.is_wanted());
    later.tell(Ok(place(3.0, 3000.0)));
    says(&mut page, "1,null 2,null");
}

#[test]
fn scripts_show_notifications_with_permission() {
    let (mut page, permit) = asking_page(Permit::Ask);
    page.evaluate("ask = () => Notification.requestPermission().then(say)").unwrap();
    // A page that nobody touched does not get to ask.
    page.evaluate("ask()").unwrap();
    says(&mut page, "default");
    assert!(page.permission_requests().is_empty());
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("ask()").unwrap();
    let (permission, tell) = next(&mut page, Page::permission_requests);
    assert_eq!(permission, Permission::Notifications);
    permit.set(Permit::Granted);
    tell(Permit::Granted);
    says(&mut page, "default granted");

    let show = "said = Notification.permission + ' '; n = new Notification('Hi', {body: 'you', tag: 'a', data: [1]});
        for (const kind of ['show', 'click', 'close', 'error']) n['on' + kind] = e => say(e.type)";
    page.evaluate(show).unwrap();
    let NoticeOrder::Show(notice) = next(&mut page, Page::notices) else { panic!("nothing is shown") };
    assert_eq!((&*notice.title, &*notice.body), ("Hi", "you"));
    page.noticed(notice.id, Noticed::Shown);
    page.noticed(notice.id, Noticed::Clicked);
    says(&mut page, "granted show click");
    page.evaluate("n.close()").unwrap();
    assert_eq!(page.notices(), [NoticeOrder::Close(notice.id)]);
    says(&mut page, "granted show click close");
    page.noticed(notice.id, Noticed::Clicked);
    says(&mut page, "granted show click close");

    // One that is closed at once is never shown.
    page.evaluate(&format!("{show}; n.close()")).unwrap();
    says(&mut page, "granted close");
    assert!(page.notices().is_empty());

    permit.set(Permit::Denied);
    page.evaluate(show).unwrap();
    says(&mut page, "denied error");
    assert!(page.notices().is_empty());
}

#[test]
fn frames_of_others_only_ask_if_the_page_lets_them() {
    let (mut page, _) = asking_page(Permit::Granted);
    let frame = |allow: &str| {
        format!(
            "said = ''; onmessage = e => say(e.data); document.body.innerHTML = `<iframe sandbox=allow-scripts {allow}
            srcdoc=\"<script>navigator.geolocation.getCurrentPosition(() => parent.postMessage('found', '*'),
            e => parent.postMessage(e.code + Notification.permission, '*'))</` + `script>\"></iframe>`"
        )
    };
    page.evaluate(&frame("")).unwrap();
    says(&mut page, "1denied");
    assert!(page.seekers().is_empty());
}

#[test]
fn scripts_write_and_read_clipboard_items() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<script>said = '';
        const parts = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3]);
        const bad = '<p>hi</p><scr' + 'ipt>bad()</scr' + 'ipt>';
        write = () => navigator.clipboard.write([new ClipboardItem({
            'text/plain': 'plain',
            'text/html': new Blob([bad], {type: 'text/html'}),
            'image/png': new Blob([parts], {type: 'image/png'}),
            'web text/csv': 'a,b',
        })]).then(() => said += 'written ', e => said += e.name + ' ');
        read = () => navigator.clipboard.read().then(async items => {
            const item = items[0];
            said += item.types.join(',') + '|';
            for (const type of item.types) {
                const blob = await item.getType(type);
                if (type === 'text/html') said += await blob.text() + ';';
                else if (type === 'text/plain' || type === 'web text/csv')
                    said += blob.type + '=' + await blob.text() + ';';
                else said += type + ':' + (await blob.arrayBuffer()).byteLength + ';';
            }
        }, e => said += e.name + ' ');
    </script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.evaluate("write()").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError ");
    assert_eq!(page.copied(), None);
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.mouse_released(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("write()").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError written ");
    let clip = page.copied().expect("a write");
    assert!(clip.has_text && clip.text == "plain");
    assert_eq!(clip.html.as_deref(), Some("<p>hi</p>"));
    assert_eq!(clip.image.as_deref(), Some(&[137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3][..]));
    assert_eq!(clip.custom.len(), 1);
    assert_eq!(clip.custom[0].0, "web text/csv");
    assert_eq!(&*clip.custom[0].1, b"a,b");

    // Reading asks the host, and what the host gives is cleaned before a page sees it.
    page.evaluate("read()").unwrap();
    let mut requests = page.clipboard_requests();
    assert_eq!(requests.len(), 1);
    requests.pop().unwrap()(None);
    page.wait();
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.mouse_released(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("read()").unwrap();
    let mut requests = page.clipboard_requests();
    assert_eq!(requests.len(), 1);
    requests.pop().unwrap()(Some(Clip {
        text: "plain".into(),
        has_text: true,
        html: Some("<p onclick='x()'>hi</p><scr".to_owned() + "ipt>x()</scr" + "ipt>"),
        image: Some(vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3].into()),
        custom: vec![("web text/csv".to_owned(), b"a,b".as_slice().into())],
    }));
    page.wait();
    assert_eq!(
        page.evaluate("said").unwrap(),
        "NotAllowedError written NotAllowedError text/plain,text/html,image/png,web text/csv|\
         text/plain=plain;<p>hi</p>;image/png:11;web text/csv=a,b;"
    );
}

#[test]
fn a_newer_clipboard_write_cancels_one_that_waits() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<script>said = '';
        let finish;
        slow = () => navigator.clipboard.write([new ClipboardItem({
            'text/plain': new Promise(resolve => finish = resolve),
        })]).then(() => said += 'slow ', e => said += e.name + ' ');
        fast = () => navigator.clipboard.writeText('now').then(() => said += 'fast ');
    </script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.mouse_released(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("slow()").unwrap();
    page.wait();
    assert_eq!(page.copied(), None);
    page.evaluate("fast()").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError fast ");
    assert_eq!(page.copied().map(|clip| clip.text).as_deref(), Some("now"));
    // The old data comes too late to change anything.
    page.evaluate("finish('old')").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError fast ");
    assert_eq!(page.copied(), None);
}

#[test]
fn clipboard_writes_are_checked_and_hidden_pages_have_none() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<script>said = '';
        const plain = new Blob(['x'], {type: 'text/plain'});
        checks = async () => {
            const names = [];
            const attempt = async (f) => { try { await f(); names.push('ok') } catch (e) { names.push(e.name) } };
            await attempt(() => navigator.clipboard.write([
                new ClipboardItem({'text/plain': plain}),
                new ClipboardItem({'text/plain': plain}),
            ]));
            await attempt(() => navigator.clipboard.write([new ClipboardItem({'image/png': 'text'})]));
            await attempt(() => navigator.clipboard.write([
                new ClipboardItem({'image/png': new Blob(['x'], {type: 'image/png'})}),
            ]));
            await attempt(() => navigator.clipboard.write([new ClipboardItem({'application/abc': plain})]));
            await attempt(() => navigator.clipboard.write([
                new ClipboardItem({'text/plain': new Blob(['x'], {type: 'text/html'})}),
            ]));
            await attempt(() => navigator.clipboard.write([new ClipboardItem({'web text/plain': plain})]));
            said = names.join(',');
        };
        hiddenWrite = () => navigator.clipboard.writeText('x').then(() => 'ok', e => e.name);
        refusedRead = () => navigator.clipboard.readText().then(() => 'ok', e => e.name);
    </script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.mouse_released(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("checks()").unwrap();
    page.wait();
    assert_eq!(
        page.evaluate("said").unwrap(),
        "NotAllowedError,TypeError,DataError,NotAllowedError,NotAllowedError,ok"
    );
    let clip = page.copied().expect("the custom format write");
    assert_eq!(clip.custom[0].0, "web text/plain");

    // A hidden page cannot use the clipboard, even after a click.
    page.set_hidden(true);
    page.evaluate("hiddenWrite().then(value => said = value)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError");
    page.set_hidden(false);

    // When the user said no, nothing is asked again.
    page.set_clipboard_permission(false, spook_engine::Permit::Denied);
    page.mouse_pressed(9.0, 9.0, 0, Modifiers::default());
    page.mouse_released(9.0, 9.0, 0, Modifiers::default());
    page.evaluate("refusedRead().then(value => said = value)").unwrap();
    page.wait();
    assert_eq!(page.evaluate("said").unwrap(), "NotAllowedError");
    assert!(page.clipboard_requests().is_empty());
}
