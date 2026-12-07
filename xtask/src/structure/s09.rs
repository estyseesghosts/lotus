//! S09: no `#[cfg(test)]` or `cfg!(test)` inside a production function body.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Attribute, Item, Meta, TraitItem};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S09.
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
                Item::Trait(item) => {
                    for member in &item.items {
                        if let TraitItem::Fn(function) = member {
                            if let Some(block) = &function.default {
                                check_body(
                                    &file.rel,
                                    &mut counts,
                                    &mut out,
                                    &format!("{}::{}", item.ident, function.sig.ident),
                                    block,
                                );
                            }
                        }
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
    let mut visitor = CfgTest { hits: Vec::new() };
    visitor.visit_block(block);
    for line in visitor.hits {
        let item = unique(counts, &format!("{name}@cfg-test"));
        out.push(Finding::new(
            "S09",
            file,
            line,
            item,
            1,
            "cfg(test) inside a production function body",
        ));
    }
}

struct CfgTest {
    hits: Vec<usize>,
}

impl<'ast> Visit<'ast> for CfgTest {
    fn visit_attribute(&mut self, attr: &Attribute) {
        if attr.path().is_ident("cfg") {
            if let Ok(meta) = attr.parse_args::<Meta>() {
                if source::meta_has_test(&meta) {
                    self.hits.push(attr.span().start().line);
                }
            }
        }
        syn::visit::visit_attribute(self, attr);
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        if mac.path.is_ident("cfg") {
            if let Ok(meta) = syn::parse2::<Meta>(mac.tokens.clone()) {
                if source::meta_has_test(&meta) {
                    self.hits.push(mac.span().start().line);
                }
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_test_configuration_inside_a_production_body() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() { if cfg!(test) { return; } }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "cfg!(test) in a production body is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "fn go() { if cfg!(unix) { return; } }\n#[cfg(test)] fn only_test() {}\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a test-only function and cfg(unix) pass"
        );
    }
}
