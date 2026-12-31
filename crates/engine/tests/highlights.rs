//! Author-defined text highlights, including changes that require only paint.

use spook_engine::Page;

const WIDTH: u32 = 240;
const HEIGHT: u32 = 120;
type Pixel = [u8; 4];
const WHITE: Pixel = [255; 4];
const BLACK: Pixel = [0, 0, 0, 255];
const RED: Pixel = [255, 0, 0, 255];
const GREEN: Pixel = [0, 255, 0, 255];
const BLUE: Pixel = [0, 0, 255, 255];

fn load(html: &str) -> Page {
    let mut page = Page::new(WIDTH as f32, HEIGHT as f32);
    let start = "<!doctype html><style>*{margin:0;padding:0}body{font:20px/30px monospace}</style>";
    page.load_html(&format!("{start}{html}"), None);
    page.wait();
    page
}

fn draw(page: &mut Page) -> Vec<u8> {
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    assert!(page.render(&mut pixels, WIDTH, HEIGHT, 1.0));
    pixels
}

/// Sample the middle of each 12px character, above the ink or on its baseline.
fn row<const N: usize>(page: &mut Page, y: u32) -> [Pixel; N] {
    let pixels = draw(page);
    std::array::from_fn(|i| {
        let at = ((y * WIDTH + 6) as usize + i * 12) * 4;
        pixels[at..at + 4].try_into().unwrap()
    })
}

