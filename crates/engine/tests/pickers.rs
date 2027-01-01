//! What hosts have the user choose for controls, and tell about them.

use spook_engine::{Key, Modifiers, Page, PickerKind};
use std::time::Duration;

const NONE: Modifiers = Modifiers { shift: false, control: false, alt: false, meta: false };

fn page(html: &str) -> Page {
    let mut page = Page::new(200.0, 100.0);
    page.load_html(&format!("<!DOCTYPE html><style>*{{margin:0}}</style>{html}"), None);
    page.wait();
    page.evaluate(
        "said = []; for (const kind of ['input', 'change']) addEventListener(kind, e => said.push(kind[0]))",
    )
    .unwrap();
    page
}

#[test]
fn hosts_choose_dates_and_colors() {
    let mut page = page(
        "<input id=d type=date min=2026-01-01 max=nonsense required style='display:block;width:150px;height:20px'>\
         <input id=c type=color value=#00ff00 style='display:block;width:40px;height:20px'>",
    );
    page.mouse_pressed(155.0, 10.0, 0, NONE);
    page.mouse_released(155.0, 10.0, 0, NONE);
    let request = page.picker_request().unwrap();
    assert_eq!((request.picker.kind, request.picker.value.as_str()), (PickerKind::Date, ""));
    assert_eq!((request.picker.limits, request.picker.can_clear), ([Some("2026-01-01".into()), None], false));
    page.give_value("2026-05-01", true);
    assert_eq!(page.evaluate("d.value + said").unwrap(), "2026-05-01i,c");
    page.give_value("2026-05-02", true);
    assert_eq!(page.evaluate("said = [], d.value").unwrap(), "2026-05-01");
    let y = page.evaluate("c.offsetTop + 10").unwrap().parse().unwrap();
    page.mouse_pressed(20.0, y, 0, NONE);
    page.mouse_released(20.0, y, 0, NONE);
    assert_eq!(page.picker_request().unwrap().picker.value, "#00ff00");
    page.give_value("#0000ff", false);
    page.give_value("#ff0000", false);
    page.give_value("#ff0000", true);
    assert_eq!(page.evaluate("c.value + said").unwrap(), "#ff0000i,i,c");
    assert!(page.picker_request().is_none());
}

#[test]
fn messages_tell_what_is_wrong() {
    let mut page =
        page("<form><input id=a type=email value=x><input id=b required><button id=c>Send</button></form>");
    let mut run = |script: &str| page.evaluate(script).unwrap_or_else(|error| error);
    assert_eq!(run("c.click(); document.activeElement.id"), "a");
    let problem = page.problem().expect("something is wrong");
    assert!(problem.message.contains("right kind"), "{}", problem.message);
    assert!(problem.area[2] > 0);
    assert_eq!(page.problem(), None);
    // Scripts can take care of it themselves.
    let mut run = |script: &str| page.evaluate(script).unwrap_or_else(|error| error);
    assert_eq!(
        run("a.oninvalid = b.oninvalid = e => e.preventDefault(); String(a.form.reportValidity())"),
        "false"
    );
    assert_eq!(page.problem(), None);
}

#[test]
fn fields_suggest_what_their_list_has() {
    let mut page = page(
        "<input id=i list=l style='width:150px;height:30px'><datalist id=l><option value=Paris><option value=London>\
         <option value=par label='A stroke'><option value=Rome disabled><option></datalist>",
    );
    let offers = |page: &mut Page| {
        let picker = page.picker_request()?.picker;
        assert_eq!(picker.kind, PickerKind::Text);
        Some(picker.offers.into_iter().map(|offer| offer.value).collect::<Vec<_>>().join(","))
    };
    page.click(20.0, 15.0);
    assert_eq!(offers(&mut page).as_deref(), Some("Paris,London,par"));
    let press = |page: &mut Page, key: &str| {
        page.key_pressed(&Key { key: key.into(), modifiers: NONE, ..Key::default() });
    };
    press(&mut page, "p");
    assert_eq!(offers(&mut page).as_deref(), Some("Paris,par"));
    press(&mut page, "a");
    assert_eq!(offers(&mut page), None);
    // What the page adds later.
    let later = "l.append(new Option('Panama'));
        requestAnimationFrame(() => requestAnimationFrame(() => document.title = 'later'))";
    page.evaluate(later).unwrap();
    page.run_until(Duration::from_secs(5), &mut |page| page.title() == "later");
    assert_eq!(offers(&mut page).as_deref(), Some("Paris,par,Panama"));
    page.evaluate("said = []").unwrap();
    page.give_value("Paris", true);
    assert_eq!(page.evaluate("i.value + said.join('')").unwrap(), "Parisic");
    page.evaluate("i.blur()").unwrap();
    assert_eq!(page.evaluate("said.join('')").unwrap(), "ic");
    // Nothing fits, so the list goes.
    page.evaluate("i.value = ''; i.focus()").unwrap();
    press(&mut page, "p");
    assert_eq!(offers(&mut page).as_deref(), Some("Paris,par,Panama"));
    press(&mut page, "x");
    assert_eq!(offers(&mut page).as_deref(), Some(""));
    // Without a list nothing is asked.
    page.evaluate("i.removeAttribute('list')").unwrap();
    press(&mut page, "Backspace");
    assert_eq!(offers(&mut page), None);
}
