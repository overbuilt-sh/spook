//! Popover dismissal and focus across shadow boundaries.

use spook_engine::{Key, Modifiers, Page};

fn tab(page: &mut Page, shift: bool, expected: &str) {
    let modifiers = Modifiers { shift, ..Modifiers::default() };
    page.key_pressed(&Key { key: "Tab".into(), modifiers, ..Key::default() });
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), expected);
}

#[test]
fn a_modal_keeps_a_slotted_popover_in_slot_order_across_inert_changes() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<button id=launch>Open</button><dialog id=modal>
         <button id=trigger>Show</button><button id=middle>Middle</button>
         <div id=host><div popover id=panel><button id=inside>Inside</button></div></div>
         <button id=last>Last</button></dialog>",
        None,
    );
    page.wait();
    let setup = "const root = host.attachShadow({mode:'closed'});
        root.innerHTML = '<slot></slot>';
        const slot = root.firstChild;
        launch.focus(); modal.showModal(); trigger.focus();
        panel.showPopover({source:trigger}); document.activeElement.id";
    assert_eq!(page.evaluate(setup).unwrap(), "trigger");
    tab(&mut page, false, "middle");
    tab(&mut page, false, "inside");
    page.evaluate("slot.inert = true").unwrap();
    page.wait();
    assert_eq!(page.evaluate("document.activeElement === document.body").unwrap(), "true");
    tab(&mut page, false, "last");
    tab(&mut page, true, "middle");
    page.evaluate("slot.inert = false").unwrap();
    tab(&mut page, false, "inside");
    tab(&mut page, false, "last");
    tab(&mut page, false, "trigger");
    tab(&mut page, true, "last");
    tab(&mut page, true, "inside");
    assert_eq!(page.evaluate("panel.hidePopover(); document.activeElement.id").unwrap(), "trigger");
    assert_eq!(page.evaluate("modal.close(); document.activeElement.id").unwrap(), "launch");
}

#[test]
fn a_popover_directly_in_a_shadow_root_stays_in_host_order() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<dialog id=modal><button id=trigger>Show</button><button id=middle>Middle</button>
         <div id=host></div><button id=last>Last</button></dialog>",
        None,
    );
    page.wait();
    let setup = "const root = host.attachShadow({mode:'open'});
        root.innerHTML = '<div popover><button>Inside</button></div>';
        modal.showModal(); trigger.focus(); root.firstChild.showPopover({source:trigger})";
    page.evaluate(setup).unwrap();
    tab(&mut page, false, "middle");
    tab(&mut page, false, "host");
    tab(&mut page, false, "last");
    tab(&mut page, true, "host");
}

#[test]
fn only_builtin_popover_commands_protect_the_nested_target_from_light_dismissal() {
    for (command, remains) in [
        ("--inspect-popover", false),
        ("SHOW-POPOVER", true),
        ("hide-popover", true),
        ("toggle-popover", true),
    ] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<style>[popover]{inset:0 auto auto 0;margin:0;padding:0;border:0}
             #child{left:200px} button{width:100px;height:50px}</style>
             <div id=parentPanel popover><div id=host>
             <button id=action commandfor=child><span>Action</span></button></div>
             <div id=child popover>Details</div></div>",
            None,
        );
        page.wait();
        // Cancel activation so the result reflects pointer dismissal alone.
        let setup = format!(
            "host.attachShadow({{mode:'closed'}}).innerHTML = '<slot></slot>';
             action.setAttribute('command', '{command}');
             let commands = 0;
             child.addEventListener('command', e => {{ commands++; e.preventDefault() }});
             parentPanel.showPopover(); child.showPopover();
             child.matches(':popover-open')"
        );
        assert_eq!(page.evaluate(&setup).as_deref(), Ok("true"));
        page.click(50.0, 25.0);
        let state = "[parentPanel.matches(':popover-open'),child.matches(':popover-open'),commands].join()";
        assert_eq!(page.evaluate(state).unwrap(), format!("true,{remains},1"), "{command}");
    }
}

