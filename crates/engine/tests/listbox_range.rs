//! Keyboard range selection in multiple listboxes.

use spook_engine::{Key, Modifiers, Page};

fn listbox() -> Page {
    let mut page = Page::new(400.0, 300.0);
    page.load_html(
        "<form id=f><select id=q multiple size=6 name=item>
         <option value=a>A<option value=b>B
         <optgroup id=group label=Middle><option id=anchor selected value=c>C</optgroup>
         <option id=row value=d>D<option value=e>E</select></form>",
        None,
    );
    page.wait();
    page.evaluate(
        "let events = [];
         q.oninput = () => events.push('i');
         q.onchange = () => events.push('c');
         const state = () => [Array.from(q.selectedOptions, o => o.value).join(''),
             new FormData(f).getAll('item').join(''), events.splice(0).join('')].join('|');
         q.focus()",
    )
    .unwrap();
    page
}

#[track_caller]
fn extend(page: &mut Page, name: &str, expected: &str) {
    let modifiers = Modifiers { shift: true, ..Modifiers::default() };
    let key = Key { key: name.into(), modifiers, ..Key::default() };
    page.key_pressed(&key);
    page.key_released(&key);
    assert_eq!(page.evaluate("state()").unwrap(), expected, "{name}");
}

#[test]
fn disabled_anchor_survives_insertions_and_reversals() {
    let mut page = listbox();
    extend(&mut page, "ArrowDown", "cd|cd|ic");
    page.evaluate(
        "group.disabled = true;
         const extra = document.createElement('option');
         extra.value = 'x'; extra.textContent = 'X'; group.before(extra)",
    )
    .unwrap();
    extend(&mut page, "End", "cde|de|ic");
    extend(&mut page, "Home", "abxc|abx|ic");
    extend(&mut page, "ArrowDown", "bxc|bx|ic");
    page.evaluate("group.disabled = false").unwrap();
    extend(&mut page, "ArrowDown", "xc|xc|ic");
    extend(&mut page, "ArrowDown", "c|c|ic");
}

#[test]
fn unavailable_rows_outside_the_range_keep_selection_until_selectable_again() {
    let mut page = listbox();
    extend(&mut page, "End", "cde|cde|ic");
    page.evaluate("row.hidden = true; q.lastElementChild.disabled = true").unwrap();
    extend(&mut page, "Home", "abcde|abcd|ic");
    extend(&mut page, "Home", "abcde|abcd|");
    page.evaluate("row.hidden = false; q.lastElementChild.disabled = false").unwrap();
    extend(&mut page, "ArrowDown", "bc|bc|ic");
    page.evaluate("anchor.remove()").unwrap();
    extend(&mut page, "End", "bde|bde|ic");
}
