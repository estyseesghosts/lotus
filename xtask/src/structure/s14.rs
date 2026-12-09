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
        for (path, module) in &lib.modules {
            for public in &module.pub_mods {
                let full = path
                    .iter()
                    .cloned()
                    .chain([public.name.clone()])
                    .collect::<Vec<_>>()
                    .join("::");
                if referenced.contains(&full) {
                    continue;
                }
                out.push(Finding::new(
                    "S14",
                    relative(context.root, &module.file),
                    public.line,
                    format!("{}::{full}", krate.crate_name),
                    1,
                    format!(
                        "pub mod {} in {} is never used outside the library target",
                        public.name, krate.package_name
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

impl CrateRefs<'_> {
    /// Record every `a`, `a::b`, ... prefix of one referenced module path, so
    /// a nested `pub mod` matches the full path an external user names.
    fn insert_prefixes(&mut self, segments: &[String]) {
        let mut prefix = String::new();
        for segment in segments {
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(segment);
            self.found.insert(prefix.clone());
        }
    }
}

impl<'ast> Visit<'ast> for CrateRefs<'_> {
    fn visit_path(&mut self, path: &syn::Path) {
        if path.segments.len() >= 2 && path.segments[0].ident == self.crate_name {
            self.insert_prefixes(
                &path
                    .segments
                    .iter()
                    .skip(1)
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>(),
            );
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        for path in source::use_paths(&item.tree) {
            let segments: Vec<&str> = path.split("::").collect();
            if segments.first() == Some(&self.crate_name) {
                self.insert_prefixes(
                    &segments[1..]
                        .iter()
                        .map(|segment| segment.to_string())
                        .collect::<Vec<_>>(),
                );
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
        let nested = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/x/src/lib.rs", "pub mod outer;\n"),
            ("crates/x/src/outer.rs", "pub mod inner;\n"),
            ("crates/x/src/outer/inner.rs", "pub fn f() {}\n"),
            (
                "crates/x/src/main.rs",
                "use x::outer::inner;\nfn main() { inner::f(); }\n",
            ),
        ]);
        assert!(
            check(&nested.context()).unwrap().is_empty(),
            "an externally used nested public module passes"
        );
    }
}
