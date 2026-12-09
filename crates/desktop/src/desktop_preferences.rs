//! One application-lifetime owner of `desktop.json`.
//!
//! Windows do not own a private [`Store`] clone: they hold the same entity and
//! ask it for field-level mutations. A mutation updates the in-memory document
//! immediately and hands the latest complete snapshot to one coalescing
//! [`PersistQueue`] per destination, which writes it off the UI thread.
//!
//! Windows that were open when another window edited a field re-read the
//! document from this entity, so an older snapshot can never overwrite a newer
//! edit. A malformed, unreadable or unsupported file leaves
//! [`Store::path`] empty; mutations then apply in memory and nothing is
//! written, so the original bytes survive.

use std::path::PathBuf;

use gpui::AsyncApp;
use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::preferences::{write_atomic, Preferences, Snapshot, Store};

use silvestris::persist_queue::{self, PersistQueue};

pub(crate) struct DesktopPreferences {
    store: Store,
    queue: Option<PersistQueue>,
    notified: bool,
    last_error: Option<String>,
    dismissed: bool,
}

impl DesktopPreferences {
    /// Open the document at `path`. `None` keeps it in memory only.
    pub(crate) fn open(path: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        Self::open_with(path, |snapshot| write_atomic(&snapshot), cx)
    }

    /// Open with a caller-supplied writer, used by tests that need to force a
    /// failure or control completion order.
    pub(crate) fn open_with(
        path: Option<PathBuf>,
        write: impl Fn(Snapshot) -> std::io::Result<()> + Send + Sync + 'static,
        cx: &mut App,
    ) -> Entity<Self> {
        let store = Store::load(path);
        let mut queue = store
            .path
            .is_some()
            .then(|| PersistQueue::new(move |snapshot: Snapshot| write(snapshot)));
        if let Some(queue) = queue.as_ref() {
            queue.register(cx);
        }
        cx.new(|_| Self {
            store,
            queue: queue.take(),
            notified: false,
            last_error: None,
            dismissed: false,
        })
    }

    #[must_use]
    pub(crate) fn values(&self) -> &Preferences {
        &self.store.values
    }

    #[must_use]
    pub(crate) fn ui(&self) -> &crate::preferences::SharedUiPreferences {
        &self.store.ui
    }

    /// Whether this document may be written. False after an unreadable or
    /// unsupported existing file.
    #[must_use]
    pub(crate) fn writable(&self) -> bool {
        self.store.path.is_some()
    }

    /// The most recent background write failure, if any.
    #[must_use]
    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// A failure the UI has not dismissed.
    #[must_use]
    pub(crate) fn error_visible(&self) -> bool {
        self.last_error.is_some() && !self.dismissed
    }

    pub(crate) fn dismiss_error(&mut self, cx: &mut Context<'_, Self>) {
        if self.error_visible() {
            self.dismissed = true;
            cx.notify();
        }
    }

    /// Change the document and schedule the latest snapshot. Returns whether
    /// anything changed. The comparison happens before the write, so an
    /// observer or a redundant control commit cannot queue a save.
    pub(crate) fn mutate(
        &mut self,
        cx: &mut Context<'_, Self>,
        change: impl FnOnce(&mut Store),
    ) -> bool {
        let before = (self.store.values.clone(), self.store.ui.clone());
        change(&mut self.store);
        if self.store.values == before.0 && self.store.ui == before.1 {
            return false;
        }
        self.schedule(cx);
        cx.notify();
        true
    }

    /// One `lotus.desktop.*` value from the document; `None` when unset.
    pub(crate) fn value(&self, key: &str) -> Option<serde_json::Value> {
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        serde_json::to_value(self.values())
            .ok()?
            .get(field)
            .cloned()
    }

