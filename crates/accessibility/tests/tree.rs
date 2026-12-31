use spook_accessibility::{Host, Id, Reader, Role, Source, State, Steady, Tree};
use spook_css::{CounterStyles, StyleEngine, Viewport, parse_stylesheet};
use spook_dom::{Document, NodeId};

/// A page without scripts.
struct Plain<'a>(&'a Document);

impl Host for Plain<'_> {
    fn takes_focus(&self, node: NodeId) -> bool {
        let is_control = |name: &str| matches!(name, "a" | "button" | "input" | "select" | "textarea");
        self.0.element(node).is_some_and(|e| is_control(&e.name) || e.attr("tabindex").is_some())
    }

    fn linked(&self, node: NodeId, attribute: &str) -> Option<Vec<NodeId>> {
        let names = self.0.element(node)?.attr(attribute)?.split_ascii_whitespace();
        Some(names.filter_map(|name| self.0.element_by_id(self.0.root(), name)).collect())
    }

    fn labeled(&self, label: NodeId) -> Option<NodeId> {
        match self.0.element(label)?.attr("for") {
            Some(name) => self.0.element_by_id(self.0.root(), name),
            None => self.0.descendants(label).find(|n| self.0.element(*n).is_some_and(|e| e.name == "input")),
        }
    }

    fn value(&self, node: NodeId) -> String {
        self.0.control_value(node)
    }
}

fn read<T>(document: &Document, css: &str, run: impl FnOnce(&Reader) -> T) -> T {
    let engine = StyleEngine::new([parse_stylesheet(css).into()]);
    let viewport = Viewport::screen(800.0, 600.0);
    let styles = engine.style(document, (document.root(), None), viewport, &|font, _| font.size / 2.0);
    let host = Plain(document);
    let counter_styles = &CounterStyles::default();
    run(&Reader::new(Source {
        document,
        root: document.root(),
        styles: &styles,
        counter_styles,
        host: &host,
    }))
}

fn find(document: &Document, id: &str) -> NodeId {
    document.element_by_id(document.root(), id).expect("no element with that id")
}

#[test]
fn popovers_are_groups_whether_they_show_or_not() {
    let role = |html: &str| about("", html).0;
    assert_eq!(role("<div id=t popover>a</div>"), Role::Group);
    assert_eq!(role("<div id=t popover style='display:block'>a</div>"), Role::Group);
    assert_eq!(role("<nav id=t popover>a</nav>"), Role::Navigation);
}

/// The role and the name of `#t`.
fn about(css: &str, html: &str) -> (Role, String) {
    let document = spook_html::parse(html);
    let node = find(&document, "t");
    read(&document, css, |reader| (reader.role(node), reader.name(node)))
}

fn name(html: &str) -> String {
    about("", html).1
}

fn role(html: &str) -> Role {
    about("", html).0
}

fn describe(html: &str) -> String {
    let document = spook_html::parse(html);
    let mut tree = Tree::default();
    read(&document, "", |reader| tree.read(reader, None));
    tree.describe()
}

#[test]
fn elements_have_roles() {
    assert_eq!(role("<h2 id=t>a</h2>"), Role::Heading);
    assert_eq!(role("<article><header id=t>a</header></article>"), Role::SectionHeader);
    assert_eq!(role("<header id=t>a</header>"), Role::Banner);
    assert_eq!(role("<section id=t>a</section>"), Role::Generic);
    assert_eq!(role("<section id=t aria-label=b>a</section>"), Role::Region);
    assert_eq!(role("<select id=t><option>a</select>"), Role::ComboBox);
    assert_eq!(role("<select id=t size=2><option>a</select>"), Role::ListBox);
    assert_eq!(role("<table><tr><th id=t>a<td>b</table>"), Role::RowHeader);
    assert_eq!(role("<table role=none><tr><td id=t>a</table>"), Role::Generic);
}

