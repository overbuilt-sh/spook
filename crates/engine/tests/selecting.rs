//! Selecting text in pages with the mouse and the keyboard, and copying it.

use spook_engine::{Key, Modifiers, MouseCursor, Page};
use std::time::Duration;

const WIDTH: u32 = 400;
const HEIGHT: u32 = 300;

/// Letters are 12 pixels wide, and lines 30 pixels high.
const STYLE: &str = "<!doctype html><style>*{margin:0;padding:0} body{font:20px/30px monospace}</style>";

fn load(html: &str) -> Page {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    page.load_html(&format!("{STYLE}{html}"), None);
    page.wait();
    page
}

fn drawn(page: &mut Page) -> Vec<u8> {
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    assert!(page.render(&mut pixels, WIDTH, HEIGHT, 1.0));
    pixels
}

fn pixel(page: &mut Page, x: u32, y: u32) -> [u8; 4] {
    drawn(page)[((y * WIDTH + x) * 4) as usize..][..4].try_into().unwrap()
}

fn drag(page: &mut Page, from: (f32, f32), to: (f32, f32)) {
    let none = Modifiers::default();
    page.mouse_pressed(from.0, from.1, 0, none);
    page.mouse_moved((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0, none);
    page.mouse_moved(to.0, to.1, none);
    page.mouse_released(to.0, to.1, 0, none);
}

fn selected(page: &Page) -> String {
    page.selected_text().unwrap_or_default()
}

fn press(page: &mut Page, key: &str, modifiers: Modifiers) -> bool {
    page.key_pressed(&Key { key: key.into(), modifiers, ..Key::default() })
}

const SHIFT: Modifiers = Modifiers { shift: true, control: false, alt: false, meta: false };

/// The key for shortcuts, and that for whole words.
fn command() -> Modifiers {
    let is_mac = cfg!(target_os = "macos");
    Modifiers { meta: is_mac, control: !is_mac, ..Modifiers::default() }
}

fn by_word() -> Modifiers {
    let is_mac = cfg!(target_os = "macos");
    Modifiers { alt: is_mac, control: !is_mac, ..SHIFT }
}

const WHITE: [u8; 4] = [255; 4];

#[test]
fn the_mouse_selects_across_elements_and_lines() {
    let mut page = load("<p>one <b>two</b> three</p>\n<p>four\n  five</p><ul><li>six<li>seven</ul>");
    let before = drawn(&mut page);
    drag(&mut page, (25.0, 15.0), (61.0, 15.0));
    assert_eq!(selected(&page), "e t");
    assert_ne!(pixel(&mut page, 38, 2), WHITE);
    assert_eq!(pixel(&mut page, 22, 2), WHITE);
    assert_eq!(pixel(&mut page, 64, 2), WHITE);
    // Up again, and over more than one block.
    drag(&mut page, (49.0, 45.0), (49.0, 15.0));
    assert_eq!(selected(&page), "two three\n\nfour");
    // What is selected would be dragged.
    page.click(300.0, 250.0);
    drag(&mut page, (49.0, 15.0), (25.0, 105.0));
    assert_eq!(selected(&page), "two three\n\nfour five\n\nsix\nse");
    // Scripts see the same.
    let script = "(s => [s.anchorNode.data, s.anchorOffset, s.focusNode.data, s.focusOffset, s.type, s.direction].join())\
                  (getSelection())";
    assert_eq!(page.evaluate(script).as_deref(), Ok("two,0,seven,2,Range,forward"));
    // A click clears it, wherever that is.
    page.click(300.0, 250.0);
    assert_eq!(page.selected_text(), None);
    assert_eq!(page.evaluate("getSelection().type").as_deref(), Ok("Caret"));
    assert!(drawn(&mut page) == before);
}

#[test]
fn selecting_can_start_next_to_a_link_and_in_what_was_selected() {
    let mut page = load("<p>one <a href=#x>link</a> two</p>");
    drag(&mut page, (46.0, 15.0), (88.0, 15.0));
    assert_eq!(selected(&page), "lin");
    drag(&mut page, (98.0, 15.0), (56.0, 15.0));
    assert_eq!(selected(&page), "ink");
    // Only letters that show as selected are dragged, and a click clears them.
    let none = Modifiers::default();
    drag(&mut page, (1.0, 15.0), (37.0, 15.0));
    assert_eq!(selected(&page), "one");
    page.mouse_pressed(14.0, 15.0, 0, none);
    page.mouse_moved(16.0, 15.0, none);
    assert_eq!(selected(&page), "one");
    page.mouse_released(16.0, 15.0, 0, none);
    assert_eq!(page.selected_text(), None);
    let place = "(s => [s.type, s.anchorNode.data, s.anchorOffset].join())(getSelection())";
    assert_eq!(page.evaluate(place).as_deref(), Ok("Caret,one ,1"));
    // Two clicks still select a word, and pages that do not want drags keep all
    // of selecting.
    page.click(300.0, 250.0);
    (0..2).for_each(|_| _ = page.click(14.0, 15.0));
    assert_eq!(selected(&page), "one");
    page.click(300.0, 250.0);
    let setup = "ondragstart = e => e.preventDefault(); t = document.querySelector('p').firstChild;
                 getSelection().setBaseAndExtent(t, 0, t, 3)";
    page.evaluate(setup).unwrap();
    drag(&mut page, (14.0, 15.0), (37.0, 15.0));
    assert_eq!(selected(&page), "ne");
}

#[test]
fn more_clicks_select_words_and_paragraphs() {
    let mut page = load("<p>It is<b>n’t</b> far, <i>re</i>ally.<br>Not at all</p><pre>a b\nc d</pre>");
    let click = |page: &mut Page, x: f32, y: f32, count: usize| (0..count).for_each(|_| _ = page.click(x, y));
    click(&mut page, 50.0, 15.0, 2);
    assert_eq!(selected(&page), "isn’t");
    click(&mut page, 175.0, 15.0, 2);
    assert_eq!(selected(&page), "really");
    click(&mut page, 30.0, 45.0, 3);
    assert_eq!(selected(&page), "Not at all");
    click(&mut page, 30.0, 75.0, 3);
    assert_eq!(selected(&page), "a b");
    // Whole words, also on the way back.
    let none = Modifiers::default();
    click(&mut page, 54.0, 44.0, 1);
    page.mouse_pressed(54.0, 44.0, 0, none);
    assert_eq!(selected(&page), "at");
    page.mouse_moved(90.0, 45.0, none);
    assert_eq!(selected(&page), "at all");
    page.mouse_moved(5.0, 45.0, none);
    assert_eq!(selected(&page), "Not at");
    page.mouse_released(5.0, 45.0, 0, none);
    // The rest is added with Shift.
    page.click(61.0, 45.0);
    page.mouse_pressed(121.0, 45.0, 0, SHIFT);
    page.mouse_released(121.0, 45.0, 0, SHIFT);
    assert_eq!(selected(&page), "t all");
}

#[test]
fn keys_change_the_selection() {
    let mut page = load("<p>one two</p>\n\n<p>three  four<br>x</p><p>last");
    page.click(37.0, 15.0);
    // Without a selection, the browser scrolls with these.
    assert!(press(&mut page, "ArrowDown", Modifiers::default()));
    assert!(!press(&mut page, "ArrowRight", SHIFT));
    assert!(!press(&mut page, "ArrowRight", SHIFT));
    assert_eq!(selected(&page), " t");
    press(&mut page, "ArrowRight", by_word());
    assert_eq!(selected(&page), " two");
    press(&mut page, "ArrowRight", SHIFT);
    press(&mut page, "ArrowRight", SHIFT);
    assert_eq!(selected(&page), " two\n\nt");
    (0..4).for_each(|_| _ = press(&mut page, "ArrowLeft", by_word()));
    assert_eq!(selected(&page), "one");
    page.click(25.0, 15.0);
    press(&mut page, "ArrowDown", SHIFT);
    assert_eq!(selected(&page), "e two\n\nth");
    press(&mut page, "ArrowUp", SHIFT);
    assert_eq!(page.selected_text(), None);
    if cfg!(target_os = "macos") {
        press(&mut page, "ArrowRight", Modifiers { meta: true, ..SHIFT });
    } else {
        press(&mut page, "End", SHIFT);
    }
    assert_eq!(selected(&page), "e two");
    assert!(!press(&mut page, "a", command()));
    assert_eq!(selected(&page), "one two\n\nthree four\nx\n\nlast");
    // Scripts have the same steps.
    page.evaluate("s = getSelection(); s.collapse(document.querySelector('p').firstChild, 0)").unwrap();
    page.evaluate("s.modify('move', 'forward', 'word'); s.modify('extend', 'right', 'character')").unwrap();
    assert_eq!(page.evaluate("s + s.anchorOffset").as_deref(), Ok(" 3"));
}

#[test]
fn pages_have_a_say() {
    let mut page = load(
        "<p id=a>one <s style='user-select:none'>two</s> three</p><p id=b onselectstart='log.push(1);return false'>four\
         <p id=c onmousedown='return false'>five</p><p><a href=#x onclick='log.push(2)'>link</a></p>\
         <p>x<button onclick='log.push(3)'>button</button></p>\
         <script>log = []; document.onselectionchange = () => log.push(document.getSelection() + '')</script>",
    );
    drag(&mut page, (1.0, 15.0), (155.0, 15.0));
    page.poll();
    // Both spaces are visible, while the struck word is excluded from selection.
    assert_eq!(selected(&page), "one  three");
    let log = page.evaluate("log.pop()");
    assert_eq!(log.as_deref(), Ok("one  three"));
    assert_eq!(page.evaluate("String(getSelection().getRangeAt(0))").as_deref(), Ok("one two three"));
    assert_eq!(
        page.evaluate("getComputedStyle(document.querySelector('s')).userSelect").as_deref(),
        Ok("none")
    );
    // What cannot be selected does not change what is, nor do buttons.
    page.click(60.0, 15.0);
    page.click(30.0, 135.0);
    assert_eq!(selected(&page), "one  three");
    drag(&mut page, (1.0, 75.0), (40.0, 75.0));
    assert_eq!(selected(&page), "one  three");
    drag(&mut page, (1.0, 45.0), (40.0, 45.0));
    assert_eq!(page.selected_text(), None);
    // Links are still followed if the mouse moves a bit.
    page.evaluate("log = []; ondragstart = e => log.push(e.target.localName)").unwrap();
    drag(&mut page, (3.0, 105.0), (13.0, 105.0));
    page.poll();
    assert_eq!(page.selected_text(), None);
    assert_eq!(page.evaluate("log.includes(2) + location.hash").as_deref(), Ok("true#x"));
    assert_eq!(page.evaluate("log.includes('a')").as_deref(), Ok("false"));
    // From further away they are dragged, which is no click and selects nothing.
    page.evaluate("log = []").unwrap();
    drag(&mut page, (3.0, 105.0), (40.0, 105.0));
    page.poll();
    assert_eq!(page.selected_text(), None);
    assert_eq!(page.evaluate("[log.includes('a'), log.includes(2)].join()").as_deref(), Ok("true,false"));
    // Two clicks select in them as well.
    page.click(20.0, 105.0);
    page.click(20.0, 105.0);
    assert_eq!(selected(&page), "link");
}

#[test]
fn selected_lines_follow_layout_while_ranges_keep_their_source_text() {
    let mut page =
        load("<div id=q><br>One<span id=wrap style='display:contents'><br><br></span>Two<br></div>");
    let all = "const s=getSelection(); s.selectAllChildren(q); String(s)";
    assert_eq!(page.evaluate(all).as_deref(), Ok("\nOne\n\nTwo\n"));
    assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("OneTwo"));
    assert_eq!(page.copy(false).unwrap().text, "\nOne\n\nTwo\n");
    let partial = "s.collapse(q.childNodes[3],2);s.extend(q.childNodes[1],1);String(s)";
    assert_eq!(page.evaluate(partial).as_deref(), Ok("ne\n\nTw"));
    assert_eq!(page.evaluate("wrap.style.display='none';String(s)").as_deref(), Ok("neTw"));
    assert_eq!(page.evaluate("wrap.style.display='';String(s)").as_deref(), Ok("ne\n\nTw"));
    assert_eq!(page.evaluate("wrap.firstChild.hidden=true;String(s)").as_deref(), Ok("ne\nTw"));
    assert_eq!(page.evaluate("wrap.inert=true;String(s)").as_deref(), Ok("neTw"));
    assert_eq!(page.evaluate("s.setBaseAndExtent(q,0,q,1);String(s)").as_deref(), Ok("\n"));
    assert_eq!(page.evaluate("s.collapse(q.firstChild,0);String(s)").as_deref(), Ok(""));
}

