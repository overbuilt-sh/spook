//! CSS Typed OM calls from scripts, including the objects kept by style maps.

mod common;

use common::Page;

#[test]
fn deeply_nested_numeric_values_stop_with_a_range_error() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            let v = CSS.px(1);
            try {
                for (let i = 0; i < 1000; i++) v = new CSSMathNegate(v);
                return 'none';
            } catch (e) { return e.name }
        })()",
    );
    assert_eq!(answer, "RangeError");
}

#[test]
fn circular_unparsed_values_serialize() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const value = new CSSUnparsedValue([]);
            const reference = new CSSVariableReferenceValue('--A', value);
            value[0] = reference;
            const text = value.toString();
            return text.startsWith('var(--A,') && text.endsWith(')');
        })()",
    );
    assert_eq!(answer, "true");
}

#[test]
fn inherited_parsers_use_the_nearest_constructor() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const numeric = CSSUnitValue.parse('1in');
            const color = CSSRGB.parse('#204080');
            return [numeric.to('px').value, CSSMathSum.parse('2s').to('ms').value,
                    CSSKeywordValue.parse('display', 'grid').value, color.g.value,
                    CSSUnitValue.parse === CSSNumericValue.parse,
                    CSSRGB.parse === CSSColorValue.parse].join();
        })()",
    );
    assert_eq!(answer, "96,2000,grid,64,true,true");
}

#[test]
fn workers_make_typed_values_but_parse_none() {
    let page = "<script>new Worker('worker.js').onmessage = e => console.log(e.data)</script>";
    let worker = "const sum = CSS.px(96).add(new CSSUnitValue(1, 'in'));
                  postMessage([sum.to('in').value, sum instanceof CSSStyleValue, new CSSKeywordValue('a').value,
                               new CSSTransformValue([new CSSScale(2, 3)]).toMatrix().d,
                               new CSSUnparsedValue(['a']), typeof CSSColorValue, typeof StylePropertyMapReadOnly,
                               typeof StylePropertyMap, typeof CSSStyleValue.parse,
                               typeof CSSNumericValue.parse].join())";
    let answer = common::output(page, &[("worker.js", worker)]);
    assert_eq!(answer, "2,true,a,3,a,function,function,undefined,undefined,undefined");
}

#[test]
fn inline_map_and_style_share_a_live_declaration() {
    let mut page = Page::new("<!doctype html><body style='margin: 2px 4px; width: 5px !important'>", &[]);
    let answer = page.eval(
        "(() => {
            const el = document.body, map = el.attributeStyleMap;
            const first = map.get('WIDTH');
            first.value += map.get('margin-left').value;
            const result = [map === el.attributeStyleMap, map.size, map.has('margin-top'), el.style.width];
            map.set('width', first);
            result.push(el.style.width, el.style.getPropertyPriority('width') === '');
            el.style.width = '30%';
            result.push(map.get('width').value, map.get('width').unit);
            map.delete('margin-left');
            result.push(map.get('margin-left') === undefined, map.get('margin-right').value);
            map.clear();
            result.push(el.style.length, map.size, map.getAll('width').length);
            return result.join();
        })()",
    );
    assert_eq!(answer, "true,5,true,5px,9px,true,30,percent,true,4,0,0,0");
}

#[test]
fn declared_lists_are_atomic_and_reentrant() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const sheet = new CSSStyleSheet();
            sheet.replaceSync('.card {width: 40px; animation-name: fade}');
            const rule = sheet.cssRules[0], map = rule.styleMap;
            const names = () => map.getAll('animation-name').map(v => v.value).join('/');
            const result = [map === rule.styleMap, map.get('width').value];
            map.set('width', CSS.em(2));
            map.append('animation-name', new CSSKeywordValue('move'));
            result.push(rule.style.width, names());
            try { map.set('animation-name', 'other', 'initial'); } catch (e) { result.push(e.name); }
            result.push(names());
            map.append('animation-name', {toString() {rule.style.animationName = 'spin'; return 'roll'}});
            result.push(names());
            map.set('animation-name', 'var(--entry)');
            try { map.append('animation-name', 'stop'); } catch (e) { result.push(e.name); }
            result.push(map.get('animation-name')[0].variable);
            map.clear();
            result.push(rule.style.length);
            return result.join();
        })()",
    );
    assert_eq!(answer, "true,40,2em,fade/move,TypeError,fade/move,spin/roll,TypeError,--entry,0");
}

