//! S04: a stateful type has at most 16 named fields and 30 inherent methods.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::{Attribute, Fields, Item};

use super::context::Context;
use super::source;
use crate::report::Finding;

#[derive(Default)]
struct TypeInfo {
    file: String,
    fields: usize,
    methods: usize,
    mutable: bool,
    serde: bool,
    line: usize,
}

/// Check S04.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut types: BTreeMap<(String, String), TypeInfo> = BTreeMap::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        let package = package_key(&file.rel);
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test {
                return;
            }
            match item {
                Item::Struct(item) => {
                    let info = types
                        .entry((package.clone(), item.ident.to_string()))
                        .or_default();
                    info.fields += named_fields(&item.fields);
                    info.serde |= derives_serde(&item.attrs);
                    info.line = item.ident.span().start().line;
                    info.file = file.rel.clone();
                }
                Item::Enum(item) => {
                    let info = types
                        .entry((package.clone(), item.ident.to_string()))
                        .or_default();
                    info.fields += item
                        .variants
                        .iter()
                        .map(|variant| named_fields(&variant.fields))
                        .sum::<usize>();
                    info.serde |= derives_serde(&item.attrs);
                    info.line = item.ident.span().start().line;
                    info.file = file.rel.clone();
                }
                Item::Impl(imp) if source::is_inherent(imp) => {
                    let Some(name) = source::impl_self_name(imp) else {
                        return;
                    };
                    let info = types.entry((package.clone(), name)).or_default();
                    for method in source::impl_methods(imp) {
                        info.methods += 1;
                        info.mutable |= source::takes_mut_self(method);
                    }
                }
                _ => {}
            }
        });
    }
    let mut out = Vec::new();
    for ((_, name), info) in types {
        if !info.mutable || info.serde {
            continue;
        }
        let file = &info.file;
        if info.fields > 16 {
            out.push(Finding::new(
                "S04",
                file,
                info.line,
                format!("{name}.fields"),
                info.fields as u64,
                format!("{name} has {} named fields, over 16", info.fields),
            ));
        }
        if info.methods > 30 {
            out.push(Finding::new(
                "S04",
                file,
                info.line,
                format!("{name}.methods"),
                info.methods as u64,
                format!("{name} has {} inherent methods, over 30", info.methods),
            ));
        }
    }
    Ok(out)
}

fn package_key(rel: &str) -> String {
    rel.split('/').take(2).collect::<Vec<_>>().join("/")
}

fn named_fields(fields: &Fields) -> usize {
    match fields {
        Fields::Named(named) => named.named.len(),
        Fields::Unnamed(_) | Fields::Unit => 0,
    }
}

fn derives_serde(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("derive") {
            return false;
        }
        let parser = syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated;
        attr.parse_args_with(parser)
            .map(|paths| {
                paths.iter().any(|path| {
                    path.segments.last().is_some_and(|segment| {
                        segment.ident == "Serialize" || segment.ident == "Deserialize"
                    })
                })
            })
            .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    fn stateful(fields: usize) -> String {
        let fields = (0..fields)
            .map(|n| format!("    field{n}: usize,\n"))
            .collect::<String>();
        format!("struct Big {{\n{fields}}}\nimpl Big {{ fn touch(&mut self) {{}} }}\n")
    }

    #[test]
    fn flags_only_stateful_types_over_sixteen_fields() {
        let bad = stateful(17);
        let bad = TestContext::new(&[("crates/x/src/a.rs", &bad)]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "17 fields on a stateful type is flagged"
        );
        let good = stateful(16);
        let good = TestContext::new(&[("crates/x/src/a.rs", &good)]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "16 fields on a stateful type passes"
        );
    }
}