#[test]
fn a_selection_can_consist_of_just_the_break_between_two_lines() {
    for (tag, lines) in [("p", "\n\n"), ("div", "\n"), ("span", "")] {
        let mut page = load(&format!(
            "<div contenteditable id=q><{tag} id=a>ab</{tag}><{tag} id=b><b>cd</b></{tag}></div>"
        ));
        page.evaluate(
            "const s=getSelection(), x=a.firstChild, y=b.firstChild.firstChild;
             const pick=(...points)=>{s.setBaseAndExtent(...points);return String(s)}",
        )
        .unwrap();
        let edge = if lines.is_empty() { "" } else { "\n" };
        for range in ["x,2,b,0", "x,2,y,0", "y,0,x,2", "a,1,b,0"] {
            assert_eq!(page.evaluate(&format!("pick({range})")).unwrap(), edge, "{tag}: {range}");
            // A block boundary copies a newline. An empty inline gap
            // leaves whatever was already on the clipboard intact.
            let copied = page.copy(false).map(|clip| clip.text);
            assert_eq!(copied.as_deref(), (!lines.is_empty()).then_some("\n"), "{tag}: {range}");
            assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok(""));
        }
        assert_eq!(page.evaluate("pick(x,2,y,1)").unwrap(), format!("{edge}c"));
        assert_eq!(page.evaluate("pick(x,1,y,0)").unwrap(), format!("b{lines}"));
        assert_eq!(page.evaluate("pick(x,1,y,1)").unwrap(), format!("b{lines}c"));
        assert_eq!(page.evaluate("pick(x,0,a,1)").as_deref(), Ok("ab"));
        assert_eq!(page.evaluate("pick(b,0,y,2)").as_deref(), Ok("cd"));
        assert_eq!(page.evaluate("pick(q,0,q,2)").unwrap(), format!("ab{lines}cd"));
    }
}

