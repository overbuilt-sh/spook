//! Out-of-band text tracks. The network tests in spook-engine also exercise
//! the policy checks and redirects that this in-memory embedder does not do.

mod common;

use common::{Page, STRESS};
use spook_net::policies::Destination;
use spook_net::{Credentials, Mode, Redirect, Response, ResponseKind};

const VIDEO: &str = "<video><track src=one.vtt></video>";
const ONE: &str = "WEBVTT\n\nlater\n00:03.000 --> 00:04.000 line:20%,end align:right\nB\n\n\
    earlier\n00:00.500 --> 00:01.500\n<v Bob><b>A</b></v>";
const TWO: &str = "WEBVTT\n\ninvalid\nbad --> 01:01.000\nbad\n\n00:01.000 --> 00:02.000\nC";

/// Run a turn, including its microtasks, without answering requests yet.
fn turn(page: &mut Page, script: &str) {
    page.world.clone().task(&mut page.vm, |cx| {
        assert!(cx.vm.run_script(script, "test.js").is_ok());
    });
}

#[test]
fn track_membership_events_preserve_transient_moves_and_identity() {
    let script = "const a = document.createElement('video'), b = document.createElement('audio');
        const node = document.createElement('track'), t = node.track;
        for (const media of [a, b]) {
            const list = media.textTracks;
            list.onaddtrack = list.onremovetrack = e => console.log(media.localName, e.type,
                e instanceof TrackEvent, e.track === t, e.target === list, list.length);
        }
        a.append(node); node.label = 'English'; b.append(node); node.remove();
        console.log('sync', a.textTracks.length, b.textTracks.length)";
    assert_eq!(
        Page::new("", &[]).run(script),
        "sync 0 0\nvideo addtrack true true true 0\nvideo removetrack true true true 0\n\
         audio addtrack true true true 0\naudio removetrack true true true 0"
    );
}

#[test]
fn live_track_order_keeps_script_tracks_last_and_reports_only_membership_transitions() {
    let mut page = Page::new("<video></video><audio></audio>", &[]);
    let setup = "const v = document.querySelector('video'), other = document.querySelector('audio');
        const list = v.textTracks, order = () => [...list].map(t => t.label).join('');
        const make = label => { const t = document.createElement('track'); t.label = label; return t };
        const a = make('a'), b = make('b'), c = make('c');
        list.onaddtrack = list.onremovetrack = e => console.log(e.type, e.track.label, order());
        other.textTracks.onaddtrack = e => console.log('other', e.track === a.track);
        const x = v.addTextTrack('metadata', 'x');
        v.append(a, b);
        const y = v.addTextTrack('subtitles', 'y');
        v.insertBefore(c, b);
        console.log(order(), list[3] === x, list[4] === y)";
    assert_eq!(
        page.run(setup),
        "acbxy true true\naddtrack x acbxy\naddtrack a acbxy\naddtrack b acbxy\n\
         addtrack y acbxy\naddtrack c acbxy"
    );
    assert_eq!(page.run("v.moveBefore(b, a); console.log(order(), list[0] === b.track)"), "bacxy true");
    assert_eq!(page.run("v.insertBefore(c, b)"), "removetrack c cbaxy\naddtrack c cbaxy");
    assert_eq!(page.run("other.moveBefore(a, null)"), "removetrack a cbxy\nother true");
    assert!(page.host.seen.borrow().is_empty());
}

#[test]
fn tracks_are_found_by_the_id_of_their_element() {
    let mut page = Page::new("<video><track id=a><track id=b><track></video>", &[]);
    let script = "const list = document.querySelector('video').textTracks, [a, b, c] = list;
        a.id = 'other';
        console.log(a.id, b.id, c.id === '', list.getTrackById('b') === b, list.getTrackById('c'));
        document.querySelector('track').id = 'c';
        console.log(a.id, list.getTrackById('c') === a, list.getTrackById('') === c);
        document.querySelectorAll('track')[2].remove();
        console.log(list.getTrackById(''), document.querySelector('video').addTextTrack('metadata').id === '',
            list.getTrackById('') === list[2])";
    assert_eq!(page.run(script), "a b true true null\nc true true\nnull true true");
}

