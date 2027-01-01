//! What a window has besides its document.

mod common;
use common::{Page, output, sent};
use spook_bindings::input::{self, Key, Modifiers, Mouse};
use spook_bindings::{Mode, Navigation};

fn check(cases: &[(&str, &str)]) {
    let mut page = Page::new("<!doctype html><body>", &[("data.json", "{\"a\": [1]}")]);
    for (expression, expected) in cases {
        let source = format!("(async () => {{ console.log(String(await ({expression}))) }})()");
        assert_eq!(page.run(&source), *expected, "{expression}");
    }
}

#[test]
fn origins_can_be_compared() {
    let mut page = Page::new(
        "<a id=a href='https://a.example.com/x'></a><a id=b></a><iframe id=f sandbox=allow-scripts></iframe>",
        &[],
    );
    let log = page.run(
        "const fails = value => {
             try { Origin.from(value); return false } catch (e) { return e instanceof TypeError }
         };
         const wrong = [null, undefined, 1, {}, 'relative', '', location, b, f.contentWindow, Origin,
             new MessageEvent('message', { origin })];
         console.log(wrong.every(fails));
         const own = Origin.from(origin), one = new Origin, two = Origin.from('data:,');
         const same = [self, new URL('/x', location), own, 'blob:' + origin + '/1'];
         console.log(same.every(value => own.isSameOrigin(Origin.from(value))), own.opaque);
         console.log(one.opaque, one.isSameOrigin(one), one.isSameSite(two), Origin.from(two).isSameOrigin(two));
         const link = Origin.from(a), other = Origin.from('https://b.example.com:8443');
         console.log(link.isSameOrigin(other), link.isSameSite(other),
             link.isSameSite(Origin.from('http://a.example.com')));
         onmessage = e => console.log(e.origin === origin, Origin.from(e).isSameOrigin(own), originAgentCluster);
         postMessage(1)",
    );
    assert_eq!(log, "true\ntrue false\ntrue true false true\nfalse true false\ntrue true false");
}

#[test]
fn autocorrect_follows_form_ownership_and_input_type() {
    let mut page = Page::new(
        "<form id=f autocorrect=OFF><div id=d></div><textarea id=t></textarea></form>
        <form id=g></form><input id=i form=f>",
        &[],
    );
    let result = page.run(
        "const log=[d.autocorrect,t.autocorrect,i.autocorrect];
         i.setAttribute('form','g'); log.push(i.autocorrect);
         t.setAttribute('autocorrect','invalid'); log.push(t.autocorrect);
         i.autocorrect=true; log.push(i.getAttribute('autocorrect'));
         for (const type of ['password','email','url','text']) {i.type=type; log.push(i.autocorrect)}
         i.autocorrect=0; log.push(i.getAttribute('autocorrect')); console.log(log.join())",
    );
    assert_eq!(result, "true,false,false,true,true,on,false,false,false,true,off");
}

#[test]
fn writing_suggestions_inherit_only_when_absent() {
    let mut page = Page::new(
        "<body><div id=a writingsuggestions=FaLsE><b><textarea disabled id=t></textarea></b></div>",
        &[],
    );
    let result = page.run(
        "const log=[typeof t.writingSuggestions,t.writingSuggestions];
         t.writingSuggestions='false '; log.push(t.getAttribute('writingsuggestions').length,t.writingSuggestions);
         t.writingSuggestions=''; log.push(t.writingSuggestions);
         t.removeAttribute('writingsuggestions'); log.push(t.writingSuggestions);
         document.body.append(t); log.push(t.writingSuggestions);
         t.writingSuggestions=false; log.push(t.writingSuggestions); console.log(log.join())",
    );
    assert_eq!(result, "string,false,6,true,true,false,true,false");
}

#[test]
fn spellcheck_reflects_live_parents_and_editor_defaults() {
    let mut page = Page::new(
        "<body><div id=a spellcheck=FaLsE><span id=s spellcheck=' true'></span>
        <input id=i><textarea id=t></textarea><div contenteditable id=h><b id=b></b></div></div>
        <div id=z spellcheck></div>",
        &[],
    );
    let result = page.run(
        "const log=[s.spellcheck,i.spellcheck,t.spellcheck,b.spellcheck];
         z.append(s); s.setAttribute('spellcheck','falſe'); log.push(s.spellcheck);
         i.type='password';log.push(i.spellcheck);
         s.spellcheck=false;log.push(s.getAttribute('spellcheck'),s.spellcheck);
         h.removeAttribute('contenteditable');log.push(b.spellcheck);
         a.spellcheck=true;log.push(b.spellcheck);console.log(log.join())",
    );
    assert_eq!(result, "false,true,true,true,true,false,false,false,false,true");
}

#[test]
fn input_event_keeps_script_ranges_across_dispatch_and_mutation() {
    common::STRESS.set(3);
    let mut page = Page::new("<!doctype html><body>abc", &[]);
    common::STRESS.set(0);
    let result = page.run(
        "const text=document.body.firstChild;
         function make(startOffset) { return new StaticRange({startContainer:text,startOffset,
             endContainer:text,endOffset:3}) }
         const first=make(0), second=make(1), source=[first,second,first];
         const event=new InputEvent('input',{targetRanges:source.values()});
         source.length=0;
         const log=[];
         function inspect() {
             const ranges=event.getTargetRanges();
             log.push(ranges.length,ranges[0]===first,ranges[1]===second,ranges[2]===first,ranges[0].endOffset);
             ranges.pop();
         }
         inspect(); text.data='a';
         document.body.oninput=inspect; document.body.dispatchEvent(event); inspect();
         function* invalid() { yield first; yield {}; throw Error('read past invalid range') }
         for(const targetRanges of [null,{},[first,document.createRange()],invalid()]) {
             try { new InputEvent('input',{targetRanges});log.push('accepted') }
             catch(e){ log.push(e.name) }
         }
         console.log(log.join())",
    );
    assert_eq!(
        result,
        "3,true,true,true,3,3,true,true,true,3,3,true,true,true,3,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn composed_input_ranges_are_scoped_to_the_listener_tree() {
    let mut page = Page::new("<!doctype html><body><div id=host></div>", &[]);
    let result = page.run(
        "const outer=host.attachShadow({mode:'closed'}), inner=document.createElement('div');
         outer.append(inner);
         const root=inner.attachShadow({mode:'closed'}), text=document.createTextNode('abc');
         root.append(text);
         const range=new StaticRange({startContainer:text,startOffset:0,endContainer:text,endOffset:2});
         const e=new InputEvent('input',{composed:true,bubbles:true,targetRanges:[range]});
         const log=[e.getTargetRanges().length];
         for(const target of [document,outer,root]) {
             for(const capture of [true,false])
                 target.addEventListener('input', ev=>log.push(ev.getTargetRanges().length),capture);
         }
         text.dispatchEvent(e); log.push(e.getTargetRanges().length);
         console.log(log.join())",
    );
    assert_eq!(result, "1,0,0,1,1,0,0,0");
}

#[test]
fn an_inactive_image_never_selects_a_source_in_the_callers_view() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "const other = document.implementation.createHTMLDocument();
         const photo = other.createElement('img');
         photo.crossOrigin = 'anonymous';
         photo.srcset = 'https://other.example/photo.png 1x';
         other.body.append(photo)",
    );
    page.host.picture_choices.set(0);
    let result = page.run("photo.decode().then(() => console.log('loaded'), e => console.log(e.name))");
    assert_eq!(result, "EncodingError");
    assert_eq!(page.host.picture_choices.get(), 0);
}

#[test]
fn detached_decode_batches_keep_promise_order_through_gc_and_source_round_trips() {
    common::STRESS.set(3);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.world.task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const log = [];
             function watch(image, name) {
                 image.decode().then(() => log.push(name), e => log.push(name + ':' + e.name));
             }
             (() => {
                 const image = new Image();
                 image.onload = () => log.push('load');
                 image.src = 'a.png';
                 watch(image, 'a1'); watch(image, 'a2');
                 image.src = 'b.png';
                 watch(image, 'b');
                 image.src = 'a.png';
                 watch(image, 'current'); watch(image, 'last');
             })()",
            "test.js",
        );
        cx.check(result);
    });
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(
        page.eval("log.join()"),
        "load,a1:EncodingError,a2:EncodingError,b:EncodingError,current,last"
    );
}

#[test]
fn promoted_lazy_images_keep_only_the_new_owners_decode_under_gc() {
    common::STRESS.set(3);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.world.task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const log = [], other = document.implementation.createHTMLDocument();
             const photo = new Image();
             photo.loading = 'lazy';
             photo.src = 'photo.png';
             photo.onload = () => log.push('load');
             photo.decode().then(() => log.push('stale'), e => log.push(e.name));
             other.adoptNode(photo);
             document.adoptNode(photo);
             photo.decode().then(() => log.push('current'), e => log.push(e.name));
             Promise.resolve().then(() => photo.loading = 'eager')",
            "test.js",
        );
        cx.check(result);
    });
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.eval("log.join()"), "load,EncodingError,current");
}

#[test]
fn detached_image_targets_survive_collection_inside_an_earlier_load_handler() {
    common::STRESS.set(3);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "const log = [];
         function add(n) {
             const photo = new Image();
             photo.onload = () => {
                 if (!n) for (let i = 0; i < 100; i++) log.push({i});
                 log.push(n);
             };
             photo.src = 'image' + n + '.png';
         }
         add(0); add(1); add(2)",
    );
    assert_eq!(page.eval("log.slice(-3).join()"), "0,1,2");
}

#[test]
fn adopted_image_decodes_stay_traced_until_the_old_requests_reject() {
    common::STRESS.set(3);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.world.task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const results = [], other = document.implementation.createHTMLDocument();
             for (let i = 0; i < 12; i++) {
                 const photo = new Image();
                 photo.src = 'photo.png';
                 photo.decode().then(() => results.push('stale'), e => results.push(e.name));
                 other.adoptNode(photo);
                 document.adoptNode(photo);
                 photo.decode().then(() => results.push('current'), e => results.push(e.name));
             }",
            "test.js",
        );
        cx.check(result);
    });
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.eval("results.length"), "24");
    assert_eq!(page.eval("results.filter(x => x === 'EncodingError').length"), "12");
    assert_eq!(page.eval("results.filter(x => x === 'current').length"), "12");
}

#[test]
fn restored_history_state_is_traced_by_the_history_and_then_the_retained_event() {
    use spook_bindings::{Past, traversed};

    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "let saved, weak, queued;
         history.replaceState({nested:{n:1}}, '', '#one');
         history.pushState({n:2}, '', '#two');
         history.state.n = 3;
         onpopstate = e => {
             saved = e;
             weak = new WeakRef(e.state);
             e.state.nested.n = 7;
         };
         onhashchange = e => {
             queued = [new URL(e.oldURL).hash, new URL(e.newURL).hash,
                       history.state === saved.state, saved.state.nested.n].join();
         }",
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("history.state.n"), "3");
    let entries: Vec<_> = page
        .host
        .navigations
        .take()
        .into_iter()
        .filter_map(|navigation| match navigation {
            Navigation::SameDocument { entry, .. } => Some(entry),
            _ => None,
        })
        .collect();
    assert_eq!(entries.len(), 2);
    let past = Past { step: entries[0].step, from: Some(entries[1].clone()), entries, at: 0 };
    traversed(&mut page.vm, &page.world, past);
    // Collect between synchronous popstate and the queued hashchange task.
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.eval("queued"), "#two,#one,true,7");
    assert_eq!(page.eval("history.state === saved.state && history.state.nested.n === 7"), "true");
    page.run("history.replaceState({n:2}, '')");
    page.vm.collect_garbage();
    assert_eq!(page.eval("weak.deref() === saved.state && saved.state.nested.n === 7"), "true");
    page.run("saved = null");
    page.vm.collect_garbage();
    assert_eq!(page.eval("weak.deref()"), "undefined");
}

#[test]
fn reentrant_branch_disposes_in_order_and_preserves_the_activation_wrapper() {
    use spook_bindings::{Past, traversed};

    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "const log = [], original = new WeakRef(navigation.currentEntry);
         navigation.updateCurrentEntry({state:{n:7}});
         navigation.currentEntry.ondispose = e => log.push('original',e.target === original.deref());
         history.pushState(1,'','#one');
         history.pushState(2,'','#two');
         navigation.currentEntry.ondispose = e => log.push('two',e.target.index);
         navigation.entries()[1].ondispose = e => {
             log.push('one',e.target.index);
             navigation.currentEntry.ondispose = () => log.push('branch');
             history.replaceState(4,'','#last');
         }",
    );
    let entries = page.world.main().entries.all.borrow().clone();
    let past = Past { step: entries[0].step, from: Some(entries[2].clone()), entries, at: 0 };
    traversed(&mut page.vm, &page.world, past);
    page.settle();
    page.run(
        "navigation.oncurrententrychange = e => {
             log.push(e.navigationType);
             if (e.from === original.deref()) history.pushState(3,'','#branch');
         };
         history.replaceState(0,'','#start')",
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("log.join()"), "replace,push,one,-1,replace,branch,two,-1,original,true");
    page.run("const activated = navigation.activation.entry");
    assert_eq!(
        page.eval(
            "[activated === original.deref(),activated.index,activated.getState().n,
              navigation.entries().length,location.hash].join()"
        ),
        "true,-1,7,2,#last"
    );
}

#[test]
fn queued_traversal_follows_the_key_when_the_target_id_changes() {
    use spook_bindings::{Entry, Past, may_traverse, traversed};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run("history.pushState(1,'','#later')");
    page.world.clone().task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const old = navigation.entries()[0], log = [];
             const back = navigation.traverseTo(old.key);
             back.committed.then(e=>log.push(e.key===old.key,e.id!==old.id));
             back.finished.then(e=>log.push(e===navigation.currentEntry,old.index))",
            "test.js",
        );
        cx.check(result);
    });
    // Synchronize a same-origin replacement before the queued lookup runs.
    let mut entries = page.world.main().entries.all.borrow().clone();
    let old = &entries[0];
    let mut replacement = Entry::new(old.url.join("#replacement").unwrap(), old.document);
    replacement.key.clone_from(&old.key);
    replacement.step = old.step;
    entries[0] = replacement.clone();
    let updated = Past { step: entries[1].step, from: None, entries: entries.clone(), at: 1 };
    traversed(&mut page.vm, &page.world, updated);
    page.vm.collect_garbage();
    page.settle();
    let requests = page.host.navigations.take();
    assert!(requests.iter().any(|n| matches!(n, Navigation::TraverseTo(key) if key == &replacement.key)));
    assert!(may_traverse(&mut page.vm, &page.world, &replacement));
    let arrived = Past { step: replacement.step, from: Some(entries[1].clone()), entries, at: 0 };
    traversed(&mut page.vm, &page.world, arrived);
    page.settle();
    assert_eq!(page.eval("log.join()"), "true,true,true,-1");
}

