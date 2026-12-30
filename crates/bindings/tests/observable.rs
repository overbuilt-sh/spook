//! Observable producers, their observers, and native sources and operators.

mod common;
use common::{Page, STRESS, output};

fn run(source: &str) -> String {
    Page::new("", &[]).run(source)
}

#[test]
fn observer_conversion_precedes_the_first_subscription() {
    let log = run("'use strict';
         const seen = [], source = new Observable(function(s) {
             seen.push(this === undefined, s instanceof Subscriber, s.signal === s.signal);
             s.next(42); s.complete();
         });
         const result = source.subscribe({
             get next() { seen.push('next'); return function(v) { seen.push(this === undefined, v) } },
             get complete() { seen.push('complete'); return () => seen.push('done') },
             get error() { seen.push('error') }
         }, {get signal() { seen.push('signal') }});
         seen.push(result === undefined);
         for (const f of [() => Observable(() => {}), () => new Observable(1), () => new Subscriber(),
             () => source.subscribe({error: 1}), () => source.subscribe(null, {signal:null}),
             () => Subscriber.prototype.next.call({}, 1), () => source.map(1)]) {
             try { f() } catch(e) { seen.push(e.name) }
         }
         console.log(seen.join())");
    assert_eq!(
        log,
        "complete,error,next,signal,true,true,true,true,42,done,true,\
         TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError"
    );
}

#[test]
fn the_last_observer_cancels_a_shared_producer_and_it_can_restart() {
    let log = run("const a = new AbortController(), b = new AbortController(), seen = [];
         let current, starts = 0;
         const stream = new Observable(s => {
             current = s;
             seen.push(++starts);
             s.signal.onabort = () => seen.push('stop', s.active, s.signal.reason);
             s.addTeardown(() => seen.push('cleanup'));
         });
         stream.subscribe(x => seen.push('a' + x), a);
         stream.subscribe(x => seen.push('b' + x), b);
         stream.subscribe(x => seen.push('also-b' + x), b);
         stream.subscribe(() => seen.push('unexpected'), {signal:AbortSignal.abort()});
         const old = current;
         old.next(1); a.abort('one'); old.next(2); b.abort('two');
         stream.subscribe(x => seen.push('c' + x));
         old.next(3); old.complete(); current.next(4);
         seen.push(old !== current, current.active);
         console.log(seen.join())");
    assert_eq!(log, "1,a1,b1,also-b1,b2,also-b2,stop,false,two,cleanup,2,c4,true,true");
}

#[test]
fn close_aborts_before_lifo_teardowns_and_terminal_callbacks() {
    let log = run("const seen = []; let current;
         const source = new Observable(s => {
             current = s;
             s.signal.onabort = () => seen.push('abort', s.active, s.signal.reason.name);
             s.addTeardown(() => seen.push('first'));
             s.addTeardown(() => {
                 s.addTeardown(() => seen.push('nested'));
                 seen.push('second');
                 source.subscribe(v => seen.push('again' + v));
             });
         });
         source.subscribe({complete() { seen.push('done'); current.next(9) }});
         source.subscribe({complete() { seen.push('other') }});
         const old = current;
         old.complete(); old.complete(); old.next(5);
         old.addTeardown(() => seen.push('late'));
         console.log(seen.join())");
    assert_eq!(log, "abort,false,AbortError,nested,second,first,done,again9,other,late");
}

#[test]
fn reentrant_next_and_preaborted_subscriptions() {
    let log = run("const seen = [], stop = new AbortController(); let sink;
         const source = new Observable(s => {
             sink = s;
             if (!s.active) {
                 seen.push('closed', s.signal.aborted, s.signal.reason);
                 s.addTeardown(() => seen.push('now'));
                 s.next(0);
             }
         });
         source.subscribe(() => seen.push('unexpected'), {signal:AbortSignal.abort('before')});
         source.subscribe(x => {
             seen.push('a' + x);
             stop.abort();
             source.subscribe(y => seen.push('c' + y));
             sink.next(2);
         }, stop);
         source.subscribe(x => seen.push('b' + x));
         sink.next(1); sink.next(3);
         console.log(seen.join())");
    assert_eq!(log, "closed,true,before,now,a1,b2,c2,b1,b3,c3");
}

#[test]
fn producer_errors_close_and_observer_errors_are_reported() {
    let log = run("const seen = [], reason = {text:'failure'};
         addEventListener('error', e => { e.preventDefault(); seen.push('reported:' + e.error) });
         new Observable(s => {
             s.addTeardown(() => seen.push(s.signal.reason === reason));
             s.addTeardown(() => { throw 'teardown' });
             s.next(1); s.next(2);
             throw reason;
         }).subscribe({next(x) { if (x === 1) throw 'next'; seen.push(x) },
             error(e) { seen.push(e === reason); throw 'handler' }});
         new Observable(s => { s.complete(); s.error('late'); throw 'after' }).subscribe();
         new Observable(s => s.error('missing')).subscribe({});
         console.log(seen.join())");
    assert_eq!(
        log,
        "reported:next,2,reported:teardown,true,true,reported:handler,\
         reported:late,reported:after,reported:missing"
    );
}

#[test]
fn cancellation_keeps_pending_algorithms_alive_and_releases_observers() {
    STRESS.set(1);
    let mut page = Page::new("", &[]);
    let setup = "const controller = new AbortController(), kept = new AbortController(), seen = [];
        new Observable(s => { globalThis.ended = new WeakRef(s); s.complete() }).subscribe({}, kept);
        for (let i = 0; i < 4; i++) {
            new Observable(s => {
                s.addTeardown(() => seen.push(i));
                s.signal.onabort = () => seen.push(s.signal.reason + i);
            }).subscribe({}, controller);
        }
        const target = new EventTarget(), stream = target.when('test');
        (() => {
            const callback = e => seen.push(e.type);
            globalThis.weak = new WeakRef(callback);
            stream.subscribe(callback, controller);
        })()";
    assert_eq!(page.run(setup), "");
    page.vm.collect_garbage();
    let log = page.run(
        "target.dispatchEvent(new Event('test'));
         controller.abort('stop');
         target.dispatchEvent(new Event('test'));
         console.log(seen.join())",
    );
    assert_eq!(log, "test,stop0,0,stop1,1,stop2,2,stop3,3");
    page.vm.collect_garbage();
    page.vm.collect_garbage();
    assert_eq!(page.eval("weak.deref() === undefined && ended.deref() === undefined"), "true");
}

#[test]
fn signal_cascades_can_outlive_the_initial_call_stack() {
    let mut page = Page::new("", &[]);
    let setup = "const controller = new AbortController(), subscribers = []; let tail = controller;
         for (let i = 0; i < 1000; i++) {
             new Observable(s => { tail = s; subscribers.push(s) }).subscribe({}, tail);
         }";
    assert_eq!(page.run(setup), "");
    page.vm.collect_garbage();
    assert_eq!(page.run("controller.abort('cascade'); controller.abort('again')"), "");
    assert_eq!(page.eval("subscribers.every(s => !s.active && s.signal.reason === 'cascade')"), "true");
}

#[test]
fn event_observables_share_native_listeners_and_respect_event_options() {
    let log = run("const parentNode = document.createElement('p'), child = document.createElement('b');
         parentNode.append(child);
         const seen = [], ctrl = new AbortController();
         const events = parentNode.when('sample', {
             get capture() { seen.push('capture'); return true },
             get passive() { seen.push('passive'); return true },
             get once() { throw 'not an option' },
             get signal() { throw 'not an option' }
         });
         const send = () => child.dispatchEvent(new Event('sample', {cancelable:true}));
         events.subscribe(e => {
             e.preventDefault();
             seen.push(e.target === child, e.currentTarget === parentNode, e.defaultPrevented);
         }, ctrl);
         parentNode.addEventListener('sample', () => seen.push('middle'), true);
         events.subscribe(e => seen.push(e.eventPhase), ctrl);
         send(); ctrl.abort(); send();
         parentNode.addEventListener = () => { throw 'overridden' };
         events.subscribe(() => seen.push('restart'));
         send();
         child.when('wheel', {passive:false}).subscribe(e => e.preventDefault());
         seen.push(child.dispatchEvent(new Event('wheel', {cancelable:true})));
         console.log(seen.join())");
    assert_eq!(log, "capture,passive,true,true,false,1,middle,middle,middle,restart,false");
}

#[test]
fn worker_event_streams_use_the_same_lifecycle() {
    let page = "<script>
        const worker = new Worker('worker.js');
        worker.onmessage = e => console.log(e.data);
        worker.postMessage(4); worker.postMessage(5);
        </script>";
    let worker = "self.when('message').map(e => e.data * 2).take(1).subscribe({
        next: v => postMessage(v),
        complete: () => postMessage('done')
    })";
    assert_eq!(output(page, &[("worker.js", worker)]), "8\ndone");
}

#[test]
fn operators_are_lazy_close_iterators_early_and_reset_between_runs() {
    let log = run("const seen = [];
         const source = Observable.from({
             *[Symbol.iterator]() {
                 try { let i = 0; while (i < 5) { seen.push('pull'); yield i++ } }
                 finally { seen.push('closed') }
             }
         });
         const branch = source.drop(1).map((x, i) => x + i)
             .filter((x, i) => i > 0).take(1).finally(() => seen.push('finally'));
         seen.push(Observable.from(source) === source);
         source.take(0).subscribe({complete: () => seen.push('empty')});
         for (let i = 0; i < 2; i++) {
             branch.subscribe({next: x => seen.push(x), complete: () => seen.push('done')});
         }
         console.log(seen.join())");
    assert_eq!(log, "true,empty,pull,pull,pull,3,closed,finally,done,pull,pull,pull,3,closed,finally,done");
}

#[test]
fn operator_errors_and_notifiers_only_close_their_branch() {
    let log = run("const seen = []; let source, stop;
         const stream = new Observable(s => { source = s; s.addTeardown(() => seen.push('source')) });
         const notifier = new Observable(s => { stop = s; s.addTeardown(() => seen.push('stop')) });
         stream.map(() => { throw 'map' }).subscribe({error: e => seen.push(e)});
         stream.takeUntil(notifier).subscribe({next: x => seen.push(x), complete: () => seen.push('end')});
         source.next(5);
         try { stop.next() } catch (error) { seen.push(error.name, stop.active) }
         stop.next(undefined); source.next(6);
         new Observable(() => seen.push('unexpected')).takeUntil(Observable.from([0]))
             .subscribe({complete: () => seen.push('immediate')});
         console.log(seen.join())");
    assert_eq!(log, "map,5,TypeError,true,stop,source,end,immediate");
}

#[test]
fn promise_consumers_short_circuit_and_preserve_indices_and_undefined() {
    let log = run("const source = Observable.from([2, 5, 7]), empty = Observable.from([]);
         const seen = [];
         Promise.all([
             source.toArray().then(a => a.join(':')),
             source.first(), source.last(),
             source.find((x,i) => i === 1), source.some(x => x > 4), source.every(x => x < 7),
             source.reduce((a, x, i) => a + x + i), source.reduce((a, x, i) => a + x + i, 0),
             source.forEach((x,i) => seen.push(x + i)).then(() => seen.join(':')),
             empty.reduce(() => 1, undefined).then(x => x === undefined),
             empty.first().catch(e => e.name), empty.last().catch(e => e.name),
             empty.reduce(() => 1).catch(e => e instanceof TypeError),
             source.forEach(() => { throw 'visitor' }).catch(e => e),
             source.some(0).catch(e => e.name)
         ]).then(values => console.log(values.join()))");
    assert_eq!(log, "2:5:7,2,7,5,true,false,17,17,2:6:9,true,RangeError,RangeError,true,visitor,TypeError");
}

#[test]
fn consumers_abort_independently_even_inside_a_predicate() {
    let log = run("const a = new AbortController(), b = new AbortController(), seen = []; let source;
         const stream = new Observable(s => { source = s; s.addTeardown(() => seen.push(s.signal.reason)) });
         const one = stream.find(x => { a.abort('predicate'); return true }, a);
         const all = stream.toArray(b);
         source.next(1); seen.push(source.active); b.abort('last');
         const late = stream.first({signal: AbortSignal.abort('early')});
         Promise.all([one, all, late].map(p => p.catch(e => e)))
             .then(reasons => console.log(seen.join(), reasons.join()))");
    assert_eq!(log, "true,last predicate,last,early");
}

#[test]
fn early_consumers_follow_other_signal_dependents_in_creation_order() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const ctrl = new AbortController(), seen = [];
         function watch(name) {
             new Observable(s => s.addTeardown(() => seen.push(name))).first(ctrl).catch(() => {});
         }
         watch('first');
         const between = AbortSignal.any([ctrl.signal]);
         between.onabort = () => seen.push('between');
         watch('last');
         ctrl.signal.onabort = () => seen.push('source');
         ctrl.abort('done');
         console.log(seen.join());",
    );
    assert_eq!(log, "source,first,between,last");
}

#[test]
fn early_settlement_releases_the_consumer_while_the_caller_keeps_its_signal() {
    let mut page = Page::new("", &[]);
    let log = page.run(
        "const ctrl = new AbortController();
         (() => {
             const predicate = () => true;
             globalThis.weakPredicate = new WeakRef(predicate);
             const stream = new Observable(s => {
                 globalThis.weakSink = new WeakRef(s);
                 s.next(1);
             });
             stream.some(predicate, ctrl).then(v => console.log(v));
         })();",
    );
    assert_eq!(log, "true");
    page.vm.collect_garbage();
    assert_eq!(
        page.run("console.log(ctrl.signal.aborted, weakPredicate.deref(), weakSink.deref())"),
        "false undefined undefined"
    );
}

#[test]
fn for_each_rejection_runs_between_outer_and_inner_abort_jobs() {
    STRESS.set(7);
    let mut page = Page::new("", &[]);
    let setup = "const seen = [], ctrl = new AbortController(), reason = {}; let sink;
         const stream = new Observable(s => {
             sink = s;
             s.signal.onabort = () => {
                 seen.push('inner', s.signal.reason === reason);
                 queueMicrotask(() => seen.push('inner job'));
             };
             s.addTeardown(() => seen.push('cleanup'));
         });
         const iterator = Array.prototype[Symbol.iterator];
         AbortSignal.any = () => { throw 'overridden any' };
         Array.prototype[Symbol.iterator] = () => { throw 'overridden iterator' };
         stream.forEach(() => {}, ctrl).catch(e => seen.push(e === reason ? 'rejected' : 'wrong'));
         Array.prototype[Symbol.iterator] = iterator;
         ctrl.signal.addEventListener('abort', e => {
             e.stopImmediatePropagation();
             seen.push('outer', sink.active);
             queueMicrotask(() => seen.push('outer job'));
         })";
    assert_eq!(page.run(setup), "");
    page.vm.collect_garbage();
    assert_eq!(page.run("ctrl.abort(reason); seen.push(sink.active)"), "");
    assert_eq!(page.eval("seen.join()"), "outer,true,inner,true,cleanup,false,outer job,rejected,inner job");
}

#[test]
fn consumer_settlement_precedes_jobs_from_producer_teardown() {
    let log = run("const seen = [], ctrl = new AbortController(); let sink;
         const stream = new Observable(s => {
             sink = s;
             s.addTeardown(() => queueMicrotask(() => seen.push('cleanup')));
         });
         stream.forEach(() => { throw 'visitor' }).catch(e => seen.push(e));
         sink.next(1);
         seen.push(sink.active);
         stream.first().then(v => seen.push(v));
         sink.next(2);
         seen.push(sink.active);
         ctrl.signal.onabort = () => queueMicrotask(() => seen.push('outer'));
         stream.toArray(ctrl).catch(e => seen.push(e));
         ctrl.abort('cancel');
         seen.push(sink.active);
         queueMicrotask(() => console.log(seen.join()))");
    assert_eq!(log, "false,false,false,visitor,cleanup,2,cleanup,cancel,cleanup,outer");
}

#[test]
fn resolving_a_first_value_can_abort_another_consumer_on_the_same_signal() {
    let log = run("const ctrl = new AbortController(), seen = []; let sink;
         const stream = new Observable(s => {
             sink = s;
             s.addTeardown(() => seen.push('cleanup'));
         });
         const first = stream.first(ctrl);
         const each = stream.forEach(() => seen.push('unexpected'), ctrl).catch(e => e);
         sink.next({
             get then() {
                 seen.push(sink.active);
                 ctrl.abort('stop');
                 seen.push(sink.active);
                 return resolve => resolve(9);
             }
         });
         Promise.all([first, each]).then(a => console.log(seen.join(), a.join()))");
    assert_eq!(log, "true,cleanup,false 9,stop");
}

#[test]
fn from_requires_an_object_before_probing_iterator_methods() {
    let log = run("const seen = [];
         Object.defineProperty(String.prototype, Symbol.asyncIterator, {
             get() { seen.push('probe') }
         });
         for (const v of ['abc', 1, true, null, undefined, Symbol()]) {
             try { Observable.from(v) } catch (e) { seen.push(e.name) }
         }
         Observable.from(new String('ab')).subscribe(v => seen.push(v));
         Observable.from([1]).flatMap(() => 'abc').subscribe({error: e => seen.push(e.name)});
         console.log(seen.join())");
    assert_eq!(log, "TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,probe,a,b,TypeError");
}

#[test]
fn async_iterator_factory_errors_are_synchronous_but_next_errors_are_jobs() {
    let log = run("const seen = [], observer = {error: e => seen.push(e)};
         Observable.from({[Symbol.asyncIterator]() { throw 'factory' }}).subscribe(observer);
         Observable.from({[Symbol.asyncIterator]() {
             return {get next() { throw 'getter' }};
         }}).subscribe(observer);
         Observable.from({[Symbol.asyncIterator]() {
             return {next() { throw 'call' }};
         }}).subscribe(observer);
         Observable.from({[Symbol.iterator]() {
             return {get next() { throw 'sync' }};
         }}).subscribe(observer);
         seen.push('subscribed');
         queueMicrotask(() => console.log(seen.join()))");
    assert_eq!(log, "factory,sync,subscribed,getter,call");
}

#[test]
fn a_missing_async_method_falls_back_to_awaiting_sync_iterator_values() {
    let log = run("const seen = []; let probes = 0;
         const input = {
             get [Symbol.asyncIterator]() {
                 seen.push('probe');
                 return probes++ ? null : () => { throw 'stale' };
             },
             [Symbol.iterator]() {
                 seen.push(this === input);
                 return [Promise.resolve('a'), {then(resolve) { resolve('b') }}][Symbol.iterator]();
             }
         };
         Observable.from(input).subscribe({
             next(v) { seen.push(v); queueMicrotask(() => seen.push('tick')) },
             complete() { console.log(seen.join()) }
         });
         seen.push('subscribed')");
    assert_eq!(log, "probe,probe,true,subscribed,a,tick,b,tick");
}

#[test]
fn abort_during_acquisition_finishes_validation_without_pulling_or_closing() {
    let log = run("const seen = [];
         addEventListener('error', e => { seen.push(e.error.name); e.preventDefault() });
         for (const key of [Symbol.iterator, Symbol.asyncIterator]) {
             for (const valid of [true, false]) {
                 const ctrl = new AbortController(); let first = true;
                 const source = Observable.from({
                     get [key]() {
                         if (first) { first = false; return () => {} }
                         ctrl.abort();
                         if (!valid) return null;
                         return () => {
                             seen.push('factory');
                             return {
                                 next() { seen.push('pull'); return {done:true} },
                                 return() { seen.push('close'); return {} }
                             };
                         };
                     }
                 });
                 source.subscribe({error: () => seen.push('observer')}, ctrl);
             }
         }
         console.log(seen.join())");
    assert_eq!(log, "factory,TypeError,factory,TypeError");
}

#[test]
fn sync_iterator_close_reports_errors_during_abort() {
    let log = run("const seen = [], failure = new Error('failure');
         addEventListener('error', e => {
             seen.push(e.error === failure ? 'original' : e.error.name);
             e.preventDefault();
         });
         for (const mode of ['missing', 'invalid', 'throw']) {
             const ctrl = new AbortController();
             const iterator = {
                 [Symbol.iterator]() { return this },
                 next() { return {value: 1, done: ctrl.signal.aborted} }
             };
             if (mode !== 'missing') iterator.return = function() {
                 seen.push(arguments.length);
                 if (mode === 'throw') throw failure;
                 return 0;
             };
             ctrl.signal.onabort = () => seen.push('abort');
             Observable.from(iterator).subscribe(() => ctrl.abort(), ctrl);
         }
         console.log(seen.join())");
    assert_eq!(log, "abort,0,TypeError,abort,0,original,abort");
}

#[test]
fn async_iterator_close_errors_are_promise_rejections() {
    STRESS.set(7);
    let mut page = Page::new("", &[]);
    let setup = "const seen = [], rejections = [];
         addEventListener('error', e => { e.preventDefault(); seen.push('synchronous error') });
         addEventListener('unhandledrejection', e => {
             e.preventDefault();
             rejections.push(e.reason instanceof TypeError ? 'invalid' : e.reason);
         });
         for (const mode of ['get', 'call', 'reject', 'nonobject', 'ok']) {
             const ctrl = new AbortController();
             const iterator = {
                 [Symbol.asyncIterator]() { return this },
                 next() { return new Promise(() => {}) },
                 get return() {
                     if (mode === 'get') throw 'getter';
                     return function(reason) {
                         seen.push(reason);
                         if (mode === 'call') throw 'method';
                         if (mode === 'reject') return Promise.reject('rejected');
                         return Promise.resolve(mode === 'ok' ? {} : undefined);
                     };
                 }
             };
             Observable.from(iterator).subscribe({}, ctrl);
             ctrl.abort(mode);
         }";
    assert_eq!(page.run(setup), "");
    assert_eq!(page.eval("seen.join()"), "call,reject,nonobject,ok");
    assert_eq!(page.eval("rejections.sort().join()"), "getter,invalid,method,rejected");
}

#[test]
fn promises_and_async_iterators_deliver_through_jobs_and_stop_pulling() {
    STRESS.set(7);
    let log = run("const seen = [];
         const iterable = {
             [Symbol.iterator]() { throw 'wrong protocol' },
             [Symbol.asyncIterator]() { return this },
             next() { seen.push('pull'); return Promise.resolve({value:9, done:false}) },
             return() { seen.push('close'); return Promise.resolve({done:true}) }
         };
         Promise.all([
             Observable.from(iterable).take(1).toArray().then(a => a.join()),
             Observable.from(Promise.resolve(3)).last(),
             Observable.from(Promise.reject('bad')).first().catch(e => e),
             Observable.from({[Symbol.iterator]() { return {next() { throw 'step' }} }})
                 .toArray().catch(e => e)
         ]).then(values => console.log(seen.join(), values.join()));
         seen.push('sync')");
    assert_eq!(log, "pull,sync,close 9,3,bad,step");
}

#[test]
fn abort_while_waiting_for_next_closes_the_iterator_only_once() {
    let mut page = Page::new("", &[]);
    let setup = "const seen = [], pending = [];
         addEventListener('error', e => { seen.push('reported ' + e.error); e.preventDefault() });
         const source = Observable.from({
             [Symbol.asyncIterator]() { return this },
             next() { seen.push('pull'); return new Promise((resolve, reject) => {
                 pending.push({resolve, reject});
             }) },
             return() { seen.push('close'); return Promise.resolve({done:true}) }
         });
         function start() {
             const ctrl = new AbortController();
             source.subscribe({next: v => seen.push(v), complete: () => seen.push('end')}, ctrl);
             return ctrl;
         }
         const ctrl = start()";
    assert_eq!(page.run(setup), "");
    page.vm.collect_garbage();
    assert_eq!(page.run("ctrl.abort(); start().abort(); start().abort()"), "");
    page.vm.collect_garbage();
    let finish = "pending[0].resolve({
             get done() { seen.push('done'); return true },
             get value() { throw 'already done' }
         });
         pending[1].resolve({
             get done() { seen.push('more'); return false },
             get value() { seen.push('value'); return 'late' }
         });
         pending[2].reject('failed')";
    assert_eq!(page.run(finish), "");
    assert_eq!(page.eval("seen.join()"), "pull,close,pull,close,pull,close,done,more,value,reported failed");
}

#[test]
fn inspect_distinguishes_cancellation_from_natural_completion_and_failure() {
    let log = run("const seen = [], ctrl = new AbortController();
         const inspector = {
             subscribe() { seen.push('start') },
             next(x) { seen.push('saw' + x) },
             complete() { seen.push('end') },
             abort(reason) { seen.push(reason) },
             error(reason) { seen.push(reason); throw 'replacement' }
         };
         Observable.from([1]).inspect(inspector).subscribe({
             next: v => seen.push(v), complete: () => seen.push('done')
         });
         new Observable(s => s.error('original')).inspect(inspector).subscribe({error:e => seen.push(e)});
         new Observable(() => {}).inspect(inspector).subscribe({}, ctrl);
         ctrl.abort('cancel');
         Observable.from([1, 2]).inspect(() => { throw 'observer' })
             .subscribe({next: x => seen.push(x), error: e => seen.push(e)});
         console.log(seen.join())");
    assert_eq!(log, "start,saw1,1,end,done,start,original,replacement,start,cancel,observer");
}

#[test]
fn catch_subscribes_to_the_replacement_once_and_propagates_its_failures() {
    let log = run("const original = new Observable(s => { s.next(1); s.error('failed') });
         const one = original.catch(e => [e, 3]).toArray().then(a => a.join(':'));
         const two = original.catch(() => Promise.reject('second')).last().catch(e => e);
         const three = original.catch(() => ({})).last().catch(e => e.name);
         const four = original.catch(() => { throw 'callback' }).last().catch(e => e);
         Promise.all([one,two,three,four]).then(a => console.log(a.join()))");
    assert_eq!(log, "1:failed:3,second,TypeError,callback");
}

#[test]
fn flat_map_waits_for_each_inner_and_drains_queued_values_without_recursion() {
    let mut page = Page::new("", &[]);
    let setup = "let first, count = 0, last = '';
         const waiting = new Observable(s => first = s);
         const source = new Observable(s => {
             for (let i = 0; i < 1500; ++i) s.next({n:i});
             s.complete();
         });
         source.flatMap((v,i) => i ? [v.n + ':' + i] : waiting).subscribe({
             next(x) { count++; last = x }, complete() { console.log(count, last) }
         });
         console.log(count, first.active)";
    assert_eq!(page.run(setup), "0 true");
    page.vm.collect_garbage();
    assert_eq!(page.run("first.next('first'); first.complete()"), "1500 1499:1499");
}

#[test]
fn switch_map_handles_reentrant_replacement_and_waits_for_the_latest_inner() {
    STRESS.set(7);
    let log = run("let outer, inner;
         const seen = [], source = new Observable(s => outer = s);
         source.switchMap(x => new Observable(s => {
             inner = s; s.next(x);
             s.addTeardown(() => {
                 seen.push('stop' + x);
                 if (x === 1) outer.next(3);
             });
         })).subscribe({next: x => seen.push(x), complete: () => seen.push('done')});
         outer.next(1);
         const old = inner;
         outer.next(2); old.next(4); outer.complete();
         seen.push(inner.active);
         inner.next(5); inner.complete();
         console.log(seen.join())");
    assert_eq!(log, "1,stop1,3,true,5,stop3,done");
}

#[test]
fn cancelling_a_nested_stream_releases_both_sources_and_skips_the_queue() {
    let log = run("for (const method of ['flatMap', 'switchMap']) {
             const ctrl = new AbortController(), seen = []; let outer, inner;
             const source = new Observable(s => outer = s);
             source[method](x => {
                 seen.push(x);
                 return new Observable(s => inner = s);
             }).subscribe({}, ctrl);
             outer.next(1); outer.next(2);
             ctrl.abort('stop');
             console.log(seen.join(), outer.active, inner.active, inner.signal.reason);
         }");
    assert_eq!(log, "1 false false stop\n1,2 false false stop");
}
