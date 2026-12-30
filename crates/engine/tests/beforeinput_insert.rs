//! Text insertion after script runs during beforeinput.

use spook_engine::{Clip, Key, Page};

fn field(markup: &str) -> Page {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(markup, None);
    page.wait();
    page.evaluate(
        "q.value = 'A😀BC'; q.focus(); q.select();
         const edits = [];
         q.oninput = e => edits.push(e.inputType);
         const state = () => [q.value,q.selectionStart,q.selectionEnd,edits.join()].join('|')",
    )
    .unwrap();
    page
}

fn type_key(page: &mut Page, name: &str) {
    let key = Key { key: name.into(), ..Key::default() };
    page.key_pressed(&key);
    page.key_released(&key);
}

#[test]
fn typing_and_line_breaks_replace_the_live_utf16_selection() {
    for markup in ["<input id=q>", "<textarea id=q></textarea>"] {
        let mut page = field(markup);
        page.evaluate("q.onbeforeinput = () => q.setSelectionRange(1,3,'backward')").unwrap();
        type_key(&mut page, "x");
        assert_eq!(page.evaluate("state()").unwrap(), "AxBC|2|2|insertText");
    }
    let mut page = field("<textarea id=q></textarea>");
    page.evaluate("q.onbeforeinput = () => q.setSelectionRange(3,3)").unwrap();
    type_key(&mut page, "Enter");
    assert_eq!(page.evaluate("state()").unwrap(), "A😀\nBC|4|4|insertLineBreak");
}

#[test]
fn paste_uses_the_last_selection_and_fits_whole_surrogate_pairs() {
    for markup in ["<input id=q maxlength=5>", "<textarea id=q maxlength=5></textarea>"] {
        let mut page = field(markup);
        page.evaluate(
            "q.onpaste = () => q.setSelectionRange(0,1);
             q.onbeforeinput = () => q.setSelectionRange(3,5)",
        )
        .unwrap();
        page.paste(&Clip::from("🚲Z".to_owned()));
        assert_eq!(page.evaluate("state()").unwrap(), "A😀🚲|5|5|insertFromPaste");
    }
}

#[test]
fn a_listener_can_supersede_typing_or_paste_without_a_second_input_event() {
    for (action, expected) in [
        ("q.type = 'password'", "A😀BC|"),
        ("q.value = 'script'", "script|"),
        ("e.preventDefault()", "A😀BC|"),
        ("other.focus()", "A😀BC|"),
        ("document.execCommand('insertText', false, 'inner')", "inner|insertText"),
    ] {
        for paste in [false, true] {
            let mut page = field("<input id=q><input id=other>");
            let setup = format!("q.onbeforeinput = e => {{ q.onbeforeinput = null; {action} }}");
            page.evaluate(&setup).unwrap();
            if paste {
                page.paste(&Clip::from("outer".to_owned()));
            } else {
                type_key(&mut page, "x");
            }
            let result = page.evaluate("q.value + '|' + edits.join() + other.value").unwrap();
            assert_eq!(result, expected, "{action}, paste={paste}");
        }
    }
}
