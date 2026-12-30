//! What tabs and the pages in them keep, and what they give back.

use spook_engine::{Key, Page, Url};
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
fn discarded_nested_scrollers_respect_manual_mode_and_load_handler_scrolls() {
    let (directory, addresses) = pages("nested", 12);
    for manual in [false, true] {
        let file = addresses[0].to_file_path().unwrap();
        let markup = "<!doctype html><style>
            section { overflow:auto; height:50px } div { height:2000px }
            </style><section id=a><div></div></section><section id=b><div></div></section>
            <section id=c autocomplete=off><div></div></section>
            <script>onload=()=>{ b.scrollTop=25 }</script>";
        std::fs::write(&file, markup).unwrap();
        let mut page = Page::new(300.0, 200.0);
        open(&mut page, &addresses[0]);
        mark(&mut page);
        if manual {
            page.evaluate("history.scrollRestoration='manual'").unwrap();
        }
        page.evaluate("a.scrollTop=350; b.scrollTop=450; c.scrollTop=550").unwrap();
        for url in &addresses[1..] {
            open(&mut page, url);
        }
        for _ in &addresses[1..] {
            page.go_back();
            page.wait();
        }
        assert!(!is_marked(&mut page));
        let positions = "[a.scrollTop,b.scrollTop,c.scrollTop].join()";
        assert_eq!(page.evaluate(positions).unwrap(), if manual { "0,25,0" } else { "350,25,0" });
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn discarded_form_keeps_unfinished_edits_private_and_correctable() {
    let (directory, addresses) = pages("edits", 12);
    let file = addresses[0].to_file_path().unwrap();
    let markup = "<title>Draft</title><form id=f>
        <input type=number id=qty name=qty step=any><input type=number id=cost name=cost step=any>
        <input type=date id=delivery name=when><input id=city name=city minlength=5>
        <input type=email id=contact name=contact><input type=password id=pw>
        <input autocomplete=off id=omit><input id=changed><input id=nowOff>
        <input id=nowText type=number></form><form autocomplete=off><input id=skip></form>
        <script>let sent=0; oninput=onchange=()=>sent++</script>";
    std::fs::write(&file, markup).unwrap();
    let mut page = Page::new(600.0, 360.0);
    open(&mut page, &addresses[0]);
    mark(&mut page);
    let type_in = |page: &mut Page, id: &str, text: &str| {
        page.evaluate(&format!("document.getElementById('{id}').focus()")).unwrap();
        for ch in text.chars() {
            page.key_pressed(&Key { key: ch.to_string(), ..Key::default() });
        }
    };
    type_in(&mut page, "qty", "1e-");
    type_in(&mut page, "cost", "+12.50");
    type_in(&mut page, "delivery", "02/29");
    type_in(&mut page, "city", "NY");
    type_in(&mut page, "contact", " demo@example.org ");
    page.evaluate(
        "contact.blur();pw.value=omit.value=skip.value=changed.value=nowOff.value='old';
         nowText.value='22';city.setSelectionRange(1,2)",
    )
    .unwrap();
    let state = "[qty.value,qty.validity.badInput,cost.value,delivery.value,delivery.validity.badInput,
                  city.validity.tooShort,city.matches(':user-invalid'),contact.value,
                  new URLSearchParams(new FormData(f))].join('|')";
    let draft = "|true|12.50||true|true|true|demo@example.org|\
                 qty=&cost=12.50&when=&city=NY&contact=demo%40example.org";
    assert_eq!(page.evaluate(state).unwrap(), draft);
    for address in &addresses[1..] {
        open(&mut page, address);
    }
    let next = markup
        .replace("id=nowOff", "id=nowOff autocomplete=off")
        .replace("id=nowText type=number", "id=nowText type=text");
    std::fs::write(&file, next + "<script>changed.value='new'</script>").unwrap();
    for _ in &addresses[1..] {
        page.go_back();
        page.wait();
    }
    assert!(!is_marked(&mut page));
    let private = "[sent,pw.value,omit.value,skip.value,changed.value,nowOff.value,nowText.value].join()";
    assert_eq!(page.evaluate(private).unwrap(), "0,,,,new,,");
    assert_eq!(page.evaluate(state).unwrap(), draft);
    assert_eq!(page.evaluate("[city.selectionStart,city.selectionEnd].join()").unwrap(), "1,2");
    page.evaluate("city.setSelectionRange(2,2)").unwrap();
    type_in(&mut page, "qty", "3");
    page.evaluate("delivery.focus()").unwrap();
    page.key_pressed(&Key { key: "End".into(), ..Key::default() });
    type_in(&mut page, "delivery", "2028");
    type_in(&mut page, "city", " City");
    let corrected = "1e-3|false|12.50|2028-02-29|false|false|false|demo@example.org|\
                     qty=1e-3&cost=12.50&when=2028-02-29&city=NY+City&contact=demo%40example.org";
    assert_eq!(page.evaluate(state).unwrap(), corrected);
    page.go_forward();
    page.wait();
    assert_eq!(page.title(), "1");
    page.go_back();
    page.wait();
    assert_eq!(page.evaluate(state).unwrap(), corrected);
    let reset = "f.reset();[qty.value,qty.validity.badInput,delivery.value,delivery.validity.badInput,
                 city.validity.tooShort,contact.value].join()";
    assert_eq!(page.evaluate(reset).unwrap(), ",false,,false,false,");
    type_in(&mut page, "qty", "-");
    type_in(&mut page, "delivery", "12/");
    assert_eq!(page.evaluate("qty.validity.badInput && delivery.validity.badInput").unwrap(), "true");
    page.reload();
    page.wait();
    assert_eq!(page.evaluate(private).unwrap(), "0,,,,new,,");
    assert_eq!(page.evaluate(state).unwrap(), "|false|||false|false|false||qty=&cost=&when=&city=&contact=");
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
