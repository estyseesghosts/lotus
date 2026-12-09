//! Typed launch arguments (E1). `main` parses once through here; no
//! process-global channel carries configuration afterwards.
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use crate::ui_framework::parse_theme;
use lotus_session::host_resolve::Backend;
use lotus_session::supervisor::parse_asset_dir;
use lotus_session::supervisor::AssetDir;

/// Which process role this launch is. Exactly one mode flag may appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// Ordinary desktop launch (starts or activates the shared host).
    Desktop,
    /// `--mcp-host`: the persistent shared host itself.
    SharedHost,
    /// `--mcp`: stdio bridge to the shared host.
    Bridge,
    /// `--mcp-stdio`: isolated host for a single stdio client.
    IsolatedStdio,
}

/// Parsed command line. `config_path` stays an `OsString` (paths need not
/// be valid UTF-8); `main` converts it for the launch resolver.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchArgs {
    /// Which process role.
    pub mode: LaunchMode,
    /// `--config` as given; `main` converts it.
    pub config_path: Option<OsString>,
    /// `--data-dir`.
    pub data_dir: Option<PathBuf>,
    /// `--backend`.
    pub backend: Option<Backend>,
    /// Positional `.3dsx`.
    pub fixture: Option<PathBuf>,
    /// `--configure-only`.
    pub configure_only: bool,
    /// `--asset-dir` entries.
    pub asset_dirs: Vec<AssetDir>,
    /// `--theme` override.
    pub theme: Option<silvestris::ThemeId>,
}

/// One parse failure. `Display` is the exact text `main` printed before
/// E1; `main` appends the usage line.
#[derive(Debug, Clone, PartialEq)]
pub enum UsageError {
    /// A flag was given without its value.
    MissingValue {
        /// Flag that needs a value.
        flag: &'static str,
    },
    /// A flag's value did not parse.
    InvalidValue {
        /// Flag that was given a bad value.
        flag: &'static str,
        /// The value as given.
        value: String,
    },
    /// Two mode flags were given.
    ConflictingModes {
        /// The first mode flag.
        first: LaunchMode,
        /// The second mode flag.
        second: LaunchMode,
    },
    /// An argument that names no mode or flag.
    UnexpectedArgument,
    /// `--help` was requested.
    Help,
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingValue { flag } => match *flag {
                "--data-dir" => f.write_str("--data-dir expects DIR"),
                "--fixture" => f.write_str("--fixture expects FILE.3dsx"),
                "--asset-dir" => f.write_str("--asset-dir expects handle=path"),
                "--backend" => f.write_str("--backend expects CITnLO or AZAHAR"),
                "--theme" => f.write_str("--theme expects a supported theme"),
                other => write!(f, "{other} expects a value"),
            },
            Self::InvalidValue { flag, value } => match *flag {
                "--backend" => f.write_str("--backend expects CITnLO or AZAHAR"),
                "--theme" => f.write_str("--theme expects a supported theme"),
                _ => f.write_str(value),
            },
            Self::ConflictingModes { first, second } => {
                debug_assert!(first != second, "conflicting modes differ");
                f.write_str("Choose one MCP mode.")
            }
            Self::UnexpectedArgument | Self::Help => f.write_str(""),
        }
    }
}

impl std::error::Error for UsageError {}

fn mode_flag(argument: &str) -> Option<LaunchMode> {
    match argument {
        "--mcp-host" => Some(LaunchMode::SharedHost),
        "--mcp" => Some(LaunchMode::Bridge),
        "--mcp-stdio" => Some(LaunchMode::IsolatedStdio),
        _ => None,
    }
}

/// Take the next argument as `flag`'s value.
fn take(
    arguments: &mut impl Iterator<Item = OsString>,
    flag: &'static str,
) -> Result<OsString, UsageError> {
    arguments.next().ok_or(UsageError::MissingValue { flag })
}

