//! Form-associated custom elements, including their lifetime across collections.

mod common;
use common::Page;

fn fields(html: &str) -> Page {
    let mut page = Page::new(html, &[]);
    let log = page.run(
        "class Field extends HTMLElement {
            static formAssociated = true;
            constructor() { super(); this.i = this.attachInternals(); }
         }
         customElements.define('my-field', Field);
         const data = () => new FormData(document.forms[0]);
         const query = () => new URLSearchParams(data()).toString();",
    );
    assert_eq!(log, "");
    page
}

#[test]
fn only_successfully_upgraded_controls_join_live_collections() {
    let mut page = Page::new(
        "<form id=f><fieldset id=fs><my-field id=first name=group></my-field></fieldset></form>\
         <my-field id=second name=group form=f></my-field><form id=other></form>",
        &[],
    );
    let log = page.run(
        "const items = fs.elements, all = f.elements;
         let reads = 0;
         console.log(items.length, all.length);
         customElements.define('my-field', class extends HTMLElement {
            static get formAssociated() { reads++; return true; }
            constructor() {
              super();
              this.i = this.attachInternals();
              this.i.setFormValue(this.id);
              if (this === first) console.log(items.length, all.length);
            }
         });
         console.log(reads, items.length, all.length, all.group.length, first.i.form === f);
         console.log(new URLSearchParams(new FormData(f)).toString());
         second.setAttribute('form', 'other');
         console.log(all.group === first, second.i.form === other, other.group === second);
         other.append(first);
         console.log(items.length, all.length, first.i.form === other, other.group.length);",
    );
    assert_eq!(log, "0 1\n0 1\n1 1 3 2 true\ngroup=first&group=second\ntrue true true\n0 1 true 2");
}

#[test]
fn form_reactions_follow_upgrade_and_tree_order() {
    let mut page = Page::new(
        "<form id=f><fieldset disabled><div id=row><my-item id=a disabled></my-item>\
         <my-item id=b></my-item></div></fieldset></form><form id=g></form>",
        &[],
    );
    let log = page.run(
        "const log = [], take = () => console.log(log.splice(0).join(' '));
         customElements.define('my-item', class extends HTMLElement {
           static formAssociated = true;
           static observedAttributes = ['disabled'];
           constructor() { super(); this.i = this.attachInternals() }
           attributeChangedCallback() { log.push(this.id+'-attr') }
           connectedCallback() { log.push(this.id+'-in') }
           disconnectedCallback() { log.push(this.id+'-out') }
           connectedMoveCallback() { log.push(this.id+'-move') }
           formAssociatedCallback(form) { log.push(this.id+'-'+(form?.id || 'none')) }
           formDisabledCallback(value) { log.push(this.id+'-'+value) }
         });
         take();
         g.moveBefore(row, null);
         take();
         const container = row;
         container.remove();
         take();
         const other = document.createElement('form');
         other.id = 'other';
         other.append(container);
         take();
         document.body.append(other);
         take();",
    );
    assert_eq!(
        log,
        "a-attr a-in a-f a-true b-in b-f b-true\na-move a-g b-move b-g b-false\n\
         a-out a-none b-out b-none\na-other b-other\na-in b-in"
    );
}

#[test]
fn a_custom_field_tracks_its_actual_owner_through_id_changes() {
    let mut page = Page::new(
        "<div><form id=f title=first></form></div><form id=f title=second></form>\
         <my-item form=f id=field></my-item>",
        &[],
    );
    let log = page.run(
        "customElements.define('my-item', class extends HTMLElement {
           static formAssociated = true;
           formAssociatedCallback(form) { console.log(form?.title || 'none'); }
         });
         const [first, second] = document.forms;
         first.parentElement.remove();
         second.id = 'g';
         field.setAttribute('form','g');
         field.setAttribute('form','g');
         const mask = document.createElement('span');
         mask.id = 'g';
         second.before(mask);
         mask.remove();
         field.removeAttribute('form');
         second.id = 'f';",
    );
    assert_eq!(log, "first\nsecond\nnone\nsecond\nnone\nsecond\nnone");
}

#[test]
fn only_effective_disabled_changes_reach_custom_fields() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "let made = 0;
         customElements.define('my-item', class extends HTMLElement {
           static formAssociated = true;
           constructor() { super(); ++made; }
           formDisabledCallback(disabled) { console.log(this.id, disabled) }
         });
         const box = document.createElement('fieldset'), t = document.createElement('template');
         t.innerHTML = '<my-item id=cloned></my-item>';
         console.log(made);
         box.innerHTML = '<legend><my-item id=inside></my-item></legend><fieldset><my-item id=outside></my-item></fieldset>';
         console.log(made);
         const legend = box.firstChild, outer = box.lastChild.firstChild;
         box.disabled = true;
         outer.toggleAttribute('disabled', true);
         outer.toggleAttribute('disabled', false);
         box.prepend(document.createElement('legend'));
         box.moveBefore(legend, box.firstChild);
         outer.remove();
         box.lastChild.append(outer);
         box.append(t.content.cloneNode(true));
         document.body.append(box);
         box.disabled = false;
         outer.setAttribute('disabled', '');
         outer.removeAttribute('disabled');",
    );
    assert_eq!(
        log,
        "0\n2\noutside true\ninside true\ninside false\noutside false\noutside true\ncloned true\n\
         outside false\ncloned false\noutside true\noutside false"
    );
}

