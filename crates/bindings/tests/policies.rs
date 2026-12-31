//! What pages do not allow themselves, or what is inside of them.

mod common;

use common::{Page, output};

const LISTEN: &str = "document.addEventListener('securitypolicyviolation', e =>
    console.log(e.effectiveDirective, e.blockedURI, e.sample, e.target.id ?? ''));";

fn with_policy(policy: &str, markup: &str) -> String {
    let start = format!(
        "<head><meta http-equiv=Content-Security-Policy content=\"{policy}\"><script nonce=n>{LISTEN}</script>"
    );
    output(&format!("{start}{markup}"), &[])
}

#[test]
fn scripts_need_permission() {
    let policy = "script-src 'nonce-n' 'report-sample'";
    let markup = "<script id=s>console.log('bad')</script>
        <script nonce=n>console.log('good')</script>
        <script nonce=n nonce=x id=d>console.log('bad')</script>
        <p id=p onclick=\"console.log('bad')\"><script nonce=n>
            p.click(); location = 'javascript:console.log(\\'bad\\')';
            const s = document.createElement('script'); s.id = 'i'; s.text = 'console.log(1)';
            document.head.append(s); console.log(document.scripts[0].nonce);
        </script>";
    assert_eq!(
        with_policy(policy, markup),
        "good\nn\nscript-src-elem inline console.log('bad') s\n\
         script-src-elem inline console.log('bad') d\n\
         script-src-attr inline console.log('bad') p\n\
         script-src-elem inline console.log(1) i\n\
         script-src-elem inline javascript:console.log('bad') "
    );
}

#[test]
fn text_does_not_become_code() {
    let markup = "<script nonce=n>
        const attempt = f => { try { console.log(f()) } catch (e) { console.log(e.name) } };
        attempt(() => eval('1')); attempt(() => (0, eval)('1')); attempt(() => new Function('1'));
        attempt(() => (async () => {}).constructor('1')); attempt(() => setTimeout('1'));
        attempt(() => eval(5));</script>";
    let found = with_policy("script-src 'nonce-n'", markup);
    assert!(found.starts_with("EvalError\nEvalError\nEvalError\nEvalError\n0\n5\n"), "{found}");
    assert_eq!(found.matches("script-src eval").count(), 5);
}

#[test]
fn styles_need_permission() {
    let markup = "<p id=p style='color: red'>x</p><script nonce=n>
        console.log(p.style.length); p.style.color = 'blue'; console.log(p.style.length);
        p.setAttribute('style', 'color: red'); console.log(p.style.length)</script>";
    let found = with_policy("style-src 'none'", markup);
    assert!(found.starts_with("0\n1\n0\n"), "{found}");
    assert_eq!(found.matches("style-src-attr inline  p").count(), 2);
}

#[test]
fn documents_without_a_server_inherit() {
    let source = "<script nonce=n>
        const text = '<script>top.console.log(\"bad\")</' + 'script>';
        const add = src => { const f = document.createElement('iframe'); f.src = src; document.head.append(f) };
        document.documentElement.append(Object.assign(document.createElement('iframe'), { srcdoc: text }));
        add(URL.createObjectURL(new Blob([text], { type: 'text/html' })));
        add('javascript:' + JSON.stringify(text));</script>";
    let found = with_policy("script-src 'nonce-n'", source);
    assert!(!found.contains("bad"), "{found}");
}

#[test]
fn sandboxes_keep_frames_inside() {
    let child = "<script>
        try { top.location.href } catch (e) { parent.postMessage(e.name, '*') }
        try { top.location = 'other.html' } catch (e) { parent.postMessage(e.name, '*') }
        parent.postMessage(String(open('x.html')), '*');
        const f = document.createElement('form'); f.action = 'x.html'; document.documentElement.append(f);
        f.submit(); parent.postMessage(origin, '*')</script>";
    let mut page = Page::new(
        "<script>onmessage = e => console.log(e.data)</script>
         <iframe sandbox=allow-scripts src=child.html></iframe>",
        &[("child.html", child)],
    );
    assert_eq!(page.log(), "SecurityError\nSecurityError\nnull\nnull");
    assert_eq!(page.eval("location.pathname"), "/dir/page.html");
}

