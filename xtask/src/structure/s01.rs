//! S01: every inherent `impl T` must live in the file that defines `T`.

use std::collections::BTreeSet;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::Item;

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S01.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let mut defined = BTreeSet::new();
        source::walk_items(&file.syntax.items, false, &mut |item, _| match item {
            Item::Struct(item) => {
                defined.insert(item.ident.to_string());
            }
            Item::Enum(item) => {
                defined.insert(item.ident.to_string());
            }
            Item::Union(item) => {
                defined.insert(item.ident.to_string());
            }
            Item::Type(item) => {
                defined.insert(item.ident.to_string());
            }
            _ => {}
        });
        source::walk_items(&file.syntax.items, false, &mut |item, _| {
            let Item::Impl(imp) = item else {
                return;
            };
            if !source::is_inherent(imp) {
                return;
            }
            let Some(name) = source::impl_self_name(imp) else {
                return;
            };
            if defined.contains(&name) {
                return;
            }
            out.push(Finding::new(
                "S01",
                &file.rel,
                imp.self_ty.span().start().line,
                &name,
                1,
                format!("inherent impl of {name} outside the file that defines it"),
            ));
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_impl_of_a_type_defined_elsewhere() {
        let bad = TestContext::new(&[(
            "crates/x/src/a.rs",
            "struct Local;\nimpl Remote { fn method(&self) {} }\n",
        )]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a foreign inherent impl is flagged"
        );
        let good = TestContext::new(&[(
            "crates/x/src/a.rs",
            "struct Local;\nimpl Local { fn method(&self) {} }\n",
        )]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a local inherent impl passes"
        );
    }
}