#[test]
fn a_line_selected_up_to_a_read_only_label_copies_its_separator() {
    for first in ["abc", "<br>"] {
        let mut page = load(&format!(
            "<div contenteditable id=q><p id=a>{first}</p><p id=b><span contenteditable=false>@Lee</span>end</p></div>"
        ));
        page.evaluate("const s=getSelection();s.collapse(a.firstChild,a.firstChild.length||0)").unwrap();
        press(&mut page, "ArrowRight", SHIFT);
        assert_eq!(selected(&page), "\n");
        assert_eq!(page.copy(false).unwrap().text, "\n");
        press(&mut page, "ArrowRight", SHIFT);
        assert_eq!(selected(&page), "\n@Lee");
        assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("@Lee"));
        press(&mut page, "ArrowLeft", SHIFT);
        assert_eq!(selected(&page), "\n");
    }
}

#[test]
fn block_separators_need_rendered_lines_on_both_sides() {
    let mut page = load("<main id=q><div id=a>ab</div><div id=b>cd</div></main>");
    let init = "const s=getSelection();s.setBaseAndExtent(a.firstChild,2,b.firstChild,0);String(s)";
    assert_eq!(page.evaluate(init).as_deref(), Ok("\n"));
    assert_eq!(page.evaluate("b.hidden=true;String(s)").as_deref(), Ok(""));
    assert_eq!(page.evaluate("b.hidden=false;a.style.visibility='hidden';String(s)").as_deref(), Ok(""));
    assert_eq!(page.evaluate("a.style.visibility='';String(s)").as_deref(), Ok("\n"));
    let whole = "const r=new Range();r.selectNode(a);s.removeAllRanges();s.addRange(r);String(s)";
    assert_eq!(page.evaluate(whole).as_deref(), Ok("ab\n"));
    assert_eq!(page.evaluate("String(r)").as_deref(), Ok("ab"));
    assert_eq!(page.evaluate("b.hidden=true;String(s)").as_deref(), Ok("ab"));
    assert_eq!(page.evaluate("s.selectAllChildren(q);String(s)").as_deref(), Ok("ab"));
    assert_eq!(
        page.evaluate("q.innerHTML='<p>only</p>';s.selectAllChildren(q);String(s)").as_deref(),
        Ok("only")
    );
}

#[test]
fn line_breaks_can_separate_selected_lines_without_showing_their_contents() {
    let mut page = load("<div id=q>a <span id=h style='visibility:hidden'>hide<br>hide</span>b</div>");
    let all = "const s=getSelection();s.selectAllChildren(q);String(s)";
    assert_eq!(page.evaluate(all).as_deref(), Ok("a\nb"));
    assert_eq!(page.copy(false).unwrap().text, "a\nb");
    assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("a hidehideb"));
    assert_eq!(page.evaluate("h.hidden=true;String(s)").as_deref(), Ok("a b"));
    assert_eq!(page.evaluate("h.hidden=false;h.inert=true;String(s)").as_deref(), Ok("a b"));
    let change = "h.inert=false;h.style.userSelect='none';String(s)";
    assert_eq!(page.evaluate(change).as_deref(), Ok("a b"));
}

#[test]
fn plain_text_copies_preserve_preformatted_spaces_and_source_case() {
    let mut page = load("<div id=q><pre> hi </pre>there <br>next</div>");
    let all = "const s=getSelection();s.selectAllChildren(q);String(s)";
    assert_eq!(page.evaluate(all).as_deref(), Ok(" hi \nthere\nnext"));
    assert_eq!(page.copy(false).unwrap().text, " hi \nthere\nnext");
    for mode in ["pre", "pre-wrap", "break-spaces"] {
        let set =
            format!("q.style.whiteSpace='{mode}';q.textContent='a\\t  ';s.selectAllChildren(q);String(s)");
        assert_eq!(page.evaluate(&set).as_deref(), Ok("a\t  "), "{mode}");
        assert_eq!(page.copy(false).unwrap().text, "a\t  ");
        let part = "s.setBaseAndExtent(q.firstChild,3,q.firstChild,0);String(s)";
        assert_eq!(page.evaluate(part).as_deref(), Ok("a\t "));
    }
    let mixed = "q.style.whiteSpace='normal';q.innerHTML='<span style=\"white-space:pre\">a  </span> b  ';\
                 s.selectAllChildren(q);String(s)";
    assert_eq!(page.evaluate(mixed).as_deref(), Ok("a   b"));
    page.evaluate("q.style.textTransform='uppercase';q.textContent='straße   so';s.selectAllChildren(q)")
        .unwrap();
    assert_eq!(page.copy(false).unwrap().text, "straße so");
    assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("straße   so"));
}

#[test]
fn only_visible_selectable_text_is_copied_even_when_the_result_is_empty() {
    let mut page = load("<div id=q contenteditable>one <span id=secret hidden>two</span> three</div>");
    page.evaluate("q.focus();const s=getSelection();s.selectAllChildren(q)").unwrap();
    assert_eq!(page.copy(false).unwrap().text, "one three");
    page.evaluate("secret.hidden=false;secret.style.visibility='hidden'").unwrap();
    assert_eq!(page.copy(false).unwrap().text, "one  three");
    page.evaluate("secret.style.visibility='';secret.inert=true").unwrap();
    assert_eq!(page.evaluate("String(s)").as_deref(), Ok("one  three"));
    page.evaluate("secret.inert=false;secret.style.userSelect='none';s.selectAllChildren(secret)").unwrap();
    assert_eq!(page.copy(false).unwrap().text, "two");
    page.evaluate("secret.contentEditable='false'").unwrap();
    assert_eq!(page.copy(false).unwrap().text, "");
    assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("two"));
    page.evaluate("secret.hidden=true;secret.contentEditable='inherit';secret.style.userSelect=''").unwrap();
    page.evaluate("q.oncut=e=>e.preventDefault()").unwrap();
    assert!(page.copy(true).is_none());
    assert_eq!(page.evaluate("secret.textContent").as_deref(), Ok("two"));
    page.evaluate("q.oncut=null;q.onbeforeinput=e=>e.preventDefault()").unwrap();
    assert!(page.copy(true).is_none());
    assert_eq!(page.evaluate("secret.textContent").as_deref(), Ok("two"));
}

