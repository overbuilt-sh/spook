//! Nodes, events and the objects around them.

mod common;
use common::Page;

fn page(body: &str) -> Page {
    Page::new(&format!("<!doctype html><title>t</title><body>{body}"), &[])
}

#[test]
fn lists_of_nodes_have_them_by_index_and_nobody_can_change_that() {
    let mut page = page("<div id=box><i></i><i></i><i></i></div>");
    let script = "(() => {
        'use strict';
        const out = [], fails = f => { try { f(); return false } catch (e) { return e.name } };
        for (const list of [box.querySelectorAll('i'), box.childNodes]) {
            const [first, second] = box.children;
            const {value, ...flags} = Object.getOwnPropertyDescriptor(list, 1);
            out.push(list[1] === second, value === second, Object.values(flags), list[3] === undefined,
                     Reflect.ownKeys(list), 2 in list, 3 in list, [].indexOf.call(list, second));
            out.push(fails(() => { list[0] = 1 }), fails(() => { list[3] = 1 }), fails(() => { delete list[0] }),
                     fails(() => Object.defineProperty(list, 0, {value: 1})), delete list[7], list[0] === first);
            list.name = 'own';
            out.push(list.name, list.length, [...list].length);
            Object.defineProperty(list, 'length', {get: () => 1, configurable: true});
            out.push(list.length, [].indexOf.call(list, second), list[1] === second);
            delete list.length;
            Object.setPrototypeOf(list, {get length() { return 2 }});
            out.push(list.length, [].indexOf.call(list, second), list[2] === box.children[2]);
        }
        return out.join();
    })()";
    let one = "true,true,false,true,true,true,0,1,2,true,false,1,\
               TypeError,TypeError,TypeError,TypeError,true,true,own,3,3,1,-1,true,2,1,true";
    assert_eq!(page.eval(script), format!("{one},{one}"));
    // They stay in the list, though nothing else has them.
    page.run("kept = box.querySelectorAll('i'); kept[1].mark = 'still here'; box.remove()");
    page.vm.collect_garbage();
    assert_eq!(page.eval("kept[1].mark + kept.length"), "still here3");
}

#[test]
fn lists_of_nodes_that_change_while_they_are_read() {
    let mut page = page("<div id=box><i id=a></i><i id=b></i><i id=c></i></div>");
    let script = "(() => {
        const live = box.childNodes, still = box.querySelectorAll('i'), out = [];
        for (let i = 0; i < live.length; i++) { out.push(live[i].id); if (i == 0) live[1].remove() }
        for (let i = 0; i < still.length; i++) { out.push(still[i].id); still[i].remove() }
        out.push(live.length, live[0] === undefined);
        // What is beyond the end can come from the prototype.
        Object.setPrototypeOf(still, { get 5() { return this === still }, length: 9 });
        out.push(still[5], still[6] === undefined, 5 in still, [].indexOf.call(still, true), still[2].id);
        return out.join();
    })()";
    assert_eq!(page.eval(script), "a,c,a,b,c,0,true,true,true,true,5,c");
}

#[test]
fn interactive_label_descendants_do_not_click_the_first_control() {
    let mut page = page("<label id=wrap><button id=first>First</button></label>");
    let log = page.run(
        "let forwarded = 0;
         first.onclick = () => forwarded++;
         for (const tag of ['details','embed','iframe','select','textarea','img']) {
             const child = document.createElement(tag);
             if (tag === 'img') child.setAttribute('usemap', '');
             const text = document.createElement('span');
             child.append(text);
             wrap.append(child);
             let clicks = 0;
             child.onclick = () => clicks++;
             child.click();
             text.click();
             console.log(tag, clicks, forwarded);
             child.remove();
         }
         const image = document.createElement('img');
         wrap.append(image);
         image.click();
         console.log(forwarded);",
    );
    assert_eq!(log, "details 2 0\nembed 2 0\niframe 2 0\nselect 2 0\ntextarea 2 0\nimg 2 0\n1");
}

#[test]
fn buttons_open_popovers_that_they_are_or_whose_label_they_show() {
    let mut page = page(
        "<button popovertarget=p><label id=l>text</label></button><div id=p popover></div>
         <button id=own popover popovertarget=own style='display:inline'>own</button>",
    );
    let log = page.run(
        "const is = e => e.matches(':popover-open');
         l.click(); console.log(is(p)); l.click(); console.log(is(p));
         own.click(); console.log(is(own)); own.click(); console.log(is(own));",
    );
    assert_eq!(log, "true\nfalse\ntrue\nfalse");
}

#[test]
fn clicks_in_a_popover_do_not_reach_the_button_around_it() {
    // The popover of the button has the name of the element around the tree, too.
    let mut page = page("<div id=p></div>");
    let log = page.run(
        "const root = p.attachShadow({mode:'open'});
         root.innerHTML = '<button popovertarget=p><div id=p popover><span>text</span></div></button>';
         const [button, popover, span] = ['button', 'div', 'span'].map(name => root.querySelector(name));
         for (const node of [button, span, popover, button]) {
             node.click(); console.log(popover.matches(':popover-open'));
         }",
    );
    assert_eq!(log, "true\ntrue\ntrue\nfalse");
}

#[test]
fn buttons_that_reset_or_submit_a_form_open_no_popover() {
    let mut page = page(
        "<div id=p popover></div><form id=f><input type=reset popovertarget=p>
         <button type=reset popovertarget=p></button><input type=button popovertarget=p></form>
         <input type=reset form=f popovertarget=p><input type=reset popovertarget=p>",
    );
    let log = page.run(
        "let resets = 0; f.onreset = () => resets++;
         for (const button of document.querySelectorAll('input, button')) {
             button.click(); console.log(resets, p.matches(':popover-open'));
             if (p.matches(':popover-open')) p.hidePopover();
         }",
    );
    assert_eq!(log, "1 false\n2 false\n2 true\n3 false\n3 true");
}

#[test]
fn label_click_uses_the_original_path_and_the_current_association() {
    let mut page = page("<div id=host></div>");
    let log = page.run(
        "const root = host.attachShadow({mode:'closed'});
         root.innerHTML = '<label for=a><details><span>More</span></details></label>' +
             '<input type=checkbox id=a><input type=checkbox id=b>';
         const label = root.querySelector('label'), text = root.querySelector('span');
         const [a,b] = root.querySelectorAll('input');
         const show = () => console.log(a.checked, b.checked);
         text.onclick = () => { label.append(text); label.htmlFor = 'b' };
         text.click(); show();
         label.htmlFor = 'a';
         text.click(); show();
         label.onclick = e => { label.htmlFor = 'a'; e.preventDefault() };
         text.click(); show();",
    );
    assert_eq!(log, "false false\nfalse true\nfalse true");
}

fn check(body: &str, cases: &[(&str, &str)]) {
    let mut page = page(body);
    for (expression, expected) in cases {
        assert_eq!(page.eval(expression), *expected, "{expression}");
    }
}

#[test]
fn named_form_properties_follow_tree_order_and_ownership() {
    let mut page = Page::new(
        "<input form=f id=a type=hidden name=address>\
         <form id=f><img name=address id=icon><input id=b name=address>\
         <input id=c name=matches><input id=d name=submit form=g></form>\
         <form id=g></form><div id=host></div>",
        &[],
    );
    let log = page.run(
        "const form = document.forms[0], other = document.forms[1];
         host.attachShadow({mode:'open'}).innerHTML='<input name=address form=f>';
         const order=()=>console.log(form.address.length,form.address[0].id,form.address[1].id);
         order(); form.append(a); order();
         console.log(form.matches===c, typeof form.submit, other.submit===d);
         c.name='area'; console.log(typeof form.matches,form.area===c);
         a.name='street'; console.log(form.address===b,form.street===a);
         b.setAttribute('form','g'); console.log(form.address===icon,other.address===b);
         icon.remove(); c.remove(); console.log(form.address,form.matches(':valid'));",
    );
    assert_eq!(log, "2 a b\n2 b a\ntrue function true\nobject true\ntrue true\ntrue true\nundefined true");
}

#[test]
fn form_past_names_follow_single_lookups_and_expire_on_owner_change() {
    let mut page = page("<form id=f><input name=email id=first><input name=other></form><form id=g></form>");
    let log = page.run(
        "const form = document.forms[0], a = form.email, b = form[1];
         console.log(form.first === a);
         a.name = 'new'; a.id = 'changed'; b.name = 'email';
         console.log(form.first === a, form.other, form.email === b);
         b.name = 'new';
         console.log(form.email === b, form.elements.namedItem('email'), form.new.length);
         a.name = 'x'; b.name = 'y';
         console.log(form.new);
         b.setAttribute('form', 'g'); b.removeAttribute('form');
         a.remove(); form.append(a);
         console.log(form.first, form.email);",
    );
    assert_eq!(log, "true\ntrue undefined true\ntrue null 2\nundefined\nundefined undefined");
}

#[test]
fn form_names_interleave_images_controls_and_aliases_in_tree_order() {
    let mut page = page(
        "<input form=f id=outside name=shared><form id=f>\
         <img id=logo name=shared><input name=one id=two>\
         <input type=image id=skip><input name=submit id=''><input name=0></form>",
    );
    let log = page.run(
        "const form = document.forms[0], keys = () => Object.getOwnPropertyNames(form).join(',');
         console.log(keys());
         const field = form.one;
         console.log(form.two === field);
         field.id = 'current'; field.name = 'email';
         console.log(keys());
         form.prepend(field);
         console.log(keys());
         console.log(Object.keys(form).join(','));",
    );
    assert_eq!(
        log,
        "0,1,2,3,outside,shared,logo,two,one,submit\ntrue\n\
         0,1,2,3,outside,shared,logo,current,email,one,two,submit\n\
         0,1,2,3,outside,shared,current,email,logo,submit\n0,1,2,3"
    );
}

#[test]
fn form_own_keys_do_not_create_aliases_or_duplicate_expandos() {
    let mut page = page("<form><input name=before><input name=after></form>");
    let log = page.run(
        "const form = document.forms[0], keys = () => Reflect.ownKeys(form).join(',');
         form.note = 42;
         console.log(keys());
         form[0].name = 'note';
         console.log(keys(), form.note);
         delete form.note;
         console.log(keys(), form.note === form[0]);
         form[0].name = 'after';
         console.log(keys());
         form[0].remove();
         console.log(keys());",
    );
    assert_eq!(log, "0,1,before,after,note\n0,1,after,note 42\n0,1,note,after true\n0,1,after,note\n0,after");
}

#[test]
fn named_form_images_stay_live_when_controls_take_precedence() {
    let mut page = page(
        "<form><img id=photo name=photo><img name=photo><input type=image name=photo></form>\
         <form><img name=photo></form>",
    );
    let log = page.run(
        "const form = document.forms[0], images = form.photo;
         const first = images[0], second = images[1];
         console.log(images instanceof RadioNodeList, images.length, images.value === '');
         form.append(first);
         console.log(images[0] === second, images[1] === first);
         const field = document.createElement('input');
         field.name = 'photo'; form.append(field);
         console.log(form.photo === field, images.length);
         document.forms[1].append(first);
         field.remove();
         console.log(form.photo === second, images.length);
         second.name = 'icon';
         console.log(images.length, form.photo === second);",
    );
    assert_eq!(log, "true 2 true\ntrue true\ntrue 2\ntrue 1\n0 true");
}

#[test]
fn grouped_form_lookup_ignores_script_named_item_and_tracks_external_controls() {
    let mut page = page(
        "<input form=f name=plan type=radio value=a checked>\
         <form id=f><input name=plan type=radio value=b><img name=plan></form>",
    );
    let log = page.run(
        "const form = document.forms[0];
         Object.defineProperty(form.elements, 'namedItem', {get() { throw Error('unexpected read') }});
         const group = form.plan;
         console.log(group instanceof RadioNodeList, group.length, group.value);
         group.value = 'b';
         console.log(group.value, group[1].checked);
         group[0].removeAttribute('form');
         console.log(group.length, form.plan === group[0]);
         group[0].type = 'image';
         console.log(group.length, form.plan.localName);",
    );
    assert_eq!(log, "true 2 a\nb true\n1 true\n0 img");
}

#[test]
fn radio_list_value_ignores_non_inputs_with_radio_attributes() {
    let mut page = page(
        "<form><button name=plan type=radio checked value=fake></button>\
         <input name=plan type=radio value=real checked><input name=plan type=radio>\
         <img name=icon type=radio checked value=fake><img name=icon></form>",
    );
    let log = page.run(
        "const form = document.forms[0], group = form.plan, icons = form.icon;
         console.log(group.value, icons.value === '');
         group[0].value = 'on';
         group.value = 'on';
         console.log(group[1].checked, group[2].checked, group.value);
         icons.value = 'fake';
         console.log(icons.value === '');",
    );
    assert_eq!(log, "real true\nfalse true on\ntrue");
}

#[test]
fn rejected_form_writes_and_deletions_do_not_remember_names() {
    let mut page = page("<form><input name=email id=contact><img name=badge></form>");
    let log = page.run(
        "const form = document.forms[0], input = form[0];
         console.log(Reflect.set(form, 'email', 1), Reflect.deleteProperty(form, 'contact'));
         console.log(Reflect.set(form, 'badge', 2), Reflect.deleteProperty(form, 'badge'));
         input.name = 'next'; input.id = ''; form.lastChild.name = '';
         console.log(form.email, form.contact, form.badge);
         console.log(form.next === input); input.name = 'final';
         console.log(Reflect.set(form, 'next', 3), Reflect.deleteProperty(form, 'next'));
         console.log(form.next === input, Reflect.deleteProperty(form, '0'),
                     Reflect.deleteProperty(form, '1'));
         try { (function() { 'use strict'; delete form.final; })() }
         catch (error) { console.log(error instanceof TypeError) }",
    );
    assert_eq!(
        log,
        "false false\nfalse false\nundefined undefined undefined\ntrue\nfalse false\ntrue false true\ntrue"
    );
}

#[test]
fn named_form_descriptors_share_live_lists_only_with_the_same_category() {
    let mut page = page("<form><img name=photo><img name=photo><input name=photo><input name=photo></form>");
    let log = page.run(
        "const form = document.forms[0], desc = Object.getOwnPropertyDescriptor(form, 'photo');
         console.log(desc.value === form.photo, desc.writable, desc.enumerable, desc.configurable);
         const controls = desc.value, a = controls[0], b = controls[1];
         a.remove(); b.remove();
         const images = form.photo;
         console.log(images === form.photo, images !== controls, controls.length, images.length);
         form.append(b, a);
         console.log(form.photo === controls, controls[0] === b, images.length);",
    );
    assert_eq!(log, "true false false true\ntrue true 0 2\ntrue true 2");
}

#[test]
fn move_before_validates_before_changing_the_tree() {
    let mut page = page("");
    let log = page.run(
        "const root = document.createDocumentFragment(), a = document.createElement('div');
         const b = document.createComment('b'), text = document.createTextNode('x');
         root.append(a, b, text);
         const errors = [];
         for (const attempt of [
             () => a.moveBefore(text),
             () => document.body.moveBefore(a, null),
             () => a.moveBefore(b, text),
             () => a.moveBefore(a, null),
             () => document.moveBefore(document.doctype, null)
         ]) {
             try { attempt() } catch (e) { errors.push(e.name) }
         }
         root.moveBefore(b, b);
         errors.push(b.previousSibling === a && b.nextSibling === text);
         root.moveBefore(text, a);
         errors.push(root.firstChild === text, a.moveBefore(b, null) === undefined, b.parentNode === a);
         console.log(errors.join());",
    );
    assert_eq!(
        log,
        "TypeError,HierarchyRequestError,NotFoundError,HierarchyRequestError,HierarchyRequestError,true,true,true,true"
    );
}

#[test]
fn move_before_updates_ranges_and_both_observed_parents() {
    let mut page = page("<div><b>x</b></div><section><i></i></section>");
    let log = page.run(
        "const a = document.querySelector('div'), b = document.querySelector('section');
         const node = a.firstChild, range = document.createRange();
         range.setStart(node.firstChild, 1);
         range.setEnd(b, 1);
         const observer = new MutationObserver(() => {});
         observer.observe(a, {subtree:true, childList:true});
         observer.observe(b, {childList:true});
         b.moveBefore(node, b.firstChild);
         node.append('y');
         const records = observer.takeRecords();
         console.log([range.startContainer === a, range.startOffset, range.endOffset,
             records.length, records[0].removedNodes[0] === node, records[1].addedNodes[0] === node,
             records[1].nextSibling === b.lastChild, records[2].target === node].join());",
    );
    assert_eq!(log, "true,0,2,3,true,true,true,true");
}

#[test]
fn observers_hear_each_step_of_joined_texts_and_of_children_that_replace_others() {
    let mut page = page("");
    let log = page.run(
        "const show = node => node.data || node.localName || '-';
         const watch = (nodes, change) => {
             const div = document.createElement('div'), observer = new MutationObserver(() => {});
             div.append(...nodes);
             observer.observe(div, {subtree:true, childList:true, characterData:true, characterDataOldValue:true});
             change(div);
             return observer.takeRecords().map(r => r.type === 'characterData' ? '=' + r.oldValue :
                 [...r.removedNodes].map(n => '-' + show(n)).join('') + [...r.addedNodes].map(n => '+' + show(n)).join('')
                 + (r.previousSibling ? ' after ' + show(r.previousSibling) : '')).join();
         };
         const e = name => document.createElement(name), join = div => div.normalize();
         console.log(watch(['a', ''], join));
         console.log(watch(['a', 'b', '', 'c'], join));
         console.log(watch([e('i'), e('b')], div => div.replaceChild(div.lastChild, div.firstChild)));
         console.log(watch([e('i'), e('b')], div => div.replaceChild(div.lastChild, div.lastChild)));
         console.log(watch([e('i'), e('b')], div => div.replaceChild(e('u'), div.lastChild)))",
    );
    // The texts are shown as they are at the end.
    assert_eq!(
        log,
        "-- after a\n=a,-b after abc,-- after abc,=ab,-c after abc\n-b after i,-i+b\n-b after i,+b after i\n\
         -b+u after i"
    );
}

#[test]
fn only_html_and_svg_documents_take_a_title() {
    let mut page = page("");
    let log = page.run(
        "const SVG = 'http://www.w3.org/2000/svg', HTML = 'http://www.w3.org/1999/xhtml';
         const titles = (namespace, name, of) => {
             const doc = document.implementation.createDocument(namespace, name, null), log = [];
             if (of) doc.documentElement.append(doc.createElementNS(of, 'title'));
             if (of) doc.documentElement.firstChild.textContent = 'old';
             log.push(doc.title); doc.title = 'new'; log.push(doc.title, doc.documentElement.childNodes.length);
             return log.join();
         };
         console.log([titles(SVG, 'svg'), titles(SVG, 'svg', SVG), titles(SVG, 'SVG'), titles(SVG, 'SVG', SVG),
             titles(SVG, 'SVG', HTML), titles(null, 'foo'), titles(null, 'foo', HTML)].join(' '))",
    );
    assert_eq!(log, ",new,1 old,new,1 ,,0 ,,1 old,old,1 ,,0 old,old,1");
}

#[test]
fn move_before_preserves_focus_and_dispatches_move_reactions() {
    let mut page = page("<div><input></div><section></section>");
    let log = page.run(
        "const events = [], box = document.querySelector('div'), input = box.firstChild;
         customElements.define('x-modern', class extends HTMLElement {
             connectedMoveCallback() { events.push('move') }
             disconnectedCallback() { events.push('unexpected') }
         });
         customElements.define('x-legacy', class extends HTMLElement {
             disconnectedCallback() { events.push('left') }
             connectedCallback() { events.push('joined') }
         });
         box.append(document.createElement('x-modern'), document.createElement('x-legacy'));
         input.focus();
         events.length = 0;
         document.querySelector('section').moveBefore(box, null);
         events.push(document.activeElement === input);
         console.log(events.join());",
    );
    assert_eq!(log, "move,left,joined,true");
}

#[test]
fn text_events_are_made_the_old_way() {
    let mut page = page("");
    let log = page.run(
        "const text = document.createEvent('TextEvent');
         text.initTextEvent('foo');
         console.log(text.type, text.bubbles, text.cancelable, text.view, text.data);
         text.initTextEvent('bar', true, true, window, 'x');
         console.log(text.type, text.bubbles, text.cancelable, text.view === window, text.data);
         const composition = document.createEvent('CompositionEvent');
         composition.initCompositionEvent('foo');
         console.log(composition.data === '');",
    );
    assert_eq!(log, "foo false false null undefined\nbar true true true x\ntrue");
}

