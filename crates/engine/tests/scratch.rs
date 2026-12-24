use spook_engine::Page;
#[test]
fn scratch() {
    let mut page = Page::new(800.0, 600.0);
    page.load_html("<!doctype html><style>
      #b, #i { all: unset } :root { color-scheme: light dark }
      @property --n { syntax: '<length>'; inherits: false; initial-value: 3px }
      @scope (#s) to (.lim) { p { color: rgb(1, 2, 3) } :scope { width: 77px } }
      #ld { color: light-dark(rgb(1, 1, 1), rgb(2, 2, 2)); background-image: light-dark(none, none) }
      #f { --x: 1; width: if(style(--x: 1): 11px; else: 22px); height: if(media(width > 10px): 5px; else: 6px); margin-top: if(supports(display: grid): 7px; else: 8px) }
      #q { --t: dark } @container style(--t: dark) { #qq { color: rgb(9, 9, 9) } }
      #at { width: attr(data-w px, 5px); height: attr(data-h type(<length>), 6px) }
      #sib { width: calc(sibling-index() * 10px); height: calc(sibling-count() * 1px) }
      #reg { width: var(--n) }
      </style><button id=b>x</button><input id=i><div id=s><p id=p>a</p><div class=lim><p id=p2>a</p></div></div>
      <div id=ld></div><div id=f></div><div id=q><i id=qq></i></div><div id=at data-w=33 data-h=44px></div><section><b></b><div id=sib></div></section><div id=reg></div>", None);
    page.wait();
    for (id, names) in [
        ("b", "borderTopStyle borderTopWidth backgroundColor paddingLeft appearance display cursor"),
        ("i", "borderTopStyle borderTopWidth backgroundColor paddingLeft appearance display"),
        ("p", "color"),
        ("p2", "color"),
        ("s", "width"),
        ("ld", "color backgroundImage"),
        ("f", "width height marginTop"),
        ("qq", "color"),
        ("at", "width height"),
        ("sib", "width height"),
        ("reg", "width"),
    ] {
        println!("{id}: {}", page.evaluate(&format!("'{names}'.split(' ').map(n => n + '=' + getComputedStyle(document.getElementById('{id}'))[n]).join(' ')")).unwrap());
    }
    println!("{}", page.evaluate("[typeof CSS.registerProperty, typeof CSSScopeRule, typeof CSSPropertyRule, CSS.supports('width: if(else: 1px)'), CSS.supports('scrollbar-gutter: stable'), CSS.supports('text-overflow: \"x\"'), CSS.supports('field-sizing: content'), CSS.supports('image-rendering: pixelated'), CSS.supports('print-color-adjust: exact'), CSS.supports('resize: both'), CSS.supports('overflow-clip-margin: 5px')].join()").unwrap());
}