#[test]
fn blobs_belong_to_who_made_them() {
    let child = "<script>onmessage = async e => {
        URL.revokeObjectURL(e.data);
        parent.postMessage(await fetch(e.data).then(r => r.text(), e => e.name), '*') }</script>";
    let markup = "<iframe sandbox=allow-scripts src=child.html></iframe><script>
        const address = URL.createObjectURL(new Blob(['secret']));
        onload = () => frames[0].postMessage(address, '*');
        onmessage = async e => console.log(e.data, await (await fetch(address)).text())</script>";
    assert_eq!(output(markup, &[("child.html", child)]), "TypeError secret");
}

#[test]
fn whoever_navigates_a_window_is_asked() {
    // The frame may run scripts, but not what a page that may not puts there.
    let source = "<iframe src=child.html></iframe><script nonce=n>
        onload = () => { onload = null; frames[0].location = 'about:blank';
            setTimeout(() => { const s = frames[0].document.createElement('script');
                s.text = 'top.console.log(\"bad\")'; frames[0].document.body.append(s);
                console.log(frames[0].document.referrer) }, 20) }</script>";
    let start = "<meta http-equiv=Content-Security-Policy content=\"script-src 'nonce-n'\">";
    let found = output(&format!("<head>{start}{source}"), &[("child.html", "<script>1</script>")]);
    // Another origin than that of the page only hears of this one.
    assert_eq!(found, "https://example.org/");
}

#[test]
fn moving_template_styles_checks_the_destination_once() {
    let markup = r#"<body><script>
        const t = document.createElement('template');
        t.innerHTML = '<section><p id="moved" style="color:red">Text</p></section>';
        const p = t.content.querySelector('p');
        console.log(p.style.length);
        document.body.append(t.content);
        document.body.append(p);
        console.log(p.style.length, p.getAttribute('style'));
    </script>"#;
    assert_eq!(with_policy("style-src-attr 'none'", markup), "1\n0 color:red\nstyle-src-attr inline  moved");
    assert_eq!(with_policy("style-src-attr 'unsafe-inline'", markup), "1\n1 color:red");
}

#[test]
fn imported_styles_use_the_new_document_without_changing_the_original() {
    let markup = r#"<body><script>
        const t = document.createElement('template');
        t.innerHTML = '<section><span id="imported" style="color:red"></span></section>';
        const copy = document.importNode(t.content, true);
        document.body.append(copy);
        console.log(t.content.querySelector('span').style.length,
                    document.querySelector('span').style.length);
    </script>"#;
    assert_eq!(with_policy("style-src-attr 'none'", markup), "1 0\nstyle-src-attr inline  imported");
}

#[test]
fn only_markup_is_held_to_the_policy_of_styles() {
    let markup = "<div id=d></div><script nonce=n>
        const p = document.createElement('p'); p.id = 'own'; p.style.color = 'red'; d.append(p);
        d.insertAdjacentHTML('beforeend', '<p id=markup style=\"color: red\">')</script><p>";
    assert_eq!(with_policy("style-src 'none'", markup), "style-src-attr inline  markup");
}

const TYPES: &str = "require-trusted-types-for 'script'; trusted-types own default";

#[test]
fn plain_text_does_not_go_where_code_does() {
    let markup = "<p id=p></p><script nonce=n>
        const attempt = f => { try { console.log(f()) } catch (e) { console.log(e.name) } };
        const own = trustedTypes.createPolicy('own', { createHTML: x => x + '!', createScript: x => x });
        attempt(() => p.innerHTML = 'a'); attempt(() => p.setAttribute('onclick', 'a'));
        attempt(() => document.createElement('script').src = 'a'); attempt(() => eval('1'));
        attempt(() => trustedTypes.createPolicy('other', {}).name);
        attempt(() => { p.innerHTML = own.createHTML('a'); return p.innerHTML });
        attempt(() => eval(own.createScript('1 + 1')));
        const add = text => { const s = document.createElement('script');
            s.append(text); document.head.append(s) };
        add('console.log(\"bad\")');
        trustedTypes.createPolicy('default', { createScript: x => x.replace('bad', 'good') });
        add('console.log(\"bad\")');</script>";
    let found = with_policy(TYPES, markup);
    let own = "TypeError\nTypeError\nTypeError\nEvalError\nTypeError\na!\n2\ngood\n";
    assert!(found.starts_with(own), "{found}");
    assert!(found.contains("require-trusted-types-for trusted-types-sink Element innerHTML|a"), "{found}");
    assert!(found.contains("trusted-types trusted-types-policy other"), "{found}");
}