#[test]
fn selectors_know_namespaces_and_the_host_of_a_shadow_tree() {
    let mut page = page("<svg id=pic xlink:href=a title=b></svg><div id=box><p></p></div>");
    let log = page.run(
        "const ids = text => [...document.querySelectorAll(text)].map(e => e.id).join('+');
         const error = text => { try { document.querySelector(text) } catch (e) { return e.name } };
         console.log(ids('[*|href]'), ids('[*|href=a]'), ids('[href]') === '', ids('[*|title]'), ids('*|svg'));
         const own = document.createElementNS('urn:a', 'x:item'), none = document.createElementNS(null, 'item');
         box.append(own, none);
         // Without a default namespace, a name alone is for elements in any.
         own.setAttributeNS('urn:b', 'y:lang', 'en');
         console.log(box.querySelectorAll('item').length, box.querySelectorAll('*|item').length,
             box.querySelector('|item') === none, own.matches('[lang]'), own.matches('[*|lang|=en]'));
         console.log(['x|item', '[y|lang]', ':not(x|item)', '#1', '#-1', '*|'].map(error).join(),
             document.querySelector(':is(x|item)'), error('#\\\\31 '));
         const root = box.attachShadow({ mode: 'open' });
         root.innerHTML = '<b><i></i></b>';
         const [b, i] = root.querySelectorAll('*');
         console.log(root.querySelector(':host > b') === b, root.querySelector(':host > i'),
             root.querySelector(':host(#box) i') === i, i.matches(':host(p) i'), b.querySelector(':host i') === i,
             box.matches(':host'), document.querySelector(':host'));",
    );
    assert_eq!(
        log,
        "pic pic true pic pic\n2 2 true false true\n\
         SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError null undefined\n\
         true null true false true false null"
    );
}

#[test]
fn slots_that_scripts_fill_hear_of_all_that_comes_and_goes() {
    let mut page = page("<div id=one></div><div id=two></div>");
    let log = page.run(
        "const slots = [one, two].map((host, index) => {
             const root = host.attachShadow({ mode: 'open', slotAssignment: 'manual' });
             const slot = root.appendChild(document.createElement('slot'));
             slot.id = 'slot' + index;
             return slot;
         });
         const [first, second] = slots, loose = document.createElement('slot'), root = one.shadowRoot;
         loose.id = 'loose';
         const log = [];
         for (const slot of [...slots, loose]) slot.addEventListener('slotchange', () => log.push(slot.id));
         const part = one.appendChild(document.createElement('p')), text = one.appendChild(new Text('a'));
         const step = async (name, run) => {
             run();
             await new Promise(done => setTimeout(done));
             console.log(name, log.splice(0).join('+'), first.assignedNodes().length);
         };
         (async () => {
             await step('assign', () => first.assign(part, text, part));
             await step('same', () => first.assign(part, text));
             await step('node leaves', () => part.remove());
             await step('node returns', () => one.append(part));
             await step('slot leaves', () => first.remove());
             await step('slot returns', () => root.append(first));
             await step('slot wraps', () => root.appendChild(document.createElement('b')).append(first));
             await step('to a loose slot', () => loose.assign(part));
             await step('to another tree', () => second.assign(text));
             const wrong = [new Comment(''), document.createDocumentFragment(), [part]].map(node => {
                 try { first.assign(node) } catch (e) { return e.name }
             });
             console.log(wrong.join());
         })()",
    );
    assert_eq!(
        log,
        "assign slot0 2\nsame  2\nnode leaves slot0 1\nnode returns  2\nslot leaves slot0 0\n\
         slot returns slot0 2\nslot wraps slot0 2\nto a loose slot slot0 1\nto another tree slot0 0\n\
         TypeError,TypeError,TypeError"
    );
}

#[test]
fn documents_without_a_window_have_an_active_element() {
    let mut page = page("<input>");
    let log = page.run(
        "document.querySelector('input').focus();
         const other = document.implementation.createHTMLDocument(''), empty = new Document;
         const results = [other.activeElement === other.body, empty.activeElement];
         other.body.remove();
         results.push(other.activeElement === other.documentElement);
         console.log(results.join())",
    );
    assert_eq!(log, "true,,true");
}

#[test]
fn move_before_retargets_focus_through_nested_shadow_roots() {
    let mut page = page("<div></div><section></section><input>");
    let log = page.run(
        "const host = document.querySelector('div'), outer = host.attachShadow({mode:'open'});
         const box = document.querySelector('section'), inner = box.attachShadow({mode:'closed'});
         const field = document.querySelector('input');
         field.focus();
         const results = [outer.activeElement === null, inner.activeElement === null];
         inner.moveBefore(field, null);
         results.push(document.activeElement === box, inner.activeElement === field);
         outer.moveBefore(box, null);
         results.push(document.activeElement === host, outer.activeElement === box,
             inner.activeElement === field);
         document.body.moveBefore(field, null);
         results.push(document.activeElement === field, outer.activeElement === null,
             inner.activeElement === null);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true,true,true,true,true,true");
}

#[test]
fn move_before_keeps_parser_associations_inside_a_subtree() {
    let mut page = page(
        "<table><form><tr><td><input><img name=pic></td></tr></table></form>
         <form id=outer></form>",
    );
    let log = page.run(
        "const table = document.querySelector('table'), form = table.querySelector('form');
         const field = table.querySelector('input'), image = table.querySelector('img');
         const destination = document.getElementById('outer');
         destination.moveBefore(table, null);
         const results = [field.form === form, form.pic === image, destination.pic === undefined];
         destination.moveBefore(table.querySelector('td'), null);
         results.push(field.form === destination, destination.pic === image, form.pic === undefined);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true,true");
}

#[test]
fn moving_a_form_away_resets_controls_left_behind() {
    let mut page = page("<table><form><tr><td><input type=image><img name=pic></td></tr></table></form>");
    let log = page.run(
        "const form = document.querySelector('form'), field = document.querySelector('input');
         const results = [field.form === form, form.pic === document.querySelector('img')];
         document.body.moveBefore(form, null);
         results.push(field.form === null, form.pic === undefined);
         form.append(field);
         document.body.append(field);
         results.push(field.form === null);
         console.log(results.join());",
    );
    assert_eq!(log, "true,true,true,true,true");
}

/// Old pages send their forms with `document.name.submit()`.
#[test]
fn documents_know_elements_by_name() {
    check(
        "<form name=one id=f><input name=field value=v></form><img name=twice><form name=twice></form>
         <img id=picture name=p><img id=plain><a name=link></a><form name=title></form><form name=''></form>",
        &[
            ("document.one === document.forms[0]", "true"),
            ("document.one.field.value + document['one'].id", "vf"),
            ("'one' in document && document.hasOwnProperty('one')", "true"),
            ("document.twice.length + String(document.twice)", "2[object HTMLCollection]"),
            ("document.picture === document.p && document.p.id", "picture"),
            ("[document.f, document.plain, document.link, document['']].join()", ",,,"),
            // What documents have themselves stays.
            ("document.title + typeof document.body", "tobject"),
            ("Object.keys(document).filter(name => ['one', 'twice', 'p', 'picture', 'title'].includes(name)).join()", "one,twice,picture,p"),
            // The same place in a script asks before and after there is one.
            (
                "(() => { const ask = () => typeof document.late; const log = [ask(), ask()];
                    const form = document.createElement('form'); form.name = 'late';
                    document.body.append(form); log.push(ask(), document.late === form);
                    form.remove(); log.push(ask()); return log.join() })()",
                "undefined,undefined,object,true,undefined",
            ),
            (
                "(() => { const ask = () => document.own; const log = [ask()]; document.own = 5; log.push(ask());
                    document.body.insertAdjacentHTML('beforeend', '<form name=own></form>');
                    log.push(ask(), document.own); return log.join() })()",
                ",5,5,5",
            ),
            (
                "(() => { const other = new DOMParser().parseFromString('<form name=x></form>', 'text/html');
                    return [other.x === other.forms[0], document.x].join() })()",
                "true,",
            ),
        ],
    );
}

#[test]
fn every_name_in_the_tables_exists() {
    let mut page = page("");
    let log = page.run(
        "for (const name of Object.getOwnPropertyNames(window)) {
            if (/^[A-Z]/.test(name) && typeof window[name] === 'function' && window[name].prototype) {
                const p = window[name].prototype;
                for (const key of Object.getOwnPropertyNames(p)) {
                    try { Promise.resolve(p[key]).catch(() => {}) } catch (e) { if (!(e instanceof TypeError)) console.log(name, key, e) }
                }
            }
        }",
    );
    assert_eq!(log, "");
    check(
        "",
        &[
            ("Object.prototype.toString.call(document)", "[object Document]"),
            ("Object.prototype.toString.call(window)", "[object Window]"),
            ("window instanceof Window && window instanceof EventTarget", "true"),
            ("document.createElement('a') instanceof HTMLAnchorElement", "true"),
            ("Object.getPrototypeOf(HTMLElement) === Element", "true"),
            ("(() => { try { new Node() } catch (e) { return e.message } })()", "Illegal constructor"),
        ],
    );
}

#[test]
fn lists_of_tokens_change() {
    check(
        "<div id=a class=' x  y x\tz '></div><p id=b></p>",
        &[
            (
                "[a.classList.length, ...a.classList, a.classList[3], a.classList.item(1), a.classList.item(3)].join()",
                "3,x,y,z,,y,",
            ),
            ("(a.classList.add(), a.className)", "x y z"),
            ("(a.classList.add('y', 'w', 'w'), a.className)", "x y z w"),
            ("(a.classList.remove('x', 'w', 'none'), a.className)", "y z"),
            (
                "[a.classList.toggle('q'), a.classList.toggle('q', true), a.className, a.classList.toggle('q'), a.classList.toggle('q', false), a.className].join()",
                "true,true,y z q,false,false,y z",
            ),
            (
                "(a.className = 'p q r p', [a.classList.replace('p', 'r'), a.className, a.classList.replace('p', 's'), a.className].join())",
                "true,r q,false,r q",
            ),
            ("(b.classList.remove('x'), b.hasAttribute('class'))", "false"),
            ("(b.classList.add('x'), b.classList.remove('x'), b.outerHTML)", "<p id=\"b\" class=\"\"></p>"),
            (
                "(() => { try { a.classList.add('ok', '') } catch (e) { return e.name + a.className } })()",
                "SyntaxErrorr q",
            ),
            (
                "(() => { try { a.classList.add('ok', 'a b') } catch (e) { return e.name + a.className } })()",
                "InvalidCharacterErrorr q",
            ),
        ],
    );
}

#[test]
fn trees_change() {
    check(
        "<div id=a class='x y'><b>1</b><i>2</i></div>",
        &[
            ("a.children.length + a.firstChild.nodeName + a.lastChild.textContent", "2B2"),
            ("a.classList.contains('y') && !a.classList.toggle('y')", "true"),
            ("(a.append('t', document.createElement('u')), a.innerHTML)", "<b>1</b><i>2</i>t<u></u>"),
            (
                "(a.insertBefore(a.lastChild, a.firstChild), a.outerHTML)",
                "<div id=\"a\" class=\"x\"><u></u><b>1</b><i>2</i>t</div>",
            ),
            ("(a.innerHTML = '<p data-foo-bar=1>x', a.firstChild.dataset.fooBar)", "1"),
            ("a.querySelector('p:first-child') === a.firstElementChild", "true"),
            ("a.compareDocumentPosition(a.firstChild)", "20"),
            ("a.closest('body') === document.body && a.getRootNode() === document", "true"),
            (
                "(() => { try { a.firstChild.append(a) } catch (e) { return e.name + e.code } })()",
                "HierarchyRequestError3",
            ),
            ("a.getAttribute('nope')", "null"),
            ("(a.toggleAttribute('hidden'), a.hidden)", "true"),
            (
                "(a.style.backgroundColor = 'RED', a.style.setProperty('--x', ' 1'), a.getAttribute('style'))",
                "background-color: red; --x: 1;",
            ),
            ("(a.style.color = 'nonsense', a.style.length)", "2"),
            ("a.cloneNode(true).outerHTML === a.outerHTML", "true"),
            ("document.createTreeWalker(a).nextNode().nodeName", "P"),
        ],
    );
}

#[test]
fn class_list_toggle_only_writes_when_membership_changes() {
    let mut page = page("<div></div>");
    let log = page.run(
        "const node = document.querySelector('div'), list = node.classList;
         const observer = new MutationObserver(() => {});
         observer.observe(node, {attributes:true, attributeOldValue:true});
         console.log(list.toggle('x', false), node.hasAttribute('class'), observer.takeRecords().length);
         console.log(list.toggle('x'), list.toggle('x', false), node.getAttribute('class') === '',
             observer.takeRecords().length);
         const raw = ' xx\\tx x  y ';
         const token = { toString() { node.className = raw; return 'x' } };
         console.log(list.toggle(token, true), list.toggle('z', false), list.value === raw,
             observer.takeRecords().length);
         const live = document.getElementsByClassName('x');
         console.log(live.length, list.toggle('x', false), live.length, list.value);
         console.log(list.toggle('x', true), live.length, list.value, document.querySelector('.x') === node);
         const records = observer.takeRecords();
         console.log(records.length, records[0].oldValue === raw, records[1].oldValue);
         for (const bad of ['', 'a b']) {
             try { list.toggle(bad, false) } catch (e) { console.log(e.name) }
         }",
    );
    assert_eq!(
        log,
        "false false 0\n\
         true false true 2\n\
         true false true 1\n\
         1 false 0 xx y\n\
         true 1 xx y x true\n\
         2 true xx y\n\
         SyntaxError\nInvalidCharacterError"
    );
}

#[test]
fn the_sanitizer_has_the_default_config_and_modifiers() {
    let mut page = page("");
    let log = page.run(
        "const s = new Sanitizer();
        const log = [];
        log.push(s instanceof Sanitizer, s.get().comments, s.get().javascriptURLs, s.get().dataAttributes);
        const empty = new Sanitizer({});
        log.push(empty.get().comments, empty.get().javascriptURLs, 'dataAttributes' in empty.get());
        log.push(s.setComments(true), s.setComments(true), s.get().comments);
        log.push(s.removeElement('p'), s.removeElement('p'));
        log.push(s.allowElement({name: 'p', attributes: ['id']}));
        log.push(JSON.stringify(s.get().elements.filter(e => e.name === 'p')));
        log.push(s.allowElement('p'));
        log.push(JSON.stringify(s.get().elements.filter(e => e.name === 'p')));
        log.push(JSON.stringify(new Sanitizer({elements: ['b', 'a']}).get().elements.map(e => e.name)));
        console.log(log.join('|'));",
    );
    assert_eq!(
        log,
        "true|false|false|false|true|true|false|true|false|true|true|false|true|[{\"name\":\"p\",\"namespace\":\"http://www.w3.org/1999/xhtml\",\"attributes\":[{\"name\":\"id\",\"namespace\":null}]}]|true|[{\"name\":\"p\",\"namespace\":\"http://www.w3.org/1999/xhtml\",\"removeAttributes\":[]}]|[\"a\",\"b\"]"
    );
}

#[test]
fn the_sanitizer_safe_markup_never_keeps_scripts_handlers_or_javascript_urls() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const d = document.createElement('div');
        const SVG = 'http://www.w3.org/2000/svg', MATH = 'http://www.w3.org/1998/Math/MathML';
        const config = {
            elements: ['div', 'script', 'img', 'a', 'template', 'noscript',
                {name: 'svg', namespace: SVG}, {name: 'a', namespace: SVG}, {name: 'text', namespace: SVG},
                {name: 'animate', namespace: SVG}, {name: 'script', namespace: SVG},
                {name: 'math', namespace: MATH}, {name: 'mi', namespace: MATH}, {name: 'a', namespace: MATH}],
            attributes: ['onerror', 'onclick', 'href', 'attributeName', 'src'],
            javascriptURLs: true,
            comments: true,
        };
        d.setHTML(
            `<script>window.ran = true</script>` +
            `<img src=x onerror='window.ran = true'>` +
            `<a href='java\\tscript:alert(1)'>x</a>` +
            `<svg><a xlink:href='JaVaScRiPt:alert(1)'><text>x</text></a><animate attributeName='href'></animate><script><text>bad</text></script></svg>` +
            `<math><mi href='&#10;javascript:alert(1)'>x</mi></math>` +
            `<template><img src=x onerror='window.ran = true'><script><text>bad</text></script></template>` +
            `<noscript><p title='</noscript><img src=x onerror=alert(1)>'>`,
            { sanitizer: config },
        );
        const all = [...d.querySelectorAll('*')];
        log.push(all.filter(e => e.localName === 'script').length);
        log.push(all.filter(e => [...e.attributes].some(a => a.name.startsWith('on') || a.value.toLowerCase().includes('javascript'))).length);
        log.push(all.filter(e => e.getAttribute('href') !== null || e.getAttribute('xlink:href') !== null || e.getAttribute('attributeName') !== null).length);
        const t = d.querySelector('template');
        log.push(!!t, !!t && t.content.querySelector('img') !== null, !!t && t.content.querySelector('script') === null, !!t && t.content.querySelector('img') !== null && t.content.querySelector('img').getAttribute('onerror') === null);
        log.push(String(window.ran));
        console.log(log.join('|'));",
    );
    assert_eq!(log, "0|0|0|true|true|true|true|undefined");
}

#[test]
fn unsanitized_and_sanitized_unsafe_methods_differ_by_config() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const a = document.createElement('div');
        a.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>');
        log.push(a.firstChild.getAttribute('href'), a.firstChild.getAttribute('onclick'));
        const b = document.createElement('div');
        b.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>', { sanitizer: {} });
        log.push(b.firstChild.getAttribute('href'), b.firstChild.getAttribute('onclick'));
        const c = document.createElement('div');
        c.setHTMLUnsafe('<a href=\"javascript:alert(1)\" onclick=\"x\">x</a>', { sanitizer: new Sanitizer() });
        log.push(c.firstChild.getAttribute('href'), c.firstChild.getAttribute('onclick'));
        const doc = Document.parseHTML('<p onclick=x>Hello<script>bad</script><a href=\"javascript:alert(1)\">x</a>');
        log.push(doc.body.innerHTML);
        const doc2 = Document.parseHTMLUnsafe('<p onclick=x>Hello</p>', { sanitizer: {} });
        log.push(doc2.body.innerHTML);
        console.log(log.join('|'));",
    );
    assert_eq!(
        log,
        "javascript:alert(1)|x|javascript:alert(1)|x|||<p>Hello<a>x</a></p>|<p onclick=\"x\">Hello</p>"
    );
}

#[test]
fn the_sanitizer_removes_unsafe_elements_and_attributes_everywhere() {
    let mut page = page("");
    let log = page.run(
        "const log = [];
        const s = new Sanitizer();
        s.allowElement('img');
        s.allowElement('script');
        s.allowAttribute('onclick');
        s.setJavascriptURLs(true);
        log.push(s.removeUnsafe(), s.get().javascriptURLs);
        log.push(s.get().elements.some(e => e.name === 'script'));
        const d = document.createElement('div');
        d.setHTML('<svg><a href=\"javascript:alert(1)\" onclick=\"x\">x</a></svg><math><a href=\"javascript:alert(1)\">x</a></math>', { sanitizer: s });
        const links = [...d.querySelectorAll('a')];
        log.push(links.length, links.every(a => !a.hasAttribute('href') && !a.hasAttribute('onclick')));
        const template = document.createElement('template');
        document.body.append(template);
        template.setHTML('<img src=x onerror=alert(1)><p onclick=x>ok</p>', { sanitizer: s });
        log.push(template.content.querySelector('img').hasAttribute('onerror'), template.content.querySelector('p').hasAttribute('onclick'));
        console.log(log.join('|'));",
    );
    assert_eq!(log, "true|false|false|2|true|false|false");
}

#[test]
fn sanitized_markup_keeps_the_children_of_what_it_replaces_and_looks_into_shadow_roots() {
    let mut page = page("");
    let log = page.run(
        "const div = document.createElement('div');
        const clean = (markup, sanitizer) => { div.setHTML(markup, { sanitizer }); return div.innerHTML };
        console.log(clean('<b>a<i onclick=x>b<b>c</b></i></b>d<!--e-->', { replaceWithChildrenElements: ['b'] }));
        clean('<p><template shadowrootmode=open><i onclick=x>a</i><script>b</script></template></p>',
            { removeElements: [] });
        console.log(div.firstChild.shadowRoot.innerHTML);
        const deep = '<b>'.repeat(300) + '<i onclick=x>';
        console.log(clean(deep.repeat(9), { removeElements: [] }).includes('onclick'));
        const items = ['b', { get name() { for (let i = 0; i < 99999; i++) [i]; return 'i' } }, { name: 'u' }];
        console.log(clean('<b>a</b><i>b</i><u>c</u><s>d</s>', { elements: items }));
        try { div.setHTML('', { sanitizer: { elements: [], removeElements: [] } }) } catch (e) { console.log(e.name) }",
    );
    let expected = "a<i>bc</i>d\n<i>a</i>\nfalse\n<b>a</b><i>b</i><u>c</u>\nTypeError";
    assert_eq!(log, expected);
}

