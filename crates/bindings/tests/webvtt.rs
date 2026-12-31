//! Script-created cues, independent of track files and subtitle rendering.

mod common;
use common::{Page, STRESS};

#[test]
fn cue_settings_and_inherited_event_handlers() {
    let script = r#"
        class Chapter extends VTTCue {}
        const c = new Chapter('-1', 2.25, 7);
        console.log(c instanceof Chapter, c instanceof VTTCue, c instanceof TextTrackCue,
            c instanceof EventTarget, c.track, c.region, c.onenter, c.onexit);
        const settings = () => [c.startTime, c.endTime, c.text, c.id, c.pauseOnExit, c.vertical,
            c.snapToLines, c.line, c.lineAlign, c.position, c.positionAlign, c.size, c.align].join('|');
        console.log(settings());
        c.startTime = 4; c.endTime = -2; c.id = 5; c.text = { toString() { return 'part' } };
        c.pauseOnExit = 1; c.line = -1.5; c.position = 0; c.size = '75.5'; c.vertical = 'rl';
        c.lineAlign = 'end'; c.positionAlign = 'line-right'; c.align = 'left'; c.align = 'LEFT';
        console.log(settings());
        c.snapToLines = false; c.line = 25; c.position = 'auto';
        c.onenter = function(e) { console.log(e.type, this === c, c.snapToLines, c.line, c.position) };
        c.dispatchEvent(new Event('enter'));
        c.id = '\ud800'; c.text = '\udc00'; c.line = 'auto';
        console.log(c.id.charCodeAt(0), c.text.charCodeAt(0), c.line);
    "#;
    assert_eq!(
        Page::new("", &[]).run(script),
        "true true true true null null null null\n\
         -1|2.25|7||false||true|auto|start|auto|auto|100|center\n\
         4|-2|part|5|true|rl|true|-1.5|end|0|line-right|75.5|left\n\
         enter true false 25 auto\n55296 56320 auto"
    );
}

#[test]
fn unbounded_cues_sort_before_finite_ends_and_reject_invalid_times() {
    let mut page = Page::new("<video id=v></video>", &[]);
    let log = page.run(
        "const track = v.addTextTrack('captions');
         track.mode = 'hidden';
         const a = new VTTCue(0, 1, 'a'), b = new VTTCue(0, Infinity, 'b');
         track.addCue(a);
         track.addCue(b);
         console.log(b.endTime, track.cues[0] === b);
         b.endTime = 0.5;
         console.log(track.cues[0] === a);
         b.endTime = 'Infinity';
         console.log(track.cues[0] === b);
         for (const time of [-Infinity, NaN]) {
            try { b.endTime = time } catch (e) { console.log(e.name, b.endTime) }
            try { new VTTCue(0, time, '') } catch (e) { console.log(e.name) }
         }",
    );
    assert_eq!(
        log,
        "Infinity true\ntrue\ntrue\nTypeError Infinity\nTypeError\nTypeError Infinity\nTypeError"
    );
}

#[test]
fn regions_and_invalid_assignments() {
    let script = r#"
        const r = new VTTRegion(), c = new VTTCue(0, 1, '');
        const settings = () => [r.id, r.width, r.lines, r.regionAnchorX, r.regionAnchorY,
            r.viewportAnchorX, r.viewportAnchorY, r.scroll].join('|');
        console.log(settings());
        c.region = r; r.id = 'bottom'; r.width = 66.5; r.lines = 4.9;
        r.regionAnchorX = 1; r.regionAnchorY = 2; r.viewportAnchorX = 3; r.viewportAnchorY = 4;
        r.scroll = 'up'; r.scroll = 'down';
        const errors = [];
        for (const f of [() => VTTCue(0, 1, ''), () => new TextTrackCue(), () => new VTTCue(1, 2),
            () => new VTTCue(NaN, 1, ''), () => c.startTime = Infinity, () => c.line = NaN,
            () => c.region = Object.create(VTTRegion.prototype), () => r.width = -1,
            () => r.viewportAnchorY = 100.01, () => c.position = 101, () => c.size = -0.1])
            try { f() } catch (e) { errors.push(e.name) }
        console.log(errors.join());
        console.log(settings(), c.region === r, c.startTime, c.line, c.position, c.size);
        c.region = null; console.log(c.region);
    "#;
    assert_eq!(
        Page::new("", &[]).run(script),
        "|100|3|0|100|0|100|\n\
         TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,\
         IndexSizeError,IndexSizeError,IndexSizeError,IndexSizeError\n\
         bottom|66.5|4|1|2|3|4|up true 0 auto auto 100\nnull"
    );
}