#[test]
fn queued_back_rejects_if_an_earlier_traversal_already_reached_the_target() {
    use spook_bindings::{Past, traversed};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run("history.pushState(1,'','#later')");
    let entries = page.world.main().entries.all.borrow().clone();
    page.world.clone().task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const log = [];
             navigation.onnavigate = navigation.onnavigateerror = e => log.push(e.type);
             const back = navigation.back();
             back.committed.catch(e => log.push(e.name));
             back.finished.catch(e => log.push(e.name))",
            "test.js",
        );
        cx.check(result);
    });
    // Deliver the embedder's earlier commit before draining the queued back().
    let past = Past { step: entries[0].step, from: Some(entries[1].clone()), entries, at: 0 };
    traversed(&mut page.vm, &page.world, past);
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.eval("log.join()"), "InvalidStateError,InvalidStateError");
}

#[test]
fn queued_forward_survives_gc_and_rejects_both_promises_when_pruned() {
    use spook_bindings::{Past, traversed};

    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run("history.pushState(1,'','#old')");
    let entries = page.world.main().entries.all.borrow().clone();
    let past = Past { step: entries[0].step, from: Some(entries[1].clone()), entries, at: 0 };
    traversed(&mut page.vm, &page.world, past);
    page.settle();
    // Leave the traversal task queued, with no script references to its promises.
    page.world.clone().task(&mut page.vm, |cx| {
        let result = cx.vm.run_script(
            "const log = [], key = navigation.entries()[1].key;
             navigation.onnavigateerror = () => log.push('unexpected');
             (() => {
                 const a = navigation.forward({info:{n:1}});
                 const b = navigation.traverseTo(key);
                 log.push(a.committed===b.committed,a.finished===b.finished);
                 let reason;
                 a.committed.catch(e=>{reason=e; log.push(e instanceof DOMException,e.name)});
                 b.finished.catch(e=>log.push(e===reason,e.name));
             })();
             history.pushState(2,'','#branch')",
            "test.js",
        );
        cx.check(result);
    });
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.eval("log.join()"), "true,true,true,InvalidStateError,true,InvalidStateError");
    page.run(
        "log.length=0;
         const missing = navigation.traverseTo(key);
         missing.committed.catch(e=>log.push(e.name));
         missing.finished.catch(e=>log.push(e.name))",
    );
    assert_eq!(page.eval("log.join()"), "InvalidStateError,InvalidStateError");
}

#[test]
fn retained_replaced_entry_keeps_its_document_but_loses_its_index_after_gc() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "history.pushState(1,'','#old');
         const old = navigation.currentEntry;
         history.replaceState(2,'','#new');
         const next = navigation.currentEntry",
    );
    page.vm.collect_garbage();
    let state = "[old.key===next.key,old.id!==next.id,old.index,old.sameDocument,
                  next.index,next.sameDocument,navigation.entries()[1]===next].join()";
    assert_eq!(page.eval(state), "true,true,-1,true,1,true,true");
}

#[test]
fn first_navigation_access_after_replacement_keeps_the_activation_url() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run("const initial = location.href; history.replaceState(1,'','#later')");
    page.vm.collect_garbage();
    page.run("const a = navigation.activation.entry");
    let state = "[a.url===initial,a.index,a===navigation.currentEntry,navigation.entries().length].join()";
    assert_eq!(page.eval(state), "true,-1,false,1");
}

#[test]
fn restored_activation_traces_the_departing_entry_but_cannot_cross_an_origin_gap() {
    use spook_bindings::{Entry, Past, next_serial, reactivated};

    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run("const saved = navigation.activation");
    let first = page.world.main().entries.all.borrow()[0].clone();
    let away = Entry::new(first.url.join("/away").unwrap(), next_serial());
    let past = Past {
        step: first.step,
        entries: vec![first.clone(), away.clone()],
        at: 0,
        from: Some(away.clone()),
    };
    reactivated(&mut page.vm, &page.world, past);
    page.run("const weak = new WeakRef(saved.from); history.pushState(1,'','#branch')");
    page.vm.collect_garbage();
    let kept = "[saved.from === weak.deref(),saved.from.index,new URL(saved.from.url).pathname].join()";
    assert_eq!(page.eval(kept), "true,-1,/away");

    let foreign = Entry::new("https://other.example/".parse().unwrap(), next_serial());
    let step = first.step;
    let past = Past { step, entries: vec![first, foreign, away.clone()], at: 0, from: Some(away) };
    reactivated(&mut page.vm, &page.world, past);
    page.vm.collect_garbage();
    let state = "[saved === navigation.activation,saved.navigationType,saved.from === null].join()";
    assert_eq!(page.eval(state), "true,traverse,true");
}

#[test]
fn restored_hash_entry_has_one_history_state_from_pageshow_through_popstate() {
    use spook_bindings::{Past, reactivated};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "const log = [];
         history.replaceState({n:1},'','#first');
         navigation.updateCurrentEntry({state:{n:7}});
         const first = navigation.currentEntry;
         location.hash = 'later';
         location.hash = 'last';
         let shown;
         onpageshow = () => {
             shown = history.state;
             log.push(location.hash,shown?.n,navigation.currentEntry===first,first.getState().n);
             if (shown) shown.n = 2;
         };
         onpopstate = e => log.push(e.state===shown,e.state.n);
         onhashchange = e => log.push(new URL(e.oldURL).hash,new URL(e.newURL).hash);",
    );
    page.run("log.length = 0");
    let entries = page.world.main().entries.all.borrow().clone();
    let past = Past { step: entries[0].step, entries, at: 0, from: None };
    reactivated(&mut page.vm, &page.world, past);
    page.vm.collect_garbage();
    page.settle();
    let state = "[log.join(),history.state===shown].join()";
    assert_eq!(page.eval(state), "#first,1,true,7,true,2,#last,#first,true");
}

#[test]
fn reactivation_refreshes_entries_before_pageshow_and_roots_pending_disposal() {
    use spook_bindings::{Past, reactivated};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "const log = [], first = navigation.currentEntry;
         history.pushState(1,'','#away');
         navigation.updateCurrentEntry({state:{n:8}});
         const weak = new WeakRef(navigation.currentEntry);
         navigation.currentEntry.ondispose = e => {
             log.push('dispose',e.target === weak.deref(),e.target.index,e.target.getState().n);
         }",
    );
    let entries = page.world.main().entries.all.borrow().clone();
    let step = entries[0].step;
    page.run(
        "navigation.oncurrententrychange = () => log.push('unexpected');
         onpageshow = e => log.push('show',e.persisted,navigation.currentEntry === first,
             navigation.entries().length,weak.deref().index)",
    );
    let past = Past { entries: vec![entries[0].clone()], at: 0, step, from: None };
    reactivated(&mut page.vm, &page.world, past);
    page.vm.collect_garbage();
    // eval reads the log before the fixture drains queued tasks.
    assert_eq!(page.eval("log.join()"), "show,true,true,1,-1");
    assert_eq!(page.eval("log.join()"), "show,true,true,1,-1,dispose,true,-1,8");
}

#[test]
fn disposed_entry_never_reconnects_to_state_across_an_origin_gap() {
    use spook_bindings::{Entry, Past, next_serial, reactivated};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "navigation.updateCurrentEntry({state:{n:1}});
         const retained = navigation.currentEntry, log = [];
         retained.ondispose = () => log.push(retained.getState().n);
         history.pushState(null,'','#current');
         navigation.updateCurrentEntry({state:{n:2}});",
    );
    let mut entries = page.world.main().entries.all.borrow().clone();
    let step = entries[1].step;
    let restore = |page: &mut Page, entries: Vec<Entry>| {
        let past = Past { at: entries.len() - 1, entries, step, from: None };
        reactivated(&mut page.vm, &page.world, past);
        page.settle();
    };
    // A visible entry can receive a newer snapshot while the page is cached.
    entries[0].own = entries[1].own.clone();
    restore(&mut page, entries.clone());
    assert_eq!(page.eval("retained.getState().n"), "2");
    entries[0].own = None;
    let foreign = Entry::new("https://other.example/".parse().unwrap(), next_serial());
    restore(&mut page, vec![entries[0].clone(), foreign, entries[1].clone()]);
    page.vm.collect_garbage();
    assert_eq!(page.eval("[log.join(),retained.index,retained.getState().n].join()"), "2,-1,2");
    restore(&mut page, entries);
    let state = "[retained.index,retained.getState().n,retained!==navigation.entries()[0],
                  navigation.entries()[0].getState()===undefined].join()";
    assert_eq!(page.eval(state), "-1,2,true,true");
}

#[test]
fn a_foreign_history_boundary_disposes_only_previously_visible_wrappers() {
    use spook_bindings::{Entry, Past, next_serial, reactivated};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "const first = navigation.currentEntry, log = [];
         first.ondispose = e => log.push(e.target === first,first.index);
         history.pushState(1,'','#current');
         const current = navigation.currentEntry;
         current.ondispose = () => log.push('wrong')",
    );
    let mut entries = page.world.main().entries.all.borrow().clone();
    let foreign = Entry::new("https://other.example/".parse().unwrap(), next_serial());
    entries.insert(1, foreign);
    let past = Past { step: entries[2].step, entries, at: 2, from: None };
    reactivated(&mut page.vm, &page.world, past);
    page.settle();
    let state = "[log.join(),navigation.entries().length,navigation.currentEntry === current].join()";
    assert_eq!(page.eval(state), "true,-1,1,true");
}

#[test]
fn navigation_converts_options_before_parsing_and_keeps_both_rejection_reasons_alive() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "const log = [];
         const options = {
             get info() { log.push('info') },
             get history() { log.push('history'); return 'bad' },
             get state() { log.push('unexpected') }
         };
         try { navigation.navigate('http://[', options) } catch (e) { log.push(e.name) }
         const results = [];
         const state = {get value() { log.push('serialize'); throw {detail:42} }};
         results.push(navigation.navigate('http://[', {get state() { log.push('state'); return state }}));
         results.push(navigation.navigate('#next', {state}), navigation.reload({state}));
         const reasons = [];
         for (const result of results) {
             result.committed.catch(e => reasons.push(e));
             result.finished.catch(e => reasons.push(e));
         }",
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("log.join()"), "info,history,TypeError,state,serialize,serialize");
    assert_eq!(
        page.eval(
            "[reasons.length,reasons[0].name,reasons[2].detail,reasons[4].detail,
              results.every((r,i)=>r.committed!==r.finished && reasons[2*i]===reasons[2*i+1])].join()"
        ),
        "6,SyntaxError,42,42,true"
    );
}

#[test]
fn document_open_aborts_before_erasing_listeners_and_ignores_late_interception_results() {
    for precommit in [true, false] {
        common::STRESS.set(7);
        let mut page = Page::new("<!doctype html><body>original", &[]);
        common::STRESS.set(0);
        page.settle();
        page.run(&format!("const pre = {precommit}"));
        page.run(
            "const log = [], checks = [];
             let signal, late;
             function pending() {
                 return new Promise((resolve,reject) => late = () => pre ? resolve() : reject('late'));
             }
             navigation.onnavigate = e => {
                 signal = e.signal;
                 signal.onabort = () => {
                     log.push('abort',document.body.textContent);
                     window.addEventListener('probe',()=>log.push('stale window'));
                     document.addEventListener('probe',()=>log.push('stale document'));
                 };
                 e.intercept(pre ? {precommitHandler:pending,handler:()=>log.push('stale handler')}
                                 : {handler:pending});
             };
             navigation.onnavigateerror = e => log.push(e.error===signal.reason,e.error.name);
             navigation.onnavigatesuccess = () => log.push('stale success');
             const result = navigation.navigate('#old');
             const transition = navigation.transition;
             for (const pair of [result,transition]) {
                 pair.committed.then(()=>checks.push(!pre),e=>checks.push(pre && e===signal.reason));
                 pair.finished.then(()=>checks.push(false),e=>checks.push(e===signal.reason));
             }
             document.open();
             document.write('<body>fresh');
             document.close();
             window.dispatchEvent(new Event('probe'));
             document.dispatchEvent(new Event('probe'));",
        );
        page.vm.collect_garbage();
        page.run("late()");
        let state = "[log.join(),checks.length,checks.every(Boolean),navigation.transition===null,
                      document.body.textContent,location.hash].join()";
        let hash = if precommit { "" } else { "#old" };
        let expected = format!("abort,original,true,AbortError,4,true,true,fresh,{hash}");
        assert_eq!(page.eval(state), expected, "precommit={precommit}");
    }
}

#[test]
fn stopping_the_old_stream_keeps_the_replacements_precommit_handlers() {
    for stop in ["document.open()", "window.stop()"] {
        for listener in ["signal.onabort", "navigation.onnavigateerror"] {
            let mut page = Page::new("<!doctype html><body>old", &[]);
            page.settle();
            page.run(
                "const log = [];
                 let signal, late, resume, fresh, next, transition;
                 navigation.onnavigate = e => {
                     signal = e.signal;
                     e.intercept({handler:()=>new Promise((_,reject)=>late=reject)});
                 };
                 const old = navigation.navigate('#old'), previous = navigation.transition;
                 old.finished.catch(e=>log.push(e===signal.reason));
                 previous.finished.catch(e=>log.push(e===signal.reason));
                 function replace() {
                     navigation.onnavigateerror = null;
                     document.open();
                     document.write('<body>replacement');
                     document.close();
                     navigation.onnavigate = e => {
                         fresh = e.signal;
                         e.intercept({precommitHandler(c) {
                             c.addHandler(()=>log.push('handler'));
                             return new Promise(r=>resume=r);
                         }});
                     };
                     next = navigation.navigate('#fresh');
                     transition = navigation.transition;
                     next.finished.then(()=>log.push('method'));
                     transition.finished.then(()=>log.push('transition'));
                 }",
            );
            page.run(&format!("{listener} = replace; {stop}"));
            page.vm.collect_garbage();
            page.run("late('stale')");
            let pending = "[log.join(),signal.reason.name,fresh.aborted,transition===navigation.transition,
                            transition!==previous,document.body.textContent].join()";
            let expected = "true,true,AbortError,false,true,true,replacement";
            assert_eq!(page.eval(pending), expected, "{stop} {listener}");
            page.run("resume()");
            let done = "[log.join(),location.hash,navigation.transition===null].join()";
            let expected = "true,true,handler,method,transition,#fresh,true";
            assert_eq!(page.eval(done), expected, "{stop} {listener}");
        }
    }
}

#[test]
fn reentrant_open_from_abort_keeps_the_newer_stream() {
    let mut page = Page::new("<!doctype html><body>old", &[]);
    page.settle();
    page.run(
        "let signal, reason;
         navigation.onnavigate = e => {
             signal = e.signal;
             signal.onabort = () => {
                 document.open();
                 document.write('<body>newer');
                 document.close();
             };
             e.intercept({handler:()=>new Promise(()=>{})});
         };
         navigation.navigate('#pending').finished.catch(e=>reason=e);
         document.open()",
    );
    page.vm.collect_garbage();
    let state = "[document.body.textContent,signal.reason===reason,reason.name,navigation.transition===null]";
    assert_eq!(page.eval(&format!("{state}.join()")), "newer,true,AbortError,true");
}

