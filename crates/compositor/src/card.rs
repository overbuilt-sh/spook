//! Drawing with the graphics card.

use crate::{Canvas, Corners, Picture, Rect};
use std::collections::HashMap;
use std::ops::Range;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};

/// Colors go together as they are stored, as in software and in other browsers.
const PICTURE: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Numbers for each box, as in `shader.wgsl`.
const NUMBERS: usize = 24;
const STRIDE: u64 = NUMBERS as u64 * 4;

type Numbers = [f32; NUMBERS];

#[derive(Clone, Copy)]
enum Kind {
    Picture,
    Fill,
    Frame,
    Shadow,
}

/// A graphics card that all windows share.
pub struct Card {
    pub(crate) instance: wgpu::Instance,
    pub(crate) adapter: wgpu::Adapter,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    shader: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    /// What boxes without a picture have instead.
    nothing: wgpu::BindGroup,
    is_broken: Arc<AtomicBool>,
}

/// Drivers for computers do not make anyone wait here, only browsers do.
fn wait<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

impl Card {
    /// Finds a card that is faster than drawing without one. Tests can also do
    /// with a driver that has the processor draw.
    pub fn find(may_be_slow: bool) -> Option<Arc<Self>> {
        let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
        options.backends = wgpu::Backends::METAL | wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(options);
        let adapter = wait(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu && !may_be_slow {
            return None;
        }
        let limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        let wanted = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, queue) = wait(adapter.request_device(&wanted)).ok()?;
        let is_broken = Arc::<AtomicBool>::default();
        // Without these, wgpu ends the program.
        let broken = is_broken.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            if !broken.swap(true, Ordering::AcqRel) {
                eprintln!("the graphics card failed: {error}");
            }
        }));
        let broken = is_broken.clone();
        device.set_device_lost_callback(move |_, _| broken.store(true, Ordering::Release));
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let nothing = bind(&device, &layout, &texture(&device, (1, 1)));
        Some(Arc::new(Self { instance, adapter, device, queue, shader, layout, nothing, is_broken }))
    }

    /// What it is called.
    pub fn name(&self) -> String {
        self.adapter.get_info().name
    }

    /// Whether it failed, so that windows have to do without.
    pub fn is_broken(&self) -> bool {
        self.is_broken.load(Ordering::Acquire)
    }

    pub(crate) fn pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            bind_group_layouts: &[Some(&self.layout)],
            ..Default::default()
        });
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4
        ];
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("corner"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("color"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        })
    }

    /// Has the card draw a frame.
    pub(crate) fn draw(&self, frame: &Frame, pipeline: &wgpu::RenderPipeline, to: &wgpu::TextureView) {
        let bytes: Vec<u8> =
            frame.boxes.iter().flat_map(|(numbers, _)| numbers).flat_map(|n| n.to_ne_bytes()).collect();
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (bytes.len() as u64).max(STRIDE),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buffer, 0, &bytes);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: to,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_vertex_buffer(0, buffer.slice(..));
        for (index, (_, picture)) in (0..).zip(&frame.boxes) {
            pass.set_bind_group(0, picture.as_ref().unwrap_or(&self.nothing), &[]);
            pass.draw(0..4, index..index + 1);
        }
        drop(pass);
        self.queue.submit([encoder.finish()]);
    }
}

fn texture(device: &wgpu::Device, (width, height): (u32, u32)) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: PICTURE,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn bind(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, texture: &wgpu::Texture) -> wgpu::BindGroup {
    let view = texture.create_view(&Default::default());
    let resource = wgpu::BindingResource::TextureView(&view);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource }],
    })
}

/// A picture as it is on the card.
struct Held {
    texture: wgpu::Texture,
    group: wgpu::BindGroup,
    size: (u32, u32),
    version: u64,
    is_used: bool,
}

/// All that has to be known to draw a window.
#[derive(Default)]
pub(crate) struct Frame {
    pub size: (u32, u32),
    boxes: Vec<(Numbers, Option<wgpu::BindGroup>)>,
}

/// Notes what is in a window, and brings pictures to the card if they are new.
pub struct Recording {
    card: Arc<Card>,
    held: HashMap<u64, Held>,
    frame: Frame,
    uploaded: usize,
}

impl Recording {
    pub fn new(card: Arc<Card>) -> Self {
        Self { card, held: HashMap::new(), frame: Frame::default(), uploaded: 0 }
    }

    /// Starts over, for a window of this size.
    pub fn start(&mut self, size: (u32, u32)) {
        self.frame = Frame { size, boxes: Vec::with_capacity(self.frame.boxes.len()) };
        self.uploaded = 0;
        self.held.values_mut().for_each(|held| held.is_used = false);
    }

