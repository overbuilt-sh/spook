use spook_engine::accessibility::{Mark, Range, Role, Spot, State, Tree};
use spook_engine::{Assist, Page};

/// Takes in what changed, and says how many nodes that were.
fn follow(page: &mut Page, tree: &mut Tree) -> usize {
    let mut updates = page.read_accessible();
    assert_eq!(updates.len(), 1);
    let update = updates.remove(0);
    let count = update.nodes.len();
    tree.apply(update);
    count
}

fn area(tree: &Tree, name: &str) -> [f32; 4] {
    let node = tree.nodes().find(|node| node.name == name && node.role != Role::Text).expect(name);
    tree.area(node.id).expect("it has no area")
}

/// What an update leads to is the same as if everything was read again.
fn is_right(page: &mut Page, tree: &Tree) {
    let mut all = Tree::default();
    page.forget_accessible();
    follow(page, &mut all);
    for node in all.nodes() {
        assert_eq!(tree.get(node.id), Some(node));
    }
    assert_eq!((all.len(), all.selection), (tree.len(), tree.selection));
}

#[test]
fn scroll_region_focusability_tracks_layout() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<section aria-label=News style='height:50px;overflow:auto'>
         <div id=story style='height:120px'>Story</div></section>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let panel = tree.nodes().find(|node| node.name == "News").unwrap();
    let id = panel.id;
    assert!(panel.states.has(State::Focusable));
    page.evaluate("story.style.height='20px'").unwrap();
    follow(&mut page, &mut tree);
    assert!(!tree.get(id).unwrap().states.has(State::Focusable));
    is_right(&mut page, &tree);
}

#[test]
fn accessible_links_and_summaries_stop_when_focus_listeners_invalidate_the_action() {
    for (html, role) in [
        ("<a id=q href='#next'>Next</a>", Role::Link),
        ("<details id=d><summary id=q>Next</summary>Body</details>", Role::HtmlSummary),
    ] {
        for action in [
            "q.remove()",
            "group.inert=true",
            "q.setAttribute('aria-disabled','true')",
            "group.setAttribute('aria-disabled','true')",
            "other.focus()",
            "other.focus(); q.focus()",
        ] {
            let mut page = Page::new(400.0, 240.0);
            let body = format!("<div id=group>{html}</div><button id=other>Other</button>");
            page.load_html(&body, None);
            page.wait();
            let mut tree = Tree::default();
            follow(&mut page, &mut tree);
            let id = tree.nodes().find(|n| n.role == role).unwrap().id;
            let setup = format!(
                "let clicks=0; q.onclick=e=>{{clicks++;e.preventDefault()}};
                 q.onfocus=()=>{{q.onfocus=null;{action}}}"
            );
            page.evaluate(&setup).unwrap();
            page.assist(id, &Assist::Press);
            assert_eq!(page.evaluate("clicks").unwrap(), "0", "{html}: {action}");
        }
    }
}

#[test]
fn accessible_link_rechecks_href_and_preserves_cancelable_trusted_clicks() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html("<a id=q href='#one'>Go</a><input id=other>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.role == Role::Link).unwrap().id;
    let setup = "let log=[]; q.onclick=e=>{log.push(e.isTrusted,e.cancelable);e.preventDefault()};
                 q.onfocus=()=>q.removeAttribute('href')";
    page.evaluate(setup).unwrap();
    page.assist(id, &Assist::Press);
    page.evaluate("other.focus(); q.href='#one'; q.onfocus=()=>q.href='#two'").unwrap();
    page.assist(id, &Assist::Press);
    assert_eq!(page.evaluate("log.length").unwrap(), "0");
    page.evaluate("q.onfocus=null").unwrap();
    page.assist(id, &Assist::Press);
    assert_eq!(page.evaluate("[log.join(),location.hash].join()").unwrap(), "true,true,");
}

#[test]
fn accessible_summary_keeps_the_original_disclosure_and_respects_click_listeners() {
    for (event, action, expected) in [
        ("focus", "other.appendChild(q)", "0,false,false"),
        ("focus", "d.insertBefore(document.createElement('summary'),q)", "0,false,false"),
        ("focus", "d.open=true", "0,true,false"),
        ("click", "box.appendChild(q)", "1,false,false"),
        ("click", "e.preventDefault()", "1,false,false"),
        ("click", "", "1,true,false"),
    ] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<details id=d><summary id=q>More</summary>Body</details>
             <details id=other></details><div id=box></div>",
            None,
        );
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::HtmlSummary && n.name == "More").unwrap().id;
        let setup = format!(
            "let clicks=0; q.addEventListener('click',()=>clicks++);
             q.addEventListener('{event}',e=>{{{action}}})"
        );
        page.evaluate(&setup).unwrap();
        page.assist(id, &Assist::Press);
        let state = "[clicks,d.open,other.open||box.hasAttribute('open')].join()";
        assert_eq!(page.evaluate(state).unwrap(), expected, "{event}: {action}");
    }
}