#[test]
fn xml_dom_parser_keeps_document_identity_and_reports_namespace_errors() {
    let log = page("").run(
        r#"const parser = new DOMParser(), results = [];
           for (const type of ['text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml']) {
               for (const source of ['<Item/>', '<Item xmlns:xml="urn:other"/>']) {
                   const doc = parser.parseFromString(source, type), root = doc.documentElement;
                   results.push(doc instanceof Document && !(doc instanceof XMLDocument) &&
                       doc.contentType === type && doc.URL === document.URL && doc.defaultView === null &&
                       root.ownerDocument === doc && root.localName ===
                           (source === '<Item/>' ? 'Item' : 'parsererror'));
               }
           }
           const xml = '<script xmlns="http://www.w3.org/1999/xhtml">globalThis.ran = true</script>';
           const inert = parser.parseFromString(xml, 'application/xhtml+xml');
           document.body.append(inert.documentElement);
           const created = document.implementation.createDocument(null, 'r', null);
           results.push(!globalThis.ran, created instanceof XMLDocument);
           console.log(results.join());"#,
    );
    assert_eq!(log, "true,true,true,true,true,true,true,true,true,true");
}

#[test]
fn markup_of_what_only_shows_without_scripts_is_text_where_they_run() {
    let log = page("").run(
        r#"const markup = '<noscript>&amp; <b></noscript>', show = element => console.log(element.innerHTML);
           const box = document.createElement('div'), template = document.createElement('template');
           box.innerHTML = template.innerHTML = markup;
           show(box); show(template);
           const inert = document.implementation.createHTMLDocument('').body;
           inert.innerHTML = markup;
           show(inert);
           box.innerHTML = '<?a b?>';
           box.append(document.createProcessingInstruction('c', ''));
           show(box);"#,
    );
    assert_eq!(
        log,
        "<noscript>&amp; <b></noscript>\n<noscript>&amp; <b></b></noscript>\n\
         <noscript>&amp; <b></b></noscript>\n<?a b?><?c ?>"
    );
}

#[test]
fn xml_fragment_context_follows_namespace_lookup_and_failed_pastes_are_atomic() {
    let log = page("").run(
        r#"const xmlns = 'http://www.w3.org/2000/xmlns/';
           const doc = new DOMParser().parseFromString('<r xmlns="urn:a" xmlns:p="urn:b"/>', 'text/xml');
           const root = doc.documentElement;
           const box = root.appendChild(doc.createElementNS(null, 'box'));
           box.setAttribute('xmlns', 'urn:ignored');
           box.innerHTML = '<one/><p:two/>';
           const results = [box.firstChild.namespaceURI, box.lastChild.namespaceURI];
           const item = doc.createElementNS('urn:own', 'p:item');
           item.setAttributeNS(xmlns, 'xmlns:p', 'urn:conflict');
           item.setAttributeNS(xmlns, 'xmlns:xml', 'urn:conflict');
           item.innerHTML = '<p:x xml:lang="en"/>';
           results.push(item.firstChild.namespaceURI, item.firstChild.getAttributeNS(
               'http://www.w3.org/XML/1998/namespace', 'lang'));
           root.innerHTML = '<plain xmlns=""/>';
           results.push(root.innerHTML);
           root.firstChild.outerHTML = root.firstChild.outerHTML;
           const old = root.firstChild;
           results.push(old.namespaceURI === null);
           const invalid = ['<ok/><bad xmlns:xmlns=""/>', '<?xml version="1.0"?><item/>', '<bad>&#xFFFF;</bad>'];
           for (const bad of invalid) {
               try { root.innerHTML = bad } catch (e) { results.push(e.name, root.firstChild === old) }
           }
           console.log(results.join());"#,
    );
    assert_eq!(
        log,
        r#"urn:a,urn:b,urn:own,en,<plain xmlns=""/>,true,SyntaxError,true,SyntaxError,true,SyntaxError,true"#
    );
}

#[test]
fn xml_serializer_repairs_prefix_conflicts_and_preserves_expanded_names() {
    let log = page("").run(
        r#"const xmlns = 'http://www.w3.org/2000/xmlns/', xml = 'http://www.w3.org/XML/1998/namespace';
           const doc = new Document(), root = doc.createElementNS('urn:root', 'p:root');
           root.setAttributeNS(xmlns, 'xmlns:p', 'urn:other');
           root.setAttributeNS(xmlns, 'xmlns:ns1', 'urn:taken');
           const a = root.appendChild(doc.createElement('a')), b = root.appendChild(doc.createElement('b'));
           a.setAttributeNS('urn:new', 'p:id', '1');
           a.setAttributeNS('urn:new', 'label', 'two');
           a.setAttributeNS(xml, 'lang', 'en');
           const special = 'urn:a"&<\t\n\r';
           b.setAttributeNS(special, 'data', '3');
           const serialized = new XMLSerializer().serializeToString(root);
           const copy = new DOMParser().parseFromString(serialized, 'application/xml').documentElement;
           console.log([copy.namespaceURI, copy.prefix, copy.lookupNamespaceURI('p'),
               copy.lookupNamespaceURI('ns1'), copy.firstChild.getAttributeNS('urn:new', 'id'),
               copy.firstChild.getAttributeNS('urn:new', 'label'),
               copy.firstChild.getAttributeNS(xml, 'lang'), copy.firstChild.lookupNamespaceURI('ns3'),
               copy.lastChild.lookupNamespaceURI('ns4') === special,
               copy.lastChild.getAttributeNS(special, 'data')].join());"#,
    );
    assert_eq!(log, "urn:root,ns2,urn:other,urn:taken,1,two,en,urn:new,true,3");
}

#[test]
fn xml_markup_getters_reject_unserializable_nodes_without_changing_xml_serializer() {
    let log = page("").run(
        r#"const doc = new Document(), root = doc.createElement('root'), results = [];
           const attr = doc.createElement('item');
           attr.setAttribute('xmlns', 'urn:x');
           for (const node of [doc.createElement('bad:name'), doc.createTextNode('\f'), attr,
                               doc.createProcessingInstruction('XmL', 'data'), doc.createComment('a--b')]) {
               root.replaceChildren(node);
               for (const key of ['innerHTML', 'outerHTML']) {
                   try { results.push(root[key]) } catch (e) { results.push(e.name) }
               }
           }
           const html = document.createElement('div');
           html.append(document.createComment('a--b'));
           console.log([results.length, results.every(v => v === 'InvalidStateError'),
               new XMLSerializer().serializeToString(root.firstChild), html.innerHTML].join());"#,
    );
    assert_eq!(log, "10,true,<!--a--b-->,<!--a--b-->");
}

#[test]
fn xml_template_markup_getter_uses_its_content_fragment() {
    let log = page("").run(
        r#"const markup = '<template xmlns="http://www.w3.org/1999/xhtml">A<b>B</b><!--C-->D</template>';
           const template = new DOMParser().parseFromString(markup, 'application/xhtml+xml').documentElement;
           const saved = template.innerHTML;
           template.innerHTML = saved;
           console.log([template.childNodes.length, template.content.childNodes.length,
               template.content.textContent, template.outerHTML === markup].join());"#,
    );
    assert_eq!(log, "0,4,ABD,true");
}

/// Ids, tags and classes are looked up in other ways than the rest, which has
/// to find the same.
#[test]
fn selectors_find_the_same_in_every_way() {
    let mut page = page(
        "<!DOCTYPE html><div id=out><p id=a class='x'>1</p><div id=in class='x y'><p id=a class='xy y'>2</p>\
         <p id=b class=' y\tx '>3</p><svg><linearGradient class=x /></svg></div></div><p id=a name=b>4</p>",
    );
    page.run(
        "globalThis.all = (root, selector) => [...root.querySelectorAll(selector)].map(e => e.textContent || e.localName).join();
        globalThis.both = (root, selector) => {
            const list = all(root, selector), first = root.querySelector(selector);
            // The walk through everything, as this form is not looked up.
            const slow = all(root, `:is(${selector}):not(none)`);
            if (list !== slow) return `${list} is not ${slow}`;
            return first === (root.querySelectorAll(selector)[0] ?? null) ? list : 'another first';
        };
        globalThis.out = document.getElementById('out'); globalThis.inner = document.getElementById('in');
        globalThis.loose = document.createElement('div'); loose.id = 'a';
        loose.innerHTML = '<i id=a><b>5</b></i><b class=x>6</b>';
        globalThis.shadow = document.createElement('div').attachShadow({ mode: 'open' });
        shadow.innerHTML = '<p id=a>7</p><div id=out><p id=b>8</p></div>';
        document.body.append(shadow.host);",
    );
    for (script, expected) in [
        ("both(document, '#a')", "1,2,4"),
        ("both(inner, '#a')", "2"),
        ("both(inner, 'p#a.y')", "2"),
        ("both(document, 'div > #a')", "1,2"),
        ("both(document, '#in #a')", "2"),
        ("both(inner, '#out #a')", "2"),
        ("both(document, '#b, #a')", "1,2,3,4"),
        ("both(document, '#b, #none, p#b')", "3"),
        ("both(document, '#a, .y')", "1,23,2,3,4"),
        ("both(document, '#none')", ""),
        ("both(document, '#none p')", ""),
        // One of two with the id, and what is next to one.
        ("both(document, '#a + div p')", "2,3"),
        ("both(document, '#in p')", "2,3"),
        ("both(inner, '#in p')", "2,3"),
        ("both(inner, '#out > div > p')", "2,3"),
        ("both(document, '#in ~ p')", ""),
        ("both(document, '.x')", "1,23,3,linearGradient"),
        ("both(document, '.x.y')", "23,3"),
        ("both(document, 'P.y')", "2,3"),
        ("both(document, 'linearGradient.x')", "linearGradient"),
        ("both(inner, '*')", "2,3,svg,linearGradient"),
        // Loose trees, whose root is not below itself.
        ("both(loose, '#a')", "5"),
        ("both(loose, '#a b')", "5,6"),
        ("both(loose, '#a > .x')", "6"),
        // Shadow trees have their own ids, and are not looked into.
        ("both(shadow, '#a')", "7"),
        ("both(shadow, '#out #b')", "8"),
        ("both(shadow, '#in')", ""),
        // Names are those of now.
        ("(out.id = 'new', both(document, '#out')) + both(document, '#new > p')", "1"),
        ("(inner.remove(), both(document, '#a')) + both(inner, '#a')", "1,42"),
        (
            "out.matches('div') + ',' + out.matches('.x') + ',' + inner.lastChild.closest('.y').id",
            "true,false,in",
        ),
        ("(() => { try { out.matches('::') } catch (e) { return e.name } })()", "SyntaxError"),
    ] {
        assert_eq!(page.eval(script), expected, "{script}");
    }
}

#[test]
fn only_events_can_say_whether_they_are_trusted() {
    let mut page = page("");
    let log = page.run(
        "const own = new CustomEvent('own');
         const { get, set, enumerable, configurable } = Object.getOwnPropertyDescriptor(own, 'isTrusted');
         console.log(get.call(own), get.name, set, enumerable, configurable);
         for (const other of [undefined, {}, Object.create(own), Event.prototype, document]) {
             try { console.log(get.call(other)) } catch (e) { console.log(e instanceof TypeError) }
         }",
    );
    assert_eq!(log, "false get isTrusted undefined true false\ntrue\ntrue\ntrue\ntrue\ntrue");
}

#[test]
fn events_go_down_and_up() {
    let mut page = page("<div id=a><button id=b>x</button></div>");
    let log = page.run(
        "const log = e => console.log(e.type, e.currentTarget?.id ?? 'window', e.eventPhase);
        addEventListener('click', log, true); a.addEventListener('click', log);
        a.addEventListener('click', log, true); b.onclick = log; window.addEventListener('click', log);
        b.addEventListener('click', e => { e.stopPropagation(); console.log(window.event === e, e.isTrusted) }, { once: true });
        b.click(); b.click();
        console.log(window.event, a.dispatchEvent(new CustomEvent('own', { detail: 1, cancelable: true })))",
    );
    assert_eq!(
        log,
        "click window 1\nclick a 1\nclick b 2\ntrue false\nclick window 1\nclick a 1\nclick b 2\nclick a 3\nclick window 3\nundefined true"
    );
}

#[test]
fn objects_keep_their_properties() {
    let mut page = page("<div id=a><b></b></div>");
    page.run("a.firstChild.mark = 1; globalThis.weak = new WeakRef({}); let detached = document.createElement('p'); detached.append(document.createElement('q')); detached.firstChild.mark = 2; globalThis.inner = detached; detached = null");
    for _ in 0..4 {
        page.vm.collect_garbage();
        page.run("let junk = []; for (let i = 0; i < 1000; i++) junk.push(document.createElement('i'))");
    }
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval("a.firstChild.mark + inner.firstChild.mark"), "3");
    let count = page.world.document.borrow().loose_roots().count();
    assert!(count < 1100, "{count} loose trees are left");
}

#[test]
fn a_node_keeps_the_tree_around_it() {
    let mut page = page("");
    page.run("{ const p = document.createElement('p'); p.innerHTML = '<b><i></i></b>'; p.mark = 1; globalThis.deep = p.firstChild.firstChild }");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.eval("deep.parentNode.parentNode.mark"), "1");
    page.run("deep = null");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    let left = page.world.document.borrow().loose_roots().count();
    assert!(left <= 1, "{left} trees are left");
}

#[test]
fn lazy_images_release_discarded_rows_and_load_after_reinsertion() {
    let mut page = page(
        "<div id=early><img loading=lazy><span></span></div>
         <div id=late><img loading=lazy><span></span></div>
         <div id=held><img loading=lazy><span></span></div>",
    );
    let discarded = ["early", "late"].map(|id| {
        let document = page.world.document.borrow();
        let row = document.element_by_id(document.root(), id).unwrap();
        (row, document.first_child(row).unwrap())
    });
    // Remove one row before the image microtask and the others after it, before any frame.
    let log = page.run(
        "for (const img of document.images) img.src = img.parentNode.id + '.png';
         document.getElementById('early').remove();
         globalThis.sibling = document.getElementById('held').lastChild;
         sibling.previousSibling.onload = () => console.log('loaded');
         queueMicrotask(() => {
             document.getElementById('late').remove();
             sibling.parentNode.remove();
         })",
    );
    assert_eq!(log, "");
    let window = page.world.window_of(0);
    for (_, image) in discarded {
        assert!(window.loads.is_planned(image));
    }
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    for (row, image) in discarded {
        assert!(!page.world.document.borrow().contains(row));
        assert!(!window.loads.is_planned(image));
    }
    assert_eq!(page.eval("sibling.previousSibling.complete"), "false");
    // The test host uses the viewport width as its layout number.
    page.host.width.set(801.0);
    assert_eq!(page.run("document.body.append(sibling.parentNode)"), "loaded");
    assert_eq!(page.eval("sibling.previousSibling.complete"), "true");
    assert!(!window.loads.has_lazy());
}

#[test]
fn template_content_uses_one_inactive_document_even_for_nested_templates() {
    let mut page = page(
        "<template id=outer>hello<!--note--><template><b>inside</b></template></template>\
         <template id=next></template><div id=mount></div>",
    );
    let log = page.run(
        "const c=outer.content, d=c.ownerDocument, inner=c.lastChild;
         console.log(d!==document,d===next.content.ownerDocument,d===d.createElement('template').content.ownerDocument,
           d.defaultView===null,d.URL,d.baseURI,d.readyState,d.compatMode,d.contentType,d.childNodes.length);
         console.log([...c.childNodes].every(n=>n.ownerDocument===d),
           inner.content.ownerDocument===d,inner.content.firstChild.ownerDocument===d);
         next.innerHTML='<template><strong>nested</strong></template>';
         console.log(next.content.firstChild.content.firstChild.ownerDocument===d);
         mount.setHTMLUnsafe('<section><template shadowrootmode=open><b></b><template><i></i></template></template></section>');
         const root=mount.firstChild.shadowRoot;
         console.log(root.ownerDocument===document,root.firstChild.ownerDocument===document,
           root.lastChild.ownerDocument===document,root.lastChild.content.ownerDocument===d);",
    );
    assert_eq!(
        log,
        "true true true true about:blank about:blank complete CSS1Compat text/html 0\n\
         true true true\ntrue\ntrue true true true"
    );
}

#[test]
fn template_content_in_detached_html_and_xml_documents_preserves_parsing_mode() {
    let mut page = page("<template id=original></template>");
    let log = page.run(
        "const html=document.implementation.createHTMLDocument();
         html.body.innerHTML='<template><p></p></template>';
         const c=html.body.firstChild.content,d=c.ownerDocument;
         console.log(d!==html,d!==original.content.ownerDocument,d===html.createElement('template').content.ownerDocument,
           d===c.firstChild.ownerDocument,d.createElement('DIV').localName);
         const parser=new DOMParser();
         const xml=parser.parseFromString('<div xmlns=\"http://www.w3.org/1999/xhtml\"><template><b>abc</b></template></div>',
           'application/xhtml+xml');
         const frag=xml.documentElement.firstChild.content,owner=frag.ownerDocument;
         console.log(owner!==xml,frag.firstChild.ownerDocument===owner,owner.contentType,
           owner.createElement('DIV').localName,owner.defaultView===null,
           Object.prototype.toString.call(owner),owner.readyState,owner.URL);
         const other=parser.parseFromString('<template><span></span></template>','text/html');
         const nodes=other.querySelector('template').content;
         console.log(nodes.ownerDocument!==other,nodes.firstChild.ownerDocument===nodes.ownerDocument);",
    );
    assert_eq!(
        log,
        "true true true true div\ntrue true application/xml DIV true [object Document] complete about:blank\n\
         true true"
    );
}

#[test]
fn template_content_waits_for_insertion_before_upgrading_its_copies() {
    let mut page = page("<template id=tpl><x-panel></x-panel></template><main id=mount></main>");
    let log = page.run(
        "const log=[];
         customElements.define('x-panel',class extends HTMLElement {
           constructor(){super();log.push('made')}
           connectedCallback(){log.push('connected')}
         });
         const d=tpl.content.ownerDocument;
         tpl.content.append(d.createElement('x-panel'));
         const copy=tpl.content.cloneNode(true),a=tpl.cloneNode(true),b=document.importNode(tpl,true);
         const shallow=tpl.cloneNode(false);
         console.log(log.length,copy.ownerDocument===d,a.content.ownerDocument===d,b.content.ownerDocument===d,
           shallow.content.ownerDocument===d,shallow.content.childNodes.length);
         mount.append(copy);
         console.log(log.join(),mount.firstChild.ownerDocument===document,
           a.content.firstChild.matches(':defined'),b.content.firstChild.matches(':defined'));
         const x=d.createElement('x-panel');d.append(x);
         console.log(x.matches(':defined'),x.isConnected,d.defaultView===null,d.documentElement===x);",
    );
    assert_eq!(
        log,
        "0 true true true true 0\nmade,connected,made,connected true false false\nfalse true true true"
    );
}

#[test]
fn template_content_adoption_and_import_preserve_identity_and_nested_ownership() {
    let mut page =
        page("<iframe id=frame></iframe><template id=card>text<template><i>in</i></template></template>");
    let log = page.run(
        "const t=card,c=t.content,old=c.ownerDocument,other=frame.contentDocument;
         const d=other.createElement('template').content.ownerDocument;
         const attr=t.getAttributeNode('id'), inner=c.lastChild.content.firstChild;
         inner.title='nested';const title=inner.getAttributeNode('title');
         const copy=other.importNode(t,true);
         const check=e=>[e.ownerDocument===other,e.content.ownerDocument===d,
           e.content.firstChild.ownerDocument===d,e.content.lastChild.ownerDocument===d,
           e.content.lastChild.content.ownerDocument===d,
           e.content.lastChild.content.firstChild.ownerDocument===d].every(Boolean);
         console.log(old!==d,other!==d,check(copy),copy.content!==c);
         other.adoptNode(t);
         console.log(t.content===c,check(t),attr.ownerDocument===other,title.ownerDocument===d);
         document.adoptNode(c);
         console.log(c.ownerDocument===document,t.ownerDocument===other,c.lastChild.content.ownerDocument===old);
         try{c.lastChild.content.append(t)}catch(e){console.log(e.name)}",
    );
    assert_eq!(log, "true true true true\ntrue true true true\ntrue true true\nHierarchyRequestError");
}