#[test]
fn authors_give_roles() {
    assert_eq!(role("<div id=t role='nothing BUTTON'>a</div>"), Role::Button);
    assert_eq!(role("<nav id=t role=region>a</nav>"), Role::Navigation);
    assert_eq!(role("<h1 id=t role=none>a</h1>"), Role::None);
    // It has to be there for those who can get to it.
    assert_eq!(role("<h1 id=t role=none tabindex=0>a</h1>"), Role::Heading);
}

#[test]
fn names_come_from_several_places() {
    assert_eq!(name("<button id=t> Save  <b>all</b>\n</button>"), "Save all");
    assert_eq!(name("<button id=t aria-label=Close>x</button>"), "Close");
    assert_eq!(
        name("<button id=t aria-labelledby='t b' aria-label=Delete>x</button><i id=b hidden>it</i>"),
        "Delete it"
    );
    assert_eq!(name("<label for=t>Your name</label><input id=t title=b>"), "Your name");
    assert_eq!(name("<input id=t placeholder=Search>"), "Search");
    assert_eq!(name("<a href=x id=t><img alt=Home></a>"), "Home");
    assert_eq!(name("<fieldset id=t><legend>Size</legend></fieldset>"), "Size");
    assert_eq!(name("<p id=t aria-label=a>b</p>"), "a");
}

#[test]
fn names_hold_the_values_of_controls() {
    let html = "<label><input type=checkbox id=t> Wait <input value=3 aria-label=times> times</label>";
    assert_eq!(name(html), "Wait 3 times");
}

#[test]
fn sections_that_name_each_other_end() {
    let html = "<section id=t aria-labelledby=b>x</section><section id=b aria-labelledby=t>y</section>";
    assert_eq!(name(html), "y");
}

#[test]
fn style_sheets_add_to_names() {
    let css = "h1::before { content: 'a' / 'alternative '; } h1::after { content: ' ' counter(c) } h1 { counter-set: c 4 }";
    assert_eq!(about(css, "<h1 id=t>text</h1>").1, "alternative text 4");
    assert_eq!(about("b { display: block }", "<h1 id=t><b>one</b><b>two</b></h1>").1, "one two");
    assert_eq!(about("h1 { text-transform: uppercase }", "<h1 id=t>one</h1>").1, "ONE");
}

#[test]
fn a_tree_has_what_matters() {
    let html = "<title>Page</title><div><h1>Hi <i>you</i></h1><ul><li>One<li hidden>Two</ul>\
                <button><b>Go</b></button><p aria-hidden=true>no</p></div>";
    let expected = "document \"Page\"\n  heading \"Hi you\"\n    #text \"Hi \"\n    #text \"you\"\n  list\n    \
                    listitem\n      #text \"• \"\n      #text \"One\"\n  button \"Go\"\n";
    assert_eq!(describe(html), expected);
}

#[test]
fn elements_can_own_others() {
    let html = "<ul aria-owns=b><li>a</ul><p><span role=listitem id=b>b</span></p>";
    let expected = "document\n  list\n    listitem\n      #text \"• \"\n      #text \"a\"\n    \
                    listitem\n      #text \"b\"\n  paragraph\n";
    assert_eq!(describe(html), expected);
}

#[test]
fn updates_only_have_what_changed() {
    let mut document = spook_html::parse("<h1>One</h1><input id=t type=checkbox aria-label=a><p id=p>b</p>");
    let (mut tree, mut other) = (Tree::default(), Tree::default());
    let first = read(&document, "", |reader| tree.read(reader, None));
    assert!(first.is_whole);
    other.apply(first);
    assert_eq!(tree, other);

    let (box_, paragraph) = (find(&document, "t"), find(&document, "p"));
    document.element_mut(box_).unwrap().extra_mut().checked = Some(true);
    document.remove(paragraph);
    let second = read(&document, "", |reader| tree.read(reader, Some(box_)));
    // The document has one child less.
    let changed: Vec<Role> = second.nodes.iter().map(|node| node.role).collect();
    assert_eq!((second.is_whole, changed), (false, vec![Role::Checkbox, Role::Document]));
    assert_eq!((second.gone.len(), second.focus), (2, Some(Id::of(box_))));
    other.apply(second);
    assert_eq!(tree, other);
    assert!(other.focus().unwrap().states.has(State::Focusable));

    let third = read(&document, "", |reader| tree.read(reader, Some(box_)));
    assert!(third.nodes.is_empty() && third.gone.is_empty());
}

