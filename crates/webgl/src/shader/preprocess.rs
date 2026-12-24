use super::lex::Token;
use std::collections::BTreeMap;

struct Macro<'a> {
    args: Option<Vec<&'a str>>,
    body: Vec<Token<'a>>,
}
type Macros<'a> = BTreeMap<&'a str, Macro<'a>>;

fn substitute<'a>(
    tokens: &[Token<'a>],
    defs: &Macros<'a>,
    depth: usize,
    fuel: &mut usize,
    line: usize,
    out: &mut Vec<Token<'a>>,
) -> Result<(), String> {
    let err = || format!("ERROR: 0:{line}: invalid or excessive macro expansion");
    if depth >= 24 {
        return Err(err());
    }
    let mut i = 0;
    while i < tokens.len() {
        *fuel = fuel.checked_sub(1).ok_or_else(err)?;
        let t = tokens[i];
        i += 1;
        let Some(def) = defs.get(t.text) else {
            out.push(Token { line, ..t });
            continue;
        };
        if let Some(params) = &def.args {
            if tokens.get(i).map(|t| t.text) != Some("(") {
                out.push(Token { line, ..t });
                continue;
            }
            i += 1;
            let mut args = vec![];
            let mut start = i;
            let mut nesting = 0;
            loop {
                let token = tokens.get(i).ok_or_else(err)?.text;
                match token {
                    "(" => nesting += 1,
                    ")" | "," if nesting == 0 => {
                        if !params.is_empty() || i != start {
                            args.push(&tokens[start..i]);
                        }
                        start = i + 1;
                        if token == ")" {
                            i += 1;
                            break;
                        }
                    }
                    ")" => nesting -= 1,
                    _ => {}
                }
                i += 1;
            }
            if args.len() != params.len() {
                return Err(err());
            }
            let mut body = vec![];
            for t in &def.body {
                let part =
                    params.iter().position(|&p| p == t.text).map_or(std::slice::from_ref(t), |j| args[j]);
                *fuel = fuel.checked_sub(part.len().max(1)).ok_or_else(err)?;
                body.extend_from_slice(part);
            }
            substitute(&body, defs, depth + 1, fuel, line, out)?;
        } else {
            substitute(&def.body, defs, depth + 1, fuel, line, out)?;
        }
    }
    Ok(())
}

pub(super) fn expand<'a>(tokens: &[Token<'a>]) -> Result<Vec<Token<'a>>, String> {
    let mut out = Vec::new();
    let mut defs = Macros::new();
    for (name, text) in [("GL_ES", "1"), ("GL_FRAGMENT_PRECISION_HIGH", "1"), ("__VERSION__", "100")] {
        defs.insert(name, Macro { args: None, body: vec![Token { text, line: 1 }] });
    }
    let mut stack = vec![];
    let mut active = true;
    let mut fuel = 65536;
    for (i, row) in tokens.chunk_by(|a, b| a.line == b.line).enumerate() {
        let line = row[0].line;
        let error = || format!("ERROR: 0:{line}: invalid preprocessor directive");
        if row[0].text != "#" {
            if active {
                substitute(row, &defs, 0, &mut fuel, line, &mut out)?;
            }
            continue;
        }
        let words: Vec<_> = row[1..].iter().map(|t| t.text).collect();
        match words.as_slice() {
            [] => {}
            ["version", "100"] if i == 0 => {}
            ["ifdef", name] | ["ifndef", name] => {
                let enabled = defs.contains_key(name) == (words[0] == "ifdef");
                stack.push((active, enabled, false));
                active &= enabled;
            }
            ["if", ..] | ["elif", ..] => {
                let (parent, taken) = if words[0] == "elif" {
                    let Some((parent, taken, false)) = stack.pop() else {
                        return Err(error());
                    };
                    (parent, taken)
                } else {
                    (active, false)
                };
                let yes = if !parent || taken {
                    false
                } else {
                    match &words[1..] {
                        ["defined", "(", name, ")"] | ["defined", name] => defs.contains_key(name),
                        ["!", "defined", "(", name, ")"] | ["!", "defined", name] => !defs.contains_key(name),
                        _ => {
                            let mut expr = vec![];
                            substitute(&row[2..], &defs, 0, &mut fuel, line, &mut expr)?;
                            let int = |t: &Token| t.text.parse::<i32>().map_err(|_| error());
                            match expr.as_slice() {
                                [n] => int(n)? != 0,
                                [a, op, b] => {
                                    let (a, b) = (int(a)?, int(b)?);
                                    match op.text {
                                        "==" => a == b,
                                        "!=" => a != b,
                                        "<" => a < b,
                                        ">" => a > b,
                                        "<=" => a <= b,
                                        ">=" => a >= b,
                                        _ => return Err(error()),
                                    }
                                }
                                _ => return Err(error()),
                            }
                        }
                    }
                };
                stack.push((parent, taken || yes, false));
                active = yes;
            }
            ["else"] => {
                let Some((parent, taken, false)) = stack.pop() else {
                    return Err(error());
                };
                stack.push((parent, true, true));
                active = parent && !taken;
            }
            ["endif"] => active = stack.pop().ok_or_else(error)?.0,
            _ if !active => {}
            ["define", name, ..] if !name.starts_with("GL_") && !name.contains("__") => {
                let mut start = 3;
                let args = if row.get(start).is_some_and(|t| {
                    t.text == "(" && row[2].text.as_ptr().wrapping_add(name.len()) == t.text.as_ptr()
                }) {
                    start += 1;
                    let mut args = vec![];
                    while row.get(start).ok_or_else(error)?.text != ")" {
                        if args.len() >= 16 {
                            return Err(error());
                        }
                        if !args.is_empty() {
                            if row[start].text != "," {
                                return Err(error());
                            }
                            start += 1;
                        }
                        args.push(row.get(start).ok_or_else(error)?.text);
                        start += 1;
                    }
                    start += 1;
                    Some(args)
                } else {
                    None
                };
                defs.insert(name, Macro { args, body: row[start..].to_vec() });
            }
            ["undef", name] if !name.starts_with("GL_") && !name.contains("__") => {
                defs.remove(name);
            }
            ["pragma", ..] => {}
            _ => return Err(error()),
        }
    }
    if !stack.is_empty() {
        return Err("ERROR: 0:1: unterminated conditional".into());
    }
    Ok(out)
}