#[test]
fn invisible_gaps_do_not_replace_the_clipboard_or_remove_hidden_content() {
    let mut page = load(
        "<div id=q contenteditable><span id=a>one</span><span id=b>two</span><b id=x hidden>saved</b></div>",
    );
    page.evaluate("q.focus();const s=getSelection();s.setBaseAndExtent(a.firstChild,3,b.firstChild,0)")
        .unwrap();
    assert!(page.copy(false).is_none());
    assert!(page.copy(true).is_none());
    page.evaluate("s.selectAllChildren(x)").unwrap();
    assert!(page.copy(false).is_none());
    assert!(page.copy(true).is_none());
    page.evaluate("x.hidden=false;x.oncut=()=>x.hidden=true").unwrap();
    assert!(page.copy(true).is_none());
    assert_eq!(page.evaluate("q.textContent").as_deref(), Ok("onetwosaved"));
    page.evaluate("q.innerHTML='<img alt=icon>';s.selectAllChildren(q)").unwrap();
    assert_eq!(page.copy(false).unwrap().html.as_deref(), Some("<img alt=\"icon\">"));
}

#[test]
fn user_select_auto_follows_restrictions_without_inheriting_the_computed_value() {
    let mut page = load("<div id=outer><div id=a><span id=b>sample</span></div></div>");
    page.evaluate(
        "const s=getSelection();s.selectAllChildren(a);const css=n=>getComputedStyle(n).userSelect",
    )
    .unwrap();
    for value in ["none", "all", "text", "auto", "contain"] {
        let set = format!("outer.style.userSelect='{value}';[css(outer),css(a),css(b)].join()");
        assert_eq!(page.evaluate(&set).unwrap(), format!("{value},auto,auto"));
        assert_eq!(selected(&page), if value == "none" { "" } else { "sample" });
    }
    let explicit = "outer.style.userSelect='none';a.style.userSelect='inherit';css(a)";
    assert_eq!(page.evaluate(explicit).as_deref(), Ok("none"));
    assert_eq!(page.evaluate("a.style.userSelect='unset';css(a)+'|'+s").as_deref(), Ok("auto|"));
    assert_eq!(page.evaluate("b.style.userSelect='text';String(s)").as_deref(), Ok("sample"));
    let alias = "a.style.setProperty('-webkit-user-select','contain');css(a)";
    assert_eq!(page.evaluate(alias).as_deref(), Ok("contain"));
}

#[test]
fn editor_text_can_be_selected_under_a_page_selection_lock() {
    for mode in ["true", "plaintext-only"] {
        let mut page = load(&format!(
            "<div style='user-select:none'><div id=q contenteditable={mode}>the \
             <span id=word style='user-select:none'>quick</span> fox</div><div id=plain>readonly</div></div>"
        ));
        drag(&mut page, (13.0, 15.0), (97.0, 15.0));
        assert_eq!(selected(&page), "he quic");
        assert_ne!(pixel(&mut page, 60, 2), WHITE);
        assert_eq!(page.copy(false).unwrap().text, "he quic");
        let all = "const s=getSelection();s.selectAllChildren(q);String(s)";
        assert_eq!(page.evaluate(all).as_deref(), Ok("the quick fox"));
        assert_eq!(page.evaluate("word.contentEditable='false';String(s)").as_deref(), Ok("the  fox"));
        assert_eq!(page.copy(false).unwrap().text, "the  fox");
        assert_eq!(pixel(&mut page, 60, 2), WHITE);
        let edit = "word.setAttribute('contenteditable','invalid');q.style.userSelect='none';String(s)";
        assert_eq!(page.evaluate(edit).as_deref(), Ok("the quick fox"));
        assert_eq!(page.evaluate("q.contentEditable='false';String(s)").as_deref(), Ok(""));
        assert_eq!(page.evaluate("s.getRangeAt(0).toString()").as_deref(), Ok("the quick fox"));
        assert_eq!(page.evaluate("s.selectAllChildren(plain);String(s)").as_deref(), Ok(""));
    }
}

#[test]
fn slot_styles_and_dom_editability_are_independent() {
    let mut page = load("<div id=h contenteditable><span id=child>editable</span></div>");
    let setup = "const root=h.attachShadow({mode:'open'});root.innerHTML=\
                 '<div style=\"user-select:none\"><slot></slot><span>fixed</span></div>';\
                 const s=getSelection();s.selectAllChildren(child);String(s)";
    assert_eq!(page.evaluate(setup).as_deref(), Ok("editable"));
    assert_eq!(page.evaluate("s.selectAllChildren(root.querySelector('span'));String(s)").as_deref(), Ok(""));
    let toggle = "s.selectAllChildren(child);h.contentEditable='false';String(s)";
    assert_eq!(page.evaluate(toggle).as_deref(), Ok(""));
    assert_eq!(page.evaluate("h.contentEditable='true';String(s)").as_deref(), Ok("editable"));
    let invert = "h.contentEditable='false';root.firstChild.contentEditable='true';\
                  child.style.userSelect='none';s.selectAllChildren(child);String(s)";
    assert_eq!(page.evaluate(invert).as_deref(), Ok(""));
}

#[test]
fn a_live_selection_tracks_visibility_and_document_editing_before_paint() {
    let mut page = load(
        "<style>#q:read-write {color: red}#q, #fixed {user-select:none}</style>\
         <div id=q>abc<span contenteditable=false id=fixed>def</span></div>",
    );
    let init = "const s=getSelection();s.selectAllChildren(q);String(s)";
    assert_eq!(page.evaluate(init).as_deref(), Ok(""));
    let edit = "document.designMode='on';[String(s),getComputedStyle(q).color].join('|')";
    assert_eq!(page.evaluate(edit).as_deref(), Ok("abc|rgb(255, 0, 0)"));
    assert_eq!(page.evaluate("q.style.visibility='hidden';String(s)").as_deref(), Ok(""));
    page.evaluate("q.style.visibility='visible'").unwrap();
    assert_eq!(page.copy(false).unwrap().text, "abc");
    assert_eq!(page.evaluate("document.designMode='off';String(s)").as_deref(), Ok(""));
    assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("abcdef"));
}

#[test]
fn a_document_selection_uses_rendered_light_children_in_range_order() {
    for mode in ["open", "closed"] {
        let mut page = load(
            "<div id=q><div id=h><span slot=b>Two</span><br slot=mid><br><span slot=a>One</span></div></div>",
        );
        let setup = format!(
            "const root=h.attachShadow({{mode:'{mode}'}});root.innerHTML=\
             'inner<slot name=a></slot><slot name=mid></slot><slot name=b></slot>';\
             const s=getSelection();s.selectAllChildren(q);String(s)"
        );
        assert_eq!(page.evaluate(&setup).as_deref(), Ok("Two\nOne"));
        assert_eq!(page.copy(false).unwrap().text, "Two\nOne");
        assert_eq!(page.evaluate("String(s.getRangeAt(0))").as_deref(), Ok("TwoOne"));
        assert_eq!(page.evaluate("h.querySelector('br').slot='';String(s)").as_deref(), Ok("TwoOne"));
        let inside = "s.setBaseAndExtent(root.firstChild,0,root.firstChild,5);String(s)";
        assert_eq!(page.evaluate(inside).as_deref(), Ok("inner"));
    }
}

#[test]
fn explicit_breaks_and_block_boundaries_do_not_duplicate_each_other() {
    let mut page = load(
        "<div id=q><div>a<br></div><div>b</div><div><br></div><div>c</div>\
         <table><tr><td>d<td>e<tr><td>f<td>g</table></div>",
    );
    let all = "getSelection().selectAllChildren(q);String(getSelection())";
    assert_eq!(page.evaluate(all).as_deref(), Ok("a\nb\n\nc\nd\te\nf\tg"));
    assert_eq!(page.copy(false).unwrap().text, "a\nb\n\nc\nd\te\nf\tg");
}

