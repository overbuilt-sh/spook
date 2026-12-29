//! Tasks, promise jobs and timers share the page's event loop.

use spook_engine::Page;
use std::time::Duration;

#[track_caller]
fn check(script: &str, expected: &str) {
    let mut page = Page::new(320.0, 200.0);
    page.load_html(
        &format!(
            "<!doctype html><script>
            (async () => {{ {script} }})().then(
                result => document.title = result.join(','),
                error => document.title = 'error: ' + error);
            </script>"
        ),
        None,
    );
    page.run_until(Duration::from_secs(5), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), expected);
}

#[test]
fn priorities_are_live_but_an_explicit_priority_wins() {
    check(
        r#"
        const log = [];
        const controller = new TaskController({priority: 'background'});
        const signal = TaskSignal.any([], {priority: controller.signal});
        signal.onprioritychange = event => {
            log.push(event.previousPriority, signal.priority);
            try { controller.setPriority('background'); } catch (e) { log.push(e.name); }
        };
        const tasks = [
            scheduler.postTask(() => log.push('fixed'), {signal, priority: 'background'}),
            scheduler.postTask(() => log.push('normal')),
            scheduler.postTask(() => log.push('promoted'), {signal}),
        ];
        controller.setPriority('user-blocking');
        controller.setPriority('user-blocking');
        log.push('sync');
        queueMicrotask(() => log.push('microtask'));
        await Promise.all(tasks);
        return log;
        "#,
        "background,user-blocking,NotAllowedError,sync,microtask,promoted,normal,fixed",
    );
}

#[test]
fn aborts_cancel_pending_work_and_preserve_the_reason() {
    check(
        r#"
        const log = [];
        const controller = new AbortController();
        const signal = TaskSignal.any([controller.signal]);
        const reason = {};
        const later = scheduler.postTask(() => log.push('unexpected'), {signal, delay: 10000});
        const result = await scheduler.postTask(async () => {
            await Promise.resolve();
            controller.abort(reason);
            try { await scheduler.yield(); } catch (e) { log.push(e === reason); }
            return Promise.resolve(42);
        }, {signal});
        log.push(result);
        try { await later; } catch (e) { log.push(e === reason); }
        try { await scheduler.postTask(() => {}, {signal}); } catch (e) { log.push(e === reason); }
        try { await scheduler.postTask(() => { throw reason; }); } catch (e) { log.push(e === reason); }
        return log;
        "#,
        "true,42,true,true,true",
    );
}

#[test]
fn aborting_in_the_callback_rejects_before_later_microtasks() {
    check(
        r#"
        const log = [];
        const controller = new TaskController();
        const task = scheduler.postTask(() => {
            controller.abort('stopped');
            queueMicrotask(() => log.push('next'));
            return {get then() { log.push('unexpected') }};
        }, {signal: controller.signal});
        await task.catch(reason => log.push(reason));
        return log;
        "#,
        "stopped,next",
    );
}

#[test]
fn a_removed_frame_cannot_start_new_tasks_or_resume_queued_ones() {
    check(
        r#"
        const log = [];
        const frame = document.createElement('iframe');
        document.documentElement.append(frame);
        const other = frame.contentWindow.scheduler;
        const Exception = frame.contentWindow.DOMException;
        const controller = new AbortController();
        const signal = controller.signal;
        other.postTask(() => log.push('unexpected'), {signal, delay: Number.MAX_SAFE_INTEGER})
            .catch(() => log.push('unexpected abort'));
        other.yield().then(() => log.push('unexpected continuation'));
        frame.remove();
        controller.abort();
        for (const p of [other.yield(), other.postTask(() => {})]) {
            try { await p; } catch (e) { log.push(e.name, e instanceof Exception); }
        }
        await scheduler.postTask(() => log.push('end'), {priority: 'background'});
        return log;
        "#,
        "NotSupportedError,true,NotSupportedError,true,end",
    );
}

#[test]
fn microtasks_inherit_the_registration_context_across_timers() {
    check(
        r#"
        const log = [];
        const controller = new TaskController({priority: 'user-blocking'});
        const p = Promise.withResolvers();
        const normal = p.promise.then(async () => {
            await scheduler.yield();
            log.push('normal');
        });
        await scheduler.postTask(async () => {
            await new Promise(resolve => setTimeout(resolve));
            p.resolve();
            const peer = scheduler.postTask(() => log.push('peer'), {priority: 'user-blocking'});
            await scheduler.yield();
            log.push('continuation');
            controller.setPriority('background');
            await scheduler.yield();
            log.push('background');
            await peer;
        }, {signal: controller.signal});
        await normal;
        return log;
        "#,
        "continuation,peer,normal,background",
    );
}

#[test]
fn bad_options_reject_and_priority_change_events_validate_the_initializer() {
    check(
        r#"
        const log = [];
        for (const options of [{priority: 'bad'}, {delay: -1}, {delay: Infinity}, {signal: {}}]) {
            const promise = scheduler.postTask(() => log.push('unexpected'), options);
            try { await promise; } catch (e) { log.push(e.name); }
        }
        try { new TaskPriorityChangeEvent('prioritychange', {}); } catch (e) { log.push(e.name); }
        const event = new TaskPriorityChangeEvent('prioritychange', {previousPriority: 'background'});
        log.push(event.previousPriority, event.isTrusted);
        return log;
        "#,
        "TypeError,TypeError,TypeError,TypeError,TypeError,background,false",
    );
}
