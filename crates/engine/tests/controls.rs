//! Form controls that are used with the mouse and the keyboard.

use spook_engine::{Key, Modifiers, Page, PickerKind};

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

fn pixel(page: &mut Page, x: usize, y: usize) -> [u8; 4] {
    let mut pixels = vec![0; 200 * 100 * 4];
    assert!(page.render(&mut pixels, 200, 100, 1.0));
    pixels[(y * 200 + x) * 4..][..4].try_into().unwrap()
}

fn press(page: &mut Page, name: &str) {
    let key = Key { key: name.into(), ..Key::default() };
    page.key_pressed(&key);
    page.key_released(&key);
}

#[test]
fn sliders_follow_the_mouse() {
    let mut page = page("<input type=range id=r style='display:block;width:116px;height:20px' value=0>");
    assert_eq!(pixel(&mut page, 8, 10), [0, 117, 255, 255]);
    page.mouse_pressed(58.0, 10.0, 0, NONE);
    assert_eq!(page.evaluate("r.value + said").unwrap(), "50i");
    assert_eq!(pixel(&mut page, 58, 10), [0, 117, 255, 255]);
    // It goes on outside of the slider, up to its end.
    page.mouse_moved(83.0, 60.0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "75");
    page.mouse_moved(190.0, 60.0, NONE);
    page.mouse_released(190.0, 60.0, 0, NONE);
    assert_eq!(page.evaluate("r.value + said").unwrap(), "100i,i,i,c");
    page.mouse_moved(20.0, 10.0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "100");
    // Its handle stays below the mouse where it was taken.
    page.mouse_pressed(104.0, 10.0, 0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "100");
    page.mouse_moved(94.0, 10.0, NONE);
    page.mouse_released(94.0, 10.0, 0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "90");
}

#[test]
fn sliders_follow_keys() {
    let mut page =
        page("<input type=range id=r min=10 max=30 step=5 value=20><input type=range id=any step=any>");
    page.evaluate("r.focus()").unwrap();
    for (key, value) in
        [("ArrowRight", "25"), ("ArrowUp", "30"), ("ArrowUp", "30"), ("Home", "10"), ("End", "30")]
    {
        press(&mut page, key);
        assert_eq!(page.evaluate("r.value").unwrap(), value, "after {key}");
    }
    assert_eq!(page.evaluate("said.join('')").unwrap(), "icicicic");
    page.evaluate("any.focus()").unwrap();
    press(&mut page, "ArrowLeft");
    press(&mut page, "PageUp");
    assert_eq!(page.evaluate("any.value").unwrap(), "59");
}

#[test]
fn numbers_are_counted_with_keys() {
    let mut page = page("<input type=number id=n max=3 value=1><input id=t value=1>");
    page.evaluate("n.focus()").unwrap();
    press(&mut page, "ArrowUp");
    press(&mut page, "ArrowUp");
    press(&mut page, "ArrowUp");
    assert_eq!(page.evaluate("n.value + said").unwrap(), "3i,c,i,c");
    press(&mut page, "ArrowDown");
    page.evaluate("t.focus()").unwrap();
    press(&mut page, "ArrowUp");
    assert_eq!(page.evaluate("n.value + t.value + said.length").unwrap(), "216");
}

#[test]
fn gauges_and_colors_are_drawn() {
    let mut page = page(
        "<style>*{display:block!important}head *{display:none!important}</style>\
         <progress style='width:100px;height:20px' max=4 value=1>no</progress>\
         <meter style='width:100px;height:20px' low=.3 high=.7 optimum=1 value=.2>no</meter>\
         <input type=color value=#ff8000 style='width:100px;height:20px'>",
    );
    assert_eq!(pixel(&mut page, 15, 10), [0, 117, 255, 255]);
    assert_eq!(pixel(&mut page, 50, 10), [222, 222, 222, 255]);
    assert_eq!(pixel(&mut page, 10, 30), [216, 59, 1, 255]);
    assert_eq!(pixel(&mut page, 50, 50), [255, 128, 0, 255]);
}