#[test]
fn hiding_a_stack_restores_focus_from_a_shadow_button_only_to_a_live_invoker() {
    for remove in [false, true] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<button id=launch>Open</button><div id=panel popover>
             <div id=child popover><div id=host></div></div></div>",
            None,
        );
        page.wait();
        let setup = "const root = host.attachShadow({mode:'closed'});
            root.innerHTML = '<button>Inside</button>';
            launch.focus(); panel.showPopover({source:launch}); child.showPopover();
            root.firstChild.focus(); document.activeElement === host";
        assert_eq!(page.evaluate(setup).as_deref(), Ok("true"));
        if remove {
            page.evaluate("launch.remove()").unwrap();
        }
        let close = "panel.hidePopover();
            [panel.matches(':popover-open'),child.matches(':popover-open')].join()";
        assert_eq!(page.evaluate(close).as_deref(), Ok("false,false"));
        page.wait();
        let expected = if remove { "document.body" } else { "launch" };
        let check = format!("document.activeElement === {expected}");
        assert_eq!(page.evaluate(&check).as_deref(), Ok("true"), "{remove}");
    }
}

#[test]
fn boxes_on_top_of_the_page_without_insets_go_to_the_corner_of_the_window() {
    for position in ["fixed", "absolute"] {
        let mut page = Page::new(640.0, 480.0);
        page.load_html(
            &format!(
                "<style>body{{margin:20px}} #a,#b{{all:unset;display:block;position:{position};width:100px;
                 height:50px}}</style><div style='height:30px'></div><div id=a popover></div><dialog id=b></dialog>"
            ),
            None,
        );
        for (show, id) in [("a.showPopover()", "a"), ("b.showModal()", "b")] {
            let place = format!("{show}; (r => r.x + ',' + r.y)({id}.getBoundingClientRect())");
            assert_eq!(page.evaluate(&place).as_deref(), Ok("0,0"), "{position} {show}");
        }
    }
}

/// A `<select>` with options that the page shows, on a page with some others.
fn page_with_picker(select: &str) -> Page {
    let mut page = Page::new(400.0, 400.0);
    let html = "<style>*{margin:0} select{display:block;width:100px;height:30px}
         #s,#s::picker(select){appearance:base-select} #pop,#by{top:200px} .off::picker(select){appearance:auto!important}</style>
         SELECT<p id=p style='margin-top:300px'>text</p>
         <div id=pop popover>one</div><div id=by popover=manual>two</div>
         <script>var log=[];for(const kind of ['input','change','focusin','click','toggle','beforetoggle'])
         addEventListener(kind,e=>log.push(kind+' '+(e.target.id||e.target)+(s.matches(':open')?' open':'')),true);
         const take=()=>log.splice(0).join();const state=()=>[s.matches(':open'),s.value].join()</script>";
    page.load_html(&html.replace("SELECT", select), None);
    page.wait();
    page
}

const PICKER: &str = "<select id=s><option id=a>a</option><option id=b>b</option>\
                      <option id=c disabled>c</option><span id=l>text</span></select>";

/// The middle of an element.
fn middle(page: &mut Page, id: &str) -> (f32, f32) {
    let script = format!("(r=>[r.x+r.width/2,r.y+r.height/2].join())({id}.getBoundingClientRect())");
    let place = page.evaluate(&script).unwrap();
    let (x, y) = place.split_once(',').unwrap();
    (x.parse().unwrap(), y.parse().unwrap())
}

fn click(page: &mut Page, id: &str) {
    let (x, y) = middle(page, id);
    page.mouse_moved(x, y, Modifiers::default());
    page.mouse_pressed(x, y, 0, Modifiers::default());
    page.mouse_released(x, y, 0, Modifiers::default());
}

fn is(page: &mut Page, script: &str, expected: &str) {
    assert_eq!(page.evaluate(script).unwrap(), expected, "{script}");
}

