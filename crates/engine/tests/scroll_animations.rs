//! Animations that follow what scrolls:
//! <https://drafts.csswg.org/scroll-animations-1/>

use spook_engine::Page;
use std::time::Duration;

/// `#box` shows 100 pixels of 600, and has `#t` from 200 to 250.
const PAGE: &str = "<!doctype html><style>
    body { margin: 0 }
    #box { overflow-y: scroll; width: 100px; height: 100px }
    #before { height: 200px } #t { height: 50px } #after { height: 350px }
    @keyframes move { from { translate: 0px } to { translate: 100px } }
    .moves { animation: move linear }
    </style>";
const BOX: &str =
    "<div id=box><div id=before></div><div id=t></div><div id=after></div></div><div id=o></div>";

/// Runs the body of an async function and looks at the list that it returns.
#[track_caller]
fn check(html: &str, script: &str, expected: &str) {
    let mut page = Page::new(800.0, 600.0);
    page.load_html(
        &format!(
            "{PAGE}{html}<script>
            const next = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
            const moved = node => getComputedStyle(node).translate;
            const fails = run => {{ try {{ run(); return 'fine' }} catch (error) {{ return error.name }} }};
            (async () => {{ {script} }})().then(
                result => document.title = result.map(String).join(),
                error => document.title = 'error: ' + error);
            </script>"
        ),
        None,
    );
    page.run_until(Duration::from_secs(5), &mut |page| !page.title().is_empty());
    assert_eq!(page.title(), expected);
}

#[test]
fn what_sticks_is_in_view_for_longer() {
    check(
        "<style>
            #hold { height: 400px } #t { position: sticky; top: 0; bottom: 0 }
            #line { animation: move linear both; animation-timeline: --it }
            body { timeline-scope: --it } #t { view-timeline: --it }
        </style>
        <div id=line></div>
        <div id=box><div id=before></div><div id=hold><div style='height: 100px'></div><div id=t></div></div>
        <div id=before></div></div>",
        "const seen = [];
        // It is 300 pixels down and can go up by 100, so that it comes at 100. It
        // can go down by 250 and is 50 high, so that it is gone at 600.
        for (const top of [100, 350, 600]) {
            box.scrollTop = top;
            await next();
            seen.push(moved(line));
        }
        const { startOffset, endOffset } = line.getAnimations()[0].timeline;
        return [...seen, startOffset, endOffset];",
        "0px,50px,100px,100px,600px",
    );
}

#[test]
fn styles_follow_the_box_around_them() {
    check(
        &format!(
            "<style>#t {{ animation-timeline: scroll() }}</style>{}",
            BOX.replace("id=t", "id=t class=moves")
        ),
        "box.scrollTop = 250;
        await next();
        const [own] = t.getAnimations(), line = own.timeline;
        const seen = [moved(t), own.currentTime, line.currentTime, line.duration, line.axis,
            line instanceof ScrollTimeline, line.source === box, own.timeline === line];
        box.scrollTop = 500;
        await next();
        // Nothing comes after the end of what scrolls, so that it still shows.
        seen.push(moved(t), own.playState);
        box.scrollTop = 100;
        await next();
        return [...seen, moved(t), own.playState];",
        "50px,50%,50%,100%,block,true,true,true,100px,finished,20px,running",
    );
}

#[test]
fn scripts_make_timelines() {
    check(
        BOX,
        "box.scrollTop = 125;
        const line = new ScrollTimeline({ source: box, axis: 'y' }), none = new ScrollTimeline({ source: null });
        const seen = [line.source === box, line.axis, line.currentTime, none.source, none.currentTime,
            new ScrollTimeline().source === document.documentElement];
        box.scrollTop = 180;
        const view = new ViewTimeline({ subject: t, inset: [CSS.px(10), CSS.px(20)] });
        seen.push(view.subject === t, view.source === box, view.startOffset, view.endOffset, view.currentTime);
        return [...seen,
            fails(() => new ScrollTimeline({ axis: 'z' })), fails(() => new ViewTimeline()),
            fails(() => new ViewTimeline({ subject: t, inset: '1em' })),
            fails(() => new ViewTimeline({ subject: t, inset: [] })), document.timeline.duration];",
        "true,y,25%,null,null,true,true,true,120px,240px,50%,TypeError,TypeError,TypeError,TypeError,null",
    );
}

