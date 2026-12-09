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
pub(crate) struct Config {
    pub(crate) keyboard_allowlist: FileList,
    pub(crate) composition_roots: TypeList,
    pub(crate) root_allowlist: EntryList,
    pub(crate) foreign_shas: std::collections::BTreeMap<String, String>,
    pub(crate) mutation_targets: FileList,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct FileList {
    pub(crate) files: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct TypeList {
    pub(crate) types: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct EntryList {
    pub(crate) entries: Vec<String>,
}

impl Config {
    /// Load `xtask/structure.toml`, or the defaults when it is absent.
    pub(crate) fn load(root: &Path) -> Result<Self> {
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
pub(crate) struct Context<'a> {
    pub(crate) root: &'a Path,
    pub(crate) files: &'a [RustFile],
    pub(crate) test_files: &'a BTreeSet<PathBuf>,
    pub(crate) modules: &'a [CrateModules],
    pub(crate) config: &'a Config,
}

impl Context<'_> {
    /// Whether a file is test code.
    pub(crate) fn is_test_file(&self, path: &Path) -> bool {
        self.test_files.contains(path)
    }
}

/// Run every structural rule against `root`.
pub(crate) fn findings(root: &Path) -> Result<Vec<Finding>> {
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
    out.extend(super::s19::check(&context)?);
    out.sort_by(|a, b| (&a.rule, &a.path, &a.item).cmp(&(&b.rule, &b.path, &b.item)));
    out.dedup_by(|a, b| a.key() == b.key());
    Ok(out)
}

/// Options for `cargo xtask structure`.
pub(crate) struct RunOptions<'a> {
    pub(crate) report: bool,
    /// A named non-failing report (`qualified-types`, `imported-functions`, `bool-params`).
    pub(crate) report_kind: Option<&'a str>,
    pub(crate) rule: Option<&'a str>,
    pub(crate) json: bool,
}

/// `cargo xtask structure`: measurements with `--report`, rules otherwise.
pub(crate) fn run(root: &Path, options: &RunOptions<'_>) -> Result<bool> {
    let RunOptions {
        report,
        report_kind,
        rule,
        json,
    } = *options;
    if let Some(kind) = report_kind {
        super::reports::print(root, kind, json)?;
        return Ok(true);
    }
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
pub(crate) fn unique(counts: &mut std::collections::BTreeMap<String, usize>, name: &str) -> String {
    let count = counts.entry(name.to_string()).or_insert(0);
    *count += 1;
    if *count == 1 {
        name.to_string()
    } else {
        format!("{name}#{count}")
    }
}

#[cfg(test)]
pub(crate) use tests::TestContext;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    /// A temporary checkout written from in-memory sources, deleted on drop.
    pub(crate) struct TestContext {
        pub(crate) files: Vec<RustFile>,
        pub(crate) test_files: BTreeSet<PathBuf>,
        pub(crate) modules: Vec<CrateModules>,
        pub(crate) config: Config,
        pub(crate) root: PathBuf,
    }

    impl TestContext {
        /// Write `sources` as `(relative path, contents)` into a fresh directory.
        pub(crate) fn new(sources: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir().join(format!(
                "xtask-rule-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _removed = std::fs::remove_dir_all(&root);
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
        pub(crate) fn context(&self) -> Context<'_> {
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
            let _removed = std::fs::remove_dir_all(&self.root);
        }
    }
}