#[test]
fn invalid_values_and_borrowed_mutators_do_not_change_style() {
    let mut page = Page::new("<!doctype html><body style='width: 8px'>", &[]);
    let answer = page.eval(
        "(() => {
            const body = document.body, map = body.attributeStyleMap, computed = body.computedStyleMap();
            const bad = [
                () => map.set('width', CSS.s(2)),
                () => map.set('width', CSS.number(0)),
                () => map.set('width', CSS.px(1), CSS.px(2)),
                () => map.set('width', '4px !important'),
                () => map.set('width', new CSSUnparsedValue(['4px'])),
                () => map.set('--n', CSS.px(2)),
                () => map.set('--n', '4px; width: 1px'),
                () => map.get('unknown-prop'),
                () => map.set('padding', CSSStyleValue.parse('margin', '1px 2px')),
                () => map.append('width', CSS.px(4)),
                () => StylePropertyMap.prototype.clear.call(computed),
                () => StylePropertyMap.prototype.set.call(computed, 'width', '12px'),
                () => StylePropertyMap.prototype.delete.call(body.style, 'width'),
                () => map.clear.call(Object.create(StylePropertyMap.prototype)),
                () => CSSStyleValue.parse('--n', '1; color: red')
            ];
            const accepted = bad.findIndex(op => {
                try { op(); return true } catch (e) { return e.name !== 'TypeError' }
            });
            return [accepted, computed.get('display').value, computed.set === undefined,
                    map.size, body.style.width].join();
        })()",
    );
    assert_eq!(answer, "-1,block,true,1,8px");
}

#[test]
fn positions_round_trip_as_property_bound_pairs() {
    let mut page = Page::new("<!doctype html><body><img>", &[]);
    let answer = page.eval(
        "(() => {
            const source = document.body, target = document.querySelector('img');
            const map = target.attributeStyleMap;
            source.style.objectPosition = 'bottom 0 right 2em';
            const point = source.attributeStyleMap.get('object-position');
            map.set('OBJECT-POSITION', point);
            const result = [Object.getPrototypeOf(point) === CSSStyleValue.prototype,
                            target.style.objectPosition, map.getAll('object-position').length];
            map.set('offset-anchor', CSSStyleValue.parse('offset-anchor', 'top'));
            for (const bad of [point, CSS.number(0), CSS.deg(0), 'left right', 'left 1px top']) {
                try { map.set('offset-anchor', bad) } catch (e) { result.push(e.name); }
            }
            result.push(map.get('offset-anchor'));
            map.set('offset-anchor', CSS.px(-4));
            map.set('perspective-origin', '0 75%');
            try { map.set('perspective-origin', 'none') } catch (e) { result.push(e.name); }
            return [...result, target.style.offsetAnchor, target.style.perspectiveOrigin].join('|');
        })()",
    );
    assert_eq!(
        answer,
        "true|right 2em bottom 0px|1|TypeError|TypeError|TypeError|TypeError|TypeError|center top|\
         TypeError|-4px center|0px 75%"
    );
}