#[test]
fn accessible_form_buttons_abandon_stale_actions_before_click() {
    for (control, listener) in [
        ("<button id=q>Go</button>", "q.setAttribute('form','g')"),
        ("<button id=q type=reset>Clear</button>", "g.appendChild(q)"),
        ("<input id=q type=submit>", "q.remove()"),
        ("<input id=q type=reset>", "group.disabled=true"),
        ("<button id=q type=submit>Go</button>", "q.setAttribute('aria-disabled','true')"),
        ("<button id=q type=reset>Clear</button>", "q.type='submit'"),
        ("<button id=q type=button>Go</button>", "q.removeAttribute('type')"),
        ("<input id=q type=reset>", "field.focus()"),
    ] {
        let mut page = Page::new(400.0, 240.0);
        let html = format!(
            "<form id=f><input id=field value=old><fieldset id=group>{control}</fieldset></form>
             <form id=g></form>"
        );
        page.load_html(&html, None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::Button).unwrap().id;
        let setup = format!(
            "let log=[]; field.value='edited'; q.onclick=()=>log.push('click');
             f.onsubmit=g.onsubmit=f.onreset=g.onreset=e=>{{log.push(e.type); e.preventDefault()}};
             q.onfocus=()=>{{{listener}}}"
        );
        page.evaluate(&setup).unwrap();
        page.assist(id, &Assist::Press);
        assert_eq!(page.evaluate("[field.value,log.length].join()").unwrap(), "edited,0", "{listener}");
    }
}

#[test]
fn accessible_label_press_rechecks_the_submitter_after_the_previous_field_blurs() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<form id=f><input id=field></form><form id=g></form>
         <label for=q>Send</label><input type=submit id=q form=f>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let label = tree.nodes().find(|n| n.role == Role::HtmlLabel).unwrap().id;
    let setup = "let log=[]; field.focus(); field.onblur=()=>q.setAttribute('form','g');
                 q.onclick=()=>log.push('click');
                 f.onsubmit=g.onsubmit=e=>{log.push(e.target.id,e.submitter===q);e.preventDefault()}";
    page.evaluate(setup).unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log.length").unwrap(), "0");
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log.join()").unwrap(), "click,g,true");
}

#[test]
fn accessible_form_actions_use_the_live_owner_after_click_and_respect_cancellation() {
    for (kind, expected) in [("submit", "g,true,edited"), ("reset", "g,true,initial")] {
        let mut page = Page::new(400.0, 240.0);
        let html = format!(
            "<form id=f></form><form id=g><input id=field value=initial></form>
             <button id=q type={kind} form=f>Act</button>"
        );
        page.load_html(&html, None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::Button).unwrap().id;
        let setup = "let log=[]; field.value='edited';
                     f.onsubmit=g.onsubmit=f.onreset=g.onreset=e=>{
                       log.push(e.target.id,e.type==='reset'||e.submitter===q);
                       if(e.type==='submit')e.preventDefault()
                     };
                     q.onclick=e=>e.preventDefault()";
        page.evaluate(setup).unwrap();
        page.assist(id, &Assist::Press);
        assert_eq!(page.evaluate("[log.length,field.value].join()").unwrap(), "0,edited");
        page.evaluate("q.onclick=()=>q.setAttribute('form','g')").unwrap();
        page.assist(id, &Assist::Press);
        assert_eq!(page.evaluate("[log.join(),field.value].join()").unwrap(), expected);
        for action in ["q.disabled=true", "q.remove()"] {
            let setup = format!("log=[]; q.disabled=false; q.onclick=()=>{{{action}}}");
            page.evaluate(&setup).unwrap();
            page.assist(id, &Assist::Press);
            assert_eq!(page.evaluate("log.length").unwrap(), "0", "{kind}: {action}");
        }
    }
}

#[test]
fn accessible_checkables_recheck_fieldsets_and_focus_before_clicking() {
    for (kind, role) in [("checkbox", Role::Checkbox), ("radio", Role::Radio)] {
        let mut page = Page::new(400.0, 240.0);
        let html = format!(
            "<fieldset id=f disabled><legend><input id=a type={kind} aria-label=First></legend>
             <input id=b type={kind} aria-label=Second></fieldset><button id=other>Other</button>"
        );
        page.load_html(&html, None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let find = |name: &str| tree.nodes().find(|n| n.role == role && n.name == name).unwrap().id;
        let (a, b) = (find("First"), find("Second"));
        assert!(tree.get(b).unwrap().states.has(State::Disabled));
        page.evaluate("let clicks=0; b.onclick=()=>clicks++").unwrap();
        page.assist(a, &Assist::Press);
        page.assist(b, &Assist::Press);
        assert_eq!(page.evaluate("[a.checked,b.checked,clicks].join()").unwrap(), "true,false,0");
        for action in ["f.disabled=true", "other.focus()", "b.remove()"] {
            let setup = format!("f.disabled=false; a.focus(); b.onfocus=()=>{{{action}}}");
            page.evaluate(&setup).unwrap();
            page.assist(b, &Assist::Press);
            assert_eq!(page.evaluate("clicks").unwrap(), "0", "{kind}: {action}");
        }
    }
}

#[test]
fn accessible_label_press_forwards_once_and_canceled_click_restores_mixed_state() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html("<label id=l for=q>Accept</label><input id=q type=checkbox>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let label = tree.nodes().find(|n| n.role == Role::HtmlLabel).unwrap().id;
    let checkbox = tree.nodes().find(|n| n.role == Role::Checkbox).unwrap().id;
    let setup = "let log=[]; q.indeterminate=true;
        l.onclick=e=>{log.push('label');e.preventDefault()};
        q.onclick=e=>{log.push([e.isTrusted,q.checked,q.indeterminate].join(':'));e.preventDefault()};
        q.oninput=()=>log.push('input'); q.onchange=()=>log.push('change')";
    page.evaluate(setup).unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log.splice(0).join()").unwrap(), "label");
    page.evaluate("l.onclick=null").unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log.splice(0).join()").unwrap(), "true:true:false");
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(checkbox).unwrap().checked, Some(Mark::Mixed));
    assert_eq!(page.evaluate("q.checked").unwrap(), "false");
    page.evaluate("q.onclick=null").unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log.join()").unwrap(), "input,change");
}

