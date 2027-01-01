use super::{Context, Error, Format, MAX_SIZE, Storage, state::Auxiliary, texture::Handle};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Status {
    Complete = 0x8cd5,
    IncompleteAttachment = 0x8cd6,
    MissingAttachment = 0x8cd7,
    Dimensions = 0x8cd9,
    Unsupported = 0x8cdd,
}
#[derive(Clone, Copy)]
pub enum RenderFormat {
    Depth16,
    Stencil8,
    DepthStencil,
    Rgba4,
    Rgb565,
    Rgb5A1,
}
pub struct Renderbuffer {
    owner: Rc<()>,
    width: usize,
    height: usize,
    color: Option<Storage>,
    alpha: bool,
    aux: Auxiliary,
}
type Render = Rc<RefCell<Renderbuffer>>;
enum Color {
    Texture(Handle, usize),
    Render(Render),
}
pub struct Framebuffer {
    owner: Rc<()>,
    color: Option<Color>,
    aux: Option<Render>,
}
impl Framebuffer {
    pub fn texture(&mut self, texture: Option<Handle>, face: usize) -> Result<(), Error> {
        if let Some(handle) = &texture {
            let t = handle.try_borrow().map_err(|_| Error::InvalidOperation)?;
            if !Rc::ptr_eq(&self.owner, &t.owner) || face >= 6 {
                return Err(Error::InvalidOperation);
            }
        }
        self.color = texture.map(|t| Color::Texture(t, face));
        Ok(())
    }
    pub fn renderbuffer(&mut self, color: bool, buffer: Option<Render>) -> Result<(), Error> {
        if let Some(handle) = &buffer {
            let b = handle.try_borrow().map_err(|_| Error::InvalidOperation)?;
            if !Rc::ptr_eq(&self.owner, &b.owner) {
                return Err(Error::InvalidOperation);
            }
        }
        if color {
            self.color = buffer.map(Color::Render);
        } else {
            self.aux = buffer;
        }
        Ok(())
    }
    pub fn status(&self) -> Status {
        let Some(color) = &self.color else {
            let Some(r) = &self.aux else {
                return Status::MissingAttachment;
            };
            return if r.try_borrow().is_ok_and(|b| b.width > 0 && b.height > 0 && b.color.is_none()) {
                Status::Complete
            } else {
                Status::IncompleteAttachment
            };
        };
        let size = match color {
            Color::Texture(t, face) => {
                let Ok(t) = t.try_borrow() else {
                    return Status::IncompleteAttachment;
                };
                let Some(image) = t.images.get(&(*face, 0)) else {
                    return Status::IncompleteAttachment;
                };
                if !matches!(
                    image.format,
                    Format::Rgb | Format::Rgba | Format::Rgb565 | Format::Rgba4444 | Format::Rgba5551
                ) {
                    return Status::IncompleteAttachment;
                }
                (image.width, image.height)
            }
            Color::Render(r) => {
                let Ok(b) = r.try_borrow() else {
                    return Status::IncompleteAttachment;
                };
                if b.color.is_none() {
                    return Status::IncompleteAttachment;
                }
                (b.width, b.height)
            }
        };
        if size.0 == 0 || size.1 == 0 {
            return Status::IncompleteAttachment;
        }
        if let Some(r) = &self.aux {
            let Ok(b) = r.try_borrow() else {
                return Status::IncompleteAttachment;
            };
            if b.color.is_some() || b.width == 0 || b.height == 0 {
                return Status::IncompleteAttachment;
            }
            if size != (b.width, b.height) {
                return Status::Dimensions;
            }
        }
        Status::Complete
    }
}
impl Context {
    pub fn create_framebuffer(&self) -> Rc<RefCell<Framebuffer>> {
        Rc::new(RefCell::new(Framebuffer { owner: self.owner.clone(), color: None, aux: None }))
    }
    pub fn bind_framebuffer(&mut self, fb: Option<Rc<RefCell<Framebuffer>>>) -> Result<(), Error> {
        if let Some(f) = &fb
            && !Rc::ptr_eq(&self.owner, &f.try_borrow().map_err(|_| Error::InvalidOperation)?.owner)
        {
            return Err(Error::InvalidOperation);
        }
        self.framebuffer = fb;
        Ok(())
    }
    pub fn is_default_framebuffer(&self) -> bool {
        self.framebuffer.is_none()
    }
    pub fn create_renderbuffer(
        &self,
        format: RenderFormat,
        width: usize,
        height: usize,
    ) -> Result<Render, Error> {
        use RenderFormat::*;
        if width > MAX_SIZE || height > MAX_SIZE {
            return Err(Error::InvalidValue);
        }
        let budget = &self.color.budget;
        let alloc = |stride| budget.allocate(width * height * stride);
        let mut color = matches!(format, Rgba4 | Rgb565 | Rgb5A1).then(|| alloc(4)).transpose()?;
        let alpha = !matches!(format, Rgb565);
        if !alpha && let Some(buf) = &mut color {
            buf.bytes.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
        }
        let aux = Auxiliary {
            depth: matches!(format, Depth16 | DepthStencil).then(|| alloc(2)).transpose()?,
            stencil: matches!(format, Stencil8 | DepthStencil).then(|| alloc(1)).transpose()?,
        };
        Ok(Rc::new(RefCell::new(Renderbuffer {
            owner: self.owner.clone(),
            width,
            height,
            color,
            alpha,
            aux,
        })))
    }
    // Keep the attachments borrowed for the entire command, including texture sampling.
    pub(super) fn with_target<T>(
        &mut self,
        command: impl FnOnce(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let Some(handle) = self.framebuffer.clone() else {
            return command(self);
        };
        let fb = handle.try_borrow().map_err(|_| Error::InvalidOperation)?;
        if fb.status() != Status::Complete {
            return Err(Error::InvalidFramebufferOperation);
        }
        if fb.color.is_none() {
            let mut aux = fb.aux.as_ref().unwrap().try_borrow_mut().map_err(|_| Error::InvalidOperation)?;
            let mut empty = self.color.budget.allocate(0)?;
            let mut exchange = |gl: &mut Self| {
                std::mem::swap(&mut gl.width, &mut aux.width);
                std::mem::swap(&mut gl.height, &mut aux.height);
                std::mem::swap(&mut gl.aux, &mut aux.aux);
                std::mem::swap(&mut gl.color, &mut empty);
            };
            exchange(self);
            let result = command(self);
            exchange(self);
            return result;
        }
        let mut tex;
        let mut render;
        let (mut width, mut height, mut alpha, color) = match fb.color.as_ref().unwrap() {
            Color::Texture(handle, face) => {
                tex = handle.try_borrow_mut().map_err(|_| Error::InvalidOperation)?;
                let image = tex.images.get_mut(&(*face, 0)).unwrap();
                (
                    image.width,
                    image.height,
                    !matches!(image.format, Format::Rgb | Format::Rgb565),
                    &mut image.color,
                )
            }
            Color::Render(handle) => {
                render = handle.try_borrow_mut().map_err(|_| Error::InvalidOperation)?;
                (render.width, render.height, render.alpha, render.color.as_mut().unwrap())
            }
        };
        let mut aux =
            fb.aux.as_ref().map(|b| b.try_borrow_mut()).transpose().map_err(|_| Error::InvalidOperation)?;
        let mut empty = Auxiliary { depth: None, stencil: None };
        let aux = aux.as_mut().map_or(&mut empty, |b| &mut b.aux);
        let mut exchange = |gl: &mut Self| {
            std::mem::swap(&mut gl.color, color);
            std::mem::swap(&mut gl.width, &mut width);
            std::mem::swap(&mut gl.height, &mut height);
            std::mem::swap(&mut gl.attributes.alpha, &mut alpha);
            std::mem::swap(&mut gl.aux, aux);
        };
        exchange(self);
        let result = command(self);
        exchange(self);
        result
    }
    pub fn clear_mask(&mut self, mask: u32) -> Result<(), Error> {
        if mask & !0x4500 != 0 {
            return Err(Error::InvalidValue);
        }
        self.with_target(|gl| {
            gl.clear_buffers(mask & 0x4000 != 0, mask & 0x100 != 0, mask & 0x400 != 0);
            Ok(())
        })
    }
    pub fn read_target(&mut self, x: i32, y: i32, w: usize, h: usize, out: &mut [u8]) -> Result<(), Error> {
        self.with_target(|gl| gl.read_pixels(x, y, w, h, out))
    }
}

#[test]
fn point_depth() {
    let mut gl = Context::new(&Default::default(), 4, 4, Default::default()).unwrap();
    let fb = gl.create_framebuffer();
    let depth = gl.create_renderbuffer(RenderFormat::Depth16, 3, 3).unwrap();
    fb.borrow_mut().renderbuffer(false, Some(depth.clone())).unwrap();
    gl.bind_framebuffer(Some(fb)).unwrap();
    gl.clear_mask(0x100).unwrap();
    gl.state.depth_test = true;
    gl.state.viewport.width = 3;
    gl.state.viewport.height = 3;
    let program = crate::Program::link(
        "void main(){gl_Position=vec4(0.,0.,0.,1.);gl_PointSize=1.;}",
        "void main(){gl_FragColor=vec4(1.);}",
    )
    .unwrap();
    gl.draw_arrays(&program, crate::Primitive::Points, 0, 1).unwrap();
    assert_eq!(&depth.borrow().aux.depth.as_ref().unwrap().bytes[8..10], &32768u16.to_ne_bytes());
    assert_eq!(gl.read_target(0, 0, 1, 1, &mut [0; 4]), Err(Error::InvalidOperation));
}

#[test]
fn attachments() {
    let mut gl = Context::new(&Default::default(), 4, 4, Default::default()).unwrap();
    let fb = gl.create_framebuffer();
    let t = gl.create_texture(false);
    gl.bind_framebuffer(Some(fb.clone())).unwrap();
    assert_eq!(gl.clear_mask(0x4000), Err(Error::InvalidFramebufferOperation));
    fb.borrow_mut().texture(Some(t.clone()), 0).unwrap();
    t.borrow_mut().image(0, 0, [1, 1], Format::Rgba, None, Default::default()).unwrap();
    let depth = gl.create_renderbuffer(RenderFormat::Depth16, 2, 2).unwrap();
    fb.borrow_mut().renderbuffer(false, Some(depth)).unwrap();
    assert_eq!(fb.borrow().status(), Status::Dimensions);
    fb.borrow_mut().renderbuffer(false, None).unwrap();
    gl.state.clear_color = [1., 0., 1., 1.];
    gl.clear_mask(0x4000).unwrap();
    assert_eq!(t.borrow().sample([0.; 3], 0.), gl.state.clear_color);
    assert_eq!(gl.size(), (4, 4));
    assert_eq!(gl.color.bytes, [0; 64]);
}