#[test]
fn membership_tasks_follow_adoption_and_skip_a_discarded_list() {
    let mut page = Page::new("<iframe srcdoc='<video></video><audio></audio>'></iframe>", &[]);
    let script = "const frame = document.querySelector('iframe'), doc = frame.contentDocument;
        const video = doc.querySelector('video'), audio = doc.querySelector('audio');
        const list = video.textTracks, t = doc.createElement('track'), track = t.track;
        list.onaddtrack = list.onremovetrack = e => console.log(e.type, e.target === list,
            e.track === track ? 'element' : e.track.label, list.length);
        audio.textTracks.onaddtrack = () => console.log('stale');
        video.append(t); t.remove();
        audio.addTextTrack('metadata', 'discarded');
        video.addTextTrack('metadata', 'first');
        document.body.appendChild(document.adoptNode(video));
        frame.remove();
        video.addTextTrack('captions', 'second')";
    turn(&mut page, script);
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(
        page.log(),
        "addtrack true element 2\nremovetrack true element 2\naddtrack true first 2\naddtrack true second 2"
    );
}

#[test]
fn closing_a_frame_in_addtrack_invalidates_later_membership_tasks() {
    let mut page = Page::new("<iframe srcdoc='<video></video>'></iframe><video></video>", &[]);
    let script = "const frame = document.querySelector('iframe');
        const child = frame.contentDocument.querySelector('video');
        const parentVideo = document.querySelector('video');
        const t = document.createElement('track');
        child.textTracks.onaddtrack = e => {
            console.log('first', e.track === t.track);
            frame.remove();
            parentVideo.addTextTrack('metadata', 'live');
        };
        child.textTracks.onremovetrack = () => console.log('stale');
        parentVideo.textTracks.onaddtrack = e => console.log(e.track.label);
        child.append(t); t.remove()";
    assert_eq!(page.run(script), "first true\nlive");
}

#[test]
fn mode_changes_coalesce_per_player_and_rearm_before_dispatch() {
    let script = "const a = document.createElement('video'), b = document.createElement('video');
        const first = a.addTextTrack('captions'), other = a.addTextTrack('metadata');
        const separate = b.addTextTrack('subtitles');
        a.textTracks.onchange = e => {
            console.log(e.type, e.target === a.textTracks, e.bubbles, e.cancelable, first.mode, other.mode);
            first.mode = 'hidden';
        };
        b.textTracks.onchange = () => console.log('b', separate.mode);
        first.mode = 'showing'; other.mode = 'disabled'; separate.mode = 'showing';
        queueMicrotask(() => { other.mode = 'showing'; console.log('microtask') })";
    assert_eq!(
        Page::new("", &[]).run(script),
        "microtask\nchange true false false showing showing\nb showing\nchange true false false hidden showing"
    );
}

#[test]
fn track_load_listeners_only_receive_subsequent_membership_events() {
    let mut page = Page::new("<video></video>", &[("one.vtt", ONE)]);
    let script = "const media = document.querySelector('video'), list = media.textTracks;
        const node = document.createElement('track');
        node.src = 'one.vtt';
        node.track.mode = 'hidden';
        list.onaddtrack = e => console.log('first', e.track === node.track);
        node.onload = () => {
            console.log('loaded');
            list.onaddtrack = e => console.log('next', e.track === added);
            const added = media.addTextTrack('subtitles');
        };
        media.append(node)";
    assert_eq!(page.run(script), "first true\nloaded\nnext true");
}

#[test]
fn defaults_are_chosen_after_events_that_were_on_their_way() {
    let mut page = Page::new("<video></video>", &[("one.vtt", ONE)]);
    let script = "const video = document.querySelector('video'), track = document.createElement('track');
        const say = name => console.log(name, track.track.mode, track.readyState);
        track.default = true;
        track.onerror = () => { say('error'); track.src = 'one.vtt' };
        track.onload = () => say('load');
        video.addTextTrack('metadata');
        video.textTracks.onaddtrack = () => say('added');
        video.append(track);
        queueMicrotask(() => say('microtask'))";
    assert_eq!(
        page.run(script),
        "microtask disabled 0\nadded disabled 0\nadded disabled 0\nerror showing 3\nload showing 2"
    );
}

