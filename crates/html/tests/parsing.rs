use spook_dom::{Document, NodeData, NodeId};
use spook_html::{parse, parse_xml};

/// Compact text form of a tree: `div.x(p("hi"))`.
fn dump(doc: &Document, id: NodeId) -> String {
    let inner = doc.children(id).map(|c| dump(doc, c)).collect::<Vec<_>>().join(" ");
    match doc.data(id).unwrap() {
        NodeData::Document => inner,
        NodeData::Doctype(name) => format!("!{name}"),
        NodeData::Element(e) if inner.is_empty() => e.name.clone(),
        NodeData::Element(e) => format!("{}({inner})", e.name),
        NodeData::Text(t) => format!("{t:?}"),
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
    assert_eq!(xml("<a><b><![CDATA[x</a>"), r#"a(b("x</a>"))"#);
    assert_eq!(xml("<x:a></b><c></a>y"), "a(c)");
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
    body("</p>x", r#"p "x""#);
}

#[test]
fn stray_end_tags_do_not_escape_blocks() {
    body("<div><b>a</div>b", r#"div(b("a")) "b""#);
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
