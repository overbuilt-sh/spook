//! The form entry list, including the submitter and files it was built with.

mod common;
use common::Page;
use spook_bindings::Navigation;

#[test]
fn parser_owned_fields_follow_a_whole_table_but_not_a_separate_row() {
    // The parser closes the form element before creating the rows, but
    // associates the controls in the cells with it nonetheless.
    for extra in [0, 40] {
        let mut page = Page::new(
            &format!(
                "<table id=items><form id=order><tr id=row><td>\
                 <input name=part value=axle><input type=radio name=ship value=air checked>\
                 <select name=size><option>S<option selected>M</select>\
                 <textarea name=note>blue</textarea><button name=action value=save>Save</button>\
                 </td></tr></table></form><form id=next></form><form>{}</form>\
                 <section id=summary><p>Subtotal</p></section><div id=slot></div>",
                "<input>".repeat(extra)
            ),
            &[],
        );
        let log = page.run(
            "const first=order.elements, second=next.elements, save=first[4];
             const read=form=>new URLSearchParams(new FormData(form, save)).toString();
             const report=form=>console.log(first.length,second.length,save.matches(':default'),read(form));
             slot.append(summary); report(order);
             next.append(items); report(order);
             next.moveBefore(row,null); report(next);
             items.querySelector('tbody').append(row); report(next);
             document.body.append(items);
             console.log(first.length,second.length,save.form===null);",
        );
        let data = "part=axle&ship=air&size=M&note=blue&action=save";
        assert_eq!(
            log,
            format!("5 0 true {data}\n5 0 true {data}\n0 5 true {data}\n0 5 true {data}\n0 0 true"),
            "{extra} unrelated inputs"
        );
    }
}

#[test]
fn moving_a_wrapper_can_cut_links_to_fields_outside_it() {
    let mut page = Page::new(
        "<section id=box><table><form id=f></table></section>\
         <div id=fields><input id=city name=city value=Oslo></div></form>\
         <form id=destination></form>",
        &[],
    );
    let log = page.run(
        "const list=f.elements;
         console.log(city.form===f,list.length);
         document.body.append(box);
         console.log(city.form===null,list.length);
         destination.append(fields);
         console.log(city.form===destination,new FormData(destination).get('city'));",
    );
    assert_eq!(log, "true 1\ntrue 0\ntrue Oslo");
}

#[test]
fn textarea_wrap_reflects_the_spelling_but_only_hard_wraps_entries() {
    let mut page = Page::new(
        "<form id=f><textarea id=t name=note cols=2>abcd</textarea>\
         <input name=other value=abcd wrap=hard cols=2></form>",
        &[],
    );
    let log = page.run(
        r"const read = () => new FormData(f).get('note');
          console.log(t.wrap === '', read());
          t.wrap = 'HaRd';
          const data = new FormData(f);
          console.log(t.wrap, t.getAttribute('wrap'), data.get('note') === 'ab\ncd', data.get('other'));
          for (const word of ['SoFt', 'hard ', '\uFF48ard']) {
              t.setAttribute('wrap', word);
              console.log(t.wrap === word, read());
          }",
    );
    assert_eq!(log, "true abcd\nHaRd HaRd true abcd\ntrue abcd\ntrue abcd\ntrue abcd");
}

#[test]
fn textarea_wrap_uses_current_columns_and_normalized_default_text() {
    let mut page = Page::new("<form id=f><textarea id=t name=note wrap=hard></textarea></form>", &[]);
    let log = page.run(
        r"t.defaultValue = '0123456789abcdefghijX\r\nok';
          const read = () => new FormData(f).get('note');
          const fallback = read();
          console.log(fallback === '0123456789abcdefghij\nX\nok', t.textLength,
                      t.defaultValue.endsWith('\r\nok'));
          for (const cols of ['0', '-1', 'bad']) {
              t.setAttribute('cols', cols);
              console.log(t.cols, read() === fallback);
          }
          t.setAttribute('cols', ' +10x');
          console.log(t.cols, read() === '0123456789\nabcdefghij\nX\nok');
          t.cols = 21;
          console.log(read() === t.value);",
    );
    assert_eq!(log, "true 24 true\n20 true\n20 true\n20 true\n10 true\ntrue");
}

