//! The shorthands `flex` and `flex-flow` as text:
//! <https://drafts.csswg.org/css-flexbox/#flex-property>

use super::parts::words;
use super::value_text;

pub static PARTS: [&str; 3] = ["flex-grow", "flex-shrink", "flex-basis"];
pub static FLOW_PARTS: [&str; 2] = ["flex-direction", "flex-wrap"];

/// The values of all that `flex` sets, in the order of [`PARTS`].
pub fn split(value: &str) -> Option<[String; 3]> {
    if value == "none" {
        return Some(["0", "0", "auto"].map(str::to_owned));
    }
    let (mut factors, mut basis) = (Vec::new(), None);
    let mut words = words(value).into_iter().peekable();
    while let Some(word) = words.next() {
        let factor = |word: &str| value_text("flex-grow", word);
        match factor(word).filter(|_| factors.is_empty()) {
            Some(grow) => {
                factors.push(grow);
                // Only what comes right after is a factor too.
                if let Some(shrink) = words.peek().and_then(|word| factor(word)) {
                    factors.push(shrink);
                    words.next();
                }
            }
            None => basis = Some(value_text("flex-basis", word)?),
        }
    }
    let mut factors = factors.into_iter();
    let mut factor = || factors.next().unwrap_or_else(|| "1".to_owned());
    Some([factor(), factor(), basis.unwrap_or_else(|| "0%".to_owned())])
}

/// The shortest value of `flex-wrap` that means the same.
pub fn wrap(value: &str) -> String {
    let words = words(value);
    match (words.contains(&"balance"), words.contains(&"wrap-reverse")) {
        (true, true) => "wrap-reverse balance".to_owned(),
        (true, false) => "balance".to_owned(),
        _ => value.to_owned(),
    }
}

/// The values of all that `flex-flow` sets, in the order of [`FLOW_PARTS`].
pub fn split_flow(value: &str) -> [String; 2] {
    let is_direction = |word: &&str| word.starts_with("row") || word.starts_with("column");
    let (direction, wrap): (Vec<_>, Vec<_>) = words(value).into_iter().partition(is_direction);
    let or =
        |words: Vec<&str>, usual: &str| if words.is_empty() { usual.to_owned() } else { words.join(" ") };
    [or(direction, "row"), self::wrap(&or(wrap, "nowrap"))]
}

/// The shortest value of `flex-flow` that sets these.
pub fn flow([direction, wrap]: [String; 2]) -> String {
    match (direction.as_str(), wrap.as_str()) {
        (_, "nowrap") => direction,
        ("row", _) => wrap,
        _ => format!("{direction} {wrap}"),
    }
}