#[test]
fn a_select_that_pages_can_style_opens_on_the_page() {
    let mut page = page_with_picker(PICKER);
    is(&mut page, "state()+a.checkVisibility()", "false,afalse");
    is(&mut page, "a.focus();document.activeElement===document.body", "true");
    let before = page.evaluate("p.getBoundingClientRect().y").unwrap();
    click(&mut page, "s");
    assert!(page.choice_request().is_none());
    is(&mut page, "take()", "focusin a open,click s open");
    is(&mut page, "state()+a.checkVisibility()", "true,atrue");
    // It is below the button and takes no place on the page.
    is(&mut page, "a.getBoundingClientRect().y>=s.getBoundingClientRect().bottom", "true");
    is(&mut page, "p.getBoundingClientRect().y", &before);
    // Neither disabled options nor text choose anything or close it.
    for id in ["c", "l"] {
        click(&mut page, id);
        is(&mut page, "state()+document.activeElement.id", "true,aa");
    }
    page.evaluate("take();addEventListener('mouseup',e=>e.preventDefault(),{once:true})").unwrap();
    click(&mut page, "b");
    is(&mut page, "take()+state()", "focusin b open,click b opentrue,a");
    page.evaluate("b.click()").unwrap();
    is(&mut page, "take()+state()", "click b opentrue,a");
    click(&mut page, "b");
    is(&mut page, "take()+state()", "input s open,change s open,focusin s,click bfalse,b");
    // The same button closes it as well.
    click(&mut page, "s");
    click(&mut page, "s");
    is(&mut page, "state()+document.activeElement.id", "false,bs");
    // One movement can open it and choose.
    let [from, to] = ["s", "a"].map(|id| middle_when_open(&mut page, id));
    page.mouse_pressed(from.0, from.1, 0, Modifiers::default());
    page.mouse_moved(to.0, to.1, Modifiers::default());
    page.mouse_released(to.0, to.1, 0, Modifiers::default());
    is(&mut page, "state()", "false,a");
}

#[test]
fn what_is_on_top_starts_in_the_corner_of_the_window() {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<!doctype html><style>
            body { margin: 0; padding: 50px 0 0 60px }
            [popover] { inset: auto; margin: 0; border: 0; padding: 0; width: 100px; height: 40px }
         </style>
         <div style='display:flex;height:100px;align-items:end'><div popover=manual id=a></div></div>
         <div popover=manual id=b>text</div>",
        None,
    );
    let show = "for (const own of [a, b]) own.showPopover();
        var places = () => [a, b].map(own => own.getBoundingClientRect()).map(r => r.x + ',' + r.y).join(' ')";
    page.evaluate(show).unwrap();
    is(&mut page, "places()", "0,0 0,0");
    page.evaluate("document.documentElement.dir = 'rtl'").unwrap();
    is(&mut page, "places()", "300,0 300,0");
    page.evaluate("b.style.top = '20px'").unwrap();
    is(&mut page, "places()", "300,0 300,20");
    // It is the window that they are aligned in.
    page.evaluate(
        "document.documentElement.dir = ''; a.style.justifySelf = 'end'; b.style.placeSelf = 'end center'",
    )
    .unwrap();
    is(&mut page, "places()", "300,0 150,20");
    page.evaluate("b.style.top = ''").unwrap();
    is(&mut page, "places()", "300,0 150,260");
}

fn middle_when_open(page: &mut Page, id: &str) -> (f32, f32) {
    click(page, "s");
    let place = middle(page, id);
    click(page, "s");
    place
}

#[test]
fn open_pickers_close_like_popovers() {
    let mut page = page_with_picker(PICKER);
    // Its ID names it only while it is on the page.
    page.evaluate("var s=document.getElementById('s')").unwrap();
    let open = |page: &mut Page| {
        click(page, "s");
        is(page, "s.matches(':open')", "true");
        page.evaluate("take()").unwrap();
    };
    open(&mut page);
    page.evaluate("by.showPopover()").unwrap();
    is(&mut page, "s.matches(':open')", "true");
    page.evaluate("by.hidePopover();pop.showPopover()").unwrap();
    is(&mut page, "[s.matches(':open'),pop.matches(':popover-open')].join()", "false,true");
    // The one that opens later closes the other.
    open(&mut page);
    is(&mut page, "pop.matches(':popover-open')", "false");
    click(&mut page, "p");
    is(&mut page, "state()", "false,a");
    is(&mut page, "log.filter(entry=>/toggle s/.test(entry)).length", "0");
    open(&mut page);
    page.key_pressed(&Key { key: "Escape".into(), ..Key::default() });
    is(&mut page, "state()+document.activeElement.id", "false,as");
    for change in ["s.size=2", "s.multiple=true", "s.remove()"] {
        open(&mut page);
        page.evaluate(change).unwrap();
        is(&mut page, "s.matches(':open')", "false");
        page.evaluate("s.removeAttribute('size');s.multiple=false;p.before(s);a.selected=true").unwrap();
        is(&mut page, "s.matches(':open')", "false");
    }
    open(&mut page);
    page.evaluate("s.size=1").unwrap();
    is(&mut page, "s.matches(':open')", "true");
    page.evaluate("s.className='off';requestAnimationFrame(()=>{})").unwrap();
    page.wait();
    is(&mut page, "s.matches(':open')", "false");
    // What does not opt in with both parts is up to the system.
    click(&mut page, "s");
    assert!(page.choice_request().is_some());
    is(&mut page, "s.matches(':open')", "false");
}

