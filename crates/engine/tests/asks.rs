//! What pages want from the user: dialogs, files, and names with passwords.

use spook_engine::media::{Device, DeviceKind, Feeder, Live, Mode, Picture, Shared, Unshared};
use spook_engine::{
    Choice, ChosenFile, ClipItem, Contents, Dialog, FileRequest, Key, Landing, Modifiers, NoPlace, NodeId,
    NoticeOrder, Noticed, Page, Permission, Permit, Place, Url, parse_address,
};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::Arc;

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
fn resetting_a_form_clears_file_selection_without_changing_prior_snapshots() {
    let (mut page, _) = page(None);
    page.load_html(
        "<body style=margin:0><form id=f><input id=upload name=doc type=file required
            style='display:block;width:200px;height:40px'></form>",
        None,
    );
    page.wait();
    page.click(100.0, 20.0);
    assert!(page.file_request().is_some());
    assert_eq!(page.evaluate("upload.matches(':user-invalid,:user-valid')").unwrap(), "false");
    page.give_files(vec![ChosenFile {
        name: "notes.txt".into(),
        kind: "text/plain".into(),
        bytes: b"invoice".to_vec().into(),
        modified: 1.0,
    }]);
    let check = "const previous = new FormData(f);
        const valid = upload.matches(':valid:user-valid') && f.matches(':valid');
        f.addEventListener('reset', e => e.preventDefault(), {once:true});
        f.reset();
        const initial = upload.files.length;
        f.reset();
        const current = new FormData(f).get('doc');
        [valid, upload.matches(':invalid:not(:user-invalid)'), f.matches(':invalid'), initial,
         upload.value, upload.files.length, upload.validity.valueMissing,
         previous.get('doc').name, previous.get('doc').size, current.name, current.size].join()";
    assert_eq!(page.evaluate(check).unwrap(), "true,true,true,1,,0,true,notes.txt,7,,0");
}

#[test]
fn shared_upload_keeps_the_picked_file_after_reset_and_type_changes() {
    let (mut page, _) = page(None);
    page.load_html(
        "<body style=margin:0><form id=f><input type=file id=source name=doc
         style='display:block;width:200px;height:40px'></form><input type=file id=other required>",
        None,
    );
    page.wait();
    page.click(100.0, 20.0);
    assert!(page.file_request().is_some());
    page.give_files(vec![ChosenFile {
        name: "receipt.txt".into(),
        kind: "text/plain".into(),
        bytes: b"order".to_vec().into(),
        modified: 8.0,
    }]);
    let check = "const picked = source.files, file = picked[0];
        other.files = picked;
        const copy = other.cloneNode(), data = new FormData(f);
        f.reset();
        const same = other.files === picked && other.files[0] === file && other.validity.valid;
        other.type = 'text';
        other.type = 'file';
        [source.files.length, same, data.get('doc') === file, data.get('doc').size,
         copy.files.length, copy.value, copy.validity.valueMissing,
         other.files.length, other.value, other.validity.valueMissing].join()";
    assert_eq!(page.evaluate(check).unwrap(), "0,true,true,5,0,,true,0,,true");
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
        bytes: text.as_bytes().into(),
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
    page.evaluate(
        "log.length = 0; input.oncancel = event => log.push(event.type, event.bubbles, event.cancelable)",
    )
    .unwrap();
    page.click(100.0, 20.0);
    assert!(page.file_request().is_some());
    page.give_files(Vec::new());
    assert_eq!(page.evaluate("[log, input.files.length].join()").unwrap(), "cancel,true,false,2");
    // It takes them once.
    page.give_files(vec![file("c.txt", "")]);
    assert_eq!(page.evaluate("input.files.length").unwrap(), "2");
    assert_eq!(page.evaluate("input.value = ''; input.files.length").unwrap(), "0");
}

#[test]
fn files_stay_on_the_disk_until_a_page_reads_them() {
    let path = std::env::temp_dir().join(format!("spook-chosen-{}", std::process::id()));
    std::fs::write(&path, "0123456789").unwrap();
    let (mut page, _) = page(None);
    page.load_html(
        "<body style=margin:0><input type=file style='display:block;width:200px;height:40px'><script>
        const input = document.querySelector('input');
        const load = (blob, log = []) => new Promise(done => {
            const reader = new FileReader();
            for (const kind of ['loadstart', 'progress', 'load', 'error']) {
                reader.addEventListener(kind, event => log.push(kind + event.loaded));
            }
            reader.onloadend = () => done([...log, reader.result, reader.error?.name].join());
            reader.readAsText(blob);
        });
        const whole = async stream => {
            let text = '';
            for await (const part of stream) text += new TextDecoder().decode(part);
            return text;
        };
        const failure = promise => promise.then(() => 'none', error => error.name);
        const tell = make => { document.title = ''; make().then(all => document.title = all.join('|'), String) };
        </script>",
        None,
    );
    page.wait();
    page.click(100.0, 20.0);
    assert!(page.file_request().is_some());
    let bytes = Contents::file(path.clone(), &std::fs::metadata(&path).unwrap());
    page.give_files(vec![ChosenFile {
        name: "a.txt".into(),
        kind: "text/plain".into(),
        bytes,
        modified: 5.0,
    }]);
    page.evaluate(
        "file = input.files[0];
         part = file.slice(2, 5);
         joined = new Blob(['<', part, file.slice(-1), '>']);
         tell(async () => [file.size, await file.text(), part.size, await part.text(), joined.size,
            await joined.text(), (await joined.arrayBuffer()).byteLength, await load(part),
            await whole(file.stream()), await new Response(joined).text(), await whole(new Response(part).body),
            await (await fetch(URL.createObjectURL(joined))).text(), await structuredClone(file).text()])",
    )
    .unwrap();
    page.wait();
    assert_eq!(
        page.title(),
        "10|0123456789|3|234|6|<2349>|6|loadstart0,progress3,load3,234,|0123456789|<2349>|234|<2349>|0123456789"
    );
    // Whatever is there now is not what the user chose.
    std::fs::write(&path, "something else").unwrap();
    let check =
        "tell(async () => [file.size, await failure(file.text()), await failure(joined.arrayBuffer()),
        await load(part), await failure(whole(part.stream())), await failure(new Response(file).text()),
        await failure(fetch(URL.createObjectURL(file)))])";
    let expected = "10|NotReadableError|NotReadableError|loadstart0,error0,,NotReadableError|NotReadableError|\
        NotReadableError|TypeError";
    page.evaluate(check).unwrap();
    page.wait();
    assert_eq!(page.title(), expected);
    std::fs::remove_file(&path).unwrap();
    page.evaluate(check).unwrap();
    page.wait();
    assert_eq!(page.title(), expected);
}

