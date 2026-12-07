//! S12: never reach inside a poisoned mutex, and never publish
//! configuration through `std::env::set_var`: a process-global variable
//! used as a parameter hides the real dependency graph (E1 removed the
//! last legitimate use; `LOTUS_DESKTOP_PREFERENCES` is read in `main`
//! and passed down explicitly).

use std::collections::BTreeMap;

use anyhow::Result;
use syn::visit::Visit;
use syn::{Expr, Item};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S12.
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
    let mut visitor = PoisonRecovery {
        hits: Vec::new(),
        set_vars: Vec::new(),
    };
    visitor.visit_block(block);
    for line in visitor.hits {
        let item = unique(counts, &format!("{name}@poison"));
        out.push(Finding::new(
            "S12",
            file,
            line,
            item,
            1,
            "recovers from a poisoned lock",
        ));
    }
    for line in visitor.set_vars {
        let item = unique(counts, &format!("{name}@set-var"));
        out.push(Finding::new(
            "S12",
            file,
            line,
            item,
            1,
            "publishes configuration through std::env::set_var; pass it explicitly",
        ));
    }
}

struct PoisonRecovery {
    hits: Vec<usize>,
    set_vars: Vec<usize>,
}

impl<'ast> Visit<'ast> for PoisonRecovery {
    fn visit_expr(&mut self, expr: &Expr) {
        use syn::spanned::Spanned;
        if let Expr::Call(call) = expr {
            let last = match &*call.func {
                Expr::Path(path) => path.path.segments.last(),
                _ => None,
            };
            if last.is_some_and(|segment| segment.ident == "set_var") {
                self.set_vars.push(call.func.span().start().line);
            }
        }
        match expr {
            Expr::Path(path) => {
                let segments = &path.path.segments;
                if segments.len() >= 2
                    && segments[segments.len() - 2].ident == "PoisonError"
                    && segments[segments.len() - 1].ident == "into_inner"
                {
                    self.hits.push(expr.span().start().line);
                }
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "unwrap_or_else" | "unwrap_or" | "unwrap_or_default"
                ) && contains_lock(&call.receiver)
                    && call.args.iter().any(closure_recovers) =>
            {
                self.hits.push(call.method.span().start().line);
            }
            _ => {}
        }
        syn::visit::visit_expr(self, expr);
    }
}

fn contains_lock(expr: &Expr) -> bool {
    match expr {
        Expr::MethodCall(call) => {
            matches!(call.method.to_string().as_str(), "lock" | "read" | "write")
                || contains_lock(&call.receiver)
        }
        Expr::Paren(paren) => contains_lock(&paren.expr),
        Expr::Try(try_expr) => contains_lock(&try_expr.expr),
        Expr::Call(call) => call.args.iter().any(contains_lock),
        _ => false,
    }
}

fn closure_recovers(expr: &Expr) -> bool {
    let Expr::Closure(closure) = expr else {
        return false;
    };
    let mut visitor = IntoInner { found: false };
    visitor.visit_expr(&closure.body);
    visitor.found
}

struct IntoInner {
    found: bool,
}

impl<'ast> Visit<'ast> for IntoInner {
    fn visit_expr(&mut self, expr: &Expr) {
        if let Expr::MethodCall(call) = expr {
            if call.method == "into_inner" {
                self.found = true;
            }
        }
        syn::visit::visit_expr(self, expr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_poison_recovery_but_not_a_plain_lock() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go(m: &std::sync::Mutex<u8>) { let _v = *m.lock().unwrap_or_else(|e| e.into_inner()); }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "recovering a poisoned lock is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go(m: &std::sync::Mutex<u8>) { let _v = *m.lock().expect(\"not poisoned\"); }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "expect on a lock passes"
        );
    }

    #[test]
    fn flags_set_var_but_not_var_reads() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() { std::env::set_var(\"X\", \"1\"); }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "set_var is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() -> Option<std::ffi::OsString> { std::env::var_os(\"X\") }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "reading the environment passes"
        );
    }
}
