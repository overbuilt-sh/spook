//! What tabs and the pages in them keep, and what they give back.

use spook_engine::{Page, Url};
use std::path::PathBuf;

/// Pages in a directory of their own: a form, and some that only have a number.
fn pages(name: &str, count: usize) -> (PathBuf, Vec<Url>) {
    let directory = std::env::temp_dir().join(format!("spook-tabs-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let form = "<title>Form</title><style>div { height: 3000px } #box { height: 50px; overflow: auto }</style>
        <form><input name=a value=old><input name=b><input name=c autocomplete=off><input type=password>
        <textarea>text</textarea><input type=checkbox name=d checked>
        <input type=radio name=e value=1 checked><input type=radio name=e value=2>
        <select name=f><option>x<option>y</select><select name=g multiple><option selected>x<option>y<option>z</select>
        </form><section id=box><div></div></section><div></div>
        <script>addEventListener('load', () => document.forms[0].insertAdjacentHTML('beforeend', '<input id=late>'))
        </script>";
    let mut addresses = Vec::new();
    for index in 0..count {
        let file = directory.join(format!("{index}.html"));
        let text = if index == 0 { form.to_owned() } else { format!("<title>{index}</title>{index}") };
        std::fs::write(&file, text).unwrap();
        addresses.push(Url::from_file_path(file).unwrap());
    }
    (directory, addresses)
}

fn open(page: &mut Page, url: &Url) {
    page.navigate(url.clone());
    page.wait();
}

/// Marks the document, to see whether it is still the same later.
fn mark(page: &mut Page) {
    page.evaluate("mark = 1").unwrap();
}

fn is_marked(page: &mut Page) -> bool {
    page.evaluate("typeof mark").unwrap() == "number"
}

const STATE: &str = "[...document.querySelectorAll('input, textarea, select')].map(e =>
    /checkbox|radio/.test(e.type) ? e.checked : e.multiple ? [...e.selectedOptions].map(o => o.value).join('+') :
    e.value).join() + ' ' + box.scrollTop";

#[test]
fn old_pages_are_loaded_again_and_look_as_they_were_left() {
    let (directory, addresses) = pages("back", 12);
    let mut page = Page::new(300.0, 200.0);
    open(&mut page, &addresses[0]);
    mark(&mut page);
    let fill = "const all = document.querySelectorAll('input, textarea, select');
        for (const i of [0, 1, 2, 3, 4, 10]) all[i].value = 'new' + i;
        all[5].checked = false; all[7].checked = true; all[8].value = 'y';
        all[9].options[0].selected = false; all[9].options[1].selected = all[9].options[2].selected = true;
        box.scrollTop = 70";
    page.evaluate(fill).unwrap();
    page.scroll_to(400.0);
    assert_eq!(page.evaluate(STATE).unwrap(), "new0,new1,new2,new3,new4,false,false,true,y,y+z,new10 70");
    // The one before is kept as it is.
    open(&mut page, &addresses[1]);
    page.go_back();
    page.wait();
    assert!(is_marked(&mut page));
    for address in &addresses[1..] {
        open(&mut page, address);
        mark(&mut page);
    }
    let (visits, _) = page.visits();
    assert_eq!((visits.len(), visits[0].title.as_str(), visits[0].scroll), (12, "Form", 400.0));
    for _ in &addresses[1..] {
        page.go_back();
        page.wait();
    }
    assert_eq!(page.title(), "Form");
    assert!(!is_marked(&mut page));
    assert_eq!(page.scroll(), 400.0);
    // Without the password, and what the page wants nobody to remember.
    assert_eq!(page.evaluate(STATE).unwrap(), "new0,new1,,,new4,false,false,true,y,y+z,new10 70");
    // That was for one time only.
    page.reload();
    page.wait();
    assert_eq!(page.evaluate(STATE).unwrap(), "old,,,,text,true,true,false,x,x, 0");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn tabs_share_a_limit_for_kept_pages() {
    let (directory, addresses) = pages("shared", 12);
    let mut first = Page::new(300.0, 200.0);
    let mut second = first.sibling();
    for page in [&mut first, &mut second] {
        open(page, &addresses[1]);
        mark(page);
        open(page, &addresses[2]);
    }
    first.go_back();
    first.wait();
    assert!(is_marked(&mut first));
    first.go_forward();
    first.wait();
    for address in &addresses[3..11] {
        open(&mut second, address);
    }
    first.go_back();
    first.wait();
    assert!(!is_marked(&mut first));
    assert_eq!(first.title(), "1");
    // Tabs that are gone leave room to others.
    drop(second);
    first.go_forward();
    first.wait();
    first.go_back();
    first.wait();
    assert_eq!(first.title(), "1");
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn hidden_pages_look_the_same_when_they_are_shown_again() {
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAADUlEQVR4nGP4zwAE/wEHAAH/4iOeWQAAAABJRU5ErkJggg==";
    let mut page = Page::new(100.0, 80.0);
    let text = format!(
        "<style>* {{ margin: 0 }} img {{ display: block; width: 100px }} #box {{ height: 60px; overflow: auto }}</style>
        <img src='{png}'><div id=box><p style='height: 300px'>words</div><iframe srcdoc='<img src={png}>'></iframe>
        <p id=last style='height: 900px'>"
    );
    page.load_html(&text, None);
    page.wait();
    let draw = |page: &mut Page| {
        let mut pixels = vec![0; 100 * 80 * 4];
        page.render(&mut pixels, 100, 80, 1.0);
        pixels
    };
    page.evaluate("box.scrollTop = 20").unwrap();
    page.scroll_to(30.0);
    let before = draw(&mut page);
    let places = "[last.getBoundingClientRect().top, box.scrollTop, scrollY].join()";
    let place = page.evaluate(places).unwrap();
    for keeps_drawn in [true, false] {
        page.set_hidden(true);
        page.drop_unseen(keeps_drawn);
        // Scripts of hidden pages get right answers.
        assert_eq!(page.evaluate(places).unwrap(), place);
        page.drop_unseen(keeps_drawn);
        page.set_hidden(false);
        assert!(draw(&mut page) == before);
        assert_eq!(page.evaluate(places).unwrap(), place);
    }
}