#[test]
fn copied_cells_stay_in_their_columns() {
    let mut page = load("<table id=q></table>");
    page.evaluate("const s=getSelection()").unwrap();
    for (rows, text) in [
        // Without anything in them.
        ("<tr><td>a<td>b<td>c<tr><td>d<td><td>f<tr><td><td>h<td>i", "a\tb\tc\nd\t\tf\n\th\ti"),
        ("<tr><th></th><th>x</th></tr><tr><td>1</td><td>2</td></tr>", "\tx\n1\t2"),
        // As source text is usually written.
        ("<tr>\\n <td>\\n a\\n </td>\\n <td>\\n b\\n </td>\\n</tr>", "a\tb"),
        ("<tr><td>a<br></td><td>b</td></tr>", "a\n\tb"),
        // Blocks have lines of their own.
        ("<tr><td><div>a</div></td><td><div>b</div></td></tr>", "a\n\t\nb"),
        // The numbers of lines of source text are not part of it.
        ("<tr><td style=\"user-select:none\">1<td>a<tr><td style=\"user-select:none\"><td>b", "a\nb"),
    ] {
        let all = format!("q.innerHTML='{rows}';s.selectAllChildren(q);String(s)");
        assert_eq!(page.evaluate(&all).as_deref(), Ok(text), "{rows}");
        assert_eq!(page.copy(false).unwrap().text, text, "{rows}");
    }
    let part = "q.innerHTML='<tr><td>a<td>b<td>c';const [x,y,z]=q.querySelectorAll('td');\
                s.setBaseAndExtent(y.firstChild,0,z.firstChild,1);String(s)";
    assert_eq!(page.evaluate(part).as_deref(), Ok("b\tc"));
    // Nothing of the first cell is selected.
    let after = "s.setBaseAndExtent(x.firstChild,1,y.firstChild,1);String(s)";
    assert_eq!(page.evaluate(after).as_deref(), Ok("b"));
}

#[test]
fn selecting_a_field_between_anchor_clicks_starts_a_new_sequence() {
    let mut page = load("<p><a id=jump>Open here</a></p><input id=q value=draft>");
    let setup = "const seen = []; jump.onclick = e => {
        e.preventDefault(); seen.push(e.detail + ':' + getSelection())
    }; q.select(); jump.click()";
    page.evaluate(setup).unwrap();
    // Only the real click on the plain anchor places a caret.
    page.click(15.0, 15.0);
    assert_eq!(page.evaluate("seen.join('|')").as_deref(), Ok("0:draft|1:"));
    page.evaluate("jump.href = '#note'; q.select()").unwrap();
    page.click(15.0, 15.0);
    page.click(15.0, 15.0);
    assert_eq!(page.evaluate("seen.join('|')").as_deref(), Ok("0:draft|1:|1:draft|2:Open"));
    assert_eq!(page.copy(false).unwrap().text, "Open");
    // A press in the field itself can still start a double click.
    page.click(15.0, 45.0);
    page.click(15.0, 45.0);
    assert_eq!(page.copy(false).unwrap().text, "draft");
}

#[test]
fn a_link_keeps_the_field_selection_left_by_unselectable_text() {
    let mut page = load(
        "<p style='user-select:none'><span>Hint</span></p><p><a id=jump href=#note><span>Read</span></a></p>\
         <p>Ordinary text</p><input id=q value='a draft'>",
    );
    let setup = "let seen; jump.onclick = e => {
        seen = [document.activeElement.id, e.pointerType, e.pointerId, e.isPrimary, getSelection()].join(':')
    }; q.focus(); q.setSelectionRange(2, 7)";
    page.evaluate(setup).unwrap();
    page.click(15.0, 15.0);
    assert_eq!(page.evaluate("String(getSelection())").as_deref(), Ok("draft"));
    page.click(15.0, 45.0);
    page.poll();
    assert_eq!(page.evaluate("seen + location.hash").as_deref(), Ok("jump:mouse:1:true:draft#note"));
    // A subsequent link click must not recall an old field selection.
    page.evaluate("q.select()").unwrap();
    page.click(15.0, 75.0);
    page.click(15.0, 45.0);
    assert_eq!(page.evaluate("seen").as_deref(), Ok("jump:mouse:1:true:"));
}

#[test]
fn a_page_drag_replaces_the_selection_kept_by_a_toolbar_button() {
    let mut page = load(
        "<p>page words</p><p><a href=#note>Read</a></p>\
         <button id=b style='display:block;width:90px;height:30px'>Use</button><input id=q value=draft>",
    );
    let setup = "const seen = []; b.onclick = e => seen.push(e.detail + ':' + getSelection()); q.select()";
    page.evaluate(setup).unwrap();
    page.click(15.0, 75.0);
    press(&mut page, "Enter", Modifiers::default());
    assert_eq!(page.evaluate("seen.join('|')").as_deref(), Ok("1:draft|0:draft"));
    drag(&mut page, (1.0, 15.0), (49.0, 15.0));
    assert_eq!(page.evaluate("String(getSelection())").as_deref(), Ok("page"));
    assert_eq!(page.copy(false).unwrap().text, "page");
    page.click(15.0, 45.0);
    assert_eq!(page.evaluate("getSelection().type").as_deref(), Ok("None"));
}

#[test]
fn selected_text_has_the_colors_of_the_page() {
    let mut page = load(
        "<style>.a::selection{background:#0f0;color:#f00} .b::selection{color:#00f}</style>\
         <p class=a>███</p><p class=b>███</p><p>   ███</p><p id=e>&nbsp;&nbsp;x",
    );
    page.evaluate("getSelection().selectAllChildren(document.body)").unwrap();
    assert_eq!(pixel(&mut page, 60, 15), WHITE);
    assert_eq!(pixel(&mut page, 18, 15), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 18, 2), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 18, 45), [0, 0, 255, 255]);
    assert_eq!(pixel(&mut page, 18, 75), [0, 0, 0, 255]);
    let calm = pixel(&mut page, 6, 105);
    assert!(calm[2] > calm[0] && calm[0] > 100, "{calm:?}");
    // The range moves with the document, and the picture with that.
    page.evaluate("r = getSelection().getRangeAt(0); r.setStart(e.firstChild, 1)").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(pixel(&mut page, 6, 105), WHITE);
    assert_eq!(pixel(&mut page, 18, 105), calm);
    page.evaluate("e.remove()").unwrap();
    assert_eq!(page.selected_text(), None);
    drawn(&mut page);
}