#[test]
fn form_callbacks_are_read_once_and_kept_alive_with_the_definition() {
    let mut page = Page::new("<form id=f></form>", &[]);
    let log = page.run(
        "class Plain extends HTMLElement { get formDisabledCallback() { throw Error('unrelated') } }
         customElements.define('my-plain', Plain);
         class Bad extends HTMLElement { static formAssociated = true; formAssociatedCallback() {} }
         Bad.prototype.formResetCallback = 1;
         try { customElements.define('my-bad', Bad) } catch (e) { console.log(e.name) }
         class Field extends HTMLElement {
           static formAssociated = true;
           get formAssociatedCallback() { console.log('owner'); return f => console.log(f?.id) }
           get formResetCallback() { console.log('reset') }
           get formDisabledCallback() { console.log('disabled'); return flag => console.log(flag) }
           get formStateRestoreCallback() { console.log('restore') }
         }
         customElements.define('my-item', Field);
         delete Field.prototype.formAssociatedCallback;
         delete Field.prototype.formDisabledCallback;",
    );
    assert_eq!(log, "TypeError\nowner\nreset\ndisabled\nrestore");
    page.vm.collect_garbage();
    let log = page.run(
        "const ref = (() => {
            const x = new Field();
            f.append(x);
            x.toggleAttribute('disabled');
            x.remove();
            return new WeakRef(x);
         })();",
    );
    assert_eq!(log, "f\ntrue\nundefined");
    page.vm.collect_garbage();
    assert_eq!(page.eval("ref.deref()"), "undefined");
}

#[test]
fn forms_ignore_unassociated_elements_and_failed_upgrades() {
    let mut page = Page::new("<form id=f><x-plain></x-plain><x-broken></x-broken></form>", &[]);
    page.run(
        "class Plain extends HTMLElement {}
         customElements.define('x-plain', Plain);
         const plain = f.firstChild.attachInternals();
         let broken;
         customElements.define('x-broken', class extends HTMLElement {
            static formAssociated = true;
            constructor() {
              super();
              broken = this.attachInternals();
              throw new Error('upgrade failed');
            }
         })",
    );
    let log = page.run(
        "console.log(f.elements.length);
         for (const i of [plain, broken]) {
           for (const get of [() => i.form, () => i.labels, () => i.setFormValue('no')]) {
             try { get() } catch (e) { console.log(e.name) }
           }
         }",
    );
    assert_eq!(log, format!("0{}", "\nNotSupportedError".repeat(6)));
}

#[test]
fn a_custom_control_can_be_labeled_and_receive_one_forwarded_click() {
    let mut page = fields(
        "<form id=f><label for=field id=explicit>Amount</label>\
         <label id=wrap><span><my-field id=field></my-field></span></label></form>",
    );
    let log = page.run(
        "const field = document.getElementById('field'), labels = field.i.labels;
         console.log(labels === field.i.labels, labels.length, explicit.form === f, wrap.control === field);
         const root = field.attachShadow({mode:'open', delegatesFocus:true});
         root.innerHTML = '<input>';
         let clicks = 0;
         field.onclick = () => clicks++;
         explicit.click();
         console.log(clicks, document.activeElement === field, root.activeElement === root.firstChild);
         field.blur();
         field.setAttribute('disabled', '');
         wrap.click();
         console.log(clicks, document.activeElement === document.body);
         field.id = 'renamed';
         console.log(labels.length, labels[0] === wrap);
         f.append(field);
         console.log(labels.length, wrap.control);",
    );
    assert_eq!(log, "true 2 true true\n1 true true\n1 true\n1 true\n0 null");
}

#[test]
fn scalar_values_follow_the_current_name_and_disabled_state() {
    let mut page = fields(
        "<form id=f><fieldset disabled id=fs><legend><my-field name=a id=inside></my-field></legend>\
         <my-field name=b id=outside tabindex=0></my-field></fieldset></form>",
    );
    let log = page.run(
        "inside.i.setFormValue(0);
         outside.i.setFormValue('two');
         outside.focus();
         console.log(inside.matches(':enabled'), outside.matches(':disabled'), document.activeElement === outside, query());
         fs.disabled = false;
         const extra = new Field();
         extra.i.setFormValue('third');
         f.append(extra);
         console.log(query());
         extra.setAttribute('name', 'c');
         inside.i.setFormValue(null);
         outside.setAttribute('name', 'beta');
         console.log(query());
         outside.setAttribute('disabled', '');
         extra.i.setFormValue(undefined);
         console.log(outside.matches(':disabled'), data().has('beta'), data().has('c'));",
    );
    assert_eq!(log, "true true false a=0\na=0&b=two\nbeta=two&c=third\ntrue false false");
}