#[test]
fn updates_that_make_no_tree_do_no_harm() {
    let document = spook_html::parse("<ul><li>a</ul>");
    let mut tree = Tree::default();
    let mut update = read(&document, "", |reader| tree.read(reader, None));
    let root = update.root;
    for node in &mut update.nodes {
        node.children.push(root);
        node.children.push(node.id);
    }
    let mut other = Tree::default();
    other.apply(update);
    assert_eq!(other.describe(), tree.describe());
}

#[test]
fn documents_that_are_written_anew_keep_their_ids() {
    let write = |chosen: usize| {
        let option = |index: usize| {
            format!("<div role=option id=o{index} aria-selected={}>{index}</div>", index == chosen)
        };
        spook_html::parse(&format!("<div role=listbox>{}{}</div><button>b</button>", option(1), option(2)))
    };
    let mut steady = Steady::default();
    let mut update = |document: &Document| read(document, "", |reader| steady.read(reader, None));
    assert!(update(&write(1)).is_whole);
    let second = update(&write(2));
    let changed: Vec<Role> = second.nodes.iter().map(|node| node.role).collect();
    assert_eq!((second.is_whole, changed), (false, vec![Role::Option, Role::Option]));
    assert!(second.gone.is_empty());
    assert_eq!(steady.tree().root().unwrap().role, Role::Document);
}

#[test]
fn what_is_live_is_there_although_it_is_plain() {
    let document = spook_html::parse("<div aria-live=polite></div><svg> <g> </g></svg><div></div>");
    let mut tree = Tree::default();
    read(&document, "", |reader| tree.read(reader, None));
    let root = tree.root().unwrap();
    let live: Vec<_> =
        tree.children(root).filter_map(|node| Some(node.details.as_ref()?.live.clone())).collect();
    assert_eq!(live, ["polite"]);
}

#[test]
fn names_leave_out_what_has_its_own() {
    let actions =
        "<div role=menuitem id=t aria-actions=a>Save <span><button id=a>Edit</button> now</span></div>";
    assert_eq!(name(actions), "Save now");
    assert_eq!(name("<details id=t><summary>a</summary></details>"), "");
    assert_eq!(name("<table><tr><td id=t title=a>b</table>"), "a");
    assert_eq!(name("<div hidden><i id=o>b</i></div><button id=t aria-owns=o>a</button>"), "a");
}

#[test]
fn authors_can_name_anything() {
    assert_eq!(name("<b id=t aria-label=a>b</b>"), "a");
    assert_eq!(name("<b id=t>b</b>"), "");
    assert_eq!(name("<input type=image id=t alt='' title=a>"), "");
    assert_eq!(about("#t::before { content: 'x' / 'one' }", "<button id=t>two</button>").1, "one two");
}

#[test]
fn closed_details_only_have_their_summary() {
    let html =
        |open: &str| format!("<details {open}><summary>More</summary><button>Buy</button> now</details>");
    let closed = describe(&html(""));
    assert!(closed.contains("More") && !closed.contains("Buy") && !closed.contains("now"), "{closed}");
    let open = describe(&html("open"));
    assert!(open.contains("Buy") && open.contains("now"), "{open}");
    // The triangle is not one of the words.
    assert_eq!(name("<details><summary id=t>More</summary></details>"), "More");
}
