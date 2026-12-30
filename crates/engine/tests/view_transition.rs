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
fn view_transition_animation_targets_keep_their_names() {
    let result = run(
        r#"const root = document.documentElement;
        const animate = pseudoElement => root.animate(
            {transform: ['translateX(0px)', 'translateX(100px)']}, {duration: 10000, pseudoElement});
        const find = pseudoElement => root.getAnimations({pseudoElement});
        const first = animate('::VIEW-TRANSITION-GROUP(  Hero ');
        const second = animate('::view-transition-group(hero)');
        log.push(first.effect.pseudoElement, second.effect.pseudoElement);
        log.push(find('::view-transition-group( Hero )')[0] === first,
                 find('::view-transition-group(hero')[0] === second,
                 find('::view-transition-group(root)').length);
        first.effect.pseudoElement = '::view-transition-old( H\\65 ro )';
        log.push(first.effect.pseudoElement, find('::view-transition-group(Hero)').length,
                 find('::view-transition-old(Hero)')[0] === first);
        first.cancel();
        second.cancel();
        log.push('done')"#,
    );
    assert_eq!(
        result,
        "::view-transition-group(Hero),::view-transition-group(hero),true,true,0,::view-transition-old(Hero),0,true,done"
    );
}

#[test]
fn view_transition_animation_requires_one_concrete_target() {
    let result = run(
        "const effect = new KeyframeEffect(document.documentElement, [], {
             pseudoElement: '::view-transition-image-pair( card )'
         });
         for (const value of ['(*)', '()', '(a b)', '(initial)', '(card.extra)', '(card):only-child']) {
             try { effect.pseudoElement = '::view-transition-new' + value }
             catch (error) { log.push(error.name) }
         }
         log.push(effect.pseudoElement, 'done')",
    );
    assert_eq!(
        result,
        "SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,SyntaxError,::view-transition-image-pair(card),done"
    );
}

#[test]
fn view_transition_slides_live_and_captured_viewports() {
    let mut page = Page::new(24.0, 24.0);
    page.load_html(
        "<style>
            html { background:red }
            ::view-transition-old(root) { animation:none; transform:translateX(-50%) }
            ::view-transition-new(root) { animation:none; transform:translateX(50%) }
        </style>",
        None,
    );
    page.evaluate(
        "window.ready = false;
         const t = document.startViewTransition(() => {
             document.documentElement.style.background = 'black';
             document.body.style.cssText = 'position:fixed;inset:0 auto 0 0;width:12px;margin:0;background:blue';
         });
         t.waitUntil(new Promise(() => {}));
         t.ready.then(() => window.ready = true)",
    )
    .unwrap();
    page.run_until(Duration::from_secs(2), &mut |page| page.evaluate("window.ready").unwrap() == "true");
    assert_eq!(
        page.evaluate("getComputedStyle(document.documentElement, '::view-transition-old(root)').transform")
            .unwrap(),
        "matrix(1, 0, 0, 1, -12, 0)"
    );
    let mut pixels = [0; 24 * 24 * 4];
    for (color, expected) in [("blue", [0, 0, 255, 255]), ("lime", [0, 255, 0, 255])] {
        page.evaluate(&format!("document.body.style.background = '{color}'")).unwrap();
        assert!(page.render(&mut pixels, 24, 24, 1.0));
        assert_eq!(&pixels[4 * 6..4 * 7], &[255, 0, 0, 255]);
        assert_eq!(&pixels[4 * 18..4 * 19], &expected);
    }
    page.evaluate("t.skipTransition()").unwrap();
    assert!(page.render(&mut pixels, 24, 24, 1.0));
    assert_eq!(&pixels[4 * 6..4 * 7], &[0, 255, 0, 255]);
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