#[test]
fn automatic_selection_does_not_override_an_explicit_disable() {
    let mut page = Page::new("<video></video>", &[("one.vtt", ONE), ("two.vtt", TWO)]);
    let setup = "const media = document.querySelector('video'), list = media.textTracks;
        const make = src => {
            const node = document.createElement('track');
            node.default = true; node.src = src; return node;
        };
        const a = make('one.vtt'), b = make('two.vtt');
        list.onchange = () => console.log('change', a.track.mode, b.track.mode);
        media.append(a, b)";
    assert_eq!(page.run(setup), "change showing disabled");
    assert_eq!(page.run("a.track.mode = 'disabled'"), "change disabled disabled");
    assert_eq!(page.host.seen.borrow().len(), 1);
    assert_eq!(page.run("b.track.mode = 'showing'; b.label = 'CC'"), "change disabled showing");
    assert_eq!(page.run("console.log(a.readyState, b.readyState, b.track.cues[0].text)"), "2 2 C");
    assert_eq!(page.host.seen.borrow().len(), 2);
}

#[test]
fn embedded_styles_never_load_resources_or_enter_document_css() {
    let source = "WEBVTT\n\nSTYLE\n@import 'other.css';\n\
        @font-face { font-family: remote; src: url(other.woff) }\n\
        @media screen { @layer local { @import 'nested.css'; body { color: red }\n\
        @font-face { font-family: remote; src: url(nested.woff) }\n\
        ::cue { background: url(other.png); color: green } } }\n\n\
        00:00.000 --> 00:01.000\nHello";
    let mut page = Page::new(VIDEO, &[("one.vtt", source)]);
    let script = "const node = document.querySelector('track');
        const before = getComputedStyle(document.body).color;
        node.onload = () => console.log(node.track.cues[0].text, document.styleSheets.length,
            getComputedStyle(document.body).color === before);
        node.track.mode = 'showing'";
    assert_eq!(page.run(script), "Hello 0 true");
    assert_eq!(page.host.seen.borrow().len(), 1);
}

#[test]
fn file_region_settings_resolve_to_shared_mutable_objects() {
    let source = "WEBVTT\n\nREGION\nid:r width:10%\n\n\
        REGION\nid:r width:65.5% lines:4 scroll:up\nregionanchor:10%,75% viewportanchor:20%,90%\n\n\
        00:00.000 --> 00:01.000 region:r\nA\n\n\
        00:01.000 --> 00:02.000 line:2 region:r\nB\n\n\
        00:02.000 --> 00:03.000 region:r region:missing\nC\n\n\
        00:03.000 --> 00:04.000 region:r size:40% size:100%\nD";
    let mut page = Page::new(VIDEO, &[("one.vtt", source)]);
    let script = "const node = document.querySelector('track');
        node.onload = () => {
            const cues = node.track.cues, r = cues[0].region;
            console.log(r instanceof VTTRegion, r.id, r.width, r.lines, r.scroll,
                r.regionAnchorX, r.regionAnchorY, r.viewportAnchorX, r.viewportAnchorY);
            r.width = 55;
            console.log(cues[1].line, cues[1].region === r, cues[1].region.width,
                cues[2].region, cues[3].region);
        };
        node.track.mode = 'hidden'";
    assert_eq!(page.run(script), "true r 65.5 4 up 10 75 20 90\n2 true 55 null null");
}