#[test]
fn textarea_wrap_preserves_unicode_edits_selection_and_explicit_lines() {
    let mut page =
        Page::new("<form id=f><textarea id=t name=note wrap=hard cols=3>draft</textarea></form>", &[]);
    let log = page.run(
        r"t.value = 'a🙂bçé日Z\r\n\r你好 \nxyz\n';
          t.setSelectionRange(1, 3);
          const first = new FormData(f).get('note');
          console.log(first === 'a🙂b\nçé日\nZ\n\n你好 \nxyz\n');
          console.log(t.value === 'a🙂bçé日Z\n\n你好 \nxyz\n', t.selectionStart, t.selectionEnd, t.defaultValue);
          t.value = first;
          console.log(new FormData(f).get('note') === first);",
    );
    assert_eq!(log, "true\ntrue 1 3 draft\ntrue");
}

#[test]
fn textarea_wrap_keeps_combining_characters_and_joined_emoji_together() {
    let mut page = Page::new("<form id=f><textarea id=t name=note wrap=hard cols=1></textarea></form>", &[]);
    let log = page.run(
        r"const accent='e\u0301', family='👩\u200d👧', flag='🇱🇧';
          const text=accent+family+flag+'\n\n'+accent;
          t.value=text;
          const read=()=>new FormData(f).get('note');
          const wrapped=read();
          console.log(wrapped===[accent,family,flag,'',accent].join('\n'), t.value===text, t.textLength===text.length);
          t.value=wrapped;
          console.log(read()===wrapped);",
    );
    assert_eq!(log, "true true true\ntrue");
}

#[test]
fn textarea_dirname_follows_the_live_value_without_changing_edits_or_selection() {
    let mut page = Page::new(
        "<form id=f dir=ltr></form><div dir=rtl>\
         <textarea form=f id=t name=note dirname=flow wrap=hard cols=2 dir=auto></textarea></div>",
        &[],
    );
    let log = page.run(
        r"const read = () => new FormData(f);
          t.value = '🙂1אבג\r\nab';
          t.setSelectionRange(2, 4, 'backward');
          const data = read();
          console.log(data.get('note') === '🙂1\nאב\nג\nab', data.get('flow'));
          console.log(t.value === '🙂1אבג\nab', t.selectionStart, t.selectionEnd, t.selectionDirection);
          t.value = '123 Latin ثم';
          console.log(read().get('flow'), data.get('flow'));
          t.removeAttribute('dir');
          console.log(read().get('flow'));
          t.dir = 'ltr';
          console.log(read().get('flow'));
          t.dirName = '';
          console.log(read().has('flow'), read().has(''));",
    );
    assert_eq!(log, "true rtl\ntrue 2 4 backward\nltr rtl\nrtl\nltr\nfalse false");
}

#[test]
fn textarea_dirname_follows_the_wrapped_entry_in_native_submission() {
    for method in ["get", "post"] {
        let mut page = Page::new(
            "<form id=f><textarea id=t name=note dirname=flow dir=auto wrap=hard cols=2></textarea>\
             <input name=end value=yes></form>",
            &[],
        );
        let log = page.run(&format!(
            r"t.value = 'אבג\r\nZ';
              f.method = '{method}';
              f.onformdata = e => console.log(e.formData.get('note') === 'אב\nג\nZ',
                                              e.formData.get('flow'));
              f.submit();"
        ));
        assert_eq!(log, "true rtl");
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        let encoded = "note=%D7%90%D7%91%0D%0A%D7%92%0D%0AZ&flow=rtl&end=yes";
        if method == "get" {
            assert_eq!(request.url.query(), Some(encoded));
        } else {
            assert_eq!(request.body.as_deref(), Some(encoded.as_bytes()));
        }
    }
}

#[test]
fn dirname_uses_eligible_input_states_and_only_the_selected_submitter() {
    let mut page = Page::new(
        "<form id=f dir=rtl><input name=num type=number dirname=ignored>\
         <input name=tel type=tel dirname=phone>\
         <input name=h type=hidden dir=auto value=مرحبا dirname=flow>\
         <input id=send name=send type=submit dir=auto value=שלח dirname=flow></form>",
        &[],
    );
    let log = page.run(
        "const data = new FormData(f);
         console.log(data.has('ignored'), data.get('phone'), data.getAll('flow').join(','));
         console.log(new FormData(f, send).getAll('flow').join(','));
         send.value = 'Send';
         console.log(new FormData(f, send).getAll('flow').join(','));",
    );
    assert_eq!(log, "false ltr rtl\nrtl,rtl\nrtl,ltr");
}

