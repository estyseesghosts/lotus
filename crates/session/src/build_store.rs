//! Finished build outputs: copying them into the store and describing them.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::build_profile::{invalid, BuildProfile};
use crate::build_record::{BuildRecord, BuiltFile};

const MAX_ELF: u64 = 128 << 20;
const MAX_MAP: u64 = 16 << 20;

/// A copied build output: its hash, size and bytes.
struct CopiedOutput {
    sha256: String,
    bytes: u64,
    data: Vec<u8>,
}

fn copy_hashed(source: &Path, destination: &Path, limit: u64) -> io::Result<CopiedOutput> {
    let mut data = Vec::new();
    std::fs::File::open(source)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(io::Error::other(format!(
            "{} exceeds {} MiB",
            source.display(),
            limit >> 20
        )));
    }
    std::fs::write(destination, &data)?;
    Ok(CopiedOutput {
        sha256: format!("{:x}", Sha256::digest(&data)),
        bytes: data.len() as u64,
        data,
    })
}

/// Copy a finished build's outputs into the store, refusing paths that leave the root.
pub(super) fn collect(
    profile: &BuildProfile,
    store: &Path,
    job: u64,
    name: &str,
    duration_ms: u64,
    max_output: u64,
) -> io::Result<BuildRecord> {
    std::fs::create_dir_all(store)?;
    let output = project_file(&profile.root, &profile.output)?;
    let file = profile
        .output
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| io::Error::other("output has no file name"))?;
    let kind = Path::new(&file)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let CopiedOutput {
        sha256,
        bytes,
        data,
    } = copy_hashed(&output, &store.join(&file), max_output)?;
    if kind == "3dsx" && (data.len() < 32 || !data.starts_with(b"3DSX")) {
        return Err(invalid("build output is missing its 3DSX header"));
    }
    drop(data);
    let elf = collect_elf(profile, store, &file, name, job)?;
    let map = collect_map(profile, store, name, job)?;
    Ok(BuildRecord {
        job,
        profile: name.to_string(),
        kind,
        output: BuiltFile {
            asset: format!("build:{name}:{job}"),
            file,
            sha256,
            bytes,
        },
        elf: elf.file,
        map,
        build_id: elf.build_id,
        producers: elf.producers,
        program: profile.tool.program().display().to_string(),
        args: profile.tool.args(),
        duration_ms,
    })
}

/// Resolve a configured build path inside the project root.
fn project_file(root: &Path, relative: &Path) -> io::Result<PathBuf> {
    let path = root.join(relative).canonicalize().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("build output {}: {error}", relative.display()),
        )
    })?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "build output {} resolves outside the project root",
                relative.display()
            ),
        ));
    }
    Ok(path)
}

/// The stored ELF and the debug facts read from it.
struct ElfOutput {
    file: Option<BuiltFile>,
    build_id: Option<String>,
    producers: Vec<String>,
}

fn collect_elf(
    profile: &BuildProfile,
    store: &Path,
    file: &str,
    name: &str,
    job: u64,
) -> io::Result<ElfOutput> {
    let Some(relative) = &profile.elf else {
        return Ok(ElfOutput {
            file: None,
            build_id: None,
            producers: Vec::new(),
        });
    };
    let source = project_file(&profile.root, relative)?;
    let elf_file = format!(
        "{}.elf",
        Path::new(file)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
    );
    let elf_file = if elf_file == file {
        format!("{file}.elf")
    } else {
        elf_file
    };
    let CopiedOutput {
        sha256,
        bytes,
        data,
    } = copy_hashed(&source, &store.join(&elf_file), MAX_ELF)?;
    let producers = lotus_debugger::symbols::producers(&data).unwrap_or_default();
    let build_id = lotus_debugger::symbols::Symbols::parse(&data)
        .ok()
        .and_then(|symbols| symbols.build_id().map(str::to_owned));
    Ok(ElfOutput {
        file: Some(BuiltFile {
            asset: format!("build:{name}:{job}:elf"),
            file: elf_file,
            sha256,
            bytes,
        }),
        build_id,
        producers,
    })
}

fn collect_map(
    profile: &BuildProfile,
    store: &Path,
    name: &str,
    job: u64,
) -> io::Result<Option<BuiltFile>> {
    let Some(relative) = &profile.map else {
        return Ok(None);
    };
    let source = project_file(&profile.root, relative)?;
    let file = "linker.map".to_string();
    let CopiedOutput { sha256, bytes, .. } = copy_hashed(&source, &store.join(&file), MAX_MAP)?;
    Ok(Some(BuiltFile {
        asset: format!("build:{name}:{job}:map"),
        file,
        sha256,
        bytes,
    }))
}
