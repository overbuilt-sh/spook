//! Math functions in specified values: <https://drafts.csswg.org/css-values-4/#calc-serialize>

use crate::syntax::{Cursor, Token};
use crate::values::calc;

/// Simplifies every math function in a list of tokens. Functions that cannot
/// be simplified stay as they were.
pub fn simplify(tokens: &[Token], property: &str) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut cursor = Cursor::new(tokens);
    while let Some(token) = cursor.next() {
        let Token::Function(name) = token else {
            out.push(token.clone());
            continue;
        };
        let body = cursor.block(&Token::CloseParen);
        if calc::is_math_function(name) {
            match calc::simplify_function(name, body.tokens(), calc::property_hint(property)) {
                Some(tokens) => out.extend(tokens),
                None => {
                    out.push(token.clone());
                    out.extend(body.tokens().iter().cloned());
                    out.push(Token::CloseParen);
                }
            }
        } else {
            out.push(token.clone());
            out.extend(simplify(body.tokens(), property));
            out.push(Token::CloseParen);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cssom::write_tokens;
    use crate::syntax::tokenize;

    #[test]
    fn sums_are_worked_out() {
        let is = |from: &str, to: &str| assert_eq!(write_tokens(&simplify(&tokenize(from), "width")), to);
        is("calc(1px + 2em)", "calc(2em + 1px)");
        is("calc((12.5%*6 + 10in) / 4) 1px", "calc(18.75% + 240px) 1px");
        is("calc(2 + (7 - 5))", "calc(4)");
        is("calc(10px - 2 * (1em + 5px))", "calc(-2em + 0px)");
        is("calc(1px * sign(1em))", "calc(1px * sign(1em))");
        is("min(calc(1px + 1px), 2px)", "calc(2px)");
        is("calc(1 + 1px)", "calc(1 + 1px)");
        is("rotate(acos(0.5))", "rotate(calc(60deg))");
    }
}