#[test]
fn inline_background_positions_follow_shorthand_and_axis_edits() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const style = document.body.style, map = document.body.attributeStyleMap;
            const pair = 'background-position', x = pair + '-x', y = pair + '-y';
            style.background = 'none top right 2em / cover no-repeat, red';
            const result = [map.getAll(pair).join(' / '), map.getAll(x).join(' / ')];
            map.append(pair, '20% 0');
            map.set(y, CSS.percent(10), 'bottom 3px', 'center');
            result.push(style.backgroundPosition, map.getAll(pair).length);
            map.delete(x);
            result.push(map.has(pair), map.getAll(y).join(' / '));
            map.delete(pair);
            result.push(map.has(y), style.backgroundSize, style.backgroundRepeat, style.backgroundColor);
            map.set(pair, 'inherit');
            result.push(map.get(pair).value);
            map.set(pair, 'var(--Pos, 10% 20%)');
            result.push(map.get(pair)[0].variable);
            try { map.append(pair, 'top') } catch (e) { result.push(e.name); }
            return result.join('|');
        })()",
    );
    assert_eq!(
        answer,
        "right 2em top / 0% 0%|right 2em / 0%|right 2em top 10%, left 0% bottom 3px, 20% center|3|\
         false|10% / bottom 3px / center|false|cover, auto|no-repeat, repeat|red|inherit|--Pos|TypeError"
    );
}

#[test]
fn background_position_edits_keep_only_the_winning_axis() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const style = document.body.style, map = document.body.attributeStyleMap;
            style.cssText = 'background: red left top / cover; background-position-y: 40%';
            const result = [style.backgroundPosition];
            map.delete('background-position-x');
            map.set('background-position-y', '25%');
            result.push(style.backgroundPositionY, style.backgroundSize);
            style.background = 'blue';
            result.push(style.backgroundPosition, style.backgroundColor);
            style.cssText = 'background-position: left top !important; background-position-y: 40%';
            result.push(style.backgroundPositionY);
            map.set('background-position-x', 'right');
            result.push(style.backgroundPositionY, style.getPropertyPriority('background-position-y'));
            map.delete('background');
            return [...result, style.cssText].join('|');
        })()",
    );
    assert_eq!(answer, "left 40%|25%|cover|0% 0%|blue|top|top|important|");
}

#[test]
fn offset_keywords_variables_and_distances_follow_live_declarations() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const sheet = new CSSStyleSheet();
            sheet.replaceSync('a { offset-position: normal; offset-distance: -12% }');
            const rule = sheet.cssRules[0], declared = rule.styleMap;
            const map = document.body.attributeStyleMap;
            const result = [declared.get('offset-position').value];
            declared.set('offset-position', new CSSKeywordValue('auto'));
            map.set('offset-anchor', declared.get('offset-position'));
            result.push(rule.style.offsetPosition, map.get('offset-anchor').value);
            for (const name of ['offset-anchor', 'offset-position', 'perspective-origin']) {
                declared.set(name, new CSSKeywordValue('inherit'));
                result.push(declared.get(name).value);
                declared.set(name, 'var(--Point, left top)');
                const ref = declared.get(name);
                map.set(name, ref);
                result.push(map.get(name)[0].variable);
            }
            const distance = declared.get('offset-distance');
            map.set('offset-distance', distance);
            result.push(distance.unit, map.get('offset-distance').value);
            rule.style.offsetDistance = '3em';
            result.push(declared.get('offset-distance'));
            map.delete('offset-anchor');
            return [...result, map.has('offset-anchor')].join();
        })()",
    );
    assert_eq!(
        answer,
        "normal,auto,auto,inherit,--Point,inherit,--Point,inherit,--Point,percent,-12,3em,false"
    );
}

#[test]
fn typed_lengths_outside_a_literal_range_keep_their_dimension() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const map = document.body.attributeStyleMap;
            map.set('width', CSS.px(-6));
            const errors = [];
            for (const invalid of ['-6px', CSS.s(-6), CSS.number(-6)]) {
                try { map.set('width', invalid) } catch (e) { errors.push(e.name) }
            }
            return [document.body.style.width, map.get('width').to('px').value, ...errors].join();
        })()",
    );
    assert_eq!(answer, "calc(-6px),-6,TypeError,TypeError,TypeError");
}

