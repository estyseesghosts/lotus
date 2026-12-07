//! S18: lowercase hex literals and escaped invisible characters.

use anyhow::Result;
use syn::visit::Visit;
use syn::{Item, Lit};

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S18.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let mut visitor = Literals {
            text: &file.text,
            hex: Vec::new(),
            invisible: Vec::new(),
        };
        source::walk_items(&file.syntax.items, false, &mut |item, _| {
            if !matches!(item, Item::Mod(_)) {
                visitor.visit_item(item);
            }
        });
        emit(
            &file.rel,
            "hex",
            &visitor.hex,
            "hex literal uses uppercase digits",
            &mut out,
        );
        emit(
            &file.rel,
            "invisible",
            &visitor.invisible,
            "literal contains a raw invisible character",
            &mut out,
        );
    }
    Ok(out)
}

fn emit(file: &str, item: &str, lines: &[usize], message: &str, out: &mut Vec<Finding>) {
    if let Some(first) = lines.first() {
        out.push(Finding::new(
            "S18",
            file,
            *first,
            item,
            lines.len() as u64,
            message,
        ));
    }
}

struct Literals<'a> {
    text: &'a str,
    hex: Vec<usize>,
    invisible: Vec<usize>,
}

impl Literals<'_> {
    fn source(&self, span: proc_macro2::Span) -> &str {
        self.text.get(span.byte_range()).unwrap_or("")
    }

    fn check_invisible(&mut self, span: proc_macro2::Span) {
        if self.source(span).chars().any(forbidden) {
            self.invisible.push(span.start().line);
        }
    }
}

fn forbidden(character: char) -> bool {
    matches!(
        character as u32,
        0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x2064 | 0xFEFF
    )
}

impl<'ast> Visit<'ast> for Literals<'_> {
    fn visit_lit(&mut self, literal: &Lit) {
        match literal {
            Lit::Int(value) => {
                let text = self.source(value.span());
                if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                    if digits
                        .chars()
                        .take_while(|character| character.is_ascii_hexdigit())
                        .any(|character| matches!(character, 'A'..='F'))
                    {
                        self.hex.push(value.span().start().line);
                    }
                }
            }
            Lit::Str(value) => self.check_invisible(value.span()),
            Lit::Char(value) => self.check_invisible(value.span()),
            Lit::ByteStr(value) => self.check_invisible(value.span()),
            Lit::Byte(value) => self.check_invisible(value.span()),
            Lit::CStr(value) => self.check_invisible(value.span()),
            _ => {}
        }
        syn::visit::visit_lit(self, literal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_uppercase_hex_and_raw_invisible_characters() {
        let bad = "const A: u32 = 0xAB;\nconst B: &str = \"a\u{200b}b\";\n";
        let bad = TestContext::new(&[("crates/x/src/a.rs", bad)]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            2,
            "uppercase hex and a raw invisible char are flagged"
        );
        let good = "const A: u32 = 0xab;\nconst B: &str = \"a\\u{200b}b\";\n";
        let good = TestContext::new(&[("crates/x/src/a.rs", good)]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "lowercase hex and an escape pass"
        );
    }
}
