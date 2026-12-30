//! Selection snapshots across shadow boundaries.

mod common;
use common::Page;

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
    assert_eq!(page.eval("[q.selectionStart,q.selectionEnd,q.selectionDirection]"), "0,0,none");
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