#[test]
fn keys_move_between_the_options_of_a_picker_before_one_is_chosen() {
    let mut page = page_with_picker(
        "<select id=s><option id=a>a</option><option id=b>bus</option><option hidden>x</option>\
         <option disabled>y</option><option id=c>car</option></select><button id=next>n</button>",
    );
    let press = |page: &mut Page, key: &str| {
        // Nothing is left for scrolling.
        assert!(!page.key_pressed(&Key { key: key.into(), ..Key::default() }), "{key}");
    };
    let now = "state()+' '+document.activeElement.id";
    page.evaluate("s.focus()").unwrap();
    for key in ["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", " "] {
        press(&mut page, key);
        is(&mut page, now, "true,a a");
        press(&mut page, "Escape");
        is(&mut page, now, "false,a s");
    }
    press(&mut page, "ArrowDown");
    let steps = [
        ("ArrowUp", "a"),
        ("ArrowDown", "b"),
        ("ArrowRight", "b"),
        ("ArrowLeft", "b"),
        ("ArrowDown", "c"),
        ("ArrowDown", "c"),
        ("Home", "a"),
        ("End", "c"),
        ("b", "b"),
    ];
    for (key, id) in steps {
        press(&mut page, key);
        is(&mut page, now, &format!("true,a {id}"));
    }
    // A key that is still down from opening it chooses nothing.
    page.key_pressed(&Key { key: "Enter".into(), repeat: true, ..Key::default() });
    is(&mut page, now, "true,a b");
    page.evaluate("take();addEventListener('keypress',e=>e.preventDefault())").unwrap();
    press(&mut page, "Enter");
    is(&mut page, "take()+' '+state()", "input s open,change s open,focusin s false,bus");
    press(&mut page, " ");
    is(&mut page, now, "true,bus b");
    press(&mut page, "Tab");
    is(&mut page, now, "false,bus next");
    // Events from scripts do nothing.
    let events = "for(const key of ['Enter',' ','ArrowDown'])s.dispatchEvent(new KeyboardEvent('keydown',{key}));s.click();state()";
    is(&mut page, events, "false,bus");
}

#[test]
fn pickers_stay_open_with_popovers_around_and_in_them() {
    let mut page = page_with_picker(
        "<div id=out popover style='inset:0 auto auto 0'>
         <select id=s><option id=a>a<option id=b>b<div id=in popover>x</div></option></select></div>",
    );
    page.evaluate("out.showPopover()").unwrap();
    click(&mut page, "s");
    let all = "[out.matches(':popover-open'),s.matches(':open'),document.getElementById('in').matches(':popover-open')].join()";
    is(&mut page, all, "true,true,false");
    page.evaluate("document.getElementById('in').showPopover()").unwrap();
    is(&mut page, all, "true,true,true");
    page.evaluate("out.hidePopover()").unwrap();
    is(&mut page, all, "false,false,false");
}

#[test]
fn what_the_user_does_on_top_of_the_page_is_not_done_below() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<style>[popover] { display: block; position: fixed; inset: 0 auto auto 0; margin: 0; border: 0; padding: 0;
             width: 100px; height: 100px }
         .a { color: rgb(1, 1, 1) } .a:hover { color: rgb(2, 2, 2) } .a:focus-within { text-indent: 1px }</style>
         <div id=outer class=a><dialog id=modal class=a><div id=panel class=a popover=manual>
         <button id=inside>Inside</button></div></dialog></div>",
        None,
    );
    page.wait();
    // Whether each is hovered and has the focus, in selectors and in styles.
    let look = "[outer, modal, panel].map(e => [e.matches(':hover'), e.matches(':focus-within'),
        getComputedStyle(e).color == 'rgb(2, 2, 2)', parseInt(getComputedStyle(e).textIndent) == 1])
        .map(all => all.map(Number).join('')).join()";
    page.evaluate("modal.show(); inside.focus()").unwrap();
    page.mouse_moved(50.0, 50.0, Modifiers::default());
    for (script, expected) in [
        ("0", "1111,1111,1111"),
        ("panel.showPopover()", "0000,0000,1111"),
        ("panel.hidePopover(); inside.focus()", "1111,1111,1111"),
        ("modal.close(); modal.showModal(); inside.focus()", "0000,1111,1111"),
        ("panel.showPopover()", "0000,0000,1111"),
    ] {
        page.evaluate(script).unwrap();
        page.mouse_moved(50.0, 50.0, Modifiers::default());
        assert_eq!(page.evaluate(look).unwrap(), expected, "{script}");
    }
}