#[test]
fn moving_a_rotated_svg_range_across_a_surrogate_pair_keeps_the_whole_cell() {
    let mut page = load(
        "<style>text::highlight(note){background:lime;fill:red}</style>\
         <svg width='240' height='120'><text id='label' fill='blue'
         transform='translate(100 10) rotate(90)'>A😀B</text></svg>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = document.getElementById('label').firstChild, r = new Range();
         r.setStart(t,1); r.setEnd(t,3); CSS.highlights.set('note', new Highlight(r))",
    )
    .unwrap();
    let whole = draw(&mut page);
    assert!(whole.as_chunks::<4>().0.contains(&GREEN));
    page.evaluate("r.setEnd(t,2)").unwrap();
    assert!(page.needs_drawing());
    assert!(draw(&mut page) == whole);
    page.evaluate("r.collapse(false)").unwrap();
    assert!(draw(&mut page) == plain);
    page.evaluate("r.setEnd(t,3)").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("r.setStart(t,3); r.setEnd(t,4)").unwrap();
    let moved = draw(&mut page);
    assert!(moved != whole && moved != plain);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn transformed_svg_combining_marks_share_one_highlight_after_live_edits() {
    let mut page = load(
        "<style>text::highlight(note){background:rgba(255,0,0,.5);fill:blue}</style>\
         <svg width='240' height='120'><text id='label'
         transform='translate(15 45) scale(1.5)'>Xa\u{301}\u{323}Y</text></svg>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const labelText = document.getElementById('label'), t = labelText.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const base = span(1,2), mark = span(3,4), h = new Highlight(base);
         CSS.highlights.set('note',h)",
    )
    .unwrap();
    let once = draw(&mut page);
    assert!(once != plain);
    page.evaluate("h.add(mark)").unwrap();
    assert!(draw(&mut page) == once);
    page.evaluate("h.delete(base)").unwrap();
    assert!(draw(&mut page) == once);
    page.evaluate("t.insertData(0,'XX')").unwrap();
    assert!(page.needs_drawing());
    let shifted = draw(&mut page);
    assert!(shifted != once);
    assert_eq!(page.evaluate("[mark.startOffset,mark.endOffset].join()").unwrap(), "5,6");
    let mut fresh = load(
        "<style>text::highlight(note){background:rgba(255,0,0,.5);fill:blue}</style>\
         <svg width='240' height='120'><text id='label'
         transform='translate(15 45) scale(1.5)'>XXXa\u{301}\u{323}Y</text></svg>",
    );
    fresh
        .evaluate(
            "const t = document.getElementById('label').firstChild, r = new Range();
             r.setStart(t,3); r.setEnd(t,6); CSS.highlights.set('note',new Highlight(r))",
        )
        .unwrap();
    assert!(draw(&mut fresh) == shifted);
    page.evaluate("h.clear(); h.add(span(3,6))").unwrap();
    assert!(draw(&mut page) == shifted);
    page.evaluate("t.deleteData(0,2); labelText.setAttribute('transform','translate(90 45)')").unwrap();
    let transformed = draw(&mut page);
    assert!(transformed != shifted && transformed != once);
    page.evaluate("labelText.setAttribute('transform','translate(15 45) scale(1.5)')").unwrap();
    assert!(draw(&mut page) == once);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn custom_decoration_styles_match_ordinary_text_lines() {
    // Mirror css-highlight-api/painting/custom-highlight-painting-text-decoration-001.
    let base = "p{margin-top:16px;color:transparent;text-decoration-skip-ink:none}";
    let plain = draw(&mut load(&format!("<style>{base}</style><p>MMMMMMMM</p>")));
    for lines in ["underline", "overline", "line-through", "underline overline line-through"] {
        for style in ["solid", "double", "dotted", "dashed", "wavy"] {
            let value = format!("{style} red {lines}");
            let mut page = load(&format!(
                "<style>{base}p::highlight(note){{text-decoration:{value}}}</style>\
                 <p id=word>MMMMMMMM</p>"
            ));
            page.evaluate(
                "const r = new Range(); r.selectNodeContents(word);
                 CSS.highlights.set('note',new Highlight(r))",
            )
            .unwrap();
            let actual = draw(&mut page);
            let mut reference =
                load(&format!("<style>{base}p{{text-decoration:{value}}}</style><p>MMMMMMMM</p>"));
            let expected = draw(&mut reference);
            assert!(expected != plain, "empty reference for {value}");
            assert!(actual == expected, "custom decoration differs for {value}");
        }
    }
}

#[test]
fn highlights_say_how_far_their_underlines_are() {
    let base = "p{color:transparent;text-decoration-skip-ink:none;text-underline-offset:1px}";
    let show =
        "const r = new Range(); r.selectNodeContents(word); CSS.highlights.set('note',new Highlight(r)); 0";
    let line = |style: &str, offset: &str| {
        let rule = format!("text-decoration:{style} red underline;text-underline-offset:{offset}");
        draw(&mut load(&format!("<style>{base}p{{{rule}}}</style><p>MMMMMMMM</p>")))
    };
    for style in ["solid 3px", "wavy"] {
        let near = line(style, "1px");
        for offset in ["10px", "0.5em", "auto"] {
            // It comes from the highlight of the parent.
            let mut page = load(&format!(
                "<style>{base}body::highlight(note){{text-underline-offset:{offset}}}
                 p::highlight(note){{text-decoration:{style} red underline}}</style><p id=word>MMMMMMMM</p>"
            ));
            page.evaluate(show).unwrap();
            let expected = line(style, offset);
            assert!(offset == "auto" || expected != near, "{style} {offset}");
            assert!(draw(&mut page) == expected, "{style} {offset}");
        }
        // Without a rule it is that of the element.
        let mut page = load(&format!(
            "<style>{base}p::highlight(note){{text-decoration:{style} red underline}}</style>\
             <p id=word>MMMMMMMM</p>"
        ));
        page.evaluate(show).unwrap();
        assert!(draw(&mut page) == near, "{style}");
        let value = "getComputedStyle(word, '::highlight(note)').textUnderlineOffset";
        page.evaluate("document.styleSheets[1].insertRule('::highlight(note){text-underline-offset:.5em}')")
            .unwrap();
        assert_eq!(page.evaluate(value).as_deref(), Ok("10px"));
    }
}

#[test]
fn highlights_know_the_size_of_their_containers() {
    let base = "p{height:30px;color:transparent;text-decoration-skip-ink:none}
        div{container-type:size;width:200px;height:100px}.small{width:100px;height:50px}";
    let line = |rule: &str| {
        draw(&mut load(&format!("<style>{base}p{{text-decoration:red underline;{rule}}}</style><p>MMMM</p>")))
    };
    let large = line("text-decoration-thickness:4px;text-underline-offset:8px");
    let small = line("text-decoration-thickness:2px;text-underline-offset:4px");
    assert!(large != small);
    let show =
        "const r = new Range(); r.selectNodeContents(word); CSS.highlights.set('note',new Highlight(r)); 0";
    let rule = "::highlight(note){text-decoration:4cqh red underline;text-underline-offset:4cqw}";
    // The size of an element counts for its own highlights as well.
    for markup in ["<div id=box><p id=word>MMMM</p></div>", "<div id=box><div id=word>MMMM</div></div>"] {
        let own = "#word{color:transparent;text-decoration-skip-ink:none}";
        let mut page = load(&format!("<style>{base}{own}{rule}</style>{markup}"));
        page.evaluate(show).unwrap();
        assert!(draw(&mut page) == large, "{markup}");
        page.evaluate("box.className = word.className = 'small'; 0").unwrap();
        assert!(draw(&mut page) == small, "{markup}");
    }
    // Rules only for containers of some size.
    let mut page = load(&format!(
        "<style>{base}@container (width < 150px){{{rule}}}</style><div id=box><p id=word>MMMM</p></div>"
    ));
    page.evaluate(show).unwrap();
    let plain = draw(&mut load(&format!("<style>{base}</style><p>MMMM</p>")));
    assert!(draw(&mut page) == plain);
    page.evaluate("box.className = 'small'; 0").unwrap();
    assert!(draw(&mut page) == small);
    page.evaluate("box.className = ''; 0").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn wavy_current_color_keeps_its_phase_across_lower_ink_changes() {
    let mut page = load(
        "<style>p{color:blue;text-decoration-skip-ink:none;margin-top:16px}
         ::highlight(ink){color:red}
         ::highlight(line){text-decoration:overline wavy 2px}</style><p id=word>MMMMMMMM</p>",
    );
    page.evaluate(
        "const t = word.firstChild, r = new Range(), all = new Range();
         r.setStart(t,1); r.setEnd(t,5); all.selectNodeContents(t);
         const ink = new Highlight(r);
         CSS.highlights.set('ink',ink); CSS.highlights.set('line',new Highlight(all))",
    )
    .unwrap();
    let split = draw(&mut page);
    page.evaluate("ink.priority=2").unwrap();
    let uniform = draw(&mut page);
    // Only the wave changes color: the glyphs have identical ink in both frames.
    // The columns where the ink changes can have some of both colors.
    let mut changed = false;
    for (i, (a, b)) in split.as_chunks::<4>().0.iter().zip(uniform.as_chunks::<4>().0).enumerate() {
        let x = i % WIDTH as usize;
        if a != b && !(11..=13).contains(&x) && !(59..=61).contains(&x) {
            assert_eq!(*a, [b[2], b[1], b[0], b[3]]);
            changed = true;
        }
    }
    assert!(changed);
}

#[test]
fn custom_strikes_cross_selected_glyphs_in_priority_order() {
    let mut page = load(
        "<style>p{margin-top:12px}::highlight(a){text-decoration:line-through red 2px}
         ::highlight(b){text-decoration:line-through lime 2px}
         ::selection{color:white;background:blue}</style><p id=word>████</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const a = new Highlight(span(0,2)), b = new Highlight(span(1,3));
         CSS.highlights.set('a',a); CSS.highlights.set('b',b);
         getSelection().setBaseAndExtent(t,1,t,3)",
    )
    .unwrap();
    let y = (16..36).find(|&y| row::<4>(&mut page, y)[0] == RED).unwrap();
    assert_eq!(row::<4>(&mut page, y), [RED, GREEN, GREEN, BLACK]);
    assert_eq!(row::<4>(&mut page, 14), [WHITE, BLUE, BLUE, WHITE]);
    assert_eq!(row::<4>(&mut page, y + 4), [BLACK, WHITE, WHITE, BLACK]);
    page.evaluate("a.priority=3").unwrap();
    assert_eq!(row::<4>(&mut page, y), [RED, RED, GREEN, BLACK]);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert_eq!(row::<4>(&mut page, y), [BLACK, WHITE, WHITE, BLACK]);
}

#[test]
fn inherited_double_overline_uses_the_highlight_ink_on_a_partial_range() {
    let mut page = load(
        "<style>p{margin-top:16px;text-decoration-skip-ink:none}
         p::highlight(note){text-decoration-line:overline;color:lime}
         span::highlight(note){text-decoration-style:double;text-decoration-thickness:2px}
         span.off::highlight(note){text-decoration-line:none}</style>\
         <p><span id=word>MMMM</span></p>",
    );
    page.evaluate(
        "const r = new Range(); r.setStart(word.firstChild,1); r.setEnd(word.firstChild,3);
         CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    let decorated = draw(&mut page);
    page.evaluate("word.className='off'").unwrap();
    let reset = draw(&mut page);
    let mut bands = 0;
    let mut previous = false;
    for (a, b) in decorated
        .as_chunks::<{ WIDTH as usize * 4 }>()
        .0
        .iter()
        .zip(reset.as_chunks::<{ WIDTH as usize * 4 }>().0)
    {
        let changed = a != b;
        if changed {
            // An edge between pixels can touch the next column.
            assert_eq!(&a[..11 * 4], &b[..11 * 4]);
            assert_eq!(&a[37 * 4..], &b[37 * 4..]);
            assert!(a[18 * 4] < 255 && a[18 * 4 + 1] == 255);
        }
        if changed && !previous {
            bands += 1;
        }
        previous = changed;
    }
    assert_eq!(bands, 2);
}

#[test]
fn underline_longhands_inherit_separately_and_none_stops_the_parent_line() {
    let mut page = load(
        "<style>p{color:blue}p::highlight(note){text-decoration:underline red 2px}
         .override::highlight(note){text-decoration-color:lime}
         .reset::highlight(note){text-decoration-color:currentColor}
         .off::highlight(note){text-decoration-line:none}</style>\
         <p id=word>M<span class=override>M</span><span class=reset>M</span><span class=off>M</span></p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const r = new Range(); r.selectNodeContents(word);
         CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    let y = (16..30).find(|&y| row::<4>(&mut page, y)[0] == RED).unwrap();
    assert_eq!(row::<4>(&mut page, y), [RED, GREEN, BLUE, WHITE]);
    page.evaluate("word.querySelector('.override').className='off'").unwrap();
    assert_eq!(row::<4>(&mut page, y), [RED, WHITE, BLUE, WHITE]);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn wrapped_underline_current_color_tracks_only_lower_priority_ink() {
    let mut page = load(
        "<style>p{width:42px;color:blue}
         ::highlight(ink){color:red}
         ::highlight(line){text-decoration:underline currentColor 2px}
         ::highlight(top){text-decoration:underline lime 2px}</style><p id=word>MMM MMM</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const ink = new Highlight(span(2,5)), line = new Highlight(span(1,6));
         CSS.highlights.set('ink',ink); CSS.highlights.set('line',line)",
    )
    .unwrap();
    let y = (16..30).find(|&y| row::<3>(&mut page, y) == [WHITE, BLUE, RED]).unwrap();
    assert_eq!(row::<3>(&mut page, y + 30), [RED, BLUE, WHITE]);
    page.evaluate("ink.priority=2").unwrap();
    assert_eq!(row::<3>(&mut page, y), [WHITE, BLUE, BLUE]);
    assert_eq!(row::<3>(&mut page, y + 30), [BLUE, BLUE, WHITE]);
    page.evaluate("CSS.highlights.set('top',new Highlight(span(2,5)))").unwrap();
    assert_eq!(row::<3>(&mut page, y), [WHITE, BLUE, GREEN]);
    assert_eq!(row::<3>(&mut page, y + 30), [GREEN, BLUE, WHITE]);
    page.evaluate("line.priority=3").unwrap();
    assert_eq!(row::<3>(&mut page, y), [WHITE, BLUE, RED]);
    assert_eq!(row::<3>(&mut page, y + 30), [RED, BLUE, WHITE]);
}

#[test]
fn decoration_only_highlight_underlines_the_live_range_without_recoloring_text() {
    let mut page = load(
        "<style>::highlight(note){text-decoration:underline red;text-decoration-thickness:2px}</style>\
         <p id=word>MMMM</p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         r.setStart(t,1); r.setEnd(t,3); CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    let marked = draw(&mut page);
    let mut rows = Vec::new();
    for (y, pixels) in marked.as_chunks::<{ WIDTH as usize * 4 }>().0.iter().enumerate() {
        if pixels[18 * 4..19 * 4] == RED {
            rows.push(y as u32);
        }
    }
    // A fractional baseline can put the two edges on partially covered rows.
    assert!((1..=2).contains(&rows.len()));
    for y in rows {
        assert_eq!(row::<4>(&mut page, y), [WHITE, RED, RED, WHITE]);
    }
    for (old, new) in plain.as_chunks::<4>().0.iter().zip(marked.as_chunks::<4>().0) {
        if *old != WHITE {
            assert_eq!(new, old);
        }
    }
    page.evaluate("r.setStart(t,3); r.setEnd(t,4)").unwrap();
    let moved = draw(&mut page);
    assert!(moved != plain && moved != marked);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn selection_keeps_its_ink_and_background_above_a_custom_highlight() {
    let mut page = load(
        "<style>::highlight(note){color:red;background:lime;text-decoration-line:underline;
         text-decoration-thickness:2px}
         ::selection{color:white;background:blue}</style><p id=word>█ █</p>",
    );
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         r.selectNodeContents(t); CSS.highlights.set('note',new Highlight(r));
         getSelection().setBaseAndExtent(t,0,t,2)",
    )
    .unwrap();
    assert_eq!(row::<3>(&mut page, 2), [BLUE, BLUE, GREEN]);
    assert_eq!(row::<3>(&mut page, 15), [WHITE, BLUE, RED]);
    let selected = draw(&mut page);
    let line = (16..30).find(|&y| row::<3>(&mut page, y)[1] == RED).unwrap();
    page.evaluate("getSelection().removeAllRanges()").unwrap();
    assert_eq!(row::<3>(&mut page, 15), [RED, GREEN, RED]);
    assert_eq!(row::<3>(&mut page, line)[1], RED);
    assert!(draw(&mut page) != selected);
}

#[test]
fn wrapped_rtl_highlights_follow_logical_offsets_on_each_line() {
    let mut page = load(
        "<style>p{width:42px;text-align:left;direction:rtl;unicode-bidi:bidi-override}
         ::highlight(note){background:lime;color:red}
         ::selection{background:blue;color:transparent}</style><p id=word>███ ███</p>",
    );
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         r.setStart(t,1); r.setEnd(t,5); CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    let before = draw(&mut page);
    assert_eq!(row::<3>(&mut page, 2), [GREEN, GREEN, WHITE]);
    assert_eq!(row::<3>(&mut page, 32), [WHITE, WHITE, GREEN]);
    assert_eq!(row::<3>(&mut page, 15), [RED, RED, BLACK]);
    assert_eq!(row::<3>(&mut page, 45), [BLACK, BLACK, RED]);
    page.evaluate("getSelection().setBaseAndExtent(t,5,t,2)").unwrap();
    assert_eq!(row::<3>(&mut page, 15), [BLUE, RED, BLACK]);
    assert_eq!(row::<3>(&mut page, 45), [BLACK, BLACK, BLUE]);
    page.evaluate("getSelection().removeAllRanges()").unwrap();
    assert!(draw(&mut page) == before);
}

#[test]
fn mixed_bidi_selection_replaces_custom_ink_across_visual_runs() {
    let mut page = load(
        "<style>::highlight(note){background:lime;color:red}
         ::selection{background:blue;color:rgba(255,255,255,.5)}</style>\
         <p id=word>█אבA</p>",
    );
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         r.selectNodeContents(t); CSS.highlights.set('note',new Highlight(r));
         getSelection().setBaseAndExtent(t,0,t,2)",
    )
    .unwrap();
    let forward = draw(&mut page);
    // Logical alef is visually to the right of bet. Sample the background
    // without assuming a particular Hebrew fallback font or advance.
    let mut bands = Vec::new();
    let pixels = forward.as_chunks::<4>().0;
    for pixel in &pixels[(2 * WIDTH) as usize..(3 * WIDTH) as usize] {
        if (*pixel == BLUE || *pixel == GREEN) && bands.last() != Some(pixel) {
            bands.push(*pixel);
        }
    }
    assert_eq!(bands, [BLUE, GREEN, BLUE, GREEN]);
    let [red, green, blue, alpha] = row::<1>(&mut page, 15)[0];
    assert!((126..=129).contains(&red) && red == green);
    assert_eq!([blue, alpha], [255, 255]);
    page.evaluate("getSelection().setBaseAndExtent(t,2,t,0)").unwrap();
    assert!(draw(&mut page) == forward);
    page.evaluate("getSelection().removeAllRanges()").unwrap();
    assert_eq!(row::<1>(&mut page, 15), [RED]);
}

#[test]
fn collapsed_spaces_do_not_borrow_the_following_nonbreaking_space() {
    let mut page = load("<style>::highlight(note){background:lime}</style><p id=word>A  &nbsp;B</p>");
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         const move = (i,j) => { r.setStart(t,i); r.setEnd(t,j) };
         move(2,3); CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    assert!(draw(&mut page) == plain);
    page.evaluate("move(3,4)").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE, WHITE, GREEN, WHITE]);
    page.evaluate("move(1,3)").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE, GREEN, WHITE, WHITE]);
    page.evaluate("move(4,5)").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE, WHITE, WHITE, GREEN]);
}