    /// Change one `lotus.desktop.*` value after registry validation. Returns
    /// whether the registry accepted it; the document may still be unchanged.
    pub(crate) fn set_value(
        &mut self,
        cx: &mut Context<'_, Self>,
        key: &str,
        value: serde_json::Value,
    ) -> bool {
        let Some(descriptor) = lotus_settings::Registry::builtin().get(key) else {
            return false;
        };
        if descriptor.validate(&value).is_err() {
            return false;
        }
        if key == "lotus.desktop.discord_presence"
            && value == serde_json::Value::Bool(true)
            && crate::presence::application_id(self.values()).is_none()
        {
            return false;
        }
        let field = key.strip_prefix("lotus.desktop.").unwrap_or(key);
        let Ok(serde_json::Value::Object(mut values)) = serde_json::to_value(self.values()) else {
            return false;
        };
        values.insert(field.to_string(), value);
        let Ok(updated) = serde_json::from_value(serde_json::Value::Object(values)) else {
            return false;
        };
        self.mutate(cx, |store| store.values = updated);
        true
    }

    /// The saved theme identity.
    pub(crate) fn theme_id(&self) -> silvestris::ThemeId {
        self.ui().theme_id()
    }

    /// Save a theme identity and apply it.
    pub(crate) fn set_theme(&mut self, cx: &mut Context<'_, Self>, id: silvestris::ThemeId) {
        self.mutate(cx, |store| {
            store.ui.theme_family = id.family;
            store.ui.appearance = id.appearance;
        });
        silvestris::set_theme_preference(silvestris::ThemePreference::explicit(id), cx);
    }

    /// Save the window-control side; returns whether it changed.
    pub(crate) fn set_window_control_side(
        &mut self,
        cx: &mut Context<'_, Self>,
        side: silvestris::core::presentation::WindowControlSide,
    ) -> bool {
        let changed = self.mutate(cx, |store| store.ui.window_control_side = side);
        if changed {
            silvestris::theme::set_window_control_side(side, cx);
        }
        changed
    }

    /// Publish the current document as the newest snapshot.
    fn schedule(&mut self, cx: &mut Context<'_, Self>) {
        self.install_notify(cx);
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        match self.store.snapshot() {
            Ok(Some(snapshot)) => queue.schedule(snapshot, cx),
            Ok(None) => {}
            Err(error) => self.report_error(error.to_string(), cx),
        }
    }

    fn install_notify(&mut self, cx: &mut Context<'_, Self>) {
        if self.notified {
            return;
        }
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        let weak = cx.weak_entity();
        queue.set_notify(move |cx: &AsyncApp, result: &std::io::Result<()>| {
            cx.update(|cx| {
                weak.update(cx, |prefs, cx| prefs.write_finished(result, cx))
                    .ok();
            });
        });
        self.notified = true;
    }

    fn write_finished(&mut self, result: &std::io::Result<()>, cx: &mut Context<'_, Self>) {
        match result {
            Ok(()) => {
                if self.last_error.take().is_some() {
                    self.dismissed = false;
                    cx.notify();
                }
            }
            Err(error) => self.report_error(error.to_string(), cx),
        }
    }

    fn report_error(&mut self, message: String, cx: &mut Context<'_, Self>) {
        if self.last_error.as_deref() != Some(message.as_str()) {
            self.last_error = Some(message);
            self.dismissed = false;
            cx.notify();
        }
    }

    /// Write the newest document synchronously. Application termination calls
    /// this after the UI has stopped changing preferences; the queue's lock
    /// serialises it with a background write already in flight.
    pub(crate) fn flush_now(&mut self, cx: &mut Context<'_, Self>) -> std::io::Result<()> {
        if let Some(queue) = self.queue.as_mut() {
            if let Some(snapshot) = self.store.snapshot().map_err(std::io::Error::other)? {
                queue.schedule(snapshot, cx);
            }
            let result = queue.flush();
            match &result {
                Ok(()) => {
                    if self.last_error.take().is_some() {
                        self.dismissed = false;
                        cx.notify();
                    }
                }
                Err(error) => self.report_error(error.to_string(), cx),
            }
            return result;
        }
        Ok(())
    }
}

struct GlobalDesktopPreferences(Entity<DesktopPreferences>);

impl Global for GlobalDesktopPreferences {}

