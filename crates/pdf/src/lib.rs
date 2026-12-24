//! Writes display lists as PDF files: <https://www.iso.org/standard/75839.html>
//!
//! Text stays text and shapes stay shapes. Only what PDF has no way to say
//! becomes a picture, such as filters and soft shadows.
//!
//! Known gaps: filters on what is behind a box are left out, and photos take
//! more room than the files that they are from.

mod convert;
mod fonts;
mod page;

use fonts::Fonts;
use krilla::geom::Size;
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::{Data, Document};
use page::Painter;
use spook_graphics::{Bitmap, DisplayList, Rasterizer};
use std::collections::HashMap;
use std::sync::Arc;

/// PDF counts in points, of which there are 72 in an inch, and CSS has 96 pixels.
const POINT: f32 = 0.75;

/// A file that is being written, one page after the other.
pub struct Writer {
    document: Document,
    tools: Tools,
}

/// What all pages have in common.
struct Tools {
    rasterizer: Rasterizer,
    fonts: Fonts,
    pictures: HashMap<(usize, u32), (Arc<Bitmap>, Image)>,
}

impl Writer {
    /// `rasterizer` has to be for the fonts of the pages.
    pub fn new(rasterizer: Rasterizer, title: &str) -> Self {
        let mut document = Document::new();
        document.set_metadata(Metadata::new().title(title.to_owned()).producer("Spook".to_owned()));
        let tools = Tools { rasterizer, fonts: Fonts::default(), pictures: HashMap::new() };
        Self { document, tools }
    }

    /// Adds a page. `size` is in CSS pixels.
    pub fn add(&mut self, size: [f32; 2], list: &DisplayList) {
        let [width, height] = size.map(|side| (side * POINT).max(1.0));
        let Some(paper) = Size::from_wh(width, height) else { return };
        let mut page = self.document.start_page_with(PageSettings::new(paper));
        let mut surface = page.surface();
        Painter::new(&mut surface, &mut self.tools, size).draw(&list.items);
        surface.finish();
        page.finish();
    }

    pub fn finish(self) -> Result<Vec<u8>, String> {
        self.document.finish().map_err(|error| match error {
            krilla::error::KrillaError::Font(_, reason) => format!("a font cannot be written: {reason}"),
            _ => "a part of it cannot be written".to_owned(),
        })
    }
}

impl Tools {
    /// `scale` is how many pixels of paper there are for one of the picture.
    fn picture(&mut self, bitmap: &Arc<Bitmap>, scale: f32) -> Image {
        // All scales with the same result count as one.
        let level = (1.0 / scale.clamp(1e-4, 1.0)).log2() as u32;
        let load = || {
            let (width, height, pixels) = bitmap.pixels_for(0.5_f32.powi(level as i32));
            // The bitmap is kept so that no other one gets its address.
            (bitmap.clone(), Image::from_rgba8(pixels, width, height))
        };
        self.pictures.entry((Arc::as_ptr(bitmap).addr(), level)).or_insert_with(load).1.clone()
    }
}

fn data(data: Arc<dyn AsRef<[u8]> + Send + Sync>) -> Data {
    data.into()
}
