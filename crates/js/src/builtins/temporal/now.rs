//! `Temporal.Now`

use super::*;
use crate::intl::zone::Zone;

pub fn set_up(vm: &mut Vm, temporal: ObjectId) {
    let now = vm.new_prototype();
    vm.tag(now, "Temporal.Now");
    let key = vm.heap.intern(&JsString::from("Now"));
    vm.heap.put(temporal, key, now.into(), Flags::HIDDEN);
    vm.methods(
        now,
        &[
            ("instant", 0, |vm, _| {
                let time = time(vm);
                Ok(create(vm, Object::Instant(time)))
            }),
            ("plainDateISO", 0, |vm, call| {
                let date = zoned(vm, call)?.local().date;
                Ok(create(vm, Object::PlainDate(date, Calendar::Iso)))
            }),
            ("plainDateTimeISO", 0, |vm, call| {
                let shown = zoned(vm, call)?.local();
                Ok(create(vm, Object::PlainDateTime(shown, Calendar::Iso)))
            }),
            ("plainTimeISO", 0, |vm, call| {
                let time = zoned(vm, call)?.local().time;
                Ok(create(vm, Object::PlainTime(time)))
            }),
            ("timeZoneId", 0, |vm, _| {
                let zone = intl::local_zone(vm).identifier();
                Ok(vm.new_string(&zone))
            }),
            ("zonedDateTimeISO", 0, |vm, call| {
                let zoned = zoned(vm, call)?;
                Ok(create(vm, Object::ZonedDateTime(zoned)))
            }),
        ],
    );
}

/// The time now in nanoseconds, as exact as the host tells it.
fn time(vm: &mut Vm) -> i128 {
    let time = vm.hooks.now();
    let part = ((time - time.floor()) * 1_000_000.0) as i128;
    check_instant(time.floor() as i128 * 1_000_000 + part).unwrap_or(0)
}

fn zoned(vm: &mut Vm, call: &Call) -> JsResult<ZonedDateTime> {
    let zone = match call.arg(vm, 0) {
        Value::Undefined => Zone::clone(&intl::local_zone(vm)),
        value => fields::to_zone(vm, value)?,
    };
    Ok(ZonedDateTime { time: time(vm), zone, calendar: Calendar::Iso })
}