/// Install the application's one preferences entity.
pub(crate) fn install(path: Option<PathBuf>, cx: &mut App) -> Entity<DesktopPreferences> {
    let entity = DesktopPreferences::open(path, cx);
    cx.set_global(GlobalDesktopPreferences(entity.clone()));
    entity
}

/// The installed entity, if application start-up created it.
#[must_use]
pub(crate) fn get(cx: &App) -> Option<Entity<DesktopPreferences>> {
    cx.try_global::<GlobalDesktopPreferences>()
        .map(|global| global.0.clone())
}

/// The installed entity, or a fresh in-memory document. Tests use this so a
/// preview does not write the developer's real preferences.
pub(crate) fn ensure(cx: &mut App) -> Entity<DesktopPreferences> {
    get(cx).unwrap_or_else(|| install(None, cx))
}

impl DesktopPreferences {
    /// Record the theme the application actually applied (including a CLI
    /// override) without scheduling a write. A real theme edit later persists
    /// the current value.
    pub(crate) fn remember_active_theme(&mut self, id: silvestris::ThemeId) {
        self.store.ui.theme_family = id.family;
        self.store.ui.appearance = id.appearance;
    }
}

/// Flush the installed document from an application-termination path. Runs
/// any Silvestris flush hooks first so queues other than this one also drain.
pub(crate) fn flush_on_quit(cx: &mut App) {
    if let Err(error) = try_flush_on_quit(cx) {
        tracing::warn!(%error, "cannot flush desktop preferences on quit");
    }
}

