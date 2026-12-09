//! Per-crate module trees, used by S08 (what `super::` may name) and S14
//! (whether a `pub mod` is used outside the library target).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use syn::spanned::Spanned;
use syn::{Item, UseTree};

use super::source::{self, RustFile};

/// One `use` item, kept with its module so S08 can resolve `super::`.
#[derive(Clone)]
pub(crate) struct UseRecord {
    pub(crate) tree: UseTree,
    pub(crate) line: usize,
}

/// A public child module and the line that declares it.
pub(crate) struct PublicModule {
    pub(crate) name: String,
    pub(crate) line: usize,
}

/// What one module holds.
pub(crate) struct ModuleInfo {
    pub(crate) path: Vec<String>,
    pub(crate) file: PathBuf,
    pub(crate) defs: BTreeSet<String>,
    pub(crate) public_uses: BTreeSet<String>,
    pub(crate) private_uses: BTreeSet<String>,
    pub(crate) uses: Vec<UseRecord>,
    pub(crate) pub_mods: Vec<PublicModule>,
}

/// Modules reached from one crate root.
pub(crate) struct ModuleTree {
    pub(crate) modules: BTreeMap<Vec<String>, ModuleInfo>,
    pub(crate) files: BTreeSet<PathBuf>,
}

/// Everything known about one package.
pub(crate) struct CrateModules {
    pub(crate) crate_name: String,
    pub(crate) package_name: String,
    pub(crate) package_dir: PathBuf,
    pub(crate) lib: Option<ModuleTree>,
    pub(crate) bins: Vec<ModuleTree>,
    pub(crate) test_files: BTreeSet<PathBuf>,
}

/// Every `(crate name, module path)` pair a workspace crate's `src/` tree
/// defines. Used by H06 to resolve a planned `crate::module::path` against
/// the real `mod` tree, so `#[path]` and inline modules resolve the way
/// they do for the compiler.
pub(crate) fn module_files(root: &Path) -> Option<BTreeSet<(String, Vec<String>)>> {
    let files = source::discover(root).ok()?;
    let crates = build(root, &files).ok()?;
    let mut out = BTreeSet::new();
    for krate in crates {
        for tree in krate.lib.iter().chain(krate.bins.iter()) {
            for (path, info) in &tree.modules {
                if info.file.starts_with(krate.package_dir.join("src")) {
                    out.insert((krate.crate_name.clone(), path.clone()));
                }
            }
        }
    }
    Some(out)
}

/// Build the module map for every workspace package.
pub(crate) fn build(root: &Path, files: &[RustFile]) -> Result<Vec<CrateModules>> {
    let by_path: BTreeMap<PathBuf, &RustFile> =
        files.iter().map(|file| (file.path.clone(), file)).collect();
    let mut crates = Vec::new();
    let crates_dir = root.join("crates");
    if !crates_dir.is_dir() {
        return Ok(crates);
    }
    for entry in std::fs::read_dir(&crates_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let manifest_path = entry.path().join("Cargo.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&manifest_path)
            .with_context(|| format!("cannot read {}", manifest_path.display()))?;
        let manifest: toml::Value = toml::from_str(&text)
            .with_context(|| format!("cannot parse {}", manifest_path.display()))?;
        let package_name = manifest
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
            .context("package has no name")?
            .to_string();
        let crate_name = package_name.replace('-', "_");
        let package_dir = entry.path();

        let mut lib = None;
        let lib_path = target_path(&manifest, "lib", &package_dir)
            .unwrap_or_else(|| package_dir.join("src/lib.rs"));
        if lib_path.is_file() {
            lib = Some(walk_root(&lib_path, &by_path)?);
        }

        let mut bins = Vec::new();
        for bin in bin_targets(&manifest, &package_dir) {
            if bin.is_file() {
                bins.push(walk_root(&bin, &by_path)?);
            }
        }

        let mut test_files = BTreeSet::new();
        for directory in ["tests", "examples"] {
            collect_files(&package_dir.join(directory), &mut test_files)?;
        }
        crates.push(CrateModules {
            crate_name,
            package_name,
            package_dir,
            lib,
            bins,
            test_files,
        });
    }
    Ok(crates)
}

fn target_path(manifest: &toml::Value, kind: &str, package_dir: &Path) -> Option<PathBuf> {
    let value = manifest.get(kind)?;
    let path = value.get("path")?.as_str()?;
    Some(package_dir.join(path))
}

fn bin_targets(manifest: &toml::Value, package_dir: &Path) -> Vec<PathBuf> {
    let mut targets = Vec::new();
    if let Some(bins) = manifest.get("bin").and_then(toml::Value::as_array) {
        for bin in bins {
            if let Some(path) = bin.get("path").and_then(toml::Value::as_str) {
                targets.push(package_dir.join(path));
            }
        }
    }
    if targets.is_empty() {
        let main = package_dir.join("src/main.rs");
        if main.is_file() {
            targets.push(main);
        }
    }
    let bin_dir = package_dir.join("src/bin");
    if bin_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&bin_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|extension| extension == "rs") {
                    targets.push(path);
                }
            }
        }
    }
    targets
}

