//! Writing in elements that the page lets the user edit.

use spook_engine::{Clip, Key, Modifiers, Page};

const WIDTH: u32 = 400;
const HEIGHT: u32 = 300;

/// Letters are 12 pixels wide, and lines 30 pixels high.
const STYLE: &str =
    "<!doctype html><style>*{margin:0;padding:0;outline:0} body{font:20px/30px monospace}</style>";

const SCRIPT: &str = "<script>log = [];\
    for (const type of ['compositionstart', 'compositionend', 'beforeinput', 'input'])\
      addEventListener(type, e => log.push([type, e.inputType, e.data].filter(x => x).join(' ')), true);\
    take = () => log.splice(0).join();</script>";

const SHIFT: Modifiers = Modifiers { shift: true, control: false, alt: false, meta: false };
/// Works on every system.
const COMMAND: Modifiers = if cfg!(target_os = "macos") {
    Modifiers { shift: false, control: false, alt: false, meta: true }
} else {
    Modifiers { shift: false, control: true, alt: false, meta: false }
};

fn load(html: &str) -> Page {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    page.load_html(&format!("{STYLE}{html}"), None);
    page.wait();
    page
}

fn run(page: &mut Page, script: &str) -> String {
    page.evaluate(script).unwrap()
}

fn press(page: &mut Page, key: &str, modifiers: Modifiers) {
    page.key_pressed(&Key { key: key.into(), modifiers, ..Key::default() });
}

#[test]
fn keys_open_details_from_the_summary_that_they_show() {
    let mut page = load("<input id=before><details id=q><p>a</p></details><input id=after>");
    let focus = "document.activeElement.id";
    // Only the user gets there, and only with keys.
    run(&mut page, "before.focus(); q.focus()");
    assert_eq!(run(&mut page, focus), "before");
    keys(&mut page, "Tab");
    assert_eq!(run(&mut page, focus), "q");
    run(&mut page, "clicks = []; q.onclick = e => clicks.push(e.isTrusted, e.target === q)");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "[q.open, clicks.splice(0)].join()"), "true,true,true");
    let space = Key { key: " ".into(), code: "Space".into(), ..Key::default() };
    page.key_pressed(&space);
    assert_eq!(run(&mut page, "q.open"), "true");
    page.key_released(&space);
    assert_eq!(run(&mut page, "q.open"), "false");
    run(&mut page, "q.onclick = e => e.preventDefault()");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "q.open"), "false");
    // A click that a script makes is on the element around the summary.
    run(&mut page, "q.onclick = null; q.click()");
    assert_eq!(run(&mut page, "q.open"), "false");
    keys(&mut page, "Tab");
    assert_eq!(run(&mut page, focus), "after");
}

#[test]
fn beforeinput_keeps_the_original_range_after_deletion() {
    let mut page = load("<div contenteditable id=q>abc</div>");
    run(
        &mut page,
        "q.focus();getSelection().collapse(q.firstChild,2);
        let saved,original;q.onbeforeinput=e=>{saved=e;original=e.getTargetRanges()[0]}",
    );
    keys(&mut page, "Backspace");
    assert_eq!(
        run(
            &mut page,
            "const [r]=saved.getTargetRanges();
        [q.textContent,r===original,r.startContainer===q.firstChild,r.startOffset,r.endOffset].join()"
        ),
        "ac,true,true,1,2"
    );
}

#[test]
fn word_deletion_reports_content_when_a_range_is_selected() {
    let word = Modifiers {
        alt: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    for html in [
        "<div id=t contenteditable>hello world</div>",
        "<textarea id=t>hello world</textarea>",
        "<input id=t value='hello world'>",
    ] {
        for (key, direction) in [("Backspace", "Backward"), ("Delete", "Forward")] {
            let mut page = load(&format!("{html}{SCRIPT}"));
            run(
                &mut page,
                "t.focus(); const select=(a,b)=>t.isContentEditable ?
                getSelection().setBaseAndExtent(t.firstChild,b,t.firstChild,a) :
                t.setSelectionRange(a,b,'backward');select(6,8)",
            );
            press(&mut page, key, word);
            assert_eq!(run(&mut page, "t.value ?? t.textContent"), "hello rld");
            assert_eq!(
                run(&mut page, "take()"),
                format!("beforeinput deleteContent{direction},input deleteContent{direction}")
            );
            let offset = if key == "Backspace" { 9 } else { 0 };
            run(&mut page, &format!("select({offset},{offset})"));
            press(&mut page, key, word);
            assert_eq!(
                run(&mut page, "take()"),
                format!("beforeinput deleteWord{direction},input deleteWord{direction}")
            );
        }
    }
}

fn write(page: &mut Page, text: &str) {
    for letter in text.chars() {
        press(page, letter.encode_utf8(&mut [0; 4]), Modifiers::default());
    }
}

fn keys(page: &mut Page, names: &str) {
    names.split(' ').for_each(|name| press(page, name, Modifiers::default()));
}

fn drawn(page: &mut Page) -> Vec<u8> {
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    page.render(&mut pixels, WIDTH, HEIGHT, 1.0);
    pixels
}

fn is_dark(page: &mut Page, x: u32, y: u32) -> bool {
    drawn(page)[((y * WIDTH + x) * 4) as usize] < 128
}

fn choices(attributes: &str) -> Page {
    let mut page = load(&format!(
        "<form id=f><select name=dest id=q {attributes}>
         <option value=a>Alpha<option disabled selected value=d>Disabled
         <option hidden value=h>Hidden<optgroup hidden label=Old><option value=o>Old</optgroup>
         <optgroup disabled label=Pause><option value=x>First</optgroup>
         <option style='display:none' value=y>Yesterday
         <option value=b label=Boston>Other<option value=c>Canberra
         <option value=f>France<option value=g>Finland</select>
         <select id=other><option>One<option>Two</select></form>"
    ));
    run(
        &mut page,
        "let events=[]; q.oninput=()=>events.push('i'); q.onchange=()=>events.push('c');
         const state=()=>[Array.from(q.selectedOptions,x=>x.value).join(''),
                            new FormData(f).getAll('dest').join(''),events.splice(0).join('')].join('|');
         q.focus()",
    );
    page
}

#[test]
fn dropdown_keys_move_from_the_actual_choice_and_skip_unavailable_rows() {
    let mut page = choices("");
    for (key, expected) in [
        ("ArrowDown", "b|b|ic"),
        ("ArrowLeft", "a|a|ic"),
        ("Home", "a|a|"),
        ("End", "g|g|ic"),
        ("ArrowDown", "g|g|"),
        ("ArrowUp", "f|f|ic"),
    ] {
        keys(&mut page, key);
        assert_eq!(run(&mut page, "state()"), expected, "{key}");
    }
    run(&mut page, "q.selectedIndex=-1");
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "state()"), "||");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "state()"), "a|a|ic");
}

#[test]
fn dropdown_search_uses_labels_cycles_and_forgets_the_previous_field() {
    for attrs in ["", "size=4", "multiple"] {
        let mut page = choices(attrs);
        write(&mut page, "B");
        assert_eq!(run(&mut page, "state()"), "b|b|ic", "{attrs}");
        run(&mut page, "other.focus();q.focus()");
        write(&mut page, "fi");
        assert_eq!(run(&mut page, "state()"), "g|g|icic", "{attrs}");
        keys(&mut page, "Home");
        write(&mut page, "ff");
        assert_eq!(run(&mut page, "state()"), "g|g|icicic", "{attrs}");
        press(&mut page, "a", COMMAND);
        assert_eq!(run(&mut page, "state()"), "g|g|", "{attrs}");
        run(&mut page, "q.options[q.length-1].hidden=true; f.reset()");
        write(&mut page, "f");
        assert_eq!(run(&mut page, "state()"), "f|f|ic", "{attrs}");
    }
}

#[test]
fn select_typeahead_keeps_repeated_initials_when_a_word_continues() {
    for attrs in ["", "size=4", "multiple size=4"] {
        let mut page = load(&format!(
            "<select id=q {attrs}><option selected>Start<option>Alpha<option>Arizona
             <option label=Aarhus>Denmark</select>"
        ));
        run(
            &mut page,
            "const log = []; q.oninput = () => log.push('i'); q.onchange = () => log.push('c');
             const state = () => [q.value,log.splice(0).join('')].join(); q.focus()",
        );
        for (letter, expected) in
            [("A", "Alpha,ic"), ("a", "Arizona,ic"), ("r", "Denmark,ic"), ("h", "Denmark,")]
        {
            write(&mut page, letter);
            assert_eq!(run(&mut page, "state()"), expected, "{attrs}: {letter}");
        }
    }
}

#[test]
fn select_typeahead_cycles_over_live_options_without_consuming_shortcuts() {
    let mut page = load(
        "<select id=q><option>Start<option>Alpha<optgroup id=group disabled label=Cities>
         <option id=city value=city>Boston</optgroup><option>Arizona<option>Aachen</select>",
    );
    run(
        &mut page,
        "const log = []; q.onchange = () => log.push(q.value);
         q.onkeydown = e => {
             if (e.key === 'r') {
                 group.disabled = false;
                 city.label = 'Aarhus';
             }
         };
         q.focus()",
    );
    write(&mut page, "aa");
    for modifiers in [
        Modifiers { control: true, ..Modifiers::default() },
        Modifiers { meta: true, ..Modifiers::default() },
        Modifiers { alt: true, ..Modifiers::default() },
    ] {
        press(&mut page, "x", modifiers);
    }
    write(&mut page, "r");
    assert_eq!(run(&mut page, "log.join()"), "Alpha,Arizona,city");
    keys(&mut page, "Home");
    run(&mut page, "group.disabled = true; log.length = 0");
    write(&mut page, "aaaa");
    assert_eq!(run(&mut page, "log.join()"), "Alpha,Arizona,Aachen,Alpha");
}

#[test]
fn listbox_paging_and_scripted_choices_reset_the_search() {
    for attrs in ["", "size=4", "multiple size=4"] {
        let mut page = choices(attrs);
        run(&mut page, "q.value='b'");
        keys(&mut page, "PageDown");
        assert_eq!(run(&mut page, "state()"), "g|g|ic", "{attrs}");
        keys(&mut page, "PageUp");
        assert_eq!(run(&mut page, "state()"), "b|b|ic", "{attrs}");
        write(&mut page, "f");
        assert_eq!(run(&mut page, "state()"), "f|f|ic", "{attrs}");
        run(&mut page, "q.selectedIndex=0");
        write(&mut page, "ca");
        assert_eq!(run(&mut page, "state()"), "c|c|ic", "{attrs}");
        run(&mut page, "q.options[0].selected=true");
        write(&mut page, "b");
        assert_eq!(run(&mut page, "state()"), "b|b|ic", "{attrs}");
    }
}

#[test]
fn listbox_ranges_follow_the_moving_end_and_recheck_membership() {
    let mut page = choices("multiple size=3");
    run(&mut page, "q.value='b'");
    for (key, expected) in [
        ("ArrowUp", "ab|ab|ic"),
        ("ArrowDown", "b|b|ic"),
        ("ArrowDown", "bc|bc|ic"),
        ("End", "bcfg|bcfg|ic"),
        ("ArrowUp", "bcf|bcf|ic"),
    ] {
        press(&mut page, key, SHIFT);
        assert_eq!(run(&mut page, "state()"), expected, "{key}");
    }
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "state()"), "c|c|ic");
    run(&mut page, "q.value='a';q.querySelector('[value=b]').remove()");
    press(&mut page, "ArrowDown", SHIFT);
    assert_eq!(run(&mut page, "state()"), "ac|ac|ic");
}

#[test]
fn listbox_end_reveals_the_active_row_and_leaves_horizontal_arrows_alone() {
    let mut page = choices("size=2 style='height:40px;overflow:auto'");
    run(&mut page, "q.selectedIndex=-1");
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "state()"), "g|g|ic");
    assert_eq!(run(&mut page, "q.scrollTop>0 && document.activeElement===q"), "true");
    keys(&mut page, "ArrowLeft ArrowLeft");
    assert_eq!(run(&mut page, "state()"), "g|g|");
    keys(&mut page, "Home");
    assert_eq!(run(&mut page, "state()"), "a|a|ic");
}

#[test]
fn dropdown_default_actions_do_not_follow_a_redirected_or_canceled_key() {
    let mut page = choices("");
    run(&mut page, "q.onkeydown=e=>e.preventDefault()");
    keys(&mut page, "ArrowDown End b");
    assert_eq!(run(&mut page, "state()"), "d||");
    run(&mut page, "q.onkeydown=()=>other.focus()");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "state()+'|'+other.value"), "d|||One");
    run(&mut page, "q.focus();q.onkeydown=null;q.onkeypress=e=>e.preventDefault()");
    write(&mut page, "f");
    assert_eq!(run(&mut page, "state()"), "d||");
}

#[test]
fn radio_navigation_has_one_stop_even_if_the_checked_item_is_unavailable() {
    let mut page = load(
        "<input id=start><form id=f><input type=radio name=ship id=slow checked disabled>
         <input type=radio name=ship id=standard value=standard><button id=edit>Edit</button>
         <input type=radio name=ship id=hiddenChoice hidden>
         <input type=radio name=ship id=express value=express></form><input id=last>",
    );
    run(&mut page, "start.focus()");
    let focus = "document.activeElement.id";
    for expected in ["standard", "edit", "last"] {
        keys(&mut page, "Tab");
        assert_eq!(run(&mut page, focus), expected);
    }
    for expected in ["edit", "standard"] {
        press(&mut page, "Tab", SHIFT);
        assert_eq!(run(&mut page, focus), expected);
    }
    keys(&mut page, "ArrowRight");
    assert_eq!(
        run(&mut page, "[document.activeElement.id,slow.checked,new FormData(f).getAll('ship')].join()"),
        "express,false,express"
    );
    press(&mut page, "Tab", SHIFT);
    assert_eq!(run(&mut page, focus), "edit");
    keys(&mut page, "Tab ArrowDown");
    assert_eq!(run(&mut page, "document.activeElement === standard && standard.checked"), "true");
    run(&mut page, "standard.checked=false");
    keys(&mut page, "Tab Tab");
    assert_eq!(run(&mut page, focus), "last");
}

#[test]
fn radio_arrows_follow_live_direction_and_form_ownership() {
    let mut page = load(
        "<style>input { direction:rtl }</style>
         <input type=radio name=g form=f id=a checked>
         <form id=other><input type=radio name=g id=foreignChoice checked></form>
         <form id=f><input type=radio name=g disabled><input type=radio name=g id=b>
         <div inert><input type=radio name=g></div></form>
         <input type=radio name=g form=f id=c>",
    );
    run(&mut page, "a.focus()");
    let state = "[document.activeElement.id,document.activeElement.checked,foreignChoice.checked].join()";
    for (key, id) in
        [("ArrowRight", "c"), ("ArrowLeft", "a"), ("ArrowDown", "b"), ("ArrowUp", "a"), ("ArrowLeft", "b")]
    {
        keys(&mut page, key);
        assert_eq!(run(&mut page, state), format!("{id},true,true"), "{key}");
    }
    run(&mut page, "b.onkeydown = () => b.style.direction = 'ltr'");
    keys(&mut page, "ArrowRight");
    assert_eq!(run(&mut page, state), "c,true,true");
    for modifiers in [
        Modifiers { control: true, ..Modifiers::default() },
        Modifiers { meta: true, ..Modifiers::default() },
        Modifiers { alt: true, ..Modifiers::default() },
    ] {
        press(&mut page, "ArrowRight", modifiers);
        assert_eq!(run(&mut page, state), "c,true,true");
    }
}

#[test]
fn radio_arrows_do_not_click_a_lone_choice_or_follow_a_redirected_key() {
    let mut page = load(
        "<form id=f><input type=radio name=g id=a><input type=radio name=g disabled id=b></form>
         <form id=other><input type=radio name=g id=c><input type=radio name=g id=d></form>",
    );
    run(&mut page, "let clicks = []; onclick = e => clicks.push(e.target.id); a.focus()");
    let state = "[document.activeElement.id,a.checked,b.checked,c.checked,d.checked,clicks].join()";
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, state), "a,false,false,false,false,");
    run(&mut page, "a.onkeydown = () => c.focus()");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, state), "c,false,false,false,false,");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, state), "d,false,false,false,true,d");
    run(
        &mut page,
        "a.onkeydown = null; b.disabled = false;
         b.onfocus = () => b.setAttribute('form', 'other'); a.focus()",
    );
    keys(&mut page, "ArrowRight");
    assert_eq!(run(&mut page, state), "b,false,false,false,true,d");
}

#[test]
fn radio_arrows_reveal_the_choice_and_stop_when_focus_moves_elsewhere() {
    let mut page = load(
        "<input id=a type=radio name=g checked><input id=q>
         <input id=b type=radio name=g style='position:absolute;top:1250px'>",
    );
    run(&mut page, "a.focus(); b.onfocus=()=>q.focus()");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "document.activeElement===q && a.checked && !b.checked"), "true");
    run(&mut page, "b.onfocus=null; a.focus()");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "document.activeElement===b && b.checked && scrollY>900"), "true");
}

#[test]
fn radio_styles_follow_checked_choices_as_the_group_changes() {
    let mut page = load(
        "<style>input {opacity:1} input:indeterminate {opacity:0.3}</style>
         <form id=f><input type=radio id=a name=x checked><input type=radio id=b name=x>
         <input type=radio id=c name=y></form><input type=radio id=d name=x>",
    );
    let style = "[a,b,c,d].map(i=>getComputedStyle(i).opacity).join()";
    assert_eq!(run(&mut page, style), "1,1,0.3,0.3");
    run(&mut page, "a.name='y'");
    assert_eq!(run(&mut page, style), "1,0.3,1,0.3");
    run(&mut page, "a.name='x'; a.setAttribute('form','missing')");
    assert_eq!(run(&mut page, style), "1,0.3,0.3,1");
    run(&mut page, "a.removeAttribute('form'); a.checked=false");
    assert_eq!(run(&mut page, style), "0.3,0.3,0.3,0.3");
    run(&mut page, "f.reset()");
    assert_eq!(run(&mut page, style), "1,1,0.3,0.3");
}

#[test]
fn range_slider_overflow_follows_the_page_when_specified() {
    let mut page = load(
        "<input id=h type=range><input id=v type=range style='writing-mode:vertical-rl'>
         <input id=t><input id=c type=range style='overflow:hidden'>",
    );
    let styles = "[h,v,t,c].map(e=>getComputedStyle(e).overflow).join()";
    assert_eq!(run(&mut page, styles), "visible,visible,clip,hidden");
    run(&mut page, "v.style.overflow='clip';c.style.overflow='';h.type='text';t.type='range'");
    assert_eq!(run(&mut page, styles), "clip,clip,visible,visible");
}

#[test]
fn range_slider_centers_the_thumb_in_a_stretched_flex_item() {
    let mut page = load(
        "<div style='display:flex;height:200px'>
           <input id=q type=range style='flex:1'>
         </div>",
    );
    assert_eq!(page.element_rect("q"), Some([0.0, 0.0, 400.0, 200.0]));
    let pixels = drawn(&mut page);
    let red = |y: u32| pixels[((y * WIDTH + 200) * 4) as usize];
    assert_eq!(red(8), 255);
    assert!(red(94) < 255 && red(106) < 255);
}

#[test]
fn range_slider_stretches_to_grid_tracks_including_zero() {
    for appearance in ["auto", "none"] {
        for alignment in ["auto", "normal"] {
            let mut page = load(&format!(
                "<style>div{{display:inline-grid;place-items:stretch;grid:80px / 300px}}
                 input{{place-self:{alignment};appearance:{appearance}}}</style>
                 <div><input type=range id=q></div><br>
                 <div style='grid:0/0'><input type=range id=z></div>"
            ));
            let sizes = "[q,z].map(e=>[e.offsetWidth,e.offsetHeight]).join()";
            assert_eq!(run(&mut page, sizes), "300,80,0,0", "{appearance} {alignment}");
        }
    }
}

#[test]
fn controls_have_the_accent_color_of_the_page() {
    let mut page = load(
        "<style>body{accent-color:lime}input,progress{display:block;margin:0;width:20px;height:20px}</style>
         <input type=checkbox checked><progress value=1></progress><input type=checkbox>",
    );
    let image = drawn(&mut page);
    let pixel =
        |x: u32, y: u32| -> [u8; 3] { image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap() };
    assert_eq!([pixel(10, 2), pixel(10, 30)], [[0, 255, 0]; 2]);
    assert_ne!(pixel(10, 50), [0, 255, 0]);
}

#[test]
fn nothing_shines_through_the_accent_color() {
    let mut page = load(
        "<style>body{background:orange;margin:0}input{display:block;margin:0;width:20px;height:20px}</style>
         <input type=checkbox checked style='color-scheme:light;accent-color:#0000ff80'>
         <input type=checkbox checked style='color-scheme:dark;accent-color:#0000ff80'>
         <input type=checkbox checked style='color-scheme:light;accent-color:#ff000000'>",
    );
    let image = drawn(&mut page);
    let pixel =
        |x: u32, y: u32| -> [u8; 3] { image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap() };
    assert_eq!([pixel(10, 2), pixel(10, 22), pixel(10, 42)], [[127, 127, 255], [9, 9, 137], [255; 3]]);
}

#[test]
fn progress_and_meter_show_their_value_and_follow_the_page() {
    let mut page = load(
        "<style>progress,meter{display:block;width:100px;height:20px}</style>
         <progress id=p value=.5>half</progress><meter id=m value=.25>a quarter</meter>",
    );
    assert_eq!(page.element_rect("p"), Some([0.0, 0.0, 100.0, 20.0]));
    let pixel = |image: &[u8], x: u32, y: u32| -> [u8; 3] {
        image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap()
    };
    let first = drawn(&mut page);
    let (accent, rail) = (pixel(&first, 20, 10), pixel(&first, 80, 10));
    assert!(accent[2] > accent[0] && rail != [255; 3] && rail != accent);
    // Native bars are thinner than their box.
    assert_eq!(pixel(&first, 20, 2), [255; 3]);
    assert!(pixel(&first, 15, 30)[1] > 100 && pixel(&first, 15, 30)[0] < 50);
    assert_eq!(pixel(&first, 40, 30), rail);
    run(&mut page, "p.value=1; m.setAttribute('value', '.5')");
    let moved = drawn(&mut page);
    assert_eq!((pixel(&moved, 80, 10), pixel(&moved, 40, 30)), (accent, pixel(&first, 15, 30)));
    run(&mut page, "p.value=.5; p.dir='rtl'");
    let turned = drawn(&mut page);
    assert_eq!((pixel(&turned, 20, 10), pixel(&turned, 80, 10)), (rail, accent));
    // Any background or border of the page takes the native look away.
    run(&mut page, "p.dir='ltr'; p.style.backgroundColor=getComputedStyle(p).backgroundColor");
    let plain = drawn(&mut page);
    assert_eq!((pixel(&plain, 20, 2), pixel(&plain, 80, 2)), (accent, rail));
    assert_eq!(run(&mut page, "getComputedStyle(p).appearance"), "auto");
    run(&mut page, "p.removeAttribute('style'); p.style.appearance='none'");
    assert_eq!(drawn(&mut page), plain);
    run(&mut page, "p.style.backgroundColor='#334455'");
    assert_eq!(pixel(&drawn(&mut page), 80, 10), [51, 68, 85]);
    // The usual size, also of lines that run down.
    let mut page = load(
        "<style>body{font-size:20px}</style><progress id=p style='writing-mode:vertical-rl'></progress><meter id=m></meter>",
    );
    let size = "[p.offsetWidth,p.offsetHeight,m.offsetWidth,m.offsetHeight].join()";
    assert_eq!(run(&mut page, size), "20,200,100,20");
}

#[test]
fn range_slider_native_paint_moves_with_the_value_and_respects_appearance() {
    let mut page = load("<input type=range id=q style='display:block'>");
    assert_eq!(page.element_rect("q"), Some([0.0, 0.0, 130.0, 16.0]));
    let pixel = |image: &[u8], x: u32, y: u32| -> [u8; 3] {
        image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap()
    };
    let first = drawn(&mut page);
    let accent = pixel(&first, 65, 2);
    assert!(accent[2] > accent[0]);
    assert_eq!(pixel(&first, 24, 8), accent);
    assert_ne!(pixel(&first, 100, 8), [255; 3]);
    assert_ne!(pixel(&first, 100, 8), accent);
    assert_eq!(pixel(&first, 122, 2), [255; 3]);
    page.click(129.0, 8.0);
    assert_eq!(run(&mut page, "q.value"), "100");
    let moved = drawn(&mut page);
    assert_eq!(pixel(&moved, 122, 2), accent);
    assert_eq!(pixel(&moved, 100, 8), accent);
    assert_eq!(pixel(&moved, 65, 2), [255; 3]);
    run(&mut page, "q.disabled=true");
    let disabled = drawn(&mut page);
    assert_ne!(pixel(&disabled, 122, 2), accent);
    assert_ne!(pixel(&disabled, 122, 2), [255; 3]);
    run(&mut page, "q.disabled=false; q.style.appearance='none'; q.style.background='#334455'");
    let custom = drawn(&mut page);
    // The track is that of the page, but the thumb has a look of its own.
    for x in [8, 65, 105] {
        assert_eq!(pixel(&custom, x, 8), [51, 68, 85]);
    }
    assert_eq!(pixel(&custom, 122, 8), accent);
    // It still takes up 16 of the 130 pixels, so its center goes from 8 to 122.
    page.click(36.5, 8.0);
    assert_eq!(run(&mut page, "q.value"), "25");
    for width in [390.0, 1024.0] {
        page.resize(width, HEIGHT as f32);
        assert_eq!(
            run(&mut page, "document.documentElement.scrollWidth - document.documentElement.clientWidth"),
            "0"
        );
    }
}

/// A hundred pixels of travel between x=8 and x=108.
fn slider(attributes: &str) -> Page {
    let mut page = load(&format!(
        "<form id=f><input id=q name=volume type=range style='display:block;width:116px' {attributes}>
         </form><div>Selected text</div>"
    ));
    run(
        &mut page,
        "let events=[]; const take=()=>events.splice(0).join();
         for(const type of ['input','change']) f.addEventListener(type, e=>{
           if(e.target!==q || !e.isTrusted || e.cancelable || e.composed!==(type==='input'))
             events.push('bad');
           events.push(type[0]+q.value);
         })",
    );
    page
}

#[test]
fn range_slider_thumb_and_track_drags_after_text_selection_commit_once() {
    let mut page = slider("");
    assert_eq!(run(&mut page, "f.offsetHeight"), "16");
    let none = Modifiers::default();
    page.mouse_pressed(1.0, 31.0, 0, none);
    page.mouse_moved(95.0, 31.0, none);
    page.mouse_released(95.0, 31.0, 0, none);
    assert_eq!(run(&mut page, "getSelection().isCollapsed"), "false");
    run(&mut page, "document.addEventListener('selectstart',()=>events.push('selection'))");
    // Grab the thumb four pixels off center. Pressing must not move it.
    page.mouse_pressed(62.0, 8.0, 0, none);
    assert_eq!(run(&mut page, "[document.activeElement.id,q.value,take()].join()"), "q,50,");
    page.mouse_moved(92.0, 31.0, none);
    page.mouse_moved(92.0, 36.0, none);
    assert_eq!(run(&mut page, "take()"), "i80");
    page.mouse_released(92.0, 36.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "c80");

    run(&mut page, "getSelection().selectAllChildren(document.body)");
    page.mouse_pressed(28.0, 8.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "i20");
    page.mouse_moved(48.0, 8.0, none);
    page.mouse_moved(320.0, 45.0, none);
    assert_eq!(run(&mut page, "take()"), "i40,i100");
    page.mouse_released(320.0, 45.0, 0, none);
    page.mouse_moved(10.0, 8.0, none);
    assert_eq!(run(&mut page, "[new FormData(f).get('volume'),take()].join()"), "100,c100");
}

#[test]
fn range_slider_only_commits_a_net_change_from_the_primary_button() {
    let mut page = slider("");
    let none = Modifiers::default();
    for button in [1, 2] {
        page.mouse_pressed(8.0, 8.0, button, none);
        page.mouse_moved(108.0, 8.0, none);
        page.mouse_released(108.0, 8.0, button, none);
    }
    page.click(58.0, 8.0);
    assert_eq!(run(&mut page, "q.click(); [q.value,take()].join()"), "50,");
    page.mouse_pressed(58.0, 8.0, 0, none);
    page.mouse_moved(8.0, 8.0, none);
    page.mouse_moved(58.0, 8.0, none);
    page.mouse_released(58.0, 8.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "i0,i50");
    page.mouse_pressed(58.0, 8.0, 0, none);
    page.mouse_released(-40.0, 50.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "i0,c0");
    run(&mut page, "q.addEventListener('click',()=>events.push('click'))");
    page.click(78.0, 8.0);
    assert_eq!(run(&mut page, "q.blur(); take()"), "i70,c70,click");
}

#[test]
fn range_slider_continuous_drag_returns_to_the_exact_grab_value() {
    let mut page = slider("min=-1 max=1 step=any value=0.1");
    let none = Modifiers::default();
    page.mouse_pressed(66.0, 8.0, 0, none);
    page.mouse_moved(66.0, 37.0, none);
    assert_eq!(run(&mut page, "take()"), "");
    page.mouse_moved(135.0, 37.0, none);
    page.mouse_moved(66.0, 8.0, none);
    page.mouse_released(66.0, 8.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "i1,i0.1");
}

#[test]
fn range_drag_uses_live_bounds_when_returning_to_the_grab_position() {
    let mut page = slider("value=50");
    let none = Modifiers::default();
    run(&mut page, "q.addEventListener('input',()=>q.max='200',{once:true})");
    page.mouse_pressed(58.0, 8.0, 0, none);
    page.mouse_moved(88.0, 8.0, none);
    page.mouse_moved(58.0, 8.0, none);
    page.mouse_released(58.0, 8.0, 0, none);
    assert_eq!(run(&mut page, "take()"), "i80,i100,c100");
}

#[test]
fn range_drag_does_not_resume_after_a_listener_temporarily_disables_the_control() {
    for action in ["q.disabled=true; q.disabled=false", "group.disabled=true; group.disabled=false"] {
        let mut page = slider("");
        let setup = format!(
            "const group=document.createElement('fieldset'); group.style.display='contents';
             f.appendChild(group); group.appendChild(q);
             q.addEventListener('input',()=>{{{action}}},{{once:true}})"
        );
        run(&mut page, &setup);
        let none = Modifiers::default();
        page.mouse_pressed(58.0, 8.0, 0, none);
        page.mouse_moved(88.0, 8.0, none);
        page.mouse_moved(108.0, 8.0, none);
        page.mouse_released(108.0, 8.0, 0, none);
        assert_eq!(run(&mut page, "[q.value,take()].join()"), "80,i80", "{action}");
        run(&mut page, "q.focus()");
        keys(&mut page, "ArrowRight");
        assert_eq!(run(&mut page, "take()"), "i81,c81");
    }
}

#[test]
fn range_keys_recheck_bounds_and_focus_after_callbacks() {
    let mut page = slider("value=50");
    run(
        &mut page,
        "q.focus(); q.addEventListener('input',()=>q.max='50',{once:true});
         q.addEventListener('change',()=>{q.step='5'; q.max='60'},{once:true})",
    );
    keys(&mut page, "ArrowRight");
    assert_eq!(run(&mut page, "[q.value,take()].join()"), "50,i50");
    keys(&mut page, "ArrowLeft ArrowRight");
    assert_eq!(run(&mut page, "take()"), "i49,c50,i55,c55");
    run(&mut page, "q.addEventListener('keydown',()=>{q.blur();q.focus()},{once:true})");
    keys(&mut page, "ArrowRight");
    assert_eq!(run(&mut page, "[q.value,take()].join()"), "55,");
    run(&mut page, "q.addEventListener('input',()=>{q.blur();q.focus()},{once:true})");
    keys(&mut page, "ArrowRight");
    assert_eq!(run(&mut page, "take()"), "i60");
}

#[test]
fn range_page_keys_round_decimal_half_steps_without_rounding_up_nearby_values() {
    for (max, expected) in [("0.7", "0.08"), ("0.699999", "0.06")] {
        let mut page = slider(&format!("min=0 max={max} step=0.02 value=0"));
        run(&mut page, "q.focus()");
        keys(&mut page, "PageUp PageDown");
        assert_eq!(run(&mut page, "take()"), format!("i{expected},c{expected},i0,c0"));
    }
}

#[test]
fn range_slider_keys_respect_decimal_steps_bounds_direction_and_disabled_state() {
    let mut page = slider("min=-2 max=0.95 step=0.1 value=0.8");
    run(&mut page, "q.focus()");
    for (key, expected) in [
        ("ArrowRight", "i0.9,c0.9"),
        ("ArrowUp", ""),
        ("Home", "i-2,c-2"),
        ("ArrowLeft", ""),
        ("ArrowUp", "i-1.9,c-1.9"),
        ("PageUp", "i-1.6,c-1.6"),
        ("PageDown", "i-1.9,c-1.9"),
        ("End", "i0.9,c0.9"),
        ("ArrowDown", "i0.8,c0.8"),
    ] {
        assert!(!page.key_pressed(&Key { key: key.into(), ..Key::default() }), "{key}");
        assert_eq!(run(&mut page, "take()"), expected, "{key}");
    }
    run(&mut page, "q.min='0'; q.max='1'; q.step='any'; q.value='0.475'; q.dir='rtl'");
    keys(&mut page, "ArrowRight ArrowLeft ArrowUp");
    assert_eq!(run(&mut page, "take()"), "i0.465,c0.465,i0.475,c0.475,i0.485,c0.485");
    page.click(33.0, 8.0);
    assert_eq!(run(&mut page, "take()"), "i0.75,c0.75");
    run(&mut page, "q.disabled=true");
    assert!(page.key_pressed(&Key { key: "ArrowDown".into(), ..Key::default() }));
    keys(&mut page, "Home End");
    page.click(8.0, 8.0);
    assert_eq!(run(&mut page, "[q.value,take()].join()"), "0.75,");
}

#[test]
fn range_slider_vertical_and_transformed_axes_follow_the_painted_track() {
    let mut page = load(
        "<input id=q type=range dir=rtl
         style='display:block;writing-mode:vertical-lr;inline-size:116px;
                transform-origin:0 0;transform:scale(2)'>",
    );
    assert_eq!(page.element_rect("q"), Some([0.0, 0.0, 32.0, 232.0]));
    page.click(16.0, 66.0);
    assert_eq!(run(&mut page, "q.value"), "75");
    assert!(is_dark(&mut page, 4, 66));
    assert!(!is_dark(&mut page, 4, 116));
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "q.value"), "76");
    run(&mut page, "q.dir='ltr'");
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "q.value"), "75");
    page.click(16.0, 66.0);
    assert_eq!(run(&mut page, "q.value"), "25");
}

#[test]
fn range_slider_uses_the_scrolled_content_box_for_paint_and_clicks() {
    let mut page = load(
        "<div id=box style='width:200px;height:60px;overflow:auto'>
           <div style='height:300px;padding:100px 0 0 20px'>
             <input type=range id=q value=25
                    style='display:block;width:140px;height:40px;border:2px solid black;padding:10px'>
           </div>
         </div>",
    );
    run(&mut page, "box.scrollTop=90");
    assert_eq!(page.element_rect("q"), Some([20.0, 10.0, 140.0, 40.0]));
    // The content starts at x=32. The thumb center moves from x=40 to x=140.
    assert!(is_dark(&mut page, 65, 24));
    assert!(!is_dark(&mut page, 115, 24));
    page.click(115.0, 30.0);
    assert_eq!(run(&mut page, "q.value"), "75");
    assert!(!is_dark(&mut page, 65, 24));
    assert!(is_dark(&mut page, 115, 24));
}

#[test]
fn range_slider_canceled_down_move_and_key_defaults_leave_the_value_alone() {
    let mut page = slider("");
    let none = Modifiers::default();
    for event in ["pointerdown", "mousedown"] {
        run(&mut page, &format!("q.addEventListener('{event}',e=>e.preventDefault(),{{once:true}})"));
        page.mouse_pressed(8.0, 8.0, 0, none);
        page.mouse_moved(108.0, 8.0, none);
        page.mouse_released(108.0, 8.0, 0, none);
    }
    run(&mut page, "q.onmousemove=e=>e.preventDefault(); q.onkeydown=e=>e.preventDefault()");
    page.mouse_pressed(58.0, 8.0, 0, none);
    page.mouse_moved(88.0, 8.0, none);
    page.mouse_released(88.0, 8.0, 0, none);
    keys(&mut page, "ArrowUp End");
    assert_eq!(run(&mut page, "[q.value,take()].join()"), "50,");
}

#[test]
fn range_slider_listeners_can_redirect_focus_reset_disable_or_remove_the_control() {
    let mut page = slider("");
    run(
        &mut page,
        "let other=document.createElement('input'); other.type='range'; document.body.append(other);
         q.focus(); q.onkeydown=()=>other.focus()",
    );
    keys(&mut page, "End");
    assert_eq!(run(&mut page, "[q.value,other.value,take()].join()"), "50,50,");
    let none = Modifiers::default();
    for script in ["f.reset()", "q.disabled=true", "other.focus()", "q.blur(); q.focus()", "q.remove()"] {
        run(&mut page, "q.disabled=false; q.value='50'");
        page.mouse_pressed(58.0, 8.0, 0, none);
        run(&mut page, script);
        page.mouse_moved(108.0, 8.0, none);
        page.mouse_released(108.0, 8.0, 0, none);
        assert_eq!(run(&mut page, "take()"), "", "{script}");
    }
}

#[test]
fn number_stepper_follows_direction_bounds_and_cancelation() {
    let mut page = load(
        "<input id=n type=number min=0 max=2 value=1 style='box-sizing:border-box;width:120px;height:32px'>",
    );
    run(
        &mut page,
        "let log=[]; for(const name of ['beforeinput','input','change'])
        n.addEventListener(name,e=>log.push(e.type+':'+n.value))",
    );
    page.click(110.0, 8.0);
    page.click(110.0, 8.0);
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:1,input:2,change:2");
    page.click(110.0, 24.0);
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:2,input:1,change:1");
    run(&mut page, "n.onbeforeinput=e=>e.preventDefault()");
    page.click(110.0, 8.0);
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:1");
    run(&mut page, "n.onbeforeinput=null;n.dir='rtl'");
    page.click(10.0, 24.0);
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:1,input:0,change:0");
    for script in
        ["n.readOnly=true", "n.readOnly=false;n.disabled=true", "n.disabled=false;n.style.appearance='none'"]
    {
        run(&mut page, script);
        page.click(10.0, 8.0);
        assert_eq!(run(&mut page, "n.value+':'+log.length"), "0:0");
    }
}

#[test]
fn keyboard_number_steps_commit_each_change_without_repeating_on_exit() {
    let mut page = load(
        "<form id=f><input id=n name=amount type=number min=-2 max=0.95 step=0.1 value=0.8>
         <input id=after></form>",
    );
    run(
        &mut page,
        "let steps=[], changes=[]; n.oninput = () => steps.push(n.value);
         n.onchange = () => changes.push(n.value); n.focus()",
    );
    keys(&mut page, "ArrowUp ArrowUp ArrowDown ArrowDown");
    assert_eq!(run(&mut page, "steps.join()"), "0.9,0.8,0.7");
    assert_eq!(run(&mut page, "changes.join()"), "0.9,0.8,0.7");
    keys(&mut page, "Tab");
    assert_eq!(
        run(&mut page, "[changes.join(),new FormData(f).get('amount'),document.activeElement.id].join()"),
        "0.9,0.8,0.7,0.7,after"
    );
    run(&mut page, "n.value='-1.95'; n.focus()");
    keys(&mut page, "ArrowDown ArrowDown");
    assert_eq!(run(&mut page, "n.value"), "-2");
    run(&mut page, "n.step='any'; n.value='-1.25'");
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "n.value"), "-0.25");
}

#[test]
fn number_step_change_follows_input_even_when_focus_moves() {
    let mut page = load("<input id=n type=number><input id=q>");
    run(
        &mut page,
        "let log=[]; n.focus();
        for(const name of ['beforeinput','input','change'])
            n.addEventListener(name,e=>log.push(e.type+':'+n.value));
        n.oninput=()=>q.focus()",
    );
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:,input:1,change:1");
    run(&mut page, "n.oninput=null; n.focus(); n.onchange=()=>q.focus()");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "log.splice(0).join()"), "beforeinput:1,input:0,change:0");
    run(&mut page, "n.focus();n.onbeforeinput=e=>e.preventDefault()");
    keys(&mut page, "ArrowUp Tab");
    assert_eq!(run(&mut page, "log.join()"), "beforeinput:0");
}

#[test]
fn keyboard_number_steps_stop_when_the_page_cancels_redirects_or_locks_them() {
    let mut page = load("<input id=n type=number value=42><input id=q>");
    run(&mut page, "let count=0; n.oninput=()=>count++; n.focus(); n.onkeydown=e=>e.preventDefault()");
    keys(&mut page, "ArrowDown");
    run(&mut page, "n.onkeydown=null; n.onbeforeinput=e=>e.preventDefault()");
    keys(&mut page, "ArrowUp");
    run(&mut page, "n.onbeforeinput=()=>q.focus()");
    keys(&mut page, "ArrowUp");
    assert_eq!(run(&mut page, "document.activeElement.id"), "q");
    run(&mut page, "n.focus(); n.onbeforeinput=()=>{ n.readOnly=true }");
    keys(&mut page, "ArrowUp ArrowDown");
    run(&mut page, "n.readOnly=false; n.onbeforeinput=null");
    press(&mut page, "ArrowUp", COMMAND);
    run(&mut page, "n.disabled=true");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "[n.value,count].join()"), "42,0");
}

#[test]
fn number_fields_keep_amounts_and_only_submit_complete_values() {
    let mut page = load(
        "<form id=f><input type=number id=n name=amount step=0.01 minlength=12 maxlength=1 required></form>",
    );
    run(
        &mut page,
        "let sent = [], invalid = 0;
         n.oninvalid = () => invalid++;
         f.onsubmit = e => { e.preventDefault(); sent.push(new FormData(f).get('amount')) };
         n.focus()",
    );
    let info = "[n.value,n.valueAsNumber,n.validity.badInput,n.validity.valueMissing,
                 new FormData(f).get('amount'),sent.join(),invalid].join('|')";
    write(&mut page, "-12.");
    assert_eq!(run(&mut page, info), "-12|-12|false|false|-12||0");
    write(&mut page, "50");
    assert_eq!(run(&mut page, info), "-12.50|-12.5|false|false|-12.50||0");
    assert_eq!(run(&mut page, "n.validity.valid && n.selectionStart === null"), "true");
    keys(&mut page, "e Enter");
    assert_eq!(run(&mut page, info), "|NaN|true|true|||1");
    assert_eq!(run(&mut page, "n.validationMessage"), "Please enter a number.");
    keys(&mut page, "Backspace Enter");
    assert_eq!(run(&mut page, info), "-12.50|-12.5|false|false|-12.50|-12.50|1");
}

#[test]
fn number_exponents_and_signs_survive_middle_edits() {
    let mut page = load("<input type=number step=any id=n>");
    run(&mut page, "let edits = 0; n.oninput = () => edits++; n.focus()");
    write(&mut page, "1e+1");
    keys(&mut page, "ArrowLeft ArrowLeft - + . e");
    assert_eq!(run(&mut page, "[n.value,n.valueAsNumber,edits].join()"), "1e+1,10,4");
    keys(&mut page, "Home - - End 2");
    assert_eq!(run(&mut page, "n.value"), "-1e+12");
    keys(&mut page, "Home ArrowRight ArrowRight Delete");
    assert_eq!(run(&mut page, "n.validity.badInput"), "true");
    keys(&mut page, "E");
    assert_eq!(run(&mut page, "n.value"), "-1E+12");
    page.select_all();
    write(&mut page, "1e-3");
    assert_eq!(run(&mut page, "n.valueAsNumber"), "0.001");
    page.select_all();
    write(&mut page, "-.25");
    assert_eq!(run(&mut page, "n.valueAsNumber"), "-0.25");
    page.select_all();
    write(&mut page, "+1e-3");
    keys(&mut page, "Home ArrowRight Delete Delete");
    assert_eq!(run(&mut page, "n.validity.badInput && !n.value"), "true");
    page.select_all();
    write(&mut page, "1e400");
    assert_eq!(run(&mut page, "n.validity.badInput && !n.value"), "true");
}

#[test]
fn number_edits_keep_the_displayed_digits_for_pointer_and_clipboard() {
    let mut page = load(
        "<input id=n type=number step=any value=bad placeholder=Amount
         style='display:block;width:190px;height:30px;font:inherit;border:0'>",
    );
    assert_eq!(run(&mut page, "n.matches(':placeholder-shown') && !n.validity.badInput"), "true");
    run(&mut page, "n.focus()");
    write(&mut page, "123e");
    assert_eq!(run(&mut page, "!n.matches(':placeholder-shown') && n.validity.badInput"), "true");
    page.click(13.0, 12.0);
    keys(&mut page, "9 End - 2");
    assert_eq!(run(&mut page, "n.value"), "1923e-2");
    keys(&mut page, "Backspace");
    page.select_all();
    assert_eq!(page.copy(true).unwrap().text, "1923e-");
    assert_eq!(run(&mut page, "n.matches(':placeholder-shown') && !n.validity.badInput"), "true");
    page.paste(&Clip::from("-78.00".to_owned()));
    page.select_all();
    page.paste(&Clip::from("12,34x".to_owned()));
    assert_eq!(run(&mut page, "n.value"), "-78.00");
    page.paste(&Clip::from("3.5e-2".to_owned()));
    assert_eq!(run(&mut page, "n.valueAsNumber"), "0.035");
}

#[test]
fn number_reset_clone_type_and_script_writes_discard_unfinished_edits() {
    let mut page = load("<form id=f><input id=n type=number value=42 step=any></form>");
    run(&mut page, "n.focus(); n.select()");
    write(&mut page, "1.e");
    assert_eq!(run(&mut page, "n.validity.badInput && !n.cloneNode().validity.badInput"), "true");
    run(&mut page, "n.value = '1.'");
    assert_eq!(run(&mut page, "n.value === '' && !n.validity.badInput"), "true");
    write(&mut page, "-");
    run(&mut page, "n.value = ''");
    write(&mut page, "7.");
    assert_eq!(run(&mut page, "n.value === '7' && n.cloneNode().value === '7'"), "true");
    keys(&mut page, "e");
    assert_eq!(run(&mut page, "n.type = 'text'; n.value"), "");
    run(&mut page, "n.type = 'number'; n.value = '3e'; n.focus()");
    assert_eq!(run(&mut page, "n.value === '' && !n.validity.badInput"), "true");
    write(&mut page, "8e");
    assert_eq!(run(&mut page, "f.reset(); n.value === '42' && !n.validity.badInput"), "true");
    keys(&mut page, "End 1");
    assert_eq!(run(&mut page, "n.value"), "421");
}

#[test]
fn number_composition_can_finish_a_fraction_and_beforeinput_can_replace_it() {
    let mut page = load("<input type=number id=n step=any>");
    run(&mut page, "n.focus()");
    write(&mut page, "-0.");
    page.compose("7", None, false);
    page.compose("75", None, true);
    assert_eq!(run(&mut page, "n.value"), "-0.75");
    page.compose("garbage", None, true);
    assert_eq!(run(&mut page, "n.value"), "-0.75");
    run(&mut page, "n.onbeforeinput = e => e.preventDefault()");
    keys(&mut page, "8 Delete Backspace");
    assert_eq!(run(&mut page, "n.value"), "-0.75");
    run(&mut page, "n.onbeforeinput = () => { n.value = '24' }");
    keys(&mut page, "2");
    assert_eq!(run(&mut page, "n.value"), "24");
}

#[test]
fn date_highlight_tracks_the_shown_part_at_different_window_widths() {
    let mut page =
        load("<input type=date id=d style='display:block;width:190px;height:30px;font:inherit;border:0'>");
    for width in [390, 1024] {
        page.resize(width as f32, HEIGHT as f32);
        run(&mut page, "d.focus()");
        keys(&mut page, "Home");
        let mut paints = Vec::new();
        for _ in 0..3 {
            let mut pixels = vec![0; (width * HEIGHT * 4) as usize];
            page.render(&mut pixels, width, HEIGHT, 1.0);
            paints.push(pixels);
            keys(&mut page, "ArrowRight");
        }
        let different = |a: usize, b: usize, from: u32, to: u32| {
            (0..30).any(|y| {
                (from..to).any(|x| {
                    let at = ((y * width + x) * 4) as usize;
                    paints[a][at..at + 3] != paints[b][at..at + 3]
                })
            })
        };
        assert!(different(0, 1, 0, 22));
        assert!(different(1, 2, 38, 55));
        assert!(different(0, 2, 78, 110));
        assert!(!different(0, 1, 130, 188));
        assert_eq!(
            run(&mut page, "document.documentElement.scrollWidth - document.documentElement.clientWidth"),
            "0"
        );
    }
}

#[test]
fn date_composition_and_drag_use_the_chosen_part() {
    let mut page = load(
        "<input id=d type=date value=2024-07-23 style='display:block;width:190px;height:30px;font:inherit;border:0'>",
    );
    page.mouse_pressed(12.0, 12.0, 0, Modifiers::default());
    page.mouse_moved(48.0, 12.0, Modifiers::default());
    page.mouse_released(48.0, 12.0, 0, Modifiers::default());
    assert_eq!(page.copy(false).unwrap().text, "23");
    page.compose("1", None, false);
    assert_eq!(run(&mut page, "d.value"), "2024-07-23");
    page.compose("17", None, true);
    assert_eq!(run(&mut page, "d.value"), "2024-07-17");
}

#[test]
fn date_segments_keep_partial_input_private_and_commit_a_real_date() {
    let mut page = load(
        "<form id=f><input id=before><input id=d type=date name=delivery required>
         <input id=after></form>",
    );
    run(&mut page, "let changes = []; d.onchange = () => changes.push(d.value); before.focus()");
    keys(&mut page, "Tab 4 Tab 9");
    let info = "[document.activeElement.id,d.value,d.validity.badInput,d.validity.valueMissing,
                 new FormData(f).get('delivery'),changes.join()].join('|')";
    assert_eq!(run(&mut page, info), "d||true|true||");
    assert_eq!(run(&mut page, "d.validationMessage"), "Please enter a valid date.");
    keys(&mut page, "Tab 2 0 2 7 Tab");
    assert_eq!(run(&mut page, info), "after|2027-04-09|false|false|2027-04-09|2027-04-09");
    assert_eq!(run(&mut page, "d.matches(':user-valid') && d.selectionStart === null"), "true");
    run(&mut page, "d.focus()");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "d.value === '' && d.matches(':user-invalid')"), "true");
    keys(&mut page, "1 2 Tab Tab Tab");
    assert_eq!(run(&mut page, info), "after|2027-12-09|false|false|2027-12-09|2027-04-09,2027-12-09");
}

#[test]
fn a_date_can_be_corrected_and_submitted_without_leaving_the_field() {
    let mut page =
        load("<form id=f><input type=date id=d name=when min=2020-01-01><button id=go>Go</button></form>");
    run(
        &mut page,
        "let sent = [], rejected = 0; d.oninvalid = () => rejected++;
         f.onsubmit = e => { e.preventDefault(); if (e.submitter === go) sent.push(new FormData(f).get('when')) };
         d.focus()",
    );
    write(&mut page, "02/29/2023");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "d.validity.badInput && !d.value && !sent.length && rejected === 1"), "true");
    keys(&mut page, "End 2 0 2 4 Enter");
    assert_eq!(run(&mut page, "sent.join()"), "2024-02-29");
    keys(&mut page, "ArrowLeft ArrowDown ArrowRight ArrowUp");
    assert_eq!(run(&mut page, "d.value"), "2025-02-28");
    keys(&mut page, "Home Delete");
    assert_eq!(run(&mut page, "d.validity.badInput && d.value === ''"), "true");
    keys(&mut page, "3");
    assert_eq!(run(&mut page, "d.value"), "2025-03-28");
}

#[test]
fn backward_date_traversal_and_clicks_choose_the_visible_part() {
    let mut page = load(
        "<input id=before><input id=d type=date value=2022-03-21
          style='display:block;position:absolute;top:40px;left:0;width:220px;height:30px;font:inherit;border:0'>
         <input id=after>",
    );
    run(&mut page, "after.focus()");
    press(&mut page, "Tab", SHIFT);
    write(&mut page, "2026");
    press(&mut page, "Tab", SHIFT);
    write(&mut page, "13");
    press(&mut page, "Tab", SHIFT);
    write(&mut page, "11");
    press(&mut page, "Tab", SHIFT);
    assert_eq!(run(&mut page, "[document.activeElement.id,d.value].join()"), "before,2026-11-13");
    page.click(47.0, 53.0);
    write(&mut page, "18");
    assert_eq!(run(&mut page, "d.value"), "2026-11-18");
    page.click(97.0, 53.0);
    write(&mut page, "0008");
    assert_eq!(run(&mut page, "d.value"), "0008-11-18");
}

#[test]
fn date_fields_respect_cancellation_locks_and_script_changes() {
    let mut page = load("<form id=f><input type=date id=d value=2025-06-03><input id=q></form>");
    run(&mut page, "d.focus(); d.onkeydown = e => e.preventDefault()");
    keys(&mut page, "Tab 2 Backspace");
    run(&mut page, "d.onkeydown = null; d.onbeforeinput = e => e.preventDefault()");
    keys(&mut page, "2 Delete");
    assert_eq!(run(&mut page, "d.value"), "2025-06-03");
    run(&mut page, "d.onbeforeinput = () => { d.readOnly = true }");
    keys(&mut page, "4 Delete ArrowUp");
    run(&mut page, "d.readOnly = false; d.onbeforeinput = () => q.focus()");
    keys(&mut page, "5");
    assert_eq!(run(&mut page, "d.value"), "2025-06-03");
    run(&mut page, "d.focus(); d.onbeforeinput = () => { d.value = '2030-12-24' }");
    keys(&mut page, "4");
    assert_eq!(run(&mut page, "d.value"), "2030-12-24");
    run(&mut page, "d.onbeforeinput = null; d.disabled = true");
    keys(&mut page, "Delete 7 Tab");
    assert_eq!(run(&mut page, "[document.activeElement.id,d.value].join()"), "q,2030-12-24");
}

#[test]
fn a_partial_date_does_not_survive_reset_script_replacement_or_a_type_change() {
    let mut page = load("<form id=f><input type=date id=d value=2026-08-17></form>");
    run(&mut page, "d.focus()");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "d.validity.badInput && !d.cloneNode().validity.badInput"), "true");
    assert_eq!(run(&mut page, "f.reset(); d.value"), "2026-08-17");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "d.value = ''; d.validity.badInput"), "false");
    write(&mut page, "10");
    run(&mut page, "d.type = 'text'; d.type = 'date'");
    assert_eq!(run(&mut page, "d.validity.badInput"), "false");
    keys(&mut page, "Tab 3 Tab 2 0 2 6");
    assert_eq!(run(&mut page, "d.value"), "");
}

#[test]
fn pasted_dates_and_whole_date_cut_use_the_iso_value() {
    let mut page = load("<input type=date id=d>");
    run(&mut page, "d.focus()");
    page.paste(&Clip::from("2024-02-29".to_owned()));
    page.paste(&Clip::from("2025-02-29".to_owned()));
    assert_eq!(run(&mut page, "d.value"), "2024-02-29");
    run(&mut page, "d.select()");
    assert_eq!(page.copy(false).unwrap().text, "2024-02-29");
    keys(&mut page, "Home");
    run(&mut page, "document.execCommand('selectAll')");
    assert_eq!(page.copy(false).unwrap().text, "2024-02-29");
    page.select_all();
    assert_eq!(page.copy(true).unwrap().text, "2024-02-29");
    assert_eq!(run(&mut page, "d.value === '' && !d.validity.badInput"), "true");
    write(&mut page, "05132030");
    assert_eq!(run(&mut page, "d.value"), "2030-05-13");
}

#[test]
fn email_edits_preserve_visible_spaces_and_copy_while_submitting_ascii() {
    let mut page = load("<form id=f><input name=user type=email id=q required></form>");
    run(&mut page, "q.focus()");
    write(&mut page, "  Test+1@");
    page.compose("お", None, true);
    write(&mut page, ".com  ");
    let summary = "[q.value,q.validity.valid,new FormData(f).get('user'),q.selectionStart===null].join('|')";
    assert_eq!(run(&mut page, summary), "Test+1@xn--t8j.com|true|Test+1@xn--t8j.com|true");
    let visible = "  Test+1@お.com  ";
    assert_eq!(run(&mut page, "q.select();String(getSelection())"), visible);
    assert_eq!(page.copy(false).unwrap().text, visible);
    run(&mut page, "q.value=q.value; q.select()");
    assert_eq!(page.copy(false).unwrap().text, "Test+1@xn--t8j.com");
    assert_eq!(run(&mut page, "String(getSelection())"), "Test+1@xn--t8j.com");
}

#[test]
fn email_paste_and_undo_retain_the_address_list_as_typed() {
    let mut page = load("<input id=q type=email multiple>");
    run(&mut page, "q.focus()");
    let pasted = "  a@お.com , Test@EXAMPLE.com  ";
    page.paste(&Clip::from(pasted.to_owned()));
    assert_eq!(run(&mut page, "q.value"), "a@xn--t8j.com,Test@EXAMPLE.com");
    assert_eq!(run(&mut page, "q.validity.valid"), "true");
    page.replay_edit(false);
    assert_eq!(run(&mut page, "q.value"), "");
    page.replay_edit(true);
    page.select_all();
    assert_eq!(page.copy(false).unwrap().text, pasted);
    let script = "const clone=q.cloneNode();clone.type='text';clone.value";
    assert_eq!(run(&mut page, script), "a@xn--t8j.com,Test@EXAMPLE.com");
    assert_eq!(run(&mut page, "String(getSelection())"), pasted);
    assert_eq!(run(&mut page, "q.multiple=false;q.value"), "a@xn--t8j.com,Test@EXAMPLE.com");
    assert_eq!(run(&mut page, "q.validity.typeMismatch"), "true");
    run(&mut page, "q.type='text';q.select()");
    assert_eq!(page.copy(false).unwrap().text, "a@xn--t8j.com,Test@EXAMPLE.com");
}

#[test]
fn email_edits_respect_replacements_during_beforeinput() {
    let mut page = load("<input id=q type=email>");
    run(&mut page, "q.focus(); q.onbeforeinput=()=>q.value='new@site.com'");
    write(&mut page, "x");
    assert_eq!(run(&mut page, "q.value"), "new@site.com");
    run(&mut page, "q.onbeforeinput=()=>q.type='text'");
    write(&mut page, "y");
    assert_eq!(run(&mut page, "q.value"), "new@site.com");
}

#[test]
fn selected_field_text_stays_with_its_document_and_yields_to_an_explicit_range() {
    let mut page = load(
        "<p id=p>outside</p><input id=q value=123><textarea id=a>complete</textarea>
         <iframe srcdoc='<input id=inside type=email value=one@two>'></iframe>",
    );
    for kind in ["text", "url", "tel", "search", "number"] {
        let select = format!("q.type='{kind}';q.focus();q.select();String(getSelection())");
        assert_eq!(run(&mut page, &select), "123", "{kind}");
    }
    assert_eq!(run(&mut page, "getSelection().removeAllRanges();String(getSelection())"), "");
    assert_eq!(run(&mut page, "q.select();String(getSelection())"), "123");
    run(&mut page, "getSelection().selectAllChildren(p)");
    assert_eq!(run(&mut page, "String(getSelection())"), "outside");
    assert_eq!(run(&mut page, "a.focus();a.setSelectionRange(1,3);String(getSelection())"), "om");
    assert_eq!(run(&mut page, "q.type='password';q.focus();q.select();String(getSelection())"), "");
    let select = "q.type='date';q.value='2028-01-02';q.focus();q.select();String(getSelection())";
    assert_eq!(run(&mut page, select), "");
    let child = "const frame=frames[0], child=frame.document.querySelector('input');
        child.focus();child.select();[getSelection(),frame.getSelection()].join('|')";
    assert_eq!(run(&mut page, child), "|one@two");
}

#[test]
fn a_selected_control_has_a_public_boundary_but_no_public_text_node() {
    for kind in ["text", "search", "url", "tel", "email", "password", "number", "textarea"] {
        let field = match kind {
            "textarea" => "<textarea id=q>123</textarea>".to_owned(),
            _ => format!("<input id=q type={kind} value=123>"),
        };
        let mut page = load(&format!("<section id=box>{field}</section><input id=other>"));
        let state = "q.select(); const s=getSelection();
            [document.activeElement===q,s.anchorNode===box,s.anchorOffset,s.type,s.direction,
             s.isCollapsed,s.rangeCount,s.getRangeAt(0).collapsed].join('|')";
        assert_eq!(run(&mut page, state), "true|true|0|Range|forward|true|1|true", "{kind}");
        let shown = if kind == "password" { "" } else { "123" };
        assert_eq!(run(&mut page, "String(s)"), shown);
        assert_eq!(run(&mut page, "s.collapse(box,0); String(s)"), "");
        let redirect = "other.focus();q.onfocus=()=>other.focus();q.select();
            [document.activeElement===other,String(s)].join('|')";
        assert_eq!(run(&mut page, redirect), "true|");
    }
}

#[test]
fn selectionchange_follows_edits_and_skips_canceled_or_stationary_carets() {
    let mut page = load("<input id=q value=abc><textarea id=m>xyz</textarea>");
    run(
        &mut page,
        "let changes=[];
         document.onselectionchange=e=>changes.push([e.target.id,e.target.selectionStart,e.target.selectionEnd].join());
         q.oninput=()=>changes.push('input'); q.focus()",
    );
    let take = |page: &mut Page| {
        page.poll();
        run(page, "changes.splice(0).join('|')")
    };
    assert_eq!(take(&mut page), "q,0,0");
    keys(&mut page, "Delete");
    assert_eq!(take(&mut page), "input");
    keys(&mut page, "ArrowRight");
    assert_eq!(take(&mut page), "q,1,1");
    press(&mut page, "ArrowRight", SHIFT);
    assert_eq!(take(&mut page), "q,1,2");
    run(&mut page, "q.onbeforeinput=e=>e.preventDefault()");
    write(&mut page, "f");
    assert_eq!(take(&mut page), "");
    run(&mut page, "q.onbeforeinput=null");
    write(&mut page, "x");
    assert_eq!(take(&mut page), "input|q,2,2");
    keys(&mut page, "Backspace");
    assert_eq!(take(&mut page), "input|q,1,1");
    page.paste(&Clip::from("y".to_owned()));
    assert_eq!(take(&mut page), "input|q,2,2");
    press(&mut page, "z", COMMAND);
    assert_eq!(take(&mut page), "input|q,1,1");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(take(&mut page), "input|q,2,2");
    press(&mut page, "a", COMMAND);
    assert_eq!(take(&mut page), "q,0,2");
    assert_eq!(page.copy(true).unwrap().text, "by");
    assert_eq!(take(&mut page), "input|q,0,0");
    keys(&mut page, "Tab");
    assert_eq!(take(&mut page), "m,0,3");
    page.compose("wo", None, false);
    assert_eq!(take(&mut page), "m,2,2");
    page.compose("我", None, true);
    assert_eq!(take(&mut page), "m,1,1");
}

#[test]
fn forward_delete_and_replay_leave_a_stationary_caret_alone() {
    for markup in ["<input id=q value=abcd>", "<textarea id=q>abcd</textarea>"] {
        let mut page = load(markup);
        run(&mut page, "q.focus(); q.setSelectionRange(1,3,'forward'); q.selectionEnd=1");
        page.poll();
        run(&mut page, "let changes=0; q.onselectionchange=()=>changes++");
        let state = |page: &mut Page| {
            page.poll();
            run(page, "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection,changes].join()")
        };
        keys(&mut page, "Delete");
        assert_eq!(state(&mut page), "acd,1,1,forward,0");
        press(&mut page, "z", COMMAND);
        assert_eq!(state(&mut page), "abcd,1,1,forward,0");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(state(&mut page), "acd,1,1,forward,0");
    }
}

#[test]
fn a_user_moving_only_the_caret_does_not_select_text() {
    let mut page = load("<input id=q style='font:20px monospace;width:210px;height:30px' value=abcd>");
    run(&mut page, "q.focus()");
    page.poll();
    run(&mut page, "let seen=[];q.onselect=()=>seen.push('S');q.onselectionchange=()=>seen.push('C')");
    let read = |page: &mut Page| {
        page.poll();
        run(page, "[q.selectionStart,q.selectionEnd,seen.splice(0).join('')].join()")
    };
    keys(&mut page, "ArrowRight");
    assert_eq!(read(&mut page), "1,1,C");
    press(&mut page, "ArrowRight", SHIFT);
    assert_eq!(read(&mut page), "1,2,SC");
    press(&mut page, "ArrowLeft", SHIFT);
    assert_eq!(read(&mut page), "1,1,C");
    page.click(180.0, 15.0);
    assert_eq!(read(&mut page), "4,4,C");
    keys(&mut page, "Home");
    assert_eq!(read(&mut page), "0,0,C");
}

#[test]
fn selectionchange_respects_backward_script_ranges_and_refocusing() {
    let mut page = load("<input id=q value=abcd><input id=m>");
    run(
        &mut page,
        "const seen=[];document.onselectionchange=e=>seen.push(e.target.id);
         q.setSelectionRange(2,4,'backward');m.focus()",
    );
    page.poll();
    run(&mut page, "seen.length=0;q.focus()");
    page.poll();
    press(&mut page, "ArrowLeft", SHIFT);
    page.poll();
    let state = "[q.selectionStart,q.selectionEnd,q.selectionDirection,seen.splice(0).join('')].join()";
    assert_eq!(run(&mut page, state), "1,4,backward,qq");
    write(&mut page, "x");
    page.poll();
    press(&mut page, "z", COMMAND);
    page.poll();
    assert_eq!(run(&mut page, state), "1,4,backward,qq");
    run(&mut page, "m.onfocus=()=>q.focus();m.focus()");
    page.poll();
    assert_eq!(run(&mut page, state), "1,4,backward,mq");
}

#[test]
fn a_focus_listener_can_select_the_field_again_after_clicking_in_a_frame() {
    for kind in ["text", "search", "url", "tel", "email", "password", "number", "textarea"] {
        let field = if kind == "textarea" {
            "<textarea id=q>123456789</textarea>".to_owned()
        } else {
            format!("<input id=q type={kind} value=123456789>")
        };
        let mut page = load(&format!(
            "<style>input,textarea,iframe{{display:block;width:240px;height:40px;font:inherit;border:0}}</style>
             {field}<iframe id=frame src='about:blank'></iframe>"
        ));
        run(&mut page, "q.onfocus=()=>q.select();let visits=0;q.addEventListener('focus',()=>visits++)");
        for visit in 1..=2 {
            if visit == 2 {
                page.click(20.0, 55.0);
                assert_eq!(run(&mut page, "document.activeElement!==q"), "true", "{kind}");
            }
            page.click(25.0, 15.0);
            assert_eq!(run(&mut page, "visits"), visit.to_string(), "{kind}");
            if !matches!(kind, "email" | "number") {
                assert_eq!(run(&mut page, "[q.selectionStart,q.selectionEnd].join()"), "0,9", "{kind}");
            }
            if kind == "password" {
                assert_eq!(run(&mut page, "String(getSelection())"), "");
            }
        }
        write(&mut page, "4");
        assert_eq!(run(&mut page, "q.value"), "4", "{kind}");
    }
}

#[test]
fn a_click_honors_an_explicit_focus_range_but_not_a_saved_or_collapsed_one() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!(
            "<style>#q{{display:block;width:240px;height:32px;font:inherit;border:0}}</style>{field}<input id=m>"
        ));
        let state = "[q.selectionStart,q.selectionEnd].join()";
        run(&mut page, "q.value='abcdefghij';q.setSelectionRange(1,4);m.focus()");
        page.click(84.0, 12.0);
        assert_eq!(run(&mut page, state), "7,7");
        run(&mut page, "m.focus();q.onfocus=()=>q.setSelectionRange(2,2)");
        page.click(60.0, 12.0);
        assert_eq!(run(&mut page, state), "5,5");
        run(
            &mut page,
            "m.focus();q.onfocus=null;
             q.addEventListener('focusin',()=>q.setSelectionRange(1,4,'backward'))",
        );
        let none = Modifiers::default();
        page.mouse_pressed(84.0, 12.0, 0, none);
        assert_eq!(run(&mut page, state), "1,4");
        page.mouse_moved(84.0, 12.0, none);
        page.mouse_released(84.0, 12.0, 0, none);
        assert_eq!(run(&mut page, state), "1,4");
        run(&mut page, "m.focus()");
        page.mouse_pressed(84.0, 12.0, 0, none);
        page.mouse_moved(108.0, 12.0, none);
        page.mouse_moved(84.0, 12.0, none);
        assert_eq!(run(&mut page, state), "4,7");
        page.mouse_moved(108.0, 12.0, none);
        page.mouse_released(108.0, 12.0, 0, none);
        assert_eq!(run(&mut page, state), "4,9");
        page.click(60.0, 12.0);
        assert_eq!(run(&mut page, state), "5,5");
        run(&mut page, "m.focus()");
        page.mouse_pressed(24.0, 12.0, 0, none);
        page.mouse_moved(25.0, 12.0, none);
        page.mouse_released(25.0, 12.0, 0, none);
        assert_eq!(run(&mut page, state), "1,4");
    }
}

#[test]
fn word_drags_keep_the_pressed_word_and_select_once_after_release() {
    let none = Modifiers::default();
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!(
            "<style>#q{{display:block;width:250px;height:30px;border:0;font:inherit}}</style>{field}"
        ));
        run(&mut page, "q.value='alpha beta gamma'; q.focus()");
        page.click(88.0, 12.0);
        page.poll();
        run(
            &mut page,
            "const seen=[];for(const name of ['selectionchange','select','mouseup','click','dblclick'])
               q.addEventListener(name,()=>seen.push(name))",
        );
        let state = |page: &mut Page| {
            page.poll();
            run(page, "[q.selectionStart,q.selectionEnd,...seen.splice(0)].join()")
        };
        page.mouse_pressed(88.0, 12.0, 0, none);
        assert_eq!(state(&mut page), "6,10,selectionchange");
        for (x, expected) in [
            (88.0, "6,10"),
            (75.0, "6,10"),
            (145.0, "6,16,selectionchange"),
            (17.0, "0,10,selectionchange"),
            (88.0, "6,10,selectionchange"),
        ] {
            page.mouse_moved(x, 12.0, none);
            assert_eq!(state(&mut page), expected, "{field} {x}");
        }
        page.mouse_released(88.0, 12.0, 0, none);
        assert_eq!(state(&mut page), "6,10,mouseup,click,dblclick,select");
        page.mouse_pressed(88.0, 12.0, 0, none);
        page.mouse_moved(89.0, 12.0, none);
        assert_eq!(state(&mut page), "0,16,selectionchange");
        page.mouse_released(89.0, 12.0, 0, none);
        assert_eq!(state(&mut page), "0,16,mouseup,click,select");
    }
}

#[test]
fn only_drags_of_a_first_press_start_the_count_of_clicks_again() {
    let none = Modifiers::default();
    let mut page = load("<div id=q style='width:250px;height:30px;user-select:none'>alpha beta gamma</div>");
    run(&mut page, "var counts=[];q.addEventListener('mousedown',e=>counts.push(e.detail))");
    let drag = |page: &mut Page| {
        page.mouse_pressed(88.0, 12.0, 0, none);
        page.mouse_moved(145.0, 12.0, none);
        page.mouse_moved(88.0, 12.0, none);
        page.mouse_released(88.0, 12.0, 0, none);
    };
    drag(&mut page);
    page.click(88.0, 12.0);
    drag(&mut page);
    page.click(88.0, 12.0);
    assert_eq!(run(&mut page, "counts.join()"), "1,1,2,3");
}

#[test]
fn a_canceled_or_redirected_press_cannot_drag_the_focused_fields_selection() {
    let none = Modifiers::default();
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!(
            "<style>input,textarea{{display:block;width:240px;height:30px;border:0;font:inherit}}</style>
             {field}<input id=m value=abcdef>"
        ));
        run(&mut page, "q.value='abcdef';q.focus();q.setSelectionRange(1,4,'backward')");
        let drag = |page: &mut Page| {
            page.mouse_pressed(12.0, 12.0, 0, none);
            page.mouse_moved(96.0, 12.0, none);
            page.mouse_released(96.0, 12.0, 0, none);
            run(page, "String(getSelection())")
        };
        for event in ["pointerdown", "mousedown"] {
            run(&mut page, &format!("q.addEventListener('{event}',e=>e.preventDefault(),{{once:true}})"));
            assert_eq!(drag(&mut page), "bcd", "{field} {event}");
        }
        run(&mut page, "m.focus();m.setSelectionRange(2,4);q.onfocus=()=>m.focus()");
        assert_eq!(drag(&mut page), "cd", "{field}");
        run(&mut page, "q.onfocus=null;q.focus();q.onmousemove=()=>m.focus()");
        assert_eq!(drag(&mut page), "cd", "{field}");
    }
}

#[test]
fn drag_selection_uses_the_child_viewport_and_can_finish_outside_it() {
    let none = Modifiers::default();
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(
            "<iframe id=f style='display:block;border:0;margin:40px 0 0 80px;width:180px;height:85px'></iframe>",
        );
        run(
            &mut page,
            &format!(
                "const d=f.contentDocument; d.body.style.margin=0; d.body.innerHTML='{field}';
                 const q=d.getElementById('q'); q.value='alpha beta';
                 q.style.cssText='font:20px/30px monospace;display:block;border:0;padding:0;width:155px;height:30px';
                 let selected=0; q.onselect=()=>selected++"
            ),
        );
        page.poll();
        page.mouse_pressed(93.0, 52.0, 0, none);
        page.mouse_moved(129.0, 52.0, none);
        let state = "[q.selectionStart,q.selectionEnd,selected].join()";
        assert_eq!(run(&mut page, state), "1,4,0");
        page.mouse_moved(302.0, 55.0, none);
        page.mouse_released(302.0, 55.0, 0, none);
        assert_eq!(run(&mut page, state), "1,10,1");
    }
}

#[test]
fn a_drag_that_collapses_or_loses_its_target_has_no_completed_selection() {
    let none = Modifiers::default();
    let mut page = load("<input id=q style='width:180px;font:inherit;height:30px' value=abcdef>");
    run(&mut page, "let n=0; q.onselect=()=>n++");
    page.mouse_pressed(14.0, 12.0, 0, none);
    page.mouse_moved(61.0, 12.0, none);
    page.mouse_moved(14.0, 12.0, none);
    page.mouse_released(14.0, 12.0, 0, none);
    assert_eq!(run(&mut page, "n"), "0");
    run(&mut page, "q.onclick=()=>q.remove()");
    page.mouse_pressed(26.0, 12.0, 0, none);
    page.mouse_moved(61.0, 12.0, none);
    page.mouse_released(61.0, 12.0, 0, none);
    assert_eq!(run(&mut page, "[!!document.getElementById('q'),n].join()"), "false,0");
}

#[test]
fn selectionchange_reports_a_drag_and_hides_nonstandard_editor_offsets() {
    let mut page = load(
        "<input id=q style='font:20px monospace;width:220px;height:32px' value=example>
         <input type=email id=mail><input type=number id=num>",
    );
    run(&mut page, "let seen=[];document.onselectionchange=e=>seen.push(e.target.id)");
    let none = Modifiers::default();
    page.mouse_pressed(3.0, 14.0, 0, none);
    page.mouse_moved(45.0, 14.0, none);
    page.mouse_released(45.0, 14.0, 0, none);
    page.poll();
    assert_eq!(
        run(&mut page, "q.selectionStart<q.selectionEnd && seen.every(id=>id==='q') && seen.length>0"),
        "true"
    );
    for id in ["num", "mail"] {
        run(&mut page, &format!("{id}.focus()"));
        page.poll();
        run(&mut page, "seen.length=0");
        write(&mut page, "2");
        page.poll();
        assert_eq!(run(&mut page, "seen.join()"), id);
        assert_eq!(run(&mut page, "document.activeElement.selectionStart===null"), "true");
    }
}

#[test]
fn home_end_and_deletion_stay_inside_the_inline_editor() {
    let mut page = load(
        "Label <span id=e contenteditable><b>X</b></span><span id=next contenteditable>Next</span> suffix",
    );
    let state = "const s=getSelection(); const show=()=>[e.contains(s.focusNode),s.focusOffset,
                 s.isCollapsed,e.textContent,next.textContent].join();e.focus();show()";
    assert_eq!(run(&mut page, state), "true,0,true,X,Next");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "show()"), "true,0,true,X,Next");
    keys(&mut page, "End Delete");
    assert_eq!(run(&mut page, "show()"), "true,1,true,X,Next");
    press(&mut page, "ArrowRight", SHIFT);
    assert_eq!(run(&mut page, "show()"), "true,1,true,X,Next");
    keys(&mut page, "Home");
    assert_eq!(run(&mut page, "show()"), "true,0,true,X,Next");
    press(&mut page, "End", COMMAND);
    assert_eq!(run(&mut page, "show()"), "true,1,true,X,Next");
    run(&mut page, "e.onbeforeinput=ev=>ev.preventDefault()");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "show()"), "true,1,true,X,Next");
    run(&mut page, "e.onbeforeinput=null");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "show()"), "true,0,true,,Next");
}

#[test]
fn backspace_in_an_inline_editor_reports_the_deleted_letter_once() {
    let mut page = load("prefix<span id=e contenteditable>X</span>suffix");
    run(&mut page, "e.focus();let count=0;document.onselectionchange=()=>count++");
    page.poll();
    keys(&mut page, "End");
    page.poll();
    assert_eq!(run(&mut page, "count=0;getSelection().focusOffset"), "1");
    keys(&mut page, "Backspace");
    page.poll();
    assert_eq!(run(&mut page, "[count,e.textContent,getSelection().focusNode===e].join()"), "1,,true");
}

#[test]
fn selectionchange_reports_removing_the_only_letter_in_a_rich_editor() {
    let mut page = load("<div id=e contenteditable><b><i>x</i></b></div>");
    run(&mut page, "e.focus(); getSelection().collapse(e.querySelector('i').firstChild,1)");
    page.poll();
    run(&mut page, "let count=0;document.onselectionchange=()=>count++");
    keys(&mut page, "Backspace");
    page.poll();
    assert_eq!(run(&mut page, "[e.textContent,count].join()"), ",1");
}

#[test]
fn focus_restores_the_controls_selection_before_listeners_run() {
    let mut page = load("<input id=q value=example><button id=b>Copy</button><textarea id=a></textarea>");
    let script = "const s=getSelection(), seen=[];a.focus();q.setSelectionRange(1,4);
        seen.push(String(s));q.onfocus=()=>seen.push(String(s));q.focus();
        b.focus();seen.push(String(s));a.focus();seen.push(String(s));seen.join('|')";
    assert_eq!(run(&mut page, script), "|xam|xam|");
}

#[test]
fn field_selection_does_not_expose_a_closed_shadow_editor() {
    let mut page = load("<div id=host></div><p id=p>outside</p>");
    let inside = "const root=host.attachShadow({mode:'closed'}), q=document.createElement('input');
        q.value='private';root.append(q);q.select();[root.activeElement===q,String(getSelection())].join('|')";
    assert_eq!(run(&mut page, inside), "true|");
    assert_eq!(run(&mut page, "getSelection().selectAllChildren(p);String(getSelection())"), "outside");
}

#[test]
fn clicking_after_typing_an_email_keeps_the_local_part() {
    let mut page = load(
        "<form id=f><fieldset id=g style='border:none'><input id=mail type=email
          style='width:240px;height:36px'></fieldset></form>",
    );
    run(&mut page, "const clicks = []; mail.onclick = e => clicks.push(e.detail)");
    page.click(140.0, 18.0);
    write(&mut page, "user");
    assert_eq!(run(&mut page, "mail.blur(); mail.matches(':user-invalid')"), "true");
    page.click(140.0, 18.0);
    write(&mut page, "@example.com");
    let state = "mail.blur(); [mail.value, clicks.join(), f.matches(':valid'), g.matches(':valid'),
        mail.matches(':user-valid')].join('|')";
    assert_eq!(run(&mut page, state), "user@example.com|1,1|true|true|true");
}

#[test]
fn edits_interrupt_clicks_but_an_ordinary_double_click_selects_a_word() {
    for control in ["<input id=q>", "<textarea id=q></textarea>", "<div id=q contenteditable></div>"] {
        let mut page = load(&format!("<style>#q{{width:260px;height:44px;font:inherit}}</style>{control}"));
        run(&mut page, "const clicks = []; q.onclick = e => clicks.push(e.detail)");
        page.click(146.0, 16.0);
        write(&mut page, "word");
        page.click(146.0, 16.0);
        write(&mut page, "s");
        assert_eq!(run(&mut page, "[clicks.join(), q.value ?? q.textContent].join('|')"), "1,1|words");
        page.click(20.0, 16.0);
        page.click(20.0, 16.0);
        assert_eq!(run(&mut page, "clicks.join()"), "1,1,1,2");
        assert_eq!(page.copy(false).unwrap().text, "words");
    }
}

#[test]
fn composition_clipboard_and_menu_edits_end_the_previous_click_sequence() {
    let mut page = load("<input id=q style='width:240px;height:36px'>");
    run(&mut page, "const clicks = []; q.onclick = e => clicks.push(e.detail)");
    let click = |page: &mut Page| page.click(140.0, 18.0);
    click(&mut page);
    page.compose("漢", None, true);
    click(&mut page);
    page.paste(&Clip::from("字".to_owned()));
    click(&mut page);
    assert_eq!(run(&mut page, "q.value"), "漢字");
    page.select_all();
    click(&mut page);
    run(&mut page, "q.select()");
    assert_eq!(page.copy(true).unwrap().text, "漢字");
    click(&mut page);
    page.replay_edit(false);
    click(&mut page);
    page.replay_edit(true);
    click(&mut page);
    assert_eq!(run(&mut page, "clicks.join()"), "1,1,1,1,1,1,1");
}

#[test]
fn old_listeners_hear_of_what_is_typed() {
    for control in ["<textarea id=q></textarea>", "<div id=q contenteditable></div>"] {
        let mut page = load(control);
        run(
            &mut page,
            "seen = []; blocks = false;
             for (const type of ['beforeinput', 'textInput', 'input']) q.addEventListener(type, e => {
                 const isText = e instanceof TextEvent && e.view === window && e.bubbles && e.cancelable;
                 seen.push(type + (isText ? JSON.stringify(e.data) : ''));
                 if (blocks && type === 'textInput') e.preventDefault();
             });
             text = () => q.value ?? q.textContent; q.focus()",
        );
        press(&mut page, "a", Modifiers::default());
        assert_eq!(run(&mut page, "seen.splice(0).join()"), "beforeinput,textInput\"a\",input", "{control}");
        press(&mut page, "Enter", Modifiers::default());
        assert_eq!(
            run(&mut page, "seen.splice(0).join()"),
            "beforeinput,textInput\"\\n\",input",
            "{control}"
        );
        let before = run(&mut page, "blocks = true; text()");
        press(&mut page, "b", Modifiers::default());
        assert_eq!(run(&mut page, "seen.splice(0).join()"), "beforeinput,textInput\"b\"", "{control}");
        assert_eq!(run(&mut page, "text()"), before, "{control}");
        // Deleting and pasting are no typing.
        press(&mut page, "Backspace", Modifiers::default());
        page.paste(&Clip::from("c".to_owned()));
        assert_eq!(
            run(&mut page, "seen.splice(0).join()"),
            "beforeinput,input,beforeinput,input",
            "{control}"
        );
    }
    // Enter in an input only submits.
    let mut page = load("<input id=q>");
    run(&mut page, "seen = 0; q.addEventListener('textInput', () => seen++); q.focus()");
    press(&mut page, "Enter", Modifiers::default());
    assert_eq!(run(&mut page, "seen"), "0");
}

/// Presses and releases a button.
fn press_button(page: &mut Page, [x, y]: [f32; 2], button: u8, modifiers: Modifiers) {
    page.mouse_pressed(x, y, button, modifiers);
    page.mouse_released(x, y, button, modifiers);
}

#[test]
fn other_buttons_move_the_caret_in_editors() {
    const STATE: &str = "s = getSelection();
        [document.activeElement.id, s.anchorNode?.data, s.anchorOffset, s.focusNode?.data, s.focusOffset].join()";
    let none = Modifiers::default();
    for button in [1, 2] {
        let mut page =
            load("<div id=q contenteditable><p>one two</p><p>three</p><p><a href=#>link</a></p></div>");
        // Links would open in a tab.
        run(&mut page, "q.onauxclick = e => e.preventDefault()");
        press_button(&mut page, [25.0, 15.0], button, none);
        assert_eq!(run(&mut page, STATE), "q,one two,2,one two,2", "{button}");
        // Moving selects nothing.
        page.mouse_pressed(25.0, 45.0, button, none);
        page.mouse_moved(49.0, 45.0, none);
        page.mouse_released(49.0, 45.0, button, none);
        assert_eq!(run(&mut page, STATE), "q,three,2,three,2", "{button}");
        press_button(&mut page, [25.0, 15.0], button, SHIFT);
        assert_eq!(run(&mut page, STATE), "q,three,2,one two,2", "{button}");
        // What is selected stays, unless the button is pressed somewhere else.
        press_button(&mut page, [49.0, 15.0], button, none);
        assert_eq!(run(&mut page, STATE), "q,three,2,one two,2", "{button}");
        press_button(&mut page, [1.0, 15.0], button, none);
        assert_eq!(run(&mut page, STATE), "q,one two,0,one two,0", "{button}");
        press_button(&mut page, [25.0, 75.0], button, SHIFT);
        assert_eq!(run(&mut page, STATE), "q,link,2,link,2", "{button}");
        run(&mut page, "q.onmousedown = e => e.preventDefault()");
        press_button(&mut page, [25.0, 15.0], button, none);
        assert_eq!(run(&mut page, STATE), "q,link,2,link,2", "{button}");
    }
}

#[cfg(not(windows))]
#[test]
fn pages_hear_of_a_menu_when_the_button_is_pressed() {
    let none = Modifiers::default();
    let mut page = load("<div id=a>First</div><div id=b>Second</div>");
    run(
        &mut page,
        "const seen = [];
         for (const kind of ['mousedown','mouseup','auxclick','contextmenu'])
             addEventListener(kind, e => seen.push(e.target.id + ':' + kind + ':' + e.button + ':' + e.buttons));
         b.onmousedown = e => e.preventDefault();
         b.oncontextmenu = e => e.preventDefault()",
    );
    page.mouse_pressed(15.0, 16.0, 2, none);
    assert_eq!(run(&mut page, "seen.splice(0).join()"), "a:mousedown:2:2,a:contextmenu:2:2");
    // The menu of the engine still waits for the release.
    assert!(page.mouse_released(15.0, 16.0, 2, none));
    assert_eq!(run(&mut page, "seen.splice(0).join()"), "a:mouseup:2:0,a:auxclick:2:0");
    let [x, y] = [15.0, run(&mut page, "b.getBoundingClientRect().y + 5").parse().unwrap()];
    page.mouse_pressed(x, y, 2, none);
    assert_eq!(run(&mut page, "seen.splice(0).join()"), "b:mousedown:2:2,b:contextmenu:2:2");
    assert!(!page.mouse_released(x, y, 2, none));
    // What one press said is not for the next.
    assert_eq!(run(&mut page, "b.oncontextmenu = null; seen.splice(0).length"), "2");
    page.mouse_pressed(x, y, 2, none);
    assert!(page.mouse_released(x, y, 2, none));
}

#[test]
fn a_menu_is_for_the_field_under_the_mouse() {
    const STATE: &str = "[document.activeElement.id, b.selectionStart, b.selectionEnd].join()";
    let none = Modifiers::default();
    let mut page = load(
        "<style>input { border: 0; font: inherit; height: 30px; display: block }</style>
         <input id=a value=first><input id=b value=second><p>text</p>",
    );
    run(&mut page, "a.focus()");
    press_button(&mut page, [25.0, 45.0], 2, none);
    assert_eq!(run(&mut page, STATE), "b,2,2");
    page.paste(&Clip::from("X".to_owned()));
    assert_eq!(run(&mut page, "[a.value, b.value].join()"), "first,seXcond");
    run(&mut page, "b.select(); b.blur(); a.focus()");
    press_button(&mut page, [25.0, 45.0], 2, none);
    assert_eq!(run(&mut page, STATE), "b,0,7");
    // Elsewhere, the field keeps the focus.
    press_button(&mut page, [25.0, 75.0], 2, none);
    assert_eq!(run(&mut page, STATE), "b,0,7");
}

#[test]
fn click_counts_belong_to_the_pressed_target_and_button() {
    let mut page = load("<div id=a>First</div><div id=b>Second</div>");
    run(
        &mut page,
        "const seen = [];
         for (const kind of ['click','auxclick','dblclick'])
             addEventListener(kind, e => seen.push(e.target.id + ':' + kind + ':' + e.detail));",
    );
    page.click(15.0, 16.0);
    run(&mut page, "a.remove()");
    page.click(15.0, 16.0);
    page.mouse_pressed(15.0, 16.0, 0, Modifiers::default());
    page.mouse_pressed(15.0, 16.0, 1, Modifiers::default());
    page.mouse_released(15.0, 16.0, 1, Modifiers::default());
    page.mouse_released(15.0, 16.0, 0, Modifiers::default());
    page.click(15.0, 16.0);
    assert_eq!(
        run(&mut page, "seen.join()"),
        "a:click:1,b:click:1,b:auxclick:1,b:click:2,b:dblclick:2,b:click:1"
    );
}

#[test]
fn image_submit_coordinates_are_relative_to_its_content_and_available_in_submit() {
    let mut page = load(
        "<form id=f><input id=send type=image name=point
         style='display:block;margin:10px;border:2px solid;padding:3px;width:90px;height:70px'
         src='data:image/svg+xml,%3Csvg xmlns=\"http://www.w3.org/2000/svg\" width=\"90\" height=\"70\"/%3E'></form>",
    );
    let clicks = "const log = [];
        const read = () => new URLSearchParams(new FormData(f, send)).toString();
        f.addEventListener('submit', e => { e.preventDefault(); log.push(read()) });
        send.click();
        log.join()";
    assert_eq!(run(&mut page, clicks), "point.x=0&point.y=0");
    page.click(34.0, 42.0);
    assert_eq!(run(&mut page, "log[1]"), "point.x=19&point.y=27");
    assert_eq!(run(&mut page, "read()"), "point.x=19&point.y=27");
    let dispatch = "const press = () => send.dispatchEvent(new MouseEvent('click', {
            clientX:21, clientY:37, cancelable:true
        }));
        send.addEventListener('click', e => e.preventDefault(), {once:true});
        press();
        [log.length, read()].join()";
    assert_eq!(run(&mut page, dispatch), "2,point.x=19&point.y=27");
    assert_eq!(run(&mut page, "press(); log[2]"), "point.x=6&point.y=22");
    assert_eq!(run(&mut page, "send.removeAttribute('name'); read()"), "x=6&y=22");
    assert_eq!(run(&mut page, "send.click(); log[3]"), "x=6&y=22");
    run(&mut page, "send.focus()");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "log[4]"), "x=6&y=22");
    page.click(11.0, 13.0);
    assert_eq!(run(&mut page, "log[5]"), "x=-4&y=-2");
    let outside = "send.dispatchEvent(new MouseEvent('click', {clientX:300, clientY:200})); log[6]";
    assert_eq!(run(&mut page, outside), "x=-4&y=-2");
    assert_eq!(run(&mut page, "send.removeAttribute('src'); press(); log[7]"), "x=-4&y=-2");
}

#[test]
fn copy_closes_the_live_transfer_file_list_after_the_event() {
    let mut page = load("<input id=field value=draft>");
    run(
        &mut page,
        "field.focus();
         let data, files, during, textItem, fileItem;
         document.addEventListener('copy', event => {
           event.preventDefault();
           data = event.clipboardData;
           data.setData('text/plain', 'receipt');
           textItem = data.items[0];
           fileItem = data.items.add(new File(['abc'], 'receipt.txt'));
           files = data.files;
           during = files[0].name;
         });",
    );
    assert_eq!(page.copy(false).unwrap().text, "receipt");
    assert_eq!(run(&mut page, "[during, files.length, data.files.length].join()"), "receipt.txt,0,0");
    let expired = "textItem.kind === '' && fileItem.type === '' && fileItem.getAsFile() === null &&
                   data.items.length === 0 && data.getData('text') === ''";
    assert_eq!(run(&mut page, expired), "true");
}

#[test]
fn disabling_the_active_field_prevents_edits_but_tab_still_works() {
    for field in ["<input id=q value=draft>", "<textarea id=q>draft</textarea>"] {
        for (disable, modifiers, destination) in
            [("q.disabled=true", Modifiers::default(), "after"), ("box.disabled=true", SHIFT, "prior")]
        {
            let mut page = load(&format!(
                "<form><button id=prior>Prior</button><fieldset id=box>{field}</fieldset>
                 <button id=after>After</button></form>{SCRIPT}"
            ));
            run(&mut page, "onsubmit=e=>{e.preventDefault(); log.push('submit')}; q.focus(); q.select()");
            let script = format!("{disable}; document.activeElement === q");
            assert_eq!(run(&mut page, &script), "true");
            page.wait();
            keys(&mut page, "x Backspace Delete Enter");
            page.compose("漢", None, false);
            page.compose("漢字", None, true);
            page.paste(&Clip::from("new".to_owned()));
            let state = "[document.activeElement === document.body,q.value,take()].join()";
            assert_eq!(run(&mut page, state), "true,draft,");
            press(&mut page, "Tab", modifiers);
            assert_eq!(run(&mut page, "document.activeElement.id"), destination);
        }
    }
}

#[test]
fn space_press_is_canceled_even_when_focus_returns_before_keyup() {
    let space = Key { key: " ".into(), ..Key::default() };
    for control in [
        "<button id=q>Send</button>",
        "<input id=q type=submit>",
        "<input id=q type=reset>",
        "<input id=q type=button>",
        "<input id=q type=image>",
        "<input id=q type=checkbox>",
        "<input id=q type=radio>",
        "<details><summary id=q>Show</summary>Extra</details>",
    ] {
        let mut page = load(&format!(
            "<style>:active {{opacity:0.4}}</style><form id=f>{control}<input id=d value=draft></form>"
        ));
        run(
            &mut page,
            "let clicks=0, submits=0, activeOnBlur=[];
             q.onclick=()=>clicks++; q.onblur=()=>activeOnBlur.push(q.matches(':active'));
             f.onsubmit=e=>{submits++;e.preventDefault()}; d.value='edited'; q.focus()",
        );
        page.key_pressed(&space);
        keys(&mut page, "Tab");
        press(&mut page, "Tab", SHIFT);
        page.key_released(&space);
        assert_eq!(
            run(&mut page, "[document.activeElement.id,clicks,submits,d.value,activeOnBlur].join()"),
            "q,0,0,edited,false",
            "{control}"
        );
        page.key_pressed(&space);
        assert_eq!(run(&mut page, "document.querySelector(':active')===q"), "true", "{control}");
        assert_eq!(run(&mut page, "getComputedStyle(q).opacity"), "0.4", "{control}");
        run(&mut page, "d.focus();q.focus()");
        page.key_released(&space);
        assert_eq!(run(&mut page, "[clicks,getComputedStyle(q).opacity].join()"), "0,1", "{control}");
        page.key_pressed(&space);
        page.key_released(&space);
        assert_eq!(run(&mut page, "clicks"), "1", "{control}");
    }
}

#[test]
fn enter_does_not_activate_a_submit_button_focused_by_a_key_listener() {
    for event in ["keydown", "keypress"] {
        for change in ["send.focus()", "first.remove(); send.focus()"] {
            let mut page =
                load("<button id=first>First</button><form id=f><input id=send type=submit></form>");
            let setup = format!(
                "const log = [];
                 document.addEventListener('click', e => log.push(e.target.id));
                 f.onsubmit = e => {{ e.preventDefault(); log.push('submit') }};
                 first.addEventListener('{event}', () => {{ {change} }});
                 first.focus()"
            );
            run(&mut page, &setup);
            let enter = Key { key: "Enter".into(), ..Key::default() };
            page.key_pressed(&enter);
            page.key_released(&enter);
            assert_eq!(run(&mut page, "document.activeElement === send"), "true", "{event}: {change}");
            assert_eq!(run(&mut page, "log.length"), "0", "{event}: {change}");
            page.key_pressed(&enter);
            page.key_released(&enter);
            assert_eq!(run(&mut page, "log.join()"), "send,submit");
        }
    }
}

#[test]
fn key_listeners_can_make_a_button_inert_before_activation() {
    for button in ["<button id=q>Save</button>", "<input id=q type=button>"] {
        for (name, event) in
            [("Enter", "keydown"), ("Enter", "keypress"), (" ", "keydown"), (" ", "keypress"), (" ", "keyup")]
        {
            let mut page = load(&format!("<div id=box>{button}</div>"));
            let setup = format!(
                "let clicks = 0; q.onclick = () => clicks++;
                 q.addEventListener('{event}', () => box.inert = true, {{once:true}});
                 q.focus()"
            );
            run(&mut page, &setup);
            let key = Key { key: name.into(), ..Key::default() };
            page.key_pressed(&key);
            if name == " " {
                let active = run(&mut page, "q.matches(':active')");
                assert_eq!(active, if event == "keyup" { "true" } else { "false" }, "{button} {event}");
            }
            page.key_released(&key);
            let state = "[box.inert,clicks,q.matches(':active')].join()";
            assert_eq!(run(&mut page, state), "true,0,false", "{button} {name} {event}");
            run(&mut page, "box.inert = false; q.focus()");
            page.key_pressed(&key);
            page.key_released(&key);
            assert_eq!(run(&mut page, state), "false,1,false", "{button} {name} {event}");
        }
    }
}

#[test]
fn space_press_does_not_follow_focus_or_survive_removal() {
    let mut page = load("<button id=a>First</button><button id=b>Second</button>");
    run(&mut page, "let clicks=[]; onclick=e=>clicks.push(e.target.id);a.focus()");
    let mut space = Key { key: " ".into(), ..Key::default() };
    page.key_pressed(&space);
    run(&mut page, "const first=a;first.remove();document.body.append(first);first.focus()");
    page.key_released(&space);
    assert_eq!(run(&mut page, "clicks.length"), "0");
    page.key_pressed(&space);
    run(&mut page, "b.focus()");
    space.repeat = true;
    page.key_pressed(&space);
    page.key_released(&space);
    assert_eq!(run(&mut page, "clicks.length"), "0");
    space.repeat = false;
    run(&mut page, "b.onkeydown=e=>{if(e.key==='Tab')e.preventDefault()}");
    page.key_pressed(&space);
    keys(&mut page, "Tab");
    page.key_released(&space);
    assert_eq!(run(&mut page, "clicks.join()"), "b");
    run(&mut page, "b.onkeyup=e=>e.preventDefault()");
    page.key_pressed(&space);
    page.key_released(&space);
    assert_eq!(run(&mut page, "[clicks,b.matches(':active')].join()"), "b,false");
    run(&mut page, "b.onkeyup=null;b.onkeydown=()=>a.focus()");
    page.key_pressed(&space);
    page.key_released(&space);
    assert_eq!(run(&mut page, "[clicks,document.activeElement.id].join()"), "b,a");
}

#[test]
fn space_press_on_a_radio_does_not_follow_arrow_navigation() {
    let mut page = load("<input type=radio name=g id=a checked><input type=radio name=g id=b>");
    run(&mut page, "let clicks=[]; onclick=e=>clicks.push(e.target.id);a.focus()");
    let space = Key { key: " ".into(), ..Key::default() };
    page.key_pressed(&space);
    keys(&mut page, "ArrowRight ArrowLeft");
    page.key_released(&space);
    assert_eq!(run(&mut page, "[clicks,a.checked,b.checked].join()"), "b,a,true,false");
}

#[test]
fn pointer_press_styles_leave_the_control_on_tab_but_release_still_clicks() {
    let none = Modifiers::default();
    for control in ["<input type=checkbox id=q>", "<input type=radio id=q>", "<button id=q>Send</button>"] {
        let mut page = load(&format!(
            "<style>#q {{display:block;width:80px;height:40px}} :active {{opacity:0.4}}</style>
             {control}<input id=after>"
        ));
        run(&mut page, "let clicks=0; q.onclick=()=>clicks++");
        page.mouse_pressed(16.0, 12.0, 0, none);
        assert_eq!(run(&mut page, "getComputedStyle(q).opacity"), "0.4", "{control}");
        run(&mut page, "q.onkeydown=e=>e.preventDefault()");
        keys(&mut page, "Tab");
        assert_eq!(run(&mut page, "q.matches(':active') && document.body.matches(':active')"), "true");
        run(&mut page, "q.onkeydown=null");
        keys(&mut page, "Tab");
        assert_eq!(run(&mut page, "document.activeElement.id"), "after");
        assert_eq!(run(&mut page, "document.querySelector(':active')"), "null", "{control}");
        assert_eq!(run(&mut page, "getComputedStyle(q).opacity"), "1");
        page.mouse_released(16.0, 12.0, 0, none);
        assert_eq!(run(&mut page, "[clicks,document.activeElement.id].join()"), "1,after");
    }
}

#[test]
fn label_pointer_press_tracks_the_live_control_and_stops_on_tab() {
    let none = Modifiers::default();
    for kind in ["checkbox", "radio"] {
        for label in [
            "<label id=l><span>Here</span><input id=q type=KIND></label>",
            "<label id=l for=q><span>Here</span></label><input id=q type=KIND>",
        ] {
            let mut page = load(&format!(
                "<style>span {{display:block;width:80px;height:40px}} input:active {{opacity:0.4}}</style>
                 {}<input id=other type=checkbox><button id=after>Send</button>",
                label.replace("KIND", kind)
            ));
            run(&mut page, "let clicks=0; q.onclick=()=>clicks++");
            page.mouse_pressed(14.0, 12.0, 0, none);
            let state = "[l.matches(':active'),q.matches(':active'),getComputedStyle(q).opacity,
                          getComputedStyle(other).opacity].join()";
            assert_eq!(run(&mut page, state), "true,true,0.4,1", "{label}");
            run(&mut page, "l.htmlFor='other'");
            assert_eq!(run(&mut page, state), "true,false,1,0.4");
            // A disabled one shows the press, too, but does nothing.
            run(&mut page, "l.htmlFor='q'; q.disabled=true");
            assert_eq!(run(&mut page, state), "true,true,0.4,1");
            run(&mut page, "q.disabled=false");
            assert_eq!(run(&mut page, state), "true,true,0.4,1");
            keys(&mut page, "Tab");
            assert_eq!(run(&mut page, "document.querySelector(':active')"), "null");
            page.mouse_released(14.0, 12.0, 0, none);
            assert_eq!(run(&mut page, "[clicks,q.checked,document.activeElement.id].join()"), "1,true,q");
        }
    }
}

#[test]
fn pointer_press_does_not_activate_a_label_through_an_interactive_descendant() {
    let mut page =
        load("<label for=q><a id=link href='#there'><span>Here</span></a></label><input id=q type=checkbox>");
    let none = Modifiers::default();
    page.mouse_pressed(12.0, 12.0, 0, none);
    assert_eq!(run(&mut page, "[link.matches(':active'),q.matches(':active')].join()"), "true,false");
    page.mouse_released(12.0, 12.0, 0, none);
    assert_eq!(run(&mut page, "q.checked"), "false");
}

#[test]
fn pointer_press_and_keyboard_press_end_independently() {
    let mut page = load("<button id=q>Send</button>");
    let none = Modifiers::default();
    let space = Key { key: " ".into(), ..Key::default() };
    page.mouse_pressed(10.0, 10.0, 0, none);
    page.mouse_pressed(10.0, 10.0, 1, none);
    page.mouse_released(10.0, 10.0, 1, none);
    assert_eq!(run(&mut page, "q.matches(':active')"), "true");
    page.key_pressed(&space);
    page.cancel_key();
    assert_eq!(run(&mut page, "q.matches(':active')"), "true");
    page.key_pressed(&space);
    page.mouse_released(10.0, 10.0, 0, none);
    assert_eq!(run(&mut page, "document.querySelector(':active')===q"), "true");
    page.key_released(&space);
    assert_eq!(run(&mut page, "document.querySelector(':active')"), "null");
}

#[test]
fn losing_the_keyboard_cancels_a_space_press_without_a_click() {
    let space = Key { key: " ".into(), ..Key::default() };
    let shift = Key { key: "Shift".into(), ..Key::default() };
    for control in [
        "<button id=q>Send</button>",
        "<input id=q type=submit>",
        "<input id=q type=reset>",
        "<input id=q type=button>",
        "<input id=q type=image>",
        "<input id=q type=checkbox>",
        "<input id=q type=radio>",
        "<details><summary id=q>Show</summary>Extra</details>",
    ] {
        let mut page = load(&format!("<form><input id=d value=draft>{control}</form>"));
        let script = "let clicks=0, ups=0;
            onsubmit=e=>e.preventDefault();
            onclick=()=>clicks++; onkeyup=()=>ups++;
            d.value='unsaved'; d.select(); q.focus();
            const state=()=>[document.activeElement.id, q.matches(':active'), clicks, ups,
                d.value, d.selectionStart, d.selectionEnd].join(); state()";
        assert_eq!(run(&mut page, script), "q,false,0,0,unsaved,0,7", "{control}");
        page.key_pressed(&space);
        assert_eq!(run(&mut page, "state()"), "q,true,0,0,unsaved,0,7", "{control}");
        page.cancel_key();
        assert_eq!(run(&mut page, "state()"), "q,false,0,0,unsaved,0,7", "{control}");
        page.key_released(&space);
        assert_eq!(run(&mut page, "state()"), "q,false,0,1,unsaved,0,7", "{control}");
        page.key_pressed(&space);
        page.key_released(&shift);
        assert_eq!(run(&mut page, "state()"), "q,true,0,2,unsaved,0,7", "{control}");
        page.key_released(&space);
        assert_eq!(run(&mut page, "[clicks,ups,q.matches(':active')].join()"), "1,3,false", "{control}");
    }
}

#[test]
fn a_disabled_choice_does_not_accept_keys_or_submit() {
    for field in [
        "<select id=q><option>A<option>B</select>",
        "<input id=q type=radio name=r checked><input type=radio name=r>",
        "<input id=q type=checkbox>",
        "<button id=q>Send</button>",
    ] {
        let mut page = load(&format!("<form>{field}<button>Submit</button></form>{SCRIPT}"));
        let script = "onsubmit=e=>{e.preventDefault(); log.push('submit')};
            onclick=()=>log.push('click'); q.focus(); q.disabled=true;
            const state=()=>[q.value,q.checked,take()].join();
            document.activeElement === q";
        assert_eq!(run(&mut page, script), "true", "{field}");
        let before = run(&mut page, "state()");
        page.wait();
        assert_eq!(run(&mut page, "document.activeElement === document.body"), "true", "{field}");
        keys(&mut page, "ArrowDown Enter");
        let space = Key { key: " ".into(), ..Key::default() };
        page.key_pressed(&space);
        page.key_released(&space);
        assert_eq!(run(&mut page, "state()"), before, "{field}");
    }
}

#[test]
fn tab_after_disabled_or_removed_focus_preserves_document_selection() {
    for (change, blurs) in [("middle.disabled = true", 1), ("middle.remove()", 0)] {
        let mut page = load(
            "<button id=one>First</button><button id=middle>Second</button><button id=last>Third</button>",
        );
        run(
            &mut page,
            "let changed = 0, blurred = 0;
             document.onselectionchange = () => changed++;
             middle.onblur = () => blurred++;
             one.focus()",
        );
        keys(&mut page, "Tab");
        assert_eq!(run(&mut page, "document.activeElement === middle"), "true");
        run(&mut page, change);
        page.wait();
        assert_eq!(run(&mut page, "document.activeElement === document.body"), "true", "{change}");
        keys(&mut page, "Tab");
        page.wait();
        let state = "[document.activeElement.id,blurred,changed,getSelection().rangeCount].join()";
        assert_eq!(run(&mut page, state), format!("last,{blurs},0,0"), "{change}");
    }
}

#[test]
fn deletion_uses_the_selection_left_by_beforeinput() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for (key, from, to, expected) in [
            ("Backspace", 2, 2, "Ae\u{301}Z|1|1"),
            ("Delete", 3, 3, "A😀Z|3|3"),
            ("Backspace", 1, 5, "AZ|1|1"),
            ("Delete", 3, 4, "A😀\u{301}Z|3|3"),
        ] {
            let mut page = load(field);
            let setup = format!(
                "q.value = 'A😀e\\u0301Z'; q.focus(); q.select();
                 const events = [];
                 q.onbeforeinput = e => {{ events.push(e.inputType); q.setSelectionRange({from},{to}) }};
                 q.oninput = e => events.push(e.inputType)"
            );
            run(&mut page, &setup);
            keys(&mut page, key);
            assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join('|')"), expected);
            let kind = if key == "Delete" { "deleteContentForward" } else { "deleteContentBackward" };
            assert_eq!(run(&mut page, "events.join()"), format!("{kind},{kind}"));
        }
    }
}

#[test]
fn tab_resumes_after_a_slotted_button_becomes_inert() {
    for change in ["host.inert = true", "slot.inert = true", "q.slot = 'locked'"] {
        let mut page = load(
            "<button id=prior>Prior</button><div id=host><button id=q>Save</button></div>
             <button id=after>After</button>",
        );
        run(
            &mut page,
            "const root = host.attachShadow({mode:'closed'});
             root.innerHTML = '<slot></slot><slot name=locked inert></slot>';
             const slot = root.firstChild;
             let blurs = 0;
             q.onblur = () => blurs++;
             q.focus()",
        );
        assert_eq!(run(&mut page, "document.activeElement === q"), "true");
        run(&mut page, change);
        page.wait();
        let state = "[document.activeElement === document.body,blurs].join()";
        assert_eq!(run(&mut page, state), "true,1", "{change}");
        keys(&mut page, "Tab");
        assert_eq!(run(&mut page, "document.activeElement.id"), "after", "{change}");
        press(&mut page, "Tab", SHIFT);
        assert_eq!(run(&mut page, "document.activeElement.id"), "prior", "{change}");
    }
}

#[test]
fn beforeinput_can_stop_deletion_without_an_input_event() {
    for (action, value) in [
        ("q.setSelectionRange(0,0)", "draft"),
        ("q.setSelectionRange(1,3); e.preventDefault()", "draft"),
        ("q.type = 'password'", "draft"),
        ("q.value = 'replacement'", "replacement"),
        ("other.focus()", "draft"),
    ] {
        let mut page = load("<input id=q value=draft><input id=other value=stay>");
        let setup = format!(
            "q.focus(); q.select(); let calls = 0, edits = 0;
             q.onbeforeinput = e => {{ calls++; {action} }};
             document.addEventListener('input', () => edits++)"
        );
        run(&mut page, &setup);
        keys(&mut page, "Backspace");
        let state = "[q.value,other.value,calls,edits].join()";
        assert_eq!(run(&mut page, state), format!("{value},stay,1,0"), "{action}");
    }
}

#[test]
fn tab_does_not_select_an_input_when_its_slot_becomes_inert_during_focus_events() {
    for (handler, count) in [("start.onblur", 0), ("q.onfocus", 1)] {
        let mut page = load("<button id=start>Start</button><div id=host><input id=q value=draft></div>");
        run(
            &mut page,
            "const root = host.attachShadow({mode:'open'});
             root.innerHTML = '<slot></slot>';
             let visits = 0;
             q.addEventListener('focus', () => visits++);
             start.focus()",
        );
        run(&mut page, &format!("{handler} = () => root.firstChild.inert = true"));
        keys(&mut page, "Tab");
        page.wait();
        let state = "[document.activeElement === document.body,visits,q.selectionEnd].join()";
        assert_eq!(run(&mut page, state), format!("true,{count},0"), "{handler}");
    }
}

#[test]
fn tab_does_not_select_an_editor_disabled_during_blur() {
    for field in ["<input id=q value=draft>", "<textarea id=q>draft</textarea>"] {
        let mut page = load(&format!("<button id=start>Start</button>{field}"));
        run(
            &mut page,
            "start.focus(); start.onblur = () => q.disabled = true;
             let seen = []; q.onfocus = () => seen.push('focus');
             document.onselectionchange = () => seen.push('selectionchange')",
        );
        keys(&mut page, "Tab");
        page.wait();
        let state =
            "[document.activeElement === document.body,q.selectionStart,q.selectionEnd,...seen].join()";
        assert_eq!(run(&mut page, state), "true,0,0", "{field}");
    }
}

#[test]
fn deletion_keeps_word_and_line_motion_after_beforeinput_moves_the_caret() {
    for (modifiers, expected) in [
        (Modifiers { alt: true, ..Modifiers::default() }, "a\none !"),
        (Modifiers { meta: true, ..Modifiers::default() }, "a\n!"),
    ] {
        let mut page = load("<textarea id=q>a\none two!</textarea>");
        run(&mut page, "q.focus(); q.select(); q.onbeforeinput = () => q.setSelectionRange(9,9)");
        press(&mut page, "Backspace", modifiers);
        assert_eq!(run(&mut page, "q.value"), expected);
    }
}

#[test]
fn an_edit_stops_if_its_handler_locks_or_leaves_the_field() {
    for action in ["q.disabled=true", "q.readOnly=true", "other.focus()", "q.remove()"] {
        let mut page = load(&format!("<input id=q value=draft><input id=other>{SCRIPT}"));
        let script =
            format!("const saved=q; q.focus(); q.select(); q.onbeforeinput=()=>{{{action}}}; take()");
        run(&mut page, &script);
        page.paste(&Clip::from("new".to_owned()));
        assert_eq!(
            run(&mut page, "[saved.value,other.value,take()].join()"),
            "draft,,beforeinput insertFromPaste new",
            "{action}"
        );
    }
    let mut page = load(&format!("<textarea id=q>draft</textarea>{SCRIPT}"));
    run(&mut page, "q.focus(); q.select(); q.addEventListener('compositionupdate',()=>q.disabled=true)");
    page.compose("漢", None, false);
    assert_eq!(run(&mut page, "[q.disabled,q.value].join()"), "true,draft");
}

#[test]
fn hidden_fields_reject_immediate_commands_and_late_keystrokes() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!("<div id=row>{field}</div>{SCRIPT}"));
        run(&mut page, "q.value='draft';q.focus();q.setSelectionRange(1,3)");
        for target in ["row", "q"] {
            for change in ["style.display='none'", "style.visibility='hidden'", "inert=true", "hidden=true"] {
                let hide = format!("{target}.{change}");
                let show = format!("{target}.style='';{target}.inert=false;{target}.hidden=false;q.focus()");
                let script = format!(
                    "{hide};[document.execCommand('insertText',false,'!'),document.execCommand('delete'),q.value,take()].join()"
                );
                assert_eq!(run(&mut page, &script), "false,false,draft,", "{field}: {hide}");
                for event in ["keydown", "keypress", "beforeinput"] {
                    run(&mut page, &format!("{show};q.on{event}=()=>{{{hide}}}"));
                    write(&mut page, "k");
                    let expect =
                        if event == "beforeinput" { "draft,beforeinput insertText k" } else { "draft," };
                    let script = format!("q.on{event}=null;{show};[q.value,take()].join()");
                    assert_eq!(run(&mut page, &script), expect, "{field}: {event}: {hide}");
                }
            }
        }
    }
}

#[test]
fn editing_uses_live_field_visibility_including_slots_and_explicit_overrides() {
    let mut page =
        load("<div id=row style='visibility:hidden'><input style='visibility:visible' id=q></div>");
    run(&mut page, "q.focus();q.onbeforeinput=()=>{row.hidden=true;row.hidden=false}");
    write(&mut page, "abc");
    assert_eq!(run(&mut page, "q.value"), "abc");
    run(
        &mut page,
        "row.attachShadow({mode:'open'}).innerHTML='<slot></slot>';q.onbeforeinput=()=>q.slot='gone'",
    );
    write(&mut page, "K");
    assert_eq!(run(&mut page, "q.value"), "abc");
}

#[test]
fn hiding_a_field_during_paste_cut_composition_or_stepping_does_not_write() {
    for event in ["paste", "cut", "compositionupdate"] {
        let mut page = load("<div id=row><textarea id=q>draft</textarea></div>");
        run(&mut page, &format!("q.focus();q.select();q.addEventListener('{event}',()=>row.hidden=true)"));
        match event {
            "paste" => page.paste(&Clip::from("updated".to_owned())),
            "cut" => _ = page.copy(true),
            _ => page.compose("漢", None, false),
        }
        assert_eq!(run(&mut page, "[row.hidden,q.value].join()"), "true,draft", "{event}");
    }
    for (kind, value) in [("number", "12"), ("date", "2025-06-03")] {
        let mut page = load(&format!("<input id=q type={kind} value={value}>"));
        run(&mut page, "q.focus();q.onbeforeinput=()=>q.hidden=true");
        keys(&mut page, "ArrowUp");
        assert_eq!(run(&mut page, "[q.hidden,q.value].join()"), format!("true,{value}"));
    }
}

#[test]
fn hiding_the_field_during_history_replay_keeps_the_step_available() {
    let mut page = load("<input id=q>");
    run(&mut page, "q.focus()");
    write(&mut page, "draft");
    for (undo, before, after) in [(true, "draft", ""), (false, "", "draft")] {
        let modifiers = Modifiers { shift: !undo, ..COMMAND };
        run(&mut page, "q.onbeforeinput=()=>q.hidden=true");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "[q.hidden,q.value].join()"), format!("true,{before}"));
        run(&mut page, "q.hidden=false;q.focus();q.onbeforeinput=null");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "q.value"), after);
    }
}

#[test]
fn hiding_an_editor_commits_once_before_intersection_observation() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!("<section id=row>{field}</section><input id=other>"));
        let setup = "const log=[];
            for (const type of ['change', 'blur', 'focusout']) q.addEventListener(type, e=>log.push(type));
            q.focus()";
        run(&mut page, setup);
        write(&mut page, "draft");
        let hide = "requestAnimationFrame(()=>{
            row.hidden=true;
            const ro=new ResizeObserver(()=>{log.push('resize'); ro.disconnect()});
            ro.observe(document.documentElement);
            const io=new IntersectionObserver(()=>{log.push('intersect'); io.disconnect()});
            io.observe(row);
        })";
        run(&mut page, hide);
        page.wait();
        assert_eq!(
            run(&mut page, "[q.value,document.activeElement.nodeName,...log].join()"),
            "draft,BODY,resize,change,blur,focusout,intersect",
            "{field}"
        );
        assert_eq!(run(&mut page, "other.focus(); log.length"), "5");
    }
}

#[test]
fn removing_an_editor_does_not_commit_it_on_the_next_focus() {
    let mut page = load("<input id=q><input id=other>");
    run(&mut page, "const field=q, log=[]; q.onblur=q.onchange=e=>log.push(e.type); q.focus()");
    write(&mut page, "draft");
    assert_eq!(run(&mut page, "field.remove(); other.focus(); [field.value,...log].join()"), "draft");
}

#[test]
fn validation_can_redirect_tab_without_selecting_or_revealing_the_wrong_field() {
    for (event, mods) in [("change", Modifiers::default()), ("blur", SHIFT)] {
        let mut page = load(
            "<input id=prior value=prior><input id=q><input id=next value=next><input id=sink value=saved>
             <style>#prior,#next { position:absolute; top:1500px }</style>",
        );
        let setup = format!(
            "const log=[];
             q.onblur=()=>log.push('blur');
             q.addEventListener('{event}',()=>{{sink.focus(); sink.setSelectionRange(2,3)}});
             prior.setSelectionRange(1,1); next.setSelectionRange(1,1); q.focus()"
        );
        run(&mut page, &setup);
        write(&mut page, "x");
        press(&mut page, "Tab", mods);
        let state = "[document.activeElement.id, sink.selectionStart, sink.selectionEnd,
            prior.selectionStart, next.selectionStart, scrollY, ...log].join()";
        assert_eq!(run(&mut page, state), "sink,2,3,1,1,0,blur", "{event}");
    }
}

#[test]
fn validation_can_stop_implicit_submission_by_leaving_or_disabling_the_field() {
    for change in ["other.focus()", "q.disabled=true"] {
        let mut page = load("<form><input id=q><button>Submit</button></form><input id=other>");
        let setup = format!(
            "const log=[]; onsubmit=e=>{{ e.preventDefault(); log.push('submit') }};
             q.onchange=()=>{{log.push('change'); {change}}}; q.focus()"
        );
        run(&mut page, &setup);
        keys(&mut page, "x Enter");
        assert_eq!(run(&mut page, "log.join()"), "change", "{change}");
    }
}

#[test]
fn submitting_an_invalid_component_focuses_the_correction_and_preserves_the_draft() {
    let mut page = load(
        "<form id=f><input id=draft><my-field id=field name=town></my-field><button id=save>Save</button></form>",
    );
    let setup = "const submits=[];
        customElements.define('my-field', class extends HTMLElement {
          static formAssociated=true;
          constructor(){
            super(); this.i=this.attachInternals();
            const root=this.attachShadow({mode:'open',delegatesFocus:true});
            root.innerHTML='<input><input>';
            this.i.setValidity({valueMissing:true},'Choose a town',root.lastChild);
            root.lastChild.oninput=()=>{
              this.i.setFormValue(root.lastChild.value);
              this.i.setValidity({});
            };
          }
        });
        const root=field.shadowRoot;
        f.onsubmit=e=>{e.preventDefault(); submits.push(new FormData(f).get('town'))};
        draft.focus()";
    run(&mut page, setup);
    write(&mut page, "draft");
    keys(&mut page, "Enter");
    let state = "[draft.value, submits.length, root.activeElement===root.lastChild].join()";
    assert_eq!(run(&mut page, state), "draft,0,true");
    write(&mut page, "Oslo");
    keys(&mut page, "Tab Enter");
    assert_eq!(run(&mut page, "[draft.value,...submits].join()"), "draft,Oslo");
    let check = "field.i.setValidity({badInput:true},'Change'); field.i.reportValidity();
        root.activeElement===root.firstChild";
    assert_eq!(run(&mut page, check), "true");
}

#[test]
fn enter_validation_respects_listener_focus_even_when_it_returns_to_the_field() {
    for (action, expected) in [
        ("other.focus()", "other"),
        ("other.focus(); q.focus(); q.setSelectionRange(1,3,'backward')", "q"),
        ("e.preventDefault()", "nextField"),
    ] {
        let mut page = load(
            "<form id=f><input id=q value=draft><input id=bad required>\
             <input id=nextField required><button>Send</button></form><input id=other>",
        );
        let setup = format!(
            "const log=[]; q.focus();
             bad.oninvalid=e=>{{log.push('bad'); {action}}};
             nextField.oninvalid=()=>log.push('next');
             f.onsubmit=e=>{{e.preventDefault(); log.push('submit')}}"
        );
        run(&mut page, &setup);
        keys(&mut page, "Enter");
        let state = "[document.activeElement.id,q.value,log].join()";
        assert_eq!(run(&mut page, state), format!("{expected},draft,bad,next"), "{action}");
        if expected == "q" {
            let selection = "[q.selectionStart,q.selectionEnd,q.selectionDirection].join()";
            assert_eq!(run(&mut page, selection), "1,3,backward");
        }
    }
}

#[test]
fn enter_validation_rechecks_external_controls_after_invalid_and_blur() {
    for event in ["invalid", "blur"] {
        let mut page = load(
            "<input id=bad form=f required><form id=f><input id=q value=draft>\
             <input id=nextField required><button id=send>Send</button></form><form id=other></form>",
        );
        let setup = format!(
            "const log=[]; q.focus();
             bad.oninvalid=()=>log.push('bad'); bad.onfocus=()=>log.push('stale');
             nextField.oninvalid=()=>log.push('next');
             f.onsubmit=e=>{{e.preventDefault(); log.push(e.submitter.id)}};
             const source='{event}'==='blur'?q:bad;
             source.addEventListener('{event}',()=>bad.setAttribute('form','other'),{{once:true}})"
        );
        run(&mut page, &setup);
        keys(&mut page, "Enter");
        let state = "[document.activeElement.id,bad.form.id,log].join()";
        assert_eq!(run(&mut page, state), "nextField,other,bad,next", "{event}");
        run(&mut page, "nextField.value='fixed'; q.focus()");
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "log.join()"), "bad,next,send");
    }
}

#[test]
fn canceling_all_invalid_events_still_blocks_the_current_enter() {
    let mut page = load("<form id=f><input id=q><input id=bad required><button>Go</button></form>");
    run(
        &mut page,
        "q.focus(); let sent=0; f.onsubmit=e=>{e.preventDefault(); sent++};
         bad.oninvalid=e=>{e.preventDefault(); bad.value='fixed'}",
    );
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "[document.activeElement.id,bad.value,sent].join()"), "q,fixed,0");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "sent"), "1");
}

#[test]
fn report_validity_dispatches_the_snapshot_but_skips_stale_and_canceled_targets() {
    for action in [
        "pending.remove()",
        "pending.disabled=true",
        "pending.setAttribute('form','other')",
        "pending.value='fixed'",
    ] {
        let mut page = load(
            "<form id=f><input id=first required><input id=pending required>\
             <input id=lastField required></form><form id=other></form>",
        );
        let setup = format!(
            "const log=[];
             first.oninvalid=e=>{{log.push('first'); e.preventDefault(); {action}}};
             pending.oninvalid=()=>log.push('pending');
             lastField.oninvalid=()=>log.push('last');
             [f.reportValidity(),document.activeElement.id,log].join()"
        );
        assert_eq!(run(&mut page, &setup), "false,lastField,first,pending,last", "{action}");
    }
}

#[test]
fn control_report_validity_does_not_follow_a_new_form_owner_until_the_next_call() {
    for initial in ["", "form=f"] {
        let mut page = load(&format!(
            "<input id=keep><input id=bad required {initial}><form id=f></form><form id=other></form>"
        ));
        let setup = "keep.focus();
            bad.addEventListener('invalid',()=>bad.setAttribute('form','other'),{once:true});
            [bad.reportValidity(),bad.form.id,document.activeElement.id].join()";
        assert_eq!(run(&mut page, setup), "false,other,keep");
        assert_eq!(run(&mut page, "[bad.reportValidity(),document.activeElement.id].join()"), "false,bad");
    }
}

#[test]
fn report_validity_retries_after_focus_reassignment_and_respects_a_canceled_fallback() {
    let mut page = load(
        "<form id=f><input id=bad required><input id=skip required><input id=lastField required></form>\
         <form id=other></form>",
    );
    let setup = "const log=[]; bad.onfocus=()=>{log.push('bad'); bad.setAttribute('form','other')};
        skip.oninvalid=e=>e.preventDefault(); skip.onfocus=()=>log.push('skip');
        lastField.onfocus=()=>log.push('last');
        [f.reportValidity(),document.activeElement.id,log].join()";
    assert_eq!(run(&mut page, setup), "false,lastField,bad,last");
}

#[test]
fn report_validity_moves_on_when_the_focused_field_is_disabled_or_removed() {
    for action in ["bad.disabled=true", "bad.remove()"] {
        let mut page = load("<form id=f><input id=bad required><input id=nextField required></form>");
        let setup = format!(
            "bad.focus(); bad.oninvalid=()=>{{{action}}};
             [f.reportValidity(),document.activeElement.id].join()"
        );
        assert_eq!(run(&mut page, &setup), "false,nextField", "{action}");
    }
}

#[test]
fn report_validity_keeps_the_snapshot_result_when_all_errors_disappear() {
    let mut page =
        load("<input id=keep><form id=f><input id=bad required><input id=pending required></form>");
    let setup = "keep.focus(); let count=0;
        bad.oninvalid=e=>{e.preventDefault(); bad.value='ok'; pending.disabled=true};
        pending.oninvalid=()=>count++;
        [f.reportValidity(),document.activeElement.id,count,f.reportValidity()].join()";
    assert_eq!(run(&mut page, setup), "false,keep,1,true");
}

#[test]
fn reporting_an_error_respects_cancellation_removal_and_focus_changes() {
    for action in [
        "bad.remove()",
        "bad.disabled=true",
        "bad.setAttribute('form','other')",
        "bad.value='fixed'",
        "e.preventDefault()",
        "bad.hidden=true",
    ] {
        let mut page = load(
            "<form id=f><input id=bad required><textarea id=next required></textarea></form><form id=other></form>",
        );
        let setup = format!(
            "const bad=document.getElementById('bad'); bad.oninvalid=e=>{{{action}}};
             [f.reportValidity(),document.activeElement.id].join()"
        );
        assert_eq!(run(&mut page, &setup), "false,next", "{action}");
    }
    let mut page =
        load("<form id=f><input id=bad required><button id=save>Submit</button></form><input id=correction>");
    let script = "bad.oninvalid=()=>correction.focus(); save.click(); document.activeElement.id";
    assert_eq!(run(&mut page, script), "correction");
}

#[test]
fn reporting_a_builtin_error_moves_focus_only_for_interactive_checks() {
    let mut page = load(
        "<form id=f><input id=q required><textarea id=t required></textarea>\
         <select id=s required><option value=''>Pick<option>One</select><button id=b>Submit</button></form>",
    );
    let setup = "const log=[]; b.setCustomValidity('Check');
        for (const field of [q,t,s,b]) {
          const before=document.activeElement;
          log.push(!field.checkValidity() && document.activeElement===before);
          log.push(!field.reportValidity() && document.activeElement===field);
        }
        b.type='button'; log.push(b.reportValidity()); log.join()";
    assert_eq!(run(&mut page, setup), "true,true,true,true,true,true,true,true,true");
    assert!(page.choice_request().is_none());
}

#[test]
fn hidden_frame_fields_notify_their_own_document() {
    let mut page = load("<iframe id=f srcdoc='<input id=q>'></iframe>");
    let setup = "const w=f.contentWindow, q=w.document.querySelector('input'), log=[];
        for (const kind of ['blur','change']) {
            document.addEventListener(kind,()=>log.push('outer'),true);
            w.document.addEventListener(kind,e=>log.push(e instanceof w.Event && e.type),true);
        }
        q.focus()";
    run(&mut page, setup);
    write(&mut page, "x");
    run(&mut page, "q.hidden=true; requestAnimationFrame(()=>{})");
    page.wait();
    assert_eq!(
        run(&mut page, "document.activeElement===f && w.document.activeElement===w.document.body"),
        "true"
    );
    assert_eq!(run(&mut page, "[q.value,...log].join()"), "x,change,blur");
}

#[test]
fn character_steps_in_fields_use_utf16_without_splitting_visible_characters() {
    let mut page = load("<input id=q><textarea id=t></textarea>");
    for kind in ["text", "search", "url", "tel", "password", "textarea"] {
        let field = if kind == "textarea" { "t" } else { "q" };
        run(&mut page, &format!("q.type='{kind}';window.field={field};field.focus()"));
        for letter in ["👩🏽‍💻", "🇱🇧", "1\u{fe0f}\u{20e3}", "شَّ", "e\u{301}", "가"] {
            let after = 1 + letter.encode_utf16().count();
            let setup = format!("field.value='a{letter}b';field.setSelectionRange(1,1)");
            run(&mut page, &setup);
            keys(&mut page, "ArrowRight");
            assert_eq!(run(&mut page, "field.selectionStart"), after.to_string(), "{kind} {letter}");
            press(&mut page, "ArrowLeft", SHIFT);
            let selection = run(&mut page, "[field.selectionStart,field.selectionEnd].join()");
            assert_eq!(selection, format!("1,{after}"));
            if kind == "password" {
                assert_eq!(run(&mut page, "String(getSelection())"), "");
            } else {
                assert_eq!(run(&mut page, "String(getSelection())"), letter);
            }
            press(&mut page, "ArrowRight", SHIFT);
            keys(&mut page, "Backspace");
            assert_eq!(run(&mut page, "field.value"), "ab", "{kind} {letter}");
            run(&mut page, &setup);
            keys(&mut page, "Delete");
            assert_eq!(run(&mut page, "field.value"), "ab", "{kind} {letter}");
        }
    }
}

#[test]
fn character_steps_keep_the_edited_selection_through_cancellation_and_undo() {
    let mut page = load(&format!("<input id=q>{SCRIPT}"));
    run(&mut page, "q.focus();q.value='a🇱🇧b';q.setSelectionRange(5,5);q.onbeforeinput=e=>e.preventDefault()");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "q.value+' '+take()"), "a🇱🇧b beforeinput deleteContentBackward");
    run(&mut page, "q.onbeforeinput=null");
    press(&mut page, "ArrowLeft", SHIFT);
    write(&mut page, "c");
    assert_eq!(run(&mut page, "q.value"), "acb");
    page.replay_edit(false);
    assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join()"), "a🇱🇧b,1,5");
    page.replay_edit(true);
    assert_eq!(run(&mut page, "q.value"), "acb");
    run(&mut page, "q.value='a🇱🇧b';q.setSelectionRange(5,5);q.readOnly=true");
    keys(&mut page, "ArrowLeft Delete");
    assert_eq!(run(&mut page, "q.value+q.selectionStart"), "a🇱🇧b1");
    run(&mut page, "q.readOnly=false;q.disabled=true");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "q.value"), "a🇱🇧b");
}

#[test]
fn character_steps_keep_a_script_offset_until_the_user_edits() {
    let mut page = load("<input id=q>");
    for (key, expected) in
        [("ArrowRight", "4:a🙂bc"), ("ArrowLeft", "1:a🙂bc"), ("Backspace", "1:abc"), ("Delete", "3:a🙂c")]
    {
        let script = "q.focus();q.value='a🙂bc';q.setSelectionRange(2,2);q.selectionStart";
        assert_eq!(run(&mut page, script), "2");
        keys(&mut page, key);
        assert_eq!(run(&mut page, "q.selectionStart+':'+q.value"), expected, "{key}");
    }
    run(&mut page, "q.value='e\\u0301a';q.setSelectionRange(1,2)");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "q.value"), "ea");
}

#[test]
fn character_steps_use_the_visible_caret_for_typing_pasting_and_extending() {
    let mut page = load("<input id=q><textarea id=m></textarea>");
    for field in ["q", "m"] {
        for letter in ["🙂", "e\u{301}", "👩🏽‍💻"] {
            let after = 1 + letter.encode_utf16().count();
            let setup = format!("window.f={field};f.focus();f.value='a{letter}b';f.setSelectionRange(2,2)");
            run(&mut page, &setup);
            press(&mut page, "ArrowLeft", SHIFT);
            assert_eq!(run(&mut page, "[f.selectionStart,f.selectionEnd].join()"), format!("1,{after}"));
            run(&mut page, &setup);
            press(&mut page, "ArrowRight", SHIFT);
            let selected = run(&mut page, "[f.selectionStart,f.selectionEnd].join()");
            assert_eq!(selected, format!("{after},{}", after + 1));
            run(&mut page, &setup);
            write(&mut page, "K");
            assert_eq!(run(&mut page, "f.value"), format!("a{letter}Kb"));
            run(&mut page, &setup);
            page.paste(&Clip::from("new".to_owned()));
            assert_eq!(run(&mut page, "f.value"), format!("a{letter}newb"));
        }
    }
    run(&mut page, "m.value='a🙂b\\nnext';m.setSelectionRange(2,2)");
    keys(&mut page, "End");
    assert_eq!(run(&mut page, "m.selectionStart"), "4");
}

#[test]
fn character_steps_respect_utf16_limits_without_inserting_replacement_characters() {
    let mut page = load("<input id=q><input type=password id=p><textarea id=t></textarea>");
    run(&mut page, "let edits=0;document.oninput=()=>edits++");
    for field in ["q", "p", "t"] {
        run(&mut page, &format!("window.f={field};f.focus();f.maxLength=1;edits=0"));
        write(&mut page, "🙂");
        assert_eq!(run(&mut page, "[f.value,f.selectionStart,edits].join()"), ",0,0");
        run(&mut page, "f.value='a';f.select()");
        page.paste(&Clip::from("🙂".to_owned()));
        assert_eq!(run(&mut page, "[f.value,f.selectionStart,f.selectionEnd,edits].join()"), ",0,0,1");
        run(&mut page, "f.maxLength=3");
        page.paste(&Clip::from("🙂🙂".to_owned()));
        assert_eq!(run(&mut page, "[f.value,f.selectionStart,edits].join()"), "🙂,2,2");
        page.paste(&Clip::from("🙂".to_owned()));
        assert_eq!(run(&mut page, "[f.value,f.selectionStart,edits].join()"), "🙂,2,3");
        page.paste(&Clip::from("e\u{301}".to_owned()));
        assert_eq!(run(&mut page, "f.value"), "🙂e");
    }
}

#[test]
fn character_steps_through_lines_and_words_keep_combining_marks_with_their_letters() {
    let mut page = load("<textarea id=t></textarea>");
    run(&mut page, "t.focus();t.value='ab\\na👩🏽‍💻c\\ne\\u0301ab';t.setSelectionRange(2,2)");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "t.selectionStart"), "11");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "t.selectionStart"), "16");
    keys(&mut page, "ArrowUp ArrowUp");
    assert_eq!(run(&mut page, "t.selectionStart"), "2");
    keys(&mut page, "ArrowRight Backspace");
    assert_eq!(run(&mut page, "t.value"), "aba👩🏽‍💻c\ne\u{301}ab");
    run(&mut page, "t.value='one cafe\\u0301ine two';t.setSelectionRange(4,4)");
    let word = Modifiers {
        alt: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    press(&mut page, "ArrowRight", word);
    assert_eq!(run(&mut page, "t.selectionStart"), "12");
    press(&mut page, "Backspace", word);
    assert_eq!(run(&mut page, "t.value"), "one  two");
    run(&mut page, "t.value='cafe\\u0301ine tea';t.setSelectionRange(0,0)");
    press(&mut page, "Delete", word);
    assert_eq!(run(&mut page, "t.value"), " tea");
}

#[test]
fn character_steps_leave_international_email_edits_visible() {
    let mut page = load("<input type=email id=q>");
    run(&mut page, "q.focus()");
    page.paste(&Clip::from("user@cafe\u{301}.org".to_owned()));
    keys(&mut page, "ArrowLeft ArrowLeft ArrowLeft ArrowLeft");
    press(&mut page, "ArrowLeft", SHIFT);
    assert_eq!(page.copy(false).unwrap().text, "e\u{301}");
    write(&mut page, "e");
    assert_eq!(run(&mut page, "q.value"), "user@cafe.org");
}

#[test]
fn character_steps_follow_the_clicked_and_dragged_letters() {
    let mut page = load("<input id=q style='width:360px;height:30px;font:inherit;border:0'>");
    run(&mut page, "q.value='cafe\\u0301ine tea'");
    page.click(16.0, 15.0);
    page.click(16.0, 15.0);
    assert_eq!(run(&mut page, "String(getSelection())"), "cafe\u{301}ine");
    keys(&mut page, "Home");
    run(&mut page, "q.value='a👩🏽‍💻b'");
    page.mouse_pressed(0.5, 15.0, 0, Modifiers::default());
    for x in 1..80 {
        page.mouse_moved(x as f32, 15.0, Modifiers::default());
        let end = run(&mut page, "q.selectionEnd");
        assert!(matches!(end.as_str(), "0" | "1" | "8" | "9"), "at {x}: {end}");
    }
    page.mouse_released(80.0, 15.0, 0, Modifiers::default());
    assert_eq!(run(&mut page, "q.selectionEnd"), "9");
}

#[test]
fn typing_replaces_a_selected_mention_unless_it_was_locked_meanwhile() {
    let load = |locked: &str| {
        let mut page = load(&format!("<p id=q contenteditable>abc<span id=m {locked}>def</span>ghi</p>"));
        run(
            &mut page,
            "q.focus();const s=getSelection(),a=q.firstChild,b=q.lastChild,original=q.innerHTML;
            let edits=0,before=0;q.oninput=()=>edits++;q.onbeforeinput=()=>before++;
            s.setBaseAndExtent(a,3,b,0)",
        );
        page
    };
    let mut page = load("contenteditable=false");
    keys(&mut page, "x");
    assert_eq!(run(&mut page, "[q.textContent,before,edits].join()"), "abcxghi,1,1");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.textContent"), "abcxghi");
    for key in ["x", "Backspace", "Delete"] {
        let mut page = load("");
        run(&mut page, "q.onbeforeinput=()=>{ before++; m.contentEditable='false' }");
        keys(&mut page, key);
        assert_eq!(run(&mut page, "[q.textContent,before].join()"), "abcdefghi,1", "{key}");
    }
    let mut page = load("contenteditable=false");
    run(&mut page, "s.setBaseAndExtent(q,2,q,1);q.onbeforeinput=()=>s.setBaseAndExtent(a,1,a,2)");
    keys(&mut page, "x");
    assert_eq!(run(&mut page, "[q.textContent,edits].join()"), "axcdefghi,1");
}

#[test]
fn a_caret_deletion_tells_the_page_of_the_mention_that_it_takes() {
    let chip = "<span contenteditable=\"false\">@<b>x</b></span>";
    for (key, html, reported) in [
        ("Backspace", format!("<p>a{chip}[]b</p>"), "P1 P2"),
        ("Delete", format!("<p>a[]{chip}b</p>"), "P1 P2"),
        ("Backspace", format!("<p>a<i>{chip}</i>[]b</p>"), "I0 I1"),
        ("Delete", format!("<p><i>a[]</i>{chip}b</p>"), "P1 P2"),
    ] {
        for locks in [false, true] {
            let mut page = list_editor(&html);
            run(
                &mut page,
                &format!(
                    "let told;const chip=q.querySelector('span');if({locks})chip.removeAttribute('contenteditable');
                    q.onbeforeinput=e=>{{const [r]=e.getTargetRanges();if({locks})chip.contentEditable='false';
                    told=r.startContainer.nodeName+r.startOffset+' '+r.endContainer.nodeName+r.endOffset}}"
                ),
            );
            keys(&mut page, key);
            if locks {
                assert_eq!(run(&mut page, "q.textContent"), "a@xb", "{key}: {html}");
            } else {
                assert_eq!(
                    run(&mut page, "[told,q.textContent].join()"),
                    format!("{reported},ab"),
                    "{key}: {html}"
                );
            }
        }
    }
}

#[test]
fn deleting_a_selection_takes_the_mentions_in_it() {
    let chip = "<span contenteditable=\"false\">@<b>x</b></span>";
    for key in ["Backspace", "Delete"] {
        for (html, expected) in [
            (format!("<p>a[b{chip}c]d</p>"), "ad"),
            (format!("<p>a[b</p><p>c{chip}</p><p>d]e</p>"), "ae"),
            (format!("<p>a[b</p><p>c{chip}d]e</p>"), "ae"),
            (format!("{{<p>{chip}</p><p>b</p>}}"), ""),
            // What only moves up comes along with its line.
            (format!("<p>a[b</p><p>c]d{chip}</p>"), "ad@x"),
        ] {
            let mut page = list_editor(&html);
            keys(&mut page, key);
            assert_eq!(run(&mut page, "q.textContent"), expected, "{key}: {html}");
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{key}: {html}");
        }
        let mut page = list_editor(&format!("<p>{chip}a</p><p>b{chip}[]</p>"));
        press(&mut page, "a", COMMAND);
        keys(&mut page, key);
        assert_eq!(run(&mut page, "q.textContent"), "", "{key}");
        write(&mut page, "n");
        assert_eq!(run(&mut page, "q.textContent"), "n", "{key}");
    }
}

#[test]
fn keyboard_deletion_reports_consumed_paragraph_placeholders() {
    for key in ["Backspace", "Delete"] {
        for (tail, offset) in [("<br>", 1), ("<br>text", 0), ("<br><br>", 0)] {
            let mut page = load(&format!("<div contenteditable id=q><p>abc</p><p>{tail}</p></div>"));
            run(
                &mut page,
                "q.focus(); const a=q.firstChild.firstChild,b=q.lastChild;
                getSelection().setBaseAndExtent(a,3,b,0); let seen;
                q.onbeforeinput=e=>{e.preventDefault();const [r]=e.getTargetRanges();
                seen=[r.startContainer===a,r.startOffset,r.endContainer===b,r.endOffset].join()}",
            );
            keys(&mut page, key);
            assert_eq!(run(&mut page, "seen"), format!("true,3,true,{offset}"), "{key}: {tail}");
            assert_eq!(run(&mut page, "getSelection().focusOffset"), "0");
            if offset == 1 {
                run(&mut page, "q.onbeforeinput=null");
                keys(&mut page, key);
                assert_eq!(run(&mut page, "q.innerHTML"), "<p>abc</p>");
            }
        }
    }
}

#[test]
fn beforeinput_includes_only_collapsed_spaces_around_a_selected_rule() {
    let mut page = load("<div id=q contenteditable>😀x  <hr>  y</div>");
    run(&mut page, "q.focus();let seen; q.onbeforeinput=e=>{e.preventDefault();
        const [r]=e.getTargetRanges();seen=[r.startContainer.nodeName,r.startOffset,r.endContainer.nodeName,r.endOffset].join()}");
    for (style, expected) in [("", "#text,3,#text,2"), ("white-space:pre-wrap", "DIV,1,DIV,2")] {
        run(
            &mut page,
            &format!("q.style.cssText='{style}';q.offsetWidth; getSelection().setBaseAndExtent(q,1,q,2)"),
        );
        keys(&mut page, "a");
        assert_eq!(run(&mut page, "seen"), expected);
        assert_eq!(run(&mut page, "q.textContent"), "😀x    y");
    }
}

#[test]
fn beforeinput_reports_collapsed_paragraph_edges_without_changing_selection() {
    let mut page = load("<div id=e contenteditable><p>😀x   </p><p>   y</p></div>");
    run(
        &mut page,
        "e.focus();const a=e.firstChild.firstChild,b=e.lastChild.firstChild;
        let seen; e.onbeforeinput=ev=>{ev.preventDefault(); const [r]=ev.getTargetRanges();
        seen=[r.startContainer===a,r.startOffset,r.endContainer===b,r.endOffset].join()}",
    );
    for (space, expected) in [("normal", "true,3,true,3"), ("pre-wrap", "true,6,true,0")] {
        run(
            &mut page,
            &format!("e.style.whiteSpace='{space}';e.offsetHeight;getSelection().setBaseAndExtent(a,6,b,0)"),
        );
        for key in ["a", "Backspace", "Delete"] {
            run(&mut page, "seen=''");
            keys(&mut page, key);
            assert_eq!(run(&mut page, "seen"), expected, "{space} {key}");
            assert_eq!(
                run(&mut page, "[getSelection().anchorOffset,getSelection().focusOffset].join()"),
                "6,0"
            );
        }
    }
}

#[test]
fn character_steps_in_rich_text_report_the_range_that_is_actually_deleted() {
    let mut page = load(
        "<div id=e contenteditable></div><script>
         let seen;e.onbeforeinput=ev=>{let r=ev.getTargetRanges()[0];seen=r.startOffset+':'+r.endOffset};
         function start(s,n){e.textContent=s;e.focus();getSelection().collapse(e.firstChild,n)}
         </script>",
    );
    for (letter, left) in [("👩🏽‍💻", ""), ("🇱🇧", ""), ("1\u{fe0f}\u{20e3}", ""), ("ที่", "ที"), ("각", "가")]
    {
        let at = 1 + letter.encode_utf16().count();
        run(&mut page, &format!("start('a{letter}b',{at})"));
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "seen"), format!("{}:{at}", 1 + left.encode_utf16().count()));
        assert_eq!(run(&mut page, "e.textContent"), format!("a{left}b"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "e.textContent"), format!("a{letter}b"));
        run(&mut page, "getSelection().collapse(e.firstChild,1)");
        keys(&mut page, "Delete");
        assert_eq!(run(&mut page, "seen"), format!("1:{at}"));
        assert_eq!(run(&mut page, "e.textContent"), "ab");
    }
    run(&mut page, "start('a🇱🇧b',5);e.onbeforeinput=ev=>ev.preventDefault()");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "e.textContent"), "a🇱🇧b");
}

#[test]
fn character_steps_in_rich_text_keep_script_offsets_until_the_action_succeeds() {
    let mut page = load(
        "<div id=e contenteditable></div><script>
         let seen; e.onbeforeinput=ev=>{
            const r=ev.getTargetRanges()[0];seen=[r.startOffset,r.endOffset].join(':');
            if(window.cancelEdit)ev.preventDefault();
            if(window.redirectEdit)getSelection().collapse(e.firstChild,0);
         };
         function start(s,n){e.textContent=s;e.focus();getSelection().collapse(e.firstChild,n)}
         </script>",
    );
    for host in ["true", "plaintext-only"] {
        run(&mut page, &format!("e.contentEditable='{host}'"));
        for (letter, inside) in [("🙂", 2), ("👩🏽‍💻", 3), ("🇱🇧", 3), ("e\u{301}", 2)] {
            let after = 1 + letter.encode_utf16().count();
            let setup = format!("start('a{letter}bc',{inside})");
            run(&mut page, &setup);
            assert_eq!(run(&mut page, "getSelection().focusOffset"), inside.to_string());
            keys(&mut page, "ArrowRight");
            assert_eq!(run(&mut page, "getSelection().focusOffset"), (after + 1).to_string());
            run(&mut page, &setup);
            keys(&mut page, "ArrowLeft");
            assert_eq!(run(&mut page, "getSelection().focusOffset"), "1");
            run(&mut page, &setup);
            press(&mut page, "ArrowLeft", SHIFT);
            assert_eq!(run(&mut page, "String(getSelection())"), letter);
            run(&mut page, &setup);
            write(&mut page, "K");
            assert_eq!(run(&mut page, "seen"), format!("{after}:{after}"));
            assert_eq!(run(&mut page, "e.textContent"), format!("a{letter}Kbc"));
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "e.textContent"), format!("a{letter}bc"));
            run(&mut page, &setup);
            keys(&mut page, "Delete");
            assert_eq!(run(&mut page, "seen"), format!("{after}:{}", after + 1));
            assert_eq!(run(&mut page, "e.textContent"), format!("a{letter}c"));
            run(&mut page, &setup);
            keys(&mut page, "Backspace");
            let left = if letter.starts_with('e') { "e" } else { "" };
            assert_eq!(run(&mut page, "seen"), format!("{}:{after}", 1 + left.len()));
            assert_eq!(run(&mut page, "e.textContent"), format!("a{left}bc"));
        }
    }
    run(&mut page, "start('a🙂b',2);window.cancelEdit=true");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "[e.textContent,getSelection().focusOffset,seen].join()"), "a🙂b,2,1:3");
    run(&mut page, "window.cancelEdit=false;window.redirectEdit=true");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "e.textContent"), "Ka🙂b");
    run(&mut page, "window.redirectEdit=false;start('a🙂b',2)");
    page.paste(&Clip::from("XY".to_owned()));
    assert_eq!(run(&mut page, "e.textContent"), "a🙂XYb");
    run(&mut page, "start('a🙂b',2)");
    page.compose("あ", None, false);
    page.compose("愛", None, true);
    assert_eq!(run(&mut page, "e.textContent"), "a🙂愛b");
}

#[test]
fn changing_a_dragged_fields_type_discards_old_word_boundaries() {
    let none = Modifiers::default();
    for (action, expected) in [
        ("q.type='text'", "0,8"),
        ("q.type='search'", "0,7"),
        ("q.type='password'", "0,7"),
        ("q.form.reset()", "10,10"),
    ] {
        let mut page = load(
            "<form><input id=q value=abcdefghij style='width:240px;height:30px;font:inherit;border:0'></form>",
        );
        run(&mut page, "q.value='2028-01-31'");
        page.click(12.0, 12.0);
        page.mouse_pressed(12.0, 12.0, 0, none);
        let state = "[q.selectionStart,q.selectionEnd].join()";
        assert_eq!(run(&mut page, state), "0,4");
        run(&mut page, action);
        page.mouse_moved(12.0, 12.0, none);
        let stationary = if action == "q.form.reset()" { "10,10" } else { "0,4" };
        assert_eq!(run(&mut page, state), stationary, "{action}");
        page.mouse_moved(84.0, 12.0, none);
        page.mouse_released(84.0, 12.0, 0, none);
        assert_eq!(run(&mut page, state), expected, "{action}");
    }
    let mut page =
        load("<input id=q value=2028-01-31 style='width:240px;height:30px;font:inherit;border:0'>");
    page.mouse_pressed(12.0, 12.0, 0, none);
    run(&mut page, "q.type='date'");
    page.mouse_moved(48.0, 12.0, none);
    page.mouse_released(48.0, 12.0, 0, none);
    assert_eq!(page.copy(false).unwrap().text, "01");
}

#[test]
fn double_clicking_a_password_selects_the_entire_masked_value() {
    for text in ["alpha beta gamma", "x-y_z!a", "ab 🙂 é & xyz", "123 456"] {
        let mut page = load("<input id=q type=password style='width:240px;height:30px;font:inherit'>");
        run(&mut page, &format!("q.value='{text}';let count=0;q.onselect=()=>count++"));
        page.click(18.0, 12.0);
        page.mouse_pressed(18.0, 12.0, 0, Modifiers::default());
        page.mouse_moved(32.0, 12.0, Modifiers::default());
        assert_eq!(run(&mut page, "q.selectionStart===0 && q.selectionEnd===q.value.length"), "true");
        assert_eq!(run(&mut page, "count"), "0");
        page.mouse_released(32.0, 12.0, 0, Modifiers::default());
        assert_eq!(run(&mut page, "count + ':' + getSelection()"), "1:");
        assert!(page.copy(false).is_none());
        write(&mut page, "K");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.value"), "K");
    }
}

#[test]
fn character_steps_drag_in_masked_and_tightly_spaced_fields() {
    let mut page = load("<input id=q style='width:360px;height:30px;font:inherit;border:0'>");
    for kind in ["password", "text"] {
        let setup = format!("q.type='{kind}';q.style.letterSpacing='-1px';q.value='a👩🏽‍💻b'");
        run(&mut page, &setup);
        page.mouse_pressed(1.0, 15.0, 0, Modifiers::default());
        for x in 2..95 {
            page.mouse_moved(x as f32, 15.0, Modifiers::default());
            let end = run(&mut page, "q.selectionEnd");
            assert!(matches!(end.as_str(), "0" | "1" | "8" | "9"), "{kind} at {x}: {end}");
        }
        page.mouse_released(95.0, 15.0, 0, Modifiers::default());
        assert_eq!(run(&mut page, "[q.selectionStart,q.selectionEnd].join()"), "0,9");
        if kind == "password" {
            assert_eq!(run(&mut page, "String(getSelection())"), "");
        }
        write(&mut page, "x");
        assert_eq!(run(&mut page, "q.value"), "x");
    }
}

#[test]
fn text_controls_undo_and_redo_separate_edits_with_their_selection() {
    let mut page = load(&format!("<input id=q><textarea id=t></textarea>{SCRIPT}"));
    run(&mut page, "q.focus()");
    write(&mut page, "draft");
    page.paste(&Clip::from(" 🙂".to_owned()));
    run(&mut page, "take()");
    press(&mut page, "z", COMMAND);
    assert_eq!(
        run(&mut page, "[q.value,q.selectionStart,q.selectionEnd,take()].join()"),
        "draft,5,5,beforeinput historyUndo,input historyUndo"
    );
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(
        run(&mut page, "[q.value,q.selectionStart,take()].join()"),
        "draft 🙂,8,beforeinput historyRedo,input historyRedo"
    );
    run(&mut page, "t.value='one\\ntwo'; t.focus(); t.setSelectionRange(4,7)");
    assert_eq!(page.copy(true).unwrap().text, "two");
    assert_eq!(run(&mut page, "t.value"), "one\n");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[t.value,t.selectionStart,t.selectionEnd].join()"), "one\ntwo,4,7");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "[t.value,t.selectionStart,t.selectionEnd].join()"), "one\n,4,4");
    run(&mut page, "q.focus()");
    press(&mut page, "z", COMMAND);
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value"), "");
    write(&mut page, "new");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.value"), "new");
}

#[test]
fn enter_without_a_submit_button_only_submits_from_the_sole_implicit_field() {
    let mut page =
        load("<form id=f><input id=q><input id=other type=date></form><input id=outside form=f type=hidden>");
    run(
        &mut page,
        "let submissions=0; f.onsubmit=e=>{e.preventDefault(); if(e.submitter===null) submissions++};
         const takeCount=()=>{const count=submissions; submissions=0; return count};",
    );
    for kind in ["date", "month", "week", "time", "datetime-local", "radio", "checkbox"] {
        run(&mut page, &format!("other.type='{kind}'; q.focus()"));
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "takeCount()"), "1", "{kind} must not block text");
        run(&mut page, "other.focus()");
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "takeCount()"), "0", "{kind} must not submit");
    }
    for kind in ["text", "search", "email", "tel", "password", "url", "number"] {
        run(&mut page, &format!("q.type='{kind}'; outside.type='hidden'; q.focus()"));
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "takeCount()"), "1", "one {kind}");
        run(&mut page, &format!("outside.type='{kind}'"));
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "takeCount()"), "0", "two {kind} fields");
    }
}

#[test]
fn enter_resolves_the_live_default_button_after_change() {
    for (action, expected) in [
        ("go.disabled=true", "change"),
        ("f.id='renamed'", "change,click:go,submit:go"),
        ("go.remove()", "change,click:backup,submit:backup"),
        ("go.outerHTML='<button id=fresh>New</button>'", "change,click:fresh,submit:fresh"),
        ("go.setAttribute('form','other')", "change,click:backup,submit:backup"),
        ("go.remove(); backup.remove()", "change,submit:none"),
        ("q.type='button'", "change"),
        ("q.hidden=true", "change"),
    ] {
        let mut page = load(
            "<form id=f><input id=q><button id=go>Go</button><button id=backup>Next</button></form>\
             <form id=other></form>",
        );
        let setup = format!(
            "const log=[];
             document.onclick=e=>log.push('click:'+e.target.id);
             document.onsubmit=e=>{{e.preventDefault(); log.push('submit:'+(e.submitter?.id||'none'))}};
             q.onchange=()=>{{log.push('change'); {action}}}; q.focus()"
        );
        run(&mut page, &setup);
        keys(&mut page, "x Enter");
        assert_eq!(run(&mut page, "log.join()"), expected, "{action}");
    }
}

#[test]
fn enter_does_not_follow_a_change_listener_to_another_form() {
    for initial in ["form=first", ""] {
        let mut page = load(&format!(
            "<input id=q {initial}><form id=first><button id=one>One</button></form>\
             <form id=second><button id=two>Two</button></form>"
        ));
        run(
            &mut page,
            "const log=[];
             document.onclick=e=>log.push(e.target.id);
             document.onsubmit=e=>{e.preventDefault(); log.push(e.target.id)};
             q.onchange=()=>{log.push('change'); q.setAttribute('form','second')}; q.focus()",
        );
        keys(&mut page, "x Enter");
        let state = "[q.form.id,document.activeElement.id,q.value,log].join()";
        assert_eq!(run(&mut page, state), "second,q,x,change", "{initial}");
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "log.join()"), "change,two,second");
        run(&mut page, "q.setAttribute('form','first')");
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "log.join()"), "change,two,second,one,first");
    }
}

#[test]
fn moving_the_field_during_change_does_not_activate_either_form() {
    let mut page = load(
        "<form id=first><input id=q><button>One</button></form>\
         <form id=second><button>Two</button></form>",
    );
    run(
        &mut page,
        "const sent=[]; document.onsubmit=e=>{e.preventDefault(); sent.push(e.target.id)};
         q.onchange=()=>second.appendChild(q); q.focus()",
    );
    keys(&mut page, "x Enter");
    assert_eq!(run(&mut page, "[q.form.id,q.value,sent.length].join()"), "second,x,0");
    run(&mut page, "q.focus()");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "sent.join()"), "second");
}

#[test]
fn enter_and_live_default_styles_follow_the_same_button() {
    let mut page = load(
        "<style>:default {opacity:0.5} form:has(:default) + aside {opacity:0.4}</style>
         <form id=f><input id=q><button id=go>Go</button><input id=photo type=image></form>
         <aside id=hint>Send</aside><section id=bar><input form=f type=submit id=send disabled></section>",
    );
    let script = "let sent=[];
        f.onsubmit=e=>{e.preventDefault(); sent.push(e.submitter?.id)};
        const show=()=>[go,photo,send,hint].map(e=>getComputedStyle(e).opacity).concat(sent.splice(0)).join();
        q.focus(); show()";
    assert_eq!(run(&mut page, script), "0.5,1,1,0.4");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "show()"), "0.5,1,1,0.4,go");
    assert_eq!(run(&mut page, "f.before(bar); show()"), "1,1,0.5,1");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "show()"), "1,1,0.5,1");
    run(&mut page, "send.disabled=false");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "show()"), "1,1,0.5,1,send");
    assert_eq!(run(&mut page, "f.id='renamed'; show()"), "0.5,1,1,0.4");
    assert_eq!(run(&mut page, "go.type='button'; show()"), "1,0.5,1,0.4");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "show()"), "1,0.5,1,0.4,photo");
    assert_eq!(run(&mut page, "send.setAttribute('form','renamed'); show()"), "1,1,0.5,1");
    let removed = "bar.remove(); [go,photo,hint].map(e=>getComputedStyle(e).opacity).join()";
    assert_eq!(run(&mut page, removed), "1,0.5,0.4");
}

#[test]
fn reentrant_composition_end_blur_preserves_refocus_and_the_next_change() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for leave in ["q.blur()", "targetField.focus()"] {
            let mut page = load(&format!("{field}<input id=other value=stay><input id=targetField>"));
            run(
                &mut page,
                "q.value='old'; q.focus(); q.select();
                 const changes=[]; let ends=0, blurs=0;
                 q.onchange=()=>changes.push(q.value); q.onblur=()=>blurs++;
                 q.addEventListener('compositionend',()=>{
                   ends++; other.focus(); q.focus(); q.setSelectionRange(1,3,'backward')
                 })",
            );
            page.compose("A😀B", Some((1, 5)), false);
            run(&mut page, leave);
            let state = "[document.activeElement.id,q.value,other.value,targetField.value,
                          q.selectionStart,q.selectionEnd,q.selectionDirection,ends,blurs,changes].join('|')";
            assert_eq!(run(&mut page, state), "q|A😀B|stay||1|3|backward|1|1|A😀B", "{field} {leave}");
            // Losing the refocused field's baseline would suppress this change.
            write(&mut page, "X");
            assert_eq!(run(&mut page, "changes.join()"), "A😀B");
            let after = "targetField.focus(); [document.activeElement.id,q.value,ends,blurs,changes].join()";
            assert_eq!(run(&mut page, after), "targetField,AXB,1,2,A😀B,AXB");
        }
    }
}

#[test]
fn enter_does_not_submit_after_a_change_listener_refocuses_the_field() {
    let mut page = load("<form id=f><input id=q><button>go</button></form><input id=other>");
    run(
        &mut page,
        "let submits=0; f.onsubmit=e=>{e.preventDefault(); submits++};
         q.addEventListener('change',()=>{other.focus(); q.focus()},{once:true}); q.focus()",
    );
    write(&mut page, "a");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "[document.activeElement.id,q.value,submits].join()"), "q,a,0");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "submits"), "1");
}

#[test]
fn resetting_while_composition_ends_does_not_reveal_validation() {
    let mut page = load("<form id=f><input required id=q></form>");
    run(
        &mut page,
        "let ends=0,changes=0; q.onchange=()=>changes++;
         q.addEventListener('compositionend',()=>{ends++; f.reset()}); q.focus()",
    );
    page.compose("漢", None, false);
    let check = "q.blur(); [ends,changes,q.value,q.matches(':user-invalid,:user-valid')].join()";
    assert_eq!(run(&mut page, check), "1,0,,false");
}

#[test]
fn scripted_changes_during_a_later_focus_do_not_repeat_change_events() {
    for control in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(control);
        run(&mut page, "let changes=[]; q.onchange=()=>changes.push(q.value); q.focus()");
        write(&mut page, "typed");
        assert_eq!(
            run(&mut page, "q.blur(); q.focus(); q.value='script'; q.blur(); changes.join()"),
            "typed"
        );
        run(&mut page, "q.focus()");
        write(&mut page, "x");
        run(&mut page, "q.blur(); q.focus()");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.blur(); changes.join()"), "typed,scriptx,script");
    }
}

#[test]
fn the_first_committed_edit_reveals_validation_and_corrections_update_it_live() {
    for control in ["<input id=q required>", "<textarea id=q required></textarea>"] {
        let mut page = load(&format!(
            "<style>:user-invalid {{opacity:0.2}} :user-valid {{opacity:0.7}}
             form:has(:user-invalid) + aside {{opacity:0.4}}</style>
             <form id=f>{control}</form><aside id=hint>Check your response</aside>"
        ));
        let setup = "let changes=0; q.onchange=()=>changes++;
            const state=()=>[getComputedStyle(q).opacity,getComputedStyle(hint).opacity,changes].join();
            q.focus(); q.value='a'; q.value=''; q.blur(); q.focus(); state()";
        assert_eq!(run(&mut page, setup), "1,1,0");
        keys(&mut page, "a Backspace");
        assert_eq!(run(&mut page, "state()"), "1,1,0");
        assert_eq!(run(&mut page, "q.blur(); state()"), "0.2,0.4,0");
        run(&mut page, "q.focus()");
        write(&mut page, "a");
        assert_eq!(run(&mut page, "state()"), "0.7,1,0");
        assert_eq!(run(&mut page, "q.blur(); q.value=''; state()"), "0.2,0.4,1");
        assert_eq!(run(&mut page, "f.reset(); state()"), "1,1,1");
    }
}

#[test]
fn validation_cues_follow_committed_typing_and_choice_activation() {
    for kind in ["email", "search", "password", "tel", "url", "number"] {
        let mut page = load(&format!("<input id=q type={kind} required>"));
        run(&mut page, "q.focus(); const touched=e=>e.matches(':user-valid,:user-invalid')");
        write(&mut page, "1");
        assert_eq!(run(&mut page, "touched(q)"), "false");
        assert_eq!(
            run(&mut page, "q.blur(); touched(q) && q.matches(':user-valid')===q.validity.valid"),
            "true"
        );
    }
    let mut page = load(
        "<form id=f><input id=c type=checkbox required><input id=a type=radio name=g required>\
         <input id=b type=radio name=g><select id=s required><option value=''>Choose<option>Tea</select>\
         </form><input id=d type=radio name=g required>",
    );
    run(
        &mut page,
        "const state=()=>[c,a,b,s,d].map(e=>e.matches(':user-valid')?'v':e.matches(':user-invalid')?'i':'-').join('');
         c.onclick=e=>e.preventDefault(); c.focus()",
    );
    let space = |page: &mut Page| {
        let key = Key { key: " ".into(), ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
    };
    space(&mut page);
    assert_eq!(run(&mut page, "c.onclick=null; state()"), "-----");
    space(&mut page);
    assert_eq!(run(&mut page, "state()"), "v----");
    space(&mut page);
    assert_eq!(run(&mut page, "a.focus(); state()"), "i----");
    space(&mut page);
    assert_eq!(run(&mut page, "s.focus(); state()"), "iv---");
    keys(&mut page, "ArrowDown");
    assert_eq!(run(&mut page, "state()"), "iv-v-");
    assert_eq!(run(&mut page, "f.requestSubmit(); state()"), "ivvv-");
    assert_eq!(run(&mut page, "f.reset(); state()"), "-----");
}

#[test]
fn range_styles_refresh_on_edit_type_eligibility_and_reset() {
    let mut page = load(
        "<style>
            :in-range {opacity:0.25} :out-of-range {opacity:0.75}
            input:out-of-range + span, fieldset:has(:out-of-range) {opacity:0.5}
         </style><form id=f><fieldset id=box><input id=q type=number min=2 max=5 value=2>
         <span id=hint>Quantity</span></fieldset></form>",
    );
    let setup = "const state=()=>[q,hint,box].map(el=>getComputedStyle(el).opacity).join();
        q.focus(); q.select(); state()";
    let within = "0.25,1,1";
    let beyond = "0.75,0.5,0.5";
    let neither = "1,1,1";
    assert_eq!(run(&mut page, setup), within);
    write(&mut page, "9");
    assert_eq!(run(&mut page, "state()"), beyond);
    for (change, result) in [
        ("q.readOnly=true", neither),
        ("q.readOnly=false", beyond),
        ("box.disabled=true", neither),
        ("box.disabled=false", beyond),
        ("q.max='12'", within),
        ("q.type='text'", neither),
        ("q.type='number'; q.max='5'", beyond),
        ("f.reset()", within),
        ("q.disabled=true", neither),
    ] {
        assert_eq!(run(&mut page, &format!("{change}; state()")), result, "{change}");
    }
}

#[test]
fn length_validation_distinguishes_user_edits_from_script_replacements() {
    for control in ["<input id=q minlength=3>", "<textarea id=q minlength=3></textarea>"] {
        let mut page = load(control);
        run(&mut page, "q.focus(); const invalid=()=>q.matches(':invalid') && q.validity.tooShort");
        write(&mut page, "x");
        assert_eq!(run(&mut page, "invalid()"), "true");
        page.paste(&Clip::from("yz".to_owned()));
        assert_eq!(run(&mut page, "q.matches(':valid')"), "true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "invalid()"), "true");
        let cloned = "const copy=q.cloneNode(true);
            [copy.matches(':invalid'),copy.validity.tooShort,copy.matches(':user-invalid')].join()";
        assert_eq!(run(&mut page, cloned), "true,true,false");
        assert_eq!(run(&mut page, "q.setRangeText('a',0,1); q.matches(':valid')"), "true");
        write(&mut page, "b");
        assert_eq!(run(&mut page, "invalid()"), "true");
        assert_eq!(run(&mut page, "q.value='xx'; q.matches(':valid')"), "true");
        write(&mut page, "c");
        assert_eq!(run(&mut page, "q.maxLength=2; q.validity.tooLong && invalid()===false"), "true");
        assert_eq!(run(&mut page, "q.matches(':invalid')"), "true");
        let clone = "q.blur(); const longer=q.cloneNode(true);
            [q.matches(':user-invalid'),longer.matches(':user-invalid'),longer.validity.tooLong,
             longer.matches(':invalid'),copy.validity.tooShort].join()";
        assert_eq!(run(&mut page, clone), "true,false,true,true,true");
        assert_eq!(run(&mut page, "longer.value='edited'; longer.matches(':valid')"), "true");
    }
}

#[test]
fn edited_length_and_validity_style_follow_input_correction_and_reset() {
    for control in ["<input id=q minlength=3>", "<textarea id=q minlength=3></textarea>"] {
        let mut page = load(&format!(
            "<style>input, textarea, form, div {{ opacity:1 }}
              :invalid {{ opacity:0.5 }} div:has(> form:invalid) {{ opacity:0.25 }}
              form:invalid + aside {{ display:none }}</style>
             <div id=card><form id=f>{control}</form><aside id=hint>Ready</aside></div>"
        ));
        let script = "const state=()=>[q.validity.tooShort,q.matches(':invalid'),
            getComputedStyle(q).opacity, getComputedStyle(f).opacity, getComputedStyle(card).opacity,
            getComputedStyle(hint).display].join(); q.focus(); state()";
        let ok = "false,false,1,1,1,block";
        let invalid = "true,true,0.5,0.5,0.25,none";
        assert_eq!(run(&mut page, script), ok);
        write(&mut page, "ab");
        assert_eq!(run(&mut page, "state()"), invalid);
        write(&mut page, "c");
        assert_eq!(run(&mut page, "state()"), ok);
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "state()"), invalid);
        assert_eq!(run(&mut page, "f.reset(); state()"), ok);
        assert_eq!(run(&mut page, "q.value='a'; state()"), ok);
        assert_eq!(run(&mut page, "q.required=true; q.value=''; q.matches(':invalid')"), "true");
    }
}

#[test]
fn validity_styles_update_when_the_owner_or_another_control_changes() {
    let mut page = load(
        "<style>form,fieldset,input,select,my-city {opacity:1}
            :invalid {opacity:0.5} :valid {opacity:0.75}</style>
         <form id=f><fieldset id=group><input type=radio name=x id=a required>
         <input type=radio name=x id=b><my-city id=town></my-city>
         <select id=choice required><option></option><option>Yes</option></select></fieldset></form>
         <form id=g></form><input id=outside type=checkbox required form=g>",
    );
    let init = "const f = document.getElementById('f');
        customElements.define('my-city', class extends HTMLElement {
            static formAssociated = true;
            constructor(){ super(); this.i=this.attachInternals() }
        });
        const statusOf = el => ({'1':'-', '0.5':'i', '0.75':'v'})[getComputedStyle(el).opacity];
        const check = () => [f,g,group,a,b,town,choice,outside].map(statusOf).join('');
        check()";
    assert_eq!(run(&mut page, init), "iiiiivii");
    for (script, expected) in [
        ("b.click()", "iiivvvii"),
        ("choice.options[0].textContent='Choose'", "vivvvvvi"),
        ("outside.setAttribute('form','f')", "ivvvvvvi"),
        ("f.id='new-id'", "vvvvvvvi"),
        ("town.i.setValidity({customError:true},'Choose a city')", "ivivvivi"),
        ("town.i.setValidity({})", "vvvvvvvi"),
        ("b.name='other'", "iviivvvi"),
        ("group.disabled=true", "vvv----i"),
        ("group.disabled=false; a.checked=true", "vvvvvvvi"),
        ("choice.options[0].value=''", "ivivvvii"),
        ("choice.selectedIndex=1; outside.click()", "vvvvvvvv"),
        ("town.setAttribute('disabled',''); choice.setCustomValidity('No')", "ivivv-iv"),
        ("choice.setCustomValidity(''); choice.disabled=true", "vvvvv--v"),
    ] {
        assert_eq!(run(&mut page, &format!("{script}; check()")), expected, "{script}");
    }
}

#[test]
fn reset_restarts_change_tracking_at_the_default() {
    for field in ["<input id=q value=base>", "<textarea id=q>base</textarea>"] {
        let mut page = load(&format!("<form id=f>{field}</form><button id=other>Next</button>"));
        run(&mut page, "let changes = 0; q.onchange=()=>changes++; q.value='prior'; q.focus(); q.select()");
        write(&mut page, "draft");
        let script = "f.addEventListener('reset', e=>e.preventDefault(), {once:true});
            f.reset(); const kept=q.value; f.reset(); other.focus(); [kept,q.value,changes].join()";
        assert_eq!(run(&mut page, script), "draft,base,0", "{field}");
        run(&mut page, "q.value='prior'; q.focus(); f.reset(); q.select()");
        write(&mut page, "prior");
        assert_eq!(run(&mut page, "other.focus(); changes"), "1", "{field}");
    }
}

#[test]
fn nested_history_commands_apply_only_one_step() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for redo in [false, true] {
            let mut page = load(field);
            run(&mut page, "q.focus()");
            for text in ["a", "b"] {
                page.paste(&Clip::from(text.to_owned()));
            }
            if redo {
                run(&mut page, "document.execCommand('undo'); document.execCommand('undo')");
            }
            run(
                &mut page,
                "let events = [];
                 q.oninput = e => events.push(e.inputType);
                 q.onbeforeinput = e => {
                     q.onbeforeinput = null;
                     document.execCommand(e.inputType === 'historyUndo' ? 'undo' : 'redo');
                 }",
            );
            let modifiers = Modifiers { shift: redo, ..COMMAND };
            press(&mut page, "z", modifiers);
            let kind = if redo { "historyRedo" } else { "historyUndo" };
            assert_eq!(run(&mut page, "[q.value,events].join()"), format!("a,{kind}"));
            press(&mut page, "z", modifiers);
            assert_eq!(run(&mut page, "q.value"), if redo { "ab" } else { "" });
        }
    }
}

#[test]
fn nested_typing_during_undo_keeps_the_new_edit() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(field);
        run(&mut page, "q.focus()");
        write(&mut page, "a");
        run(
            &mut page,
            "let events = [];
             q.oninput = e => events.push(e.inputType);
             q.onbeforeinput = () => {
                 q.onbeforeinput = null;
                 document.execCommand('insertText', false, '😀');
             }",
        );
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "[q.value,q.selectionStart,events].join()"), "a😀,3,insertText");
    }
}

#[test]
fn field_history_respects_cancellation_and_script_changes() {
    let mut page = load(&format!("<form><input id=q value=script></form>{SCRIPT}"));
    run(&mut page, "q.focus(); q.select()");
    write(&mut page, "draft");
    run(&mut page, "take(); q.onbeforeinput=e=>e.preventDefault(); 0");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value + ':' + take()"), "draft:beforeinput historyUndo");
    run(&mut page, "q.onbeforeinput=null; q.readOnly=true");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value + take()"), "draft");
    run(&mut page, "q.readOnly=false; q.onbeforeinput=()=>q.value='script'; 0");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value + ':' + take()"), "script:beforeinput historyUndo");
    run(&mut page, "q.onbeforeinput=null");
    for (reset, expected) in [
        ("q.value='script'", "script"),
        ("q.setRangeText('',6,q.value.length)", "script"),
        ("q.type='password'; q.type='text'", "scriptx"),
        ("q.form.reset()", "script"),
    ] {
        run(&mut page, "q.value='script'; q.setSelectionRange(6,6)");
        write(&mut page, "x");
        run(&mut page, reset);
        run(&mut page, "take()");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.value + take()"), expected, "{reset}");
    }
    run(&mut page, "q.type='password'; q.setSelectionRange(6,6)");
    write(&mut page, "x");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value"), "scriptx");
}

#[test]
fn undo_restores_a_backward_selection_and_cancelled_composition_keeps_redo() {
    let mut page = load("<input id=q value=abcd>");
    run(&mut page, "q.focus(); q.setSelectionRange(4,4)");
    press(&mut page, "ArrowLeft", SHIFT);
    write(&mut page, "x");
    press(&mut page, "z", COMMAND);
    press(&mut page, "ArrowLeft", SHIFT);
    assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join()"), "abcd,2,4");
    keys(&mut page, "End");
    page.compose("q", None, false);
    page.compose("", None, true);
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.value"), "abcx");
}

#[test]
fn scripts_query_and_replay_only_the_focused_fields_edits() {
    let mut page = load(&format!("<input id=q><textarea id=t></textarea>{SCRIPT}"));
    run(&mut page, "q.focus()");
    write(&mut page, "word");
    let enabled = "['undo','redo'].map(k=>document.queryCommandEnabled(k)).join()";
    assert_eq!(run(&mut page, enabled), "true,false");
    run(&mut page, "q.readOnly=true");
    assert_eq!(run(&mut page, enabled), "false,false");
    run(&mut page, "q.readOnly=false; t.focus()");
    assert_eq!(run(&mut page, enabled), "false,false");
    run(&mut page, "q.focus(); take(); q.oninput=()=>log.push(document.execCommand('redo')); 0");
    assert_eq!(run(&mut page, "document.execCommand('undo')"), "true");
    assert_eq!(run(&mut page, "q.value + ':' + take()"), ":input historyUndo,false");
    assert_eq!(run(&mut page, enabled), "false,true");
    assert_eq!(run(&mut page, "document.execCommand('redo') && q.value"), "word");
}

#[test]
fn cancelling_composition_start_preserves_selection_and_redo() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(field);
        run(&mut page, "q.value='abc'; q.focus(); q.setSelectionRange(1,2)");
        write(&mut page, "x");
        press(&mut page, "z", COMMAND);
        run(
            &mut page,
            "let events = [];
             q.addEventListener('compositionstart', e => { events.push('start'); e.preventDefault() });
             q.addEventListener('compositionupdate', () => events.push('update'));
             q.onbeforeinput = () => events.push('before');
             q.oninput = () => events.push('input')",
        );
        page.compose("仮", None, false);
        let state = "[q.value,q.selectionStart,q.selectionEnd,events].join()";
        assert_eq!(run(&mut page, state), "abc,1,2,start");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.value"), "axc");
    }
}

#[test]
fn cancelling_composition_start_changes_nothing_in_editors() {
    let mut page = load("<div id=q contenteditable>abc</div>");
    run(
        &mut page,
        "q.focus(); getSelection().setBaseAndExtent(q.firstChild, 1, q.firstChild, 2);
         let events = [];
         for (const kind of ['compositionstart','compositionupdate','compositionend','beforeinput','input'])
             q.addEventListener(kind, e => events.push(e.type + ':' + e.data));
         const cancel = e => e.preventDefault();
         q.addEventListener('compositionstart', cancel)",
    );
    page.compose("仮", None, false);
    let state = "s = getSelection(); [q.innerHTML,s.anchorOffset,s.focusOffset,events.splice(0)].join()";
    assert_eq!(run(&mut page, state), "abc,1,2,compositionstart:b");
    run(&mut page, "q.removeEventListener('compositionstart', cancel)");
    page.compose("仮", None, false);
    assert_eq!(run(&mut page, "q.textContent"), "a仮c");
}

#[test]
fn deleting_beside_an_object_goes_into_the_text_it_shows() {
    let mut page = load("<div id=q contenteditable></div>");
    let mut after = |html: &str, node: &str, at: u32, command: &str| {
        let script = format!(
            "q.innerHTML = '{html}'; q.focus(); getSelection().collapse({node}, {at});
             document.execCommand('{command}'); q.innerHTML"
        );
        run(&mut page, &script)
    };
    let before = "<object>abc</object>def";
    assert_eq!(after(before, "q.lastChild", 0, "delete"), "<object>ab</object>def");
    let behind = "abc<object>def</object>";
    assert_eq!(after(behind, "q.firstChild", 3, "forwardDelete"), "abc<object>ef</object>");
    // One that shows something else goes as a whole.
    assert_eq!(after("<object data=x.png>abc</object>def", "q.lastChild", 0, "delete"), "def");
}

#[test]
fn composition_does_not_reinstall_marked_text_after_script_replacement() {
    let mut page = load("<input id=q value=draft>");
    run(&mut page, "q.focus(); q.select(); q.onbeforeinput = () => q.type = 'password'");
    page.compose("候補", None, false);
    assert_eq!(run(&mut page, "[q.type,q.value].join()"), "password,draft");

    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for event in ["compositionstart", "compositionupdate", "beforeinput"] {
            let mut page = load(field);
            run(&mut page, "q.value='draft'; q.focus(); q.select()");
            if event != "compositionstart" {
                page.compose("仮", None, false);
            }
            let listener = format!(
                "let inputs = 0; q.oninput = () => inputs++;
                 q.addEventListener('{event}', () => {{ q.value = 'saved' }}, {{once:true}})"
            );
            run(&mut page, &listener);
            page.compose("候補", Some((0, 3)), false);
            assert_eq!(run(&mut page, "[q.value,inputs].join()"), "saved,0", "{event}");
            page.compose("", None, true);
            assert_eq!(run(&mut page, "[q.value,inputs].join()"), "saved,0", "{event}");
        }
    }
}

#[test]
fn composition_uses_live_initial_selection_then_replaces_only_marked_text() {
    for (event, from, to, prefix) in [("compositionupdate", 1, 3, "A"), ("beforeinput", 2, 2, "A😀")] {
        let mut page = load("<textarea id=q>A😀Z</textarea>");
        let setup = format!(
            "q.focus(); q.select();
             q.addEventListener('{event}', () => q.setSelectionRange({from},{to}), {{once:true}})"
        );
        run(&mut page, &setup);
        page.compose("e\u{301}", Some((0, 3)), false);
        assert_eq!(run(&mut page, "q.value"), format!("{prefix}e\u{301}Z"));
        run(&mut page, "q.addEventListener('compositionupdate', () => q.select(), {once:true})");
        page.compose("é", None, true);
        assert_eq!(run(&mut page, "q.value"), format!("{prefix}éZ"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.value"), "A😀Z");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.value"), format!("{prefix}éZ"));
    }
}

#[test]
fn clipboard_edits_commit_marked_text_as_a_separate_undo_step() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for cut in [true, false] {
            let mut page = load(field);
            run(
                &mut page,
                "q.value='old'; q.focus(); q.select();
                 let ends=0; q.addEventListener('compositionend',()=>ends++)",
            );
            page.compose("A😀B", Some((1, 5)), false);
            if cut {
                assert_eq!(page.copy(true).unwrap().text, "😀");
            } else {
                page.paste(&Clip::from("x".to_owned()));
            }
            let edited = if cut { "AB" } else { "AxB" };
            assert_eq!(run(&mut page, "q.value"), edited);
            assert_eq!(run(&mut page, "ends"), "1");
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join()"), "A😀B,1,3");
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "q.value"), "old");
            for expected in ["A😀B", edited] {
                press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
                assert_eq!(run(&mut page, "q.value"), expected);
            }
        }
    }
}

#[test]
fn canceled_cut_leaves_the_ime_free_to_cancel_without_losing_redo() {
    let mut page = load("<input id=q>");
    run(&mut page, "q.focus()");
    write(&mut page, "x");
    press(&mut page, "z", COMMAND);
    run(
        &mut page,
        "let ends=0; q.addEventListener('compositionend',()=>ends++);
         q.onbeforeinput=e=>{ if(e.inputType==='deleteByCut') e.preventDefault() }",
    );
    page.compose("仮", Some((0, 3)), false);
    assert_eq!(page.copy(true).unwrap().text, "仮");
    assert_eq!(run(&mut page, "[q.value,ends].join()"), "仮,0");
    page.compose("", None, true);
    assert_eq!(run(&mut page, "[q.value,ends].join()"), ",1");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.value"), "x");
}

#[test]
fn composition_end_replay_or_refocus_supersedes_pending_clipboard_edits() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for cut in [false, true] {
            for (action, expected) in [
                ("document.execCommand('undo')", "old"),
                ("document.execCommand('undo'); document.execCommand('redo')", "A😀B"),
                ("other.focus(); q.focus()", "A😀B"),
            ] {
                let mut page = load(&format!("{field}<input id=other value=stay>"));
                run(&mut page, "q.value='old'; q.focus(); q.select()");
                page.compose("A😀B", Some((1, 5)), false);
                let setup = format!(
                    "let ends=0, edits=0;
                     q.oninput=e=>{{if(['insertFromPaste','deleteByCut'].includes(e.inputType)) edits++}};
                     q.addEventListener('compositionend',()=>{{
                       ends++; {action}; q.setSelectionRange(1,3,'backward')
                     }})"
                );
                run(&mut page, &setup);
                if cut {
                    assert_eq!(page.copy(true).unwrap().text, "😀");
                } else {
                    page.paste(&Clip::from("stale".to_owned()));
                }
                let state = "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection,
                              document.activeElement.id,other.value,ends,edits].join()";
                assert_eq!(run(&mut page, state), format!("{expected},1,3,backward,q,stay,1,0"), "{action}");
                if expected == "old" {
                    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
                    assert_eq!(run(&mut page, "q.value"), "A😀B");
                } else {
                    press(&mut page, "z", COMMAND);
                    assert_eq!(run(&mut page, "q.value"), "old");
                }
            }
        }
    }
}

#[test]
fn composition_end_selection_redirect_keeps_the_ime_and_paste_as_separate_steps() {
    let mut page = load("<textarea id=q>old</textarea>");
    run(&mut page, "q.focus(); q.select()");
    page.compose("abc", Some((0, 1)), false);
    run(&mut page, "q.addEventListener('compositionend',()=>q.setSelectionRange(1,3,'backward'))");
    page.paste(&Clip::from("X".to_owned()));
    assert_eq!(run(&mut page, "q.value"), "aX");
    press(&mut page, "z", COMMAND);
    let state = "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection].join()";
    assert_eq!(run(&mut page, state), "abc,1,3,backward");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.value"), "old");
}

#[test]
fn composition_end_can_redirect_focus_before_clipboard_mutation() {
    for cut in [true, false] {
        let mut page = load("<textarea id=q></textarea><input id=other value=stay>");
        run(&mut page, "q.focus(); q.addEventListener('compositionend',()=>other.focus())");
        page.compose("draft", Some((0, 5)), false);
        run(&mut page, "let edits=0; document.oninput=()=>edits++");
        if cut {
            assert_eq!(page.copy(true).unwrap().text, "draft");
        } else {
            page.paste(&Clip::from("new".to_owned()));
        }
        let state = "[document.activeElement.id,q.value,other.value,edits].join()";
        assert_eq!(run(&mut page, state), "other,draft,stay,0");
    }
}

#[test]
fn field_history_treats_one_composition_as_a_single_edit() {
    let mut page = load("<textarea id=q>hello</textarea>");
    run(&mut page, "q.focus(); q.setSelectionRange(0,5)");
    page.compose("to", None, false);
    page.compose("とう", None, false);
    page.compose("東", None, true);
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join()"), "hello,0,5");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "[q.value,q.selectionStart,q.selectionEnd].join()"), "東,1,1");
}

/// The caret as the browser is told: its left side and top.
fn caret(page: &Page) -> Option<(i32, i32)> {
    page.caret_area().map(|[x, y, ..]| (x.round() as i32, y.round() as i32))
}

#[test]
fn text_goes_where_one_clicks() {
    let mut page = load(&format!("<div id=e contenteditable>one <b>two</b></div><p>no{SCRIPT}"));
    page.click(37.0, 15.0);
    let before = caret(&page).unwrap();
    assert_eq!(before.0, 36);
    assert!(is_dark(&mut page, 36, before.1 as u32 + 2));
    write(&mut page, "x");
    assert_eq!(
        run(&mut page, "e.innerHTML + take()"),
        "onex <b>two</b>beforeinput insertText x,input insertText x"
    );
    assert_eq!(caret(&page).unwrap().0, 48);
    page.click(86.0, 15.0);
    write(&mut page, "y");
    assert_eq!(run(&mut page, "e.innerHTML"), "onex <b>twyo</b>");
    // Nowhere else
    page.click(13.0, 45.0);
    assert_eq!(caret(&page), None);
    write(&mut page, "z");
    assert_eq!(run(&mut page, "document.body.innerText.trim()"), "onex twyo\n\nno");
}

#[test]
fn inner_text_has_the_case_that_shows() {
    let mut page = load(
        "<p id=a style='text-transform: uppercase'>one <b>two</b></p>
         <p id=b style='text-transform: capitalize'>it's o<i>ne</i> \"two\"</p>",
    );
    assert_eq!(run(&mut page, "a.innerText + '|' + b.innerText"), "ONE TWO|It's One \"Two\"");
    assert_eq!(run(&mut page, "a.textContent"), "one two");
}

#[test]
fn inner_text_leaves_out_white_space_that_does_not_show() {
    let mut page = load("<div id=e></div>");
    for (space, markup, expected) in [
        ("normal", " \t a \n b <br> c <div></div> d ", "a b/c/d"),
        ("pre", " a <br> b <hr> c ", " a / b / c "),
        ("pre", "a\n<hr>\n<hr>b", "a////b"),
        ("break-spaces", "a  ", "a  "),
        ("pre-line", " \n\t a \n b  c\t \n ", "/a/b c/"),
        ("pre-line", "a <b>\n b</b>", "a/b"),
        ("normal", "a <img> b", "a  b"),
        ("normal", "<img> a", " a"),
        ("normal", "a <img>", "a "),
        ("normal", "a<i style='display:inline-block'> b </i>c", "abc"),
        ("normal", "a <i style='white-space:pre'>  b  </i> c", "a   b   c"),
        ("normal", "<table><tr><td> a </td> <td> b </td></tr> <tr><td>c</table>", "a\tb/c"),
    ] {
        run(&mut page, &format!("e.style.whiteSpace = {space:?}; e.innerHTML = {markup:?}"));
        let found = run(&mut page, "e.innerText.replaceAll('\\n', '/')");
        assert_eq!(found, expected, "{space} {markup}");
    }
}

#[test]
fn an_empty_host_has_a_line_to_write_on() {
    let mut page = load("<div id=e contenteditable></div><p>after");
    assert_eq!(run(&mut page, "e.offsetHeight"), "30");
    page.click(100.0, 15.0);
    assert_eq!(caret(&page).map(|caret| caret.0), Some(0));
    write(&mut page, "ab");
    assert_eq!(run(&mut page, "e.innerHTML"), "ab");
    keys(&mut page, "Backspace Backspace");
    assert_eq!(run(&mut page, "e.textContent + e.offsetHeight"), "30");
    assert_eq!(caret(&page).map(|caret| caret.0), Some(0));
}

#[test]
fn enter_changes_nothing_around_the_host() {
    for inside in ["", " ", "<b></b>", "<b> </b>\n", "<div></div>", "<br>"] {
        let mut page = load(&format!(
            "<p>a</p><div id=e contenteditable>{inside}</div><p id=o contenteditable>b</p><p>c"
        ));
        run(&mut page, "getSelection().collapse(e, 0)");
        keys(&mut page, "Enter x");
        assert_eq!(
            run(&mut page, "document.body.children.length + o.outerHTML"),
            "4<p id=\"o\" contenteditable=\"\">b</p>"
        );
        assert_eq!(run(&mut page, "e.innerText.trim() + e.offsetHeight"), "x60", "{inside}");
    }
}

#[test]
fn the_caret_moves_over_empty_lines() {
    let mut page = load("<div id=e contenteditable>ab</div>");
    page.click(390.0, 15.0);
    let top = caret(&page).unwrap().1;
    keys(&mut page, "Enter");
    assert_eq!(caret(&page), Some((0, top + 30)));
    keys(&mut page, "Enter c");
    assert_eq!(run(&mut page, "e.innerHTML"), "<div>ab</div><div><br></div><div>c</div>");
    assert_eq!(caret(&page), Some((12, top + 60)));
    let mut places = Vec::new();
    for _ in 0..5 {
        keys(&mut page, "ArrowLeft");
        places.push(caret(&page).unwrap());
    }
    assert_eq!(places, [(0, top + 60), (0, top + 30), (24, top), (12, top), (0, top)]);
    let mut places = Vec::new();
    for _ in 0..3 {
        keys(&mut page, "ArrowDown");
        places.push(caret(&page).unwrap().1);
    }
    assert_eq!(places, [top + 30, top + 60, top + 60]);
    keys(&mut page, "ArrowUp");
    write(&mut page, "x");
    assert_eq!(run(&mut page, "e.innerHTML"), "<div>ab</div><div>x</div><div>c</div>");
    page.click(200.0, 75.0);
    keys(&mut page, "ArrowLeft Backspace");
    assert_eq!(run(&mut page, "e.innerHTML"), "<div>ab</div><div>xc</div>");
}

#[test]
fn pasted_plaintext_breaks_recheck_locks_on_delete_and_history_replay() {
    for (key, offset) in [("Backspace", 4), ("Delete", 3)] {
        let mut page = load(
            "<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>a<span></span></div>",
        );
        run(&mut page, "q.focus(); const s=getSelection(); s.collapse(q.firstChild,1)");
        page.paste(&Clip::from("\r\nb\r\n".to_owned()));
        let pasted = "a\nb\n<br><span></span>";
        assert_eq!(run(&mut page, "q.innerHTML"), pasted);
        run(
            &mut page,
            "let edits=0; q.oninput=()=>edits++;
             const lock=()=>q.addEventListener('beforeinput',()=>{
                 q.querySelector('br').contentEditable='false'
             },{once:true});
             const unlock=()=>q.querySelector('br').removeAttribute('contenteditable');
             lock()",
        );
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "edits"), "0");
        run(&mut page, &format!("unlock(); s.collapse(q.firstChild,{offset}); lock()"));
        keys(&mut page, key);
        assert_eq!(run(&mut page, "edits"), "0");
        run(&mut page, "unlock()");
        keys(&mut page, key);
        assert_eq!(run(&mut page, "q.innerHTML"), "a\nb<span></span>");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML"), pasted);
        run(&mut page, "lock()");
        let redo = Modifiers { shift: true, ..COMMAND };
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "edits"), "2");
        run(&mut page, "unlock()");
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML"), "a\nb<span></span>");
    }
}

#[test]
fn nested_paste_undo_supersedes_keyboard_deletion_and_preserves_redo() {
    for key in ["Backspace", "Delete"] {
        let mut page = load("<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>ab</div>");
        run(&mut page, "q.focus(); getSelection().collapse(q.firstChild,1)");
        page.paste(&Clip::from("\nx\n".to_owned()));
        run(
            &mut page,
            "const edits=[]; q.oninput=e=>edits.push(e.inputType);
             q.addEventListener('beforeinput',()=>document.execCommand('undo'),{once:true})",
        );
        keys(&mut page, key);
        assert_eq!(run(&mut page, "[q.innerHTML,edits].join()"), "ab,historyUndo");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), "a\nx\nb");
    }
}

#[test]
fn indent_and_outdent_move_adjacent_items_together_and_preserve_existing_children() {
    for tag in ["ol", "ul"] {
        let mut page = load(&format!(
            "<div id=q contenteditable><{tag}><li>A<{tag}><li>old</li></{tag}></li>\
             <li><b>B</b></li><li>C</li><li>D</li></{tag}></div>"
        ));
        run(
            &mut page,
            "q.focus(); const original=q.innerHTML, list=q.firstChild, b=list.children[1], c=list.children[2];
             getSelection().setBaseAndExtent(c.firstChild,1,b.firstChild.firstChild,0)",
        );
        let nested = format!(
            "<{tag}><li>A<{tag}><li>old</li><li><b>B</b></li><li>C</li></{tag}></li><li>D</li></{tag}>"
        );
        assert_eq!(run(&mut page, "document.execCommand('indent')"), "true");
        assert_eq!(run(&mut page, "q.innerHTML"), nested);
        assert_eq!(run(&mut page, "document.execCommand('outdent')"), "true");
        assert_eq!(run(&mut page, "q.innerHTML===original && b.nextSibling===c"), "true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML"), nested);
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        let redo = Modifiers { shift: true, ..COMMAND };
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML"), nested);
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    }
}

#[test]
fn outdent_preserves_the_order_of_unselected_following_items() {
    let mut page = load(
        "<div id=q contenteditable><ul><li>A<ol><li>B</li><li>C</li><li>D</li></ol></li>\
         <li>E</li></ul></div>",
    );
    run(
        &mut page,
        "q.focus(); const inner=q.querySelector('ol'); getSelection().setBaseAndExtent(inner,0,inner,2);
         document.execCommand('outdent')",
    );
    assert_eq!(
        run(&mut page, "q.innerHTML"),
        "<ul><li>A</li><li>B</li><li>C<ol><li>D</li></ol></li><li>E</li></ul>"
    );
}

#[test]
fn outdent_keeps_the_text_after_a_nested_list_behind_its_items() {
    let mut page = list_editor("<ol><li>foo<ol><li>[bar]</li></ol>baz</li></ol>");
    assert_eq!(run(&mut page, "document.execCommand('outdent')"), "true");
    assert_eq!(run(&mut page, "q.innerHTML"), "<ol><li>foo</li><li>bar</li><li>baz</li></ol>");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
}

#[test]
fn adjacent_item_commands_and_replay_recheck_locked_descendants() {
    let mut page =
        load("<div id=q contenteditable><ul><li>A</li><li>B</li><li>C<span id=t>tail</span></li></ul></div>");
    run(
        &mut page,
        "q.focus(); const list=q.firstChild, original=q.innerHTML;
         getSelection().setBaseAndExtent(list.children[1].firstChild,0,list.lastChild.firstChild,1);
         const lock=()=>t.contentEditable='false', unlock=()=>t.removeAttribute('contenteditable');
         let edits=0; q.oninput=()=>edits++; lock()",
    );
    assert_eq!(run(&mut page, "document.execCommand('indent')"), "false");
    assert_eq!(run(&mut page, "unlock(); q.innerHTML===original && edits===0"), "true");
    run(&mut page, "document.execCommand('indent'); const nested=q.innerHTML; lock()");
    assert_eq!(run(&mut page, "document.execCommand('outdent')"), "false");
    for redo in [false, true] {
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        run(&mut page, "lock()");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "edits"), if redo { "2" } else { "1" });
        run(&mut page, "unlock()");
        press(&mut page, "z", modifiers);
        let check = if redo { "q.innerHTML===nested" } else { "q.innerHTML===original" };
        assert_eq!(run(&mut page, check), "true");
    }
}

#[test]
fn enter_after_styled_nested_text_splits_then_exits_one_level() {
    for (outer, inner) in [("ol", "ul"), ("ul", "ol")] {
        let mut page = load(&format!(
            "<div id=q contenteditable><{outer}><li>parent<{inner}><li><strong>abc</strong></li>\
             </{inner}></li><li>tail</li></{outer}></div>"
        ));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), original=q.innerHTML;
             s.collapse(q.querySelector('strong').firstChild,3)",
        );
        let empty = "<li><strong><br></strong></li>";
        let split = format!(
            "<{outer}><li>parent<{inner}><li><strong>abc</strong></li>{empty}</{inner}></li>\
             <li>tail</li></{outer}>"
        );
        let exited = format!(
            "<{outer}><li>parent<{inner}><li><strong>abc</strong></li></{inner}></li>{empty}\
             <li>tail</li></{outer}>"
        );
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "q.innerHTML"), split);
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "q.innerHTML"), exited);
        assert_eq!(run(&mut page, "q.firstChild.children[1].contains(s.anchorNode)"), "true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML"), split);
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        let redo = Modifiers { shift: true, ..COMMAND };
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML"), split);
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML"), exited);
    }
}

#[test]
fn nested_empty_item_exit_and_history_recheck_protected_descendants() {
    let mut page = load(
        "<div id=q contenteditable><ul><li>parent<ol><li><em><br></em></li></ol>\
         <span contenteditable=false>fixed</span></li></ul></div>",
    );
    run(
        &mut page,
        "q.focus(); const em=q.querySelector('em'), original=q.innerHTML, fixed=q.querySelector('span');
         getSelection().collapse(em,0); let edits=0; q.oninput=()=>edits++;
         const lock=()=>q.addEventListener('beforeinput',()=>{em.firstChild.contentEditable='false'},
           {once:true}), unlock=()=>em.firstChild.removeAttribute('contenteditable'); lock()",
    );
    keys(&mut page, "Enter");
    run(&mut page, "unlock()");
    assert_eq!(run(&mut page, "[q.innerHTML===original,edits].join()"), "true,0");
    keys(&mut page, "Enter");
    let exited = "<ul><li>parent<span contenteditable=\"false\">fixed</span></li><li><em><br></em></li></ul>";
    assert_eq!(run(&mut page, "q.innerHTML"), exited);
    for redo in [false, true] {
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        run(&mut page, "lock()");
        press(&mut page, "z", modifiers);
        run(&mut page, "unlock()");
        assert_eq!(run(&mut page, "edits"), if redo { "2" } else { "1" });
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "fixed.parentNode===q.firstChild.firstChild"), "true");
        if redo {
            assert_eq!(run(&mut page, "q.innerHTML"), exited);
        } else {
            assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        }
    }
}

#[test]
fn numbered_list_paste_splits_paragraphs_without_empty_halves() {
    let list = "<ol start=\"8\" reversed=\"\"><li>A</li><li value=\"3\">B</li></ol>";
    for (body, caret, expected) in [
        ("ab", "s.collapse(p.firstChild,0)", format!("{list}<p>ab</p>")),
        ("ab", "s.collapse(p.firstChild,1)", format!("<p>a</p>{list}<p>b</p>")),
        ("ab", "s.collapse(p.firstChild,2)", format!("<p>ab</p>{list}")),
        ("<br>", "s.collapse(p,0)", list.to_owned()),
    ] {
        let mut page =
            load(&format!("<div id=q contenteditable><ul><li><p>{body}</p></li><li>tail</li></ul></div>"));
        run(&mut page, "q.focus(); const p=q.querySelector('p'), s=getSelection(), original=q.innerHTML");
        run(&mut page, caret);
        page.paste(&Clip { text: "ignored".into(), html: Some(list.into()) });
        let result = format!("<ul><li>{expected}</li><li>tail</li></ul>");
        assert_eq!(run(&mut page, "q.innerHTML"), result, "{caret}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), result);
    }
}

#[test]
fn list_paste_keeps_independent_counters_inside_items_and_never_directly_under_lists() {
    let html = "<ol start=7 onclick='bad()'><li>X</li><li value=12>Y</li></ol>";
    let nested = "<ol start=\"7\"><li>X</li><li value=\"12\">Y</li></ol>";
    for (caret, expected) in [
        ("s.collapse(t,1)", format!("<li><em>a</em>{nested}<em>b</em></li>")),
        ("s.collapse(list,1)", format!("<li><em>ab</em></li><li>{nested}</li>")),
    ] {
        let mut page = load("<div id=q contenteditable><ol><li><em>ab</em></li><li>tail</li></ol></div>");
        run(
            &mut page,
            "q.focus(); const list=q.firstChild, s=getSelection(), t=q.querySelector('em').firstChild,
             original=q.innerHTML",
        );
        run(&mut page, caret);
        page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
        assert_eq!(run(&mut page, "list.innerHTML"), format!("{expected}<li>tail</li>"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    }
}

#[test]
fn bare_numbered_items_get_a_list_and_matching_items_can_replace_siblings() {
    let mut page = load("<div id=q contenteditable><p>ab</p></div>");
    run(&mut page, "q.focus(); const s=getSelection(); s.collapse(q.firstChild.firstChild,1)");
    let items = "<li value=5>X</li><li>Y</li>";
    page.paste(&Clip { text: "ignored".into(), html: Some(items.into()) });
    assert_eq!(run(&mut page, "q.innerHTML"), "<p>a</p><ol><li value=\"5\">X</li><li>Y</li></ol><p>b</p>");
    run(&mut page, "const list=q.querySelector('ol'); s.setBaseAndExtent(list,1,list,2)");
    page.paste(&Clip { text: "ignored".into(), html: Some("<ol><li>Z</li></ol>".into()) });
    assert_eq!(run(&mut page, "list.innerHTML"), "<li value=\"5\">X</li><li>Z</li>");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "list.innerHTML"), "<li value=\"5\">X</li><li>Y</li>");
    run(&mut page, "s.collapse(list,1)");
    let mixed = "<ul><li>A</li></ul><ol start=9><li>B</li></ol>";
    page.paste(&Clip { text: "ignored".into(), html: Some(mixed.into()) });
    assert_eq!(
        run(&mut page, "list.innerHTML"),
        "<li value=\"5\">X</li><li><ul><li>A</li></ul></li>\
         <li><ol start=\"9\"><li>B</li></ol></li><li>Y</li>"
    );
}

#[test]
fn rich_list_paste_splits_inline_markup_and_rejoins_the_suffix_in_one_step() {
    for tag in ["ul", "ol"] {
        let mut page = load(&format!(
            "<div id=q contenteditable><{tag}><li><em>abcd</em></li><li>tail</li></{tag}></div>"
        ));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild, original=q.innerHTML;
             s.setBaseAndExtent(t,1,t,3); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
        );
        let html = format!("<{tag}><li><b onclick='bad()'>X</b></li>\n<li>Y</li><li>Z</li></{tag}>");
        page.paste(&Clip { text: "ignored".into(), html: Some(html) });
        let joined =
            format!("<{tag}><li><em>a</em><b>X</b></li><li>Y</li><li>Z<em>d</em></li><li>tail</li></{tag}>");
        assert_eq!(run(&mut page, "q.innerHTML"), joined);
        assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "[q.innerHTML===original,String(s)].join()"), "true,bc");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), joined);
        write(&mut page, "!");
        assert_eq!(run(&mut page, "q.textContent"), "aXYZ!dtail");
    }
}

#[test]
fn bare_list_paste_and_history_respect_a_newly_locked_suffix() {
    let mut page = load("<div id=q contenteditable><ul><li>ab<b><span id=tail>cd</span></b></li></ul></div>");
    run(
        &mut page,
        "q.focus(); getSelection().collapse(q.querySelector('li').firstChild,1);
         const original=q.innerHTML, lock=()=>q.addEventListener('beforeinput',()=>{
             tail.contentEditable='false'
         },{once:true}), unlock=()=>tail.removeAttribute('contenteditable');
         let edits=0; q.oninput=()=>edits++; lock()",
    );
    let clip = Clip { text: "ignored".into(), html: Some("<li>X</li><li>Y</li>".into()) };
    page.paste(&clip);
    run(&mut page, "unlock()");
    assert_eq!(run(&mut page, "[q.innerHTML===original,edits].join()"), "true,0");
    page.paste(&clip);
    let joined = "<ul><li>aX</li><li>Yb<b><span id=\"tail\">cd</span></b></li></ul>";
    assert_eq!(run(&mut page, "q.innerHTML"), joined);
    for redo in [false, true] {
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        run(&mut page, "lock()");
        press(&mut page, "z", modifiers);
        run(&mut page, "unlock()");
        assert_eq!(run(&mut page, "edits"), if redo { "2" } else { "1" });
        press(&mut page, "z", modifiers);
        if redo {
            assert_eq!(run(&mut page, "q.innerHTML"), joined);
        } else {
            assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        }
    }
}

#[test]
fn heading_joins_keep_styled_nodes_and_recheck_descendants_on_undo_and_redo() {
    for (first, last) in [("h2", "p"), ("p", "h3")] {
        for key in ["Backspace", "Delete"] {
            let mut page = load(&format!(
                "<div id=q contenteditable><{first}><em>ab</em></{first}>\
                 <{last}><strong>cd<span style='color:red'>ef</span></strong></{last}></div>"
            ));
            run(
                &mut page,
                "q.focus(); const s=getSelection(), original=q.innerHTML, bold=q.querySelector('strong'),
                 tail=bold.lastChild, left=q.querySelector('em').firstChild;
                 const lock=()=>q.addEventListener('beforeinput',()=>{tail.contentEditable='false'},
                   {once:true}), unlock=()=>tail.removeAttribute('contenteditable');
                 let edits=0; q.oninput=()=>edits++",
            );
            let caret = if key == "Delete" { "s.collapse(left,2)" } else { "s.collapse(bold.firstChild,0)" };
            run(&mut page, caret);
            run(&mut page, "lock()");
            keys(&mut page, key);
            run(&mut page, "unlock()");
            assert_eq!(run(&mut page, "[q.innerHTML===original,edits].join()"), "true,0", "{key}");
            let joined = format!("<{first}><em>ab</em>{}</{first}>", run(&mut page, "bold.outerHTML"));
            keys(&mut page, key);
            assert_eq!(run(&mut page, "q.innerHTML"), joined, "{key}");
            for redo in [false, true] {
                let modifiers = Modifiers { shift: redo, ..COMMAND };
                run(&mut page, "lock()");
                press(&mut page, "z", modifiers);
                run(&mut page, "unlock()");
                assert_eq!(run(&mut page, "edits"), if redo { "2" } else { "1" });
                press(&mut page, "z", modifiers);
                let same = "q.querySelector('strong')===bold && bold.lastChild===tail";
                assert_eq!(run(&mut page, same), "true");
                if redo {
                    assert_eq!(run(&mut page, "q.innerHTML"), joined);
                } else {
                    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
                }
            }
        }
    }
}

#[test]
fn deleting_list_and_paragraph_boundaries_joins_lines_in_one_history_step() {
    for key in ["Backspace", "Delete"] {
        for (html, from, to, expected) in [
            ("abc<ul><li>def</li></ul>ghi", "q.firstChild", "li.firstChild", "abcdefghi"),
            ("abc  <ol><li> def </li></ol>  ghi", "q.firstChild", "li.firstChild", "abcdefghi"),
            (
                "abc<ul><li>def</li><li>ghi</li></ul>jkl",
                "q.firstChild",
                "li.nextSibling.firstChild",
                "abcghijkl",
            ),
            (
                "abc<ul><li>def</li><li>ghi</li></ul>jkl",
                "q.firstChild",
                "li.firstChild",
                "abcdef<ul><li>ghi</li></ul>jkl",
            ),
            ("abc<ul><li>def</li></ul>ghi", "li.firstChild", "q.lastChild", "abc<ul><li>defghi</li></ul>"),
            ("<p>abc</p><p>def</p>", "q.firstChild.firstChild", "q.lastChild.firstChild", "<p>abcdef</p>"),
        ] {
            let mut page = load(&format!("<div contenteditable id=q>{html}</div>"));
            run(
                &mut page,
                &format!(
                    "q.focus(); const li=q.querySelector('li'), a={from}, b={to};
                     getSelection().setBaseAndExtent(b,0,a,a.length)"
                ),
            );
            keys(&mut page, key);
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{key}: {html}");
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "q.innerHTML"), html, "{key}: {html}");
            press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{key}: {html}");
        }
    }
}

/// Puts `html` in an editor, with the selection between `[` or `{` and `]` or
/// `}`. Square ones are in the text, the others beside it. `reports` has the
/// target ranges as paths of child indexes from the editor.
fn list_editor(html: &str) -> Page {
    let mut page = load("<div contenteditable id=q></div>");
    run(
        &mut page,
        &format!(
            "q.innerHTML=`{html}`; const ends=[];
             for (const mark of ['[','{{',']','}}']) {{
                 const walk=document.createTreeWalker(q,4);
                 for (let t; t=walk.nextNode();) {{
                     const at=t.data.indexOf(mark), parent=t.parentNode;
                     if (at<0) continue;
                     const index=[...parent.childNodes].indexOf(t);
                     t.deleteData(at,1);
                     if ('[]'.includes(mark)) ends.push([t,at]);
                     else {{
                         ends.push([parent,index+(at ? 1 : 0)]);
                         if (!t.length) t.remove();
                     }}
                     break;
                 }}
             }}
             q.focus(); getSelection().setBaseAndExtent(...ends[0],...ends[1]);
             const original=q.innerHTML, reports=[]; let edits=0;
             const path=n=>n===q ? [] : [...path(n.parentNode),[...n.parentNode.childNodes].indexOf(n)];
             const place=(n,at)=>path(n).join('.')+':'+at;
             q.addEventListener('beforeinput',e=>{{
                 for (const r of e.getTargetRanges())
                     reports.push(place(r.startContainer,r.startOffset)+' '+place(r.endContainer,r.endOffset));
             }});
             q.addEventListener('input',()=>edits++)"
        ),
    );
    page
}

/// Checks what is reported and what is left, and that history has both.
fn check_list_deletion(key: &str, html: &str, reported: &str, expected: &str) {
    let mut page = list_editor(html);
    keys(&mut page, key);
    assert_eq!(run(&mut page, "reports.join()"), reported, "{key}: {html}");
    assert_eq!(run(&mut page, "q.innerHTML"), expected, "{key}: {html}");
    assert_eq!(run(&mut page, "edits"), "1", "{key}: {html}");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{key}: {html}");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected, "{key}: {html}");
}

#[test]
fn backspace_in_lists_reports_and_joins_the_facing_ends_of_items() {
    for (html, reported, expected) in [
        ("<ul><li>a</li><li>[]b</li></ul>", "0.0.0:1 0.1.0:0", "<ul><li>ab</li></ul>"),
        ("<ul><li>a<br></li><li>[]b</li></ul>", "0.0:1 0.1.0:0", "<ul><li>ab</li></ul>"),
        ("<ul><li>a</li><li>[]b<br>c</li></ul>", "0.0.0:1 0.1.0:0", "<ul><li>ab</li><li>c</li></ul>"),
        ("<ul><li>a</li><li>{}<br></li></ul>", "0.0.0:1 0.1:1", "<ul><li>a</li></ul>"),
        ("<ul><li>a  </li><li> []b</li></ul>", "0.0.0:1 0.1.0:1", "<ul><li>ab</li></ul>"),
        ("<ul><li><p>a</p></li><li>[]b</li></ul>", "0.0.0.0:1 0.1.0:0", "<ul><li><p>ab</p></li></ul>"),
        ("<ul><li>a<ul><li>[]b</li></ul></li></ul>", "0.0.0:1 0.0.1.0.0:0", "<ul><li>ab</li></ul>"),
        (
            "<ul><li>a</li></ul><ol><li>[]b</li><li>c</li></ol>",
            "0.0.0:1 1.0.0:0",
            "<ul><li>ab</li></ul><ol><li>c</li></ol>",
        ),
        ("abc<ul><li>[]def</li></ul>ghi", "0:3 1.0.0:0", "abcdefghi"),
        ("<dl><dt>a</dt><dd>[]b</dd></dl>", "0.0.0:1 0.1.0:0", "<dl><dt>ab</dt></dl>"),
        ("<dl><dt><br></dt><dd>[]b</dd></dl>", "0.0:0 0.1.0:0", "<dl><dd>b</dd></dl>"),
    ] {
        check_list_deletion("Backspace", html, reported, expected);
    }
}

#[test]
fn delete_in_lists_reports_and_joins_the_facing_ends_of_items() {
    for (html, reported, expected) in [
        ("<ul><li>a[]</li><li>b</li></ul>", "0.0.0:1 0.1.0:0", "<ul><li>ab</li></ul>"),
        ("<ul><li>a[]<br></li><li>b</li></ul>", "0.0.0:1 0.1.0:0", "<ul><li>ab</li></ul>"),
        ("<ul><li>a[]</li><li>b<br>c</li></ul>", "0.0.0:1 0.1.0:0", "<ul><li>ab</li><li>c</li></ul>"),
        ("<ul><li>a[]</li><li><br></li></ul>", "0.0.0:1 0.1:1", "<ul><li>a</li></ul>"),
        ("<ul><li>{}<br></li><li>b</li></ul>", "0.0:0 0.1.0:0", "<ul><li>b</li></ul>"),
        ("<ul><li>a[]</li><li><p>b</p></li></ul>", "0.0.0:1 0.1.0.0:0", "<ul><li>ab</li></ul>"),
        (
            "<ol><li>a[]</li></ol><ul><li>b</li><li>c</li></ul>",
            "0.0.0:1 1.0.0:0",
            "<ol><li>ab</li></ol><ul><li>c</li></ul>",
        ),
        ("<dl><dt>a[]</dt><dd>b</dd></dl>", "0.0.0:1 0.1.0:0", "<dl><dt>ab</dt></dl>"),
    ] {
        check_list_deletion("Delete", html, reported, expected);
    }
}

#[test]
fn deleting_selected_items_keeps_the_others_and_never_an_empty_list() {
    for key in ["Backspace", "Delete"] {
        for (html, reported, expected) in [
            ("<ul><li>a[b</li><li>c]d</li></ul>", "0.0.0:1 0.1.0:1", "<ul><li>ad</li></ul>"),
            // The spaces of the items that stay are as they were.
            (
                "<ul><li>a </li>{<li>b</li>}<li> c  d</li></ul>",
                "0:1 0:2",
                "<ul><li>a </li><li> c  d</li></ul>",
            ),
            ("<ul><li>a</li>{<li>b</li>}</ul>", "0.1.0:0 0.1.0:1", "<ul><li>a</li><li><br></li></ul>"),
            ("{<ul><li>a</li><li>b</li></ul>}", "0.0.0:0 0.1.0:1", "<ul><li><br></li></ul>"),
            (
                "{<ul><li>a</li><li contenteditable=\"false\">b</li></ul>}",
                "0.0.0:0 0:2",
                "<ul><li><br></li></ul>",
            ),
            (
                "<ul><li>[a</li><li><ul><li>}b</li></ul></li></ul>",
                "0.0.0:0 0.1.0.0:0",
                "<ul><li><ul><li>b</li></ul></li></ul>",
            ),
        ] {
            check_list_deletion(key, html, reported, expected);
        }
    }
}

#[test]
fn redo_deletes_a_locked_part_again_unless_more_was_locked_since() {
    let redo = Modifiers { shift: true, ..COMMAND };
    let chip = "<span contenteditable=\"false\">@x</span>";
    for (key, html) in [("Backspace", format!("<p>a{chip}[]b</p>")), ("Delete", format!("<p>a[]{chip}b</p>"))]
    {
        let mut page = list_editor(&html);
        keys(&mut page, key);
        assert_eq!(run(&mut page, "q.textContent"), "ab", "{key}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{key}");
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.textContent"), "ab", "{key}");
    }
    for key in ["Backspace", "Delete"] {
        let html = "{<ul><li>a</li><li contenteditable=\"false\">b</li><li><i>c</i></li></ul>}";
        let mut page = list_editor(html);
        keys(&mut page, key);
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{key}");
        run(&mut page, "const i=q.querySelector('i'); i.contentEditable='false'; 0");
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.textContent"), "abc", "{key}");
        run(&mut page, "i.removeAttribute('contenteditable'); 0");
        press(&mut page, "Z", redo);
        assert_eq!(run(&mut page, "q.innerHTML"), "<ul><li><br></li></ul>", "{key}");
    }
}

#[test]
fn deleting_in_the_only_empty_item_reports_and_removes_the_list() {
    for key in ["Backspace", "Delete"] {
        for tag in ["ul", "ol"] {
            let mut page = list_editor(&format!("<{tag}><li>{{}}<br></li></{tag}>"));
            keys(&mut page, key);
            assert_eq!(run(&mut page, "[reports,edits].join('|')"), ":0 :1|1", "{key}: {tag}");
            assert_eq!(run(&mut page, "q.querySelector('ul,ol,li')===null"), "true", "{key}: {tag}");
            write(&mut page, "x");
            assert_eq!(run(&mut page, "q.textContent"), "x", "{key}: {tag}");
        }
        let html = "<ul><li>a</li><li><ol><li>{}<br></li></ol></li></ul>";
        check_list_deletion(key, html, "0.1:0 0.1:1", "<ul><li>a</li><li><br></li></ul>");
    }
}

#[test]
fn an_empty_item_stays_with_the_list_that_is_in_it() {
    let mut page = list_editor("<ul><li><br><ul><li>[]b</li></ul></li></ul>");
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "q.textContent"), "b");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
}

#[test]
fn locked_items_do_not_join_and_nothing_is_reported_as_deleted() {
    for (key, html, reported) in [
        ("Backspace", "<ul><li contenteditable=\"false\">a</li><li>[]b</li></ul>", "0.1.0:0 0.1.0:0"),
        ("Delete", "<ul><li>a[]</li><li contenteditable=\"false\">b</li></ul>", "0.0.0:1 0.0.0:1"),
    ] {
        let mut page = list_editor(html);
        keys(&mut page, key);
        assert_eq!(run(&mut page, "reports.join()"), reported, "{key}");
        assert_eq!(run(&mut page, "[q.innerHTML===original,edits].join()"), "true,0", "{key}");
    }
}

#[test]
fn list_deletion_follows_the_selection_that_a_listener_leaves() {
    let mut page = list_editor("<ul><li>a</li><li>[]b</li><li>c</li></ul>");
    run(
        &mut page,
        "q.addEventListener('beforeinput',()=>getSelection().collapse(q.querySelectorAll('li')[2].firstChild,0),
             {once:true})",
    );
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "q.innerHTML"), "<ul><li>a</li><li>bc</li></ul>");
}

#[test]
fn scripted_deletion_keeps_the_lines_of_joined_items() {
    let mut page = list_editor("<ul><li>a</li><li>[]b</li></ul>");
    run(&mut page, "document.execCommand('delete')");
    assert_eq!(run(&mut page, "q.innerHTML"), "<ul><li>a<br>b</li></ul>");
}

#[test]
fn scripts_join_lines_along_with_the_mentions_in_them() {
    let chip = "<b contenteditable=\"false\">@<i>x</i></b>";
    for (command, html, expected) in [
        ("delete", format!("<p>A</p><p>[]B {chip}</p>"), format!("<p>AB {chip}</p>")),
        ("forwarddelete", format!("<p>A[]</p><p>B {chip}</p>"), format!("<p>AB {chip}</p>")),
        ("delete", format!("<p>A[b</p><p>c]B {chip}</p>"), format!("<p>AB {chip}</p>")),
        ("insertParagraph", format!("<p>A[]B {chip}</p>"), format!("<p>A</p><p>B {chip}</p>")),
    ] {
        let mut page = list_editor(&html);
        assert_eq!(run(&mut page, &format!("document.execCommand('{command}')")), "true", "{html}");
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{html}");
        assert_eq!(
            run(&mut page, "document.execCommand('undo')+q.innerHTML"),
            format!("true{}", html.replace(['[', ']'], ""))
        );
        assert_eq!(run(&mut page, "document.execCommand('redo')+q.innerHTML"), format!("true{expected}"));
        assert_eq!(run(&mut page, "document.execCommand('redo')"), "false", "{html}");
        // What the page locks later stays where it is.
        run(&mut page, "q.querySelector('i').parentNode.parentNode.contentEditable='false'");
        assert_eq!(run(&mut page, "document.execCommand('undo')"), "false", "{html}");
    }
}

#[test]
fn deleting_a_block_boundary_moves_mentions_but_nothing_that_a_listener_locked() {
    for key in ["Backspace", "Delete"] {
        for (html, joined) in [
            (
                "abc<ul><li>def<span contenteditable=\"false\">locked</span></li></ul>ghi",
                "abef<span contenteditable=\"false\">locked</span>ghi",
            ),
            (
                "<p>abc</p><p>def<span contenteditable=\"false\">locked</span></p>",
                "<p>abef<span contenteditable=\"false\">locked</span></p>",
            ),
        ] {
            let mut page = load(&format!("<div contenteditable id=q>{html}</div>"));
            run(
                &mut page,
                "q.focus(); const walk=document.createTreeWalker(q,4), a=walk.nextNode(), b=walk.nextNode();
                 const chip=q.querySelector('span'); chip.removeAttribute('contenteditable');
                 q.addEventListener('beforeinput',()=>{chip.contentEditable='false'},{once:true});
                 getSelection().setBaseAndExtent(a,2,b,1); let edits=0; q.oninput=()=>edits++",
            );
            keys(&mut page, key);
            assert_eq!(run(&mut page, "q.innerHTML"), html);
            assert_eq!(run(&mut page, "edits"), "0");
            keys(&mut page, key);
            assert_eq!(run(&mut page, "q.innerHTML"), joined);
            assert_eq!(run(&mut page, "edits"), "1");
        }
    }
}

#[test]
fn keys_join_lines_along_with_the_mentions_in_them() {
    let chip = "<b contenteditable=\"false\">@<i>x</i></b>";
    for (key, html, expected, reported) in [
        ("Backspace", format!("<p>A</p><p>[]B {chip}</p>"), format!("<p>AB {chip}</p>"), "0.0:1 1.0:0"),
        ("Delete", format!("<p>A[]</p><p>B {chip}</p>"), format!("<p>AB {chip}</p>"), "0.0:1 1.0:0"),
        ("Backspace", format!("<p>A{chip}</p><p>[]B</p>"), format!("<p>A{chip}B</p>"), "0:2 1.0:0"),
        ("Delete", format!("<p>A[]</p><p>{chip}B</p>"), format!("<p>A{chip}B</p>"), "0.0:1 1:0"),
        (
            "Backspace",
            format!("<ul><li>A</li><li>[]B {chip}</li></ul>"),
            format!("<ul><li>AB {chip}</li></ul>"),
            "0.0.0:1 0.1.0:0",
        ),
    ] {
        let mut page = list_editor(&html);
        keys(&mut page, key);
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{html}");
        assert_eq!(run(&mut page, "[reports,edits].join('|')"), format!("{reported}|1"), "{html}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{html}");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{html}");
    }
}

#[test]
fn plaintext_delete_at_the_last_blank_line_preserves_the_placeholder_and_empty_inline() {
    let mut page = load(
        "<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>a\n<br><span></span></div>",
    );
    run(
        &mut page,
        "q.focus(); const s=getSelection(), tail=q.lastChild, original=q.innerHTML;
         let edits=0; q.oninput=()=>edits++; s.collapse(q.firstChild,2)",
    );
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "[q.innerHTML===original,q.lastChild===tail,edits].join()"), "true,true,0");
    run(&mut page, "s.collapse(q,1)");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "[q.innerHTML===original,q.lastChild===tail,edits].join()"), "true,true,0");
}

#[test]
fn plaintext_delete_trailing_newlines_restores_the_break_and_caret_on_undo() {
    for (key, offset) in [("Backspace", 3), ("Delete", 2)] {
        for (lines, after) in [("\n", "😀"), ("\n\n", "😀\n<br>")] {
            let mut page = load(&format!(
                "<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>\
                 😀{lines}<br><span></span></div>"
            ));
            let at = offset + lines.len() - 1;
            run(
                &mut page,
                &format!(
                    "q.focus(); const s=getSelection(), original=q.innerHTML, tail=q.lastChild;
                     s.collapse(q.firstChild,{at})"
                ),
            );
            keys(&mut page, key);
            let expected = format!("{after}<span></span>");
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{key}");
            assert_eq!(run(&mut page, "q.lastChild===tail"), "true");
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
            assert_eq!(run(&mut page, "s.anchorOffset"), at.to_string());
            press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
            assert_eq!(run(&mut page, "q.innerHTML"), expected);
        }
    }
}

#[test]
fn plaintext_enter_keeps_one_placeholder_before_the_next_block() {
    for modifiers in [Modifiers::default(), SHIFT] {
        let mut page = load(
            "<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>a<div>tail</div></div>",
        );
        run(
            &mut page,
            "q.focus(); getSelection().collapse(q.firstChild,1);
             const edits=[]; q.oninput=e=>edits.push(e.inputType)",
        );
        for lines in ["a\n", "a\n\n"] {
            press(&mut page, "Enter", modifiers);
            assert_eq!(run(&mut page, "q.innerHTML"), format!("{lines}<br><div>tail</div>"));
        }
        assert_eq!(run(&mut page, "edits.join()"), "insertLineBreak,insertLineBreak");
        write(&mut page, "x");
        assert_eq!(run(&mut page, "q.innerHTML"), "a\n\nx<div>tail</div>");
    }
}

#[test]
fn plaintext_paste_keeps_blank_lines_before_an_empty_inline_and_undo_restores_the_selection() {
    let mut page =
        load("<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>aZ<span></span></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(); s.setBaseAndExtent(q.firstChild,1,q.firstChild,2);
         const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    page.paste(&Clip { text: "\r\n\r\nb\r\r".into(), html: Some("<b>ignored</b>".into()) });
    let expected = "a\n\nb\n\n<br><span></span>";
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[q.innerHTML,String(s)].join()"), "aZ<span></span>,Z");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
}

#[test]
fn plaintext_blank_lines_in_the_middle_do_not_need_a_placeholder() {
    let mut page = load("<div id=q contenteditable=plaintext-only style='white-space:pre-wrap'>ab</div>");
    run(&mut page, "q.focus(); getSelection().collapse(q.firstChild,1)");
    page.paste(&Clip::from("\n\n".to_owned()));
    assert_eq!(run(&mut page, "q.innerHTML"), "a\n\nb");
}

#[test]
fn shift_enter_leaves_the_terminal_link_but_keeps_emphasis_through_history() {
    let mut page =
        load("<div id=q contenteditable><a href='x' style='color:red'><em id=t>abc</em></a></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), text=t.firstChild, original=q.innerHTML, link=q.firstChild;
         s.collapse(text,3); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    let original = run(&mut page, "original");
    let broken = format!("{original}<em><br><br></em>");
    press(&mut page, "Enter", SHIFT);
    assert_eq!(run(&mut page, "q.innerHTML"), broken);
    assert_eq!(run(&mut page, "edits.join()"), "insertLineBreak");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), original);
    assert_eq!(run(&mut page, "[s.anchorNode===text,s.anchorOffset].join()"), "true,3");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), broken);
    assert_eq!(run(&mut page, "[s.anchorNode===q.lastChild,s.anchorOffset].join()"), "true,1");
    write(&mut page, "x");
    assert_eq!(run(&mut page, "q.innerHTML"), format!("{original}<em><br>x</em>"));
}

#[test]
fn shift_enter_reuses_an_outer_placeholder_without_losing_its_identity() {
    let mut page = load("<div id=q contenteditable><strong>abc</strong><br></div>");
    run(&mut page, "q.focus(); const spare=q.lastChild; getSelection().collapse(q.firstChild.firstChild,3)");
    press(&mut page, "Enter", SHIFT);
    assert_eq!(run(&mut page, "q.innerHTML"), "<strong>abc<br><br></strong>");
    run(&mut page, "spare.contentEditable='false'");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "spare.parentNode===q.firstChild"), "true");
    run(&mut page, "spare.removeAttribute('contenteditable')");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), "<strong>abc</strong><br>");
    assert_eq!(run(&mut page, "q.lastChild===spare"), "true");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    write(&mut page, "x");
    assert_eq!(run(&mut page, "q.innerHTML"), "<strong>abc<br>x</strong>");
}

#[test]
fn shift_enter_inside_link_text_keeps_both_halves_linked() {
    let mut page = load("<div id=q contenteditable><a href='x'><i>abcd</i></a></div>");
    run(&mut page, "q.focus(); getSelection().collapse(q.querySelector('i').firstChild,2)");
    press(&mut page, "Enter", SHIFT);
    assert_eq!(run(&mut page, "q.innerHTML"), "<a href=\"x\"><i>ab<br>cd</i></a>");
}

#[test]
fn line_breaks_have_lines() {
    let mut page = load("<div id=e contenteditable>a<br><br>b</div>");
    page.click(100.0, 45.0);
    assert_eq!(caret(&page).unwrap().0, 0);
    write(&mut page, "x");
    assert_eq!(run(&mut page, "e.innerHTML"), "a<br>x<br>b");
    keys(&mut page, "ArrowRight y");
    assert_eq!(run(&mut page, "e.innerHTML"), "a<br>x<br>yb");
    press(&mut page, "Enter", SHIFT);
    assert_eq!(run(&mut page, "e.innerHTML"), "a<br>x<br>y<br>b");
}

#[test]
fn rich_history_preserves_a_backward_selection_locked_during_beforeinput() {
    for redo in [false, true] {
        let mut page = load("<div id=q contenteditable><b id=a>abc</b><i id=b>def</i></div>");
        run(&mut page, "const s=getSelection(); q.focus(); s.collapse(a.firstChild,1)");
        write(&mut page, "x");
        if redo {
            press(&mut page, "z", COMMAND);
        }
        run(
            &mut page,
            "s.setBaseAndExtent(b.firstChild,2,a.firstChild,1);
             let edits=0; q.oninput=()=>edits++;
             q.addEventListener('beforeinput',()=>{ b.contentEditable='false' },{once:true})",
        );
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        press(&mut page, "z", modifiers);
        let state = "[q.textContent,edits,s.anchorNode===b.firstChild,s.anchorOffset,
                      s.focusNode===a.firstChild,s.focusOffset].join()";
        let before = if redo { "abcdef" } else { "axbcdef" };
        assert_eq!(run(&mut page, state), format!("{before},0,true,2,true,1"));
        run(&mut page, "b.contentEditable='inherit'");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "q.textContent"), if redo { "axbcdef" } else { "abcdef" });
    }
}

#[test]
fn rich_history_does_not_edit_a_moved_subtree_even_when_focus_stays_put() {
    for redo in [false, true] {
        let mut page = load(
            "<div id=q contenteditable><b id=part>abc</b>tail</div><div id=other contenteditable>stay</div>",
        );
        run(&mut page, "const s=getSelection(); q.focus(); s.collapse(part.firstChild,1)");
        keys(&mut page, "Delete");
        assert_eq!(run(&mut page, "part.textContent"), "ac");
        if redo {
            press(&mut page, "z", COMMAND);
        }
        run(
            &mut page,
            "s.collapse(q.lastChild,1); let edits=0; document.oninput=()=>edits++;
             q.addEventListener('beforeinput',()=>other.append(part),{once:true})",
        );
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        press(&mut page, "z", modifiers);
        let state = "[document.activeElement.id,q.textContent,other.textContent,edits].join()";
        assert_eq!(run(&mut page, state), if redo { "q,tail,stayabc,0" } else { "q,tail,stayac,0" });
        run(&mut page, "q.prepend(part)");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "part.textContent"), if redo { "ac" } else { "abc" });
    }
}

#[test]
fn nested_rich_history_commands_consume_only_one_step() {
    for redo in [false, true] {
        let mut page = load("<div id=q contenteditable>base</div>");
        run(&mut page, "q.focus(); getSelection().collapse(q.firstChild,4)");
        for text in ["a", "b"] {
            page.paste(&Clip::from(text.to_owned()));
        }
        if redo {
            run(&mut page, "document.execCommand('undo'); document.execCommand('undo')");
        }
        run(
            &mut page,
            "const edits=[]; q.oninput=e=>edits.push(e.inputType);
             q.addEventListener('beforeinput',e=>{
                 document.execCommand(e.inputType==='historyUndo'?'undo':'redo')
             },{once:true})",
        );
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        press(&mut page, "z", modifiers);
        let kind = if redo { "historyRedo" } else { "historyUndo" };
        assert_eq!(run(&mut page, "[q.textContent,edits].join()"), format!("basea,{kind}"));
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "q.textContent"), if redo { "baseab" } else { "base" });
    }
}

#[test]
fn nested_rich_typing_supersedes_undo_even_if_the_selection_returns() {
    for target in ["q", "other"] {
        let mut page = load("<div id=q contenteditable>A</div><div id=other contenteditable>B</div>");
        run(&mut page, "const s=getSelection(); q.focus(); s.collapse(q.firstChild,1)");
        write(&mut page, "x");
        let setup = format!(
            "const edits=[]; document.oninput=e=>edits.push(e.target.id+':'+e.inputType);
             q.addEventListener('beforeinput',()=>{{
                 const dst={target};
                 if(dst!==q) s.collapse(dst.firstChild,1);
                 document.execCommand('insertText',false,'y');
                 s.collapse(q.firstChild,2)
             }},{{once:true}})"
        );
        run(&mut page, &setup);
        press(&mut page, "z", COMMAND);
        let expected = if target == "q" { "Axy,B,q:insertText" } else { "Ax,By,other:insertText" };
        assert_eq!(run(&mut page, "[q.textContent,other.textContent,edits].join()"), expected);
    }
}

#[test]
fn redirected_or_locked_rich_undo_keeps_the_pending_step() {
    for action in ["s.collapse(other.firstChild,1)", "q.contentEditable='false'", "e.preventDefault()"] {
        let mut page = load("<div id=q contenteditable>A</div><div id=other contenteditable>B</div>");
        run(&mut page, "const s=getSelection(); q.focus(); s.collapse(q.firstChild,1)");
        write(&mut page, "x");
        let setup = format!(
            "let edits=0; document.oninput=()=>edits++;
             q.addEventListener('beforeinput',e=>{{ {action} }},{{once:true}})"
        );
        run(&mut page, &setup);
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "[q.textContent,other.textContent,edits].join()"), "Ax,B,0", "{action}");
        run(&mut page, "q.contentEditable='true'; q.focus(); s.collapse(q.firstChild,2)");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.textContent"), "A", "{action}");
    }
}

#[test]
fn steps_can_be_undone() {
    let mut page = load(&format!("<div id=e contenteditable><p>a</p></div>{SCRIPT}"));
    page.click(100.0, 15.0);
    write(&mut page, "bc");
    keys(&mut page, "Enter");
    write(&mut page, "d");
    let last = "<p>abc</p><p>d</p>";
    assert_eq!(run(&mut page, "take(); e.innerHTML"), last);
    for _ in 0..3 {
        press(&mut page, "z", COMMAND);
    }
    assert_eq!(run(&mut page, "e.innerHTML"), "<p>a</p>");
    assert!(run(&mut page, "take()").starts_with("beforeinput historyUndo,input historyUndo"));
    for _ in 0..3 {
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    }
    assert_eq!(run(&mut page, "e.innerHTML"), last);
}

#[test]
fn redirected_rich_paste_remembers_the_live_reverse_selection_and_redo_caret() {
    for event in ["paste", "beforeinput"] {
        let mut page =
            load("<div id=q contenteditable><p>untouched</p><p><a href='/old'><em>abcd</em></a></p></div>");
        run(
            &mut page,
            "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild, original=q.innerHTML;
             s.collapse(q.firstChild.firstChild,2); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
        );
        let redirect = format!("q.addEventListener('{event}',()=>s.setBaseAndExtent(t,3,t,1),{{once:true}})");
        run(&mut page, &redirect);
        let html = "<a href='#new' onclick='bad()'>X</a><h2>Title</h2><b>Y</b>";
        page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
        let expected = "<p>untouched</p><p><a href=\"/old\"><em>a</em></a><a href=\"#new\">X</a></p>\
                        <h2>Title</h2><p><b>Y</b><a href=\"/old\"><em>d</em></a></p>";
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{event}");
        let caret = "s.isCollapsed && s.anchorNode===q.lastChild && s.anchorOffset===1";
        assert_eq!(run(&mut page, caret), "true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        let selection = "s.anchorNode===t && s.anchorOffset===3 && s.focusNode===t && s.focusOffset===1";
        assert_eq!(run(&mut page, selection), "true");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), expected);
        assert_eq!(run(&mut page, caret), "true");
        assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste,historyUndo,historyRedo");
    }
}

#[test]
fn undo_in_a_paste_listener_supersedes_the_pending_paste_and_keeps_redo() {
    for event in ["paste", "beforeinput"] {
        for html in ["<a href='#new'>X</a>", "<blockquote><p><a href='#new'>X</a></p></blockquote>"] {
            let mut page = load("<div id=q contenteditable><p><a href='/old'>abcd</a></p></div>");
            run(
                &mut page,
                "q.focus(); const s=getSelection(), t=q.querySelector('a').firstChild, original=q.innerHTML;
                 s.setBaseAndExtent(t,3,t,1)",
            );
            page.paste(&Clip { text: "X".into(), html: Some(html.into()) });
            run(
                &mut page,
                "const pasted=q.innerHTML, node=s.anchorNode, offset=s.anchorOffset, edits=[];
                 q.oninput=e=>edits.push(e.inputType)",
            );
            let undo =
                format!("q.addEventListener('{event}',()=>document.execCommand('undo'),{{once:true}})");
            run(&mut page, &undo);
            page.paste(&Clip { text: "stale".into(), html: Some("<h2>stale</h2>".into()) });
            assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{event} {html}");
            assert_eq!(run(&mut page, "edits.join()"), "historyUndo");
            assert_eq!(run(&mut page, "[s.direction,String(s)].join()"), "backward,bc");
            press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
            assert_eq!(run(&mut page, "q.innerHTML===pasted"), "true");
            let caret = "s.isCollapsed && s.anchorNode===node && s.anchorOffset===offset";
            assert_eq!(run(&mut page, caret), "true");
        }
    }
}

#[test]
fn wrapped_link_paste_splits_the_old_link_and_restores_backward_selection() {
    let mut page = load("<div id=q contenteditable><p><u><a href='/old'><em>abcd</em></a></u></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild, original=q.innerHTML;
         s.setBaseAndExtent(t,3,t,1); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    let html = "<strong><a href='https://new.example/path' onclick='bad()'>X</a></strong>";
    page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
    let expected = "<p><u><a href=\"/old\"><em>a</em></a>\
                    <strong><a href=\"https://new.example/path\">X</a></strong>\
                    <a href=\"/old\"><em>d</em></a></u></p>";
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
    let caret = "s.isCollapsed && s.anchorNode===q.querySelector('u') && s.anchorOffset===2";
    assert_eq!(run(&mut page, caret), "true");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    let selection = "s.anchorNode===t && s.anchorOffset===3 && s.focusNode===t && s.focusOffset===1";
    assert_eq!(run(&mut page, selection), "true");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, caret), "true");
}

#[test]
fn pasted_anchors_stay_separate_at_link_edges_and_across_two_links() {
    let left = "<a href=\"/left\">ab</a>";
    let right = "<a href=\"/right\">cd</a>";
    let clean = "<a><b>X</b></a>";
    for (selection, expected) in [
        ("s.collapse(x,0)", format!("{clean}{left}-{right}")),
        ("s.collapse(x,2)", format!("{left}{clean}-{right}")),
        ("s.setBaseAndExtent(x,1,y,1)", format!("<a href=\"/left\">a</a>{clean}<a href=\"/right\">d</a>")),
    ] {
        let mut page = load(&format!("<div id=q contenteditable>{left}-{right}</div>"));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), x=q.firstChild.firstChild, y=q.lastChild.firstChild,
             original=q.innerHTML",
        );
        run(&mut page, selection);
        let html = "<a href='javascript:bad()'><b>X</b></a>";
        page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{selection}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    }
}

#[test]
fn link_paste_rechecks_locked_descendants_before_replacing_text() {
    let mut page = load("<div id=q contenteditable><a href='/old'>abc<span id=t>fixed</span></a></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), x=q.firstChild.firstChild; s.setBaseAndExtent(x,1,x,2);
         let edits=0; q.oninput=()=>edits++; q.onbeforeinput=()=>{t.contentEditable='false'}",
    );
    page.paste(&Clip { text: "ignored".into(), html: Some("<a href='/new'>X</a>".into()) });
    let state = "[q.textContent,t.parentNode===q.firstChild,String(s),edits].join()";
    assert_eq!(run(&mut page, state), "abcfixed,true,b,0");
}

#[test]
fn rich_block_replacement_preserves_both_paragraphs_and_selection_history() {
    for backward in [false, true] {
        let mut page = load(
            "<div id=q contenteditable><p id=a><em>abc</em>old</p><p>middle</p>\
             <p id=b>old<strong>def</strong></p><p>tail</p></div>",
        );
        run(
            &mut page,
            "q.focus(); const s=getSelection(), x=a.firstChild.firstChild, y=b.lastChild.firstChild,
             original=q.innerHTML, edits=[]; q.oninput=e=>edits.push(e.inputType)",
        );
        run(&mut page, if backward { "s.setBaseAndExtent(y,2,x,1)" } else { "s.setBaseAndExtent(x,1,y,2)" });
        let html = "X<h2 onclick='bad()'>Title</h2><b>Y</b>";
        page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
        let expected = "<p id=\"a\"><em>a</em>X</p><h2>Title</h2>\
                        <p id=\"b\"><b>Y</b><strong>f</strong></p><p>tail</p>";
        assert_eq!(run(&mut page, "q.innerHTML"), expected);
        assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
        let caret = "s.isCollapsed && s.anchorNode===b && s.anchorOffset===1";
        assert_eq!(run(&mut page, caret), "true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
        let state = if backward {
            "s.anchorNode===y && s.anchorOffset===2 && s.focusNode===x && s.focusOffset===1"
        } else {
            "s.anchorNode===x && s.anchorOffset===1 && s.focusNode===y && s.focusOffset===2"
        };
        assert_eq!(run(&mut page, state), "true");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), expected);
        assert_eq!(run(&mut page, caret), "true");
    }
}

#[test]
fn rich_block_replacement_checks_every_paragraph_after_beforeinput() {
    for id in ["left", "middle", "right"] {
        let mut page = load(
            "<div id=q contenteditable><p><span id=left>L</span>abc</p>\
             <p><b><span id=middle>M</span></b></p><p>def<span id=right>R</span></p></div>",
        );
        run(
            &mut page,
            "q.focus(); const s=getSelection(), x=q.firstChild.lastChild, y=q.lastChild.firstChild;
             s.setBaseAndExtent(y,2,x,1); let edits=0; q.oninput=()=>edits++",
        );
        let lock = format!("q.onbeforeinput=()=>document.getElementById('{id}').contentEditable='false'");
        run(&mut page, &lock);
        page.paste(&Clip { text: "ignored".into(), html: Some("<h2>Title</h2>".into()) });
        let state = "[q.textContent,s.anchorNode===y,s.anchorOffset,s.focusNode===x,s.focusOffset,edits]";
        assert_eq!(run(&mut page, &format!("{state}.join()")), "LabcMdefR,true,2,true,1,0", "{id}");
    }
}

#[test]
fn rich_block_replacement_removes_fully_selected_paragraph_edges() {
    let mut page = load("<div id=q contenteditable><p>abc</p><p>def</p><p>tail</p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), original=q.innerHTML;
         s.setBaseAndExtent(q.firstChild,0,q.children[1],1)",
    );
    page.paste(&Clip { text: "ignored".into(), html: Some("<pre>code</pre>".into()) });
    assert_eq!(run(&mut page, "q.innerHTML"), "<pre>code</pre><p>tail</p>");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
}

#[test]
fn mixed_paste_joins_inline_edges_and_keeps_the_caret_before_the_suffix() {
    let mut page = load("<div id=q contenteditable><p><em>abcd</em></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild, original=q.innerHTML;
         s.setBaseAndExtent(t,3,t,1); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    let html = "<b onclick='bad()'>X</b><h2>Title</h2>one <i>two</i><script>bad()</script>\
                <blockquote cite='/private'><p>quote</p></blockquote><strong>Y</strong>";
    page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
    let expected = "<p><em>a</em><b>X</b></p><h2>Title</h2><p>one <i>two</i></p>\
                    <blockquote><p>quote</p></blockquote><p><strong>Y</strong><em>d</em></p>";
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
    press(&mut page, "z", COMMAND);
    let state = "[q.innerHTML===original,s.direction,String(s)].join()";
    assert_eq!(run(&mut page, state), "true,backward,bc");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    write(&mut page, "!");
    assert_eq!(run(&mut page, "q.lastChild.textContent"), "Y!d");
}

#[test]
fn mixed_paste_creates_only_missing_edge_paragraphs() {
    for (body, caret, expected) in [
        ("ab", "s.collapse(p.firstChild,0)", "<p>X</p><p>M</p><p>Yab</p>"),
        ("ab", "s.collapse(p.firstChild,2)", "<p>abX</p><p>M</p><p>Y</p>"),
        ("<br>", "s.collapse(p,0)", "<p>X</p><p>M</p><p>Y</p>"),
    ] {
        let mut page = load(&format!("<div id=q contenteditable><p>prev</p><p>{body}</p><p>next</p></div>"));
        run(&mut page, "q.focus(); const s=getSelection(), p=q.children[1], original=q.innerHTML");
        run(&mut page, caret);
        page.paste(&Clip { text: "ignored".into(), html: Some("X<p>M</p>Y".into()) });
        assert_eq!(run(&mut page, "q.innerHTML"), format!("<p>prev</p>{expected}<p>next</p>"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    }
}

#[test]
fn heading_and_code_paste_preserves_whitespace_and_restores_the_selection() {
    let mut page = load("<div id=q contenteditable><p><em>abcd</em></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild, original=q.innerHTML;
         s.setBaseAndExtent(t,3,t,1); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    let html = "<h2 onclick='bad()'>Title</h2>\n<pre contenteditable=false>\
                <code>\tif x &lt; y:\n\n  go()  </code><script>bad()</script></pre>";
    page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
    let expected = "<p><em>a</em></p><h2>Title</h2><pre><code>\tif x &lt; y:\n\n  go()  </code></pre>\
                    <p><em>d</em></p>";
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
    press(&mut page, "z", COMMAND);
    let state = "[q.innerHTML===original,s.direction,String(s)].join()";
    assert_eq!(run(&mut page, state), "true,backward,bc");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    write(&mut page, "!");
    assert_eq!(run(&mut page, "q.lastChild.innerHTML"), "<em>!d</em>");
}

#[test]
fn heading_and_pre_paste_at_paragraph_edges_respects_locked_siblings() {
    for tag in ["h1", "h2", "h3", "h4", "h5", "h6", "pre"] {
        let block = format!("<{tag}>X</{tag}>");
        let clip = Clip { text: "ignored".into(), html: Some(block.clone()) };
        for (offset, expected) in [(0, format!("{block}<p>ab</p>")), (2, format!("<p>ab</p>{block}"))] {
            let mut page = load("<div id=q contenteditable><p>ab</p></div>");
            run(&mut page, &format!("q.focus(); getSelection().collapse(q.firstChild.firstChild,{offset})"));
            page.paste(&clip);
            assert_eq!(run(&mut page, "q.innerHTML"), expected);
            press(&mut page, "z", COMMAND);
            assert_eq!(run(&mut page, "q.innerHTML"), "<p>ab</p>");
        }
        let mut page = load("<div id=q contenteditable><p>ab<span id=t>fixed</span></p></div>");
        run(
            &mut page,
            "q.focus(); const s=getSelection(), n=q.firstChild.firstChild; s.setBaseAndExtent(n,0,n,1);
             let edits=0; q.oninput=()=>edits++; q.onbeforeinput=()=>{t.contentEditable='false'}",
        );
        page.paste(&clip);
        let state = "[q.childNodes.length,q.textContent,t.parentNode===q.firstChild,String(s),edits].join()";
        assert_eq!(run(&mut page, state), "1,abfixed,true,a,0");
    }
}

#[test]
fn rich_table_paste_splits_only_the_inner_paragraph_and_preserves_history() {
    for container in [
        "<blockquote><p><em>abcd</em></p></blockquote>",
        "<ul><li><p><em>abcd</em></p></li><li>next</li></ul>",
        "<table><tbody><tr><td><p><em>abcd</em></p></td><td>next</td></tr></tbody></table>",
    ] {
        let mut page = load(&format!("<div id=q contenteditable>{container}</div>"));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), text=q.querySelector('em').firstChild,
             owner=q.querySelector('p').parentNode, original=q.innerHTML;
             s.setBaseAndExtent(text,3,text,1); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
        );
        let html = "<table onclick='bad()'><tbody><tr><td colspan=2><b>X</b></td></tr>\
                    <tr><td>Y</td><td contenteditable=false>Z</td></tr></tbody></table>";
        page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
        let expected = "<p><em>a</em></p><table><tbody><tr><td colspan=\"2\"><b>X</b></td></tr>\
                        <tr><td>Y</td><td>Z</td></tr></tbody></table><p><em>d</em></p>";
        assert_eq!(run(&mut page, "owner.innerHTML"), expected, "{container}");
        assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
        run(&mut page, "const cell=owner.querySelector('td'); cell.contentEditable='false'");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "edits.length"), "1");
        run(&mut page, "cell.removeAttribute('contenteditable')");
        press(&mut page, "z", COMMAND);
        let state = "[q.innerHTML===original,s.direction,String(s)].join()";
        assert_eq!(run(&mut page, state), "true,backward,bc");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "owner.innerHTML"), expected);
        write(&mut page, "!");
        assert_eq!(run(&mut page, "owner.lastChild.innerHTML"), "<em>!d</em>");
    }
}

#[test]
fn table_paste_at_paragraph_edges_keeps_block_order_and_avoids_empty_halves() {
    let table = "<table><tbody><tr><td>X</td></tr></tbody></table>";
    let quote = "<blockquote><p>Y</p></blockquote>";
    for (body, caret, expected) in [
        ("abc", "s.collapse(p.firstChild,0)", format!("{table}{quote}<p>abc</p>")),
        ("abc", "s.collapse(p.firstChild,3)", format!("<p>abc</p>{table}{quote}")),
        ("<br>", "s.collapse(p,0)", format!("{table}{quote}")),
    ] {
        let mut page = load(&format!("<div id=q contenteditable><p>{body}</p><p>tail</p></div>"));
        run(&mut page, "q.focus(); const s=getSelection(), p=q.firstChild, original=q.innerHTML");
        run(&mut page, caret);
        page.paste(&Clip { text: "ignored".into(), html: Some(format!("{table}\n{quote}")) });
        assert_eq!(run(&mut page, "q.innerHTML"), format!("{expected}<p>tail</p>"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    }
}

#[test]
fn table_paste_cannot_split_a_paragraph_around_a_newly_locked_island() {
    let mut page = load("<div id=q contenteditable><p>abc<span id=t>fixed</span></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), text=q.firstChild.firstChild; s.setBaseAndExtent(text,1,text,2);
         let edits=0; q.oninput=()=>edits++; q.onbeforeinput=()=>{t.contentEditable='false'}",
    );
    page.paste(&Clip { text: "ignored".into(), html: Some("<table><tr><td>X</td></tr></table>".into()) });
    let state = "[q.childNodes.length,q.textContent,t.parentNode===q.firstChild,String(s),edits].join()";
    assert_eq!(run(&mut page, state), "1,abcfixed,true,b,0");
}

#[test]
fn rich_quote_paste_splits_styled_paragraphs_and_restores_the_replaced_selection() {
    let mut page = load("<div id=q contenteditable><p><em>abcd</em></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), text=q.querySelector('em').firstChild, original=q.innerHTML;
         s.setBaseAndExtent(text,3,text,1); const edits=[]; q.oninput=e=>edits.push(e.inputType)",
    );
    let html = "<blockquote cite='/private'><p onclick='bad()'>one</p>\
                <blockquote><p><b>two</b></p></blockquote><script>bad()</script></blockquote>";
    page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
    let expected = "<p><em>a</em></p><blockquote><p>one</p><blockquote><p><b>two</b></p>\
                    </blockquote></blockquote><p><em>d</em></p>";
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    assert_eq!(run(&mut page, "edits.join()"), "insertFromPaste");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[q.innerHTML===original,s.direction,String(s)].join()"), "true,backward,bc");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), expected);
    write(&mut page, "!");
    assert_eq!(run(&mut page, "q.lastChild.innerHTML"), "<em>!d</em>");
}

#[test]
fn rich_quote_paste_at_paragraph_edges_does_not_create_empty_halves() {
    let quote = "<blockquote><p>one</p><p>two</p></blockquote>";
    for (body, caret, expected) in [
        ("abc", "s.collapse(p.firstChild,0)", format!("{quote}<p>abc</p>")),
        ("abc", "s.collapse(p.firstChild,3)", format!("<p>abc</p>{quote}")),
        ("<br>", "s.collapse(p,0)", quote.to_owned()),
        ("abc", "s.selectAllChildren(p)", quote.to_owned()),
    ] {
        let mut page = load(&format!("<div id=q contenteditable><p>{body}</p><p>tail</p></div>"));
        run(&mut page, "q.focus(); const s=getSelection(), p=q.firstChild, original=q.innerHTML");
        run(&mut page, caret);
        page.paste(&Clip { text: "ignored".into(), html: Some(quote.into()) });
        assert_eq!(run(&mut page, "q.innerHTML"), format!("{expected}<p>tail</p>"), "{caret}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{caret}");
    }
}

#[test]
fn rich_quote_paste_checks_protected_siblings_before_splitting() {
    let mut page = load("<div id=q contenteditable><p>abc<span id=t>fixed</span></p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), text=q.firstChild.firstChild; s.setBaseAndExtent(text,1,text,2);
         let edits=0; q.oninput=()=>edits++; q.onbeforeinput=()=>{t.contentEditable='false'}",
    );
    let html = "<blockquote><p>one</p><p>two</p></blockquote>";
    page.paste(&Clip { text: "ignored".into(), html: Some(html.into()) });
    let state = "[q.childNodes.length,q.textContent,t.parentNode===q.firstChild,String(s),edits].join()";
    assert_eq!(run(&mut page, state), "1,abcfixed,true,b,0");
}

#[test]
fn partial_quoted_paragraphs_keep_shared_quote_depth_on_rich_paste() {
    for editable in ["", "contenteditable"] {
        let mut source = load(&format!(
            "<div {editable}><blockquote cite='https://private.example/outer'><p>before</p>\
             <blockquote cite='/private' onclick='bad()'><div><p><strong>abc</strong></p>\
             <p><em>def</em></p></div></blockquote><p>after</p></blockquote></div>"
        ));
        run(
            &mut source,
            "const s=getSelection(), a=document.querySelector('strong').firstChild,
             b=document.querySelector('em').firstChild, original=document.body.innerHTML;
             s.setBaseAndExtent(b,2,a,1)",
        );
        let clip = source.copy(false).unwrap();
        let expected = "<blockquote><blockquote><p><strong>bc</strong></p><p><em>de</em></p>\
                        </blockquote></blockquote>";
        assert_eq!(clip.html.as_deref(), Some(expected));
        assert_eq!(run(&mut source, "document.body.innerHTML===original"), "true");
        assert!(!clip.text.contains("private"));
        let mut dest = load("<div id=q contenteditable></div>");
        run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "q.innerHTML"), expected);
        press(&mut dest, "z", COMMAND);
        assert_eq!(run(&mut dest, "q.innerHTML"), "");
        press(&mut dest, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut dest, "q.innerHTML"), expected);
    }
}

#[test]
fn quoted_copy_sanitizes_partial_descendants_and_stops_at_the_editor() {
    let mut page = load(
        "<blockquote><div id=q contenteditable><blockquote cite='private'><p>abc</p>\
         <blockquote cite='https://private.example/path' onclick='bad()'>\
         <p><q cite='/hidden'>def</q></p></blockquote></blockquote></div></blockquote>",
    );
    run(
        &mut page,
        "q.focus(); const s=getSelection(), first=q.querySelector('p').firstChild,
         last=q.querySelector('q').firstChild; s.setBaseAndExtent(first,1,last,2)",
    );
    let expected = "<blockquote><p>bc</p><blockquote><p><q>de</q></p></blockquote></blockquote>";
    assert_eq!(page.copy(false).unwrap().html.as_deref(), Some(expected));
    run(&mut page, "s.setBaseAndExtent(first,1,first,2)");
    assert_eq!(page.copy(false).unwrap().html.as_deref(), Some("b"));
    run(&mut page, "s.selectAllChildren(q)");
    assert_eq!(
        page.copy(false).unwrap().html.as_deref(),
        Some("<blockquote><p>abc</p><blockquote><p><q>def</q></p></blockquote></blockquote>")
    );
}

#[test]
fn copied_code_keeps_tabs_blank_lines_and_escaped_text_in_rich_and_plain_destinations() {
    for editable in ["", "contenteditable"] {
        let mut source = load(&format!(
            "<div {editable}><pre id=src onclick='bad()'><code id=t>before\tif x &lt; y:\n\n\
             \t  x &amp; y  after</code></pre></div>"
        ));
        run(
            &mut source,
            "const s=getSelection(), text=t.firstChild, original=src.outerHTML;
             s.setBaseAndExtent(text,text.length-5,text,6)",
        );
        let clip = source.copy(false).unwrap();
        let snippet = "\tif x < y:\n\n\t  x & y  ";
        assert_eq!(clip.text, snippet);
        let html = "<pre><code>\tif x &lt; y:\n\n\t  x &amp; y  </code></pre>";
        assert_eq!(clip.html.as_deref(), Some(html));
        assert_eq!(run(&mut source, "src.outerHTML===original"), "true");
        let mut dest = load("<div id=q contenteditable></div><textarea id=plain></textarea>");
        run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "q.innerHTML"), html);
        press(&mut dest, "z", COMMAND);
        assert_eq!(run(&mut dest, "q.innerHTML"), "");
        press(&mut dest, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut dest, "q.textContent"), snippet);
        run(&mut dest, "plain.focus()");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "plain.value"), snippet);
    }
}

#[test]
fn preformatted_copy_preserves_exactly_the_selected_leading_newlines() {
    for code in [true, false] {
        let markup = if code { "<code>x\n\n\tabc</code>" } else { "x\n\n\tabc" };
        let mut source = load(&format!("<pre id=q contenteditable>{markup}</pre>"));
        run(
            &mut source,
            "q.focus(); const t=q.querySelector('code')||q, n=t.firstChild;
             getSelection().setBaseAndExtent(n,1,n,n.length)",
        );
        let clip = source.copy(false).unwrap();
        let mut dest = load("<div id=q contenteditable></div>");
        run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "q.firstChild.localName"), "pre");
        assert_eq!(run(&mut dest, "q.textContent"), "\n\n\tabc");
        assert_eq!(run(&mut source, "q.textContent"), "x\n\n\tabc");
    }
}

#[test]
fn partial_ordered_copy_pastes_with_the_source_ordinal_and_later_value_resets() {
    let mut source = load(
        "<div id=q contenteditable><ol id=list start=4 type=A data-private=omit>\
         <li>before</li><li value=10>reset<ol><li>nested</li></ol></li>\n\
         <li id=a onclick='bad()'><b>abc</b></li><li value=-2>middle</li>\
         <li id=b>def</li><li>after</li></ol></div>",
    );
    run(
        &mut source,
        "q.focus(); const original=q.innerHTML, s=getSelection();
         s.setBaseAndExtent(b.firstChild,2,a.firstChild.firstChild,1)",
    );
    let clip = source.copy(false).unwrap();
    let expected =
        "<ol start=\"11\" type=\"A\"><li><b>bc</b></li><li value=\"-2\">middle</li><li>de</li></ol>";
    assert_eq!(clip.html.as_deref(), Some(expected));
    assert_eq!(run(&mut source, "[q.innerHTML===original,s.direction].join()"), "true,backward");
    let mut dest = load("<div id=q contenteditable></div>");
    run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
    dest.paste(&clip);
    assert_eq!(run(&mut dest, "q.innerHTML"), expected);
    press(&mut dest, "z", COMMAND);
    assert_eq!(run(&mut dest, "q.innerHTML"), "");
    press(&mut dest, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut dest, "q.innerHTML"), expected);
}

#[test]
fn list_copy_respects_reversed_defaults_and_omits_invalid_marker_attributes() {
    for (tag, attrs, value, expected) in [
        ("ol", "reversed", "bad", "<ol start=\"3\" reversed=\"\"><li>B</li><li>C</li></ol>"),
        ("ol", "start=0 type=bad", "bad", "<ol><li>B</li><li>C</li></ol>"),
        ("ol", "start=5", "0", "<ol start=\"0\"><li value=\"0\">B</li><li>C</li></ol>"),
        ("ul", "start=9 reversed type=A", "7", "<ul><li>B</li><li>C</li></ul>"),
    ] {
        let mut page = load(&format!(
            "<div id=q contenteditable><{tag} {attrs}><li>A</li><li value='{value}' start=2>B</li>\
             <li>C</li><li>D</li></{tag}></div>"
        ));
        run(
            &mut page,
            "q.focus(); const list=q.firstChild,s=getSelection(); s.setBaseAndExtent(list,1,list,3)",
        );
        assert_eq!(page.copy(false).unwrap().html.as_deref(), Some(expected), "{tag} {attrs}");
        run(&mut page, "s.selectAllChildren(list.children[1])");
        assert_eq!(page.copy(false).unwrap().html.as_deref(), Some("B"));
    }
}

#[test]
fn selected_table_cells_paste_with_their_section_and_without_unselected_neighbors() {
    for (section, cell) in [("thead", "th"), ("tbody", "td"), ("tfoot", "td")] {
        let mut source = load(&format!(
            "<div id=q contenteditable><table id=private><{section}><tr id=row>\
             <{cell}>left</{cell}><{cell} colspan=2 onclick='bad()'><b>A</b></{cell}>\
             <{cell} contenteditable=true><a href='javascript:bad()'>B</a></{cell}>\
             <{cell}>right</{cell}></tr></{section}></table></div>"
        ));
        run(
            &mut source,
            "q.focus(); const original=q.innerHTML; getSelection().setBaseAndExtent(row,3,row,1)",
        );
        let clip = source.copy(false).unwrap();
        let expected = format!(
            "<table><{section}><tr><{cell} colspan=\"2\"><b>A</b></{cell}>\
             <{cell}><a>B</a></{cell}></tr></{section}></table>"
        );
        assert_eq!(clip.html.as_deref(), Some(expected.as_str()));
        assert_eq!(run(&mut source, "q.innerHTML===original"), "true");
        let mut dest = load("<div id=q contenteditable></div>");
        run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "q.innerHTML"), expected);
        press(&mut dest, "z", COMMAND);
        assert_eq!(run(&mut dest, "q.innerHTML"), "");
        press(&mut dest, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut dest, "q.innerHTML"), expected);
    }
}

#[test]
fn table_copy_distinguishes_cell_text_from_row_and_section_ranges() {
    let mut page = load(
        "<div id=q contenteditable><table><thead><tr><th>head</th></tr></thead>\
         <tbody><tr><td><em>abc</em></td></tr><tr><td>def</td></tr></tbody></table></div>",
    );
    run(
        &mut page,
        "q.focus(); const s=getSelection(), a=q.querySelector('em').firstChild,
         b=q.querySelector('tbody').lastChild.firstChild.firstChild, h=q.querySelector('th').firstChild;
         s.setBaseAndExtent(a,1,a,2)",
    );
    assert_eq!(page.copy(false).unwrap().html.as_deref(), Some("<em>b</em>"));
    run(&mut page, "s.setBaseAndExtent(a,1,b,2)");
    assert_eq!(
        page.copy(false).unwrap().html.as_deref(),
        Some("<table><tbody><tr><td><em>bc</em></td></tr><tr><td>de</td></tr></tbody></table>")
    );
    run(&mut page, "s.setBaseAndExtent(h,1,a,2)");
    assert_eq!(
        page.copy(false).unwrap().html.as_deref(),
        Some(
            "<table><thead><tr><th>ead</th></tr></thead>\
             <tbody><tr><td><em>ab</em></td></tr></tbody></table>"
        )
    );
}

#[test]
fn copied_links_use_the_source_base_for_partial_and_whole_selections() {
    for partial in [true, false] {
        let clip = {
            let mut source = load(
                "<base href='https://source.example/docs/chapter/?private=omit#old'>\
                 <div id=q contenteditable><a href='../guide?q=1&amp;x=2#part' onclick='bad()'>\
                 <em>abcd</em></a></div>",
            );
            run(&mut source, "q.focus(); const s=getSelection(), t=q.querySelector('em').firstChild");
            if partial {
                run(&mut source, "s.setBaseAndExtent(t,3,t,1)");
            } else {
                run(&mut source, "s.selectAllChildren(q)");
            }
            let clip = source.copy(false).unwrap();
            assert_eq!(run(&mut source, "q.firstChild.getAttribute('href')"), "../guide?q=1&x=2#part");
            clip
        };
        let text = if partial { "bc" } else { "abcd" };
        assert_eq!(clip.text, text);
        let expected =
            format!("<a href=\"https://source.example/docs/guide?q=1&amp;x=2#part\"><em>{text}</em></a>");
        assert_eq!(clip.html.as_deref(), Some(expected.as_str()));
        let mut dest =
            load("<base href='https://destination.example/other/'><div id=q contenteditable></div>");
        run(&mut dest, "q.focus(); getSelection().collapse(q,0)");
        dest.paste(&clip);
        assert_eq!(run(&mut dest, "q.innerHTML"), expected);
        assert_eq!(run(&mut dest, "q.firstChild.href"), "https://source.example/docs/guide?q=1&x=2#part");
    }
}

#[test]
fn copying_links_does_not_export_private_base_details_or_active_urls() {
    for (base, href, expected) in [
        ("https://source.example/private/?token=omit", "#part", "<a href=\"#part\">x</a>"),
        ("https://source.example/private/?token=omit", "?page=2", "<a href=\"?page=2\">x</a>"),
        ("https://source.example/private/", "/guide", "<a href=\"https://source.example/guide\">x</a>"),
        ("https://user:secret@source.example/private/", "guide", "<a>x</a>"),
        ("https://source.example/", "//user:secret@other.example/path", "<a>x</a>"),
        ("https://source.example/", "javascript:bad()", "<a>x</a>"),
        ("https://source.example/", "file:///private/report", "<a>x</a>"),
        ("https://127.0.0.1/private/", "guide", "<a>x</a>"),
        ("https://intranet.local/private/", "guide", "<a>x</a>"),
    ] {
        let mut source =
            load(&format!("<base href='{base}'><div id=q contenteditable><a href='{href}'>x</a></div>"));
        run(&mut source, "q.focus(); getSelection().selectAllChildren(q)");
        let clip = source.copy(false).unwrap();
        assert_eq!(clip.html.as_deref(), Some(expected));
        assert_eq!(clip.text, "x");
    }
}

#[test]
fn partial_rich_copy_restores_only_the_selected_inline_context() {
    let mut page = load(
        "<div id=src contenteditable>before<a href='/read' onclick='bad()'><strong>\
         <span id=t data-secret='private' style='color:red'>a&amp;bc</span></strong></a>after</div>\
         <div id=dst contenteditable>XY</div>",
    );
    run(
        &mut page,
        "src.focus(); const s=getSelection(), original=src.innerHTML;
         s.setBaseAndExtent(t.firstChild,3,t.firstChild,1)",
    );
    let clip = page.copy(false).unwrap();
    let html = "<a href=\"/read\"><strong><span style=\"color:red\">&amp;b</span></strong></a>";
    assert_eq!(clip.text, "&b");
    assert_eq!(clip.html.as_deref(), Some(html));
    assert_eq!(run(&mut page, "[src.innerHTML===original,s.direction].join()"), "true,backward");
    run(&mut page, "dst.focus(); s.collapse(dst.firstChild,1)");
    page.paste(&clip);
    assert_eq!(run(&mut page, "dst.innerHTML"), format!("X{html}Y"));
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "dst.innerHTML"), "XY");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "dst.innerHTML"), format!("X{html}Y"));
}

#[test]
fn partial_copy_across_emphasis_sanitizes_the_shared_link_and_stops_at_the_host() {
    let mut page = load(
        "<b><span id=src contenteditable><a href='javascript:bad()'><em>ab</em><u>cd</u></a></span></b>\
         <div id=dst contenteditable></div>",
    );
    run(
        &mut page,
        "src.focus(); const s=getSelection(), link=src.firstChild;
         s.setBaseAndExtent(link.firstChild.firstChild,1,link.lastChild.firstChild,1)",
    );
    let clip = page.copy(false).unwrap();
    assert_eq!(clip.text, "bc");
    let expected = "<a><em>b</em><u>c</u></a>";
    assert_eq!(clip.html.as_deref(), Some(expected));
    run(&mut page, "dst.focus(); s.collapse(dst,0)");
    page.paste(&clip);
    assert_eq!(run(&mut page, "dst.innerHTML"), expected);
}

#[test]
fn rich_copy_cannot_replace_a_protected_descendant_inside_one_paragraph() {
    let mut page = load(
        "<div id=src contenteditable><i>abc</i></div>\
         <div id=dst contenteditable>ab<span><b id=lock>fixed</b></span>cd</div>",
    );
    run(
        &mut page,
        "src.focus(); const s=getSelection(), t=src.firstChild.firstChild; s.setBaseAndExtent(t,1,t,2)",
    );
    let clip = page.copy(false).unwrap();
    assert_eq!(clip.html.as_deref(), Some("<i>b</i>"));
    run(
        &mut page,
        "dst.focus(); s.setBaseAndExtent(dst.firstChild,1,dst.lastChild,1);
         let edits=0; dst.oninput=()=>edits++;
         dst.onbeforeinput=()=>{lock.contentEditable='false'}",
    );
    page.paste(&clip);
    assert_eq!(run(&mut page, "[dst.textContent,dst.contains(lock),edits].join()"), "abfixedcd,true,0");
}

#[test]
fn page_copies_keep_nonbreaking_spaces_only_in_the_rich_fragment() {
    let mut page =
        load("<div contenteditable id=q><b>A&nbsp; B&nbsp;C&#8239;D</b></div><textarea id=t></textarea>");
    let original = "A\u{a0} B\u{a0}C\u{202f}D";
    let plain = "A  B C\u{202f}D";
    run(&mut page, "q.focus();const s=getSelection();s.selectAllChildren(q)");
    let clip = page.copy(false).unwrap();
    assert_eq!(clip.text, plain);
    assert_eq!(clip.html.as_deref(), Some("<b>A&nbsp; B&nbsp;C\u{202f}D</b>"));
    assert_eq!(run(&mut page, "String(s)"), original);
    assert_eq!(run(&mut page, "String(s.getRangeAt(0))"), original);
    run(&mut page, "q.oncut=e=>e.preventDefault()");
    assert!(page.copy(true).is_none());
    assert_eq!(run(&mut page, "q.textContent"), original);
    run(&mut page, "q.oncut=null");
    assert_eq!(page.copy(true).unwrap(), clip);
    assert_eq!(run(&mut page, "q.textContent"), "");
    run(&mut page, "t.focus()");
    page.paste(&clip);
    assert_eq!(run(&mut page, "t.value"), plain);
}

#[test]
fn copying_a_field_or_custom_clipboard_text_preserves_literal_spaces() {
    let mut page = load("<input id=a><textarea id=b></textarea><div id=q contenteditable>custom</div>");
    let value = "A\u{a0}B\u{202f}C";
    for field in ["a", "b"] {
        run(&mut page, &format!("{field}.value='{value}';{field}.focus();{field}.select()"));
        assert_eq!(page.copy(false).unwrap().text, value);
        assert_eq!(page.copy(true).unwrap().text, value);
        assert_eq!(run(&mut page, &format!("{field}.value")), "");
    }
    run(
        &mut page,
        "q.focus();getSelection().selectAllChildren(q);
         q.oncopy=e=>{e.preventDefault();e.clipboardData.setData('text/plain','A\\u00a0B\\u202fC')}",
    );
    assert_eq!(page.copy(false).unwrap().text, value);
}

#[test]
fn copy_and_cut_follow_the_current_selection_even_if_focus_stays_in_a_field() {
    for html in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = load(&format!("<div id=p><b>page&nbsp;🙂</b></div>{html}"));
        run(
            &mut page,
            "q.value='draft';q.select();const s=getSelection(),seen=[];
             for(const name of ['copy','cut','beforeinput','input'])
               document.addEventListener(name,e=>seen.push(e.target.id+':'+name));
             s.selectAllChildren(p)",
        );
        assert_eq!(page.selected_text().as_deref(), Some("page\u{a0}🙂"));
        let clip = page.copy(false).unwrap();
        assert_eq!(clip.text, "page 🙂");
        assert_eq!(clip.html.as_deref(), Some("<b>page&nbsp;🙂</b>"));
        assert!(page.copy(true).is_none());
        assert_eq!(
            run(&mut page, "[q.value,document.activeElement.id,...seen].join()"),
            "draft,q,p:copy,p:cut"
        );
        for clear in ["s.removeAllRanges()", "s.collapse(p.firstChild.firstChild,1)"] {
            run(&mut page, &format!("q.select();{clear}"));
            assert_eq!(page.selected_text(), None);
            assert!(page.copy(false).is_none());
            assert!(page.copy(true).is_none());
            assert_eq!(run(&mut page, "q.value"), "draft");
        }
        run(&mut page, "s.selectAllChildren(p);q.setSelectionRange(0,5)");
        assert_eq!(page.copy(false).unwrap().text, "draft");
        run(&mut page, "q.setSelectionRange(1,4)");
        assert_eq!(page.copy(true).unwrap().text, "raf");
        assert_eq!(run(&mut page, "q.value"), "dt");
    }
}

#[test]
fn a_hidden_or_inert_field_keeps_its_offsets_but_stops_supplying_selected_text() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for hide in ["box.hidden=true", "q.style.visibility='hidden'", "box.inert=true"] {
            let mut page = load(&format!("<div id=box>{field}</div>"));
            run(
                &mut page,
                &format!(
                    "q.value='draft';q.select();const seen=[];
                     document.oncopy=document.oncut=e=>seen.push(e.target.nodeName);{hide}"
                ),
            );
            assert_eq!(page.selected_text(), None, "{field}: {hide}");
            assert_eq!(run(&mut page, "String(getSelection())"), "");
            page.poll();
            assert!(page.copy(false).is_none());
            assert!(page.copy(true).is_none());
            let check = "[q.value,q.selectionStart,q.selectionEnd,...seen].join()";
            assert_eq!(run(&mut page, check), "draft,0,5,BODY,BODY", "{field}: {hide}");
            run(&mut page, "box.hidden=box.inert=false;q.style.visibility='';q.focus()");
            assert_eq!(page.copy(false).unwrap().text, "draft");
        }
    }
}

#[test]
fn clipboard_events_on_a_hidden_selection_use_the_adjacent_visible_edge() {
    for (before, after, expected) in [
        ("<b id=a>left</b>", "<i id=b>right</i>", "a"),
        ("<b id=a>left</b><br>", "<i id=b>right</i>", "b"),
        ("<p id=a>left</p>", "<p id=b>right</p>", "b"),
        ("", "<i id=b>right</i>", "b"),
    ] {
        for mode in ["false", "true"] {
            let mut page = load(&format!(
                "<div contenteditable={mode} id=q>{before}<span id=x hidden>secret</span>{after}</div>"
            ));
            run(
                &mut page,
                "q.focus();getSelection().selectAllChildren(x);const seen=[];
                 document.oncopy=document.oncut=e=>seen.push(e.target.id)",
            );
            assert!(page.copy(false).is_none());
            assert!(page.copy(true).is_none());
            assert_eq!(run(&mut page, "seen.join()"), format!("{expected},{expected}"), "{mode}: {before}");
            assert_eq!(run(&mut page, "String(getSelection().getRangeAt(0))"), "secret");
        }
    }
}

#[test]
fn clipboard_handlers_can_replace_or_cancel_the_selection() {
    let mut page = load("<p id=p>visible</p><input id=q value=draft>");
    run(&mut page, "const s=getSelection();q.select();q.oncopy=q.oncut=()=>s.selectAllChildren(p)");
    assert_eq!(page.copy(false).unwrap().text, "visible");
    run(&mut page, "q.select()");
    assert!(page.copy(true).is_none());
    assert_eq!(run(&mut page, "q.value"), "draft");
    run(&mut page, "p.oncut=()=>q.setSelectionRange(1,4)");
    assert_eq!(page.copy(true).unwrap().text, "raf");
    assert_eq!(run(&mut page, "q.value"), "dt");
    run(
        &mut page,
        "q.select();q.oncut=e=>{e.clipboardData.setData('text/plain','custom');e.preventDefault()}",
    );
    assert_eq!(page.copy(true).unwrap().text, "custom");
    assert_eq!(run(&mut page, "q.value"), "dt");
    run(&mut page, "q.oncut=null;q.onbeforeinput=()=>s.selectAllChildren(p)");
    assert_eq!(page.copy(true).unwrap().text, "dt");
    assert_eq!(run(&mut page, "q.value+'|'+s"), "dt|visible");
    run(&mut page, "q.select();q.onbeforeinput=()=>q.value='updated'");
    assert_eq!(page.copy(true).unwrap().text, "dt");
    assert_eq!(run(&mut page, "q.value"), "updated");
    run(&mut page, "q.select();q.onbeforeinput=()=>q.setSelectionRange(1,3)");
    assert_eq!(page.copy(true).unwrap().text, "updated");
    assert_eq!(run(&mut page, "q.value"), "uated");
}

#[test]
fn nested_history_supersedes_cut_without_copying_or_deleting_the_restored_range() {
    for event in ["cut", "beforeinput"] {
        for command in ["undo", "redo"] {
            let mut page = load("<div id=q contenteditable>abcd</div>");
            run(&mut page, "q.focus(); const s=getSelection(), t=q.firstChild; s.setBaseAndExtent(t,3,t,1)");
            write(&mut page, "X");
            if command == "redo" {
                press(&mut page, "z", COMMAND);
            }
            let setup = format!(
                "s.setBaseAndExtent(q.firstChild,0,q.firstChild,1);
                 const edits=[]; q.oninput=e=>edits.push(e.inputType);
                 q.addEventListener('{event}',()=>{{
                   document.execCommand('{command}');
                   s.setBaseAndExtent(q.firstChild,2,q.firstChild,1)
                 }},{{once:true}})"
            );
            run(&mut page, &setup);
            let clip = page.copy(true);
            if event == "cut" {
                assert!(clip.is_none());
            } else {
                assert_eq!(clip.unwrap().text, "a");
            }
            let state = "[q.textContent,String(s),s.direction,edits].join()";
            if command == "undo" {
                assert_eq!(run(&mut page, state), "abcd,b,backward,historyUndo");
                press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
                assert_eq!(run(&mut page, "q.textContent"), "aXd");
            } else {
                assert_eq!(run(&mut page, state), "aXd,X,backward,historyRedo");
                press(&mut page, "z", COMMAND);
                assert_eq!(run(&mut page, "q.textContent"), "abcd");
            }
        }
    }
}

#[test]
fn field_paste_stops_after_listener_undo_even_when_redo_restores_the_value() {
    for field in ["<input id=q value=abc>", "<textarea id=q>abc</textarea>"] {
        for event in ["paste", "beforeinput"] {
            for replay in ["", "document.execCommand('redo');"] {
                let mut page = load(field);
                run(&mut page, "q.focus(); q.setSelectionRange(3,3)");
                write(&mut page, "X");
                let setup = format!(
                    "q.setSelectionRange(0,1); let edits=0, seen=0;
                     q.oninput=e=>{{if(e.inputType==='insertFromPaste') edits++}};
                     q.onbeforeinput=e=>{{if(e.inputType==='insertFromPaste') seen++}};
                     q.addEventListener('{event}',()=>{{
                       document.execCommand('undo'); {replay}
                       q.setSelectionRange(1,3,'backward')
                     }},{{once:true}})"
                );
                run(&mut page, &setup);
                page.paste(&Clip::from("stale".to_owned()));
                let state =
                    "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection,edits,seen].join()";
                let value = if replay.is_empty() { "abc" } else { "abcX" };
                let seen = usize::from(event == "beforeinput");
                let expected = format!("{value},1,3,backward,0,{seen}");
                assert_eq!(run(&mut page, state), expected, "{field} {event}");
                if replay.is_empty() {
                    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
                    assert_eq!(run(&mut page, "q.value"), "abcX");
                } else {
                    press(&mut page, "z", COMMAND);
                    assert_eq!(run(&mut page, "q.value"), "abc");
                }
            }
        }
    }
}

#[test]
fn field_paste_follows_selection_redirects_only_in_the_original_control() {
    for event in ["paste", "beforeinput"] {
        let mut page = load("<input id=q value=abcd><textarea id=other>stay</textarea>");
        let setup = format!(
            "q.focus(); q.setSelectionRange(0,1);
             q.addEventListener('{event}',()=>q.setSelectionRange(1,3,'backward'),{{once:true}})"
        );
        run(&mut page, &setup);
        page.paste(&Clip { text: "X".into(), html: Some("<b>ignored</b>".into()) });
        assert_eq!(run(&mut page, "q.value"), "aXd");
        press(&mut page, "z", COMMAND);
        let state = "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection].join()";
        assert_eq!(run(&mut page, state), "abcd,1,3,backward");
        let redirect = format!(
            "let seen=0; other.onbeforeinput=()=>seen++;
             q.addEventListener('{event}',()=>{{other.focus(); other.select()}},{{once:true}})"
        );
        run(&mut page, &redirect);
        page.paste(&Clip::from("private".to_owned()));
        assert_eq!(run(&mut page, "[q.value,other.value,seen].join()"), "abcd,stay,0");
    }
}

#[test]
fn field_cut_detects_history_even_when_a_listener_restores_the_same_value() {
    for event in ["cut", "beforeinput"] {
        let mut page = load("<textarea id=q>abc</textarea>");
        run(&mut page, "q.focus(); q.setSelectionRange(3,3)");
        write(&mut page, "X");
        let setup = format!(
            "q.setSelectionRange(0,1); q.addEventListener('{event}',()=>{{
               document.execCommand('undo'); document.execCommand('redo');
               q.setSelectionRange(1,3,'backward')
             }},{{once:true}})"
        );
        run(&mut page, &setup);
        let clip = page.copy(true);
        assert_eq!(clip.map(|c| c.text), (event == "beforeinput").then(|| "a".to_owned()));
        let state = "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection].join()";
        assert_eq!(run(&mut page, state), "abcX,1,3,backward");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.value"), "abc");
    }
}

#[test]
fn selection_only_cut_redirects_copy_and_delete_independently() {
    let mut page = load("<div id=q contenteditable>abcdef</div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(), t=q.firstChild; s.setBaseAndExtent(t,0,t,1);
         q.oncut=()=>s.setBaseAndExtent(t,1,t,3);
         q.addEventListener('beforeinput',()=>s.setBaseAndExtent(t,5,t,3),{once:true})",
    );
    assert_eq!(page.copy(true).unwrap().text, "bc");
    assert_eq!(run(&mut page, "q.textContent"), "abcf");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[q.textContent,String(s),s.direction].join()"), "abcdef,de,backward");
}

#[test]
fn cut_beforeinput_can_redirect_selection_but_not_delete_a_replacement() {
    for field in ["<input id=q>", "<textarea id=q></textarea>"] {
        for (action, expected) in [
            ("q.value='saved'; q.select()", "saved|stay|0"),
            ("other.focus(); other.select()", "A😀BC|stay|0"),
            ("q.select(); e.preventDefault()", "A😀BC|stay|0"),
            ("q.setSelectionRange(1,3)", "ABC|stay|1"),
        ] {
            let mut page = load(&format!("{field}<input id=other value=stay>"));
            let setup = format!(
                "q.value='A😀BC'; q.focus(); q.select();
                 let inputs=0; document.oninput=()=>inputs++;
                 q.oncut=()=>q.setSelectionRange(3,5);
                 q.onbeforeinput=e=>{{ {action} }}"
            );
            run(&mut page, &setup);
            assert_eq!(page.copy(true).unwrap().text, "BC", "{action}");
            assert_eq!(run(&mut page, "[q.value,other.value,inputs].join('|')"), expected, "{action}");
        }
    }
}

#[test]
fn cut_keeps_passwords_and_retained_clipboard_objects_private() {
    let mut page = load("<input id=q value=draft>");
    run(
        &mut page,
        "q.select(); let data;
         q.oncut=e=>{
             data=e.clipboardData; data.setData('text/plain','custom'); e.preventDefault()
         }",
    );
    assert_eq!(page.copy(true).unwrap().text, "custom");
    assert_eq!(run(&mut page, "[q.value,data.getData('text/plain'),data.types.length].join()"), "draft,,0");
    run(&mut page, "q.oncut=()=>{ q.type='password'; q.select() }");
    assert!(page.copy(true).is_none());
    run(
        &mut page,
        "q.type='text'; q.select(); q.oncut=null; q.onbeforeinput=()=>{q.type='password';q.select()}",
    );
    assert_eq!(page.copy(true).unwrap().text, "draft");
    assert_eq!(run(&mut page, "q.value"), "draft");
}

#[test]
fn cut_beforeinput_cannot_transfer_deletion_to_another_editing_host() {
    for action in ["other.focus(); s.selectAllChildren(other)", "s.collapse(q.firstChild,1)"] {
        let mut page = load("<div id=q contenteditable>draft</div><div id=other contenteditable>stay</div>");
        let setup = format!(
            "q.focus(); const s=getSelection(); s.setBaseAndExtent(q.firstChild,0,q.firstChild,5);
             let inputs=0; document.oninput=()=>inputs++;
             q.onbeforeinput=()=>{{ {action} }}"
        );
        run(&mut page, &setup);
        assert_eq!(page.copy(true).unwrap().text, "draft");
        let state = "[q.textContent,other.textContent,inputs].join()";
        assert_eq!(run(&mut page, state), "draft,stay,0", "{action}");
    }
}

#[test]
fn cut_preserves_locked_fields_and_passwords_do_not_supply_clipboard_events() {
    let mut page = load("<input id=q value=draft readonly><p id=p>outside</p>");
    run(&mut page, "q.select();let seen=0;q.oncopy=q.oncut=()=>seen++");
    assert_eq!(page.copy(false).unwrap().text, "draft");
    assert!(page.copy(true).is_none());
    run(&mut page, "q.readOnly=false;q.type='password';q.select()");
    assert!(page.copy(false).is_none());
    assert!(page.copy(true).is_none());
    assert_eq!(run(&mut page, "q.value+':'+seen"), "draft:2");
    run(&mut page, "getSelection().selectAllChildren(p)");
    assert_eq!(page.copy(false).unwrap().text, "outside");
}

#[test]
fn explicit_field_selections_in_frames_and_shadow_roots_keep_their_own_clipboard() {
    let mut page = load(
        "<div id=host></div><p id=p>outside</p>
         <iframe srcdoc='<input id=f value=draft><p id=part>inside</p>'></iframe>",
    );
    run(
        &mut page,
        "const root=host.attachShadow({mode:'closed'}),q=document.createElement('input');
         q.value='private';root.append(q);q.select()",
    );
    assert_eq!(page.copy(false).unwrap().text, "private");
    assert_eq!(run(&mut page, "String(getSelection())"), "");
    run(&mut page, "getSelection().selectAllChildren(p)");
    assert_eq!(page.copy(false).unwrap().text, "outside");
    assert!(page.copy(true).is_none());
    assert_eq!(run(&mut page, "q.value"), "private");
    run(&mut page, "const frame=frames[0];frame.f.select();getSelection().removeAllRanges()");
    assert_eq!(page.copy(false).unwrap().text, "draft");
    run(&mut page, "frame.getSelection().selectAllChildren(frame.part)");
    assert_eq!(page.copy(false).unwrap().text, "inside");
    assert!(page.copy(true).is_none());
    assert_eq!(run(&mut page, "frame.f.value"), "draft");
}

#[test]
fn selecting_a_date_segment_again_reclaims_the_clipboard() {
    let mut page = load("<input id=q type=date value=2024-02-29><p id=p>note</p>");
    run(&mut page, "q.focus();const s=getSelection();s.selectAllChildren(p)");
    assert_eq!(page.copy(false).unwrap().text, "note");
    keys(&mut page, "End");
    assert_eq!(page.copy(false).unwrap().text, "2024");
    run(&mut page, "q.onbeforeinput=()=>s.selectAllChildren(p)");
    assert_eq!(page.copy(true).unwrap().text, "2024");
    assert_eq!(run(&mut page, "q.value"), "2024-02-29");
    assert_eq!(page.copy(false).unwrap().text, "note");
}

#[test]
fn rich_edits_stop_when_beforeinput_locks_one_end_of_a_backward_selection() {
    for kind in ["insertFromPaste", "insertText", "insertParagraph", "deleteByCut", "deleteContentForward"] {
        let mut page = load("<div id=q contenteditable><b id=a>abc</b><i id=b>def</i></div>");
        run(
            &mut page,
            "q.focus(); const s=getSelection(); s.setBaseAndExtent(b.firstChild,2,a.firstChild,1);
             const events=[];
             q.onbeforeinput=e=>{ events.push(e.inputType); b.contentEditable='false' };
             document.oninput=()=>events.push('input')",
        );
        match kind {
            "insertFromPaste" => page.paste(&Clip { text: "x".into(), html: Some("<u>x</u>".into()) }),
            "insertText" => write(&mut page, "x"),
            "insertParagraph" => keys(&mut page, "Enter"),
            "deleteByCut" => assert_eq!(page.copy(true).unwrap().text, "bcde"),
            _ => keys(&mut page, "Delete"),
        }
        let state = "[q.textContent,s.anchorNode===b.firstChild,s.anchorOffset,
                      s.focusNode===a.firstChild,s.focusOffset,events].join()";
        assert_eq!(run(&mut page, state), format!("abcdef,true,2,true,1,{kind}"));
    }
}

#[test]
fn redirected_deletions_leave_the_previous_paste_as_the_next_undo_step() {
    for cut in [false, true] {
        let mut page = load("<button id=tool>Tool</button><div id=q contenteditable>abc</div>");
        run(&mut page, "q.focus(); const s=getSelection(); s.collapse(q.firstChild,1)");
        write(&mut page, "x");
        page.paste(&Clip { text: "y".into(), html: Some("<b>y</b>".into()) });
        assert_eq!(run(&mut page, "q.textContent"), "axybc");
        run(
            &mut page,
            "s.selectAllChildren(q.querySelector('b'));
             q.addEventListener('beforeinput',()=>tool.focus(),{once:true})",
        );
        if cut {
            assert_eq!(page.copy(true).unwrap().text, "y");
        } else {
            keys(&mut page, "Backspace");
        }
        assert_eq!(run(&mut page, "document.activeElement.id+':'+q.textContent"), "tool:axybc");
        run(&mut page, "q.focus()");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.textContent"), "axbc");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.textContent"), "axybc");
    }
}

#[test]
fn rich_paste_stops_at_cancellation_or_a_change_of_editor() {
    for (event, before) in [("paste", 0), ("beforeinput", 1)] {
        for action in [
            "e.preventDefault()",
            "other.focus(); s.selectAllChildren(other)",
            "field.focus(); field.select()",
        ] {
            let mut page = load(
                "<div id=q contenteditable>draft</div><div id=other contenteditable>stay</div>
                 <input id=field value=keep>",
            );
            let setup = format!(
                "q.focus(); const s=getSelection(); s.selectAllChildren(q);
                 let saved, seen=0, edits=0;
                 q.onpaste=e=>{{ saved=e.clipboardData }};
                 document.addEventListener('beforeinput',()=>seen++,true);
                 document.addEventListener('input',()=>edits++);
                 q.addEventListener('{event}',e=>{{ {action} }})"
            );
            run(&mut page, &setup);
            page.paste(&Clip { text: "private".into(), html: Some("<b>private</b>".into()) });
            let state = "[q.textContent,other.textContent,field.value,seen,edits,
                          saved.types.length,saved.getData('text/plain')].join('|')";
            assert_eq!(run(&mut page, state), format!("draft|stay|keep|{before}|0|0|"), "{event}: {action}");
        }
    }
}

#[test]
fn rich_paste_follows_a_selection_change_inside_the_same_editor() {
    for event in ["paste", "beforeinput"] {
        let mut page = load("<div id=q contenteditable>abcd</div>");
        let setup = format!(
            "q.focus(); const s=getSelection(); s.collapse(q.firstChild,0);
             let edits=[]; q.oninput=e=>edits.push(e.inputType);
             q.addEventListener('{event}',()=>s.setBaseAndExtent(q.firstChild,1,q.firstChild,3))"
        );
        run(&mut page, &setup);
        page.paste(&Clip { text: "plain".into(), html: Some("<b onclick='bad()'>rich</b>".into()) });
        assert_eq!(run(&mut page, "q.innerHTML+'|'+edits"), "a<b>rich</b>d|insertFromPaste", "{event}");
    }
}

#[test]
fn paste_requires_rich_editing_throughout_dispatch() {
    for event in ["paste", "beforeinput"] {
        for (initial, next) in [("true", "plaintext-only"), ("plaintext-only", "true")] {
            let mut page = load(&format!("<div id=q contenteditable={initial}>ab</div>"));
            let setup = format!(
                "q.focus(); getSelection().collapse(q.firstChild,1);
                 q.addEventListener('{event}',()=>q.contentEditable='{next}')"
            );
            run(&mut page, &setup);
            page.paste(&Clip { text: "plain".into(), html: Some("<b>rich</b>".into()) });
            assert_eq!(run(&mut page, "q.innerHTML"), "aplainb", "{event}: {initial}");
        }
    }
}

#[test]
fn pasting_with_shift_only_takes_the_text() {
    let plain = Modifiers { shift: true, ..COMMAND };
    let key = |modifiers| Key { key: "v".into(), modifiers, ..Key::default() };
    for (space, expected) in [
        ("pre", "<p>abc\ndef\n\nghi</p>"),
        ("pre-line", "<p>abc\ndef\n\nghi</p>"),
        ("pre-wrap", "<p>abc\ndef\n\nghi</p>"),
        ("normal", "<p>abc</p><p>def</p><p><br></p><p>ghi</p>"),
    ] {
        let mut page = load(&format!(
            "<pre id=src>abc\ndef\n\nghi</pre><div id=q contenteditable style='white-space:{space}'><p><br></p></div>"
        ));
        run(
            &mut page,
            "const s=getSelection(), original=q.innerHTML, types=[];
             q.onpaste=e=>types.push(e.clipboardData.types.join('+')); s.selectAllChildren(src)",
        );
        let clip = page.copy(false).unwrap();
        run(&mut page, "q.focus(); s.collapse(q.firstChild,0)");
        assert!(page.key_pressed(&key(plain)));
        page.paste(&clip);
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{space}");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML===original"), "true", "{space}");
        // The next one has the markup again, with its key and from a menu.
        for with_key in [true, false] {
            run(&mut page, "q.innerHTML=original; s.collapse(q.firstChild,0)");
            if with_key {
                assert!(page.key_pressed(&key(COMMAND)));
            }
            page.paste(&clip);
            assert_eq!(run(&mut page, "q.innerHTML"), "<pre>abc\ndef\n\nghi</pre>", "{space}");
        }
        assert_eq!(run(&mut page, "types.join()"), "text/plain,text/plain+text/html,text/plain+text/html");
    }
}

#[test]
fn text_and_markup_are_pasted() {
    let mut page = load(&format!("<div id=e contenteditable>ab</div>{SCRIPT}"));
    page.click(13.0, 15.0);
    let html = "<b>x</b><script>alert(1)</script><img src=x onerror=alert(1)>";
    page.paste(&Clip { text: "x".into(), html: Some(html.into()) });
    let shown = run(&mut page, "e.innerHTML");
    assert!(shown.starts_with("a<b>x</b>") && shown.ends_with('b'), "{shown}");
    assert!(!shown.contains("onerror") && !shown.contains("script"), "{shown}");
    run(
        &mut page,
        "e.textContent = 'one two'; getSelection().setBaseAndExtent(e.firstChild, 0, e.firstChild, 4); take()",
    );
    assert_eq!(page.copy(true).unwrap().text, "one ");
    assert_eq!(run(&mut page, "e.textContent + take()"), "twobeforeinput deleteByCut,input deleteByCut");
    page.paste(&Clip::from("1\n2".to_owned()));
    assert_eq!(run(&mut page, "e.innerText"), "1\n2two");
}

#[test]
fn text_is_composed() {
    let mut page = load(&format!("<div id=e contenteditable>ab</div>{SCRIPT}"));
    page.click(13.0, 15.0);
    let line =
        |page: &mut Page| (28..30).any(|y| is_dark(page, 20, y)) || (20..30).any(|y| is_dark(page, 14, y));
    page.compose("mm", Some((2, 2)), false);
    assert_eq!(run(&mut page, "e.textContent"), "ammb");
    assert!(line(&mut page));
    assert_eq!(caret(&page).unwrap().0, 36);
    page.compose("é", None, true);
    assert_eq!(run(&mut page, "e.textContent"), "aéb");
    let log = run(&mut page, "take()");
    assert!(
        log.starts_with(
            "compositionstart,beforeinput insertCompositionText mm,input insertCompositionText mm"
        )
    );
    assert!(log.ends_with("compositionend é"), "{log}");
}

#[test]
fn text_after_a_link_is_not_part_of_it() {
    let mut page = load("<div id=e contenteditable><b><a href=x>ab</a></b></div>");
    page.click(100.0, 15.0);
    write(&mut page, "cd");
    assert_eq!(run(&mut page, "e.innerHTML"), "<b><a href=\"x\">ab</a>cd</b>");
    // But what replaces some of it is.
    let mut page = load("<div id=e contenteditable><a href=x style='font-weight: bold'>ab</a></div>");
    page.click(100.0, 15.0);
    run(&mut page, "getSelection().extend(getSelection().anchorNode, 1)");
    write(&mut page, "cd");
    assert_eq!(run(&mut page, "e.textContent + e.firstChild.textContent"), "acdacd");
}

#[test]
fn repeated_script_steps_stop_at_the_editor_edges() {
    let mut page = load(
        "<div>Before</div><div contenteditable id=q>Editable</div>\
         <div contenteditable id=other>After</div>",
    );
    run(&mut page, "const s=getSelection(), t=q.firstChild; s.collapse(q,0)");
    for unit in ["word", "character"] {
        for (start, way, end) in [(0, "forward", 8), (8, "backward", 0)] {
            let script = format!(
                "s.collapse(t,{start}); for(let i=0;i<10;i++)s.modify('extend','{way}','{unit}');\
                 [s.anchorOffset,s.focusNode===t,s.focusOffset,String(s)].join()"
            );
            assert_eq!(run(&mut page, &script), format!("{start},true,{end},Editable"));
        }
    }
    run(&mut page, "s.collapse(t,8);s.modify('move','right','character')");
    write(&mut page, "!");
    assert_eq!(run(&mut page, "q.textContent+'|'+other.textContent"), "Editable!|After");
}

#[test]
fn deletion_cannot_follow_beforeinput_into_an_independent_nested_editor() {
    for key in ["Backspace", "Delete"] {
        let mut page = load(
            "<div id=q contenteditable>abc<span contenteditable=false>\
             <span id=inner contenteditable>xyz</span></span>def</div>",
        );
        run(
            &mut page,
            "const s=getSelection(); q.focus(); s.collapse(q.firstChild,1);
             let calls=0, edits=0;
             document.oninput=()=>edits++;
             q.addEventListener('beforeinput',()=>{
                 calls++; s.setBaseAndExtent(inner.firstChild,2,inner.firstChild,1)
             },{once:true})",
        );
        keys(&mut page, key);
        let state = "[q.textContent,calls,edits,s.anchorNode===inner.firstChild,
                      s.anchorOffset,s.focusOffset].join()";
        assert_eq!(run(&mut page, state), "abcxyzdef,1,0,true,2,1", "{key}");
        // An explicit second gesture belongs to the inner editor.
        keys(&mut page, key);
        assert_eq!(run(&mut page, "inner.textContent"), "xz");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.textContent"), "abcxyzdef");
    }
}

#[test]
fn deletion_preserves_a_selection_when_one_endpoint_becomes_read_only() {
    for key in ["Backspace", "Delete"] {
        let mut page = load("<div id=q contenteditable><b id=a>abc</b><i id=b>def</i></div>");
        run(
            &mut page,
            "const s=getSelection(); q.focus(); s.setBaseAndExtent(b.firstChild,2,a.firstChild,1);
             let edits=0; q.oninput=()=>edits++;
             q.onbeforeinput=()=>{ b.contentEditable='false' }",
        );
        keys(&mut page, key);
        let state = "[q.textContent,edits,s.anchorNode===b.firstChild,s.anchorOffset,
                      s.focusNode===a.firstChild,s.focusOffset].join()";
        assert_eq!(run(&mut page, state), "abcdef,0,true,2,true,1", "{key}");
    }
}

#[test]
fn deletion_can_follow_a_backward_selection_in_the_same_editor_and_undo() {
    let mut page = load(
        "<div id=q contenteditable>abc<span contenteditable=false>locked</span>\
         <b id=leaf contenteditable>xyz</b></div>",
    );
    run(
        &mut page,
        "const s=getSelection(); q.focus(); s.collapse(q.firstChild,1);
         q.addEventListener('beforeinput',()=>{
             s.setBaseAndExtent(leaf.firstChild,2,leaf.firstChild,1)
         },{once:true})",
    );
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "q.textContent"), "abclockedxz");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.textContent"), "abclockedxyz");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.textContent"), "abclockedxz");
}

#[test]
fn arrow_keys_and_script_selections_cross_read_only_mentions_in_one_step() {
    let mut page =
        load("<div id=q contenteditable>ab<span id=mention contenteditable=false><b>@Lee</b></span>cd</div>");
    let state = "[s.focusNode.data,s.focusOffset,String(s)].join('|')";
    run(&mut page, "const s=getSelection();s.collapse(q.firstChild,2)");
    press(&mut page, "ArrowRight", SHIFT);
    assert_eq!(run(&mut page, state), "cd|0|@Lee");
    press(&mut page, "ArrowLeft", SHIFT);
    assert_eq!(run(&mut page, state), "ab|2|");
    keys(&mut page, "ArrowRight ArrowRight ArrowLeft");
    assert_eq!(run(&mut page, state), "cd|0|");
    run(&mut page, "s.modify('extend','left','character')");
    assert_eq!(run(&mut page, state), "ab|2|@Lee");
    run(&mut page, "s.modify('extend','right','character')");
    assert_eq!(run(&mut page, state), "cd|0|");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "q.textContent+'|'+mention.textContent"), "ab@LeeKcd|@Lee");
    run(&mut page, "s.collapse(q.lastChild,0);s.modify('move','backward','character')");
    assert_eq!(run(&mut page, state), "ab|2|");
}

#[test]
fn moving_to_another_paragraph_stops_before_its_read_only_label() {
    for (start, after) in [("abc", "<br>"), ("<br>", "end")] {
        let mut page = load(&format!(
            "<div contenteditable id=q><p id=a>{start}</p><p id=b>\
             <span contenteditable=false>@Lee</span>{after}</p></div>"
        ));
        run(&mut page, "const s=getSelection();s.collapse(a.firstChild,a.firstChild.length||0)");
        let state = "[s.focusNode.id||s.focusNode.data,s.focusOffset].join()";
        keys(&mut page, "ArrowRight");
        assert_eq!(run(&mut page, state), "b,0");
        keys(&mut page, "ArrowRight");
        assert_eq!(run(&mut page, state), if after == "end" { "end,0" } else { "b,1" });
        keys(&mut page, "ArrowLeft");
        assert_eq!(run(&mut page, state), "b,0");
        write(&mut page, "K");
        assert_eq!(run(&mut page, "b.firstChild.data"), "K");
        assert_eq!(run(&mut page, "b.querySelector('span').textContent"), "@Lee");
    }
}

#[test]
fn a_read_only_word_next_to_collapsed_spaces_is_one_step() {
    let mut page = load(
        "<div contenteditable id=q> <span contenteditable=false>first</span>abc\
         <span contenteditable=false>last</span> </div>",
    );
    let state = "[s.focusNode.data,s.focusOffset].join()";
    run(&mut page, "const s=getSelection();s.collapse(q.firstChild,1);s.modify('move','right','character')");
    assert_eq!(run(&mut page, state), "abc,0");
    run(&mut page, "s.modify('move','left','character')");
    assert_eq!(run(&mut page, state), " ,1");
    run(&mut page, "s.collapse(q.lastChild,0);s.modify('move','backward','character')");
    assert_eq!(run(&mut page, state), "abc,3");
    run(&mut page, "s.modify('move','forward','character')");
    assert_eq!(run(&mut page, state), " ,0");
}

#[test]
fn focusing_an_editor_finds_its_first_line_and_preserves_a_returning_selection() {
    for tag in ["div", "span"] {
        let mut page = load(&format!(
            "<button id=tool>Format</button><{tag} id=q contenteditable>\
             <span></span><!--note--><i>  </i><b id=a>abc</b><i id=b>end</i></{tag}>"
        ));
        let start = "const s=getSelection();q.focus();[s.focusNode===a.firstChild,s.focusOffset].join()";
        assert_eq!(run(&mut page, start), "true,0");
        write(&mut page, "K");
        assert_eq!(run(&mut page, "a.textContent"), "Kabc");
        run(&mut page, "s.setBaseAndExtent(b.firstChild,3,b.firstChild,1);tool.focus();q.focus()");
        assert_eq!(run(&mut page, "[s.anchorOffset,s.focusOffset,String(s)].join()"), "3,1,nd");
        write(&mut page, "X");
        assert_eq!(run(&mut page, "b.textContent"), "eX");
    }
    let mut page = load("<div id=q contenteditable><p><!--note--></p><p id=a><i></i><br></p></div>");
    let start = "const s=getSelection();q.focus();[s.focusNode===a,s.focusOffset].join()";
    assert_eq!(run(&mut page, start), "true,1");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "a.textContent"), "K");
}

#[test]
fn focus_respects_preserved_indentation_and_newlines() {
    for mode in ["true", "plaintext-only"] {
        for (space, offset) in
            [("normal", 4), ("pre-line", 2), ("pre", 0), ("pre-wrap", 0), ("break-spaces", 0)]
        {
            let mut page = load(&format!(
                "<div id=q contenteditable={mode}><span id=a style='white-space:{space}'> \t\n abc</span></div>"
            ));
            let state = "const s=getSelection();q.focus();[s.focusNode===a.firstChild,s.focusOffset].join()";
            assert_eq!(run(&mut page, state), format!("true,{offset}"), "{mode} {space}");
            write(&mut page, "K");
            if offset == 0 {
                assert_eq!(run(&mut page, "a.textContent"), "K \t\n abc");
            } else {
                assert_eq!(run(&mut page, "a.textContent.trimStart().startsWith('K')"), "true");
            }
        }
    }
    let mut page = load("<div id=q contenteditable><pre> </pre><p>abc</p></div>");
    run(&mut page, "q.focus()");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "q.firstChild.textContent"), "K ");
}

#[test]
fn focus_and_typing_skip_hidden_content_but_can_enter_visible_descendants() {
    for attr in
        ["hidden", "style='display:none'", "style='visibility:hidden'", "style='content-visibility:hidden'"]
    {
        let mut page = load(&format!("<div id=q contenteditable><div id=h {attr}>secret</div>abc</div>"));
        assert_eq!(run(&mut page, "q.focus();getSelection().focusNode===q.lastChild"), "true", "{attr}");
        write(&mut page, "K");
        assert_eq!(run(&mut page, "h.textContent+'|'+q.lastChild.data"), "secret|Kabc");
    }
    let mut page = load(
        "<div id=q contenteditable><span style='visibility:hidden'>secret\
         <b id=a style='visibility:visible'>abc</b></span>after</div>",
    );
    run(&mut page, "q.focus()");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "a.textContent"), "Kabc");
}

#[test]
fn when_a_selected_label_disappears_the_next_key_goes_to_a_visible_neighbor() {
    for mode in ["true", "plaintext-only"] {
        for (before, after, expected) in [
            ("", "after", "after:0:abcKafter"),
            ("before", "", "before:6:beforeKabc"),
            ("<b>before</b>", "<i>after</i>", "before:6:beforeKabcafter"),
            ("<p>before</p>", "<p>after</p>", "after:0:beforeabcKafter"),
            ("start<p>", "after</p>", "after:0:startabcKafter"),
            ("before<br>", "<br>after", "DIV:3:beforeabcKafter"),
            ("", "", "DIV:0:Kabc"),
        ] {
            let mut page = load(&format!(
                "<div contenteditable={mode} id=q>{before}<span id=mid>abc</span>{after}</div>"
            ));
            run(
                &mut page,
                "q.focus();const s=getSelection();s.setBaseAndExtent(mid.firstChild,3,mid.firstChild,1);
                 mid.hidden=true;let seen;q.onbeforeinput=e=>{
                   const r=e.getTargetRanges()[0], n=r.startContainer;
                   seen=[n.data||n.nodeName,r.startOffset].join(':')
                 }",
            );
            write(&mut page, "K");
            assert_eq!(run(&mut page, "mid.textContent"), "abc");
            assert_eq!(run(&mut page, "seen+':'+q.textContent"), expected, "{mode}: {before} {after}");
        }
    }
}

#[test]
fn a_stale_caret_does_not_replace_a_hidden_message_when_typing_is_canceled() {
    let mut page = load("<div id=q contenteditable><i id=a>abc</i><b id=b>two</b></div>");
    run(
        &mut page,
        "q.focus();const s=getSelection();s.setBaseAndExtent(a.firstChild,3,a.firstChild,1);
         const old=s.getRangeAt(0);a.hidden=true;q.onbeforeinput=e=>e.preventDefault()",
    );
    write(&mut page, "K");
    assert_eq!(run(&mut page, "[s.getRangeAt(0)===old,s.anchorOffset,s.focusOffset].join()"), "true,3,1");
    run(&mut page, "q.onbeforeinput=null");
    keys(&mut page, "Backspace Delete");
    _ = page.copy(true);
    assert_eq!(run(&mut page, "q.textContent"), "abctwo");
    page.paste(&Clip::from("note".to_owned()));
    assert_eq!(run(&mut page, "a.textContent+'|'+b.textContent"), "abc|notetwo");
}

#[test]
fn rich_insertions_do_not_follow_beforeinput_into_another_editor() {
    for (key, modifiers, kind) in [
        ("x", Modifiers::default(), "insertText"),
        ("Enter", Modifiers::default(), "insertParagraph"),
        ("Enter", SHIFT, "insertLineBreak"),
    ] {
        for action in ["s.collapse(other.firstChild,1)", "s.collapse(inner.firstChild,1)", "tool.focus()"] {
            let mut page = load(
                "<button id=tool>Tool</button><div id=q contenteditable>abc\
                 <span contenteditable=false><span id=inner contenteditable>xyz</span></span></div>\
                 <div id=other contenteditable>def</div>",
            );
            let setup = format!(
                "q.focus(); const s=getSelection(); s.collapse(q.firstChild,1);
                 const initial=document.body.innerHTML, events=[];
                 document.oninput=e=>events.push('input');
                 q.onbeforeinput=e=>{{ events.push(e.inputType); {action} }}"
            );
            run(&mut page, &setup);
            press(&mut page, key, modifiers);
            let state = "[document.body.innerHTML===initial,events].join()";
            assert_eq!(run(&mut page, state), format!("true,{kind}"), "{action}");
        }
    }
}

#[test]
fn rich_insertions_preserve_backward_ranges_when_an_endpoint_is_locked() {
    for (key, modifiers) in [("x", Modifiers::default()), ("Enter", Modifiers::default()), ("Enter", SHIFT)] {
        for endpoint in ["a", "b"] {
            let mut page = load("<div id=q contenteditable><b id=a>abc</b><i id=b>def</i></div>");
            let setup = format!(
                "q.focus(); const s=getSelection(); s.setBaseAndExtent(b.firstChild,2,a.firstChild,1);
                 let edits=0; q.oninput=()=>edits++;
                 q.onbeforeinput=()=>{{ {endpoint}.contentEditable='false' }}"
            );
            run(&mut page, &setup);
            press(&mut page, key, modifiers);
            let state = "[q.textContent,edits,s.anchorNode===b.firstChild,s.anchorOffset,
                          s.focusNode===a.firstChild,s.focusOffset].join()";
            assert_eq!(run(&mut page, state), "abcdef,0,true,2,true,1", "{key}: {endpoint}");
            assert_eq!(run(&mut page, &format!("{endpoint}.contentEditable")), "false");
        }
    }
}

#[test]
fn paragraph_insertion_follows_a_live_caret_in_the_same_editor_and_undo_restores_it() {
    let mut page = load("<div id=q contenteditable><p>abc</p><p>def</p></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(); s.collapse(q.firstChild.firstChild,1);
         q.addEventListener('beforeinput',()=>s.collapse(q.lastChild.firstChild,2),{once:true})",
    );
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "q.innerHTML"), "<p>abc</p><p>de</p><p>f</p>");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), "<p>abc</p><p>def</p>");
}

#[test]
fn script_changes_to_the_target_are_honored_after_beforeinput() {
    for (action, expected) in [
        ("a.hidden=true", "abc|Ktwo"),
        ("a.style.visibility='hidden'", "abc|Ktwo"),
        ("a.inert=true", "abc|two"),
        ("q.inert=true", "abc|two"),
        ("q.hidden=true", "abc|two"),
        ("a.contentEditable='false'", "abc|two"),
        ("a.hidden=true;s.collapse(b.firstChild,2)", "abc|twKo"),
        ("a.hidden=true;a.hidden=false", "aKbc|two"),
    ] {
        let mut page = load("<div id=q contenteditable><i id=a>abc</i><b id=b>two</b></div>");
        run(
            &mut page,
            &format!(
                "q.focus();const s=getSelection();s.collapse(a.firstChild,1);q.onbeforeinput=()=>{{{action}}}"
            ),
        );
        write(&mut page, "K");
        assert_eq!(run(&mut page, "a.textContent+'|'+b.textContent"), expected, "{action}");
    }
}

#[test]
fn a_key_that_locks_the_selected_text_does_not_start_typing_on_another_line() {
    for mode in ["true", "plaintext-only"] {
        for event in ["keydown", "keypress"] {
            for offset in [1, 3] {
                let mut page = load(&format!(
                    "<div id=q contenteditable={mode}><b>start</b><i id=a>abc</i><span id=b>two</span></div>"
                ));
                run(
                    &mut page,
                    &format!(
                        "q.focus();const s=getSelection();s.setBaseAndExtent(a.firstChild,{offset},a.firstChild,1);
                         let count=0;q.onbeforeinput=()=>count++;q.on{event}=()=>a.inert=true"
                    ),
                );
                write(&mut page, "K");
                assert_eq!(run(&mut page, "q.textContent+':'+count"), "startabctwo:0");
                write(&mut page, "N");
                assert_eq!(run(&mut page, "q.textContent+':'+count"), "Nstartabctwo:1");
                run(
                    &mut page,
                    &format!(
                        "a.inert=false;s.collapse(a.firstChild,1);
                         q.on{event}=()=>{{a.inert=true;s.collapse(b.firstChild,2)}}"
                    ),
                );
                write(&mut page, "K");
                assert_eq!(run(&mut page, "q.textContent+':'+count"), "NstartabctwKo:2");
            }
        }
    }
}

#[test]
fn toolbar_return_replaces_an_inert_or_read_only_range_but_keeps_the_label() {
    for mode in ["true", "plaintext-only"] {
        for lock in ["mid.inert=true", "mid.contentEditable='false'"] {
            let mut page = load(&format!(
                "<button id=tool>Format</button><div id=q contenteditable={mode}>before<span id=mid>abc</span>after</div>"
            ));
            let script = format!(
                "q.focus();const s=getSelection();s.setBaseAndExtent(mid.firstChild,3,mid.firstChild,1);
                 tool.focus();{lock};q.focus();[s.focusNode===q.firstChild,s.focusOffset].join()"
            );
            assert_eq!(run(&mut page, &script), "true,0");
            write(&mut page, "K");
            assert_eq!(run(&mut page, "q.textContent"), "Kbeforeabcafter");
            assert_eq!(run(&mut page, "mid.textContent"), "abc");
        }
    }
}

#[test]
fn a_hidden_editor_cannot_receive_a_paste_or_return_key() {
    let mut page = load("<div id=q contenteditable=plaintext-only><b id=a>secret</b>after</div>");
    run(&mut page, "q.focus();const s=getSelection();s.collapse(a.firstChild,1);q.onpaste=()=>q.hidden=true");
    page.paste(&Clip::from("x".to_owned()));
    assert_eq!(run(&mut page, "q.textContent"), "secretafter");
    run(&mut page, "q.hidden=false;q.focus();s.collapse(a.firstChild,1);a.hidden=true");
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "a.innerHTML"), "secret");
    assert_eq!(run(&mut page, "q.querySelectorAll('br').length"), "1");
}

#[test]
fn the_first_key_stays_outside_nested_controls_and_read_only_content() {
    for html in
        ["<textarea>value</textarea>", "<select><option>choice</option></select>", "<img alt=a>", "<input>"]
    {
        let mut page = load(&format!("<div id=q contenteditable><i></i>{html}abc</div>"));
        let start = "const s=getSelection(), c=q.children[1], before=c.outerHTML;\
                     q.focus();[s.focusNode===q,s.focusOffset].join()";
        assert_eq!(run(&mut page, start), "true,1", "{html}");
        write(&mut page, "K");
        assert_eq!(run(&mut page, "c.previousSibling.data+'|'+(c.outerHTML===before)"), "K|true", "{html}");
    }
    for html in ["<span inert>secret</span>", "<button contenteditable=false>fixed</button>", "<b></b>"] {
        let mut page = load(&format!("<div id=q contenteditable><i></i>{html}</div>"));
        let start =
            "const s=getSelection(), before=q.innerHTML;q.focus();[s.focusNode===q,s.focusOffset].join()";
        assert_eq!(run(&mut page, start), "true,0", "{html}");
        write(&mut page, "K");
        assert_eq!(run(&mut page, "q.innerHTML==='K'+before"), "true", "{html}");
    }
    let mut page = load("<div id=q contenteditable><button id=a>click</button>abc</div>");
    run(&mut page, "q.focus()");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "a.textContent"), "Kclick");
}

#[test]
fn script_carets_focus_the_editor_before_the_next_key() {
    let mut page = load(
        "<button id=tool>Format</button><div contenteditable id=a>one</div>\
         <div id=b contenteditable=plaintext-only>two</div>\
         <div id=c contenteditable><b id=leaf contenteditable>abc</b>\
         <div contenteditable=false><div id=d contenteditable>xyz</div></div></div>",
    );
    run(
        &mut page,
        "tool.focus();const s=getSelection(), log=[];
         const current=()=>[document.activeElement.id,s.anchorOffset,s.focusOffset].join();
         tool.onblur=()=>log.push('blur'+s.focusOffset);a.onfocus=()=>log.push('focus'+s.focusOffset);
         s.collapse(a.firstChild,1)",
    );
    assert_eq!(run(&mut page, "current()+'|'+log.join()"), "a,1,1|blur1,focus1");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "a.textContent"), "oKne");
    assert_eq!(run(&mut page, "s.setPosition(b.firstChild,2);current()"), "b,2,2");
    write(&mut page, "L");
    assert_eq!(run(&mut page, "b.textContent"), "twLo");
    assert_eq!(run(&mut page, "s.collapse(d.firstChild,1);current()"), "d,1,1");
    assert_eq!(run(&mut page, "s.collapse(leaf.firstChild,2);current()"), "c,2,2");
    assert_eq!(run(&mut page, "s.collapse(d.firstChild,2);current()"), "d,2,2");
    write(&mut page, "X");
    assert_eq!(run(&mut page, "d.textContent"), "xyXz");
}

#[test]
fn editor_focus_listeners_can_replace_the_new_selection_or_redirect_input() {
    let mut page = load(
        "<button id=tool>Format</button><div contenteditable id=a>one</div>\
         <div contenteditable id=b>two</div><input id=q>",
    );
    run(&mut page, "tool.focus();const s=getSelection();a.onfocus=()=>s.collapse(a.firstChild,2)");
    run(&mut page, "s.collapse(a.firstChild,1)");
    write(&mut page, "Y");
    assert_eq!(run(&mut page, "a.textContent"), "onYe");
    run(&mut page, "tool.focus();a.onfocus=()=>s.collapse(b.firstChild,1);s.collapse(a.firstChild,0)");
    write(&mut page, "Z");
    assert_eq!(run(&mut page, "document.activeElement.id+':'+b.textContent"), "b:tZwo");
    run(&mut page, "a.onfocus=()=>q.focus();s.setPosition(a.firstChild,2)");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "[document.activeElement.id,a.textContent,q.value].join()"), "q,onYe,K");
    run(&mut page, "a.onfocus=null;q.onblur=()=>s.collapse(b.firstChild,2);s.collapse(a,0)");
    assert_eq!(run(&mut page, "document.activeElement.id+':'+s.focusOffset"), "b:2");
}

#[test]
fn script_ranges_keep_their_identity_direction_and_editor() {
    let mut page = load(
        "<button id=tool>Format</button><div contenteditable id=a>one</div>\
         <div contenteditable id=b>two</div>",
    );
    let state = "[document.activeElement.id,s.anchorOffset,s.focusOffset].join()";
    run(
        &mut page,
        "tool.focus();const s=getSelection(), r=new Range();r.selectNodeContents(a);s.addRange(r)",
    );
    assert_eq!(run(&mut page, "s.getRangeAt(0)===r && document.activeElement===a"), "true");
    run(&mut page, "s.setBaseAndExtent(b.firstChild,2,a.firstChild,1)");
    assert_eq!(run(&mut page, state), "b,2,1");
    run(&mut page, "tool.focus();s.collapseToStart()");
    assert_eq!(run(&mut page, state), "a,1,1");
    run(&mut page, "tool.focus();s.extend(a.firstChild,3)");
    assert_eq!(run(&mut page, state), "a,1,3");
    run(&mut page, "tool.focus();s.collapseToEnd()");
    assert_eq!(run(&mut page, state), "a,3,3");
    run(&mut page, "tool.focus();s.selectAllChildren(b)");
    assert_eq!(run(&mut page, state), "b,0,1");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "a.textContent+'|'+b.textContent"), "one|K");
}

#[test]
fn unchanged_or_unavailable_carets_leave_toolbar_focus_alone() {
    let mut page = load(
        "<button id=tool>Format</button><div contenteditable id=a>abc<b hidden id=h>hide</b>\
         <i inert id=locked>no</i><b id=fixed contenteditable=false>fixed</b></div>\
         <div id=plain>ordinary</div><iframe id=f srcdoc='<div contenteditable>draft</div>'></iframe>",
    );
    run(
        &mut page,
        "const s=getSelection();s.collapse(a.firstChild,1);tool.focus();const old=s.getRangeAt(0)",
    );
    run(&mut page, "s.collapse(a.firstChild,1)");
    assert_eq!(run(&mut page, "s.getRangeAt(0)!==old && document.activeElement===tool"), "true");
    for node in ["h", "locked", "fixed", "plain"] {
        let set = format!("s.collapse({node}.firstChild,1);document.activeElement.id");
        assert_eq!(run(&mut page, &set), "tool", "{node}");
    }
    run(
        &mut page,
        "const doc=f.contentDocument, inner=doc.body.firstChild, child=doc.getSelection();
         child.collapse(inner.firstChild,1)",
    );
    assert_eq!(run(&mut page, "document.activeElement.id+':'+child.focusOffset"), "tool:1");
    run(&mut page, "child.setBaseAndExtent(a.firstChild,0,inner.firstChild,3)");
    assert_eq!(run(&mut page, "document.activeElement.id+':'+child.focusOffset"), "tool:1");
    run(&mut page, "f.contentWindow.focus();child.collapse(inner.firstChild,2)");
    assert_eq!(run(&mut page, "doc.activeElement===inner && document.activeElement===f"), "true");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "inner.textContent"), "drKaft");
}

#[test]
fn moving_the_caret_in_a_shadow_editor_retargets_its_focus() {
    let mut page = load("<button id=tool>Format</button><div id=component></div>");
    run(
        &mut page,
        "tool.focus();const root=component.attachShadow({mode:'closed'});
         root.innerHTML='<div contenteditable>abc</div>';const editor=root.firstChild;
         getSelection().collapse(editor.firstChild,1)",
    );
    assert_eq!(run(&mut page, "document.activeElement===component && root.activeElement===editor"), "true");
    write(&mut page, "K");
    assert_eq!(run(&mut page, "editor.textContent"), "aKbc");
}

#[test]
fn whole_documents_can_be_edited_in_frames() {
    let mut page =
        load("<iframe id=f srcdoc='<!doctype html><body onkeydown=\"n = event.key\">ab'></iframe>");
    run(&mut page, "f.contentDocument.designMode = 'on'");
    page.click(100.0, 15.0);
    write(&mut page, "c");
    assert_eq!(run(&mut page, "f.contentDocument.body.innerHTML + f.contentWindow.n"), "abcc");
    run(
        &mut page,
        "f.blur(); f.contentWindow.focus(); f.contentWindow.getSelection().collapse(f.contentDocument.body, 0)",
    );
    write(&mut page, "d");
    assert_eq!(run(&mut page, "f.contentDocument.body.innerHTML"), "dabc");
}

#[test]
fn spaces_that_show_stay_as_they_are_when_something_goes_between_them() {
    let mut page = load("<div id=e contenteditable></div>");
    let mut after = |html: &str, at: u32, command: &str| {
        let script = format!(
            "e.innerHTML = '{html}'; {{ const t = document.createTreeWalker(e, 4).nextNode();
             getSelection().collapse(t, {at}) }} document.execCommand({command}); e.innerHTML"
        );
        run(&mut page, &script).replace("&nbsp;", "_")
    };
    let four = "<div>a&nbsp;&nbsp;&nbsp;&nbsp;b</div>";
    assert_eq!(after(four, 3, "'insertParagraph'"), "<div>a__</div><div>__b</div>");
    assert_eq!(after(four, 5, "'insertParagraph'"), "<div>a____</div><div>b</div>");
    let image = "'insertHTML', false, '<img>'";
    assert_eq!(after("a&nbsp;&nbsp;&nbsp;b", 2, image), "a_<img>__b");
    // Those at the start of a line take turns, as when they are typed.
    assert_eq!(after("a&nbsp;&nbsp;&nbsp;&nbsp;b", 2, "'insertLineBreak'"), "a_<br>_ _b");
    assert_eq!(after("a&nbsp;b", 1, "'insertLineBreak'"), "a<br>_b");
    // What would not show is still changed.
    assert_eq!(after("a &nbsp;b", 2, image), "a_<img> b");
    assert_eq!(after("ab", 1, "'insertText', false, ' '"), "a b");
}

#[test]
fn spaces_stay_where_words_go() {
    let mut page = load("<div id=e contenteditable>a <b>b</b> cd</div>");
    page.click(200.0, 15.0);
    let word = Modifiers {
        alt: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    press(&mut page, "Backspace", word);
    assert_eq!(run(&mut page, "e.innerHTML"), "a <b>b</b>&nbsp;");
    write(&mut page, "e");
    assert_eq!(run(&mut page, "e.innerHTML"), "a <b>b</b> e");
}

#[test]
fn pages_decide() {
    let script = "<script>e.addEventListener('beforeinput', event => {\
        event.preventDefault();\
        const [range] = event.getTargetRanges();\
        log = [event.inputType, event.data, range.startOffset, range.endOffset].join();\
      });</script>";
    let mut page = load(&format!("<div id=e contenteditable>ab</div>{script}"));
    page.click(100.0, 15.0);
    keys(&mut page, "Backspace");
    assert_eq!(run(&mut page, "log + e.textContent"), "deleteContentBackward,,1,2ab");
    write(&mut page, "c");
    assert_eq!(run(&mut page, "log + e.textContent"), "insertText,c,2,2ab");
}

#[test]
fn nested_undo_supersedes_a_pending_keyboard_format_and_keeps_redo() {
    for key in ["b", "i", "u"] {
        let mut page = load("<div id=q contenteditable>abc</div>");
        run(&mut page, "q.focus(); getSelection().setBaseAndExtent(q.firstChild,1,q.firstChild,2)");
        press(&mut page, "b", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML"), "a<b>b</b>c");
        run(
            &mut page,
            "const edits=[]; q.oninput=e=>edits.push(e.inputType);
             q.addEventListener('beforeinput',()=>document.execCommand('undo'),{once:true})",
        );
        press(&mut page, key, COMMAND);
        assert_eq!(run(&mut page, "[q.innerHTML,edits].join()"), "abc,historyUndo", "{key}");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), "a<b>b</b>c", "{key}");
    }
}

#[test]
fn nested_formatting_during_undo_keeps_its_own_history_step() {
    let mut page = load("<div id=q contenteditable>abc</div>");
    run(&mut page, "q.focus(); const s=getSelection(); s.collapse(q.firstChild,3)");
    write(&mut page, "x");
    run(
        &mut page,
        "s.setBaseAndExtent(q.firstChild,1,q.firstChild,2);
         const edits=[]; q.oninput=e=>edits.push(e.inputType);
         q.addEventListener('beforeinput',()=>document.execCommand('italic'),{once:true})",
    );
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "[q.innerHTML,edits].join()"), "a<i>b</i>cx,formatItalic");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), "abcx");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), "abc");
}

#[test]
fn formatting_history_survives_a_temporary_plaintext_switch() {
    for redo in [false, true] {
        let mut page = load("<div id=q contenteditable>abc</div>");
        run(&mut page, "q.focus(); getSelection().setBaseAndExtent(q.firstChild,1,q.firstChild,2)");
        press(&mut page, "u", COMMAND);
        let marked = "a<u>b</u>c";
        assert_eq!(run(&mut page, "q.innerHTML"), marked);
        if redo {
            press(&mut page, "z", COMMAND);
        }
        run(
            &mut page,
            "q.addEventListener('beforeinput',()=>{q.contentEditable='plaintext-only'},{once:true})",
        );
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "q.innerHTML"), if redo { "abc" } else { marked });
        run(&mut page, "q.contentEditable='true'; q.focus()");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "q.innerHTML"), if redo { marked } else { "abc" });
    }
}

#[test]
fn inline_commands_style_editable_text_between_locked_islands() {
    let mut page = load(
        "<div id=q contenteditable><span contenteditable=false>A</span>middle<span contenteditable=false>B</span></div>",
    );
    run(
        &mut page,
        "q.focus();getSelection().selectAllChildren(q);
        const a=q.firstChild,b=q.lastChild,original=q.innerHTML",
    );
    assert_eq!(run(&mut page, "document.execCommand('bold')"), "true");
    assert_eq!(
        run(
            &mut page,
            "[q.firstChild===a,q.lastChild===b,q.querySelector('b').textContent,a.innerHTML,b.innerHTML].join()"
        ),
        "true,true,middle,A,B"
    );
    assert_eq!(run(&mut page, "document.execCommand('undo') && q.innerHTML===original"), "true");
}

#[test]
fn formatting_a_selected_child_again_nests_inside_and_undoes_in_steps() {
    for ends in ["q,0,q,1", "q,1,q,0"] {
        let mut page = load("<div id=q contenteditable>abc</div>");
        run(&mut page, &format!("q.focus(); const s=getSelection(); s.setBaseAndExtent({ends})"));
        let steps = [
            ("bold", "<b>abc</b>"),
            ("italic", "<b><i>abc</i></b>"),
            ("underline", "<b><i><u>abc</u></i></b>"),
            ("strikeThrough", "<b><i><u><strike>abc</strike></u></i></b>"),
            ("superscript", "<b><i><u><strike><sup>abc</sup></strike></u></i></b>"),
            ("subscript", "<b><i><u><strike><sub>abc</sub></strike></u></i></b>"),
        ];
        for (command, expected) in steps {
            assert_eq!(run(&mut page, &format!("document.execCommand('{command}')")), "true", "{command}");
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{ends}: {command}");
            assert_eq!(run(&mut page, "String(s)"), "abc", "{ends}: {command}");
        }
        for at in (0..steps.len()).rev() {
            let expected = if at == 0 { "abc" } else { steps[at - 1].1 };
            assert_eq!(run(&mut page, "document.execCommand('undo')"), "true");
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{ends}: undo {}", steps[at].0);
        }
        for (command, expected) in steps {
            assert_eq!(run(&mut page, "document.execCommand('redo')"), "true");
            assert_eq!(run(&mut page, "q.innerHTML"), expected, "{ends}: redo {command}");
        }
    }
}

#[test]
fn formatting_goes_inside_an_element_only_if_nothing_else_is_selected() {
    let inside = "abc<i><b>def</b></i>ghi";
    let outside = "abc<b><i>def</i></b>ghi";
    let whole = "abc<i>def</i>ghi";
    let cases = [
        (whole, "i.firstChild,0,i.firstChild,3", inside),
        (whole, "i,0,i,1", inside),
        (whole, "i.firstChild,0,q.lastChild,0", inside),
        (whole, "q.firstChild,3,i.firstChild,3", inside),
        (whole, "q.firstChild,3,q.lastChild,0", outside),
        (whole, "q,1,q,2", outside),
        // Both are selected as a whole, so they share one element.
        ("<i>foo</i> <i>bar</i>", "i.firstChild,0,q.lastChild.firstChild,3", "<b><i>foo</i> <i>bar</i></b>"),
        // The spaces of the author stay where they were.
        ("a <i> b </i> c", "i,0,q.lastChild,0", "a <i><b> b </b></i> c"),
    ];
    for (html, ends, expected) in cases {
        let mut page = load(&format!("<div id=q contenteditable>{html}</div>"));
        run(
            &mut page,
            &format!(
                "q.focus(); const i=q.querySelector('i'), s=getSelection(); s.setBaseAndExtent({ends});
                 const text=q.textContent"
            ),
        );
        assert_eq!(run(&mut page, "document.execCommand('bold')"), "true", "{html}: {ends}");
        assert_eq!(run(&mut page, "q.innerHTML"), expected, "{html}: {ends}");
        assert_eq!(run(&mut page, "q.textContent===text"), "true", "{html}: {ends}");
        assert_eq!(run(&mut page, "document.execCommand('undo')"), "true", "{html}: {ends}");
        assert_eq!(run(&mut page, "q.innerHTML"), html, "{html}: {ends}");
    }
}

#[test]
fn formatting_the_contents_of_an_element_goes_around_its_locked_islands() {
    let mut page =
        load("<div id=q contenteditable><i id=i>one <span contenteditable=false>fixed</span> two</i></div>");
    run(
        &mut page,
        "q.focus(); getSelection().selectAllChildren(i);
         const island=i.children[0], original=q.innerHTML, locked=island.outerHTML",
    );
    assert_eq!(run(&mut page, "document.execCommand('bold')"), "true");
    assert_eq!(run(&mut page, "i.innerHTML.replace(locked,'|')"), "<b>one </b>|<b> two</b>");
    assert_eq!(run(&mut page, "[i.parentNode===q,island.parentNode===i].join()"), "true,true");
    assert_eq!(run(&mut page, "document.execCommand('undo') && q.innerHTML===original"), "true");
    assert_eq!(run(&mut page, "i.children[0]===island"), "true");
}

#[test]
fn formatting_commands_reject_locked_and_independent_editor_ranges() {
    for selection in [
        "s.setBaseAndExtent(q.firstChild,1,locked.firstChild,2)",
        "s.setBaseAndExtent(inner.firstChild,2,q.firstChild,1)",
        "s.setBaseAndExtent(q.lastChild,2,q.firstChild,1)",
    ] {
        let mut page = load(
            "<div id=q contenteditable>abc<span id=locked contenteditable=false>fixed\
             <span id=inner contenteditable>xyz</span></span>def</div>",
        );
        run(&mut page, "const s=getSelection(); q.focus()");
        run(&mut page, selection);
        run(
            &mut page,
            "const saved=s.getRangeAt(0), original=q.innerHTML; let edits=0; q.oninput=()=>edits++",
        );
        for command in ["bold", "italic", "underline", "removeFormat", "formatBlock", "insertOrderedList"] {
            let check = format!(
                "[document.queryCommandEnabled('{command}'),document.execCommand('{command}',false,'h2'),
                  q.innerHTML===original,s.getRangeAt(0)===saved,edits].join()"
            );
            assert_eq!(run(&mut page, &check), "false,false,true,true,0", "{selection}: {command}");
        }
    }
}

#[test]
fn link_history_rechecks_protected_children_outside_the_selection() {
    for redo in [false, true] {
        let mut page =
            load("<div id=q contenteditable><a href='old'><b id=t>abc</b><span id=tail>def</span></a></div>");
        run(&mut page, "q.focus(); getSelection().setBaseAndExtent(t.firstChild,1,t.firstChild,2)");
        assert_eq!(run(&mut page, "document.execCommand('createLink',false,'new')"), "true");
        if redo {
            press(&mut page, "z", COMMAND);
        }
        run(
            &mut page,
            "let edits=0; q.oninput=()=>edits++;
             q.addEventListener('beforeinput',()=>{tail.contentEditable='false'},{once:true});
             const state=()=>[q.firstChild.getAttribute('href'),edits].join()",
        );
        let modifiers = Modifiers { shift: redo, ..COMMAND };
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "state()"), if redo { "old,0" } else { "new,0" });
        assert_eq!(run(&mut page, "document.queryCommandEnabled('unlink')"), "false");
        run(&mut page, "tail.contentEditable='inherit'");
        press(&mut page, "z", modifiers);
        assert_eq!(run(&mut page, "state()"), if redo { "new,1" } else { "old,1" });
    }
}

#[test]
fn unlink_during_keyboard_formatting_preserves_markup_and_undo() {
    let mut page = load("<div id=q contenteditable><a href='old'><b id=t>abc</b></a></div>");
    run(
        &mut page,
        "q.focus(); getSelection().setBaseAndExtent(t.firstChild,1,t.firstChild,2);
         const original=q.innerHTML;
         q.addEventListener('beforeinput',()=>document.execCommand('unlink'),{once:true})",
    );
    press(&mut page, "i", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML"), "<b id=\"t\">abc</b>");
    run(&mut page, "q.contentEditable='plaintext-only'");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.querySelector('a')===null"), "true");
    run(&mut page, "q.contentEditable='true'; q.focus()");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), "<b id=\"t\">abc</b>");
}

#[test]
fn link_commands_update_a_nested_selection_without_losing_inline_markup() {
    let mut page = load("<div id=q contenteditable><a href='old'>a<b><i id=t>xyz</i></b>c</a></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(); s.setBaseAndExtent(t.firstChild,2,t.firstChild,1);
         const original=q.innerHTML",
    );
    assert_eq!(run(&mut page, "document.execCommand('createLink',false,'new')"), "true");
    let state = "[q.querySelectorAll('a').length,q.firstChild.getAttribute('href'),t.textContent,s].join()";
    assert_eq!(run(&mut page, state), "1,new,xyz,y");
    assert_eq!(run(&mut page, "document.execCommand('unlink')"), "true");
    assert_eq!(run(&mut page, "q.innerHTML"), "a<b><i id=\"t\">xyz</i></b>c");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.firstChild.getAttribute('href')"), "new");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
}

#[test]
fn link_commands_cannot_rewrite_a_protected_ancestor_or_sibling() {
    for selection in [
        "s.setBaseAndExtent(t.firstChild,2,t.firstChild,1)",
        "s.setBaseAndExtent(inner.firstChild,0,inner.firstChild,2)",
        "s.setBaseAndExtent(q.firstChild,1,inner.firstChild,1)",
        "s.setBaseAndExtent(q.firstChild,1,q.lastChild,1)",
        "s.collapse(inner.firstChild,1)",
    ] {
        let mut page = load(
            "<div id=q contenteditable>ab<a href='old'><b id=t>xyz</b>\
             <span contenteditable=false>fixed<span id=inner contenteditable>inside</span></span>\
             </a>cd</div>",
        );
        run(&mut page, "q.focus(); const s=getSelection()");
        run(&mut page, selection);
        run(
            &mut page,
            "const saved=s.getRangeAt(0), original=q.innerHTML; let edits=0; document.oninput=()=>edits++",
        );
        for command in ["createLink", "unlink"] {
            let check = format!(
                "[document.queryCommandEnabled('{command}'),document.execCommand('{command}',false,'new'),
                  q.innerHTML===original,s.getRangeAt(0)===saved,edits].join()"
            );
            assert_eq!(run(&mut page, &check), "false,false,true,true,0", "{command}: {selection}");
        }
    }
}

#[test]
fn keyboard_formatting_rechecks_the_live_host_and_interior_after_beforeinput() {
    for action in
        ["mid.contentEditable='false'", "s.selectAllChildren(other)", "q.contentEditable='plaintext-only'"]
    {
        let mut page = load(
            "<div id=q contenteditable>ab<span id=mid>cd</span>ef</div>\
             <div id=other contenteditable>xyz</div>",
        );
        let setup = format!(
            "q.focus(); const s=getSelection(); s.setBaseAndExtent(q.firstChild,1,q.lastChild,1);
             let events=[]; document.oninput=()=>events.push('input');
             q.onbeforeinput=e=>{{ events.push(e.inputType); {action} }}"
        );
        run(&mut page, &setup);
        press(&mut page, "b", COMMAND);
        assert_eq!(run(&mut page, "[events,document.querySelectorAll('b').length].join()"), "formatBold,0");
    }
}

#[test]
fn keyboard_formatting_can_follow_a_selection_inside_the_same_editor() {
    let mut page = load("<div id=q contenteditable>abc<span id=leaf contenteditable>xyz</span></div>");
    run(
        &mut page,
        "q.focus(); const s=getSelection(); s.collapse(q.firstChild,1);
         q.addEventListener('beforeinput',()=>s.setBaseAndExtent(leaf.firstChild,2,leaf.firstChild,1),
                            {once:true})",
    );
    press(&mut page, "i", COMMAND);
    assert_eq!(run(&mut page, "leaf.innerHTML"), "x<i>y</i>z");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "leaf.innerHTML"), "xyz");
}

#[test]
fn an_independent_nested_editor_can_link_its_own_inline_text() {
    let mut page = load(
        "<div contenteditable><span contenteditable=false>fixed\
         <span id=q contenteditable><b id=t>xyz</b></span></span></div>",
    );
    run(&mut page, "q.focus(); getSelection().setBaseAndExtent(t.firstChild,1,t.firstChild,2)");
    assert_eq!(run(&mut page, "document.execCommand('createLink',false,'new')"), "true");
    assert_eq!(run(&mut page, "t.innerHTML"), "x<a href=\"new\">y</a>z");
    assert_eq!(run(&mut page, "document.execCommand('unlink')"), "true");
    assert_eq!(run(&mut page, "t.innerHTML"), "xyz");
}

#[test]
fn commands_change_the_look() {
    let mut page = load("<div id=e contenteditable>one two</div>");
    page.click(5.0, 15.0);
    page.click(5.0, 15.0);
    press(&mut page, "b", COMMAND);
    assert_eq!(run(&mut page, "e.innerHTML"), "<b>one</b> two");
    assert_eq!(run(&mut page, "document.execCommand('italic')"), "true");
    assert_eq!(
        run(&mut page, "e.innerHTML + document.queryCommandState('bold')"),
        "<b><i>one</i></b> twotrue"
    );
}

/// Presses and drags over placeholders of several words. The caret has to be
/// where the text that is still empty begins.
#[test]
fn placeholders_are_no_text_for_the_mouse() {
    let mut page = Page::new(400.0, 300.0);
    let types = ["text", "password", "email", "url", "tel", "search", "number"];
    let mut fields: Vec<String> = types.iter().map(|kind| format!("<input type={kind}")).collect();
    fields.push("<input type=number class=native".to_owned());
    fields.push("<textarea".to_owned());
    let styles = [
        ("", 10),
        ("text-align:center", 200),
        ("text-align:right", 389),
        ("text-align:end", 389),
        ("direction:rtl", 389),
        ("direction:rtl;text-align:center", 200),
        ("direction:rtl;text-align:left", 10),
        ("direction:rtl;text-align:end", 10),
    ];
    for (field, (style, left)) in fields.iter().flat_map(|field| styles.map(|style| (field, style))) {
        // Keep the full-width number editor and also exercise both edges
        // of the narrower text area beside the native stepper.
        let native = field.ends_with("class=native");
        let rtl = style.contains("direction:rtl");
        let (first, last, left) = match (native, rtl) {
            (false, _) => (15.0, 385.0, left),
            (true, false) => (
                15.0,
                369.0,
                match left {
                    389 => 373,
                    200 => 192,
                    _ => left,
                },
            ),
            (true, true) => (
                31.0,
                385.0,
                match left {
                    10 => 26,
                    200 => 208,
                    _ => left,
                },
            ),
        };
        let html = format!(
            "<!doctype html><style>*{{margin:0;border:0;outline:0;box-sizing:border-box}}\
             input[type=number]:not(.native){{appearance:none}}\
             input,textarea{{display:block;width:400px;height:60px;padding:0 10px;\
             font:20px/30px monospace}}</style>{field} id=i style='{style}' placeholder='Your new password' autofocus>"
        );
        page.load_html(&html, None);
        page.wait();
        let case = format!("{field} {style}");
        drawn(&mut page);
        assert_eq!(caret(&page).map(|(x, _)| x), Some(left), "{case} by itself");
        run(&mut page, "i.blur(); i.focus()");
        assert_eq!(caret(&page).map(|(x, _)| x), Some(left), "{case} by script");
        for x in [first, 200.0, last] {
            run(&mut page, "document.activeElement.blur()");
            page.click(x, 25.0);
            assert_eq!(caret(&page).map(|(x, _)| x), Some(left), "{case} at {x}");
        }
        page.mouse_pressed(30.0, 25.0, 0, Modifiers::default());
        page.mouse_moved(350.0, 25.0, Modifiers::default());
        assert_eq!(page.selected_text(), None, "{case}");
        page.mouse_released(350.0, 25.0, 0, Modifiers::default());
        // Also twice and three times in a row.
        for _ in 0..3 {
            page.click(200.0, 25.0);
            assert_eq!(page.selected_text(), None, "{case}");
        }
        assert_eq!(caret(&page).map(|(x, _)| x), Some(left), "{case}");
        assert_eq!(run(&mut page, "i.value + getSelection()"), "", "{case}");
        write(&mut page, "a");
        assert_eq!(run(&mut page, "i.value"), if field.contains("number") { "" } else { "a" }, "{case}");
    }
}

#[test]
fn lines_that_are_joined_keep_their_spaces() {
    let cases = [
        // Only the first line of a block moves.
        ("<p>a</p><p id=o>b<br>c</p>", "<p>ab</p><p id=\"o\">c</p>"),
        ("<p>a</p><p id=o><b>b<br>c</b></p>", "<p>a<b>b</b></p><p id=\"o\"><b>c</b></p>"),
        (
            "<p>a</p><p id=o style='white-space: pre'>b\nc</p>",
            "<p>a<span style=\"white-space: pre;\">b</span></p><p id=\"o\" style=\"white-space: pre\">c</p>",
        ),
        ("<p>a</p><pre id=o>b\nc</pre>", "<p>ab</p><pre id=\"o\">c</pre>"),
        ("<p>a</p><p id=o><br></p>", "<p>a</p>"),
    ];
    for (before, after) in cases {
        let mut page = load(&format!("<div id=e contenteditable>{before}</div>"));
        run(&mut page, "getSelection().collapse(o, 0)");
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "e.innerHTML"), after, "{before}");
    }
}

#[test]
fn lines_that_are_joined_keep_the_spaces_that_rules_give_them() {
    let kept = "style=\"white-space: pre;\"";
    let cases = [
        // What a class says is also said where the line goes.
        (
            ".k { white-space: pre }",
            "<p>a</p><span id=o class=k>b</span>",
            format!("<p>a<span id=\"o\" class=\"k\" {kept}>b</span></p>"),
        ),
        // Unless the line that it joins does the same.
        (
            ".k, p { white-space: pre }",
            "<p>a</p><span id=o class=k>b</span>",
            "<p>a<span id=\"o\" class=\"k\">b</span></p>".to_owned(),
        ),
        // `<pre>` only counts if the page itself says something about it.
        ("", "<p>a</p><pre id=o>b</pre>", "<p>ab</p>".to_owned()),
        ("pre { white-space: pre }", "<p>a</p><pre id=o>b</pre>", format!("<p>a<span {kept}>b</span></p>")),
        ("pre { color: red }", "<p>a</p><pre id=o>b</pre>", "<p>ab</p>".to_owned()),
    ];
    for (rules, before, after) in cases {
        let mut page = load(&format!("<style>{rules}</style><div id=e contenteditable>{before}</div>"));
        run(&mut page, "getSelection().collapse(o.firstChild, 0)");
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "e.innerHTML"), after, "{rules} {before}");
    }
}

#[test]
fn enter_splits_what_looks_like_a_block() {
    let cases = [
        ("<span style='display: block'>a|b</span>", "<span>a</span><span>b</span>"),
        ("<div style='display: inline'>a|b</div>", "<div><div>a</div></div><div><div>b</div></div>"),
        ("<p><b>a|</b>b</p>", "<p><b>a</b></p><p>b</p>"),
        ("<p>a<b>|b</b></p>", "<p>a</p><p><b>b</b></p>"),
        ("<p><b>a|</b></p>", "<p><b>a</b></p><p><b><br></b></p>"),
    ];
    let place = "for (const walk = document.createTreeWalker(e, 4); walk.nextNode();) {\
        const text = walk.currentNode, at = text.data.indexOf('|');\
        if (at >= 0) { text.data = text.data.replace('|', ''); getSelection().collapse(text, at); }\
      }";
    for (before, after) in cases {
        let mut page = load(&format!("<div id=e contenteditable>{before}</div>"));
        run(&mut page, place);
        keys(&mut page, "Enter");
        assert_eq!(run(&mut page, "e.innerHTML.replace(/ style=\"[^\"]*\"/g, '')"), after, "{before}");
    }
    // A new line in an inline editor needs a line break after it to show.
    let mut page = load("<span id=e contenteditable>a|</span>b");
    run(&mut page, place);
    keys(&mut page, "Enter");
    assert_eq!(run(&mut page, "e.innerHTML"), "a<br><br>");
}

#[test]
fn a_look_that_was_switched_on_stays_in_the_next_line() {
    let mut page = load("<div id=e contenteditable><p>a</p></div>");
    page.click(100.0, 15.0);
    press(&mut page, "b", COMMAND);
    keys(&mut page, "Enter b");
    assert_eq!(run(&mut page, "e.innerHTML"), "<p>a</p><p><b>b</b></p>");
}

#[test]
fn markup_brings_its_own_look() {
    let cases = [
        ("<b>ab</b>", "<b>a</b><i>x</i><b>b</b>"),
        ("<b class=c>ab</b>", "<b class=\"c\">a<i>x</i>b</b>"),
        ("<b><a href=y>ab</a></b>", "<b><a href=\"y\">a<i>x</i>b</a></b>"),
    ];
    for (before, after) in cases {
        let mut page = load(&format!("<div id=e contenteditable>{before}</div>"));
        run(&mut page, "getSelection().collapse(document.createTreeWalker(e, 4).nextNode(), 1)");
        run(&mut page, "document.execCommand('insertHTML', false, '<i>x</i>')");
        assert_eq!(run(&mut page, "e.innerHTML"), after, "{before}");
    }
}

#[test]
fn the_caret_is_in_the_look_of_markup_from_scripts() {
    let cases = [
        ("<i>x</i>", "italic", "I #text 1 true"),
        ("<u><i>x</i></u>", "underline", "I #text 1 true"),
        // What means something is left as it is.
        ("<i class=c>x</i>", "italic", "e DIV 2 false"),
        ("<a href=z>x</a>", "underline", "e DIV 2 false"),
    ];
    for (markup, look, expected) in cases {
        let mut page = load("<div><div id=e contenteditable><b>ab</b></div></div>");
        run(&mut page, "getSelection().collapse(document.createTreeWalker(e, 4).nextNode(), 1)");
        run(&mut page, &format!("document.execCommand('insertHTML', false, '{markup}')"));
        let caret = "(({ anchorNode: node, anchorOffset: offset }) =>\
            [node.id || node.parentNode.nodeName, node.nodeName, offset].join(' '))(getSelection())";
        let state = format!("{caret} + ' ' + document.queryCommandState('{look}')");
        assert_eq!(run(&mut page, &state), expected, "{markup}");
    }
}

#[test]
fn a_line_that_became_empty_stays() {
    let cases = [
        // An editor that is all there is in its line.
        ("a<br><span id=e contenteditable>x</span>", "<br>", "y"),
        ("a<span id=e contenteditable>x</span>", "", "y"),
        ("<div id=e contenteditable>a<br>x</div>", "a<br><br>", "a<br>y"),
    ];
    for (before, empty, after) in cases {
        let mut page = load(before);
        run(&mut page, "getSelection().selectAllChildren(e); getSelection().collapseToEnd()");
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "e.innerHTML"), empty, "{before}");
        write(&mut page, "y");
        assert_eq!(run(&mut page, "e.innerHTML"), after, "{before}");
    }
}

#[test]
fn a_selected_control_goes_as_a_whole() {
    let mut page = load("<div id=e contenteditable>a<select><option>b</select>c</div>");
    run(&mut page, "getSelection().setBaseAndExtent(e, 1, e, 2)");
    keys(&mut page, "Delete");
    assert_eq!(run(&mut page, "e.innerHTML"), "ac");
}

#[test]
fn the_outer_editor_says_whether_only_text_can_be_there() {
    let cases = [
        ("true", "plaintext-only", "<p>a</p><p>b</p> true"),
        ("plaintext-only", "true", "<p>a<br>b</p> false"),
    ];
    for (outer, inner, after) in cases {
        let html = format!(
            "<div contenteditable={outer}><div id=e tabindex=0 contenteditable={inner}><p>ab</p></div></div>"
        );
        let mut page = load(&html);
        run(&mut page, "getSelection().collapse(e.querySelector('p').firstChild, 1)");
        keys(&mut page, "Enter");
        let got = run(&mut page, "e.innerHTML + ' ' + document.queryCommandEnabled('bold')");
        assert_eq!(got, after, "{html}");
    }
}

#[test]
fn list_history_rechecks_locked_descendants_and_plaintext_mode_before_replay() {
    for command in ["insertOrderedList", "insertUnorderedList"] {
        for redo in [false, true] {
            for lock in ["tail.contentEditable='false'", "q.contentEditable='plaintext-only'"] {
                let mut page =
                    load("<div id=q contenteditable><p>abc<b><span id=tail>def</span></b></p></div>");
                run(&mut page, "q.focus(); getSelection().collapse(q.firstChild.firstChild,1)");
                assert_eq!(run(&mut page, &format!("document.execCommand('{command}')")), "true");
                if redo {
                    press(&mut page, "z", COMMAND);
                }
                let setup = format!(
                    "let edits=0; q.oninput=()=>edits++;
                     q.addEventListener('beforeinput',()=>{{ {lock} }},{{once:true}});
                     const state=()=>[!!q.querySelector('li'),q.textContent,edits].join()"
                );
                run(&mut page, &setup);
                let modifiers = Modifiers { shift: redo, ..COMMAND };
                press(&mut page, "z", modifiers);
                assert_eq!(run(&mut page, "state()"), format!("{},abcdef,0", !redo), "{command}: {lock}");
                run(&mut page, "q.contentEditable='true'; tail.contentEditable='inherit'; q.focus()");
                press(&mut page, "z", modifiers);
                assert_eq!(run(&mut page, "state()"), format!("{redo},abcdef,1"), "{command}: {lock}");
            }
        }
    }
}

#[test]
fn list_conversion_during_keyboard_formatting_is_one_independent_undo_step() {
    let mut page = load("<div id=q contenteditable><p>abc</p><p>def</p></div>");
    run(
        &mut page,
        "q.focus(); const original=q.innerHTML;
         getSelection().setBaseAndExtent(q.lastChild.firstChild,2,q.firstChild.firstChild,1);
         q.addEventListener('beforeinput',()=>document.execCommand('insertOrderedList'),{once:true})",
    );
    press(&mut page, "b", COMMAND);
    let listed = "<ol><li>abc</li><li>def</li></ol>";
    assert_eq!(run(&mut page, "q.innerHTML"), listed);
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "q.innerHTML===original"), "true");
    press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(run(&mut page, "q.innerHTML"), listed);
}

#[test]
fn list_commands_check_the_whole_paragraph_before_moving_a_partial_selection() {
    for command in ["insertOrderedList", "insertUnorderedList"] {
        for selection in [
            "s.collapse(a.firstChild,1)",
            "s.setBaseAndExtent(b.firstChild,2,a.firstChild,1)",
            "s.setBaseAndExtent(a.firstChild,1,inner.firstChild,2)",
        ] {
            let mut page = load(
                "<div id=q contenteditable><p id=a>abc<span contenteditable=false>fixed\
                 <span id=inner contenteditable>xyz</span></span></p><p id=b>def</p></div>",
            );
            run(&mut page, "q.focus(); const s=getSelection()");
            run(&mut page, selection);
            run(
                &mut page,
                "const saved=s.getRangeAt(0), markup=q.innerHTML; let edits=0; q.oninput=()=>edits++",
            );
            let check = format!(
                "[document.queryCommandEnabled('{command}'),document.execCommand('{command}'),
                  q.innerHTML===markup,s.getRangeAt(0)===saved,edits].join()"
            );
            assert_eq!(run(&mut page, &check), "false,false,true,true,0", "{command}: {selection}");
        }
    }
}

#[test]
fn selected_paragraphs_form_a_list_only_inside_the_nested_editor_and_undo_together() {
    for (command, tag, outer) in [("insertOrderedList", "ol", "ul"), ("insertUnorderedList", "ul", "ol")] {
        let mut page = load(&format!(
            "<div contenteditable id=root><{outer}><li>outside<div contenteditable=false>\
             <div id=q contenteditable><p>abc</p><p>def</p><p>tail</p></div></div></li></{outer}></div>"
        ));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), original=root.innerHTML, parent=q.parentNode;
             s.setBaseAndExtent(q.children[1].firstChild,2,q.firstChild.firstChild,1)",
        );
        assert_eq!(run(&mut page, &format!("document.execCommand('{command}')")), "true");
        let expected = format!("<{tag}><li>abc</li><li>def</li></{tag}><p>tail</p>");
        let state = "[root.firstChild.localName,q.parentNode===parent,q.innerHTML].join('|')";
        assert_eq!(run(&mut page, state), format!("{outer}|true|{expected}"));
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "root.innerHTML===original"), "true");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, state), format!("{outer}|true|{expected}"));
    }
}

#[test]
fn partial_list_conversion_keeps_nested_markers_and_backward_anchor_through_history() {
    for (from, to, command) in [("ul", "ol", "insertOrderedList"), ("ol", "ul", "insertUnorderedList")] {
        let marker = if from == "ol" { "type=\"A\" start=\"7\"" } else { "type=\"square\"" };
        let middle =
            format!("<li><b>abc</b><{from} {marker}><li>child</li></{from}></li><li><i>def</i></li>");
        let original = format!("<{from}><li>first</li>{middle}<li>last</li></{from}>");
        let converted =
            format!("<{from}><li>first</li></{from}><{to}>{middle}</{to}><{from}><li>last</li></{from}>");
        let mut page = load(&format!("<div id=q contenteditable>{original}</div>"));
        run(
            &mut page,
            "q.focus(); const s=getSelection(), a=q.querySelector('i').firstChild,
             f=q.querySelector('b').firstChild, child=f.parentNode.nextSibling;
             s.setBaseAndExtent(a,2,f,1)",
        );
        let check = "[s.direction,s.anchorNode===a,s.anchorOffset,s.focusNode===f,s.focusOffset,
                      f.parentNode.nextSibling===child].join()";
        assert_eq!(run(&mut page, &format!("document.execCommand('{command}')")), "true");
        assert_eq!(run(&mut page, "q.innerHTML"), converted);
        assert_eq!(run(&mut page, check), "backward,true,2,true,1,true");
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "q.innerHTML"), original);
        assert_eq!(run(&mut page, check), "backward,true,2,true,1,true");
        press(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
        assert_eq!(run(&mut page, "q.innerHTML"), converted);
        assert_eq!(run(&mut page, check), "backward,true,2,true,1,true");
    }
}

#[test]
fn converting_part_of_a_nested_item_keeps_the_outer_marker() {
    let mut page = load(
        "<div id=q contenteditable><ol type=A start=4><li>outer<ul type=square><li>abc</li>\
         <li>def</li></ul></li></ol></div>",
    );
    run(
        &mut page,
        "q.focus(); const s=getSelection(), text=q.querySelector('ul li').firstChild;
         s.setBaseAndExtent(text,2,text,1); document.execCommand('insertOrderedList')",
    );
    assert_eq!(
        run(&mut page, "q.innerHTML"),
        "<ol type=\"A\" start=\"4\"><li>outer<ol><li>abc</li></ol>\
         <ul type=\"square\"><li>def</li></ul></li></ol>"
    );
    assert_eq!(run(&mut page, "[s.direction,String(s)].join()"), "backward,b");
}

#[test]
fn lists_stay_in_items_of_another_kind() {
    let mut page = load("<div id=e contenteditable><ul><li>a<ol><li>b</ol><li>c</ul></div>");
    run(
        &mut page,
        "getSelection().selectAllChildren(e.querySelector('li')); getSelection().collapseToStart()",
    );
    run(&mut page, "document.execCommand('insertOrderedList')");
    assert_eq!(run(&mut page, "e.innerHTML"), "<ol><li>a<ol><li>b</li></ol></li></ol><ul><li>c</li></ul>");
}

#[test]
fn text_from_markup_has_the_lines_of_pre() {
    let mut page = load("<div id=e contenteditable=plaintext-only></div>");
    run(&mut page, "e.focus()");
    let markup = "<pre>a\\nb</pre><noscript>c</noscript><span>d  e</span>";
    run(&mut page, &format!("document.execCommand('insertHTML', false, '{markup}')"));
    assert_eq!(run(&mut page, "e.innerHTML"), "a<br>bd e");
}

#[test]
fn controls_have_the_same_proportions_in_vertical_text() {
    let controls = [
        "<input>",
        "<input type=password>",
        "<input type=color>",
        "<input type=file>",
        "<textarea rows=4 cols=9></textarea>",
        "<textarea></textarea>",
        "<select multiple size=3><option>one<option>two<option>three<option>four<option>five</select>",
        "<select><option>one<option>two</select>",
        "<button></button>",
    ];
    for control in controls {
        for writing in ["vertical-rl", "vertical-lr", "sideways-lr"] {
            let mut page = Page::new(400.0, 600.0);
            let turned = control.replacen('>', &format!(" style='writing-mode:{writing}'>"), 1);
            page.load_html(&format!("<!doctype html>{control}{turned}"), None);
            page.wait();
            let script = "const [a, b] = Array.from(document.body.children, e => e.getBoundingClientRect());
                [Math.abs(a.width - b.height) < 1, Math.abs(a.height - b.width) < 1, a.width > 0].join()";
            assert_eq!(run(&mut page, script), "true,true,true", "{control} {writing}");
        }
    }
}

#[test]
fn list_boxes_show_as_many_rows_as_they_say_and_scroll() {
    let options = "<option>1<option>2<option>3<option>4<option>5<option>6<option>7<option>8";
    let mut page = load(&format!(
        "<select id=a size=3>{options}</select><select id=b multiple>{options}</select>
         <select id=c size=3 style='height:120px'>{options}</select>
         <select id=d size=3 style='field-sizing:content'>{options}</select>"
    ));
    let rows = "[a,b].map(s => Math.round(s.clientHeight / s.options[0].offsetHeight)).join()";
    assert_eq!(run(&mut page, rows), "3,4");
    assert_eq!(
        run(&mut page, "a.size = 5; [a.scrollHeight > a.clientHeight, c.offsetHeight].join()"),
        "true,120"
    );
    assert_eq!(run(&mut page, rows), "5,4");
    assert_eq!(run(&mut page, "d.scrollHeight <= d.clientHeight"), "true");
    for (writing, next, previous, side) in [
        ("horizontal-tb", "ArrowDown", "ArrowUp", "scrollTop > 0"),
        ("vertical-lr", "ArrowRight", "ArrowLeft", "scrollLeft > 0"),
        ("vertical-rl", "ArrowLeft", "ArrowRight", "scrollLeft < 0"),
    ] {
        run(
            &mut page,
            &format!("b.style.writingMode='{writing}'; b.selectedIndex=0; b.focus(); b.scrollTo(0,0)"),
        );
        keys(&mut page, previous);
        assert_eq!(run(&mut page, "b.value"), "1", "{writing}");
        keys(&mut page, &[next; 6].join(" "));
        assert_eq!(run(&mut page, &format!("b.value + (b.{side})")), "7true", "{writing}");
        keys(&mut page, previous);
        assert_eq!(run(&mut page, "b.value"), "6", "{writing}");
    }
}

#[test]
fn colors_and_plain_sliders_are_drawn() {
    let mut page = load(
        "<style>input{display:block}</style><input type=color id=c value='#12ab34'>
         <input type=range id=r style='appearance:none;width:200px;height:20px;margin:0'>",
    );
    let pixel = |image: &[u8], x: u32, y: u32| -> [u8; 3] {
        image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap()
    };
    assert_eq!(page.element_rect("c"), Some([0.0, 0.0, 50.0, 27.0]));
    let image = drawn(&mut page);
    assert_eq!(pixel(&image, 25, 13), [0x12, 0xab, 0x34]);
    // The thumb is in the middle, with nothing next to it.
    assert_ne!(pixel(&image, 100, 37), [255; 3]);
    assert_eq!(pixel(&image, 30, 37), [255; 3]);
    run(&mut page, "c.style.appearance = 'none'; c.value = '#ff0000'");
    assert_eq!(pixel(&drawn(&mut page), 25, 13), [255, 0, 0]);
    assert_eq!(run(&mut page, "getComputedStyle(c).borderTopLeftRadius"), "0px");
}

#[test]
fn list_boxes_have_no_lines_between_options() {
    let options = "\n  <option>one</option>\n  <option>two</option>\n  <option>three</option>\n";
    let mut page = load(&format!(
        "<select id=a size=3>{options}</select>
         <select id=b size=5>\n<optgroup label=x>{options}</optgroup>\n</select>"
    ));
    let steps = "[a, b].map(s => {
        const [x, y, z] = Array.from(s.options, o => o.getBoundingClientRect());
        return [y.top - x.bottom, z.top - y.bottom].every(gap => Math.abs(gap) < 0.5) && x.height > 5
    }).join()";
    assert_eq!(run(&mut page, steps), "true,true");
    let middle = "r = a.getBoundingClientRect(); [r.x + r.width / 2, r.y + r.height / 2].join()";
    let middle = run(&mut page, middle);
    let (x, y) = middle.split_once(',').unwrap();
    page.click(x.parse().unwrap(), y.parse().unwrap());
    // What the user chose does not follow the attribute anymore.
    let still =
        "a.options[1].setAttribute('selected', ''); a.options[1].removeAttribute('selected'); a.value";
    assert_eq!(run(&mut page, still), "two");
}

/// Drags from one point to another.
fn drag(page: &mut Page, from: [f32; 2], to: [f32; 2], modifiers: Modifiers) {
    page.mouse_moved(from[0], from[1], modifiers);
    page.mouse_pressed(from[0], from[1], 0, modifiers);
    page.mouse_moved(from[0] + 6.0, from[1], modifiers);
    page.mouse_moved(to[0], to[1], modifiers);
    page.mouse_released(to[0], to[1], 0, modifiers);
}

const FIELD: &str = "style='display:block;border:0;width:200px;font:inherit'";

#[test]
fn text_is_dropped_into_fields_and_editors() {
    let mut page = load(&format!(
        "<div id=card draggable=true>card</div><input id=field value=abcd {FIELD}>\
         <div id=editor contenteditable>wxyz</div><input id=fixed readonly value=ab {FIELD}>\
         <div id=empty contenteditable style='height:30px'></div>{SCRIPT}"
    ));
    let none = Modifiers::default();
    run(
        &mut page,
        "allowed='uninitialized'; card.ondragstart=e=>{
             e.dataTransfer.setData('text','NEW'); e.dataTransfer.effectAllowed=allowed };
         card.ondragend=e=>effect=e.dataTransfer.dropEffect;",
    );
    drag(&mut page, [5.0, 15.0], [24.0, 45.0], none);
    assert_eq!(run(&mut page, "take()"), "beforeinput insertFromDrop NEW,input insertFromDrop NEW");
    assert_eq!(run(&mut page, "[field.value,field.selectionStart,effect].join()"), "abNEWcd,5,copy");
    assert_eq!(run(&mut page, "document.activeElement===field"), "true");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "field.value"), "abcd");

    run(&mut page, "take(); editor.onbeforeinput=e=>given=e.dataTransfer.getData('text')");
    drag(&mut page, [5.0, 15.0], [24.0, 75.0], none);
    assert_eq!(run(&mut page, "take()"), "beforeinput insertFromDrop,input insertFromDrop");
    assert_eq!(run(&mut page, "[editor.textContent,given,effect].join()"), "wxNEWyz,NEW,copy");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "editor.textContent"), "wxyz");
    drag(&mut page, [5.0, 15.0], [50.0, 135.0], none);
    assert_eq!(run(&mut page, "[empty.textContent,editor.textContent].join()"), "NEW,wxyz");

    // Not where nobody can write, and not if the page wants something else.
    run(&mut page, "take()");
    drag(&mut page, [5.0, 15.0], [12.0, 105.0], none);
    assert_eq!(run(&mut page, "[fixed.value,effect,take()].join()"), "ab,none,");
    run(&mut page, "field.ondrop=e=>e.preventDefault()");
    drag(&mut page, [5.0, 15.0], [24.0, 45.0], none);
    assert_eq!(run(&mut page, "[field.value,effect,take()].join()"), "abcd,copy,");
    run(&mut page, "field.ondrop=null; allowed='link'");
    drag(&mut page, [5.0, 15.0], [24.0, 45.0], none);
    assert_eq!(run(&mut page, "[field.value,effect,take()].join()"), "abcd,none,");
}

/// The key to copy what is dragged.
const KEEP: Modifiers = if cfg!(target_os = "macos") {
    Modifiers { shift: false, control: false, alt: true, meta: false }
} else {
    Modifiers { shift: false, control: true, alt: false, meta: false }
};

#[test]
fn selected_text_is_dragged_to_other_places() {
    let mut page = load(&format!(
        "<input id=a value='one two' {FIELD}><input id=b value=xy {FIELD}>\
         <div id=editor contenteditable>three <b>four</b></div><p id=plain>plain words</p>{SCRIPT}"
    ));
    let none = Modifiers::default();
    run(
        &mut page,
        "ondragstart=e=>from=e.target.id||e.target.nodeType; ondragend=e=>effect=e.dataTransfer.dropEffect;
         pick=(field,start,end)=>{ field.focus(); field.setSelectionRange(start,end) };
         mark=(node,start,end)=>getSelection().setBaseAndExtent(node,start,node,end)",
    );
    // In a field, with one step to undo for each change.
    run(&mut page, "pick(a,0,4)");
    drag(&mut page, [14.0, 15.0], [84.0, 15.0], none);
    assert_eq!(
        run(&mut page, "take()"),
        "beforeinput deleteByDrag,input deleteByDrag,\
         beforeinput insertFromDrop one ,input insertFromDrop one "
    );
    assert_eq!(
        run(&mut page, "[a.value,a.selectionStart,a.selectionEnd,from,effect].join()"),
        "twoone ,7,7,a,move"
    );
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "a.value"), "two");
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "a.value"), "one two");
    // Nothing happens where it is already.
    run(&mut page, "take(); pick(a,0,4)");
    drag(&mut page, [14.0, 15.0], [36.0, 15.0], none);
    assert_eq!(
        run(&mut page, "[a.value,a.selectionStart,a.selectionEnd,effect,take()].join()"),
        "one two,0,4,none,"
    );
    // To another field, and once more as a copy.
    run(&mut page, "pick(a,0,3)");
    drag(&mut page, [14.0, 15.0], [12.0, 45.0], none);
    assert_eq!(run(&mut page, "[a.value,b.value,document.activeElement.id].join()"), " two,xoney,b");
    run(&mut page, "take(); pick(a,1,4)");
    drag(&mut page, [20.0, 15.0], [1.0, 45.0], KEEP);
    assert_eq!(run(&mut page, "[a.value,b.value,effect].join()"), " two,twoxoney,copy");
    assert_eq!(run(&mut page, "take()"), "beforeinput insertFromDrop two,input insertFromDrop two");
    // A click only moves the caret.
    run(&mut page, "pick(a,1,4)");
    page.mouse_pressed(26.0, 15.0, 0, none);
    assert_eq!(run(&mut page, "[a.selectionStart,a.selectionEnd].join()"), "1,4");
    page.mouse_released(26.0, 15.0, 0, none);
    assert_eq!(run(&mut page, "[a.selectionStart,a.selectionEnd,take()].join()"), "2,2,");

    // In an editor.
    run(&mut page, "editor.focus(); mark(editor.firstChild,0,5)");
    drag(&mut page, [14.0, 75.0], [122.0, 75.0], none);
    assert_eq!(run(&mut page, "[editor.textContent.trim(),from,effect].join()"), "fourthree,3,move");
    assert_eq!(
        run(&mut page, "take()"),
        "beforeinput deleteByDrag,input deleteByDrag,beforeinput insertFromDrop,input insertFromDrop"
    );
    press(&mut page, "z", COMMAND);
    press(&mut page, "z", COMMAND);
    assert_eq!(run(&mut page, "editor.innerHTML"), "three <b>four</b>");
    // Other text stays where it is.
    run(&mut page, "take(); b.value=''; document.activeElement.blur(); mark(plain.firstChild,0,5)");
    drag(&mut page, [14.0, 105.0], [12.0, 45.0], none);
    assert_eq!(run(&mut page, "[plain.textContent,b.value,effect].join()"), "plain words,plain,copy");
    // If the page takes it, it has to remove it as well.
    run(&mut page, "ondrop=e=>{ e.preventDefault(); given=e.dataTransfer.getData('text') }; pick(a,1,4)");
    drag(&mut page, [20.0, 15.0], [122.0, 75.0], none);
    assert_eq!(run(&mut page, "[a.value,given,editor.textContent].join()"), " two,two,three four");
}

#[test]
fn placeholders_do_not_make_a_line_scroll() {
    let mut page = Page::new(400.0, 300.0);
    let long = "placeholder='something very very very very very very very long'";
    page.load_html(
        &format!(
            "<style>::placeholder{{white-space:nowrap}}</style><input id=i {long}><textarea id=t {long}>"
        ),
        None,
    );
    let wider = "[i, t].map(e => e.scrollWidth > e.clientWidth).join()";
    assert_eq!(page.evaluate(wider).unwrap(), "false,true");
    assert_eq!(page.evaluate("i.scrollWidth === i.clientWidth").unwrap(), "true");
    page.evaluate("i.value = i.placeholder").unwrap();
    assert_eq!(page.evaluate(wider).unwrap(), "true,true");
}

#[test]
fn pages_can_choose_how_editors_write_styles_before_there_is_one() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<!doctype html><p id=a>text</p>", None);
    let is = |page: &mut Page, script: &str, value: &str| {
        assert_eq!(page.evaluate(script).as_deref(), Ok(value), "{script}");
    };
    is(&mut page, "document.queryCommandEnabled('styleWithCSS')", "true");
    is(&mut page, "document.execCommand('styleWithCSS', false, 'true')", "true");
    is(&mut page, "document.queryCommandState('styleWithCSS')", "true");
    let bold = "a.contentEditable = 'true'; a.focus(); getSelection().selectAllChildren(a);
        document.execCommand('bold'); a.innerHTML";
    is(&mut page, bold, "<span style=\"font-weight: bold;\">text</span>");
}

#[test]
fn range_sliders_can_have_the_look_of_the_page() {
    let mut page = load(
        "<style>input { appearance: none; display: block; margin: 20px 0; width: 120px; height: 4px; background: #0000ff }
         ::-webkit-slider-thumb { -webkit-appearance: none; width: 20px; height: 20px; background: #ff0000 }
         #r::-webkit-slider-runnable-track { height: 8px; background: #00ff00 }
         #r::-webkit-slider-thumb { height: 16px; margin-top: -4px }
         #n::-webkit-slider-thumb { -webkit-appearance: auto }</style>
         <input type=range id=q value=0><input type=range id=r value=100><input type=range id=n value=0>",
    );
    let pixel = |image: &[u8], x: u32, y: u32| -> [u8; 3] {
        image[((y * WIDTH + x) * 4) as usize..][..3].try_into().unwrap()
    };
    let (red, green, blue) = ([255, 0, 0], [0, 255, 0], [0, 0, 255]);
    let top = |page: &mut Page, id: &str| page.element_rect(id).unwrap()[1] as u32;
    let (q, r, n) = (top(&mut page, "q"), top(&mut page, "r"), top(&mut page, "n"));
    let image = drawn(&mut page);
    // The thumb is higher than the slider, and its middle is that of the slider.
    for y in [q - 7, q + 2, q + 11] {
        assert_eq!([1, 18].map(|x| pixel(&image, x, y)), [red; 2]);
    }
    assert_eq!([pixel(&image, 22, q + 2), pixel(&image, 22, q + 6)], [blue, [255; 3]]);
    // Its margin moves it on the track, which is in the middle too.
    assert_eq!([r - 5, r + 2, r + 8].map(|y| pixel(&image, 110, y)), [red; 3]);
    assert_eq!([r - 1, r + 4].map(|y| pixel(&image, 50, y)), [green; 2]);
    assert_eq!(pixel(&image, 50, r + 8), [255; 3]);
    // This one still looks as usual.
    assert_ne!(pixel(&image, 8, n + 2), red);
    // The middle of the thumb goes from 10 to 110.
    page.click(60.0, q as f32 + 2.0);
    assert_eq!(run(&mut page, "q.value"), "50");
    let moved = drawn(&mut page);
    assert_eq!([52, 68].map(|x| pixel(&moved, x, q - 5)), [red; 2]);
    assert_eq!(pixel(&moved, 5, q - 5), [255; 3]);
    run(&mut page, "q.value = 100");
    assert_eq!(pixel(&drawn(&mut page), 118, q - 5), red);
}
