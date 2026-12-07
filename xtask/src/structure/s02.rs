//! S02: a module file that declares child modules holds declarations only.

use anyhow::Result;
use syn::Item;

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S02.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        let declares_children =
            file.syntax.items.iter().any(
                |item| matches!(item, Item::Mod(module) if !source::has_cfg_test(&module.attrs)),
            );
        if !declares_children {
            continue;
        }
        let mut free_functions = 0;
        for item in &file.syntax.items {
            let line = item_line(item);
            match item {
                Item::Mod(module) if source::has_cfg_test(&module.attrs) => {}
                Item::Mod(_) | Item::Use(_) | Item::Const(_) | Item::Type(_) => {}
                Item::Fn(function) => {
                    free_functions += 1;
                    let lines = source::block_lines(&function.block);
                    if free_functions > 2 || lines > 20 {
                        out.push(Finding::new(
                            "S02",
                            file.rel.as_str(),
                            line,
                            function.sig.ident.to_string(),
                            lines as u64,
                            format!("non-leaf module holds a {lines}-line free function"),
                        ));
                    }
                }
                other => out.push(Finding::new(
                    "S02",
                    &file.rel,
                    line,
                    item_kind(other),
                    1,
                    format!("non-leaf module holds {}", item_kind(other)),
                )),
            }
        }
    }
    Ok(out)
}

fn item_line(item: &Item) -> usize {
    use syn::spanned::Spanned;
    item.span().start().line
}

fn item_kind(item: &Item) -> &'static str {
    match item {
        Item::Struct(_) => "a struct",
        Item::Enum(_) => "an enum",
        Item::Trait(_) => "a trait",
        Item::Impl(_) => "an impl",
        Item::Macro(_) => "a macro",
        Item::ExternCrate(_) => "an extern crate",
        _ => "an item",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_implementation_in_a_module_file() {
        let bad = TestContext::new(&[("crates/x/src/parent.rs", "mod child;\nstruct Hidden;\n")]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a struct in a non-leaf module is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/parent.rs",
            "mod child;\nuse std::fmt;\nconst N: usize = 1;\nfn helper() {}\nfn other() {}\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "declarations and two short functions pass"
        );
    }
}
