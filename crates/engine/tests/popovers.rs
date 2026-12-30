//! Popover dismissal and focus across shadow boundaries.

use spook_engine::Page;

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