#[test]
fn enabled_tracks_publish_to_the_same_live_list_before_load() {
    let mut page = Page::new(VIDEO, &[("one.vtt", ONE), ("two.vtt", TWO)]);
    assert!(page.host.seen.borrow().is_empty());
    let script = "const node = document.querySelector('track'), t = node.track;
        console.log(node.readyState === node.NONE, t.mode, t.cues);
        t.mode = 'hidden';
        const list = t.cues, extra = new VTTCue(2, 3, 'added');
        t.addCue(extra);
        node.onerror = () => console.log('error');
        node.onload = e => {
            const a = list.getCueById('earlier'), b = list[2];
            console.log(e.type, e.target === node, e.bubbles, node.readyState === node.LOADED,
                t === node.parentNode.textTracks[0], list === t.cues, list.length);
            console.log(a === list[0], a instanceof VTTCue, a.track === t, a.startTime,
                a.getCueAsHTML().textContent, list[1] === extra, b.id, b.line, b.snapToLines, b.align);
            globalThis.first = a;
        };
        queueMicrotask(() => console.log(node.readyState === node.LOADING, list.length));
        console.log('sync')";
    assert_eq!(
        page.run(script),
        "true disabled null\nsync\ntrue 1\nload true false true true true 3\n\
         true true true 0.5 A true later 20 false right"
    );
    let replace = "const moved = node.parentNode.addTextTrack('metadata'); moved.addCue(list[2]);
        node.onload = () => console.log(list === t.cues, list.length, list[0].text, list[1] === extra);
        node.src = 'two.vtt';
        console.log(first.track, list.length, moved.cues[0].track === moved)";
    assert_eq!(page.run(replace), "null 1 true\ntrue 2 C true");
    assert_eq!(page.run("t.mode = 'disabled'; t.mode = 'showing'; console.log(t.cues === list)"), "true");
    assert_eq!(page.host.seen.borrow().len(), 2);
}

#[test]
fn document_load_waits_for_default_tracks_and_queued_errors() {
    let html = "<script>onload = () => console.log('window', ...Array.from(
        document.querySelectorAll('track'), node => node.readyState))</script>
        <video><track default src=one.vtt onload=\"console.log('captions')\">
        <track default kind=metadata src='' onerror=\"console.log('metadata')\"></video>";
    let log = Page::new(html, &[("one.vtt", ONE)]).log();
    let mut events: Vec<_> = log.lines().collect();
    assert_eq!(events.pop(), Some("window 2 3"));
    events.sort_unstable();
    assert_eq!(events, ["captions", "metadata"]);
}

#[test]
fn defaults_respect_explicit_choices_and_metadata_is_hidden() {
    let html = "<audio><track default src=one.vtt><track default kind=captions src=two.vtt>\
        <track kind=metadata default src=two.vtt></audio>";
    let mut page = Page::new(html, &[("one.vtt", ONE), ("two.vtt", TWO)]);
    let report = "const audio = document.querySelector('audio'), [a, b, c] = audio.children;
        const show = () => console.log([...audio.textTracks].map(t => t.mode).join(),
            a.readyState, b.readyState, c.readyState); show()";
    assert_eq!(page.run(report), "showing,disabled,hidden 2 0 2");
    assert_eq!(page.run("a.track.mode = 'disabled'"), "");
    assert_eq!(page.run("show()"), "disabled,disabled,hidden 2 0 2");
    let change = "b.track.mode = 'hidden'; b.default = false; a.default = false; a.default = true";
    assert_eq!(page.run(change), "");
    assert_eq!(page.run("show()"), "disabled,hidden,hidden 2 2 2");
    assert_eq!(page.host.seen.borrow().len(), 3);
}

#[test]
fn later_defaults_and_language_edits_preserve_the_selected_track_without_fetching() {
    let mut page = Page::new("<video></video>", &[("one.vtt", ONE), ("two.vtt", TWO)]);
    let setup = "const v = document.querySelector('video');
        const make = (lang, src) => {
            const t = document.createElement('track');
            t.default = true; t.srclang = lang; t.src = src; return t;
        };
        const a = make('fr', 'one.vtt'), b = make('en', 'two.vtt');
        const report = () => console.log(a.track.language, a.track.mode, b.track.mode, b.readyState);
        v.append(a)";
    assert_eq!(page.run(setup), "");
    assert_eq!(page.run("v.prepend(b); a.srclang = 'fr-CA'; a.default = false"), "");
    assert_eq!(page.run("report()"), "fr-CA showing disabled 0");
    assert_eq!(page.run("a.remove(); b.srclang = 'fr-CA'"), "");
    assert_eq!(page.run("console.log(b.track.mode, b.readyState)"), "disabled 0");
    assert_eq!(page.host.seen.borrow().len(), 1);
    assert_eq!(page.run("b.track.mode = 'showing'"), "");
    assert_eq!(page.run("console.log(b.track.language, b.track.cues[0].text)"), "fr-CA C");
    assert_eq!(page.host.seen.borrow().len(), 2);
}

