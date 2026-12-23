//! `Temporal`, where it meets the rest of the engine, and examples of what it is for.

mod common;

use common::{check, new_vm, run_in};
use spook_js::{Flags, Limits, NoHooks, Vm};

#[test]
fn dates_have_arithmetic() {
    check(&[
        ("Temporal.PlainDate.from('2024-01-31').add({ months: 1 }).toString()", "2024-02-29"),
        (
            "Temporal.PlainDate.from('2024-02-29').until('2026-12-23', { largestUnit: 'year' }).toString()",
            "P2Y9M24D",
        ),
        ("Temporal.PlainYearMonth.from('2024-02').daysInMonth", "29"),
        ("Temporal.PlainTime.from('23:30').add('PT45M').toString()", "00:15:00"),
        ("Temporal.Duration.from('PT130M').round({ largestUnit: 'hour' }).toString()", "PT2H10M"),
        ("Temporal.PlainDate.from('2024-10-03[u-ca=hebrew]').monthCode", "M01"),
        ("try { Temporal.PlainDate.from('2024-02-30') } catch (e) { e.name }", "RangeError"),
        ("try { Temporal.Now.instant() < 1 } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn days_follow_the_clocks_of_their_zone() {
    check(&[
        // The clocks skip an hour on this day.
        (
            "const day = Temporal.ZonedDateTime.from('2026-03-29[Europe/Vienna]');
             [day.hoursInDay, day.add({ hours: 24 }).hour, day.add({ days: 1 }).hour].join()",
            "23,1,0",
        ),
        (
            "Temporal.ZonedDateTime.from('2026-01-01[Europe/Vienna]').getTimeZoneTransition('next').toString()",
            "2026-03-29T03:00:00+02:00[Europe/Vienna]",
        ),
        ("Temporal.ZonedDateTime.from('2026-01-01[UTC]').getTimeZoneTransition('next')", "null"),
    ]);
}

#[test]
fn objects_are_written_in_words() {
    check(&[
        ("Temporal.PlainDate.from('2024-05-06').toLocaleString('de', { dateStyle: 'long' })", "6. Mai 2024"),
        (
            "new Intl.DateTimeFormat('en').format(Temporal.PlainMonthDay.from({ monthCode: 'M05', day: 6, calendar: 'gregory' }))",
            "5/6",
        ),
        (
            "Temporal.Duration.from('P1Y2DT3H').toLocaleString('en', { style: 'long' })",
            "1 year, 2 days, 3 hours",
        ),
        ("new Temporal.ZonedDateTime(0n, '+00:00').toLocaleString('en')", "1/1/1970, 12:00:00 AM GMT"),
    ]);
}

#[test]
fn it_is_made_when_it_is_needed() {
    check(&[
        ("Object.getOwnPropertyNames(globalThis).includes('Temporal')", "true"),
        ("Object.getOwnPropertyDescriptor(globalThis, 'Temporal').value === Temporal", "true"),
        ("delete globalThis.Temporal; typeof Temporal", "undefined"),
        ("Temporal = 1; [Temporal, new Date(5).toTemporalInstant()].join()", "1,1970-01-01T00:00:00.005Z"),
    ]);
}

#[test]
fn realms_have_their_own() {
    let mut vm = new_vm();
    let inner = vm.create_realm();
    let global = vm.in_realm(inner, |vm| vm.global());
    let outer = vm.global();
    let key = vm.key("inner");
    vm.define_value(outer, key, global.into(), Flags::ALL);
    // The default prototype is that of the realm of the constructor, which has not used `Temporal` yet.
    let source = "const target = new inner.Function();
        target.prototype = null;
        const made = Reflect.construct(Temporal.Instant, [5n], target);
        [made instanceof inner.Temporal.Instant, made instanceof Temporal.Instant].join()";
    assert_eq!(run_in(&mut vm, source), "true,false");
}

#[test]
fn it_survives_garbage_collection() {
    let mut vm = Vm::new(Box::new(NoHooks), Limits { stress_gc: 1, ..Limits::default() });
    let source = "let date = Temporal.PlainDate.from({ year: 2024, month: 1, day: 1 });
        for (let i = 0; i < 50; i++) date = date.with({ day: 1 }).add({ months: 1 });
        date.toString()";
    assert_eq!(run_in(&mut vm, source), "2028-03-01");
}
