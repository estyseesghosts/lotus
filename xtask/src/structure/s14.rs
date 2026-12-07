//! S14: a `pub mod` in a library root must be used outside the library target.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;
use syn::visit::Visit;

use super::context::Context;
use super::module_map::CrateModules;
use super::source;
use crate::report::Finding;

/// Check S14.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for krate in context.modules {
        let Some(lib) = &krate.lib else {
            continue;
        };
        let external = external_files(context, krate, lib);
        let referenced = referenced_modules(context, krate, &external);
        for module in lib.modules.values() {
            for (name, line) in &module.pub_mods {
                if referenced.contains(name) {
                    continue;
                }
                out.push(Finding::new(
                    "S14",
                    relative(context.root, &module.file),
                    *line,
                    format!("{}::{name}", krate.crate_name),
                    1,
                    format!(
                        "pub mod {name} in {} is never used outside the library target",
                        krate.package_name
                    ),
                ));
            }
        }
    }
    Ok(out)
}

fn external_files(
    context: &Context<'_>,
    krate: &CrateModules,
    lib: &super::module_map::ModuleTree,
) -> BTreeSet<std::path::PathBuf> {
    let mut external = BTreeSet::new();
    for file in context.files {
        let in_package = file.path.starts_with(&krate.package_dir);
        if in_package {
            let in_lib = lib.files.contains(&file.path);
            let in_bin = krate.bins.iter().any(|bin| bin.files.contains(&file.path));
            let is_test = krate.test_files.contains(&file.path);
            if in_lib && !in_bin && !is_test {
                continue;
            }
        }
        external.insert(file.path.clone());
    }
    external
}

fn referenced_modules(
    context: &Context<'_>,
    krate: &CrateModules,
    external: &BTreeSet<std::path::PathBuf>,
) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for file in context.files {
        if !external.contains(&file.path) {
            continue;
        }
        let mut visitor = CrateRefs {
            crate_name: &krate.crate_name,
            found: &mut found,
        };
        visitor.visit_file(&file.syntax);
    }
    found
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

struct CrateRefs<'a> {
    crate_name: &'a str,
    found: &'a mut BTreeSet<String>,
}

impl<'ast> Visit<'ast> for CrateRefs<'_> {
    fn visit_path(&mut self, path: &syn::Path) {
        if path.segments.len() >= 2 && path.segments[0].ident == self.crate_name {
            self.found.insert(path.segments[1].ident.to_string());
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        for path in source::use_paths(&item.tree) {
            let mut segments = path.split("::");
            if segments.next() == Some(self.crate_name) {
                if let Some(module) = segments.next() {
                    self.found.insert(module.to_string());
                }
            }
        }
        syn::visit::visit_item_use(self, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_public_modules_with_no_external_user() {
        let bad = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/x/src/lib.rs", "pub mod used;\npub mod unused;\n"),
            ("crates/x/src/used.rs", "pub fn f() {}\n"),
            ("crates/x/src/unused.rs", ""),
            (
                "crates/x/src/main.rs",
                "use x::used;\nfn main() { used::f(); }\n",
            ),
        ]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "only the unused public module is flagged"
        );
        let good = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/x/src/lib.rs", "pub mod used;\n"),
            ("crates/x/src/used.rs", "pub fn f() {}\n"),
            ("crates/x/src/main.rs", "fn main() { x::used::f(); }\n"),
        ]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "an externally used module passes"
        );
        let narrowed = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            (
                "crates/x/src/lib.rs",
                "pub(crate) mod inner;\npub mod used;\n",
            ),
            ("crates/x/src/inner.rs", ""),
            ("crates/x/src/used.rs", "pub fn f() {}\n"),
            ("crates/x/src/main.rs", "fn main() { x::used::f(); }\n"),
        ]);
        assert!(
            check(&narrowed.context()).unwrap().is_empty(),
            "a pub(crate) module is not a public API and passes"
        );
    }
}
