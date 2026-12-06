//! Durable local approvals for content (phase 4.3).
//!
//! The desktop user approves a `.3dsx` file or a directory; the approval is stored in
//! `<storage_root>/assets.json` so it survives reconnect and restart. Configuration
//! handles, directory handles, the application content directory and build results are
//! separate sources with separate handle namespaces. Nothing here is reachable from MCP:
//! approval is a local user action.
//!
//! One writer at a time replaces the file atomically. An approval that cannot be written
//! is not kept in memory, so the UI can report the failure instead of pretending it worked.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

/// On-disk form. Unknown fields are refused: an approval document from a newer LOTUS is
/// reported rather than silently rewritten without them.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    #[serde(default)]
    assets: BTreeMap<String, PathBuf>,
    #[serde(default)]
    directories: BTreeMap<String, PathBuf>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            version: VERSION,
            assets: BTreeMap::new(),
            directories: BTreeMap::new(),
        }
    }
}

/// Local approvals owned by one host.
#[derive(Debug)]
pub struct AssetCatalog {
    path: PathBuf,
    content: PathBuf,
    /// Serializes read and write: a concurrent approval sees the previous one.
    document: std::sync::Mutex<Document>,
}

impl AssetCatalog {
    /// Open `<storage_root>/assets.json`, creating the content directory.
    pub fn open(storage_root: &Path) -> io::Result<Self> {
        let content = storage_root.join("content");
        fs::create_dir_all(&content).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", content.display()))
        })?;
        let path = storage_root.join("assets.json");
        let document = match fs::read_to_string(&path) {
            Ok(text) => {
                let document: Document = serde_json::from_str(&text).map_err(|error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("asset approvals {}: {error}", path.display()),
                    )
                })?;
                if document.version != VERSION {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "asset approvals {}: version {} is not supported; this LOTUS reads version {VERSION}",
                            path.display(),
                            document.version
                        ),
                    ));
                }
                document
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Document::default(),
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("asset approvals {}: {error}", path.display()),
                ))
            }
        };
        Ok(Self {
            path,
            content,
            document: std::sync::Mutex::new(document),
        })
    }

    /// Application-owned directory for user content (`<storage_root>/content`).
    #[must_use]
    pub fn content(&self) -> &Path {
        &self.content
    }

    /// Approved files, by handle.
    #[must_use]
    pub fn assets(&self) -> BTreeMap<String, PathBuf> {
        lock(&self.document).assets.clone()
    }

    /// Approved directories, by handle.
    #[must_use]
    pub fn directories(&self) -> BTreeMap<String, PathBuf> {
        lock(&self.document).directories.clone()
    }

    /// Approve a file. Returns its handle; an already approved path keeps its handle.
    pub fn approve_file(&self, path: &Path) -> io::Result<String> {
        let path = path.canonicalize()?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| is_content_name(name))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "content must be a .3dsx file")
            })?;
        let mut document = lock(&self.document);
        if let Some((handle, _)) = document.assets.iter().find(|(_, known)| **known == path) {
            return Ok(handle.clone());
        }
        let handle = unique(&document, "local", &name);
        let mut candidate = document.clone();
        candidate.assets.insert(handle.clone(), path);
        self.write(&candidate)?;
        *document = candidate;
        Ok(handle)
    }

    /// Approve a directory; its direct `.3dsx` children become `<handle>/<file>`.
    pub fn approve_directory(&self, path: &Path) -> io::Result<String> {
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "choose a named directory")
            })?;
        let mut document = lock(&self.document);
        if let Some((handle, _)) = document
            .directories
            .iter()
            .find(|(_, known)| **known == path)
        {
            return Ok(handle.clone());
        }
        let handle = unique(&document, "dir", &name);
        let mut candidate = document.clone();
        candidate.directories.insert(handle.clone(), path);
        self.write(&candidate)?;
        *document = candidate;
        Ok(handle)
    }

    /// Remove an approval. `false` when the handle is not a local approval (a configuration
    /// handle cannot be revoked here) or was already gone.
    pub fn revoke(&self, handle: &str) -> io::Result<bool> {
        let mut document = lock(&self.document);
        if !document.assets.contains_key(handle) && !document.directories.contains_key(handle) {
            return Ok(false);
        }
        let mut candidate = document.clone();
        candidate.assets.remove(handle);
        candidate.directories.remove(handle);
        self.write(&candidate)?;
        *document = candidate;
        Ok(true)
    }

    /// Replace the document atomically. Memory is only updated by the caller after this
    /// succeeds, so a failed approval is not reported as usable.
    fn write(&self, document: &Document) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(document).map_err(io::Error::other)?;
        let directory = self.path.parent().unwrap_or(Path::new("."));
        let temporary = directory.join(format!(
            ".assets.json.{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos())
        ));
        let label = |error: io::Error| {
            io::Error::new(error.kind(), format!("{}: {error}", self.path.display()))
        };
        let result = (|| {
            let mut file = fs::File::options()
                .create_new(true)
                .write(true)
                .open(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &self.path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result.map_err(label)
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn unique(document: &Document, namespace: &str, name: &str) -> String {
    let taken = |handle: &str| {
        document.assets.contains_key(handle) || document.directories.contains_key(handle)
    };
    let mut handle = format!("{namespace}/{name}");
    let mut suffix = 2;
    while taken(&handle) {
        handle = format!("{namespace}/{suffix}-{name}");
        suffix += 1;
    }
    handle
}

/// A `.3dsx` file name, matching the supervisor's content check.
#[must_use]
pub fn is_content_name(name: &str) -> bool {
    name.len() > ".3dsx".len()
        && name
            .get(name.len() - 5..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(".3dsx"))
}
