//! Text that an input method changes until it is right, as for Japanese.

use spook_engine::{Modifiers, Page};

const SCRIPT: &str = "<script>log = [];\
    for (const type of ['compositionstart', 'compositionupdate', 'compositionend', 'beforeinput', 'input', 'change'])\
      addEventListener(type, e => log.push([type, e.data, e.inputType, e.isComposing, e.cancelable].filter(x => x)\
        .join(' ')), true);\
    take = () => log.splice(0).join();</script>";

fn load(html: &str) -> Page {
    let mut page = Page::new(300.0, 200.0);
    let style = "<!doctype html><style>*{margin:0;padding:0;border:0;outline:0} input{font:20px/30px monospace;\
                 display:block;width:200px;height:30px}</style>";
    page.load_html(&format!("{style}{html}{SCRIPT}"), None);
    page.wait();
    page
}

fn run(page: &mut Page, script: &str) -> String {
    page.evaluate(script).unwrap()
}

fn drawn(page: &mut Page) -> Vec<u8> {
    let mut pixels = vec![0; 300 * 200 * 4];
    page.render(&mut pixels, 300, 200, 1.0);
    pixels
}

const STATE: &str = "i.value + ' ' + i.selectionStart + ' ' + i.selectionEnd";

#[test]
fn text_changes_until_it_is_final() {
    let mut page = load("<input id=i value=ab>");
    run(&mut page, "i.focus(); i.setSelectionRange(1, 1); take()");
    page.compose("に", Some((3, 3)), false);
    assert_eq!(run(&mut page, STATE), "aにb 2 2");
    assert_eq!(
        run(&mut page, "take()"),
        "compositionstart true,compositionupdate に true,beforeinput に insertCompositionText true,\
         input に insertCompositionText true"
    );
    // Part of it is selected.
    page.compose("にほん", Some((3, 9)), false);
    assert_eq!(run(&mut page, STATE), "aにほんb 2 4");
    page.compose("日本", None, true);
    assert_eq!(run(&mut page, STATE), "a日本b 3 3");
    assert!(run(&mut page, "take()").ends_with("input 日本 insertCompositionText true,compositionend 日本"));
    // Letters that need no more than one step, as from a list of accents.
    page.compose("é", None, true);
    assert_eq!(run(&mut page, STATE), "a日本éb 4 4");
    assert_eq!(run(&mut page, "take()"), "beforeinput é insertText true,input é insertText");
    // Giving up
    run(&mut page, "i.setSelectionRange(0, 3)");
    page.compose("x", None, false);
    page.compose("", None, false);
    assert_eq!(run(&mut page, STATE), "éb 0 0");
    assert!(run(&mut page, "take()").ends_with(",compositionend"));
    page.compose("", None, false);
    assert_eq!(run(&mut page, "take()"), "");
}

#[test]
fn composed_text_is_underlined() {
    let mut page = load("<input id=i>");
    run(&mut page, "i.focus()");
    page.compose("      ", Some((6, 6)), false);
    // In the middle of the letters, away from the caret.
    let is_dark = |page: &mut Page| {
        let pixels = drawn(page);
        (0..30).filter(|y| pixels[(y * 300 + 30) * 4] < 100).count()
    };
    assert_eq!(is_dark(&mut page), 1);
    let [x, y, _, height] = page.caret_area().unwrap();
    assert!((60.0..90.0).contains(&x) && y >= 0.0 && y + height <= 30.0, "{x} {y} {height}");
    page.finish_composing();
    assert_eq!(is_dark(&mut page), 0);
    assert_eq!(run(&mut page, "i.value.length"), "6");
}

#[test]
fn scripts_and_the_user_can_interrupt() {
    // Setting the same value again, as some libraries do, changes nothing.
    let mut page = load(
        "<input id=i oninput='this.value = this.value'><input id=j readonly value=j><input id=k maxlength=2>",
    );
    run(&mut page, "i.focus()");
    page.compose("a", None, false);
    page.compose("ab", None, false);
    assert_eq!(run(&mut page, "i.value"), "ab");
    // The focus goes, and the text stays.
    run(&mut page, "take()");
    page.mouse_pressed(5.0, 75.0, 0, Modifiers::default());
    page.mouse_released(5.0, 75.0, 0, Modifiers::default());
    assert_eq!(run(&mut page, "i.value + take()"), "abcompositionend ab,change");
    // There is room for more until the end.
    page.compose("abc", None, false);
    assert_eq!(run(&mut page, "k.value"), "abc");
    page.compose("abc", None, true);
    assert_eq!(run(&mut page, "k.value"), "ab");
    run(&mut page, "j.focus(); take()");
    page.compose("x", None, false);
    page.compose("x", None, true);
    assert_eq!(run(&mut page, "j.value + take()"), "j");
    // Another value ends it, and so does a control that is gone.
    run(&mut page, "i.oninput = null; i.focus(); i.value = ''");
    page.compose("a", None, false);
    run(&mut page, "i.value = 'new'");
    page.compose("b", None, true);
    assert_eq!(run(&mut page, "i.value"), "newb");
    run(&mut page, "i.addEventListener('compositionstart', () => i.remove())");
    page.compose("c", None, false);
    page.compose("c", None, true);
    drawn(&mut page);
    // Nor does it matter if nothing has the focus.
    page.compose("c", None, true);
    assert_eq!(page.caret_area(), None);
}