#[test]
fn retained_precommit_controller_releases_unrun_handlers_after_document_open() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    page.settle();
    page.run(
        "let controller, weak, signal, release, reason;
         navigation.onnavigate = e => {
             signal = e.signal;
             e.intercept({precommitHandler(c) {
                 controller = c;
                 const unused = () => { throw new Error('stale') };
                 weak = new WeakRef(unused);
                 c.addHandler(unused);
                 return new Promise(r=>release=r);
             }});
         };
         const result = navigation.navigate('#pending');
         result.committed.catch(e=>reason=e);
         result.finished.catch(()=>{});
         document.open(); document.close();",
    );
    page.vm.collect_garbage();
    let state = "[weak.deref()===undefined,signal.reason===reason,reason.name,navigation.transition===null]";
    assert_eq!(page.eval(&format!("{state}.join()")), "true,true,AbortError,true");
    page.run(
        "let failure;
         try {controller.addHandler(()=>{})} catch (e) {failure=e.name}
         release()",
    );
    assert_eq!(page.eval("[failure,location.hash].join()"), "InvalidStateError,");
}

#[test]
fn opening_a_document_inside_an_interceptor_skips_the_old_streams_remaining_callbacks() {
    for phase in ["precommitHandler", "handler"] {
        let mut page = Page::new("<!doctype html><body>", &[]);
        page.settle();
        page.run(&format!("const phase = '{phase}'"));
        page.run(
            "const log = [];
             let signal;
             navigation.onnavigate = e => {
                 signal = e.signal;
                 e.intercept({[phase]() {
                     document.open();
                     document.write('<body>replacement');
                     document.close();
                     return Promise.reject('late');
                 }});
                 e.intercept({[phase]:()=>log.push('stale')});
             };
             const result = navigation.navigate('#old');
             result.committed.catch(()=>{});
             result.finished.catch(e=>log.push(e===signal.reason,e.name));",
        );
        page.vm.collect_garbage();
        assert_eq!(page.eval("log.join()"), "true,AbortError", "{phase}");
        page.run(
            "navigation.onnavigate = null;
             navigation.navigate('#fresh').finished.then(()=>log.push(location.hash))",
        );
        assert_eq!(page.eval("log.join()"), "true,AbortError,#fresh", "{phase}");
    }
}

#[test]
fn window_stop_cancels_only_during_dispatch_and_keeps_one_abort_reason() {
    for phase in ["dispatch", "precommit", "handler"] {
        common::STRESS.set(7);
        let mut page = Page::new("<!doctype html><body>", &[]);
        common::STRESS.set(0);
        page.run(&format!("const phase = '{phase}'"));
        page.run(
            "const checks = [], during = phase === 'dispatch', committed = phase === 'handler';
             let event, reason, release, errors = 0, successes = 0;
             const pending = () => new Promise(r => release = r);
             navigation.onnavigate = e => {
                 event = e;
                 e.signal.onabort = () => {
                     reason = e.signal.reason;
                     checks.push(reason.name === 'AbortError',e.defaultPrevented === during);
                 };
                 e.intercept(phase === 'precommit' ? {precommitHandler:pending} : {handler:pending});
                 if (during) window.stop();
             };
             navigation.addEventListener('navigate', e => checks.push(e.defaultPrevented === during));
             navigation.onnavigateerror = e => {
                 errors++;
                 checks.push(e.error === reason,e.filename === 'test.js',e.lineno > 0,e.colno > 0);
             };
             navigation.onnavigatesuccess = () => successes++;
             const result = navigation.navigate('?stopped');
             const transition = navigation.transition;
             const watch = pair => {
                 pair.committed.then(()=>checks.push(committed),e=>checks.push(!committed && e===reason));
                 pair.finished.then(()=>checks.push(false),e=>checks.push(e===reason));
             };
             watch(result);
             if (transition) watch(transition);
             if (!during) window.stop();
             window.stop();",
        );
        page.vm.collect_garbage();
        page.run("if (release) release()");
        let state = "[event.defaultPrevented,event.signal.reason===reason,errors,successes,
                      navigation.transition===null,checks.length,checks.every(Boolean)].join()";
        let expected =
            if phase == "dispatch" { "true,true,1,0,true,9,true" } else { "false,true,1,0,true,11,true" };
        assert_eq!(page.eval(state), expected, "{phase}");
    }
}

#[test]
fn navigateerror_uses_the_original_error_site_and_preserves_rejection_order() {
    for precommit in [true, false] {
        let mut page = Page::new("<!doctype html><body>", &[]);
        page.run("const reason = new Error('failed');");
        page.run(&format!(
            "const log = [], pre = {precommit};
             let fail, signal;
             const pending = () => new Promise((_,reject) => fail = reject);
             navigation.onnavigate = e => {{
                 signal = e.signal;
                 signal.onabort = () => {{
                     log.push('abort');
                     reason.stack = 'Error: fake\\n    at fake.js:99:99';
                 }};
                 e.intercept(pre ? {{precommitHandler:pending}} : {{handler:pending}});
             }};
             navigation.onnavigateerror = e => {{
                 log.push(e.filename,e.lineno,e.colno>0,e.error===reason,
                     signal.reason===reason,navigation.transition===transition);
                 queueMicrotask(() => log.push('event microtask'));
             }};
             const result = navigation.navigate('#next');
             const transition = navigation.transition;
             const rejected = label => e => log.push(e===reason && label);
             result.committed.then(()=>log.push('committed'),rejected('not committed'));
             result.finished.catch(rejected('finished'));
             transition.committed.catch(rejected('transition committed'));
             transition.finished.catch(rejected('transition finished'));"
        ));
        page.vm.collect_garbage();
        page.run("fail(reason)");
        let prefix = if precommit { "" } else { "committed," };
        let method = if precommit { "not committed," } else { "" };
        let transition = if precommit { "transition committed," } else { "" };
        let expected = format!(
            "{prefix}abort,test.js,1,true,true,true,true,{method}finished,event microtask,\
             {transition}transition finished"
        );
        assert_eq!(page.eval("log.join()"), expected);
        assert_eq!(page.eval("navigation.transition===null"), "true");
    }
}

#[test]
fn navigation_rejection_preserves_the_signal_reason_without_running_conversions() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "let signal, dependent, weak, conversions = 0;
         const checks = [];
         navigation.onnavigate = e => {
             signal = e.signal;
             dependent = AbortSignal.any([signal]);
             signal.onabort = () => checks.push(dependent.reason === signal.reason);
             e.intercept({handler() {
                 const reason = {detail:42, stack:'    at fake.js:7:8',
                     toString() { conversions++; return 'unexpected' }};
                 weak = new WeakRef(reason);
                 throw reason;
             }});
         };
         navigation.onnavigateerror = e => checks.push(e.error === signal.reason &&
             e.filename === '' && e.lineno === 0 && e.colno === 0);
         navigation.navigate('#failed').finished.catch(e => checks.push(e === signal.reason));
         navigation.transition.finished.catch(e => checks.push(e === signal.reason))",
    );
    page.vm.collect_garbage();
    let state = "[conversions,checks.join(),weak.deref() === signal.reason,dependent.reason.detail].join()";
    assert_eq!(page.eval(state), "0,true,true,true,true,true,42");
    page.run("signal = null; navigation.onnavigate = null; history.pushState(1,'','#next')");
    page.vm.collect_garbage();
    assert_eq!(page.eval("dependent.reason === weak.deref() && dependent.reason.detail === 42"), "true");
}

#[test]
fn interrupted_precommit_keeps_its_own_promises_and_cannot_finish_the_next_transition() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "const log = [], start = navigation.currentEntry;
         let late, release, signal;
         navigation.onnavigate = e => {
             if (e.info === 'first') {
                 signal = e.signal;
                 e.intercept({precommitHandler:() => new Promise(r => late = r)});
             } else {
                 e.intercept({handler:() => new Promise(r => release = r)});
             }
         };
         const result = navigation.navigate('#first',{info:'first'});
         const weak = new WeakRef(navigation.transition);
         for (const p of [result.committed,result.finished,
                          navigation.transition.committed,navigation.transition.finished]) {
             p.catch(error => log.push(error === signal.reason && error.name === 'AbortError'));
         }",
    );
    page.vm.collect_garbage();
    let pending = "weak.deref() === navigation.transition && navigation.currentEntry === start";
    assert_eq!(page.eval(pending), "true");
    page.run(
        "const next = navigation.navigate('#next');
         const winner = navigation.transition;
         next.finished.then(entry => log.push(entry === navigation.currentEntry));
         winner.finished.then(() => log.push('done'));
         late()",
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("log.join()"), "true,true,true,true");
    assert_eq!(page.eval("navigation.transition === winner && winner.from === start"), "true");
    page.run("release()");
    assert_eq!(page.eval("log.join()"), "true,true,true,true,true,done");
    assert_eq!(page.eval("navigation.transition === null && location.hash === '#next'"), "true");
}

#[test]
fn repeated_history_branches_release_disposed_wrappers_and_classic_state() {
    use spook_bindings::{Past, traversed};
    use std::rc::Rc;

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run("const initial = navigation.currentEntry, weak = [], kept = []; let disposed = 0;");
    let mut classic = Vec::new();
    for n in 0..12 {
        page.run(&format!(
            "history.pushState({{index:{n}}},'','#push');
             navigation.updateCurrentEntry({{state:{{index:{n}}}}});
             kept.push(navigation.currentEntry);"
        ));
        let entry = page.world.main().entries.current().unwrap();
        classic.push(Rc::downgrade(entry.state.as_ref().unwrap()));
        drop(entry);
        page.run(
            "history.replaceState(null,'','#replace');
             navigation.currentEntry.ondispose = () => disposed++;
             weak.push(new WeakRef(navigation.currentEntry));",
        );
        let entries = page.world.main().entries.all.borrow().clone();
        let past = Past { step: entries[0].step, entries, at: 0, from: None };
        traversed(&mut page.vm, &page.world, past);
        page.settle();
        // The test host records every notification until explicitly drained.
        page.host.navigations.borrow_mut().clear();
    }
    page.run("history.pushState(null,'','#branch')");
    page.vm.collect_garbage();
    assert!(classic.iter().all(|state| state.upgrade().is_none()));
    let state = "[disposed,weak.every(ref=>ref.deref()===undefined),
                  kept.every((entry,i)=>entry.index===-1 && entry.getState().index===i),
                  navigation.entries()[0]===initial,navigation.entries().length].join()";
    assert_eq!(page.eval(state), "12,true,true,true,2");
}

#[test]
fn navigation_state_survives_disposal_and_collection_as_a_fresh_clone() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "let saved, disposed;
         const shared = {n:1}, source = {a:shared,b:shared};
         source.self = source;
         navigation.updateCurrentEntry({state:source});
         source.a.n = 2;
         navigation.currentEntry.ondispose = e => disposed = e.target.getState().a.n;
         navigation.oncurrententrychange = e => saved = e.from;
         history.replaceState(3,'','#edited')",
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("[disposed,saved.index,history.state].join()"), "1,-1,3");
    page.run("const copy = saved.getState(); copy.a.n = 4");
    page.vm.collect_garbage();
    assert_eq!(page.eval("copy.self === copy && copy.a === copy.b && saved.getState().a.n === 1"), "true");
}

#[test]
fn replacing_an_entry_during_serialization_keeps_the_update_on_the_retained_event() {
    common::STRESS.set(7);
    let mut page = Page::new("<!doctype html><body>", &[]);
    common::STRESS.set(0);
    page.run(
        "let change, before;
         navigation.updateCurrentEntry({state:{n:1}});
         navigation.oncurrententrychange = e => {
             if (e.navigationType === 'replace') before = e.from.getState().n;
             if (e.navigationType === null) change = e;
         };
         navigation.updateCurrentEntry({state:{
             get nested() {
                 history.replaceState({n:2}, '', '#edited');
                 return {n:3};
             }
         }})",
    );
    page.vm.collect_garbage();
    let state = "[before,change.from.index,change.from.getState().nested.n,history.state.n,
        navigation.currentEntry.getState() === undefined].join()";
    assert_eq!(page.eval(state), "1,-1,3,2,true");
    page.run("change.from.getState().nested.n = 4; history.pushState(null, '', '#next')");
    page.vm.collect_garbage();
    assert_eq!(page.eval("change.from.getState().nested.n"), "3");
}

#[test]
fn foreign_traversal_does_not_expose_navigation_state() {
    use spook_bindings::{Entry, may_traverse, next_serial};

    let mut page = Page::new("<!doctype html><body>", &[]);
    page.run(
        "navigation.updateCurrentEntry({state:'private'});
         let seen = false;
         navigation.onnavigate = e => seen = e.destination.getState() === 'private'",
    );
    let mut foreign = Entry::new("https://other.example/".parse().unwrap(), next_serial());
    foreign.own = page.world.main().entries.current().unwrap().own;
    assert!(foreign.own.is_some());
    assert!(may_traverse(&mut page.vm, &page.world, &foreign));
    assert_eq!(page.eval("seen"), "false");
}

#[test]
fn fullscreen_requires_input_and_escape_always_exits() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let world = page.world.clone();
    assert_eq!(page.run("document.body.requestFullscreen().catch(e => console.log(e.name))"), "TypeError");
    page.run("onkeydown = e => { e.preventDefault(); document.body.requestFullscreen() }");
    let key = |name: &str| Key { key: name.to_owned(), ..Key::default() };
    input::key_pressed(&mut page.vm, &world, &key("a"));
    page.settle();
    assert_eq!(
        page.eval("document.fullscreenElement === document.body && document.body.matches(':fullscreen')"),
        "true"
    );
    input::key_pressed(&mut page.vm, &world, &key("Escape"));
    assert_eq!(page.eval("document.fullscreenElement"), "null");
}

/// Presses a key, which lets a page do what it needs the user for.
fn press(page: &mut Page) {
    let world = page.world.clone();
    input::key_pressed(&mut page.vm, &world, &Key { key: "a".to_owned(), ..Key::default() });
    page.settle();
}

#[test]
fn what_is_fullscreen_is_no_popover() {
    let mut page = Page::new("<!doctype html><div id=a popover></div>", &[]);
    page.run("onkeydown = () => a.requestFullscreen(); show = () => { try { a.showPopover() } catch (e) { return e.name } }");
    press(&mut page);
    assert_eq!(page.eval("document.fullscreenElement === a && show()"), "InvalidStateError");
    page.run("document.exitFullscreen()");
    assert_eq!(page.eval("[String(show()), a.matches(':popover-open')].join()"), "undefined,true");
}