#[test]
fn cue_markup_maps_to_fresh_nodes_in_its_document() {
    let script = r#"
        const c = new VTTCue(0, 90, '<v.speaker   A &amp;\t B ><lang fr><c.one.two>Salut</c> ' +
            '<b>à <i><u>tous</u></i></b></lang></v><00:01.250><ruby>日<rt>にち</ruby>!');
        const f = c.getCueAsHTML(), copy = c.getCueAsHTML();
        const [voice, time, ruby, last] = f.childNodes;
        console.log(f instanceof DocumentFragment, f !== copy, voice !== copy.firstChild,
            voice.ownerDocument === document, voice.localName, voice.className, voice.title);
        const lang = voice.firstChild;
        console.log(lang.lang, lang.firstChild.className, lang.querySelector('b i u').textContent);
        console.log(time.nodeType, time.target, time.data, ruby.outerHTML, last.data);
        voice.remove(); c.text = 'new &lt;b&gt; &#x1f30d;';
        console.log(copy.textContent, c.getCueAsHTML().textContent);
    "#;
    assert_eq!(
        Page::new("", &[]).run(script),
        "true true true true span speaker A & B\nfr one two tous\n\
         7 timestamp 00:00:01.250 <ruby>日<rt>にち</rt></ruby> !\nSalut à tous日にち! new <b> 🌍"
    );
}

#[test]
fn cue_annotations_distinguish_tag_delimiters_from_decoded_whitespace() {
    let script = r#"
        const cue = new VTTCue(0, 5, '<lang\rfr>plain</lang>' +
            '<v.host\rguest\tAda&#13;&amp;\n Bob><lang\npt&#45;BR>Olá' +
            '<00:01.025><lang\fja>日</lang>!</lang></v>');
        const f = cue.getCueAsHTML();
        const [plain, voice] = f.childNodes;
        console.log(plain.data, voice.className === 'host\rguest', voice.title);
        const outer = voice.firstChild;
        const [text, time, inner, tail] = outer.childNodes;
        console.log(outer.lang, text.data, time.target, time.data, inner.lang, tail.data);
    "#;
    assert_eq!(Page::new("", &[]).run(script), "plain true Ada & Bob\npt-BR Olá timestamp 00:00:01.025 ja !");
}

#[test]
fn a_cue_without_text_has_an_empty_one() {
    let script = "const nodes = new VTTCue(0, 0, '').getCueAsHTML().childNodes;
        console.log(nodes.length, nodes[0] instanceof Text, nodes[0].data === '', nodes[0].ownerDocument === document,
            new VTTCue(0, 0, 'a').getCueAsHTML().childNodes.length)";
    assert_eq!(Page::new("", &[]).run(script), "1 true true true 1");
}

#[test]
fn a_cue_keeps_its_document_on_another_windows_track() {
    let script = "const frame = document.querySelector('iframe'), from = frame.contentWindow;
        const track = document.createElement('video').addTextTrack('captions');
        const c = new from.VTTCue(0, 1, '<b>hi</b>'); track.addCue(c);
        const f = VTTCue.prototype.getCueAsHTML.call(track.cues[0]);
        console.log(f.ownerDocument === frame.contentDocument, f.firstChild.ownerDocument === from.document,
            f instanceof from.DocumentFragment, c.track === track)";
    assert_eq!(Page::new("<iframe></iframe>", &[]).run(script), "true true true true");
}

#[test]
fn cue_text_cannot_create_executable_markup() {
    let script = r#"
        const c = new VTTCue(0, 5, '<script>console.log(1)</script><img src=missing onerror=bad()>' +
            '<b onclick=bad()>bold</b><v &quot; onmouseover=bad()>voice</v>' +
            '<svg><a href=bad>link</a></svg>&lt;img src=x&gt;');
        document.body.appendChild(c.getCueAsHTML());
        const nodes = [...document.body.querySelectorAll('*')];
        console.log(nodes.map(n => n.localName).join(), nodes[0].attributes.length,
            nodes[1].attributes.length, nodes[1].title);
        console.log(document.body.textContent);
    "#;
    let mut page = Page::new("", &[]);
    assert_eq!(page.run(script), "b,span 0 1 \" onmouseover=bad()\nconsole.log(1)boldvoicelink<img src=x>");
    assert!(page.host.seen.borrow().is_empty());
}

