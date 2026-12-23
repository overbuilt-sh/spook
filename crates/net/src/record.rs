//! Lines of fields, for files that keep data between launches.

/// Writes one line. Tabs separate the fields.
pub fn write(fields: &[&str]) -> String {
    let mut line = String::new();
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            line.push('\t');
        }
        for c in field.chars() {
            match c {
                '\\' => line.push_str("\\\\"),
                '\t' => line.push_str("\\t"),
                '\n' => line.push_str("\\n"),
                '\r' => line.push_str("\\r"),
                c => line.push(c),
            }
        }
    }
    line.push('\n');
    line
}

pub fn read(line: &str) -> Vec<String> {
    let field = |text: &str| {
        let (mut out, mut chars) = (String::new(), text.chars());
        while let Some(c) = chars.next() {
            out.extend(if c == '\\' {
                chars.next().map(|c| match c {
                    't' => '\t',
                    'n' => '\n',
                    'r' => '\r',
                    c => c,
                })
            } else {
                Some(c)
            });
        }
        out
    };
    line.split('\t').map(field).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn anything_comes_back() {
        let fields = ["a\tb", "", "\\n\n\r\u{2028}", "x\\"];
        let line = super::write(&fields);
        assert_eq!(line.lines().count(), 1);
        assert_eq!(super::read(line.trim_end_matches('\n')), fields);
    }
}
