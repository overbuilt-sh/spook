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
fn computed_positions_follow_variables_inheritance_and_zoom() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><style>
            body { --Point: bottom 25% right 1em; offset-anchor: 7px 25% }
            div { font-size: 10px; zoom: 2 }
         </style><div></div>",
        None,
    );
    page.wait();
    let script = "const el = document.querySelector('div'), map = el.attributeStyleMap;
        const computed = el.computedStyleMap();
        const names = ['offset-anchor', 'offset-position', 'offset-distance', 'perspective-origin'];
        const read = () => names.map(name => computed.get(name)).join('|');
        const keys = Array.from(computed.keys());
        [names.every(name => keys.includes(name)), read()].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "true|auto|normal|0px|50% 50%");
    let script = "map.set('offset-anchor', 'inherit');
        map.set('offset-position', 'var(--Point)');
        map.set('offset-distance', CSS.em(-2));
        map.set('perspective-origin', 'bottom right');
        const snapshot = computed.get('offset-position');
        read()";
    assert_eq!(page.evaluate(script).unwrap(), "7px 25%|calc(100% - 10px) 75%|-20px|100% 100%");
    let script = "document.body.style.setProperty('--Point', 'left 25%');
        map.set('offset-anchor', 'unset');
        map.set('offset-distance', CSS.percent(30));
        [read(), snapshot, computed.get('offset-distance').unit].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "auto|0% 25%|30%|100% 100%|calc(100% - 10px) 75%|percent");
}

#[test]
fn perspective_origin_resolves_only_when_read_as_a_used_value() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html("<!doctype html><div style='width: 100px; height: 80px'></div>", None);
    page.wait();
    let script = "const el = document.querySelector('div'), map = el.attributeStyleMap;
        const computed = el.computedStyleMap(), used = getComputedStyle(el);
        const read = () => [computed.get('perspective-origin'), used.perspectiveOrigin].join('|');
        read()";
    assert_eq!(page.evaluate(script).unwrap(), "50% 50%|50px 40px");
    let script = "map.set('perspective-origin', 'bottom 25% right 10px'); read()";
    assert_eq!(page.evaluate(script).unwrap(), "calc(100% - 10px) 75%|90px 60px");
    let script = "map.set('perspective-origin', computed.get('perspective-origin'));
        el.style.width = '180px'; el.style.height = '40px'; read()";
    assert_eq!(page.evaluate(script).unwrap(), "calc(100% - 10px) 75%|170px 30px");
}

#[test]
fn filters_are_added_after_a_space() {
    let mut page = Page::new(200.0, 100.0);
    page.load_html("<p id=p></p>", None);
    page.wait();
    let script = "const map = p.attributeStyleMap, add = (...values) => {
            try { map.append('filter', ...values) } catch (error) { return error.name }
            return p.style.filter;
        };
        const all = [add('blur(1px)', 'grayscale(1)'), add('invert(1) opacity(0.5)')];
        p.style.filter = ''; all.push(add('blur(1px), grayscale(1)') + p.style.filter);
        p.style.filter = 'none'; all.push(add('blur(1px)') + ' ' + p.style.filter);
        all.join('|')";
    assert_eq!(
        page.evaluate(script).as_deref(),
        Ok("blur(1px) grayscale(1)|blur(1px) grayscale(1) invert(1) opacity(0.5)|TypeError|TypeError none")
    );
}

#[test]
fn background_layers_and_object_positions_transfer_between_elements() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><img style='font-size: 10px; background-position: top right 2em, bottom 10% left 0;
             object-position: bottom 10px right 25%'><img style='font-size: 20px'>",
        None,
    );
    page.wait();
    let script = "const [a, b] = document.querySelectorAll('img'), prop = 'background-position';
        const source = a.attributeStyleMap, target = b.attributeStyleMap;
        const layers = source.getAll(prop), computed = b.computedStyleMap();
        const read = map => map.getAll(prop).join(' / ');
        target.set(prop, layers[0]);
        target.append(prop, layers[1]);
        target.set('object-position', source.get('object-position'));
        [read(target), read(computed), computed.get('object-position')].join('|')";
    assert_eq!(
        page.evaluate(script).unwrap(),
        "right 2em top / left 0px bottom 10%|calc(100% - 40px) 0% / 0px 90%|75% calc(100% - 10px)"
    );
    let script = "target.set(prop, ...a.computedStyleMap().getAll(prop));
        const snapshot = computed.get(prop);
        b.style.backgroundPosition = 'center';
        [snapshot, read(computed), read(target)].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "calc(100% - 20px) 0%|50% 50%|center center");
}

