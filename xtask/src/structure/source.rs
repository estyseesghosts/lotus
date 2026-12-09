//! Parsing and shared vocabulary for the structural rules: discovering source
//! files, classifying test code, walking items and reading spans.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use proc_macro2::Span;
use syn::{Attribute, Item, ItemImpl, Meta, UseTree};

/// One parsed Rust source file.
pub(crate) struct RustFile {
    pub(crate) path: PathBuf,
    pub(crate) rel: String,
    pub(crate) text: String,
    pub(crate) syntax: syn::File,
}

impl RustFile {
    /// Parse a file at `path`.
    pub(crate) fn parse(root: &Path, path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let syntax =
            syn::parse_file(&text).with_context(|| format!("cannot parse {}", path.display()))?;
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        Ok(Self {
            path: path.to_path_buf(),
            rel,
            text,
            syntax,
        })
    }
}

/// Discover every Rust file under `crates/*/{src,tests,examples}` and `xtask/src`.
pub(crate) fn discover(root: &Path) -> Result<Vec<RustFile>> {
    let mut paths = Vec::new();
    let crates = root.join("crates");
    if crates.is_dir() {
        for entry in std::fs::read_dir(&crates)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            for sub in ["src", "tests", "examples"] {
                walk(&entry.path().join(sub), &mut paths)?;
            }
        }
    }
    walk(&root.join("xtask/src"), &mut paths)?;
    paths.sort();
    paths
        .iter()
        .map(|path| RustFile::parse(root, path))
        .collect()
}

fn walk(directory: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if matches!(
                name.as_ref(),
                "target" | "vendor" | "guest" | "build" | "node_modules" | ".git"
            ) {
                continue;
            }
            walk(&path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Files that count as test code: everything under `tests/`, plus files reached
/// through a `#[cfg(test)] mod` declaration.
pub(crate) fn test_files(files: &[RustFile]) -> BTreeSet<PathBuf> {
    let mut set = BTreeSet::new();
    for file in files {
        if file.rel.contains("/tests/") {
            set.insert(file.path.clone());
        }
        // `foo/tests.rs` is the usual `#[cfg(test)] mod tests;` child. An
        // inception parent (`foo.rs`) declares it as `mod tests;`, which the
        // resolver above cannot follow, so treat the conventional name as test.
        if file.rel.ends_with("/tests.rs") {
            set.insert(file.path.clone());
        }
        collect_cfg_test_mods(&file.syntax.items, &file.path, &mut set);
    }
    set
}

fn collect_cfg_test_mods(items: &[Item], parent: &Path, set: &mut BTreeSet<PathBuf>) {
    for item in items {
        if let Item::Mod(module) = item {
            if module.content.is_none() && has_cfg_test(&module.attrs) {
                if let Some(path) = resolve_mod_file(parent, &module.ident.to_string()) {
                    set.insert(path);
                }
            }
            if let Some((_, items)) = &module.content {
                collect_cfg_test_mods(items, parent, set);
            }
        }
    }
}

/// Resolve `mod name;` next to `parent`.
pub(crate) fn resolve_mod_file(parent: &Path, name: &str) -> Option<PathBuf> {
    let directory = parent.parent()?;
    let flat = directory.join(format!("{name}.rs"));
    // An inception parent (`foo.rs` declaring `mod foo;`) resolves to
    // itself here; stop rather than recurse forever. The child file is
    // still discovered by the filesystem walk.
    if flat.is_file() && flat != parent {
        return Some(flat);
    }
    let nested = directory.join(name).join("mod.rs");
    if nested.is_file() {
        return Some(nested);
    }
    None
}

/// Whether an attribute list contains `cfg(test)` or `cfg(all(test, ...))`.
pub(crate) fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        attr.parse_args::<Meta>()
            .map(|meta| meta_has_test(&meta))
            .unwrap_or(false)
    })
}

pub(crate) fn meta_has_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) => {
            if !list.path.is_ident("all") {
                return false;
            }
            use syn::parse::Parser;
            let parser = syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated;
            parser
                .parse2(list.tokens.clone())
                .map(|items| items.iter().any(meta_has_test))
                .unwrap_or(false)
        }
        Meta::NameValue(_) => false,
    }
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        Item::Verbatim(_) => &[],
        _ => &[],
    }
}

/// Walk every item, tracking whether it is inside a test module or carries
/// its own `#[cfg(test)]`.
pub(crate) fn walk_items<'a>(
    items: &'a [Item],
    is_test: bool,
    visit: &mut dyn FnMut(&'a Item, bool),
) {
    for item in items {
        let test = is_test || has_cfg_test(item_attrs(item));
        match item {
            Item::Mod(module) => {
                visit(item, is_test);
                if let Some((_, items)) = &module.content {
                    walk_items(items, test, visit);
                }
            }
            _ => visit(item, test),
        }
    }
}

/// Start and end line of a span, 1-based and inclusive.
pub(crate) fn span_lines(span: Span) -> (usize, usize) {
    (span.start().line, span.end().line)
}

/// Physical line count of a block's body, braces excluded.
pub(crate) fn block_lines(block: &syn::Block) -> usize {
    let (start, end) = span_lines(block.brace_token.span.join());
    end.saturating_sub(start).saturating_sub(1)
}

/// Expand every leaf of a use tree into a full path string.
pub(crate) fn use_paths(tree: &UseTree) -> Vec<String> {
    match tree {
        UseTree::Path(path) => use_paths(&path.tree)
            .into_iter()
            .map(|tail| format!("{}::{tail}", path.ident))
            .collect(),
        UseTree::Name(name) => vec![name.ident.to_string()],
        UseTree::Rename(rename) => vec![format!("{} as {}", rename.ident, rename.rename)],
        UseTree::Glob(_) => vec!["*".to_string()],
        UseTree::Group(group) => group.items.iter().flat_map(use_paths).collect(),
    }
}

/// Whether a use tree contains a glob.
pub(crate) fn has_glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(path) => has_glob(&path.tree),
        UseTree::Glob(_) => true,
        UseTree::Group(group) => group.items.iter().any(has_glob),
        UseTree::Name(_) | UseTree::Rename(_) => false,
    }
}

/// Whether a use tree has `::` inside a brace group.
pub(crate) fn group_contains_path(tree: &UseTree) -> bool {
    match tree {
        UseTree::Group(group) => group
            .items
            .iter()
            .any(|item| matches!(item, UseTree::Path(_)) || group_contains_path(item)),
        UseTree::Path(path) => group_contains_path(&path.tree),
        UseTree::Name(_) | UseTree::Rename(_) | UseTree::Glob(_) => false,
    }
}

/// The base type name of an inherent impl's self type.
pub(crate) fn impl_self_name(item: &ItemImpl) -> Option<String> {
    match &*item.self_ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        _ => None,
    }
}

/// Whether an impl block is inherent (no trait).
pub(crate) fn is_inherent(item: &ItemImpl) -> bool {
    item.trait_.is_none()
}

/// Every method in an impl block.
pub(crate) fn impl_methods(item: &ItemImpl) -> impl Iterator<Item = &syn::ImplItemFn> {
    item.items.iter().filter_map(|item| match item {
        syn::ImplItem::Fn(function) => Some(function),
        _ => None,
    })
}

/// Whether a method takes `&mut self`.
pub(crate) fn takes_mut_self(function: &syn::ImplItemFn) -> bool {
    function.sig.inputs.iter().any(|argument| {
        matches!(
            argument,
            syn::FnArg::Receiver(receiver)
                if receiver.mutability.is_some() && receiver.reference.is_some()
        )
    })
}
