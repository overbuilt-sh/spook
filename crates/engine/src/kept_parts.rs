//! What stays in a display list when another one is made.
//!
//! A layout shares the fragments that did not change with the one before. The
//! painter notes which items and areas each of these made, and copies them the
//! next time if they are still in the same place. That only works for what
//! depends on nothing but the fragments: see [`Painter::note_odd`].
//!
//! [`Painter::note_odd`]: crate::paint::Painter

use spook_css::Viewport;
use spook_css::hash::FastMap;
use spook_dom::{Document, Namespace, NodeId};
use spook_layout::Fragments;
use spook_svg::outermost;
use std::collections::HashSet;
use std::ops::Range;

/// What is painted of some boxes at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pass {
    Blocks,
    Floats,
    Inlines,
}

/// What one pass made of the children of a box.
#[derive(Clone)]
struct Part {
    /// Having them keeps their address from being used again.
    children: Fragments,
    pass: Pass,
    /// Where the box around them is.
    at: [f32; 2],
    items: Range<u32>,
    areas: Range<u32>,
    /// The `<svg>` elements that were drawn for it.
    drawings: Range<u32>,
    /// The controls that a `<fieldset>` around them can disable.
    fields: Range<u32>,
    /// Whether a picture is missing in it, or may become another one.
    waits: bool,
    /// The first of the parts in this one. They are all right before it.
    first: u32,
}

/// A part that is not complete yet.
pub struct Open {
    pub at: [f32; 2],
    pub items: usize,
    pub areas: usize,
    drawings: usize,
    fields: usize,
    first: usize,
    pub odd: u32,
    pub waiting: u32,
}

/// What else shows in all of a page. None of a list can stay with another one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setting {
    pub viewport: Viewport,
    /// How many pixels of the screen are in one of the page.
    pub scale: f32,
    /// Whose background covers the page.
    pub canvas: Option<NodeId>,
}

/// What drawings of `<svg>` elements may show of others, and what is different
/// about that since the last painting.
#[derive(Default)]
pub struct Touched {
    /// Whether it can be anything.
    pub all: bool,
    /// The outermost `<svg>` elements with something else in them.
    drawings: HashSet<NodeId>,
    /// The address of the document back then.
    address: Option<String>,
}

impl Touched {
    /// Notes elements that changed.
    pub fn add<'a>(&mut self, document: &Document, nodes: impl Iterator<Item = &'a NodeId>) {
        let is_svg = |node: &&NodeId| document.element(**node).is_some_and(|e| e.namespace == Namespace::Svg);
        self.drawings.extend(nodes.filter(is_svg).map(|node| outermost(document, *node)));
    }

    /// Has to be called before each painting.
    pub fn follow(&mut self, address: Option<&str>) {
        if self.address.as_deref() != address {
            #[cfg(test)]
            tests::TOUCHED.with_borrow_mut(|why| *why += &format!("{:?} to {address:?}; ", self.address));
            (self.all, self.address) = (true, address.map(str::to_owned));
        }
    }

    pub fn has(&self, document: &Document, node: NodeId) -> bool {
        self.all || !self.drawings.is_empty() && self.drawings.contains(&outermost(document, node))
    }

    /// Everything is painted now.
    pub fn clear(&mut self) {
        self.all = false;
        self.drawings.clear();
    }
}

#[derive(Default)]
pub struct Parts {
    pub setting: Option<Setting>,
    /// How many pictures had loaded.
    pub loaded: u64,
    /// The version of what animations do in `<svg>` elements, of which no fragment
    /// knows.
    pub animated: u64,
    all: Vec<Part>,
    /// How many items came from the list before.
    pub copied: usize,
}

/// Where the parts of a painting are.
pub type Places = FastMap<(usize, Pass), u32>;

impl Parts {
    /// Fewer items and areas than this are not worth noting.
    const LEAST: usize = 8;

    /// Nothing gets noted without a setting.
    pub fn new(setting: Option<Setting>, [loaded, animated]: [u64; 2]) -> Self {
        Self { setting, loaded, animated, ..Self::default() }
    }