#[test]
fn custom_properties_preserve_case_and_nested_fallbacks() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const map = document.body.attributeStyleMap;
            map.set('--Size', new CSSUnparsedValue(['10px']));
            map.set('--size', '20px');
            const small = new CSSVariableReferenceValue('--size', new CSSUnparsedValue(['3px']));
            const large = new CSSVariableReferenceValue('--Size', new CSSUnparsedValue([small]));
            map.set('width', new CSSUnparsedValue([large]));
            const variable = map.get('width')[0];
            return [map.get('--Size'), map.get('--size'), variable.variable,
                    String(variable.fallback).trim(), map.get('width') instanceof CSSUnparsedValue].join('|');
        })()",
    );
    assert_eq!(answer, "10px|20px|--Size|var(--size,3px)|true");
}

#[test]
fn empty_custom_properties_and_unclosed_blocks_have_declaration_boundaries() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const el = document.body, map = el.attributeStyleMap;
            map.set('--tag', 'item([1');
            map.set('--empty', new CSSUnparsedValue([]));
            map.set('width', CSS.px(10));
            const result = [map.get('--tag'), map.has('--empty'), map.get('--empty').length, el.style.width];
            map.delete('--empty');
            return [...result, map.has('--empty'), map.size].join();
        })()",
    );
    assert_eq!(answer, "item([1]),true,0,10px,false,2");
}

#[test]
fn indexed_edits_and_sequence_conversions_are_atomic() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const error = f => { try { f(); return 'none' } catch (e) { return e.name } };
            const chunks = new CSSUnparsedValue(['left']);
            chunks[0] = {toString() { chunks[1] = 'right'; return 'start'; }};
            const unchanged = error(() => chunks[0] = {toString() { throw new Error() }});
            const transform = new CSSTransformValue([new CSSScale(1, 2)]);
            let advanced = false;
            function* invalid() { yield CSS.px(2); advanced = true; yield new CSSScale(1, 1); }
            return [unchanged, chunks[0], chunks[1], error(() => chunks[3] = 'far'), chunks.length,
                    error(() => transform[0] = CSS.px(1)), transform[0].y.value,
                    error(() => new CSSTransformValue(invalid())), advanced].join();
        })()",
    );
    assert_eq!(answer, "Error,start,right,RangeError,2,TypeError,2,TypeError,false");
}

#[test]
fn indexed_text_cannot_exceed_the_aggregate_limit() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const part = 'x'.repeat(1024 * 1024);
            const chunks = new CSSUnparsedValue([part, part, part, part]);
            try { chunks[4] = 'x'; } catch (e) {
                chunks[0] = '';
                chunks[4] = 'end';
                return [e.name, chunks.length, chunks[4]].join();
            }
        })()",
    );
    assert_eq!(answer, "RangeError,5,end");
}

#[test]
fn iteration_reads_the_current_entry_after_collection() {
    let mut page = Page::new("<!doctype html><body style='height: 8px; width: 14px'>", &[]);
    assert_eq!(
        page.run(
            "const map = document.body.attributeStyleMap;
             const iter = map.entries();
             console.log(iter.next().value[1][0].value);
             document.body.style.width = '21px';"
        ),
        "8"
    );
    page.vm.collect_garbage();
    assert_eq!(page.eval("iter.next().value.join(':')"), "width:21px");
    assert_eq!(page.eval("iter.next().done"), "true");
    assert_eq!(page.eval("Array.from(map.keys()).join()"), "height,width");
    assert_eq!(
        page.run("map.forEach((values, name, owner) => console.log(name, values[0].unit, owner === map))"),
        "height px true\nwidth px true"
    );
}

#[test]
fn numerics_and_transform_matrices_share_dimension_checks() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const length = new CSSMathProduct(CSS.in(1), 2);
            const move = new CSSTranslate(length, CSS.px(3));
            const matrix = new CSSTransformValue([move, new CSSScale(2, 2)]).toMatrix();
            const ratio = CSSNumericValue.parse('calc((2 / 4px) * 10px)');
            const angle = CSS.turn(0.25).add(CSS.deg(45));
            const hint = new CSSMathSum(CSS.percent(25), CSS.em(1)).type();
            return [length.to('px').value, matrix.e, matrix.f, matrix.a, ratio.to('number').value,
                    angle.to('deg').value, hint.length, hint.percentHint].join();
        })()",
    );
    assert_eq!(answer, "192,192,3,2,5,135,1,length");
}

