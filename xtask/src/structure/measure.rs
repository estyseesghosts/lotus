//! `cargo xtask structure --report`: per-type, per-file and per-function
//! measurements, in the same record shape as rule findings.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Result;
use syn::spanned::Spanned;
use syn::Item;

use super::context::{Config, Context};
use super::module_map;
use super::source;
use crate::report::Finding;

/// Print the measurements, optionally filtered to one rule id.
pub(crate) fn print(root: &Path, rule: Option<&str>, json: bool) -> Result<()> {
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
    let mut rows = function_rows(&context)?;
    rows.extend(type_rows(&context)?);
    rows.extend(file_rows(&context)?);
    if let Some(rule) = rule {
        rows.retain(|row| row.rule == rule);
    }
    crate::report::emit(&rows, json);
    Ok(())
}

fn function_rows(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut rows = Vec::new();
    for file in context.files {
        let file_test = context.is_test_file(&file.path);
        source::walk_items(
            &file.syntax.items,
            file_test,
            &mut |item, is_test| match item {
                Item::Fn(function) => {
                    let lines = source::block_lines(&function.block);
                    rows.push(measure(
                        &file.rel,
                        function.sig.ident.span().start().line,
                        &function.sig.ident.to_string(),
                        lines,
                        is_test,
                    ));
                }
                Item::Impl(imp) => {
                    let owner = source::impl_self_name(imp).unwrap_or_default();
                    for method in source::impl_methods(imp) {
                        let lines = source::block_lines(&method.block);
                        rows.push(measure(
                            &file.rel,
                            method.sig.ident.span().start().line,
                            &format!("{owner}::{}", method.sig.ident),
                            lines,
                            is_test,
                        ));
                    }
                }
                _ => {}
            },
        );
    }
    Ok(rows)
}

fn measure(file: &str, line: usize, name: &str, lines: usize, is_test: bool) -> Finding {
    let kind = if is_test { "test" } else { "production" };
    Finding::new(
        "S03",
        file,
        line,
        name,
        lines as u64,
        format!("{name} {kind}-lines={lines}"),
    )
}

#[derive(Default)]
struct TypeMeasurement {
    file: String,
    line: usize,
    fields: usize,
    methods: usize,
    impl_lines: usize,
    impl_files: BTreeSet<String>,
}

fn type_rows(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut types: BTreeMap<(String, String), TypeMeasurement> = BTreeMap::new();
    for file in context.files {
        let package = package_key(&file.rel);
        source::walk_items(&file.syntax.items, false, &mut |item, _| match item {
            Item::Struct(item) => {
                let entry = types
                    .entry((package.clone(), item.ident.to_string()))
                    .or_default();
                entry.file = file.rel.clone();
                entry.line = item.ident.span().start().line;
                entry.fields = named_fields(&item.fields);
            }
            Item::Enum(item) => {
                let entry = types
                    .entry((package.clone(), item.ident.to_string()))
                    .or_default();
                entry.file = file.rel.clone();
                entry.line = item.ident.span().start().line;
                entry.fields = item
                    .variants
                    .iter()
                    .map(|variant| named_fields(&variant.fields))
                    .sum();
            }
            Item::Impl(imp) if source::is_inherent(imp) => {
                let Some(name) = source::impl_self_name(imp) else {
                    return;
                };
                let entry = types.entry((package.clone(), name)).or_default();
                entry.impl_files.insert(file.rel.clone());
                let (start, end) = source::span_lines(imp.span());
                entry.impl_lines += end.saturating_sub(start) + 1;
                entry.methods += source::impl_methods(imp).count();
            }
            _ => {}
        });
    }
    let mut rows = Vec::new();
    for ((_, name), measurement) in types {
        rows.push(Finding::new(
            "S04",
            &measurement.file,
            measurement.line,
            format!("{name}.fields"),
            measurement.fields as u64,
            format!("{name} fields={}", measurement.fields),
        ));
        rows.push(Finding::new(
            "S04",
            &measurement.file,
            measurement.line,
            format!("{name}.methods"),
            measurement.methods as u64,
            format!("{name} methods={}", measurement.methods),
        ));
        rows.push(Finding::new(
            "S04",
            &measurement.file,
            measurement.line,
            format!("{name}.impl-lines"),
            measurement.impl_lines as u64,
            format!(
                "{name} impl-lines={} impl-files={}",
                measurement.impl_lines,
                measurement.impl_files.len()
            ),
        ));
    }
    Ok(rows)
}

fn file_rows(context: &Context<'_>) -> Result<Vec<Finding>> {
    let mut rows = Vec::new();
    for file in context.files {
        if context.is_test_file(&file.path) {
            continue;
        }
        let mut lines = BTreeSet::new();
        source::walk_items(&file.syntax.items, false, &mut |item, is_test| {
            if is_test || matches!(item, Item::Mod(_)) {
                return;
            }
            let (start, end) = source::span_lines(item.span());
            lines.extend(start..=end);
        });
        rows.push(Finding::new(
            "S05",
            &file.rel,
            1,
            "production-lines",
            lines.len() as u64,
            format!("production-lines={}", lines.len()),
        ));
    }
    Ok(rows)
}

fn package_key(rel: &str) -> String {
    rel.split('/').take(2).collect::<Vec<_>>().join("/")
}

fn named_fields(fields: &syn::Fields) -> usize {
    match fields {
        syn::Fields::Named(named) => named.named.len(),
        syn::Fields::Unnamed(_) | syn::Fields::Unit => 0,
    }
}