#[test]
fn times_have_the_unit_of_their_timeline() {
    check(
        BOX,
        "const timeline = new ScrollTimeline({ source: box });
        const own = o.animate({ translate: ['0px', '100px'] }, { duration: 1000, timeline });
        await own.ready;
        const seen = [own.startTime, own.currentTime, own.effect.getComputedTiming().endTime,
            fails(() => own.currentTime = 10), fails(() => own.startTime = CSS.ms(10))];
        own.currentTime = CSS.percent(25);
        seen.push(own.currentTime, moved(o));
        const timed = o.animate(null, 1000);
        timed.pause();
        timed.currentTime = CSS.ms(200);
        return [...seen, timed.currentTime, fails(() => timed.currentTime = CSS.percent(20))];",
        "0%,0%,100%,TypeError,TypeError,25%,25px,200,TypeError",
    );
}

#[test]
fn ranges_name_parts_of_the_way_through() {
    check(
        BOX,
        "const own = o.animate({ translate: ['0px', '100px'] },
            { timeline: new ViewTimeline({ subject: t }), rangeStart: 'entry', rangeEnd: 'entry 100%' });
        box.scrollTop = 125;
        await next();
        const progress = () => Math.round(own.effect.getComputedTiming().progress * 100);
        const seen = [progress(), own.rangeStart.rangeName, own.rangeStart.offset, own.rangeEnd.offset];
        own.rangeStart = 'normal';
        own.rangeEnd = { rangeName: 'contain', offset: CSS.percent(100) };
        await next();
        // From 100 to 200.
        return [...seen, own.rangeStart, progress(), fails(() => own.rangeStart = '1em'),
            fails(() => own.rangeEnd = { rangeName: 'nowhere' })];",
        "50,entry,0%,100%,normal,25,TypeError,TypeError",
    );
    check(
        &format!(
            "<style>#t {{ animation-timeline: view(); animation-range: exit }}</style>{}",
            BOX.replace("id=t", "id=t class=moves")
        ),
        "box.scrollTop = 150;
        await next();
        const seen = [moved(t)];
        box.scrollTop = 225;
        await next();
        return [...seen, moved(t)];",
        "none,50px",
    );
}

#[test]
fn names_reach_as_far_as_their_scope() {
    check(
        &format!(
            "<style>#box {{ scroll-timeline: --way }} .moves {{ animation-timeline: --way }}</style>{}",
            BOX.replace("id=t", "id=t class=moves").replace("id=o", "id=o class=moves")
        ),
        "const [inner] = t.getAnimations(), [outer] = o.getAnimations();
        box.scrollTop = 250;
        await next();
        // All of the page can use a name that no scope keeps to itself.
        const seen = [inner.timeline.source === box, outer.timeline.source === box, moved(o)];
        box.style.setProperty('timeline-scope', '--way');
        await next();
        seen.push(inner.timeline.source === box, outer.timeline, moved(o));
        box.style.setProperty('timeline-scope', 'none');
        document.body.style.setProperty('timeline-scope', '--way');
        await next();
        return [...seen, outer.timeline?.source === box, moved(o)];",
        "true,true,50px,true,null,none,true,50px",
    );
}

#[test]
fn the_nearest_box_that_scrolls_counts() {
    check(
        &format!(
            "<div id=outer style='overflow: scroll; height: 300px'>{BOX}<div style='height: 900px'></div></div>"
        ),
        "const view = new ViewTimeline({ subject: t });
        const seen = [view.source === box];
        box.style.overflow = 'visible';
        seen.push(view.source === outer);
        outer.style.overflow = 'visible';
        seen.push(view.source === document.documentElement);
        t.style.display = 'none';
        seen.push(view.source);
        await next();
        seen.push(view.currentTime);
        t.style.display = box.style.overflow = '';
        await next();
        return [...seen, view.source === box, view.currentTime !== null];",
        "true,true,true,null,null,true,true",
    );
}

#[test]
fn boxes_can_change_or_leave() {
    check(
        BOX,
        "const box = document.getElementById('box');
        const own = o.animate({ translate: ['0px', '100px'] }, { timeline: new ScrollTimeline({ source: box }) });
        box.scrollTop = 250;
        await next();
        const seen = [moved(o)];
        after.style.height = '850px';
        await next();
        seen.push(moved(o));
        box.style.height = '350px';
        await next();
        seen.push(Math.round(own.currentTime.value));
        box.remove();
        await next();
        seen.push(own.currentTime, moved(o));
        document.body.append(box);
        box.scrollTop = 0;
        await next();
        return [...seen, own.currentTime, moved(o)];",
        "50px,25px,33,null,none,0%,0px",
    );
}