    pub fn places(&self) -> Places {
        let place =
            |(index, part): (usize, &Part)| Some(((part.children.address()?, part.pass), index as u32));
        self.all.iter().enumerate().filter_map(place).collect()
    }

    /// `counts` are those of the items, areas, drawings and fields so far.
    pub fn open(&self, at: [f32; 2], counts: [usize; 4], [odd, waiting]: [u32; 2]) -> Open {
        let [items, areas, drawings, fields] = counts;
        Open { at, items, areas, drawings, fields, first: self.all.len(), odd, waiting }
    }

    pub fn close(
        &mut self,
        open: &Open,
        (children, pass): (&Fragments, Pass),
        items: Range<usize>,
        [areas, drawings, fields]: [usize; 3],
        waiting: u32,
    ) {
        if items.len() + areas - open.areas < Self::LEAST {
            return;
        }
        self.all.push(Part {
            children: children.clone(),
            pass,
            at: open.at,
            items: items.start as u32..items.end as u32,
            areas: open.areas as u32..areas as u32,
            drawings: open.drawings as u32..drawings as u32,
            fields: open.fields as u32..fields as u32,
            waits: waiting != open.waiting,
            first: open.first as u32,
        });
    }

    /// The items, areas, drawings and fields of a part, if it was in the same place and
    /// `now` nothing else is different about it.
    /// `stale` are the drawings and the fields that do, from the first to the last.
    pub fn find(
        &self,
        index: u32,
        at: [f32; 2],
        now: &Self,
        stale: &[Vec<usize>; 2],
    ) -> Option<[Range<usize>; 4]> {
        let is_stale = |stale: &[usize], range: &Range<u32>| {
            let next = stale.partition_point(|index| *index < range.start as usize);
            stale.get(next).is_some_and(|index| *index < range.end as usize)
        };
        let is_there = |part: &&Part| {
            part.at == at
                && !is_stale(&stale[0], &part.drawings)
                && !is_stale(&stale[1], &part.fields)
                && (!part.waits || self.loaded == now.loaded)
                && (part.drawings.is_empty() || self.animated == now.animated)
        };
        let part = self.all.get(index as usize).filter(is_there)?;
        let all = [&part.items, &part.areas, &part.drawings, &part.fields];
        Some(all.map(|range| range.start as usize..range.end as usize))
    }

    /// Why a part cannot be used again, for tests that expect that.
    #[cfg(test)]
    pub fn obstacle(
        &self,
        index: Option<u32>,
        at: [f32; 2],
        now: &Self,
        stale: &[Vec<usize>; 2],
    ) -> &'static str {
        let Some(part) = index.map(|index| &self.all[index as usize]) else { return "new or odd boxes" };
        let has =
            |stale: &[usize], range: &Range<u32>| stale.iter().any(|index| range.contains(&(*index as u32)));
        match () {
            () if part.at != at => "other place",
            () if has(&stale[0], &part.drawings) => "stale drawing",
            () if has(&stale[1], &part.fields) => "stale field",
            () if part.waits && self.loaded != now.loaded => "loaded picture",
            () if !part.drawings.is_empty() && self.animated != now.animated => "animation",
            () => "selection",
        }
    }

    /// Takes over a part and those in it, which now start somewhere else.
    pub fn copy(&mut self, other: &Self, index: u32, [items, areas, drawings, fields]: [usize; 4]) {
        let index = index as usize;
        let part = &other.all[index];
        let moved = |range: &Range<u32>, from: u32, to: usize| {
            range.start - from + to as u32..range.end - from + to as u32
        };
        self.copied += part.items.len();
        let first = self.all.len() as u32;
        self.all.extend(other.all[part.first as usize..=index].iter().map(|inner| Part {
            items: moved(&inner.items, part.items.start, items),
            areas: moved(&inner.areas, part.areas.start, areas),
            drawings: moved(&inner.drawings, part.drawings.start, drawings),
            fields: moved(&inner.fields, part.fields.start, fields),
            first: inner.first - part.first + first,
            ..inner.clone()
        }));
    }

    /// Notes that some items were put in front of those from `start` on.
    pub fn shift(&mut self, start: usize, by: usize) {
        for part in self.all.iter_mut().rev().take_while(|part| part.items.end as usize >= start) {
            if part.items.start as usize >= start {
                part.items = part.items.start + by as u32..part.items.end + by as u32;
            }
        }
    }

    /// Once nothing is missing, as this stays for as long as the drawing.
    pub fn finish(&mut self) {
        self.all.shrink_to_fit();
    }

    pub fn clear(&mut self) {
        self.all = Vec::new();
    }
}

