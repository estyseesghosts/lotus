//! Source excerpts of a verified ELF binding, restricted to configured source roots.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Value};

use crate::debug_image::SymbolSlot;
use crate::native_session::NativeSession;
use crate::source_debug::bound;

const EXCERPT_FILE_LIMIT: u64 = 4 << 20;

/// A local source root and an optional build-time prefix it replaces.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceRoot {
    /// Approved root directory.
    pub path: PathBuf,
    /// DWARF path prefix recorded at build time; replaced by `path`.
    #[serde(default)]
    pub from: Option<String>,
}

fn local_source(roots: &BTreeMap<String, SourceRoot>, dwarf_path: &str) -> io::Result<PathBuf> {
    let normalized = dwarf_path.replace('\\', "/");
    for root in roots.values() {
        let Ok(base) = root.path.canonicalize() else {
            continue;
        };
        let candidate = match &root.from {
            Some(from) => {
                let from = from.replace('\\', "/");
                let Some(rest) = normalized
                    .strip_prefix(from.trim_end_matches('/'))
                    .filter(|rest| rest.starts_with('/'))
                else {
                    continue;
                };
                base.join(rest.trim_start_matches('/'))
            }
            None => PathBuf::from(dwarf_path),
        };
        if let Ok(path) = candidate.canonicalize() {
            if path.starts_with(&base) && path.is_file() {
                return Ok(path);
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{dwarf_path} is not below a configured source root"),
    ))
}

pub(crate) async fn excerpt(
    slot: &Mutex<SymbolSlot>,
    native: &mut NativeSession,
    roots: &BTreeMap<String, SourceRoot>,
    file: &str,
    line: u32,
    context: u32,
) -> io::Result<Value> {
    let image = bound(slot, native).await?;
    let (dwarf_path, md5, describe) = {
        let source = image.index.source_file(file).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{file} does not name exactly one file of the bound ELF"),
            )
        })?;
        (source.path.clone(), source.md5, image.describe())
    };
    let path = local_source(roots, &dwarf_path)?;
    let bytes = tokio::task::spawn_blocking(move || -> io::Result<Vec<u8>> {
        if std::fs::metadata(&path)?.len() > EXCERPT_FILE_LIMIT {
            return Err(io::Error::other("source file exceeds 4 MiB"));
        }
        std::fs::read(&path)
    })
    .await
    .map_err(io::Error::other)??;
    let checksum = match md5 {
        Some(expected) => {
            use md5::{Digest, Md5};
            if Md5::digest(&bytes).as_slice() != expected {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{dwarf_path} changed since the build: its MD5 differs from the ELF's line table"),
                ));
            }
            "md5_verified"
        }
        None => "not_recorded",
    };
    let text = String::from_utf8_lossy(&bytes);
    let first = line.saturating_sub(context).max(1);
    let lines: Vec<Value> = text
        .lines()
        .enumerate()
        .skip(first as usize - 1)
        .take((line - first + context + 1) as usize)
        .map(|(index, content)| {
            let content: String = content.chars().take(512).collect();
            json!({"line": index + 1, "text": content})
        })
        .collect();
    if !lines.iter().any(|l| l["line"] == line) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{dwarf_path} has fewer than {line} lines"),
        ));
    }
    Ok(
        json!({"file": dwarf_path, "line": line, "lines": lines, "checksum": checksum, "image": describe}),
    )
}