#[test]
fn fullscreen_changes_after_the_script_and_tells_of_it_in_a_frame() {
    let mut page = Page::new("<!doctype html><body><p id=a></p><p id=b></p>", &[]);
    page.run(
        "'use strict';
        globalThis.log = [];
        globalThis.told = () => log.splice(0).join();
        const enter = node => node.requestFullscreen().then(() => log.push('in'), e => log.push(e.name));
        for (const type of ['fullscreenchange', 'fullscreenerror'])
            document.addEventListener(type, e => {
                log.push(type + ':' + (e.target.id || e.target.nodeName));
                requestAnimationFrame(() => log.push('frame'));
            });
        onkeydown = () => { enter(a); log.push(String(document.fullscreenElement)) };
        // This does nothing, but is no mistake.
        document.fullscreenElement = document.fullscreen = document.fullscreenEnabled = 1;",
    );
    press(&mut page);
    assert_eq!(page.eval("told()"), "null,in,fullscreenchange:a,frame");
    page.run(
        "document.exitFullscreen().then(() => log.push('out')); log.push(document.fullscreenElement.id)",
    );
    assert_eq!(page.eval("told()"), "a,out,fullscreenchange:a,frame");
    assert_eq!(page.eval("document.fullscreenElement"), "null");
    // It is looked at again once it is its turn.
    page.run("onkeydown = () => { b.requestFullscreen().catch(e => log.push(e.name)); b.remove() }");
    press(&mut page);
    assert_eq!(page.eval("told()"), "TypeError,fullscreenerror:#document,frame");
}

#[test]
fn frames_go_fullscreen_along_with_what_is_in_them() {
    let mut page =
        Page::new("<!doctype html><iframe id=f srcdoc='<p id=inner></p><p id=other></p>'></iframe>", &[]);
    page.run(
        "const inside = f.contentDocument, inner = inside.getElementById('inner'), log = [];
        let next = inner;
        for (const d of [inside, document]) d.addEventListener('fullscreenchange', e => log.push(e.target.id));
        const state = () => [document, inside].map(d => d.fullscreenElement?.id).join()
            + ' ' + log.splice(0).join();
        onkeydown = () => next.requestFullscreen()",
    );
    for exit in ["inside.exitFullscreen()", "document.exitFullscreen()"] {
        press(&mut page);
        assert_eq!(page.eval("state()"), "f,inner f,inner", "{exit}");
        page.run(exit);
        assert_eq!(page.eval("state()"), ", f,inner", "{exit}");
    }
    // Only the last one leaves if there is another one below.
    press(&mut page);
    page.run("next = inside.getElementById('other')");
    press(&mut page);
    assert_eq!(page.eval("state()"), "f,other f,inner,other");
    page.run("inside.exitFullscreen()");
    assert_eq!(page.eval("state()"), "f,inner other");
    // Nor does a frame that the page asked for by itself.
    page.run("document.exitFullscreen(); next = f");
    press(&mut page);
    page.run("log.length = 0; next = inner");
    press(&mut page);
    page.run("inside.exitFullscreen()");
    assert_eq!(page.eval("state()"), "f, inner,inner");
    // What goes away takes what is around it along.
    page.run("document.exitFullscreen()");
    press(&mut page);
    page.run("log.length = 0; inner.remove()");
    assert_eq!(page.eval("[document.fullscreenElement, inside.fullscreenElement].join('|')"), "|");
    page.run("next = inside.body");
    press(&mut page);
    assert_eq!(page.eval("document.fullscreenElement.id"), "f");
    page.run("f.srcdoc = 'something else'");
    assert_eq!(page.eval("document.fullscreenElement"), "null");
}

#[test]
fn frames_of_others_need_to_be_allowed_fullscreen() {
    const TELL: &str = "sandbox=allow-scripts srcdoc=\"<script>
        parent.postMessage(name + ' ' + document.fullscreenEnabled, '*')</script>\"></iframe>";
    let markup = format!(
        "<!doctype html><script>onmessage = e => console.log(e.data)</script>
        <iframe name=a {TELL}<iframe name=b allowfullscreen {TELL}<iframe name=c allow='fullscreen *' {TELL}
        <iframe name=d allowfullscreen allow=\"fullscreen 'none'\" {TELL}"
    );
    let found = output(&markup, &[]);
    let mut lines: Vec<_> = found.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, ["a false", "b true", "c true", "d false"]);
}

#[test]
fn pointer_lock_waits_for_the_browser_and_keeps_coordinates_fixed() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let world = page.world.clone();
    assert_eq!(
        page.run("document.body.requestPointerLock().catch(e => console.log(e.name))"),
        "NotAllowedError"
    );
    page.run("onkeydown = () => document.body.requestPointerLock(); let moves = []; document.body.onmousemove = e => moves.push(e.clientX, e.movementX)");
    input::key_pressed(&mut page.vm, &world, &Key { key: "a".into(), ..Key::default() });
    assert_eq!(page.eval("document.pointerLockElement"), "null");
    spook_bindings::pointer_lock::answer(&mut page.vm, &world, true);
    input::relative_motion(&mut page.vm, &world, (7.0, 0.0), Default::default());
    assert_eq!(page.eval("moves"), "0,7");
    assert_eq!(page.eval("(document.exitPointerLock(), document.pointerLockElement)"), "null");
}

#[test]
fn pointer_lock_ends_pointer_capture() {
    let mut page = Page::new(
        "<!doctype html><div id=a></div><div id=b></div><script>const log = [];
         for (const type of ['gotpointercapture', 'lostpointercapture', 'pointermove'])
             document.addEventListener(type, e => log.push(type + ':' + e.target.id), true);
         a.onpointerdown = () => b.setPointerCapture(1);
         b.onpointermove = () => a.requestPointerLock()</script>",
        &[],
    );
    let world = page.world.clone();
    let a = {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), "a")
    };
    page.host.under_mouse.set(a);
    input::mouse_pressed(&mut page.vm, &world, Mouse::default(), None);
    input::mouse_moved(&mut page.vm, &world, Mouse { x: 2.0, ..Mouse::default() });
    assert_eq!(page.eval("log.splice(0).join()"), "gotpointercapture:b,pointermove:b");
    spook_bindings::pointer_lock::answer(&mut page.vm, &world, true);
    assert_eq!(page.eval("document.pointerLockElement.id + log.splice(0)"), "alostpointercapture:b");
    let fails = "(() => { try { b.setPointerCapture(1) } catch (e) { return e.name } })()";
    assert_eq!(page.eval(fails), "InvalidStateError");
    input::relative_motion(&mut page.vm, &world, (1.0, 0.0), Default::default());
    assert_eq!(page.eval("log.splice(0).join()"), "pointermove:a");
}

#[test]
fn the_prototype_of_the_console_is_empty() {
    let mut page = Page::new("", &[]);
    let all = "(p => [Object.getOwnPropertyNames(p).length, Object.getPrototypeOf(p) === Object.prototype,
        String(console), console.hasOwnProperty('log')].join())(Object.getPrototypeOf(console))";
    assert_eq!(page.eval(all), "0,true,[object console],true");
}

#[test]
fn only_pointer_events_are_between_pixels() {
    let mut page = Page::new(
        "<!doctype html><p id=a></p><script>const log = [];
         for (const type of ['pointermove', 'mousemove', 'pointerdown', 'mousedown', 'gotpointercapture', 'click'])
             a.addEventListener(type, e => log.push(type + e.clientX + (e.pressure ? '!' : '')));
         a.onpointerdown = e => a.setPointerCapture(e.pointerId)</script>",
        &[],
    );
    let world = page.world.clone();
    let a = {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), "a")
    };
    page.host.under_mouse.set(a);
    let mouse = Mouse { x: 7.5, y: 3.5, ..Mouse::default() };
    input::mouse_moved(&mut page.vm, &world, mouse);
    input::mouse_pressed(&mut page.vm, &world, mouse, None);
    let mouse = Mouse { x: 8.5, ..mouse };
    input::mouse_moved(&mut page.vm, &world, mouse);
    input::mouse_released(&mut page.vm, &world, mouse);
    assert_eq!(
        page.eval("log.join()"),
        "pointermove7.5,mousemove7,pointerdown7.5!,mousedown7,gotpointercapture8.5!,pointermove8.5!,mousemove8,click8"
    );
}

#[test]
fn the_mouse_is_over_what_was_around_a_removed_element() {
    let mut page = Page::new(
        "<!doctype html><div id=a><div id=b><p id=c></p></div></div><div id=d></div><script>const log = [], kept = c;
         for (const kind of ['over', 'out', 'enter', 'leave'])
             for (const e of [a, b, c, d]) e.addEventListener('mouse' + kind, event =>
                 event.target === e && log.push(kind + ':' + e.id + (event.relatedTarget?.id ?? '')))</script>",
        &[],
    );
    let world = page.world.clone();
    let find = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), id)
    };
    let (b, c, d) = (find(&page, "b"), find(&page, "c"), find(&page, "d"));
    let go = |page: &mut Page, to, x: f64| {
        page.host.under_mouse.set(to);
        input::mouse_moved(&mut page.vm, &world, Mouse { x, ..Mouse::default() });
        page.eval("log.splice(0).join()")
    };
    assert_eq!(go(&mut page, c, 1.0), "over:c,enter:a,enter:b,enter:c");
    page.run("c.remove()");
    assert_eq!(go(&mut page, d, 2.0), "over:b,out:bd,leave:bd,leave:ad,over:db,enter:db");
    // Nothing is left out or said twice if it stays there.
    assert_eq!(go(&mut page, b, 3.0), "out:db,leave:db,over:bd,enter:ad,enter:bd");
    // Its id does not find it while it is not in the document.
    page.run("b.append(kept)");
    assert_eq!(go(&mut page, c, 4.0), "out:bc,over:cb,enter:cb");
    page.run("kept.remove()");
    assert_eq!(go(&mut page, b, 5.0), "over:b");
}

#[test]
fn an_element_that_is_put_back_under_the_mouse_is_entered_again() {
    let mut page = Page::new(
        "<!doctype html><div id=a><div id=b><p id=c></p></div></div><script>const log = [], kept = b;
         for (const kind of ['over', 'out', 'enter', 'leave'])
             for (const e of [a, b, c]) e.addEventListener('pointer' + kind, event =>
                 event.target === e && log.push(kind + ':' + e.id + (event.relatedTarget?.id ?? '')))</script>",
        &[],
    );
    let world = page.world.clone();
    let c = {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), "c")
    };
    let go = |page: &mut Page, x: f64| {
        page.host.under_mouse.set(c);
        input::mouse_moved(&mut page.vm, &world, Mouse { x, ..Mouse::default() });
        page.eval("log.splice(0).join()")
    };
    assert_eq!(go(&mut page, 1.0), "over:c,enter:a,enter:b,enter:c");
    page.run("b.append(c)");
    assert_eq!(go(&mut page, 2.0), "over:c,enter:c");
    // The same for what is around it.
    page.run("kept.remove(); a.append(kept)");
    assert_eq!(go(&mut page, 3.0), "over:c,enter:b,enter:c");
    assert_eq!(go(&mut page, 4.0), "");
}

#[test]
fn an_element_that_locks_the_pointer_gets_clicks_and_the_wheel() {
    let mut page = Page::new(
        "<!doctype html><div id=a></div><div id=b></div><script>const log = [];
         for (const type of ['click', 'wheel', 'mouseover'])
             document.addEventListener(type, e => log.push(type + ':' + e.target.id + e.clientX), true);
         onkeydown = () => a.requestPointerLock()</script>",
        &[],
    );
    let world = page.world.clone();
    input::key_pressed(&mut page.vm, &world, &Key { key: "a".into(), ..Key::default() });
    spook_bindings::pointer_lock::answer(&mut page.vm, &world, true);
    let b = {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), "b")
    };
    page.host.under_mouse.set(b);
    let mouse = Mouse { x: 7.0, ..Mouse::default() };
    input::mouse_pressed(&mut page.vm, &world, mouse, None);
    input::mouse_released(&mut page.vm, &world, mouse);
    input::wheel_turned(&mut page.vm, &world, mouse, 0.0, 5.0);
    assert_eq!(page.eval("log.join()"), "click:a0,wheel:a0");
}

#[test]
fn gamepad_buttons_and_disconnect() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let world = page.world.clone();
    assert_eq!(page.eval("navigator.getGamepads().every(p => p === null)"), "true");
    page.run("let pad; window.addEventListener('gamepadconnected', e => pad = e.gamepad)");
    let sample = spook_bindings::gamepad::Sample { axes: vec![0.5], buttons: vec![1.0], standard: false };
    spook_bindings::gamepad::update(&mut page.vm, &world, 0, Some(sample));
    assert_eq!(
        page.eval(
            "pad === navigator.getGamepads()[0] && pad.buttons[0].pressed && Object.isFrozen(pad.axes)"
        ),
        "true"
    );
    spook_bindings::gamepad::update(&mut page.vm, &world, 0, None);
    assert_eq!(page.eval("!pad.connected && navigator.getGamepads()[0] === null"), "true");
}

#[test]
fn addresses_and_queries() {
    check(&[
        ("new URL('../x?a=1#h', location).href", "https://example.org/x?a=1#h"),
        (
            "(() => { const u = new URL('http://a/?b=1'); u.searchParams.append('c', 'd e'); return u })()",
            "http://a/?b=1&c=d+e",
        ),
        ("[...new URLSearchParams({ a: 1, b: 2 })].join()", "a,1,b,2"),
        ("URL.canParse('nope')", "false"),
        ("location.pathname + location.origin", "/dir/page.htmlhttps://example.org"),
    ]);
}

#[test]
fn requests_and_bodies() {
    check(&[
        ("fetch('data.json').then(r => r.json()).then(j => j.a[0])", "1"),
        (
            "fetch('data.json').then(async r => r.headers.get('x-own') + r.status + r.type + (await r.text()).length)",
            "1200basic10",
        ),
        ("fetch('data.json', { signal: AbortSignal.abort() }).catch(e => e.name)", "AbortError"),
        (
            "(() => { const c = new AbortController(); const p = fetch('data.json', { signal: c.signal }); c.abort(); return p })().catch(e => e.name)",
            "AbortError",
        ),
        (
            "new Response('a=1&b=2', { headers: { 'content-type': 'application/x-www-form-urlencoded' } }).formData().then(f => f.get('b'))",
            "2",
        ),
        (
            "(() => { const f = new FormData(); f.append('a', 'x'); f.append('b', new Blob(['yz'])); return new Response(f).formData() })().then(async f => f.get('a') + await f.get('b').text())",
            "xyz",
        ),
        (
            "new Request('x', { method: 'post', body: '1' }).headers.get('content-type')",
            "text/plain;charset=UTF-8",
        ),
        (
            "new Promise(done => { const x = new XMLHttpRequest(); x.open('GET', 'data.json'); x.responseType = 'json'; x.onload = () => done(x.response.a[0] + x.status); x.send() })",
            "201",
        ),
        (
            "(() => { const x = new XMLHttpRequest(); let n = 0; x.onload = () => n++; x.open('GET', 'data.json', false); x.send(); return x.responseText.length + x.status + n })()",
            "211",
        ),
        (
            "(() => { const x = new XMLHttpRequest(); x.open('GET', 'broken', false); try { x.send() } catch (e) { return e.name + x.readyState } })()",
            "NetworkError4",
        ),
        ("fetch(URL.createObjectURL(new Blob(['blob'])))\n.then(r => r.text())", "blob"),
    ]);
}