#[test]
fn a_form_data_value_is_a_snapshot_in_place_even_without_a_name() {
    let mut page = fields(
        "<form id=f><input name=x value=before><my-field id=field></my-field>\
         <input name=x value=after></form>",
    );
    let log = page.run(
        "const list = new FormData(), file = new File(['abc'], 'test.txt', {type:'text/plain'});
         list.append('x', 'a');
         list.append('upload', file);
         list.append('x', 'b');
         field.i.setFormValue(list);
         list.set('x', 'wrong');
         list.delete('upload');
         const result = data();
         console.log([...result.keys()].join(), result.getAll('x').join(), result.get('upload') === file);
         field.setAttribute('name', 'single');
         field.i.setFormValue(file);
         const sent = data().get('single');
         console.log(sent === file, sent.name, sent.type, sent.size, data().has('upload'));
         sent.text().then(s => console.log(s));",
    );
    assert_eq!(log, "x,x,upload,x,x before,a,b,after true\ntrue test.txt text/plain 3 false\nabc");
}

#[test]
fn default_controls_follow_content_attributes_and_current_form_ownership() {
    let mut page = Page::new(
        "<input form=f id=before type=submit disabled><form id=f><button id=resetter type=reset></button>\
         <button id=plain type=button></button><button id=cmd commandfor=menu></button>\
         <button id=action command=toggle-popover></button><button id=send type=invalid>Send</button>\
         <input id=img type=image><input id=c type=checkbox checked><input id=r type=radio checked>\
         <select id=s><option id=one selected>1<option id=two>2</select></form>\
         <button id=lone></button><div id=host></div>",
        &[],
    );
    let log = page.run(
        "const defaults=(root=document)=>[...root.querySelectorAll(':default')].map(e=>e.id).join();
         console.log(CSS.supports('selector(:default)'),defaults());
         c.checked=false; r.checked=false; two.selected=true;
         console.log(defaults(),two.matches(':checked'));
         r.removeAttribute('checked'); c.removeAttribute('checked'); one.removeAttribute('selected');
         before.remove(); console.log(defaults(),cmd.willValidate,action.willValidate);
         const picker=document.createElement('button'); s.prepend(picker); f.prepend(s);
         console.log(defaults(),picker.type,picker.willValidate);
         picker.type='submit'; console.log(picker.matches(':default'),picker.willValidate);
         picker.remove(); send.type='reset'; console.log(defaults());
         const root=host.attachShadow({mode:'open'});
         root.innerHTML='<button form=f id=ext></button><form id=f><button id=inside></button></form>';
         console.log(defaults(root),defaults()); root.prepend(root.querySelector('form'));
         console.log(defaults(root),defaults());",
    );
    assert_eq!(
        log,
        "true before,c,r,one\nbefore,c,r,one true\nsend false false\nsend button false\ntrue true\nimg\next img\ninside img"
    );
}

#[test]
fn user_validity_follows_submission_but_not_validation_queries() {
    let mut page = fields(
        "<form id=f><input id=a required><textarea id=b></textarea><button id=go>Send</button>\
         <button id=clear type=reset>Clear</button><select id=s required><option value=''>Pick</select>\
         <my-field id=town></my-field></form><input id=note form=f required><input id=other required>",
    );
    let log = page.run(
        "const state=e=>e.matches(':user-invalid')?'i':e.matches(':user-valid')?'v':'-';
         const show=()=>console.log([a,b,s,note,other,f,go,clear,town].map(state).join(''));
         console.log(CSS.supports('selector(:user-valid)'),CSS.supports('selector(:user-invalid)'));
         town.i.setValidity({customError:true},'Verify');
         a.value=''; f.checkValidity(); note.reportValidity(); f.reportValidity(); show();
         const report=()=>{show(); a.removeEventListener('invalid',report)};
         a.addEventListener('invalid',report); f.requestSubmit(); show();
         a.value='corrected'; b.setCustomValidity('error'); note.disabled=true; show();
         note.disabled=false; console.log(state(note),state(note.cloneNode()));
         f.addEventListener('reset',e=>e.preventDefault(),{once:true});
         clear.click(); show(); f.reset(); show();
         f.onsubmit=e=>{e.preventDefault(); show()}; go.formNoValidate=true; go.click();",
    );
    assert_eq!(
        log,
        "true true\n---------\nivii-----\nivii-----\nvii------\ni -\nviii-----\n---------\niiii-----"
    );
}

#[test]
fn submitted_input_types_reveal_feedback_only_if_eligible() {
    let mut page = Page::new(
        "<form id=f><input id=q required><input id=send type=submit><input id=image type=image>\
         <input id=clear type=reset><input id=hidden type=hidden><button id=btn>OK</button></form>",
        &[],
    );
    let log = page.run(
        "f.onsubmit=e=>e.preventDefault();
         const touched=e=>e.matches(':user-valid,:user-invalid');
         for (const kind of ['text','search','email','tel','url','number','password','range','color',
                             'week','month','date','time','datetime-local','file','checkbox','radio']) {
            q.type=kind; send.click();
            if(!touched(q) || q.matches(':user-valid')!==q.validity.valid) console.log('missed',kind);
            if(!send.matches(':user-valid') || !image.matches(':user-valid')) console.log('submit',kind);
            if([clear,hidden,btn,f].some(touched)) console.log('extra',kind);
            clear.click(); if(touched(q)) console.log('reset',kind);
         }
         q.type='text'; q.value=''; q.readOnly=true; image.click();
         console.log(touched(q)); q.readOnly=false; console.log(q.matches(':user-invalid'));",
    );
    assert_eq!(log, "false\ntrue");
}

