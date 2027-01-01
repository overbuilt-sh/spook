use super::{Buffer, Context, Error, Target};

#[derive(Clone, Copy)]
pub enum Primitive {
    Points,
    Triangles,
    TriangleStrip,
    TriangleFan,
}
impl Primitive {
    pub(super) fn count(self, n: usize) -> usize {
        match self {
            Self::Points => n,
            Self::Triangles => n / 3,
            _ => n.saturating_sub(2),
        }
    }
    pub(super) fn vertices(self, i: usize) -> [usize; 3] {
        match self {
            Self::Points => [i; 3],
            Self::Triangles => [3 * i, 3 * i + 1, 3 * i + 2],
            Self::TriangleFan => [0, i + 1, i + 2],
            Self::TriangleStrip if i % 2 == 1 => [i + 1, i, i + 2],
            Self::TriangleStrip => [i, i + 1, i + 2],
        }
    }
}
#[derive(Clone, Copy)]
pub enum Index {
    Byte,
    Short,
}
#[derive(Clone, Copy)]
pub enum Component {
    Byte,
    UnsignedByte,
    Short,
    UnsignedShort,
    Float,
}
impl Component {
    fn size(self) -> usize {
        match self {
            Self::Byte | Self::UnsignedByte => 1,
            Self::Short | Self::UnsignedShort => 2,
            Self::Float => 4,
        }
    }
    fn decode(self, b: &[u8], normalized: bool) -> f32 {
        let (x, max) = match self {
            Self::Byte => (b[0] as i8 as f32, 127.),
            Self::UnsignedByte => (b[0] as f32, 255.),
            Self::Short => (i16::from_ne_bytes([b[0], b[1]]) as f32, 32767.),
            Self::UnsignedShort => (u16::from_ne_bytes([b[0], b[1]]) as f32, 65535.),
            Self::Float => return f32::from_ne_bytes([b[0], b[1], b[2], b[3]]),
        };
        if normalized { (x / max).max(-1.) } else { x }
    }
}

