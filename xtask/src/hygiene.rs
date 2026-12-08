//! Repository hygiene rules H01-H06.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context as _, Result};

use crate::cargo_steps::git_output;
use crate::report::Finding;
use crate::structure::Config;

/// Run H01-H06.
pub(crate) fn findings(root: &Path, remote: bool) -> Result<Vec<Finding>> {
    let tracked = tracked_files(root)?;
    let config = Config::load(root)?;
    let mut out = Vec::new();
    out.extend(root_allowlist(&tracked, &config));
    out.extend(transcripts(&tracked));
    out.extend(evidence_refs(root, &tracked, &config, remote)?);
    out.extend(encoding(&tracked));
    out.extend(large_files(&tracked));
    out.extend(planned_module_paths(root));
    Ok(out)
}

/// H06: every path in a `(planned)` marker of `ownership.md` names a real
/// module file: a `.rs` file that exists, or the module path `foo::bar` that
/// resolves through a `mod` tree rooted at a crate's `src/`. The map is
/// written before the files exist, so a typo in a future file's name would
/// otherwise go unnoticed until the task that creates it.
fn planned_module_paths(root: &Path) -> Vec<Finding> {
    let record = root.join("docs/architecture/ownership.md");
    let Ok(text) = std::fs::read_to_string(&record) else {
        return Vec::new();
    };
    let Some(tree) = crate::structure::module_files(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, line) in text.lines().enumerate() {
        for token in backticked_tokens(line) {
            let token = token.trim_end_matches(" (planned)");
            if !line.contains(&format!("`{token}` (planned)")) {
                continue;
            }
            let Some(exists) = planned_path_exists(root, &tree, token) else {
                continue;
            };
            if !exists {
                out.push(
                    Finding::new(
                        "H06",
                        "docs/architecture/ownership.md",
                        index + 1,
                        token,
                        1,
                        format!("planned module `{token}` does not resolve"),
                    )
                    .advisory(),
                );
            }
        }
    }
    out
}

/// Every tracked path, relative to the repository root.
pub(crate) fn tracked_files(root: &Path) -> Result<Vec<String>> {
    crate::cargo_steps::git(root, &["ls-files"])
        .map(|text| text.lines().map(str::to_string).collect())
}

fn root_allowlist(tracked: &[String], config: &Config) -> Vec<Finding> {
    let allowed = config
        .root_allowlist
        .entries
        .iter()
        .map(|entry| entry.trim_end_matches('/').to_string())
        .collect::<BTreeSet<_>>();
    let roots = tracked
        .iter()
        .filter_map(|path| path.split('/').next())
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    roots
        .into_iter()
        .filter(|entry| !allowed.contains(entry))
        .map(|entry| {
            Finding::new(
                "H01",
                &entry,
                1,
                &entry,
                1,
                format!("{entry} is not in [root_allowlist]"),
            )
        })
        .collect()
}

fn transcripts(tracked: &[String]) -> Vec<Finding> {
    let mut out = Vec::new();
    for path in tracked {
        let name = path.rsplit('/').next().unwrap_or(path);
        if is_transcript_name(name) {
            out.push(Finding::new(
                "H02",
                path,
                1,
                name,
                1,
                "agent transcript is tracked",
            ));
            continue;
        }
        if !(name.ends_with(".txt") || name.ends_with(".md")) || path.starts_with("docs/chatlog") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let head = text.lines().take(5).collect::<Vec<_>>().join("\n");
        if head.contains("Claude Code v") || head.contains("codex") {
            out.push(Finding::new(
                "H02",
                path,
                1,
                name,
                1,
                "agent transcript is tracked",
            ));
        }
    }
    out
}

/// `YYYY-MM-DD-HHMMSS-*.txt`, `codex-session-*` and `session-*.json`.
fn is_transcript_name(name: &str) -> bool {
    if name.starts_with("codex-session-") {
        return true;
    }
    if name.starts_with("session-") && name.ends_with(".json") {
        return true;
    }
    if name.len() < 22 || !name.ends_with(".txt") {
        return false;
    }
    let stamp = &name[..17];
    let pattern = [
        true, true, true, true, false, true, true, false, true, true, false, true, true, true,
        true, true, true,
    ];
    for (index, expected_digit) in pattern.iter().enumerate() {
        let character = stamp.as_bytes()[index] as char;
        if *expected_digit && !character.is_ascii_digit() {
            return false;
        }
        if !*expected_digit && character != '-' {
            return false;
        }
    }
    true
}

fn evidence_refs(
    root: &Path,
    tracked: &[String],
    config: &Config,
    remote: bool,
) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for path in tracked {
        if !is_evidence_record(path) {
            continue;
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {path}"))?;
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            for token in backticked_tokens(line) {
                if !is_sha(&token)
                    || config
                        .foreign_shas
                        .keys()
                        .any(|foreign| foreign.starts_with(&token) || token.starts_with(foreign))
                {
                    continue;
                }
                let revision = format!("{token}^{{commit}}");
                let status = git_output(root, &["cat-file", "-e", &revision])?;
                if !status.status.success() {
                    out.push(Finding::new(
                        "H03",
                        path,
                        number,
                        &token,
                        1,
                        format!("commit {token} does not resolve"),
                    ));
                }
            }
            if let Some(tag) = tag_reference(line) {
                let local = git_output(
                    root,
                    &["rev-parse", "--verify", &format!("refs/tags/{tag}")],
                )?;
                let mut exists = local.status.success();
                if exists && remote {
                    let listed = crate::cargo_steps::capture(
                        root,
                        "git",
                        &["ls-remote", "--tags", "origin", &tag],
                    )?;
                    exists = !listed.stdout.is_empty();
                }
                if !exists {
                    out.push(Finding::new(
                        "H03",
                        path,
                        number,
                        format!("tag {tag}"),
                        1,
                        format!(
                            "tag {tag} does not exist{}",
                            if remote { " on origin" } else { "" }
                        ),
                    ));
                }
            }
        }
    }
    Ok(out)
}