#[test]
fn text_is_selected_wherever_it_is() {
    // Columns
    let mut page =
        load("<div style='columns:2;column-gap:0;width:240px;height:60px'>aa bb<br>cc<br>dd ee<br>ff</div>");
    drag(&mut page, (13.0, 45.0), (145.0, 15.0));
    assert_eq!(selected(&page), "c\ndd");
    // Tables
    let mut page = load("<table cellspacing=0><tr><td>a<td>b<tr><td>c<td>d</table><p>after");
    drag(&mut page, (1.0, 15.0), (30.0, 45.0));
    assert_eq!(selected(&page), "a\tb\nc\td");
    // Text that runs the other way
    let mut page = load("<p>ab אבג cd</p><p dir=rtl>שלום עולם</p>");
    drag(&mut page, (1.0, 15.0), (110.0, 15.0));
    assert_eq!(selected(&page), "ab אבג cd");
    page.click(396.0, 45.0);
    press(&mut page, "ArrowRight", by_word());
    assert_eq!(selected(&page), "שלום");
    drawn(&mut page);
    // Boxes that are turned or lines that go down
    let mut page = load("<p style='width:120px;transform:translate(100px,60px) rotate(90deg)'>turned</p>");
    drag(&mut page, (160.0, 16.0), (160.0, 53.0));
    assert_eq!(selected(&page), "tur");
    drawn(&mut page);
    let mut page = load("<p style='writing-mode:vertical-rl;height:200px'>down here</p>");
    drag(&mut page, (385.0, 1.0), (385.0, 49.0));
    assert_eq!(selected(&page), "down");
    // Changed letters and spaces
    let mut page =
        load("<p style='text-transform:uppercase'>stra&szlig;e   so</p><p>a&shy;b <span>  c</span></p>");
    drag(&mut page, (49.0, 15.0), (109.0, 15.0));
    assert_eq!(selected(&page), "ße s");
    drag(&mut page, (13.0, 45.0), (60.0, 45.0));
    assert_eq!(selected(&page), "b c");
}

#[test]
fn text_is_selected_in_other_trees() {
    let mut page = load(
        "<p>before</p><div id=h><p>slotted</p></div><p>after</p><script>\
         h.attachShadow({mode: 'open'}).innerHTML = '<style>p{margin:0}</style><p>inner</p><slot></slot>'</script>",
    );
    drag(&mut page, (13.0, 45.0), (37.0, 45.0));
    assert_eq!(selected(&page), "nn");
    drag(&mut page, (1.0, 45.0), (25.0, 105.0));
    drawn(&mut page);
    assert!(selected(&page).ends_with("af"), "{}", selected(&page));
    drag(&mut page, (25.0, 105.0), (13.0, 15.0));
    assert!(selected(&page).starts_with("efore"), "{}", selected(&page));

    let mut page = load(
        "<p>around</p><iframe style='border:0;width:200px;height:60px' srcdoc='<!doctype html><body style=\"margin:0;\
         font:20px/30px monospace\">in a frame'></iframe><p>after",
    );
    let before = drawn(&mut page);
    drag(&mut page, (1.0, 45.0), (49.0, 45.0));
    assert_eq!(selected(&page), "in a");
    assert!(drawn(&mut page) != before);
    assert_eq!(page.evaluate("getSelection() + '' + frames[0].getSelection()").as_deref(), Ok("in a"));
    // There is one selection at a time.
    drag(&mut page, (1.0, 15.0), (25.0, 15.0));
    assert_eq!(selected(&page), "ar");
    assert_eq!(page.evaluate("frames[0].getSelection().type").as_deref(), Ok("None"));
}

#[test]
fn pages_scroll_towards_the_mouse() {
    let lines: String = (0..100).map(|line| format!("<p>line {line}</p>")).collect();
    let mut page = load(&lines);
    let none = Modifiers::default();
    page.mouse_pressed(1.0, 15.0, 0, none);
    page.mouse_moved(60.0, 330.0, none);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    page.run_until(std::time::Duration::from_secs(20), &mut |page| page.scroll() > 300.0);
    assert!(std::time::Instant::now() < end, "it did not scroll");
    assert!(selected(&page).lines().count() > 40, "{}", selected(&page));
    page.mouse_released(60.0, 330.0, 0, none);
    let place = page.scroll();
    page.poll();
    std::thread::sleep(std::time::Duration::from_millis(40));
    page.poll();
    assert_eq!(page.scroll(), place);
}

#[test]
fn the_mouse_shows_where_text_is() {
    let page = load("<p>text <a href=x>link</a><p style='user-select:none'>none<p style='cursor:help'>help");
    assert_eq!(page.cursor_at(20.0, 15.0), MouseCursor::Text);
    assert_eq!(page.cursor_at(70.0, 15.0), MouseCursor::Pointer);
    assert_eq!(page.cursor_at(300.0, 15.0), MouseCursor::Default);
    assert_eq!(page.cursor_at(20.0, 45.0), MouseCursor::Default);
    assert_eq!(page.cursor_at(20.0, 75.0), MouseCursor::Help);
}

#[test]
fn scripts_select_across_shadow_trees() {
    let page = |ends: &str| {
        let mut page = load(
            "<p>one</p><div id=a></div><p id=m>two</p><div id=b><i>unseen</i></div><p>three</p><script>\
             ra = a.attachShadow({mode: 'open'}); ra.innerHTML = '<p style=margin:0>inner</p>';\
             rb = b.attachShadow({mode: 'open'}); rb.innerHTML = '<p>other</p>'</script>",
        );
        page.evaluate(&format!("getSelection().setBaseAndExtent({ends})")).unwrap();
        drawn(&mut page);
        selected(&page).split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let inner = "ra.firstChild.firstChild, 2";
    let other = "rb.firstChild.firstChild, 2";
    assert_eq!(page(&format!("{inner}, {other}")), "ner two ot");
    assert_eq!(page(&format!("{other}, {inner}")), "ner two ot");
    assert_eq!(page(&format!("document, 0, {inner}")), "one in");
    assert_eq!(page(&format!("{other}, m.firstChild, 1")), "wo ot");
    assert_eq!(page(&format!("a, 0, {inner}")), "in");
    assert_eq!(page("m, 0, rb, 1"), "two other");
}

#[test]
fn colors_of_selected_text_come_from_around_it() {
    let mut page = load(
        "<style>div::selection{background:#0f0} b::selection{color:#f00}</style><div><p>&nbsp;<b>███</b></p></div>",
    );
    page.evaluate("getSelection().selectAllChildren(document.body)").unwrap();
    assert_eq!(pixel(&mut page, 6, 15), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 30, 15), [255, 0, 0, 255]);
}

#[test]
fn colors_of_selected_text_can_change() {
    let mut page = load(
        "<style>:root{--back:#f00} ::selection{background:var(--back)}</style><div id=d><p>&nbsp;<b>x</b></p></div>",
    );
    page.evaluate("getSelection().selectAllChildren(document.body)").unwrap();
    assert_eq!(pixel(&mut page, 6, 15), [255, 0, 0, 255]);
    page.evaluate("document.documentElement.style.setProperty('--back', '#0f0')").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(pixel(&mut page, 6, 15), [0, 255, 0, 255]);
    page.evaluate("d.style.setProperty('--back', '#00f')").unwrap();
    assert_eq!(pixel(&mut page, 6, 15), [0, 0, 255, 255]);
}