/// Parse the argument list after the program name. Unknown words are the
/// positional config path (first one) or `UnexpectedArgument` (second),
/// matching the hand parser this replaces.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<LaunchArgs, UsageError> {
    let mut mode: Option<LaunchMode> = None;
    let mut config_path: Option<OsString> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut backend: Option<Backend> = None;
    let mut fixture: Option<PathBuf> = None;
    let mut configure_only = false;
    let mut asset_dirs: Vec<AssetDir> = Vec::new();
    let mut theme: Option<silvestris::ThemeId> = None;
    let mut arguments = args.into_iter();
    while let Some(argument) = arguments.next() {
        let text = argument.to_str().unwrap_or_default();
        match text {
            "--help" | "-h" => return Err(UsageError::Help),
            "--theme" => {
                let value = take(&mut arguments, "--theme")?;
                let lossy = value.to_string_lossy();
                theme = Some(parse_theme(&lossy).ok_or_else(|| UsageError::InvalidValue {
                    flag: "--theme",
                    value: lossy.into_owned(),
                })?);
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(take(&mut arguments, "--data-dir")?));
            }
            "--backend" => {
                let value = take(&mut arguments, "--backend")?;
                let lossy = value.to_string_lossy();
                backend = Some(
                    Backend::parse(&lossy).ok_or_else(|| UsageError::InvalidValue {
                        flag: "--backend",
                        value: lossy.into_owned(),
                    })?,
                );
            }
            "--fixture" => {
                fixture = Some(PathBuf::from(take(&mut arguments, "--fixture")?));
            }
            "--configure-only" => configure_only = true,
            "--asset-dir" => {
                let value = take(&mut arguments, "--asset-dir")?;
                let lossy = value.to_string_lossy();
                match parse_asset_dir(&lossy) {
                    Ok(entry) => asset_dirs.push(entry),
                    Err(error) => {
                        return Err(UsageError::InvalidValue {
                            flag: "--asset-dir",
                            value: error,
                        });
                    }
                }
            }
            _ => {
                if let Some(other) = mode_flag(text) {
                    match mode {
                        Some(first) => {
                            return Err(UsageError::ConflictingModes {
                                first,
                                second: other,
                            });
                        }
                        None => mode = Some(other),
                    }
                } else if config_path.is_none() {
                    config_path = Some(argument);
                } else {
                    return Err(UsageError::UnexpectedArgument);
                }
            }
        }
    }
    Ok(LaunchArgs {
        mode: mode.unwrap_or(LaunchMode::Desktop),
        config_path,
        data_dir,
        backend,
        fixture,
        configure_only,
        asset_dirs,
        theme,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use lotus_session::host_resolve::Backend;

    use super::{parse, LaunchMode, UsageError};

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn defaults_are_a_desktop_launch() {
        let parsed = parse(args(&[])).expect("empty args parse");
        assert_eq!(parsed.mode, LaunchMode::Desktop, "no mode flag is Desktop");
        assert!(parsed.config_path.is_none(), "no positional config");
        assert!(parsed.data_dir.is_none(), "no data dir");
        assert!(parsed.backend.is_none(), "no backend");
        assert!(parsed.fixture.is_none(), "no fixture");
        assert!(!parsed.configure_only, "not configure-only");
        assert!(parsed.asset_dirs.is_empty(), "no asset dirs");
        assert!(parsed.theme.is_none(), "no theme");
    }

    #[test]
    fn every_flag_parses() {
        let parsed = parse(args(&[
            "--theme",
            "geist-dark",
            "--data-dir",
            "/tmp/data",
            "--backend",
            "AZAHAR",
            "--fixture",
            "/tmp/game.3dsx",
            "--configure-only",
            "--asset-dir",
            "demo=/tmp/demo",
            "--asset-dir",
            "two=/tmp/two",
            "/tmp/host.json",
        ]))
        .expect("all flags parse");
        assert_eq!(parsed.mode, LaunchMode::Desktop, "no mode flag present");
        assert_eq!(
            parsed.theme,
            Some(silvestris::ThemeId::GEIST_DARK),
            "theme flag"
        );
        assert_eq!(
            parsed.data_dir,
            Some(std::path::PathBuf::from("/tmp/data")),
            "data-dir flag"
        );
        assert_eq!(parsed.backend, Some(Backend::Azahar), "backend flag");
        assert_eq!(
            parsed.fixture,
            Some(std::path::PathBuf::from("/tmp/game.3dsx")),
            "fixture flag"
        );
        assert!(parsed.configure_only, "configure-only flag");
        assert_eq!(parsed.asset_dirs.len(), 2, "asset-dir flags accumulate");
        assert_eq!(
            parsed.config_path,
            Some(OsString::from("/tmp/host.json")),
            "positional config path"
        );
    }

    #[test]
    fn each_mode_flag_maps_to_its_mode() {
        for (flag, mode) in [
            ("--mcp-host", LaunchMode::SharedHost),
            ("--mcp", LaunchMode::Bridge),
            ("--mcp-stdio", LaunchMode::IsolatedStdio),
        ] {
            let parsed = parse(args(&[flag])).expect("mode flag parses");
            assert_eq!(parsed.mode, mode, "{flag} maps to its mode");
        }
    }

    #[test]
    fn every_mode_pair_conflicts_in_both_orders() {
        let flags = [
            ("--mcp-host", LaunchMode::SharedHost),
            ("--mcp", LaunchMode::Bridge),
            ("--mcp-stdio", LaunchMode::IsolatedStdio),
        ];
        for (first_flag, first) in flags {
            for (second_flag, second) in flags {
                if first_flag == second_flag {
                    continue;
                }
                let error = parse(args(&[first_flag, second_flag]))
                    .expect_err("two mode flags must conflict");
                assert_eq!(
                    error,
                    UsageError::ConflictingModes { first, second },
                    "{first_flag} then {second_flag}"
                );
                assert_eq!(
                    error.to_string(),
                    "Choose one MCP mode.",
                    "conflict message is unchanged"
                );
            }
        }
    }

    #[test]
    fn missing_values_are_reported_per_flag() {
        for flag in [
            "--theme",
            "--data-dir",
            "--backend",
            "--fixture",
            "--asset-dir",
        ] {
            let error = parse(args(&[flag])).expect_err("value flag needs a value");
            assert_eq!(
                error,
                UsageError::MissingValue { flag },
                "{flag} at end of args"
            );
        }
        let backend = parse(args(&["--backend"])).expect_err("backend needs a value");
        assert_eq!(
            backend.to_string(),
            "--backend expects CITnLO or AZAHAR",
            "backend missing-value text is unchanged"
        );
    }

    #[test]
    fn invalid_values_are_reported() {
        let theme = parse(args(&["--theme", "sepia"])).expect_err("bad theme rejected");
        assert_eq!(
            theme,
            UsageError::InvalidValue {
                flag: "--theme",
                value: "sepia".to_string(),
            },
            "bad theme"
        );
        assert_eq!(
            theme.to_string(),
            "--theme expects a supported theme",
            "theme message is unchanged"
        );
        let backend = parse(args(&["--backend", "rpcs3"])).expect_err("bad backend rejected");
        assert_eq!(
            backend.to_string(),
            "--backend expects CITnLO or AZAHAR",
            "backend message is unchanged"
        );
        let asset = parse(args(&["--asset-dir", "noequals"])).expect_err("bad asset-dir");
        assert_eq!(
            asset.to_string(),
            "--asset-dir expects handle=path, got \"noequals\"",
            "asset-dir message is the parser's"
        );
    }

    #[test]
    fn first_unknown_word_is_the_config_path_second_is_unexpected() {
        let parsed = parse(args(&["--bogus"])).expect("first unknown word is positional");
        assert_eq!(
            parsed.config_path,
            Some(OsString::from("--bogus")),
            "unknown first word kept as config path (previous behaviour)"
        );
        let error = parse(args(&["one.json", "two.json"])).expect_err("second positional");
        assert_eq!(error, UsageError::UnexpectedArgument, "second positional");
        assert_eq!(error.to_string(), "", "no message before the usage line");
    }

    #[test]
    fn help_is_reported_immediately() {
        for flag in ["--help", "-h"] {
            assert_eq!(
                parse(args(&[flag])),
                Err(UsageError::Help),
                "{flag} asks for help"
            );
        }
        // Sequential, as before: an earlier error wins over a later --help.
        assert_eq!(
            parse(args(&["--theme", "sepia", "--help"])),
            Err(UsageError::InvalidValue {
                flag: "--theme",
                value: "sepia".to_string(),
            }),
            "earlier error wins over help"
        );
    }
}
