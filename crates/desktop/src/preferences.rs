//! Per-user desktop preferences: pane layout and opt-in integrations.
//!
//! Stored as JSON at the path the caller computes (`main` honours the
//! `LOTUS_DESKTOP_PREFERENCES` override there, the one place that variable
//! is read), otherwise `%APPDATA%\LOTUS\desktop.json` on Windows and
//! `$XDG_CONFIG_HOME/lotus/desktop.json` (or `~/.config/...`) elsewhere. The
//! portable launchers set the variable to keep the file inside the release
//! folder. Nothing here affects emulation profiles or guest state.
//!
//! A file that exists but does not parse is left untouched: the window uses
//! defaults and does not save over it. Read failures other than a missing file
//! also disable saving. Unknown fields survive saves during staged UI adoption
//! (handbook 19, "Preference migration strategy").
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{INSPECTOR_DEFAULT, SESSION_DEFAULT};
use lotus_session::workspace::{Axis, RATIO_DEFAULT};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
/// Desktop window preferences saved in `desktop.json`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "user preferences are independent toggles"
)]
pub struct Preferences {
    /// Whether the sessions sidebar is shown.
    pub sessions_open: bool,
    /// Sidebar width in logical pixels.
    pub sessions_width: f32,
    /// Whether the inspector is shown.
    pub inspector_open: bool,
    /// Inspector width in logical pixels.
    pub inspector_width: f32,
    /// Discord Rich Presence; off unless the user enables it.
    pub discord_presence: bool,
    /// Report "Playing a game" instead of file names.
    pub discord_hide_titles: bool,
    /// Overrides the built-in Discord application ID
    /// (`presence::DEFAULT_APPLICATION_ID`).
    pub discord_application_id: Option<String>,
    /// Split axis and first-tile ratio for a `tile` that leaves them out (lotus#67). The
    /// tiled sessions themselves are not saved: session IDs do not outlive the host, and
    /// restoring tiles must never start a worker.
    pub split_axis: Axis,
    /// First tile's share of a split.
    pub split_ratio: f32,
    /// Settings window position and size `[x, y, width, height]` in logical pixels, saved
    /// when it closes (lotus#53); `None` centres it.
    pub settings_bounds: Option<[f32; 4]>,
    /// View/chrome state for Lotus's File > Open (Open Content) panel. Keyed
    /// by purpose rather than shared with unrelated dialogs.
    pub open_content_panel: silvestris::file_panel::PanelState,
    /// Settings asset-approval panel state (E5), keyed by purpose like
    /// the open-content panel.
    pub assets_panel: silvestris::file_panel::PanelState,
    /// Inspector trace-open panel state (E5).
    pub trace_panel: silvestris::file_panel::PanelState,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            sessions_open: true,
            sessions_width: SESSION_DEFAULT,
            inspector_open: false,
            inspector_width: INSPECTOR_DEFAULT,
            discord_presence: false,
            discord_hide_titles: false,
            discord_application_id: None,
            split_axis: Axis::Auto,
            split_ratio: RATIO_DEFAULT,
            settings_bounds: None,
            open_content_panel: silvestris::file_panel::PanelState::default(),
            assets_panel: silvestris::file_panel::PanelState::default(),
            trace_panel: silvestris::file_panel::PanelState::default(),
        }
    }
}

/// Preferences and where they persist. `path` is `None` when there is no
/// location or the existing file is unreadable, which disables saving.
#[derive(Debug, Clone)]
pub struct Store {
    /// Where preferences persist; `None` disables saving.
    pub path: Option<PathBuf>,
    /// The typed preferences.
    pub values: Preferences,
    // Keep outside Preferences: these are not editable registry descriptors.
    // Known fields always come from the current typed values when saving.
    original: serde_json::Map<String, serde_json::Value>,
    /// Shell metadata kept outside the registry.
    pub ui: SharedUiPreferences,
}

