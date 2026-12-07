//! Dependency rules D01-D04.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use crate::report::Finding;

/// Run D01-D04.
pub(crate) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    out.extend(single_git_source(root)?);
    for package in packages(root)? {
        out.extend(unused_dependencies(&package)?);
        out.extend(duplicate_declarations(&package));
    }
    out.extend(headless_without_gpui(root)?);
    Ok(out)
}

struct Package {
    dir: PathBuf,
    rel: String,
    manifest: toml::Value,
}

fn packages(root: &Path) -> Result<Vec<Package>> {
    let mut out = Vec::new();
    for base in [root.join("crates"), root.join("xtask")] {
        if !base.is_dir() {
            continue;
        }
        let entries = if base.ends_with("xtask") {
            vec![base.clone()]
        } else {
            std::fs::read_dir(&base)?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_dir())
                .collect()
        };
        for dir in entries {
            let manifest_path = dir.join("Cargo.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&manifest_path)
                .with_context(|| format!("cannot read {}", manifest_path.display()))?;
            let manifest = toml::from_str(&text)
                .with_context(|| format!("cannot parse {}", manifest_path.display()))?;
            let rel = manifest_path
                .strip_prefix(root)
                .unwrap_or(&manifest_path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(Package { dir, rel, manifest });
        }
    }
    Ok(out)
}

fn single_git_source(root: &Path) -> Result<Vec<Finding>> {
    let lock_path = root.join("Cargo.lock");
    let lock_text = std::fs::read_to_string(&lock_path)
        .with_context(|| format!("cannot read {}", lock_path.display()))?;
    let lock: toml::Value = toml::from_str(&lock_text)?;
    let pins_path = root.join("config/pins.toml");
    let pins: toml::Value = toml::from_str(&std::fs::read_to_string(&pins_path)?)?;
    let pinned = pins
        .get("silvestris")
        .and_then(|value| value.get("rev"))
        .and_then(toml::Value::as_str)
        .unwrap_or_default();
    let mut sources = BTreeSet::new();
    if let Some(packages) = lock.get("package").and_then(toml::Value::as_array) {
        for package in packages {
            let name = package
                .get("name")
                .and_then(toml::Value::as_str)
                .unwrap_or_default();
            if !name.starts_with("silvestris") {
                continue;
            }
            let source = package
                .get("source")
                .and_then(toml::Value::as_str)
                .unwrap_or("<path>");
            sources.insert(source.to_string());
        }
    }
    let mut out = Vec::new();
    if sources.len() > 1 {
        out.push(Finding::new(
            "D01",
            "Cargo.lock",
            1,
            "silvestris",
            sources.len() as u64,
            format!(
                "silvestris packages use {} different sources",
                sources.len()
            ),
        ));
    }
    for source in sources {
        let rev = rev_from_source(&source).unwrap_or_default();
        if rev != pinned {
            out.push(Finding::new(
                "D01",
                "Cargo.lock",
                1,
                "silvestris",
                1,
                format!("silvestris source {source} is not pinned to {pinned}"),
            ));
        }
    }
    Ok(out)
}

fn rev_from_source(source: &str) -> Option<String> {
    let start = source.find("rev=")? + 4;
    let rest = &source[start..];
    let end = rest.find(['#', '&']).unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

struct Dependency {
    key: String,
    package: String,
    dev: bool,
    target: Option<String>,
}

fn dependencies(manifest: &toml::Value) -> Vec<Dependency> {
    let mut out = Vec::new();
    for (kind, dev) in [
        ("dependencies", false),
        ("dev-dependencies", true),
        ("build-dependencies", false),
    ] {
        if let Some(table) = manifest.get(kind).and_then(toml::Value::as_table) {
            push_dependencies(&mut out, table, dev, None);
        }
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (target, table) in targets {
            let Some(table) = table.as_table() else {
                continue;
            };
            for (kind, dev) in [
                ("dependencies", false),
                ("dev-dependencies", true),
                ("build-dependencies", false),
            ] {
                if let Some(deps) = table.get(kind).and_then(toml::Value::as_table) {
                    push_dependencies(&mut out, deps, dev, Some(target.as_str()));
                }
            }
        }
    }
    out
}

fn push_dependencies(
    out: &mut Vec<Dependency>,
    table: &toml::map::Map<String, toml::Value>,
    dev: bool,
    target: Option<&str>,
) {
    for (key, value) in table {
        let package = value
            .get("package")
            .and_then(toml::Value::as_str)
            .unwrap_or(key)
            .to_string();
        out.push(Dependency {
            key: key.clone(),
            package,
            dev,
            target: target.map(str::to_string),
        });
    }
}

fn unused_dependencies(package: &Package) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    let source = corpus(&package.dir, false)?;
    let with_tests = corpus(&package.dir, true)?;
    for dependency in dependencies(&package.manifest) {
        let rust_name = dependency.key.replace('-', "_");
        let corpus = if dependency.dev { &with_tests } else { &source };
        if !mentions(corpus, &rust_name) {
            out.push(Finding::new(
                "D02",
                &package.rel,
                1,
                &dependency.key,
                1,
                format!("{} is declared but never used", dependency.package),
            ));
        }
    }
    Ok(out)
}

fn mentions(corpus: &str, rust_name: &str) -> bool {
    fn is_ident(character: char) -> bool {
        character.is_ascii_alphanumeric() || character == '_'
    }
    corpus.match_indices(rust_name).any(|(start, _)| {
        let before_ok = start == 0 || !corpus[..start].chars().next_back().is_some_and(is_ident);
        let after = corpus[start + rust_name.len()..].chars().next();
        let after_ok = after.is_some_and(|character| !is_ident(character));
        before_ok && after_ok
    })
}

fn corpus(dir: &Path, with_tests: bool) -> Result<String> {
    let mut text = String::new();
    let mut roots = vec![dir.join("src")];
    if with_tests {
        roots.extend([dir.join("tests"), dir.join("benches"), dir.join("examples")]);
    }
    for root in roots {
        read_rust(&root, &mut text)?;
    }
    Ok(text)
}

fn read_rust(path: &Path, out: &mut String) -> Result<()> {
    if path.is_file() {
        if path.extension().is_some_and(|extension| extension == "rs") {
            out.push_str(&std::fs::read_to_string(path)?);
        }
        return Ok(());
    }
    if !path.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        read_rust(&entry?.path(), out)?;
    }
    Ok(())
}

