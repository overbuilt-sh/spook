//! WebVTT files, independent of loading, JS and the media timeline.

use spook_html::webvtt::{FileError, MAX_FILE_BYTES, parse_file};

#[test]
fn decode_and_collect_cues() {
    let bytes = b"\xef\xbb\xbfWEBVTT\tcaptions\r\nX-TIMESTAMP-MAP=ignored\r\n\r\n\
        NOTE a comment\rlines of notes\r\rSTYLE\n::cue { color: red }\n\n\
        first cue\r\n00:01.005 --> 01:02:03.456\r\n <i>one</i> \nsecond\0line\r\r\
        001:00:00.000-->001:00:01.250\ncaf\xc3\xa9 \xff";
    let file = parse_file(bytes).unwrap();
    assert_eq!(file.cues.len(), 2);
    let first = &file.cues[0];
    assert_eq!(first.id, "first cue");
    assert_eq!((first.start, first.end), (1.005, 3723.456));
    assert_eq!(first.text, " <i>one</i> \nsecond\u{fffd}line");
    let second = &file.cues[1];
    assert_eq!((second.start, second.end), (3600.0, 3601.25));
    assert_eq!(second.id, "");
    assert_eq!(second.text, "café \u{fffd}");
}

#[test]
fn end_timestamp_stops_at_the_first_non_digit_and_keeps_later_settings() {
    let file = parse_file(
        b"WEBVTT\n\n00:00.000 --> 00:01.000\0align:end\nA\n\n\
          00:00.000 --> 00:01.000\0 align:end\nB\n\n\
          00:00.000\0 --> 00:01.000\nbad start\n\n\
          00:00.000 --> 00:01.0007\nbad end\n\n\
          00:01.000 --> 00:02.000\xff line:2\nC",
    )
    .unwrap();
    assert_eq!(file.cues.len(), 3);
    assert_eq!(file.cues[0].settings.align, "center");
    assert_eq!(file.cues[1].settings.align, "end");
    assert_eq!(file.cues[2].settings.line, Some(2.0));
}

#[test]
fn cue_lines_allow_finite_signed_decimals_and_unsigned_percentages() {
    let parse = |line: &str| {
        let text = format!("WEBVTT\n\n00:00.000 --> 00:01.000 line:{line}\na");
        parse_file(text.as_bytes()).unwrap().cues.remove(0).settings
    };
    assert_eq!(parse("-0").line.unwrap().to_bits(), 0);
    assert_eq!(parse("-1.25").line, Some(-1.25));
    assert_eq!(parse("0.25%").line, Some(0.25));
    assert!(!parse("0.25%").snap_to_lines);
    assert_eq!(parse(&f64::MAX.to_string()).line, Some(f64::MAX));
    assert_eq!(parse(&"9".repeat(400)).line, None);
    for bad in ["-.1", "-0%", "1.", "1..2", "1e5", "0.3%,startend"] {
        assert_eq!(parse(bad).line, None);
    }
}

#[test]
fn repeated_coordinates_preserve_omitted_alignments_and_reject_invalid_pairs() {
    let source = "WEBVTT\n\n00:00.000 --> 00:01.000 \
        line:2,end line:75% line:4,bad line:bad,start \
        position:20%,line-right position:80% position:40%,bad position:bad,center\nA\n\n\
        00:01.000 --> 00:02.000 line:10%,center line:1,start \
        position:50%,center position:25%,line-left\nB";
    let file = parse_file(source.as_bytes()).unwrap();
    let a = &file.cues[0].settings;
    assert_eq!((a.line, a.line_align, a.snap_to_lines), (Some(75.0), "end", false));
    assert_eq!((a.position, a.position_align), (Some(80.0), "line-right"));
    let b = &file.cues[1].settings;
    assert_eq!((b.line, b.line_align, b.snap_to_lines), (Some(1.0), "start", true));
    assert_eq!((b.position, b.position_align), (Some(25.0), "line-left"));
}

#[test]
fn recover_at_timing_lines_and_reject_oversized_files() {
    for bad in ["", "WEBVTTbad", "webvtt\n", "\nWEBVTT", "<html>WEBVTT"] {
        assert_eq!(parse_file(bad.as_bytes()).unwrap_err(), FileError::InvalidSignature);
    }
    assert!(parse_file(b"WEBVTT").unwrap().cues.is_empty());
    let text = "WEBVTT\nbad metadata\n00:00.000 --> 00:02.000\nA\n\
        00:02.000 --> 00:05.000\nB\n\ninvalid\n00:60.000 --> 00:02.000\nskip\n\
        00:02.000 --> 00:05.01\nskip\n\n00:02.000 --> 00:05.0000\nskip\n\n\
        99999999999999999999:00:00.000 --> 00:00.001\nskip\n\n\
        00:00.000 --> 00:00.001";
    let file = parse_file(text.as_bytes()).unwrap();
    assert_eq!(file.cues.iter().map(|cue| cue.text.as_str()).collect::<Vec<_>>(), ["A", "B", ""]);
    let bytes = vec![0; MAX_FILE_BYTES + 1];
    assert_eq!(parse_file(&bytes).unwrap_err(), FileError::TooLarge);
    for block in ["00:00.000 --> 00:00.001\n\n".repeat(20_000), "REGION\nid:r\n\n".repeat(300)] {
        let input = format!("WEBVTT\n\n{block}");
        assert_eq!(parse_file(input.as_bytes()).unwrap_err(), FileError::TooLarge);
    }
}

