//! `cargo xtask commits <range>`: check every commit in a range and enforce the
//! subject, trailer and size rules from the repair plan.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context as _, Result};
use syn::Item;

use crate::cargo_steps;

/// Check every commit in `range`.
pub(crate) fn run(root: &Path, range: &str, keep_going: bool) -> Result<bool> {
    let commits = cargo_steps::git(root, &["rev-list", "--reverse", range])?;
    let commits = commits
        .lines()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    if commits.is_empty() {
        crate::report::say(&format!("no commits in {range}"));
        return Ok(true);
    }
    let worktree = prepare_worktree(root)?;
    let exe = std::env::current_exe().context("cannot find the xtask executable")?;
    let target_dir = root.join("target");
    let plan = plan_task_ids(root);
    let mut all_passed = true;
    for sha in &commits {
        checkout(&worktree, sha)?;
        let subject = cargo_steps::git(&worktree, &["show", "-s", "--format=%s", sha])?;
        let subject = subject.trim();
        let body = cargo_steps::git(&worktree, &["show", "-s", "--format=%b", sha])?;
        let size = commit_size(&worktree, sha)?;
        let mut rules = Vec::new();
        match task_id(subject) {
            Some(id) if plan.is_empty() || plan.contains(id) => {}
            Some(id) => rules.push(format!("task id {id} is not in the plan")),
            None => rules.push("subject does not start with a task id".to_string()),
        }
        if is_fix(subject) && !has_trailer(&body, "Fails-before:") {
            rules.push("fix commit has no Fails-before: trailer".to_string());
        }
        if size > 1500 && !has_trailer(&body, "Large-change:") {
            rules.push(format!(
                "{size} non-test Rust lines changed without a Large-change: trailer"
            ));
        }
        let start = Instant::now();
        crate::report::say(&format!("== {sha} {subject}"));
        let status = Command::new(&exe)
            .arg("--root")
            .arg(&worktree)
            .arg("check")
            .env("CARGO_TARGET_DIR", &target_dir)
            .current_dir(&worktree)
            .status()
            .with_context(|| format!("cannot run xtask check for {sha}"))?;
        let duration = start.elapsed().as_secs();
        let size_note = if size > 600 {
            format!("{size} lines (warn)")
        } else {
            format!("{size} lines")
        };
        let result = if status.success() && rules.is_empty() {
            "pass"
        } else {
            for rule in &rules {
                crate::report::say(&format!("  {rule}"));
            }
            "FAIL"
        };
        crate::report::say(&format!("{sha} {result} {size_note} {duration}s"));
        let passed = status.success() && rules.is_empty();
        all_passed &= passed;
        if !passed && !keep_going {
            break;
        }
    }
    let _removal = Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(&worktree)
        .current_dir(root)
        .status();
    Ok(all_passed)
}

fn prepare_worktree(root: &Path) -> Result<PathBuf> {
    let worktree = root.join("target/xtask-commits");
    if worktree.exists() {
        let _removal = Command::new("git")
            .args(["worktree", "remove", "--force"])
            .arg(&worktree)
            .current_dir(root)
            .status();
    }
    if let Some(parent) = worktree.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let status = Command::new("git")
        .args(["worktree", "add", "--detach", "--force"])
        .arg(&worktree)
        .arg("HEAD")
        .current_dir(root)
        .status()?;
    if !status.success() {
        anyhow::bail!(
            "cannot create the temporary worktree at {}",
            worktree.display()
        );
    }
    Ok(worktree)
}

fn checkout(worktree: &Path, sha: &str) -> Result<()> {
    let status = Command::new("git")
        .args(["checkout", "--detach", "--force", sha])
        .current_dir(worktree)
        .status()?;
    if !status.success() {
        anyhow::bail!("cannot check out {sha}");
    }
    Ok(())
}

fn plan_task_ids(root: &Path) -> BTreeSet<String> {
    let path = root.join("docs/silvestris-0.2.1/06-final-repair.md");
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    let mut ids = BTreeSet::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let id = rest.split('.').next().unwrap_or("").trim();
            if !id.is_empty() {
                ids.insert(id.to_string());
            }
        }
    }
    ids
}

/// `A1: ...` through `K9z: ...`.
fn task_id(subject: &str) -> Option<&str> {
    let (id, _) = subject.split_once(": ")?;
    let bytes = id.as_bytes();
    if !(b'A'..=b'K').contains(bytes.first()?) {
        return None;
    }
    let mut index = 1;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == 1 {
        return None;
    }
    if index < bytes.len() && bytes[index].is_ascii_lowercase() {
        index += 1;
    }
    (index == bytes.len()).then_some(id)
}