#[test]
fn copies_of_buffers_can_be_resized_too() {
    let mut page = Page::new("<input id=f type=file>", &[]);
    let log = page.run(
        "const name = make => { try { make(); return 'none' } catch (e) { return e.name } };
         const make = () => new ArrayBuffer(4, { maxByteLength: 16 });
         const buffer = make(), view = structuredClone(new Uint8Array(buffer));
         view.buffer.resize(9);
         console.log(view.length, view.buffer.maxByteLength, buffer.byteLength);
         const moved = structuredClone(buffer, { transfer: [buffer] });
         console.log(moved.byteLength, moved.maxByteLength, moved.resizable, buffer.detached,
                     structuredClone(new ArrayBuffer(4)).resizable);
         const other = make(), views = [new Uint8Array(other, 2), new DataView(other, 2)];
         other.resize(1);
         console.log(...views.map(view => name(() => structuredClone(view))));
         const files = structuredClone([f.files])[0];
         console.log(files instanceof FileList, files.length, files !== f.files);",
    );
    assert_eq!(log, "9 16 4\n4 16 true true false\nDataCloneError DataCloneError\ntrue 0 true");
}

#[test]
fn what_has_moved_cannot_move_again() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const name = make => { try { make(); return 'none' } catch (e) { return e.name } };
         for (const make of [() => new ArrayBuffer(1), () => new MessageChannel().port1, () => new OffscreenCanvas(1, 1)]) {
             const one = make(), other = make(), post = (message, what) => postMessage(message, '*', [what]);
             post(null, one);
             console.log(name(() => post(null, one)),
                         name(() => post({ get a() { throw new RangeError() } }, one)),
                         name(() => post({ get a() { post(null, other) } }, other)));
         }",
    );
    assert_eq!(log, ["DataCloneError RangeError DataCloneError"; 3].join("\n"));
}

#[test]
fn requests_read_what_they_are_given_before_anything_else() {
    let mut page = Page::new("", &[("data.json", "{}")]);
    let log = page.run(
        "const x = new XMLHttpRequest(), name = make => { try { make(); return 'done' } catch (e) { return e.name } };
         x.open('POST', 'data.json');
         console.log(name(() => x.setRequestHeader('\\u30c6', 'a')), name(() => x.setRequestHeader('a', '\\u30c6')),
             name(() => x.setRequestHeader('a b', 'a')), name(() => x.setRequestHeader('a', '\\xe9')));
         const shared = new WebAssembly.Memory({ shared: true, initial: 1, maximum: 1 }).buffer;
         console.log(name(() => x.send(shared)), name(() => x.send(new Uint8Array(shared))),
             name(() => x.send(new DataView(shared))));
         console.log(name(() => x.send({ toString() { x.abort(); return '' } })), x.readyState);
         x.open('POST', 'data.json');
         console.log(name(() => x.send({ toString() { x.send(); return '' } })));
         x.open('POST', 'broken', false);
         console.log(name(() => x.send({ toString() { x.open('POST', 'data.json', false); return '' } })), x.status);",
    );
    assert_eq!(
        log,
        "TypeError TypeError SyntaxError done\nTypeError TypeError TypeError\ndone 1\nInvalidStateError\ndone 200"
    );
}

#[test]
fn blobs_are_kept_for_requests_made_before_they_lose_their_address() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "(async () => {
            const url = URL.createObjectURL(new Blob(['kept'], { type: 'a/b' }));
            const request = new Request(url + '#x'), copy = request.clone(), xhr = new XMLHttpRequest();
            xhr.open('GET', url);
            URL.revokeObjectURL(url);
            for (const asked of [request, copy, new Request(url)])
                console.log(await fetch(asked).then(r => r.text(), e => e.name));
            await new Promise(done => { xhr.onloadend = done; xhr.send() });
            console.log(xhr.responseText, xhr.getResponseHeader('content-type'));
            // What it is opened with next counts.
            xhr.open('GET', url);
            await new Promise(done => { xhr.onloadend = done; xhr.send() });
            console.log(xhr.status);
        })()",
    );
    assert_eq!(log, "kept\nkept\nTypeError\nkept a/b\n0");
}

#[test]
fn blobs_take_what_the_standard_says() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const said = [], note = (name, value) => (said.push(name), value);
         const name = make => { try { make(); return 'made' } catch (e) { return e.name } };
         console.log([null, '', 'NATIVE', 'native', 'transparent', undefined]
             .map(endings => name(() => new Blob([], { endings }))).join());
         console.log(name(() => new File([], 'a', { endings: 'x' })));
         // Each part is read before the next one is asked for, and all before the options.
         const list = { *[Symbol.iterator]() {
             yield { toString: () => note('read a', 'a\\r\\n') };
             said.push('next');
             yield { toString: () => note('read b', 'b') };
         } };
         const file = new File(list, { toString: () => note('name', 'f') }, {
             get type() { return note('type', 'T/x') },
             get lastModified() { return note('modified', 5) },
             get endings() { return note('endings', 'native') } });
         console.log(said.join(), file.size, file.type, file.name, file.lastModified);
         const parts = [{ toString() { parts.pop(); return 'one' } }, 'two'];
         console.log(new Blob(parts).size);
         const blob = new Blob(['abcd']);
         console.log([[0.5], [1.5], [2.5], [3.5], [0, 1.5], [1.5, 2.5], [-1.5], [NaN, -0.5]]
             .map(ends => blob.slice(...ends).size).join());",
    );
    let wanted = [
        "TypeError,TypeError,TypeError,made,made,made",
        "TypeError",
        "read a,next,read b,name,endings,type,modified 3 t/x f 5",
        "3",
        "4,2,2,0,2,0,2,0",
    ];
    assert_eq!(log, wanted.join("\n"));
}

#[test]
fn what_moves_with_a_message_is_a_list() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const name = run => { try { run(); return 'sent' } catch (e) { return e.name } };
         const { port1, port2 } = new MessageChannel();
         const wrong = [null, 1, 'ab', { length: 1 }, { transfer: [] }, [1]];
         const right = [undefined, [], new Set()];
         console.log(wrong.map(list => name(() => postMessage('', '*', list))).join());
         console.log(right.map(list => name(() => postMessage('', '*', list))).join());
         // Without an address there can be options too.
         const options = [undefined, null, {}, { length: 1 }, [], { transfer: [] }];
         for (const send of [o => port1.postMessage('', o), o => structuredClone('', o)]) {
             console.log(options.map(o => name(() => send(o))).join());
             console.log([1, 'ab', { transfer: null }, { transfer: 'ab' }].map(o => name(() => send(o))).join());
         }",
    );
    let (wrong, right) = (["TypeError"; 6].join(","), ["sent"; 6].join(","));
    let options = format!("{right}\n{}", ["TypeError"; 4].join(","));
    assert_eq!(log, format!("{wrong}\nsent,sent,sent\n{options}\n{options}"));
}

#[test]
fn ports_do_not_say_that_the_other_one_closed() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const { port1, port2 } = new MessageChannel();
         port1.addEventListener('close', () => console.log('closed'));
         port1.onmessage = e => console.log(e.data);
         port2.postMessage('last');
         port2.close();
         setTimeout(() => console.log('onclose' in port1), 50)",
    );
    assert_eq!(log, "last\nfalse");
}

#[test]
fn copies_of_values() {
    check(&[
        (
            "(() => { const a = { d: new Date(5), m: new Map([[1, new Set([2])]]), b: new Uint8Array([1, 2]) }; a.self = a; const c = structuredClone(a); return [c.self === c, c.d.getTime(), c.m.get(1).has(2), c.b[1], c !== a] })()",
            "true,5,true,2,true",
        ),
        ("(() => { try { structuredClone(() => {}) } catch (e) { return e.name } })()", "DataCloneError"),
        (
            "new Promise(done => { onmessage = e => done(e.data + e.origin); postMessage('hi', '*') })",
            "hihttps://example.org",
        ),
    ]);
}

#[test]
fn encodings() {
    check(&[
        (
            "new TextDecoder('sjis').encoding + new TextDecoder('gbk').decode(new Uint8Array([0xC4, 0xE3]))",
            "shift_jis你",
        ),
        (
            "(() => { const d = new TextDecoder(), b = [0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF, 97]; return b.map(b => d.decode(new Uint8Array([b]), { stream: true }).length) })()",
            "0,0,0,0,0,1,1",
        ),
        (
            "(() => { const b = new Uint8Array(3).fill(97), d = new TextDecoder();
                const change = { get stream() { b[0] = 98; return false } };
                const take = { get stream() { b.buffer.transfer(0); return false } };
                return [d.decode(b, change), d.decode(b, take), d.decode()].join() })()",
            "baa,,",
        ),
        (
            "(() => { let asked = 0; try { new TextDecoder().decode({}, { get stream() { asked++ } }) }
                catch (e) { return e.name + asked } })()",
            "TypeError0",
        ),
        ("(() => { try { new TextDecoder('hz-gb-2312') } catch (e) { return e.name } })()", "RangeError"),
    ]);
}

#[test]
fn storage_history_and_media() {
    check(&[
        ("CSS.escape('1 a') + CSS", "\\31 \\ a[object CSS]"),
        (
            "[CSS.supports('color', 'red'), CSS.supports('Color: red'), CSS.supports('(color: red) and (not (color: 1))')]",
            "true,true,true",
        ),
        (
            "[CSS.supports('color', 'reddish'), CSS.supports('nothing: 1'), CSS.supports('')]",
            "false,false,false",
        ),
        (
            "(localStorage.a = 1, localStorage.setItem('b', 'x'), Object.keys(localStorage).join() + localStorage.getItem('a') + localStorage.length)",
            "a,b12",
        ),
        ("(document.cookie = 'k=v; path=/', document.cookie)", "k=v"),
        ("(history.pushState({ n: 1 }, '', '?q'), history.state.n + location.search)", "1?q"),
        (
            "(() => { try { history.pushState(null, '', 'https://other.example/') } catch (e) { return e.name } })()",
            "SecurityError",
        ),
        ("matchMedia('(min-width:700px)').matches", "true"),
        ("[innerWidth, innerHeight, devicePixelRatio].join()", "800,600,2"),
        ("btoa('hi') + atob('aGk=') + new TextDecoder().decode(new TextEncoder().encode('é'))", "aGk=hié"),
        ("crypto.randomUUID().length", "36"),
        ("document.body.getBoundingClientRect().right", "410"),
    ]);
}

#[test]
fn observers_hear_of_changes() {
    let mut page = Page::new("<body><p id=p>", &[]);
    let log = page.run(
        "new ResizeObserver(e => console.log('resize', e[0].contentRect.width)).observe(p);
        new IntersectionObserver(e => console.log('seen', e[0].isIntersecting, e[0].intersectionRatio)).observe(p);
        matchMedia('(min-width: 700px)').onchange = e => console.log('media', e.matches);
        onresize = () => console.log('window', innerWidth);
        visualViewport.onresize = e => console.log('visual', e.target.width, visualViewport.scale, visualViewport.offsetTop)",
    );
    assert_eq!(log, "resize 398\nseen true 1");
    page.host.log.borrow_mut().clear();
    page.host.width.set(600.0);
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.log(), "window 600\nvisual 600 1 0\nmedia false\nresize 298");
}

#[test]
fn scrolling_measures_no_sizes() {
    let mut page = Page::new("<body><p id=p>", &[]);
    page.run("new ResizeObserver(e => console.log('resize', e[0].contentRect.width)).observe(p)");
    let before = page.world.watchers.measured.get();
    for _ in 0..5 {
        page.host.scrolls.set(page.host.scrolls.get() + 1);
        assert_eq!(page.run("requestAnimationFrame(() => console.log('frame'))"), "frame");
    }
    assert_eq!(page.world.watchers.measured.get(), before);
    page.host.log.borrow_mut().clear();
    page.host.width.set(600.0);
    page.settle();
    assert_eq!(page.log(), "resize 298");
    assert!(page.world.watchers.measured.get() > before);
}

#[test]
fn transient_observers_expire_even_when_the_removal_was_filtered_out() {
    let mut page = Page::new("<body><div id=box><p id=child></p></div>", &[]);
    let log = page.run(
        "const part=child, observer=new MutationObserver(rs=>console.log(rs.map(r=>r.attributeName).join()));
         observer.observe(box,{subtree:true,attributes:true});
         part.remove();
         Promise.resolve().then(()=>part.setAttribute('late','1'));",
    );
    assert_eq!(log, "");
    let log = page.run(
        "box.append(part);
         part.remove();
         part.setAttribute('early','1');
         observer.observe(box,{subtree:true,attributes:true});
         part.setAttribute('later','1');
         Promise.resolve().then(()=>console.log('promise'))",
    );
    assert_eq!(log, "early\npromise");
}

#[test]
fn intersection_margins_accept_absolute_lengths_and_percentages() {
    check(&[
        ("new IntersectionObserver(() => {}).scrollMargin", "0px 0px 0px 0px"),
        (
            "(() => { const { thresholds } = new IntersectionObserver(() => {}, { threshold: [0.5, 0] });
                return [Object.isFrozen(thresholds), ...thresholds].join() })()",
            "true,0,0.5",
        ),
        (
            "new IntersectionObserver(() => {}, {scrollMargin: '1PC /* right */ -2.5% 1in'}).scrollMargin",
            "16px -2.5% 96px -2.5%",
        ),
        ("new IntersectionObserver(() => {}, {rootMargin: '10mm 25%'}).rootMargin", "37px 25% 37px 25%"),
        (
            "['2em', 'calc(1px + 2px)', '1px 2px 3px 4px 5px', '1'].map(scrollMargin => {
                try { new IntersectionObserver(() => {}, {scrollMargin}) } catch (e) { return e.name }
            })",
            "SyntaxError,SyntaxError,SyntaxError,SyntaxError",
        ),
    ]);
}

#[test]
fn links_and_forms_navigate() {
    let mut page = Page::new(
        "<a id=a href=next.html>x</a><a id=h href=#top>y</a><form id=f method=post action=/go><input name=q value='1 2'></form>",
        &[],
    );
    page.run("a.click()");
    page.run("onhashchange = e => console.log(e.newURL); h.click(); f.submit()");
    assert_eq!(page.log(), "https://example.org/dir/page.html#top");
    let navigations = page.host.navigations.take();
    let Navigation::To { request, .. } = &navigations[0] else { panic!("{navigations:?}") };
    assert_eq!((request.url.path(), request.mode), ("/dir/next.html", Mode::Navigate));
    assert!(matches!(navigations[1], Navigation::SameDocument { .. }));
    let Navigation::To { request, .. } = &navigations[2] else { panic!("{navigations:?}") };
    assert_eq!((request.method.as_str(), sent(request)), ("POST", Some(&b"q=1+2"[..])));
}

