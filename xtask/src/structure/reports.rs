//! Advisory reports requested with `structure --report <kind>`.
//!
//! They never fail the build: they list places that a reviewer may want to
//! improve, and `docs/cleanup/imports.md` records the exceptions kept.

use std::path::Path;

use anyhow::{bail, Result};
use syn::visit::Visit;
use syn::{Item, TypePath, UseTree};

use super::source::{self, RustFile};
use crate::report::Finding;

/// Print one named report as findings.
pub(crate) fn print(root: &Path, kind: &str, json: bool) -> Result<()> {
    let files = source::discover(root)?;
    let mut rows = match kind {
        "qualified-types" => qualified_types(&files),
        "imported-functions" => imported_functions(&files),
        "bool-params" => bool_params(&files),
        "shared-state" => shared_state(&files),
        other => bail!("unknown report {other}"),
    };
    rows.sort_by(|a, b| (&a.rule, &a.path, &a.item).cmp(&(&b.rule, &b.path, &b.item)));
    rows.dedup_by(|a, b| a.key() == b.key());
    crate::report::emit(&rows, json);
    Ok(())
}

/// Type paths with three or more segments used at least twice in one file.
fn qualified_types(files: &[RustFile]) -> Vec<Finding> {
    let mut out = Vec::new();
    for file in files {
        let mut visitor = QualifiedTypes::default();
        visitor.visit_file(&file.syntax);
        for (path, (count, line)) in visitor.counts {
            if count < 2 {
                continue;
            }
            out.push(Finding::new(
                "REPORT-QUALIFIED-TYPES",
                &file.rel,
                line,
                &path,
                count as u64,
                format!("{path} used {count} times; import it at the top of the file or locally"),
            ));
        }
    }
    out
}

#[derive(Default)]
struct QualifiedTypes {
    counts: std::collections::BTreeMap<String, (usize, usize)>,
}

impl<'ast> Visit<'ast> for QualifiedTypes {
    fn visit_type_path(&mut self, node: &'ast TypePath) {
        if node.qself.is_none() && node.path.segments.len() >= 3 {
            let text = node
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            let line = node
                .path
                .segments
                .first()
                .map_or(0, |segment| segment.ident.span().start().line);
            let entry = self.counts.entry(text).or_insert((0, line));
            entry.0 += 1;
        }
        syn::visit::visit_type_path(self, node);
    }
}

/// Imports of free functions (`use a::b::name`) rather than of modules.
fn imported_functions(files: &[RustFile]) -> Vec<Finding> {
    let mut out = Vec::new();
    for file in files {
        let mut visitor = ImportedFunctions {
            file: &file.rel,
            text: &file.text,
            out: &mut out,
        };
        visitor.visit_file(&file.syntax);
    }
    out
}

struct ImportedFunctions<'a> {
    file: &'a str,
    text: &'a str,
    out: &'a mut Vec<Finding>,
}

impl<'ast> Visit<'ast> for ImportedFunctions<'_> {
    fn visit_item_use(&mut self, node: &'ast syn::ItemUse) {
        let mut prefix = Vec::new();
        let line = node.use_token.span.start().line;
        self.walk(&node.tree, &mut prefix, line);
        syn::visit::visit_item_use(self, node);
    }
}