/// Says how long it takes to draw another selection in a long page.
#[test]
#[ignore = "only measures"]
fn long_pages_are_quick() {
    let line =
        "<p>Some words <b>that</b> are <a href=x>long</a> enough to fill a line or two of this page.</p>";
    let mut page = load(&line.repeat(5000));
    drawn(&mut page);
    let none = Modifiers::default();
    page.mouse_pressed(20.0, 15.0, 0, none);
    let mut times = Vec::new();
    for y in 0..60_u8 {
        let start = std::time::Instant::now();
        page.mouse_moved(200.0, 20.0 + f32::from(y) * 4.0, none);
        let moved = start.elapsed();
        page.scene(1.0);
        times.push((moved, start.elapsed()));
    }
    let slowest = times.iter().skip(1).max_by_key(|(_, all)| *all);
    eprintln!("first {:?}, slowest of the others {slowest:?}", times[0]);
    page.key_pressed(&Key { key: "a".into(), modifiers: command(), ..Key::default() });
    let start = std::time::Instant::now();
    page.scene(1.0);
    eprintln!("all: {:?}", start.elapsed());
    let start = std::time::Instant::now();
    eprintln!("{} letters in {:?}", selected(&page).len(), start.elapsed());
}

#[test]
fn ranges_have_a_box_for_each_line() {
    // What a script finds becomes a text that can be read back.
    let page = load(
        "<div style='width:80px' id=a>one <b>two</b> three</div><p id=b></p>\
         <script>const say = [], range = new Range(), rects = (from, at, to, end) => {\
            range.setStart(from, at); range.setEnd(to, end);\
            return [...range.getClientRects()].map(r => [Math.round(r.x / 12), Math.floor(r.y / 30), Math.round(r.width / 12)]).join(' ') };\
         const [one, bold, three] = a.childNodes;\
         say.push(rects(one, 1, one, 3), rects(one, 2, one, 2), rects(one, 2, three, 3), rects(a, 1, a, 2));\
         document.title = say.join('|')</script>",
    );
    // Letters, lines and letters. An element counts as well as the text in it.
    let expected = "1,0,2|2,0,0|2,0,1 0,1,3 0,1,3 0,2,2|0,1,3 0,1,3";
    assert_eq!(page.title(), expected);
}

#[test]
fn text_in_pictures_is_selected() {
    let mut page = load(
        "<style>text::selection{background:#0f0}</style><svg width=300 height=100 style='display:block'>\
         <text x=20 y=20>north</text><text x=20 y=60>so<tspan dy=10>uth</tspan></text>\
         <text x=200 y=20 style='user-select:none'>axis</text></svg><p>after</p>",
    );
    let before = drawn(&mut page);
    drag(&mut page, (33.0, 15.0), (57.0, 15.0));
    assert_eq!(selected(&page), "or");
    assert_eq!(pixel(&mut page, 34, 5), [0, 255, 0, 255]);
    assert_eq!(pixel(&mut page, 30, 5), WHITE);
    assert_eq!(pixel(&mut page, 58, 5), WHITE);
    // On to other texts, and out of the picture.
    drag(&mut page, (57.0, 15.0), (57.0, 65.0));
    assert_eq!(selected(&page), "th\nsou");
    drag(&mut page, (57.0, 65.0), (25.0, 115.0));
    assert_eq!(selected(&page), "th\n\naf");
    page.click(300.0, 250.0);
    assert!(drawn(&mut page) == before);
    (0..2).for_each(|_| _ = page.click(45.0, 15.0));
    assert_eq!(selected(&page), "north");
    page.click(300.0, 250.0);
    drag(&mut page, (202.0, 15.0), (240.0, 15.0));
    assert_eq!(page.selected_text(), None);
}

#[test]
fn scripts_find_places_in_text() {
    let mut page = load(
        "<p>one two</p><input value=letters style='display:block;border:0;font:inherit'><div id=host></div>\
         <svg width=300 height=40 style='display:block'><text x=20 y=20>north</text></svg>\
         <script>host.attachShadow({mode:'open'}).innerHTML = '<p style=margin:0>inner</p>'</script>",
    );
    let mut at = |x: u32, y: u32, more: &str| {
        let script = format!(
            "(p => p && [p.offsetNode.data ?? p.offsetNode.localName, p.offset, Math.round(p.getClientRect()?.x)].join())\
             (document.caretPositionFromPoint({x}, {y}{more}))"
        );
        page.evaluate(&script).unwrap()
    };
    assert_eq!(at(25, 15, ""), "one two,2,24");
    assert_eq!(at(300, 15, ""), "one two,7,84");
    assert_eq!(at(25, 45, ""), "input,2,NaN");
    assert_eq!(at(25, 75, ""), "body,2,NaN");
    assert_eq!(at(25, 75, ", { shadowRoots: [host.shadowRoot] }"), "inner,2,24");
    assert_eq!(at(45, 105, ""), "north,2,44");
    assert_eq!(at(900, 15, ""), "null");
    let range = "(r => [r.startContainer.data, r.startOffset, r.collapsed].join())(document.caretRangeFromPoint(25, 15))";
    assert_eq!(page.evaluate(range).as_deref(), Ok("one two,2,true"));
}

#[test]
fn a_caret_goes_through_all_text() {
    let mut page = load(
        "<p id=p>one <a id=a href=#x>two</a></p><p id=e contenteditable>own</p><p id=q>last</p><button id=b>Go</button>\
         <iframe id=f srcdoc='inner'></iframe>",
    );
    let press = |page: &mut Page, key: &str| {
        page.key_pressed(&Key { key: key.into(), ..Key::default() });
        let script =
            "(s => [s.focusNode?.data, s.focusOffset, document.activeElement.id].join())(getSelection())";
        page.evaluate(script).unwrap()
    };
    // Without it, the arrow keys are for scrolling.
    assert!(page.key_pressed(&Key { key: "ArrowRight".into(), ..Key::default() }));
    page.set_has_caret(true);
    assert_eq!(press(&mut page, "ArrowRight"), "one ,0,");
    assert_eq!(pixel(&mut page, 0, 15), [0, 0, 0, 255]);
    assert_eq!(press(&mut page, "ArrowRight"), "one ,1,");
    // In a link it has the focus, so that the enter key follows it.
    page.evaluate("getSelection().collapse(a.firstChild, 1); ''").unwrap();
    assert_eq!(press(&mut page, "ArrowRight"), "two,2,a");
    // Text that can be changed is passed over, as it would keep the keys.
    page.evaluate("getSelection().collapse(a.firstChild, 3); ''").unwrap();
    assert!(press(&mut page, "ArrowRight").starts_with("last,"));
    // The tab key goes on from there, and takes the caret along.
    assert!(press(&mut page, "Tab").ends_with(",b"));
    page.set_has_caret(false);
    assert!(page.key_pressed(&Key { key: "ArrowRight".into(), ..Key::default() }));
}

