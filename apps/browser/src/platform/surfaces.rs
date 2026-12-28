//! Memory that macOS shows in a window as it is, without a copy of its own.
//!
//! A picture that a layer gets is taken in as a whole each time. These surfaces
//! stay, so only what changed since each was last shown has to be written.

use super::glass::Glass;
use super::title_bar::ns_view;
use objc2::rc::Retained;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceColorSpace, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::{CALayer, CATransaction};
use winit::window::Window;

/// One is shown, the system may still read another, and the third is written.
const MOST: usize = 3;
/// One that was not needed for this many frames goes.
const PATIENCE: usize = 60;

pub struct Surfaces {
    layer: Retained<CALayer>,
    glass: Option<Glass>,
    scale: f32,
    size: (usize, usize),
    all: Vec<Shared>,
    /// How many frames there were.
    frame: usize,
}

struct Shared {
    surface: CFRetained<IOSurfaceRef>,
    /// The last frame that was written to it.
    frame: usize,
}

impl Surfaces {
    /// For the layer that softbuffer has just added to a window. It keeps that
    /// as large as the window, and at the scale of its screen.
    pub fn new(window: &Window) -> Option<Self> {
        let root = ns_view(window)?.layer()?;
        // SAFETY: This only reads a list that belongs to this thread.
        #[allow(unsafe_code)]
        let layers = unsafe { root.sublayers() };
        let mut surfaces = Self::on(layers?.lastObject()?);
        surfaces.update(window);
        Some(surfaces)
    }

    fn on(layer: Retained<CALayer>) -> Self {
        layer.setOpaque(true);
        Self { layer, glass: None, scale: 1.0, size: (0, 0), all: Vec::new(), frame: 0 }
    }

