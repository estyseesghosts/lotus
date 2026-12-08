//! The restricted expression grammar: lexer, AST and parser.

use std::io;

/// A restricted expression: names, `.member`, `->member`, `[index]`, unary `*` and `&`,
/// and parentheses. No arithmetic, calls, casts or assignment, so nothing executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    Name(String),
    Member(Box<Expr>, String),
    Arrow(Box<Expr>, String),
    Index(Box<Expr>, u64),
    Deref(Box<Expr>),
    AddressOf(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Token {
    Name(String),
    Number(u64),
    Punct(&'static str),
}

pub(crate) fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (bytes[i] == b':' && bytes.get(i + 1) == Some(&b':')))
            {
                i += if bytes[i] == b':' { 2 } else { 1 };
            }
            out.push(Token::Name(text[start..i].to_string()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let literal = &text[start..i];
            let number = match literal
                .strip_prefix("0x")
                .or_else(|| literal.strip_prefix("0X"))
            {
                Some(hex) => u64::from_str_radix(hex, 16),
                None => literal.parse(),
            }
            .map_err(|_| format!("invalid number {literal}"))?;
            out.push(Token::Number(number));
        } else {
            let punct = ["->", ".", "[", "]", "*", "&", "(", ")"]
                .into_iter()
                .find(|p| text[i..].starts_with(p))
                .ok_or_else(|| format!("unexpected {:?} at {i}", c as char))?;
            out.push(Token::Punct(punct));
            i += punct.len();
        }
    }
    Ok(out)
}

/// Parse a restricted expression (grammar on [`Expr`]).
pub fn parse_expression(text: &str) -> Result<Expr, String> {
    struct Parser {
        tokens: Vec<Token>,
        at: usize,
        depth: usize,
    }
    impl Parser {
        fn peek(&self) -> Option<&Token> {
            self.tokens.get(self.at)
        }
        fn eat(&mut self, punct: &str) -> bool {
            if matches!(self.peek(), Some(Token::Punct(p)) if *p == punct) {
                self.at += 1;
                true
            } else {
                false
            }
        }
        fn name(&mut self) -> Result<String, String> {
            match self.tokens.get(self.at) {
                Some(Token::Name(name)) => {
                    self.at += 1;
                    Ok(name.clone())
                }
                _ => Err("expected a name".into()),
            }
        }
        fn unary(&mut self) -> Result<Expr, String> {
            self.depth += 1;
            if self.depth > 64 {
                return Err("expression nests too deeply".into());
            }
            let expr = if self.eat("*") {
                Expr::Deref(Box::new(self.unary()?))
            } else if self.eat("&") {
                Expr::AddressOf(Box::new(self.unary()?))
            } else {
                self.postfix()?
            };
            self.depth -= 1;
            Ok(expr)
        }
        fn postfix(&mut self) -> Result<Expr, String> {
            let mut expr = if self.eat("(") {
                let inner = self.unary()?;
                if !self.eat(")") {
                    return Err("expected )".into());
                }
                inner
            } else {
                Expr::Name(self.name()?)
            };
            loop {
                if self.eat(".") {
                    expr = Expr::Member(Box::new(expr), self.name()?);
                } else if self.eat("->") {
                    expr = Expr::Arrow(Box::new(expr), self.name()?);
                } else if self.eat("[") {
                    let Some(Token::Number(index)) = self.tokens.get(self.at).cloned() else {
                        return Err("an index must be a non-negative integer literal".into());
                    };
                    self.at += 1;
                    if !self.eat("]") {
                        return Err("expected ]".into());
                    }
                    expr = Expr::Index(Box::new(expr), index);
                } else {
                    return Ok(expr);
                }
            }
        }
    }
    if text.len() > 256 {
        return Err("expression exceeds 256 bytes".into());
    }
    let mut parser = Parser {
        tokens: tokens(text)?,
        at: 0,
        depth: 0,
    };
    let expr = parser.unary()?;
    if parser.at != parser.tokens.len() {
        return Err(format!("unexpected input after token {}", parser.at));
    }
    Ok(expr)
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_parse_only_the_restricted_grammar() {
        assert_eq!(
            parse_expression("r->path[2].y").unwrap(),
            Expr::Member(
                Box::new(Expr::Index(
                    Box::new(Expr::Arrow(Box::new(Expr::Name("r".into())), "path".into())),
                    2
                )),
                "y".into()
            )
        );
        assert_eq!(
            parse_expression("*&(ns::value)").unwrap(),
            Expr::Deref(Box::new(Expr::AddressOf(Box::new(Expr::Name(
                "ns::value".into()
            )))))
        );
        assert_eq!(
            parse_expression("a[0x10]").unwrap(),
            Expr::Index(Box::new(Expr::Name("a".into())), 16)
        );
        for rejected in [
            "a + 1", "f()", "a = 1", "(int)a", "a[-1]", "a[b]", "", "a.", "**",
        ] {
            assert!(parse_expression(rejected).is_err(), "{rejected}");
        }
        assert!(parse_expression(&"*".repeat(100).to_string().replace("**", "* *")).is_err());
    }
}
