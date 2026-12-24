//! Clip before dividing by w. A clipped triangle gains at most one vertex per plane.
#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub position: [f64; 4],
    pub values: [f64; 32],
}
impl Vertex {
    pub const ZERO: Self = Self { position: [0.; 4], values: [0.; 32] };
    fn mix(self, other: Self, t: f64) -> Self {
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        Self {
            position: std::array::from_fn(|i| lerp(self.position[i], other.position[i])),
            values: std::array::from_fn(|i| lerp(self.values[i], other.values[i])),
        }
    }
}
#[derive(Default)]
pub(super) struct Polygon {
    input: Vec<Vertex>,
    output: Vec<Vertex>,
}
impl Polygon {
    pub fn clip(&mut self, triangle: &[Vertex; 3]) -> &[Vertex] {
        self.input.clear();
        if triangle.iter().any(|v| v.position.iter().any(|x| !x.is_finite())) {
            return &[];
        }
        self.input.extend_from_slice(triangle);
        for plane in 0..6 {
            let distance = |v: &Vertex| {
                let x = v.position[plane / 2];
                v.position[3] + if plane % 2 == 0 { x } else { -x }
            };
            let Some(mut prev) = self.input.last() else {
                return &[];
            };
            let mut a = distance(prev);
            self.output.clear();
            for current in &self.input {
                let b = distance(current);
                if (a < 0. && b > 0.) || (a > 0. && b < 0.) {
                    self.output.push(prev.mix(*current, a / (a - b)));
                }
                if b >= 0. {
                    self.output.push(*current);
                }
                prev = current;
                a = b;
            }
            std::mem::swap(&mut self.input, &mut self.output);
        }
        self.input.retain(|v| v.position[3] > 0.);
        &self.input
    }
}

#[test]
fn near_plane() {
    let mut triangle = [Vertex::ZERO; 3];
    triangle[0].position = [-1., -1., 0., 1.];
    triangle[1].position = [1., -1., 0., 1.];
    triangle[2].position = [0., 1., -2., 1.];
    triangle[2].values[0] = 1.;
    let mut polygon = Polygon::default();
    let out = polygon.clip(&triangle);
    assert_eq!(out.len(), 4);
    assert_eq!(out.iter().filter(|v| v.values[0] == 0.5 && v.position[2] == -1.).count(), 2);
    triangle[0].position[0] = f64::NAN;
    assert!(polygon.clip(&triangle).is_empty());
}
