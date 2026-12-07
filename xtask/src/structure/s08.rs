//! S08: `use super::X` may name only an item the ancestor defines or publicly
//! re-exports. A private import in the parent does not count.

use anyhow::Result;

use super::context::Context;
use super::module_map::ModuleInfo;
use super::source;
use crate::report::Finding;
use std::collections::BTreeMap;

/// Check S08.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for krate in context.modules {
        let trees = krate.lib.iter().chain(krate.bins.iter());
        for tree in trees {
            for module in tree.modules.values() {
                for record in &module.uses {
                    check_record(&module.path, &tree.modules, record, &mut out);
                }
            }
        }
    }
    Ok(out)
}

fn check_record(
    module_path: &[String],
    modules: &BTreeMap<Vec<String>, ModuleInfo>,
    record: &super::module_map::UseRecord,
    out: &mut Vec<Finding>,
) {
    for raw in source::use_paths(&record.tree) {
        let path = raw.split(" as ").next().unwrap_or(&raw).to_string();
        let segments = path.split("::").collect::<Vec<_>>();
        if segments.last() == Some(&"*") {
            continue;
        }
        let supers = segments
            .iter()
            .take_while(|segment| **segment == "super")
            .count();
        if supers == 0 {
            continue;
        }
        if supers > module_path.len() {
            out.push(Finding::new(
                "S08",
                record_file(modules, module_path).as_str(),
                record.line,
                &path,
                1,
                format!("{path} goes above the crate root"),
            ));
            continue;
        }
        let ancestor = &module_path[..module_path.len() - supers];
        let Some(info) = modules.get(ancestor) else {
            continue;
        };
        let Some(name) = segments.get(supers) else {
            continue;
        };
        if info.defs.contains(*name) || info.public_uses.contains(*name) {
            continue;
        }
        let reason = if info.private_uses.contains(*name) {
            "is only privately imported by the parent"
        } else {
            "is not defined or re-exported by the parent"
        };
        out.push(Finding::new(
            "S08",
            record_file(modules, module_path),
            record.line,
            &path,
            1,
            format!("super::{name} {reason}"),
        ));
    }
}

fn record_file(modules: &BTreeMap<Vec<String>, ModuleInfo>, path: &[String]) -> String {
    modules
        .get(path)
        .map(|info| info.file.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    #[test]
    fn flags_super_imports_of_private_parent_items() {
        let bad = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            (
                "crates/x/src/lib.rs",
                "mod child;\nuse std::fmt::Debug as Hidden;\n",
            ),
            ("crates/x/src/child.rs", "use super::Hidden;\n"),
        ]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "a privately imported parent item is flagged"
        );
        let good = TestContext::new(&[
            (
                "crates/x/Cargo.toml",
                "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
            ),
            ("crates/x/src/lib.rs", "mod child;\npub struct Visible;\n"),
            ("crates/x/src/child.rs", "use super::Visible;\n"),
        ]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "a parent definition passes"
        );
    }
}