#[test]
fn style_blocks_are_independent_and_only_collected_before_cues() {
    let input = "WEBVTT\r\n\r\nNOTE\r\nSTYLE\r\nignored\r\n\r\n\
        STYLE \t\r\n::cue {\r\n color: green;\r\n}\r\n\r\n\
        STYLE\r\n::cue(.a) { color: blue }\r\n\r\n\
        STYLE\r\n00:00.000 --> 00:01.000\r\ntext\r\n\r\n\
        STYLE\r\n::cue { color: red }\r\n\r\n00:01.000 --> 00:02.000\r\nlast";
    let file = parse_file(input.as_bytes()).unwrap();
    assert_eq!(file.styles, ["::cue {\n color: green;\n}", "::cue(.a) { color: blue }"]);
    assert_eq!(file.cues.len(), 2);
    assert_eq!(file.cues[0].id, "STYLE");
    assert_eq!(file.cues[1].text, "last");
}

#[test]
fn recover_style_only_in_headers_terminated_by_a_timing_line() {
    let header = "WEBVTT\nNOTE\ncomment\nSTYLE\n::cue { color: green }\n";
    let cue = "00:00.000 --> 00:01.000\nHello";
    let recovered = parse_file(format!("{header}{cue}").as_bytes()).unwrap();
    assert_eq!(recovered.styles, ["::cue { color: green }"]);
    assert_eq!(recovered.cues[0].text, "Hello");
    let normal = parse_file(format!("{header}\n{cue}").as_bytes()).unwrap();
    assert!(normal.styles.is_empty());
}

#[test]
fn style_limits_drop_whole_sheets_without_losing_cues() {
    let large = format!("STYLE\n::cue {{ color: red }}\n{}\n\n", "x".repeat(16_384));
    let small = "STYLE\n::cue { color: green }\n\n".repeat(20);
    let input = format!("WEBVTT\n\n{large}{small}00:00.000 --> 00:01.000\nkept");
    let file = parse_file(input.as_bytes()).unwrap();
    assert_eq!(file.styles.len(), 16);
    assert!(file.styles.iter().all(|sheet| sheet == "::cue { color: green }"));
    assert_eq!(file.cues[0].text, "kept");
}

#[test]
fn region_links_follow_setting_order_and_distinguish_missing_from_empty() {
    for (settings, expected) in [
        ("region:r region:missing", None),
        ("region:r region:R", None),
        ("region:r region:", Some(0)),
        ("region:r size:50% size:100%", None),
        ("region:r size:100% position:30%", Some(0)),
        ("region:r line:0", None),
        ("region:r vertical:rl", None),
        ("region:r size:101% line:auto vertical:bad", Some(0)),
        ("size:50% region:r", Some(0)),
        ("line:0 region:r", Some(0)),
        ("vertical:lr region:r", Some(0)),
    ] {
        let source = format!("WEBVTT\n\nREGION\nid:r\n\n00:00.000 --> 00:01.000 {settings}\nx");
        let file = parse_file(source.as_bytes()).unwrap();
        assert_eq!(file.cues[0].settings.region, expected, "{settings}");
    }
}

#[test]
fn region_blocks_preserve_order_and_stop_at_the_first_cue() {
    let source = "WEBVTT\n\nREGION\n\nREGION\nwidth:30%\n\nREGION\nid:a:b width:10%\n\n\
        REGION\t\x0c\nid:a:b width:80%\n\nREGION\n00:00.000 --> 00:01.000 region:a:b\nA\n\n\
        REGION\nid:a:b width:90%\n\n00:01.000 --> 00:02.000 region:a:b\nB";
    let file = parse_file(source.as_bytes()).unwrap();
    assert_eq!(file.regions.len(), 3);
    assert_eq!(file.regions[0].id, "");
    assert_eq!(file.regions[0].width, 30.0);
    assert_eq!(file.regions[2].width, 80.0);
    assert_eq!(file.cues.len(), 2);
    assert_eq!(file.cues[0].id, "REGION");
    assert!(file.cues.iter().all(|cue| cue.settings.region == Some(2)));
    let many = format!("WEBVTT\n\n{}", "REGION\nwidth:10%\n\n".repeat(257));
    assert_eq!(parse_file(many.as_bytes()).unwrap_err(), FileError::TooLarge);
}

#[test]
fn parse_settings_and_resolve_regions() {
    let text = "WEBVTT\n\nREGION\nid:box\nwidth:50% lines:4 scroll:up\n\
        regionanchor:10%,90%\nviewportanchor:25.5%,75% viewportanchor:10%,101%\n\n\
        00:00.000 --> 00:01.000 region:box position:42%,line-right align:left\nA\n\n\
        00:01.000 --> 00:02.000 region:box\nB\n\n\
        00:02.000 --> 00:03.000 region:box vertical:lr line:5.5%,end size:70% align:end\nC\n\n\
        00:03.000 --> 00:04.000 line:-2,center line:+4 size:1e1% position:25%,bad align:middle\nD";
    let file = parse_file(text.as_bytes()).unwrap();
    let region = &file.regions[0];
    assert_eq!((region.id.as_str(), region.width, region.lines, region.scroll), ("box", 50.0, 4, "up"));
    assert_eq!((region.region_anchor, region.viewport_anchor), ([10.0, 90.0], [25.5, 75.0]));
    let a = &file.cues[0].settings;
    assert_eq!((a.region, file.cues[1].settings.region), (Some(0), Some(0)));
    assert_eq!((a.position, a.position_align, a.align), (Some(42.0), "line-right", "left"));
    let c = &file.cues[2].settings;
    assert_eq!((c.region, c.vertical, c.size, c.align), (None, "lr", 70.0, "end"));
    assert_eq!((c.line, c.line_align, c.snap_to_lines), (Some(5.5), "end", false));
    let d = &file.cues[3].settings;
    assert_eq!((d.line, d.line_align, d.snap_to_lines), (Some(-2.0), "center", true));
    assert_eq!((d.size, d.position, d.align), (100.0, None, "center"));
}
