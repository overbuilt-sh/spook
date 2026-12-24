//! CSS Typed OM values that nest or refer to themselves.

mod common;

use common::Page;

#[test]
fn deeply_nested_numeric_values_stop_with_a_range_error() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => { let v = CSS.px(1); try { for (let i = 0; i < 1000; i++) v = new CSSMathNegate(v); return 'none' } catch (e) { return e.name } })()",
    );
    assert_eq!(answer, "RangeError");
}

#[test]
fn circular_unparsed_values_serialize() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => { const value = new CSSUnparsedValue([]); const reference = new CSSVariableReferenceValue('--A', value); value[0] = reference; const text = value.toString(); return text.startsWith('var(--A,') && text.endsWith(')') })()",
    );
    assert_eq!(answer, "true");
}