#[test]
fn wrapped_highlight_skips_trimmed_spaces_and_follows_graphemes_after_reflow() {
    let mut page = load(
        "<style>::highlight(note){background:lime}p{width:32px}</style>\
         <p id=word>AB   a\u{301}D</p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild, r = new Range();
         r.setStart(t,2); r.setEnd(t,5); CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    assert!(draw(&mut page) == plain);
    page.evaluate("r.setStart(t,1); r.setEnd(t,6)").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE, GREEN, WHITE, WHITE]);
    assert_eq!(row::<4>(&mut page, 32), [GREEN, WHITE, WHITE, WHITE]);
    let wrapped = draw(&mut page);
    page.evaluate("r.setEnd(t,7)").unwrap();
    assert!(draw(&mut page) == wrapped);
    page.evaluate("word.style.width='120px'").unwrap();
    assert_eq!(row::<5>(&mut page, 2), [WHITE, GREEN, GREEN, GREEN, WHITE]);
    assert_eq!(row::<5>(&mut page, 32), [WHITE; 5]);
    page.evaluate("word.style.width='32px'").unwrap();
    assert!(draw(&mut page) == wrapped);
}

#[test]
fn html_highlights_cover_either_surrogate_half_without_tinting_neighbors() {
    let mut page = load("<style>::highlight(note){background:rgba(255,0,0,.5)}</style><p id=word>A😀B</p>");
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const r = span(1,3), h = new Highlight(r); CSS.highlights.set('note', h)",
    )
    .unwrap();
    let whole = draw(&mut page);
    assert!(whole != plain);
    page.evaluate("r.setEnd(t,2)").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("h.add(span(2,3))").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("h.delete(r)").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("h.clear(); h.add(span(2,2))").unwrap();
    assert!(draw(&mut page) == plain);
    page.evaluate("h.clear(); h.add(span(0,2)); h.add(span(2,4))").unwrap();
    let adjacent = draw(&mut page);
    page.evaluate("h.clear(); h.add(span(0,4))").unwrap();
    assert!(draw(&mut page) == adjacent);
    assert!(adjacent != whole);
}