/// Scripts can have moved what is open before the parser does.
#[test]
fn the_parser_takes_nodes_from_where_scripts_put_them() {
    let mut page = page("");
    let log = page.run(
        "const start = markup => {
             const made = document.implementation.createHTMLDocument('');
             made.open(); made.write(markup); return made;
         };
         const find = (made, name) => made.querySelector(name);
         const show = node => [...node.childNodes].map(n =>
             n.localName ? `${n.localName}(${show(n)})` : n.data).join(' ');

         let made = start('<div><b><section>hello');
         let block = find(made, 'section'), other = made.createElement('p'), range = made.createRange();
         made.body.append(other); other.append(block); range.selectNodeContents(block);
         made.write('</b>');
         console.log(show(made.body), range.startContainer === other, range.collapsed);

         made = start('<div><b><section><i>a</i>'); block = find(made, 'section');
         const walker = made.createNodeIterator(made.body, NodeFilter.SHOW_ELEMENT);
         made.body.append(block); block.append(find(made, 'div'));
         while (walker.nextNode() !== find(made, 'i'));
         made.write('</b>');
         console.log(show(made.body) === '', block.parentNode, walker.referenceNode === made.body);

         made = start('<div><b><section>'); block = find(made, 'section'); const outer = find(made, 'div');
         made.body.append(block);
         block.appendChild(made.createElement('span')).attachShadow({ mode: 'open' }).append(outer);
         made.write('</b>');
         console.log(block.parentNode, outer.contains(block));

         made = start('<div><b><section>a'); block = find(made, 'section');
         document.adoptNode(block); made.write('</b>c');
         console.log(show(made.body), block.ownerDocument === made, block.lastChild.ownerDocument === made);

         made = start('<table><tr>'); const second = document.implementation.createHTMLDocument('');
         second.documentElement.remove(); second.append(find(made, 'table')); made.write('<b>x</b>y');
         console.log(second.childNodes.length, second.documentElement.localName, show(made.body));

         made = start(''); made.append(made.createElement('x')); made.write('<!doctype html><body>a');
         console.log(made.childNodes.length, made.documentElement.localName, made.body)",
    );
    let expected = "div(b() section(b(hello))) p() true true\ntrue null true\nnull false\n\
                    div(b() section(b(a) c)) true true\n2 table \n1 x null";
    assert_eq!(log, expected);
}

#[test]
fn template_content_in_a_document_copy_belongs_to_the_new_inactive_document() {
    let mut page = page("<template id=tpl><x-panel></x-panel></template>");
    let log = page.run(
        "customElements.define('x-panel',class extends HTMLElement {
            constructor(){super();console.log('unexpected')}
         });
         const copy=document.cloneNode(true),template=copy.querySelector('template');
         const c=template.content;
         console.log(template.ownerDocument===copy,c.ownerDocument!==copy,
           c.ownerDocument===copy.createElement('template').content.ownerDocument,
           c.ownerDocument!==tpl.content.ownerDocument,c.firstChild.ownerDocument===c.ownerDocument);",
    );
    assert_eq!(log, "true true true true true");
}

#[test]
fn template_content_keeps_its_inactive_owner_alive_without_retaining_the_original_document() {
    let mut page = page("");
    page.run(
        "{ const doc=document.implementation.createHTMLDocument();
           const t=doc.createElement('template');
           t.innerHTML='<b>saved</b>';t.content.ownerDocument.note=42;
           globalThis.retained=t.content.firstChild; }",
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.eval("[retained.ownerDocument.note,retained.textContent].join()"), "42,saved");
    page.run("retained=null");
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.world.document.borrow().loose_roots().count(), 1);
}

#[test]
fn the_content_of_a_template_outlives_it() {
    let mut page = page("");
    page.run(
        "{ const make = markup => { const t = document.createElement('template'); t.innerHTML = markup; return t.content };
            globalThis.whole = make('<p>a<template><i>b</i></template></p>'); globalThis.inner = make('<svg><g/></svg>').firstChild }",
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    let source = "[whole.cloneNode(true).firstChild.firstChild.data, inner.cloneNode(true).outerHTML,
        whole.querySelector('template').content.textContent].join(' ')";
    assert_eq!(page.eval(source), "a <svg><g></g></svg> b");
    page.run("whole = inner = null");
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    let tree = page.world.document.borrow();
    let inert = tree.template_document(tree.root()).unwrap();
    assert_eq!(tree.loose_roots().collect::<Vec<_>>(), [tree.root(), inert]);
}

#[test]
fn custom_state_sets_are_live_ordered_and_preserve_dom_strings() {
    let mut page = page("<x-row id=row></x-row>");
    let log = page.run(
        r"customElements.define('x-row',class extends HTMLElement{
            constructor(){super();this.i=this.attachInternals()}
          });
          const s=row.i.states;
          console.log(s instanceof CustomStateSet,s===row.i.states,String(s),s.size,
                      s.keys===s.values,s[Symbol.iterator]===s.values);
          console.log(s.add('a')===s,s.add('a').add('b').add('c').size,s.has('A'),s.delete('z'));
          const it=s.entries();
          console.log(it.next().value.join(),s.delete('a'),s.delete('b'));
          s.add('b');console.log(it.next().value.join(),it.next().value.join());
          s.clear();s.add('after');console.log(it.next().value.join(),it.next().done);
          s.add('later');console.log(it.next().done);
          const calls=[];
          s.forEach(function(v,k,set){
            calls.push(v===k && set===s && this===calls && v);
            if(v==='after'){s.delete(v);s.add('last')}
          },calls);
          console.log(calls.join(),[...s].join());
          s.clear();s.add('').add(null).add(12).add({toString(){s.add('inner');return 'outer'}});
          console.log([...s.keys()].join());
          s.clear();s.add('\ud800').add('\ufffd');
          console.log([...s].map(n=>n.charCodeAt(0)).join(),s.delete('\ufffd'),
            s.has('\ud800'),row.matches(':state(\ufffd)'));",
    );
    assert_eq!(
        log,
        "true true [object CustomStateSet] 0 true true\ntrue 3 false false\na,a true true\nc,c b,b\n\
         after,after true\ntrue\nafter,later,last later,last\n,null,12,inner,outer\n55296,65533 true true false"
    );
}

#[test]
fn custom_state_exceptions_do_not_change_the_set_or_expose_built_in_internals() {
    let mut page = page("");
    let log = page.run(
        "customElements.define('x-row',class extends HTMLElement{});
         const s=document.createElement('x-row').attachInternals().states;
         const name=f=>{try{f();return 'allowed'}catch(e){return e.name}};
         const attempts=[()=>s.add(),()=>s.add(Symbol()),()=>s.delete(),()=>s.has(),
           ()=>s.add.call({},'ok'),()=>s.forEach({}),()=>new CustomStateSet(),
           ()=>s.add({toString(){throw new RangeError()}})];
         console.log(attempts.map(name).join(),s.size);
         customElements.define('x-btn',class extends HTMLButtonElement{},{extends:'button'});
         const b=document.createElement('button',{is:'x-btn'});
         b.removeAttribute('is');console.log(name(()=>b.attachInternals()));
         const a=document.createElement('x-late',{is:'other-name'});
         customElements.define('x-late',class extends HTMLElement{});
         customElements.upgrade(a);console.log(name(()=>a.attachInternals()));",
    );
    assert_eq!(
        log,
        "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,RangeError 0\n\
         NotSupportedError\nNotSupportedError"
    );
}

#[test]
fn custom_states_match_exact_identifiers_and_stay_with_the_original_on_moves_and_copies() {
    let mut page = page("<x-row id=row></x-row><iframe id=frame></iframe>");
    let log = page.run(
        r"customElements.define('x-row',class extends HTMLElement{
            constructor(){super();this.states=this.attachInternals().states}
          });
          const n=row,s=n.states;
          s.add('Ready');s.add('--');s.add('two words');s.add('initial');
          console.log(document.querySelector(':STATE( Ready )')===n,n.matches(':state(ready)'),
            n.matches(':is(:state(--))'),n.matches(':state(two\\ words)'),n.matches(':state(initial)'));
          const invalid=[':state',':state()',':state(=)',':state(a b)',':state(16px)',':state(a=b)'];
          console.log(invalid.every(sel=>{try{n.matches(sel)}catch(e){return e.name==='SyntaxError'}}));
          const copy=n.cloneNode(true);
          console.log(copy.states!==s,copy.states.size,copy.matches(':state(Ready)'));
          frame.contentDocument.adoptNode(n);
          console.log(n.matches(':state(Ready)'),n.states===s);
          document.body.append(n);
          console.log(n.states===s,document.querySelectorAll(':state(Ready)').length);
          const sheet=new CSSStyleSheet();sheet.replaceSync(':STATE( \\(escaped\\ state  ) {}');
          console.log(sheet.cssRules[0].selectorText);",
    );
    assert_eq!(
        log,
        "true false true true true\ntrue\ntrue 0 false\ntrue true\ntrue 1\n:state(\\(escaped\\ state)"
    );
}

#[test]
fn custom_state_iterator_keeps_a_detached_component_alive_only_while_needed() {
    let mut page = page("");
    page.run(
        "customElements.define('x-row',class extends HTMLElement{});
         {const n=document.createElement('x-row'),s=n.attachInternals().states;
          document.body.append(n);s.add('one');n.remove();globalThis.held=s;}",
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert_eq!(
        page.run("held.add('two');globalThis.it=held.values();held=null;console.log(it.next().value)"),
        "one"
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.eval("it.next().value"), "two");
    assert_eq!(page.world.document.borrow().loose_roots().count(), 2);
    page.run("it=null");
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.world.document.borrow().loose_roots().count(), 1);
}

#[test]
fn custom_state_no_op_writes_leave_the_tree_unchanged() {
    let mut page = page("<x-card id=card></x-card>");
    page.run(
        "customElements.define('x-card',class extends HTMLElement{});
         const states=card.attachInternals().states;",
    );
    let version = page.world.document.borrow().version();
    assert_eq!(page.run("states.clear();console.log(states.delete('missing'))"), "false");
    assert_eq!(page.world.document.borrow().version(), version);
    page.run("states.add('visible')");
    let changed = page.world.document.borrow().version();
    assert!(changed > version);
    assert_eq!(page.run("states.add('visible');console.log(states.size)"), "1");
    assert_eq!(page.world.document.borrow().version(), changed);
}

#[test]
fn defined_changes_after_upgrade_and_before_connected_callbacks() {
    let mut page = page("<my-item id=item></my-item><button is=my-button id=save>Save</button>");
    let log = page.run(
        "const defined = node => node.matches(':defined');
         console.log(defined(item), defined(save));
         class Item extends HTMLElement {
           constructor() { super(); console.log('building', defined(this)) }
           connectedCallback() { console.log('connected', defined(this)) }
         }
         customElements.define('my-item', Item);
         console.log(defined(item), defined(new Item()), defined(document.createElement('my-item')));
         class Save extends HTMLButtonElement {
           constructor() { super(); console.log('button', defined(this)) }
         }
         customElements.define('my-button', Save, {extends:'button'});
         const other = document.createElement('button', {is:'my-button'});
         console.log(defined(save), defined(other), save instanceof Save, save.type);",
    );
    assert_eq!(
        log,
        "false false\nbuilding false\nconnected true\nbuilding true\nbuilding true\ntrue true true\n\
         button false\nbutton false\ntrue true true submit"
    );
}

#[test]
fn customized_creation_options_are_not_content_attributes() {
    let mut page = page("");
    let log = page.run(
        "let reads=0;
         const options={get is(){reads++;return 'x-pane'}};
         const html='http://www.w3.org/1999/xhtml';
         const first=document.createElement('div',options,'extra');
         console.log(first.matches(':defined'),first.attributes.length,first.outerHTML);
         document.body.append(first);
         class Pane extends HTMLDivElement {
           constructor(){super();console.log('made',this.getAttribute('is'))}
         }
         customElements.define('x-pane',Pane,{extends:'div'});
         const next=document.createElementNS(html,'p:div',options,'extra');
         const plain=document.createElement('div','x-pane');
         const foreign=document.createElementNS('urn:other','div',options);
         console.log(reads,first instanceof Pane,next instanceof Pane,next.tagName,next.hasAttribute('is'));
         console.log(plain instanceof Pane,foreign instanceof Pane,foreign.matches(':defined'),foreign.attributes.length);",
    );
    assert_eq!(
        log,
        "false 0 <div is=\"x-pane\"></div>\nmade null\nmade null\n3 true true P:DIV false\nfalse false true 0"
    );
}

#[test]
fn customized_creation_name_survives_attribute_edits_cloning_and_import() {
    let mut page = page("<div is=x-pane id=original></div><div id=plain></div><iframe id=frame></iframe>");
    let log = page.run(
        "const w=frame.contentWindow;
         const first=document.createElement('div',{is:'x-pane'});
         first.setAttribute('is','x-other');
         const second=first.cloneNode();
         original.removeAttribute('is');
         plain.setAttribute('is','x-pane');
         document.body.append(first,second);
         class Pane extends HTMLDivElement {static disabledFeatures=['shadow']}
         customElements.define('x-pane',Pane,{extends:'div'});
         customElements.define('x-other',class extends HTMLDivElement {},{extends:'div'});
         console.log([original,first,second,second.cloneNode(),plain,plain.cloneNode()].map(x=>x instanceof Pane).join());
         console.log(plain.matches(':defined'),original.outerHTML,first.outerHTML);
         try{original.attachShadow({mode:'open'})}catch(e){console.log(e.name)}
         class Foreign extends w.HTMLDivElement {}
         w.customElements.define('x-pane',Foreign,{extends:'div'});
         const copy=w.document.importNode(first);
         console.log(copy instanceof Foreign,copy.getAttribute('is'),copy.ownerDocument===w.document);",
    );
    assert_eq!(
        log,
        "true,true,true,true,false,false\ntrue <div is=\"x-pane\" id=\"original\"></div> \
         <div is=\"x-other\"></div>\nNotSupportedError\ntrue x-other true"
    );
}

#[test]
fn customized_creation_serializes_missing_values_once_and_escapes_them() {
    let mut page = page("<main id=holder></main>");
    let log = page.run(
        r#"class Pane extends HTMLDivElement {}
           customElements.define('x-pane',Pane,{extends:'div'});
           const x=new Pane();
           x.id='item';
           holder.append(x);
           console.log(x.attributes.length,holder.innerHTML);
           holder.innerHTML=holder.innerHTML;
           console.log(holder.firstChild instanceof Pane,holder.firstChild.getAttribute('is'));
           x.setAttribute('is','other');
           console.log(x.outerHTML);
           x.removeAttribute('is');
           console.log(x.outerHTML);
           for(const is of ['x-&"<>','']) console.log(document.createElement('div',{is}).outerHTML);"#,
    );
    assert_eq!(
        log,
        "1 <div is=\"x-pane\" id=\"item\"></div>\ntrue x-pane\n<div id=\"item\" is=\"other\"></div>\n\
         <div is=\"x-pane\" id=\"item\"></div>\n<div is=\"x-&amp;&quot;&lt;&gt;\"></div>\n<div is=\"\"></div>"
    );
}

#[test]
fn customized_creation_assigns_each_prefix_after_the_constructor_returns() {
    let mut page = page("");
    page.run(
        "const ns='http://www.w3.org/1999/xhtml',log=[];
         let again=true,inner;
         class Box extends HTMLElement {
           constructor(){
             super();log.push(this.prefix===null,this.tagName);
             if(again){again=false;inner=document.createElementNS(ns,'q:x-box')}
           }
         }
         customElements.define('x-box',Box);
         const outer=document.createElementNS(ns,'p:x-box');
         const direct=new Box();
         customElements.define('x-invalid',class extends HTMLElement {constructor(){super();this.id='bad'}});
         const failed=document.createElementNS(ns,'f:x-invalid');",
    );
    assert_eq!(
        page.eval(
            "[log,inner.tagName,outer.tagName,direct.tagName,failed.tagName,
              failed instanceof HTMLUnknownElement].join('|')"
        ),
        "true,X-BOX,true,X-BOX,true,X-BOX|Q:X-BOX|P:X-BOX|X-BOX|F:X-INVALID|true"
    );
}

#[test]
fn upgrade_candidates_follow_live_shadow_order_and_exclude_templates_and_removed_nodes() {
    let mut page = page(
        "<x-card id=first></x-card><section id=mount><template shadowrootmode=closed>\
         <x-card id=shadow></x-card></template><x-card id=light></x-card></section>\
         <template id=inert><x-card id=hidden></x-card></template><x-card id=gone></x-card>",
    );
    let log = page.run(
        "const seen=[],removed=gone;
         removed.remove();
         document.body.append(first);
         customElements.define('x-card',class extends HTMLElement {
           constructor(){super();seen.push(this.id)}
         });
         console.log(seen.join());
         document.body.prepend(removed);
         document.body.append(inert.content);
         console.log(seen.join());",
    );
    assert_eq!(log, "shadow,light,first\nshadow,light,first,gone,hidden");
}

#[test]
fn upgrade_candidates_use_the_current_document_and_the_original_creation_name() {
    let mut page = page("<iframe id=frame></iframe><div is=x-panel id=here></div>");
    let log = page.run(
        "customElements.define('x-seed',class extends HTMLElement {});
         const w=frame.contentWindow, other=w.document,seen=[];
         const there=other.createElement('div',{is:'x-panel'});there.id='there';
         document.body.append(there);
         other.body.append(here);
         there.setAttribute('is','x-other');
         const wrong=document.createElement('span',{is:'x-panel'});document.body.append(wrong);
         customElements.define('x-panel',class extends HTMLDivElement {
           constructor(){super();seen.push('main:'+this.id)}
         },{extends:'div'});
         w.customElements.define('x-panel',class extends w.HTMLDivElement {
           constructor(){super();seen.push('frame:'+this.id)}
         },{extends:'div'});
         console.log(seen.join());",
    );
    assert_eq!(log, "main:there,frame:here");
}

#[test]
fn upgrade_candidates_do_not_keep_discarded_custom_elements_alive() {
    let mut page = page("<x-card id=old></x-card>");
    let old = {
        let doc = page.world.document.borrow();
        doc.element_by_id(doc.root(), "old").unwrap()
    };
    page.run(
        "customElements.define('x-seed',class extends HTMLElement {});
         document.getElementById('old').remove();
         for(let i=0;i<100;i++) document.createElement('x-card');",
    );
    for _ in 0..4 {
        page.vm.collect_garbage();
    }
    assert!(!page.world.document.borrow().contains(old));
    let log = page.run(
        "document.body.innerHTML='<x-card id=live></x-card>';
         customElements.define('x-card',class extends HTMLElement {
           constructor(){super();console.log(this.id)}
         });",
    );
    assert_eq!(log, "live");
}

#[test]
fn upgrade_callbacks_wait_for_the_constructor_during_direct_property_writes() {
    let mut page = page("<x-row></x-row><x-item id=item></x-item><select id=choices></select>");
    let log = page.run(
        "const log=[];
         customElements.define('x-item',class extends HTMLElement {
           static observedAttributes=['data-count','style'];
           attributeChangedCallback(name,old,value){log.push(value===null?'delete':name)}
         });
         customElements.define('x-row',class extends HTMLElement {
           static observedAttributes=['data-count','style'];
           constructor(){
             super();
             this.style.color='red';
             this.dataset.count='1';delete this.dataset.count;
             item.dataset.count='2';delete item.dataset.count;item.style.color='blue';
             choices[0]=new Option('one');
             try{choices.options[1]=document.createElement('b')}catch(e){log.push(e.name)}
             log.push('made');
           }
           connectedCallback(){log.push('connected')}
           attributeChangedCallback(){log.push('unexpected')}
         });
         console.log(log.join(),choices.length);",
    );
    assert_eq!(log, "data-count,delete,style,TypeError,made,connected 1");
}

#[test]
fn upgrade_callbacks_for_indexed_option_changes_run_before_the_setter_returns() {
    let mut page = page("<select id=choices></select>");
    let log = page.run(
        "const log=[];
         class Item extends HTMLOptionElement {
           connectedCallback(){log.push('in:'+this.text)}
           disconnectedCallback(){log.push('out:'+this.text)}
         }
         customElements.define('x-item',Item,{extends:'option'});
         const a=new Item(), b=new Item();a.text='A';b.text='B';
         choices.options[0]=a;log.push('first');
         choices[0]=b;log.push('second');
         choices.options[0]=null;log.push('empty');
         console.log(log.join());",
    );
    assert_eq!(log, "in:A,first,out:A,in:B,second,out:B,empty");
}

#[test]
fn a_clone_has_to_complete_its_own_upgrade_to_be_defined() {
    let mut page = page("<x-card id=original></x-card>");
    page.run(
        "const during = [];
         customElements.define('x-card', class extends HTMLElement {
           constructor() {
             super();
             during.push(this.matches(':defined'));
             if (during.length === 2) throw Error('failed clone');
           }
         });
         const broken = original.cloneNode(true), copy = original.cloneNode(true);",
    );
    assert_eq!(
        page.eval(
            "[...during, original.matches(':defined'), broken.matches(':defined'), copy.matches(':defined')].join()"
        ),
        "false,false,false,true,false,true"
    );
}

#[test]
fn custom_elements_and_shadow_trees_work() {
    let mut page = page("<x-a n=1>light</x-a>");
    let log = page.run(
        "customElements.define('x-a', class extends HTMLElement {
            static observedAttributes = ['n'];
            constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<slot></slot>'; }
            connectedCallback() { console.log('connected', this.shadowRoot.firstChild.assignedNodes()[0]?.data) }
            disconnectedCallback() { console.log('disconnected') }
            attributeChangedCallback(...args) { console.log(...args) }
        });
        const x = document.createElement('x-a'); x.setAttribute('n', 2); document.body.append(x); x.remove();",
    );
    assert_eq!(log, "n null 1 null\nconnected light\nn null 2 null\nconnected undefined\ndisconnected");
}

