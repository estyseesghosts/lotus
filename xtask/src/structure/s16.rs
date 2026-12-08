//! S16: no private forwarding function that only re-passes its parameters.
//! The binary entry point is exempt: `main` must live in `main.rs`, so a
//! one-line delegation to the crate's `run` is the sanctioned shape there.

use anyhow::Result;
use syn::{Expr, FnArg, Item, Pat, Stmt, Visibility};

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S16.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test {
                return;
            }
            match item {
                Item::Fn(function) => check_fn(
                    &file.rel,
                    &function.sig.ident.to_string(),
                    &function.sig,
                    &function.vis,
                    &function.block,
                    &mut out,
                ),
                Item::Impl(imp) => {
                    for method in source::impl_methods(imp) {
                        check_fn(
                            &file.rel,
                            &method.sig.ident.to_string(),
                            &method.sig,
                            &method.vis,
                            &method.block,
                            &mut out,
                        );
                    }
                }
                _ => {}
            }
        });
    }
    Ok(out)
}

fn check_fn(
    file: &str,
    name: &str,
    signature: &syn::Signature,
    visibility: &Visibility,
    block: &syn::Block,
    out: &mut Vec<Finding>,
) {
    if !matches!(visibility, Visibility::Inherited) {
        return;
    }
    if name == "main" && file.rsplit('/').next() == Some("main.rs") {
        return;
    }
    let Some(params) = signature
        .inputs
        .iter()
        .map(param_name)
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    if block.stmts.len() != 1 {
        return;
    }
    let Stmt::Expr(expr, _) = &block.stmts[0] else {
        return;
    };
    let forwards = match expr {
        Expr::Call(call) => {
            let args = call.args.iter().collect::<Vec<_>>();
            matches!(&*call.func, Expr::Path(_)) && args_match(&args, &params)
        }
        Expr::MethodCall(call) => {
            let args = call.args.iter().collect::<Vec<_>>();
            matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident("self"))
                && args_match(&args, &params)
        }
        _ => false,
    };
    if forwards {
        out.push(Finding::new(
            "S16",
            file,
            signature.ident.span().start().line,
            name,
            1,
            format!("{name} only forwards its parameters"),
        ));
    }
}

fn param_name(argument: &FnArg) -> Option<String> {
    match argument {
        FnArg::Typed(typed) => match &*typed.pat {
            Pat::Ident(ident)
                if ident.subpat.is_none()
                    && ident.by_ref.is_none()
                    && ident.mutability.is_none() =>
            {
                Some(ident.ident.to_string())
            }
            _ => None,
        },
        FnArg::Receiver(_) => None,
    }
}

fn args_match(args: &[&Expr], params: &[String]) -> bool {
    args.len() == params.len()
        && args.iter().zip(params).all(|(argument, param)| {
            matches!(argument, Expr::Path(path)
                if path.path.get_ident().is_some_and(|ident| ident == param))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_pure_forwarders() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn inner(a: u8, b: u8) -> u8 { a + b }\nfn forward(a: u8, b: u8) -> u8 { inner(a, b) }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a pass-through wrapper is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn inner(a: u8, b: u8) -> u8 { a + b }\nfn forward(a: u8) -> u8 { inner(a, 2) }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a call that changes an argument passes"
        );
        let entry =
            TestContext::new(&[("crates/x/src/main.rs", "fn run() {}\nfn main() { run() }\n")]);
        assert!(
            check(&entry.context()).unwrap().is_empty(),
            "a delegating binary entry point passes"
        );
        let not_entry =
            TestContext::new(&[("crates/x/src/a.rs", "fn run() {}\nfn main() { run() }\n")]);
        assert_eq!(
            check(&not_entry.context()).unwrap().len(),
            1,
            "a zero-argument forwarder outside main.rs is flagged"
        );
    }
}