#[test]
fn copies_of_scripts_have_to_be_allowed_again() {
    let markup = "<div id=d></div><script nonce=n>
        const own = trustedTypes.createPolicy('own', { createScript: x => x }), asked = [];
        const make = text => { const s = document.createElement('script'); s.text = own.createScript(text); return s };
        const first = make('console.log(\"first\")');
        d.append(first.cloneNode(true)); d.append(first);
        const second = make('console.log(\"second\")'), range = new Range();
        trustedTypes.createPolicy('default', { createScript: x => { asked.push(x); return x } });
        document.createElement('p').append(second); range.selectNode(second);
        d.append(range.cloneContents()); d.append(second); console.log(asked.length);</script>";
    let found = with_policy(TYPES, markup);
    assert!(found.starts_with("first\nsecond\nsecond\n1\n"), "{found}");
}

#[test]
fn pages_cannot_stand_in_for_trusted_text() {
    let markup = "<p id=p></p><script nonce=n>
        const own = trustedTypes.createPolicy('own', { createHTML: x => x }).createHTML('safe');
        TrustedHTML.prototype.toString = () => 'bad'; p.innerHTML = own; console.log(p.innerHTML);
        try { p.innerHTML = Object.create(own); } catch (e) { console.log(e.name) }</script>";
    assert!(with_policy(TYPES, markup).starts_with("safe\nTypeError\n"));
}

#[test]
fn scripts_in_svg_run() {
    let markup = "<svg><script>console.log(document.currentScript instanceof SVGScriptElement)</script></svg>
        <svg><script href=a.js></script></svg>";
    assert_eq!(output(markup, &[("a.js", "console.log('a')")]), "true\na");
}

#[test]
fn blank_documents_do_not_say_where_they_are() {
    let page = Page::new(
        "<iframe id=f></iframe><iframe src=inner.html></iframe><script>
        console.log(f.contentDocument.referrer);
        f.contentWindow.eval('fetch(\"/fetched\")')</script>",
        &[("inner.html", "<script>fetch('/fetched')</script>")],
    );
    assert_eq!(page.log(), "https://example.org/dir/page.html");
    let seen = page.host.resources.1.lock().unwrap();
    let fetched = seen.iter().filter(|request| request.url.path() == "/fetched");
    let nameless = fetched.map(|request| request.policies.as_ref().unwrap().is_nameless());
    assert_eq!(nameless.collect::<Vec<_>>(), [true, false]);
}

#[test]
fn documents_go_elsewhere_after_a_while() {
    let refresh = "<meta http-equiv=refresh content='0; url=a.html'>";
    let page = Page::new(
        "<iframe src=r.html></iframe><iframe sandbox src=r.html></iframe>",
        &[("r.html", &format!("{refresh}<meta http-equiv=refresh content='0; b.html'>"))],
    );
    let asked: Vec<String> = page.host.seen.borrow().iter().map(|r| r.url.path().to_owned()).collect();
    assert_eq!(asked, ["/dir/r.html", "/dir/r.html", "/dir/a.html"]);
    let page = Page::new(refresh, &[]);
    assert_eq!(page.host.navigations.borrow().len(), 1);
}

#[test]
fn reports_are_plain_objects() {
    let policy = "script-src 'nonce-n'";
    let markup = "<script nonce=n>
        new ReportingObserver(([report], o) => { o.disconnect();
            console.log(report.type, Object.getPrototypeOf(report.body) === Object.prototype,
                Object.keys(report.body).slice(0, 3), 'toJSON' in report) }).observe();
        const s = document.createElement('script'); s.text = '1'; document.head.append(s)</script>";
    let found = with_policy(policy, markup);
    assert!(
        found.contains("csp-violation true [\"blockedURL\", \"columnNumber\", \"disposition\"] false"),
        "{found}"
    );
}

