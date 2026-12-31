use spook_dom::{Attribute, Document, Element, Mode, Namespace, NodeData, NodeId};
use spook_html::{
    Options, Parser, Step, parse, parse_cue_text, parse_fragment, parse_xml, parse_xml_fragment,
    serialize_xml,
};

/// Compact text form of a tree: `div.x(p("hi"))`.
fn dump(doc: &Document, id: NodeId) -> String {
    let inner = doc.children(id).map(|c| dump(doc, c)).collect::<Vec<_>>().join(" ");
    match doc.data(id).unwrap() {
        NodeData::Document(_) | NodeData::Fragment | NodeData::ShadowRoot { .. } => inner,
        NodeData::Doctype { name, .. } => format!("!{name}"),
        NodeData::Element(e) if inner.is_empty() => e.name.clone(),
        NodeData::Element(e) => format!("{}({inner})", e.name),
        NodeData::Text(t) | NodeData::CData(t) => format!("{t:?}"),
        NodeData::Attribute { .. } => unreachable!("attributes are not in the tree"),
        NodeData::ProcessingInstruction { target, data } => format!("<?{target} {data}>"),
        NodeData::Comment(t) => format!("<!{t}>"),
    }
}

#[track_caller]
fn check(html: &str, expected: &str) {
    let doc = parse(html);
    assert_eq!(dump(&doc, doc.root()), expected, "for {html:?}");
}

/// Same, looking only inside `<body>`.
#[track_caller]
fn body(html: &str, expected: &str) {
    check(html, &format!("html(head body({expected}))"));
}

