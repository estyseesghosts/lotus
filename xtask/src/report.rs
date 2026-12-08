//! Findings shared by every check, printed as `RULE path:line message` or as
//! JSON lines for CI annotations.

use serde::Serialize;

/// One rule violation or measurement.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Finding {
    pub(crate) rule: String,
    pub(crate) path: String,
    pub(crate) line: usize,
    pub(crate) message: String,
    /// Stable ratchet key within `(rule, path)`; never a line number.
    #[serde(skip)]
    pub(crate) item: String,
    /// Measured value for the ratchet (1 for boolean rules).
    #[serde(skip)]
    pub(crate) value: u64,
    /// Printed, but not a gate: a reference that may legitimately name a file
    /// a later task has not created yet.
    #[serde(skip)]
    pub(crate) advisory: bool,
}

impl Finding {
    pub(crate) fn new(
        rule: impl Into<String>,
        path: impl Into<String>,
        line: usize,
        item: impl Into<String>,
        value: u64,
        message: impl Into<String>,
    ) -> Self {
        Self {
            rule: rule.into(),
            path: path.into(),
            line,
            message: message.into(),
            item: item.into(),
            value,
            advisory: false,
        }
    }

    /// Ratchet key: `RULE path item`.
    pub(crate) fn key(&self) -> String {
        format!("{} {} {}", self.rule, self.path, self.item)
    }

    /// Printed but not failing: a reference to a file a later task has not
    /// created yet.
    pub(crate) fn advisory(mut self) -> Self {
        self.advisory = true;
        self
    }

    /// Whether this finding blocks the gate.
    pub(crate) fn blocks(&self) -> bool {
        !self.advisory
    }
}

/// The findings that block the gate.
pub(crate) fn gating(findings: &[Finding]) -> Vec<Finding> {
    findings
        .iter()
        .filter(|finding| finding.blocks())
        .cloned()
        .collect()
}

/// Print one progress or result line. xtask is a reporting tool; this is
/// the only sanctioned `println!` in the crate.
#[expect(
    clippy::print_stdout,
    reason = "xtask reports directly to the terminal; findings also go through emit"
)]
pub(crate) fn say(line: &str) {
    println!("{line}");
}

/// Print findings in human or JSON-line form.
pub(crate) fn emit(findings: &[Finding], json: bool) {
    for finding in findings {
        if json {
            match serde_json::to_string(finding) {
                Ok(line) => say(&line),
                Err(error) => eprintln!("xtask: cannot encode finding: {error}"),
            }
        } else {
            say(&format!(
                "{} {}:{} {}",
                finding.rule, finding.path, finding.line, finding.message
            ));
        }
    }
}