#[test]
fn range_slider_sanitizes_script_values_and_submitted_values_on_the_same_grid() {
    let mut page =
        Page::new("<form id=f><input type=range name=volume id=q value=5 max=10 step=2></form>", &[]);
    let log = page.run(
        "let events=0; q.oninput=q.onchange=()=>events++;
         const read=()=>console.log(q.value,new FormData(f).get('volume'),q.validity.stepMismatch);
         read(); q.value='0'; read(); q.valueAsNumber=10; read(); q.value='4'; read();
         q.min='0'; q.max='0.3'; q.step='0.1'; q.value='0.24999999999'; read(); q.value='0.25'; read();
         q.max='0.29'; read(); q.stepDown(); read();
         q.step='ANY'; q.value='-0'; read();
         q.value='0.000000000123'; console.log(q.valueAsNumber===1.23e-10);
         try { q.stepUp() } catch(e) { console.log(e.name) }
         q.min='3'; q.max='2'; q.value='bad'; read();
         q.min='bad'; q.max='bad'; q.step='0'; q.value='bad'; read(); console.log(events);",
    );
    assert_eq!(
        log,
        "5 5 false\n1 1 false\n9 9 false\n5 5 false\n0.2 0.2 false\n0.3 0.3 false\n0.2 0.2 false\n\
         0.1 0.1 false\n0 0 false\ntrue\nInvalidStateError\n3 3 false\n50 50 false\n0"
    );
}

#[test]
fn range_selectors_are_independent_of_other_constraint_failures() {
    let mut page = Page::new("<form id=f><input id=q required type=number min=2 step=2></form>", &[]);
    let log = page.run(
        "let events=0; q.oninvalid=()=>events++;
         const state = () => q.matches(':in-range') ? 'in' : q.matches(':out-of-range') ? 'out' : '-';
         console.log(CSS.supports('selector(:in-range)'), CSS.supports('selector(:out-of-range)'));
         console.log(state(), q.matches(':invalid'));
         q.value='3'; console.log(state(), q.validity.stepMismatch);
         q.value='2'; q.setCustomValidity('Reserved'); console.log(state(), q.matches(':invalid'));
         q.setCustomValidity(''); q.min='bad'; console.log(state());
         q.max='1'; console.log(state(), q.validity.rangeOverflow);
         q.removeAttribute('max'); q.removeAttribute('step');
         for (const [kind,min,below,above] of [
           ['date','2025-03-01','2025-02-28','2025-03-02'],
           ['month','2025-01','2024-12','2025-02'],
           ['week','2025-W01','2024-W52','2025-W02'],
           ['datetime-local','2025-03-01T00:00','2025-02-28T23:59','2025-03-01T00:01']
         ]) {
           q.type=kind; q.min=min; q.value=below; const first=state();
           q.value=above; const second=state(); q.min='invalid';
           console.log(first,second,state());
         }
         q.type='time'; q.min='22:00'; q.max='02:00';
         console.log(['22:00','01:00','02:00','12:00'].map(v=>{q.value=v;return state()}).join());
         q.type='text'; console.log(state());
         q.removeAttribute('min'); q.removeAttribute('max'); q.type='range'; q.value='300';
         console.log(q.value, state(), f.matches(':in-range,:out-of-range'), events);",
    );
    assert_eq!(
        log,
        "true true\nin true\nin true\nin true\n-\nout true\nout in -\nout in -\nout in -\nout in -\n\
         in,in,in,out\n-\n100 in false 0"
    );
}

#[test]
fn validity_checks_only_the_controls_in_the_group_and_tree() {
    let mut page = fields(
        "<table><form id=f><tr><td><input id=parsed required></td></tr></table></form>\
         <form id=g><input id=one type=radio name=city required></form>\
         <input id=two type=radio name=city form=g checked>\
         <input id=three type=radio name=city checked>\
         <my-field id=town form=g></my-field><div id=host></div>",
    );
    let log = page.run(
        "const g = document.getElementById('g'), town = document.getElementById('town');
         const root = host.attachShadow({mode:'open'});
         root.innerHTML='<form id=g></form><input type=radio name=city required form=g>';
         const shadowForm = root.querySelector('form');
         const valid = e => +e.matches(':valid');
         const check = () => console.log([f,g,one,two,three,shadowForm].map(valid).join(''));
         console.log(CSS.supports('selector(form:valid)'), CSS.supports('selector(:invalid)'));
         check();
         document.body.moveBefore(f,null); check();
         g.id = 'other'; check();
         two.setAttribute('form','other'); check();
         town.i.setValidity({badInput:true},'Error');
         town.setAttribute('form','other'); check();
         town.setAttribute('form','g'); check();
         const copy = town.cloneNode();
         console.log(copy.matches(':valid'), town.matches(':invalid'));
         root.append(town); root.querySelector('input').checked=true; check();
         town.i.setValidity({}); check();",
    );
    assert_eq!(log, "true true\n011110\n111110\n100110\n111110\n101110\n111110\ntrue true\n111110\n111111");
}

