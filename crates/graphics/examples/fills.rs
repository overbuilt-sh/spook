//! Draws the same chart again and again, to count what that takes:
//! `perf stat -e instructions:u,cycles:u fills 300`

use spook_css::Color;
use spook_graphics::surface::{Blend, Clip, Ink, Line, Pen, Surface, filled, outline};
use spook_graphics::{LineCap, LineJoin};
use spook_text::OutlineCommand::{self, Close, Cubic, Move};

const WHOLE: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn rect([x, y, width, height]: [f32; 4]) -> Vec<OutlineCommand> {
    let to = |x, y| OutlineCommand::Line([x, y]);
    vec![Move([x, y]), to(x + width, y), to(x + width, y + height), to(x, y + height), Close]
}

fn circle(x: f32, y: f32, r: f32) -> Vec<OutlineCommand> {
    let k = r * 0.552;
    vec![
        Move([x + r, y]),
        Cubic([x + r, y + k], [x + k, y + r], [x, y + r]),
        Cubic([x - k, y + r], [x - r, y + k], [x - r, y]),
        Cubic([x - r, y - k], [x - k, y - r], [x, y - r]),
        Cubic([x + k, y - r], [x + r, y - k], [x + r, y]),
        Close,
    ]
}

fn main() {
    let rounds: usize = std::env::args().nth(1).and_then(|count| count.parse().ok()).unwrap_or(100);
    let (width, height) = (800.0_f32, 400.0_f32);
    let mut surface = Surface::new(width as u32, height as u32);
    let area = filled(&rect([30.0, 10.0, width - 40.0, height - 40.0])).expect("it is not empty");
    let clip = Clip::new([width as u32, height as u32], Some(&area), false, None);
    let line = |width| Line {
        width,
        cap: LineCap::Butt,
        join: LineJoin::Miter,
        miter: 10.0,
        dash: Vec::new(),
        dash_offset: 0.0,
    };
    let value = |index: usize| 200.0 + 150.0 * (index as f32 * 0.37).sin();
    for _ in 0..rounds {
        surface.clear();
        let mut draw = |path: Option<_>, color: [u8; 4], is_inside: bool| {
            let [r, g, b, a] = color;
            let pen = Pen {
                ink: &Ink::Color(Color { r, g, b, a }),
                transform: WHOLE,
                alpha: 1.0,
                blend: Blend::OVER,
                shadow: None,
                clip: clip.as_ref().filter(|_| is_inside),
                smooth: true,
            };
            path.into_iter().for_each(|path| surface.fill(path, false, &pen));
        };
        // The grid, bars, a line with its points, and what is below it.
        for index in 0..20 {
            let (x, y) = (30.5 + index as f32 * 38.0, 10.5 + index as f32 * 18.0);
            let across = [Move([30.0, y]), OutlineCommand::Line([width - 10.0, y])];
            let down = [Move([x, 10.0]), OutlineCommand::Line([x, height - 30.0])];
            draw(outline(&across, &line(1.0), WHOLE), [0, 0, 0, 25], false);
            draw(outline(&down, &line(1.0), WHOLE), [0, 0, 0, 25], false);
        }
        for index in 0..60 {
            let x = 32.3 + index as f32 * 12.6;
            let bar = rect([x, value(index), 9.7, height - 30.0 - value(index)]);
            draw(filled(&bar), [54, 162, 235, 128], true);
            draw(outline(&bar, &line(1.0), WHOLE), [54, 162, 235, 255], true);
        }
        let places = (0..120).map(|index| [30.0 + index as f32 * 6.4, value(index * 2 + 5)]);
        let mut path: Vec<_> = places.clone().map(OutlineCommand::Line).collect();
        path[0] = Move([30.0, value(5)]);
        draw(outline(&path, &line(3.0), WHOLE), [255, 99, 132, 255], true);
        path.extend([[width - 10.0, height - 30.0], [30.0, height - 30.0]].map(OutlineCommand::Line));
        draw(filled(&path), [255, 99, 132, 60], true);
        for [x, y] in places {
            draw(filled(&circle(x, y, 3.0)), [255, 99, 132, 255], true);
            draw(outline(&circle(x, y, 3.0), &line(1.0), WHOLE), [255, 255, 255, 255], true);
        }
        // Nothing is drawn before somebody wants to see it.
        surface.picture();
    }
    let sum: u64 = surface.read(0, 0, width as u32, height as u32).iter().map(|byte| u64::from(*byte)).sum();
    println!("{sum}");
}