#[test]
fn accessible_radio_label_respects_author_locks_and_canceled_group_changes() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<input id=a type=radio name=g checked><div id=group aria-disabled=true>
         <label>Second<input type=radio name=g id=b></label></div>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let label = tree.nodes().find(|n| n.role == Role::HtmlLabel).unwrap().id;
    let radio = tree.nodes().find(|n| n.role == Role::Radio && n.name == "Second").unwrap().id;
    let setup = "let log=''; b.onclick=e=>{log+='x'; e.preventDefault()};
                 b.oninput=()=>log+='i'; b.onchange=()=>log+='c'";
    page.evaluate(setup).unwrap();
    page.assist(radio, &Assist::Press);
    page.evaluate("group.removeAttribute('aria-disabled'); b.setAttribute('aria-disabled','true')").unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("log").unwrap(), "");
    page.evaluate("b.removeAttribute('aria-disabled')").unwrap();
    page.assist(label, &Assist::Press);
    assert_eq!(page.evaluate("[a.checked,b.checked,log].join()").unwrap(), "true,false,x");
    page.evaluate("b.onclick=()=>log+='x'").unwrap();
    page.assist(radio, &Assist::Press);
    page.assist(radio, &Assist::Press);
    assert_eq!(page.evaluate("[a.checked,b.checked,log].join()").unwrap(), "false,true,xxicx");
}

#[test]
fn assistive_list_press_rechecks_the_current_group_and_option() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<form id=f><select id=s size=4 name=route><option selected>Direct
         <optgroup id=g label=Local><option id=b>Scenic</optgroup></select></form>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::Option && node.name == "Scenic").unwrap().id;
    let value = "new FormData(f).get('route')";
    for change in ["g.disabled=true", "g.disabled=false;g.hidden=true", "g.hidden=false;b.hidden=true"] {
        page.evaluate(change).unwrap();
        page.assist(id, &Assist::Press);
        assert_eq!(page.evaluate(value).unwrap(), "Direct", "{change}");
    }
    page.evaluate("b.hidden=false").unwrap();
    page.assist(id, &Assist::Press);
    assert_eq!(page.evaluate(value).unwrap(), "Scenic");
    page.evaluate("s.value='Direct';b.remove()").unwrap();
    page.assist(id, &Assist::Press);
    assert_eq!(page.evaluate(value).unwrap(), "Direct");
}

#[test]
fn accessible_replacements_undo_separately_and_restore_the_original_selection() {
    for html in ["<input id=q value='a🦀b'>", "<textarea id=q>a🦀b</textarea>"] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(html, None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::TextBox).unwrap().id;
        page.evaluate("q.focus(); q.setSelectionRange(1,3,'backward')").unwrap();
        page.assist(id, &Assist::Write("one".into()));
        page.assist(id, &Assist::Write("two".into()));
        page.key_pressed(&spook_engine::Key { key: "3".into(), ..Default::default() });
        assert_eq!(page.evaluate("q.value").unwrap(), "two3");
        for (forward, expected) in [
            (false, "two,3,3,none"),
            (false, "one,3,3,none"),
            (false, "a🦀b,1,3,backward"),
            (true, "one,3,3,none"),
            (true, "two,3,3,none"),
            (true, "two3,4,4,none"),
        ] {
            page.replay_edit(forward);
            let state = "[q.value,q.selectionStart,q.selectionEnd,q.selectionDirection].join()";
            assert_eq!(page.evaluate(state).unwrap(), expected, "{html}");
        }
        page.replay_edit(false);
        page.assist(id, &Assist::Write("branch".into()));
        page.replay_edit(true);
        assert_eq!(page.evaluate("q.value").unwrap(), "branch");
    }
}

#[test]
fn accessible_replacement_yields_to_nested_replay_and_history_yields_to_refocus() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=q value=start><button id=other>Other</button>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.role == Role::TextBox).unwrap().id;
    page.assist(id, &Assist::Write("first".into()));
    let replay = "q.onbeforeinput=()=>{q.onbeforeinput=null;
                  document.execCommand('undo'); document.execCommand('redo')}";
    page.evaluate(replay).unwrap();
    page.assist(id, &Assist::Write("stale".into()));
    assert_eq!(page.evaluate("q.value").unwrap(), "first");
    for (redo, before, after) in [(false, "first", "start"), (true, "start", "first")] {
        page.evaluate("q.onbeforeinput=()=>{q.onbeforeinput=null; other.focus(); q.focus()}").unwrap();
        page.replay_edit(redo);
        assert_eq!(page.evaluate("q.value").unwrap(), before);
        page.replay_edit(redo);
        assert_eq!(page.evaluate("q.value").unwrap(), after);
    }
}

