//! Typed declarations read before layout and used values after layout.

use spook_engine::Page;

#[test]
fn maps_follow_the_cascade_and_change_layout() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><style>
            body { margin: 0; width: 200px; --Gap: 12px }
            #card { width: 50%; height: var(--Gap); font-size: 10px }
         </style><div id=card></div>",
        None,
    );
    page.wait();
    let script = "const el = document.getElementById('card');
        const computed = el.computedStyleMap(), inline = el.attributeStyleMap;
        const rule = document.styleSheets[0].cssRules[1].styleMap;
        const width = () => [computed.get('width').value, computed.get('width').unit,
                             el.getBoundingClientRect().width].join();
        const original = computed.get('width');
        [width(), computed.get('height'), computed.get('--Gap'), computed.has('--gap')].join()";
    assert_eq!(page.evaluate(script).unwrap(), "50,percent,100,12px,12px,false");
    assert_eq!(page.evaluate("rule.set('width', CSS.percent(75)); width()").unwrap(), "75,percent,150");
    let script = "inline.set('width', CSS.em(3));
        inline.set('--Gap', new CSSUnparsedValue(['16px']));
        [width(), inline.get('width'), computed.get('height'), original].join()";
    assert_eq!(page.evaluate(script).unwrap(), "30,px,30,3em,16px,50%");
    assert_eq!(page.evaluate("inline.clear(); width()").unwrap(), "75,percent,150");
    let script = "rule.delete('width'); [computed.get('width').value, getComputedStyle(el).width].join()";
    assert_eq!(page.evaluate(script).unwrap(), "auto,200px");
    let script = "el.remove();
        [computed.size, computed.has('width'), computed.getAll('width').length].join()";
    assert_eq!(page.evaluate(script).unwrap(), "0,false,0");
}

#[test]
fn computed_transforms_keep_functions_and_percentage_origins() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><div style='width: 100px; height: 80px; transform-origin: 25% 75%;
            transform: translateX(50%) rotate(90deg)'></div>",
        None,
    );
    page.wait();
    let script = "const el = document.querySelector('div'), map = el.computedStyleMap();
        const transform = map.get('transform');
        [transform.length, transform[0] instanceof CSSTranslate, transform[0].x,
         transform[1] instanceof CSSRotate, transform[1].angle, map.get('transform-origin')].join()";
    assert_eq!(page.evaluate(script).unwrap(), "2,true,50%,true,90deg,25% 75%");
    let script = "el.attributeStyleMap.set('transform', new CSSTransformValue([
            new CSSTranslate(CSS.px(10), CSS.px(6)), new CSSScale(2, 2)]));
        const m = map.get('transform').toMatrix();
        [m.a, m.d, m.e, m.f, el.getBoundingClientRect().width].join()";
    assert_eq!(page.evaluate(script).unwrap(), "2,2,10,6,200");
}

#[test]
fn nonnegative_properties_clamp_calculations_but_reject_negative_literals() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html("<!doctype html><div style='width: 20px; height: 10px'></div>", None);
    page.wait();
    let script = "const el = document.querySelector('div');
        const map = el.attributeStyleMap, computed = el.computedStyleMap();
        el.style.width = '-6px';
        const before = el.style.width;
        map.set('width', CSS.px(-6));
        [before, el.style.width, computed.get('width'), el.getBoundingClientRect().width].join()";
    assert_eq!(page.evaluate(script).unwrap(), "20px,calc(-6px),0px,0");
    let script = "el.style.width = 'calc(-20%)';
        [el.style.width, computed.get('width'), el.getBoundingClientRect().width].join()";
    assert_eq!(page.evaluate(script).unwrap(), "calc(-20%),0%,0");
}
