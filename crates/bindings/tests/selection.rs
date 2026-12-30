//! Selection snapshots across shadow boundaries.

mod common;
use common::Page;

#[test]
fn disabling_focus_requests_a_frame_without_changing_document_selection() {
    for change in ["q.disabled = true", "box.prepend(document.createElement('legend'))"] {
        let mut page = Page::new(
            "<p id=note>draft</p><fieldset disabled id=box>\
             <legend><button id=q>Save</button></legend></fieldset>",
            &[],
        );
        page.run(
            "getSelection().selectAllChildren(note);
             const saved = getSelection().getRangeAt(0);
             q.focus();",
        );
        page.host.frame_requested.set(false);
        let log = page.run(&format!(
            "document.onselectionchange = () => console.log('changed');
             const blurred = new Promise(resolve => q.addEventListener('blur', resolve));
             blurred.then(() => console.log(document.activeElement === document.body,
                                            getSelection().getRangeAt(0) === saved, saved.toString()));
             {change};
             console.log(document.activeElement === q);"
        ));
        assert!(page.host.frame_requested.get(), "{change}");
        assert_eq!(log, "true\ntrue true draft", "{change}");
    }
}

#[test]
fn selectionchange_is_queued_per_target_and_can_be_queued_again_by_a_listener() {
    let mut page = Page::new("<!doctype html><input id=q value=abcd><textarea id=m>abc</textarea>", &[]);
    let log = page.run(
        "let seen=0;
         document.onselectionchange=e=>{
           console.log(e.target.id,e.bubbles,e.cancelable,e.composed,e.isTrusted);
           if (e.target===q && !seen++) q.setSelectionRange(2,2);
         };
         q.selectionStart=1; q.selectionEnd=3; q.selectionEnd=3;
         m.setSelectionRange(1,2); m.selectionDirection='backward';
         console.log('sync',seen);",
    );
    assert_eq!(log, "sync 0\nq true false false true\nm true false false true\nq true false false true");
    assert_eq!(page.run("q.setSelectionRange(2,2);m.selectionDirection='backward'"), "");
    assert_eq!(page.run("m.selectionDirection='forward'"), "m true false false true");
}

#[test]
fn selectionchange_queued_by_a_listener_follows_an_already_waiting_timer() {
    let mut page = Page::new("<!doctype html><p id=q>abcd</p>", &[]);
    let log = page.run(
        "const s=getSelection();let count=0;
         document.onselectionchange=()=>{
           console.log('change',++count);
           if (count===1) {
             s.collapse(q.firstChild,2);s.collapse(q.firstChild,0);
             Promise.resolve().then(()=>console.log('microtask',count));
           }
         };
         s.collapse(q.firstChild,1);
         (async()=>{
           await new Promise(setTimeout); console.log('first',count);
           await new Promise(setTimeout); console.log('second',count);
         })();",
    );
    assert_eq!(log, "change 1\nmicrotask 1\nfirst 1\nchange 2\nsecond 2");
}

#[test]
fn selectionchange_reaches_detached_controls_and_html_handlers() {
    let mut page =
        Page::new("<!doctype html><div id=box onselectionchange='console.log(event.target.id)'></div>", &[]);
    let log = page.run(
        "for (const type of ['text','search','url','tel','password','textarea']) {
           const field=document.createElement(type==='textarea'?'textarea':'input');
           if (type!=='textarea') field.type=type;
           field.onselectionchange=event=>console.log(type,event.target===field,field.selectionStart);
           field.value='abc'; field.setSelectionRange(1,2);
         }
         const q=document.createElement('input');
         q.id='field'; q.setAttribute('onselectionchange', 'console.log(this.id)');
         box.append(q); q.value='abc';",
    );
    assert_eq!(
        log,
        "text true 1\nsearch true 1\nurl true 1\ntel true 1\npassword true 1\ntextarea true 1\nfield\nfield"
    );
}

#[test]
fn selectionchange_distinguishes_identical_values_endpoints_and_directions() {
    let mut page = Page::new("<!doctype html><form id=f><input id=q value=abcd></form>", &[]);
    let log = page.run(
        "q.onselectionchange=()=>console.log('moved',q.selectionStart,q.selectionEnd,q.selectionDirection);
         q.onselect=()=>console.log('select');
         q.setSelectionRange(1,3,'backward')",
    );
    assert_eq!(log, "moved 1 3 backward\nselect");
    assert_eq!(page.run("q.value='abcd';q.selectionEnd=3"), "");
    assert_eq!(page.run("q.setSelectionRange(1,3)"), "moved 1 3 none\nselect");
    assert_eq!(page.run("q.value='123'"), "moved 3 3 none");
    assert_eq!(page.run("q.setRangeText('',0,2,'end')"), "moved 0 0 none\nselect");
    assert_eq!(page.run("q.value='';q.setRangeText('foo')"), "");
    assert_eq!(page.run("q.select();q.select()"), "moved 0 3 none\nselect");
    page.run("q.selectionDirection='backward';f.reset()");
    assert_eq!(page.eval("[q.selectionStart,q.selectionEnd,q.selectionDirection]"), "4,4,none");
}

