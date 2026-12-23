//! <https://drafts.fxtf.org/filter-effects/#feTurbulenceElement>

use super::Area;
use super::picture::{Picture, unmultiplied};
use tiny_skia::Transform;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turbulence {
    pub frequency: [f32; 2],
    pub octaves: u32,
    pub seed: f32,
    /// Whether the edges of tiles fit together.
    pub stitches: bool,
    /// Whether this is the sum of noise around a middle value.
    pub fractal: bool,
}

const SIZE: usize = 256;
const START: f64 = 4096.0;

struct Lattice {
    order: Vec<usize>,
    gradients: Vec<[[f64; 2]; 4]>,
}

/// Where noise repeats.
#[derive(Clone, Copy)]
struct Stitch {
    size: [i64; 2],
    wrap: [i64; 2],
}

fn random(seed: i64) -> i64 {
    // The generator that the specification asks for.
    const M: i64 = 2_147_483_647;
    const A: i64 = 16_807;
    let result = A * (seed % 127_773) - 2_836 * (seed / 127_773);
    if result <= 0 { result + M } else { result }
}

impl Lattice {
    fn new(seed: f32) -> Self {
        let mut seed = seed.trunc() as i64;
        if seed <= 0 {
            seed = -(seed % 2_147_483_646) + 1;
        }
        seed = seed.min(2_147_483_646);
        let mut gradients = vec![[[0.0; 2]; 4]; SIZE];
        for channel in 0..4 {
            for gradient in &mut gradients {
                let mut side = || {
                    seed = random(seed);
                    let size = SIZE as i64;
                    ((seed % (2 * size)) - size) as f64 / size as f64
                };
                let (x, y) = (side(), side());
                let length = x.hypot(y);
                gradient[channel] = [x / length, y / length];
            }
        }
        let mut order: Vec<usize> = (0..SIZE).collect();
        for index in (1..SIZE).rev() {
            seed = random(seed);
            order.swap(index, seed as usize % SIZE);
        }
        order.extend_from_within(..);
        order.extend([order[0], order[1]]);
        gradients.extend_from_within(..);
        gradients.extend([gradients[0], gradients[1]]);
        Self { order, gradients }
    }

    fn noise(&self, channel: usize, point: [f64; 2], stitch: Option<Stitch>) -> f64 {
        let split = |axis: usize| {
            let t = point[axis] + START;
            let mut cells = [t as i64, t as i64 + 1];
            if let Some(Stitch { size, wrap }) = stitch {
                for cell in &mut cells {
                    if *cell >= wrap[axis] {
                        *cell -= size[axis];
                    }
                }
            }
            (cells.map(|cell| (cell & 0xff) as usize), t - t.trunc())
        };
        let (([bx0, bx1], rx), ([by0, by1], ry)) = (split(0), split(1));
        let (i, j) = (self.order[bx0], self.order[bx1]);
        let curve = |t: f64| t * t * (3.0 - 2.0 * t);
        let value = |at: usize, x: f64, y: f64| {
            let [gx, gy] = self.gradients[self.order[at]][channel];
            x * gx + y * gy
        };
        let mix = |t: f64, a: f64, b: f64| a + t * (b - a);
        let (sx, sy) = (curve(rx), curve(ry));
        let upper = mix(sx, value(i + by0, rx, ry), value(j + by0, rx - 1.0, ry));
        let lower = mix(sx, value(i + by1, rx, ry - 1.0), value(j + by1, rx - 1.0, ry - 1.0));
        mix(sy, upper, lower)
    }
}

impl Turbulence {
    /// `back` is from pixels to the units of the filter, and `region` is where
    /// tiles meet.
    pub(super) fn draw(
        &self,
        size: [usize; 2],
        area: Area,
        back: Transform,
        region: [f32; 4],
        linear: bool,
    ) -> Picture {
        let mut out = Picture::empty(size, linear);
        let lattice = Lattice::new(self.seed);
        let mut frequency = self.frequency.map(f64::from);
        let mut stitch = None;
        if self.stitches {
            let sides = [f64::from(region[2]), f64::from(region[3])];
            for axis in 0..2 {
                if frequency[axis] > 0.0 && sides[axis] > 0.0 {
                    let low = (sides[axis] * frequency[axis]).floor() / sides[axis];
                    let high = (sides[axis] * frequency[axis]).ceil() / sides[axis];
                    let is_low = low > 0.0 && frequency[axis] / low < high / frequency[axis];
                    frequency[axis] = if is_low { low } else { high };
                }
            }
            let cells = [0, 1].map(|axis| (sides[axis] * frequency[axis] + 0.5) as i64);
            let start = [0, 1].map(|axis| (f64::from(region[axis]) * frequency[axis] + START) as i64);
            stitch = Some(Stitch { size: cells, wrap: [start[0] + cells[0], start[1] + cells[1]] });
        }
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let at = [
                    f64::from((x as f32 + 0.5) * back.sx + back.tx),
                    f64::from((y as f32 + 0.5) * back.sy + back.ty),
                ];
                let channels = std::array::from_fn(|channel| {
                    self.value(&lattice, channel, [at[0] * frequency[0], at[1] * frequency[1]], stitch)
                });
                out.pixels[y * size[0] + x] = unmultiplied([0.0; 4], |_| channels);
            }
        }
        out
    }

    fn value(&self, lattice: &Lattice, channel: usize, mut at: [f64; 2], mut stitch: Option<Stitch>) -> f32 {
        let (mut sum, mut ratio) = (0.0, 1.0);
        // Later ones add less than a color can show.
        for _ in 0..self.octaves.min(12) {
            let noise = lattice.noise(channel, at, stitch);
            sum += if self.fractal { noise } else { noise.abs() } / ratio;
            at = at.map(|n| n * 2.0);
            ratio *= 2.0;
            if let Some(Stitch { size, wrap }) = &mut stitch {
                *size = size.map(|n| n * 2);
                *wrap = wrap.map(|n| 2 * n - START as i64);
            }
        }
        (if self.fractal { (sum + 1.0) / 2.0 } else { sum }) as f32
    }
}
