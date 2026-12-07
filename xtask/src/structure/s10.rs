//! S10: no bare block statements in production code.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::visit::Visit;
use syn::{Expr, Item, Stmt};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S10.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, is_test| {
            if is_test {
                return;
            }
            match item {
                Item::Fn(function) => check_body(
                    &file.rel,
                    &mut counts,
                    &mut out,
                    &function.sig.ident.to_string(),
                    &function.block,
                ),
                Item::Impl(imp) => {
                    let owner = source::impl_self_name(imp).unwrap_or_default();
                    for method in source::impl_methods(imp) {
                        check_body(
                            &file.rel,
                            &mut counts,
                            &mut out,
                            &format!("{owner}::{}", method.sig.ident),
                            &method.block,
                        );
                    }
                }
                _ => {}
            }
        });
    }
    Ok(out)
}

fn check_body(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    name: &str,
    block: &syn::Block,
) {
    let mut visitor = BareBlocks { hits: Vec::new() };
    visitor.visit_block(block);
    for line in visitor.hits {
        let item = unique(counts, &format!("{name}@bare-block"));
        out.push(Finding::new(
            "S10",
            file,
            line,
            item,
            1,
            "bare block statement",
        ));
    }
}

struct BareBlocks {
    hits: Vec<usize>,
}

impl<'ast> Visit<'ast> for BareBlocks {
    fn visit_stmt(&mut self, statement: &Stmt) {
        if let Stmt::Expr(Expr::Block(block), _) = statement {
            if block.label.is_none() {
                self.hits
                    .push(block.block.brace_token.span.join().start().line);
            }
        }
        syn::visit::visit_stmt(self, statement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_bare_blocks_but_not_scoped_expressions() {
        let bad = TestContext::new(&[("crates/x/src/a.rs", "fn go() { { let x = 1; } }\n")]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a bare block is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() { let x = { 1 }; unsafe { let y = 2; } if true { let z = 3; } }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "let, unsafe and if blocks pass"
        );
    }
}
