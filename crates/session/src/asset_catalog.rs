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

use crate::poison::lock;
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
pub(crate) struct Document {
    version: u32,
    #[serde(default)]
    pub(crate) assets: BTreeMap<String, PathBuf>,
    #[serde(default)]
    pub(crate) directories: BTreeMap<String, PathBuf>,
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
pub(crate) struct AssetCatalog {
    path: PathBuf,
    content: PathBuf,
    /// Serializes read and write: a concurrent approval sees the previous one.
    document: std::sync::Mutex<Document>,
}

impl AssetCatalog {
    /// Open `<storage_root>/assets.json`, creating the content directory.
    pub(crate) fn open(storage_root: &Path) -> io::Result<Self> {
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
    pub(crate) fn content(&self) -> &Path {
        &self.content
    }

    /// Approved files, by handle.
    #[must_use]
    pub(crate) fn assets(&self) -> BTreeMap<String, PathBuf> {
        lock(&self.document, "AssetCatalog.document").assets.clone()
    }

    /// Approved directories, by handle.
    #[must_use]
    pub(crate) fn directories(&self) -> BTreeMap<String, PathBuf> {
        lock(&self.document, "AssetCatalog.document")
            .directories
            .clone()
    }

    /// Borrow both approval maps under the one catalog lock (E5).
    pub(crate) fn approvals(&self) -> std::sync::MutexGuard<'_, Document> {
        lock(&self.document, "AssetCatalog.document")
    }