#[test]
fn html_combining_ranges_union_after_expansion_but_distinct_layers_still_blend() {
    let mut page = load(
        "<style>::highlight(a){background:rgba(255,0,0,.5);color:blue}
         ::highlight(b){background:rgba(0,255,0,.5)}</style><p id=word>Xa\u{301}\u{323}Y</p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => new StaticRange({
             startContainer:t, startOffset:i, endContainer:t, endOffset:j
         });
         const a = new Highlight(span(1,4)); CSS.highlights.set('a',a)",
    )
    .unwrap();
    let whole = draw(&mut page);
    assert!(whole != plain);
    let [left, single, right] = row(&mut page, 2);
    assert_eq!([left, right], [WHITE; 2]);
    assert!(single[0] == 255 && (126..=129).contains(&single[1]));
    page.evaluate("a.clear(); a.add(span(3,4))").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("a.add(span(1,2))").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("a.add(span(2,4)); a.add(span(1,3))").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("CSS.highlights.set('b',new Highlight(span(2,3)))").unwrap();
    let mixed = row::<3>(&mut page, 2)[1];
    assert!((126..=129).contains(&mixed[0]) && (189..=193).contains(&mixed[1]));
    assert!((62..=65).contains(&mixed[2]));
    page.evaluate("CSS.highlights.delete('b')").unwrap();
    assert!(draw(&mut page) == whole);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn many_disjoint_svg_highlights_keep_fill_and_selection_on_a_long_label() {
    let mut page = load(
        "<style>text::highlight(tags){fill:red}text::selection{background:white;color:lime}</style>\
         <svg width='240' height='120'><text id='label' y='30' fill='blue'></text></svg>",
    );
    page.evaluate(
        "const labelText = document.getElementById('label');
         labelText.textContent = '█'.repeat(4096);
         const t = labelText.firstChild, tags = new Highlight();
         for (let i = 4094; i >= 0; i -= 2) {
             tags.add(new StaticRange({startContainer:t, startOffset:i, endContainer:t, endOffset:i+1}));
         }
         CSS.highlights.set('tags', tags);
         getSelection().setBaseAndExtent(t, 2, t, 4); 0",
    )
    .unwrap();
    assert_eq!(row::<6>(&mut page, 22), [RED, BLUE, GREEN, GREEN, RED, BLUE]);
    page.evaluate(
        "getSelection().removeAllRanges();
         labelText.setAttribute('x', -labelText.getStartPositionOfChar(4090).x); 0",
    )
    .unwrap();
    assert_eq!(row::<6>(&mut page, 22), [RED, BLUE, RED, BLUE, RED, BLUE]);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert_eq!(row::<6>(&mut page, 22), [BLUE; 6]);
}

#[test]
fn rotated_svg_highlight_ink_respects_layer_priority_and_selection() {
    let mut page = load(
        "<style>text::highlight(a){color:red}text::highlight(b){fill:lime}
         text::highlight(bg){background:yellow}text::selection{background:white;color:black}</style>\
         <svg width='240' height='120' style='display:block'>\
         <text id='word' transform='translate(100 10) rotate(90)' fill='blue'>MMMM</text></svg>",
    );
    let before = draw(&mut page);
    // Sample only fully covered glyph pixels, avoiding antialiased edges.
    let inks = |page: &mut Page| {
        let pixels = draw(page);
        let mut found = [None; 4];
        for (i, old) in before.as_chunks::<4>().0.iter().enumerate() {
            if *old != BLUE {
                continue;
            }
            let letter = (i / WIDTH as usize - 10) / 12;
            let pixel: Pixel = pixels[4 * i..4 * i + 4].try_into().unwrap();
            assert_eq!(*found[letter].get_or_insert(pixel), pixel);
        }
        found.map(Option::unwrap)
    };
    page.evaluate(
        "const t = document.getElementById('word').firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const a = new Highlight(span(1,3)), b = new Highlight(span(2,4));
         CSS.highlights.set('a',a); CSS.highlights.set('b',b);
         CSS.highlights.set('bg',new Highlight(span(0,4)))",
    )
    .unwrap();
    assert_eq!(inks(&mut page), [BLUE, RED, GREEN, GREEN]);
    page.evaluate("a.priority = 2").unwrap();
    assert_eq!(inks(&mut page), [BLUE, RED, RED, GREEN]);
    page.evaluate("getSelection().setBaseAndExtent(t,2,t,3)").unwrap();
    assert_eq!(inks(&mut page), [BLUE, RED, BLACK, GREEN]);
    page.evaluate("getSelection().removeAllRanges(); CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == before);
}

#[test]
fn transparent_svg_highlight_replaces_only_the_covered_gradient_glyph() {
    let mut page = load(
        "<style>text::highlight(hide){color:transparent}</style>\
         <svg width='240' height='120' style='display:block'>\
         <linearGradient id='ink'><stop stop-color='red'/>\
         <stop offset='1' stop-color='blue'/></linearGradient>\
         <text id='word' x='10' y='40' fill='url(#ink)'>MMM</text></svg>",
    );
    let before = draw(&mut page);
    page.evaluate(
        "const t = document.getElementById('word').firstChild, r = new Range();
         r.setStart(t,1); r.setEnd(t,2); CSS.highlights.set('hide',new Highlight(r))",
    )
    .unwrap();
    let after = draw(&mut page);
    let mut painted = [false; 3];
    for (i, old) in before.as_chunks::<4>().0.iter().enumerate() {
        let x = i % WIDTH as usize;
        let new = after.as_chunks::<4>().0[i];
        if *old != WHITE {
            painted[(x - 10) / 12] = true;
        }
        if (22..34).contains(&x) {
            assert_eq!(new, WHITE);
        } else {
            assert_eq!(new, *old);
        }
    }
    assert_eq!(painted, [true; 3]);
}

#[test]
fn transformed_svg_highlight_tracks_a_partial_range_under_selection_and_glyphs() {
    let mut page = load(
        "<style>text::highlight(note){background:lime}text::selection{background:red}</style>\
         <svg width='240' height='120' style='display:block'>\
         <text id='word' transform='translate(100 10) rotate(90)' fill='blue'>MMMM</text></svg>",
    );
    let before = draw(&mut page);
    page.evaluate(
        "const t = document.getElementById('word').firstChild, r = new Range();
         r.setStart(t,1); r.setEnd(t,3); CSS.highlights.set('note',new Highlight(r))",
    )
    .unwrap();
    let highlighted = draw(&mut page);
    let mut green = 0;
    let mut ink = 0;
    for (i, (old, new)) in before.as_chunks::<4>().0.iter().zip(highlighted.as_chunks::<4>().0).enumerate() {
        let (x, y) = (i as u32 % WIDTH, i as u32 / WIDTH);
        if *new == GREEN {
            green += 1;
            assert!((90..125).contains(&x) && (22..46).contains(&y), "{x},{y}");
        }
        if *old == BLUE && (22..46).contains(&y) {
            ink += 1;
            assert_eq!(*new, BLUE);
        }
    }
    assert!(green > 0 && ink > 0);
    page.evaluate("getSelection().setBaseAndExtent(t,1,t,2)").unwrap();
    let selected = draw(&mut page);
    let mut red = 0;
    for (i, pixel) in selected.as_chunks::<4>().0.iter().enumerate() {
        let y = i as u32 / WIDTH;
        if *pixel == RED {
            red += 1;
            assert!((22..34).contains(&y));
        }
        // The shared edge may cover part of a pixel at fractional advances.
        if y >= 35 {
            assert_eq!(pixel, &highlighted[i * 4..i * 4 + 4]);
        }
    }
    assert!(red > 0);
    page.evaluate("getSelection().removeAllRanges(); r.setStart(t,2)").unwrap();
    let moved = draw(&mut page);
    assert!(moved.as_chunks::<4>().0.contains(&GREEN));
    assert!(!moved.as_chunks::<4>().0[..33 * WIDTH as usize].contains(&GREEN));
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == before);
}

#[test]
fn svg_highlight_ranges_merge_within_layers_and_follow_priority_across_tspans() {
    let mut page = load(
        "<style>tspan::highlight(a){background:rgba(255,0,0,.5)}
         tspan::highlight(b){background:lime}</style>\
         <svg width='240' height='120' style='display:block'>\
         <text y='30' fill='none'><tspan id='one'>ab</tspan><tspan id='two'>cd</tspan></text></svg>",
    );
    page.evaluate(
        "const first = document.getElementById('one').firstChild;
         const last = document.getElementById('two').firstChild;
         const r = new Range(); r.setStart(first,1); r.setEnd(last,1);
         const a = new Highlight(r,r.cloneRange());
         CSS.highlights.set('a',a)",
    )
    .unwrap();
    let [left, first, second, right] = row(&mut page, 25);
    assert_eq!([left, right], [WHITE; 2]);
    assert_eq!(first, second);
    assert!(first[0] == 255 && (126..=129).contains(&first[1]));
    page.evaluate("CSS.highlights.set('b',new Highlight(r))").unwrap();
    assert_eq!(row::<4>(&mut page, 25), [WHITE, GREEN, GREEN, WHITE]);
    page.evaluate("a.priority = 1").unwrap();
    let mixed = row::<4>(&mut page, 25)[1];
    assert!((126..=129).contains(&mixed[0]) && (126..=129).contains(&mixed[1]) && mixed[2] == 0);
}

#[test]
fn only_pseudo_elements_that_exist_have_values() {
    let mut page = load(
        "<style>#a::highlight(foo){color:red} #a::selection{background:lime;text-shadow:blue 1em 0}\
         #a::target-text{color:lime} #a{font-size:10px;width:50px}</style><p id=a><b id=b>x</b></p>",
    );
    for (name, count) in [
        ("::highlight(foo", true),
        ("::BEFORE", true),
        (":before", true),
        ("before", true),
        ("::highlight( f\\\\6fo )", true),
        ("::view-transition-old(foo)", true),
        ("::search-text", true),
        ("::spelling-error", true),
        (":search-text", false),
        ("::before(foo)", false),
        ("::highlight", false),
        ("::highlight(foo))", false),
        (":highlight(foo)", false),
        (":::highlight(foo)", false),
        ("::highlight(foo).a", false),
        ("::view-transition-old(*)", false),
        (":checkmark", false),
        ("::part(foo)", false),
        ("::slotted(foo)", false),
    ] {
        let script = format!("[getComputedStyle(a, '{name}')].every(s => s.length > 0 && s.width != '')");
        assert_eq!(page.evaluate(&script), Ok(count.to_string()), "{name}");
    }
    let values = "['::highlight(foo)', '::selection', '::target-text'].map(name => {\
                  const s = getComputedStyle(b, name); return [s.color, s.backgroundColor, s.textShadow].join('/') })\
                  .join('; ')";
    assert_eq!(
        page.evaluate(values).as_deref(),
        Ok("rgb(255, 0, 0)/rgba(0, 0, 0, 0)/none; \
            rgb(0, 0, 0)/rgb(0, 255, 0)/rgb(0, 0, 255) 10px 0px 0px; \
            rgb(0, 255, 0)/rgba(0, 0, 0, 0)/none")
    );
}

#[test]
fn moving_a_range_and_restyling_only_the_highlight_repaint() {
    let mut page = load(
        "<style>.word::highlight(Tag){background:var(--mark,#0f0);color:red}
                .other::highlight(Tag){color:blue} ::highlight(tag){background:blue}</style>\
         <p id=word class=word>████</p>",
    );
    let before = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild, r = new Range(), h = new Highlight(r);
         r.setStart(t, 1); r.setEnd(t, 3); CSS.highlights.set('Tag', h)",
    )
    .unwrap();
    assert!(page.needs_drawing());
    assert_eq!(row::<4>(&mut page, 2), [WHITE, GREEN, GREEN, WHITE]);
    assert_eq!(row::<4>(&mut page, 15), [BLACK, RED, RED, BLACK]);
    assert_eq!(
        page.evaluate(
            "const css = getComputedStyle(word, '::HIGHLIGHT(Tag)');
             css.color + '/' + getComputedStyle(word, '::highlight(tag)').backgroundColor",
        )
        .unwrap(),
        "rgb(255, 0, 0)/rgb(0, 0, 255)"
    );
    page.evaluate("r.setStart(t, 2)").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(row::<4>(&mut page, 2), [WHITE, WHITE, GREEN, WHITE]);
    page.evaluate("word.classList.add('other')").unwrap();
    assert_eq!(row::<4>(&mut page, 15), [BLACK, BLACK, BLUE, BLACK]);
    page.evaluate("word.style.setProperty('--mark', 'red')").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE, WHITE, RED, WHITE]);
    assert_eq!(page.evaluate("css.backgroundColor").unwrap(), "rgb(255, 0, 0)");
    page.evaluate("CSS.highlights.delete('Tag')").unwrap();
    assert!(page.needs_drawing());
    assert!(draw(&mut page) == before);
    assert_eq!(page.selected_text(), None);
}