#[test]
fn what_is_dragged_shows_at_the_mouse() {
    let mut page = load(
        "<div id=a draggable=true style='width:40px;height:30px;background:#f00'></div>\
         <div id=b style='width:20px;height:20px;background:#00f'></div><p style='margin-top:10px'>███ text</p>",
    );
    let none = Modifiers::default();
    let before = drawn(&mut page);
    let (red, blue) = ([255, 102, 102, 255], [102, 102, 255, 255]);
    let hold = |page: &mut Page, from: (f32, f32)| {
        page.mouse_pressed(from.0, from.1, 0, none);
        page.mouse_moved(from.0 + 10.0, from.1, none);
        drawn(page);
        assert!(!page.needs_drawing());
        page.mouse_moved(205.0, 155.0, none);
        assert!(page.needs_drawing());
    };
    let is_near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2);
    hold(&mut page, (5.0, 5.0));
    assert!(is_near(pixel(&mut page, 202, 152), red));
    assert!(is_near(pixel(&mut page, 238, 178), red));
    for (x, y) in [(198, 152), (202, 148), (242, 178), (238, 182)] {
        assert_eq!(pixel(&mut page, x, y), WHITE, "{x} {y}");
    }
    page.mouse_released(205.0, 155.0, 0, none);
    assert!(drawn(&mut page) == before);
    // It is told where the mouse was pressed, not how far it went since.
    page.evaluate("var from; a.ondragstart = e => from = [e.clientX, e.clientY].join()").unwrap();
    hold(&mut page, (5.0, 5.0));
    page.mouse_released(205.0, 155.0, 0, none);
    assert_eq!(page.evaluate("from").as_deref(), Ok("5,5"));
    // The page can have something else there, or nothing.
    page.evaluate("a.ondragstart = e => e.dataTransfer.setDragImage(b, 2, 2)").unwrap();
    hold(&mut page, (5.0, 5.0));
    assert!(is_near(pixel(&mut page, 205, 155), blue));
    assert_eq!(pixel(&mut page, 201, 155), WHITE);
    page.key_pressed(&Key { key: "Escape".into(), ..Key::default() });
    assert!(drawn(&mut page) == before);
    page.mouse_released(205.0, 155.0, 0, none);
    page.evaluate("a.ondragstart = e => e.dataTransfer.setDragImage(new Image, 0, 0)").unwrap();
    page.mouse_pressed(5.0, 5.0, 0, none);
    page.mouse_moved(205.0, 155.0, none);
    assert!(drawn(&mut page) == before);
    page.mouse_released(205.0, 155.0, 0, none);
    // Of a text only what is selected.
    page.evaluate("t = document.querySelector('p').firstChild; getSelection().setBaseAndExtent(t, 0, t, 2)")
        .unwrap();
    hold(&mut page, (5.0, 75.0));
    assert_ne!(pixel(&mut page, 220, 155), WHITE);
    assert_eq!(pixel(&mut page, 230, 155), WHITE);
    page.mouse_released(205.0, 155.0, 0, none);
}

#[test]
fn a_caret_shows_where_dropped_text_will_land() {
    let mut page = load(
        "<div id=a draggable=true style='height:30px'></div>\
         <input id=field value='      ' style='display:block;border:0;width:200px;font:inherit;caret-color:#f00'>\
         <div id=editor contenteditable style='white-space:pre;caret-color:#00f'>      </div>\
         <input readonly value='      ' style='display:block;border:0;width:200px;font:inherit;caret-color:#f00'>\
         <script>a.ondragstart = e => {
             e.dataTransfer.setData('text', 'new'); e.dataTransfer.setDragImage(new Image, 0, 0) }</script>",
    );
    let none = Modifiers::default();
    let before = drawn(&mut page);
    let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
    page.mouse_pressed(5.0, 5.0, 0, none);
    page.mouse_moved(15.0, 5.0, none);
    assert!(drawn(&mut page) == before);
    page.mouse_moved(26.0, 45.0, none);
    assert!(page.needs_drawing());
    assert_eq!(pixel(&mut page, 24, 45), red);
    assert_eq!(pixel(&mut page, 36, 45), WHITE);
    page.mouse_moved(38.0, 45.0, none);
    assert_eq!([24, 36].map(|x| pixel(&mut page, x, 45)), [WHITE, red]);
    page.mouse_moved(26.0, 75.0, none);
    assert_eq!([pixel(&mut page, 36, 45), pixel(&mut page, 24, 75)], [WHITE, blue]);
    // Not where nobody can write, nor where the page takes it.
    page.mouse_moved(26.0, 105.0, none);
    assert!(drawn(&mut page) == before);
    page.evaluate("editor.ondragover = e => e.preventDefault()").unwrap();
    page.mouse_moved(26.0, 75.0, none);
    assert!(drawn(&mut page) == before);
    // It goes away with what is dragged.
    page.mouse_moved(26.0, 45.0, none);
    assert_eq!(pixel(&mut page, 24, 45), red);
    page.key_pressed(&Key { key: "Escape".into(), ..Key::default() });
    assert!(drawn(&mut page) == before);
    page.mouse_released(26.0, 45.0, 0, none);
}

#[test]
fn drags_go_on_and_scroll_near_edges_while_the_mouse_rests() {
    let mut page = load(
        "<div id=a draggable=true style='width:40px;height:30px'></div>\
         <div id=box style='width:200px;height:100px;overflow:auto'><p style='height:1000px'></p></div>\
         <p style='height:2000px'></p>\
         <script>let overs = 0, drags = 0, ends = 0; ondragover = () => overs++; ondrag = () => drags++;
         ondragend = () => ends++; const state = () => [scrollY > 0, box.scrollTop > 0].join()</script>",
    );
    let none = Modifiers::default();
    let count = |page: &mut Page, script: &str| page.evaluate(script).unwrap().parse::<u32>().unwrap();
    let rest = |page: &mut Page| page.run_until(Duration::from_millis(600), &mut |_| false);
    let hold = |page: &mut Page, x: f32, y: f32| {
        page.evaluate("scrollTo(0, 0); box.scrollTop = 0; overs = drags = 0").unwrap();
        page.mouse_pressed(5.0, 5.0, 0, none);
        page.mouse_moved(15.0, 5.0, none);
        page.mouse_moved(x, y, none);
        rest(page);
    };
    // Away from edges, only the page hears of it.
    hold(&mut page, 100.0, 80.0);
    assert!(count(&mut page, "overs") > 4 && count(&mut page, "drags") > 4);
    assert_eq!(page.evaluate("state()").as_deref(), Ok("false,false"));
    assert!(!page.is_at_rest());
    page.mouse_released(100.0, 80.0, 0, none);
    // Then it sleeps again.
    page.run_until(Duration::from_secs(5), &mut |page| page.is_at_rest());
    assert!(page.is_at_rest());
    let overs = count(&mut page, "overs");
    rest(&mut page);
    assert_eq!([count(&mut page, "overs"), count(&mut page, "ends")], [overs, 1]);
    // The box that the mouse is in, and otherwise the page.
    hold(&mut page, 100.0, 125.0);
    assert_eq!(page.evaluate("state()").as_deref(), Ok("false,true"));
    page.key_pressed(&Key { key: "Escape".into(), ..Key::default() });
    page.mouse_released(100.0, 125.0, 0, none);
    hold(&mut page, 300.0, 295.0);
    assert_eq!(page.evaluate("state()").as_deref(), Ok("true,false"));
    page.mouse_released(300.0, 295.0, 0, none);
    let scrolled = page.evaluate("scrollY").unwrap();
    rest(&mut page);
    assert_eq!(page.evaluate("scrollY"), Ok(scrolled));
}