fn collect_files(directory: &Path, out: &mut BTreeSet<PathBuf>) -> Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_files(&path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.insert(path);
        }
    }
    Ok(())
}

fn walk_root(root_file: &Path, files: &BTreeMap<PathBuf, &RustFile>) -> Result<ModuleTree> {
    let mut tree = ModuleTree {
        modules: BTreeMap::new(),
        files: BTreeSet::new(),
    };
    walk_file(root_file, Vec::new(), &mut tree, files)?;
    Ok(tree)
}

fn walk_file(
    path: &Path,
    module_path: Vec<String>,
    tree: &mut ModuleTree,
    files: &BTreeMap<PathBuf, &RustFile>,
) -> Result<()> {
    let Some(file) = files.get(path) else {
        return Ok(());
    };
    if !tree.files.insert(path.to_path_buf()) {
        return Ok(());
    }
    let mut info = ModuleInfo {
        path: module_path.clone(),
        file: path.to_path_buf(),
        defs: BTreeSet::new(),
        public_uses: BTreeSet::new(),
        private_uses: BTreeSet::new(),
        uses: Vec::new(),
        pub_mods: Vec::new(),
    };
    collect_items(&file.syntax.items, &mut info, tree, files)?;
    tree.modules.insert(module_path, info);
    Ok(())
}

fn collect_items(
    items: &[Item],
    info: &mut ModuleInfo,
    tree: &mut ModuleTree,
    files: &BTreeMap<PathBuf, &RustFile>,
) -> Result<()> {
    for item in items {
        match item {
            Item::Mod(module) => {
                let name = module.ident.to_string();
                info.defs.insert(name.clone());
                match &module.content {
                    Some((_, items)) => {
                        let mut inline = ModuleInfo {
                            path: info.path.iter().cloned().chain([name]).collect(),
                            file: info.file.clone(),
                            defs: BTreeSet::new(),
                            public_uses: BTreeSet::new(),
                            private_uses: BTreeSet::new(),
                            uses: Vec::new(),
                            pub_mods: Vec::new(),
                        };
                        collect_items(items, &mut inline, tree, files)?;
                        tree.modules.insert(inline.path.clone(), inline);
                    }
                    None => {
                        if is_unrestricted(&module.vis) {
                            info.pub_mods.push(PublicModule {
                                name: name.clone(),
                                line: module.ident.span().start().line,
                            });
                        }
                        if let Some(path) = source::resolve_mod_file(&info.file, &name) {
                            walk_file(
                                &path,
                                info.path.iter().cloned().chain([name]).collect(),
                                tree,
                                files,
                            )?;
                        }
                    }
                }
            }
            Item::Use(item) => {
                let public = is_public(&item.vis);
                let line = item.span().start().line;
                let names = source::use_paths(&item.tree);
                for path in &names {
                    let name = path
                        .rsplit(" as ")
                        .next()
                        .unwrap_or(path)
                        .rsplit("::")
                        .next()
                        .unwrap_or(path)
                        .to_string();
                    if public {
                        info.public_uses.insert(name);
                    } else {
                        info.private_uses.insert(name);
                    }
                }
                info.uses.push(UseRecord {
                    tree: item.tree.clone(),
                    line,
                });
            }
            other => {
                if let Some(name) = item_name(other) {
                    info.defs.insert(name);
                }
            }
        }
    }
    Ok(())
}

fn item_name(item: &Item) -> Option<String> {
    match item {
        Item::Struct(item) => Some(item.ident.to_string()),
        Item::Enum(item) => Some(item.ident.to_string()),
        Item::Trait(item) => Some(item.ident.to_string()),
        Item::TraitAlias(item) => Some(item.ident.to_string()),
        Item::Type(item) => Some(item.ident.to_string()),
        Item::Fn(item) => Some(item.sig.ident.to_string()),
        Item::Const(item) => Some(item.ident.to_string()),
        Item::Static(item) => Some(item.ident.to_string()),
        Item::Union(item) => Some(item.ident.to_string()),
        Item::Macro(item) => item.ident.as_ref().map(|ident| ident.to_string()),
        Item::ExternCrate(item) => Some(item.ident.to_string()),
        Item::ForeignMod(_) => None,
        _ => None,
    }
}

fn is_public(vis: &syn::Visibility) -> bool {
    matches!(
        vis,
        syn::Visibility::Public(_) | syn::Visibility::Restricted(_)
    )
}

fn is_unrestricted(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}
