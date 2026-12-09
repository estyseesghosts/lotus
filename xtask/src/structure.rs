//! Structural rules S01-S19. This file declares the leaves and re-exports the
//! command entry points; every rule lives in its own file.

mod context;
mod measure;
mod module_map;
mod reports;
mod s01;
mod s02;
mod s03;
mod s04;
mod s05;
mod s06;
mod s07;
mod s08;
mod s09;
mod s10;
mod s11;
mod s12;
mod s13;
mod s14;
mod s15;
mod s16;
mod s17;
mod s18;
mod s19;
mod source;

pub(crate) use context::Config;
pub(crate) use context::{findings, run, RunOptions};
pub(crate) use module_map::module_files;
pub(crate) use source::{span_lines, walk_items as walk_for_commits};