#[derive(Clone, Copy)]
pub struct Layout {
    pub size: usize,
    pub component: Component,
    pub normalized: bool,
    pub stride: usize,
    pub offset: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Attribute {
    pub buffer: Option<Buffer>,
    layout: Layout,
    enabled: bool,
    current: [f32; 4],
}
impl Default for Attribute {
    fn default() -> Self {
        Self {
            buffer: None,
            enabled: false,
            current: [0., 0., 0., 1.],
            layout: Layout { size: 4, component: Component::Float, normalized: false, stride: 0, offset: 0 },
        }
    }
}
impl Attribute {
    fn stride(&self) -> usize {
        if self.layout.stride == 0 {
            self.layout.size * self.layout.component.size()
        } else {
            self.layout.stride
        }
    }
}

impl Context {
    pub fn attribute_state(&self, index: usize) -> Option<(Layout, bool, [f32; 4])> {
        self.arrays.get(index).map(|a| (a.layout, a.enabled, a.current))
    }
    fn attribute(&mut self, index: usize) -> Result<&mut Attribute, Error> {
        self.arrays.get_mut(index).ok_or(Error::InvalidValue)
    }
    pub fn enable_attribute(&mut self, index: usize, enabled: bool) -> Result<(), Error> {
        self.attribute(index)?.enabled = enabled;
        Ok(())
    }
    pub fn attribute_value(&mut self, index: usize, value: [f32; 4]) -> Result<(), Error> {
        self.attribute(index)?.current = value;
        Ok(())
    }
    pub fn attribute_pointer(&mut self, index: usize, layout: Layout) -> Result<(), Error> {
        let buffer = self.buffers.bound[Target::Array as usize];
        let a = self.attribute(index)?;
        if !(1..=4).contains(&layout.size) || layout.stride > 255 {
            return Err(Error::InvalidValue);
        }
        let bytes = layout.component.size();
        if !layout.stride.is_multiple_of(bytes) || !layout.offset.is_multiple_of(bytes) || buffer.is_none() {
            return Err(Error::InvalidOperation);
        }
        a.buffer = buffer;
        a.layout = layout;
        Ok(())
    }
    pub(super) fn validate_arrays(&self, max: usize) -> Result<(), Error> {
        for a in self.arrays.iter().filter(|a| a.enabled) {
            let id = a.buffer.ok_or(Error::InvalidOperation)?;
            let bytes = &self.buffers.objects.get(&id).ok_or(Error::InvalidOperation)?.1.bytes;
            let end = max
                .checked_mul(a.stride())
                .and_then(|n| n.checked_add(a.layout.offset))
                .and_then(|n| n.checked_add(a.layout.size * a.layout.component.size()))
                .ok_or(Error::InvalidOperation)?;
            if end > bytes.len() {
                return Err(Error::InvalidOperation);
            }
        }
        Ok(())
    }
    pub(super) fn fetch(&self, slot: usize, index: usize) -> [f32; 4] {
        let a = &self.arrays[slot];
        if !a.enabled {
            return a.current;
        }
        let b = &self.buffers.objects[&a.buffer.unwrap()].1.bytes;
        let layout = a.layout;
        let start = layout.offset + index * a.stride();
        let mut value = [0., 0., 0., 1.];
        for (i, x) in value[..layout.size].iter_mut().enumerate() {
            *x = layout.component.decode(&b[start + i * layout.component.size()..], layout.normalized);
        }
        value
    }
    pub(super) fn elements(&self, index: Index, offset: usize, count: usize) -> Result<&[u8], Error> {
        let id = self.buffers.bound[Target::Elements as usize].ok_or(Error::InvalidOperation)?;
        let bytes = &self.buffers.objects[&id].1.bytes;
        let size = match index {
            Index::Byte => 1,
            Index::Short => 2,
        };
        if !offset.is_multiple_of(size) {
            return Err(Error::InvalidOperation);
        }
        bytes.get(offset..).and_then(|b| b.get(..count * size)).ok_or(Error::InvalidOperation)
    }
}
impl Index {
    pub(super) fn read(self, b: &[u8], i: usize) -> usize {
        match self {
            Self::Byte => b[i] as usize,
            Self::Short => u16::from_ne_bytes([b[2 * i], b[2 * i + 1]]) as usize,
        }
    }
}

#[test]
fn interleaved_elements() {
    let vertex = "attribute vec2 pos; attribute vec3 tint; varying vec3 color;
        void main(){gl_Position=vec4(pos,0.,1.);color=tint;}";
    let fragment = "precision highp float;varying vec3 color;void main(){gl_FragColor=vec4(color,1.);}";
    let p = crate::Program::link(vertex, fragment).unwrap();
    let mut gl = Context::new(&Default::default(), 4, 4, Default::default()).unwrap();
    let b = gl.create_buffer().unwrap();
    gl.bind_buffer(Target::Array, Some(b)).unwrap();
    let data = [129, 129, 255, 128, 0, 127, 129, 255, 128, 0, 129, 127, 255, 128, 0, 127, 127, 255, 128, 0];
    gl.buffer_data(Target::Array, data.len(), Some(&data)).unwrap();
    for (name, component, size, offset) in
        [("pos", Component::Byte, 2, 0), ("tint", Component::UnsignedByte, 3, 2)]
    {
        let loc = p.attribute_location(name).unwrap();
        gl.attribute_pointer(loc, Layout { component, size, normalized: true, stride: 5, offset }).unwrap();
        gl.enable_attribute(loc, true).unwrap();
    }
    let indices = gl.create_buffer().unwrap();
    gl.bind_buffer(Target::Elements, Some(indices)).unwrap();
    gl.buffer_data(Target::Elements, 4, Some(&[0, 1, 2, 4])).unwrap();
    let draw = |gl: &mut Context| gl.draw_elements(&p, Primitive::TriangleStrip, Index::Byte, 0, 4);
    assert_eq!(draw(&mut gl), Err(Error::InvalidOperation));
    assert_eq!(gl.color.bytes, [0; 64]);
    gl.buffer_sub_data(Target::Elements, 3, &[3]).unwrap();
    draw(&mut gl).unwrap();
    assert!(gl.color.bytes.as_chunks::<4>().0.iter().all(|p| *p == [255, 128, 0, 255]));
    gl.buffer_data(Target::Array, 4, None).unwrap();
    assert_eq!(draw(&mut gl), Err(Error::InvalidOperation));
}
