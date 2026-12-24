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
        let html = format!(
            "<!doctype html><style>*{{margin:0;border:0;outline:0;box-sizing:border-box}}\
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
        for x in [15.0, 200.0, 385.0] {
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

/// An editor that keeps its own text, and what it is told about it.
const CONTEXT: &str = "<script>said = []; c = new EditContext({ text: 'some words', selectionStart: 10, selectionEnd: 10 });\
    e.addEventListener('beforeinput', x => said.push(x.inputType));\
    c.ontextupdate = x => said.push(`${x.updateRangeStart}-${x.updateRangeEnd} '${x.text}' ${x.selectionStart}`);\
    c.ontextformatupdate = x => said.push(x.getTextFormats().map(f => f.rangeStart + '-' + f.rangeEnd + ' ' + f.underlineThickness).join());\
    c.oncharacterboundsupdate = x => said.push(x.rangeStart + ':' + x.rangeEnd);\
    c.oncompositionstart = c.oncompositionend = x => said.push(x.type + ' ' + x.data);\
    e.editContext = c; e.focus(); told = () => said.splice(0).join()</script>";

#[test]
fn pages_can_keep_the_text_themselves() {
    for element in ["<div id=e></div>", "<canvas id=e></canvas>"] {
        let mut page = load(&format!("{element}<p>text{CONTEXT}"));
        write(&mut page, "x");
        assert_eq!(run(&mut page, "told()"), "insertText,10-10 'x' 11");
        keys(&mut page, "Backspace");
        assert_eq!(run(&mut page, "told()"), "deleteContentBackward,10-11 '' 10");
        press(&mut page, "Backspace", if cfg!(target_os = "macos") {
            Modifiers { alt: true, ..Modifiers::default() }
        } else {
            COMMAND
        });
        assert_eq!(run(&mut page, "told()"), "deleteWordBackward,5-10 '' 5");
        // What only the page can do.
        keys(&mut page, "Enter");
        press(&mut page, "b", COMMAND);
        press(&mut page, "z", COMMAND);
        assert_eq!(run(&mut page, "told()"), "insertParagraph,formatBold,historyUndo");
        page.paste(&Clip::from("new\n".to_owned()));
        assert_eq!(run(&mut page, "told()"), "insertFromPaste,5-5 'new\n' 9");
        assert_eq!(run(&mut page, "c.text + e.childNodes.length"), "some new\n0");
        // Nothing comes anymore once it is gone.
        run(&mut page, "e.editContext = null");
        write(&mut page, "x");
        assert_eq!(run(&mut page, "told() + c.attachedElements().length"), "0");
    }
}

#[test]
fn input_methods_change_text_that_a_page_keeps() {
    let mut page = load(&format!("<canvas id=e width=50 height=40></canvas><input id=i>{CONTEXT}"));
    assert_eq!(caret(&page), Some((0, 0)));
    run(&mut page, "c.updateControlBounds(new DOMRect(1, 2, 30, 40)); c.updateSelection(0, 4)");
    assert_eq!(caret(&page), Some((1, 2)));
    run(&mut page, "c.updateSelectionBounds(new DOMRect(7, 8, 1, 20))");
    assert_eq!(caret(&page), Some((7, 8)));
    page.compose("に", Some((3, 3)), false);
    assert_eq!(run(&mut page, "told()"), "compositionstart に,insertCompositionText,0-4 'に' 1,0-1 thin,0:1");
    page.compose("にほん", Some((3, 9)), false);
    assert_eq!(run(&mut page, "told()"), "insertCompositionText,0-1 'にほん' 1,0-1 thin,1-3 thick,0:3");
    page.compose("日本", None, true);
    assert_eq!(run(&mut page, "told()"), "insertCompositionText,0-3 '日本' 2,,0:2,compositionend 日本");
    assert_eq!(run(&mut page, "c.text"), "日本 words");
    // The focus goes elsewhere before it is done.
    page.compose("x", None, false);
    run(&mut page, "told(); i.focus()");
    assert_eq!(run(&mut page, "told() + c.text"), "compositionend x日本x words");
}