#[test]
fn reset_only_moves_the_selection_if_it_replaces_the_value() {
    let mut page = Page::new(
        "<!doctype html><form id=f><input id=q value=abc><textarea id=m>abc</textarea>\
         <input type=reset id=r></form>",
        &[],
    );
    page.run(
        "const show=el=>[el.value,el.selectionStart,el.selectionEnd,el.selectionDirection].join('/');
         const report=()=>console.log(show(q),show(m));
         document.onselectionchange=e=>console.log(e.target.id);
         for(const el of [q,m]) {el.value='abcdef';el.setSelectionRange(1,2,'backward')}",
    );
    assert_eq!(page.run("r.click(); report()"), "abc/3/3/none abc/3/3/none\nq\nm");
    page.run("for(const el of [q,m]) el.setSelectionRange(1,2,'backward')");
    assert_eq!(page.run("f.reset(); report()"), "abc/1/2/backward abc/1/2/backward");
    assert_eq!(
        page.run("m.firstChild.remove();m.append('longer');report()"),
        "abc/1/2/backward longer/0/0/none\nm"
    );
    page.run("m.value='mine';m.setSelectionRange(1,3,'backward')");
    assert_eq!(page.run("m.defaultValue='new'; report()"), "abc/1/2/backward mine/1/3/backward");
}

#[test]
fn text_editors_keep_their_value_and_only_compatible_selections_on_type_changes() {
    let mut page = Page::new("<!doctype html><form id=f><input name=query id=q value=default></form>", &[]);
    let log = page.run(
        "const report=()=>console.log(q.value,q.selectionStart,q.selectionEnd,q.selectionDirection);
         q.value='message'; q.setSelectionRange(1,5,'backward');
         for (const kind of ['password','tel','search','text','unknown']) {q.type=kind;report()}
         q.value='https://example.com/  '; q.type='URL'; q.removeAttribute('type');report();
         q.value='0012'; q.type='number'; q.type='text';report();
         q.value='wrong'; q.type='color'; q.type='text';report();
         console.log(q.defaultValue,new FormData(f).get('query'));
         f.reset(); report();
         q.setSelectionRange(1,2,'backward');q.type='file';q.type='text';report();",
    );
    let kept = "message 1 5 backward\n".repeat(5);
    assert_eq!(
        log,
        format!(
            "{kept}https://example.com/ 20 20 none\n0012 0 0 none\n#000000 0 0 none\n\
             default #000000\ndefault 7 7 none\ndefault 0 0 none"
        )
    );
}

#[test]
fn a_sanitized_color_is_not_a_user_edit() {
    let mut page = Page::new("<!doctype html><form id=f><input id=q name=shade type=color></form>", &[]);
    let log = page.run(
        "q.focus(); q.type='text';
         console.log(q.value==='',q.hasAttribute('value'),document.activeElement===q,
                     new FormData(f).get('shade')==='');
         q.defaultValue='fresh';console.log(q.value);
         q.type='color';q.value='#ffffff';q.type='text';q.defaultValue='later';console.log(q.value);
         f.reset();console.log(q.value)",
    );
    assert_eq!(log, "true false true true\nfresh\n#ffffff\nlater");
}

#[test]
fn dynamic_color_inputs_keep_only_assigned_values_when_switching_to_text() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let log = page.run(
        "for (const focus of [false,true]) {
           const field=document.createElement('input');
           field.type='color'; document.body.appendChild(field);
           if (focus) field.focus();
           const fallback=field.value;
           field.type='text';
           console.log(fallback,field.value==='',field.hasAttribute('value'));
           for (const color of ['#000000','#ffffff']) {
             field.type='color'; field.value=color; field.type='text';
             console.log(field.value,(document.activeElement===field)===focus);
           }
         }",
    );
    let result = "#000000 true false\n#000000 true\n#ffffff true";
    assert_eq!(log, format!("{result}\n{result}"));
}