#[test]
fn showing_script_subtitles_block_caption_defaults_but_not_other_kinds() {
    let mut page = Page::new("<video></video>", &[("one.vtt", ONE), ("two.vtt", TWO)]);
    let setup = "const v = document.querySelector('video');
        const selected = v.addTextTrack('subtitles', 'Chosen', 'es');
        selected.mode = 'showing';
        for (const kind of ['captions', 'descriptions', 'chapters', 'chapters']) {
            const t = document.createElement('track');
            t.kind = kind; t.default = true; t.srclang = 'en';
            t.src = kind === 'captions' ? 'two.vtt' : 'one.vtt';
            v.append(t);
        }";
    assert_eq!(page.run(setup), "");
    let report = "console.log([...v.textTracks].map(t => t.mode).join(), selected.language,
        [...v.children].map(t => t.readyState).join())";
    assert_eq!(page.run(report), "disabled,showing,hidden,hidden,showing es 0,2,2,2");
    assert_eq!(page.host.seen.borrow().len(), 3);
}

#[test]
fn errors_are_asynchronous_and_a_new_source_can_recover() {
    let mut page = Page::new(VIDEO, &[("bad.vtt", "<html>not captions"), ("two.vtt", TWO)]);
    let script = "const node = document.querySelector('track'), t = node.track;
        const urls = ['bad.vtt', '', 'two.vtt'];
        node.onerror = e => {
            console.log(e.type, e.bubbles, node.readyState === node.ERROR, t.cues.length);
            node.src = urls.shift();
        };
        node.onload = () => console.log(node.readyState, t.cues.length, t.cues[0].text);
        t.mode = 'showing'; console.log('enabled')";
    assert_eq!(
        page.run(script),
        "enabled\nerror false true 0\nerror false true 0\nerror false true 0\n2 1 C"
    );
    assert_eq!(page.host.seen.borrow().len(), 3);
}

#[test]
fn changing_source_after_response_discards_queued_cues() {
    let mut page = Page::new(VIDEO, &[("two.vtt", TWO)]);
    turn(
        &mut page,
        "const node = document.querySelector('track');
        node.track.mode = 'hidden';
        node.onload = () => console.log('load', node.track.cues[0].text);
        node.onerror = () => console.log('error')",
    );
    let (id, request) = page.host.requests.borrow_mut().pop().unwrap();
    let old = Response::found(request.url, "text/vtt", ONE.as_bytes().to_vec());
    page.world.respond(&mut page.vm, id, Ok(old));
    assert_eq!(page.run("node.src = 'two.vtt'"), "error\nload C");
}

#[test]
fn cancellation_survives_late_answers_and_reinsertion() {
    let mut page = Page::new(VIDEO, &[("two.vtt", TWO)]);
    let setup = "const node = document.querySelector('track'), media = node.parentNode, t = node.track;
        t.mode = 'hidden';
        node.onload = () => console.log('load', t.cues[0].text);
        node.onerror = () => console.log('error')";
    turn(&mut page, setup);
    let (old, request) = page.host.requests.borrow()[0].clone();
    turn(&mut page, "node.src = 'two.vtt'");
    assert_eq!(page.host.requests.borrow().len(), 1);
    assert_ne!(page.host.requests.borrow()[0].0, old);
    let stale = Response::found(request.url, "text/vtt", ONE.as_bytes().to_vec());
    page.world.respond(&mut page.vm, old, Ok(stale));
    turn(&mut page, "t.mode = 'disabled'; console.log(node.readyState, t.cues)");
    assert!(page.host.requests.borrow().is_empty());
    turn(&mut page, "t.mode = 'showing'");
    assert_eq!(page.host.requests.borrow().len(), 1);
    turn(&mut page, "node.remove(); console.log(node.readyState, t.cues.length)");
    assert!(page.host.requests.borrow().is_empty());
    turn(&mut page, "media.append(node)");
    page.vm.collect_garbage();
    page.settle();
    // Another address ends the first request with an error, unlike the others.
    assert_eq!(page.log(), "0 null\n0 0\nerror\nload C");
}