#[test]
fn shadow_children_are_only_visible_to_internals_when_attached_for_the_component() {
    let mut page = page(
        "<x-card id=a></x-card><x-card id=b></x-card><x-card id=c></x-card>\
         <x-card id=d><template shadowrootmode=closed shadowrootclonable>from server</template></x-card>",
    );
    let log = page.run(
        "const first=a.attachShadow({mode:'open',clonable:true});
         b.attachShadow({mode:'closed',clonable:true});
         const late=document.createElement('x-card');
         customElements.define('x-card',class extends HTMLElement {
           constructor(){super();this.i=this.attachInternals();this.seen=this.i.shadowRoot}
         });
         late.attachShadow({mode:'open'});customElements.upgrade(late);
         console.log(a.shadowRoot===first,a.seen,b.seen,b.shadowRoot,late.seen);
         console.log(a.cloneNode(true).seen,b.cloneNode(true).seen);
         const root=c.attachShadow({mode:'closed',clonable:true});root.textContent='new';
         console.log(c.seen,c.i.shadowRoot===root,c.shadowRoot,c.cloneNode(false).seen.textContent);
         const copy=d.cloneNode(true);
         console.log(d.seen.textContent,copy.seen!==d.seen,copy.i.shadowRoot.textContent);
         const reused=d.attachShadow({mode:'closed'});
         console.log(reused===d.seen,reused===d.i.shadowRoot,reused.childNodes.length);
         customElements.define('x-now',class extends HTMLElement{
           constructor(){super();this.s=this.attachShadow({mode:'closed'});this.i=this.attachInternals()}
         });
         const now=document.createElement('x-now');console.log(now.s===now.i.shadowRoot);",
    );
    assert_eq!(
        log,
        "true null null null null\nnull null\nnull true null new\nfrom server true from server\ntrue true 0\ntrue"
    );
}

#[test]
fn shadow_children_upgrade_after_the_host_and_its_light_tree_when_cloned() {
    let mut page = page("<x-c id=outer><x-c id=light></x-c></x-c>");
    let log = page.run(
        "const order=[];
         customElements.define('x-c',class extends HTMLElement{
           constructor(){super();order.push(this.id)}
         });
         const options={mode:'open',clonable:true};
         const r=outer.attachShadow(options);
         r.innerHTML='<x-c id=inner></x-c><x-c id=last></x-c>';
         r.firstChild.attachShadow(options).innerHTML='<x-c id=nested></x-c>';
         order.length=0;
         const a=outer.cloneNode(true);
         console.log(order.join(),a.shadowRoot.firstChild.shadowRoot.firstChild.id);
         order.length=0;
         const b=outer.cloneNode(false);
         console.log(order.join(),b.children.length,b.shadowRoot.host===b);
         const other=document.implementation.createHTMLDocument();
         const c=other.importNode(outer,true),sub=c.shadowRoot.firstChild.shadowRoot;
         console.log(sub.ownerDocument===other,sub.firstChild.ownerDocument===other);",
    );
    assert_eq!(log, "outer,light,inner,nested,last nested\nouter,inner,nested,last 0 true\ntrue true");
}

#[test]
fn elements_can_have_a_registry_of_their_own() {
    let mut page = page(
        "<div id=host></div><div id=wild customelementregistry><x-a></x-a></div><iframe id=f></iframe>\
         <template id=tpl><x-a></x-a></template>",
    );
    let log = page.run(
        "class Page extends HTMLElement {}
         class Own extends HTMLElement {}
         const kind=e=>e instanceof Page?'page':e instanceof Own?'own':'none';
         const error=f=>{try{f();return 'fine'}catch(e){return e.name}};
         const customElementRegistry=new CustomElementRegistry(),options={customElementRegistry};
         customElements.define('x-a',Page);
         const early=document.createElement('x-a',options);
         host.append(early);
         console.log(kind(early),early.matches(':defined'));
         customElementRegistry.define('x-a',Own);
         console.log(kind(early),kind(document.createElement('x-a')),kind(document.createElement('x-a',options)));
         console.log(customElements.get('x-a')===Page,customElementRegistry.get('x-a')===Own,
           error(()=>customElementRegistry.define('x-b',class extends HTMLElement{},{extends:'p'})),
           error(()=>document.createElement('p',{customElementRegistry,is:'x-b'})),
           error(()=>document.createElement('p',{customElementRegistry:{}})),error(()=>new Own));
         const root=host.attachShadow({mode:'open',customElementRegistry});
         root.innerHTML='<x-a><x-a></x-a></x-a>';
         console.log([...root.querySelectorAll('x-a')].map(kind).join(),
           root.customElementRegistry===customElementRegistry,
           root.firstChild.customElementRegistry===customElementRegistry);
         const child=wild.firstChild;
         console.log(wild.customElementRegistry,child.customElementRegistry,kind(child));
         customElementRegistry.initialize(wild);
         console.log(wild.customElementRegistry===customElementRegistry,kind(child));
         console.log(kind(early.cloneNode()),kind(document.importNode(tpl.content,true).firstChild),
           kind(document.importNode(tpl.content,options).firstChild),
           error(()=>document.importNode(tpl,{customElementRegistry:null})));
         const other=f.contentWindow,plain=document.createElement('p');
         other.document.body.append(plain,early);
         console.log(plain.customElementRegistry===other.customElements,
           early.customElementRegistry===customElementRegistry);
         const outer=document.createElement('div'),empty=document.createElement('i',{customElementRegistry:null});
         empty.append(document.createElement('b',{customElementRegistry:null}));
         outer.append(empty,document.createElement('u',options));
         console.log(outer.innerHTML);
         console.log(document.customElementRegistry===customElements,
           document.implementation.createHTMLDocument().customElementRegistry);",
    );
    assert_eq!(
        log,
        "none false\nown page own\n\
         true true NotSupportedError NotSupportedError TypeError TypeError\n\
         own,own true true\nnull null none\ntrue own\nown page own TypeError\ntrue true\n\
         <i customelementregistry=\"\"><b></b></i><u customelementregistry=\"\"></u>\ntrue null"
    );
}

#[test]
fn objects_belong_to_what_they_were_made_from() {
    let mut page = page("<iframe id=f></iframe>");
    let log = page.run(
        "const w = f.contentWindow, d = w.document, own = Document.prototype;
         const of = (object, name) => object instanceof w[name] && !(object instanceof window[name]);
         console.log(of(own.createRange.call(d), 'Range'), of(own.createEvent.call(d, 'Event'), 'Event'),
           of(own.querySelectorAll.call(d, 'p'), 'NodeList'), of(own.createTextNode.call(d, ''), 'Text'));
         const plain = DOMImplementation.prototype.createHTMLDocument.call(d.implementation, '');
         console.log(of(plain, 'Document'), of(plain.documentElement, 'HTMLHtmlElement'));
         console.log(w.structuredClone.call(window, new w.Array) instanceof Array,
           w.structuredClone([]) instanceof w.Array);
         for (const from of [d, plain]) {
           const box = from.createElement('div');
           box.innerHTML = '<p a=b>text</p>';
           document.body.append(box);
           console.log(of(box.firstChild, 'HTMLParagraphElement'), of(box.firstChild.firstChild, 'Text'),
             of(box.firstChild.attributes[0], 'Attr'));
           box.innerHTML = '<i></i>';
           d.body.append(box);
           console.log(box.firstChild instanceof HTMLElement);
         }",
    );
    assert_eq!(log, "true true true true\ntrue true\ntrue true\ntrue true true\ntrue\ntrue true true\ntrue");
}

#[test]
fn objects_of_one_document_find_their_realm_at_once() {
    let source = "const root = document.createElement('div'), template = document.createElement('template');
         template.innerHTML = '<p class=a>1</p><p>2</p>';
         let seen = 0;
         for (let i = 0; i < 100; i++) {
           const row = document.createElement('div'), copy = document.importNode(template.content, true);
           row.innerHTML = '<b id=x><i>1</i></b>text';
           row.append(copy, row.firstChild.cloneNode(true), document.createTextNode('a'));
           root.append(row);
           row.classList.add('row');
           row.style.width = '1px';
           for (const node of [...row.childNodes, ...row.querySelectorAll('*'), ...row.attributes])
             seen += node instanceof Node;
           row.addEventListener('click', event => seen += event instanceof Event);
           row.click();
           seen += row.getBoundingClientRect() instanceof DOMRect;
         }
         seen";
    let count = |page: &mut Page, source: &str| {
        let before = page.world.home_lookups.get();
        let seen = page.eval(source);
        (seen, page.world.home_lookups.get() - before)
    };
    // The same in the only window and in one of several.
    let mut alone = page("");
    let (seen, lookups) = count(&mut alone, &format!("(0, eval)({source:?})"));
    assert!(lookups < 10, "{lookups}");
    let mut around = page("<iframe id=f></iframe><iframe></iframe>");
    let (inside, lookups) = count(&mut around, &format!("f.contentWindow.eval({source:?})"));
    assert_eq!(inside, seen);
    assert!(lookups < 10, "{lookups}");
}

#[test]
fn frozen_lists_need_nothing_that_scripts_can_replace() {
    let mut page = page("<p id=a></p>");
    let log = page.run(
        "Object.freeze = () => { throw 1 };
         a.ariaLabelledByElements = [a];
         console.log(Object.isFrozen(a.ariaLabelledByElements), Object.isFrozen(navigator.languages))",
    );
    assert_eq!(log, "true true");
}

#[test]
fn one_constructor_can_be_in_two_registries() {
    let mut page = page("<div id=host></div><div id=light></div>");
    let log = page.run(
        "let again=true;
         class Both extends HTMLElement {
           constructor(){
             if(again){again=false;light.innerHTML='<x-page></x-page>'}
             super();
           }
         }
         const registry=new CustomElementRegistry();
         customElements.define('x-page',Both);registry.define('x-own',Both);
         const root=host.attachShadow({mode:'open',customElementRegistry:registry});
         root.innerHTML='<x-own></x-own>';
         const show=e=>console.log(e.localName,e instanceof Both);
         show(root.firstChild);show(light.firstChild);show(new Both);",
    );
    assert_eq!(log, "x-own true\nx-page true\nx-page true");
}

#[test]
fn shadow_children_cross_documents_without_moving_their_root_or_host() {
    let mut page = page("<div id=h></div><iframe id=f></iframe>");
    let log = page.run(
        "const root=h.attachShadow({mode:'closed'}),dest=f.contentDocument,log=[];
         customElements.define('x-here',class extends HTMLElement{
           connectedCallback(){log.push('+')}
           disconnectedCallback(){log.push('-')}
           adoptedCallback(a,b){log.push(a===document,b===dest)}
         });
         const n=document.createElement('x-here');n.id='child';root.append(n,'tail');
         const attr=n.getAttributeNode('id');
         log.length=0;
         const result=dest.body.appendChild(root);
         console.log(result===root,root.host===h,root.parentNode,root.ownerDocument===document);
         console.log(root.childNodes.length,n===dest.body.firstChild,attr.ownerDocument===dest,
                     n.isConnected,n.ownerDocument===dest,log.join());
         root.innerHTML='<b>ok</b>';h.append(root);console.log(h.innerHTML,root.host===h);",
    );
    assert_eq!(log, "true true null true\n0 true true true true -,true,true,+\n<b>ok</b> true");
}

#[test]
fn shadow_children_preserve_replacement_records_and_live_range_boundaries() {
    let mut page = page("<div id=h></div><main id=m><em>old</em></main>");
    let log = page.run(
        "const root=h.attachShadow({mode:'open'}),watch=new MutationObserver(()=>{});
         const view=()=>watch.takeRecords().map(r=>[r.target===root,r.removedNodes.length,
           r.addedNodes.length,r.previousSibling===null,r.nextSibling===null].join()).join('/');
         root.innerHTML='<b>a</b><i>b</i>';
         const range=new Range(),old=new Range();old.selectNodeContents(root.lastChild);
         range.setStart(m,0);range.collapse(true);range.insertNode(root);
         console.log(range.startOffset,range.endOffset,range.toString(),old.startContainer===root,
                     old.startOffset,old.collapsed);
         range.collapse(true);range.insertNode(root);console.log(range.collapsed,range.endOffset);
         for(const n of [root,m])watch.observe(n,{childList:true});
         for(const replace of [()=>m.replaceChild(root,m.firstChild),()=>m.replaceChildren(root)]){
           m.innerHTML='<em>old</em>';root.innerHTML='<b>one</b><i>two</i>';
           watch.takeRecords();replace();console.log(m.textContent,view());
         }
         m.replaceChild(root,m.firstChild);console.log(m.textContent,root.host===h);",
    );
    let record = "onetwo true,2,0,true,true/false,1,2,true,true";
    assert_eq!(log, format!("0 2 ab true 0 true\ntrue 0\n{record}\n{record}\ntwo true"));
}

#[test]
fn shadow_children_check_cycles_and_document_structure_before_removal() {
    let mut page = page("<div id=h></div>");
    let log = page.run(
        "const root=h.attachShadow({mode:'open'}),doc=document.implementation.createHTMLDocument();
         root.innerHTML='<div></div><i></i>';
         const sub=root.firstChild.attachShadow({mode:'closed'}),temp=document.createElement('template');
         sub.append(temp);
         function error(fn){try{fn();return false}catch(e){return e.name}}
         console.log([()=>root.cloneNode(),()=>doc.importNode(root,true),()=>doc.adoptNode(root)].map(error).join());
         const blocked=[()=>root.appendChild(root),()=>root.append(h),()=>root.firstChild.append(root),
           ()=>sub.append(root),()=>temp.content.append(root),()=>h.moveBefore(root,null),
           ()=>doc.replaceChildren(root),()=>doc.appendChild(root)];
         console.log(blocked.every(f=>error(f)==='HierarchyRequestError'),root.children.length,doc.children.length);
         const first=root.firstChild;root.lastChild.remove();doc.replaceChildren(root);
         console.log(doc.documentElement===first,doc.doctype,root.host===h,sub.ownerDocument===doc);
         root.append('text');console.log(error(()=>doc.replaceChildren(root)),root.textContent);
         const frag=document.createDocumentFragment();frag.append(document.createElement('span'));
         doc.replaceChildren(frag);console.log(doc.documentElement.localName);
         doc.replaceChildren(document.doctype.cloneNode());console.log(doc.doctype.name,doc.documentElement);",
    );
    assert_eq!(
        log,
        "NotSupportedError,NotSupportedError,HierarchyRequestError\ntrue 2 1\ntrue null true true\n\
         HierarchyRequestError text\nspan\nhtml null"
    );
}

#[test]
fn shadow_children_reassign_slots_only_in_the_destination_tree() {
    let mut page = page("<div id=h><i>old</i></div><div id=m><i>new</i></div>");
    page.run(
        "const a=h.attachShadow({mode:'open'}),b=m.attachShadow({mode:'open'});
         const slot=document.createElement('slot');a.append(slot);",
    );
    assert_eq!(page.eval("slot.assignedNodes()[0].textContent"), "old");
    let log = page.run(
        "slot.onslotchange=()=>console.log('change',slot.assignedNodes()[0].textContent);
         b.appendChild(a);
         console.log(h.firstChild.parentNode===h,h.firstChild.assignedSlot,m.firstChild.assignedSlot===slot);",
    );
    assert_eq!(log, "true null true\nchange new");
}

#[test]
fn declarative_shadow_templates_reflect_slot_assignment() {
    let log = page("").run(
        "const t = document.createElement('template'), attr = 'shadowrootslotassignment';
         const read = () => console.log(t.getAttribute(attr), t.shadowRootSlotAssignment);
         read();
         t.setAttribute(attr, 'MaNuAl');
         read();
         for (const mode of ['named', 'manual', 'other']) {
             t.shadowRootSlotAssignment = mode;
             read();
         }",
    );
    assert_eq!(log, "null named\nMaNuAl manual\nnamed named\nmanual manual\nother named");
}

#[test]
fn declarative_shadow_markup_preserves_manual_slots_and_omits_the_default() {
    check(
        "<div id=a><template shadowrootmode=closed shadowrootslotassignment=manual \
         shadowrootclonable shadowrootserializable></template></div>\
         <div id=b><template shadowrootmode=open shadowrootslotassignment=named></template></div>",
        &[
            ("a.getHTML() === ''", "true"),
            (
                "a.getHTML({serializableShadowRoots: true})",
                concat!(
                    r#"<template shadowrootmode="closed" shadowrootserializable="" "#,
                    r#"shadowrootslotassignment="manual" shadowrootclonable=""></template>"#
                ),
            ),
            ("b.getHTML({shadowRoots: [b.shadowRoot]})", r#"<template shadowrootmode="open"></template>"#),
        ],
    );
}

#[test]
fn declarative_shadow_slots_stay_manual_when_components_are_restored_and_upgraded() {
    let mut page = page(
        "<section><x-card><template shadowrootmode=open shadowrootserializable \
         shadowrootslotassignment=MANUAL><slot></slot></template>\
         <i>first</i><b>second</b></x-card></section><div></div>",
    );
    let log = page.run(
        "const source = document.querySelector('section'), mount = document.querySelector('div');
         mount.setHTMLUnsafe(source.getHTML({serializableShadowRoots: true}));
         customElements.define('x-card', class extends HTMLElement {
             connectedCallback() {
                 const root = this.shadowRoot, slot = root.firstChild;
                 console.log(root.slotAssignment, slot.assignedNodes().length);
                 slot.assign(this.lastChild);
                 console.log(slot.assignedElements().map(n => n.textContent).join());
             }
         });",
    );
    assert_eq!(log, "manual 0\nsecond\nmanual 0\nsecond");
}

#[test]
fn observers_run_before_slots_and_new_signals_wait_for_the_next_notification() {
    let mut page = page("<div id=host></div>");
    page.run(
        "const log=[],root=host.attachShadow({mode:'open'});
         root.innerHTML='<slot></slot><slot name=second></slot>';
         root.addEventListener('slotchange',e=>log.push(e.target.name||'first'));
         new MutationObserver(()=>{
           log.push('observer');
           queueMicrotask(()=>log.push('tick'));
           const span=document.createElement('span');span.slot='second';host.append(span);
         }).observe(host,{attributes:true});
         host.append('text');host.title='changed';",
    );
    assert_eq!(page.eval("log.join()"), "observer,first,tick,second");
}

#[test]
fn slots_hear_about_their_content() {
    let mut page = page("<div id=h><i>a</i><b slot=x>b</b></div>");
    let mut told = |script: &str| {
        page.run(&format!("log = []; {script}"));
        page.eval("log.sort().join(' ')")
    };
    // The content was there before the slots.
    let start = "var log, root = h.attachShadow({ mode: 'open' });
        root.addEventListener('slotchange', e => log.push(e.target.id + e.target.assignedNodes().length));
        root.innerHTML = '<p><slot id=s></slot></p><slot id=x name=x></slot><slot id=y name=y>-</slot>'; log = []";
    assert_eq!(told(start), "s1 x1");
    assert_eq!(told("h.append('text')"), "s2");
    assert_eq!(told("h.append(document.createComment(''))"), "");
    assert_eq!(told("h.firstChild.slot = 'y'"), "s1 y1");
    assert_eq!(told("root.querySelector('#x').name = 'none'"), "x0");
    assert_eq!(told("root.querySelector('#x').name = 'x'"), "x1");
    // One in front takes the content, and gives it back.
    assert_eq!(told("n = document.createElement('slot'); n.id = 'n'; root.prepend(n)"), "n1 s0");
    assert_eq!(told("n.remove()"), "s1");
    assert_eq!(told("h.lastElementChild.remove(); root.querySelector('#x').append('own')"), "x0");
}

#[test]
fn expressions_find_nodes() {
    let mut page = page(
        "<ul id=u class='a b'><li>1</li><li id=two title=t>2 <b>x</b></li><li>30</li></ul>
         <svg><path id=p /></svg><!--c--><div><p>last</p></div>",
    );
    page.run(
        "var all = (path, from = document, names = null) => {
             const found = document.evaluate(path, from, names, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null);
             return Array.from({ length: found.snapshotLength }, (_, i) => found.snapshotItem(i))
                 .map(n => n.id || n.value || n.data || n.nodeName).join();
         };
         var one = (path, from = document) => {
             const r = document.evaluate(path, from);
             return [r.resultType, r.resultType == 1 ? r.numberValue : r.resultType == 2 ? r.stringValue : r.booleanValue].join(' ');
         };
         var fails = f => { try { f() } catch (e) { return e.name } };",
    );
    for (expression, expected) in [
        // Steps and predicates
        ("all('//li[2]')", "two"),
        ("all('//LI[@Title]/b/text()')", "x"),
        ("all('/html/body/ul/li[last()]/text()')", "30"),
        ("all('id(\"two u\")')", "u,two"),
        ("all('.//b/ancestor::*[2]')", "u"),
        ("all('//b/ancestor::*')", "HTML,BODY,u,two"),
        ("all('(//b/ancestor::*)[1]')", "HTML"),
        ("all('preceding-sibling::li | following-sibling::*/text()', two)", "LI,30"),
        ("all('//b/preceding::text()[1]')", "2 "),
        ("all('//li[. > 1 and not(@id)] | //li[1]')", "LI,LI"),
        ("all('//ul//*[1]')", "LI,B"),
        ("all('//*[contains(concat(\" \", normalize-space(@class), \" \"), \" b \")]')", "u"),
        ("all('//comment()')", "c"),
        ("all('@*', two)", "two,t"),
        ("all('@id/..', two)", "two"),
        ("all('/', two.getAttributeNode('id'))", "#document"),
        // Namespaces
        ("all('//path')", ""),
        ("all('//s:path', document, () => 'http://www.w3.org/2000/svg')", "p"),
        ("all('//s:*', document, { lookupNamespaceURI: () => 'http://www.w3.org/2000/svg' })", "svg,p"),
        ("fails(() => all('//s:path'))", "NamespaceError"),
        // Values
        ("one('count(//li) * 2 - 1 div 4')", "1 5.75"),
        ("one('sum(//li)')", "1 NaN"),
        ("one('-(3 mod -2) + --1')", "1 0"),
        ("one('string(//li[3] div 4)')", "2 7.5"),
        ("one('substring(\"12345\", 1.5, 2.6)')", "2 234"),
        ("one('translate(\"bar\", \"abc\", \"AB\")')", "2 BAr"),
        ("one('local-name(//*[@id=\"p\"])')", "2 path"),
        ("one('//li = 30 or 1 div 0 < 0')", "3 true"),
        ("one('//li != //li')", "3 true"),
        ("one('div div div', document.body)", "1 NaN"),
        // What is not right
        ("fails(() => one('//li['))", "SyntaxError"),
        ("fails(() => one('nothing()'))", "SyntaxError"),
        ("fails(() => one('(' .repeat(9999)))", "SyntaxError"),
        ("fails(() => all('1'))", "TypeError"),
        ("fails(() => one('count(1)'))", "TypeError"),
        // Iterators end when the page changes.
        ("(r = document.evaluate('//li', document), r.iterateNext(), r.iterateNext().id)", "two"),
        ("(document.createElement('i'), r.invalidIteratorState)", "false"),
        ("(u.append('new'), r.invalidIteratorState + fails(() => r.iterateNext()))", "trueInvalidStateError"),
        (
            "new XPathEvaluator().createExpression('//li').evaluate(document, 9).singleNodeValue.outerHTML",
            "<li>1</li>",
        ),
    ] {
        assert_eq!(page.eval(expression), expected, "{expression}");
    }
}