#[test]
fn validity_selectors_follow_custom_controls_and_owners_without_firing_events() {
    let mut page = fields(
        "<form id=f><fieldset id=group><my-field id=qty></my-field></fieldset>\
         <output id=total></output><button type=reset id=clear></button></form>\
         <form id=g></form><input required id=external form=g>",
    );
    let log = page.run(
        "const g = document.getElementById('g'), external = document.getElementById('external');
         let events = 0;
         document.addEventListener('invalid', () => events++, true);
         const state = el => el.matches(':valid') ? 'v' : el.matches(':invalid') ? 'i' : '-';
         const check = () => console.log([f, group, qty, g, external, total, clear].map(state).join(''));
         total.setCustomValidity('Ignored');
         clear.setCustomValidity('Ignored');
         check();
         qty.i.setValidity({badInput:true}, 'Quantity'); check();
         qty.setAttribute('form','g'); check();
         qty.setAttribute('readonly',''); check();
         qty.removeAttribute('readonly');
         group.disabled = true; check();
         group.disabled = false;
         g.id = 'other'; check();
         qty.i.setValidity({});
         external.value = 'ok'; check();
         console.log(events, document.querySelectorAll(':invalid').length);",
    );
    assert_eq!(log, "vvvii--\niiiii--\nviiii--\nvv-ii--\nvv-ii--\nviivi--\nvvvvv--\n0 0");
}

#[test]
fn validity_queries_share_constraints_and_leave_invalid_events_to_validation() {
    let mut page = Page::new("<form id=f><input id=q></form>", &[]);
    let log = page.run(
        r#"let calls = 0;
           f.addEventListener('invalid', () => ++calls, true);
           for (const [kind, min, bad, good] of [
             ['number','5','4','5'], ['date','2026-10-01','2026-09-30','2026-10-02'],
             ['week','2026-W02','2026-W01','2026-W03'], ['month','2025-02','2025-01','2025-02'],
             ['time','11:00','09:00','11:00'], ['datetime-local','2025-02-01T12:00','2025-02-01T11:00','2025-02-01T12:30'],
             ['email','','broken,a@b','a@b,c@d'], ['url','','no','https://example.com']
           ]) {
             q.type = kind; q.min = min; q.multiple = kind === 'email';
             q.value = bad;
             if (!q.matches(':invalid') || q.validity.valid || !f.matches(':invalid')) console.log('bad',kind);
             q.value = good;
             if (!q.matches(':valid') || !q.validity.valid || !f.matches(':valid')) console.log('good',kind);
           }
           q.min = '0'; q.type = 'range'; q.value = 'bad';
           console.log(q.matches(':valid'), q.value);
           q.type = 'number'; q.step = '2'; q.value = '3';
           console.log(q.matches(':invalid'), q.validity.stepMismatch);
           q.type = 'time'; q.min = '21:00'; q.max = '04:00'; q.value = '00:00';
           console.log(q.matches(':valid'));
           for (const type of ['text','search','password','tel']) {
             q.type = type; q.pattern = '[[a-z]&&[^x]]+'; q.value = 'x';
             const was = q.matches(':invalid');
             q.value = 'abc';
             console.log(was, q.matches(':valid'));
           }
           q.pattern = '['; console.log(q.matches(':valid'));
           q.type = 'email'; q.multiple = true; q.pattern = '.+@good'; q.value = 'a@good,b@bad';
           console.log(q.matches(':invalid'), calls);
           q.checkValidity();
           console.log(calls);"#,
    );
    assert_eq!(log, "true 50\ntrue true\ntrue\ntrue true\ntrue true\ntrue true\ntrue true\ntrue\ntrue 0\n1");
}

#[test]
fn pattern_checks_never_call_an_overridden_regular_expression() {
    let mut page = Page::new("<input id=q pattern='[0-9]+' value=123>", &[]);
    let log = page.run(
        "let calls=0;
         RegExp.prototype.exec = RegExp.prototype.test = function() { calls++; throw Error(); };
         window.RegExp = function() { calls++; throw Error(); };
         console.log(q.matches(':valid'), q.validity.valid);
         q.value='abc';
         console.log(q.matches(':invalid'), q.validity.patternMismatch);
         q.pattern = '(a+)+b';
         q.value='a'.repeat(80);
         console.log(q.matches(':invalid'), q.checkValidity(), calls);",
    );
    assert_eq!(log, "true true\ntrue true\ntrue false 0");
}