#[test]
fn protected_writes_never_enter_text_history_or_follow_a_type_switch() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=q type=password>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.states.has(State::Protected)).unwrap().id;
    page.assist(id, &Assist::Write("first".into()));
    page.assist(id, &Assist::Write("second".into()));
    page.replay_edit(false);
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(id).unwrap().value, "••••••");
    page.evaluate("q.onbeforeinput=()=>{q.onbeforeinput=null; q.type='text'; q.value='public'}").unwrap();
    page.assist(id, &Assist::Write("private".into()));
    page.replay_edit(false);
    page.replay_edit(true);
    assert_eq!(page.evaluate("q.value").unwrap(), "public");
}

#[test]
fn native_options_reflect_owner_locks_and_toggle_only_the_requested_row() {
    let mut page = Page::new(400.0, 240.0);
    page.load_html(
        "<fieldset id=f disabled><select id=s multiple size=5>
         <optgroup label=Group id=g><option selected disabled>Fixed</option>
         <option label='' id=b>Second</option></optgroup></select></fieldset>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.role == Role::Option && n.name == "Second").unwrap().id;
    let setup = "let log=[]; s.oninput=()=>log.push('i'); s.onchange=()=>log.push('c')";
    page.evaluate(setup).unwrap();
    for lock in [
        "f.disabled=true",
        "f.disabled=false; s.disabled=true",
        "s.disabled=false; g.disabled=true",
        "g.disabled=false; g.setAttribute('aria-disabled','true')",
    ] {
        page.evaluate(lock).unwrap();
        page.assist(id, &Assist::Press);
        follow(&mut page, &mut tree);
        assert!(tree.get(id).unwrap().states.has(State::Disabled), "{lock}");
        assert_eq!(page.evaluate("[b.selected,log.length].join()").unwrap(), "false,0");
    }
    page.evaluate("g.removeAttribute('aria-disabled')").unwrap();
    for selected in [true, false] {
        page.assist(id, &Assist::Press);
        follow(&mut page, &mut tree);
        let option = tree.get(id).unwrap();
        assert!(!option.states.has(State::Disabled));
        assert_eq!(option.states.has(State::Selected), selected);
        assert_eq!(page.evaluate("s.options[0].selected && document.activeElement===s").unwrap(), "true");
        assert_eq!(page.evaluate("log.splice(0).join()").unwrap(), "i,c");
    }
}

#[test]
fn option_press_yields_to_focus_listeners_that_change_the_owner_or_selection() {
    for (action, expected) in [
        ("g.disabled=true", "A"),
        ("s.disabled=true", "A"),
        ("g.hidden=true", "A"),
        ("other.appendChild(b)", "A"),
        ("s.value='C'", "C"),
        ("other.focus()", "A"),
        ("s.multiple=true", "A"),
    ] {
        let mut page = Page::new(400.0, 240.0);
        page.load_html(
            "<select size=4 id=s><option selected>A</option><optgroup id=g label=Group>
             <option id=b>B</option></optgroup><option>C</option></select><select id=other></select>",
            None,
        );
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::Option && n.name == "B").unwrap().id;
        let setup = format!("let edits=0; s.oninput=s.onchange=()=>edits++; s.onfocus=()=>{{{action}}}");
        page.evaluate(&setup).unwrap();
        page.assist(id, &Assist::Press);
        assert_eq!(page.evaluate("s.value").unwrap(), expected, "{action}");
        assert_eq!(page.evaluate("edits").unwrap(), "0", "{action}");
    }
}

#[test]
fn pressing_an_option_after_its_select_collapses_chooses_it_once() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<select id=s size=3><option selected>A<option>B</select>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.role == Role::Option && n.name == "B").unwrap().id;
    page.evaluate("s.size=1; let log=''; s.oninput=()=>log+='i'; s.onchange=()=>log+='c'").unwrap();
    page.assist(id, &Assist::Press);
    page.assist(id, &Assist::Press);
    assert_eq!(page.evaluate("[s.value,log].join()").unwrap(), "B,ic");
}

#[test]
fn textarea_writes_normalize_before_limiting_and_round_trip_selection_offsets() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<textarea id=q maxlength=6>old</textarea>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.role == Role::TextBox).unwrap().id;
    page.assist(id, &Assist::Write("a\r\n🦀\rbX".into()));
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(id).unwrap().value, "a\n🦀\nb");
    assert_eq!(page.evaluate("[q.selectionStart,q.selectionEnd].join()").unwrap(), "6,6");
    let spots = [Spot { id, at: 2 }, Spot { id, at: 4 }];
    page.select_accessible(spots);
    follow(&mut page, &mut tree);
    assert_eq!(tree.selection, Some(spots));
    assert_eq!(page.evaluate("[q.selectionStart,q.selectionEnd].join()").unwrap(), "2,5");
    page.evaluate("q.onbeforeinput=e=>e.preventDefault()").unwrap();
    page.assist(id, &Assist::Write("ignored".into()));
    assert_eq!(page.evaluate("[q.selectionStart,q.selectionEnd].join()").unwrap(), "2,5");
    page.evaluate("q.onbeforeinput=null").unwrap();
    page.assist(id, &Assist::Write(String::new()));
    assert_eq!(page.evaluate("q.value").unwrap(), "");
}