#[test]
fn a_checked_radio_joins_only_its_final_owner_and_tree() {
    let mut page = page(
        "<form id=f><input type=radio id=a name=plan value=a checked></form>
         <form id=g><input type=radio id=b name=plan value=b checked></form>
         <input type=radio id=c name=plan value=c checked>",
    );
    let result = page.run(
        "const moving = b;
         const snapshot = () => console.log(a.checked,b.checked,c.checked,JSON.stringify(new FormData(f).getAll('plan')));
         b.setAttribute('form','f'); snapshot();
         b.setAttribute('form','missing'); snapshot();
         c.checked=true; b.removeAttribute('form'); b.checked=true;
         f.moveBefore(b,null); snapshot();
         const host=document.createElement('div'); document.body.append(host);
         const root=host.attachShadow({mode:'open'});
         const x=c.cloneNode(); x.checked=true; root.append(x);
         root.moveBefore(b,null);
         console.log(a.checked,moving.checked,c.checked,x.checked);",
    );
    assert_eq!(
        result,
        "false true true [\"b\"]\nfalse true false []\nfalse true true [\"b\"]\nfalse true true false"
    );
}

#[test]
fn radio_history_restores_the_choice_over_a_new_default() {
    let mut old = page("<form><input type=radio name=ship id=air></form>");
    old.eval("air.checked=true");
    let previous = old.world.document.borrow();
    let mut saved = spook_bindings::filled(&previous, previous.root());
    let mut current = page(
        "<form id=f><input type=radio name=ship id=air value=air>
         <input type=radio name=ship id=road value=road checked></form>",
    );
    {
        let mut document = current.world.document.borrow_mut();
        let root = document.root();
        spook_bindings::fill_in(&mut document, root, &mut saved);
    }
    assert!(saved.is_empty());
    assert_eq!(current.eval("new FormData(f).getAll('ship').join()"), "air");
    assert_eq!(current.eval("(air.defaultChecked=true, air.defaultChecked=false, air.checked)"), "true");
    assert_eq!(current.eval("(f.reset(), new FormData(f).getAll('ship').join())"), "road");
}

#[test]
fn radio_defaults_reset_and_clicks_only_notify_on_new_selection() {
    let mut page = page(
        "<form id=f><input type=radio name=plan id=a checked><input type=radio name=plan id=b checked>
         <input type=text id=c name=plan checked></form>",
    );
    let result = page.run(
        "const state=()=>console.log(a.checked,b.checked,c.checked);
         state(); c.type='radio'; state(); c.name='other';
         a.defaultChecked=false; a.defaultChecked=true; state();
         b.checked=true; b.defaultChecked=false; state();
         f.reset(); state();
         let events=[];
         for(const type of ['click','input','change']) f.addEventListener(type,e=>events.push(type));
         a.click(); console.log(events.splice(0).join());
         b.click(); console.log(events.splice(0).join());
         a.onclick=e=>e.preventDefault(); a.click(); state();
         a.onclick=e=>{b.name='other';e.preventDefault()}; a.click(); state();",
    );
    assert_eq!(
        result,
        "false true true\nfalse false true\ntrue false true\nfalse true true\ntrue false true\n\
         click\nclick,input,change\nfalse true true\nfalse false true"
    );
}

#[test]
fn checkbox_activation_before_a_radio_type_change_keeps_the_explicit_choice() {
    check(
        "<input type=radio name=g id=a checked><input id=b name=g type=checkbox>",
        &[
            ("(b.click(),b.type='radio',b.checked && !a.checked)", "true"),
            ("(b.defaultChecked=true,b.defaultChecked=false,b.checked)", "true"),
            ("(a.defaultChecked=false,a.defaultChecked=true,a.checked && !b.checked)", "true"),
        ],
    );
}

#[test]
fn canceled_click_uses_the_final_input_type_and_the_pre_click_values() {
    for (from, to, expected) in [
        ("checkbox", "text", "true,false"),
        ("radio", "text", "true,false"),
        ("text", "checkbox", "false,true"),
        ("radio", "checkbox", "false,true"),
        ("checkbox", "checkbox", "false,true"),
        ("checkbox", "radio", "false,false"),
    ] {
        let mut page = page(&format!("<input id=q type={from} name=plan>"));
        let script = format!(
            "q.indeterminate = true;
             q.oninput = q.onchange = e => console.log(e.type);
             q.onclick = e => {{
                 q.type = '{to}';
                 q.checked = true;
                 q.indeterminate = false;
                 e.preventDefault();
             }};
             q.click();
             console.log([q.checked,q.indeterminate].join());"
        );
        assert_eq!(page.run(&script), expected, "{from} to {to}");
    }
}

#[test]
fn canceled_radio_click_restores_only_a_peer_still_in_the_current_group() {
    for (change, expected) in [
        ("", "true,false,false"),
        ("prior.name = 'other'", "false,false,true"),
        ("prior.setAttribute('form', 'other')", "false,false,true"),
        ("prior.remove()", "false,false,true"),
        ("prior.type = 'checkbox'", "false,false,true"),
        ("target.name = 'other'", "false,false,true"),
        ("other.append(prior, target)", "true,false,true"),
    ] {
        let mut page = page(
            "<form><input type=radio name=g checked><input type=radio name=g>
             <input type=radio name=g></form><form id=other></form>",
        );
        let script = format!(
            "const [prior,target,third] = document.querySelectorAll('input');
             document.addEventListener('input', e => console.log(e.type));
             document.addEventListener('change', e => console.log(e.type));
             const state = () => [prior.checked,target.checked,third.checked].join();
             target.onclick = e => {{
                 console.log(state());
                 third.checked = true;
                 {change};
                 e.preventDefault();
             }};
             target.click();
             console.log(state());"
        );
        assert_eq!(page.run(&script), format!("false,true,false\n{expected}"), "{change}");
    }
}

#[test]
fn radio_groups_follow_nested_insertions_and_duplicate_form_ids() {
    let mut page = page(
        "<form id=ship><input id=a name=plan type=radio checked></form>
         <input id=b name=plan type=radio checked>
         <input id=c name=plan type=radio form=ship>",
    );
    let result = page.run(
        "const form = document.forms[0], box = document.createElement('div');
         box.innerHTML = '<p><input type=checkbox name=plan checked></p>';
         const choice = box.querySelector('input');
         choice.type = 'radio';
         form.append(box);
         console.log(a.checked,choice.checked,b.checked);
         c.checked = true;
         console.log(choice.checked,c.checked,b.checked);
         const block = document.createElement('div');
         block.innerHTML = '<section><span id=ship></span></section>';
         document.body.prepend(block);
         console.log(c.form === null,c.checked,b.checked);
         a.checked = true;
         block.remove();
         console.log(c.form === form,c.checked,a.checked);",
    );
    assert_eq!(result, "false true true\nfalse true true\ntrue true false\ntrue true false");
}

#[test]
fn email_values_normalize_domains_without_changing_default_attributes() {
    let mut page = page(
        "<form id=f><input name=user type=email id=q value=' Test+1@お.com '>
         <input id=cc name=copy type=email multiple value=' A@exämle.com , B@EXAMPLE.org '></form>",
    );
    let output = page.run(
        "console.log(q.value,q.validity.valid,q.defaultValue===' Test+1@お.com ');
         console.log(cc.value,cc.validity.valid,new FormData(f).get('copy'));
         q.setAttribute('value','user@お.com'); console.log(q.value);
         q.value='  local@EXAMPLE.org  '; console.log(q.value);
         f.reset(); console.log(q.value);
         const t=document.createElement('input');t.setAttribute('value','C@お.com');t.type='email';
         console.log(t.value,t.validity.valid);
         cc.value=' x@お.com, y@お.com '; console.log(cc.value);",
    );
    assert_eq!(
        output,
        "Test+1@xn--t8j.com true true\nA@xn--exmle-hra.com,B@EXAMPLE.org true A@xn--exmle-hra.com,B@EXAMPLE.org\n\
         user@xn--t8j.com\nlocal@EXAMPLE.org\nuser@xn--t8j.com\nC@xn--t8j.com true\nx@xn--t8j.com,y@xn--t8j.com"
    );
}

#[test]
fn email_conversion_preserves_invalid_addresses_for_correction() {
    let mut page = page("<input type=email id=q>");
    let output = page.run(
        "for(const value of ['é@お.com','bad name@ö.com','a@b@ö.com','a@\\u200d.com','a@-ö.com',
                              'a@b%2eö.com','a@お.com,','a@お..com']){
             q.value=value;console.log(q.value===value,q.validity.typeMismatch);
         }",
    );
    assert_eq!(output, ["true true"; 8].join("\n"));
}

#[test]
fn radio_groups_follow_id_targets_and_detached_forms() {
    let mut page = page(
        "<form id=target></form><form id=target><input type=radio name=g id=a checked></form>
         <input type=radio name=g id=b form=target checked><input type=radio name=g id=c checked>",
    );
    let result = page.run(
        "document.forms[0].id='changed';
         console.log(a.checked,b.checked,c.checked,b.form===a.form);
         const box=document.createElement('div');
         const pair='<input name=g type=radio checked><input name=g type=radio checked>';
         box.innerHTML=pair; console.log(...Array.from(box.children, x=>x.checked));
         const form=document.createElement('form');
         form.append(...box.children); console.log(...Array.from(form.children,x=>x.checked));
         form.innerHTML=pair; console.log(...Array.from(form.children,x=>x.checked));
         const [inside,moving]=form.children;
         moving.setAttribute('form','changed'); document.body.append(form);
         inside.checked=true; moving.checked=true; form.remove();
         console.log(inside.checked,moving.checked,moving.form===form);",
    );
    assert_eq!(result, "false true true true\ntrue true\nfalse true\nfalse true\nfalse true true");
}

#[test]
fn numeric_steps_follow_decimal_precision_with_silent_script_updates() {
    let mut page = page("<input id=n type=number>");
    let result = page.run(
        "let events = 0;
         n.oninput = n.onchange = () => events++;
         n.step = '0.3'; n.value = '1.2'; n.stepDown(); console.log(n.value);
         n.min = '-0.01'; n.step = '1e-2'; n.value = '0';
         for (let i=0; i<100; ++i) n.stepUp();
         console.log(n.value,n.validity.valid);
         n.stepDown(101); console.log(n.value);
         n.min = '0.01'; n.max = '0.31'; n.step = '0.1'; n.value = '0.17';
         n.stepUp(); console.log(n.value); n.stepUp(9); console.log(n.value);
         n.step = '5e-12'; n.min=''; n.value='1.5e-11'; n.stepDown(); console.log(n.value);
         console.log(events);",
    );
    assert_eq!(result, "0.9\n1 true\n-0.01\n0.21\n0.31\n1e-11\n0");
}

#[test]
fn numeric_steps_distinguish_empty_fields_from_numbers_outside_the_bounds() {
    check(
        "<input id=n type=number min=7><input id=m type=number max=-5>",
        &[
            ("(n.stepDown(),n.value)", "7"),
            ("(n.value='3',n.stepDown(),n.value)", "3"),
            ("(n.stepUp(),n.value)", "7"),
            ("(n.max='2',n.stepUp(),n.value)", "7"),
            ("(m.stepUp(),m.value)", "-5"),
            ("(m.value='0',m.stepUp(),m.value)", "0"),
            ("(m.stepDown(),m.value)", "-5"),
            ("(m.max='1e308',m.step='1e308',m.value='1e308',m.stepUp(),m.valueAsNumber)", "1e+308"),
        ],
    );
}

#[test]
fn calendar_fields_expose_utc_dates_and_iso_weeks() {
    let mut page = page(
        "<form id=f><input id=d name=day type=date><input id=m type=month>
         <input id=w type=week><input id=t type=time></form>",
    );
    let result = page.run(
        "let changes = 0;
         f.oninput = f.onchange = () => changes++;
         const when = new Date('2021-01-01T20:04:03.015Z');
         for (const field of [d,m,w,t]) {
           field.valueAsDate = when;
           console.log(field.value, field.valueAsDate.toISOString());
         }
         w.stepUp();
         console.log(w.value, w.valueAsDate.toISOString());
         t.valueAsDate = new Date(-1);
         console.log(t.value, t.valueAsNumber);
         m.valueAsDate = new Date(-1);
         console.log(m.value, m.valueAsNumber, m.valueAsDate.toISOString());
         console.log(new FormData(f).get('day'), changes);",
    );
    assert_eq!(
        result,
        "2021-01-01 2021-01-01T00:00:00.000Z\n2021-01 2021-01-01T00:00:00.000Z\n\
         2020-W53 2020-12-28T00:00:00.000Z\n20:04:03.015 1970-01-01T20:04:03.015Z\n\
         2021-W01 2021-01-04T00:00:00.000Z\n23:59:59.999 86399999\n\
         1969-12 -1 1969-12-01T00:00:00.000Z\n2021-01-01 0"
    );
}

#[test]
fn calendar_fields_check_the_internal_date_slot_and_use_the_original_constructor() {
    let mut page = page("<input id=d type=date required><input id=local type=datetime-local><input id=q>");
    let result = page.run(
        "const NativeDate = Date;
         const chosen = new Date('0024-02-29T23:59:00Z');
         chosen.valueOf = chosen.getTime = () => { throw Error('hook') };
         globalThis.Date = function() { throw Error('constructor') };
         d.valueAsDate = chosen;
         const a = d.valueAsDate;
         console.log(d.value, a instanceof NativeDate, a !== d.valueAsDate);
         a.setTime(0);
         const failure = (field, value) => {
           try { field.valueAsDate = value; return 'accepted' } catch(e) { return e.name }
         };
         console.log(failure(d, Object.create(NativeDate.prototype)), failure(d, new Proxy(chosen, {})), d.value);
         console.log(local.valueAsDate, failure(local, chosen), failure(q, null));
         for (const value of [null, new NativeDate(NaN), undefined]) {
           d.valueAsDate = chosen;
           d.valueAsDate = value;
           console.log(d.valueAsDate === null, d.validity.valueMissing);
         }",
    );
    assert_eq!(
        result,
        "0024-02-29 true true\nTypeError TypeError 0024-02-29\nnull InvalidStateError InvalidStateError\n\
         true true\ntrue true\ntrue true"
    );
}

#[test]
fn calendar_times_normalize_local_strings_and_wrap_before_integer_conversion() {
    check(
        "<input id=local type=datetime-local value='2026-11-02 14:00:00.000'><input id=t type=time>",
        &[
            ("local.value", "2026-11-02T14:00"),
            ("(local.value='2020-02-29T01:05:00.090', local.value)", "2020-02-29T01:05:00.09"),
            ("(local.value='2020-03-01T09:20:00.001', local.value)", "2020-03-01T09:20:00.001"),
            ("(t.valueAsNumber=2**64, t.valueAsNumber === (2**64 % 86400000))", "true"),
            ("(t.valueAsNumber=-1, t.value)", "23:59:59.999"),
        ],
    );
}

#[test]
fn forms_have_controls_from_anywhere_in_order() {
    let names = "k.length + [...new FormData(k).keys()].join('')";
    check(
        "<input name=a form=f><form id=f><input name=b><input name=c form=g><input name=d></form>
         <form id=g></form><input name=e form=f>",
        &[
            (format!("(globalThis.k = f, {names})").as_str(), "4abde"),
            ("g.length + [...new FormData(g).keys()].join('')", "1c"),
            (format!("(document.body.append(k), {names})").as_str(), "4aebd"),
            (format!("(k.remove(), {names})").as_str(), "3bcd"),
        ],
    );
}

#[test]
fn collections_follow_all_that_changes_them() {
    check(
        "<form id=f><input id=a value=1><input id=b type=hidden></form><input id=c><label id=l>x</label>
         <select id=s multiple><option id=o value=1><option></select><p id=p></p>",
        &[
            ("(globalThis.e = f.elements, globalThis.d = s.selectedOptions, e.length)", "2"),
            (
                "[...e].map((n, i) => (e[i].value = i, e[i].setAttribute('style', ''), e.length)).join('')",
                "22",
            ),
            ("(c.setAttribute('form', 'f'), e.length)", "3"),
            ("(b.type = 'image', e.length)", "2"),
            ("(f.id = 'g', e.length)", "1"),
            ("(p.append(g), g.append(c), c.removeAttribute('form'), e.length)", "2"),
            ("(globalThis.t = a.labels, t.length)", "0"),
            ("(l.htmlFor = 'a', t.length)", "1"),
            ("(a.id = 'z', t.length)", "0"),
            ("(o.selected = true, d.length)", "1"),
            ("(o.selected = false, d.length)", "0"),
            ("(o.setAttribute('value', 2), o.setAttribute('selected', ''), d.length)", "0"),
            ("(globalThis.k = document.getElementsByClassName('k'), k.length)", "0"),
            ("(p.className = 'k', k.length)", "1"),
            ("(p.textContent = 'x', p.childNodes.length + e.length + document.forms.length)", "3"),
        ],
    );
}

#[test]
fn pictures_find_what_is_in_them_by_id() {
    check(
        "<p id=a></p><svg id=s><g id=''><rect id=a></rect></g><rect name=b></rect><g id=b></g><g id=a></g></svg>",
        &[
            ("s.getElementById('a').localName", "rect"),
            ("s.getElementById('b').localName", "g"),
            ("s.getElementById('s')", "null"),
            ("s.getElementById('')", "null"),
        ],
    );
}

#[test]
fn forms_have_values() {
    check(
        "<form id=f><input name=t value=a><input type=checkbox name=c checked><select name=s><option>1<option selected>2</select>
        <textarea name=x>\nline</textarea><input type=number name=n value=3 max=5><button name=b value=v>go</button></form>",
        &[
            ("new URLSearchParams(new FormData(f))", "t=a&c=on&s=2&x=line&n=3"),
            ("f.elements.length + f.t.value + f.s.selectedIndex", "6a1"),
            ("(f.t.value = 'b', f.t.getAttribute('value') + f.t.value + f.t.selectionStart)", "ab1"),
            ("(f.n.stepUp(2), f.n.valueAsNumber + ' ' + f.checkValidity())", "5 true"),
            ("(f.n.value = 9, f.n.validity.rangeOverflow)", "true"),
            ("(f.reset(), f.t.value + f.n.value)", "a3"),
            ("(f.onsubmit = e => { e.preventDefault(); console.log(e.submitter.name) }, f.requestSubmit(f.b))", "b\nundefined"),
        ],
    );
}