#[test]
fn disabled_and_excluded_controls_match_neither_validity_selector() {
    let mut page = Page::new(
        "<form id=f><fieldset id=box disabled><legend><input id=a required></legend>\
         <legend><input id=b required></legend></fieldset><input id=c readonly required>\
         <datalist><input required id=d></datalist><input type=file required id=file>\
         <input type=hidden id=hidden><button type=button id=btn></button></form>",
        &[],
    );
    let log = page.run(
        "const state = el => el.matches(':valid') ? 'v' : el.matches(':invalid') ? 'i' : '-';
         const report = () => console.log([a, b, c, d, file, box, f, btn, hidden].map(state).join(''));
         report(); box.insertBefore(b.parentElement, a.parentElement); report();
         b.value = 'ok'; file.disabled = true; report();
         const q = document.createElement('input');
         f.append(q);
         for (const kind of ['color','submit','image','reset','button','hidden']) {
            q.type = kind; q.setCustomValidity('Oops');
            console.log(kind, state(q), state(q.cloneNode()));
         }
         btn.type = 'submit'; btn.setCustomValidity('No');
         console.log(state(btn), state(f));",
    );
    assert_eq!(
        log,
        "i---iii--\n-i--iii--\n-v---vv--\ncolor i v\nsubmit i v\nimage i v\nreset - -\nbutton - -\nhidden - -\ni i"
    );
}

#[test]
fn replacing_the_first_legend_changes_validation_and_entries_before_focus_fixup() {
    let mut page = Page::new(
        "<form id=f><fieldset disabled id=box><span></span>\
         <legend id=first><input id=a name=a required></legend>\
         <legend id=second><input id=b name=b value=ok></legend></fieldset></form>",
        &[],
    );
    let log = page.run(
        "const show = () => console.log(a.willValidate, b.willValidate, f.checkValidity(),
                                         new URLSearchParams(new FormData(f)).toString());
         a.onblur = () => console.log('blur', a.matches(':disabled'));
         a.focus(); show();
         box.insertBefore(second, first);
         show();
         console.log(document.activeElement === a);",
    );
    assert_eq!(log, "true false false a=\nfalse true true b=ok\ntrue\nblur true");
    assert_eq!(page.eval("document.activeElement === document.body"), "true");
    let log = page.run(
        "box.append(second); show();
         a.focus();
         const temporary = document.createElement('legend');
         box.prepend(temporary); temporary.remove();",
    );
    assert_eq!(log, "true false false a=");
    assert_eq!(page.eval("document.activeElement === a"), "true");
}

#[test]
fn an_inner_legend_does_not_shield_a_focused_input_from_an_outer_disabled_fieldset() {
    let mut page = Page::new(
        "<form id=f></form><fieldset id=outer><legend>Account</legend>\
         <fieldset disabled><legend><input form=f id=q name=q required></legend></fieldset></fieldset>",
        &[],
    );
    let log = page.run(
        "const show = () => console.log(q.willValidate, f.checkValidity(), new FormData(f).has('q'));
         q.focus(); show();
         outer.disabled = true; show();
         console.log(document.activeElement === q);",
    );
    assert_eq!(log, "true false true\nfalse true false\ntrue");
    assert_eq!(page.eval("document.activeElement === document.body"), "true");
    assert_eq!(page.run("outer.disabled = false; show()"), "true false true");
}

#[test]
fn reset_callbacks_see_the_restored_controls_and_can_restore_submission_values() {
    let mut page = Page::new(
        "<my-item id=first form=f disabled></my-item><form id=f><my-item id=part name=qty></my-item>\
         <input value=one id=units><output id=total><span>10</span></output></form>",
        &[],
    );
    let log = page.run(
        "customElements.define('my-item', class extends HTMLElement {
           static formAssociated = true;
           constructor() { super(); this.i = this.attachInternals(); this.i.setFormValue('4') }
           formResetCallback() {
             console.log(this.id, units.value, total.value);
             this.i.setFormValue('1');
           }
         });
         const report = () => console.log(new FormData(f).get('qty'), units.value, total.value);
         units.value = 'four';
         total.value = '40';
         f.addEventListener('reset', e => e.preventDefault(), {once:true});
         f.reset(); report();
         f.reset(); report();
         total.textContent = '12';
         console.log(total.defaultValue);",
    );
    assert_eq!(log, "4 four 40\nfirst one 10\npart one 10\n1 one 10\n12");
}

#[test]
fn output_default_follows_descendants_until_a_value_is_set() {
    let mut page = Page::new("<form id=f><output id=total><b>1</b>2</output></form>", &[]);
    let log = page.run(
        "const show = () => console.log(total.value, total.defaultValue);
         show(); total.firstChild.textContent = '3'; show();
         total.defaultValue = '7'; show();
         total.value = '<b>9</b>'; show();
         total.textContent = '8'; show();
         total.defaultValue = '5'; show();
         console.log(total.cloneNode(true).defaultValue, total.cloneNode().defaultValue === '');
         f.reset(); show();
         total.innerHTML = '<span>99</span>'; show();",
    );
    assert_eq!(log, "12 12\n32 32\n7 7\n<b>9</b> 7\n8 7\n8 5\n8 true\n5 5\n99 99");
}