#[test]
fn textarea_replacement_rechecks_the_editor_after_composition_and_beforeinput() {
    for (handler, expected) in [
        ("", "replacement"),
        ("q.value='listener'", "listener"),
        ("q.readOnly=true", "漢"),
        ("q.blur(); q.focus()", "漢"),
        ("q.onbeforeinput=()=>q.setAttribute('aria-readonly','true')", "漢"),
        ("q.onbeforeinput=()=>q.value='newer'", "newer"),
    ] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html("<textarea id=q></textarea>", None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|n| n.role == Role::TextBox).unwrap().id;
        page.assist(id, &Assist::Focus);
        page.compose("漢", None, false);
        let setup = format!("let ends=0; q.addEventListener('compositionend',()=>{{ends++; {handler}}})");
        page.evaluate(&setup).unwrap();
        page.assist(id, &Assist::Write("replacement".into()));
        assert_eq!(page.evaluate("ends").unwrap(), "1", "{handler}");
        assert_eq!(page.evaluate("q.value").unwrap(), expected, "{handler}");
    }
}

#[test]
fn textarea_writes_do_not_overwrite_blur_edits_or_follow_redirected_focus() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=a><textarea id=q></textarea><input id=b type=password>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.states.has(State::Multiline)).unwrap().id;
    page.evaluate("a.focus(); a.onblur=()=>q.value='listener'").unwrap();
    page.assist(id, &Assist::Write("stale".into()));
    page.evaluate("a.focus(); a.onblur=()=>b.focus()").unwrap();
    page.assist(id, &Assist::Write("redirected".into()));
    assert_eq!(page.evaluate("[q.value,b.value,document.activeElement.id].join()").unwrap(), "listener,,b");
}

#[test]
fn protected_selection_counts_masks_without_exposing_astral_characters() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=q type=password value='a🦀b'>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|n| n.states.has(State::Protected)).unwrap().id;
    let spots = [Spot { id, at: 1 }, Spot { id, at: 2 }];
    page.select_accessible(spots);
    follow(&mut page, &mut tree);
    assert_eq!(tree.selection, Some(spots));
    assert_eq!(tree.get(id).unwrap().value, "•••");
    let selection = "[q.selectionStart,q.selectionEnd,String(getSelection())].join()";
    assert_eq!(page.evaluate(selection).unwrap(), "1,3,");
}

#[test]
fn assistive_text_actions_use_editing_offsets_and_mask_passwords() {
    for (kind, typed, replacement) in [
        ("email", "  me@work.org  ", "you@site.org"),
        ("number", "12e-", "7"),
        ("password", "secret", "changed"),
    ] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(&format!("<input id=q type={kind} aria-label=Field>"), None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|node| node.name == "Field").unwrap().id;
        page.assist(id, &Assist::Write(typed.into()));
        follow(&mut page, &mut tree);
        let shown = if kind == "password" { "••••••" } else { typed };
        assert_eq!(tree.get(id).unwrap().value, shown, "{kind}");
        let end = shown.chars().count() as u32;
        page.select_accessible([Spot { id, at: 1 }, Spot { id, at: end }]);
        let selected = page.evaluate("String(getSelection())").unwrap();
        assert_eq!(selected, if kind == "password" { "" } else { &typed[1..] }, "{kind}");
        page.assist(id, &Assist::Write(replacement.into()));
        assert_eq!(page.evaluate("q.value").unwrap(), replacement, "{kind}");
    }
}

#[test]
fn range_slider_exposes_its_live_value_orientation_and_disabled_state() {
    let mut page = Page::new(300.0, 240.0);
    page.load_html(
        "<fieldset id=group><input type=range id=q aria-label=Volume min=0 max=1 step=.25 value=.31>
         </fieldset>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::Slider && node.name == "Volume").unwrap().id;
    let slider = tree.get(id).unwrap();
    assert_eq!(
        slider.range,
        Some(Range { now: Some(0.25), min: Some(0.0), max: Some(1.0), increment: Some(0.25) })
    );
    assert!(slider.states.has(State::Horizontal));
    assert!(slider.states.has(State::Focusable));
    page.evaluate("let log=''; q.oninput=()=>log+='i'; q.onchange=()=>log+='c'").unwrap();
    page.assist(id, &Assist::SetValue(0.84));
    page.assist(id, &Assist::SetValue(0.75));
    follow(&mut page, &mut tree);
    let slider = tree.get(id).unwrap();
    assert_eq!(slider.value, "0.75");
    assert_eq!(slider.range.unwrap().now, Some(0.75));
    page.evaluate("group.disabled=true; q.style.writingMode='vertical-rl'").unwrap();
    page.assist(id, &Assist::SetValue(0.0));
    follow(&mut page, &mut tree);
    let slider = tree.get(id).unwrap();
    assert!(slider.states.has(State::Vertical));
    assert!(slider.states.has(State::Disabled));
    assert!(!slider.states.has(State::Focusable));
    assert_eq!(page.evaluate("[q.value,log].join()").unwrap(), "0.75,ic");
}