#[cfg(test)]
pub mod tests {
    use crate::Page;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    thread_local! {
        /// In how many boxes those on top of the page were looked for.
        pub static LOOKED: Cell<usize> = const { Cell::new(0) };
        /// How many `<svg>` elements were drawn, and not taken over from before.
        pub static DRAWN: Cell<usize> = const { Cell::new(0) };
        /// What kept parts of the last painting from being used, and how often.
        pub static OBSTACLES: RefCell<BTreeMap<&'static str, usize>> = const { RefCell::new(BTreeMap::new()) };
        /// What made all that drawings show of others count as different.
        pub static TOUCHED: RefCell<String> = const { RefCell::new(String::new()) };
    }

    /// Why less was kept than there could be.
    fn reasons() -> String {
        format!("{:?}, all touched: {:?}", OBSTACLES.take(), TOUCHED.take())
    }

    const PAGE: &str = r#"<!doctype html><style>
            * { margin: 0 } body { font: 10px sans-serif; width: 200px } p { background: #eef }
            .chip { display: inline-block; background: gold; width: 20px } .left { float: left; background: pink }
            .scrolls { overflow: auto; height: 30px } .on { background: red } input { width: 60px; font: inherit }
            .blend { mix-blend-mode: multiply; background: cyan; position: relative; width: 50px; height: 9px }
        </style>
        <div id=field>first</div><input id=input value=one>
        <div id=rows></div>
        <div class=scrolls id=box><p>a<p>b<p>c<p>d<p>e<p>f</div>
        <div id=more></div><div id=late></div>
        <script>
            const canvas = Object.assign(document.createElement('canvas'), { width: 9, height: 9 });
            const red = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><rect fill='red' width='8' height='8'/></svg>";
            const green = red.replace("'red'", "'green'");
            const row = n => `<p>row ${n} <b class=chip>${n}</b> <i>and</i> <u>more</u></p><span class=left>x</span>`;
            rows.innerHTML = Array.from({ length: 12 }, (_, n) => row(n)).join('');
            more.innerHTML = Array.from({ length: 4 }, (_, n) => row(n)).join('');
        </script>"#;

    fn draw(page: &mut Page) -> Vec<u8> {
        let scene = page.scene(1.0);
        let mut pixels = vec![0; 200 * 400 * 4];
        page.rasterizer().draw(&scene, &mut pixels, 200, 400, 1.0);
        pixels
    }

    #[test]
    fn lists_made_in_parts_look_like_new_ones() {
        let steps = [
            "field.textContent = 'second'",
            "rows.children[4].className = 'on'",
            "rows.children[4].firstChild.data = 'a much longer text that needs more than one line '",
            "rows.children[4].remove()",
            "getSelection().setBaseAndExtent(rows.children[0], 0, rows.children[4], 1)",
            "getSelection().setBaseAndExtent(more.children[0], 0, more.children[2], 1)",
            "field.textContent = 'third'",
            "getSelection().empty()",
            "input.focus()",
            "input.value = 'two'",
            "input.blur()",
            "box.scrollTop = 20",
            "box.children[3].textContent = 'other'",
            "more.style.position = 'relative'; more.style.left = '5px'",
            "late.className = 'blend'",
            "late.style.background = `url(\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'><rect width='5' height='5'/></svg>\")`",
            "rows.children[6].innerHTML += `<img id=img width=8 height=8 src=\"${red}\">`",
            "img.src = green",
            "img.srcset = `${red} 1x, ${green} 2x`",
            "rows.children[6].append(canvas); canvas.getContext('2d').fillRect(0, 0, 5, 5)",
            "canvas.getContext('2d').fillRect(0, 0, 9, 9)",
            "field.textContent = 'fourth'",
            "rows.children[2].style.outline = '2px solid blue'",
            "field.textContent = 'fifth'",
            "rows.children[2].style.outline = ''",
            "more.style.overflow = 'hidden'; more.style.height = '20px'",
            "document.body.style.background = 'lightyellow'",
            "document.body.style.background = ''; document.documentElement.style.background = 'lightblue'",
            "more.style.opacity = 0.5",
            "field.textContent = 'sixth'",
            "late.innerHTML = '<svg width=20 height=9><rect id=drawn width=9 height=9 /></svg>'",
            "drawn.setAttribute('width', 15)",
            "field.textContent = 'seventh'",
            "late.innerHTML = `<svg width=20 height=9><pattern id=dots width=4 height=4 patternUnits=userSpaceOnUse><rect id=dot width=2 height=2 /></pattern><rect width=20 height=9 fill='url(#dots)' /></svg>`",
            "field.textContent = 'eighth'",
            "dot.setAttribute('fill', 'red')",
            "dots.setAttribute('width', 6)",
            "field.textContent = 'ninth'",
            // Icons and controls stay as well, but not once they look different.
            "rows.children[8].innerHTML = '<svg id=icon width=16 height=9 viewBox=\"0 0 16 9\"><path id=line d=\"M1 1h9v6z\" /></svg><input id=box2 type=checkbox>'",
            "field.textContent = 'tenth'",
            "line.setAttribute('d', 'M1 1h14v6z')",
            "icon.style.color = 'red'; line.style.fill = 'currentColor'",
            "rows.children[8].style.color = 'green'; icon.style.color = ''",
            "icon.setAttribute('viewBox', '0 0 8 9')",
            "box2.checked = true",
            "box2.disabled = true; field.textContent = 'eleventh'",
            "late.innerHTML = '<fieldset id=set><input type=checkbox><input type=range></fieldset>'",
            "field.textContent = 'twelfth'",
            "set.disabled = true",
            "field.textContent = 'still off'",
            // What is in its legend is not disabled.
            "set.insertAdjacentHTML('afterbegin', '<legend><input type=checkbox id=inlegend></legend>')",
            "set.append(inlegend)",
            "set.firstChild.append(inlegend)",
            "set.disabled = false",
            "set.outerHTML = set.innerHTML",
            "late.innerHTML = '<fieldset id=set><input type=checkbox><input type=range></fieldset>'",
            "late.innerHTML = '<fieldset disabled>' + late.innerHTML + '</fieldset>'",
            "set.before(...set.childNodes)",
            "line.outerHTML = '<g id=inner><circle r=4 cx=5 cy=5 /></g>'",
            "inner.style.transform = 'translate(3px)'",
            "inner.innerHTML += '<image width=5 height=5 />'",
            "inner.firstChild.style.mixBlendMode = 'multiply'",
            "field.textContent = 'thirteenth'",
            "inner.remove()",
            // Icons that show something of others, which can be hidden.
            "late.innerHTML = '<svg id=sprite style=display:none><symbol id=star viewBox=\"0 0 9 9\"><g id=group><path id=ray d=\"M1 1h7v7z\" /></g></symbol><linearGradient id=shade><stop id=tone stop-color=red /><stop offset=1 stop-color=blue /></linearGradient></svg>'",
            "for (const row of rows.querySelectorAll('p')) row.insertAdjacentHTML('beforeend', '<svg width=9 height=9><use href=#star /></svg><svg width=9 height=9 viewBox=\"0 0 9 9\"><rect width=9 height=9 fill=\"url(#shade)\" /></svg>')",
            "field.textContent = 'fourteenth'",
            "ray.setAttribute('d', 'M1 1h7v3z')",
            "group.style.fill = 'red'",
            "tone.setAttribute('stop-color', 'green')",
            "sprite.style.color = 'blue'; ray.style.fill = 'currentColor'",
            "rows.children[2].style.color = 'green'",
            "ray.setAttribute('class', 'mark')",
            "document.head.insertAdjacentHTML('beforeend', '<style>.mark { stroke: gold } </style>')",
            "document.documentElement.style.fontSize = '30px'; ray.style.strokeWidth = '.1rem'",
            "document.documentElement.style.fontSize = '10px'",
            // What they show can show others in turn.
            "group.insertAdjacentHTML('beforeend', '<text id=letter y=8>a</text>')",
            "letter.firstChild.data = 'b'",
            "sprite.insertAdjacentHTML('beforeend', '<linearGradient id=under><stop id=last stop-color=lime /></linearGradient><clipPath id=cut><rect id=hole width=5 height=5 /></clipPath><symbol id=both><use href=#star /></symbol>')",
            "shade.innerHTML = ''; shade.setAttribute('href', '#under')",
            "last.setAttribute('stop-color', 'navy')",
            "for (const use of rows.querySelectorAll('use')) { use.setAttribute('clip-path', 'url(#cut)'); use.setAttribute('href', '#both') }",
            "hole.setAttribute('width', 8)",
            "ray.setAttribute('d', 'M1 1h5v7z')",
            "ray.style.fill = 'var(--tint, red)'",
            "rows.children[2].style.setProperty('--tint', 'teal')",
            "rows.style.setProperty('--tint', 'purple')",
            "{ const all = sprite; all.remove(); document.body.append(all) }",
            "ray.setAttribute('d', 'M2 1h5v7z')",
            "late.insertAdjacentHTML('afterbegin', '<svg width=0 height=0><symbol id=star><circle r=5 /></symbol></svg>')",
            "late.firstChild.firstChild.id = 'other'",
            "star.remove()",
            "late.innerHTML = ''",
            // Text and pictures in them.
            "rows.children[2].innerHTML += '<svg width=30 height=12><text id=word y=9>one</text></svg>'",
            "field.textContent = 'fifteenth'",
            "word.textContent = 'two'",
            "getSelection().selectAllChildren(word)",
            "getSelection().empty()",
            "word.insertAdjacentHTML('afterend', '<image id=photo width=8 height=8 />'); photo.setAttribute('href', red)",
            "photo.setAttribute('href', green)",
        ];
        let mut page = Page::new(200.0, 400.0);
        page.load_html(PAGE, None);
        page.wait();
        draw(&mut page);
        for step in steps {
            page.evaluate(step).unwrap();
            // Once before a picture is there, and once after that.
            draw(&mut page);
            page.wait();
            let pixels = draw(&mut page);
            let kept = page.frame();
            page.drop_boxes();
            assert!(kept.painting.is_like(&page.frame().painting), "after {step}");
            assert!(pixels == draw(&mut page), "after {step}");
            // The next step starts with parts of that again.
            page.evaluate("field.append('.')").unwrap();
            draw(&mut page);
        }
    }

    #[test]
    fn most_of_a_list_stays() {
        let mut page = Page::new(200.0, 400.0);
        page.load_html(PAGE, None);
        page.wait();
        draw(&mut page);
        let texts = |page: &Page| {
            let frame = page.frame();
            let count = frame.painting.kept_items();
            (count, frame.painting.list.items.len())
        };
        assert_eq!(texts(&page).0, 0);
        page.evaluate("field.textContent = 'other'").unwrap();
        draw(&mut page);
        let (kept, all) = texts(&page);
        assert!(kept * 3 > all * 2, "{kept} of {all}");
    }

    #[test]
    fn boxes_on_top_are_only_looked_for_where_they_can_be() {
        let mut page = Page::new(200.0, 400.0);
        let row = "<div><p>some <b>text</b></p></div>";
        let html = format!(
            "<!doctype html><p id=field>first</p>{}<div><dialog id=dialog><p>on top</p></dialog></div>",
            row.repeat(100)
        );
        page.load_html(&html, None);
        page.evaluate("dialog.showModal()").unwrap();
        draw(&mut page);
        let count = page.frame().painting.list.items.len();
        LOOKED.set(0);
        page.evaluate("field.textContent = 'other'").unwrap();
        draw(&mut page);
        assert_eq!(page.frame().painting.list.items.len(), count);
        let most = if crate::view::is_checking() { 1000 } else { 130 };
        assert!((1..most).contains(&LOOKED.get()), "{}", LOOKED.get());
    }

    /// Going into a field or out of it changes nothing else.
    #[test]
    fn the_rest_stays_when_the_focus_moves() {
        let mut page = Page::new(200.0, 400.0);
        let row = "<p>some <b>text</b> and <i>more</i></p>";
        let html = format!(
            "<!doctype html><style>:focus {{ outline: none }} p {{ margin: 0 }}</style><div>{0}</div>\
            <p><input id=one value=one><p><input id=two value='a value that is longer than its field'>\
            <textarea id=area>text</textarea><div>{0}</div>",
            row.repeat(12)
        );
        page.load_html(&html, None);
        page.wait();
        draw(&mut page);
        for step in [
            "one.focus()",
            "two.focus(); two.setSelectionRange(30, 30)",
            "two.setSelectionRange(0, 30)",
            "area.focus()",
            "area.blur()",
            "two.focus()",
            "document.activeElement.blur()",
        ] {
            page.evaluate(step).unwrap();
            let pixels = draw(&mut page);
            let kept = page.frame();
            let (same, all) = (kept.painting.kept_items(), kept.painting.list.items.len());
            assert!(same * 3 > all * 2, "{same} of {all} after {step}");
            page.drop_boxes();
            assert!(pixels == draw(&mut page), "after {step}");
            assert!(kept.painting.is_like(&page.frame().painting), "after {step}");
        }
    }

    #[test]
    fn icons_that_show_something_of_others_stay() {
        let sprite = "<svg id=sprite style=display:none><symbol id=star viewBox='0 0 9 9'><path id=ray d='M1 1h7v7z' /></symbol>
            <symbol id=moon viewBox='0 0 9 9'><path d='M1 1h7v3z' /></symbol></svg><svg style=display:none>
            <linearGradient id=shade><stop id=tone stop-color=red /><stop offset=1 stop-color=blue /></linearGradient></svg>";
        let row = "<p><svg width=9 height=9><use href=#star /></svg> some <b>text</b> <i>and</i> <u>more</u> <b>of</b> it</p>";
        let other = "<p><svg width=9 height=9><rect width=9 height=9 fill='url(#shade)' /><text y=9>a</text></svg> \
            some <b>text</b> <i>and</i> <u>more</u> <b>of</b> it</p>";
        let mut page = Page::new(200.0, 400.0);
        let html = format!(
            "<!doctype html><p id=field>first</p><div id=rows>{}{}</div>{sprite}",
            row.repeat(20),
            other.repeat(20)
        );
        // Without an address, the page gets one once a script runs in it.
        page.load_html(&html, spook_net::Url::parse("https://example.com/").ok());
        page.wait();
        draw(&mut page);
        // How many of forty rows are painted again at most, and at least.
        for (step, least, most) in [
            ("field.textContent = 'other'", 0, 1),
            ("rows.children[3].style.color = 'red'", 1, 2),
            ("field.id = 'field2'", 0, 1),
            // Only those that show it.
            ("ray.setAttribute('d', 'M1 1h7v3z')", 20, 21),
            ("tone.setAttribute('stop-color', 'green')", 20, 21),
            ("rows.children[3].querySelector('use').setAttribute('href', '#moon')", 1, 2),
            ("star.id = 'sun'", 19, 21),
            ("sun.id = 'star'", 19, 21),
        ] {
            reasons();
            page.evaluate(step).unwrap();
            draw(&mut page);
            let reasons = reasons();
            let frame = page.frame();
            let (kept, all) = (frame.painting.kept_items(), frame.painting.list.items.len());
            // Each row has about as many items as any other.
            let row = all / 41;
            let new = all - kept;
            let is_right = new >= least * row / 2 && new <= (most + 1) * row * 3 / 2;
            assert!(is_right, "{new} of {all} after {step}: {reasons}");
        }
    }

    #[test]
    fn controls_in_a_fieldset_stay_until_that_is_disabled() {
        let row = "<p><input type=checkbox> some <b>text</b> <i>and</i> <u>more</u> <b>of</b> it</p>";
        let mut page = Page::new(200.0, 400.0);
        let html = format!(
            "<!doctype html><p id=field>first</p><fieldset id=one><div>{0}</div></fieldset>\
            <fieldset id=two><div>{0}</div></fieldset>",
            row.repeat(15)
        );
        page.load_html(&html, None);
        page.wait();
        draw(&mut page);
        for (step, least, most) in [
            ("field.textContent = 'other'", 0, 1),
            ("document.querySelector('input').checked = true", 1, 2),
            ("two.disabled = true", 15, 16),
            ("field.textContent = 'another'", 0, 1),
            ("two.disabled = false", 15, 16),
        ] {
            page.evaluate(step).unwrap();
            draw(&mut page);
            let frame = page.frame();
            let (kept, all) = (frame.painting.kept_items(), frame.painting.list.items.len());
            let (row, new) = (all / 31, all - kept);
            assert!(new >= least * row / 2 && new <= (most + 1) * row * 3 / 2, "{new} of {all} after {step}");
        }
    }

    /// A box knows nothing of these, so each of them has to come with a new one.
    #[test]
    fn every_state_of_a_control_shows_at_once() {
        const CONTROLS: &str = "<!doctype html><style>
                * { margin: 0; font: 10px sans-serif } body { width: 200px } textarea { height: 24px; width: 60px }
                option:checked { background: gold } #number { width: 60px; height: 20px } #text { width: 60px }
            </style><p id=field>first</p><form id=form>
            <p><input type=checkbox id=check> some <b>text</b> <input type=radio name=n id=one><input type=radio name=n id=two>
                <input type=color id=color></p>
            <p><input type=range id=range> <progress id=progress value=.2></progress></p>
            <p><input type=number id=number value=5> <input id=text placeholder=hint value=one></p>
            <p><input type=date id=date> <textarea id=area>text</textarea></p>
            <p><select id=select><option>one<option>two</select> <select id=list size=3 multiple><option>a<option>b</select></p>
            <p><meter id=meter max=10 value=3></meter> <input type=submit id=button value=send></p></form>";
        let mut page = Page::new(200.0, 400.0);
        page.load_html(CONTROLS, None);
        page.wait();
        let mut last = draw(&mut page);
        for step in [
            "check.checked = true",
            "check.indeterminate = true",
            "check.indeterminate = false",
            "check.disabled = true",
            "check.disabled = false",
            "check.style.accentColor = 'red'",
            "check.style.accentColor = ''",
            "form.style.accentColor = 'green'",
            "form.style.colorScheme = 'dark'",
            "form.style.colorScheme = ''",
            "check.type = 'radio'",
            "check.type = 'checkbox'",
            "check.style.appearance = 'none'",
            "check.style.appearance = ''",
            "one.checked = true",
            // The other one is off from then on.
            "two.checked = true",
            "color.value = '#00ff00'",
            "range.value = 80",
            "range.min = 50",
            "range.max = 81",
            "range.disabled = true",
            "progress.value = .5",
            "progress.max = 4",
            "progress.removeAttribute('value')",
            "number.value = 7",
            "number.readOnly = true",
            "number.readOnly = false",
            "number.disabled = true",
            "text.setAttribute('value', 'two')",
            "text.value = 'three'",
            "text.value = ''",
            "text.placeholder = 'other'",
            "text.type = 'password'; text.value = 'four'",
            "date.value = '2020-02-03'",
            "area.value = 'a\\nb\\nc\\nd\\ne\\nf'",
            "area.scrollTop = 20",
            "area.scrollTop = 0",
            "select.selectedIndex = 1",
            "select.options[1].text = 'three'",
            "list.options[1].selected = true",
            "meter.value = 5",
            "meter.optimum = 8; meter.low = 7",
            "meter.optimum = 1",
            "meter.optimum = 10; meter.high = 8",
            "meter.max = 20",
            "button.value = 'go'",
            // The ring around it, and the caret.
            "check.focus({ focusVisible: true })",
            "text.focus()",
            "text.setSelectionRange(0, 3)",
            "text.blur()",
            "form.reset()",
        ] {
            // Everything is kept from this one, if anything can be.
            page.evaluate("field.append('.')").unwrap();
            let before = draw(&mut page);
            assert!(before != last, "before {step}");
            let kept = page.frame().painting.kept_items();
            assert!(kept > 0, "nothing is kept before {step}");
            page.evaluate(step).unwrap();
            let pixels = draw(&mut page);
            assert!(pixels != before, "{step} does not show");
            let kept = page.frame();
            page.drop_boxes();
            last = draw(&mut page);
            assert!(pixels == last, "after {step}");
            assert!(kept.painting.is_like(&page.frame().painting), "after {step}");
        }
    }

    /// Boxes that are positioned, turned or cut off are painted again, but not the
    /// drawings in them.
    #[test]
    fn only_drawings_that_changed_are_drawn_again() {
        let row = "<li><a><svg width=9 height=9 viewBox='0 0 9 9'><path d='M1 1h5v5z'/></svg><b>name</b></a>";
        let html = format!(
            "<!doctype html><style>li, b {{ position: relative }} b {{ overflow: hidden }}
                svg {{ position: relative; z-index: 1 }} li:nth-child(3n) svg {{ transform: rotate(90deg) }}
                path {{ fill: currentColor }}
                a::before {{ content: ''; position: absolute; inset: 1px; background: #eee }}</style>
            <p id=field>first</p><ul id=rows style='isolation: isolate'>{}</ul>",
            row.repeat(30)
        );
        let mut page = Page::new(200.0, 400.0);
        page.load_html(&html, None);
        page.wait();
        draw(&mut page);
        // One that looks different also gets the row that it is in another box.
        for (step, least, most) in [
            ("field.textContent = 'other'", 0, 0),
            ("rows.querySelector('path').setAttribute('d', 'M1 1h7v7z')", 1, 1),
            ("rows.children[5].style.color = 'red'", 1, 1),
            ("field.textContent = 'another'", 0, 0),
            ("rows.children[7].querySelector('path').style.fill = 'blue'", 1, 1),
            // Those below it are somewhere else then.
            ("rows.children[20].remove()", 9, 10),
            ("field.style.height = '50px'", 29, 29),
        ] {
            DRAWN.set(0);
            page.evaluate(step).unwrap();
            let pixels = draw(&mut page);
            let drawn = DRAWN.get();
            let kept = page.frame();
            page.drop_boxes();
            assert!(pixels == draw(&mut page), "after {step}");
            assert!(kept.painting.is_like(&page.frame().painting), "after {step}");
            if !crate::view::is_checking() {
                assert!((least..=most).contains(&drawn), "{drawn} after {step}");
            }
        }
    }

    /// Lists often have an icon or a control in each row.
    #[test]
    fn rows_with_icons_and_controls_stay() {
        let row = "<p><svg width=9 height=9 viewBox='0 0 9 9'><path d='M1 1h5v5z'/></svg><input type=checkbox> some <b>text</b> and <i>more</i>";
        let mut page = Page::new(200.0, 400.0);
        let html = format!("<!doctype html><p id=field>first</p><div>{}</div>", row.repeat(30));
        page.load_html(&html, None);
        page.wait();
        draw(&mut page);
        for (step, most) in [
            ("field.textContent = 'other'", 20),
            ("document.querySelector('path').setAttribute('d', 'M1 1h7v7z')", 40),
            ("document.querySelectorAll('input')[9].checked = true", 40),
        ] {
            page.evaluate(step).unwrap();
            draw(&mut page);
            let frame = page.frame();
            let (kept, all) = (frame.painting.kept_items(), frame.painting.list.items.len());
            assert!(all > 90 && all - kept < most, "{kept} of {all} after {step}");
            // What moves in one of them is still found in the list.
            assert_eq!(frame.painting.count_drawings(), 30, "after {step}");
        }
    }
}