#[test]
fn requests_use_the_parent_media_cors_settings_and_document() {
    let mut page = Page::new(VIDEO, &[]);
    turn(&mut page, "const video = document.querySelector('video'); video.textTracks[0].mode = 'hidden'");
    turn(&mut page, "video.crossOrigin = 'anonymous'");
    turn(&mut page, "video.crossOrigin = 'use-credentials'");
    assert_eq!(page.host.requests.borrow().len(), 1);
    let seen = page.host.seen.borrow();
    assert_eq!(seen.len(), 3);
    for request in seen.iter() {
        assert_eq!(request.destination, Destination::Track);
        assert_eq!(request.redirect, Redirect::Follow);
        assert!(request.policies.is_some() && request.place.is_some());
        assert_eq!(request.client.as_ref().unwrap().as_str(), "https://example.org/dir/page.html");
        assert_eq!(request.url.as_str(), "https://example.org/dir/one.vtt");
    }
    assert_eq!((seen[0].mode, seen[0].credentials), (Mode::SameOrigin, Credentials::Include));
    assert_eq!((seen[1].mode, seen[1].credentials), (Mode::Cors, Credentials::SameOrigin));
    assert_eq!((seen[2].mode, seen[2].credentials), (Mode::Cors, Credentials::Include));
}

#[test]
fn only_html_attributes_choose_the_source_and_credentials() {
    let mut page = Page::new("", &[("one.vtt", ONE)]);
    let script = "const video = document.createElement('video');
        const a = document.createElement('track'), b = document.createElement('track');
        video.setAttributeNS('urn:other', 'crossorigin', 'use-credentials');
        a.setAttributeNS('urn:other', 'default', ''); a.src = 'other.vtt';
        b.setAttributeNS('urn:other', 'src', 'other.vtt');
        b.setAttributeNS('urn:other', 'kind', 'metadata'); b.default = true;
        video.append(a, b)";
    assert_eq!(page.run(script), "");
    assert!(page.host.seen.borrow().is_empty());
    let check = "console.log(a.track.mode, b.track.mode, b.track.kind, b.readyState);
        b.onload = () => console.log(b.track.cues.length); b.src = 'one.vtt'";
    // Without an address, there is nothing to load.
    assert_eq!(page.run(check), "disabled showing subtitles 3\n2");
    let seen = page.host.seen.borrow();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].mode, Mode::SameOrigin);
}

#[test]
fn adopting_a_media_tree_restarts_in_the_new_window() {
    let html = "<iframe src=child/page.html></iframe><video><track src=one.vtt></video>";
    let mut page = Page::new(html, &[("child/page.html", "<body>"), ("child/one.vtt", TWO)]);
    turn(&mut page, "const video = document.querySelector('video'); video.textTracks[0].mode = 'hidden'");
    assert_eq!(page.host.requests.borrow().len(), 1);
    let adopt = "const frame = document.querySelector('iframe'), doc = frame.contentDocument;
        const el = video.firstChild;
        el.onload = () => {
            const cue = el.track.cues[0];
            console.log(cue.text, cue instanceof frame.contentWindow.VTTCue,
                cue.getCueAsHTML().ownerDocument === doc);
        };
        doc.body.append(video)";
    turn(&mut page, adopt);
    assert_eq!(page.host.requests.borrow().len(), 1);
    assert_eq!(page.host.requests.borrow()[0].1.url.path(), "/dir/child/one.vtt");
    page.settle();
    assert_eq!(page.log(), "C true true");
}