#[test]
fn equal_highlight_colors_leave_glyph_edges_intact_and_can_cover_other_ink() {
    let mut page = load(
        "<style>p{font:17px/1 serif;color:lime;background:green}
         ::highlight(same){color:currentColor}::highlight(different){color:blue}</style>
         <p id=word>example - a partial highlight</p>",
    );
    let original = draw(&mut page);
    page.evaluate(
        "const r = new Range(); r.setStart(word.firstChild, 0); r.setEnd(word.firstChild, 7);
         const same = new Highlight(r), other = new Highlight(r);
         CSS.highlights.set('same',same)",
    )
    .unwrap();
    assert!(draw(&mut page) == original);
    page.evaluate("CSS.highlights.set('different',other)").unwrap();
    let blue = |page: &mut Page| draw(page).as_chunks::<4>().0.iter().any(|p| p[2] > p[1]);
    assert!(blue(&mut page));
    let different = draw(&mut page);
    page.evaluate("same.priority = 1").unwrap();
    assert!(draw(&mut page) == different);
}

#[test]
fn highlight_defaults_inherit_the_parent_highlight_or_use_the_originating_text() {
    let mut page = load(
        "<style>p{color:lime}p::highlight(parent){color:blue}
         span::highlight(parent){color:inherit}::highlight(reset){color:initial;background:currentColor}
         ::highlight(follow){color:currentColor;background:currentColor}
         ::highlight(implicit){color:unset}::highlight(inherited){color:inherit}</style>
         <p><span id=word>█████</span></p>",
    );
    let result = page.evaluate(
        "['parent','reset','follow','implicit','inherited'].map((name,i)=>{
           const r=new Range();r.setStart(word.firstChild,i);r.setEnd(word.firstChild,i+1);
           CSS.highlights.set(name,new Highlight(r));
           const s=getComputedStyle(word,'::highlight('+name+')');
           return [s.color,s.backgroundColor].join('/')
         }).join('|')",
    );
    assert_eq!(
        result.unwrap(),
        "rgb(0, 0, 255)/rgba(0, 0, 0, 0)|rgb(0, 0, 0)/rgb(0, 0, 0)|\
         rgb(0, 255, 0)/rgb(0, 255, 0)|rgb(0, 255, 0)/rgba(0, 0, 0, 0)|rgb(0, 255, 0)/rgba(0, 0, 0, 0)"
    );
    assert_eq!(row::<5>(&mut page, 2), [WHITE, BLACK, GREEN, WHITE, WHITE]);
    assert_eq!(row::<5>(&mut page, 15), [BLUE, BLACK, GREEN, GREEN, GREEN]);
}

