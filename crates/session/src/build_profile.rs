//! Build-profile configuration: what a trusted local build may run, and the
//! validation that keeps every configured path inside its project root.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// One project's build, from host configuration only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuildProfile {
    /// Project root; the tool runs here and every other path is relative to it.
    pub root: PathBuf,
    /// How the project is built.
    pub tool: BuildTool,
    /// Built content: a `.3dsx` (loaded by `relaunch_build`) or a `.cia` (installed).
    pub output: PathBuf,
    /// Companion ELF with DWARF, bound after a relaunch.
    #[serde(default)]
    pub elf: Option<PathBuf>,
    /// Optional linker map retained with the build.
    #[serde(default)]
    pub map: Option<PathBuf>,
    /// Source directory for `source_excerpt`, registered as source root `build:<name>`.
    #[serde(default)]
    pub sources: Option<PathBuf>,
    /// The tool's whole environment, apart from `SystemRoot`, `TEMP` and `TMP`.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Build deadline in seconds.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
}

fn default_timeout() -> u64 {
    600
}

/// The build command. Neither form passes through a shell.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildTool {
    /// `<program> [-j <jobs>] [targets…]`, e.g. devkitPro's msys2 `make`.
    Make {
        /// Build program.
        program: PathBuf,
        /// Targets to build; the default target when empty.
        #[serde(default)]
        targets: Vec<String>,
        /// Parallel job count.
        #[serde(default)]
        jobs: Option<u32>,
    },
    /// `<program> --build --preset <preset>`.
    CmakePreset {
        /// CMake executable.
        program: PathBuf,
        /// Configure preset name.
        preset: String,
    },
}

impl BuildTool {
    pub(super) fn program(&self) -> &Path {
        match self {
            Self::Make { program, .. } | Self::CmakePreset { program, .. } => program,
        }
    }

    pub(super) fn args(&self) -> Vec<String> {
        match self {
            Self::Make { targets, jobs, .. } => jobs
                .iter()
                .flat_map(|jobs| ["-j".to_string(), jobs.to_string()])
                .chain(targets.iter().cloned())
                .collect(),
            Self::CmakePreset { preset, .. } => {
                vec!["--build".into(), "--preset".into(), preset.clone()]
            }
        }
    }
}

/// A relative path that cannot leave the root: only normal components.
fn contained(key: &str, path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid(format!(
            "{key} must be a relative path inside the project root"
        )));
    }
    Ok(())
}

/// A make target or CMake preset: no option (`-`), variable assignment (`=`) or shell text.
fn word(key: &str, text: &str) -> io::Result<()> {
    let ok = !text.is_empty()
        && text.len() <= 128
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-/".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(invalid(format!("{key} {text:?} must be a plain name")))
    }
}

/// Check a configured profile and canonicalize its root and program.
pub(crate) fn validate(name: &str, profile: &BuildProfile) -> io::Result<BuildProfile> {
    validate_name(name)?;
    let mut profile = profile.clone();
    validate_root(name, &mut profile)?;
    validate_paths(&profile)?;
    validate_tool(name, &mut profile)?;
    validate_env(&profile)?;
    if !(1..=3600).contains(&profile.timeout_secs) {
        return Err(invalid("build timeout_secs 1..3600"));
    }
    Ok(profile)
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid(format!("build profile name {name:?}")));
    }
    Ok(())
}

fn validate_root(name: &str, profile: &mut BuildProfile) -> io::Result<()> {
    profile.root = profile
        .root
        .canonicalize()
        .map_err(|e| invalid(format!("build_profiles[{name}].root: {e}")))?;
    if !profile.root.is_dir() {
        return Err(invalid(format!(
            "build_profiles[{name}].root is not a directory"
        )));
    }
    Ok(())
}

/// Every configured input and output stays inside the project root.
fn validate_paths(profile: &BuildProfile) -> io::Result<()> {
    contained("output", &profile.output)?;
    let kind = profile
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(kind.as_deref(), Some("3dsx" | "cia")) {
        return Err(invalid("build output must be a .3dsx or .cia file"));
    }
    if let Some(elf) = &profile.elf {
        contained("elf", elf)?;
    }
    if let Some(map) = &profile.map {
        contained("map", map)?;
    }
    if let Some(sources) = &profile.sources {
        contained("sources", sources)?;
    }
    Ok(())
}

fn validate_tool(name: &str, profile: &mut BuildProfile) -> io::Result<()> {
    let program = match &mut profile.tool {
        BuildTool::Make {
            program,
            targets,
            jobs,
        } => {
            if targets.len() > 16 {
                return Err(invalid("at most 16 make targets"));
            }
            for target in targets.iter() {
                word("make target", target)?;
            }
            if jobs.is_some_and(|jobs| !(1..=64).contains(&jobs)) {
                return Err(invalid("make jobs 1..64"));
            }
            program
        }
        BuildTool::CmakePreset { program, preset } => {
            word("CMake preset", preset)?;
            program
        }
    };
    *program = program
        .canonicalize()
        .map_err(|e| invalid(format!("build_profiles[{name}] program: {e}")))?;
    if !program.is_file() {
        return Err(invalid(format!(
            "build_profiles[{name}] program is not a file"
        )));
    }
    #[cfg(windows)]
    if !program
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(invalid("build program must be an .exe on Windows"));
    }
    Ok(())
}

fn validate_env(profile: &BuildProfile) -> io::Result<()> {
    if profile.env.len() > 64
        || profile.env.iter().any(|(key, value)| {
            key.is_empty()
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || key.as_bytes()[0].is_ascii_digit()
                || value.contains('\0')
        })
    {
        return Err(invalid("build env: at most 64 NAME=value entries"));
    }
    Ok(())
}