#[test]
fn background_position_requires_matching_axis_lists() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html("<!doctype html><div style='background: top right 10px / cover red'></div>", None);
    page.wait();
    let script = "const el = document.querySelector('div'), inline = el.attributeStyleMap;
        const computed = el.computedStyleMap();
        const pair = 'background-position', x = pair + '-x', y = pair + '-y';
        inline.set(x, '25%', 'right 10px');
        [inline.has(pair), computed.getAll(pair).length, getComputedStyle(el).backgroundPosition,
         computed.getAll(x).join(' / '), computed.get(y)].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "false|0||25% / calc(100% - 10px)|0%");
    let script = "inline.set(y, 'bottom 4px', CSS.percent(50));
        [inline.getAll(pair).join(' / '), computed.getAll(pair).join(' / ')].join('|')";
    assert_eq!(
        page.evaluate(script).unwrap(),
        "left 25% bottom 4px / right 10px top 50%|25% calc(100% - 4px) / calc(100% - 10px) 50%"
    );
}

#[test]
fn computed_coordinates_preserve_size_dependent_math_after_round_trips() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><img style='display: block; width: 200px; height: 160px; font-size: 10px;
           perspective-origin: min(50%, 4em) max(25%, 30px);
           object-position: right min(10%, 2em) bottom 0;
           background-position: min(50%, 1em) top, right bottom'>",
        None,
    );
    page.wait();
    let script = "const el = document.querySelector('img');
        const inline = el.attributeStyleMap, computed = el.computedStyleMap();
        for (const name of ['perspective-origin', 'object-position', 'background-position']) {
            inline.set(name, ...computed.getAll(name));
        }
        [computed.get('object-position'), computed.getAll('background-position').join(' / '),
         getComputedStyle(el).perspectiveOrigin].join('|')";
    assert_eq!(
        page.evaluate(script).unwrap(),
        "calc(100% - min(10%, 20px)) 100%|min(50%, 10px) 0% / 100% 100%|40px 40px"
    );
    let script = "el.style.width = '40px'; el.style.height = '40px';
        [computed.get('perspective-origin'), getComputedStyle(el).perspectiveOrigin].join('|')";
    assert_eq!(page.evaluate(script).unwrap(), "min(50%, 40px) max(25%, 30px)|20px 30px");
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

#[test]
fn computed_maps_keep_numbers_and_values_with_several_parts() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><div style='font-size: 10px; line-height: 1.5; border-top-left-radius: 4px;
            border-image-slice: 3'></div>",
        None,
    );
    page.wait();
    let script = "const el = document.querySelector('div'), map = el.computedStyleMap();
        const plain = name => Object.getPrototypeOf(map.get(name)) === CSSStyleValue.prototype;
        const own = [map.get('line-height').value, map.get('line-height').unit, getComputedStyle(el).lineHeight];
        el.style.lineHeight = '200%';
        [...own, map.get('line-height'), plain('border-top-left-radius'), plain('border-image-slice')].join()";
    assert_eq!(page.evaluate(script).unwrap(), "1.5,number,15px,20px,true,true");
}

#[test]
fn rules_only_take_what_fits_in_them() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html("<!doctype html><style>@media all { p {} } @keyframes k {}</style>", None);
    page.wait();
    let script = "[group, frames] = document.styleSheets[0].cssRules;
        fails = (text, index) => { try { group.insertRule(text, index); return '-' } catch (e) { return e.name } };
        append = text => { frames.appendRule(text); return frames.length };
        [fails('???', 2), fails('???', 0), fails('@import url(a.css);', 0), fails('@namespace url(a);', 0),
         fails('b {}', 1), group.cssRules.length, append('from { width: 0 } x'), append('from {} @media all {}'),
         append('from {} to {}'), append('from { width: 0 '), append(' 50% { width: 1px } ')].join()";
    let expected = "IndexSizeError,SyntaxError,HierarchyRequestError,HierarchyRequestError,-,2,0,0,0,1,2";
    assert_eq!(page.evaluate(script).unwrap(), expected);
}

#[test]
fn borders_that_do_not_show_keep_their_width() {
    let mut page = Page::new(400.0, 200.0);
    page.load_html(
        "<!doctype html><style>
            #p { border: 5px none } #c { border-top-style: solid; border-top-width: inherit }
            #t { border: 30px none; transition: border-width 3s linear }
            #t.on { border: 0 solid }
         </style><div id=p><div id=c></div></div><div id=t></div>",
        None,
    );
    page.wait();
    let script = "const width = e => getComputedStyle(e).borderTopWidth + '/' +
            e.computedStyleMap().get('border-top-width');
        [p, c, t, document.body].map(width).join()";
    assert_eq!(page.evaluate(script).unwrap(), "0px/5px,5px/5px,0px/30px,0px/3px");
    let script = "t.className = 'on'; width(t);
        const all = t.getAnimations();
        all.forEach(one => { one.pause(); one.currentTime = 1000 });
        all.length + ' ' + width(t)";
    assert_eq!(page.evaluate(script).unwrap(), "4 20px/20px");
}