#[test]
fn interrupted_marked_text_cannot_replace_a_later_selection() {
    for phase in ["compositionstart", "compositionupdate", "beforeinput", "input"] {
        for change in ["a.hidden=true", "e.inert=true", "e.hidden=true", "a.contentEditable='false'"] {
            let mut page = load("<div id=e contenteditable><i id=a>abc</i><b id=b>two</b></div>");
            let script = format!(
                "e.focus();const s=getSelection();s.setBaseAndExtent(a.firstChild,3,a.firstChild,1);
                 e.addEventListener('{phase}',()=>{{{change}}},{{once:true}});take()"
            );
            run(&mut page, &script);
            page.compose("に", None, false);
            let expected = if phase == "input" { "aに" } else { "abc" };
            assert_eq!(run(&mut page, "a.textContent"), expected, "{phase}: {change}");
            let events = run(&mut page, "take()");
            assert_eq!(events.matches("compositionend").count(), 1, "{phase}: {change}: {events}");
            run(
                &mut page,
                "e.hidden=false;e.inert=false;a.hidden=false;a.contentEditable='inherit';
                 e.focus();s.collapse(b.firstChild,1)",
            );
            page.compose("本", None, true);
            assert_eq!(run(&mut page, "a.textContent"), expected, "{phase}: {change}");
            assert_eq!(run(&mut page, "b.textContent"), "t本wo", "{phase}: {change}");
        }
    }
}

#[test]
fn changing_editors_during_composition_leaves_both_drafts_intact() {
    let mut page = load("<p id=a contenteditable>one</p><p id=b contenteditable>two</p>");
    run(
        &mut page,
        "a.focus();const s=getSelection();s.collapse(a.firstChild,1);
         a.onbeforeinput=()=>s.collapse(b.firstChild,1)",
    );
    page.compose("字", None, false);
    page.finish_composing();
    assert_eq!(run(&mut page, "[a.textContent,b.textContent,document.activeElement.id].join()"), "one,two,b");
    assert_eq!(run(&mut page, "take().split('compositionend').length"), "2");
}

#[test]
fn carets_are_found_in_frames() {
    let mut page = load(
        "<iframe style='display:block;margin:50px 0 0 40px' srcdoc='<style>*{margin:0;border:0;padding:0}</style>\
         <input autofocus id=i style=\"display:block;height:30px\">'></iframe>",
    );
    run(&mut page, "frames[0].i.focus()");
    page.compose("あ", None, false);
    assert_eq!(run(&mut page, "frames[0].i.value"), "あ");
    let [x, y, ..] = page.caret_area().unwrap();
    assert!((45.0..80.0).contains(&x) && (50.0..80.0).contains(&y), "{x} {y}");
}

#[test]
fn pages_say_what_has_the_focus_at_first() {
    let active = "document.activeElement.id";
    // Also without any script.
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<!doctype html><input id=a><input id=b autofocus><input id=c autofocus>", None);
    page.wait();
    page.compose("x", None, true);
    assert_eq!(run(&mut page, &format!("{active} + b.value")), "bx");
    let mut page = load("<input id=a disabled autofocus><input id=b autofocus>");
    assert_eq!(run(&mut page, active), "b");
    // Not if something has it.
    let mut page = load("<input id=a><script>a.focus()</script><input id=b autofocus>");
    assert_eq!(run(&mut page, active), "a");
    // Nor if the address says where to look.
    let mut page = Page::new(300.0, 200.0);
    let url = "https://a.example/#p".parse().unwrap();
    page.load_html("<!doctype html><p id=p>x<p><input id=b autofocus>", Some(url));
    page.wait();
    assert_eq!(run(&mut page, active), "");
    // Those of other origins may not.
    let frame = "<iframe sandbox=allow-scripts srcdoc='<input autofocus>'></iframe>";
    let mut page = load(frame);
    assert_eq!(run(&mut page, "document.activeElement.tagName"), "BODY");
    let mut page = load(&frame.replace("sandbox=allow-scripts", ""));
    assert_eq!(run(&mut page, "document.activeElement.tagName"), "IFRAME");
}

#[test]
fn areas_have_the_focus_while_their_image_shows() {
    let mut page = load(
        "<map name=m><area id=a href=#x shape=rect coords=0,0,9,9 autofocus><area id=b></map>
         <map name=other><area id=c href=#y></map><img id=i usemap=#m width=20 height=20><input id=d>",
    );
    let active = "document.activeElement.id";
    assert_eq!(run(&mut page, active), "a");
    assert_eq!(run(&mut page, "d.focus(); b.focus(); c.focus(); document.activeElement.id"), "d");
    assert_eq!(run(&mut page, "a.focus(); document.activeElement.id"), "a");
    // Another map from here on, and back.
    assert_eq!(run(&mut page, "i.useMap = '#other'; c.focus(); document.activeElement.id"), "c");
    assert_eq!(run(&mut page, "i.useMap = '#m'; a.focus(); document.activeElement.id"), "a");
    run(&mut page, "i.style.display = 'none'; ''");
    page.wait();
    assert_eq!(run(&mut page, active), "");
}

#[test]
fn fields_in_frames_that_are_gone_do_not_get_the_focus() {
    let mut page = load(
        "<iframe srcdoc='<input autofocus><script>frameElement.remove()</script>'></iframe><input id=a autofocus>",
    );
    page.wait();
    assert_eq!(run(&mut page, "[frames.length, document.activeElement.id].join()"), "0,a");
}