#[test]
fn the_user_clicks_and_types() {
    let mut page = Page::new(
        "<body><label id=l>x<input id=i></label><input type=checkbox id=c><button id=b>go</button>",
        &[],
    );
    page.run(
        "for (const type of ['pointerdown', 'mousedown', 'focus', 'mouseup', 'click', 'keydown', 'beforeinput', 'input', 'change'])
            document.addEventListener(type, e => console.log(type, e.target.id, e.isTrusted), true)",
    );
    page.host.log.borrow_mut().clear();
    let node = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        document.element_by_id(document.root(), id)
    };
    let click = |page: &mut Page, id: &str| {
        page.host.under_mouse.set(node(page, id));
        let world = page.world.clone();
        input::mouse_moved(&mut page.vm, &world, Mouse::default());
        input::mouse_pressed(&mut page.vm, &world, Mouse::default(), None);
        input::mouse_released(&mut page.vm, &world, Mouse::default());
    };
    let world = page.world.clone();
    click(&mut page, "i");
    let key = Key { key: "a".to_owned(), code: "KeyA".to_owned(), ..Key::default() };
    assert!(!input::key_pressed(&mut page.vm, &world, &key));
    click(&mut page, "c");
    let expected = "pointerdown i true\nmousedown i true\nfocus i true\nmouseup i true\nclick i true\n\
        keydown i true\nbeforeinput i true\ninput i true\n\
        pointerdown c true\nmousedown c true\nchange i true\nfocus c true\nmouseup c true\nclick c true\ninput c true\nchange c true";
    assert_eq!(page.log(), expected);
    assert_eq!(page.eval("i.value + c.checked + document.activeElement.id"), "atruec");
}

#[test]
fn keys_can_type_more_than_one_letter() {
    let mut page = Page::new("<body><input id=i>", &[]);
    page.run(
        "for (const type of ['keydown', 'keypress', 'beforeinput', 'input', 'keyup'])
            i.addEventListener(type, e => console.log(type, e.data ?? e.key));
        i.focus()",
    );
    let world = page.world.clone();
    let key = Key { key: "لا".to_owned(), code: "KeyB".to_owned(), ..Key::default() };
    assert!(!input::key_pressed(&mut page.vm, &world, &key));
    input::key_released(&mut page.vm, &world, &key);
    assert_eq!(page.log(), "keydown لا\nkeypress لا\nbeforeinput لا\ninput لا\nkeyup لا");
    // Keys with names do not type them.
    for name in ["Dead", "F5", "Shift", "Unidentified"] {
        input::key_pressed(&mut page.vm, &world, &Key { key: name.to_owned(), ..Key::default() });
    }
    assert_eq!(page.eval("i.value"), "لا");
}

#[test]
fn fields_say_how_much_is_deleted() {
    let mut page = Page::new("<body><input id=i>", &[]);
    page.run("i.addEventListener('beforeinput', e => console.log(e.inputType)); i.focus()");
    let world = page.world.clone();
    let mut told = |[start, end]: [u32; 2], modifiers: Modifiers| {
        page.host.log.borrow_mut().clear();
        page.run(&format!("i.value = 'one two three'; i.setSelectionRange({start}, {end})"));
        let key = Key { key: "Backspace".to_owned(), modifiers, ..Key::default() };
        input::key_pressed(&mut page.vm, &world, &key);
        let kind = page.log();
        format!("{kind} {}", page.eval("i.value"))
    };
    let line = Modifiers { meta: true, ..Modifiers::default() };
    let word = Modifiers { alt: true, ..Modifiers::default() };
    assert_eq!(told([7, 7], line), "deleteSoftLineBackward  three");
    assert_eq!(told([7, 7], word), "deleteWordBackward one  three");
    assert_eq!(told([7, 7], Modifiers::default()), "deleteContentBackward one tw three");
    // What is selected goes, and no more than that.
    assert_eq!(told([4, 7], line), "deleteContentBackward one  three");
}

#[test]
fn keys_have_their_old_numbers_on_all_keyboards() {
    let mut page = Page::new("<body>", &[]);
    page.run("onkeydown = e => console.log(e.keyCode, e.which, e.location)");
    let world = page.world.clone();
    let mut told = |key: &str, code: &str| {
        let key = Key { key: key.to_owned(), code: code.to_owned(), ..Key::default() };
        input::key_pressed(&mut page.vm, &world, &key);
        let told = page.log();
        page.host.log.borrow_mut().clear();
        told
    };
    for (key, code, expected) in [
        ("a", "KeyA", "65 65 0"),
        // The letter counts where that is Latin, and not the place.
        ("a", "KeyQ", "65 65 0"),
        ("1", "Digit1", "49 49 0"),
        ("!", "Digit1", "49 49 0"),
        ("?", "Slash", "191 191 0"),
        // Russian, Arabic and French keyboards.
        ("и", "KeyB", "66 66 0"),
        ("ش", "KeyA", "65 65 0"),
        ("لا", "KeyB", "66 66 0"),
        ("é", "Digit2", "50 50 0"),
        ("%", "Quote", "222 222 0"),
        ("5", "Numpad5", "101 101 3"),
        ("+", "NumpadAdd", "107 107 3"),
        ("Enter", "NumpadEnter", "13 13 3"),
        ("Home", "Numpad7", "36 36 3"),
        ("Shift", "ShiftLeft", "16 16 1"),
        ("Shift", "ShiftRight", "16 16 2"),
        ("ArrowLeft", "ArrowLeft", "37 37 0"),
        ("Dead", "Quote", "229 229 0"),
        ("F5", "F5", "116 116 0"),
    ] {
        assert_eq!(told(key, code), expected, "{key} {code}");
    }
}

#[test]
fn elements_capture_the_mouse() {
    let mut page = Page::new("<body><p id=a>x</p><p id=b>y</p>", &[]);
    page.run(
        "for (const type of ['down', 'move', 'up'].flatMap(k => ['pointer' + k, 'mouse' + k])
                .concat('gotpointercapture', 'lostpointercapture', 'click'))
            document.addEventListener(type, e => log.push(type + ':' + (e.target.id || e.target.localName)), true);
        const log = [], told = () => log.splice(0).join(' ');
        const name = f => { try { f(); return 'none' } catch (e) { return e.name } };",
    );
    let world = page.world.clone();
    let point = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        page.host.under_mouse.set(document.element_by_id(document.root(), id));
    };
    let at = |x: f64| Mouse { x, ..Mouse::default() };
    assert_eq!(
        page.eval("name(() => a.setPointerCapture(7)) + name(() => a.setPointerCapture(1))"),
        "NotFoundErrornone"
    );
    assert_eq!(page.eval("a.hasPointerCapture(1)"), "false");
    page.run("a.onpointerdown = e => { a.setPointerCapture(e.pointerId); log.push(a.hasPointerCapture(1)) }");
    point(&page, "a");
    input::mouse_pressed(&mut page.vm, &world, at(1.0), None);
    assert_eq!(page.eval("told()"), "pointerdown:a true mousedown:a");
    point(&page, "b");
    input::mouse_moved(&mut page.vm, &world, at(2.0));
    assert_eq!(page.eval("told()"), "gotpointercapture:a pointermove:a mousemove:a");
    input::mouse_released(&mut page.vm, &world, at(2.0));
    assert_eq!(page.eval("told()"), "pointerup:a lostpointercapture:a mouseup:a click:a");
    assert_eq!(page.eval("a.hasPointerCapture(1)"), "false");

    // Without that, a page still hears of a pressed mouse that leaves it, and
    // of no mouse events if it takes those of the pointer.
    page.run("b.onpointerdown = e => e.preventDefault()");
    input::mouse_pressed(&mut page.vm, &world, at(2.0), None);
    page.host.under_mouse.set(None);
    input::mouse_moved(&mut page.vm, &world, at(-5.0));
    input::mouse_released(&mut page.vm, &world, at(-5.0));
    assert_eq!(page.eval("told()"), "pointerdown:b pointermove:html pointerup:html");
}

#[test]
fn the_mouse_is_in_what_was_around_a_removed_element() {
    let mut page = Page::new("<body><div id=a><div id=b><p id=c>x</p></div></div>", &[]);
    page.run(
        "for (const type of ['down', 'move', 'up', 'over', 'out', 'enter', 'leave']
                .flatMap(k => ['pointer' + k, 'mouse' + k]))
            for (const node of [a, b, c]) node.addEventListener(type, e => {
                if (e.target === node) log.push(type + ':' + node.id)
            });
        const log = [], told = () => log.splice(0).join(' '), kept = [b, c]",
    );
    let world = page.world.clone();
    let point = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        page.host.under_mouse.set(document.element_by_id(document.root(), id));
    };
    let at = |x: f64| Mouse { x, ..Mouse::default() };
    point(&page, "c");
    input::mouse_moved(&mut page.vm, &world, at(1.0));
    page.eval("told()");
    // The mouse events go to what is left, which was entered before. The mouse is
    // told to be over that first, and the pointer with its next event.
    page.run("c.onpointerdown = () => c.remove()");
    input::mouse_pressed(&mut page.vm, &world, at(1.0), None);
    assert_eq!(page.eval("told()"), "pointerdown:c mouseover:b mousedown:b");
    point(&page, "b");
    input::mouse_released(&mut page.vm, &world, at(1.0));
    assert_eq!(page.eval("told()"), "pointerover:b pointerup:b mouseup:b");
    // This goes on if that is removed as well.
    page.run("b.remove()");
    point(&page, "a");
    input::mouse_moved(&mut page.vm, &world, at(1.0));
    assert_eq!(page.eval("told()"), "pointerover:a mouseover:a");
    // Their names went from the window along with them.
    page.run("a.append(...kept)");
    point(&page, "c");
    input::mouse_moved(&mut page.vm, &world, at(2.0));
    assert_eq!(
        page.eval("told()"),
        "pointerout:a pointerover:c pointerenter:c mouseout:a mouseover:c mouseenter:c pointermove:c mousemove:c"
    );
    // No pointer moves over what a listener removed just before that.
    page.run("a.append(b); b.append(c)");
    for kind in ["pointerover", "mouseover"] {
        page.host.under_mouse.set(None);
        input::mouse_moved(&mut page.vm, &world, at(1.0));
        page.run(&format!(
            "b.append(kept[1]); c.addEventListener('{kind}', () => kept[1].remove(), {{once: true}}); told()"
        ));
        point(&page, "c");
        input::mouse_moved(&mut page.vm, &world, at(2.0));
        let told = page.eval("told()");
        assert!(told.contains(&format!("{kind}:c")), "{told}");
        assert!(!told.contains("pointermove"), "{told}");
        assert!(told.ends_with("mousemove:b"), "{told}");
    }
    page.run("b.append(kept[1])");
    // It leaves what is around it even if it never comes back to it.
    page.run("a.remove()");
    page.host.under_mouse.set(None);
    input::mouse_moved(&mut page.vm, &world, at(3.0));
    assert_eq!(page.eval("told()"), "");
}

#[test]
fn the_mouse_enters_what_pointer_events_leave_there() {
    let mut page = Page::new("<body><div id=a><p id=b>x</p></div><p id=c>y</p>", &[]);
    page.run(
        "for (const type of ['down', 'move', 'up', 'over', 'out', 'enter', 'leave'])
            for (const node of [a, b, c]) node.addEventListener('mouse' + type, e => {
                if (e.target === node) log.push(type + ':' + node.id)
            });
        const log = [], told = () => log.splice(0).join(' '), kept = b;
        const remove = type => (a.append(kept), kept.addEventListener(type, () => kept.remove(), { once: true }))",
    );
    let world = page.world.clone();
    let point = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        page.host.under_mouse.set(document.element_by_id(document.root(), id));
    };
    let at = |x: f64| Mouse { x, ..Mouse::default() };
    page.run("remove('pointermove')");
    point(&page, "b");
    input::mouse_moved(&mut page.vm, &world, at(1.0));
    assert_eq!(page.eval("told()"), "over:b enter:a enter:b over:a move:a");
    point(&page, "a");
    input::mouse_moved(&mut page.vm, &world, at(2.0));
    assert_eq!(page.eval("told()"), "move:a");

    page.run("remove('pointerup')");
    point(&page, "b");
    input::mouse_moved(&mut page.vm, &world, at(3.0));
    input::mouse_pressed(&mut page.vm, &world, at(3.0), None);
    page.eval("told()");
    input::mouse_released(&mut page.vm, &world, at(3.0));
    assert_eq!(page.eval("told()"), "over:a up:a");

    // One that goes as the pointer leaves it is not left for what is around it.
    page.run("remove('pointerout')");
    point(&page, "b");
    input::mouse_moved(&mut page.vm, &world, at(4.0));
    page.eval("told()");
    point(&page, "c");
    input::mouse_moved(&mut page.vm, &world, at(5.0));
    assert_eq!(page.eval("told()"), "leave:a over:c enter:c move:c");
}

#[test]
fn pointer_events_tell_all_about_the_pointer() {
    let mut page = Page::new("<body><p id=a>x</p>", &[]);
    page.run(
        "const angles = o => { const e = new PointerEvent('x', o);
            return [e.tiltX, e.tiltY, e.azimuthAngle / Math.PI, e.altitudeAngle / Math.PI].join() };
        const name = f => { try { f(); return 'none' } catch (e) { return e.name } };",
    );
    let cases = [
        ("{}", "0,0,0,0.5"),
        // Either of them gives the other.
        ("{ tiltX: 45 }", "45,0,0,0.25"),
        ("{ tiltX: -45 }", "-45,0,1,0.25"),
        ("{ tiltY: -90 }", "0,-90,1.5,0"),
        ("{ tiltX: 90, tiltY: 90 }", "90,90,0,0"),
        ("{ altitudeAngle: 0, azimuthAngle: Math.PI / 2 }", "0,90,0.5,0"),
        ("{ altitudeAngle: Math.PI / 4, azimuthAngle: Math.PI }", "-45,0,1,0.25"),
        // Both of them are what the script says.
        ("{ tiltX: 45, azimuthAngle: Math.PI }", "45,0,1,0.5"),
    ];
    for (options, expected) in cases {
        assert_eq!(page.eval(&format!("angles({options})")), expected, "{options}");
    }
    page.run(
        "const [p, q] = [1, 2].map(clientX => new PointerEvent('pointermove', { clientX }));
        const e = new PointerEvent('pointermove', { coalescedEvents: [p, q], predictedEvents: new Set([q]) })",
    );
    assert_eq!(
        page.eval("e.getCoalescedEvents()[1] === q && e.getPredictedEvents()[0] === q && e.coalescedEvents"),
        "undefined"
    );
    assert_eq!(page.eval("e.getCoalescedEvents().length + '' + p.getCoalescedEvents().length"), "20");
    assert_eq!(
        page.eval("name(() => new PointerEvent('x', { coalescedEvents: [new Event('x')] }))"),
        "TypeError"
    );

    page.run(
        "const log = [], told = () => log.splice(0).join(' ');
        for (const type of ['over', 'enter', 'rawupdate', 'move', 'down', 'up'])
            a.addEventListener('pointer' + type, e => {
                const [part, ...others] = e.getCoalescedEvents();
                log.push([type, e.button, e.cancelable, part && [part !== e, part.type, part.target === a, part.bubbles,
                    part.isTrusted, part.clientX, part.getCoalescedEvents().length, others.length]].join())
            })",
    );
    let world = page.world.clone();
    let node = page.world.document.borrow().element_by_id(page.world.document.borrow().root(), "a");
    page.host.under_mouse.set(node);
    let at = Mouse { x: 3.0, ..Mouse::default() };
    input::mouse_moved(&mut page.vm, &world, at);
    input::mouse_pressed(&mut page.vm, &world, at, None);
    input::mouse_released(&mut page.vm, &world, at);
    assert_eq!(
        page.eval("told()"),
        "over,-1,true, enter,-1,false, \
         rawupdate,-1,false,true,pointerrawupdate,true,false,true,3,0,0 \
         move,-1,true,true,pointermove,true,false,true,3,0,0 down,0,true, up,0,true,"
    );
}