#[test]
fn sums_and_negation_round_trip_through_style() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const map = document.body.attributeStyleMap;
            const sum = CSS.in(1).add(CSS.px(96)).toSum('in', 'px');
            const negated = new CSSMathNegate(new CSSMathSum(CSS.px(-3), CSS.px(-5)));
            map.set('margin-left', negated);
            const rgb = CSSColorValue.parse('rgb(255 0% 0 / 50%)');
            map.set('color', rgb);
            return [sum.values[0], sum.values[1], map.get('margin-left').to('px').value,
                    CSSNumericValue.parse(String(negated)).to('px').value, String(rgb),
                    document.body.style.color].join('|');
        })()",
    );
    assert_eq!(answer, "2in|0px|8|8|rgb(255 0% 0 / 50%)|rgba(255, 0, 0, 0.5)");
}

#[test]
fn invalid_numeric_types_cannot_replace_existing_values() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const getError = f => { try { f(); return 'none' } catch (e) { return e.name } };
            const values = new CSSMathSum(CSS.px(3), CSS.em(1)).values;
            const move = new CSSTranslate(CSS.px(5), CSS.px(0));
            return [Reflect.set(values, 0, CSS.px(9)), Reflect.deleteProperty(values, '0'),
                    Object.getOwnPropertyDescriptor(values, '0').writable, values[0].value,
                    getError(() => move.x = CSS.deg(45)), move.x.value,
                    getError(() => CSS.px(1).add(CSS.s(1))), getError(() => CSS.px(Infinity)),
                    getError(() => CSS.px(1).div(0)),
                    getError(() => CSSNumericValue.parse('calc(1em + 1s)')),
                    getError(() => new CSSTranslate(CSS.percent(5), CSS.px(0)).toMatrix())].join();
        })()",
    );
    let expected = "false,false,false,3,TypeError,5,TypeError,TypeError,RangeError,SyntaxError,TypeError";
    assert_eq!(answer, expected);
}

#[test]
fn retained_components_and_references_survive_gc_and_mutation() {
    common::STRESS.set(20);
    let mut page = Page::new("<!doctype html><body>", &[]);
    assert_eq!(
        page.run(
            "const transform = new CSSTransformValue([new CSSScale(1, 1)]);
             const color = CSSColorValue.parse('color(display-p3 1 0 0 / 50%)');
             const value = new CSSUnparsedValue([]);
             const array = new CSSMathSum(CSS.px(7), CSS.px(8)).values;
             const copied = new CSSMatrixComponent(new DOMMatrixReadOnly([1,0,0,1,2,3]));"
        ),
        ""
    );
    page.vm.collect_garbage();
    assert_eq!(
        page.run(
            "transform[0] = new CSSTranslate(CSS.px(15), CSS.px(0));
             value[0] = new CSSVariableReferenceValue('--gap', new CSSUnparsedValue(['6px']));
             color.channels = [1, 0.5, 0];
             copied.matrix.e = 42;"
        ),
        ""
    );
    page.vm.collect_garbage();
    let answer = page.eval(
        "[transform.toMatrix().e, value[0].fallback[0], color, array[1].value,
          copied.matrix instanceof DOMMatrix, copied.toMatrix().e].join('|')",
    );
    assert_eq!(answer, "15|6px|color(display-p3 100% 50% 0% / 50%)|8|true|42");
}

