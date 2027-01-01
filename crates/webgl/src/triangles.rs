#[cfg(test)]
use super::{Component, Layout, Target};
use super::{Context, Error, Index, Primitive, Program, Stage};

type Point = [f64; 2];

fn edge(a: Point, b: Point, p: Point) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

impl Context {
    pub fn draw_arrays(
        &mut self,
        program: &Program,
        mode: Primitive,
        first: usize,
        count: usize,
    ) -> Result<(), Error> {
        self.with_target(|gl| gl.draw(program, mode, first, count, None))
    }
    pub fn draw_elements(
        &mut self,
        program: &Program,
        mode: Primitive,
        index: Index,
        offset: usize,
        count: usize,
    ) -> Result<(), Error> {
        self.with_target(|gl| gl.draw(program, mode, offset, count, Some(index)))
    }
    fn draw(
        &mut self,
        program: &Program,
        mode: Primitive,
        first: usize,
        count: usize,
        index: Option<Index>,
    ) -> Result<(), Error> {
        self.state.validate()?;
        program.validate_samplers()?;
        let viewport = self.state.viewport;
        let [near, far] = self.state.depth_range.map(f64::from);
        if count > 300_000 {
            return Err(Error::OutOfMemory);
        }
        let max = if let Some(kind) = index {
            let b = self.elements(kind, first, count)?;
            (0..count).map(|i| kind.read(b, i)).max()
        } else {
            first.checked_add(count).ok_or(Error::InvalidOperation)?.checked_sub(1)
        };
        if count == 0 {
            return Ok(());
        }
        self.validate_arrays(max.ok_or(Error::InvalidOperation)?)?;
        let mut remaining = 32_000_000usize;
        let mut vertex = program.machine(Stage::Vertex);
        let mut fragment = program.machine(Stage::Fragment);
        let mut fuel = 128_000_000usize;
        let (width, height) = self.size();
        let mut polygon = crate::clip::Polygon::default();
        'primitive: for i in 0..mode.count(count) {
            let mut triangle = [crate::clip::Vertex::ZERO; 3];
            let mut indices = mode.vertices(i);
            if let Some(kind) = index {
                let b = self.elements(kind, first, count)?;
                indices = indices.map(|j| kind.read(b, j));
            } else {
                indices = indices.map(|j| first + j);
            }
            for (j, v) in triangle.iter_mut().enumerate() {
                for (slot, (_, regs)) in program.attributes.iter().enumerate() {
                    let values = self.fetch(slot, indices[j]);
                    for (&reg, x) in regs.iter().zip(values) {
                        vertex.set(reg, [x; 4]);
                    }
                }
                vertex.execute(&mut fuel, &self.units)?;
                v.position = vertex.output(0).map(f64::from);
                if matches!(mode, Primitive::Points) {
                    let [x, y, z, w] = v.position;
                    if w <= 0. || !v.position.iter().all(|n| n.is_finite() && n.abs() <= w) {
                        continue 'primitive;
                    }
                    let cx = viewport.x as f64 + (x / w + 1.) * 0.5 * viewport.width as f64;
                    let cy = viewport.y as f64 + (y / w + 1.) * 0.5 * viewport.height as f64;
                    let depth = (near + (far - near) * (z / w + 1.) * 0.5) as f32;
                    let size = f64::from(vertex.point_size().clamp(1., 64.).round());
                    for &(src, dst) in &program.varyings {
                        fragment.set(dst, vertex.get(src));
                    }
                    let left = (cx - size / 2.).round();
                    let bottom = (cy - size / 2.).round();
                    for py in bottom as usize..((bottom + size) as usize).min(height) {
                        for px in left as usize..((left + size) as usize).min(width) {
                            let x = px as f64 + 0.5;
                            let y = py as f64 + 0.5;
                            fragment
                                .point_coord([((x - left) / size) as f32, (1. - (y - bottom) / size) as f32]);
                            fragment.coordinates([[x as f32, y as f32, depth, w.recip() as f32]; 4], true);
                            fragment.execute(&mut fuel, &self.units)?;
                            if !fragment.discarded(0) {
                                self.fragment(px, py, true, depth, fragment.output(0));
                            }
                        }
                    }
                    continue 'primitive;
                }
                for (k, &(r, _)) in program.varyings.iter().enumerate() {
                    v.values[k] = vertex.get(r)[0] as f64;
                }
            }
            let vertices = polygon.clip(&triangle);
            for end in 2..vertices.len() {
                let mut points = [[0.; 2]; 3];
                let mut inv = [0.; 3];
                let mut depth = [0.; 3];
                let mut values = [[0.; 32]; 3];
                for (j, point) in points.iter_mut().enumerate() {
                    let v = &vertices[[0, end - 1, end][j]];
                    let [x, y, z, w] = v.position;
                    *point = [
                        viewport.x as f64 + (x / w + 1.) * 0.5 * viewport.width as f64,
                        viewport.y as f64 + (y / w + 1.) * 0.5 * viewport.height as f64,
                    ];
                    inv[j] = 1. / w;
                    depth[j] = near + (far - near) * (z / w + 1.) * 0.5;
                    values[j] = v.values;
                }
                let [a, mut b, mut c] = points;
                let area = edge(a, b, c);
                let front = (area > 0.) != self.state.clockwise;
                let face = if front { super::Face::Front } else { super::Face::Back };
                if self.state.cull
                    && (self.state.cull_face == face || self.state.cull_face == super::Face::Both)
                {
                    continue;
                }
                if area == 0. {
                    continue;
                }
                if area < 0. {
                    std::mem::swap(&mut b, &mut c);
                    inv.swap(1, 2);
                    depth.swap(1, 2);
                    values.swap(1, 2);
                }
                let bounds = |axis: usize, limit: usize| {
                    let lo = a[axis].min(b[axis]).min(c[axis]).floor() as usize;
                    let hi = a[axis].max(b[axis]).max(c[axis]).ceil() as usize;
                    lo.min(limit)..hi.min(limit)
                };
                let xs = bounds(0, width);
                let ys = bounds(1, height);
                remaining = remaining.checked_sub(xs.len() * ys.len()).ok_or(Error::OutOfMemory)?;
                let edges = [(a, b), (b, c), (c, a)];
                for y in (ys.start & !1..ys.end).step_by(2) {
                    for x in (xs.start & !1..xs.end).step_by(2) {
                        let mut mask = [false; 4];
                        let mut weights = [[0.; 3]; 4];
                        let mut coords = [[0.; 4]; 4];
                        for lane in 0..4 {
                            let (px, py) = (x + lane % 2, y + lane / 2);
                            let p = [px as f64 + 0.5, py as f64 + 0.5];
                            mask[lane] = xs.contains(&px)
                                && ys.contains(&py)
                                && edges.iter().all(|&(u, v)| {
                                    let e = edge(u, v, p);
                                    e > 0. || (e == 0. && (u[1] > v[1] || (u[1] == v[1] && u[0] < v[0])))
                                });
                            let bary = [edge(b, c, p), edge(c, a, p), edge(a, b, p)].map(|e| e / area.abs());
                            let z = bary[0] * depth[0] + bary[1] * depth[1] + bary[2] * depth[2];
                            let q = std::array::from_fn::<_, 3, _>(|i| bary[i] * inv[i]);
                            let sum = q.iter().sum::<f64>();
                            coords[lane] = [p[0], p[1], z, sum].map(|f| f as f32);
                            weights[lane] = q.map(|w| w / sum);
                        }
                        if !mask.contains(&true) {
                            continue;
                        }
                        for (k, &(_, r)) in program.varyings.iter().enumerate() {
                            fragment.set(
                                r,
                                weights.map(|[u, v, w]| {
                                    (u * values[0][k] + v * values[1][k] + w * values[2][k]) as f32
                                }),
                            );
                        }
                        fragment.coordinates(coords, front);
                        fragment.execute(&mut fuel, &self.units)?;
                        for (lane, covered) in mask.into_iter().enumerate() {
                            if !covered || fragment.discarded(lane) {
                                continue;
                            }
                            self.fragment(
                                x + lane % 2,
                                y + lane / 2,
                                front,
                                coords[lane][2],
                                fragment.output(lane),
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[test]
fn perspective_and_control_flow() {
    let v = "attribute vec4 p;
        varying mediump float light;
        uniform mat4 transform;
        void main(void){
            gl_Position = transform * p;
            light = 0.0;
            for(int i=0;i<2;++i){ light += p.x * 0.25; }
        }";
    let f = "precision mediump float;
        varying float light;
        void main(){
            if(light > 0.4) { discard; }
            gl_FragColor = vec4(clamp(light,0.,1.),sin(0.),0.,1.);
        }";
    let mut program = Program::link(v, f).unwrap();
    program
        .set_uniform("transform", &[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.])
        .unwrap();
    let mut gl = Context::new(&Default::default(), 4, 4, Default::default()).unwrap();
    let b = gl.create_buffer().unwrap();
    gl.bind_buffer(Target::Array, Some(b)).unwrap();
    let bytes: Vec<_> = [-1f32, -1., 0., 1., 2., -2., 0., 2., -1., 1., 0., 1.]
        .into_iter()
        .flat_map(f32::to_ne_bytes)
        .collect();
    gl.buffer_data(Target::Array, bytes.len(), Some(&bytes)).unwrap();
    gl.attribute_pointer(
        0,
        Layout { size: 4, component: Component::Float, normalized: false, stride: 0, offset: 0 },
    )
    .unwrap();
    gl.enable_attribute(0, true).unwrap();
    gl.draw_arrays(&program, Primitive::Triangles, 0, 3).unwrap();
    let mut pixels = [0; 16];
    gl.read_pixels(0, 0, 4, 1, &mut pixels).unwrap();
    // Screen weight 5/8 at x=2.5, perspective weight (5/16)/(11/16).
    assert_eq!(&pixels[8..12], &[46, 0, 0, 255]);
    assert_eq!(&pixels[12..16], &[0; 4]);
}

#[test]
fn triangle_readback() {
    let vertex = "attribute vec2 xy; void main(){gl_Position=vec4(xy,0.,1.);}";
    let fragment = "precision mediump float; void main(){gl_FragColor=vec4(1.,0.5,0.,1.);}";
    assert!(Program::link(&vertex.replace("gl_Position", "while(true){} gl_Position"), fragment).is_err());
    let program = Program::link(vertex, fragment).unwrap();
    let mut gl = Context::new(&Default::default(), 8, 8, Default::default()).unwrap();
    let b = gl.create_buffer().unwrap();
    gl.bind_buffer(Target::Array, Some(b)).unwrap();
    let bytes: Vec<_> = [-1f32, -1., 1., -1., 0., 1.].into_iter().flat_map(f32::to_ne_bytes).collect();
    gl.buffer_data(Target::Array, bytes.len(), Some(&bytes)).unwrap();
    gl.attribute_pointer(
        0,
        Layout { size: 2, component: Component::Float, normalized: false, stride: 0, offset: 0 },
    )
    .unwrap();
    gl.enable_attribute(0, true).unwrap();
    assert!(gl.draw_arrays(&program, Primitive::Triangles, usize::MAX, 3).is_err());
    gl.draw_arrays(&program, Primitive::Triangles, 0, 3).unwrap();
    let mut pixels = [0; 256];
    gl.read_pixels(0, 0, 8, 8, &mut pixels).unwrap();
    for row in pixels.as_chunks::<32>().0.iter().rev() {
        println!(
            "{}",
            row.as_chunks::<4>().0.iter().map(|p| if p[3] > 0 { '#' } else { '.' }).collect::<String>()
        );
    }
    assert_eq!(&pixels[108..112], &[255, 128, 0, 255]);
    assert_eq!(&pixels[224..228], &[0; 4]);
    assert_eq!(pixels.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count(), 32);
}