#[test]
fn servers_can_ask_for_the_hashes_of_scripts() {
    let files = [("m.js", "import './n.js'"), ("n.js", "1"), ("d.json", "{}")];
    let mut page = Page::new("<p>", &files);
    // Resources are found by all of their address, with the query.
    for (address, text) in [("https://example.org/dir/a.js?1", "a"), ("https://other.example/b.js", "1")] {
        page.host.resources.insert(address.to_owned(), ("text/javascript".to_owned(), text.to_owned()));
    }
    let headers = [
        ("Reporting-Endpoints", "e=\"/reports\""),
        ("Content-Security-Policy", "script-src * 'unsafe-inline' 'report-sha256'; report-to e"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    let address = spook_net::Url::parse("https://example.org/dir/page.html").unwrap();
    let policies = spook_net::policies::Policies::from_response(&address, 200, &headers);
    let document = page.world.document.borrow().root();
    page.world.info(document).policies().replace(&policies);
    let log = page.run(
        "new ReportingObserver(() => console.log('observed')).observe();
         const add = (src, more) => new Promise(done => {
             const s = Object.assign(document.createElement('script'), { src, ...more });
             s.onload = s.onerror = done;
             document.head.append(s);
         });
         (async () => {
             await add('a.js?1');
             await add('https://other.example/b.js');
             await add('https://other.example/b.js', { crossOrigin: 'anonymous' });
             await add('m.js', { type: 'module' });
             await add('missing.js');
             await import('https://example.org/dir/d.json', { with: { type: 'json' } });
             document.head.append(Object.assign(document.createElement('script'), { text: '2' }));
             console.log('done');
         })()",
    );
    assert!(log.ends_with("done") && !log.contains("observed"), "{log}");
    let seen = page.host.seen.borrow();
    let sent = seen.iter().filter(|request| request.url.path() == "/reports");
    let bodies: Vec<_> =
        sent.map(|request| String::from_utf8_lossy(common::sent(request).unwrap()).into_owned()).collect();
    let one = "sha256-a4ayc/80/OGda4BO/1o/V0etpOqiLx1JwB5S3beHW0s=";
    let expected = [
        ("https://example.org/dir/a.js?1", "sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs="),
        ("https://other.example/b.js", ""),
        ("https://other.example/b.js", one),
        ("https://example.org/dir/m.js", "sha256-mOy825fdVcHAvM4I4w9e6e4mXG/yxYn2jhNrwHRFGNI="),
        ("https://example.org/dir/n.js", one),
        // The server did answer, with nothing in it.
        ("https://example.org/dir/missing.js", "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="),
    ];
    assert_eq!(bodies.len(), expected.len(), "{bodies:?}");
    for (body, (url, hash)) in bodies.iter().zip(expected) {
        let part = format!(
            "\"body\":{{\"documentURL\":\"https://example.org/dir/page.html\",\"subresourceURL\":\"{url}\",\
             \"hash\":\"{hash}\",\"type\":\"subresource\",\"destination\":\"script\"}}"
        );
        assert!(body.contains("\"type\":\"csp-hash\"") && body.contains(&part), "{body}\n{part}");
    }
}

#[test]
fn objects_need_permission_without_an_address_too() {
    let markup =
        "<object id=a type=text/html></object><embed id=b type=application/x-c><object id=c></object>";
    assert_eq!(
        with_policy("object-src 'none'", markup),
        "object-src https://example.org/dir/page.html  a\nobject-src https://example.org/dir/page.html  b"
    );
    assert_eq!(with_policy("object-src 'self'", markup), "");
}

#[test]
fn lines_count_from_the_start_of_the_page() {
    let markup = "\n<p>\u{e9}\n</p><script nonce=n>
        document.addEventListener('securitypolicyviolation', e =>
            console.log(e.lineNumber, e.columnNumber, e.sourceFile.split('/').pop()));
        try { eval('1') } catch {}</script>
        <script>1</script><script nonce=n>null.x\n//# sourceURL=named.js</script>";
    let found = with_policy("script-src 'nonce-n'", markup);
    for place in ["7 15 page.html", "8 17 page.html", "at named.js:8:"] {
        assert!(found.contains(place), "{found}");
    }
}

#[test]
fn violations_tell_where_a_style_is() {
    let markup = "\n<style id=a>p { color: red }</style>\n<p>\n  <style id=b>\np { color: red }</style>
        <script nonce=n>document.addEventListener('securitypolicyviolation', e =>
            console.log(e.target.id, e.lineNumber, e.columnNumber))</script>\n<style id=c>p {}</style>";
    let start = "<head><meta http-equiv=Content-Security-Policy content=\"style-src 'self'\">";
    let found = output(&format!("{start}{markup}"), &[]);
    assert!(found.contains("c 8 13"), "{found}");
    let listen = "<script>document.addEventListener('securitypolicyviolation', e =>
        console.log(e.target.id, e.lineNumber, e.columnNumber))</script>";
    let found = output(&format!("{start}{listen}{markup}"), &[]);
    for place in ["a 3 13", "b 5 15", "c 9 13"] {
        assert!(found.contains(place), "{found}");
    }
}

#[test]
fn lines_of_files_count_from_their_own_start() {
    let listen = "<script nonce=n>document.addEventListener('securitypolicyviolation', e =>
        console.log(e.lineNumber, e.columnNumber, e.sourceFile.split('/').pop()))</script>";
    let markup = format!("\n\n{listen}\n<p><script nonce=n src=file.js></script>");
    let start = "<head><meta http-equiv=Content-Security-Policy content=\"script-src 'nonce-n'\">";
    let file = "\ntry { eval('1') } catch (e) { console.log(e.stack.includes('file.js:2:')) }";
    let found = output(&format!("{start}{markup}"), &[("file.js", file)]);
    assert!(found.contains("true") && found.contains("2 7 file.js"), "{found}");
}

