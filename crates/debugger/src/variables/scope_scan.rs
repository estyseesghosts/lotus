//! Scope discovery for the DIE tree containing a PC.

use std::io;

use super::dwarf::{other, Debug, Scope};
use crate::symbols::Reader;

/// The scope tree at one PC and each scope's parent.
pub(super) struct ScopeScan {
    pub(super) scopes: Vec<Option<Scope>>,
    pub(super) parents: Vec<Option<usize>>,
}

/// Walk the DIE tree of `unit`, recording every scope containing `pc`.
pub(super) fn scan(debug: &Debug, unit: usize, pc: u64) -> io::Result<ScopeScan> {
    let unit_ref = debug.unit_ref(unit);
    let mut scan = ScopeScan {
        scopes: Vec::new(),
        parents: Vec::new(),
    };
    // (depth, active, enclosing scope)
    let mut stack: Vec<(isize, bool, Option<usize>)> = Vec::new();
    let mut cursor = debug.units[unit].entries();
    while let Some(entry) = cursor.next_dfs().map_err(other)? {
        let depth = entry.depth();
        while stack.last().is_some_and(|(d, _, _)| *d >= depth) {
            stack.pop();
        }
        let (active, scope) = stack.last().map_or((true, None), |(_, a, s)| (*a, *s));
        let inner = step(&unit_ref, entry, pc, active, scope, &mut scan)?;
        if entry.has_children() {
            stack.push((depth, inner.0, inner.1));
        }
        if scan.scopes.len() > 4096 {
            return Err(io::Error::other(
                "DWARF scopes at this address exceed budget",
            ));
        }
    }
    Ok(scan)
}

/// Update the scope tree for one DIE; returns the state its children see.
fn step(
    unit_ref: &gimli::UnitRef<'_, Reader>,
    entry: &gimli::DebuggingInformationEntry<Reader>,
    pc: u64,
    active: bool,
    scope: Option<usize>,
    scan: &mut ScopeScan,
) -> io::Result<(bool, Option<usize>)> {
    Ok(match entry.tag() {
        gimli::DW_TAG_subprogram
        | gimli::DW_TAG_inlined_subroutine
        | gimli::DW_TAG_lexical_block => {
            let (bounded, contains) = die_range(unit_ref, entry, pc)?;
            if !active {
                (false, None)
            } else if !bounded && entry.tag() == gimli::DW_TAG_lexical_block {
                (true, scope)
            } else if contains {
                scan.scopes.push(Some(Scope {
                    offset: entry.offset(),
                    tag: entry.tag(),
                    vars: Vec::new(),
                    call_sites: Vec::new(),
                }));
                scan.parents.push(scope);
                (true, Some(scan.scopes.len() - 1))
            } else {
                (false, None)
            }
        }
        gimli::DW_TAG_variable | gimli::DW_TAG_formal_parameter => {
            if let (true, Some(scope)) = (active, scope) {
                if let Some(scope) = scan.scopes[scope].as_mut() {
                    scope.vars.push(entry.offset());
                }
            }
            (false, None)
        }
        gimli::DW_TAG_call_site | gimli::DW_TAG_GNU_call_site => {
            if let (true, Some(scope)) = (active, scope) {
                if let Some(scope) = scan.scopes[scope].as_mut() {
                    scope.call_sites.push(entry.offset());
                }
            }
            (false, None)
        }
        gimli::DW_TAG_compile_unit | gimli::DW_TAG_partial_unit | gimli::DW_TAG_namespace => {
            (active, scope)
        }
        _ => (false, None),
    })
}

/// Whether the DIE's PC ranges are bounded, and whether one contains `pc`.
fn die_range(
    unit_ref: &gimli::UnitRef<'_, Reader>,
    entry: &gimli::DebuggingInformationEntry<Reader>,
    pc: u64,
) -> io::Result<(bool, bool)> {
    let mut ranges = unit_ref.die_ranges(entry).map_err(other)?;
    let (mut bounded, mut contains) = (false, false);
    while let Some(range) = ranges.next().map_err(other)? {
        bounded = true;
        contains |= range.begin <= pc && pc < range.end;
    }
    Ok((bounded, contains))
}

/// The outermost-to-innermost scope chain ending at the last recorded scope.
pub(super) fn scope_path(
    scopes: &[Option<Scope>],
    parents: &[Option<usize>],
) -> Option<Vec<usize>> {
    let mut index = scopes.len().checked_sub(1)?;
    let mut path = vec![index];
    while let Some(parent) = parents[index] {
        path.push(parent);
        index = parent;
    }
    path.reverse();
    Some(path)
}
