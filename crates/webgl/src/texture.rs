use super::{Budget, Error, MAX_SIZE, Storage};
use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};
pub type Handle = Rc<RefCell<Texture>>;
pub(super) type Units = [[Option<Handle>; 2]; 8];
impl super::Context {
    pub fn create_texture(&self, cube: bool) -> Handle {
        let mut texture = Texture::new(&self.color.budget, cube);
        texture.owner = self.owner.clone();
        Rc::new(RefCell::new(texture))
    }
    pub fn bind_texture(&mut self, unit: usize, cube: bool, texture: Option<Handle>) -> Result<(), Error> {
        if let Some(tex) = &texture {
            let t = tex.try_borrow().map_err(|_| Error::InvalidOperation)?;
            if t.cube != cube || !Rc::ptr_eq(&self.owner, &t.owner) {
                return Err(Error::InvalidOperation);
            }
        }
        self.units.get_mut(unit).ok_or(Error::InvalidValue)?[usize::from(cube)] = texture;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Alpha,
    Luminance,
    LuminanceAlpha,
    Rgb,
    Rgba,
    Rgb565,
    Rgba4444,
    Rgba5551,
}
impl Format {
    pub fn size(self) -> usize {
        match self {
            Self::Alpha | Self::Luminance => 1,
            Self::Rgb => 3,
            Self::Rgba => 4,
            _ => 2,
        }
    }
    fn decode(self, b: &[u8]) -> [u8; 4] {
        use Format::*;
        match self {
            Alpha => [0, 0, 0, b[0]],
            Luminance => [b[0], b[0], b[0], 255],
            LuminanceAlpha => [b[0], b[0], b[0], b[1]],
            Rgb => [b[0], b[1], b[2], 255],
            Rgba => [b[0], b[1], b[2], b[3]],
            _ => {
                let word = u16::from_ne_bytes([b[0], b[1]]) as u32;
                let field =
                    |shift: u32, mask: u32| ((((word >> shift) & mask) * 255 + mask / 2) / mask) as u8;
                match self {
                    Rgb565 => [field(11, 31), field(5, 63), field(0, 31), 255],
                    Rgba4444 => [field(12, 15), field(8, 15), field(4, 15), field(0, 15)],
                    _ => [field(11, 31), field(6, 31), field(1, 31), field(0, 1)],
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wrap {
    Repeat,
    Mirror,
    Clamp,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Linear,
}
#[derive(Clone, Copy)]
pub struct Unpack {
    pub alignment: usize,
    pub flip_y: bool,
    pub premultiply: bool,
}
impl Default for Unpack {
    fn default() -> Self {
        Self { alignment: 4, flip_y: false, premultiply: false }
    }
}

pub(super) struct Image {
    pub width: usize,
    pub height: usize,
    pub color: Storage,
    pub(super) format: Format,
}
impl Image {
    fn empty(budget: &Budget, width: usize, height: usize, format: Format) -> Result<Self, Error> {
        let mut color = budget.allocate(width * height * 4)?;
        if matches!(format, Format::Luminance | Format::Rgb | Format::Rgb565) {
            color.bytes.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
        }
        Ok(Self { width, height, color, format })
    }
    fn upload(
        &mut self,
        [x, y]: [usize; 2],
        [w, h]: [usize; 2],
        bytes: &[u8],
        unpack: Unpack,
    ) -> Result<(), Error> {
        if x > self.width
            || y > self.height
            || w > self.width - x
            || h > self.height - y
            || !matches!(unpack.alignment, 1 | 2 | 4 | 8)
        {
            return Err(Error::InvalidValue);
        }
        if w == 0 || h == 0 {
            return Ok(());
        }
        let row = w * self.format.size();
        let stride = row.next_multiple_of(unpack.alignment);
        if bytes.len() < (h - 1) * stride + row {
            return Err(Error::InvalidOperation);
        }
        let dst = self.color.bytes.as_chunks_mut::<4>().0;
        for j in 0..h {
            let at = (if unpack.flip_y { h - 1 - j } else { j }) * stride;
            let start = (y + j) * self.width + x;
            for (pixel, input) in
                dst[start..start + w].iter_mut().zip(bytes[at..at + row].chunks(self.format.size()))
            {
                *pixel = self.format.decode(input);
                if unpack.premultiply {
                    let alpha = u16::from(pixel[3]);
                    for c in &mut pixel[..3] {
                        *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
                    }
                }
            }
        }
        Ok(())
    }
    fn downsample(&self) -> Result<Self, Error> {
        let (w, h) = ((self.width / 2).max(1), (self.height / 2).max(1));
        let mut out = Self::empty(&self.color.budget, w, h, self.format)?;
        let src = self.color.bytes.as_chunks::<4>().0;
        for (i, p) in out.color.bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = i % w * 2;
            let y = i / w * 2;
            let a = y * self.width + x;
            let b = (y + 1).min(self.height - 1) * self.width + x;
            let dx = usize::from(self.width > 1);
            *p = std::array::from_fn(|k| {
                let sum = [a, a + dx, b, b + dx].map(|j| u16::from(src[j][k])).iter().sum::<u16>();
                ((sum + 2) / 4) as u8
            });
        }
        Ok(out)
    }
    fn sample(&self, uv: [f32; 2], wrap: [Wrap; 2], filter: Filter) -> [f32; 4] {
        let coord = |t: f32, n: usize, mode: Wrap| {
            let t = match mode {
                Wrap::Repeat => t.rem_euclid(1.),
                Wrap::Mirror => 1. - (t.rem_euclid(2.) - 1.).abs(),
                Wrap::Clamp => t.clamp(0., 1.),
            };
            let pos = t * n as f32 - if filter == Filter::Linear { 0.5 } else { 0. };
            let base = pos.floor() as i32;
            let index = |i: i32| {
                if mode == Wrap::Repeat {
                    i.rem_euclid(n as i32) as usize
                } else {
                    i.clamp(0, n as i32 - 1) as usize
                }
            };
            (index(base), index(base + 1), pos - pos.floor())
        };
        let (x, x1, s) = coord(uv[0], self.width, wrap[0]);
        let (y, y1, t) = coord(uv[1], self.height, wrap[1]);
        let get = |x: usize, y: usize| {
            self.color.bytes.as_chunks::<4>().0[y * self.width + x].map(|v| v as f32 / 255.)
        };
        if filter == Filter::Nearest {
            return get(x, y);
        }
        mix(mix(get(x, y), get(x1, y), s), mix(get(x, y1), get(x1, y1), s), t)
    }
}
fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
pub struct Texture {
    pub(super) owner: Rc<()>,
    budget: Budget,
    cube: bool,
    pub(super) images: BTreeMap<(usize, usize), Image>,
    pub wrap: [Wrap; 2],
    pub mag: Filter,
    pub min: Filter,
    pub mip: Option<Filter>,
}
const BLACK: [f32; 4] = [0., 0., 0., 1.];
impl Texture {
    pub fn is_cube(&self) -> bool {
        self.cube
    }
    pub fn format(&self, face: usize, level: usize) -> Option<Format> {
        self.images.get(&(face, level)).map(|m| m.format)
    }
    pub fn new(budget: &Budget, cube: bool) -> Self {
        Self {
            owner: Rc::new(()),
            budget: budget.clone(),
            cube,
            images: Default::default(),
            wrap: [Wrap::Repeat; 2],
            mag: Filter::Linear,
            min: Filter::Nearest,
            mip: Some(Filter::Linear),
        }
    }
    fn faces(&self) -> usize {
        if self.cube { 6 } else { 1 }
    }
    pub fn image(
        &mut self,
        face: usize,
        level: usize,
        size: [usize; 2],
        format: Format,
        bytes: Option<&[u8]>,
        unpack: Unpack,
    ) -> Result<(), Error> {
        let [w, h] = size;
        if face >= self.faces()
            || level > MAX_SIZE.ilog2() as usize
            || w.max(h) > MAX_SIZE >> level
            || self.cube && w != h
        {
            return Err(Error::InvalidValue);
        }
        let mut image = Image::empty(&self.budget, w, h, format)?;
        if let Some(bytes) = bytes {
            image.upload([0, 0], size, bytes, unpack)?;
        }
        self.images.insert((face, level), image);
        Ok(())
    }
    pub fn sub_image(
        &mut self,
        face: usize,
        level: usize,
        offset: [usize; 2],
        size: [usize; 2],
        bytes: &[u8],
        unpack: Unpack,
    ) -> Result<(), Error> {
        self.images
            .get_mut(&(face, level))
            .ok_or(Error::InvalidOperation)?
            .upload(offset, size, bytes, unpack)
    }
    fn complete(&self, mips: bool) -> Option<usize> {
        let base = self.images.get(&(0, 0))?;
        if base.width == 0 || base.height == 0 {
            return None;
        }
        let pot = base.width.is_power_of_two() && base.height.is_power_of_two();
        if !pot && (mips || self.wrap != [Wrap::Clamp; 2]) {
            return None;
        }
        let last = if mips { base.width.max(base.height).ilog2() as usize } else { 0 };
        for face in 0..self.faces() {
            for level in 0..=last {
                let m = self.images.get(&(face, level))?;
                if m.width != (base.width >> level).max(1)
                    || m.height != (base.height >> level).max(1)
                    || m.format != base.format
                {
                    return None;
                }
            }
        }
        Some(last)
    }
    pub fn generate_mipmap(&mut self) -> Result<(), Error> {
        self.complete(false).ok_or(Error::InvalidOperation)?;
        let base = &self.images[&(0, 0)];
        if !base.width.is_power_of_two() || !base.height.is_power_of_two() {
            return Err(Error::InvalidOperation);
        }
        let last = base.width.max(base.height).ilog2() as usize;
        let mut generated = BTreeMap::new();
        for face in 0..self.faces() {
            let mut prev = &self.images[&(face, 0)];
            for level in 1..=last {
                let next = prev.downsample()?;
                prev = generated.entry((face, level)).or_insert(next);
            }
        }
        self.images.append(&mut generated);
        Ok(())
    }
    pub(super) fn sample_quad(&self, coord: [[f32; 3]; 4], bias: [f32; 4], explicit: bool) -> [[f32; 4]; 4] {
        let Some(last) = self.complete(self.mip.is_some()) else {
            return [BLACK; 4];
        };
        let base = &self.images[&(0, 0)];
        let lod = if explicit {
            0.
        } else {
            let uv = coord.map(|p| if self.cube { cube_map(p).1 } else { [p[0], p[1]] });
            let length = |i: usize| {
                let x = (uv[i][0] - uv[0][0]) * base.width as f32;
                let y = (uv[i][1] - uv[0][1]) * base.height as f32;
                x * x + y * y
            };
            0.5 * length(1).max(length(2)).log2()
        };
        std::array::from_fn(|i| self.filtered(coord[i], lod + bias[i], last))
    }
    pub fn sample(&self, coord: [f32; 3], lod: f32) -> [f32; 4] {
        let Some(last) = self.complete(self.mip.is_some()) else {
            return BLACK;
        };
        self.filtered(coord, lod, last)
    }
    fn filtered(&self, coord: [f32; 3], lod: f32, last: usize) -> [f32; 4] {
        let (face, uv) = if self.cube { cube_map(coord) } else { (0, [coord[0], coord[1]]) };
        let filter = if lod <= 0. { self.mag } else { self.min };
        let level = lod.clamp(0., last as f32);
        let sample = |l| self.images[&(face, l)].sample(uv, self.wrap, filter);
        if self.mip == Some(Filter::Linear) {
            let l = level as usize;
            mix(sample(l), sample((l + 1).min(last)), level.fract())
        } else {
            sample(level.round() as usize)
        }
    }
}

fn cube_map([x, y, z]: [f32; 3]) -> (usize, [f32; 2]) {
    let [a, b, c] = [x.abs(), y.abs(), z.abs()];
    let (face, s, t, m) = if a >= b && a >= c {
        if x >= 0. { (0, -z, -y, a) } else { (1, z, -y, a) }
    } else if b >= c {
        if y >= 0. { (2, x, z, b) } else { (3, x, -z, b) }
    } else if z >= 0. {
        (4, x, -y, c)
    } else {
        (5, -x, -y, c)
    };
    (face, [(s / m + 1.) * 0.5, (t / m + 1.) * 0.5])
}

#[test]
fn shader_sampling() {
    let budget = Budget::default();
    let mut gl = super::Context::new(&budget, 2, 2, Default::default()).unwrap();
    let mut other = super::Context::new(&budget, 2, 2, Default::default()).unwrap();
    let t = gl.create_texture(false);
    assert!(other.bind_texture(0, false, Some(t.clone())).is_err());
    t.borrow_mut().image(0, 0, [1, 1], Format::Rgba, Some(&[10, 20, 30, 255]), Default::default()).unwrap();
    gl.bind_texture(0, false, Some(t)).unwrap();
    let mut p = super::Program::link(
        "void main(){gl_Position=vec4(0.);}",
        "precision mediump float;
        uniform sampler2D image;
        void main(){gl_FragColor=texture2D(image,vec2(0.5));}",
    )
    .unwrap();
    let mut m = p.machine(super::Stage::Fragment);
    m.execute(&mut 1000, &gl.units).unwrap();
    assert_eq!(m.output(1).map(|x| (x * 255.).round() as u8), [10, 20, 30, 255]);
    p.set_uniform("image", &[10.]).unwrap();
    assert!(p.validate_samplers().is_err());
}

#[test]
fn filtering() {
    let mut t = Texture::new(&Budget::default(), false);
    let unpack = Unpack { flip_y: true, ..Default::default() };
    t.image(0, 0, [2, 2], Format::Luminance, Some(&[0, 255, 1, 2, 255, 0]), unpack).unwrap();
    assert_eq!(t.sample([0.; 3], 0.), BLACK);
    t.generate_mipmap().unwrap();
    assert_eq!(t.sample([0.25, 0.25, 0.], 0.), [1.; 4]);
    assert_eq!(t.sample([0.5, 0.5, 0.], 0.), [0.5, 0.5, 0.5, 1.]);
    assert_eq!(t.sample([0.; 3], 1.)[0], 128. / 255.);
    assert!(t.sub_image(0, 0, [usize::MAX, 0], [1, 1], &[1], unpack).is_err());
    assert!(t.image(0, 0, [2, 2], Format::Rgb, Some(&[0; 12]), unpack).is_err());
}

#[test]
fn cube_faces() {
    let mut t = Texture::new(&Budget::default(), true);
    for face in 0..6 {
        t.image(face, 0, [1, 1], Format::Rgba, Some(&[face as u8, 0, 0, 255]), Unpack::default()).unwrap();
    }
    for i in 0..6 {
        let mut direction = [0.; 3];
        direction[i / 2] = if i % 2 == 0 { 1. } else { -1. };
        assert_eq!(t.sample(direction, 0.)[0], i as f32 / 255.);
    }
}