#[test]
fn frames_get_the_features_that_are_handed_on() {
    let child = "<script>const x = new XMLHttpRequest(); x.open('GET', 'child.html', false);
        let found = 'sent'; try { x.send() } catch (e) { found = e.name }
        parent.postMessage([found, document.permissionsPolicy.allowsFeature('sync-xhr')].join(), '*')</script>";
    let markup = "<script>onmessage = e => console.log(e.data)</script>
        <iframe src=child.html></iframe><iframe id=f src=child.html allow=\"sync-xhr 'none'\"></iframe>
        <script>console.log(document.permissionsPolicy.features(), f.permissionsPolicy.allowedFeatures(),
            crossOriginIsolated, typeof SharedArrayBuffer)</script>";
    let found = output(markup, &[("child.html", child)]);
    let mut lines: Vec<_> = found.lines().collect();
    lines[1..].sort_unstable();
    assert_eq!(lines[1..], ["NetworkError,false", "sent,true"], "{found}");
    assert!(lines[0].ends_with("false undefined"), "{found}");
}

#[test]
fn forms_and_timers_are_held_to_the_policy_that_counts() {
    let markup = "<form id=f action=\"javascript:console.log('bad')\"></form>
        <iframe srcdoc=\"<meta http-equiv=Content-Security-Policy content=\"script-src 'none'\">\"></iframe>
        <style id=s onerror=1>p {}</style><script nonce=n>
        s.addEventListener('error', () => console.log('no style'));
        f.submit(); console.log(setTimeout.call(window, 'console.log(1)'));
        document.styleSheets</script>";
    let found = with_policy("form-action 'none'; script-src 'nonce-n'; style-src 'none'", markup);
    assert!(found.contains("form-action") && found.contains("no style") && !found.contains("bad"), "{found}");
    assert!(found.lines().any(|line| line == "0"), "{found}");
}

#[test]
fn frames_do_not_take_the_page_away() {
    let went = |attributes: &str, address: &str| {
        let mut page = Page::new("<body><script>onmessage = e => console.log(e.data)</script>", &[]);
        let source = format!(
            "<script>try {{ top.location = '{address}'; parent.postMessage('went', '*') }}
             catch (e) {{ parent.postMessage(e.name, '*') }}</script>"
        );
        let resource = ("text/html".to_owned(), source);
        page.host.resources.insert("https://ads.example/a.html".to_owned(), resource);
        let frame = format!("<iframe {attributes} src=https://ads.example/a.html></iframe>");
        let said = page.run(&format!("document.body.innerHTML = '{frame}'"));
        (said, page.host.navigations.borrow().len())
    };
    let (blocked, went_away) = (("SecurityError".to_owned(), 0), ("went".to_owned(), 1));
    assert_eq!(went("", "https://bad.example/"), blocked);
    // Whoever signs in there comes back, and the page can allow the rest.
    assert_eq!(went("", "https://www.example.org/back"), went_away);
    assert_eq!(went("sandbox=\"allow-scripts allow-top-navigation\"", "https://bad.example/"), went_away);
}