#[test]
fn option_text_and_posted_values_use_html_content_and_unqualified_attributes() {
    let mut page = page("<form id=f><select id=s name=city><option id=q></select></form>");
    let result = page.run(
        "const img=document.createElement('img'), span=document.createElement('span');
         img.alt='ignored'; img.append('private'); span.append('Pa',img,'ris ');
         const svg=document.createElementNS('http://www.w3.org/2000/svg','script');
         const text=document.createElementNS(null,'script');
         svg.append('void 42'); text.append(' East ');
         q.append(span,svg,text); q.setAttributeNS('urn:map','label','map'); q.setAttributeNS('urn:map','value','code');
         const log=()=>console.log([q.text,q.label,q.value,s.value,new FormData(f).get('city')].join('|'));
         log(); q.label=''; q.value=''; log(); q.label='City'; q.value='par'; log();",
    );
    assert_eq!(
        result,
        "Paris East|Paris East|Paris East|Paris East|Paris East\nParis East||||\nParis East|City|par|par|par"
    );
}

#[test]
fn option_setters_dirty_only_the_chosen_item_and_reset_restores_defaults() {
    for action in ["s.value='blue'", "s.selectedIndex=1", "s.options.selectedIndex=1", "b.selected=true"] {
        let mut page = page("<form id=f><select id=s name=color></select></form>");
        let result = page.run(&format!(
            "const a=new Option('red'), b=new Option('blue'), l=s.selectedOptions;
             s.append(a,b);
             const log=()=>console.log(s.value, l===s.selectedOptions, l.length, l[0]===b);
             log(); b.defaultSelected=true; log();
             {action}; b.defaultSelected=false; log();
             const data=new FormData(f);
             a.defaultSelected=true; log();
             b.defaultSelected=true; log();
             f.reset(); log(); b.defaultSelected=false; log();
             console.log(data.get('color'), new FormData(f).get('color'))"
        ));
        assert_eq!(
            result,
            "red true 1 false\nblue true 1 true\nblue true 1 true\nred true 1 false\n\
             red true 1 false\nblue true 1 true\nred true 1 false\nblue red",
            "{action}"
        );
    }
}

#[test]
fn option_defaults_and_dirty_selection_survive_cloning_and_mode_changes() {
    let mut page = page("<form id=f><select id=s name=mode multiple></select></form>");
    let result = page.run(
        "const a=new Option('A','a',true), b=new Option('B','b',false,true);
         s.append(a,b);
         const values=()=>console.log([...s.selectedOptions].map(o=>o.value).join(',')||'-');
         values(); a.defaultSelected=false; a.defaultSelected=true; values();
         s.multiple=false; values(); s.multiple=true; values();
         b.selected=true; b.defaultSelected=true;
         const copy=b.cloneNode(); copy.defaultSelected=false;
         console.log(copy.selected,copy.defaultSelected);
         f.reset(); values(); b.defaultSelected=false; values();
         a.selected=false; values(); s.size=3; s.multiple=false; values();
         s.size=1; values(); s.multiple=true; values();",
    );
    assert_eq!(result, "b\na,b\nb\nb\ntrue false\na,b\na\n-\n-\na\na");
}

#[test]
fn option_removal_refreshes_live_choices_and_moving_a_group_updates_both_forms() {
    let mut page = page(
        "<form id=f><select id=s name=item><option>A<option>B</select></form>
         <form id=g><select id=t name=item><option selected>C</select></form>",
    );
    let result = page.run(
        "const l=s.selectedOptions, r=t.selectedOptions, b=s.options[1];
         const log=()=>console.log(l.length,s.value||'-',r.length,t.value);
         s.selectedIndex=-1; s.append(document.createElement('div')); b.value='new'; log();
         b.remove(); log();
         const group=document.createElement('optgroup'), wrap=document.createElement('div');
         const x=new Option('X','x',false,true), y=new Option('Y','y',false,true);
         wrap.append(x,y); group.append(wrap); s.prepend(group); log();
         const data=new FormData(f); t.moveBefore(group,t.firstChild); log();
         console.log(y.form===g, x.selected, y.selected, data.get('item'), new FormData(g).get('item'));
         group.remove(); log(); console.log(y.selected, y.form===null);",
    );
    assert_eq!(result, "0 - 1 C\n1 A 1 C\n1 y 1 C\n1 A 1 y\ntrue false true y y\n1 A 1 C\ntrue true");
}

#[test]
fn option_bulk_removal_keeps_the_choice_on_the_detached_rows() {
    for clear in ["host.replaceChildren()", "host.textContent=''", "host.innerHTML=''"] {
        for tag in ["select", "optgroup", "div"] {
            let mut page = page("<form id=f><select id=s name=place></select></form>");
            let result = page.run(&format!(
                "const host='{tag}'==='select'?s:document.createElement('{tag}');
                 if (host!==s) s.append(host,new Option('Other'));
                 const rows=['Red','Green','Blue','Gold'].map(x=>new Option(x));
                 host.append(...rows); s.selectedIndex=1;
                 const choices=s.selectedOptions;
                 const log=()=>console.log(s.value||'-',choices.length,rows.map(r=>+r.selected).join(''));
                 log(); {clear}; log(); host.append(...rows); log();
                 console.log(new FormData(f).get('place'));"
            ));
            let expected = if tag == "select" {
                "Green 1 0100\n- 0 0100\nGreen 1 0100\nGreen"
            } else {
                "Green 1 0100\nOther 1 0111\nGold 1 0001\nGold"
            };
            assert_eq!(result, expected, "{tag}: {clear}");
        }
    }
}

#[test]
fn option_bulk_removal_preserves_defaults_while_individual_removals_pick_a_fallback() {
    let mut page = page("<select id=s><option>A<option selected>B<option>C</select>");
    let result = page.run(
        "const rows=[...s.options];
         s.replaceChildren(new Option('New'));
         console.log(s.value,rows.map(r=>+r.selected).join(''));
         s.append(...rows); console.log(s.value);
         rows[1].remove(); console.log(s.value,rows[1].selected);
         s.options[0].remove(); console.log(s.value,rows[0].selected);
         rows[0].textContent='Alpha'; console.log(s.value);
         rows[0].remove(); console.log(s.value,rows[2].selected);",
    );
    assert_eq!(result, "New 010\nB\nNew true\nA true\nAlpha\nC true");
}

#[test]
fn option_collections_ignore_nested_lists_separators_and_extra_groups() {
    let mut page = page("<form id=f><select multiple name=item id=s></select></form>");
    let result = page.run(
        "const group=document.createElement('optgroup'), wrap=document.createElement('div');
         const l=s.selectedOptions, all=s.options, a=new Option('A','a',true,true);
         group.disabled=true; s.append(group); group.append(wrap); wrap.append(a);
         for(const tag of ['hr','datalist','option','select','optgroup']){
             const host=document.createElement(tag); wrap.append(host);
             const extra=new Option('Wrong','wrong',true,true); host.append(extra);
         }
         console.log(all.length,l.length,l[0]===a,a.matches(':disabled'),new FormData(f).has('item'));
         s.append(wrap); console.log(l.length,new FormData(f).getAll('item').join());",
    );
    assert_eq!(result, "2 1 true true false\n2 a,wrong");
}

#[test]
fn option_placeholder_can_be_wrapped_but_not_grouped() {
    let mut page = page("<form id=f><select required id=s></select></form>");
    let result = page.run(
        "const wrap=document.createElement('div'), group=document.createElement('optgroup');
         const a=new Option('Choose',''); wrap.append(a,group); s.append(wrap);
         const log=()=>console.log(a.selected,s.checkValidity(),s.matches(':invalid'));
         log(); group.moveBefore(a,null); log(); wrap.moveBefore(a,group); log();",
    );
    assert_eq!(result, "true false true\ntrue true false\ntrue false true");
}

#[test]
fn selectedcontent_follows_each_option_that_the_parser_finishes() {
    let markup = "<!doctype html><script>
            const log = [], text = nodes => [...nodes].map(n => n.textContent).join('');
            new MutationObserver(records => {
                for (const r of records)
                    if (r.target.localName === 'selectedcontent' && r.target.closest('#a'))
                        log.push(text(r.removedNodes) + '>' + text(r.addedNodes));
            }).observe(document, {childList: true, subtree: true});
            const shown = id => document.querySelector('#' + id + ' selectedcontent').innerHTML;
        </script>
        <select id=a><button><selectedcontent></selectedcontent></button>
            <option><b>one</b><option>two<option selected>three</select>
        <select id=b><button><selectedcontent></selectedcontent></button><b><option>X<div>Y</b>Z</select>
        <select id=c><option>first</option><button><selectedcontent></selectedcontent></button></select>
        <select id=d multiple><button><selectedcontent></selectedcontent></button>
            <option selected>p</option><option>q<script>console.log(shown('d') || 'empty')</script></option>
        </select>
        <script>
            console.log(log.join('|'));
            console.log(shown('a'), shown('b'), shown('c'), shown('d'));
        </script>";
    // An option without an end tag is copied before the next one is there,
    // and the adoption agency moves the block only after that.
    assert_eq!(
        common::output(markup, &[]),
        "empty\n>one|one>|>three\n\
         three X<div>Y</div> first <option selected=\"\">p</option><option>q</option>"
    );
}

#[test]
fn selectedcontent_shows_an_option_that_the_input_ends_in() {
    let show = "<button><selectedcontent id=c></selectedcontent></button>";
    for (markup, shown) in [
        (format!("<select>{show}<option>x"), "x"),
        (format!("<select>{show}<option>x<script>1"), "x"),
        (format!("<select multiple>{show}<option>x"), "<option>x</option>"),
    ] {
        assert_eq!(page(&markup).eval("c.innerHTML"), shown);
    }
}

#[test]
fn selectedcontent_updates_at_once_for_choices_and_later_for_removals_and_moves() {
    let mut page = page(
        "<form id=f><select id=s><button><selectedcontent id=c></selectedcontent></button>
         <option>one</option><option>two</option><option>three</option></select></form>
         <select id=t><button id=other></button><option>elsewhere</option></select>",
    );
    let result = page.run(
        "const seen = [], say = () => seen.push(c.innerHTML || '-');
         const [one, two, three] = s.options;
         say(); two.setAttribute('selected', ''); say();
         s.value = 'three'; say(); s.selectedIndex = 0; say(); three.selected = true; say();
         f.reset(); say(); s.selectedIndex = -1; say(); s.append(new Option('four')); say();
         // An update that is already queued takes later changes along, so that
         // the observer can hear of them before the promise does.
         let told = 0;
         const watch = new MutationObserver(records => told += records.length);
         const count = () => { seen.push(told + watch.takeRecords().length); told = 0; };
         watch.observe(c, {childList: true});
         s.append(new Option('five')); count();
         s.append(new Option('six'), new Option('seven', '7', true, true)); say(); count();
         s.options[s.length - 1].remove(); one.remove(); say();
         Promise.resolve().then(() => {
             say(); count();
             other.moveBefore(c, null); say();
             return Promise.resolve();
         }).then(() => { say(); console.log(seen.join()) });",
    );
    assert_eq!(result, "one,two,three,one,three,two,-,one,0,seven,1,seven,two,1,two,elsewhere");
}

#[test]
fn selectedcontent_of_several_choices_keeps_its_copies_until_the_options_change() {
    let mut page = page(
        "<select id=s multiple><button><selectedcontent id=c></selectedcontent></button>
         <option>a<i>b</i></option><option selected>c</option></select>",
    );
    let result = page.run(
        "const mark = o => o.textContent + (o.matches(':checked') ? '*' : '');
         const text = () => [...c.children].map(mark).join('');
         const seen = [text()], copies = [...c.children];
         s.options[0].selected = true;
         seen.push(text(), copies.every((copy, i) => copy === c.children[i]), s.options.length);
         copies[1].selected = false;
         seen.push(text(), s.selectedOptions.length);
         s.append(new Option('d')); seen.push(text());
         Promise.resolve().then(() => {
             seen.push(text());
             s.options[1].selected = false; s.multiple = false; seen.push(c.innerHTML);
             s.multiple = true; seen.push(text());
             console.log(seen.join(' '));
         });",
    );
    assert_eq!(result, "abc* ab*c* true 2 ab*c 2 ab*c ab*c*d a<i>b</i> ab*cd");
}

#[test]
fn selectedcontent_runs_component_reactions_before_the_choice_returns_and_copies_no_scripts() {
    let mut page = page("<div id=host></div>");
    let result = page.run(
        "const log = [];
         customElements.define('e-l', class extends HTMLElement {
             connectedCallback() {
                 log.push('+' + this.textContent + (this.closest('selectedcontent') ? 'c' : ''));
             }
             disconnectedCallback() { log.push('-' + this.textContent) }
         });
         host.innerHTML = `<select><button><selectedcontent></selectedcontent></button>
             <option><e-l>0</e-l></option><option><e-l>1</e-l><script>log.push('ran')<\\/script></option></select>`;
         const select = host.firstChild;
         log.length = 0;
         select.selectedIndex = 1;
         log.push(select.querySelector('selectedcontent').innerHTML);
         select.options[1].remove();
         log.push('removed');
         Promise.resolve().then(() => console.log(log.join()));",
    );
    assert_eq!(result, "+1c,-0,<e-l>1</e-l>,-1,removed,+0c,-1");
}

#[test]
fn selectedcontent_waits_for_a_document_and_ignores_nested_lists() {
    let mut page = page("<div id=host></div>");
    let result = page.run(
        "const make = markup => {
             const div = document.createElement('div');
             div.innerHTML = `<select>${markup}</select>`;
             return div.firstChild;
         };
         const show = '<button><selectedcontent></selectedcontent></button>';
         const shown = select => select.querySelector('selectedcontent').innerHTML || '-';
         const late = make('<option>a</option>' + show), early = make(show + '<option>a<option selected>b');
         console.log(shown(late), shown(early));
         host.append(late); console.log(shown(late));
         const inner = make(show + '<option>x<option>y');
         late.append(inner); inner.value = 'y';
         console.log(shown(inner), late.length);
         inner.remove(); inner.value = 'y'; console.log(shown(inner));
         const option = new Option('own', '', true, true);
         late.querySelector('selectedcontent').append(option);
         console.log(late.length, late.value, late.querySelector('selectedcontent').constructor.name);",
    );
    assert_eq!(result, "- b\na\nx 1\ny\n1 a HTMLSelectedContentElement");
}

#[test]
fn selectedcontent_is_up_to_date_when_the_page_hears_of_a_pick() {
    let mut page = page(
        "<select id=s><button><selectedcontent id=c></selectedcontent></button>
         <option>one</option><option id=o>two</option></select>",
    );
    page.run("var heard = []; s.oninput = s.onchange = e => heard.push(e.type + c.innerHTML)");
    let [select, option] = ["s", "o"].map(|id| {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), id).unwrap()
    });
    let world = page.world.clone();
    spook_bindings::pick_choice(&mut page.vm, &world, select, option);
    assert_eq!(page.eval("heard.join()"), "inputtwo,changetwo");
}

#[test]
fn option_history_restores_changes_without_recording_automatic_defaults() {
    let markup = "<form id=f><select id=one name=dest><option>A<option>B</select>
                  <select id=many multiple><option>X<option>Y</select></form>";
    let mut old = page(markup);
    let saved = |page: &Page| {
        let doc = page.world.document.borrow();
        spook_bindings::filled(&doc, doc.root())
    };
    assert!(saved(&old).is_empty());
    assert_eq!(
        old.run("one.value='B';many.options[1].selected=true;console.log(one.value+many.value)"),
        "BY"
    );
    let mut values = saved(&old);
    assert_eq!(values.len(), 2);
    let mut restored = page(markup);
    {
        let mut doc = restored.world.document.borrow_mut();
        let root = doc.root();
        spook_bindings::fill_in(&mut doc, root, &mut values);
    }
    assert!(values.is_empty());
    assert_eq!(restored.eval("one.value+many.value"), "BY");
    assert_eq!(restored.eval("(one.selectedOptions[0].defaultSelected=true,one.value)"), "B");
    assert_eq!(restored.eval("(one.selectedOptions[0].defaultSelected=false,one.value)"), "B");
    assert_eq!(restored.eval("(f.reset(),one.value+many.value)"), "A");
    assert!(saved(&restored).is_empty());
}

#[test]
fn option_history_preserves_an_empty_dropdown_and_repeated_values() {
    let markup = "<form id=f><select id=s name=town><option>York<option>Bath</select>
                  <select id=t multiple name=item><option>X<option>X<option>X</select></form>";
    let mut old = page(markup);
    assert_eq!(old.run("s.selectedIndex=-1;t.options[0].selected=true;t.options[1].selected=true"), "");
    let previous = old.world.document.borrow();
    let mut saved = spook_bindings::filled(&previous, previous.root());
    assert_eq!(saved.len(), 2);
    let mut restored = page(markup);
    {
        let mut doc = restored.world.document.borrow_mut();
        let root = doc.root();
        spook_bindings::fill_in(&mut doc, root, &mut saved);
    }
    assert!(saved.is_empty());
    let entries = "new URLSearchParams(new FormData(f))";
    assert_eq!(restored.eval(entries), "item=X&item=X");
    assert_eq!(restored.eval("(f.reset(),s.value+t.value)"), "York");
}

#[test]
fn required_select_distinguishes_empty_options_from_placeholders() {
    check(
        "<form id=f><select required id=s><option value=''>Choose<option value=''>None</select></form>
         <select required id=g><optgroup label='Items'><option value=''>None</optgroup></select>",
        &[
            (
                "(f.onsubmit = e => { e.preventDefault(); console.log('sent') }, f.requestSubmit())",
                "undefined",
            ),
            ("s.validity.valueMissing", "true"),
            ("(s.selectedIndex = 1, f.requestSubmit())", "sent\nundefined"),
            ("g.checkValidity()", "true"),
            ("(s.selectedIndex = 0, s.size = 2, s.checkValidity())", "true"),
            ("(s.size = 1, s.multiple = true, s.checkValidity())", "true"),
            ("(s.selectedIndex = -1, s.validity.valueMissing)", "true"),
        ],
    );
}

#[test]
fn multiple_email_pattern_checks_each_address() {
    check(
        "<input id=m type=email multiple pattern='[a-z]+@example[.]org'>
         <input id=t multiple pattern='a,b' value='a,b'>",
        &[
            ("(m.value = 'a@example.org, b@example.org', m.checkValidity())", "true"),
            ("(m.value = 'a@example.org,b@example.net', m.validity.patternMismatch)", "true"),
            ("(m.pattern = '(', m.checkValidity())", "true"),
            ("t.checkValidity()", "true"),
        ],
    );
}

#[test]
fn time_range_wraps_at_midnight() {
    check(
        "<input id=t type=time min=22:00 max=06:00><input id=n type=number min=22 max=6 value=23>",
        &[
            ("['22:00','23:59','00:00','06:00'].every(v => (t.value = v, t.checkValidity()))", "true"),
            ("(t.value = '12:00', t.validity.rangeUnderflow && t.validity.rangeOverflow)", "true"),
            ("(t.min = '02:00', !t.validity.rangeUnderflow && t.validity.rangeOverflow)", "true"),
            ("n.validity.rangeOverflow", "true"),
        ],
    );
}

#[test]
fn ranges_follow_changes() {
    check(
        "<p id=p>Hello <b>big</b> world</p>",
        &[
            (
                "(() => { const r = document.createRange(); r.setStart(p.firstChild, 1); r.setEnd(p.lastChild, 3); globalThis.r = r; return r })()",
                "ello big wo",
            ),
            ("(p.firstChild.deleteData(0, 3), r)", "lo big wo"),
            ("(getSelection().addRange(r), getSelection().rangeCount)", "1"),
            ("(r.deleteContents(), p.innerHTML)", "rld"),
        ],
    );
}

#[test]
fn templates_made_by_scripts_have_content() {
    let mut page = Page::new("", &[]);
    let source = "const t = document.createElement('template'); t.innerHTML = '<p>a</p>b';
        const c = t.cloneNode(true), n = t.cloneNode();
        console.log(t.childNodes.length, t.content.childNodes.length, c.content.childNodes.length,
            n.content.childNodes.length, c.innerHTML, t.content !== c.content)";
    assert_eq!(page.run(source), "0 2 2 0 <p>a</p>b true");
}

#[test]
fn document_all_acts_as_if_it_were_undefined() {
    let mut page = Page::new("<p id=a></p><a name=b></a><a name=b></a>", &[]);
    let source = "const all = document.all;
        console.log(typeof all, !all, all == null, all === undefined, (all ?? 1) === all, all.a.id, all('b').length,
            all('none'), all[0].localName, all instanceof HTMLAllCollection)";
    assert_eq!(page.run(source), "undefined true true false true a 2 null html true");
}