    pub fn update(&mut self, window: &Window) {
        let scale = window.scale_factor() as f32;
        let enabled = Glass::allowed(window);
        if enabled == self.glass.is_some() && scale == self.scale {
            return;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if enabled && self.glass.is_none() {
            self.glass = Glass::install(window);
        } else if !enabled {
            self.glass = None;
        }
        self.layer.setZPosition(if self.glass.is_some() { 1.0 } else { 0.0 });
        self.layer.setOpaque(self.glass.is_none());
        CATransaction::commit();
        self.scale = scale;
        // Even unchanged edges need a fresh copy with the new alpha.
        self.all.clear();
    }

    pub fn glass_scale(&self) -> Option<f32> {
        self.glass.as_ref().map(|_| self.scale)
    }

    /// Has `write` bring a surface up to date, and shows it. That gets how many
    /// frames old the surface is, or 0 if nothing is known of it, how many pixels
    /// there are from one row to the next, and the pixels. Returns false if the
    /// system has no memory for it.
    pub fn show(&mut self, size: (usize, usize), write: impl FnOnce(usize, usize, &mut [u32])) -> bool {
        if size != self.size {
            (self.size, self.all) = (size, Vec::new());
        }
        let Some(index) = self.next() else { return false };
        let frame = self.frame + 1;
        let shared = &mut self.all[index];
        let age = if shared.frame == 0 { 0 } else { frame - shared.frame };
        if !with_pixels(&shared.surface, size.1, |stride, pixels| write(age, stride, pixels)) {
            self.all.remove(index);
            return false;
        }
        (shared.frame, self.frame) = (frame, frame);
        // It would fade from one to the next otherwise.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        // SAFETY: Layers take surfaces as what they show.
        #[allow(unsafe_code)]
        unsafe {
            self.layer.setContents(Some((*shared.surface).as_ref()));
        }
        CATransaction::commit();
        self.all.retain(|shared| shared.frame + PATIENCE > frame);
        true
    }

    /// Lets go of all that are not shown.
    pub fn rest(&mut self) {
        self.all.retain(|shared| shared.frame == self.frame);
    }

    /// One that nobody reads, and of these the one that lacks the least.
    fn next(&mut self) -> Option<usize> {
        let is_free = |shared: &Shared| shared.frame != self.frame && !shared.surface.is_in_use();
        let free = (0..self.all.len()).filter(|index| is_free(&self.all[*index]));
        if let Some(index) = free.max_by_key(|index| self.all[*index].frame) {
            return Some(index);
        }
        if self.all.len() < MOST {
            let surface = surface(self.size)?;
            self.all.push(Shared { surface, frame: 0 });
            return Some(self.all.len() - 1);
        }
        // The system is very late. It is the oldest that it is done with first.
        (0..self.all.len()).min_by_key(|index| self.all[*index].frame)
    }
}

#[allow(unsafe_code)]
fn surface((width, height): (usize, usize)) -> Option<CFRetained<IOSurfaceRef>> {
    let numbers = [width, height, 4, u32::from_be_bytes(*b"BGRA") as usize]
        .map(|number| i32::try_from(number).ok().map(CFNumber::new_i32));
    let [Some(width), Some(height), Some(bytes), Some(format)] = numbers else { return None };
    // SAFETY: These are names that never change.
    let names: [&CFString; 4] =
        unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
    let about = CFDictionary::from_slices(&names, &[&*width, &*height, &*bytes, &*format]);
    // SAFETY: The system wants numbers under all of these names.
    let surface = unsafe { IOSurfaceRef::new((*about).as_ref()) }?;
    // The colors are those of the window, see `title_bar::install`.
    // SAFETY: This is a name that never changes.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
    if let Some(space) = space.and_then(|space| space.property_list()) {
        // SAFETY: This is the form that the system wants a color space in.
        unsafe { surface.set_value(kIOSurfaceColorSpace, &space) };
    }
    Some(surface)
}

/// Lets `run` use the pixels of a surface, with how many there are from one row
/// to the next. Returns false if that is not possible.
#[allow(unsafe_code)]
fn with_pixels<T>(surface: &IOSurfaceRef, height: usize, run: impl FnOnce(usize, &mut [u32]) -> T) -> bool {
    let none = IOSurfaceLockOptions(0);
    // SAFETY: The number that this could tell is optional.
    if unsafe { surface.lock(none, std::ptr::null_mut()) } != 0 {
        return false;
    }
    let stride = surface.bytes_per_row() / 4;
    let is_large_enough = surface.alloc_size() >= stride * height * 4 && surface.bytes_per_row() % 4 == 0;
    if is_large_enough {
        let start = surface.base_address().cast::<u32>();
        // SAFETY: Surfaces begin at the start of a page, and have at least this
        // many bytes, which the system has set to something. They stay where they
        // are until they are unlocked, and only this thread writes to them.
        run(stride, unsafe { std::slice::from_raw_parts_mut(start.as_ptr(), stride * height) });
    }
    // SAFETY: As above.
    unsafe { surface.unlock(none, std::ptr::null_mut()) };
    is_large_enough
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::copy;
    use spook_compositor::{Canvas, Corners, Past, Picture, Software};

    /// What the layer shows now.
    fn shown(surfaces: &Surfaces) -> Vec<u32> {
        let (width, height) = surfaces.size;
        let newest = surfaces.all.iter().max_by_key(|shared| shared.frame).unwrap();
        let mut all = Vec::new();
        assert!(with_pixels(&newest.surface, height, |stride, pixels| {
            pixels.chunks(stride).for_each(|row| all.extend_from_slice(&row[..width]));
        }));
        all
    }

    #[test]
    fn sizes_that_the_system_has_no_surfaces_for_are_refused() {
        let mut surfaces = Surfaces::on(CALayer::new());
        assert!(!surfaces.show((1 << 20, 1 << 20), |_, _, _| panic!("there is nothing to write to")));
        assert!(surfaces.show((8, 8), |_, _, pixels| pixels.fill(u32::MAX)));
    }

    #[test]
    fn surfaces_that_get_parts_look_like_whole_ones() {
        let mut surfaces = Surfaces::on(CALayer::new());
        let (mut canvas, mut past) = (Software::default(), Past::default());
        let mut seed = 5_u32;
        let mut chance = |most: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % most
        };
        let mut ages = [0; 4];
        for round in 0..300_u64 {
            // The size is not one that rows would have by themselves.
            let (width, height) = if round < 150 { (333, 201) } else { (257, 190) };
            if round == 0 || round == 150 {
                surfaces.rest();
            }
            let mut page = vec![(round / 150) as u8; width * height * 4];
            let (x, y) = (chance(width - 20), chance(height - 20));
            // Something moves over the page, so it is new here and gone there.
            let place = |at: u64| ((at * 37) as usize % (width - 9), (at * 23) as usize % (height - 9));
            let changed: Vec<[u32; 4]> = [place(round), place(round.saturating_sub(1))]
                .map(|(x, y)| [x as u32, y as u32, 9, 9])
                .into();
            let (left, top) = place(round);
            for row in top..top + 9 {
                page[(row * width + left) * 4..][..36].fill((x + y) as u8 | 1);
            }
            let size = (width as u32, height as u32);
            let draw = |canvas: &mut Software| {
                let changed = (round % 150 != 0).then_some((round.wrapping_sub(1), &changed[..]));
                let picture = Picture { id: 1, version: round, size, pixels: &page, changed };
                if canvas.begin(1) {
                    canvas.based();
                }
                canvas.put(picture, [0.0; 2], size, Corners::default());
            };
            canvas.start(size);
            draw(&mut canvas);
            if !canvas.finish() {
                canvas.start(size);
                draw(&mut canvas);
                assert!(canvas.finish());
            }
            past.note(size, canvas.changed().clone());
            assert!(surfaces.show((width, height), |age, stride, pixels| {
                ages[age.min(3)] += 1;
                past.since(age)
                    .iter()
                    .for_each(|part| copy(canvas.pixels(), (width, pixels), (stride, 255), part));
            }));
            let mut whole = vec![0; width * height];
            copy(canvas.pixels(), (width, &mut whole), (width, 255), [0, 0, width, height]);
            assert!(shown(&surfaces) == whole, "in round {round}");
            // Layers do not show what is clear, even if they are opaque.
            assert!(whole.iter().all(|pixel| pixel >> 24 == 255));
        }
        // Most got only what they lacked.
        assert!(ages[1..].iter().sum::<i32>() > 280, "{ages:?}");
    }
}