#[test]
fn the_mouse_enters_what_captures_it() {
    let mut page = Page::new("<body><p id=a>x</p><p id=b>y</p>", &[]);
    page.run(
        "const log = [], told = () => log.splice(0).join(' '), all = ['gotpointercapture', 'lostpointercapture'];
        for (const type of [...all, 'pointerover', 'pointerout', 'pointermove', 'pointerup'])
            document.addEventListener(type, e => log.push(type.slice(0, 11) + ':' + (e.target.id || 'document')));
        a.onpointerdown = e => b.setPointerCapture(e.pointerId)",
    );
    let world = page.world.clone();
    let node = page.world.document.borrow().element_by_id(page.world.document.borrow().root(), "a");
    page.host.under_mouse.set(node);
    let at = |x: f64| Mouse { x, ..Mouse::default() };
    input::mouse_moved(&mut page.vm, &world, at(1.0));
    input::mouse_pressed(&mut page.vm, &world, at(1.0), None);
    page.eval("told()");
    input::mouse_moved(&mut page.vm, &world, at(2.0));
    assert_eq!(page.eval("told()"), "pointerout:a pointerover:b gotpointerc:b pointermove:b");
    // What wants it again once it is lost has to wait for the next press.
    page.run("b.releasePointerCapture(1); b.onlostpointercapture = () => b.setPointerCapture(1)");
    input::mouse_released(&mut page.vm, &world, at(2.0));
    assert_eq!(page.eval("told()"), "lostpointer:b pointerout:b pointerover:a pointerup:a");
    assert_eq!(page.eval("b.hasPointerCapture(1)"), "false");

    // One that goes as soon as it has the mouse loses it before anything else.
    page.run("b.ongotpointercapture = () => b.remove()");
    input::mouse_pressed(&mut page.vm, &world, at(2.0), None);
    input::mouse_moved(&mut page.vm, &world, at(3.0));
    assert_eq!(
        page.eval("told()"),
        "pointerout:a pointerover:b gotpointerc:b lostpointer:document pointerover:a pointermove:a"
    );
}

#[test]
fn elements_are_dragged_to_others() {
    let mut page = Page::new(
        "<body><div id=card draggable=true><button id=b>x</button><input id=field></div><p id=to>y</p>",
        &[],
    );
    page.run(
        "const log = [], told = () => log.splice(0).join(' ');
         for (const type of ['dragstart', 'drag', 'dragenter', 'dragleave', 'dragover', 'drop', 'dragend',
                 'pointercancel', 'mouseup', 'click'])
             document.addEventListener(type, e => {
                 const data = e.dataTransfer;
                 log.push(type + ':' + e.target.id + (data ? ':' + data.dropEffect + data.getData('text') : ''));
             });
         stops = e => e.preventDefault();
         card.addEventListener('dragstart', e => {
             e.dataTransfer.setData('text', '!'); e.dataTransfer.effectAllowed = 'move';
         });",
    );
    let world = page.world.clone();
    let point = |page: &Page, id: &str| {
        let document = page.world.document.borrow();
        page.host.under_mouse.set(document.element_by_id(document.root(), id));
    };
    let at = |x: f64| Mouse { x, ..Mouse::default() };
    let drag = |page: &mut Page, from: &str, to: &str| {
        point(page, from);
        input::mouse_pressed(&mut page.vm, &world, at(1.0), None);
        input::mouse_moved(&mut page.vm, &world, at(2.0));
        point(page, to);
        input::mouse_moved(&mut page.vm, &world, at(20.0));
    };
    let start = "dragstart:card:none! pointercancel:card drag:card:none dragenter:to:move dragover:to:move";

    // Nobody wants it.
    drag(&mut page, "b", "to");
    assert_eq!(page.eval("told()"), start);
    input::mouse_released(&mut page.vm, &world, at(20.0));
    assert_eq!(page.eval("told()"), "dragleave:to:none dragend:card:none");

    page.run("to.addEventListener('dragover', stops)");
    drag(&mut page, "card", "to");
    assert_eq!(page.eval("told()"), start);
    input::mouse_released(&mut page.vm, &world, at(20.0));
    assert_eq!(page.eval("told()"), "drop:to:move! dragend:card:move");

    drag(&mut page, "card", "to");
    let escape = input::Key { key: "Escape".to_owned(), ..input::Key::default() };
    input::key_pressed(&mut page.vm, &world, &escape);
    assert_eq!(page.eval("told()"), format!("{start} dragleave:to:none dragend:card:none"));
    input::mouse_released(&mut page.vm, &world, at(20.0));
    page.eval("told()");

    // Text fields use the mouse themselves, and pages can say no.
    drag(&mut page, "field", "to");
    input::mouse_released(&mut page.vm, &world, at(20.0));
    assert_eq!(page.eval("told()"), "mouseup:to click:");
    page.run("card.addEventListener('dragstart', stops)");
    drag(&mut page, "card", "to");
    input::mouse_released(&mut page.vm, &world, at(20.0));
    assert_eq!(page.eval("told()"), "dragstart:card:none! mouseup:to click:");
}

#[test]
fn files_are_read() {
    let source =
        "const said = [], blob = new Blob(['h\\u00e9'], { type: 'text/plain' }), r = new FileReader();
        for (const kind of ['loadstart', 'progress', 'load', 'loadend', 'abort'])
            r.addEventListener(kind, e => said.push(kind + r.readyState + (e.loaded || '')));
        r.readAsText(blob); try { r.readAsText(blob) } catch (e) { said.push(e.name) }
        r.onloadend = () => { said.push(r.result); r.onloadend = null; r.readAsDataURL(blob);
            r.onload = () => { said.push(r.result); r.onload = null; r.readAsArrayBuffer(blob); r.abort();
                console.log(said.join(' '), r.result) } }";
    let mut page = Page::new("", &[]);
    assert_eq!(
        page.run(source),
        "InvalidStateError loadstart1 progress13 load23 loadend23 h\u{e9} loadstart1 progress13 load23 \
         data:text/plain;base64,aMOp abort2 loadend2 null"
    );
    assert_eq!(page.eval("typeof FileReaderSync"), "undefined");
}

#[test]
fn elements_come_from_factories() {
    let mut page = Page::new("", &[]);
    let source = "const i = new Image(3), o = new Option('a', 'b', true, false), a = new Audio('x');
        console.log(i.outerHTML, i instanceof Image, Image.prototype === HTMLImageElement.prototype,
            HTMLImageElement.prototype.constructor === HTMLImageElement, o.outerHTML, o.selected, a.preload)";
    assert_eq!(
        page.run(source),
        "<img width=\"3\"> true true true <option value=\"b\" selected=\"\">a</option> false auto"
    );
}

#[test]
fn canvases_without_elements() {
    let mut page = Page::new("<canvas id=c width=4 height=2></canvas>", &[]);
    let source = "const dot = x => [...x.getImageData(0, 0, 1, 1).data].join();
        const o = new OffscreenCanvas(4, 2), x = o.getContext('2d', { alpha: false }), said = [dot(x)];
        x.fillStyle = 'red'; x.fillRect(0, 0, 2, 2);
        const b = o.transferToImageBitmap(); said.push(b.width, dot(x));
        const c = document.getElementById('c'), y = c.getContext('2d');
        y.drawImage(structuredClone(b), 0, 0); said.push(dot(y));
        const moved = structuredClone(b, { transfer: [b] }); said.push(b.width, moved.width);
        createImageBitmap(moved, 1, 0, 2, 2, { resizeWidth: 4 }).then(b => {
            said.push(b.width, b.height); y.drawImage(b, 0, 0); said.push(dot(y));
            const other = document.createElement('canvas'), hold = other.transferControlToOffscreen();
            hold.width = 7; try { other.getContext('2d') } catch (e) { said.push(e.name) }
            hold.getContext('2d').fillRect(0, 0, 9, 9); y.clearRect(0, 0, 9, 9); y.drawImage(other, 0, 0);
            console.log(said.join(' '), dot(y), hold.width, other.width) })";
    assert_eq!(
        page.run(source),
        "0,0,0,255 4 0,0,0,255 255,0,0,255 0 4 4 4 255,0,0,255 InvalidStateError 0,0,0,255 7 300"
    );
}

#[test]
fn canvases_have_color_spaces() {
    let mut page = Page::new("", &[]);
    let source = "const spaces = ['srgb', 'srgb-linear', 'display-p3', 'display-p3-linear'], wrong = [];
        const near = (name, got, wanted) => {
            if (!wanted.every((n, i) => Math.abs(n - got[i]) <= 2)) wrong.push(name + ' ' + [...got]);
        };
        const same = (name, got, wanted) => { if (got !== wanted) wrong.push(name + ' ' + got) };
        const make = colorSpace => new OffscreenCanvas(8, 8).getContext('2d', { colorSpace });
        const at = (g, x, y, colorSpace) => g.getImageData(x, y, 1, 1, { colorSpace }).data;
        for (const own of [undefined, ...spaces]) {
            const g = make(own), wanted = own ?? 'srgb';
            same('context', g.getContextAttributes().colorSpace, wanted);
            same('read', g.getImageData(0, 0, 1, 1).colorSpace, wanted);
            same('created', g.createImageData(1, 1).colorSpace, wanted);
            for (const colorSpace of spaces) {
                const image = g.getImageData(0, 0, 1, 1, { colorSpace });
                same('read in ' + colorSpace, image.colorSpace, colorSpace);
                same('like that', g.createImageData(image).colorSpace, colorSpace);
                same('new', new ImageData(1, 1, { colorSpace }).colorSpace, colorSpace);
                same('cloned', structuredClone(image).colorSpace, colorSpace);
            }
        }
        const s = make('srgb'), p = make('display-p3'), red = [234, 51, 35, 255], full = [255, 0, 0, 255];
        p.canvas.width = 8;
        for (const [name, style, wanted] of [['named', 'red', red], ['wide', 'color(display-p3 1 0 0)', full]]) {
            p.reset(); p.fillStyle = style; p.fillRect(0, 0, 8, 8); near(name, at(p, 1, 1), wanted);
            near(name + ' as sRGB', at(p, 1, 1, 'srgb'), full);
            p.reset(); p.fillStyle = style; p.beginPath(); p.arc(4, 4, 4, 0, 7); p.fill();
            near(name + ' path', at(p, 4, 4), wanted);
            p.reset(); const g = p.createLinearGradient(0, 0, 8, 0); g.addColorStop(1, style);
            g.addColorStop(0, style); p.fillStyle = g; p.fillRect(0, 0, 8, 8);
            near(name + ' gradient', at(p, 4, 4), wanted);
            p.reset(); p.shadowColor = style; p.shadowOffsetX = 4; p.fillRect(0, 0, 4, 8);
            near(name + ' shadow', at(p, 6, 4), wanted);
        }
        same('text', (p.fillStyle = 'color(display-p3 1 0 0)', p.fillStyle), 'color(display-p3 1 0 0)');
        same('old text', (p.fillStyle = 'red', p.fillStyle), '#ff0000');
        s.fillStyle = 'rgb(187 0 0)'; s.fillRect(0, 0, 8, 8);
        near('sRGB as P3', at(s, 1, 1, 'display-p3'), [171, 35, 23, 255]);
        p.reset(); p.drawImage(s.canvas, 0, 0); near('drawn', at(p, 1, 1), [171, 35, 23, 255]);
        p.reset(); p.fillStyle = p.createPattern(s.canvas, 'repeat'); p.fillRect(0, 0, 8, 8);
        near('pattern', at(p, 1, 1), [171, 35, 23, 255]);
        const image = new ImageData(8, 8, { colorSpace: 'display-p3' });
        for (let i = 0; i < 256; i += 4) image.data.set([187, 0, 0, 204], i);
        s.reset(); s.putImageData(image, 0, 0); near('put', at(s, 1, 1), [205, 0, 0, 204]);
        p.reset(); p.putImageData(image, 0, 0); near('put as it is', at(p, 1, 1), [187, 0, 0, 204]);
        s.reset(); s.drawImage(p.canvas.transferToImageBitmap(), 0, 0);
        near('transferred', at(s, 1, 1), [205, 0, 0, 204]);
        Promise.all([createImageBitmap(image), createImageBitmap(image, 2, 2, 2, 2)]).then(all => {
            for (const bitmap of [...all, ...all.map(bitmap => structuredClone(bitmap))]) {
                s.reset(); s.drawImage(bitmap, 0, 0); near('bitmap', at(s, 1, 1), [205, 0, 0, 204]);
                p.reset(); p.drawImage(bitmap, 0, 0); near('own bitmap', at(p, 1, 1), [187, 0, 0, 204]);
            }
            console.log(wrong.join('; ') || 'fine');
        });";
    assert_eq!(page.run(source), "fine");
}

#[test]
fn files_of_canvases_keep_their_color_space() {
    let mut page = Page::new("<canvas id=c width=2 height=2></canvas>", &[]);
    let source = "const said = [], get = (g, x) => g.getImageData(x, 0, 1, 1).data;
        const near = (got, wanted) => said.push(wanted.every((n, i) => Math.abs(n - got[i]) <= 2) || [...got]);
        const make = colorSpace => new OffscreenCanvas(2, 2).getContext('2d', { colorSpace });
        const g = document.getElementById('c').getContext('2d', { colorSpace: 'display-p3' });
        g.fillStyle = 'color(display-p3 0.2 0.8 0.2)'; g.fillRect(0, 0, 2, 2);
        const check = bitmap => {
            for (const [space, wanted] of [['srgb', [0, 208, 0, 255]], ['display-p3', [51, 204, 51, 255]]]) {
                const other = make(space); other.drawImage(bitmap, 0, 0); near(get(other, 1), wanted);
            }
        };
        const own = make('display-p3-linear'); own.drawImage(g.canvas, 0, 0);
        g.canvas.toBlob(blob => createImageBitmap(blob).then(check)
            .then(() => own.canvas.convertToBlob()).then(blob => createImageBitmap(blob)).then(check)
            .then(() => console.log(said.join())));";
    assert_eq!(page.run(source), "true,true,true,true");
}

#[test]
fn matrices_and_points() {
    let mut page = Page::new("<canvas id=c></canvas>", &[]);
    let source = "const m = new DOMMatrix('translate(5px, 1px) scale(2)'), p = new DOMPoint(1, 2);
        const x = document.getElementById('c').getContext('2d'); x.setTransform(m); x.translate(1, 0);
        const deep = m.rotate(90, 0, 0); let error; try { new DOMMatrix('scale(1em)') } catch (e) { error = e.name }
        const q = structuredClone(DOMQuad.fromRect({ x: 1, y: 2, width: 3, height: 4 }));
        console.log(String(m), p.matrixTransform(m).x, x.getTransform().e, m.is2D, deep.is2D, m.inverse().a, error,
            q.p3.x, q.getBounds().height, WebKitCSSMatrix === DOMMatrix, JSON.stringify(p))";
    assert_eq!(
        page.run(source),
        "matrix(2, 0, 0, 2, 5, 1) 7 7 true false 0.5 SyntaxError 4 4 true {\"x\":1,\"y\":2,\"z\":0,\"w\":1}"
    );
}