#[test]
fn directions_and_languages_cross_shadow_trees() {
    let mut page = Page::new(
        "<!doctype html><meta http-equiv=content-language content=nl><body>
         <div id=host><span id=text>\u{5d0}</span></div>",
        &[],
    );
    let result = page.run(
        "const root = host.attachShadow({mode: 'open'}), log = [];
         root.innerHTML = '<slot id=slot dir=auto>a</slot><p dir=auto><slot name=x>\u{5d0}</slot></p><b></b>';
         const slot = root.querySelector('slot'), p = root.querySelector('p'), b = root.querySelector('b');
         const rtl = (...all) => log.push(all.map(e => +e.matches(':dir(rtl)')).join(''));
         rtl(slot, p, b, text);
         text.textContent = 'a'; rtl(slot, p, b, text);
         host.dir = 'rtl'; rtl(slot, p, b, text);
         text.remove(); rtl(slot, p, b);
         log.push(b.matches(':lang(nl)'));
         host.lang = 'tr'; log.push(b.matches(':lang(tr)'), document.body.matches(':lang(nl)'));
         console.log(log.join())",
    );
    assert_eq!(result, "1000,0000,0111,011,true,true,true");
}

#[test]
fn rows_of_tables_are_counted_over_all_sections() {
    let mut page = Page::new(
        "<table id=t><tfoot><tr id=foot></tfoot><tbody><tr id=a><tr id=b><td><td id=cell></tbody>
         <tbody id=second><tr id=c></tbody><thead><tr id=head></thead></table>
         <template id=loose><tr></tr></template>",
        &[],
    );
    assert_eq!(page.eval("Array.from(t.rows, r => r.id)"), "head,a,b,c,foot");
    assert_eq!(page.eval("Object.getOwnPropertyNames(t.rows)"), "0,1,2,3,4,head,a,b,c,foot");
    assert_eq!(
        page.eval("[head, a, b, c, foot].map(r => r.rowIndex + ':' + r.sectionRowIndex)"),
        "0:0,1:0,2:1,3:0,4:0"
    );
    assert_eq!(
        page.eval("[t.insertRow().parentNode === t.tFoot, t.insertRow(4).nextSibling === foot]"),
        "true,true"
    );
    assert_eq!(page.eval("[cell.cellIndex, c.rowIndex]"), "1,3");
    // Rows and cells elsewhere have no place.
    let source = "const make = (...names) => names.map(n => document.createElement(n)).reduce((a, b) => a.appendChild(b));
        const foreign = document.createElementNS('', 'table');
        var places = [make('div', 'tr').rowIndex, make('div', 'tr').sectionRowIndex, make('table', 'div', 'tr').rowIndex,
         foreign.appendChild(make('tr')).rowIndex, loose.content.firstChild.sectionRowIndex, make('table', 'td').cellIndex,
         make('table', 'tr').rowIndex]";
    page.run(source);
    assert_eq!(page.eval("places"), "-1,-1,-1,-1,-1,-1,0");
    let throws = "[['tHead', 'div'], ['tFoot', 'thead'], ['caption', 'div'], ['caption', 'thead']].map(([part, name]) => {
        try { t[part] = document.createElement(name); return 'fine' } catch (e) { return e.name } })";
    assert_eq!(page.eval(throws), "TypeError,HierarchyRequestError,TypeError,TypeError");
}

#[test]
fn scripts_see_the_descriptors_of_a_font() {
    let mut page = page("");
    let log = page.run(
        r"const sheet = new CSSStyleSheet();
          sheet.replaceSync('@font-face { font-family: a; src: url(b); font-display: swap; size-adjust: 90% }');
          const style = sheet.cssRules[0].style;
          console.log(style instanceof CSSFontFaceDescriptors, style instanceof CSSStyleDeclaration);
          console.log(style.fontDisplay, style['font-display'], style.sizeAdjust, style.fontFamily);
          style.fontDisplay = 'optional'; style.fontDisplay = 'never'; style.ascentOverride = '80%';
          style.unicodeRange = 'U+61-7a'; style.fontWeight = '100 900'; style.setProperty('color', 'red');
          console.log(style.fontDisplay, style.ascentOverride, style.fontWeight, style.color === '');
          style.fontDisplay = ''; style.sizeAdjust = '-1%';
          console.log(style.fontDisplay === '', style.sizeAdjust, style.length);
          style.cssText = 'font-family: b; src: url(c); font-display: block; color: red !important';
          console.log(style.fontDisplay, style.fontFamily, style.sizeAdjust === '');",
    );
    assert_eq!(log, "true true\nswap swap 90% a\noptional 80% 100 900 true\ntrue 90% 6\nblock b true");
}

#[test]
fn scripts_see_the_functions_of_a_style_sheet() {
    let mut page = page("");
    let log = page.run(
        r"const sheet=new CSSStyleSheet();
          sheet.replaceSync('@function --f(--a <length>: 1px, --b) returns type(<length> | auto) {--x: 1;result: 2;@supports (top: 0) {result: 3}}');
          const f=sheet.cssRules[0],own=f.cssRules[0],style=own.style;
          console.log(f instanceof CSSFunctionRule,f instanceof CSSGroupingRule,f.name,f.returnType);
          console.log(JSON.stringify(f.getParameters()));
          console.log(own instanceof CSSFunctionDeclarations,style instanceof CSSFunctionDescriptors,[...style].join());
          console.log(f.cssRules[1] instanceof CSSSupportsRule,f.cssRules[1].cssRules[0].style.result);
          style.result='4';style.setProperty('color','red');style.setProperty('--y','5','important');
          console.log(style.result,style.length,style.cssText);
          style.cssText='--z: 1; color: red; result: 6';
          console.log(own.cssText);
          f.insertRule('result: 7',2);
          console.log(f.cssRules.length,f.cssRules[2].style.result);
          try{f.insertRule('p {}',0)}catch(e){console.log(e.name)}",
    );
    assert_eq!(
        log,
        "true true --f <length> | auto\n\
         [{\"name\":\"--a\",\"type\":\"<length>\",\"defaultValue\":\"1px\"},{\"name\":\"--b\",\"type\":\"*\"}]\n\
         true true --x,result\ntrue 3\n4 2 --x: 1; result: 4;\n--z: 1; result: 6;\n3 7\nHierarchyRequestError"
    );
}

#[test]
fn documents_and_old_elements_have_their_obsolete_members() {
    let mut page = page("<body text=red><marquee id=m loop=x scrollamount=-1></marquee><link id=l as=FONT>");
    page.run(
        "const body = document.body; const said = [document.fgColor, document.bgColor];
         document.bgColor = 'blue'; document.linkColor = undefined; document.fgColor = null;
         said.push(body.bgColor, body.link, `[${body.getAttribute('text')}]`);
         body.remove(); document.vlinkColor = 'red'; said.push(document.bgColor, body.hasAttribute('vlink'));
         document.documentElement.append(body);
         said.push(document.clear(), document.captureEvents(), document.releaseEvents());
         said.push(external.AddSearchProvider(), external.IsSearchProviderInstalled());
         globalThis.said = said.map(String).join();",
    );
    let nothing = ["undefined"; 5].join(",");
    assert_eq!(page.eval("globalThis.said"), format!("red,,blue,undefined,[],,false,{nothing}"));
    assert_eq!(page.eval("[m.loop, m.scrollAmount, m.scrollDelay]"), "-1,6,85");
    let set = "[0, 3, -5, -1].map(n => { m.loop = n; return m.getAttribute('loop') })";
    assert_eq!(page.eval(set), "x,3,3,-1");
    let null = "['bgColor', 'cellPadding', 'width'].map(name => {
        const table = document.createElement('table'); table[name] = null; return table[name] })";
    assert_eq!(page.eval(null), ",,null");
    assert_eq!(page.eval("[l.as, (l.as = 'nothing', l.as), l.getAttribute('as')]"), "font,,nothing");
}

#[test]
fn the_default_tab_index_goes_by_the_kind_of_element() {
    let mut page = page("");
    let index = "['object', 'frame', 'iframe', 'input', 'a', 'embed', 'div', 'video'].map(name => {
        const e = document.createElement(name); e.controls = true; return e.tabIndex })";
    assert_eq!(page.eval(index), "0,0,0,0,0,-1,-1,-1");
    let editable = "(() => { const e = document.createElement('div'); e.contentEditable = 'true';
        const before = e.tabIndex; e.tabIndex = 0; return [before, e.tabIndex] })()";
    assert_eq!(page.eval(editable), "-1,0");
}

#[test]
fn elements_and_windows_have_members_for_names_and_writing() {
    let mut page = Page::new("<form id=f autocapitalize=words><input id=i><div id=d></div></form>", &[]);
    let read = "[i.autocapitalize, d.autocapitalize].join('|')";
    assert_eq!(page.eval(read), "words|");
    for (value, expected) in
        [("off", "none"), ("ON", "sentences"), ("no", "sentences"), ("Characters", "characters")]
    {
        page.run(&format!("i.autocapitalize = d.autocapitalize = '{value}'"));
        assert_eq!(page.eval(read), format!("{expected}|{expected}"));
    }
    assert_eq!(page.eval("d.getAttribute('autocapitalize')"), "Characters");
    page.run("i.autocapitalize = d.autocapitalize = ''");
    assert_eq!(page.eval(read), "words|");
    let names = "['BrailleLabel', 'BrailleRoleDescription', 'ColIndexText', 'RowIndexText'].map(name => {
        const before = d['aria' + name];
        d['aria' + name] = 'x';
        return before + d.getAttribute('aria-' + name.toLowerCase());
    })";
    assert_eq!(page.eval(names), "nullx,nullx,nullx,nullx");
    let own = "clientInformation === navigator, clientInformation = 1, clientInformation, typeof navigator";
    assert_eq!(page.run(&format!("console.log({own})")), "true 1 1 object");
}

#[test]
fn events_only_take_what_their_members_can_be() {
    let mut page = Page::new("<p id=p>", &[]);
    page.run(
        "var make = (type, name, value) => {
             try { return new self[type]('x', { [name]: value })[name] === value } catch (e) { return e.name }
         }",
    );
    for (kind, name, good) in [
        ("CommandEvent", "source", "p"),
        ("ToggleEvent", "source", "p"),
        ("SubmitEvent", "submitter", "p"),
        ("DragEvent", "dataTransfer", "new DataTransfer"),
        ("InputEvent", "dataTransfer", "new DataTransfer"),
        ("ClipboardEvent", "clipboardData", "new DataTransfer"),
        ("FormDataEvent", "formData", "new FormData"),
    ] {
        let log =
            page.eval(&format!("[{good}, {{}}, document, 'x', null].map(v => make('{kind}', '{name}', v))"));
        let of_null = if kind == "FormDataEvent" { "TypeError" } else { "true" };
        assert_eq!(log, format!("true,TypeError,TypeError,TypeError,{of_null}"), "{kind}");
    }
}

#[test]
fn elements_from_markup_change_only_when_they_are_made_and_put_somewhere() {
    let mut page = page("<div id=box></div>");
    let version = |page: &Page| page.world.document.borrow().version();
    let before = version(&page);
    page.run("box.innerHTML = `<div>${'<p></p>'.repeat(1000)}</div>`");
    assert_eq!(page.eval("box.firstChild.childNodes.length"), "1000");
    let changes = version(&page) - before;
    // One to make each of them and two to put it somewhere, none for looking at it after that.
    assert!(changes < 3500, "{changes} changes");
    // Scripts from markup still never run.
    page.eval(
        "box.innerHTML = '<script>globalThis.ran = 1<\\/script>'; document.body.append(box.firstChild)",
    );
    assert_eq!(page.eval("typeof ran"), "undefined");
}

#[test]
fn computed_names_of_platform_objects_are_those_of_now() {
    let mut page = page(
        "<div id=box class=a title=t></div><form id=form><input name=field></form><a id=link name=link></a>\
         <iframe name=frame></iframe>",
    );
    page.run(
        "read = (o, k) => o[k];
         see = (o, k) => {
             const all = [read(o, k), read(o, k), Reflect.get(o, k)];
             if (!Object.is(all[0], all[2]) || !Object.is(all[1], all[2])) throw Error(k + ': ' + all.map(String));
             return all[0];
         };",
    );
    let cases = [
        // What an element has of its own, and what it gets from its interface.
        (
            "const other = document.createElement('div'), out = [see(box, 'x'), see(box, 'title'), see(other, 'title')];
             box.x = 1; out.push(see(box, 'x'), see(other, 'x')); delete box.x; out.push(see(box, 'x'));
             HTMLDivElement.prototype.x = 2; out.push(see(box, 'x'), see(link, 'x'));
             Node.prototype.x = 3; out.push(see(box, 'x'), see(link, 'x')); delete HTMLDivElement.prototype.x;
             out.push(see(box, 'x')); delete Node.prototype.x; out.push(see(box, 'x'));
             box.title = 'u'; out.push(see(box, 'title'));
             Object.defineProperty(box, 'title', {get: () => 'own', configurable: true});
             out.push(see(box, 'title'), see(other, 'title')); delete box.title; out.push(see(box, 'title'));
             Object.setPrototypeOf(box, {title: 'else'}); out.push(see(box, 'title'), see(box, 'id'));
             Object.setPrototypeOf(box, HTMLDivElement.prototype); out.push(see(box, 'title'), see(box, 'id'))",
            ",t,,1,,,2,,2,3,3,,u,own,,u,else,,u,box",
        ),
        // Names that only some of these know, which come and go with the page.
        (
            "const f = form, own = f.elements[0], out = [see(f, 'field') === own, see(f, 'none')];
             own.name = 'none'; out.push(see(f, 'none') === own); own.remove();
             out.push(see(f, 'length'), see(f.elements, 'none'), see(f.elements, 'length'));
             f.append(own); out.push(see(f.elements, 'none') === own, see(f.elements, 'length'));
             f.id = 'renamed'; out.push(see(document.forms, 'form'), see(document.forms, 'renamed') === f);
             f.id = 'form'; out.push(see(document.forms, 'form') === f, see(document.forms, 'renamed'));
             HTMLCollection.prototype.renamed = 1; out.push(see(document.forms, 'renamed')); delete HTMLCollection.prototype.renamed",
            "true,,true,0,,0,true,1,,true,true,,1",
        ),
        (
            "const all = box.children, nodes = box.childNodes, out = [see(all, 'length'), see(nodes, 'length'), see(all, 'n')];
             box.innerHTML = '<p id=n></p><p></p>';
             out.push(see(all, 'length'), see(nodes, 'length'), see(all, 'n') === box.firstChild, see(all, '1') === box.lastChild, see(nodes, 'n'));
             box.firstChild.id = 'm'; out.push(see(all, 'n'), see(all, 'm') === box.firstChild);
             nodes.x = 1; out.push(see(nodes, 'x')); delete nodes.x; out.push(see(nodes, 'x')); box.innerHTML = '';
             out.push(see(all, 'm'), see(nodes, 'length'))",
            "0,0,,2,2,true,true,,,true,1,,,0",
        ),
        (
            "const data = box.dataset, out = [see(data, 'x')]; data.x = 1; out.push(see(data, 'x'));
             box.setAttribute('data-x', 2); out.push(see(data, 'x')); box.removeAttribute('data-x'); out.push(see(data, 'x'));
             DOMStringMap.prototype.x = 3; out.push(see(data, 'x')); data.x = 4; out.push(see(data, 'x'));
             delete data.x; out.push(see(data, 'x')); delete DOMStringMap.prototype.x; out.push(see(data, 'x'))",
            ",1,2,,3,4,3,",
        ),
        (
            "const style = box.style, out = [see(style, 'color'), see(style, 'font-size')]; style.color = 'red';
             style.fontSize = '1px'; out.push(see(style, 'color'), see(style, 'font-size'), see(style, 'length'));
             box.setAttribute('style', 'color: blue'); out.push(see(style, 'color'), see(style, 'font-size'), see(style, 'length'), see(style, '0'));
             box.removeAttribute('style'); out.push(see(style, 'color'), see(style, 'length'));
             const list = box.classList; out.push(see(list, 'length'), see(list, 'value')); box.className = 'b c';
             out.push(see(list, 'length'), see(list, 'value'), see(list, '1'));
             const attributes = box.attributes; out.push(see(attributes, 'lang')); box.lang = 'en';
             out.push(see(attributes, 'lang').value); box.removeAttribute('lang'); out.push(see(attributes, 'lang'))",
            ",,red,1px,2,blue,,1,color,,0,1,a,2,b c,c,,en,",
        ),
        // The window and the document have elements by their names.
        (
            "const out = [see(window, 'late'), see(document, 'late'), see(window, 'frame') === frames[0]];
             const image = document.createElement('img'); image.name = image.id = 'late'; document.body.append(image);
             out.push(see(window, 'late') === image, see(document, 'late') === image); window.late = 1;
             out.push(see(window, 'late')); delete window.late; out.push(see(window, 'late') === image); image.remove();
             out.push(see(window, 'late'), see(document, 'late')); late = 2; out.push(see(window, 'late')); delete window.late;
             out.push(see(window, 'late')); (0, eval)('var made = 3'); out.push(see(window, 'made'))",
            ",,true,true,true,1,true,,,2,,3",
        ),
        (
            "const out = []; class Own extends HTMLElement { get x() { return this.y } } customElements.define('x-own', Own);
             const one = document.createElement('x-own'), two = new Own(); out.push(see(one, 'x')); one.y = 1;
             out.push(see(one, 'x'), see(two, 'x')); Object.defineProperty(Own.prototype, 'x', {value: 2});
             out.push(see(one, 'x'), see(two, 'x')); const late = document.createElement('x-late'); out.push(see(late, 'x'));
             customElements.define('x-late', class extends Own { get x() { return 3 } }); customElements.upgrade(late);
             out.push(see(late, 'x'))",
            ",1,,2,2,,3",
        ),
    ];
    for (script, expected) in cases {
        let found = page.eval(&format!(
            "(() => {{ try {{ {script}; return out.join() }} catch (e) {{ return e + e.stack }} }})()"
        ));
        assert_eq!(found, expected, "{script}");
    }
}

/// Scripts look for the same attribute again and again, and the page changes in
/// between. What is found is the same as what `matches` says of every element.
#[test]
fn attributes_are_found_by_their_values_as_they_are_now() {
    let mut page = page("<div id=box></div><svg id=svg></svg>");
    let script = "(() => {
        const all = scope => [...scope.querySelectorAll('*')], out = [];
        const look = (scope, selector) => {
            const found = [...scope.querySelectorAll(selector)], wanted = all(scope).filter(e => e.matches(selector));
            if (found.length !== wanted.length || found.some((e, i) => e !== wanted[i])) throw Error(selector);
            if (scope.querySelector(selector) !== (wanted[0] ?? null)) throw Error('first ' + selector);
            return found.length;
        };
        const add = (around, name, n) => {
            const e = document.createElementNS(around.namespaceURI, name);
            e.setAttribute('data-id', n);
            around.append(e);
            return e;
        };
        for (let n = 0; n < 60; n++) add(box, n % 2 ? 'li' : 'p', n % 30);
        const g = add(svg, 'g', 7), loose = document.createElement('div');
        for (let round = 0; round < 12; round++) {
            out.push(look(document, '[data-id=\"7\"]'), look(box, 'li[data-id=\"7\"]'), look(loose, '[data-id=\"7\"]'),
                     look(document, '[DATA-ID=\"7\"]'), look(document, '[data-id=\"A\"]'), look(document, '[data-id=\"a\"]'),
                     look(document, '[data-id=\"a\" i]'), look(document, '[*|data-id=\"9\"]'),
                     look(document, '[type=\"RADIO\"]'), look(document, '[data-id=\"\"]'));
            const first = box.querySelector('[data-id=\"7\"]');
            if (round === 1) first.dataset.id = 'A';
            if (round === 2) first.removeAttribute('data-id');
            if (round === 3) loose.append(first);
            if (round === 4) box.prepend(box.lastChild);
            if (round === 5) box.innerHTML = '<b data-id=7><i data-id=7></i></b><input type=radio>';
            if (round === 6) loose.append(box.cloneNode(true));
            if (round === 7) g.setAttributeNS('urn:x', 'data-id', '9');
            if (round === 8) box.firstChild.attributes[0].value = '';
            if (round === 9) { const o = new DOMParser().parseFromString('<u data-id=7>', 'text/html'); box.append(o.body.firstChild) }
            if (round === 10) box.textContent = '';
        }
        return out.join();
    })()";
    let found =
        page.eval(&format!("(() => {{ try {{ return {script} }} catch (e) {{ return String(e) }} }})()"));
    let counts: Vec<&str> = found.split(',').collect();
    assert_eq!(counts.len(), 120, "{found}");
    assert_eq!(counts[..10], ["3", "2", "0", "2", "0", "0", "0", "2", "0", "0"]);
}