#[test]
fn dialogs_can_have_the_focus_as_popovers() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<button id=out>o</button><dialog id=a popover><button id=in>i</button></dialog>
         <dialog id=b popover autofocus><button>i</button></dialog><picture><source id=s><img></picture>",
        None,
    );
    page.wait();
    let now = "document.activeElement.id";
    is(&mut page, &format!("out.focus(); a.showPopover(); {now}"), "in");
    is(&mut page, &format!("a.focus(); {now}"), "a");
    is(&mut page, &format!("a.hidePopover(); {now}"), "out");
    is(&mut page, &format!("a.focus(); {now}"), "out");
    is(&mut page, &format!("b.showPopover(); {now}"), "b");
    is(&mut page, "getComputedStyle(s).display", "inline");
}

#[test]
fn dialogs_open_and_close_with_what_is_around_and_in_them() {
    let mut page = Page::new(640.0, 480.0);
    page.load_html(
        "<dialog id=first open closedby=any>x</dialog><button id=out>o</button>
         <dialog id=stuck inert><input autofocus></dialog><dialog id=both popover></dialog>
         <div id=host><template shadowrootmode=open><dialog><slot></slot></dialog></template>
         <button id=slotted>s</button></div>",
        None,
    );
    page.wait();
    let escape = Key { key: "Escape".into(), ..Key::default() };
    // One from the markup hears of the key as well.
    page.key_pressed(&escape);
    is(&mut page, "first.open", "false");
    page.evaluate("first.showModal()").unwrap();
    page.key_pressed(&escape);
    is(&mut page, "first.open", "false");
    let now = "document.activeElement.id || document.activeElement.localName";
    is(&mut page, &format!("out.focus(); stuck.show(); {now}"), "out");
    // What is behind a modal one loses the focus with the next frame, as the
    // standard says, not at once.
    is(&mut page, &format!("stuck.close(); stuck.showModal(); {now}"), "out");
    page.wait();
    is(&mut page, now, "body");
    is(&mut page, &format!("stuck.close(); {now}"), "out");
    // What shows in it is in it.
    let inner = "inner = host.shadowRoot.querySelector('dialog'); inner.show(); slotted.focus()";
    is(&mut page, &format!("{inner}; {now}"), "slotted");
    is(&mut page, &format!("inner.close(); {now}"), "out");
    // It is not its own popover.
    is(
        &mut page,
        "both.showPopover(); both.show(); [both.open, both.matches(':popover-open')].join()",
        "true,false",
    );
}

#[cfg(not(windows))]
#[test]
fn releasing_the_button_does_not_close_the_menu_that_pressing_it_opened() {
    let none = Modifiers::default();
    for (show, is_open) in [
        ("menu.showPopover()", "menu.matches(':popover-open')"),
        ("menu.hidePopover(); menu.showPopover()", "menu.matches(':popover-open')"),
        ("box.showModal()", "box.open"),
    ] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<style>#menu,#box{inset:100px auto auto 200px;margin:0}</style>
             <div id=target style='height:40px'>Target</div><div id=menu popover>Menu</div>
             <dialog id=box closedby=any>Box</dialog>",
            None,
        );
        page.wait();
        let listen = format!("target.oncontextmenu = e => {{ e.preventDefault(); {show} }}; 0");
        page.evaluate(&listen).unwrap();
        // Showing it again at another place opens it as well.
        for _ in 0..if show.contains("hide") { 2 } else { 1 } {
            page.mouse_pressed(20.0, 20.0, 2, none);
            assert_eq!(page.evaluate(is_open).as_deref(), Ok("true"), "{show}");
            page.mouse_released(20.0, 20.0, 2, none);
            assert_eq!(page.evaluate(is_open).as_deref(), Ok("true"), "{show}");
        }
        // The next click beside it does.
        page.click(20.0, 200.0);
        assert_eq!(page.evaluate(is_open).as_deref(), Ok("false"), "{show}");
    }
}
