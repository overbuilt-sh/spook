//! Focus indication when the input method changes.

use spook_engine::{Key, Modifiers, Page};

#[test]
fn pointer_focus_indicates_an_editor_without_switching_to_keyboard_navigation() {
    for mode in ["true", "plaintext-only"] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            &format!(
                "<style>body{{margin:0}} #editor{{height:60px}}</style>
                 <div id=editor contenteditable={mode}>Draft</div><button id=save>Save</button>"
            ),
            None,
        );
        page.wait();
        page.evaluate(
            "const ring = el => el.matches(':focus-visible');
             let onEntry; editor.onfocus = () => onEntry = ring(editor)",
        )
        .unwrap();
        page.click(10.0, 10.0);
        let state = "[document.activeElement === editor,onEntry,ring(editor)].join()";
        assert_eq!(page.evaluate(state).unwrap(), "true,true,true", "{mode}");
        assert_eq!(page.evaluate("save.focus(); ring(save)").unwrap(), "false");
        assert_eq!(page.evaluate("editor.focus(); ring(editor)").unwrap(), "true");
    }
}

#[test]
fn keyboard_use_updates_the_focused_shadow_button_and_not_its_host_before_dispatch() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<style>body{margin:0} #host:focus-visible{opacity:0.5}</style>
         <div id=host></div><button id=other>Other</button>",
        None,
    );
    page.evaluate(
        "const root = host.attachShadow({mode:'closed'});
         root.innerHTML = '<button style=\"width:100px;height:50px\">Press</button>';
         const button = root.firstChild, ring = el => el.matches(':focus-visible');
         const state = () => [ring(button),ring(host),getComputedStyle(host).opacity].join();
         let seen = '', visits = 0;
         button.onfocus = () => visits++;
         button.onkeydown = e => { seen = state(); e.preventDefault() }",
    )
    .unwrap();
    page.wait();
    page.click(20.0, 20.0);
    assert_eq!(page.evaluate("state()").unwrap(), "false,false,1");
    for control in [true, false] {
        let modifiers = Modifiers { control, ..Modifiers::default() };
        let key = Key { key: "x".into(), modifiers, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
        let expected = if control { "false,false,1" } else { "true,false,1" };
        assert_eq!(page.evaluate("seen").unwrap(), expected);
        assert_eq!(page.evaluate("state()").unwrap(), expected);
    }
    assert_eq!(page.evaluate("visits").unwrap(), "1");
    // The host has the focus, but there is one ring only.
    let outlines = "[host.matches(':focus'), getComputedStyle(host).outlineStyle,\
                    getComputedStyle(button).outlineStyle].join()";
    assert_eq!(page.evaluate(outlines).unwrap(), "true,none,solid");
    assert_eq!(page.evaluate("other.focus(); ring(other)").unwrap(), "true");
    assert_eq!(page.evaluate("state()").unwrap(), "false,false,1");
}