#[test]
fn reset_activation_delivers_custom_callbacks_at_the_next_microtask() {
    let mut page = Page::new(
        "<form id=f><my-item></my-item><input id=clear type=reset><button id=cancel type=reset>Reset</button></form>",
        &[],
    );
    let log = page.run(
        "customElements.define('my-item', class extends HTMLElement {
           static formAssociated = true;
           formResetCallback() { console.log('reset') }
         });
         clear.click(); console.log('input');
         queueMicrotask(() => console.log('between'));
         cancel.click(); console.log('button');
         Promise.resolve().then(() => console.log('end'));",
    );
    // Both activations enqueue reactions on the same backup element queue.
    assert_eq!(log, "input\nbutton\nreset\nreset\nbetween\nend");
}

#[test]
fn canceling_reset_input_activation_does_not_undo_a_nested_method_reset() {
    let mut page = Page::new("<form id=f><input id=q value=old><input id=clear type=reset></form>", &[]);
    let log = page.run(
        "q.value = 'draft';
         let calls = 0;
         f.onreset = e => {
           console.log(++calls, q.value);
           if (calls === 1) {
             e.preventDefault();
             q.defaultValue = 'saved';
             f.reset();
             console.log('after', q.value);
           } else if (calls === 2) {
             f.reset();
           }
         };
         clear.click();
         q.defaultValue = 'latest';
         console.log(calls, q.value);",
    );
    assert_eq!(log, "1 draft\n2 draft\nafter saved\n2 latest");
}

#[test]
fn reset_button_activation_does_not_unlock_the_surrounding_method() {
    let mut page = Page::new(
        "<button type=reset form=f id=clear>Reset</button><form id=f><textarea id=q>old</textarea></form>",
        &[],
    );
    let log = page.run(
        "q.value = 'draft';
         let calls = 0;
         f.onreset = e => {
           console.log(++calls, q.value);
           if (calls === 1) {
             clear.click();
             f.reset();
             console.log('after', calls, q.value);
             e.preventDefault();
           } else if (calls === 2) {
             q.defaultValue = 'saved';
             f.reset();
           }
         };
         f.reset();
         q.value = 'changed';
         f.reset();
         console.log(calls, q.value);",
    );
    assert_eq!(log, "1 draft\n2 draft\nafter 2 saved\n3 changed\n3 saved");
}

#[test]
fn nested_reset_uses_the_owners_and_defaults_left_by_its_listeners() {
    let mut page = Page::new(
        "<form id=f><input id=a value=one><button type=reset id=clear>Clear</button></form>\
         <form id=g><input id=b value=two></form>",
        &[],
    );
    let log = page.run(
        "a.value = 'draft-a'; b.value = 'draft-b';
         let calls = 0;
         f.onreset = e => {
           if (++calls === 1) {
             e.preventDefault();
             clear.click();
           } else {
             a.setAttribute('form', 'g');
             b.setAttribute('form', 'f');
             b.defaultValue = 'updated';
             console.log(a.value, b.value);
           }
         };
         f.reset();
         console.log(a.value, b.value);
         a.defaultValue = 'later-a'; b.defaultValue = 'later-b';
         console.log(a.value, b.value);",
    );
    assert_eq!(log, "draft-a draft-b\ndraft-a updated\ndraft-a later-b");
}

#[test]
fn a_submit_handler_can_reset_the_form_without_recursively_resetting() {
    let mut page = fields("<form id=f><my-field id=field></my-field><input id=q value=first></form>");
    let log = page.run(
        "q.value = 'second';
         let calls = 0;
         f.onreset = () => { if (++calls === 1) f.reset() };
         f.onsubmit = e => { e.preventDefault(); f.reset() };
         f.requestSubmit();
         console.log(q.value, calls);",
    );
    assert_eq!(log, "first 1");
}

#[test]
fn validity_flags_and_messages_follow_a_custom_field() {
    let mut page = fields("<form id=f><fieldset id=fs><my-field id=field></my-field></fieldset></form>");
    let log = page.run(
        "const i = field.i, state = i.validity;
         i.setValidity({badInput:true, valueMissing:true}, 'Bad\\r\\naddress\\rhere');
         console.log(i.willValidate, state === i.validity, state.valid, state.badInput, state.valueMissing,
                     state.customError, JSON.stringify(i.validationMessage));
         fs.disabled = true;
         console.log(i.willValidate, i.validationMessage === '', state.valid, f.checkValidity());
         fs.disabled = false;
         field.setAttribute('readonly', '');
         console.log(i.willValidate, i.checkValidity());
         field.removeAttribute('readonly');
         console.log(i.willValidate, f.checkValidity(), i.validationMessage.length);
         i.setValidity({customError:true}, 'Check this');
         console.log(state.badInput, state.valueMissing, state.customError);
         i.setValidity({}, 'unused');
         console.log(state.valid, i.validationMessage === '', f.checkValidity());
         document.createElement('datalist').append(field);
         console.log(i.willValidate);",
    );
    assert_eq!(
        log,
        "true true false true true false \"Bad\\naddress\\nhere\"\nfalse true false true\nfalse true\n\
         true false 16\nfalse false true\ntrue true true\nfalse"
    );
}