#[test]
fn databases_and_bitmaps_take_files_from_the_disk() {
    // Two pixels.
    const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x01\x08\x02\0\0\0\x7b\x40\xe8\xdd\
        \0\0\0\rIDATx\x9cc\xf8\xcf\0\x04\xff\x01\x07\0\x01\xff\xe2\x23\x9eY\0\0\0\0IEND\xaeB`\x82";
    let path = std::env::temp_dir().join(format!("spook-kept-{}", std::process::id()));
    std::fs::write(&path, PICTURE).unwrap();
    let (mut page, _) = page(None);
    page.navigate(serve(&[(
        "/",
        HTML,
        "<body style=margin:0><input type=file style='display:block;width:200px;height:40px'><script>
        const input = document.querySelector('input'), log = [];
        const failure = promise => promise.then(() => 'none', error => error.name);
        const database = new Promise(done => {
            const request = indexedDB.open('files');
            request.onupgradeneeded = () => request.result.createObjectStore('all');
            request.onsuccess = () => done(request.result);
        });
        const keep = async file => {
            const own = (await database).transaction('all', 'readwrite'), all = own.objectStore('all');
            const end = new Promise(done => own.oncomplete = own.onabort = event => done(event.type));
            const tell = (name, request) => {
                request.onsuccess = () => log.push(name);
                request.onerror = event => { event.preventDefault(); log.push(name + request.error.name) };
            };
            tell('before', all.put('text', 1));
            tell('file', all.put({ file, part: file.slice(1, 4) }, 2));
            tell('after', all.put('text', 3));
            const read = all.get(2);
            return [await end, log.splice(0).join(), await read.result?.part.text(), read.result?.file.size].join();
        };
        const tell = make => { document.title = ''; make().then(all => document.title = all.join('|'), String) };
        </script>",
    )]));
    page.wait();
    page.click(100.0, 20.0);
    assert!(page.file_request().is_some());
    page.give_files(vec![ChosenFile::at(&path).unwrap()]);
    page.evaluate(
        "file = input.files[0];
         tell(async () => { const { width, height } = await createImageBitmap(file); return [width, height, await keep(file)] })",
    )
    .unwrap();
    page.wait();
    let size = PICTURE.len();
    assert_eq!(page.title(), format!("2|1|complete,before,file,after,PNG,{size}"));
    // The transaction goes on if a page wants that. What was there stays.
    std::fs::write(&path, "something else").unwrap();
    page.evaluate("tell(async () => [await failure(createImageBitmap(file)), await keep(file)])").unwrap();
    page.wait();
    let expected = format!("InvalidStateError|complete,before,fileNotReadableError,after,PNG,{size}");
    assert_eq!(page.title(), expected);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn pages_look_into_directories_that_are_dropped_on_them() {
    const SOURCE: &str = "<style>body { margin: 0 } input, div { display: block; width: 200px; height: 40px }</style>
        <div id=zone></div><input type=file id=control multiple><script>
        const log = [], first = event => event.dataTransfer.items[0].webkitGetAsEntry();
        const entry = (from, name, ...rest) => new Promise((done, fail) => from[name](...rest, done, fail));
        const list = async (reader, found = []) => {
            for (;;) {
                const some = await entry(reader, 'readEntries');
                if (!some.length) return found;
                found.push(...some);
            }
        };
        const walk = async from => {
            if (from.isDirectory) return [from.fullPath + '/', ...await Promise.all((await list(from.createReader())).map(walk))].join(' ');
            const file = await entry(from, 'file');
            return [from.fullPath, file.name, file.type, await file.text()].join(':');
        };
        const failure = promise => promise.then(found => found.fullPath, error => error.name);
        zone.ondragover = event => { event.preventDefault(); log.push(String(first(event))) };
        zone.ondrop = async event => {
            event.preventDefault();
            const from = first(event), whole = event.dataTransfer.files[0];
            const reader = from.createReader();
            log.push(from.name, await walk(from), (await entry(from, 'getParent')).fullPath);
            for (const path of ['sub/../a.txt', '/up/sub/b.json', 'sub', 'none', 'link', 'sub/../../..', 'a\\\\b']) {
                log.push(await failure(entry(from, 'getFile', path, {})));
            }
            log.push(await failure(entry(from, 'getDirectory', 'sub', {})));
            log.push(await failure(entry(from, 'getFile', 'new', { create: true })));
            log.push(...await Promise.all([entry(reader, 'readEntries').then(some => some.length),
                failure(entry(reader, 'readEntries'))]), await failure(whole.text()));
            document.title = 'done';
        };
        control.onchange = () => log.push('change');
        </script>";
    let base = std::env::temp_dir().join(format!("spook-dropped-{}", std::process::id()));
    let up = base.join("up");
    std::fs::create_dir_all(up.join("sub")).unwrap();
    std::fs::write(up.join("a.txt"), "one").unwrap();
    std::fs::write(up.join("sub/b.json"), "two").unwrap();
    std::fs::write(base.join("private.txt"), "private").unwrap();
    // Nobody drops what is only linked.
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("private.txt"), up.join("link")).unwrap();
    let (mut page, _) = page(None);
    page.load_html(SOURCE, None);
    page.wait();
    let none = Modifiers::default();
    let files = || vec![ChosenFile::at(&up).unwrap()];
    assert_eq!(page.drop_files(10.0, 20.0, none, files()), Landing::Taken);
    page.wait();
    assert_eq!(
        page.evaluate("log.splice(0).join('|')").unwrap(),
        "null|up|/up/ /up/a.txt:a.txt:text/plain:one /up/sub/ /up/sub/b.json:b.json:application/json:two|/|\
         /up/a.txt|/up/sub/b.json|TypeMismatchError|NotFoundError|NotFoundError|TypeMismatchError|\
         TypeMismatchError|/up/sub|SecurityError|2|InvalidStateError|NotReadableError"
    );
    assert_eq!(page.title(), "done");
    assert_eq!(page.drop_files(10.0, 60.0, none, files()), Landing::Refused);
    assert_eq!(page.evaluate("[log.splice(0), control.files.length].join()").unwrap(), ",0");
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn pages_get_the_files_that_are_dropped_on_them() {
    const SOURCE: &str = "<style>body { margin: 0 } input, div { display: block; width: 200px; height: 40px }
            iframe { display: block; border: 0; width: 200px; height: 40px }</style>
        <div id=zone></div><input type=file id=one><input type=file id=many multiple>
        <input type=file id=locked disabled><div id=plain></div><div id=no><input type=file id=kept></div><iframe id=inner srcdoc='
            <body style=margin:0><input type=file style=width:200px;height:40px>'></iframe><script>
        const log = [];
        const note = event => log.push([event.type, event.dataTransfer.types.join(),
            event.dataTransfer.items.length, event.dataTransfer.items[0]?.type,
            event.dataTransfer.items[0]?.getAsFile()?.name, event.dataTransfer.files.length].join(' '));
        for (const kind of ['dragenter', 'dragover', 'dragleave', 'drop']) zone.addEventListener(kind, event => {
            note(event);
            event.preventDefault();
            if (event.type == 'drop') event.dataTransfer.files[0].text().then(text => log.push(text));
        });
        no.ondragover = event => {
            event.preventDefault();
            event.dataTransfer.dropEffect = 'none';
            (no.seen ??= []).push([event.dataTransfer, event.dataTransfer.items[0]]);
        };
        no.ondrop = () => log.push('dropped');
        for (const input of [one, many, kept]) input.onchange = () => log.push(input.id + input.files.length);
        </script>";
    let (mut page, _) = page(None);
    // All of them have to be in the window.
    page.resize(300.0, 400.0);
    page.load_html(SOURCE, None);
    page.wait();
    let file = |name: &str| ChosenFile {
        name: name.into(),
        kind: "text/plain".into(),
        bytes: b"inside".to_vec().into(),
        modified: 5.0,
    };
    let none = Modifiers::default();
    let kinds = ["text/plain".to_owned(), String::new()];
    let log = |page: &mut Page| {
        page.wait();
        page.evaluate("log.splice(0).join('|')").unwrap()
    };
    assert_eq!(page.files_over(10.0, 20.0, none, &kinds), Landing::Taken);
    assert_eq!(log(&mut page), "dragenter Files 2 text/plain  0|dragover Files 2 text/plain  0");
    page.files_left();
    assert_eq!(log(&mut page), "dragleave  0   0");
    assert_eq!(page.drop_files(10.0, 20.0, none, vec![file("a.txt"), file("b.txt")]), Landing::Taken);
    assert_eq!(
        log(&mut page),
        "dragenter Files 2 text/plain  0|dragover Files 2 text/plain  0|drop Files 2 text/plain a.txt 2|inside"
    );
    // Controls take them by themselves, as many as they can have.
    for (y, landing, expected) in [
        (60.0, Landing::Taken, "one1"),
        (100.0, Landing::Taken, "many2"),
        (140.0, Landing::Unwanted, ""),
        (180.0, Landing::Unwanted, ""),
        (220.0, Landing::Refused, ""),
        (260.0, Landing::Taken, ""),
    ] {
        assert_eq!(page.files_over(10.0, y, none, &kinds), landing, "{y}");
        assert_eq!(page.drop_files(10.0, y, none, vec![file("a.txt"), file("b.txt")]), landing, "{y}");
        assert_eq!(log(&mut page), expected, "{y}");
    }
    // Neither the page nor a control there has any of those that it refused.
    assert_eq!(
        page.evaluate(
            "[no.seen.length, kept.files.length,
                no.seen.some(([all, item]) => all.files.length || all.items.length || item.getAsFile())].join()"
        )
        .unwrap(),
        "2,0,false"
    );
    assert!(!page.has_files_over());
    let inner = "inner.contentDocument.querySelector('input').files.length";
    assert_eq!(page.evaluate(inner).unwrap(), "1");
    // The frame shows something else by the time that the files are read.
    assert_eq!(page.files_over(10.0, 260.0, none, &kinds), Landing::Taken);
    page.evaluate("inner.srcdoc = inner.srcdoc + '<p>'; 0").unwrap();
    page.wait();
    assert!(page.has_files_over());
    assert_eq!(page.drop_files(10.0, 260.0, none, vec![file("a.txt")]), Landing::Refused);
    assert_eq!(page.evaluate(inner).unwrap(), "0");
    assert!(!page.has_files_over());
}

#[test]
fn pages_get_the_picture_that_the_user_pastes() {
    const SOURCE: &str = "<input id=field value=kept><script>
        const log = [];
        field.onpaste = event => {
            const { types, files } = event.clipboardData;
            log.push(types.join('+'), files.length, files[0]?.name, files[0]?.type, files[0]?.size);
        };
        field.focus();
        field.select();
        </script>";
    let (mut page, _) = page(None);
    page.load_html(SOURCE, None);
    page.wait();
    let mut paste = |text: &str| {
        let text = Some(text).filter(|text| !text.is_empty()).map(str::to_owned);
        page.paste_item(&ClipItem { text, html: None, png: Some(vec![1, 2, 3]) });
        page.evaluate("[...log.splice(0), field.value].join()").unwrap()
    };
    assert_eq!(paste(""), "Files,1,image.png,image/png,3,kept");
    assert_eq!(paste("new"), "text/plain+Files,1,image.png,image/png,3,new");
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
    page.evaluate(
        "const detached = document.createElement('a');
         detached.href = blob.href;
         detached.download = 'detached.txt';
         detached.addEventListener('click', e => e.preventDefault(), {once:true});
         detached.click();
         detached.download = 'saved.txt';
         detached.click()",
    )
    .unwrap();
    check(&mut page, "saved.txt", "from a script");
    page.navigate(url.join("nothing").unwrap());
    page.wait();
    assert_eq!(page.url(), Some(&url));
    page.download(url.join("missing").unwrap());
    page.run_until(std::time::Duration::from_secs(10), &mut |page| {
        page.downloads().first().is_some_and(|download| download.is_err())
    });
}

#[test]
fn pages_load_however_what_they_ask_of_their_frames_ends() {
    const ATTACHED: &str =
        "200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=a.html";
    const REFUSED: &str = "200 OK\r\nContent-Type: text/html\r\nX-Frame-Options: DENY";
    const HELPER: &str = "<form id=s target=f action=/text></form><script>
        var send = () => s.submit(), write = () => parent.e.srcdoc = 'markup'</script>";
    let url = serve(&[
        ("/text", HTML, "text"),
        ("/text?", HTML, "text"),
        ("/helper", HTML, HELPER),
        ("/nothing?", "204 None", ""),
        ("/file?", ATTACHED, "file"),
        ("/refused?", REFUSED, "refused"),
        ("/nothing", "204 None", ""),
        ("/file", ATTACHED, "file"),
        ("/stops", HTML, "<script>location = '/text'; onload = () => stop()</script>"),
        ("/stopped", HTML, "<script>location = '/text'; onload = () => setTimeout(stop)</script>"),
        ("/stays", HTML, "<script>location = '/nothing'</script>"),
        ("/saves", HTML, "<script>location = '/file'</script>"),
        ("/submits", HTML, "<form action=/nothing></form><script>document.forms[0].submit()</script>"),
    ]);
    // Every way for something to begin, each way for something else to come in
    // between, and what rules can say about it. Any other mix takes the same ways.
    let cases = [
        ("", "s.submit()"),
        ("", "s.action = '/nothing'; s.submit()"),
        ("", "s.action = '/file'; s.submit()"),
        ("", "s.action = '/refused'; s.submit()"),
        ("", "s.action = 'http://127.0.0.1:1/'; s.submit()"),
        ("", "s.action = 'javascript:void 0'; s.submit()"),
        ("", "f.location = `javascript:'text'`"),
        ("", "f.location = 'javascript:throw 1'"),
        ("", "f.location = 'javascript:stop()'"),
        ("", "f.location = 'javascript:parent.e.remove()'"),
        ("", "f.location = `javascript:location = '/nothing'`"),
        ("", "f.location = `javascript:location = '/file'`"),
        ("", "f.location = `javascript:location = '/file'`; e.remove()"),
        ("", "s.submit(); e.remove()"),
        ("", "s.submit(); f.stop()"),
        ("", "s.submit(); f.location = '/nothing'"),
        ("", "s.submit(); e.srcdoc = 'other'"),
        ("", "s.submit(); e.sandbox = ''; e.src = `javascript:'x'`"),
        ("", "s.submit(); f.document.open(); f.document.close()"),
        ("", "s.submit(); s.action = '/nothing'; s.submit()"),
        ("", "h.contentWindow.send(); h.remove()"),
        ("", "h.contentWindow.write(); h.remove()"),
        ("frame-src 'none'", "s.submit()"),
        ("form-action 'none'", "s.submit()"),
        ("script-src 'nonce-a'", "f.location = `javascript:'text'`"),
    ];
    let (mut page, _) = page(None);
    for (policy, script) in cases {
        // One at a time, as whatever else happens would have the page look again.
        // The script runs once the helper is there, while the page still loads.
        let html = format!(
            "<meta http-equiv=content-security-policy content=\"{policy}\"><iframe id=e name=f></iframe>
             <form id=s target=f action=/text></form><iframe id=h src=/helper></iframe>
             <script nonce=a>var count = 0, f = e.contentWindow; addEventListener('load', () => count++);
             h.onload = () => {{ h.onload = null; {script} }}</script>"
        );
        page.load_html(&html, Some(url.clone()));
        page.wait();
        assert_eq!(page.evaluate("count + document.readyState").unwrap(), "1complete", "{policy} {script}");
        // Files that nobody takes keep their connections, of which each server only
        // gets a few. The next page would wait for one forever.
        drop(page.downloads());
    }
    // One that loads while it is about to leave tells the element once it stays.
    let frames = ["stops", "stopped", "stays", "saves", "submits"]
        .map(|frame| format!("<iframe src=/{frame} onload=\"log.push('{frame}')\"></iframe>"));
    let start = "<script>var log = []; onload = () => log.push('page')</script>";
    page.load_html(&format!("{start}{}", frames.concat()), Some(url));
    page.wait();
    assert_eq!(page.evaluate("log.pop()").unwrap(), "page");
    assert_eq!(page.evaluate("log.sort().join()").unwrap(), "saves,stays,stopped,stops,submits");
}

#[test]
fn frames_save_files_and_stay_as_they_are() {
    const ATTACHED: &str =
        "200 OK\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=a.html";
    const FRAMES: &str = "<iframe name=free src=inside></iframe>
        <iframe name=bound src=inside sandbox=allow-same-origin></iframe>";
    const LINKS: &str =
        "<a id=attached href=attached>attached</a><a id=named href=own download=b.txt>named</a>";
    let url = serve(&[
        ("/", HTML, FRAMES),
        ("/inside", HTML, LINKS),
        ("/attached", ATTACHED, "<b>saved</b>"),
        ("/own", HTML, "own"),
        ("/archive.zip", "200 OK\r\nContent-Type: application/zip", "PK"),
        ("/paper.pdf", "200 OK\r\nContent-Type: application/pdf", "%PDF"),
    ]);
    let (mut page, _) = page(None);
    page.navigate(url);
    page.wait();
    let click = |page: &mut Page, frame: &str, link: &str| {
        page.evaluate(&format!("frames.{frame}.document.getElementById('{link}').click(); 0")).unwrap();
    };
    let places = "[frames.free, frames.bound].map(frame => frame.location.pathname).join()";
    // Nothing comes out of a sandbox that does not say so.
    click(&mut page, "bound", "attached");
    click(&mut page, "bound", "named");
    page.wait();
    assert!(page.downloads().is_empty());
    for (link, name, text) in [("attached", "a.html", "<b>saved</b>"), ("named", "b.txt", "own")] {
        click(&mut page, "free", link);
        let mut download = wait_for_download(&mut page);
        let mut got = String::new();
        download.body.read_to_string(&mut got).unwrap();
        assert_eq!((download.name.as_str(), got.as_str()), (name, text));
    }
    // Nobody shows these, whatever the server says about them.
    page.evaluate("frames.bound.location = frames.free.location = '/archive.zip'; 0").unwrap();
    let mut download = wait_for_download(&mut page);
    let mut got = String::new();
    download.body.read_to_string(&mut got).unwrap();
    assert_eq!((download.name.as_str(), got.as_str()), ("archive.zip", "PK"));
    page.wait();
    assert!(page.downloads().is_empty());
    assert_eq!(page.evaluate(places).unwrap(), "/inside,/inside");
    // Links to files lead nowhere either where nobody keeps those.
    page.set_saves_files(false);
    click(&mut page, "free", "attached");
    click(&mut page, "free", "named");
    page.wait();
    assert!(page.downloads().is_empty());
    assert_eq!(page.evaluate(places).unwrap(), "/inside,/inside");
    // Pages that have these in a frame want them to be seen there.
    page.set_saves_files(true);
    page.evaluate("frames.free.location = '/paper.pdf'; 0").unwrap();
    page.wait();
    assert!(page.downloads().is_empty());
    assert_eq!(page.evaluate(places).unwrap(), "/paper.pdf,/inside");
}

#[test]
fn documents_know_when_they_changed_in_local_time() {
    const DATED: &str = "200 OK\r\nContent-Type: text/html\r\nLast-Modified: Thu, 01 Jan 1970 01:23:45 GMT";
    let url = serve(&[("/", DATED, "dated"), ("/new", HTML, "new")]);
    let (mut page, _) = page(None);
    page.navigate(url.clone());
    page.wait();
    // Scripts read that as local time too.
    let time = "new Date(document.lastModified).getTime()";
    assert_eq!(page.evaluate(time).unwrap(), "5025000");
    page.navigate(url.join("new").unwrap());
    page.wait();
    let is_now = format!("Math.abs({time} - Date.now()) < 60000");
    assert_eq!(page.evaluate(&is_now).unwrap(), "true");
    let form = "/^\\d\\d\\/\\d\\d\\/\\d{4} \\d\\d:\\d\\d:\\d\\d$/.test(document.lastModified)";
    assert_eq!(page.evaluate(form).unwrap(), "true");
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
fn dropdown_picker_and_search_share_visible_option_labels() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<select id=s><option>London<optgroup id=g label=Europe></optgroup></select>", None);
    page.wait();
    page.evaluate(
        "const q=new Option(), img=document.createElement('img'), wrap=document.createElement('div');
         img.append('internal'); q.append(img,'Rome'); q.label=''; wrap.append(q); g.append(wrap);s.focus()",
    )
    .unwrap();
    page.key_pressed(&Key { key: "r".into(), ..Key::default() });
    assert_eq!(page.evaluate("s.value").unwrap(), "Rome");
    page.evaluate("s.showPicker()").unwrap();
    assert_eq!(labels(&mut page), ["London", "[Europe]", "Rome*"]);
}

#[test]
fn dropdown_picker_checks_the_owner_against_the_top_origin() {
    const CHILD: &str = "<select id=s><option>One<option>Two</select><script>
        onmessage=()=>{try{s.showPicker();parent.postMessage('opened','*')}
                       catch(e){parent.postMessage(e.name,'*')}}
        </script>";
    let local = serve(&[("/", HTML, CHILD)]);
    let remote = serve(&[("/", HTML, CHILD)]);
    for (url, expected) in [(&remote, "SecurityError"), (&local, "opened")] {
        let mut page = Page::new(400.0, 250.0);
        page.load_html(
            &format!("<iframe src='{url}'></iframe><script>var reply='';onmessage=e=>reply=e.data</script>"),
            Some(local.join("parent").unwrap()),
        );
        page.wait();
        page.key_pressed(&Key { key: "Shift".into(), ..Key::default() });
        page.evaluate("frames[0].postMessage('open','*')").unwrap();
        page.run_until(std::time::Duration::from_secs(3), &mut |p| !p.evaluate("reply").unwrap().is_empty());
        assert_eq!(page.evaluate("reply").unwrap(), expected);
        if expected == "opened" {
            assert_eq!(labels(&mut page), ["One*", "Two"]);
        } else {
            assert!(page.choice_request().is_none());
        }
    }
}

#[test]
fn inputs_only_show_pickers_for_the_user() {
    const ASK: &str = "<script>const ask = (type, set) => {
            const input = document.createElement('input');
            input.type = type;
            if (set) input[set] = true;
            try { input.showPicker(); return 'done' } catch (e) { return e.name }
        }</script>";
    let mut page = Page::new(300.0, 200.0);
    page.load_html(ASK, None);
    page.wait();
    let shift = Key { key: "Shift".into(), ..Key::default() };
    let is = |page: &mut Page, script: &str, expected: &str| {
        assert_eq!(page.evaluate(script).unwrap(), expected, "{script}");
    };
    is(
        &mut page,
        "ask('date', 'disabled') + ask('button', 'disabled')",
        "InvalidStateErrorInvalidStateError",
    );
    is(&mut page, "ask('date') + ask('button') + ask('file')", &"NotAllowedError".repeat(3));
    page.key_pressed(&shift);
    is(&mut page, "ask('text', 'readOnly') + navigator.userActivation.isActive", "InvalidStateErrortrue");
    is(&mut page, "ask('range', 'readOnly') + navigator.userActivation.isActive", "donefalse");
    is(&mut page, "ask('date')", "NotAllowedError");
    assert!(page.file_request().is_none());
    page.key_pressed(&shift);
    is(&mut page, "ask('file') + navigator.userActivation.isActive", "donefalse");
    assert!(page.file_request().is_some());
}

#[test]
fn inputs_in_foreign_frames_show_only_some_pickers() {
    const CHILD: &str = "<script>
        const ask = type => {
            const input = document.createElement('input');
            input.type = type;
            try { input.showPicker(); return 'done' } catch (e) { return e.name }
        };
        parent.postMessage(['text', 'date', 'color', 'file'].map(ask).join(), '*')</script>";
    let local = serve(&[("/", HTML, CHILD)]);
    let remote = serve(&[("/", HTML, CHILD)]);
    let (far, idle) = ("SecurityError", "NotAllowedError");
    for (url, kinds) in [(&remote, [far, far, idle, idle]), (&local, [idle; 4])] {
        let mut page = Page::new(400.0, 250.0);
        page.load_html(
            &format!("<script>var reply = ''; onmessage = e => reply = e.data</script><iframe src='{url}'></iframe>"),
            Some(local.join("parent").unwrap()),
        );
        page.run_until(std::time::Duration::from_secs(3), &mut |p| !p.evaluate("reply").unwrap().is_empty());
        assert_eq!(page.evaluate("reply").unwrap(), kinds.join(","));
    }
}

#[test]
fn dropdown_picker_checks_each_request_and_rechecks_the_chosen_option() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<fieldset id=group disabled><select id=q><option selected>One
         <optgroup hidden label=Hidden><option>Two</optgroup><option style='display:none'>Three
         <optgroup disabled label=Old><option>Four</optgroup><option id=last>Five</select></fieldset>",
        None,
    );
    page.wait();
    let picker = "const openList=()=>{try {q.showPicker();return 'shown'} catch(e){return e.name}};
                  openList()";
    assert_eq!(page.evaluate(picker).unwrap(), "InvalidStateError");
    assert_eq!(page.evaluate("group.disabled=false;openList()").unwrap(), "NotAllowedError");
    page.key_pressed(&Key { key: "Shift".into(), ..Key::default() });
    assert_eq!(page.evaluate("q.hidden=true;openList()").unwrap(), "NotSupportedError");
    assert!(page.choice_request().is_none());
    assert_eq!(page.evaluate("q.hidden=false;openList()").unwrap(), "shown");
    assert_eq!(labels(&mut page), ["One*", "[Old]", "-Four", "Five"]);
    assert_eq!(page.evaluate("openList()").unwrap(), "NotAllowedError");
    assert!(page.choice_request().is_none());
    for change in ["last.hidden=true", "last.disabled=true", "q.multiple=true", "last.remove()"] {
        page.evaluate("last.hidden=false;last.disabled=false;q.multiple=false;q.focus()").unwrap();
        page.key_pressed(&Key { key: " ".into(), ..Key::default() });
        let five = option(&mut page, "Five");
        page.evaluate(change).unwrap();
        page.pick(five);
        assert_eq!(page.evaluate("q.value").unwrap(), "One", "{change}");
    }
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
    assert_eq!(page.evaluate("s.matches(':user-valid')").unwrap(), "false");
    page.pick(four);
    assert_eq!(page.evaluate("s.matches(':user-valid')").unwrap(), "true");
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
    assert_eq!(copy(&mut page, "getSelection().selectAllChildren(p)").as_deref(), Some("Some words"));
    page.evaluate("document.execCommand('cut')").unwrap();
    assert_eq!(page.copied(), None);
    assert_eq!(page.evaluate("t.value").as_deref(), Ok("a secret"));
    assert_eq!(copy(&mut page, "getSelection().removeAllRanges()"), None);
}

#[test]
fn frames_of_the_same_site_can_lock_the_pointer() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<style>*{margin:0} iframe{border:0;display:block;width:300px;height:100px}</style>
        <iframe id=f srcdoc='<body style=height:90px>'></iframe>
        <iframe id=g sandbox='allow-scripts allow-pointer-lock' srcdoc=\"<body style=height:90px><script>
            onclick = () => document.body.requestPointerLock().catch(e => parent.postMessage(e.name, '*'))
        </script>\"></iframe><script>log = []; onmessage = e => log.push(e.data)</script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.evaluate(
        "inner = f.contentDocument; inner.onclick = () => inner.body.requestPointerLock();
         inner.onpointermove = e => log.push(e.view === f.contentWindow, e.clientX, e.movementX); 0",
    )
    .unwrap();
    let click = |page: &mut Page, y: f32| {
        page.mouse_pressed(20.0, y, 0, Modifiers::default());
        page.mouse_released(20.0, y, 0, Modifiers::default());
        page.wait();
    };
    click(&mut page, 150.0);
    assert_eq!(page.evaluate("log.splice(0).join()").unwrap(), "SecurityError");
    assert!(!page.wants_pointer_lock());

    click(&mut page, 30.0);
    assert!(page.wants_pointer_lock());
    page.set_pointer_lock(true);
    page.relative_motion((3.0, 0.0), Modifiers::default());
    assert_eq!(page.evaluate("log.splice(0).join()").unwrap(), "true,20,3");
    let owners = "[inner.pointerLockElement === inner.body, document.pointerLockElement === null].join()";
    assert_eq!(page.evaluate(owners).unwrap(), "true,true");
    // The browser gets it back once the frame is gone.
    page.evaluate("f.remove(); 0").unwrap();
    assert!(!page.wants_pointer_lock());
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

/// A page that the user clicked, with a picture in `png` and what it hears in
/// `said`.
fn copying_page() -> Page {
    let mut page = Page::new(300.0, 200.0);
    let html = "<canvas id=c width=2 height=1></canvas><script>said = '';
        say = text => said += text + ' '; wrong = error => say(error.name);
        c.toBlob(blob => png = blob);
        write = data => navigator.clipboard.write([new ClipboardItem(data)]).then(() => say('yes'), wrong);
        read = () => navigator.clipboard.read().then(async items => {
            for (const item of items) for (const type of item.types) {
                const blob = await item.getType(type);
                say(blob.type + '=' + (type == 'image/png' ? blob.size > 0 : await blob.text()));
            }
            say(items.length);
        }).catch(wrong)</script>";
    page.load_html(html, parse_address("http://localhost/"));
    page.wait();
    page.mouse_pressed(200.0, 190.0, 0, Modifiers::default());
    page.mouse_released(200.0, 190.0, 0, Modifiers::default());
    page
}

#[test]
fn scripts_copy_items_after_a_click() {
    let mut page = copying_page();
    page.evaluate(
        "write({ 'text/plain': 'words', 'text/html': '<b onclick=x()>words</b><script></script>' })",
    )
    .unwrap();
    says(&mut page, "yes");
    let clip = page.copied().unwrap();
    assert_eq!((clip.text.as_str(), clip.html.as_deref()), ("words", Some("<b>words</b>")));
    // What a page promised is not written after something else was.
    page.evaluate(
        "said = ''; write({ 'text/plain': new Promise(done => late = done) });
         navigator.clipboard.writeText('new'); late('old')",
    )
    .unwrap();
    says(&mut page, "AbortError");
    assert_eq!(page.copied().map(|clip| clip.text).as_deref(), Some("new"));
    let refused = [
        ("{ 'text/plain': Promise.reject(new RangeError()) }", "RangeError"),
        ("{ 'text/plain': new Blob(['x'], { type: 'text/html' }) }", "NotAllowedError"),
        ("{ 'text/other': 'x' }", "NotAllowedError"),
        ("{ 'web text/plain': 'x' }", "NotAllowedError"),
        // This host does not know of pictures.
        ("{ 'image/png': png }", "NotAllowedError"),
    ];
    for (data, expected) in refused {
        page.evaluate(&format!("said = ''; write({data})")).unwrap();
        says(&mut page, expected);
        assert_eq!(page.copied(), None, "{data}");
    }
    assert_eq!(page.evaluate("ClipboardItem.supports('image/png')").unwrap(), "false");
    // The user has to do something first.
    page.load_html("<p>", parse_address("http://localhost/"));
    page.wait();
    page.evaluate(
        "said = ''; navigator.clipboard.write([new ClipboardItem({ 'text/plain': 'x' })])
         .catch(error => said = error.name)",
    )
    .unwrap();
    says(&mut page, "NotAllowedError");
    assert_eq!(page.copied(), None);
}

#[test]
fn scripts_copy_pictures_if_the_host_can() {
    let mut page = copying_page();
    page.set_has_clip_items(true);
    assert_eq!(page.evaluate("ClipboardItem.supports('image/png')").unwrap(), "true");
    page.evaluate("write({ 'image/png': Promise.resolve(png), 'text/plain': 'dots' })").unwrap();
    says(&mut page, "yes");
    let item = page.copied_item().unwrap();
    assert_eq!((item.text.as_deref(), item.html.as_deref()), (Some("dots"), None));
    assert!(item.png.unwrap().starts_with(b"\x89PNG"));
    assert_eq!(page.copied(), None);
    let broken = [("new Blob(['x'], { type: 'image/png' })", "DataError"), ("'x'", "TypeError")];
    for (data, expected) in broken {
        page.evaluate(&format!("said = ''; write({{ 'image/png': {data} }})")).unwrap();
        says(&mut page, expected);
        assert_eq!(page.copied_item(), None);
    }
}

#[test]
fn scripts_read_items_if_the_host_lets_them() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<p>", parse_address("http://localhost/"));
    page.wait();
    page.evaluate("said = ''; navigator.clipboard.read().catch(error => said = error.name)").unwrap();
    says(&mut page, "NotAllowedError");
    assert!(page.clipboard_requests().is_empty());

    // A host that only knows of text is asked for that.
    let mut page = copying_page();
    page.evaluate("read()").unwrap();
    assert!(page.clip_item_requests().is_empty());
    page.clipboard_requests().pop().unwrap()(Some("words".into()));
    says(&mut page, "text/plain=words 1");
    page.evaluate("said = ''; read()").unwrap();
    page.clipboard_requests().pop().unwrap()(None);
    says(&mut page, "NotAllowedError");

    page.set_has_clip_items(true);
    page.evaluate("said = ''; write({ 'image/png': png })").unwrap();
    says(&mut page, "yes");
    let item = ClipItem {
        text: Some("words".into()),
        html: Some("<b onclick=x()>words</b>".into()),
        ..page.copied_item().unwrap()
    };
    page.evaluate("said = ''; read()").unwrap();
    assert!(page.clipboard_requests().is_empty());
    page.clip_item_requests().pop().unwrap()(Some(item));
    says(&mut page, "text/plain=words text/html=<b>words</b> image/png=true 1");
    page.evaluate("said = ''; read()").unwrap();
    page.clip_item_requests().pop().unwrap()(Some(ClipItem::default()));
    says(&mut page, "0");
}

#[test]
fn pages_know_whether_their_window_has_the_focus() {
    let mut page = copying_page();
    page.evaluate(
        "document.body.insertAdjacentHTML('beforeend', '<input id=i><input id=j>'); i.focus();
         for (const kind of ['focus', 'blur', 'focusin', 'focusout'])
             addEventListener(kind, event => say(kind + ':' + (event.target.id || 'window')), true)",
    )
    .unwrap();
    assert_eq!(page.evaluate("document.hasFocus()").unwrap(), "true");
    page.set_focused(true);
    page.set_focused(false);
    assert_eq!(page.evaluate("document.hasFocus()").unwrap(), "false");
    says(&mut page, "blur:i focusout:i blur:window");
    // Nothing hears of what gets the focus until the window has it.
    page.evaluate("said = ''; j.focus()").unwrap();
    assert_eq!(page.evaluate("said + document.activeElement.id").unwrap(), "j");
    page.set_focused(true);
    says(&mut page, "focus:window focus:j focusin:j");
}

#[test]
fn scripts_leave_the_clipboard_alone_while_the_user_is_elsewhere() {
    let mut page = copying_page();
    page.set_focused(false);
    page.evaluate("read()").unwrap();
    says(&mut page, "NotAllowedError");
    page.evaluate("said = ''; navigator.clipboard.writeText('x').catch(wrong)").unwrap();
    says(&mut page, "NotAllowedError");
    assert!(page.clipboard_requests().is_empty());
    assert_eq!(page.copied(), None);
    page.set_focused(true);
    page.evaluate("said = ''; navigator.clipboard.writeText('x').then(() => say('yes'))").unwrap();
    says(&mut page, "yes");
    assert_eq!(page.copied().map(|clip| clip.text).as_deref(), Some("x"));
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
fn workers_know_what_the_user_said() {
    let (mut page, permit) = asking_page(Permit::Ask);
    let start = "ask = `navigator.permissions.query({name: 'geolocation'}).then(async s => {
            const other = await navigator.permissions.query({name: 'clipboard-write'});
            postMessage(s.state + ' ' + other.state); s.onchange = () => postMessage(s.state) })`;
        inner = `new Worker(URL.createObjectURL(new Blob([${JSON.stringify(ask)}]))).onmessage = e => postMessage(e.data)`;
        start = address => { new Worker(address).onmessage = e => say(e.data) };
        start(URL.createObjectURL(new Blob([inner])))";
    page.evaluate(start).unwrap();
    says(&mut page, "prompt denied");
    permit.set(Permit::Granted);
    page.permits_changed();
    says(&mut page, "prompt denied granted");
    // The user said nothing about something without an origin.
    page.evaluate("said = ''; start('data:text/javascript,' + encodeURIComponent(ask))").unwrap();
    says(&mut page, "denied denied");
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
fn only_the_frame_with_the_focus_and_those_around_it_have_it() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(
        "<input id=i><iframe id=a srcdoc='<input id=i><iframe id=c srcdoc=c></iframe>'></iframe>
         <iframe id=b srcdoc=b></iframe>",
        None,
    );
    page.wait();
    page.set_focused(true);
    page.evaluate(
        "const inner = a.contentDocument;
         const all = [document, inner, inner.getElementById('c').contentDocument, b.contentDocument];
         const tell = () => all.map(one => Number(one.hasFocus())).join('')",
    )
    .unwrap();
    for (script, having) in [
        ("", "1000"),
        ("i.focus();", "1000"),
        ("inner.getElementById('i').focus();", "1100"),
        ("inner.getElementById('c').focus();", "1110"),
        ("b.contentWindow.focus();", "1001"),
        ("i.focus();", "1000"),
    ] {
        assert_eq!(page.evaluate(&format!("{script} tell()")).unwrap(), having, "{script}");
    }
    page.set_focused(false);
    assert_eq!(page.evaluate("tell()").unwrap(), "0000");
}

#[test]
fn links_to_missing_style_sheets_have_an_empty_one() {
    let mut page = Page::new(300.0, 200.0);
    page.navigate(serve(&[
        (
            "/",
            HTML,
            "<!doctype html><script>log = []</script>
             <link id=a rel=stylesheet href=none.css onload='log.push(1)' onerror='log.push(2)'>
             <link id=b rel=stylesheet title=y href=b.css><p id=p>text</p>",
        ),
        ("/b.css", "200 OK\r\nContent-Type: text/css", "p { color: rgb(1, 1, 1) }"),
    ]));
    page.wait();
    let look = "color = () => getComputedStyle(p).color; [...document.styleSheets].map(s => s.title).join() + ' ' +
        [log, a.sheet === document.styleSheets[0], a.sheet.cssRules.length, a.sheet.href.endsWith('/none.css'),
         color()].join()";
    assert_eq!(page.evaluate(look).unwrap(), ",y 2,true,0,true,rgb(1, 1, 1)");
    let change = "a.sheet.insertRule('p { color: rgb(2, 2, 2) !important }'); color()";
    assert_eq!(page.evaluate(change).unwrap(), "rgb(2, 2, 2)");
    assert_eq!(page.evaluate("a.remove(); document.styleSheets.length + color()").unwrap(), "1rgb(1, 1, 1)");
}

/// A camera and a microphone, as a host would tell.
fn devices() -> Vec<Device> {
    let device = |id: &str, name: &str, kind| Device {
        id: id.to_owned(),
        group: String::new(),
        name: name.to_owned(),
        is_default: true,
        kind,
    };
    let modes = vec![Mode { size: [64, 48], rate: 30.0 }];
    vec![
        device("one", "Front", DeviceKind::Camera { modes, facing: None }),
        device("two", "Desk", DeviceKind::Microphone { rate: 48_000, channels: 2, can_clean: true }),
    ]
}

const LIST: &str = "said = ''; navigator.mediaDevices.enumerateDevices().then(all =>
    say(all.map(d => `${d.kind}:${d.label}:${d.deviceId.length}`).join()))";
const FILM: &str = "said = ''; navigator.mediaDevices.getUserMedia({video: true}).then(s => {
    stream = s; track = s.getTracks()[0]; track.onended = () => say('ended'); say(track.label) },
    e => say(e.name + (e.constraint ?? '')))";

/// Starts to use the camera, and returns what fills it.
fn film(page: &mut Page) -> Feeder {
    page.evaluate(FILM).unwrap();
    next(page, Page::device_lists)(devices());
    let opening = next(page, Page::openings);
    assert_eq!(opening.device, "one");
    let feeder = opening.source.feeder();
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    says(page, "Front");
    feeder
}

#[test]
fn scripts_only_film_and_know_devices_after_the_user_agreed() {
    let (mut page, permit) = asking_page(Permit::Ask);
    page.evaluate(LIST).unwrap();
    next(&mut page, Page::device_lists)(devices());
    says(&mut page, "audioinput::0,videoinput::0");

    page.evaluate(FILM).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let (permission, tell) = next(&mut page, Page::permission_requests);
    assert_eq!(permission, Permission::Camera);
    assert!(page.openings().is_empty());
    tell(Permit::Denied);
    says(&mut page, "NotAllowedError");
    assert!(page.openings().is_empty());
    assert_eq!(page.recording(), [false; 3]);

    // What a camera cannot do would tell which one it is.
    let sharp = FILM.replace("true", "{width: {min: 9000}}");
    page.evaluate(&sharp).unwrap();
    next(&mut page, Page::device_lists)(devices());
    says(&mut page, "OverconstrainedError");

    permit.set(Permit::Granted);
    page.evaluate(&sharp).unwrap();
    next(&mut page, Page::device_lists)(devices());
    says(&mut page, "OverconstrainedErrorwidth");
    let feeder = film(&mut page);
    assert_eq!(page.recording(), [true, false, false]);
    assert!(feeder.is_wanted());
    // It only knows more about what it used.
    page.evaluate(LIST).unwrap();
    next(&mut page, Page::device_lists)(devices());
    says(&mut page, "audioinput::0,videoinput:Front:64");

    page.evaluate("said = ''; copy = track.clone(); track.stop(); say(track.readyState)").unwrap();
    says(&mut page, "ended");
    assert!(feeder.is_wanted());
    page.evaluate("copy.stop()").unwrap();
    assert!(!feeder.is_wanted());
    assert_eq!(page.recording(), [false; 3]);
}

#[test]
fn cameras_close_when_the_user_changes_their_mind() {
    let (mut page, permit) = asking_page(Permit::Granted);
    let feeder = film(&mut page);
    permit.set(Permit::Ask);
    page.permits_changed();
    assert!(!feeder.is_wanted());
    says(&mut page, "Front ended");
    assert_eq!(page.recording(), [false; 3]);

    // The same while one opens.
    permit.set(Permit::Granted);
    page.evaluate(FILM).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let opening = next(&mut page, Page::openings);
    let feeder = opening.source.feeder();
    permit.set(Permit::Denied);
    page.permits_changed();
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    says(&mut page, "NotAllowedError");
    assert!(!feeder.is_wanted());
}

#[test]
fn cameras_close_with_their_page() {
    let (mut page, _) = asking_page(Permit::Granted);
    let feeder = film(&mut page);
    // Going back would find it, if it did not use a camera.
    page.load_html("other", parse_address("http://localhost/"));
    page.wait();
    assert!(!feeder.is_wanted());
    assert_eq!(page.recording(), [false; 3]);

    page.evaluate("said = ''; say = text => said += text + ' '").unwrap();
    page.evaluate(FILM).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let opening = next(&mut page, Page::openings);
    let feeder = opening.source.feeder();
    drop(page);
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    assert!(!feeder.is_wanted());
}

#[test]
fn what_is_shared_needs_a_click_and_a_choice_each_time() {
    let (mut page, _) = asking_page(Permit::Granted);
    let setup = "document.body.style.height = '100px';
        share = options => navigator.mediaDevices.getDisplayMedia(options).then(s => {
            stream = s; track = s.getTracks()[0]; track.onended = () => say('ended');
            const {width, height, displaySurface} = track.getSettings();
            say([track.label, width, height, displaySurface].join()) }, e => say(e.name));
        wanted = {}; document.onclick = () => { said = ''; share(wanted) }; share()";
    page.evaluate(setup).unwrap();
    says(&mut page, "InvalidStateError");
    assert!(page.sharings().is_empty());

    page.click(50.0, 50.0);
    let sharing = next(&mut page, Page::sharings);
    page.evaluate("said = ''; share()").unwrap();
    says(&mut page, "InvalidStateError");
    page.evaluate("said = ''").unwrap();
    (sharing.answer)(Err(Unshared::Refused));
    says(&mut page, "NotAllowedError");
    assert_eq!(page.recording(), [false; 3]);

    page.evaluate("said = ''; wanted = {video: {width: {min: 9}}}").unwrap();
    page.click(50.0, 50.0);
    says(&mut page, "TypeError");

    page.evaluate("wanted = {video: {width: 200}}").unwrap();
    page.click(50.0, 50.0);
    let sharing = next(&mut page, Page::sharings);
    let feeder = sharing.source.feeder();
    (sharing.answer)(Ok(Shared { is_window: true, size: [400, 300] }));
    drop(sharing.source);
    says(&mut page, "Window,200,150,window");
    assert_eq!(page.recording(), [false, false, true]);
    assert!(feeder.give(&Live::Picture(Arc::new(Picture::black(400, 300)))));
    let change =
        "said = ''; track.applyConstraints({height: {max: 30}}).then(() => say(track.getSettings().width))";
    page.evaluate(change).unwrap();
    says(&mut page, "40");
    // What the user takes back is over for the page.
    page.evaluate("said = ''").unwrap();
    feeder.give(&Live::End);
    says(&mut page, "ended");
    assert_eq!(page.recording(), [false; 3]);

    page.click(50.0, 50.0);
    let sharing = next(&mut page, Page::sharings);
    let feeder = sharing.source.feeder();
    (sharing.answer)(Ok(Shared { is_window: false, size: [400, 300] }));
    drop(sharing.source);
    says(&mut page, "Screen,200,150,monitor");
    page.load_html("other", parse_address("http://localhost/"));
    page.wait();
    assert!(!feeder.is_wanted());
}

#[test]
fn only_secure_pages_and_their_own_frames_have_devices() {
    let (mut page, _) = asking_page(Permit::Granted);
    let frame = "onmessage = e => say(e.data); const frame = document.createElement('iframe');
        frame.sandbox = 'allow-scripts'; frame.srcdoc = `<script>
            navigator.mediaDevices.getUserMedia({audio: true})
                .then(() => 'yes', e => e.name).then(text => parent.postMessage(text, '*'))<\\/script>`;
        document.body.append(frame)";
    page.evaluate(frame).unwrap();
    says(&mut page, "NotAllowedError");
    assert!(page.device_lists().is_empty());

    let mut open = Page::new(300.0, 200.0);
    open.load_html("open", parse_address("http://example.org/"));
    open.wait();
    assert_eq!(open.evaluate("typeof navigator.mediaDevices").unwrap(), "undefined");
}

#[test]
fn windows_that_are_gone_do_not_hold_up_others() {
    for kind in ["iframe", "frame"] {
        let (mut page, _) = asking_page(Permit::Granted);
        let ask = format!(
            "frame = document.createElement('{kind}'); document.documentElement.append(frame);
             own = frame.contentWindow.navigator.mediaDevices; own.enumerateDevices(); frame.remove();
             own.enumerateDevices(); navigator.mediaDevices.enumerateDevices().then(all => say(all.length)); ''"
        );
        page.evaluate(&ask).unwrap();
        next(&mut page, |page| {
            let lists = page.device_lists();
            lists.into_iter().for_each(|tell| tell(devices()));
            if page.evaluate("said").unwrap().is_empty() { Vec::new() } else { vec![()] }
        });
        says(&mut page, "2");
    }
}

#[test]
fn microphones_leave_out_echo_unless_the_page_wants_all() {
    let (mut page, _) = asking_page(Permit::Granted);
    let ask = |page: &mut Page, wanted: &str| {
        let ask =
            "said = ''; tell = t => (s => [s.echoCancellation, s.noiseSuppression, s.channelCount].join())(
                t.getSettings());
            navigator.mediaDevices.getUserMedia({audio: WANTED}).then(s => {
                track = s.getTracks()[0]; say(tell(track)) }, e => say(e.name + e.constraint))";
        page.evaluate(&ask.replace("WANTED", wanted)).unwrap();
        next(page, Page::device_lists)(devices());
    };
    let open = |page: &mut Page| {
        let opening = next(page, Page::openings);
        (opening.answer)(Ok("Front".to_owned()));
        opening.is_clean
    };
    for (wanted, is_clean, settings) in [
        ("true", true, "true,true,1"),
        ("{echoCancellation: false}", false, "false,false,2"),
        ("{echoCancellation: {exact: true}, channelCount: 2}", true, "true,true,1"),
    ] {
        ask(&mut page, wanted);
        assert_eq!(open(&mut page), is_clean, "{wanted}");
        says(&mut page, settings);
    }
    ask(&mut page, "{echoCancellation: {exact: true}, channelCount: {exact: 2}}");
    says(&mut page, "OverconstrainedErrorechoCancellation");

    // It opens again if that changes, and only then.
    let look =
        "JSON.stringify([track.getCapabilities().echoCancellation, track.getCapabilities().channelCount])";
    assert_eq!(page.evaluate(look).unwrap(), r#"[[true,false],{"max":2,"min":1}]"#);
    let change = "said = ''; track.applyConstraints({echoCancellation: WANTED}).then(() => say(tell(track)))";
    page.evaluate(&change.replace("WANTED", "true")).unwrap();
    says(&mut page, "true,true,1");
    assert!(page.openings().is_empty());
    page.evaluate(&change.replace("WANTED", "false")).unwrap();
    assert!(!open(&mut page));
    says(&mut page, "false,false,2");
}

#[test]
fn videos_show_what_a_camera_films() {
    let (mut page, _) = asking_page(Permit::Granted);
    let feeder = film(&mut page);
    let show = "said = ''; v = document.createElement('video'); v.muted = true; document.body.append(v);
        v.onresize = () => say(v.videoWidth + 'x' + v.videoHeight); v.onplaying = () => say('playing');
        v.onended = () => say('over'); v.srcObject = stream; v.play(); say(v.srcObject === stream)";
    page.evaluate(show).unwrap();
    feeder.give(&Live::Picture(Arc::new(Picture::black(64, 48))));
    says(&mut page, "true 64x48 playing");
    assert_eq!(page.evaluate("v.duration + ' ' + v.seekable.length").unwrap(), "Infinity 0");
    feeder.give(&Live::End);
    says(&mut page, "true 64x48 playing ended over");
}

#[test]
fn others_hear_the_microphone_while_it_is_on() {
    let (mut page, _) = asking_page(Permit::Granted);
    let call = "said = ''; a = new RTCPeerConnection(); b = new RTCPeerConnection();
        a.onicecandidate = e => b.addIceCandidate(e.candidate);
        b.onicecandidate = e => a.addIceCandidate(e.candidate);
        now = () => performance.timeOrigin + performance.now();
        level = () => b.getReceivers()[0].getSynchronizationSources()[0]?.audioLevel ?? -1;
        b.ontrack = e => { track = e.track; track.onunmute = () => say('on ' + (e.streams[0].id === stream.id)) };
        navigator.mediaDevices.getUserMedia({audio: true}).then(async s => {
            stream = s; sender = a.addTrack(s.getTracks()[0], s);
            await a.setLocalDescription(); await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription(); await a.setRemoteDescription(b.localDescription);
        })";
    page.evaluate(call).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let opening = next(&mut page, Page::openings);
    assert_eq!(opening.device, "two");
    let feeder = opening.source.feeder();
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    let until = |page: &mut Page, source: &str| {
        for _ in 0..1000 {
            feeder.give(&Live::Sound(vec![[0.5, 0.5]; 480].into()));
            std::thread::sleep(std::time::Duration::from_millis(10));
            page.poll();
            if page.evaluate(source).unwrap() == "true" {
                return;
            }
        }
        panic!(
            "never {source}: {}",
            page.evaluate("said + window.heard + a.connectionState + level()").unwrap()
        );
    };
    until(&mut page, "said.includes('on true') && level() > 0.3");
    let numbers = "window.heard ??= ''; a.getStats().then(r => { const all = [...r.values()], of = type => all.find(it => it.type === type);
        const out = of('outbound-rtp'), way = r.get(of('transport').selectedCandidatePairId);
        said = [out.packetsSent > 5, r.get(out.codecId).mimeType, r.get(out.mediaSourceId).audioLevel,
            r.get(way.localCandidateId).type, way.bytesReceived > 100].join() });
        b.getReceivers()[0].getStats().then(r => { const all = [...r.values()], into = all.find(it => it.type === 'inbound-rtp');
        heard = [into.packetsReceived > 5, into.packetsLost, into.totalSamplesDuration > 0,
            r.get(into.codecId).type, all.some(it => it.type === 'outbound-rtp')].join() })";
    let wanted = "said === 'true,audio/opus,0.5,local-candidate,true' && heard === 'true,0,true,codec,false'";
    until(&mut page, &format!("{numbers}; {wanted}"));
    // One that is turned off is silent, and one that is taken away sends nothing.
    page.evaluate("stream.getTracks()[0].enabled = false").unwrap();
    until(&mut page, "level() === 0");
    page.evaluate("stream.getTracks()[0].enabled = true").unwrap();
    until(&mut page, "level() > 0.3");
    page.evaluate("sender.replaceTrack(null).then(() => at = b.getReceivers()[0].getSynchronizationSources()[0].timestamp)")
        .unwrap();
    until(&mut page, "typeof at === 'number' && now() - at > 500");
    page.evaluate("last = b.getReceivers()[0].getSynchronizationSources()[0].timestamp").unwrap();
    until(&mut page, "now() - last > 500");
    page.evaluate("stream.getTracks()[0].stop()").unwrap();
    assert!(!feeder.is_wanted());
}

#[test]
fn others_see_the_camera_while_it_is_on() {
    let (mut page, _) = asking_page(Permit::Granted);
    let call = "said = ''; a = new RTCPeerConnection(); b = new RTCPeerConnection(); light = -1;
        a.onicecandidate = e => b.addIceCandidate(e.candidate);
        b.onicecandidate = e => a.addIceCandidate(e.candidate);
        v = document.createElement('video'); v.muted = true; document.body.append(v);
        canvas = document.createElement('canvas').getContext('2d', {willReadFrequently: true});
        look = () => { if (v.videoWidth) { canvas.drawImage(v, 0, 0, 8, 8);
            light = canvas.getImageData(4, 4, 1, 1).data[1] } return light };
        b.ontrack = e => { v.srcObject = e.streams[0]; v.play(); e.track.onunmute = () => say('on') };
        navigator.mediaDevices.getUserMedia({video: true}).then(async s => {
            stream = s; sender = a.addTrack(s.getTracks()[0], s);
            await a.setLocalDescription(); await b.setRemoteDescription(a.localDescription);
            await b.setLocalDescription(); await a.setRemoteDescription(b.localDescription);
        })";
    page.evaluate(call).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let opening = next(&mut page, Page::openings);
    let feeder = opening.source.feeder();
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    let until = |page: &mut Page, source: &str| {
        for _ in 0..600 {
            let mut picture = Picture::black(64, 48);
            picture.planes[0].data.fill(200);
            feeder.give(&Live::Picture(Arc::new(picture)));
            std::thread::sleep(std::time::Duration::from_millis(33));
            page.poll();
            if page.evaluate(source).unwrap() == "true" {
                return;
            }
        }
        let state = "said + a.connectionState + v.videoWidth + ' ' + look() + ' ' + window.numbers";
        panic!("never {source}: {}", page.evaluate(state).unwrap());
    };
    until(&mut page, "said.includes('on') && v.videoWidth === 64 && v.videoHeight === 48 && look() > 190");
    let numbers = "a.getStats().then(async r => { const of = (r, type) => [...r.values()].find(it => it.type === type);
        const out = of(r, 'outbound-rtp'), film = r.get(out.mediaSourceId), into = of(await b.getStats(), 'inbound-rtp');
        numbers = [r.get(out.codecId).mimeType, film.width, out.frameHeight, out.framesEncoded > 5, out.keyFramesEncoded > 0,
            into.framesDecoded > 5, into.frameWidth, into.keyFramesDecoded > 0].join() })";
    let wanted = "window.numbers === 'video/VP8,64,48,true,true,true,64,true'";
    until(&mut page, &format!("{numbers}; {wanted}"));
    // One that is turned off is black, and one in half the size is smaller.
    page.evaluate("stream.getTracks()[0].enabled = false").unwrap();
    until(&mut page, "look() < 10");
    page.evaluate(
        "stream.getTracks()[0].enabled = true; p = sender.getParameters();
         p.encodings[0].scaleResolutionDownBy = 2; sender.setParameters(p)",
    )
    .unwrap();
    until(&mut page, "v.videoWidth === 32 && look() > 190");
    page.evaluate("stream.getTracks()[0].stop()").unwrap();
    assert!(!feeder.is_wanted());
}

#[test]
fn graphs_hear_the_microphone_and_give_sound_to_calls() {
    let (mut page, _) = asking_page(Permit::Granted);
    let listen = "said = ''; context = new AudioContext(); loudest = 0; made = 0;
        look = analyser => { const all = new Float32Array(analyser.fftSize); analyser.getFloatTimeDomainData(all);
            return Math.max(...all) };
        navigator.mediaDevices.getUserMedia({audio: true}).then(s => {
            stream = s; source = context.createMediaStreamSource(s); analyser = context.createAnalyser();
            source.connect(analyser);
            // What the graph makes is a track, which can be heard like any other.
            out = context.createMediaStreamDestination(); gain = new GainNode(context, {gain: 0.5});
            source.connect(gain).connect(out); track = out.stream.getTracks()[0];
            again = context.createAnalyser(); new MediaStreamAudioSourceNode(context, {mediaStream: out.stream}).connect(again);
            say([source.mediaStream === s, out.numberOfOutputs, track.kind, track.readyState]) })";
    page.evaluate(listen).unwrap();
    next(&mut page, Page::device_lists)(devices());
    let opening = next(&mut page, Page::openings);
    let feeder = opening.source.feeder();
    (opening.answer)(Ok("Front".to_owned()));
    drop(opening.source);
    says(&mut page, "true,0,audio,live");
    let until = |page: &mut Page, source: &str| {
        for _ in 0..1000 {
            feeder.give(&Live::Sound(vec![[0.5, 0.5]; 480].into()));
            std::thread::sleep(std::time::Duration::from_millis(10));
            page.poll();
            if page.evaluate(source).unwrap() == "true" {
                return;
            }
        }
        let state = "[context.state, look(analyser), look(again)].join()";
        panic!("never {source}: {}", page.evaluate(state).unwrap());
    };
    until(&mut page, "Math.abs(look(analyser) - 0.5) < 0.05 && Math.abs(look(again) - 0.25) < 0.05");
    // One of two copies can stop by itself.
    let copy = "copy = stream.clone(); third = context.createAnalyser();
        context.createMediaStreamSource(copy).connect(third)";
    page.evaluate(copy).unwrap();
    until(&mut page, "Math.abs(look(third) - 0.5) < 0.05");
    page.evaluate("copy.getTracks()[0].stop()").unwrap();
    until(&mut page, "look(third) === 0 && Math.abs(look(analyser) - 0.5) < 0.05");
    page.evaluate("stream.getTracks()[0].enabled = false").unwrap();
    until(&mut page, "look(analyser) === 0 && look(again) < 0.001");
    // A graph does not keep the microphone open.
    page.evaluate("stream.getTracks()[0].stop()").unwrap();
    assert!(!feeder.is_wanted());
}

#[test]
fn what_tracks_give_can_be_recorded_and_played() {
    let (mut page, _) = asking_page(Permit::Granted);
    let setup = "parts = []; order = []; canvas = document.createElement('canvas'); [canvas.width, canvas.height] = [64, 48];
        c = canvas.getContext('2d'); c.fillStyle = 'red'; c.fillRect(0, 0, 64, 48);
        sound = new AudioContext().createMediaStreamDestination().stream.getTracks()[0];
        stream = new MediaStream([canvas.captureStream().getTracks()[0], sound]);
        recorder = new MediaRecorder(stream, {mimeType: 'video/webm;codecs=vp8'});
        for (const kind of ['start', 'pause', 'resume', 'dataavailable', 'stop', 'error'])
            recorder.addEventListener(kind, e => { order.push(kind); if (e.data) parts.push(e.data) });
        recorder.onstart = () => { said = ''; say(recorder.mimeType) }; recorder.start(); recorder.pause(); recorder.resume()";
    page.evaluate(setup).unwrap();
    says(&mut page, "video/webm;codecs=vp8,opus");
    let stop =
        "said = ''; recorder.onstart = null; recorder.onstop = () => say([recorder.state, order.join(' ')]);
        setTimeout(() => recorder.requestData(), 100); setTimeout(() => recorder.stop(), 250)";
    page.evaluate(stop).unwrap();
    says(&mut page, "inactive,start pause resume dataavailable dataavailable stop");
    let play = "said = ''; film = document.createElement('video'); film.muted = true;
        film.onerror = () => say('broken'); film.onended = () => {
            c.clearRect(0, 0, 64, 48); c.drawImage(film, 0, 0); const [r, g] = c.getImageData(20, 20, 1, 1).data;
            say([film.videoWidth, film.videoHeight, r > 200 && g < 50, film.currentTime > 0.15 && film.currentTime < 2]) };
        film.src = URL.createObjectURL(new Blob(parts, {type: parts[0].type})); film.play()";
    page.evaluate(play).unwrap();
    says(&mut page, "64,48,true,true");

    // Other tracks end it, and so does the end of all that it has.
    let change =
        "said = ''; order.length = 0; recorder.onstop = () => say([recorder.state, order.join(' ')]);
        recorder.start(); stream.removeTrack(sound)";
    page.evaluate(change).unwrap();
    says(&mut page, "inactive,start error dataavailable stop");
    page.evaluate("said = ''; order.length = 0; recorder.start(); stream.getTracks()[0].stop()").unwrap();
    says(&mut page, "inactive,start dataavailable stop");
    let wrong = "try { recorder.start() } catch (e) { e.name }";
    assert_eq!(page.evaluate(wrong).unwrap(), "NotSupportedError");
    let kinds = "['', 'video/webm', 'audio/webm; codecs=\"opus\"', 'audio/webm;codecs=vp8', 'video/webm;codecs=vp9', 'video/mp4']
        .map(it => +MediaRecorder.isTypeSupported(it)).join('')";
    assert_eq!(page.evaluate(kinds).unwrap(), "111000");
}

#[test]
fn canvases_give_pictures_to_calls() {
    let (mut page, _) = asking_page(Permit::Granted);
    let start = "said = ''; canvas = document.createElement('canvas'); [canvas.width, canvas.height] = [64, 48];
        early = canvas.captureStream(); c = canvas.getContext('2d'); fill = color => { c.fillStyle = color; c.fillRect(0, 0, 64, 48) };
        small = document.createElement('canvas').getContext('2d', {willReadFrequently: true});
        show = stream => { const v = document.createElement('video'); v.srcObject = stream; v.play(); return v };
        look = v => { if (!v.videoWidth) return ''; small.drawImage(v, 0, 0, 4, 4);
            return [...small.getImageData(1, 1, 1, 1).data].slice(0, 3).map(it => Math.round(it / 51)).join('') };
        [all, slow, asked] = [early, canvas.captureStream(20), canvas.captureStream(0)];
        films = [all, slow, asked].map(show); track = asked.getTracks()[0];
        fill('red');
        say([track instanceof CanvasCaptureMediaStreamTrack, track.canvas === canvas, track.kind, all.getTracks().length])";
    page.evaluate(start).unwrap();
    says(&mut page, "true,true,video,1");
    page.evaluate("blank = document.createElement('canvas'); blank.getContext('2d'); films.push(show(blank.captureStream()))").unwrap();
    let until = |page: &mut Page, source: &str| {
        for _ in 0..1000 {
            page.poll();
            if page.evaluate(source).unwrap() == "true" {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("never {source}: {}", page.evaluate("films.map(look).join()").unwrap());
    };
    until(&mut page, "films.map(look).join() === '500,500,500,'");
    // The last one of many comes also to whom only takes some.
    page.evaluate("fill('lime'); setTimeout(() => fill('blue'), 2)").unwrap();
    until(&mut page, "films.map(look).join() === '005,005,500,'");
    page.evaluate("track.requestFrame()").unwrap();
    until(&mut page, "films.map(look).join() === '005,005,005,'");
    page.evaluate("canvas.width = 32; fill('white')").unwrap();
    until(&mut page, "films[0].videoWidth === 32 && look(films[0]) === '555'");
    let wrong = "try { canvas.captureStream(-1) } catch (e) { e.name }";
    assert_eq!(page.evaluate(wrong).unwrap(), "NotSupportedError");
}