impl ImportedFunctions<'_> {
    fn walk(&mut self, tree: &UseTree, prefix: &mut Vec<String>, line: usize) {
        match tree {
            UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.walk(&path.tree, prefix, line);
                prefix.pop();
            }
            UseTree::Name(name) => {
                self.leaf(&name.ident.to_string(), prefix, line);
            }
            UseTree::Rename(rename) => {
                self.leaf(&rename.ident.to_string(), prefix, line);
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.walk(item, prefix, line);
                }
            }
            UseTree::Glob(_) => {}
        }
    }

    /// Report only a leaf that the file calls as a function: a macro (`name!`),
    /// a module (`name::`) or a value import is not a free-function import.
    fn leaf(&mut self, ident: &str, prefix: &[String], line: usize) {
        if prefix.is_empty()
            || ident == "self"
            || !ident.chars().next().is_some_and(char::is_lowercase)
        {
            return;
        }
        let mut called = false;
        let mut used_as_path = false;
        for (start, _) in word_occurrences(self.text, ident) {
            let after = self.text[start + ident.len()..].trim_start();
            if after.starts_with('(') {
                called = true;
            }
            if after.starts_with("::") || after.starts_with('!') {
                used_as_path = true;
            }
        }
        if !called || used_as_path {
            return;
        }
        let path = format!("{}::{ident}", prefix.join("::"));
        self.out.push(Finding::new(
            "REPORT-IMPORTED-FUNCTIONS",
            self.file,
            line,
            &path,
            1,
            format!(
                "import {} and call {ident}(..) qualified",
                prefix.join("::")
            ),
        ));
    }
}

/// Byte offsets of `ident` as a whole word in `text`.
fn word_occurrences(text: &str, ident: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find(ident) {
        let start = from + offset;
        let end = start + ident.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        if boundary(before) && boundary(after) {
            out.push((start, end));
        }
        from = end;
    }
    out
}

/// `pub`/`pub(crate)` functions with a `bool` parameter.
fn bool_params(files: &[RustFile]) -> Vec<Finding> {
    let mut out = Vec::new();
    for file in files {
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test {
                return;
            }
            match item {
                Item::Fn(function) => {
                    if is_public(&function.vis) {
                        record_bool_params(&file.rel, &function.sig, &mut out);
                    }
                }
                Item::Impl(imp) => {
                    for method in source::impl_methods(imp) {
                        if is_public(&method.vis) {
                            record_bool_params(&file.rel, &method.sig, &mut out);
                        }
                    }
                }
                _ => {}
            }
        });
    }
    out
}

fn is_public(vis: &syn::Visibility) -> bool {
    match vis {
        syn::Visibility::Public(_) => true,
        syn::Visibility::Restricted(restricted) => restricted.path.is_ident("crate"),
        syn::Visibility::Inherited => false,
    }
}

fn record_bool_params(file: &str, signature: &syn::Signature, out: &mut Vec<Finding>) {
    for argument in &signature.inputs {
        let syn::FnArg::Typed(typed) = argument else {
            continue;
        };
        let Some(kind) = bool_parameter(&typed.ty) else {
            continue;
        };
        let name = match &*typed.pat {
            syn::Pat::Ident(ident) => ident.ident.to_string(),
            _ => "_".to_string(),
        };
        out.push(Finding::new(
            "REPORT-BOOL-PARAMS",
            file,
            signature.ident.span().start().line,
            format!("{}::{name}", signature.ident),
            1,
            format!(
                "{} takes `{name}: {kind}`; use an enum or record why the meaning is obvious",
                signature.ident
            ),
        ));
    }
}

/// Struct fields holding shared ownership or a lock, with the kind found.
/// The inventory in `docs/cleanup/shared-state.md` annotates each one.
fn shared_state(files: &[RustFile]) -> Vec<Finding> {
    let mut out = Vec::new();
    for file in files {
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test {
                return;
            }
            let Item::Struct(item) = item else {
                return;
            };
            let owner = item.ident.to_string();
            for field in &item.fields {
                let Some(name) = &field.ident else {
                    continue;
                };
                let Some(kind) = shared_kind(&field.ty) else {
                    continue;
                };
                out.push(Finding::new(
                    "REPORT-SHARED-STATE",
                    &file.rel,
                    name.span().start().line,
                    format!("{owner}.{name}"),
                    1,
                    format!(
                        "{owner}.{name}: {kind} field; record who shares it, whether on other threads, and the reason"
                    ),
                ));
            }
        });
    }
    out
}