#[test]
fn accessible_slider_steps_use_live_constraints_and_keep_numeric_and_spoken_values_separate() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<input id=q type=range readonly dir=rtl min=-1 max=1 step=.1 value=.2 aria-valuetext=Quiet>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::Slider).unwrap().id;
    assert!(!tree.get(id).unwrap().states.has(State::ReadOnly));
    let up = Assist::StepRange { increase: true };
    let down = Assist::StepRange { increase: false };
    page.assist(id, &up);
    page.assist(id, &up);
    follow(&mut page, &mut tree);
    let slider = tree.get(id).unwrap();
    assert_eq!(slider.value, "Quiet");
    assert_eq!(slider.range.unwrap().now, Some(0.4));
    page.evaluate("q.step='any'; q.removeAttribute('aria-valuetext')").unwrap();
    page.assist(id, &down);
    follow(&mut page, &mut tree);
    let slider = tree.get(id).unwrap();
    assert_eq!(slider.value, "0.38");
    assert_eq!(slider.range.unwrap().increment, Some(0.02));
    page.evaluate("q.step='0.25'; q.max='0.6'").unwrap();
    page.assist(id, &up);
    assert_eq!(page.evaluate("q.value").unwrap(), "0.5");
    page.assist(id, &down);
    assert_eq!(page.evaluate("q.value").unwrap(), "0.25");
}

#[test]
fn accessible_slider_ignores_locked_writes_and_rechecks_input_callbacks() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<fieldset id=g><input id=q type=range value=100></fieldset>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::Slider).unwrap().id;
    let up = Assist::StepRange { increase: true };
    page.evaluate("let log=''; q.oninput=()=>log+='i'; q.onchange=()=>log+='c'").unwrap();
    page.assist(id, &up);
    page.assist(id, &Assist::SetValue(120.0));
    page.evaluate("q.defaultValue='25'").unwrap();
    for lock in [
        "g.disabled=true",
        "q.setAttribute('aria-readonly','true')",
        "g.setAttribute('aria-disabled','true')",
    ] {
        page.evaluate(lock).unwrap();
        page.assist(id, &up);
        page.assist(id, &Assist::SetValue(70.0));
        assert_eq!(page.evaluate("[q.value,log].join()").unwrap(), "25,");
        let unlock =
            "g.disabled=false; q.removeAttribute('aria-readonly'); g.removeAttribute('aria-disabled')";
        page.evaluate(unlock).unwrap();
    }
    page.evaluate("q.addEventListener('input',()=>q.max='25',{once:true})").unwrap();
    page.assist(id, &up);
    assert_eq!(page.evaluate("[q.value,log].join()").unwrap(), "25,i");
    page.evaluate("q.max='100'; q.addEventListener('input',()=>g.disabled=true,{once:true})").unwrap();
    page.assist(id, &up);
    assert_eq!(page.evaluate("[q.value,log].join()").unwrap(), "26,ii");
}

#[test]
fn accessible_writes_preserve_edits_made_by_the_previous_controls_blur_handler() {
    for (kind, role, replacement, action) in [
        ("number", Role::SpinButton, "42", Assist::Write("9".into())),
        ("number", Role::SpinButton, "42", Assist::SetValue(9.0)),
        ("number", Role::SpinButton, "42", Assist::StepRange { increase: true }),
        ("date", Role::HtmlInputDate, "2026-04-01", Assist::Write("2026-05-01".into())),
    ] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(&format!("<input id=a><input type={kind} id=b>"), None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|node| node.role == role).unwrap().id;
        let setup = format!(
            "let log=[]; a.onchange=()=>log.push(a.value); a.onblur=()=>b.value='{replacement}';
             b.oninput=b.onchange=()=>log.push('unexpected'); a.focus()"
        );
        page.evaluate(&setup).unwrap();
        page.key_pressed(&spook_engine::Key { key: "7".into(), ..Default::default() });
        page.assist(id, &action);
        let result = page.evaluate("b.blur(); [log.join(),b.value].join()").unwrap();
        assert_eq!(result, format!("7,{replacement}"));
    }
}

#[test]
fn numeric_accessibility_replacements_commit_once_and_leave_the_next_field_pending() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=n type=number><input id=t>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::SpinButton).unwrap().id;
    let setup = "let log=[]; n.onchange=()=>log.push('n'+n.value); t.onchange=()=>log.push('t'+t.value)";
    page.evaluate(setup).unwrap();
    page.assist(id, &Assist::Write("12".into()));
    page.assist(id, &Assist::SetValue(31.0));
    assert_eq!(page.evaluate("n.blur(); log.join()").unwrap(), "n31");
    page.evaluate("t.focus(); t.onblur=()=>n.max='40'; n.oninput=()=>t.focus()").unwrap();
    page.key_pressed(&spook_engine::Key { key: "5".into(), ..Default::default() });
    page.assist(id, &Assist::SetValue(90.0));
    assert_eq!(page.evaluate("[log.join(),document.activeElement.id].join()").unwrap(), "n31,t5,n40,t");
    page.key_pressed(&spook_engine::Key { key: "6".into(), ..Default::default() });
    assert_eq!(page.evaluate("t.blur(); log.join()").unwrap(), "n31,t5,n40,t56");
}

