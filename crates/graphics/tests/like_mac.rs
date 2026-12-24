//! Compares text on macOS with what the system itself draws.
#![cfg(target_os = "macos")]

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, Stdio};

use spook_css::font::{FontOptions, Smoothing};
use spook_css::{Color, ComputedStyle, FontFamily, FontRequest, Language};
use spook_graphics::{DisplayItem, DisplayList, Rasterizer};
use spook_text::{Fonts, TextShaper};

const WORDS: &str = "The quick brown fox";
/// The font, its size, how bright the text is, and the text.
const SAMPLES: [(&str, f32, f32, &str); 21] = [
    ("system", 11.0, 0.0, WORDS),
    ("system", 13.0, 0.0, WORDS),
    ("system", 16.0, 0.0, WORDS),
    ("system", 20.0, 0.0, WORDS),
    ("system", 26.0, 0.0, WORDS),
    ("system", 26.0, 0.47, WORDS),
    ("system", 26.0, 0.7, WORDS),
    ("system", 30.0, 1.0, WORDS),
    ("system", 34.0, 0.0, WORDS),
    ("system", 80.0, 0.0, WORDS),
    ("Helvetica", 16.0, 0.0, "🍪"),
    ("Helvetica", 20.0, 0.0, "🍪"),
    ("Helvetica", 32.0, 0.0, "🍪"),
    ("system", 32.0, 0.0, "مرحبا بكم في المتصفح"),
    ("system", 32.0, 0.0, "שלום לכולם"),
    ("Helvetica", 24.0, 0.0, WORDS),
    ("Helvetica", 32.0, 0.0, WORDS),
    ("Helvetica", 32.0, 1.0, WORDS),
    ("Times", 32.0, 0.0, WORDS),
    ("Menlo", 26.0, 0.0, WORDS),
    ("Helvetica", 32.0, 0.0, "مرحبا بكم في المتصفح"),
];

fn request(family: &str, size: f32) -> FontRequest {
    let family = match family {
        "system" => FontFamily::SystemUi,
        name => FontFamily::Named(name.into()),
    };
    FontRequest {
        families: [family].into(),
        size,
        language: Language::default(),
        ..ComputedStyle::default().font()
    }
}

/// How wide the text is, and how many pixels it covers.
fn drawn(fonts: &Fonts, request: &FontRequest, light: f32, text: &str) -> [f32; 2] {
    let is_rtl = text.starts_with(|c| ('\u{590}'..'\u{700}').contains(&c));
    let shaped = fonts.shape_in(request, text, Some(is_rtl));
    let level = (light * 255.0).round() as u8;
    let mut list = DisplayList::default();
    let size = request.size;
    list.items.push(DisplayItem::Text {
        shaped: shaped.clone(),
        origin: [10.0, (size * 1.5).round()],
        size,
        color: Color { r: level, g: level, b: level, a: 255 },
        blur: None,
    });
    list.finish();
    let [width, height] = [shaped.width + 20.0, size * 2.0 + 20.0].map(|side| side as u32);
    let picture = Rasterizer::new(fonts.glyphs()).picture(&list, width, height).unwrap();
    let covered: f32 = picture.pixels().2.chunks(4).map(|pixel| f32::from(pixel[3]) / 255.0).sum();
    [shaped.width, covered]
}

#[test]
fn text_looks_as_the_system_draws_it() {
    let mut asked = String::new();
    for (family, size, light, text) in SAMPLES {
        writeln!(asked, "{family}\t{size}\t{light}\t{text}").unwrap();
    }
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/core_text.py");
    let mut python = Command::new("python3")
        .args(["-I", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("Python comes with the tools of Xcode");
    python.stdin.take().unwrap().write_all(asked.as_bytes()).unwrap();
    let output = python.wait_with_output().unwrap();
    assert!(output.status.success());
    let output = String::from_utf8(output.stdout).unwrap();
    assert_eq!(output.lines().count(), SAMPLES.len(), "{output}");

    let fonts = Fonts::new();
    let mut table = String::new();
    let mut is_right = true;
    for ((family, size, light, text), theirs) in SAMPLES.into_iter().zip(output.lines()) {
        let theirs: Vec<f32> = theirs.split(' ').map(|number| number.parse().unwrap()).collect();
        let usual = request(family, size);
        let mut thin = usual.clone();
        let options = FontOptions { smoothing: Smoothing::Antialiased, ..FontOptions::default() };
        thin.options = Some(options.into());
        let [width, covered] = drawn(&fonts, &usual, light, text);
        let [_, plain] = drawn(&fonts, &thin, light, text);
        write!(table, "{family} {size} {light} {text}:").unwrap();
        // Pictures are made smaller in different ways, and the letters differ a little between versions of macOS.
        let most = if text == "🍪" { 0.08 } else { 0.06 };
        for (ours, theirs, most) in
            [(width, theirs[0], 0.01), (covered, theirs[1], most), (plain, theirs[2], most)]
        {
            let is_close = (ours - theirs).abs() <= theirs * most;
            is_right &= is_close;
            write!(table, " {ours:.1}/{theirs:.1}{}", if is_close { "" } else { "!" }).unwrap();
        }
        table.push('\n');
    }
    assert!(is_right, "ours/theirs for width, usual and plain letters\n{table}");
}

#[test]
fn lines_are_as_high_as_in_safari() {
    let fonts = Fonts::new();
    let heights = [(10, 12), (12, 14), (13, 15), (14, 16), (16, 18), (18, 21), (20, 23), (24, 28), (32, 37)];
    for (size, height) in heights {
        let metrics = fonts.metrics(&request("Helvetica", size as f32));
        assert_eq!(metrics.ascent + metrics.descent + metrics.line_gap, height as f32, "{size}");
    }
}
