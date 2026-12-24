//! Software drawing for WebGL 1.

use std::{cell::Cell, rc::Rc};
mod arrays;
mod buffer;
mod clip;
mod framebuffer;
pub use arrays::{Component, Index, Layout, Primitive};
pub use framebuffer::{Framebuffer, RenderFormat, Renderbuffer, Status};
mod pixels;
mod shader;
mod state;
pub use state::{Action, Blend, Compare, Equation, Face, Factor, Rect, State, Stencil};
mod texture;
mod triangles;
pub use buffer::{Buffer, Target};
pub use shader::{Program, Shader, Stage};
pub use texture::{Filter, Format, Texture, Unpack, Wrap};

pub const MAX_SIZE: usize = 4096;
pub const MAX_ATTRIBUTES: usize = 8;
const PAGE_BYTES: usize = 128 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    InvalidEnum = 0x0500,
    InvalidValue = 0x0501,
    InvalidOperation = 0x0502,
    OutOfMemory = 0x0505,
    InvalidFramebufferOperation = 0x0506,
}

#[derive(Clone, Copy, Debug)]
pub struct Attributes {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
}

impl Default for Attributes {
    fn default() -> Self {
        Self {
            alpha: true,
            depth: true,
            stencil: false,
            antialias: true,
            premultiplied_alpha: true,
            preserve_drawing_buffer: false,
        }
    }
}

/// Share one budget among the canvases of a page.
#[derive(Default, Clone)]
pub struct Budget(Rc<Cell<usize>>);

struct Storage {
    budget: Budget,
    bytes: Vec<u8>,
}

impl Budget {
    fn allocate(&self, size: usize) -> Result<Storage, Error> {
        let used = self.0.get();
        if size > PAGE_BYTES - used {
            return Err(Error::OutOfMemory);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| Error::OutOfMemory)?;
        bytes.resize(size, 0);
        self.0.set(used + size);
        Ok(Storage { budget: self.clone(), bytes })
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        let used = &self.budget.0;
        used.set(used.get() - self.bytes.len());
    }
}

pub struct Context {
    framebuffer: Option<Rc<core::cell::RefCell<Framebuffer>>>,
    owner: Rc<()>,
    units: texture::Units,
    errors: Vec<Error>,
    pub state: State,
    aux: state::Auxiliary,
    attributes: Attributes,
    width: usize,
    height: usize,
    color: Storage,
    buffers: buffer::Buffers,
    arrays: [arrays::Attribute; MAX_ATTRIBUTES],
}

impl Context {
    pub fn new(
        budget: &Budget,
        width: usize,
        height: usize,
        mut attributes: Attributes,
    ) -> Result<Self, Error> {
        if width > MAX_SIZE || height > MAX_SIZE {
            return Err(Error::InvalidValue);
        }
        attributes.antialias = false;
        let width = width.max(1);
        let height = height.max(1);
        let mut context = Self {
            framebuffer: None,
            owner: Rc::new(()),
            units: Default::default(),
            errors: Vec::new(),
            state: State::new(width, height),
            aux: state::Auxiliary {
                depth: attributes.depth.then(|| budget.allocate(width * height * 2)).transpose()?,
                stencil: attributes.stencil.then(|| budget.allocate(width * height)).transpose()?,
            },
            attributes,
            width,
            height,
            color: budget.allocate(width * height * 4)?,
            buffers: Default::default(),
            arrays: [Default::default(); MAX_ATTRIBUTES],
        };
        if let Some(d) = &mut context.aux.depth {
            d.bytes.fill(255);
        }
        if !attributes.alpha {
            context.clear([0; 4]);
        }
        Ok(context)
    }

    pub fn attributes(&self) -> Attributes {
        self.attributes
    }
    pub fn record(&mut self, error: Error) {
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
    }
    pub fn get_error(&mut self) -> u32 {
        if self.errors.is_empty() { 0 } else { self.errors.remove(0) as u32 }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
    pub fn resize(&mut self, width: usize, height: usize) -> Result<(), Error> {
        let next = Self::new(&self.color.budget, width, height, self.attributes)?;
        self.color = next.color;
        self.aux = next.aux;
        self.width = next.width;
        self.height = next.height;
        Ok(())
    }
    pub fn canvas_pixels(&self) -> Result<Vec<u8>, Error> {
        let mut out = self.color.budget.allocate(self.color.bytes.len())?;
        for (dst, src) in out.bytes.chunks_mut(self.width * 4).zip(self.color.bytes.rchunks(self.width * 4)) {
            dst.copy_from_slice(src);
            for pixel in dst.as_chunks_mut::<4>().0 {
                let a = pixel[3];
                for c in &mut pixel[..3] {
                    *c = if self.attributes.premultiplied_alpha {
                        (*c).min(a)
                    } else {
                        ((u16::from(*c) * u16::from(a) + 127) / 255) as u8
                    };
                }
            }
        }
        let bytes = std::mem::take(&mut out.bytes);
        let used = &out.budget.0;
        used.set(used.get() - bytes.len());
        Ok(bytes)
    }

    pub fn clear(&mut self, mut rgba: [u8; 4]) {
        if !self.attributes.alpha {
            rgba[3] = 255;
        }
        self.color.bytes.as_chunks_mut::<4>().0.fill(rgba);
    }
}

#[test]
fn error_flags() {
    let mut gl = Context::new(&Budget::default(), 1, 1, Attributes::default()).unwrap();
    gl.record(Error::InvalidEnum);
    gl.record(Error::InvalidValue);
    gl.record(Error::InvalidEnum);
    assert_eq!([gl.get_error(), gl.get_error(), gl.get_error()], [0x500, 0x501, 0]);
}

#[test]
fn drawing_buffer() {
    let budget = Budget::default();
    assert!(Context::new(&budget, usize::MAX, 2, Attributes::default()).is_err());
    let attrs = Attributes { alpha: false, ..Attributes::default() };
    let context = Context::new(&budget, 0, 0, attrs).unwrap();
    assert_eq!(context.size(), (1, 1));
    assert_eq!(context.color.bytes, [0, 0, 0, 255]);
    assert!(!context.attributes().antialias);
    assert!(budget.allocate(PAGE_BYTES).is_err());
    drop(context);
    assert_eq!(budget.0.get(), 0);
}
