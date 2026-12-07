//! S06: no glob imports, except the two exceptions the style guide allows.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Item, UseTree};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S06.
pub fn check(context: &Context) -> Result<Vec<Finding>> {
    let enums = enums_by_package(context);
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let package = package_key(&file.rel);
        let package_enums = enums.get(&package).cloned().unwrap_or_default();
        let mut counts = BTreeMap::new();
        source::walk_items(
            &file.syntax.items,
            file_test,
            &mut |item, is_test| match item {
                Item::Use(item) => check_tree(
                    &file.rel,
                    &mut counts,
                    &mut out,
                    &item.tree,
                    is_test,
                    false,
                    &package_enums,
                    item.span().start().line,
                ),
                Item::Fn(function) => {
                    let mut visitor = GlobUses {
                        file: &file.rel,
                        counts: &mut counts,
                        out: &mut out,
                        is_test,
                        in_fn_body: true,
                        enums: &package_enums,
                    };
                    visitor.visit_block(&function.block);
                }
                Item::Impl(imp) => {
                    for method in source::impl_methods(imp) {
                        let mut visitor = GlobUses {
                            file: &file.rel,
                            counts: &mut counts,
                            out: &mut out,
                            is_test,
                            in_fn_body: true,
                            enums: &package_enums,
                        };
                        visitor.visit_block(&method.block);
                    }
                }
                _ => {}
            },
        );
    }
    Ok(out)
}

fn package_key(rel: &str) -> String {
    rel.split('/').take(2).collect::<Vec<_>>().join("/")
}

fn enums_by_package(context: &Context) -> BTreeMap<String, BTreeSet<String>> {
    let mut enums: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in context.files {
        let package = package_key(&file.rel);
        source::walk_items(&file.syntax.items, false, &mut |item, _| {
            if let Item::Enum(item) = item {
                enums
                    .entry(package.clone())
                    .or_default()
                    .insert(item.ident.to_string());
            }
        });
    }
    enums
}

#[expect(clippy::too_many_arguments, reason = "the rule needs the file, counters, verdict and scope in one call")]
fn check_tree(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    tree: &UseTree,
    is_test: bool,
    in_fn_body: bool,
    enums: &BTreeSet<String>,
    line: usize,
) {
    if !source::has_glob(tree) {
        return;
    }
    let paths = source::use_paths(tree);
    let rendered = paths.join(", ");
    let allowed = paths.iter().all(|path| {
        let path = path.split(" as ").next().unwrap_or(path);
        if path == "super::*" && is_test {
            return true;
        }
        if in_fn_body {
            if let Some(enum_name) = path.strip_suffix("::*") {
                if !enum_name.contains("::") && enums.contains(enum_name) {
                    return true;
                }
            }
        }
        false
    });
    if allowed {
        return;
    }
    let item = unique(counts, &rendered);
    out.push(Finding::new(
        "S06",
        file,
        line,
        item,
        1,
        format!("glob import {rendered}"),
    ));
}

struct GlobUses<'a> {
    file: &'a str,
    counts: &'a mut BTreeMap<String, usize>,
    out: &'a mut Vec<Finding>,
    is_test: bool,
    in_fn_body: bool,
    enums: &'a BTreeSet<String>,
}

impl<'ast> Visit<'ast> for GlobUses<'_> {
    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        check_tree(
            self.file,
            self.counts,
            self.out,
            &item.tree,
            self.is_test,
            self.in_fn_body,
            self.enums,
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
    fn flags_globs_but_allows_test_preludes_and_local_enum_globs() {
        let bad = TestContext::new(&[("crates/x/src/a.rs", "use std::fmt::*;\n")]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a std glob is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "enum Mode { A }\nfn go() { use Mode::*; let _m = A; }\n#[cfg(test)] mod tests { use super::*; }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "the two documented glob exceptions pass"
        );
    }
}