#[test]
fn lists_show_as_many_options_as_they_say() {
    let mut page = page(
        "<style>select{font-size:10px;line-height:10px}</style>\
         <select id=s size=2><option>Ann<option>Bob<option disabled>Bea<option>Ben<option>Cy</select>\
         <select id=m multiple><option>a</select><select id=d><option>a<option selected>b</select>",
    );
    assert_eq!(page.evaluate("[s, m].map(e => e.offsetHeight) + ''").unwrap(), "22,42");
    page.evaluate("s.focus()").unwrap();
    let mut chosen = |key: &str| {
        press(&mut page, key);
        page.evaluate("document.activeElement.value + (s.scrollTop > 0)").unwrap()
    };
    assert_eq!(chosen("b"), "Bobfalse");
    assert_eq!(chosen("b"), "Bentrue");
    assert_eq!(chosen("End"), "Cytrue");
    assert_eq!(chosen("Home"), "Annfalse");
    assert_eq!(page.evaluate("said.length").unwrap(), "8");
    // Nothing changes at the end.
    press(&mut page, "ArrowUp");
    assert_eq!(page.evaluate("said.length").unwrap(), "8");
}

#[test]
fn buttons_for_files_can_be_styled() {
    let mut page = page(
        "<style>::file-selector-button{width:50px;height:20px;background:red;border:0;border-radius:0;font-size:1px}</style>\
         <input type=file style='display:block'>",
    );
    assert_eq!(pixel(&mut page, 2, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 48, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 52, 10), [255; 4]);
}

#[test]
fn sliders_grow_with_zoom() {
    let mut page = page("<input id=r type=range style='display:block;width:116px;zoom:2'>");
    // The handle is 32 pixels long now, so its middle can be from 16 to 216.
    page.mouse_pressed(116.0, 16.0, 0, NONE);
    page.mouse_released(116.0, 16.0, 0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "50");
    page.mouse_pressed(166.0, 16.0, 0, NONE);
    page.mouse_released(166.0, 16.0, 0, NONE);
    assert_eq!(page.evaluate("r.value").unwrap(), "75");
}

#[test]
fn legends_are_in_the_border() {
    let mut page = page(
        "<style>fieldset{border:4px solid red;padding:0;margin:0;width:100px}legend{padding:0;width:20px;height:20px}\
         p{height:10px}</style><fieldset id=f><p id=p></p><legend id=l></legend></fieldset>",
    );
    let place = "[l, p, f].map(e => [e.offsetLeft, e.offsetTop, e.offsetWidth, e.offsetHeight]).join(' ')";
    assert_eq!(page.evaluate(place).unwrap(), "4,0,20,20 4,20,100,10 0,0,108,34");
    let (red, white) = ([255, 0, 0, 255], [255; 4]);
    // The border is as high as the middle of the legend, and not behind it.
    for (x, y, color) in
        [(2, 4, white), (2, 9, red), (12, 9, white), (26, 9, red), (60, 9, red), (60, 13, white)]
    {
        assert_eq!(pixel(&mut page, x, y), color, "{x} {y}");
    }
    let places =
        "['justify-self:right', 'justify-self:center', 'margin:0 auto', 'margin-left:9px', 'float:right']
        .map(style => (l.style = style, l.offsetLeft + ' ' + p.offsetTop)) + ''";
    assert_eq!(page.evaluate(places).unwrap(), "84 20,44 20,44 20,13 20,84 4");
    // The legend takes from a height that was given.
    page.evaluate("l.style = ''; f.style.height = '50px'; p.style.height = '100%'").unwrap();
    assert_eq!(page.evaluate(place).unwrap(), "4,0,20,20 4,20,100,34 0,0,108,58");
    page.evaluate("l.remove()").unwrap();
    assert_eq!(page.evaluate("p.offsetTop + ' ' + p.offsetHeight").unwrap(), "4 50");
}