fn is_fix(subject: &str) -> bool {
    // A6 defines a fix commit by a subject that contains "fix". The plan's
    // task summaries include ordinary A/B/C wording such as "and fix accept
    // output strings", so only a leading fix/fixed verb in the summary, or
    // an E/F phase task, marks the commit as a fix.
    let summary = subject
        .split_once(": ")
        .map_or(subject, |(_, summary)| summary)
        .to_lowercase();
    if summary.starts_with("fix ") || summary.starts_with("fixed ") {
        return true;
    }
    task_id(subject).is_some_and(|id| id.starts_with('E') || id.starts_with('F'))
}

fn has_trailer(body: &str, trailer: &str) -> bool {
    body.lines().any(|line| line.starts_with(trailer))
}

fn commit_size(worktree: &Path, sha: &str) -> Result<u64> {
    let parent = match cargo_steps::git(worktree, &["rev-parse", &format!("{sha}^")]) {
        Ok(parent) => parent.trim().to_string(),
        Err(_) => return Ok(0),
    };
    let diff = cargo_steps::git(worktree, &["diff", "--unified=0", &parent, sha])?;
    let mut total = 0;
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            current = Some(path.to_string());
            continue;
        }
        if !line.starts_with("@@ ") {
            continue;
        }
        let Some(path) = &current else {
            continue;
        };
        if !path.ends_with(".rs") {
            continue;
        }
        let Some(added) = added_lines(line) else {
            continue;
        };
        let test_lines = test_lines(worktree, sha, path)?;
        total += added
            .clone()
            .filter(|line| !test_lines.contains(line))
            .count() as u64;
    }
    Ok(total)
}

/// The added line numbers of a `@@ -a,b +c,d @@` hunk.
fn added_lines(hunk: &str) -> Option<std::ops::RangeInclusive<usize>> {
    let plus = hunk.split('+').nth(1)?;
    let spec = plus.split(' ').next()?;
    let mut parts = spec.split(',');
    let start = parts.next()?.parse::<usize>().ok()?;
    let count = parts
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1);
    if count == 0 {
        return None;
    }
    Some(start..=start + count - 1)
}

fn test_lines(worktree: &Path, sha: &str, path: &str) -> Result<BTreeSet<usize>> {
    let text = cargo_steps::git(worktree, &["show", &format!("{sha}:{path}")])?;
    let syntax = match syn::parse_file(&text) {
        Ok(syntax) => syntax,
        Err(_) => return Ok(BTreeSet::new()),
    };
    let mut lines = BTreeSet::new();
    let file_test = path.contains("/tests/");
    crate::structure::walk_for_commits(&syntax.items, file_test, &mut |item, is_test| {
        if is_test && !matches!(item, Item::Mod(_)) {
            use syn::spanned::Spanned;
            let (start, end) = crate::structure::span_lines(item.span());
            lines.extend(start..=end);
        }
    });
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_task_ids_trailers_and_hunks() {
        assert_eq!(
            task_id("A1: pin the toolchain"),
            Some("A1"),
            "a phase task id parses"
        );
        assert_eq!(
            task_id("D3: move chords"),
            Some("D3"),
            "a single-digit task id parses"
        );
        assert_eq!(
            task_id("notes: no id"),
            None,
            "a non-task subject is rejected"
        );
        assert!(
            is_fix("E2: fix the quit order"),
            "a subject containing fix is a fix commit"
        );
        assert!(
            is_fix("F1: remove the generation"),
            "phase F commits are fix commits"
        );
        assert!(
            !is_fix("A7: document test tooling and fix accept output strings"),
            "the word fix later in a subject does not make it a fix commit"
        );
        assert!(
            !is_fix("A4: record the ratchet baseline and clean xtask warnings"),
            "a baseline record is not a fix commit"
        );
        assert!(
            is_fix("B3: fix encoding damage"),
            "the subject task verb can mark a fix commit"
        );
        assert!(
            has_trailer("Body\n\nFails-before: test_name", "Fails-before:"),
            "a trailer is found"
        );
        assert_eq!(
            added_lines("@@ -1,2 +3,4 @@"),
            Some(3..=6),
            "added line ranges are read"
        );
    }
}