#[test]
fn overlaps_paint_once_per_name_and_priority_orders_the_layers() {
    let mut page = load(
        "<style>::highlight(a){background:rgba(255,0,0,.5);color:blue}
                ::highlight(b){background:lime;color:transparent}</style><p id=word>█████</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const range = (i, j) => { const r = new Range(); r.setStart(t, i); r.setEnd(t, j); return r };
         const last = range(4, 5), a = new Highlight(range(1, 3), last, range(0, 2));
         const b = new Highlight(range(1, 2));
         CSS.highlights.set('a', a)",
    )
    .unwrap();
    let [single, overlap, next, gap, end] = row(&mut page, 2);
    assert!(single[0] == 255 && (126..=129).contains(&single[1]));
    assert_eq!([overlap, next, gap, end], [single, single, WHITE, single]);
    page.evaluate("CSS.highlights.set('b', b)").unwrap();
    assert_eq!(row::<5>(&mut page, 15), [BLUE, GREEN, BLUE, BLACK, BLUE]);
    page.evaluate("a.priority = 1").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(row::<5>(&mut page, 15), [BLUE, BLUE, BLUE, BLACK, BLUE]);
    page.evaluate("a.priority = 0; CSS.highlights.delete('a'); CSS.highlights.set('a', a)").unwrap();
    assert_eq!(row::<5>(&mut page, 15), [BLUE, BLUE, BLUE, BLACK, BLUE]);
    page.evaluate("a.delete(last); b.clear()").unwrap();
    assert_eq!(row::<5>(&mut page, 2), [single, single, single, WHITE, WHITE]);
    page.evaluate("a.clear(); b.add(last)").unwrap();
    assert_eq!(row::<5>(&mut page, 2), [WHITE, WHITE, WHITE, WHITE, GREEN]);
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert_eq!(row::<5>(&mut page, 2), [WHITE; 5]);
}

#[test]
fn static_ranges_are_validated_again_after_edits_and_cross_element_boundaries() {
    let mut page = load(
        "<style>div::highlight(note){background:lime}span::highlight(note){background:blue}</style>\
         <div id=editor>aa<span>bb</span>cc</div>",
    );
    page.evaluate(
        "const first = editor.firstChild, last = editor.lastChild;
         const span = (startContainer, startOffset, endContainer, endOffset) =>
             new StaticRange({startContainer, startOffset, endContainer, endOffset});
         const h = new Highlight(span(first, 1, last, 1), span(first, 0, last, 99),
                                 span(last, 1, first, 0), span(first, 0, first, 0),
                                 span(first, 0, document.createTextNode('other'), 2));
         CSS.highlights.set('note', h)",
    )
    .unwrap();
    assert_eq!(row::<6>(&mut page, 2), [WHITE, GREEN, BLUE, BLUE, GREEN, WHITE]);
    page.evaluate("last.deleteData(0, 2)").unwrap();
    assert_eq!(row::<4>(&mut page, 2), [WHITE; 4]);
    page.evaluate("last.appendData('cc')").unwrap();
    assert_eq!(row::<6>(&mut page, 2), [WHITE, GREEN, BLUE, BLUE, GREEN, WHITE]);
    page.evaluate("h.clear(); h.add(span(editor, 1, editor, 2))").unwrap();
    assert_eq!(row::<6>(&mut page, 2), [WHITE, WHITE, BLUE, BLUE, WHITE, WHITE]);
}

#[test]
fn only_the_registry_of_the_window_showing_the_range_can_paint_it() {
    let mut page = load(
        "<style>::highlight(note){background:red}</style><p>abc</p>\
         <iframe style='display:block;border:0;width:120px;height:60px' srcdoc='<!doctype html>\
         <style>body{margin:0;font:20px/30px monospace}::highlight(note){background:lime}</style>\
         <body>abc'></iframe>",
    );
    page.evaluate(
        "const child = frames[0], text = child.document.body.firstChild, r = new child.Range();
         r.selectNodeContents(text);
         const h = new Highlight(r);
         CSS.highlights.set('note', h)",
    )
    .unwrap();
    assert_eq!(row::<3>(&mut page, 2), [WHITE; 3]);
    assert_eq!(row::<3>(&mut page, 32), [WHITE; 3]);
    page.evaluate("child.CSS.highlights.set('note', h)").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(row::<3>(&mut page, 32), [GREEN; 3]);
    page.evaluate("CSS.highlights.clear(); r.setStart(text, 1)").unwrap();
    assert_eq!(row::<3>(&mut page, 32), [WHITE, GREEN, GREEN]);
    page.evaluate("child.CSS.highlights.clear()").unwrap();
    assert!(page.needs_drawing());
    assert_eq!(row::<3>(&mut page, 32), [WHITE; 3]);
}

#[test]
fn highlights_follow_edits_but_leave_selection_controls_and_find_alone() {
    let mut page = load(
        "<style>::highlight(note){background:lime}::selection{background:red}</style>\
         <p id=word>ghost</p><textarea style='display:block'>other</textarea>",
    );
    let before = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild, r = new Range(); r.selectNodeContents(t);
         const all = new Range(); all.selectNodeContents(document.querySelector('textarea'));
         CSS.highlights.set('note', new Highlight(r, all)); t.insertData(0, 'a')",
    )
    .unwrap();
    assert_eq!(row::<6>(&mut page, 2), [GREEN; 6]);
    let controls = (30 * WIDTH * 4) as usize;
    assert!(draw(&mut page)[controls..] == before[controls..]);
    assert_eq!(page.selected_text(), None);
    page.evaluate("getSelection().setBaseAndExtent(t, 1, t, 3)").unwrap();
    assert_eq!(page.selected_text().as_deref(), Some("gh"));
    assert_eq!(row::<6>(&mut page, 2), [GREEN, RED, RED, GREEN, GREEN, GREEN]);
    assert_eq!(page.find("ghost").count, 1);
    let found = draw(&mut page);
    assert!(found.as_chunks::<4>().0.contains(&[255, 159, 67, 255]));
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert_eq!(page.found().count, 1);
    assert_eq!(page.selected_text().as_deref(), Some("gh"));
}