#[test]
fn textarea_wrap_precedes_formdata_and_native_line_ending_conversion() {
    for (method, submit) in [("get", "submit"), ("post", "requestSubmit")] {
        let mut page =
            Page::new("<form id=f><textarea name=note wrap=hArD cols=3>abcd\nefg</textarea></form>", &[]);
        let log = page.run(&format!(
            "f.method = '{method}';
             f.addEventListener('formdata', e => console.log(e.formData.get('note')));
             f.{submit}();"
        ));
        assert_eq!(log, "abc\nd\nefg");
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        let encoded = "note=abc%0D%0Ad%0D%0Aefg";
        if method == "get" {
            assert_eq!(request.url.query(), Some(encoded));
        } else {
            assert_eq!(request.body.as_deref(), Some(encoded.as_bytes()));
        }
    }
}

#[test]
fn form_data_filename_overloads_preserve_files_and_stamp_new_blobs() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const data = new FormData(), file = new File(['a'], 'note', {lastModified:123});
         const blob = new Blob(['abc'], {type:'text/plain'});
         for (const method of ['append', 'set']) {
             data.set('saved', file);
             try { data[method]('saved', 'wrong', 'notes') } catch (e) { console.log(e.name) }
             console.log(data.getAll('saved').length, data.get('saved') === file);
             const before = Date.now();
             data[method]('attachment', blob, 'file.txt');
             const added = data.get('attachment');
             console.log(added.name, added.type, added.size, added.lastModified >= before &&
                         added.lastModified <= Date.now());
             data[method]('renamed', file, 'other.txt');
             const renamed = data.get('renamed');
             console.log(renamed !== file, renamed.name, renamed.lastModified);
             data.delete('attachment');
             data.delete('renamed');
         }",
    );
    let one = "TypeError\n1 true\nfile.txt text/plain 3 true\ntrue other.txt 123";
    assert_eq!(log, format!("{one}\n{one}"));
}

#[test]
fn request_submit_rechecks_overrides_after_handlers_without_rebuilding_entries() {
    for control in ["button type=submit", "input type=submit", "input type=image"] {
        for event in ["submit", "formdata"] {
            let mut page = Page::new(
                &format!(
                    "<form id=f method=post action=/save><input name=q value=one></form>\
                     <{control} id=send form=f name=mode value=publish \
                     formaction=/publish formmethod=get formenctype=text/plain>"
                ),
                &[],
            );
            let log = page.run(&format!(
                "f.onsubmit = e => console.log(e.submitter === send);
                 f.addEventListener('{event}', () => {{ send.type = 'button'; send.name = ''; }});
                 f.requestSubmit(send);"
            ));
            assert_eq!(log, "true");
            let navigations = page.host.navigations.take();
            let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
            assert_eq!(request.url.path(), "/save");
            assert_eq!(request.method, "POST");
            let expected = match (event, control) {
                ("submit", _) => "q=one",
                (_, "input type=image") => "q=one&mode.x=0&mode.y=0",
                _ => "q=one&mode=publish",
            };
            assert_eq!(request.body.as_deref(), Some(expected.as_bytes()));
        }
    }
}

#[test]
fn submission_resolves_the_live_action_after_both_callbacks() {
    for (edit, path) in [
        ("go.formAction = 'send'", "/last/send"),
        ("go.removeAttribute('formaction')", "/last/fallback"),
        ("go.formAction = ''", "/dir/page.html"),
        ("frames[0].document.body.append(go)", "/child/changed"),
    ] {
        let mut page = Page::new(
            "<base href='/first/'><base href='/last/'><iframe srcdoc='<base href=/child/><body>'></iframe>
             <form id=f action=fallback><button id=go formaction=old name=q value=yes>Go</button></form>",
            &[],
        );
        page.settle();
        page.host.navigations.take();
        let log = page.run(&format!(
            "const base = document.querySelector('base'), button = go;
             f.onsubmit = e => {{
                 base.href = '/middle/';
                 e.submitter.formAction = 'changed';
                 console.log(button.formAction);
             }};
             f.onformdata = e => {{
                 console.log(e.formData.get('q'));
                 base.remove();
                 {edit};
                 f.requestSubmit();
             }};
             f.requestSubmit(button);"
        ));
        assert_eq!(log, "https://example.org/middle/changed\nyes", "{edit}");
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        assert_eq!(request.url.path(), path, "{edit}");
        assert_eq!(request.url.query(), Some("q=yes"));
    }
}

