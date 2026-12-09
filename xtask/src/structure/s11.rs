//! S11: no `let _ = expr;` in production code, and `.ok()` only on the
//! GPUI weak-handle `update`/`read_with` calls (Appendix B).

use std::collections::BTreeMap;

use anyhow::Result;
use syn::visit::Visit;
use syn::{Expr, Item, Pat, Stmt};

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
    let mut visitor = Discards::default();
    visitor.visit_block(block);
    for hit in visitor.hits {
        let item = unique(counts, &format!("{name}@{}", hit.item));
        out.push(Finding::new("S11", file, hit.line, item, 1, hit.message));
    }
}

struct Hit {
    line: usize,
    item: &'static str,
    message: &'static str,
}

#[derive(Default)]
struct Discards {
    hits: Vec<Hit>,
}

/// A statement `<expr>.ok();` is allowed only when the receiver is a GPUI
/// weak-handle `update` or `read_with` call, where the only error is "the
/// entity is gone".
fn allowed_ok(receiver: &Expr) -> bool {
    matches!(receiver, Expr::MethodCall(call) if call.method == "update" || call.method == "read_with")
}

impl<'ast> Visit<'ast> for Discards {
    fn visit_stmt(&mut self, statement: &Stmt) {
        use syn::spanned::Spanned;
        if let Stmt::Local(local) = statement {
            if matches!(local.pat, Pat::Wild(_)) {
                self.hits.push(Hit {
                    line: local.pat.span().start().line,
                    item: "let-underscore",
                    message: "let _ discards a value",
                });
            }
        }
        if let Stmt::Expr(Expr::MethodCall(call), _) = statement {
            if call.method == "ok" && !allowed_ok(&call.receiver) {
                self.hits.push(Hit {
                    line: call.method.span().start().line,
                    item: "ok-discard",
                    message: ".ok() discards a Result that is not a weak-handle call",
                });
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

    #[test]
    fn allows_ok_only_on_weak_handle_calls() {
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go(handle: gpui::WeakEntity<T>) { handle.update(|_, _| {}).ok(); handle.read_with(|_, _| 1).ok(); }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "weak-handle update and read_with may discard the gone-entity error"
        );
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go(mut sidecar: Sidecar) { sidecar.begin().ok(); }\n",
        )]);
        let findings = check(&bad.context()).unwrap();
        assert_eq!(findings.len(), 1, "any other .ok() discard is flagged");
        assert_eq!(findings[0].rule, "S11", "the finding names S11");
    }
}
