//! S19: no tuples of three or more elements in struct fields, return types
//! or type aliases, and no two-element tuples in `pub`/`pub(crate)` struct
//! fields. A named struct says what each element is at every use.

use std::collections::BTreeMap;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Field, Item, ReturnType, Type, Visibility};

use super::context::{unique, Context};
use super::source;
use crate::report::Finding;

/// Check S19.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        let mut counts = BTreeMap::new();
        source::walk_items(&file.syntax.items, file_test, &mut |item, is_test| {
            if is_test {
                return;
            }
            let mut check = |name: &str, ty: &Type, public: bool| {
                check_type(&file.rel, &mut counts, &mut out, name, ty, public);
            };
            match item {
                Item::Struct(item) if !source::has_cfg_test(&item.attrs) => {
                    for field in &item.fields {
                        let name = format!("{}::{}", item.ident, field_name(field));
                        check(&name, &field.ty, is_public(&field.vis));
                    }
                }
                Item::Fn(function) if !source::has_cfg_test(&function.attrs) => {
                    if let ReturnType::Type(_, ty) = &function.sig.output {
                        check(&function.sig.ident.to_string(), ty, false);
                    }
                }
                Item::Impl(imp) => {
                    let owner = source::impl_self_name(imp).unwrap_or_default();
                    for method in source::impl_methods(imp) {
                        if source::has_cfg_test(&method.attrs) {
                            continue;
                        }
                        if let ReturnType::Type(_, ty) = &method.sig.output {
                            check(&format!("{owner}::{}", method.sig.ident), ty, false);
                        }
                    }
                }
                Item::Type(alias) => check(&alias.ident.to_string(), &alias.ty, false),
                _ => {}
            }
        });
    }
    Ok(out)
}

fn field_name(field: &Field) -> String {
    field
        .ident
        .as_ref()
        .map_or_else(|| "_".to_string(), ToString::to_string)
}

fn is_public(visibility: &Visibility) -> bool {
    match visibility {
        Visibility::Public(_) => true,
        Visibility::Restricted(restricted) => restricted.path.is_ident("crate"),
        Visibility::Inherited => false,
    }
}

fn check_type(
    file: &str,
    counts: &mut BTreeMap<String, usize>,
    out: &mut Vec<Finding>,
    name: &str,
    ty: &Type,
    public: bool,
) {
    let mut tuples = Tuples::default();
    tuples.visit_type(ty);
    for (line, elements) in tuples.found {
        if elements < 3 && !(public && elements == 2) {
            continue;
        }
        let item = unique(counts, &format!("{name}@tuple"));
        out.push(Finding::new(
            "S19",
            file,
            line,
            &item,
            1,
            format!("tuple of {elements} elements; use named fields"),
        ));
    }
}

#[derive(Default)]
struct Tuples {
    found: Vec<(usize, usize)>,
}

impl<'ast> Visit<'ast> for Tuples {
    fn visit_type_tuple(&mut self, node: &'ast syn::TypeTuple) {
        self.found
            .push((node.span().start().line, node.elems.len()));
        syn::visit::visit_type_tuple(self, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_long_tuples_in_fields_returns_and_aliases() {
        let bad = "struct S { point: Option<(u32, u32, u32)> }\nfn f() -> (u8, u8, u8) { (0, 0, 0) }\ntype T = (u8, u8, u8);\n";
        let bad = TestContext::new(&[("crates/x/src/a.rs", bad)]);
        assert_eq!(check(&bad.context()).unwrap().len(), 3);
        let good = "struct S { pair: (u32, u32), point: Point }\nfn f() -> (u8, u8) { (0, 0) }\ntype T = (u8, u8);\n";
        let good = TestContext::new(&[("crates/x/src/a.rs", good)]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "private pairs and named fields pass"
        );
    }

    #[test]
    fn flags_a_pair_in_a_public_field_only() {
        let source = "pub struct S { pub pair: (u8, u8), private: (u8, u8) }\npub(crate) struct C { pub(crate) pair: (u8, u8) }\n";
        let context = TestContext::new(&[("crates/x/src/a.rs", source)]);
        assert_eq!(check(&context.context()).unwrap().len(), 2);
    }

    #[test]
    fn does_not_flag_test_code() {
        let source =
            "#[cfg(test)]\nmod tests {\n    fn helper() -> (u8, u8, u8) { (0, 0, 0) }\n}\n";
        let context = TestContext::new(&[("crates/x/src/a.rs", source)]);
        assert!(check(&context.context()).unwrap().is_empty());
    }
}