#[test]
fn dates_are_typed_field_by_field() {
    let mut page = page("<input id=d type=date><input id=t type=time value=09:05>");
    page.evaluate("d.focus()").unwrap();
    for digit in ["1", "2", "2", "4"] {
        press(&mut page, digit);
    }
    // Not a date yet, which the page can tell.
    assert_eq!(page.evaluate("d.value + d.validity.badInput + said.length").unwrap(), "true0");
    for digit in ["2", "0", "2", "6"] {
        press(&mut page, digit);
    }
    assert_eq!(page.evaluate("d.value + d.validity.badInput").unwrap(), "2026-12-24false");
    press(&mut page, "ArrowUp");
    press(&mut page, "ArrowLeft");
    press(&mut page, "ArrowDown");
    assert_eq!(page.evaluate("d.value").unwrap(), "2027-12-23");
    // Tab goes through the fields, and then to the next control.
    press(&mut page, "Tab");
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "d");
    press(&mut page, "Tab");
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "t");
    press(&mut page, "Tab");
    press(&mut page, "Tab");
    press(&mut page, "p");
    assert_eq!(page.evaluate("t.value").unwrap(), "21:05");
    press(&mut page, "Backspace");
    assert_eq!(page.evaluate("t.value + t.validity.badInput").unwrap(), "true");
    page.evaluate("t.value = '10:30'").unwrap();
    assert_eq!(page.evaluate("t.value + t.validity.badInput").unwrap(), "10:30false");
}

