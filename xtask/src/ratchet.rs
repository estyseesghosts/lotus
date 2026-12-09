//! The ratchet: `xtask/baseline.toml` records every known violation. A new
//! violation fails, a worse one fails, and an improved one fails until the
//! baseline is lowered with `cargo xtask ratchet --update`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::report::Finding;

/// `xtask/baseline.toml`.
#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Baseline {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) structure: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) clippy: BTreeMap<String, u64>,
    #[serde(default)]
    pub(crate) coverage: BTreeMap<String, f64>,
}

/// Read the baseline, or an empty one.
pub(crate) fn load(root: &Path) -> Result<Baseline> {
    let path = root.join("xtask/baseline.toml");
    if !path.is_file() {
        return Ok(Baseline::default());
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))
}

fn save(root: &Path, baseline: &Baseline) -> Result<()> {
    let path = root.join("xtask/baseline.toml");
    let text = toml::to_string_pretty(baseline)?;
    std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Every current structural, hygiene and dependency finding.
pub(crate) fn current_findings(root: &Path) -> Result<Vec<Finding>> {
    let mut findings = crate::structure::findings(root)?;
    findings.extend(crate::hygiene::findings(root, false)?);
    findings.extend(crate::deps::findings(root)?);
    Ok(findings)
}

/// Findings that enter the baseline; advisories never do.
fn baseline_findings(findings: &[Finding]) -> Vec<Finding> {
    findings
        .iter()
        .filter(|finding| finding.blocks())
        .cloned()
        .collect()
}

/// One `xtask/exceptions.toml` entry: a permanent, reviewed exception.
#[derive(Debug, Deserialize)]
pub(crate) struct Exception {
    pub(crate) rule: String,
    pub(crate) file: String,
    pub(crate) item: String,
    pub(crate) reason: String,
    pub(crate) gsg: String,
}

#[derive(Debug, Default, Deserialize)]
struct ExceptionsFile {
    #[serde(default)]
    exceptions: Vec<Exception>,
}

fn style_guide_anchors(root: &Path) -> Result<BTreeSet<String>> {
    for candidate in [
        "docs/reference/rust_style_guide.html",
        "rust_style_guide.html",
    ] {
        let path = root.join(candidate);
        if let Ok(text) = std::fs::read_to_string(&path) {
            let mut anchors = BTreeSet::new();
            for part in text.split("id=\"") {
                if let Some(end) = part.find('"') {
                    anchors.insert(part[..end].to_string());
                }
            }
            return Ok(anchors);
        }
    }
    bail!("style guide copy not found (docs/reference/rust_style_guide.html)");
}

/// Read `xtask/exceptions.toml`, or an empty list.
fn load_exceptions(root: &Path) -> Result<Vec<Exception>> {
    let path = root.join("xtask/exceptions.toml");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let file: ExceptionsFile =
        toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))?;
    Ok(file.exceptions)
}

/// The reviewed exceptions as ratchet keys: `RULE file item` for structure
/// findings, `lint file` for clippy entries (whose item is documentation; the
/// clippy ratchet counts one lint per file).
fn exception_keys(root: &Path) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    Ok(exception_keys_from(&load_exceptions(root)?))
}

fn exception_keys_from(entries: &[Exception]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut structure = BTreeSet::new();
    let mut clippy = BTreeSet::new();
    for entry in entries {
        if entry.rule.starts_with("clippy::") {
            clippy.insert(format!("{} {}", entry.rule, entry.file));
        } else {
            structure.insert(format!("{} {} {}", entry.rule, entry.file, entry.item));
        }
    }
    (structure, clippy)
}

/// Validate `xtask/exceptions.toml`: every `gsg` must be an anchor in the
/// style-guide copy, and no entry may excuse S01.
pub(crate) fn check_exceptions(root: &Path) -> Result<Vec<Finding>> {
    let anchors = style_guide_anchors(root)?;
    let mut out = Vec::new();
    for entry in &load_exceptions(root)? {
        if entry.rule == "S01" {
            out.push(Finding::new(
                "RATCHET",
                "xtask/exceptions.toml",
                1,
                &entry.file,
                1,
                format!("S01 exemptions are not allowed ({})", entry.item),
            ));
        }
        if !anchors.contains(&entry.gsg) {
            out.push(Finding::new(
                "RATCHET",
                "xtask/exceptions.toml",
                1,
                &entry.file,
                1,
                format!(
                    "gsg anchor {} is not in the style guide copy (reason: {})",
                    entry.gsg, entry.reason
                ),
            ));
        }
    }
    Ok(out)
}