/// Staged shell metadata, separate from the existing editable registry keys.
/// Width/visibility still use the legacy keys so existing desktop.json files keep their layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedUiPreferences {
    /// Format version of the shell metadata.
    pub schema_version: u32,
    /// Whether the inspector is pinned open.
    pub inspector_pinned: bool,
    /// Stable ID of the shown panel.
    pub inspector_panel: String,
    /// Selected theme family.
    pub theme_family: silvestris::ThemeFamily,
    /// Light or dark appearance.
    pub appearance: silvestris::Appearance,
    /// Geist window-control placement. Defaults to `Right` and is ignored by
    /// Aqua, so it survives an Aqua interval without changing Aqua chrome.
    pub window_control_side: silvestris::core::presentation::WindowControlSide,
    /// Interface and text scale. Missing fields resolve to 100% with text
    /// following the interface. A present out-of-range percentage is an
    /// invalid known field and disables saving like any other bad value.
    pub scale: silvestris::core::scale_preferences::ScalePreferences,
    #[serde(flatten)]
    /// Unknown keys kept for a newer Lotus.
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for SharedUiPreferences {
    fn default() -> Self {
        Self {
            schema_version: 1,
            inspector_pinned: false,
            inspector_panel: "cpu".into(),
            theme_family: silvestris::ThemeId::AQUA_LIGHT.family,
            appearance: silvestris::ThemeId::AQUA_LIGHT.appearance,
            window_control_side: silvestris::core::presentation::WindowControlSide::default(),
            scale: silvestris::core::scale_preferences::ScalePreferences::default(),
            extra: Default::default(),
        }
    }
}

impl SharedUiPreferences {
    /// The theme these preferences select.
    pub fn theme_id(&self) -> silvestris::ThemeId {
        silvestris::ThemeId::new(self.theme_family, self.appearance)
    }

    /// Returns `true` only when the stored value changed, so callers can apply
    /// runtime state and save once without a storage feedback loop.
    pub fn set_window_control_side(
        &mut self,
        side: silvestris::core::presentation::WindowControlSide,
    ) -> bool {
        if self.window_control_side == side {
            return false;
        }
        self.window_control_side = side;
        true
    }
}

/// The platform-standard preferences location, ignoring all overrides.
/// Callers that honour `LOTUS_DESKTOP_PREFERENCES` do so themselves
/// (`main` is the one place that reads it).
#[must_use]
pub fn platform_default_path() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|dir| Path::new(&dir).join("LOTUS/desktop.json"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))
        .map(|dir| dir.join("lotus/desktop.json"))
}

impl Store {
    #[must_use]
    /// Load `desktop.json`, or defaults when it is missing or unreadable.
    pub fn load(path: Option<PathBuf>) -> Self {
        let Some(path) = path else {
            return Self {
                path: None,
                values: Preferences::default(),
                original: Default::default(),
                ui: Default::default(),
            };
        };
        match std::fs::read(&path) {
            Ok(bytes) => match Self::from_bytes(&path, &bytes) {
                Ok(store) => store,
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "ignoring unreadable desktop preferences");
                    Self {
                        path: None,
                        values: Preferences::default(),
                        original: Default::default(),
                        ui: Default::default(),
                    }
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self {
                path: Some(path),
                values: Preferences::default(),
                original: Default::default(),
                ui: Default::default(),
            },
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot read desktop preferences; saving disabled");
                Self {
                    path: None,
                    values: Preferences::default(),
                    original: Default::default(),
                    ui: Default::default(),
                }
            }
        }
    }

    fn from_bytes(path: &Path, bytes: &[u8]) -> serde_json::Result<Self> {
        let (values, original) = Self::decode(bytes)?;
        let ui = if let Some(ui) = original.get("silvestris") {
            let ui: SharedUiPreferences = serde_json::from_value(ui.clone())?;
            if ui.schema_version != 1 {
                return Err(serde_json::Error::io(std::io::Error::other(
                    "unsupported Silvestris preferences schema",
                )));
            }
            ui
        } else {
            // Handbook 14/19: preserve existing docked intent. New files
            // default to overlay; only an explicitly saved open pane pins.
            SharedUiPreferences {
                inspector_pinned: original.get("inspector_open") == Some(&true.into()),
                ..Default::default()
            }
        };
        Ok(Self {
            path: Some(path.to_path_buf()),
            values,
            original,
            ui,
        })
    }

    fn decode(
        bytes: &[u8],
    ) -> serde_json::Result<(Preferences, serde_json::Map<String, serde_json::Value>)> {
        let original = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(bytes)?;
        let values = serde_json::from_value(serde_json::Value::Object(original.clone()))?;
        Ok((values, original))
    }

    /// Prepare the complete document without touching the disk. `None` when
    /// saving is disabled (no location, or the existing file was unreadable).
    /// The original map, flattened UI extras and unknown fields are preserved.
    pub fn snapshot(&self) -> serde_json::Result<Option<Snapshot>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let mut document = self.original.clone();
        document.insert("silvestris".into(), serde_json::to_value(&self.ui)?);
        if let serde_json::Value::Object(known) = serde_json::to_value(&self.values)? {
            document.extend(known);
        }
        Ok(Some(Snapshot {
            path: path.clone(),
            bytes: serde_json::to_vec_pretty(&document)?,
        }))
    }
}