#[test]
fn popovers_and_dialogs() {
    let markup = "<div id=a popover><div id=b popover=auto></div></div><div id=h popover=hint></div>
        <div id=m popover=manual></div><dialog id=d></dialog><dialog id=e></dialog>
        <button id=c command=show-modal commandfor=d value=v></button>
        <details name=x id=o open></details><details name=x id=q></details>";
    let mut page = Page::new(markup, &[]);
    let source = "const [a, b, h, m, d, e, c, o, q] = [...'abhmdecoq'].map(id => document.getElementById(id));
        const said = [], open = () => [...document.querySelectorAll(':popover-open')].map(n => n.id).join('');
        for (const n of [a, b, d]) n.addEventListener('beforetoggle', e => said.push(n.id + e.newState));
        a.addEventListener('toggle', e => said.push(e.oldState + '-' + e.newState));
        m.showPopover(); a.showPopover(); b.showPopover(); h.showPopover(); said.push(open());
        a.hidePopover(); said.push(open(), a.togglePopover(), a.popover);
        for (const f of [() => e.showPopover(), () => a.remove() ?? a.showPopover(), () => (e.show(), e.showModal())])
            try { f() } catch (error) { said.push(error.name) }
        d.addEventListener('command', e => said.push(e.command, e.source.id));
        c.click(); said.push(d.matches(':modal'), c.type); d.close('done'); said.push(d.returnValue, d.open);
        q.open = true; said.push(o.open);
        c.commandForElement = e; said.push(c.getAttribute('commandfor') === '', c.commandForElement === e);
        c.ariaControlsElements = [a, d]; said.push(c.ariaControlsElements.length);
        const w = new CloseWatcher(); w.oncancel = w.onclose = e => said.push(e.type); w.requestClose(); w.close();
        setTimeout(() => console.log(said.join(' ')))";
    assert_eq!(
        page.run(source),
        "aopen bopen abhm bclosed aclosed aopen hm true auto NotSupportedError InvalidStateError InvalidStateError \
         show-modal c dopen true button dclosed done false false true true 1 cancel close closed-open"
    );
}

#[test]
fn details_that_the_page_has_open_say_so_and_only_one_with_a_name_stays_open() {
    let markup = "<script>const log = [];
            const say = e => log.push([e.target.id, e.oldState, e.newState, e.target.open].join(' '))</script>
        <details id=a ontoggle=say(event) open></details><details id=b ontoggle=say(event)></details>
        <details id=c ontoggle=say(event) name=x open></details>
        <details id=d ontoggle=say(event) name=x open></details><script>log.push(c.open, d.open)</script>
        <details id=e ontoggle=say(event) name=x open></details>";
    let mut page = Page::new(markup, &[]);
    let expected =
        "true,false,a closed open true,c closed open true,d closed closed false,e closed closed false";
    assert_eq!(page.eval("log.join()"), expected);
}

#[test]
fn events_go_through_slots_and_out_of_shadow_trees() {
    let mut page = Page::new("<div id=host><p id=slotted><b id=deep></b></p></div>", &[]);
    let log = page.run(
        "const root = host.attachShadow({ mode: 'closed' });
         root.innerHTML = '<section><slot></slot><i></i></section>';
         const name = o => o === window ? 'window' : o === document ? 'document' : o === root ? 'root' : o.localName;
         const seen = [];
         const hear = (object, kind) => object.addEventListener(kind, e =>
             seen.push(`${name(object)} ${name(e.target)} ${e.eventPhase} ${e.composedPath().map(name)}`));
         for (const object of [slotted, root, host]) { hear(object, 'one'); hear(object, 'two') }
         deep.dispatchEvent(new Event('one', { bubbles: true, composed: true }));
         root.querySelector('i').dispatchEvent(new Event('two', { bubbles: true, composed: true }));
         console.log(seen.join(';'))",
    );
    let outer = "div,body,html,document,window";
    assert_eq!(
        log,
        format!(
            "p b 3 b,p,{outer};root b 3 b,p,slot,section,root,{outer};div b 3 b,p,{outer};\
             root i 3 i,section,root,{outer};div div 2 {outer}"
        )
    );
}

#[test]
fn commands_stay_in_the_tree_of_what_they_are_for() {
    let mut page = Page::new("<div id=outer></div>", &[]);
    let log = page.run(
        "const root = outer.attachShadow({ mode: 'open' }), host = document.createElement('div');
         root.append(host);
         const button = document.createElement('button');
         host.attachShadow({ mode: 'open' }).append(button);
         button.command = '--own'; button.commandForElement = host;
         document.addEventListener('command', () => console.log('document'), true);
         host.addEventListener('command', e => {
             const path = e.composedPath();
             console.log(e.composed, e.source === host, path.length, path[0] === host, path[1] === root);
         });
         button.click()",
    );
    assert_eq!(log, "false true 2 true true");
}

#[test]
fn many_details_that_come_at_once_look_for_each_other_once_for_each_name() {
    let mut page = Page::new("<div id=a></div><div id=b></div>", &[]);
    let lookups = |page: &Page| page.world.overlays.group_lookups.get();
    let source = "const shown = list => Array.from(list.children, (e, i) => e.open ? i : '').join('');
        const one = i => `<details name=${'xy'[i % 2]} open></details>`;
        a.innerHTML = Array.from({ length: 400 }, (_, i) => one(i)).join('') + '<details open></details>'.repeat(3);
        console.log(shown(a))";
    assert_eq!(page.run(source), "01400401402");
    assert_eq!(lookups(&page), 2);
    // So do those that come one after the other.
    let source = "for (let i = 0; i < 100; i++) {
            const next = document.createElement('details');
            next.name = 'z';
            next.setAttribute('open', '');
            b.append(next);
        }
        console.log(shown(b))";
    assert_eq!(page.run(source), "0");
    assert_eq!(lookups(&page), 3);
    // Once that one closes, another can be open.
    let source = "b.firstChild.open = false;
        b.lastChild.open = true;
        console.log(shown(b));
        b.insertAdjacentHTML('beforeend', '<details name=z open></details>');
        console.log(shown(b))";
    assert_eq!(page.run(source), "99\n99");
    assert_eq!(lookups(&page), 4);
}

#[test]
fn details_that_a_parser_opened_in_another_document_say_so() {
    let source = "const parsed = new DOMParser().parseFromString('<details open></details><details></details>', 'text/html');
        for (const details of parsed.querySelectorAll('details'))
            details.ontoggle = e => console.log(e.oldState, e.newState, e.target.open)";
    assert_eq!(Page::new("", &[]).run(source), "closed open true");
}

#[test]
fn media_keep_what_is_set() {
    let source = "const v = document.createElement('video');
        v.addEventListener('volumechange', () => console.log('volume', v.volume, v.muted));
        v.textTracks.onaddtrack = e => console.log('track', e.track.label, e.track === v.textTracks[0]);
        v.volume = 0.5;
        const track = v.addTextTrack('captions', 'a', 'en');
        track.mode = 'showing';
        track.mode = 'other';
        let error;
        try { v.volume = 2 } catch (e) { error = e.name }
        console.log(v.textTracks.length, v.textTracks[1], [...v.textTracks][0].mode, v.buffered.length, error)";
    assert_eq!(
        Page::new("", &[]).run(source),
        "1 undefined showing 0 IndexSizeError\nvolume 0.5 false\ntrack a true"
    );
}

#[test]
fn only_the_muted_property_tells_of_a_change() {
    let source = "const v = document.createElement('video'), seen = [v.muted];
        v.addEventListener('volumechange', () => console.log('volume', v.muted));
        v.setAttribute('muted', ''); seen.push(v.muted);
        v.removeAttribute('muted'); seen.push(v.muted);
        console.log(seen.join());
        setTimeout(() => { console.log('property'); v.muted = true }, 0)";
    assert_eq!(Page::new("", &[]).run(source), "false,true,false\nproperty\nvolume true");
}

#[test]
fn track_elements_have_tracks() {
    let html = "<video><track kind=captions srclang=en label=English src=a.vtt></video>";
    let script = "const v = document.querySelector('video'), t = document.querySelector('track').track;
        const list = v.textTracks;
        console.log(list.length, list[0] === t, t.kind, t.language, t.label, t.mode, t.cues);
        t.mode = 'hidden';
        console.log(t.cues.length, list[1]);
        v.addTextTrack('chapters');
        v.append(document.createElement('track'));
        console.log([...list].map(t => t.kind).join(' '));";
    assert_eq!(
        Page::new(html, &[]).run(script),
        "1 true captions en English disabled null\n0 undefined\ncaptions subtitles chapters"
    );
}

#[test]
fn documents_can_ask_for_their_cookies() {
    let source = "document.hasStorageAccess().then(has => {
            console.log(has);
            return document.requestStorageAccess();
        }).then(given => {
            console.log(given);
            return navigator.permissions.query({ name: 'storage-access' });
        }).then(({ state }) => {
            console.log(state);
            return document.requestStorageAccess({ all: true });
        }).catch(error => {
            console.log(error.name);
            return document.implementation.createHTMLDocument('').hasStorageAccess();
        }).catch(error => console.log(error.name));";
    assert_eq!(
        Page::new("", &[]).run(source),
        "true\nundefined\ngranted\nNotAllowedError\nInvalidStateError"
    );
}

#[test]
fn canvases_space_and_order_text() {
    let mut page = Page::new("<canvas id=c width=60 height=60></canvas>", &[]);
    page.run(
        "const x = document.getElementById('c').getContext('2d');
         const width = text => x.measureText(text).width, near = (a, b) => Math.abs(a - b) < 0.1;",
    );
    // Only lengths are taken, in the unit that they have.
    let source = "const said = [x.letterSpacing, x.wordSpacing];
        for (const value of ['3PX', '-0.5em', 'normal', '5%', 'inherit', '1s', NaN, 7]) {
            x.letterSpacing = x.wordSpacing = value; said.push(x.letterSpacing) }
        console.log(said.join(' '), x.wordSpacing)";
    assert_eq!(page.run(source), "0px 0px 3px -0.5em -0.5em -0.5em -0.5em -0.5em -0.5em -0.5em -0.5em");
    // They grow with the font, and do not outlive the state.
    let source = "x.reset(); const plain = width('ab cd'); x.letterSpacing = '1em'; const wide = width('ab cd');
        x.font = '20px sans-serif'; const large = width('ab cd'); x.letterSpacing = '0px';
        x.save(); x.wordSpacing = '4px'; const words = width('ab cd'); x.restore();
        console.log(near(wide, plain + 50), near(large, width('ab cd') + 100), near(words, width('ab cd') + 4))";
    assert_eq!(page.run(source), "true true true");
    let source = "x.reset(); const values = { fontKerning: 'none', fontStretch: 'condensed', fontVariantCaps: 'unicase',
            textRendering: 'optimizeSpeed', lang: 'tr' };
        for (const name in values) { const old = x[name]; x[name] = values[name]; const now = x[name];
            x[name] = values[name].toUpperCase() + '!'; console.log(name, old, now, x[name]) }
        x.font = 'small-caps italic 400 12px/2 Some Font, sans-serif'; console.log(x.font.startsWith('italic small-caps 12px '));";
    assert_eq!(
        page.run(source),
        "fontKerning auto none none\nfontStretch normal condensed condensed\nfontVariantCaps normal unicase unicase\n\
         textRendering auto optimizeSpeed optimizeSpeed\nlang inherit tr TR!\ntrue"
    );
    // Another font comes with its own capitals, but nothing else is reset.
    let source = "x.reset(); x.font = '20px sans-serif'; const small = width('abc');
        x.fontVariantCaps = 'small-caps'; x.fontKerning = 'none'; x.font = 'nothing'; const kept = x.fontVariantCaps;
        x.font = '20px sans-serif'; console.log(kept, x.fontVariantCaps, x.fontKerning, near(width('abc'), small))";
    assert_eq!(page.run(source), "small-caps normal none true");
    // The same letters are as wide in any order, and start at the other end.
    let source = "x.reset(); const { actualBoundingBoxLeft: left, width: all } = x.measureText('abc!');
        x.direction = 'rtl'; const other = x.measureText('abc!');
        console.log(near(other.width, all), other.actualBoundingBoxLeft > left + all / 2);
        const mixed = 'ab \u{5d0}\u{5d1} cd'; x.direction = 'ltr';
        console.log(near(width(mixed), width('ab ') + width('\u{5d0}\u{5d1}') + width(' cd')));
        const m = x.measureText('a'); console.log(near(m.emHeightAscent + m.emHeightDescent, 10),
            Math.abs(m.alphabeticBaseline), m.hangingBaseline > 0)";
    assert_eq!(page.run(source), "true true\ntrue\ntrue 0 true");
}

#[test]
fn canvases_show_emoji() {
    let mut page = Page::new("<canvas id=c width=60 height=60></canvas>", &[]);
    // Not every system has a font with them, and then there is a sign for that.
    let source = "const x = document.getElementById('c').getContext('2d'); x.font = '30px sans-serif';
        const count = () => { const { data } = x.getImageData(0, 0, 60, 60); let count = 0;
            for (let i = 3; i < data.length; i += 4) count += data[i] > 0; x.clearRect(0, 0, 60, 60); return count };
        for (const text of ['\u{1f36a}', '\u{2708}\u{fe0f}']) for (const way of ['fillText', 'strokeText']) {
            x[way](text, 10, 40); const { width, actualBoundingBoxRight } = x.measureText(text);
            console.log(count() > 60, width > 10, actualBoundingBoxRight > 10) }";
    assert_eq!(page.run(source), ["true true true"; 4].join("\n"));
}

#[test]
fn the_name_of_the_browser_has_the_form_that_sites_know() {
    let mut page = Page::new("", &[]);
    let name = page.eval("navigator.userAgent");
    assert_eq!(name, spook_net::USER_AGENT);
    assert!(name.starts_with("Mozilla/5.0 (") && name.contains(" AppleWebKit/"), "{name}");
    assert!(name.ends_with(concat!(" Spook/", env!("CARGO_PKG_VERSION"))), "{name}");
    assert_eq!(page.eval("navigator.userAgent === 'Mozilla/' + navigator.appVersion"), "true");
    assert_eq!(page.eval("navigator.vendor"), "Apple Computer, Inc.");
}

#[test]
fn screens_say_how_they_are_turned() {
    let mut page = Page::new("", &[]);
    let read = "(() => { const way = screen.orientation;
        return [way.type, way.angle, way === screen.orientation, way instanceof EventTarget].join() })()";
    assert_eq!(page.eval(read), "landscape-primary,0,true,true");
}
