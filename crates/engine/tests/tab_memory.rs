//! Whether tabs give their memory back. This is alone in its process, as others
//! would count as well, and only Linux says how much a process has.
#![cfg(target_os = "linux")]

use spook_engine::Page;

const SIZE: [u32; 2] = [800, 600];

/// The one that the browser has. It can be told to give memory back.
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn megabytes() -> f64 {
    mimalloc::collect(true);
    let status = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let line = status.lines().find(|line| line.starts_with("Pss_Anon:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() / 1024.0
}

fn open(first: &Page) -> Page {
    let mut page = first.sibling();
    let text = "<style>p { border: 1px solid; margin: 3px }</style><body><script>
        self.kept = [];
        for (let i = 0; i < 4000; i++) {
            const p = document.createElement('p');
            p.innerHTML = 'Words <b>that are</b> <i>on many lines</i> ' + i;
            p.onclick = () => kept.push(p);
            document.body.append(p);
        }
        setInterval(() => kept.push(1), 1000);
        </script>";
    page.load_html(text, None);
    page.wait();
    draw(&mut page);
    page
}

fn draw(page: &mut Page) {
    page.render(&mut vec![0; (SIZE[0] * SIZE[1] * 4) as usize], SIZE[0], SIZE[1], 1.0);
}

#[test]
fn tabs_give_their_memory_back() {
    let first = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    // What all pages share is made once.
    (0..5).for_each(|_| drop(open(&first)));
    let empty = megabytes();
    let mut page = open(&first);
    let full = megabytes();
    page.set_hidden(true);
    page.drop_unseen(false);
    let hidden = megabytes();
    println!("{empty:.1} MB without the tab, {full:.1} with it, {hidden:.1} hidden");
    assert!(full - hidden > (full - empty) / 4.0, "{empty:.1} {full:.1} {hidden:.1}");
    drop(page);
    (0..50).for_each(|_| drop(open(&first)));
    let after = megabytes();
    println!("{after:.1} MB after 50 more");
    assert!(after < empty + 8.0, "{empty:.1} {after:.1}");
}
