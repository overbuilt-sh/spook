use spook_engine::Page;
use std::time::Duration;

fn run(source: &str) -> String {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<style>html { background:red }</style>", None);
    page.evaluate("window.log = []").unwrap();
    page.evaluate(source).unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| {
        page.evaluate("log.includes('done')").unwrap() == "true"
    });
    page.evaluate("log.join(',')").unwrap()
}

#[test]
fn view_transition_wait_until() {
    let result = run("const t = document.startViewTransition();
        let release;
        t.waitUntil(new Promise(resolve => release = resolve));
        t.ready.then(() => {
            document.getAnimations().forEach(a => a.finish());
            requestAnimationFrame(() => requestAnimationFrame(() => {
                log.push(document.activeViewTransition === t);
                release();
            }));
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(result, "true,done");
}

#[test]
fn duplicate_view_transition_names() {
    let result = run("const t = document.startViewTransition(() => {
        document.body.innerHTML = '<div></div><div></div>';
        for (const div of document.querySelectorAll('div')) div.style.viewTransitionName = 'same';
    });
    t.ready.catch(e => log.push(e.name));
    t.finished.then(() => log.push('done'))");
    assert_eq!(result, "InvalidStateError,done");
}

#[test]
fn view_transition_computed_styles() {
    let result = run("const t = document.startViewTransition();
        t.ready.then(() => {
            const style = getComputedStyle(document.documentElement, '::view-transition-old(root)');
            log.push(style.animationDuration, style.animationName);
            t.skipTransition();
        });
        t.finished.then(() => log.push('done'))");
    assert_eq!(result, "0.25s,-ua-view-transition-fade-out,done");
}

#[test]
fn pending_view_transition_releases_the_viewport() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html("<style>html { background:red }</style>", None);
    page.evaluate(
        "window.reason = '';
        const t = document.startViewTransition(() => {
            document.documentElement.style.background = 'blue';
            return new Promise(() => {});
        });
        t.ready.catch(e => window.reason = e.name)",
    )
    .unwrap();
    page.run_until(Duration::from_secs(6), &mut |page| {
        page.evaluate("window.reason").unwrap() == "TimeoutError"
    });
    assert_eq!(page.evaluate("window.reason").unwrap(), "TimeoutError");
    assert_eq!(page.evaluate("document.activeViewTransition === null").unwrap(), "true");
    let mut pixels = [0; 24 * 24 * 4];
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert_eq!(&pixels[..4], &[0, 0, 255, 255]);
}

#[test]
fn active_view_transition_types() {
    let result = run("const root = document.documentElement;
        const t = document.startViewTransition({types: ['a', 'a', 'none']});
        log.push(root.matches(':active-view-transition'), t.types.size, [...t.types].join(':'));
        log.push(root.matches(':active-view-transition-type(b, a)'));
        t.types.delete('a');
        log.push(root.matches(':active-view-transition-type(*)'));
        t.types.add('b');
        log.push(root.matches(':active-view-transition-type(b)'));
        t.ready.then(() => t.skipTransition());
        t.finished.then(() => {
            t.types.add('c');
            log.push(root.matches(':active-view-transition'), 'done')
        })");
    assert_eq!(result, "true,2,a:none,true,false,true,false,done");
}

#[test]
fn view_transition_promises() {
    let result = run("const t = document.startViewTransition(() => {
            log.push('update'); document.documentElement.style.background = 'blue'
         });
         log.push(document.activeViewTransition === t);
         t.updateCallbackDone.then(() => log.push('updated'));
         t.ready.then(() => log.push('ready', document.getAnimations().length));
         t.finished.then(() => log.push(document.activeViewTransition === null, 'done'))");
    assert_eq!(result, "true,update,updated,ready,2,true,done");
}

#[test]
fn skipped_view_transition_still_updates() {
    let result = run("const t = document.startViewTransition(() => log.push('update'));
         t.skipTransition();
         t.ready.catch(e => log.push(e.name));
         t.updateCallbackDone.then(() => log.push('updated'));
         t.finished.then(() => log.push('done'))");
    assert_eq!(result, "AbortError,update,updated,done");
}

#[test]
fn rejected_view_transition_update() {
    let result = run("const t = document.startViewTransition({update: () => Promise.reject('failed')});
         Promise.all([t.updateCallbackDone, t.ready, t.finished].map(p => p.catch(e => log.push(e))))
           .then(() => log.push('done'))");
    assert_eq!(result, "failed,failed,failed,done");
}
