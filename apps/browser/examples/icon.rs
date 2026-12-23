//! Draws the icons of the application, for `macos/bundle.sh`.
//!
//! `cargo run -p spook-browser --example icon -- <directory>`

use spook_engine::Page;
use std::error::Error;
use std::fs::{File, create_dir_all};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(std::env::args().nth(1).ok_or("usage: icon <directory>")?);
    create_dir_all(&directory)?;
    // On macOS, icons have some space around them.
    let logo = include_str!("../assets/spook.svg")
        .replace("viewBox=\"0 0 128 128\"", "viewBox=\"-10.5 -10.5 149 149\"");
    let mut page = Page::new(1.0, 1.0);
    for size in [16, 32, 128, 256, 512] {
        for (scale, suffix) in [(1, ""), (2, "@2x")] {
            let picture = page.draw_svg(&logo, size * scale).ok_or("could not draw the logo")?;
            let (width, height, pixels) = picture.pixels();
            let file = File::create(directory.join(format!("icon_{size}x{size}{suffix}.png")))?;
            let mut encoder = png::Encoder::new(file, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.write_header()?.write_image_data(&pixels)?;
        }
    }
    Ok(())
}
