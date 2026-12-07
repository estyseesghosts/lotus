//! S03: production functions are at most 80 physical lines, tests at most 120.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::{Item, TraitItem};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S03.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, is_test| {
            let limit = if is_test { 120 } else { 80 };
            match item {
                Item::Fn(function) => measure(
                    &file.rel,
                    &mut counts,
                    &mut out,
                    &function.sig.ident.to_string(),
                    &function.block,
                    limit,
                ),
                Item::Impl(imp) => {
                    let owner = source::impl_self_name(imp).unwrap_or_default();
                    for method in source::impl_methods(imp) {
                        measure(
                            &file.rel,
                            &mut counts,
                            &mut out,
                            &format!("{owner}::{}", method.sig.ident),
                            &method.block,
                            limit,
                        );
                    }
                }
                Item::Trait(item) => {
                    for member in &item.items {
                        if let TraitItem::Fn(function) = member {
                            if let Some(block) = &function.default {
                                measure(
                                    &file.rel,
                                    &mut counts,
                                    &mut out,
                                    &format!("{}::{}", item.ident, function.sig.ident),
                                    block,
                                    limit,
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

fn measure(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    name: &str,
    block: &syn::Block,
    limit: usize,
) {
    let lines = source::block_lines(block);
    if lines > limit {
        let item = unique(counts, name);
        out.push(Finding::new(
            "S03",
            file,
            block.brace_token.span.join().start().line,
            item,
            lines as u64,
            format!("{name} is {lines} lines, over the {limit}-line limit"),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    fn function(lines: usize) -> String {
        let body = (0..lines)
            .map(|n| format!("    let x{n} = {n};\n"))
            .collect::<String>();
        format!("fn long() {{\n{body}}}\n")
    }

    #[test]
    fn flags_only_functions_over_the_limit() {
        let bad = function(81);
        let bad = TestContext::new(&[("crates/x/src/a.rs", &bad)]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "81 lines is over the production limit"
        );
        let good = function(80);
        let good = TestContext::new(&[("crates/x/src/a.rs", &good)]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "80 lines is inside the production limit"
        );
    }
}