/// Whether a `(planned)` token names a real module, or `None` when the token
/// is not a module reference (a test name, a symbol). Rust-file tokens carry
/// a path; module tokens carry `crate::path` and resolve through the map.
fn planned_path_exists(
    root: &Path,
    tree: &BTreeSet<(String, Vec<String>)>,
    token: &str,
) -> Option<bool> {
    let is_rust_file = token.ends_with(".rs") && token.starts_with("crates/");
    let is_module = !token.contains('/') && token.contains("::");
    if is_rust_file {
        return Some(root.join(token).is_file());
    }
    if !is_module {
        return None;
    }
    let mut parts = token.split("::");
    let crate_name = parts.next().unwrap_or_default();
    let module: Vec<String> = parts.map(str::to_string).collect();
    Some(tree.contains(&(crate_name.to_owned(), module)))
}

fn is_evidence_record(path: &str) -> bool {
    (path.starts_with("docs/silvestris-0.2.1/") && path.ends_with(".md"))
        || (path.starts_with("docs/4") && path.ends_with(".md"))
        || (path.starts_with("docs/5") && path.ends_with(".md"))
        || path.starts_with("docs/architecture/")
        || path.starts_with("docs/cleanup/")
}

fn backticked_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut inside = false;
    for character in line.chars() {
        if character == '`' {
            if inside {
                tokens.push(current.trim().to_string());
                current.clear();
            }
            inside = !inside;
        } else if inside {
            current.push(character);
        }
    }
    tokens
}

fn is_sha(token: &str) -> bool {
    (7..=40).contains(&token.len())
        && token
            .chars()
            .all(|character| character.is_ascii_digit() || ('a'..='f').contains(&character))
}

fn tag_reference(line: &str) -> Option<String> {
    let start = line.find("tag `")? + 5;
    let rest = &line[start..];
    let end = rest.find('`')?;
    Some(rest[..end].to_string())
}

fn encoding(tracked: &[String]) -> Vec<Finding> {
    let mut out = Vec::new();
    for path in tracked {
        let relevant =
            (path.ends_with(".rs") || path.ends_with(".md")) && !path.starts_with("docs/chatlog");
        if !relevant {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let mojibake = ['\u{00e2}', '\u{00c3}']
            .iter()
            .find_map(|lead| text.match_indices(*lead).next());
        if let Some((index, _)) = mojibake {
            let line = text[..index].lines().count() + 1;
            out.push(Finding::new(
                "H04",
                path,
                line,
                "mojibake",
                1,
                "mojibake (UTF-8 decoded twice)",
            ));
        }
    }
    out
}

fn large_files(tracked: &[String]) -> Vec<Finding> {
    let mut out = Vec::new();
    for path in tracked {
        if path == "lotus.png" || path == "lotus.webp" {
            continue;
        }
        // The pre-migration chat logs are grandfathered by name (A5 avoidables);
        // removing them is the owner's call.
        if path.starts_with("docs/chatlog") {
            continue;
        }
        if path.starts_with("docs/") && path.contains("/evidence/") {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        if metadata.len() > 1024 * 1024 {
            out.push(Finding::new(
                "H05",
                path,
                1,
                path,
                metadata.len(),
                format!("tracked file is {} bytes, over 1 MiB", metadata.len()),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_transcript_names_and_evidence_tokens() {
        assert!(
            is_transcript_name("2026-12-05-091716-read-docs.txt"),
            "a dated transcript name matches"
        );
        assert!(
            !is_transcript_name("notes.txt"),
            "an ordinary text file does not"
        );
        assert!(
            !is_transcript_name("session-2db3d9bf.md"),
            "a markdown session note is not a json transcript"
        );
        assert!(is_sha("46f7244"), "a seven-digit commit is a SHA token");
        assert!(
            !is_sha("cb3fd8a…"),
            "an ellipsized SHA is not a resolvable token"
        );
        assert_eq!(
            tag_reference("see tag `rollback-1` here"),
            Some("rollback-1".to_string()),
            "tag references are extracted"
        );
        assert_eq!(
            backticked_tokens("`46f7244` and `x`"),
            vec!["46f7244", "x"],
            "backticked tokens are extracted"
        );
    }

    #[test]
    fn planned_tokens_resolve_against_files_and_the_module_tree() {
        let mut tree = BTreeSet::new();
        tree.insert((
            "lotus_desktop".to_string(),
            vec!["workspace_pane".to_string()],
        ));
        tree.insert((
            "lotus_desktop".to_string(),
            vec!["workspace_pane".to_string(), "guest_input".to_string()],
        ));
        assert_eq!(
            planned_path_exists(Path::new("/repo"), &tree, "lotus_desktop::workspace_pane"),
            Some(true),
            "a module in the map exists"
        );
        assert_eq!(
            planned_path_exists(Path::new("/repo"), &tree, "lotus_desktop::workspace_panel"),
            Some(false),
            "a module absent from the map does not exist"
        );
        assert_eq!(
            planned_path_exists(Path::new("/repo"), &tree, "tests::a_test_name"),
            Some(false),
            "a crate the map does not know cannot be resolved"
        );
        assert_eq!(
            planned_path_exists(Path::new("/repo"), &tree, "InspectionRequest"),
            None,
            "a symbol token is not a module reference"
        );
        assert_eq!(
            planned_path_exists(Path::new("/repo"), &tree, "crates/desktop/src/absent.rs"),
            Some(false),
            "a planned Rust file must exist on disk"
        );
    }
}
