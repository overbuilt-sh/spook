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
         script-src-elem inline javascript:console.log('bad') \n\
         script-src-elem inline console.log(1) i"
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
        top.location = 'other.html'; parent.postMessage(String(open('x.html')), '*');
        const f = document.createElement('form'); f.action = 'x.html'; document.documentElement.append(f);
        f.submit(); parent.postMessage(origin, '*')</script>";
    let mut page = Page::new(
        "<script>onmessage = e => console.log(e.data)</script>
         <iframe sandbox=allow-scripts src=child.html></iframe>",
        &[("child.html", child)],
    );
    assert_eq!(page.log(), "SecurityError\nnull\nnull");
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
    assert_eq!(found, "https://example.org/dir/page.html");
}
