//! Tests that nothing is left of pages once they are closed. They count what is
//! still there, and not bytes, which depend on the allocator.

use super::Page;
use spook_net::Url;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many pages come and go in each test.
const COUNT: usize = 20;

/// Something that must not outlive its page.
type Left = (&'static str, Box<dyn Fn() -> bool>);

fn address(count: usize) -> Url {
    Url::parse(&format!("https://site{count}.example/")).unwrap()
}

/// Opens a page in a tab of its own.
fn open(first: &Page, count: usize, html: &str) -> Page {
    let mut page = first.sibling();
    page.load_html(html, Some(address(count)));
    page.run_until(Duration::from_secs(20), &mut |page| page.shown.is_complete());
    page.view().prepare();
    page
}

/// What there is of a page.
fn parts(page: &mut Page) -> Vec<Left> {
    let world = Rc::downgrade(&page.shown.scripts().world);
    let (view, document) = (Rc::downgrade(page.view()), Rc::downgrade(&page.view().document));
    let (signal, storage) = (Arc::downgrade(&page.signal), Rc::downgrade(&page.storage));
    let main = Rc::downgrade(&page.shown.scripts().world.main());
    let mut parts: Vec<Left> = vec![
        ("view", Box::new(move || view.strong_count() > 0)),
        ("document", Box::new(move || document.strong_count() > 0)),
        ("world", Box::new(move || world.strong_count() > 0)),
        ("navigable", Box::new(move || main.strong_count() > 0)),
        ("signal", Box::new(move || signal.strong_count() > 0)),
        ("storage", Box::new(move || storage.strong_count() > 0)),
    ];
    for frame in page.view().children() {
        let frame = Rc::downgrade(&frame);
        parts.push(("frame", Box::new(move || frame.strong_count() > 0)));
    }
    parts
}

/// What is still there. Threads that are about to end may have some of it for a
/// moment.
fn left(parts: &[Left]) -> Vec<&'static str> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let left: Vec<_> = parts.iter().filter(|(_, is_there)| is_there()).map(|(name, _)| *name).collect();
        if left.is_empty() || Instant::now() > end {
            return left;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn nothing_is_left_of_closed_pages() {
    let html = "<style>
            @keyframes move { to { margin-left: 9px } }
            p { animation: move 9s infinite; transition: color 1s }
            ::highlight(some) { color: red }
        </style>
        <p id=text>some text</p><iframe srcdoc='<p>inside'></iframe><canvas id=canvas></canvas>
        <script>
            const own = document.getElementById('text'), range = new Range();
            range.selectNodeContents(own);
            getSelection().addRange(range);
            CSS.highlights.set('some', new Highlight(range));
            canvas.getContext('2d').fillRect(0, 0, 9, 9);
            for (const kind of [IntersectionObserver, ResizeObserver, MutationObserver]) {
                const observer = new kind(() => own.title);
                observer.observe(own, { attributes: true });
            }
            own.animate({ opacity: [0, 1] }, 9000).finished.then(() => own);
            setInterval(() => own.title += 'a', 5);
            addEventListener('scroll', () => own);
            new BroadcastChannel('some').onmessage = () => own;
            const { port1, port2 } = new MessageChannel();
            port1.onmessage = () => port2;
            URL.createObjectURL(new Blob(['some']));
            localStorage.own = sessionStorage.own = 'a';
            matchMedia('(width > 9px)').onchange = () => own;
            customElements.define('own-one', class extends HTMLElement {});
            const worker = new Worker(URL.createObjectURL(new Blob(['onmessage = () => {}'])));
            worker.onmessage = () => own;
        </script>";
    let first = Page::new(200.0, 100.0);
    let mut all = Vec::new();
    for count in 0..COUNT {
        let mut page = open(&first, count, html);
        all.extend(parts(&mut page));
    }
    assert!(all.iter().any(|(name, _)| *name == "frame"));
    assert_eq!(left(&all), [""; 0]);
    // The last one may still be noted, until another comes.
    assert!(first.session.tabs.borrow().len() <= 2);
}

#[test]
fn storage_of_other_sites_is_read_again() {
    let directory = std::env::temp_dir().join(format!("spook-gone-{}", std::process::id()));
    let first = Page::with_profile(200.0, 100.0, &directory).unwrap();
    for count in 0..COUNT {
        let mut page = open(&first, count, "");
        page.evaluate("localStorage.own = 'a'.repeat(500_000)").unwrap();
        page.save();
    }
    let areas = first.session.storage.borrow().values().cloned().collect::<Vec<_>>();
    // Each has a megabyte.
    assert!(areas.len() < 8, "there are {}", areas.len());
    drop(areas);
    let mut page = open(&first, 0, "");
    assert_eq!(page.evaluate("localStorage.own.length").unwrap(), "500000");
    drop((page, first));
    std::fs::remove_dir_all(directory).unwrap();
}