/// The first shared-ownership or lock type named anywhere in `ty`.
fn shared_kind(ty: &syn::Type) -> Option<&'static str> {
    #[derive(Default)]
    struct Names(Vec<String>);
    impl<'ast> Visit<'ast> for Names {
        fn visit_ident(&mut self, ident: &'ast syn::Ident) {
            self.0.push(ident.to_string());
        }
    }
    let mut names = Names::default();
    names.visit_type(ty);
    for name in names.0 {
        match name.as_str() {
            "Arc" => return Some("Arc"),
            "Rc" => return Some("Rc"),
            "RefCell" => return Some("RefCell"),
            "Cell" => return Some("Cell"),
            "Mutex" => return Some("Mutex"),
            _ => {}
        }
    }
    None
}

fn bool_parameter(ty: &syn::Type) -> Option<&'static str> {
    match ty {
        syn::Type::Path(path) if path.path.is_ident("bool") => Some("bool"),
        syn::Type::Reference(reference) => match &*reference.elem {
            syn::Type::Path(path) if path.path.is_ident("bool") => Some("&bool"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> RustFile {
        RustFile {
            path: "crates/x/src/a.rs".into(),
            rel: "crates/x/src/a.rs".to_string(),
            text: text.to_string(),
            syntax: syn::parse_file(text).expect("test source parses"),
        }
    }

    #[test]
    fn qualified_types_counts_three_segment_paths_by_file() {
        let files = [file(
            "struct A { one: std::collections::BTreeMap<u8, u8>, two: std::collections::BTreeMap<u8, u8>, short: std::io::Error }",
        )];
        let rows = qualified_types(&files);
        assert!(
            rows.iter()
                .any(|row| row.item == "std::collections::BTreeMap" && row.value == 2),
            "a repeated three-segment path is reported: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.item == "std::io::Error"),
            "a path used once is not reported"
        );
    }

    #[test]
    fn imported_functions_lists_function_imports_not_modules() {
        let files = [file(
            "use std::io::read;\nuse std::io::Read;\nuse crate::module::function_name;\nfn f() { read(x); function_name(); }\n",
        )];
        let rows = imported_functions(&files);
        let items: Vec<&str> = rows.iter().map(|row| row.item.as_str()).collect();
        assert!(
            items.contains(&"std::io::read"),
            "a lowercase import names a function: {items:?}"
        );
        assert!(
            items.contains(&"crate::module::function_name"),
            "a free function import is listed: {items:?}"
        );
        assert!(
            !items.contains(&"std::io::Read"),
            "a type import is not listed: {items:?}"
        );
    }

    #[test]
    fn shared_state_lists_fields_by_owner_and_skips_tests() {
        let files = [file(
            "struct Owner { shared: Arc<Mutex<u8>>, maybe: Option<Rc<u8>>, plain: u8 }\n#[cfg(test)] mod tests { struct T { arc: Arc<u8> } }",
        )];
        let items: Vec<String> = shared_state(&files)
            .into_iter()
            .map(|row| row.message)
            .collect();
        assert!(
            items
                .iter()
                .any(|item| item.starts_with("Owner.shared: Arc")),
            "an Arc field is listed under its owner: {items:?}"
        );
        assert!(
            items.iter().any(|item| item.starts_with("Owner.maybe: Rc")),
            "a nested Rc field is listed: {items:?}"
        );
        assert!(
            !items.iter().any(|item| item.starts_with("Owner.plain")),
            "a plain field is not listed: {items:?}"
        );
        assert!(
            !items.iter().any(|item| item.starts_with("T.")),
            "test-only structs are skipped: {items:?}"
        );
    }

    #[test]
    fn bool_params_lists_only_public_functions() {
        let files = [file(
            "pub fn open(force: bool) {}\npub(crate) fn save(force: &bool) {}\nfn private(force: bool) {}\n",
        )];
        let rows = bool_params(&files);
        let items: Vec<&str> = rows.iter().map(|row| row.item.as_str()).collect();
        assert!(
            items.contains(&"open::force"),
            "pub fn is listed: {items:?}"
        );
        assert!(
            items.contains(&"save::force"),
            "pub(crate) fn is listed: {items:?}"
        );
        assert!(
            !items.contains(&"private::force"),
            "private fn is not listed: {items:?}"
        );
    }
}
