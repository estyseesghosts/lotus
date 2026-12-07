//! S07: one module per `use`; no `::` inside a use group.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Item, UseTree};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S07.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, _| match item {
            Item::Use(item) => check_tree(
                &file.rel,
                &mut counts,
                &mut out,
                &item.tree,
                item.span().start().line,
            ),
            Item::Fn(function) => {
                let mut visitor = GroupPaths {
                    file: &file.rel,
                    counts: &mut counts,
                    out: &mut out,
                };
                visitor.visit_block(&function.block);
            }
            Item::Impl(imp) => {
                for method in source::impl_methods(imp) {
                    let mut visitor = GroupPaths {
                        file: &file.rel,
                        counts: &mut counts,
                        out: &mut out,
                    };
                    visitor.visit_block(&method.block);
                }
            }
            _ => {}
        });
    }
    Ok(out)
}

fn check_tree(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    tree: &UseTree,
    line: usize,
) {
    if !source::group_contains_path(tree) {
        return;
    }
    let rendered = source::use_paths(tree).join(", ");
    let item = unique(counts, &rendered);
    out.push(Finding::new(
        "S07",
        file,
        line,
        item,
        1,
        format!("use group mixes modules and items: {rendered}"),
    ));
}

struct GroupPaths<'a> {
    file: &'a str,
    counts: &'a mut BTreeMap<String, usize>,
    out: &'a mut Vec<Finding>,
}

impl<'ast> Visit<'ast> for GroupPaths<'_> {
    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        check_tree(
            self.file,
            self.counts,
            self.out,
            &item.tree,
            item.span().start().line,
        );
        syn::visit::visit_item_use(self, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_module_paths_inside_use_groups() {
        let bad = TestContext::new(&[("crates/x/src/a.rs", "use std::{fmt::Debug, io};\n")]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a module path inside braces is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "use std::fmt::Debug;\nuse std::io;\nuse std::{fmt, io};\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "separate module and item uses pass"
        );
    }
}
