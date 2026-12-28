use spook_text::{Fonts, TextShaper};
use std::{hint::black_box, time::Instant};
fn main() {
    let fonts = Fonts::new();
    let request = spook_css::ComputedStyle::default().font();
    let corpus = include_str!("../../../AGENTS.md");
    let words = corpus.split_inclusive(char::is_whitespace).collect::<Vec<_>>();
    for group in [0,1,2] {
        let sample: Vec<_> = words.iter().filter(|s| match group {
            0 => s.len() <= 7,
            1 => s.len() > 7,
            _ => true
        }).collect();
        let shape = || for s in &sample {
            black_box(fonts.shape_in(&request, black_box(s), Some(false)));
        };
        shape();
        let count = 10_000_000 / sample.len();
        let start = Instant::now();
        for _ in 0..count { shape(); }
        println!("group {group}: {:.2} ns", start.elapsed().as_nanos() as f64 / (count*sample.len()) as f64);
    }
}