/// Keep only the findings the baseline does not already excuse, and report
/// baselined findings that are gone or smaller.
pub(crate) fn gate(root: &Path, findings: &[Finding]) -> Result<Vec<Finding>> {
    let (excepted, _) = exception_keys(root)?;
    let findings: Vec<Finding> = baseline_findings(findings)
        .into_iter()
        .filter(|finding| !excepted.contains(&finding.key()))
        .collect();
    let findings = &findings;
    let baseline = load(root)?;
    let current: BTreeMap<String, u64> = findings
        .iter()
        .map(|finding| (finding.key(), finding.value))
        .collect();
    let mut failures = Vec::new();
    for finding in findings {
        match baseline.structure.get(&finding.key()) {
            Some(base) if finding.value > *base => failures.push(Finding::new(
                "RATCHET",
                &finding.path,
                finding.line,
                &finding.item,
                finding.value,
                format!(
                    "{} worsened from {base} to {}; fix it or split the task",
                    finding.key(),
                    finding.value
                ),
            )),
            Some(_) => {}
            None => failures.push(finding.clone()),
        }
    }
    for (key, value) in &baseline.structure {
        if excepted.contains(key) {
            continue;
        }
        match current.get(key) {
            None => failures.push(Finding::new(
                "RATCHET",
                "",
                0,
                key,
                *value,
                format!("{key} is gone; run cargo xtask ratchet --update"),
            )),
            Some(now) if now < value => failures.push(Finding::new(
                "RATCHET",
                "",
                0,
                key,
                *now,
                format!("{key} improved from {value} to {now}; run cargo xtask ratchet --update"),
            )),
            Some(_) => {}
        }
    }
    Ok(failures)
}

/// What `cargo xtask ratchet` should do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Init,
    Update,
    Check,
}

/// `cargo xtask ratchet`: init, update or check the clippy half.
pub(crate) fn run(root: &Path, mode: Mode) -> Result<bool> {
    if mode == Mode::Init {
        let findings = current_findings(root)?;
        let (clippy, errors) = clippy_counts(root)?;
        if !errors.is_empty() {
            for error in errors {
                crate::report::say(&format!("X-CLIPPY {error}"));
            }
            return Ok(false);
        }
        let baseline = Baseline {
            structure: baseline_findings(&findings)
                .iter()
                .map(|finding| (finding.key(), finding.value))
                .collect(),
            clippy,
            coverage: load(root)?.coverage,
        };
        save(root, &baseline)?;
        crate::report::say(&format!(
            "wrote xtask/baseline.toml with {} entries",
            baseline.structure.len()
        ));
        return Ok(true);
    }
    if mode == Mode::Update {
        let old = load(root)?;
        let findings = current_findings(root)?;
        let (clippy, errors) = clippy_counts(root)?;
        if !errors.is_empty() {
            for error in errors {
                crate::report::say(&format!("X-CLIPPY {error}"));
            }
            return Ok(false);
        }
        let (excepted_structure, excepted_clippy) = exception_keys(root)?;
        let mut structure = BTreeMap::new();
        for finding in &baseline_findings(&findings) {
            let key = finding.key();
            if excepted_structure.contains(&key) {
                continue;
            }
            if !old.structure.contains_key(&key) {
                bail!("refusing to add {key}; a ratchet update may only remove or lower entries");
            }
            if finding.value > old.structure[&key] {
                bail!("refusing to raise {key}; a ratchet update may only remove or lower entries");
            }
            structure.insert(key, finding.value);
        }
        let mut clippy_baseline = BTreeMap::new();
        for (key, value) in clippy {
            if excepted_clippy.contains(&key) {
                continue;
            }
            if !old.clippy.contains_key(&key) {
                bail!("refusing to add clippy {key}");
            }
            if value > old.clippy[&key] {
                bail!("refusing to raise clippy {key}");
            }
            clippy_baseline.insert(key, value);
        }
        save(
            root,
            &Baseline {
                structure,
                clippy: clippy_baseline,
                coverage: old.coverage,
            },
        )?;
        crate::report::say("lowered xtask/baseline.toml");
        return Ok(true);
    }
    let findings = current_findings(root)?;
    let mut failures = gate(root, &findings)?;
    failures.extend(check_clippy(root)?);
    crate::report::emit(&failures, false);
    Ok(failures.is_empty())
}

/// Run clippy once and return `(lint file) -> count` plus compiler errors.
pub(crate) fn clippy_counts(root: &Path) -> Result<(BTreeMap<String, u64>, Vec<String>)> {
    crate::report::say("$ cargo clippy --locked --workspace --all-targets --message-format=json");
    let output = Command::new("cargo")
        .args([
            "clippy",
            "--locked",
            "--workspace",
            "--all-targets",
            "--message-format=json",
        ])
        .current_dir(root)
        .output()
        .context("cannot run cargo clippy")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut errors = Vec::new();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("reason").and_then(|reason| reason.as_str()) != Some("compiler-message") {
            continue;
        }
        let message = &value["message"];
        let level = message["level"].as_str().unwrap_or("");
        if level == "error" {
            errors.push(
                message["message"]
                    .as_str()
                    .unwrap_or("clippy error")
                    .to_string(),
            );
            continue;
        }
        if level != "warning" {
            continue;
        }
        let lint = message["code"]["code"].as_str().unwrap_or("unknown");
        let spans = message["spans"].as_array();
        let span = spans
            .and_then(|spans| {
                spans
                    .iter()
                    .find(|span| span["is_primary"].as_bool() == Some(true))
            })
            .or_else(|| spans.and_then(|spans| spans.first()));
        let file = span
            .and_then(|span| span["file_name"].as_str())
            .unwrap_or("<unknown>");
        *counts.entry(format!("{lint} {file}")).or_insert(0) += 1;
    }
    Ok((counts, errors))
}