#[test]
fn type_changes_separate_reflected_values_from_sanitized_defaults_and_user_edits() {
    let mut page = Page::new("<!doctype html><form id=f><input id=q value=abc name=msg></form>", &[]);
    let log = page.run(
        "q.type='color'; q.type='text';console.log(q.value,q.defaultValue);
         q.defaultValue='fresh';console.log(q.value);
         q.type='number';q.type='text'; console.log(q.value==='',q.defaultValue);
         q.value='45'; q.type='range'; q.type='text'; q.defaultValue='other'; console.log(q.value);
         for (const type of ['hidden','checkbox','radio','submit','image','reset','button']) {
           q.type='text'; q.value='edited'; q.type=type;
           if (q.value!=='edited'||q.defaultValue!=='edited') console.log('lost',type);
           q.type='text';q.defaultValue='default';
           if (q.value!=='default') console.log('stale',type);
         }
         q.removeAttribute('value');q.value='';q.type='checkbox';q.checked=true;
         console.log(q.value,new FormData(f).get('msg'));
         q.type='text';q.value='  a@example.com  ';q.type='email';q.type='hidden';
         console.log(q.value,q.defaultValue,new FormData(f).get('msg'));
         for (const type of ['date','month','week','time','datetime-local']) {
           q.type='text';q.value='invalid';q.type=type;q.type='text';
           if (q.value!=='') console.log('resurrected',type);
         }",
    );
    assert_eq!(log, "#000000 abc\nfresh\ntrue fresh\n45\non on\na@example.com a@example.com a@example.com");
}

#[test]
fn reset_restores_author_defaults_and_clears_dirty_values_across_input_types() {
    let mut page = Page::new("<form id=f><input id=q name=field></form>", &[]);
    let log = page.run(
        "for (const [kind,author,clean,edited,later] of [
           ['number','invalid','','12','42'],
           ['date','2025-02-29','','2024-02-29','2026-03-01'],
           ['range','140','100','36','64'],
           ['color','#ABCDEF','#abcdef','#000000','#fedcba']
         ]) {
           q.type=kind; q.defaultValue=author; f.reset();
           const check=(expected)=>q.value===expected && new FormData(f).get('field')===expected;
           const initial=check(clean) && q.defaultValue===author;
           q.value=edited; q.defaultValue=later;
           const dirty=check(edited);
           q.type='text'; const carried=check(edited);
           q.type=kind; f.reset();
           const reset=check(later);
           q.defaultValue=author;
           const follows=check(clean);
           q.type='text'; q.defaultValue='updated';
           console.log(kind,initial,dirty,carried,reset,follows,check('updated'));
         }",
    );
    let checks = "true true true true true true";
    assert_eq!(log, format!("number {checks}\ndate {checks}\nrange {checks}\ncolor {checks}"));
}

#[test]
fn range_constraint_sanitization_persists_without_dirtying_the_default() {
    let mut page = Page::new("<form id=f><input id=q type=range name=x value=83></form>", &[]);
    let log = page.run(
        "let edits=0; q.oninput=q.onchange=()=>edits++;
         const read=()=>console.log(q.value,q.defaultValue,new FormData(f).get('x'));
         q.max='40'; q.max='100'; read();
         q.type='text'; read(); q.defaultValue='73'; read();
         q.type='range'; q.min='0'; q.step='10'; q.step='1'; read();
         f.reset(); read();
         q.value='73'; q.min='80'; q.min='0'; q.defaultValue='17'; read();
         q.type='number'; read(); q.type='range'; f.reset(); read();
         console.log(edits)",
    );
    assert_eq!(log, "40 83 40\n40 83 40\n73 73 73\n70 73 70\n73 73 73\n80 17 80\n80 17 80\n17 17 17\n0");
}

#[test]
fn range_uses_the_previous_sanitized_value_when_bounds_or_step_base_change() {
    let mut page = Page::new("<form id=f><input id=q type=range max=30 value=90></form>", &[]);
    let log = page.run(
        "q.max='100'; console.log(q.value); f.reset(); console.log(q.value);
         q.step='10'; q.value='40'; q.defaultValue='3'; console.log(q.value);
         q.step='any'; console.log(q.value); f.reset(); console.log(q.value)",
    );
    assert_eq!(log, "30\n90\n43\n43\n3");
}

#[test]
fn range_text_converts_arguments_before_editing_and_normalizes_the_result() {
    let mut page = Page::new("<!doctype html><input id=q><textarea id=m></textarea>", &[]);
    let log = page.run(
        "for (const el of [q,m]) {
           el.value='abcdef';
           for (const args of [['z',0],['z',0,1,'bad'],['z',1,0,'bad'],['z',1,0]]) {
             try { el.setRangeText(...args) } catch(e) { console.log(e.name,el.value) }
           }
           el.setRangeText('A\\r\\nB',1,2,'select');
           console.log(JSON.stringify(el.value),el.selectionStart,el.selectionEnd);
           el.setRangeText('x',0,1,undefined);
         }",
    );
    let errors = "TypeError abcdef\nTypeError abcdef\nTypeError abcdef\nIndexSizeError abcdef";
    assert_eq!(log, format!("{errors}\n\"aABcdef\" 1 5\n{errors}\n\"aA\\nBcdef\" 1 5"));
}

