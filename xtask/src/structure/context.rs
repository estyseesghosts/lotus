//! Shared context for the structural rules: the parsed workspace, the test
//! classification, the module map and `xtask/structure.toml`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::Deserialize;

use super::module_map::{self, CrateModules};
use super::source::{self, RustFile};
use crate::report::Finding;

/// `xtask/structure.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub keyboard_allowlist: FileList,
    pub composition_roots: TypeList,
    pub root_allowlist: EntryList,
    pub foreign_shas: std::collections::BTreeMap<String, String>,
    pub mutation_targets: FileList,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct FileList {
    pub files: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TypeList {
    pub types: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct EntryList {
    pub entries: Vec<String>,
}

impl Config {
    /// Load `xtask/structure.toml`, or the defaults when it is absent.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join("xtask/structure.toml");
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))
    }
}

/// Everything a rule may read.
pub struct Context<'a> {
    pub root: &'a Path,
    pub files: &'a [RustFile],
    pub test_files: &'a BTreeSet<PathBuf>,
    pub modules: &'a [CrateModules],
    pub config: &'a Config,
}

impl Context<'_> {
    /// Whether a file is test code.
    pub fn is_test_file(&self, path: &Path) -> bool {
        self.test_files.contains(path)
    }
}

/// Run every structural rule against `root`.
pub fn findings(root: &Path) -> Result<Vec<Finding>> {
    let files = source::discover(root)?;
    let test_files = source::test_files(&files);
    let modules = module_map::build(root, &files)?;
    let config = Config::load(root)?;
    let context = Context {
        root,
        files: &files,
        test_files: &test_files,
        modules: &modules,
        config: &config,
    };
    let mut out = Vec::new();
    out.extend(super::s01::check(&context)?);
    out.extend(super::s02::check(&context)?);
    out.extend(super::s03::check(&context)?);
    out.extend(super::s04::check(&context)?);
    out.extend(super::s05::check(&context)?);
    out.extend(super::s06::check(&context)?);
    out.extend(super::s07::check(&context)?);
    out.extend(super::s08::check(&context)?);
    out.extend(super::s09::check(&context)?);
    out.extend(super::s10::check(&context)?);
    out.extend(super::s11::check(&context)?);
    out.extend(super::s12::check(&context)?);
    out.extend(super::s13::check(&context)?);
    out.extend(super::s14::check(&context)?);
    out.extend(super::s15::check(&context)?);
    out.extend(super::s16::check(&context)?);
    out.extend(super::s17::check(&context)?);
    out.extend(super::s18::check(&context)?);
    out.sort_by(|a, b| (&a.rule, &a.path, &a.item).cmp(&(&b.rule, &b.path, &b.item)));
    out.dedup_by(|a, b| a.key() == b.key());
    Ok(out)
}

/// `cargo xtask structure`: measurements with `--report`, rules otherwise.
pub fn run(root: &Path, report: bool, rule: Option<&str>, json: bool) -> Result<bool> {
    if report {
        super::measure::print(root, rule, json)?;
        return Ok(true);
    }
    let mut findings = findings(root)?;
    if let Some(rule) = rule {
        findings.retain(|finding| finding.rule == rule);
    }
    crate::report::emit(&findings, json);
    Ok(findings.is_empty())
}

/// Make a ratchet item unique within its file by appending an occurrence count.
pub fn unique(counts: &mut std::collections::BTreeMap<String, usize>, name: &str) -> String {
    let count = counts.entry(name.to_string()).or_insert(0);
    *count += 1;
    if *count == 1 {
        name.to_string()
    } else {
        format!("{name}#{count}")
    }
}

#[cfg(test)]
pub use tests::TestContext;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    /// A temporary checkout written from in-memory sources, deleted on drop.
    pub struct TestContext {
        pub files: Vec<RustFile>,
        pub test_files: BTreeSet<PathBuf>,
        pub modules: Vec<CrateModules>,
        pub config: Config,
        pub root: PathBuf,
    }

    impl TestContext {
        /// Write `sources` as `(relative path, contents)` into a fresh directory.
        pub fn new(sources: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir().join(format!(
                "xtask-rule-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            for (rel, text) in sources {
                let path = root.join(rel);
                std::fs::create_dir_all(path.parent().expect("a source has a parent"))
                    .expect("create test directory");
                std::fs::write(path, text).expect("write test source");
            }
            let files = source::discover(&root).expect("discover test sources");
            let test_files = source::test_files(&files);
            let modules = module_map::build(&root, &files).expect("build test modules");
            Self {
                files,
                test_files,
                modules,
                config: Config::default(),
                root,
            }
        }

        /// Borrow the fields as a rule context.
        pub fn context(&self) -> Context<'_> {
            Context {
                root: &self.root,
                files: &self.files,
                test_files: &self.test_files,
                modules: &self.modules,
                config: &self.config,
            }
        }
    }

    impl Drop for TestContext {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