#[test]
fn empty_action_keeps_the_original_form_document_after_adoption() {
    for (action, path) in [("", "/dir/child.html"), ("send", "/parent/send")] {
        let mut page = Page::new(
            "<base href='/parent/'><iframe src='/dir/child.html'></iframe>",
            &[("child.html", "<base href='/child/'><form><button>Go</button></form>")],
        );
        page.settle();
        page.host.navigations.take();
        page.run(&format!(
            "const form = frames[0].document.forms[0], button = form.querySelector('button');
             form.onsubmit = e => {{
                 document.body.append(form);
                 e.submitter.formAction = '{action}';
             }};
             form.requestSubmit(button);"
        ));
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        assert_eq!(request.url.path(), path);
    }
}

#[test]
fn cancelled_or_disconnected_forms_stop_before_navigation() {
    for (stop, expected) in
        [("e.preventDefault()", "submit"), ("f.remove()", "submit"), ("", "submit\nformdata")]
    {
        let mut page = Page::new("<form id=f action=send><button id=go>Go</button></form>", &[]);
        let log = page.run(&format!(
            "f.onsubmit = e => {{ console.log('submit'); {stop} }};
             f.onformdata = () => {{ console.log('formdata'); f.remove() }};
             f.requestSubmit(go);"
        ));
        assert_eq!(log, expected);
        assert!(page.host.navigations.borrow().is_empty());
    }
}

#[test]
fn sandboxed_forms_stop_before_submission_callbacks() {
    let mut page = Page::new(
        "<iframe sandbox='allow-scripts allow-same-origin' srcdoc='<form action=send></form>'></iframe>",
        &[],
    );
    page.settle();
    let log = page.run(
        "const f = frames[0].document.forms[0];
         f.onsubmit = () => console.log('submit');
         f.onformdata = () => console.log('formdata');
         f.requestSubmit();
         f.submit();
         console.log('done');",
    );
    assert_eq!(log, "done");
}

#[test]
fn request_submit_uses_live_action_and_an_empty_action_ignores_base_href() {
    for (action, expected) in [("send", "/api/send"), ("", "/dir/page.html")] {
        let mut page = Page::new(
            "<base href=/api/><form id=f action=/fallback method=post>\
             <button id=go formaction=old name=q value=yes>Go</button></form>",
            &[],
        );
        page.run(&format!(
            "f.onformdata = () => {{ go.formAction = '{action}'; go.formMethod = 'get'; }};
             f.requestSubmit(go);"
        ));
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        assert_eq!(request.url.path(), expected);
        assert_eq!(request.url.query(), Some("q=yes"));
    }
}

#[test]
fn form_data_rejects_invalid_submitters_before_running_listeners() {
    let mut page = Page::new(
        "<button id=outside form=f name=action value=save></button>\
         <form id=f><input id=textbox name=city value=Paris><input type=submit id=send name=s value=go>\
         <input type=image id=picture name=at><button type=button id=plain></button>\
         <button type=reset id=undo></button></form><form><button id=other></button></form>",
        &[],
    );
    let log = page.run(
        "let calls = 0;
         f.addEventListener('formdata', () => calls++);
         function read(who) {
           try { return new URLSearchParams(new FormData(f, who)).toString() }
           catch (e) { return e.name }
         }
         console.log(read(textbox), read(plain), read(undo), read(other), calls);
         console.log(read(outside), read(send), read(picture));
         outside.disabled = true;
         console.log(read(outside), read(null), calls);
         const detached = outside;
         detached.remove();
         console.log(read(detached), calls);",
    );
    assert_eq!(
        log,
        "TypeError TypeError TypeError NotFoundError 0\n\
         action=save&city=Paris city=Paris&s=go city=Paris&at.x=0&at.y=0\n\
         city=Paris city=Paris 5\nNotFoundError 5"
    );
}

