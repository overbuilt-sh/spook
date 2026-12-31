//! Which items of a flex container share a line:
//! <https://drafts.csswg.org/css-flexbox-2/#algo-line-break>

/// How many steps balancing may take. Longer lists get lines that are close.
const MOST_STEPS: usize = 20_000_000;
const SLACK: f32 = 0.01;

/// Fills one line after the other, and returns how many items each has. There
/// are at least `least` lines, if there are enough items.
pub fn filled(sizes: &[f32], gap: f32, room: f32, least: usize) -> Vec<usize> {
    let mut lines: Vec<usize> = Vec::new();
    let mut used = 0.0;
    for (index, size) in sizes.iter().enumerate() {
        let is_needed = sizes.len() - index <= least.saturating_sub(lines.len());
        match lines.last_mut() {
            Some(count) if !is_needed && used + gap + size <= room + SLACK => {
                *count += 1;
                used += gap + size;
            }
            _ => {
                lines.push(1);
                used = *size;
            }
        }
    }
    lines
}

/// Makes lines about equally long, without more of them than it takes to fit
/// or `least`. No size may be negative.
/// <https://drafts.csswg.org/css-flexbox-2/#balance-flex-items>
pub fn balanced(sizes: &[f32], gap: f32, room: f32, least: usize) -> Vec<usize> {
    let n = sizes.len();
    let count = filled(sizes, gap, room, 1).len().max(least.min(n));
    if count <= 1 || count == n {
        return if count <= 1 { vec![n] } else { vec![1; n] };
    }
    let mut ends = vec![0.0f64];
    ends.extend(sizes.iter().scan(0.0, |sum, size| {
        *sum += f64::from(*size);
        Some(*sum)
    }));
    let length = |from: usize, to: usize| ends[to] - ends[from] + f64::from(gap) * (to - from - 1) as f64;
    let fits = |from: usize, to: usize| to == from + 1 || length(from, to) <= f64::from(room + SLACK);
    // The most items that fit on a line.
    let (mut from, mut most) = (0, 1);
    for to in 1..=n {
        while !fits(from, to) {
            from += 1;
        }
        most = most.max(to - from);
    }
    if n.saturating_mul(count).saturating_mul(most) > MOST_STEPS {
        return similar(sizes, gap, room, count);
    }
    // The sum of all lengths is the same however items are divided, so that the
    // smallest squares are those of the smallest differences from the room.
    // `costs` are those of what starts at an item, in some number of lines.
    let mut costs = vec![f64::INFINITY; n + 1];
    costs[n] = 0.0;
    let mut choices = Vec::with_capacity(count);
    for _ in 0..count {
        let mut next = vec![f64::INFINITY; n + 1];
        let mut choice = vec![n; n + 1];
        for from in 0..n {
            for (to, rest) in costs.iter().enumerate().skip(from + 1) {
                if !fits(from, to) {
                    break;
                }
                let cost = length(from, to).powi(2) + rest;
                // Earlier lines get more items if it does not matter.
                if cost.is_finite() && cost <= next[from] * (1.0 + 1e-9) {
                    next[from] = cost.min(next[from]);
                    choice[from] = to;
                }
            }
        }
        costs = next;
        choices.push(choice);
    }
    let mut at = 0;
    let lines = choices.iter().rev().map(|choice| {
        let from = at;
        at = choice[from];
        at - from
    });
    lines.collect()
}

/// Fills lines that are no longer than they have to be.
fn similar(sizes: &[f32], gap: f32, room: f32, count: usize) -> Vec<usize> {
    let all = sizes.iter().sum::<f32>() + gap * sizes.len() as f32;
    let (mut low, mut high) = (0.0, room.min(all));
    for _ in 0..30 {
        let middle = (low + high) / 2.0;
        if filled(sizes, gap, middle, 1).len() > count { low = middle } else { high = middle }
    }
    filled(sizes, gap, high, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_filled_or_balanced() {
        let four = [25.0; 4];
        assert_eq!(filled(&four, 10.0, 100.0, 1), [3, 1]);
        assert_eq!(balanced(&four, 10.0, 100.0, 1), [2, 2]);
        assert_eq!(balanced(&[25.0; 5], 10.0, 100.0, 1), [3, 2]);
        assert_eq!(balanced(&four, 10.0, f32::INFINITY, 1), [4]);
        assert_eq!(balanced(&four, 10.0, f32::INFINITY, 3), [2, 1, 1]);
        assert_eq!(balanced(&four, 10.0, f32::INFINITY, 9), [1; 4]);
        assert_eq!(balanced(&[], 10.0, 100.0, 1), [0]);
        assert_eq!(balanced(&[50.0, 300.0, 20.0, 20.0], 10.0, 100.0, 1), [1, 1, 2]);
        // What is empty stays on a line unless that is too long already.
        assert_eq!(balanced(&[80.0, 0.0, 80.0], 0.0, 100.0, 1), [2, 1]);
        assert_eq!(balanced(&[150.0, 0.0], 0.0, 100.0, 1), [1, 1]);
    }

    #[test]
    fn long_lists_are_divided_quickly() {
        let lines = balanced(&[1.0; 30_000], 0.0, f32::INFINITY, 300);
        assert_eq!((lines.len(), lines.iter().sum::<usize>()), (300, 30_000));
        assert!(lines.iter().all(|count| *count <= 101));
    }
}
