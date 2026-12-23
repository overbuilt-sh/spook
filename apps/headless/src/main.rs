//! `spook-headless <address or file> <output.png> [width] [height] [scale]`

use spook_engine::{Page, parse_address};
use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::time::Instant;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [address, output, sizes @ ..] = args.as_slice() else {
        return Err("usage: spook-headless <address or file> <output.png> [width] [height] [scale]".into());
    };
    let size = |index: usize, default: f32| sizes.get(index).map_or(Ok(default), |s| s.parse());
    let (width, height, scale) = (size(0, 1024.0)?, size(1, 768.0)?, size(2, 2.0)?);
    let url = parse_address(address).ok_or("that is not an address or a file")?;

    let mut page = Page::new(width, height);
    let start = Instant::now();
    page.navigate(url);
    page.wait();
    let loaded = start.elapsed();

    let (w, h) = ((width * scale) as u32, (height * scale) as u32);
    let mut pixels = vec![0; w as usize * h as usize * 4];
    let start = Instant::now();
    if !page.render(&mut pixels, w, h, scale) {
        return Err("invalid size".into());
    }
    eprintln!("{} — loaded in {loaded:.1?}, drawn in {:.1?}", page.title(), start.elapsed());

    let mut encoder = png::Encoder::new(BufWriter::new(File::create(output)?), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
