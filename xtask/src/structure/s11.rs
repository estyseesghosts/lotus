//! S11: no `let _ = expr;` in production code.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::visit::Visit;
use syn::{Item, Pat, Stmt};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S11.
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
    let mut visitor = LetUnderscore { hits: Vec::new() };
    visitor.visit_block(block);
    for line in visitor.hits {
        let item = unique(counts, &format!("{name}@let-underscore"));
        out.push(Finding::new(
            "S11",
            file,
            line,
            item,
            1,
            "let _ discards a value",
        ));
    }
}

struct LetUnderscore {
    hits: Vec<usize>,
}

impl<'ast> Visit<'ast> for LetUnderscore {
    fn visit_stmt(&mut self, statement: &Stmt) {
        if let Stmt::Local(local) = statement {
            if matches!(local.pat, Pat::Wild(_)) {
                use syn::spanned::Spanned;
                self.hits.push(local.pat.span().start().line);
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
    fn flags_discarded_values_in_production_only() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() -> Result<(), ()> { let _ = Ok(()); Ok(()) }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "let _ in production is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() -> Result<(), ()> { let value = Ok(()); value }\n#[cfg(test)] fn t() { let _ = Ok::<(), ()>(()); }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a named binding and a test-only discard pass"
        );
    }
}