#[test]
fn xml_documents() {
    let xml = |text: &str| {
        let doc = parse_xml(text);
        dump(&doc, doc.root())
    };
    let page = "<?xml version='1.0'?><!DOCTYPE html [<!ENTITY a '>'>]>\n<html xmlns='x'><style><![CDATA[a>b{}]]></style>\
                <div/><p>1 &lt; 2<br/></p></html>";
    assert!(xml(page).ends_with(r#"!html html(style("a>b{}") div p("1 < 2" br))"#), "{}", xml(page));
    // Nothing after an error is kept.
    assert_eq!(xml("<a><b>x</a>y"), r#"a(b("x"))"#);
    assert_eq!(xml("<x:a/>"), "");
    let entities = "<!DOCTYPE a [<!ENTITY b '1&#38;lt;<c/>'><!ENTITY d '&b;&b;'>]><a>&b;</a>";
    assert_eq!(xml(entities), r#"!a a("1<" c)"#);
    // Documents of these kinds know the entities of HTML.
    for version in ["1.0", "1.1", "1.2"] {
        let mobile =
            format!("<!DOCTYPE a PUBLIC '-//WAPFORUM//DTD XHTML Mobile {version}//EN' 'x'><a>&eacute;</a>");
        assert!(xml(&mobile).ends_with("a(\"é\")"), "{version}");
    }
}

#[test]
fn xml_fragments_require_valid_namespaces_and_characters() {
    let mut doc = Document::new();
    for bad in [
        "<xmlns:part/>",
        "<r xmlns:xmlns='urn:x'/>",
        "<r xmlns:xml='urn:x'/>",
        "<r xmlns:p='http://www.w3.org/XML/1998/namespace'/>",
        "<r xmlns='http://www.w3.org/XML/1998/namespace'/>",
        "<r xmlns:p='http://www.w3.org/2000/xmlns/'/>",
        "<r xmlns='http://www.w3.org/2000/xmlns/'/>",
        "<r xmlns:p=''/>",
        "<r xmlns:p='urn:x' xmlns:q='urn:x' p:id='1' q:id='2'/>",
        "<?xml version='1.0'?><r/>",
        "<?p:target data?>",
        "<r>\0</r>",
        "<r a='\u{b}'/>",
        "<!--\u{fffe}-->",
        "<![CDATA[\u{ffff}]]>",
        "&#xFFFF;",
        "&#65534;",
        "&#+65;",
        "&#x+41;",
    ] {
        assert!(parse_xml_fragment(&mut doc, &[], bad).is_err(), "{bad:?}");
    }
    let valid = "<r xmlns:xml='http://www.w3.org/XML/1998/namespace' xml:lang='en'/>";
    let fragment = parse_xml_fragment(&mut doc, &[], valid).unwrap();
    assert_eq!(serialize_xml(&doc, fragment), r#"<r xml:lang="en"/>"#);
}

#[test]
fn xml_text_and_attribute_whitespace_survive_reparsing() {
    let markup = "<r a=\"&#9;&#10;&#13;&quot;&amp;&lt;&gt;\">&#13;\n👻</r>";
    let mut doc = parse_xml(&format!("\u{feff}<?xml version='1.0'?>{markup}"));
    let serialized = serialize_xml(&doc, doc.root());
    assert_eq!(serialized, markup);
    let fragment = parse_xml_fragment(&mut doc, &[], &format!("\u{feff}{serialized}")).unwrap();
    assert_eq!(doc.text_content(fragment), "\u{feff}\r\n👻");
    let root = doc.element(doc.last_child(fragment).unwrap()).unwrap();
    assert_eq!(root.attr("a"), Some("\t\n\r\"&<>"));
}

#[test]
fn xml_serialization_tracks_the_default_and_nearest_prefix() {
    let doc = parse_xml(
        "<r xmlns='urn:a' xmlns:p='urn:b'><p:row xmlns:p='urn:b'><cell xmlns='urn:b'><x/></cell></p:row>\
         <q:same xmlns:q='urn:a'/><plain xmlns=''><item xmlns=''/></plain><last xmlns='urn:a'/></r>",
    );
    let result = serialize_xml(&doc, doc.root());
    assert_eq!(
        result,
        concat!(
            r#"<r xmlns="urn:a" xmlns:p="urn:b"><p:row><p:cell xmlns="urn:b"><x/></p:cell></p:row>"#,
            r#"<same xmlns:q="urn:a"/><plain xmlns=""><item/></plain><last/></r>"#
        )
    );
    let parsed = parse_xml(&result);
    assert_eq!(serialize_xml(&parsed, parsed.root()), result);
}

#[test]
fn xml_attribute_prefixes_follow_shadowing_and_recover_at_siblings() {
    let mut doc = parse_xml("<r xmlns:p='urn:a' xmlns:q='urn:a'><one xmlns:q='urn:b'/><two/></r>");
    let root = doc.first_child(doc.root()).unwrap();
    let children: Vec<_> = doc.children(root).collect();
    for node in children {
        let attr = Attribute { name: "id".into(), value: "x".into(), namespace: Some("urn:a".into()) };
        doc.element_mut(node).unwrap().attributes.push(attr);
    }
    assert_eq!(
        serialize_xml(&doc, root),
        r#"<r xmlns:p="urn:a" xmlns:q="urn:a"><one xmlns:q="urn:b" p:id="x"/><two q:id="x"/></r>"#
    );
}

#[test]
fn xml_xhtml_template_keeps_mixed_content_in_order() {
    let markup = concat!(
        r#"<template xmlns="http://www.w3.org/1999/xhtml">"#,
        "one<!--two--><?part three?><b>four</b><![CDATA[<five>]]><template>six</template>seven</template>"
    );
    let doc = parse_xml(markup);
    let template = doc.first_child(doc.root()).unwrap();
    assert!(doc.first_child(template).is_none());
    let content = doc.attached(template).next().unwrap();
    assert_eq!(doc.children(content).count(), 7);
    assert_eq!(serialize_xml(&doc, template), markup);
}

#[test]
fn missing_structure_is_supplied() {
    check("", "html(head body)");
    check("hi", r#"html(head body("hi"))"#);
    check("<!DOCTYPE html><title>a &amp; b</title><p>x", r#"!html html(head(title("a & b")) body(p("x")))"#);
}

#[test]
fn paragraphs_and_list_items_close_themselves() {
    body("<p>a<p>b<div>c</div>", r#"p("a") p("b") div("c")"#);
    body("<ul><li>a<li>b<ul><li>c</ul></ul>", r#"ul(li("a") li("b" ul(li("c"))))"#);
    body("<h1>a<h2>b</h2>", r#"h1("a") h2("b")"#);
    body("<p></p></p>x", r#"p p "x""#);
}

#[test]
fn stray_end_tags_do_not_escape_blocks() {
    body("<div><b>a</div>b", r#"div(b("a")) b("b")"#);
    body("<div>a</span>b</div>", r#"div("ab")"#);
}

#[test]
fn raw_text_ignores_markup() {
    body(
        "<div></div><script>if (a</b) '</scripty>'</script>x",
        r#"div script("if (a</b) '</scripty>'") "x""#,
    );
    body("<textarea>\n<b>&lt;</textarea>", r#"textarea("<b><")"#);
}

#[test]
fn svg_elements_close_themselves() {
    body("<svg><g><path/><rect/></g><title/></svg><b/>x", r#"svg(g(path rect) title) b("x")"#);
}

#[test]
fn attributes() {
    let doc = parse("<a HREF='/x?a=1&copy=2&amp;b' id=q id=z disabled/>t");
    let a = doc.descendants(doc.root()).find_map(|n| doc.element(n).filter(|e| e.name == "a")).unwrap();
    assert_eq!(a.attr("href"), Some("/x?a=1&copy=2&b"));
    assert_eq!(a.attr("id"), Some("q"));
    assert_eq!(a.attr("disabled"), Some(""));
}

#[test]
fn character_references() {
    body("&lt;&eacute;&#65;&#x1F47B;&#150;&#0;&nope;&", "\"<éA👻–\u{fffd}&nope;&\"");
}

#[test]
fn webvtt_uses_cue_names_and_only_closes_the_current_tag() {
    let mut doc = Document::new();
    let owner = doc.root();
    let mut cue = |text| {
        let fragment = parse_cue_text(&mut doc, owner, text);
        dump(&doc, fragment)
    };
    assert_eq!(cue("<c><v Jane></c>x</v>y</c>z"), r#"span(span("x") "y") "z""#);
    assert_eq!(cue("<rt>text</rt><ruby>字<rt>じ</ruby>!"), r#""text" ruby("字" rt("じ")) "!""#);
    assert_eq!(cue("<b><i>x</b>y</i>z"), r#"b(i("x" "y") "z")"#);
    assert_eq!(cue("&amp;lt; &gt; &#65; &unknown;"), r#""&lt; > A &unknown;""#);
    assert_eq!(cue("<01:02.003><123:04:05.006>"), "<?timestamp 00:01:02.003> <?timestamp 123:04:05.006>");
    assert_eq!(cue("<60:00.000><00:60.000><1:02.000><02:03.04><02:03.004x>"), "");
}

#[test]
fn caption_and_dom_agree_on_raw_cr_in_cue_tags() {
    let source = "<lang\rfr>A</lang><c.hot\rcold>B</c>";
    let cue = spook_html::webvtt::Caption::parse(source, Default::default());
    assert_eq!(cue.text, "AB");
    assert_eq!(cue.spans.len(), 1);
    assert_eq!(cue.spans[0].range, 1..2);
    assert_eq!(cue.spans[0].scopes[0].classes, ["hot\rcold"]);
    let mut doc = Document::new();
    let owner = doc.root();
    let fragment = parse_cue_text(&mut doc, owner, source);
    let elements: Vec<_> = doc.descendants(fragment).filter_map(|id| doc.element(id)).collect();
    assert_eq!(elements.len(), 1);
    assert_eq!(elements[0].attr("class"), Some("hot\rcold"));
}

#[test]
fn timestamp_phrases_use_absolute_time_and_strict_boundaries() {
    use spook_html::webvtt::Caption;
    let data = "<v Jo>é&amp;<00:02.000><b>B</b><00:00:03.500>C</v>";
    let sample = |time| Caption::sample(data, Default::default(), 1.0..4.0, time);
    let (cue, wake) = sample(1.5);
    assert_eq!(cue.text, "é&BC");
    assert_eq!(cue.spans[0].range, 0..3);
    assert_eq!(cue.spans[1].scopes[0].voice.as_deref(), Some("Jo"));
    assert!(cue.spans[1].style.bold);
    assert_eq!(wake, Some(2.0));
    let states = |time| {
        let (cue, wake) = sample(time);
        (cue.spans.iter().map(|s| s.past).collect::<Vec<_>>(), wake)
    };
    assert_eq!(states(1.5), (vec![None, Some(false), Some(false)], Some(2.0)));
    assert_eq!(states(2.0), (vec![None, None, Some(false)], Some(2.0_f64.next_up())));
    assert_eq!(states(2.1), (vec![Some(true), None, Some(false)], Some(3.5)));
    assert_eq!(states(3.9), (vec![Some(true), Some(true), None], None));
}

#[test]
fn timestamp_limits_ignore_invalid_tags_and_keep_all_text() {
    use spook_html::webvtt::{Caption, MAX_CAPTION_SPANS};
    let data = "A<00:01.000>B<00:60.000>C<00:02.000>D<00:01.900>E<00:03.000>F";
    let (cue, wake) = Caption::sample(data, Default::default(), 1.0..3.0, 1.5);
    assert_eq!(cue.text, "ABCDEF");
    assert_eq!(cue.spans.len(), 2);
    assert_eq!(cue.spans[1].range, 3..6);
    assert_eq!(wake, Some(2.0));
    let data = (1..=50).map(|i| format!("X<00:{i:02}.000>")).collect::<String>();
    let (cue, wake) = Caption::sample(&data, Default::default(), 0.0..60.0, 32.0);
    assert_eq!(cue.text, "X".repeat(50));
    assert_eq!(cue.spans.len(), MAX_CAPTION_SPANS);
    assert_eq!(wake, None);
    let (cue, wake) = Caption::sample("&lt;00:01.000&gt;", Default::default(), 0.0..2.0, 0.0);
    assert!(cue.spans.is_empty());
    assert_eq!(wake, None);
}

#[test]
fn caption_ink_decodes_only_cue_data() {
    let text = "<v A &amp; B><lang fr><b>été</b>\n<00:01.250>&lt;i&gt; &#x1f30d;</lang></v><unfinished";
    let cue = spook_html::webvtt::Caption::parse(text, Default::default());
    assert_eq!(cue.text, "été\n<i> 🌍");
    assert_eq!(cue.spans.len(), 2);
    assert_eq!(cue.spans[1].scopes[0].voice.as_deref(), Some("A & B"));
    assert_eq!(cue.spans[1].scopes[1].language.as_deref(), Some("fr"));
    assert_eq!(&cue.text[cue.spans[0].range.clone()], "été");
    assert!(cue.spans[0].style.bold);
}

#[test]
fn caption_styles_follow_cue_nesting_and_decoded_byte_ranges() {
    use spook_html::webvtt::Caption;
    let source = "<v Jane><b.loud>é&amp;<i>A<u>日</u>C</i><00:01.000> D</b></v>&lt;u&gt;";
    let cue = Caption::parse(source, Default::default());
    assert_eq!(cue.text, "é&A日C D<u>");
    let runs: Vec<_> = cue
        .spans
        .iter()
        .map(|span| {
            let style = span.style;
            (&cue.text[span.range.clone()], style.bold, style.italic, style.underline)
        })
        .collect();
    assert_eq!(
        runs,
        [
            ("é&", true, false, false),
            ("A", true, true, false),
            ("日", true, true, true),
            ("C", true, true, false),
            (" D", true, false, false),
        ]
    );
}

#[test]
fn cue_direction_skips_ruby_descendants_and_isolates_across_tags() {
    use spook_html::webvtt::Caption;
    let source = "<ruby>1<rt><i>abc</i></ruby>שלום\r\n\
        <ruby>2<rt>שלום</ruby>abc\n\
        <ruby>3<rt>שלום</ruby>\n\
        \u{2067}<b>abc</b>\u{2068}abc\u{2069}\u{2069}مرحبا\n\
        \u{2066}שלום\n&#x200F;abc\n&#x200E;שלום";
    let cue = Caption::parse(source, Default::default());
    assert_eq!(&cue.rtl[..7], &[true, false, false, true, false, true, false]);
    // Even if the span budget is exhausted, the reading must stay out
    // of direction detection. An invalid, standalone rt is ordinary text.
    let source = format!("{}<ruby>0<rt>abc</ruby>שלום", "<b>1</b>2".repeat(40));
    assert!(Caption::parse(&source, Default::default()).rtl[0]);
    assert!(!Caption::parse("<rt>abc</rt>שלום", Default::default()).rtl[0]);
}

#[test]
fn ruby_pairs_use_decoded_offsets_and_stay_within_the_span_budget() {
    use spook_html::webvtt::{Caption, MAX_CAPTION_SPANS};
    let source = "X<ruby><b>字</b><rt>じ</rt>&amp;<rt>and</ruby>Y<ruby>A<rt>a";
    let cue = Caption::parse(source, Default::default());
    let pairs: Vec<_> =
        cue.ruby.iter().map(|p| (&cue.text[p.start..p.annotation], &cue.text[p.annotation..p.end])).collect();
    assert_eq!(pairs, [("字", "じ"), ("&", "and"), ("A", "a")]);
    for source in ["<rt>x", "<ruby><rt>x", "<ruby>a<rt></ruby>", "<ruby>a\nb<rt>x"] {
        assert!(Caption::parse(source, Default::default()).ruby.is_empty());
    }
    let many = "<ruby>A<rt>a</ruby>".repeat(MAX_CAPTION_SPANS);
    let cue = Caption::parse(&many, Default::default());
    assert_eq!(cue.ruby.len(), MAX_CAPTION_SPANS / 2);
    assert_eq!(cue.text, "Aa".repeat(MAX_CAPTION_SPANS));
}

#[test]
fn caption_tag_scopes_keep_ruby_boundaries_and_only_the_innermost_eight_nodes() {
    use spook_html::webvtt::Caption;
    let source = "<rt>X</rt><ruby>字<rt>じ</ruby><lang en>A</lang><c>B</c>";
    let cue = Caption::parse(source, Default::default());
    assert_eq!(cue.text, "X字じAB");
    let tags = |i: usize| cue.spans[i].scopes.iter().map(|scope| scope.tag).collect::<Vec<_>>();
    assert_eq!(tags(0), ["ruby"]);
    assert_eq!(tags(1), ["ruby", "rt"]);
    assert_eq!(tags(2), ["lang"]);
    assert_eq!(tags(3), ["c"]);
    let deep = format!("{}<i><u>X", "<b>".repeat(20));
    let cue = Caption::parse(&deep, Default::default());
    let tags: Vec<_> = cue.spans[0].scopes.iter().map(|scope| scope.tag).collect();
    assert_eq!(tags, ["b", "b", "b", "b", "b", "b", "i", "u"]);
}

#[test]
fn caption_classes_follow_nested_tags_and_remain_bounded() {
    use spook_html::webvtt::{Caption, MAX_CAPTION_SPANS};
    let source = "<c.Hero.hot>A<i.soft>é&amp;</i>B</c><v Jane.Doe>C</v>";
    let cue = Caption::parse(source, Default::default());
    assert_eq!(cue.text, "Aé&BC");
    assert_eq!(cue.spans.len(), 4);
    assert_eq!(cue.spans[3].scopes[0].voice.as_deref(), Some("Jane.Doe"));
    assert!(cue.spans[3].scopes[0].classes.is_empty());
    assert_eq!(cue.spans[0].scopes[0].classes, ["Hero", "hot"]);
    assert_eq!(cue.spans[1].scopes[1].classes, ["soft"]);
    assert!(cue.spans[1].style.italic);
    assert_eq!(&cue.text[cue.spans[1].range.clone()], "é&");
    assert_eq!(cue.spans[2].scopes, cue.spans[0].scopes);
    let data = "<c.a.b.c.d.e.f.g.h.i.j>X</c>Y".repeat(MAX_CAPTION_SPANS + 1);
    let cue = Caption::parse(&data, Default::default());
    assert_eq!(cue.text, "XY".repeat(MAX_CAPTION_SPANS + 1));
    assert_eq!(cue.spans.len(), MAX_CAPTION_SPANS);
    assert_eq!(cue.spans[0].scopes[0].classes.len(), 8);
}

#[test]
fn caption_voices_match_dom_annotations_and_restore_the_outer_speaker() {
    use spook_html::webvtt::Caption;
    let source = "<v.lead  Zoë\t &amp;  Kai >A<v Bob><i>é</i></v>B</v>C";
    let cue = Caption::parse(source, Default::default());
    assert_eq!(cue.text, "AéBC");
    assert_eq!(cue.spans.len(), 3);
    let outer = &cue.spans[0].scopes[0];
    assert_eq!(outer.classes, ["lead"]);
    assert_eq!(outer.voice.as_deref(), Some("Zoë & Kai"));
    assert!(cue.spans[1].style.italic);
    assert_eq!(cue.spans[1].scopes[1].voice.as_deref(), Some("Bob"));
    assert_eq!(cue.spans[2].scopes, cue.spans[0].scopes);
    assert_eq!(cue.spans[2].range, 3..4);
    let mut doc = Document::new();
    let owner = doc.root();
    let fragment = parse_cue_text(&mut doc, owner, source);
    let first = doc.descendants(fragment).find_map(|id| doc.element(id)).unwrap();
    assert_eq!(first.attr("title"), outer.voice.as_deref());
}

#[test]
fn voice_limits_keep_inner_scopes_and_never_truncate_a_name_into_a_match() {
    use spook_html::webvtt::{Caption, MAX_CAPTION_SPANS};
    let deep = format!("{}<v Inner>X", "<v Outer>".repeat(16));
    let cue = Caption::parse(&deep, Default::default());
    assert_eq!(cue.spans[0].scopes.len(), 8);
    assert_eq!(cue.spans[0].scopes[7].voice.as_deref(), Some("Inner"));
    let source = format!("<v {}>A</v><v {}>B</v>", "a".repeat(255), "a".repeat(256));
    let cue = Caption::parse(&source, Default::default());
    assert_eq!(cue.text, "AB");
    // An oversized annotation discards the voice value, not the v node.
    assert_eq!(cue.spans.len(), 2);
    assert_eq!(cue.spans[0].range, 0..1);
    assert_eq!(cue.spans[1].scopes[0].tag, "v");
    assert_eq!(cue.spans[1].scopes[0].voice, None);
    let many = "<v A>X</v>Y".repeat(MAX_CAPTION_SPANS + 1);
    let cue = Caption::parse(&many, Default::default());
    assert_eq!(cue.spans.len(), MAX_CAPTION_SPANS);
    assert_eq!(cue.text, "XY".repeat(MAX_CAPTION_SPANS + 1));
}

#[test]
fn caption_language_scopes_restore_the_parent_and_bound_nesting() {
    use spook_html::webvtt::{Caption, caption_language};
    let data = "<lang.hot EN&#45;gb>A<lang fr><i>B</i></lang>C</lang>D";
    let cue = Caption::parse(data, Default::default());
    assert_eq!(cue.text, "ABCD");
    assert_eq!(cue.spans.len(), 3);
    assert_eq!(cue.spans[0].scopes[0].classes, ["hot"]);
    assert_eq!(cue.spans[0].scopes[0].language.as_deref(), Some("en-gb"));
    assert_eq!(cue.spans[1].scopes[1].language.as_deref(), Some("fr"));
    assert!(cue.spans[1].style.italic);
    assert_eq!(cue.spans[2].scopes, cue.spans[0].scopes);
    assert_eq!(cue.spans[2].range, 2..3);
    let deep = format!("{}<lang de>X", "<lang en>".repeat(16));
    let cue = Caption::parse(&deep, Default::default());
    assert_eq!(cue.spans[0].scopes.len(), 8);
    assert_eq!(cue.spans[0].scopes[7].language.as_deref(), Some("de"));
    assert!(caption_language(&"x".repeat(256)).is_empty());
}

#[test]
fn caption_pre_line_collapses_spaces_without_losing_style_offsets() {
    let text = "A\t  <b>  B</b>\r&#10;\n<i>C&nbsp; D</i>";
    let cue = spook_html::webvtt::Caption::parse(text, Default::default());
    assert_eq!(cue.text, "A B\n\nC\u{a0} D");
    assert_eq!(&cue.text[cue.spans[0].range.clone()], "B");
    assert_eq!(&cue.text[cue.spans[1].range.clone()], "C\u{a0} D");
}

#[test]
fn caption_styles_ignore_mismatched_closers_and_bound_fragmentation() {
    use spook_html::webvtt::{Caption, MAX_CAPTION_SPANS};
    let cue = Caption::parse("<b>A<i>B</b>C</i>D</b>e", Default::default());
    assert_eq!(cue.spans.len(), 3);
    assert_eq!(&cue.text[cue.spans[1].range.clone()], "BC");
    assert!(cue.spans[1].style.bold && cue.spans[1].style.italic);
    assert_eq!(cue.spans[2].range, 3..4);
    let count = MAX_CAPTION_SPANS + 10;
    let cue = Caption::parse(&"<u>x</u>y".repeat(count), Default::default());
    assert_eq!(cue.text, "xy".repeat(count));
    assert_eq!(cue.spans.len(), MAX_CAPTION_SPANS);
}

#[test]
fn webvtt_bounds_nesting_without_losing_text() {
    let mut doc = Document::new();
    let owner = doc.root();
    let fragment = parse_cue_text(&mut doc, owner, &format!("{}end", "<c>".repeat(2_000)));
    let deepest = doc.descendants(fragment).last().unwrap();
    assert_eq!(doc.text(deepest), Some("end"));
    assert!(doc.ancestors(deepest).count() <= 513);
}

#[test]
fn comments_and_odd_markup() {
    body("<p>a<!-- x --><!-->b", r#"p("a" <! x > <!> "b")"#);
    body("a < b </>c<", r#""a < b c<""#);
}

#[test]
fn nesting_is_bounded() {
    let doc = parse(&"<div>".repeat(20_000));
    let deepest = doc.descendants(doc.root()).last().unwrap();
    assert!(doc.ancestors(deepest).count() <= 513);
}

/// A dependency-free mutation fuzz pass: any input must parse without panicking.
#[test]
fn mutated_input_never_panics() {
    let seed = "<!DOCTYPE html><html a='b\"c' d=e><p>x&#x41;&copy;<!-- c --><script>s</script><table><td>é👻</a></p>";
    let chars: Vec<char> = seed.chars().collect();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    for _ in 0..5_000 {
        let mut input = chars.clone();
        for _ in 0..1 + random(8) {
            let at = random(input.len());
            match random(3) {
                0 => drop(input.remove(at)),
                1 => input.insert(at, chars[random(chars.len())]),
                _ => input.truncate(at.max(1)),
            }
            if input.is_empty() {
                input.push('<');
            }
        }
        parse(&input.iter().collect::<String>());
    }
}

#[test]
fn misnested_formatting_is_adopted() {
    body("<b>1<p>2</b>3</p>", r#"b("1") p(b("2") "3")"#);
    body("<a>1<div>2<a>3", r#"a("1") div(a("2") a("3"))"#);
}

#[test]
fn stray_table_content_goes_before_the_table() {
    body("<table>a<tr><td>b</table>", r#""a" table(tbody(tr(td("b"))))"#);
}

#[test]
fn template_content_is_not_in_the_tree() {
    let doc = parse("<template><td>x</template>");
    let template =
        doc.descendants(doc.root()).find(|n| doc.element(*n).is_some_and(|e| e.is_html("template"))).unwrap();
    assert_eq!(doc.children(template).count(), 0);
    assert_eq!(dump(&doc, doc.attached(template).next().unwrap()), r#"td("x")"#);
}

#[test]
fn foreign_elements_have_a_namespace() {
    let doc = parse("<svg viewbox='0 0 1 1' xlink:href=x><clippath/><foreignobject><p>x</svg><p>");
    let elements: Vec<_> = doc.descendants(doc.root()).filter_map(|n| doc.element(n)).collect();
    let find = |name: &str| *elements.iter().find(|e| e.name == name).unwrap();
    assert_eq!(find("svg").attr("viewBox"), Some("0 0 1 1"));
    assert_eq!(find("svg").attributes[1].namespace.as_deref(), Some(Namespace::XLINK));
    assert_eq!(find("clipPath").namespace, Namespace::Svg);
    assert_eq!(find("p").namespace, Namespace::Html);
}

#[test]
fn doctypes_choose_the_mode() {
    let mode = |html| {
        let doc = parse(html);
        doc.kind(doc.root()).mode
    };
    assert_eq!(mode("<!DOCTYPE html>"), Mode::NoQuirks);
    assert_eq!(mode("<p>"), Mode::Quirks);
    assert_eq!(
        mode("<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' ''>"),
        Mode::LimitedQuirks
    );
}

#[test]
fn fragments_depend_on_their_context() {
    let fragment = |context: &str, html: &str| {
        let mut doc = Document::new();
        let node = parse_fragment(&mut doc, &Element::new(context, vec![]), html, Options::default());
        dump(&doc, node)
    };
    assert_eq!(fragment("div", "<td>x</td>"), r#""x""#);
    assert_eq!(fragment("tr", "<td>x</td>"), r#"td("x")"#);
    assert_eq!(fragment("textarea", "<b></textarea>"), r#""<b></textarea>""#);
    let mut doc = Document::new();
    let bindings = [("a".to_owned(), "urn:a".to_owned())];
    assert!(parse_xml_fragment(&mut doc, &bindings, "<a:b/>text").is_ok());
    assert!(parse_xml_fragment(&mut doc, &[], "<a:b/>").is_err());
}

#[test]
fn scripts_stop_the_parser_and_may_write() {
    let mut doc = Document::new();
    let root = doc.root();
    let html = "<p>1</p><script>a</script><p>4</p>";
    let mut parser = Parser::new(html, root, Options { scripting: true, ..Options::default() });
    assert!(matches!(parser.run(&mut doc), Step::Script(_)));
    assert_eq!(dump(&doc, root), r#"html(head body(p("1") script("a")))"#);
    parser.enter_script();
    parser.write("<p>2</p><i");
    assert_eq!(parser.run(&mut doc), Step::Starved);
    parser.write(">3");
    assert_eq!(parser.run(&mut doc), Step::Starved);
    parser.leave_script();
    assert_eq!(parser.run(&mut doc), Step::Done);
    assert_eq!(dump(&doc, root), r#"html(head body(p("1") script("a") p("2") i("3" p("4"))))"#);
}

#[test]
fn the_last_script_can_finish_a_tag_and_a_reference_in_later_writes() {
    let mut doc = Document::new();
    let root = doc.root();
    let mut parser =
        Parser::new("<body><script>x</script>", root, Options { scripting: true, ..Options::default() });
    assert!(matches!(parser.run(&mut doc), Step::Script(_)));
    parser.enter_script();
    for text in ["<b", ">A&am", "p;B", "</b>"] {
        parser.write(text);
        assert_eq!(parser.run(&mut doc), Step::Starved);
    }
    parser.leave_script();
    assert_eq!(parser.run(&mut doc), Step::Done);
    assert_eq!(dump(&doc, root), r#"html(head body(script("x") b("A&B")))"#);
}

#[test]
fn what_scripts_wrote_is_looked_at_once() {
    let mut doc = Document::new();
    let root = doc.root();
    let options = Options { scripting: true, ..Options::default() };
    let mut parser = Parser::new("<div><script>a</script><p>rest", root, options);
    parser.set_known();
    assert!(matches!(parser.run(&mut doc), Step::Script(_)));
    assert!(parser.look_ahead(&doc).is_none());
    parser.enter_script();
    parser.write("<b>1</b>");
    parser.write("<i>2</i>");
    parser.leave_script();
    let ahead = parser.look_ahead(&doc).expect("something was written");
    assert!(ahead.all.is_none() && ahead.more.is_empty());
    let (mut copy, mut other) = ahead.written.expect("something was written");
    assert_eq!(other.run(&mut copy), Step::Starved);
    let inner = copy.descendants(copy.root()).find(|id| copy.element(*id).is_some_and(|e| e.name == "div"));
    assert_eq!(dump(&copy, inner.expect("the open element")), r#"div(b("1") i("2"))"#);
    assert!(parser.look_ahead(&doc).is_none());
    // The document itself goes on as if nobody had looked.
    assert_eq!(parser.run(&mut doc), Step::Done);
    let expected = r#"html(head body(div(script("a") b("1") i("2") p("rest"))))"#;
    assert_eq!(dump(&doc, root), expected);
}

#[test]
fn looking_ahead_goes_on_inside_of_what_is_open() {
    let mut doc = Document::new();
    let root = doc.root();
    let options = Options { shadow_roots: true, scripting: true };
    let mut parser = Parser::new("<div><template shadowrootmode=open>", root, options);
    parser.keep_open();
    assert_eq!(parser.run(&mut doc), Step::Starved);
    parser.append("<b>1</b></template>");
    let (mut copy, mut other) = parser.look_ahead(&doc).and_then(|ahead| ahead.all).expect("there is text");
    assert_eq!(other.run(&mut copy), Step::Starved);
    parser.append("<i>2</i>");
    let more = parser.look_ahead(&doc).expect("there is more").more;
    assert_eq!(more, "<i>2</i>");
    other.append(&more);
    assert_eq!(other.run(&mut copy), Step::Starved);
    let host = copy.descendants(copy.root()).find(|id| copy.shadow_root(*id).is_some()).expect("a host");
    assert_eq!(dump(&copy, host), r#"div(i("2"))"#);
    assert_eq!(dump(&copy, copy.shadow_root(host).expect("a shadow root")), r#"b("1")"#);
}

#[test]
fn shadow_trees_outlive_their_templates() {
    let html = "<div><template shadowrootmode=open><b>x</b></template></div>";
    let mut document = Document::new();
    let options = Options { shadow_roots: true, ..Options::default() };
    let root = document.root();
    assert_eq!(Parser::new(html, root, options).run(&mut document), Step::Done);
    let loose: Vec<NodeId> = document.loose_roots().filter(|id| document.element(*id).is_some()).collect();
    loose.into_iter().for_each(|id| document.remove(id));
    let host = document.descendants(root).find(|id| document.shadow_root(*id).is_some());
    let shadow = document.shadow_root(host.expect("a host")).expect("a shadow root");
    assert_eq!(dump(&document, shadow), r#"b("x")"#);
}