#[test]
fn select_events_stay_separate_from_each_fields_coalesced_change() {
    let mut page = Page::new("<!doctype html><input id=q value=abcd><textarea id=m>abcd</textarea>", &[]);
    let log = page.run(
        "document.onselectionchange=e=>console.log(e.target.id,'changed');
         document.onselect=e=>console.log(e.target.id,'select');
         q.focus();q.setSelectionRange(0,1);m.setSelectionRange(1,2);q.setSelectionRange(0,2,'forward');
         console.log('sync')",
    );
    assert_eq!(log, "sync\nq changed\nm changed\nq select\nm select\nq select");
    assert_eq!(page.run("q.setRangeText('xy',0,2,'select')"), "q changed");
    assert_eq!(page.run("q.setRangeText('xy',0,2,'select')"), "");
    assert_eq!(page.run("q.setSelectionRange(0,0)"), "q changed\nq select");
}

#[test]
fn selectionchange_in_a_shadow_editor_only_tells_its_document() {
    let mut page = Page::new("<!doctype html><div id=host></div>", &[]);
    let log = page.run(
        "const root=host.attachShadow({mode:'closed'}), field=document.createElement('textarea');
         root.append(field);
         for(const el of [root,field,host]) el.addEventListener('selectionchange',()=>console.log('inside'));
         document.onselectionchange=e=>console.log(e.target===document,e.bubbles,e.composed);
         field.value='123';field.focus();field.setSelectionRange(1,2)",
    );
    assert_eq!(log, "true false false");
    assert_eq!(page.run("field.setSelectionRange(1,2)"), "");
}

#[test]
fn selectionchange_tracks_the_selected_range_even_when_the_tree_moves() {
    let mut page = Page::new("<!doctype html><p id=p>text</p>", &[]);
    let log = page.run(
        "const s=getSelection(), t=p.firstChild;
         document.onselectionchange=e=>console.log(e.bubbles,s.anchorOffset,s.focusOffset);
         s.collapse(t,1);s.extend(t,3);s.setBaseAndExtent(t,2,t,3)",
    );
    assert_eq!(log, "false 2 3");
    assert_eq!(page.run("const old=s.getRangeAt(0);s.setBaseAndExtent(t,2,t,3)"), "");
    assert_eq!(page.eval("s.getRangeAt(0)!==old"), "true");
    assert_eq!(page.run("old.collapse(true)"), "");
    assert_eq!(page.run("s.setBaseAndExtent(t,3,t,2)"), "false 3 2");
    assert_eq!(page.run("const r=s.getRangeAt(0);r.setStart(t,1)"), "false 3 1");
    assert_eq!(page.run("r.setStart(t,1);r.setEnd(t,3)"), "");
    assert_eq!(page.run("t.insertData(0,'x')"), "false 4 2");
    assert_eq!(page.run("s.collapseToStart();s.collapseToStart()"), "false 2 2");
    assert_eq!(page.run("s.extend(t,2);s.collapseToEnd()"), "");
    assert_eq!(page.run("s.selectAllChildren(p)"), "false 0 1");
    assert_eq!(page.run("s.selectAllChildren(p)"), "");
    assert_eq!(page.run("p.replaceChildren()"), "false 0 0");
    assert_eq!(page.run("s.removeAllRanges();s.removeAllRanges()"), "false 0 0");
    assert_eq!(page.run("s.addRange(r);r.selectNodeContents(p)"), "false 0 0");
}

#[test]
fn selectionchange_in_another_window_uses_the_owning_document() {
    let mut page = Page::new("<!doctype html><iframe id=f></iframe><p id=p>here</p>", &[]);
    let log = page.run(
        "const w=f.contentWindow, d=w.document, el=d.createElement('input');
         d.body.append(el);
         d.onselectionchange=e=>console.log(e.target===el,e.bubbles,e instanceof w.Event);
         document.onselectionchange=e=>console.log('parent',e.target===document);
         d.getSelection().collapse(d.body,0); el.value='ab'; getSelection().selectAllChildren(p)",
    );
    assert_eq!(log, "false false true\ntrue true true\nparent true");
}