    /// Lets go of pictures that are not in the window anymore.
    pub(crate) fn finish(&mut self) -> Frame {
        self.held.retain(|_, held| held.is_used);
        std::mem::take(&mut self.frame)
    }

    /// How many bytes went to the card for this frame.
    pub fn uploaded(&self) -> usize {
        self.uploaded
    }

    /// How many bytes the pictures have on the card.
    pub fn weight(&self) -> usize {
        self.held.values().map(|held| held.size.0 as usize * held.size.1 as usize * 4).sum()
    }

    fn add(
        &mut self,
        kind: Kind,
        [left, top, right, bottom]: [f32; 4],
        shape: Rect,
        sizes: [f32; 4],
        colors: [[u8; 3]; 2],
        picture: Option<wgpu::BindGroup>,
    ) {
        let (width, height) = (self.frame.size.0 as f32, self.frame.size.1 as f32);
        let (left, top, right, bottom) = (left.max(0.0), top.max(0.0), right.min(width), bottom.min(height));
        // This is also false for what is not a number.
        if !(left < right && top < bottom) {
            return;
        }
        let area = [left, top, right - left, bottom - top];
        let [color, line] = colors.map(|[r, g, b]| [r, g, b, 255].map(|part| f32::from(part) / 255.0));
        let rest = [width, height, kind as u8 as f32, 0.0];
        let mut numbers = [0.0; NUMBERS];
        for (to, from) in numbers.iter_mut().zip([area, shape, sizes, color, line, rest].iter().flatten()) {
            *to = *from;
        }
        self.frame.boxes.push((numbers, picture));
    }
}

impl Canvas for Recording {
    fn begin(&mut self, _: u64) -> bool {
        true
    }

    fn based(&mut self) {}

