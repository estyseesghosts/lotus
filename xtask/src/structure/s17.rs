//! S17: composition-root types are named only in their defining file, the
//! inception parent that re-exports them (`foo.rs` for `foo/foo.rs`), the
//! crate root, `main.rs` and test code.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::Item;

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S17.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let roots = context
        .config
        .composition_roots
        .types
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let defining = defining_files(context, &roots);
    let parents: BTreeSet<String> = defining
        .iter()
        .filter_map(|path| inception_parent(path))
        .collect();
    let mut out = Vec::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        let allowed = defining.contains(&file.rel)
            || parents.contains(&file.rel)
            || file.rel.ends_with("/lib.rs")
            || file.rel.ends_with("/main.rs");
        if allowed {
            continue;
        }
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test || matches!(item, Item::Mod(_)) {
                return;
            }
            let mut visitor = RootNames {
                roots: &roots,
                hits: BTreeMap::new(),
            };
            visitor.visit_item(item);
            for (name, (count, line)) in visitor.hits {
                out.push(Finding::new(
                    "S17",
                    &file.rel,
                    line,
                    &name,
                    count,
                    format!("{name} is a composition root named outside its owner"),
                ));
            }
        });
    }
    Ok(out)
}

fn defining_files(context: &Context<'_>, roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut defining = BTreeSet::new();
    for file in context.files {
        source::walk_items(&file.syntax.items, false, &mut |item, _| {
            let name = match item {
                Item::Struct(item) => Some(&item.ident),
                Item::Enum(item) => Some(&item.ident),
                _ => None,
            };
            if let Some(name) = name {
                if roots.contains(&name.to_string()) {
                    defining.insert(file.rel.clone());
                }
            }
        });
    }
    defining
}

struct RootNames<'a> {
    roots: &'a BTreeSet<String>,
    hits: BTreeMap<String, (u64, usize)>,
}

impl RootNames<'_> {
    fn hit(&mut self, name: &str, line: usize) {
        if self.roots.contains(name) {
            let entry = self.hits.entry(name.to_string()).or_insert((0, line));
            entry.0 += 1;
        }
    }
}

impl<'ast> Visit<'ast> for RootNames<'_> {
    fn visit_path(&mut self, path: &syn::Path) {
        for segment in &path.segments {
            self.hit(
                &segment.ident.to_string(),
                segment.ident.span().start().line,
            );
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        for path in source::use_paths(&item.tree) {
            if let Some(last) = path.split("::").last() {
                let line = item.span().start().line;
                self.hit(last.split(" as ").next().unwrap_or(last), line);
            }
        }
        syn::visit::visit_item_use(self, item);
    }
}

/// The inception parent of a defining file: `foo/foo.rs` -> `foo.rs`.
fn inception_parent(defining: &str) -> Option<String> {
    let (dir, file) = defining.rsplit_once('/')?;
    let stem = file.strip_suffix(".rs")?;
    let dir_name = dir.rsplit_once('/').map_or(dir, |(_, last)| last);
    if stem != dir_name {
        return None;
    }
    let parent = dir.strip_suffix(&format!("/{stem}")).unwrap_or(dir);
    Some(format!("{parent}/{stem}.rs"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_composition_roots_outside_their_owner() {
        let mut bad = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/x/src/lib.rs", "pub mod root;\npub mod other;\n"),
            ("crates/x/src/root.rs", "pub struct Root;\n"),
            ("crates/x/src/other.rs", "pub fn use_root(_: Root) {}\n"),
        ]);
        bad.config.composition_roots.types.push("Root".to_string());
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a root named in another file is flagged"
        );
        let mut good = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            (
                "crates/x/src/lib.rs",
                "pub mod root;\npub use root::Root;\n",
            ),
            (
                "crates/x/src/root.rs",
                "pub struct Root;\nimpl Root { fn new() -> Root { Root } }\n",
            ),
        ]);
        good.config.composition_roots.types.push("Root".to_string());
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "the defining file and crate root pass"
        );
    }
    #[test]
    fn inception_parent_reexport_passes() {
        let mut ctx = TestContext::new(&[
            ("crates/x/src/lib.rs", "pub mod foo;\n"),
            ("crates/x/src/foo.rs", "mod foo;\npub use foo::Root;\n"),
            ("crates/x/src/foo/foo.rs", "pub struct Root;\n"),
        ]);
        ctx.config.composition_roots.types.push("Root".to_string());
        assert!(
            check(&ctx.context()).unwrap().is_empty(),
            "the inception parent re-export passes"
        );
        assert_eq!(
            inception_parent("a/b/foo/foo.rs"),
            Some("a/b/foo.rs".to_string())
        );
        assert_eq!(inception_parent("a/b/root.rs"), None);
    }
}