#[test]
fn cloned_editors_start_without_the_sources_selection() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let log = page.run(
        "for (const type of ['text','search','tel','url','password','textarea']) {
           const field=document.createElement(type==='textarea'?'textarea':'input');
           if (type!=='textarea') field.type=type;
           field.value='abc'; field.setSelectionRange(1,3,'backward');
           for (const copy of [field.cloneNode(true),document.importNode(field,true)]) {
             if (copy.value!=='abc' || copy.selectionStart!==0 || copy.selectionEnd!==0 ||
                 copy.selectionDirection!=='none') console.log('copied selection',type);
             copy.onselect=()=>console.log(type,copy.selectionEnd);
             copy.setSelectionRange(1,3,'backward');
             copy.setSelectionRange(1,3,'backward');
           }
           if (field.selectionStart!==1 || field.selectionDirection!=='backward') console.log('changed');
         }",
    );
    assert_eq!(
        log,
        "text 3\ntext 3\nsearch 3\nsearch 3\ntel 3\ntel 3\nurl 3\nurl 3\n\
         password 3\npassword 3\ntextarea 3\ntextarea 3"
    );
}

#[test]
fn normalizing_empty_text_preserves_the_boundary_after_a_run() {
    let mut page = Page::new("<!doctype html><p id=p></p>", &[]);
    let log = page.run(
        "p.append('a','','','bc','','');
         const first=p.firstChild, inner=new Range(), tail=new Range();
         inner.setStartBefore(p.childNodes[1]); inner.setEnd(p.childNodes[2],0);
         tail.setStartBefore(p.childNodes[4]); tail.setEnd(p.lastChild,0);
         getSelection().addRange(tail); p.normalize();
         console.log(first.data,p.childNodes.length,inner.collapsed,inner.startContainer===first,inner.startOffset);
         console.log(tail.collapsed,tail.startContainer===p,tail.startOffset,getSelection().focusNode===p);",
    );
    assert_eq!(log, "abc 1 true true 1\ntrue true 1 true");
}

#[test]
fn composed_ranges_skip_detached_shadow_endpoints() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const s = getSelection(), root = host.attachShadow({mode: 'closed'});
         root.textContent = 'editor';
         s.setBaseAndExtent(document.body.firstChild, 2, root.firstChild, 4);
         const [snapshot] = s.getComposedRanges();
         host.remove();
         console.log(snapshot.endContainer === document.body, snapshot.endOffset);
         console.log(s.getComposedRanges().some(r => r.endContainer === root.firstChild));",
    );
    assert_eq!(log, "true 2\nfalse");
}

#[test]
fn composed_ranges_rescope_nested_roots_and_keep_static_offsets() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const outer = host.attachShadow({mode: 'closed'});
         outer.innerHTML = 'a<div></div>b';
         const inner = outer.querySelector('div').attachShadow({mode: 'closed'});
         inner.textContent = 'editor';
         const text = inner.firstChild, s = getSelection();
         s.setBaseAndExtent(text, 5, text, 1);
         const [hidden] = s.getComposedRanges();
         const [partial] = s.getComposedRanges({shadowRoots: [outer]});
         const [exact] = s.getComposedRanges({shadowRoots: new Set([inner])});
         console.log(hidden.startContainer === document.body, hidden.startOffset, hidden.endOffset);
         console.log(partial.endContainer === outer, partial.startOffset, partial.endOffset);
         text.deleteData(0, 2);
         console.log(exact instanceof StaticRange, exact.startContainer === text,
                     exact.startOffset, exact.endOffset, s.focusOffset, s.anchorOffset);",
    );
    assert_eq!(log, "true 1 2\ntrue 1 2\ntrue true 1 5 0 3");
}

#[test]
fn composed_ranges_validate_options_and_rescope_each_endpoint() {
    let mut page = Page::new("<!doctype html><body>before<div id=host></div>", &[]);
    let log = page.run(
        "const s = getSelection(), root = host.attachShadow({mode: 'open'});
         console.log(s.getComposedRanges().length);
         try { s.getComposedRanges({shadowRoots: [root, host]}) }
         catch (e) { console.log(e instanceof TypeError) }
         root.textContent = 'editor';
         const first = document.body.firstChild;
         s.setBaseAndExtent(first, 2, root.firstChild, 4);
         const [hidden] = s.getComposedRanges();
         const [exact] = s.getComposedRanges({shadowRoots: [root]});
         console.log(hidden.startContainer === first, hidden.startOffset,
                     hidden.endContainer === document.body, hidden.endOffset);
         console.log(exact.endContainer === root.firstChild, exact.endOffset);",
    );
    assert_eq!(log, "0\ntrue\ntrue 2 true 2\ntrue 4");
}