#[test]
fn refocus_during_beforeinput_cancels_the_old_accessible_write() {
    for (kind, role, action) in [
        ("number", Role::SpinButton, Assist::SetValue(3.0)),
        ("number", Role::SpinButton, Assist::StepRange { increase: true }),
        ("number", Role::SpinButton, Assist::Write("3".into())),
        ("date", Role::HtmlInputDate, Assist::Write("2026-04-01".into())),
    ] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(&format!("<input id=q type={kind}><input id=other>"), None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|node| node.role == role).unwrap().id;
        let setup = "let edits=0; q.oninput=q.onchange=()=>edits++;
                     q.onbeforeinput=()=>{other.focus(); q.focus()}";
        page.evaluate(setup).unwrap();
        page.assist(id, &action);
        assert_eq!(page.evaluate("q.blur(); [q.value,edits].join()").unwrap(), ",0");
    }
}

#[test]
fn accessible_dates_show_partial_parts_and_replace_or_clear_the_whole_field() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<form id=f><input id=q type=date name=d required></form>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::HtmlInputDate).unwrap().id;
    assert_eq!(tree.get(id).unwrap().value, "mm/dd/yyyy");
    page.assist(id, &Assist::Focus);
    page.key_pressed(&spook_engine::Key { key: "4".into(), ..Default::default() });
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(id).unwrap().value, "04/dd/yyyy");
    assert_eq!(page.evaluate("new FormData(f).get('d')").unwrap(), "");
    page.evaluate("let log=''; q.oninput=()=>log+='i'; q.onchange=()=>log+='c'").unwrap();
    page.assist(id, &Assist::Write("02/29/2024".into()));
    page.assist(id, &Assist::Write("2024-02-29".into()));
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(id).unwrap().value, "02/29/2024");
    assert_eq!(page.evaluate("q.blur(); [q.value,log].join()").unwrap(), "2024-02-29,ic");
    page.assist(id, &Assist::Write(String::new()));
    assert_eq!(page.evaluate("q.blur(); [q.validity.valueMissing,log].join()").unwrap(), "true,icic");
}

#[test]
fn accessible_date_writes_check_live_limits_locks_and_cancellation() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html(
        "<fieldset id=g><input type=date id=q min=2024-02-27 max=2024-03-02 step=2 value=2024-02-27>
         </fieldset>",
        None,
    );
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let id = tree.nodes().find(|node| node.role == Role::HtmlInputDate).unwrap().id;
    page.evaluate("let edits=0; q.oninput=()=>edits++").unwrap();
    for invalid in ["2024-02-25", "2024-03-04", "2024-02-28", "02/30/2024", "12"] {
        page.assist(id, &Assist::Write(invalid.into()));
    }
    let write = Assist::Write("2024-02-29".into());
    for lock in [
        "q.readOnly=true",
        "q.readOnly=false; g.disabled=true",
        "g.disabled=false; g.setAttribute('aria-disabled','true')",
        "g.removeAttribute('aria-disabled'); q.setAttribute('aria-readonly','true')",
        "q.removeAttribute('aria-readonly');
         q.addEventListener('beforeinput',e=>e.preventDefault(),{once:true})",
        "q.addEventListener('beforeinput',()=>q.max='2024-02-28',{once:true})",
    ] {
        page.evaluate(lock).unwrap();
        page.assist(id, &write);
        assert_eq!(page.evaluate("[q.value,edits].join()").unwrap(), "2024-02-27,0", "{lock}");
    }
    page.evaluate("q.step='any'").unwrap();
    page.assist(id, &Assist::Write("2024-02-28".into()));
    assert_eq!(page.evaluate("[q.value,edits].join()").unwrap(), "2024-02-28,1");
}

#[test]
fn spin_button_uses_the_live_editor_grid_and_commits_each_step_once() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=q type=number min=.1 max=.85 step=.2 value=.42>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let spin = tree.nodes().find(|node| node.role == Role::SpinButton).unwrap();
    let id = spin.id;
    assert_eq!(
        spin.range,
        Some(Range { now: Some(0.42), min: Some(0.1), max: Some(0.85), increment: Some(0.2) })
    );
    let up = Assist::StepRange { increase: true };
    let down = Assist::StepRange { increase: false };
    let setup = "let log=[]; q.oninput=()=>log.push('i'+q.value); q.onchange=()=>log.push('c'+q.value);
                 q.addEventListener('beforeinput',e=>e.preventDefault(),{once:true})";
    page.evaluate(setup).unwrap();
    page.assist(id, &up);
    assert_eq!(page.evaluate("log.length").unwrap(), "0");
    for action in [&up, &up, &up, &down] {
        page.assist(id, action);
    }
    assert_eq!(page.evaluate("q.blur(); log.join()").unwrap(), "i0.5,c0.5,i0.7,c0.7,i0.5,c0.5");
    page.evaluate("log=[]; q.step='any'; q.max='3'; q.onchange=()=>{log.push('c');q.max='1.6'}").unwrap();
    page.assist(id, &up);
    page.assist(id, &up);
    assert_eq!(page.evaluate("log.join()").unwrap(), "i1.5,c,i1.6,c");
    follow(&mut page, &mut tree);
    assert_eq!(tree.get(id).unwrap().range.unwrap().increment, Some(1.0));
}

