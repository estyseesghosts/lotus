//! S13: key-handling APIs only in the files listed in `[keyboard_allowlist]`.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Expr, Item};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

const METHODS: &[&str] = &[
    "on_key_down",
    "on_key_up",
    "intercept_keystrokes",
    "bind_keys",
];

/// Check S13.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        if context
            .config
            .keyboard_allowlist
            .files
            .iter()
            .any(|allowed| allowed == &file.rel)
        {
            continue;
        }
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, is_test| {
            if is_test {
                return;
            }
            match item {
                Item::Fn(function) => {
                    visit_block(&file.rel, &mut counts, &mut out, &function.block)
                }
                Item::Impl(imp) => {
                    for method in source::impl_methods(imp) {
                        visit_block(&file.rel, &mut counts, &mut out, &method.block);
                    }
                }
                Item::Macro(mac) if mac.mac.path.is_ident("actions") => {
                    record(
                        &file.rel,
                        &mut counts,
                        &mut out,
                        mac.mac.span().start().line,
                        "actions!",
                    );
                }
                _ => {}
            }
        });
    }
    Ok(out)
}

fn visit_block(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    block: &syn::Block,
) {
    let mut visitor = KeyApis { file, counts, out };
    visitor.visit_block(block);
}

fn record(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    line: usize,
    api: &str,
) {
    let item = unique(counts, api);
    out.push(Finding::new(
        "S13",
        file,
        line,
        item,
        1,
        format!("{api} outside the keyboard allowlist"),
    ));
}

struct KeyApis<'a> {
    file: &'a str,
    counts: &'a mut BTreeMap<String, usize>,
    out: &'a mut Vec<Finding>,
}

impl<'ast> Visit<'ast> for KeyApis<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::MethodCall(call) => {
                let name = call.method.to_string();
                if METHODS.contains(&name.as_str()) {
                    record(
                        self.file,
                        self.counts,
                        self.out,
                        call.method.span().start().line,
                        &name,
                    );
                }
            }
            Expr::Call(call) => {
                if let Expr::Path(path) = &*call.func {
                    let segments = &path.path.segments;
                    if segments.len() >= 2
                        && segments[segments.len() - 2].ident == "KeyBinding"
                        && matches!(
                            segments[segments.len() - 1].ident.to_string().as_str(),
                            "new" | "load"
                        )
                    {
                        let api = format!("KeyBinding::{}", segments[segments.len() - 1].ident);
                        record(
                            self.file,
                            self.counts,
                            self.out,
                            call.func.span().start().line,
                            &api,
                        );
                    }
                }
            }
            Expr::Macro(mac) if mac.mac.path.is_ident("actions") => {
                record(
                    self.file,
                    self.counts,
                    self.out,
                    mac.mac.span().start().line,
                    "actions!",
                );
            }
            _ => {}
        }
        syn::visit::visit_expr(self, expr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_key_apis_outside_the_allowlist() {
        let mut bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go(el: Element) { el.on_key_down(|_, _, _| {}); }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "on_key_down outside the allowlist is flagged"
        );
        bad.config
            .keyboard_allowlist
            .files
            .push("crates/x/src/a.rs".to_string());
        assert!(
            check(&bad.context()).unwrap().is_empty(),
            "an allowlisted file passes"
        );
        let good = TestContext::new(&[("crates/x/src/a.rs", "fn go() {}\n")]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a file without key APIs passes"
        );
    }
}