fn duplicate_declarations(package: &Package) -> Vec<Finding> {
    let deps = dependencies(&package.manifest);
    let main = deps
        .iter()
        .filter(|dependency| dependency.target.is_none())
        .map(|dependency| dependency.package.as_str())
        .collect::<BTreeSet<_>>();
    let mut seen = BTreeMap::new();
    for dependency in deps.iter().filter(|dependency| dependency.target.is_some()) {
        if main.contains(dependency.package.as_str()) {
            seen.insert(dependency.package.clone(), dependency.key.clone());
        }
    }
    seen.into_iter()
        .map(|(package_name, key)| {
            Finding::new(
                "D03",
                &package.rel,
                1,
                &key,
                1,
                format!("{package_name} is declared in both [dependencies] and a target table"),
            )
        })
        .collect()
}

fn headless_without_gpui(root: &Path) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for package in ["lotus-session", "lotus-mcp", "lotus-cli", "lotus-gdb"] {
        let output = crate::cargo_steps::capture(
            root,
            "cargo",
            &[
                "tree", "--locked", "-p", package, "-e", "normal", "--prefix", "none",
            ],
        )?;
        if !output.status.success() {
            out.push(Finding::new(
                "D04",
                "Cargo.toml",
                1,
                package,
                1,
                format!("cargo tree failed for {package}"),
            ));
            continue;
        }
        let tree = String::from_utf8_lossy(&output.stdout);
        if tree_has_gpui(&tree) {
            out.push(Finding::new(
                "D04",
                "Cargo.toml",
                1,
                package,
                1,
                format!("{package} depends on gpui"),
            ));
        }
    }
    Ok(out)
}

fn tree_has_gpui(tree: &str) -> bool {
    tree.lines()
        .any(|line| line.split_whitespace().next() == Some("gpui"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_revisions_usage_and_gpui() {
        assert_eq!(
            rev_from_source("git+https://x/silvestris?rev=abc123#abc123"),
            Some("abc123".to_string()),
            "a git source revision is extracted"
        );
        assert!(
            mentions("use serde::Serialize;", "serde"),
            "a use path counts as usage"
        );
        assert!(
            !mentions("use serde_json::Value;", "serde"),
            "a longer crate name does not count"
        );
        assert!(
            tree_has_gpui("gpui v0.2.2\n  zed\n"),
            "a gpui line is found"
        );
        assert!(
            !tree_has_gpui("gpui_platform v0.1.0\n"),
            "gpui_platform is not gpui"
        );
    }
}