const PINK: Pixel = [255, 0, 255, 255];

/// The colors in the middle of the first four letters in every row where the
/// first is blue, along with how many lines these rows make up.
fn blue_lines(page: &mut Page) -> (usize, Vec<[Pixel; 4]>) {
    let pixels = draw(page);
    let at = |y: u32, i: u32| pixels.as_chunks::<4>().0[(y * WIDTH + 6 + i * 12) as usize];
    let rows: Vec<u32> = (0..60).filter(|&y| at(y, 0) == BLUE).collect();
    let bands = rows.chunk_by(|a, b| a + 1 == *b).count();
    (bands, rows.iter().map(|&y| [0, 1, 2, 3].map(|i| at(y, i))).collect())
}

#[test]
fn own_lines_take_the_ink_of_the_top_layer_that_has_one() {
    // No letters, so that only the lines are seen.
    let mut page = load(
        "<style>p{margin-top:16px;text-decoration:underline overline line-through blue 2px}
         ::highlight(a){color:red}::highlight(b){color:lime}
         ::highlight(back){background:white}::highlight(current){color:currentColor}
         ::selection{background:white}.ink::selection{color:#f0f}</style>\
         <p id=word>&nbsp;&nbsp;&nbsp;&nbsp;</p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const a = new Highlight(span(1,3)), b = new Highlight(span(2,3));
         const back = new Highlight(span(0,4)), current = new Highlight(span(1,2));
         back.priority = 5; current.priority = 6;
         CSS.highlights.set('a',a); CSS.highlights.set('b',b); CSS.highlights.set('back',back)",
    )
    .unwrap();
    for (action, colors) in [
        ("", [BLUE, RED, GREEN, BLUE]),
        ("a.priority = 1", [BLUE, RED, RED, BLUE]),
        // The color of the layer below, which its lines keep as well.
        ("CSS.highlights.set('current',current)", [BLUE, RED, RED, BLUE]),
        ("CSS.highlights.delete('current')", [BLUE, RED, RED, BLUE]),
        // Without a color, selected text looks as if it had no highlight.
        ("getSelection().setBaseAndExtent(t,2,t,4)", [BLUE, RED, BLUE, BLUE]),
        ("word.className = 'ink'", [BLUE, RED, PINK, PINK]),
        ("getSelection().removeAllRanges()", [BLUE, RED, RED, BLUE]),
        ("a.clear()", [BLUE, BLUE, GREEN, BLUE]),
    ] {
        page.evaluate(action).unwrap();
        let (bands, rows) = blue_lines(&mut page);
        assert_eq!(bands, 3, "{action}");
        for row in rows {
            assert_eq!(row, colors, "{action}");
        }
    }
    page.evaluate("CSS.highlights.clear()").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn recolored_lines_match_ordinary_ones_of_every_kind() {
    let base = "p{margin-top:16px;color:red}::selection{background:transparent;color:blue}\
                ::highlight(note){color:blue}";
    for lines in ["underline", "overline", "line-through"] {
        for style in ["solid", "double", "dotted", "dashed", "wavy"] {
            let page = |own: &str| load(&format!("<style>{base}p{{{own}}}</style><p id=word>Mgpq MMM</p>"));
            let mut expected = page(&format!("color:blue;text-decoration:{style} blue {lines}"));
            let expected = draw(&mut expected);
            let mut actual = page(&format!("text-decoration:{style} lime {lines}"));
            assert!(draw(&mut actual) != expected);
            actual.evaluate("getSelection().selectAllChildren(word)").unwrap();
            assert!(draw(&mut actual) == expected, "selected {style} {lines}");
            actual
                .evaluate(
                    "getSelection().removeAllRanges();
                     const r = new Range(); r.selectNodeContents(word);
                     CSS.highlights.set('note',new Highlight(r))",
                )
                .unwrap();
            assert!(draw(&mut actual) == expected, "highlighted {style} {lines}");
        }
    }
}

#[test]
fn translucent_selection_replaces_the_text_and_recolors_its_lines() {
    // Mirror css-pseudo/highlight-painting-003 and 004, on the whole text.
    let base = "p{margin-top:16px;line-height:normal;text-decoration-skip-ink:none}";
    let (green, purple, blue) = ("#38e038c0", "#663399c0", "#3838e0c0");
    for (own, added) in [("solid line-through", "solid underline"), ("wavy underline", "wavy line-through")] {
        let mut page = load(&format!(
            "<style>{base}p{{color:#e03838c0;text-decoration:#c0c000c0 {own}}}
             p::selection{{background:{green};color:{purple};text-decoration:{blue} {added}}}</style>\
             <p id=word>quick</p>"
        ));
        let plain = draw(&mut page);
        page.evaluate("getSelection().selectAllChildren(word)").unwrap();
        let mut reference = load(&format!(
            "<style>{base}p{{color:{purple};text-decoration:{purple} {own}}}
             span{{background:{green};text-decoration:{blue} {added}}}</style>\
             <p><span>quick</span></p>"
        ));
        assert!(draw(&mut page) == draw(&mut reference), "{own}, {added}");
        page.evaluate("getSelection().removeAllRanges()").unwrap();
        assert!(draw(&mut page) == plain);
    }
}

#[test]
fn selection_lines_in_current_color_take_the_ink_below() {
    // Mirror css-pseudo/highlight-painting-currentcolor-003 and 003b.
    let mut page = load(
        "<style>p{color:blue}::highlight(a){color:red}::highlight(b){color:lime}
         ::selection{color:currentColor;background:white;text-decoration:underline 2px}
         .ink::selection{color:#f0f}.off::selection{text-decoration-line:none}</style>\
         <p id=word>&nbsp;&nbsp;&nbsp;&nbsp;</p>",
    );
    let plain = draw(&mut page);
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         CSS.highlights.set('a',new Highlight(span(1,2)));
         CSS.highlights.set('b',new Highlight(span(2,3)));
         getSelection().selectAllChildren(word)",
    )
    .unwrap();
    let (bands, rows) = blue_lines(&mut page);
    assert_eq!(bands, 1);
    assert!(rows.iter().all(|row| *row == [BLUE, RED, GREEN, BLUE]), "{rows:?}");
    let y = (16..30).find(|&y| row::<1>(&mut page, y) == [BLUE]).unwrap();
    page.evaluate("word.className = 'ink'").unwrap();
    assert_eq!(row::<5>(&mut page, y), [PINK, PINK, PINK, PINK, WHITE]);
    page.evaluate("word.className = 'off'").unwrap();
    assert!(draw(&mut page) == plain);
}

#[test]
fn current_color_layers_take_the_ink_of_the_next_layer_below() {
    // Mirror css-pseudo/highlight-painting-currentcolor-001, 002 and 002b.
    let mut page = load(
        "<style>p{color:blue}::highlight(a){color:red}::highlight(b){color:lime}
         ::highlight(same){color:currentColor;background:currentColor}
         ::highlight(over){color:currentColor}
         ::selection{color:currentColor;background:currentColor}
         .ink::selection{color:#f0f}</style><p id=word>████</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const same = new Highlight(span(0,4)), over = new Highlight(span(0,4));
         CSS.highlights.set('a',new Highlight(span(1,2)));
         CSS.highlights.set('b',new Highlight(span(2,3)));
         CSS.highlights.set('same',same)",
    )
    .unwrap();
    let below = [BLUE, RED, GREEN, BLUE];
    for (action, background, ink) in [
        ("", below, below),
        ("CSS.highlights.set('over',over)", below, below),
        // Nothing with a color is below it, so it has that of the element.
        ("same.priority = -1", [BLUE; 4], below),
        ("getSelection().selectAllChildren(word)", below, below),
        ("word.className = 'ink'", [PINK; 4], [PINK; 4]),
    ] {
        page.evaluate(action).unwrap();
        assert_eq!(row::<4>(&mut page, 2), background, "{action}");
        assert_eq!(row::<4>(&mut page, 15), ink, "{action}");
    }
}

#[test]
fn selection_rules_without_colors_keep_the_default_ones() {
    let page = |rule: &str| {
        let mut page =
            load(&format!("<style>::highlight(a){{color:red}}{rule}</style><p id=word>██&nbsp;&nbsp;</p>"));
        page.evaluate(
            "const t = word.firstChild, r = new Range();
             r.setStart(t,0); r.setEnd(t,1); CSS.highlights.set('a',new Highlight(r));
             getSelection().selectAllChildren(word)",
        )
        .unwrap();
        page
    };
    let mut plain = page("");
    let mut lined = page("::selection{text-decoration:underline lime 2px}");
    assert_eq!(row::<4>(&mut lined, 2), row::<4>(&mut plain, 2));
    assert_eq!(row::<4>(&mut lined, 15), row::<4>(&mut plain, 15));
    assert_eq!(row::<2>(&mut lined, 15), [RED, BLACK]);
    assert!((16..30).any(|y| row::<4>(&mut lined, y)[3] == GREEN));
}

#[test]
fn highlight_shadows_match_those_of_an_element() {
    let base = "p{margin-top:16px;text-decoration:underline wavy;text-emphasis:'a'}\
                ::selection{background:transparent}";
    for shadow in ["2px 3px red", "0 40px", "3px 30px 4px rgba(0,0,255,.5), -2px 40px lime, 1px 1px 2px"] {
        let page = |rules: &str| load(&format!("<style>{base}{rules}</style><p id=word>Mgpq MMM</p>"));
        let plain = draw(&mut page(""));
        let expected = draw(&mut page(&format!("p{{text-shadow:{shadow}}}")));
        assert!(expected != plain);
        let mut selected = page(&format!("p::selection{{text-shadow:{shadow}}}"));
        selected.evaluate("getSelection().selectAllChildren(word)").unwrap();
        assert!(draw(&mut selected) == expected, "selected {shadow}");
        let mut custom = page(&format!("p::highlight(note){{text-shadow:{shadow}}}"));
        custom
            .evaluate(
                "const r = new Range(); r.selectNodeContents(word);
                 CSS.highlights.set('note',new Highlight(r))",
            )
            .unwrap();
        assert!(draw(&mut custom) == expected, "highlighted {shadow}");
        custom.evaluate("CSS.highlights.clear()").unwrap();
        assert!(draw(&mut custom) == plain);
    }
}

#[test]
fn current_color_shadows_take_the_ink_below() {
    // Mirror css-pseudo/highlight-painting-currentcolor-004, 004a and 004b.
    let mut page = load(
        "<style>p{color:blue}::highlight(a){color:red}::highlight(b){color:lime}
         ::selection{color:currentColor;background:white;text-shadow:0 30px #f0f, 0 60px currentColor}
         .ink::selection{color:black}.off::selection{text-shadow:none}</style><p id=word>████</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         CSS.highlights.set('a',new Highlight(span(1,2)));
         CSS.highlights.set('b',new Highlight(span(2,3)))",
    )
    .unwrap();
    let below = [BLUE, RED, GREEN, BLUE];
    for (action, ink, explicit, current) in [
        ("", below, [WHITE; 4], [WHITE; 4]),
        ("getSelection().selectAllChildren(word)", below, [PINK; 4], below),
        (
            "getSelection().setBaseAndExtent(t,1,t,3)",
            below,
            [WHITE, PINK, PINK, WHITE],
            [WHITE, RED, GREEN, WHITE],
        ),
        (
            "word.className = 'ink'",
            [BLUE, BLACK, BLACK, BLUE],
            [WHITE, PINK, PINK, WHITE],
            [WHITE, BLACK, BLACK, WHITE],
        ),
        ("word.className = 'off'", below, [WHITE; 4], [WHITE; 4]),
    ] {
        page.evaluate(action).unwrap();
        assert_eq!(row::<4>(&mut page, 15), ink, "{action}");
        assert_eq!(row::<4>(&mut page, 45), explicit, "{action}");
        assert_eq!(row::<4>(&mut page, 75), current, "{action}");
    }
}

#[test]
fn highlight_shadows_are_between_their_background_and_the_next() {
    // Only the first letter has ink. Its shadow falls on the third.
    let mut page = load(
        "<style>::highlight(a){background:lime;text-shadow:24px 0 red}::highlight(b){background:blue}
         ::selection{background:white}</style><p id=word>█&nbsp;&nbsp;&nbsp;</p>",
    );
    page.evaluate(
        "const t = word.firstChild;
         const span = (i,j) => {const r = new Range(); r.setStart(t,i); r.setEnd(t,j); return r};
         const b = new Highlight(span(2,3));
         CSS.highlights.set('a',new Highlight(span(0,1),span(2,4)))",
    )
    .unwrap();
    for (action, colors) in [
        // Other parts of the same layer do not cover it either.
        ("", [BLACK, WHITE, RED, GREEN]),
        ("CSS.highlights.set('b',b)", [BLACK, WHITE, BLUE, GREEN]),
        ("b.priority = -1", [BLACK, WHITE, RED, GREEN]),
        ("getSelection().setBaseAndExtent(t,2,t,3)", [BLACK, WHITE, WHITE, GREEN]),
    ] {
        page.evaluate(action).unwrap();
        assert_eq!(row::<4>(&mut page, 15), colors, "{action}");
    }
}

#[test]
fn part_of_a_text_casts_only_its_own_shadow() {
    let html = |rules: &str| format!("<style>{rules}</style><p id=word>MgMM</p>");
    let whole = draw(&mut load(&html("p{text-shadow:0 40px red}")));
    let cover = "const r = new Range(); r.setStart(word.firstChild,1); r.setEnd(word.firstChild,3);
                 CSS.highlights.set('note',new Highlight(r))";
    let mut page = load(&html("::highlight(note){text-shadow:0 40px red}"));
    page.evaluate(cover).unwrap();
    let mut seen = false;
    for (i, (a, b)) in draw(&mut page).as_chunks::<4>().0.iter().zip(whole.as_chunks::<4>().0).enumerate() {
        let (x, y) = (i % WIDTH as usize, i / WIDTH as usize);
        // Next to the edges letters can reach over a little.
        match x {
            10..=13 | 34..=38 if y >= 36 => {}
            14..=33 => {
                assert_eq!(a, b, "{x}, {y}");
                seen |= y >= 36 && *a != WHITE;
            }
            _ if y >= 36 => assert_eq!(*a, WHITE, "{x}, {y}"),
            _ => assert_eq!(a, b, "{x}, {y}"),
        }
    }
    assert!(seen);
    // Soft edges go on beyond the letters.
    let mut page = load("<style>::highlight(note){text-shadow:0 40px 8px red}</style><p id=word>████</p>");
    page.evaluate(cover).unwrap();
    let pixels = draw(&mut page);
    let green = |x: u32| pixels.as_chunks::<4>().0[(55 * WIDTH + x) as usize][1];
    assert!(green(24) < green(14) && green(14) < green(9) && green(9) < 255);
    assert!(green(34) < green(39) && green(39) < 255);
    assert_eq!(green(60), 255);
}
