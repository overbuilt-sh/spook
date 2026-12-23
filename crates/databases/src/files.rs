//! Names of files for storage keys, which have characters that file names
//! should not.

/// The name of the file for a storage key, unless that would be too long.
pub fn file_name(key: &str) -> Option<String> {
    let mut name = String::new();
    for byte in key.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' => name.push(byte.into()),
            byte => name += &format!("%{byte:02x}"),
        }
    }
    (name.len() <= 250).then_some(name)
}

/// The storage key that a file is for, if it is one of these.
pub fn key_of(name: &str) -> Option<String> {
    let mut parts = name.split('%');
    let mut key = parts.next()?.to_owned();
    for part in parts {
        key.push(u8::from_str_radix(part.get(..2)?, 16).ok()?.into());
        key += &part[2..];
    }
    (file_name(&key)? == name).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stand_for_keys() {
        let key = "https://a-b.example:8443 https://c.example";
        let name = file_name(key).unwrap();
        assert_eq!(name, "https%3a%2f%2fa-b.example%3a8443%20https%3a%2f%2fc.example");
        assert_eq!(key_of(&name).as_deref(), Some(key));
        assert_eq!((key_of("~a"), key_of("a.damaged%"), file_name(&"a".repeat(251))), (None, None, None));
    }
}