#[test]
fn hosts_choose_dates_and_colors() {
    let mut page = page(
        "<input id=d type=date min=2026-01-01 max=nonsense required style='display:block;width:150px;height:20px'>\
         <input id=c type=color value=#00ff00 style='display:block;width:40px;height:20px'>",
    );
    page.mouse_pressed(140.0, 10.0, 0, NONE);
    page.mouse_released(140.0, 10.0, 0, NONE);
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
fn styles_know_what_is_valid() {
    let mut page = page(
        "<style>form:invalid { color: rgb(1, 0, 0) } fieldset:valid { color: rgb(2, 0, 0) }
        input:invalid { color: rgb(3, 0, 0) } input:out-of-range { width: 77px }
        input:user-invalid { height: 33px } :default { color: rgb(4, 0, 0) }</style>
        <form><fieldset><input id=a required><input id=n type=number max=3 value=2></fieldset>
        <button id=b>Send</button></form>",
    );
    let mut read = |script: &str| page.evaluate(script).unwrap_or_else(|error| error);
    let color = |of: &str| format!("getComputedStyle(document.querySelector('{of}')).color");
    assert_eq!(read(&color("form")), "rgb(1, 0, 0)");
    assert_eq!(read(&color("#a")), "rgb(3, 0, 0)");
    assert_eq!(read(&color("#b")), "rgb(4, 0, 0)");
    assert_eq!(read(&format!("a.value = 'x'; {}", color("fieldset"))), "rgb(2, 0, 0)");
    assert_eq!(read(&format!("{} == 'rgb(1, 0, 0)'", color("form"))), "false");
    assert_eq!(read("n.value = 9; getComputedStyle(n).width"), "77px");
    assert_eq!(read("getComputedStyle(n).height == '33px'"), "false");
    assert_eq!(read("b.click(); getComputedStyle(n).height"), "33px");
    assert_eq!(read(&format!("n.remove(); {}", color("fieldset"))), "rgb(2, 0, 0)");
}

#[test]
fn messages_tell_what_is_wrong() {
    let mut page =
        page("<form><input id=a type=email value=x><input id=b required><button id=c>Send</button></form>");
    let mut run = |script: &str| page.evaluate(script).unwrap_or_else(|error| error);
    assert_eq!(run("c.click(); document.activeElement.id"), "a");
    let problem = page.problem().expect("something is wrong");
    assert!(problem.message.contains("email address"), "{}", problem.message);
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
fn custom_elements_take_part_in_forms() {
    let mut page = page(
        "<style>my-box:invalid { color: rgb(1, 0, 0) } my-box:state(on) { width: 55px; display: block }</style>
        <form id=f><my-box id=x name=box></my-box></form><script>
        const log = [];
        customElements.define('my-box', class extends HTMLElement {
            static formAssociated = true;
            constructor() { super(); this.own = this.attachInternals(); }
            formAssociatedCallback(form) { log.push('form ' + (form && form.id)); }
            formDisabledCallback(is) { log.push('disabled ' + is); }
            formResetCallback() { log.push('reset'); }
        });</script>",
    );
    let mut run = |script: &str| page.evaluate(script).unwrap_or_else(|error| error);
    assert_eq!(
        run("x.own.setFormValue('7'); new FormData(f).get('box') + x.own.form.id + f.elements.length"),
        "7f1"
    );
    assert_eq!(
        run("x.own.setValidity({valueMissing: true}, 'No'); getComputedStyle(x).color"),
        "rgb(1, 0, 0)"
    );
    assert_eq!(run("x.own.validationMessage + f.checkValidity()"), "Nofalse");
    assert_eq!(run("x.own.states.add('on'); getComputedStyle(x).width"), "55px");
    assert_eq!(
        run("x.setAttribute('disabled', ''); f.reset(); x.remove(); log.join()"),
        "form f,disabled true,reset,form null"
    );
}

#[test]
fn buttons_turn_gray_when_scripts_disable_them() {
    let mut page = Page::new(300.0, 100.0);
    page.load_html(
        "<!doctype html><button id=b><svg width=20 height=20><path id=p d='M0 0h20v20H0z' fill=currentColor /></svg>\
         <span id=s>Go</span></button><script>b.onclick = () => { b.disabled = true }</script>",
        None,
    );
    page.wait();
    const COLORS: &str =
        "[b, s, p].map(e => getComputedStyle(e).color).join() + getComputedStyle(b).backgroundColor";
    let before = page.evaluate(COLORS).unwrap();
    assert!(before.starts_with("rgb(0, 0, 0),rgb(0, 0, 0),rgb(0, 0, 0)"), "{before}");
    let drawn = |page: &mut Page| {
        let mut pixels = vec![0; 300 * 100 * 4];
        page.render(&mut pixels, 300, 100, 1.0);
        // The picture in the button.
        pixels[(22 * 300 + 22) * 4]
    };
    assert_eq!(drawn(&mut page), 0);
    page.click(25.0, 20.0);
    page.mouse_moved(290.0, 90.0, Modifiers::default());
    assert!(drawn(&mut page) > 120);
    let after = page.evaluate(COLORS).unwrap();
    assert!(after.starts_with("rgba(0, 0, 0, 0.38),rgba(0, 0, 0, 0.38),rgba(0, 0, 0, 0.38)"), "{after}");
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
    page.evaluate("l.append(new Option('Panama'))").unwrap();
    page.render(&mut vec![0; 200 * 100 * 4], 200, 100, 1.0);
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

#[test]
fn clicks_choose_options_of_lists() {
    let mut page = page(
        "<select id=s size=3 style='display:block;width:100px;font-size:10px;line-height:10px'>\
         <option>one<option>two<option>three</select>",
    );
    assert_eq!(page.evaluate("document.elementFromPoint(80, 16).value").unwrap(), "two");
    page.click(80.0, 16.0);
    assert_eq!(page.evaluate("s.value").unwrap(), "two");
    page.click(80.0, 26.0);
    assert_eq!(page.evaluate("s.value").unwrap(), "three");
}

#[test]
fn bars_lie_on_the_background_that_pages_give_them() {
    let mut page = page(
        "<style>progress{display:block;width:100px;height:20px}</style>\
         <progress value=.5></progress><progress value=.5 style='background:red;border:0'></progress>",
    );
    assert_eq!(pixel(&mut page, 80, 10), [222, 222, 222, 255]);
    assert_eq!(pixel(&mut page, 80, 2), [255; 4]);
    assert_eq!(pixel(&mut page, 80, 30), [255, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 1, 21), [0, 117, 255, 255]);
}

#[test]
fn arrows_count_numbers_while_they_are_held() {
    let mut page = page(
        "<style>input{display:block;box-sizing:border-box;width:100px;height:30px;border:0;padding:0}</style>\
         <input id=n type=number value=5 max=7><input id=p type=number value=5 class=plain>\
         <style>.plain::-webkit-inner-spin-button{-webkit-appearance:none}</style>",
    );
    let shows = |page: &mut Page, top: usize| {
        (82..100).any(|x| (top..top + 30).any(|y| pixel(page, x, y) != [255; 4]))
    };
    assert!(shows(&mut page, 0));
    assert!(!shows(&mut page, 30));
    page.mouse_pressed(92.0, 6.0, 0, NONE);
    assert_eq!(page.evaluate("n.value + said").unwrap(), "6i");
    std::thread::sleep(std::time::Duration::from_millis(450));
    page.wait();
    // The page wants no more than that.
    assert_eq!(page.evaluate("n.value + said").unwrap(), "7i,i");
    page.mouse_released(92.0, 6.0, 0, NONE);
    assert_eq!(page.evaluate("n.value + said").unwrap(), "7i,i,c");
    page.click(92.0, 24.0);
    assert_eq!(page.evaluate("n.value + said").unwrap(), "6i,i,c,i,c");
    // It is nothing special without arrows, or if nobody may change it.
    page.click(92.0, 36.0);
    page.evaluate("n.readOnly = true").unwrap();
    page.click(92.0, 6.0);
    assert_eq!(page.evaluate("n.value + p.value + said.length").unwrap(), "655");
}

#[test]
fn a_cross_empties_searches() {
    let mut page = page(
        "<input id=s type=search style='display:block;box-sizing:border-box;width:100px;height:30px;border:0;padding:0'>",
    );
    page.evaluate("s.focus()").unwrap();
    assert_eq!(pixel(&mut page, 88, 15), [255; 4]);
    press(&mut page, "a");
    assert_eq!(pixel(&mut page, 88, 15), [142, 142, 147, 255]);
    page.click(93.0, 15.0);
    assert_eq!(page.evaluate("s.value + said").unwrap(), "i,i");
    assert_eq!(pixel(&mut page, 88, 15), [255; 4]);
}

#[test]
fn pages_choose_the_color_of_controls() {
    let mut page = page(
        "<style>input{display:block;margin:0;width:13px;height:13px}</style>\
         <div style='accent-color:rgb(200,0,0)'><input id=c type=checkbox checked><input type=checkbox checked \
         style='accent-color:auto'></div><input type=checkbox checked style='accent-color:yellow'>",
    );
    assert_eq!(pixel(&mut page, 2, 2), [200, 0, 0, 255]);
    assert_eq!(pixel(&mut page, 2, 15), [0, 117, 255, 255]);
    assert_eq!(pixel(&mut page, 2, 28), [255, 255, 0, 255]);
    // What is on something light is dark.
    assert!((0..13).any(|x| pixel(&mut page, x, 34)[0] < 100));
    assert_eq!(page.evaluate("getComputedStyle(c).accentColor").unwrap(), "rgb(200, 0, 0)");
    assert_eq!(page.evaluate("getComputedStyle(document.body).accentColor").unwrap(), "auto");
}

#[test]
fn styles_say_what_controls_look_like() {
    let mut page = page("<input id=i>");
    let mut computed = |value: &str| {
        page.evaluate(&format!("i.style.appearance = '{value}'; getComputedStyle(i).appearance")).unwrap()
    };
    assert_eq!(computed("textfield"), "textfield");
    assert_eq!(computed("Button"), "button");
    // What does not exist changes nothing.
    assert_eq!(computed("base-select"), "button");
    assert_eq!(computed("none"), "none");
}

fn press_with(page: &mut Page, name: &str, modifiers: Modifiers) {
    page.key_pressed(&Key { key: name.into(), modifiers, ..Key::default() });
}

/// What undoes, here.
const COMMAND: Modifiers = if cfg!(target_os = "macos") {
    Modifiers { meta: true, ..NONE }
} else {
    Modifiers { control: true, ..NONE }
};

#[test]
fn what_was_typed_can_be_undone() {
    let mut page = page("<input id=i value=x><textarea id=t></textarea>");
    let kinds = "kinds = []; i.addEventListener('beforeinput', e => kinds.push(e.inputType))";
    page.evaluate(&format!("{kinds}; i.focus(); i.select()")).unwrap();
    ["a", "b", "Backspace"].iter().for_each(|key| press(&mut page, key));
    assert_eq!(page.evaluate("i.value").unwrap(), "a");
    let value = |page: &mut Page| page.evaluate("i.value + i.selectionStart + i.selectionEnd").unwrap();
    press_with(&mut page, "z", COMMAND);
    assert_eq!(value(&mut page), "ab22");
    press_with(&mut page, "z", COMMAND);
    assert_eq!(value(&mut page), "x01");
    press_with(&mut page, "z", COMMAND);
    assert_eq!(value(&mut page), "x01");
    press_with(&mut page, "Z", Modifiers { shift: true, ..COMMAND });
    assert_eq!(value(&mut page), "ab22");
    assert_eq!(page.evaluate("document.execCommand('redo') + i.value").unwrap(), "truea");
    assert_eq!(
        page.evaluate("kinds.slice(3) + ''").unwrap(),
        "historyUndo,historyUndo,historyRedo,historyRedo"
    );
    // Scripts have the last word.
    page.evaluate("i.value = 'new'").unwrap();
    press_with(&mut page, "z", COMMAND);
    assert_eq!(page.evaluate("i.value").unwrap(), "new");
}

#[test]
fn carets_go_along_the_lines_that_are_seen() {
    let mut page = page(
        "<style>textarea{display:block;width:60px;height:90px;border:0;padding:0;font:10px/10px monospace}</style>\
         <textarea id=t></textarea>",
    );
    // The first line goes on in the next one, and one is empty.
    page.evaluate("t.value = 'aaaa bbbb cccc\\n\\ndd'; t.focus(); t.setSelectionRange(3, 3)").unwrap();
    let mut after = |key: &str| {
        press(&mut page, key);
        page.evaluate("t.selectionStart").unwrap()
    };
    assert_eq!(after("ArrowDown"), "8");
    assert_eq!(after("ArrowDown"), "13");
    assert_eq!(after("ArrowDown"), "15");
    // It remembers where it was.
    assert_eq!(after("ArrowDown"), "18");
    assert_eq!(after("ArrowUp"), "15");
    assert_eq!(after("ArrowUp"), "13");
    assert_eq!(after("Home"), "10");
    assert_eq!(after("End"), "14");
    page.click(30.0, 35.0);
    assert_eq!(page.evaluate("t.selectionStart").unwrap(), "15");
    // Three clicks take a line, not everything.
    (0..3).for_each(|_| _ = page.click(5.0, 45.0));
    assert_eq!(page.evaluate("[t.selectionStart, t.selectionEnd] + ''").unwrap(), "16,18");
}

#[test]
fn text_areas_scroll_like_other_boxes() {
    let mut page = page(
        "<style>textarea{display:block;width:80px;height:30px;border:0;padding:0;font:10px/10px monospace}</style>\
         <textarea id=t></textarea><textarea id=o style='overflow:visible'></textarea>",
    );
    page.evaluate("t.value = [...'abcdefghij'].join('\\n'); t.focus(); t.setSelectionRange(0, 0)").unwrap();
    assert_eq!(
        page.evaluate("[t.scrollHeight, t.scrollTop, getComputedStyle(t).overflow] + ''").unwrap(),
        "100,0,auto"
    );
    assert_eq!(page.evaluate("getComputedStyle(o).overflow").unwrap(), "auto");
    // The caret stays in view.
    (0..4).for_each(|_| press(&mut page, "ArrowDown"));
    assert_eq!(page.evaluate("t.scrollTop").unwrap(), "20");
    page.evaluate("t.scrollTop = 50").unwrap();
    page.click(2.0, 15.0);
    assert_eq!(page.evaluate("[t.selectionStart, t.scrollTop] + ''").unwrap(), "12,50");
    page.evaluate("t.setSelectionRange(19, 19)").unwrap();
    press(&mut page, "Enter");
    assert_eq!(page.evaluate("[t.scrollHeight, t.scrollTop] + ''").unwrap(), "110,80");
}

#[test]
fn dragging_after_two_clicks_takes_whole_words() {
    let mut page = page(
        "<style>input{display:block;width:200px;height:20px;border:0;padding:0;font:10px/10px monospace}</style>\
         <input id=i value='one two three four'>",
    );
    let letter = page.evaluate("s = document.createElement('span'); s.style.font = '10px monospace'; s.textContent = 'x'.repeat(100); document.body.append(s); s.getBoundingClientRect().width / 100");
    let letter: f32 = letter.unwrap().parse().unwrap();
    let at = |letters: f32| letters * letter;
    page.click(at(9.5), 10.0);
    page.mouse_pressed(at(9.5), 10.0, 0, NONE);
    let mut to = |letters: f32| {
        page.mouse_moved(at(letters), 10.0, NONE);
        page.evaluate("[i.selectionStart, i.selectionEnd] + ''").unwrap()
    };
    assert_eq!(to(10.5), "8,13");
    assert_eq!(to(15.6), "8,18");
    assert_eq!(to(5.4), "4,13");
    assert_eq!(to(10.5), "8,13");
}