    fn put(&mut self, picture: Picture, [x, y]: [f32; 2], part: (u32, u32), corners: Corners) {
        let (size, card) = (picture.size, &self.card);
        let most = card.device.limits().max_texture_dimension_2d;
        if !picture.is_whole() || size.0.max(size.1) > most {
            return;
        }
        if self.held.get(&picture.id).is_none_or(|held| held.size != size) {
            let texture = texture(&card.device, size);
            let group = bind(&card.device, &card.layout, &texture);
            // No picture has this version yet.
            let version = picture.version.wrapping_sub(1);
            self.held.insert(picture.id, Held { texture, group, size, version, is_used: true });
        }
        let Some(held) = self.held.get_mut(&picture.id) else { return };
        held.is_used = true;
        if held.version != picture.version {
            let length = size.0 as usize * size.1 as usize * 4;
            let Some(pixels) = picture.pixels.first(length) else { return };
            held.version = picture.version;
            self.uploaded += length;
            let layout = wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.0 * 4),
                rows_per_image: None,
            };
            let extent = wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 };
            card.queue.write_texture(held.texture.as_image_copy(), &pixels, layout, extent);
        }
        let group = held.group.clone();
        let (left, top) = (x.round().max(0.0), y.round().max(0.0));
        let (width, height) = (size.0.min(part.0) as f32, size.1.min(part.1) as f32);
        let shape = [left, top, width, height];
        let sizes = [corners.top, corners.bottom, 0.0, 0.0];
        let area = [left, top, left + width, top + height];
        self.add(Kind::Picture, area, shape, sizes, [[0; 3]; 2], Some(group));
    }

    fn fill(&mut self, rect: Rect, color: [u8; 3]) {
        let [x, y, width, height] = rect;
        let area = [x, y, x + width, y + height].map(f32::round);
        self.add(Kind::Fill, area, rect, [0.0; 4], [color; 2], None);
    }

    fn frame(&mut self, rect: Rect, radius: f32, border: f32, line: [u8; 3], fill: [u8; 3]) {
        let [x, y, width, height] = rect;
        let area = [x.floor(), y.floor(), (x + width).ceil(), (y + height).ceil()];
        self.add(Kind::Frame, area, rect, [radius, border, 0.0, 0.0], [fill, line], None);
    }

    fn shadow(&mut self, rect: Rect, radius: f32, reach: f32, strength: f32, rows: Range<usize>) {
        let [x, y, width, height] = rect;
        let first = (y - reach).floor().max(rows.start as f32);
        let last = (y + height + reach * 1.15).ceil().min(rows.end as f32);
        let area = [(x - reach).floor(), first, (x + width + reach).ceil(), last];
        self.add(Kind::Shadow, area, rect, [radius, reach, strength, 0.0], [[0; 3]; 2], None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Software;

    const SIZE: (u32, u32) = (200, 160);

    /// CI says that there has to be one, so that this is not skipped unseen.
    fn card() -> Option<Arc<Card>> {
        let card = Card::find(true);
        assert!(
            card.is_some() || std::env::var("SPOOK_NEEDS_CARD").as_deref() != Ok("1"),
            "there is no card"
        );
        if card.is_none() {
            eprintln!("skipped, as there is no graphics card");
        }
        card
    }

    /// Has the card draw, and reads the pixels.
    fn drawn(card: &Card, frame: &Frame) -> Vec<u8> {
        let (width, height) = frame.size;
        let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
        let target = card.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: PICTURE,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        card.draw(frame, &card.pipeline(PICTURE), &target.create_view(&Default::default()));
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = card.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let layout =
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        let mut encoder = card.device.create_command_encoder(&Default::default());
        let to = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        encoder.copy_texture_to_buffer(target.as_image_copy(), to, size);
        card.queue.submit([encoder.finish()]);
        buffer.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        card.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.get_mapped_range(..).unwrap();
        bytes.chunks(row as usize).flat_map(|line| &line[..width as usize * 4]).copied().collect()
    }

    fn window(canvas: &mut dyn Canvas, picture: Picture) {
        if canvas.begin(1) {
            canvas.fill([0.0, 0.0, 200.0, 160.0], [230, 231, 235]);
            canvas.shadow([10.0, 30.0, 180.0, 120.0], 12.0, 9.0, 0.4, 0..160);
            canvas.frame([10.0, 30.0, 180.0, 120.0], 12.0, 1.0, [200, 0, 90], [255, 255, 255]);
            canvas.based();
        }
        canvas.put(picture, [11.4, 30.6], (90, 70), Corners { top: 11.0, bottom: 0.0 });
        // Over the edge of the window.
        canvas.put(picture, [150.0, 100.0], (90, 70), Corners::all(8.0));
        canvas.shadow([60.5, 50.5, 80.0, 60.0], 11.0, 18.0, 0.45, 20..90);
        canvas.frame([60.5, 50.5, 80.0, 60.0], 11.0, 2.0, [20, 30, 40], [250, 240, 10]);
        canvas.fill([5.5, 3.2, 100.0, 2.0], [0, 90, 255]);
        canvas.fill([-20.0, 150.0, 30.0, 500.0], [9, 8, 7]);
    }

    fn pixels(seed: u32) -> Vec<u8> {
        (0..100 * 80).flat_map(|n: u32| [(n * seed) as u8, (n / 100) as u8, (n >> 3) as u8, 255]).collect()
    }

    #[test]
    fn windows_look_the_same_with_and_without_a_card() {
        let Some(card) = card() else { return };
        let mut recording = Recording::new(card.clone());
        let mut software = Software::default();
        for version in 1..4 {
            let pixels = pixels(version);
            let picture =
                Picture { id: 7, version: version.into(), size: (100, 80), pixels: &pixels, changed: None };
            recording.start(SIZE);
            window(&mut recording, picture);
            let bytes = drawn(&card, &recording.finish());
            software.start(SIZE);
            window(&mut software, picture);
            let apart = bytes.iter().zip(software.pixels()).map(|(one, other)| one.abs_diff(*other)).max();
            assert!(bytes.len() == software.pixels().len() && apart <= Some(2), "{apart:?}");
        }
        assert!(!card.is_broken());
    }

    #[test]
    fn only_new_pictures_are_uploaded() {
        let Some(card) = card() else { return };
        let mut recording = Recording::new(card);
        let bytes = pixels(3);
        let mut frame = |version, size, shows| {
            recording.start(SIZE);
            if shows {
                let picture = Picture { id: 1, version, size, pixels: &bytes, changed: None };
                recording.put(picture, [0.0; 2], size, Corners::default());
            }
            recording.finish();
            (recording.uploaded(), recording.weight())
        };
        let all = 100 * 80 * 4;
        assert_eq!(frame(1, (100, 80), true), (all, all));
        assert_eq!(frame(1, (100, 80), true), (0, all));
        assert_eq!(frame(2, (100, 80), true), (all, all));
        assert_eq!(frame(2, (50, 80), true), (all / 2, all / 2));
        assert_eq!(frame(2, (50, 80), false), (0, 0));
        // Pixels that are not there cannot be read.
        assert_eq!(frame(3, (100, 81), true), (0, 0));
        assert_eq!(frame(3, (u32::MAX, u32::MAX), true), (0, 0));
    }
}