    /// Approve a file. Returns its handle; an already approved path keeps its handle.
    pub(crate) fn approve_file(&self, path: &Path) -> io::Result<String> {
        let path = path.canonicalize()?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| is_content_name(name))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "content must be a .3dsx file")
            })?;
        let mut document = lock(&self.document, "AssetCatalog.document");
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
    pub(crate) fn approve_directory(&self, path: &Path) -> io::Result<String> {
        let path = std::path::absolute(path)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\']))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "choose a named directory")
            })?;
        let mut document = lock(&self.document, "AssetCatalog.document");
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
    pub(crate) fn revoke(&self, handle: &str) -> io::Result<bool> {
        let mut document = lock(&self.document, "AssetCatalog.document");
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
            if let Err(error) = crate::cleanup::remove_file_if_present(&temporary) {
                tracing::debug!(%error, "could not remove an asset catalog temporary file");
            }
        }
        result.map_err(label)
    }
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
pub(crate) fn is_content_name(name: &str) -> bool {
    name.len() > ".3dsx".len()
        && name
            .get(name.len() - 5..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(".3dsx"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn base(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "lotus-catalog-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn concurrent_approvals_all_survive_one_writer() {
        let base = base("concurrent");
        let catalog = Arc::new(AssetCatalog::open(&base).unwrap());
        let mut files = Vec::new();
        for index in 0..8 {
            let file = base.join(format!("content{index}.3dsx"));
            fs::write(&file, b"3DSX").unwrap();
            files.push(file);
        }
        let threads: Vec<_> = files
            .iter()
            .cloned()
            .map(|file| {
                let catalog = catalog.clone();
                std::thread::spawn(move || catalog.approve_file(&file))
            })
            .collect();
        for thread in threads {
            thread.join().unwrap().expect("approval");
        }
        let reopened = AssetCatalog::open(&base).unwrap();
        assert_eq!(reopened.assets().len(), files.len());
        for file in files {
            let canonical = file.canonicalize().unwrap();
            assert!(reopened.assets().values().any(|known| *known == canonical));
        }
        crate::cleanup::remove_dir_if_present(&base).expect("remove the test directory");
    }

    #[test]
    fn revocation_is_durable_and_readding_restores_the_same_handle() {
        let base = base("revoke");
        let file = base.join("demo.3dsx");
        fs::write(&file, b"3DSX").unwrap();
        let catalog = AssetCatalog::open(&base).unwrap();
        let handle = catalog.approve_file(&file).unwrap();
        assert!(catalog.revoke(&handle).unwrap());
        assert!(!catalog.revoke(&handle).unwrap());
        let reopened = AssetCatalog::open(&base).unwrap();
        assert!(reopened.assets().is_empty());
        assert_eq!(reopened.approve_file(&file).unwrap(), handle);
        let again = AssetCatalog::open(&base).unwrap();
        assert!(again.assets().contains_key(&handle));
        crate::cleanup::remove_dir_if_present(&base).expect("remove the test directory");
    }

    #[test]
    fn a_newer_or_unknown_document_is_refused_intact() {
        let base = base("intact");
        let path = base.join("assets.json");
        let text = br#"{"version": 1, "assets": {}, "directories": {}, "future": true}"#;
        fs::write(&path, text).unwrap();
        let error = AssetCatalog::open(&base).expect_err("unknown field refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("future"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), text);

        fs::write(
            &path,
            br#"{"version": 99, "assets": {}, "directories": {}}"#,
        )
        .unwrap();
        let before = fs::read(&path).unwrap();
        let error = AssetCatalog::open(&base).expect_err("version refused");
        assert!(error.to_string().contains("version 99"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        crate::cleanup::remove_dir_if_present(&base).expect("remove the test directory");
    }

    fn cleanup(base: &Path) {
        let _removed = fs::remove_dir_all(base);
    }

    #[test]
    fn content_name_requires_a_stem_and_the_3dsx_suffix() {
        assert!(is_content_name("game.3dsx"), "ordinary content name");
        assert!(is_content_name("a.3dsx"), "one-character stem is enough");
        assert!(is_content_name("game.3DSX"), "suffix match ignores case");
        assert!(
            !is_content_name(".3dsx"),
            "the suffix alone is not a file name"
        );
        assert!(!is_content_name("game.3ds"), "truncated suffix refused");
        assert!(!is_content_name("game.3dsxx"), "suffix must end the name");
        assert!(!is_content_name("3dsx"), "no dot, no stem");
        assert!(!is_content_name(""), "empty name refused");
    }

    #[test]
    fn approve_file_refuses_non_content_names_and_keeps_nothing() {
        let base = base("refuse");
        let file = base.join("notes.txt");
        fs::write(&file, b"text").unwrap();
        let catalog = AssetCatalog::open(&base).unwrap();
        let error = catalog.approve_file(&file).expect_err("non-.3dsx refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains(".3dsx"), "{error}");
        assert!(catalog.assets().is_empty(), "refused approval is not kept");
        cleanup(&base);
    }

    #[test]
    fn same_named_files_get_suffixed_handles() {
        let base = base("suffix");
        let catalog = AssetCatalog::open(&base).unwrap();
        let mut handles = Vec::new();
        for index in 0..3 {
            let dir = base.join(format!("flat{index}"));
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join("game.3dsx");
            fs::write(&file, b"3DSX").unwrap();
            handles.push(catalog.approve_file(&file).unwrap());
        }
        assert_eq!(
            handles,
            ["local/game.3dsx", "local/2-game.3dsx", "local/3-game.3dsx"],
            "later same-named files take the next suffix"
        );
        assert_eq!(catalog.assets().len(), 3, "all three approvals kept");
        let reopened = AssetCatalog::open(&base).unwrap();
        assert_eq!(reopened.assets().len(), 3, "suffixed handles persist");
        cleanup(&base);
    }

    #[test]
    fn approving_the_same_path_twice_keeps_one_handle() {
        let base = base("twice");
        let file = base.join("game.3dsx");
        fs::write(&file, b"3DSX").unwrap();
        let catalog = AssetCatalog::open(&base).unwrap();
        let first = catalog.approve_file(&file).unwrap();
        assert_eq!(catalog.approve_file(&file).unwrap(), first);
        assert_eq!(catalog.assets().len(), 1, "no duplicate approval");
        cleanup(&base);
    }

    #[test]
    fn revoke_unknown_handles_is_false_and_directory_revoke_works() {
        let base = base("revoke2");
        let file = base.join("game.3dsx");
        fs::write(&file, b"3DSX").unwrap();
        let roms = base.join("roms");
        fs::create_dir_all(&roms).unwrap();
        let catalog = AssetCatalog::open(&base).unwrap();
        let file_handle = catalog.approve_file(&file).unwrap();
        let dir_handle = catalog.approve_directory(&roms).unwrap();
        assert_eq!(dir_handle, "dir/roms", "directory handle shape");

        assert!(
            !catalog.revoke("config/game").unwrap(),
            "a configuration handle is not a local approval"
        );
        assert_eq!(catalog.assets().len(), 1, "unknown revoke changes nothing");
        assert_eq!(catalog.directories().len(), 1);

        assert!(
            catalog.revoke(&dir_handle).unwrap(),
            "directory approval revoked"
        );
        assert!(
            catalog.directories().is_empty(),
            "directory gone after revoke"
        );
        assert!(
            catalog.assets().contains_key(&file_handle),
            "file approval untouched"
        );
        cleanup(&base);
    }

    #[test]
    fn same_named_directories_get_suffixed_handles() {
        let base = base("dirsfx");
        let catalog = AssetCatalog::open(&base).unwrap();
        let mut handles = Vec::new();
        for index in 0..2 {
            let dir = base.join(format!("parent{index}")).join("roms");
            fs::create_dir_all(&dir).unwrap();
            handles.push(catalog.approve_directory(&dir).unwrap());
        }
        assert_eq!(handles, ["dir/roms", "dir/2-roms"]);
        let error = catalog
            .approve_directory(Path::new("/"))
            .expect_err("unnamed directory refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        cleanup(&base);
    }

    #[test]
    fn open_creates_the_content_directory() {
        let base = base("contentdir");
        let catalog = AssetCatalog::open(&base).unwrap();
        assert_eq!(catalog.content(), base.join("content").as_path());
        assert!(catalog.content().is_dir(), "content directory created");
        assert!(
            catalog.assets().is_empty(),
            "fresh catalog has no approvals"
        );
        assert!(catalog.directories().is_empty());
        cleanup(&base);
    }

    #[test]
    fn unreadable_approvals_document_is_refused_not_defaulted() {
        let base = base("unreadable");
        fs::create_dir_all(base.join("assets.json")).unwrap();
        let error = AssetCatalog::open(&base)
            .expect_err("a directory where the document belongs is refused");
        assert!(
            error.to_string().contains("assets.json"),
            "error names the document: {error}"
        );
        cleanup(&base);
    }

    #[cfg(unix)]
    #[test]
    fn directory_name_with_a_separator_is_refused() {
        let base = base("separator");
        let dir = base.join("a\\b");
        fs::create_dir_all(&dir).unwrap();
        let catalog = AssetCatalog::open(&base).unwrap();
        let error = catalog
            .approve_directory(&dir)
            .expect_err("a separator in the directory name is refused");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(
            error.to_string().contains("named directory"),
            "error says a named directory is required: {error}"
        );
        assert!(
            catalog.directories().is_empty(),
            "refused approval is not kept"
        );
        cleanup(&base);
    }
}