/// Compare clippy against `[clippy]` in the baseline.
pub(crate) fn check_clippy(root: &Path) -> Result<Vec<Finding>> {
    let baseline = load(root)?;
    let (_, excepted) = exception_keys(root)?;
    let (counts, errors) = clippy_counts(root)?;
    let mut failures = Vec::new();
    for error in errors {
        failures.push(Finding::new("X-CLIPPY", ".", 0, "compiler-error", 1, error));
    }
    for (key, count) in &counts {
        if excepted.contains(key) {
            continue;
        }
        let (lint, file) = key.split_once(' ').unwrap_or((key.as_str(), ""));
        match baseline.clippy.get(key) {
            Some(base) if count > base => failures.push(Finding::new(
                "X-CLIPPY",
                file,
                0,
                lint,
                *count,
                format!("{lint} count rose from {base} to {count}"),
            )),
            Some(_) => {}
            None => failures.push(Finding::new(
                "X-CLIPPY",
                file,
                0,
                lint,
                *count,
                format!("new clippy warning {lint} x{count}"),
            )),
        }
    }
    for (key, base) in &baseline.clippy {
        if excepted.contains(key) {
            continue;
        }
        let (lint, file) = key.split_once(' ').unwrap_or((key.as_str(), ""));
        match counts.get(key) {
            None => failures.push(Finding::new(
                "X-CLIPPY",
                file,
                0,
                lint,
                *base,
                format!("{lint} is gone; run cargo xtask ratchet --update"),
            )),
            Some(now) if now < base => failures.push(Finding::new(
                "X-CLIPPY",
                file,
                0,
                lint,
                *now,
                format!("{lint} fell from {base} to {now}; run cargo xtask ratchet --update"),
            )),
            Some(_) => {}
        }
    }
    Ok(failures)
}

/// Record the measured coverage percentages in `[coverage]`.
pub(crate) fn record_coverage(root: &Path, coverage: BTreeMap<String, f64>) -> Result<()> {
    let mut baseline = load(root)?;
    baseline.coverage = coverage;
    save(root, &baseline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exception_entries_parse_with_reason() {
        let text = "exceptions = [{ rule = \"S04\", file = \"x.rs\", item = \"T\", reason = \"facade\", gsg = \"apply-api-design-rules-in-context\" }]";
        let parsed: ExceptionsFile = toml::from_str(text).expect("exception file parses");
        assert_eq!(parsed.exceptions.len(), 1, "one exception entry parsed");
        assert_eq!(
            parsed.exceptions[0].reason, "facade",
            "the reason is retained for review"
        );
    }

    #[test]
    fn exceptions_become_ratchet_keys() {
        let text = r#"exceptions = [
            { rule = "S04", file = "x.rs", item = "T", reason = "facade", gsg = "apply-api-design-rules-in-context" },
            { rule = "clippy::too_many_lines", file = "y.rs", item = "render", reason = "one match", gsg = "apply-api-design-rules-in-context" },
        ]"#;
        let parsed: ExceptionsFile = toml::from_str(text).expect("exception file parses");
        let (structure, clippy) = exception_keys_from(&parsed.exceptions);
        assert!(
            structure.contains("S04 x.rs T"),
            "structure key is rule, file and item"
        );
        assert!(
            clippy.contains("clippy::too_many_lines y.rs"),
            "clippy key is lint and file"
        );
    }

    #[test]
    fn baseline_round_trips_through_toml() {
        let mut baseline = Baseline::default();
        baseline
            .structure
            .insert("S03 crates/x/src/a.rs go".to_string(), 90);
        baseline
            .clippy
            .insert("clippy::unwrap_used crates/x/src/a.rs".to_string(), 2);
        baseline.coverage.insert("lotus-session".to_string(), 61.5);
        let text = toml::to_string_pretty(&baseline).unwrap();
        let parsed: Baseline = toml::from_str(&text).unwrap();
        assert_eq!(
            parsed.structure["S03 crates/x/src/a.rs go"], 90,
            "structure entries round-trip"
        );
        assert_eq!(
            parsed.clippy["clippy::unwrap_used crates/x/src/a.rs"], 2,
            "clippy entries round-trip"
        );
        assert_eq!(
            parsed.coverage["lotus-session"], 61.5,
            "coverage entries round-trip"
        );
    }
}