#[test]
fn form_scheme_and_method_select_the_query_without_losing_the_fragment() {
    for (action, method, expected) in [
        ("/save", "get", "https://example.org/save?q=a+b%2Bc#end"),
        ("data:,page", "get", "data:,page?q=a+b%2Bc#end"),
        ("data:,page", "post", "data:,page?old#end"),
        ("ftp://example.org/save", "get", "ftp://example.org/save?old#end"),
        ("mailto:a@example.org", "get", "mailto:a@example.org?q=a%20b%2Bc#end"),
        ("mailto:a@example.org", "post", "mailto:a@example.org?old&body=q=a+b%2Bc#end"),
    ] {
        let mut page = Page::new(
            &format!("<form action='{action}?old#end' method={method}><input name=q value='a b+c'></form>"),
            &[],
        );
        page.run("document.forms[0].submit()");
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        assert_eq!(request.url.as_str(), expected);
        assert!(request.body.is_none());
    }
}

#[test]
fn plain_mail_body_uses_utf8_path_escaping_without_an_entity_body() {
    let mut page = Page::new(
        "<form action='mailto:a@example.org' method=post enctype=text/plain accept-charset=windows-1252>
         <input name=q value='é ?#'></form>",
        &[],
    );
    page.run("document.forms[0].submit()");
    let navigations = page.host.navigations.take();
    let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
    assert_eq!(request.url.query(), Some("body=q=%C3%A9%20%3F%23%0D%0A"));
    assert!(request.body.is_none());
}

#[test]
fn post_overrides_use_the_selected_charset_and_normalize_names_values_and_filenames() {
    for (enctype, mime, expected) in [
        (
            "invalid",
            "application/x-www-form-urlencoded",
            &b"_charset_=windows-1252&a%0D%0Ab=%E9%0D%0A%26%239731%3B&file=x%0D%0Ay"[..],
        ),
        (
            "TeXt/PlAiN",
            "text/plain",
            &b"_charset_=windows-1252\r\na\r\nb=\xe9\r\n&#9731;\r\nfile=x\r\ny\r\n"[..],
        ),
    ] {
        let mut page = Page::new(
            "<form id=f action='/save?keep#end' method=get enctype=multipart/form-data
                   accept-charset='bogus windows-1252 utf-8'>
             <input type=hidden name=_charset_><button id=go>Go</button></form>",
            &[],
        );
        page.run(&format!(
            r"f.onformdata = e => {{
                  f.acceptCharset = 'utf-8';
                  go.formMethod = 'PoSt';
                  go.formEnctype = '{enctype}';
                  e.formData.append('a\rb', 'é\n☃');
                  e.formData.append('file', new File([], 'x\ny'));
              }};
              f.requestSubmit(go);"
        ));
        let navigations = page.host.navigations.take();
        let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
        assert_eq!(request.method, "POST");
        assert_eq!(request.url.as_str(), "https://example.org/save?keep#end");
        assert!(request.headers.iter().any(|(k, v)| k == "Content-Type" && v == mime));
        assert_eq!(request.body.as_deref(), Some(expected));
    }
}

#[test]
fn multipart_escapes_encoded_header_bytes_without_normalizing_filenames_or_file_bytes() {
    let mut page = Page::new(
        "<form id=f accept-charset=iso-2022-jp>
         <button id=go formmethod=post formenctype=multipart/form-data>Go</button></form>",
        &[],
    );
    page.run(
        r#"f.onformdata = e => {
               e.formData.append('a\n"b', 'one\rtwo');
               e.formData.append('あ', new File(['raw\nbytes'], 'あ\n"\r.txt'));
           };
           f.requestSubmit(go);"#,
    );
    let navigations = page.host.navigations.take();
    let [Navigation::To { request, .. }] = navigations.as_slice() else { panic!("{navigations:?}") };
    let (_, mime) = request.headers.iter().find(|(k, _)| k == "Content-Type").unwrap();
    let boundary = mime.strip_prefix("multipart/form-data; boundary=").unwrap();
    // JIS X 0208 encodes あ as 0x24 0x22 between the mode switches.
    let escaped = "\x1b$B$%22\x1b(B";
    let expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"a%0D%0A%22b\"\r\n\r\none\r\ntwo\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"{escaped}\"; \
         filename=\"{escaped}%0A%22%0D.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n\
         raw\nbytes\r\n--{boundary}--\r\n"
    );
    assert_eq!(request.body.as_deref(), Some(expected.as_bytes()));
}

