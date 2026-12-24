#[derive(Clone, Copy)]
pub(super) struct Token<'a> {
    pub text: &'a str,
    pub line: usize,
}

pub(super) fn tokens(mut s: &str) -> Result<Vec<Token<'_>>, String> {
    if s.len() > 256 * 1024 || !s.is_ascii() {
        return Err("ERROR: 0:1: shader too long or non-ASCII".into());
    }
    let mut line = 1;
    let mut out = Vec::new();
    let mut version = false;
    while !s.is_empty() {
        let error = |msg: &str| format!("ERROR: 0:{line}: {msg}");
        if out.len() >= 32768 {
            return Err(error("too many tokens"));
        }
        let b = s.as_bytes()[0];
        if b.is_ascii_whitespace() {
            line += usize::from(b == b'\n' || b == b'\r' && !s.starts_with("\r\n"));
            s = &s[1..];
            continue;
        }
        if s.starts_with("//") {
            s = &s[s.find(['\r', '\n']).unwrap_or(s.len())..];
            continue;
        }
        if s.starts_with("/*") {
            let end = s[2..].find("*/").ok_or_else(|| error("unclosed comment"))? + 4;
            line += s[..end].matches('\n').count();
            s = &s[end..];
            continue;
        }
        if b == b'#' {
            let end = s.find(['\r', '\n']).unwrap_or(s.len());
            if !version && out.is_empty() && s[1..end].split_ascii_whitespace().eq(["version", "100"]) {
                version = true;
                s = &s[end..];
                continue;
            }
            return Err(error("unsupported directive"));
        }
        let n = if b.is_ascii_alphabetic() || b == b'_' {
            let n = s.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count();
            if n > 256 {
                return Err(error("identifier too long"));
            }
            n
        } else if b.is_ascii_digit() || b == b'.' && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
            let mut n = s.bytes().take_while(u8::is_ascii_digit).count();
            if s[n..].starts_with('.') {
                n += 1;
                n += s[n..].bytes().take_while(u8::is_ascii_digit).count();
            }
            if s[n..].starts_with(['E', 'e']) {
                n += 1;
                if s[n..].starts_with(['+', '-']) {
                    n += 1;
                }
                n += s[n..].bytes().take_while(u8::is_ascii_digit).count();
            }
            n
        } else if ["==", "!=", "<=", ">=", "&&", "||", "^^", "++", "--", "+=", "-=", "*=", "/="]
            .iter()
            .any(|op| s.starts_with(op))
        {
            2
        } else {
            1
        };
        out.push(Token { text: &s[..n], line });
        s = &s[n..];
    }
    out.push(Token { text: "", line });
    Ok(out)
}
