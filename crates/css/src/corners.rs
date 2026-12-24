//! The shape of round corners. What is drawn, what clips and what the mouse can
//! hit all get it from here, so that they agree.

/// Horizontal and vertical radii, clockwise from the top left corner.
pub type Radii = [[f32; 2]; 4];

/// The radii that the corners of a box of this size really have. If there is no
/// room for them, all get smaller together:
/// <https://drafts.csswg.org/css-backgrounds/#corner-overlap>
pub fn fit_corners([width, height]: [f32; 2], radii: Radii) -> Radii {
    // Corners are square unless both radii are positive. Sums stay finite.
    let radii = radii.map(|radius| {
        let is_round = radius.iter().all(|length| *length > 0.0);
        if is_round { radius.map(|length| length.min(1e9)) } else { [0.0; 2] }
    });
    let [a, b, c, d] = radii;
    let sides = [(width, a[0] + b[0]), (height, b[1] + c[1]), (width, c[0] + d[0]), (height, d[1] + a[1])];
    let tight = sides.iter().filter(|(side, sum)| sum > side);
    let share = tight.fold(1.0, |share: f32, (side, sum)| share.min(side.max(0.0) / sum));
    radii.map(|radius| radius.map(|length| length * share))
}

/// Whether a point, counted from the top left, is in a box with round corners.
pub fn is_in_corners([width, height]: [f32; 2], radii: Radii, [x, y]: [f32; 2]) -> bool {
    // Nothing contains a point that is not a number.
    if !(x >= 0.0 && y >= 0.0 && x < width && y < height) {
        return false;
    }
    let places = [[x, y], [width - x, y], [width - x, height - y], [x, height - y]];
    places.iter().zip(fit_corners([width, height], radii)).all(|([across, down], [rx, ry])| {
        *across >= rx || *down >= ry || ((rx - across) / rx).hypot((ry - down) / ry) <= 1.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_shrink_together() {
        let all = |x, y| [[x, y]; 4];
        assert_eq!(fit_corners([100.0, 40.0], all(5.0, 8.0)), all(5.0, 8.0));
        assert_eq!(fit_corners([100.0, 40.0], all(9999.0, 9999.0)), all(20.0, 20.0));
        assert_eq!(fit_corners([100.0, 40.0], all(f32::INFINITY, f32::INFINITY)), all(20.0, 20.0));
        // Only one side is too short, but all corners follow.
        let uneven = [[10.0, 60.0], [10.0, 10.0], [10.0, 10.0], [10.0, 20.0]];
        let half = [[5.0, 30.0], [5.0, 5.0], [5.0, 5.0], [5.0, 10.0]];
        assert_eq!(fit_corners([100.0, 40.0], uneven), half);
        assert_eq!(fit_corners([100.0, 40.0], all(9.0, 0.0)), all(0.0, 0.0));
        assert_eq!(fit_corners([0.0, 0.0], all(9.0, 9.0)), all(0.0, 0.0));
    }

    #[test]
    fn points_in_ellipses() {
        let is_in = |x, y| is_in_corners([100.0, 40.0], [[50.0, 20.0]; 4], [x, y]);
        assert!(is_in(50.0, 0.5) && is_in(0.5, 20.0) && is_in(20.0, 10.0) && is_in(99.5, 20.0));
        assert!(!is_in(10.0, 5.0) && !is_in(90.0, 35.0) && !is_in(100.0, 20.0) && !is_in(f32::NAN, 20.0));
    }
}
