//! Lines of fields, for files that keep data between launches.

/// Writes one line. Tabs separate the fields.
pub fn write(fields: &[&str]) -> String {
    let mut line = String::new();
    write_units(&mut line, fields.iter().map(|field| field.encode_utf16()));
    line
}

/// Adds a line with fields of UTF-16 code units, which need not make sense.
pub fn write_units(out: &mut String, fields: impl IntoIterator<Item: Iterator<Item = u16>>) {
    for (index, field) in fields.into_iter().enumerate() {
        if index > 0 {
            out.push('\t');
        }
        for c in char::decode_utf16(field) {
            match c {
                Ok('\\') => out.push_str("\\\\"),
                Ok('\t') => out.push_str("\\t"),
                Ok('\n') => out.push_str("\\n"),
                Ok('\r') => out.push_str("\\r"),
                Ok(c) => out.push(c),
                // Half a character.
                Err(error) => out.push_str(&format!("\\u{:04x}", error.unpaired_surrogate())),
            }
        }
    }
    out.push('\n');
}

pub fn read(line: &str) -> Vec<String> {
    read_units(line).iter().map(|field| String::from_utf16_lossy(field)).collect()
}

pub fn read_units(line: &str) -> Vec<Vec<u16>> {
    let field = |text: &str| {
        let (mut out, mut chars) = (Vec::with_capacity(text.len()), text.chars());
        while let Some(c) = chars.next() {
            let c = match c {
                '\\' => match chars.next() {
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('u') => {
                        let digits: String = chars.by_ref().take(4).collect();
                        out.extend(u16::from_str_radix(&digits, 16));
                        continue;
                    }
                    Some(c) => c,
                    None => continue,
                },
                c => c,
            };
            out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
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
        let odd = vec![0xDC00, 0x61, 0xD83C];
        let mut line = String::new();
        super::write_units(&mut line, [odd.iter().copied()]);
        assert_eq!(super::read_units(line.trim_end()), [odd]);
    }
}