#[test]
fn cue_lists_follow_timing_edits_and_transfers() {
    let script = r#"
        const video = document.querySelector('video'), t = video.addTextTrack('subtitles');
        const other = video.textTracks[0], list = t.cues;
        console.log(list instanceof TextTrackCueList, list === t.cues, list !== t.activeCues,
            t.activeCues.length, other.cues, other.activeCues);
        const a = new VTTCue(1, 2, 'a'), b = new VTTCue(1, 2, 'b'), c = new VTTCue(1, 3, 'c');
        const order = () => [...list].map(c => c.text).join('');
        a.id = b.id = 'same'; t.addCue(a); t.addCue(b); t.addCue(c);
        console.log(order(), list.getCueById('same') === a, list.getCueById('absent'),
            Object.keys(list).join(), list[3], c.track === t);
        a.startTime = 2; console.log(order(), list.getCueById('same') === b);
        a.startTime = 1; a.endTime = 4; console.log(order());
        a.endTime = 2; console.log(order());
        t.addCue(a); console.log(list.length, list[order().indexOf('a')] === a);
        other.addCue(c); other.mode = 'hidden';
        console.log(c.track === other, other.cues[0] === c, list.length, list[2]);
        const errors = [];
        for (const f of [() => t.removeCue(c), () => t.removeCue(null),
            () => t.addCue(Object.create(VTTCue.prototype)), () => t.addCue()])
            try { f() } catch (e) { errors.push(e.name) }
        console.log(errors.join(), c.track === other);
        t.mode = 'disabled'; t.removeCue(b); t.addCue(c); console.log(b.track, t.cues, t.activeCues);
        t.mode = 'showing'; console.log(list === t.cues, order(), other.cues.length, c.track === t);
    "#;
    assert_eq!(
        Page::new("<video><track></video>", &[]).run(script),
        "true true true 0 null null\ncab true null 0,1,2 undefined true\ncba true\nacb\ncab\n\
         3 true\ntrue true 2 undefined\nNotFoundError,TypeError,TypeError,TypeError true\n\
         null null null\ntrue ca 0 true"
    );
}

#[test]
fn argument_conversion_can_change_the_list() {
    let script = r#"
        const v = document.createElement('video'), a = v.addTextTrack('metadata');
        const b = v.addTextTrack('metadata'), c = new VTTCue(0, 1, 'one');
        a.addCue(c); b.addCue(new VTTCue(1, 2, 'two'));
        c.startTime = { valueOf() { b.addCue(c); return 2 } };
        console.log(c.track === b, a.cues.length, b.cues[1] === c);
        const key = { toString() { b.removeCue(c); c.id = 'moved'; a.addCue(c); return 'moved' } };
        console.log(a.cues.getCueById(key) === c, b.cues.length, c.track === a);
    "#;
    assert_eq!(Page::new("", &[]).run(script), "true 0 true\ntrue 1 true");
}

#[test]
fn a_retained_list_or_cue_keeps_the_track_alive() {
    STRESS.set(1);
    let mut page = Page::new("", &[]);
    let script = r#"
        {
            const t = document.createElement('video').addTextTrack('captions', 'speech');
            const c = new VTTCue(0, 1, '<b>hello</b>');
            t.addCue(c); c.region = new VTTRegion(); c.region.id = 'kept';
            c.onenter = e => console.log(e.target.region.id);
            globalThis.saved = t.cues;
        }
    "#;
    assert_eq!(page.run(script), "");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert_eq!(page.run("saved[0].dispatchEvent(new Event('enter')); saved = saved[0]"), "kept");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    let read = "console.log(saved.track.label, saved.track.cues[0] === saved,
        saved.getCueAsHTML().textContent)";
    assert_eq!(page.run(read), "speech true hello");
    page.run("saved = null");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert!(page.world.document.borrow().loose_roots().count() <= 1);
}

#[test]
fn cues_without_an_id_are_not_found_by_one() {
    let mut page = Page::new("<video id=v></video>", &[]);
    let script = "const t = v.addTextTrack('subtitles'), c = new VTTCue(0, 1, 'x'); t.addCue(c);
        console.log(t.cues.getCueById('')); c.id = 'a';
        console.log(t.cues.getCueById(''), t.cues.getCueById('a') === c)";
    assert_eq!(page.run(script), "null\nnull true");
}
