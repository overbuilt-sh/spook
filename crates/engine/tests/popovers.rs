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
fn boxes_on_top_of_the_page_start_in_its_corner() {
    for (root, corner) in [
        ("", "0,0"),
        ("direction:rtl", "540,0"),
        ("writing-mode:vertical-rl", "540,0"),
        ("writing-mode:vertical-rl;direction:rtl", "540,430"),
        ("writing-mode:vertical-lr", "0,0"),
    ] {
        let mut page = Page::new(640.0, 480.0);
        page.load_html(
            &format!(
                "<style>html{{{root}}} body{{margin:20px}} #a{{all:unset;display:block;position:fixed;width:100px;
                 height:50px}}</style><p>Text</p><div id=a popover></div>"
            ),
            None,
        );
        let place = "a.showPopover(); (r => r.x + ',' + r.y)(a.getBoundingClientRect())";
        assert_eq!(page.evaluate(place).as_deref(), Ok(corner), "{root}");
    }
}
