//! Interactive constraint validation and changes made by invalid listeners.

mod common;
use common::Page;

#[test]
fn removing_the_focused_field_reports_the_next_unhandled_failure_after_all_events() {
    let mut page = Page::new(
        "<input id=first form=f required><form id=f><input id=skip required>\
         <input id=fixed required><input id=next required><input id=last required></form>",
        &[],
    );
    let log = page.run(
        "const form = document.forms[0], fields = Array.from(form.elements);
         fields[0].focus();
         for (const field of fields) {
           field.addEventListener('invalid', e => {
             console.log(field.id, e.bubbles, e.cancelable);
             if (field === fields[0]) { field.remove(); fields[2].value = 'ok'; }
             if (field === fields[1]) e.preventDefault();
           });
           field.addEventListener('focus', () => console.log('focus', field.id));
         }
         console.log(form.reportValidity(), document.activeElement.id);",
    );
    assert_eq!(
        log,
        "first false true\nskip false true\nfixed false true\nnext false true\nlast false true\n\
         focus next\nfalse next"
    );
}

#[test]
fn blur_removing_the_reporting_target_leaves_the_next_failure_focusable() {
    let mut page = Page::new("<form><input><input required><input required></form>", &[]);
    let log = page.run(
        "const f = document.forms[0], [start, first, next] = Array.from(f.elements);
         start.focus();
         start.onblur = () => first.remove();
         console.log(f.reportValidity(), first.isConnected, document.activeElement === next);",
    );
    assert_eq!(log, "false false true");
}

#[test]
fn validation_respects_listener_focus_and_rechecks_form_ownership() {
    let mut page =
        Page::new("<form><input required><input required><input required></form><form id=other></form>", &[]);
    let log = page.run(
        "const f = document.forms[0], [a,b,c] = Array.from(f.elements);
         a.oninvalid = () => { a.setAttribute('form', 'other'); c.focus(); };
         console.log(f.reportValidity(), document.activeElement === c);
         c.blur();
         a.removeAttribute('form');
         a.oninvalid = () => a.setAttribute('form', 'other');
         console.log(f.checkValidity(), document.activeElement === document.body);
         a.removeAttribute('form');
         console.log(f.reportValidity(), document.activeElement === b);",
    );
    assert_eq!(log, "false true\nfalse true\nfalse true");
}

#[test]
fn readonly_inputs_keep_errors_but_do_not_block_submission() {
    let mut page = Page::new("<form><input readonly><button readonly>Save</button></form>", &[]);
    let log = page.run(
        "const f = document.forms[0], input = f[0], button = f[1];
         let invalid = 0, submits = 0;
         input.addEventListener('invalid', () => invalid++);
         f.onsubmit = e => { e.preventDefault(); submits++; };
         input.setCustomValidity('Review');
         for (const type of ['file', 'color', 'submit', 'checkbox', 'radio', 'range', 'image']) {
           input.type = type;
           if (input.willValidate || !input.validity.customError || input.validationMessage ||
               !input.reportValidity() || !f.checkValidity()) console.log(type);
         }
         console.log(invalid, button.willValidate);
         input.type = 'checkbox';
         f.requestSubmit();
         input.readOnly = false;
         f.requestSubmit();
         console.log(submits, invalid, input.validationMessage);
         input.readOnly = true;
         f.requestSubmit();
         console.log(submits, invalid);",
    );
    assert_eq!(log, "0 true\n1 1 Review\n2 1");
}

#[test]
fn custom_messages_override_native_errors_without_masking_validity_flags() {
    let mut page = Page::new("<form><input type=email required></form>", &[]);
    let log = page.run(
        "const field = document.forms[0][0], state = field.validity;
         field.setCustomValidity('Enter\\r\\nyour\\remail');
         console.log(state.valueMissing, state.customError,
                     field.validationMessage === 'Enter\\nyour\\nemail');
         field.value = 'bad';
         field.oninvalid = () => field.setCustomValidity('Use your work email');
         console.log(field.reportValidity(), state.typeMismatch, field.validationMessage);
         field.setCustomValidity('');
         console.log(state.customError, state.typeMismatch, field.validationMessage.length > 0);
         field.value = 'a@example.org';
         console.log(state.valid, field.validationMessage === '');",
    );
    assert_eq!(log, "true true true\nfalse true Use your work email\nfalse true true\ntrue true");
}

#[test]
fn controls_know_what_belongs_to_them() {
    let mut page = Page::new(
        "<form id=''><input id=none form=''></form><form id=a></form><input id=b form=a>
         <input id=alone type=radio required><input id=group type=radio name=g required>
         <label id=l><button id=in></button><input id=secret type=hidden></label><label id=e for=''>x</label>
         <progress id=p max=42></progress><input id=c><textarea id=t></textarea>",
        &[],
    );
    let log = page.run(
        "console.log(none.form, b.form === a, document.getElementById(''), e.control);
         a.removeAttribute('id'); const form = document.forms[1];
         form.setAttributeNS('urn:x', 'id', 'a'); console.log(b.form, document.getElementById('a'));
         console.log(alone.validity.valueMissing, group.validity.valueMissing);
         let clicks = 0; document.getElementById('in').onclick = () => clicks++;
         secret.click(); console.log(clicks);
         p.max = 0; p.max = -1; console.log(p.max, p.getAttribute('max')); p.max = 10; console.log(p.max);",
    );
    assert_eq!(log, "null true null null\nnull null\nfalse true\n1\n42 42\n10");
    let log = page.run(
        "secret.required = true; const says = () => secret.matches(':required') + ' ' + secret.matches(':optional');
         console.log(says()); secret.type = 'text'; console.log(says());",
    );
    assert_eq!(log, "false false\ntrue false");
}

#[test]
fn autocomplete_only_tells_what_makes_sense() {
    let mut page = Page::new("<input id=i><input id=hidden type=hidden>", &[]);
    for (value, expected) in [
        (" ON\\t", "on"),
        ("foobar", ""),
        ("foo off", ""),
        ("  section-FOO  bday", "section-foo bday"),
        ("billing  work  email", "billing work email"),
        ("work name", ""),
        ("foo section-foo billing name", ""),
        ("webauthn", "webauthn"),
        ("section-a shipping work tel webauthn", "section-a shipping work tel webauthn"),
        ("on webauthn", ""),
    ] {
        let log = page.run(&format!("i.autocomplete = '{value}'; console.log('[' + i.autocomplete + ']')"));
        assert_eq!(log, format!("[{expected}]"), "{value}");
    }
    let log = page.run(
        "console.log(['on', 'name'].map(v => { hidden.autocomplete = v; return `[${hidden.autocomplete}]` }).join())",
    );
    assert_eq!(log, "[],[name]");
}