#[test]
fn validation_errors_leave_the_previous_message_and_flags_intact() {
    let mut page = fields("<form><my-field id=field></my-field><input id=other></form>");
    let log = page.run(
        "const i = field.i, flags = {valueMissing:true};
         const child = field.attachShadow({mode:'closed'}).appendChild(document.createElement('div'));
         const input = child.attachShadow({mode:'closed'}).appendChild(document.createElement('input'));
         i.setValidity(flags, 'First', field);
         i.setValidity(flags, 'Second', input);
         for (const args of [[flags], [flags, ''], [{}, 'x', other], [flags, 'x', document]]) {
           try { i.setValidity(...args) } catch (e) { console.log(e.name) }
         }
         console.log(i.validationMessage, i.validity.valueMissing);
         class Plain extends HTMLElement {}
         customElements.define('x-plain', Plain);
         const p = new Plain().attachInternals();
         const attempts = [() => p.validity, () => p.validationMessage, () => p.willValidate,
           () => p.setValidity({}), () => p.checkValidity(), () => p.reportValidity()];
         console.log(attempts.every(get => {
           try { get() } catch (e) { return e.name === 'NotSupportedError' }
         }));",
    );
    assert_eq!(log, "TypeError\nTypeError\nNotFoundError\nTypeError\nSecond true\ntrue");
}

#[test]
fn replacing_a_validation_anchor_releases_it_and_never_focuses_a_moved_editor() {
    let mut page = fields("<form><my-field id=field tabindex=0></my-field></form>");
    let log = page.run(
        "const anchor = (() => {
            const editor = field.appendChild(document.createElement('input'));
            field.i.setValidity({badInput:true}, 'Fix', editor);
            document.body.append(editor);
            field.i.reportValidity();
            console.log(document.activeElement === field);
            editor.remove();
            return new WeakRef(editor);
         })();",
    );
    assert_eq!(log, "true");
    page.vm.collect_garbage();
    assert_eq!(page.run("console.log(!!anchor.deref()); field.i.setValidity({})"), "true");
    page.vm.collect_garbage();
    assert_eq!(page.eval("anchor.deref()"), "undefined");
}

#[test]
fn invalid_custom_fields_block_submission_even_when_reporting_is_canceled() {
    let mut page = fields(
        "<form id=f><button id=save>Save</button><button id=skip formnovalidate>Skip</button></form>\
         <my-field id=field form=f tabindex=0></my-field>",
    );
    let log = page.run(
        "let invalid = 0, submitted = 0;
         field.addEventListener('invalid', e => {
           if (e.target === field && !e.bubbles && e.cancelable) invalid++;
           e.preventDefault();
         });
         f.onsubmit = e => { e.preventDefault(); submitted++ };
         field.i.setValidity({patternMismatch:true}, 'Fix');
         save.focus();
         console.log(field.i.checkValidity(), field.i.reportValidity(), f.checkValidity(), f.reportValidity());
         save.click();
         f.requestSubmit();
         console.log(invalid, submitted, document.activeElement === save);
         skip.click();
         console.log(invalid, submitted, field.i.validity.valid);
         field.i.setValidity({});
         save.click();
         console.log(invalid, submitted);",
    );
    assert_eq!(log, "false false false false\n6 0 true\n6 1 false\n6 2");
}

#[test]
fn internals_keep_their_owner_and_accessibility_defaults() {
    let mut page = fields("<form><my-field id=field name=value></my-field></form>");
    let log = page.run(
        "const root = field.attachShadow({mode:'closed'}), internals = field.i;
         internals.ariaLabel = 'Amount';
         internals.setFormValue('5');
         console.log(internals.ariaLabel, internals.shadowRoot === root, field.shadowRoot, query());",
    );
    assert_eq!(log, "Amount true null value=5");
}

#[test]
fn submission_files_live_with_their_field_and_do_not_leak_to_clones() {
    let mut page = fields("<form id=f><my-field name=file id=field></my-field></form>");
    let log = page.run(
        "function put(control, multiple) {
           const file = new File(['keep'], 'kept.txt');
           const entries = new FormData();
           entries.append('file', file);
           control.i.setFormValue(multiple ? entries : file);
           return new WeakRef(file);
         }
         const old = put(field, false), live = put(field, true), discarded = put(new Field(), true);
         const single = new Field(), saved = put(single, false);
         const copy = field.cloneNode();
         copy.removeAttribute('id');
         f.append(copy);",
    );
    assert_eq!(log, "");
    page.vm.collect_garbage();
    let log = page.run(
        "console.log(old.deref(), discarded.deref(), live.deref()?.name, data().getAll('file').length);
         console.log(saved.deref()?.name);
         single.i.setFormValue('replaced');
         field.i.setFormValue(null);",
    );
    assert_eq!(log, "undefined undefined kept.txt 1\nkept.txt");
    page.vm.collect_garbage();
    assert_eq!(page.eval("!live.deref() && !saved.deref()"), "true");
}