/// The flush behind [`flush_on_quit`], returning every failure so the quit
/// sequence can put them in its report instead of only logging them (E2).
pub(crate) fn try_flush_on_quit(cx: &mut App) -> Result<(), String> {
    // A Settings field defers its value until submit or blur. Publish the
    // last typed value before the queues take their final snapshot.
    crate::settings_window::flush_pending(cx);
    persist_queue::run_flush_hooks(cx);
    let mut failures = Vec::new();
    if let Some(entity) = get(cx) {
        if let Err(error) = entity.update(cx, |prefs, cx| prefs.flush_now(cx)) {
            failures.push(format!("desktop preferences: {error}"));
        }
    }
    if let Err(error) = persist_queue::flush_all(cx) {
        failures.push(format!("queued preferences: {error}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_for_test(store: &Store) {
        let snapshot = store.snapshot().expect("snapshot serializes for test save");
        let snapshot = snapshot.expect("writable store has a snapshot path");
        write_atomic(&snapshot).expect("test save writes the preferences file");
    }

    fn temp_path(name: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "lotus-service-{}-{name}-{nonce}.json",
            std::process::id()
        ))
    }

    /// Two window handles are two clones of one entity, so neither can hold a
    /// stale document and overwrite the other's field.
    #[test]
    fn two_windows_editing_different_fields_keep_both_edits() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("two-windows");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            let other = prefs.clone();
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_open = false)
            });
            other.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.inspector_width = 412.0)
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = Store::load(Some(path.clone()));
            assert!(!fresh.values.sessions_open);
            assert_eq!(fresh.values.inspector_width, 412.0);
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// The last drag value and the theme edit are both in the document when
    /// Quit flushes, even though no tick wrote synchronously.
    #[test]
    fn rapid_drag_then_theme_then_quit_writes_the_last_values() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("drag-theme");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            for width in [350.0, 370.0, 390.0, 411.0] {
                prefs.update(cx, |p, cx| {
                    p.mutate(cx, |store| store.values.sessions_width = width)
                });
            }
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| {
                    store.ui.theme_family = silvestris::ThemeFamily::Geist;
                    store.ui.appearance = silvestris::Appearance::Dark;
                })
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = Store::load(Some(path.clone()));
            assert_eq!(fresh.values.sessions_width, 411.0);
            assert_eq!(fresh.ui.theme_id(), silvestris::ThemeId::GEIST_DARK);
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// A writer that records every committed document sees the newer value
    /// last even when both edits are scheduled before the queue settles. The
    /// queue may drop the older snapshot entirely; it may never commit it
    /// after the newer one.
    #[test]
    fn a_controllable_writer_never_commits_an_older_snapshot_after_a_newer_one() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("ordered-writer");
        let writes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = writes.clone();
        let prefs = app.update(|cx| {
            let prefs = DesktopPreferences::open_with(
                Some(path.clone()),
                move |snapshot| {
                    let document: serde_json::Value =
                        serde_json::from_slice(&snapshot.bytes).unwrap();
                    seen.lock()
                        .unwrap()
                        .push(document["sessions_width"].as_f64().unwrap());
                    write_atomic(&snapshot)
                },
                cx,
            );
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 100.0)
            });
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 220.0)
            });
            prefs
        });
        app.executor()
            .advance_clock(persist_queue::SETTLE + std::time::Duration::from_millis(20));
        app.run_until_parked();
        app.update(|cx| prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap());
        let order = writes.lock().unwrap().clone();
        assert_eq!(order.last(), Some(&220.0), "newest document commits last");
        assert!(
            !order
                .iter()
                .skip_while(|value| **value != 220.0)
                .any(|value| *value == 100.0),
            "an older snapshot committed after the newer one: {order:?}"
        );
        assert_eq!(Store::load(Some(path.clone())).values.sessions_width, 220.0);
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// A coalesced pair of edits leaves the newer value, never the older one.
    #[test]
    fn an_older_snapshot_cannot_overwrite_the_latest_edit() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("ordering");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 100.0)
            });
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 220.0)
            });
            // Quit publishes the current document as the newest revision.
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = Store::load(Some(path.clone()));
            assert_eq!(fresh.values.sessions_width, 220.0);
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// A failing write leaves the previously written file intact and surfaces
    /// an error; the next write repairs the document and clears the error.
    /// The injected writer belongs to the queue-backed Silvestris build.
    #[test]
    fn a_failed_write_keeps_the_last_file_and_retry_recovers() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("retry");
        save_for_test(&Store::load(Some(path.clone())));
        let before = std::fs::read(&path).unwrap();
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let writer_attempts = attempts.clone();
        app.update(|cx| {
            let prefs = DesktopPreferences::open_with(
                Some(path.clone()),
                move |snapshot| {
                    if writer_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        Err(std::io::Error::other("disk full"))
                    } else {
                        write_atomic(&snapshot)
                    }
                },
                cx,
            );
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 500.0)
            });
            assert!(prefs.update(cx, |p, cx| p.flush_now(cx)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before, "old file survives");
            assert!(prefs.read(cx).last_error().is_some());
            assert!(prefs.read(cx).error_visible());

            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            assert!(prefs.read(cx).last_error().is_none());
            assert_eq!(Store::load(Some(path.clone())).values.sessions_width, 500.0);
        });
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// Unreadable or malformed data keeps its exact bytes: mutations apply in
    /// memory and no queue exists.
    #[test]
    fn malformed_data_is_never_written_over() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("malformed");
        std::fs::write(&path, b"not json").unwrap();
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            assert!(!prefs.read(cx).writable());
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 999.0)
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            assert_eq!(
                prefs.read(cx).values().sessions_width,
                999.0,
                "in-memory value applies"
            );
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// The finished file decodes in a separate process, not just from the
    /// in-memory document.
    #[cfg(unix)]
    #[test]
    fn a_fresh_process_reads_the_saved_document() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("fresh-process");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            prefs.update(cx, |p, cx| {
                p.mutate(cx, |store| store.values.sessions_width = 333.0)
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
        });
        let output = std::process::Command::new("cat")
            .arg(&path)
            .output()
            .expect("fresh process reads the file");
        let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["sessions_width"], 333.0);
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    #[test]
    fn dismiss_hides_without_forgetting_the_failure() {
        let app = gpui::TestAppContext::single();
        app.update(|cx| {
            let prefs = DesktopPreferences::open_with(None, |_| Ok(()), cx);
            prefs.update(cx, |p, cx| {
                p.report_error("disk full".into(), cx);
                assert!(p.error_visible());
                p.dismiss_error(cx);
                assert!(!p.error_visible());
                assert_eq!(p.last_error(), Some("disk full"));
            });
        });
    }
}
