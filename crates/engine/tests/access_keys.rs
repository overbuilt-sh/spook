//! Access key assignment and keyboard activation.

use spook_engine::{Key, Modifiers, Page};

fn access() -> Modifiers {
    Modifiers { alt: true, control: cfg!(target_os = "macos"), ..Modifiers::default() }
}

fn press(page: &mut Page, modifiers: Modifiers) -> bool {
    let key = Key { key: "l".into(), code: "KeyL".into(), modifiers, ..Key::default() };
    let free = page.key_pressed(&key);
    page.key_released(&key);
    free
}

#[test]
fn keyboard_label_activation_tracks_click_mutations_and_stops_on_focus_reassociation() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<style>body{margin:0} button{display:block;width:100px;height:40px}</style>
         <button id=start>Start</button><label id=caption accesskey=l for=a>Choose</label>
         <input type=checkbox id=a><input type=checkbox id=b>",
        None,
    );
    page.wait();
    let setup = "const log = [], ring = el => el.matches(':focus-visible');
        caption.onclick = () => { caption.htmlFor = 'b' };
        b.onfocus = () => log.push('focus:' + ring(b));
        b.onclick = () => log.push('click');
        const state = () => [document.activeElement.id,a.checked,b.checked,...log].join()";
    page.evaluate(setup).unwrap();
    page.click(10.0, 10.0);
    assert_eq!(page.evaluate("ring(start)").unwrap(), "false");
    assert!(!press(&mut page, access()));
    assert_eq!(page.evaluate("state()").unwrap(), "b,false,true,focus:true,click");
    assert_eq!(page.evaluate("start.focus(); ring(start)").unwrap(), "true");

    page.evaluate(
        "log.length = 0; b.checked = false; caption.htmlFor = 'a';
         b.addEventListener('focus', () => { caption.htmlFor = 'a' })",
    )
    .unwrap();
    assert!(!press(&mut page, access()));
    assert_eq!(page.evaluate("state()").unwrap(), "b,false,false,focus:true");
    assert_eq!(page.evaluate("caption.control === a").unwrap(), "true");
}

#[test]
fn hidden_commands_keep_their_labels_but_do_not_compete_for_activation() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<style>[hidden]{display:block!important}</style>
         <button id=first hidden accesskey=l>First</button>
         <div id=group hidden><button id=second accesskey=l>Second</button></div>
         <button id=live accesskey='long L'>Live</button>",
        None,
    );
    page.wait();
    let setup = "const clicks = [];
        document.addEventListener('click', e => clicks.push(e.target.id));
        [first,second,live].map(el => el.accessKeyLabel).join()";
    let label = if cfg!(target_os = "macos") { "⌃⌥L" } else { "Alt+L" };
    assert_eq!(page.evaluate(setup).unwrap(), [label; 3].join(","));
    assert!(!press(&mut page, access()));
    assert_eq!(page.evaluate("clicks.join()").unwrap(), "live");
    assert_eq!(page.evaluate("live.accessKey = 'long'; live.accessKeyLabel").unwrap(), "");
    assert!(press(&mut page, access()));
    page.evaluate("group.hidden = false").unwrap();
    assert!(!press(&mut page, access()));
    assert_eq!(page.evaluate("clicks.join()").unwrap(), "live,second");
}

#[test]
fn focus_can_withdraw_an_access_key_target_before_its_click() {
    for change in ["group.hidden = true", "group.inert = true", "action.remove()"] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<style>[hidden]{display:block!important}</style>
             <div id=group><button id=action accesskey=l>Launch</button></div>",
            None,
        );
        page.wait();
        let script = format!(
            "let log = []; action.onclick = () => log.push('click');
             action.onfocus = () => {{ log.push('focus'); {change} }};"
        );
        page.evaluate(&script).unwrap();
        assert!(!press(&mut page, access()));
        assert_eq!(page.evaluate("log.join()").unwrap(), "focus", "{change}");
    }
}

#[test]
fn access_key_dispatch_respects_typing_browser_shortcuts_and_keydown_cancellation() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html("<input id=q><button id=action accesskey=l>Launch</button>", None);
    page.wait();
    page.evaluate("let clicks = 0; action.onclick = () => clicks++; q.focus()").unwrap();
    assert!(!press(&mut page, Modifiers::default()));
    let mac = cfg!(target_os = "macos");
    assert!(press(&mut page, Modifiers { control: !mac, meta: mac, ..Modifiers::default() }));
    page.evaluate("q.onkeydown = e => e.preventDefault()").unwrap();
    assert!(!press(&mut page, access()));
    let state = "[document.activeElement.id,q.value,clicks].join()";
    assert_eq!(page.evaluate(state).unwrap(), "q,l,0");
    page.evaluate("q.onkeydown = null").unwrap();
    assert!(!press(&mut page, access()));
    assert_eq!(page.evaluate(state).unwrap(), "action,l,1");
}
