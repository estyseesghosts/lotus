//! S15: an underscore-named binding that is longer than `_` is never read.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::visit::Visit;
use syn::{Item, Pat, TraitItem};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S15.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, _| match item {
            Item::Fn(function) => check_fn(
                &file.rel,
                &mut counts,
                &mut out,
                &function.sig.ident.to_string(),
                |visitor| visitor.visit_item_fn(function),
            ),
            Item::Impl(imp) => {
                let owner = source::impl_self_name(imp).unwrap_or_default();
                for method in source::impl_methods(imp) {
                    check_fn(
                        &file.rel,
                        &mut counts,
                        &mut out,
                        &format!("{owner}::{}", method.sig.ident),
                        |visitor| visitor.visit_impl_item_fn(method),
                    );
                }
            }
            Item::Trait(trait_item) => {
                for member in &trait_item.items {
                    if let TraitItem::Fn(function) = member {
                        if function.default.is_some() {
                            check_fn(
                                &file.rel,
                                &mut counts,
                                &mut out,
                                &format!("{}::{}", trait_item.ident, function.sig.ident),
                                |visitor| visitor.visit_trait_item_fn(function),
                            );
                        }
                    }
                }
            }
            _ => {}
        });
    }
    Ok(out)
}

fn check_fn(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    name: &str,
    run: impl FnOnce(&mut Underscore),
) {
    let mut visitor = Underscore {
        bindings: Vec::new(),
        uses: Vec::new(),
    };
    run(&mut visitor);
    for (used, line) in visitor.uses {
        if visitor
            .bindings
            .iter()
            .any(|(binding, bound)| binding == &used && *bound <= line)
        {
            let item = unique(counts, &format!("{name}::{used}"));
            out.push(Finding::new(
                "S15",
                file,
                line,
                item,
                1,
                format!("underscore binding {used} is read"),
            ));
        }
    }
}

struct Underscore {
    bindings: Vec<(String, usize)>,
    uses: Vec<(String, usize)>,
}

impl<'ast> Visit<'ast> for Underscore {
    fn visit_pat(&mut self, pattern: &Pat) {
        if let Pat::Ident(ident) = pattern {
            let name = ident.ident.to_string();
            if name.starts_with('_') && name.len() > 1 {
                self.bindings.push((name, ident.ident.span().start().line));
            }
        }
        syn::visit::visit_pat(self, pattern);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        if path.segments.len() == 1 {
            let name = path.segments[0].ident.to_string();
            if name.starts_with('_') && name.len() > 1 {
                self.uses
                    .push((name, path.segments[0].ident.span().start().line));
            }
        }
        syn::visit::visit_path(self, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_read_underscore_bindings() {
        let bad =
            TestContext::new(&[("crates/x/src/a.rs", "fn go(_value: u8) -> u8 { _value }\n")]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "reading _value is flagged"
        );
        let good = TestContext::new(&[("crates/x/src/a.rs", "fn go(_value: u8) -> u8 { 0 }\n")]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "an unread underscore binding passes"
        );
    }
}