#[test]
fn spin_button_rechecks_locks_bounds_and_listener_replacements() {
    let mut page = Page::new(300.0, 200.0);
    page.load_html("<input id=q type=number readonly min=2 max=8 value=4>", None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let spin = tree.nodes().find(|node| node.role == Role::SpinButton).unwrap();
    assert!(spin.states.has(State::ReadOnly));
    let up = Assist::StepRange { increase: true };
    for setup in [
        "q.readOnly=true",
        "q.readOnly=false; q.disabled=true",
        "q.disabled=false; q.min='9'",
        "q.min='2'; q.setAttribute('aria-readonly','true')",
    ] {
        page.evaluate(setup).unwrap();
        page.assist(spin.id, &up);
        page.assist(spin.id, &Assist::SetValue(99.0));
        assert_eq!(page.evaluate("q.value").unwrap(), "4");
    }
    page.evaluate("q.removeAttribute('aria-readonly')").unwrap();
    page.assist(spin.id, &Assist::SetValue(99.0));
    assert_eq!(page.evaluate("q.value").unwrap(), "8");
    page.evaluate("let changes=0; q.onchange=()=>changes++; q.oninput=()=>q.value='3'").unwrap();
    page.assist(spin.id, &Assist::StepRange { increase: false });
    assert_eq!(page.evaluate("[q.value,changes].join()").unwrap(), "3,0");
}

#[test]
fn assistive_value_changes_reveal_validation_feedback() {
    for (kind, role) in [("range", Role::Slider), ("number", Role::SpinButton)] {
        let mut page = Page::new(300.0, 200.0);
        page.load_html(&format!("<form id=f><input id=q type={kind} value=5 max=10></form>"), None);
        page.wait();
        let mut tree = Tree::default();
        follow(&mut page, &mut tree);
        let id = tree.nodes().find(|node| node.role == role).unwrap().id;
        let state = "q.matches(':user-valid,:user-invalid')";
        page.assist(id, &Assist::SetValue(5.0));
        assert_eq!(page.evaluate(state).unwrap(), "false");
        page.assist(id, &Assist::SetValue(7.0));
        assert_eq!(page.evaluate("q.matches(':user-valid')").unwrap(), "true");
        page.evaluate("f.reset()").unwrap();
        assert_eq!(page.evaluate(state).unwrap(), "false");
    }
}

#[test]
fn scrolling_only_tells_what_it_moves() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<style>* { margin: 0 } button { display: block; height: 20px }</style>
        <button style='position: fixed; top: 5px'>Fixed</button><button style='margin-top: 50px'>Flows</button>
        <div style='position: sticky; top: 0'><button>Sticky</button></div>
        <div id=box style='height: 60px; overflow: auto'><button>Inner</button>words<p style='height: 900px'></div>
        <p style='height: 3000px'>";
    page.load_html(html, None);
    page.wait();
    let mut tree = Tree::default();
    assert!(follow(&mut page, &mut tree) > 5);
    let names = ["Fixed", "Flows", "Sticky", "Inner"];
    let before = names.map(|name| area(&tree, name)[1]);
    assert_eq!(follow(&mut page, &mut tree), 0);
    page.evaluate("scrollTo(0, 100); ''").unwrap();
    let moved = follow(&mut page, &mut tree);
    let after = names.map(|name| area(&tree, name)[1]);
    assert_eq!([after[0], after[1]], [before[0], before[1] - 100.0]);
    assert_eq!([after[2], after[3]], [0.0, before[3] - 100.0]);
    // The buttons that stay, with their texts and what is around one.
    assert!((1..=6).contains(&moved), "{moved}");
    is_right(&mut page, &tree);
    page.evaluate("box.scrollTop = 10; ''").unwrap();
    let moved = follow(&mut page, &mut tree);
    assert_eq!(area(&tree, "Inner")[1], after[3] - 10.0);
    assert!((1..=4).contains(&moved), "{moved}");
    is_right(&mut page, &tree);
}

#[test]
fn everything_that_changes_is_told() {
    let mut page = Page::new(300.0, 200.0);
    let html = "<style>.off { visibility: hidden }</style><p id=p>Some text</p><button id=b>Go</button>
        <div id=c role=checkbox></div><x-a id=x></x-a>
        <script>customElements.define('x-a', class extends HTMLElement {
            constructor() { super(); this.own = this.attachInternals(); this.own.role = 'button' } })</script>";
    page.load_html(html, None);
    page.wait();
    let mut tree = Tree::default();
    follow(&mut page, &mut tree);
    let scripts = [
        "p.firstChild.data = 'Other text'",
        "b.className = 'off'",
        "b.className = ''",
        "c.ariaChecked = 'true'",
        "x.own.ariaLabel = 'Own'",
        "c.ariaLabelledByElements = [p]",
        "b.focus()",
    ];
    for script in scripts {
        page.evaluate(&format!("{script}; ''")).unwrap();
        let before = tree.clone();
        follow(&mut page, &mut tree);
        assert_ne!(tree, before, "{script}");
        is_right(&mut page, &tree);
    }
    page.evaluate("getSelection().setBaseAndExtent(p.firstChild, 1, p.firstChild, 3); ''").unwrap();
    assert_eq!(follow(&mut page, &mut tree), 0);
    assert_eq!(tree.selection.map(|ends| ends.map(|spot| spot.at)), Some([1, 3]));
}
