//! S05: at most 800 production lines per file. A backstop behind S01-S04.

use std::collections::BTreeSet;

use anyhow::Result;
use syn::Item;

use super::context::Context;
use super::source;
use crate::report::Finding;

/// Check S05.
pub(crate) fn check(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut out = Vec::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        let mut lines = BTreeSet::new();
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test || matches!(item, Item::Mod(_)) {
                return;
            }
            use syn::spanned::Spanned;
            let (start, end) = source::span_lines(item.span());
            lines.extend(start..=end);
        });
        let count = lines.len();
        if count > 800 {
            out.push(Finding::new(
                "S05",
                &file.rel,
                1,
                "production-lines",
                count as u64,
                format!("{count} production lines, over 800"),
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structure::context::TestContext;

    fn file_with(constants: usize) -> String {
        (0..constants)
            .map(|n| format!("const C{n}: usize = {n};\n"))
            .collect()
    }

    #[test]
    fn flags_only_files_over_eight_hundred_production_lines() {
        let bad = file_with(801);
        let bad = TestContext::new(&[("crates/x/src/a.rs", &bad)]);
        assert_eq!(
            check(&bad.context()).unwrap().len(),
            1,
            "801 production lines is flagged"
        );
        let good = file_with(800);
        let good = TestContext::new(&[("crates/x/src/a.rs", &good)]);
        assert!(
            check(&good.context()).unwrap().is_empty(),
            "800 production lines passes"
        );
    }
}