#[test]
fn pending_blobs_keep_a_detached_tree_alive_and_ignore_old_results() {
    STRESS.set(1);
    let mut page = Page::new("", &[]);
    let script = r#"
        (() => {
            const node = document.createElement('track');
            const url = text => URL.createObjectURL(new Blob(['WEBVTT\n\n' + text], {type:'text/vtt'}));
            const first = url('00:00.000 --> 00:01.000\nold');
            const next = url('REGION\nid:r width:60%\n\n00:00.000 --> 00:01.000 region:r\nnew\n\n' +
                '00:01.000 --> 00:02.000 region:r\nlast');
            node.default = true; node.src = first;
            node.onload = () => {
                console.log('loaded', node.track.cues.length);
                globalThis.saved = node.track.cues;
                URL.revokeObjectURL(next);
            };
            node.onerror = () => console.log('failed');
            document.createElement('video').append(node);
            queueMicrotask(() => { node.src = next; URL.revokeObjectURL(first) });
        })()
    "#;
    turn(&mut page, script);
    page.vm.collect_garbage();
    page.settle();
    assert_eq!(page.log(), "loaded 2");
    page.vm.collect_garbage();
    let check = "console.log(saved[0].text, saved[0].track.cues === saved, saved[0].region.id,
        saved[0].region === saved[1].region, saved[1].region.width); saved = null";
    assert_eq!(page.run(check), "new true r true 60");
    for _ in 0..3 {
        page.vm.collect_garbage();
    }
    assert!(page.world.document.borrow().loose_roots().count() <= 1);
}

#[test]
fn revocation_keeps_already_opened_tracks_but_prevents_new_ones() {
    let mut page = Page::new("", &[]);
    let script = r#"
        const url = URL.createObjectURL(new Blob(['WEBVTT\n\n00:00.000 --> 00:02.000\nhi']));
        function openTrack() {
            const node = document.createElement('track');
            node.src = url; node.track.mode = 'hidden';
            node.onload = () => console.log(node.track.cues[0].text);
            node.onerror = () => console.log('gone');
            document.createElement('video').append(node);
        }
        openTrack(); openTrack();
        queueMicrotask(() => { URL.revokeObjectURL(url); openTrack() });
    "#;
    assert_eq!(page.run(script), "hi\nhi\ngone");
}

#[test]
fn a_sandboxed_track_cannot_read_a_parent_blob() {
    let child = "<script>onmessage = e => {
        const audio = document.createElement('audio'), t = document.createElement('track');
        audio.crossOrigin = 'anonymous'; t.src = e.data; t.default = true;
        t.onerror = t.onload = e => parent.postMessage([e.type, t.track.cues.length].join(), '*');
        audio.append(t);
    }</script>";
    let html = r#"<iframe sandbox=allow-scripts src=child.html></iframe><script>
        const url = URL.createObjectURL(new Blob(['WEBVTT\n\n00:00.000 --> 00:01.000\nprivate']));
        onmessage = e => console.log(e.data);
        onload = () => frames[0].postMessage(url, '*');
    </script>"#;
    assert_eq!(Page::new(html, &[("child.html", child)]).log(), "error,0");
}

#[test]
fn opaque_answers_and_oversized_blobs_publish_nothing() {
    let mut page = Page::new(VIDEO, &[]);
    let script = "const node = document.querySelector('track');
        node.onerror = () => console.log('error', node.readyState, node.track.cues.length);
        node.track.mode = 'hidden'";
    turn(&mut page, script);
    let (id, request) = page.host.requests.borrow_mut().pop().unwrap();
    let mut response = Response::found(request.url, "text/vtt", ONE.as_bytes().to_vec());
    response.kind = ResponseKind::Opaque;
    page.world.respond(&mut page.vm, id, Ok(response));
    assert_eq!(page.log(), "");
    assert_eq!(page.run(""), "error 3 0");
    let large = r#"const blob = new Blob(['WEBVTT\n\n', new Uint8Array(4 << 20)], {type:'text/vtt'});
        node.src = URL.createObjectURL(blob)"#;
    assert_eq!(page.run(large), "error 3 0");
}