/// One prepared `desktop.json` document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// File it replaces.
    pub path: PathBuf,
    /// Complete new contents.
    pub bytes: Vec<u8>,
}

/// Replace `snapshot.path` with a sibling temporary file and a rename. A
/// failed write or rename leaves the previous file intact; `std::fs::rename`
/// replaces the destination on both Unix and Windows.
pub fn write_atomic(snapshot: &Snapshot) -> std::io::Result<()> {
    let path = &snapshot.path;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension("json.tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)?;
    file.write_all(&snapshot.bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(error) = std::fs::rename(&temporary, path) {
        if let Err(cleanup) = crate::cleanup::remove_if_present(&temporary) {
            tracing::debug!(path = %temporary.display(), %cleanup, "could not remove the temporary preferences file");
        }
        return Err(error);
    }
    // Persist the directory entry so a power loss cannot undo the rename.
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        match std::fs::File::open(dir) {
            Ok(dir) => {
                if let Err(error) = dir.sync_all() {
                    tracing::warn!(path = %path.display(), %error, "preferences renamed but the directory entry was not synced");
                }
            }
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot open the preferences directory to sync it");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_for_test(store: &Store) {
        // Mirrors the deleted `save` contract: saving disabled is a no-op
        // (unreadable-file tests pin this); real failures fail the test.
        if let Some(snapshot) = store.snapshot().expect("snapshot serializes for test save") {
            write_atomic(&snapshot).expect("test save writes the preferences file");
        }
    }

    fn test_directory(name: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("lotus-prefs-{}-{name}-{nonce}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn shell_migration_preserves_saved_dock_intent_and_legacy_layout() {
        let dir = test_directory("shell");
        let path = dir.join("desktop.json");
        assert!(!Store::load(Some(path.clone())).ui.inspector_pinned);
        for open in [false, true] {
            let old = serde_json::json!({"sessions_open": false, "sessions_width": 333.,
                "inspector_open": open, "inspector_width": 512.,
                "settings_bounds": [1., 2., 900., 700.]});
            std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
            let mut store = Store::load(Some(path.clone()));
            assert_eq!(store.ui.inspector_pinned, open);
            assert_eq!(store.ui.inspector_panel, "cpu");
            store.ui.inspector_panel = "gpu".into();
            store
                .ui
                .extra
                .insert("future".into(), serde_json::json!({"a": [1, 2]}));
            save_for_test(&store);
            let bytes = std::fs::read(&path).unwrap();
            let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            for (key, value) in old.as_object().unwrap() {
                assert_eq!(document.get(key), Some(value), "{key}");
            }
            let loaded = Store::load(Some(path.clone()));
            assert_eq!(loaded.ui.inspector_pinned, open);
            assert_eq!(loaded.ui.inspector_panel, "gpu");
            assert_eq!(loaded.ui.extra, store.ui.extra);
            save_for_test(&loaded);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn aqua_light_fills_only_unsaved_theme_dimensions() {
        use silvestris::ThemeId;

        let dir = test_directory("theme-default");
        let path = dir.join("desktop.json");
        assert_eq!(
            Store::load(Some(path.clone())).ui.theme_id(),
            ThemeId::AQUA_LIGHT
        );
        for (saved, expected) in [
            (r#"{"inspector_open":true}"#, ThemeId::AQUA_LIGHT),
            (
                r#"{"silvestris":{"theme_family":"Geist"}}"#,
                ThemeId::GEIST_LIGHT,
            ),
            (
                r#"{"silvestris":{"appearance":"Dark"}}"#,
                ThemeId::AQUA_DARK,
            ),
            (
                r#"{"silvestris":{"theme_family":"Geist","appearance":"Dark"}}"#,
                ThemeId::GEIST_DARK,
            ),
        ] {
            std::fs::write(&path, saved).unwrap();
            let store = Store::load(Some(path.clone()));
            assert!(store.path.is_some(), "{saved}");
            assert_eq!(store.ui.theme_id(), expected);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn theme_dimensions_round_trip_without_changing_layout_or_future_fields() {
        let dir = test_directory("themes");
        let path = dir.join("desktop.json");
        std::fs::write(
            &path,
            br#"{"sessions_width":333,"inspector_width":511,"silvestris":{"future":[1,2]}}"#,
        )
        .unwrap();
        for id in silvestris::ThemeId::ALL {
            let mut store = Store::load(Some(path.clone()));
            store.ui.theme_family = id.family;
            store.ui.appearance = id.appearance;
            save_for_test(&store);
            let loaded = Store::load(Some(path.clone()));
            assert_eq!(loaded.ui.theme_id(), id);
            assert_eq!(loaded.ui.extra["future"], serde_json::json!([1, 2]));
            assert_eq!(
                (loaded.values.sessions_width, loaded.values.inspector_width),
                (333., 511.)
            );
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn window_control_side_defaults_right_and_round_trips_independently() {
        use silvestris::core::presentation::WindowControlSide;
        let dir = test_directory("window-side");
        let path = dir.join("desktop.json");
        std::fs::write(&path, r#"{"silvestris":{"future":true}}"#).unwrap();
        let mut store = Store::load(Some(path.clone()));
        assert_eq!(store.ui.window_control_side, WindowControlSide::Right);
        assert_eq!(store.ui.theme_id(), silvestris::ThemeId::AQUA_LIGHT);
        assert!(store.ui.set_window_control_side(WindowControlSide::Left));
        assert!(!store.ui.set_window_control_side(WindowControlSide::Left));
        store.ui.theme_family = silvestris::ThemeFamily::Geist;
        save_for_test(&store);
        let loaded = Store::load(Some(path.clone()));
        assert_eq!(loaded.ui.window_control_side, WindowControlSide::Left);
        assert_eq!(loaded.ui.theme_family, silvestris::ThemeFamily::Geist);
        assert_eq!(loaded.ui.extra["future"], serde_json::json!(true));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_window_control_side_never_overwrites_the_file() {
        let dir = test_directory("window-side-invalid");
        let path = dir.join("desktop.json");
        let text = r#"{"silvestris":{"window_control_side":"middle"}}"#;
        std::fs::write(&path, text).unwrap();
        let store = Store::load(Some(path.clone()));
        assert!(store.path.is_none(), "invalid side must disable saving");
        save_for_test(&store);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unsupported_or_malformed_shell_metadata_is_preserved() {
        let dir = test_directory("shell-invalid");
        let path = dir.join("desktop.json");
        for text in [
            r#"{"silvestris":{"schema_version":2,"future":true}}"#,
            r#"{"silvestris":{"inspector_pinned":"bad"}}"#,
            r#"{"silvestris":null}"#,
            r#"{"silvestris":{"theme_family":"future"}}"#,
            r#"{"silvestris":{"appearance":"future"}}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            let store = Store::load(Some(path.clone()));
            assert!(store.path.is_none());
            save_for_test(&store);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn saves_known_edits_without_losing_future_ui_fields() {
        let dir = test_directory("forward");
        let path = dir.join("desktop.json");
        let original = serde_json::json!({
            "sessions_open": false,
            "sessions_width": 333.0,
            "inspector_width": 512.0,
            "settings_bounds": [40.0, 60.0, 900.0, 700.0],
            "schema_version": 7,
            "appearance": {"family": "future", "extra": [1, null, {"a": true}]},
            "future_null": null
        });
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let mut store = Store::load(Some(path.clone()));
        assert!(store.path.is_some());
        assert_eq!(store.values.sessions_width, 333.0);
        // Settings edits reconstruct the typed object; extras must survive that path.
        let mut edited = serde_json::to_value(&store.values).unwrap();
        edited["sessions_open"] = true.into();
        store.values = serde_json::from_value(edited).unwrap();
        save_for_test(&store);
        let first = std::fs::read(&path).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(saved["sessions_open"], true);
        for key in [
            "sessions_width",
            "inspector_width",
            "settings_bounds",
            "schema_version",
            "appearance",
            "future_null",
        ] {
            assert_eq!(saved.get(key), original.get(key), "{key}");
        }
        save_for_test(&Store::load(Some(path.clone())));
        assert_eq!(std::fs::read(&path).unwrap(), first, "idempotent save");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_known_values_and_non_objects_are_never_overwritten() {
        let dir = test_directory("invalid");
        let path = dir.join("desktop.json");
        for bytes in [
            b"null".as_slice(),
            b"[]".as_slice(),
            br#"{"sessions_width":"bad","future":true}"#.as_slice(),
        ] {
            std::fs::write(&path, bytes).unwrap();
            let store = Store::load(Some(path.clone()));
            assert!(store.path.is_none());
            save_for_test(&store);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn io_read_failures_disable_saving() {
        let dir = test_directory("io-error");
        // Reading a directory as a file fails on Windows and Unix. It must not
        // be treated as a new preferences file, even if the path later changes.
        let store = Store::load(Some(dir.clone()));
        assert!(store.path.is_none());
        std::fs::remove_dir(&dir).unwrap();
        save_for_test(&store);
        assert!(!dir.exists());
        assert!(!dir.with_extension("json.tmp").exists());
    }

    /// lotus#50: `lotus.desktop.*` descriptors carry these defaults and the layout bounds.
    #[test]
    fn registry_matches_defaults_and_bounds() {
        use crate::layout::{INSPECTOR_MAX, INSPECTOR_MIN, SESSION_MAX, SESSION_MIN};
        use lotus_session::workspace::{RATIO_MAX, RATIO_MIN};
        use lotus_settings::{Kind, Owner, Registry};
        let defaults = serde_json::to_value(Preferences::default()).unwrap();
        let all_fields = defaults.as_object().unwrap();
        // Panel state is application-owned persistence, not a registry row.
        let fields: Vec<_> = all_fields
            .iter()
            .filter(|(key, _)| {
                !matches!(
                    key.as_str(),
                    "open_content_panel" | "assets_panel" | "trace_panel"
                )
            })
            .collect();
        let desktop: Vec<_> = Registry::builtin()
            .descriptors()
            .iter()
            .filter(|d| d.owner == Owner::Desktop)
            .collect();
        assert_eq!(desktop.len(), fields.len());
        for d in desktop {
            let field = d.key.strip_prefix("lotus.desktop.").unwrap();
            let value = fields
                .iter()
                .find(|(key, _)| key.as_str() == field)
                .map(|(_, value)| *value);
            assert_eq!(value, Some(&d.default), "{}", d.key);
        }
        for (key, min, max) in [
            ("sessions_width", SESSION_MIN, SESSION_MAX),
            ("inspector_width", INSPECTOR_MIN, INSPECTOR_MAX),
            ("split_ratio", RATIO_MIN, RATIO_MAX),
        ] {
            let d = Registry::builtin()
                .get(&format!("lotus.desktop.{key}"))
                .unwrap();
            let Kind::Float {
                min: Some(low),
                max: Some(high),
            } = d.kind
            else {
                panic!("{key} is {:?}", d.kind)
            };
            // The window stores f32; compare at that precision.
            assert_eq!((low as f32, high as f32), (min, max), "{key}");
        }
    }

    #[test]
    fn round_trips_and_never_overwrites_an_unreadable_file() {
        let dir = std::env::temp_dir().join(format!("lotus-prefs-{}", std::process::id()));
        let path = dir.join("desktop.json");
        crate::cleanup::remove_dir_if_present(&dir).expect("remove the test directory");
        let mut store = Store::load(Some(path.clone()));
        assert_eq!(store.values, Preferences::default());
        assert!(!store.values.discord_presence, "presence is opt-in");
        store.values.inspector_width = 512.0;
        save_for_test(&store);
        assert_eq!(
            Store::load(Some(path.clone())).values.inspector_width,
            512.0
        );
        // Unknown and missing fields: defaults fill the gaps.
        std::fs::write(&path, br#"{"sessions_open":false,"future":1}"#).unwrap();
        let partial = Store::load(Some(path.clone())).values;
        assert!(!partial.sessions_open);
        assert_eq!(partial.inspector_width, INSPECTOR_DEFAULT);
        std::fs::write(&path, b"not json").unwrap();
        let broken = Store::load(Some(path.clone()));
        assert!(broken.path.is_none());
        save_for_test(&broken);
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
        crate::cleanup::remove_dir_if_present(&dir).expect("remove the test directory");
    }

    #[test]
    fn missing_scale_defaults_to_baseline_follow_and_round_trips_independence() {
        use silvestris::core::scale_preferences::{FontScaleMode, ScalePercent, ScalePreferences};

        let dir = test_directory("scale-default");
        let path = dir.join("desktop.json");
        let store = Store::load(Some(path.clone()));
        assert_eq!(store.ui.scale, ScalePreferences::default());
        assert_eq!(store.ui.scale.ui_percent(), ScalePercent::BASELINE);
        assert_eq!(store.ui.scale.font_mode(), FontScaleMode::FollowInterface);

        // Equal percentages do not mean linked: the mode is part of the value.
        let independent = ScalePreferences::default()
            .with_ui_percent(ScalePercent::try_from(130).unwrap())
            .with_font_percent(ScalePercent::try_from(130).unwrap());
        let mut store = Store::load(Some(path.clone()));
        store.ui.scale = independent;
        save_for_test(&store);
        let loaded = Store::load(Some(path.clone()));
        assert_eq!(loaded.ui.scale, independent);
        assert_eq!(
            loaded.ui.scale.font_mode(),
            FontScaleMode::Independent(ScalePercent::try_from(130).unwrap())
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn an_out_of_range_scale_is_an_invalid_known_field() {
        let dir = test_directory("scale-invalid");
        let path = dir.join("desktop.json");
        for text in [
            r#"{"silvestris":{"scale":{"ui_percent":50}}}"#,
            r#"{"silvestris":{"scale":{"ui_percent":201}}}"#,
            r#"{"silvestris":{"scale":{"font":{"mode":"independent","percent":74}}}}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            let store = Store::load(Some(path.clone()));
            assert!(store.path.is_none(), "{text} must disable saving");
            save_for_test(&store);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn the_atomic_writer_replaces_successfully_and_leaves_no_temporary() {
        let dir = test_directory("atomic");
        let path = dir.join("desktop.json");
        let first = Snapshot {
            path: path.clone(),
            bytes: br#"{"sessions_width":300}"#.to_vec(),
        };
        let second = Snapshot {
            path: path.clone(),
            bytes: br#"{"sessions_width":400}"#.to_vec(),
        };
        write_atomic(&first).unwrap();
        write_atomic(&second).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), br#"{"sessions_width":400}"#);
        assert!(!path.with_extension("json.tmp").exists());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