#[test]
fn shared_graphs_and_distributed_products_have_finite_work() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const name = f => { try { f(); return 'none' } catch (e) { return e.name } };
            const large = name(() => {
                let v = CSS.px(2);
                for (let i = 0; i < 40; ++i) v = new CSSMathProduct(v, v);
            });
            const fallback = name(() => {
                let v = new CSSUnparsedValue(['1px']);
                for (let i = 0; i < 20; ++i) {
                    const ref = new CSSVariableReferenceValue('--space', v);
                    v = new CSSUnparsedValue([ref, ref]);
                }
                String(v);
            });
            const sum = new CSSMathSum(CSS.em(1), CSS.px(2));
            const product = new CSSMathProduct(...Array(20).fill(sum));
            return [large, fallback, name(() => product.toSum())].join();
        })()",
    );
    assert_eq!(answer, "RangeError,RangeError,TypeError");
}

#[test]
fn transform_lists_recheck_shared_math_after_mutation() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const move = new CSSTranslate(CSS.px(1), CSS.px(0));
            const list = new CSSTransformValue(Array(64).fill(move));
            const before = list.toMatrix().e;
            let length = CSS.px(1);
            for (let i = 0; i < 10; i++) length = new CSSMathSum(length, length);
            move.x = length;
            const error = f => { try { f(); return 'none' } catch (e) { return e.name } };
            const result = [before, move.toMatrix().e, error(() => list.toMatrix()),
                            error(() => String(list))];
            move.x = CSS.px(2);
            return [...result, list.toMatrix().e].join();
        })()",
    );
    assert_eq!(answer, "64,1024,RangeError,RangeError,128");
}

#[test]
fn typed_numbers_outside_a_literal_grammar_become_calculations() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const map = document.body.attributeStyleMap;
            const result = [];
            for (const [name, value] of [['z-index', CSS.number(2.5)], ['orphans', CSS.number(-1)],
                                         ['flex-grow', CSS.number(-2)], ['animation-duration', CSS.s(-3)]]) {
                map.set(name, value);
                result.push(map.get(name) instanceof CSSMathSum, map.get(name));
            }
            map.set('z-index', CSS.number(4));
            result.push(map.get('z-index') instanceof CSSUnitValue);
            for (const [name, value] of [['z-index', CSS.px(1.5)], ['flex-grow', CSS.percent(-2)],
                                         ['grid-row-start', CSS.number(3)]]) {
                try { map.set(name, value); result.push('set') } catch (e) { result.push(e.name) }
            }
            return result.join();
        })()",
    );
    assert_eq!(
        answer,
        "true,calc(2.5),true,calc(-1),true,calc(-2),true,calc(-3s),true,TypeError,TypeError,TypeError"
    );
}

#[test]
fn values_without_a_typed_form_stay_opaque_and_whole() {
    let mut page = Page::new("<!doctype html><body>", &[]);
    let answer = page.eval(
        "(() => {
            const style = document.body.style, map = document.body.attributeStyleMap;
            const kind = (name, text) => {
                style.setProperty(name, text);
                const value = map.get(name);
                return Object.prototype.toString.call(value).slice('[object '.length, -1);
            };
            const opaque = [['font-family', 'Georgia'], ['flex-flow', 'row'], ['will-change', 'contents'],
                            ['transition-property', 'width'], ['border-top-color', 'red'],
                            ['grid-column-end', '3'], ['text-shadow', '1px 1px red, 2px 2px blue']];
            const words = [['font-family', 'inherit'], ['will-change', 'auto'], ['filter', 'none'],
                           ['transition-property', 'none'], ['border-top-color', 'currentcolor']];
            const others = (pairs, wanted) => pairs.map(pair => `${pair[0]}: ${kind(...pair)}`)
                .filter(text => !text.endsWith(` ${wanted}`)).join() || 'none';
            const result = [others(opaque, 'CSSStyleValue'), others(words, 'CSSKeywordValue')];
            style.filter = 'blur(2px) invert(1)';
            return [...result, map.get('filter'), map.getAll('filter').length].join();
        })()",
    );
    assert_eq!(answer, "none,none,blur(2px) invert(1),1");
}