#[test]
fn dialog_submission_uses_live_submitter_kind_and_no_toggle_source() {
    for (control, edit, expected) in [
        ("input type=image formmethod=dialog", "f.method = 'post'", "0,0"),
        ("input type=submit", "", "yes"),
        ("button", "go.type = 'button'", "old"),
        ("button", "go.removeAttribute('value')", "old"),
        ("button", "go.value = ''", ""),
    ] {
        let end = if control == "button" { "</button>" } else { "" };
        let markup = format!(
            "<dialog id=d open><form id=f method=dialog><{control} id=go value=yes>{end}</form></dialog>"
        );
        let mut page = Page::new(&markup, &[]);
        let log = page.run(&format!(
            "d.returnValue = 'old';
             d.onbeforetoggle = e => console.log(e.source === null);
             f.onformdata = () => {{ {edit} }};
             f.requestSubmit(go);
             console.log(d.open, '[' + d.returnValue + ']');"
        ));
        assert_eq!(log, format!("true\nfalse [{expected}]"), "{control} {edit}");
        assert!(page.host.navigations.borrow().is_empty());
    }
    // Without one the value stays, as the standard says.
    let mut page = Page::new("<dialog id=d open><form id=f method=dialog></form></dialog>", &[]);
    let log = page.run("d.returnValue = 'old'; f.submit(); console.log(d.open, '[' + d.returnValue + ']')");
    assert_eq!(log, "false [old]");
}

#[test]
fn form_data_uses_utf8_except_during_actual_submission() {
    let mut page =
        Page::new("<form id=f accept-charset=windows-1252><input type=hidden name=_charset_></form>", &[]);
    let log = page.run(
        "f.addEventListener('formdata', e => console.log(e.formData.get('_charset_')));
         console.log(new FormData(f).get('_charset_'));
         f.submit();",
    );
    assert_eq!(log, "UTF-8\nUTF-8\nwindows-1252");
}

#[test]
fn form_data_shares_a_selection_but_keeps_its_own_entries() {
    let mut page = Page::new(
        "<form id=f><input type=file name=a id=first required></form>\
         <input type=file id=second required><input id=textbox value=initial>",
        &[],
    );
    let log = page.run(
        "const dt = new DataTransfer(), list = dt.files;
         const file = new File(['order'], 'order.txt');
         const bad = value => { try { first.files = value } catch (e) { return e.name } };
         first.files = second.files = list;
         dt.items.add(file);
         dt.setData('text/plain', 'description');
         first.files = null;
         console.log(first.files === list, dt.files === list, list[0] === file, first.validity.valid);
         console.log(bad([]), bad([file]), first.files === second.files);
         const data = new FormData(f), copy = first.cloneNode();
         console.log(data.get('a') === file, copy.files.length, copy.value === '', copy.validity.valid);
         f.reset();
         console.log(first.files.length, second.files === list, second.files[0] === file);
         dt.items.remove(0);
         console.log(list.length, second.files.length, second.validity.valueMissing, data.get('a') === file);
         dt.items.add(file);
         second.type = 'text';
         second.type = 'file';
         console.log(second.files.length, second.value === '', list.length);
         dt.items.clear();
         console.log(list.length, data.get('a').size);
         textbox.value = 'edited';
         textbox.type = 'file';
         textbox.type = 'text';
         console.log(textbox.value);
         textbox.defaultValue = 'new';
         console.log(textbox.value);",
    );
    assert_eq!(
        log,
        "true true true true\nTypeError TypeError true\ntrue 0 true false\n0 true true\n\
         0 0 true true\n0 true 1\n0 5\ninitial\nnew"
    );
}

#[test]
fn form_data_files_live_only_as_long_as_the_selection_or_snapshot() {
    let mut page = Page::new("<form id=f><input type=file name=doc id=upload></form>", &[]);
    let log = page.run(
        "function select(input) {
           const dt = new DataTransfer(), file = new File(['order'], 'receipt.txt');
           dt.items.add(file);
           input.files = dt.files;
           return [new WeakRef(file), new WeakRef(dt.files)];
         }
         const [file, list] = select(upload);
         const [gone, unused] = select(upload.cloneNode());",
    );
    assert_eq!(log, "");
    page.vm.collect_garbage();
    let log = page.run(
        "console.log(file.deref()?.name, list.deref() === upload.files, gone.deref(), unused.deref());
         let saved = new FormData(f);
         upload.value = '';",
    );
    assert_eq!(log, "receipt.txt true undefined undefined");
    page.vm.collect_garbage();
    assert_eq!(
        page.run("console.log(file.deref() === saved.get('doc'), list.deref()); saved = null;"),
        "true undefined"
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("!file.deref()"), "true");
}
