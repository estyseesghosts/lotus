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

#[cfg(feature = "silvestris-ui")]
use gpui::AsyncApp;
use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::preferences::{write_atomic, Preferences, Snapshot, Store};

#[cfg(feature = "silvestris-ui")]
use silvestris::persist_queue::{self, PersistQueue};

pub struct DesktopPreferences {
    store: Store,
    #[cfg(feature = "silvestris-ui")]
    queue: Option<PersistQueue>,
    #[cfg(feature = "silvestris-ui")]
    notified: bool,
    last_error: Option<String>,
    dismissed: bool,
}

impl DesktopPreferences {
    /// Open the document at `path`. `None` keeps it in memory only.
    pub fn open(path: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        Self::open_with(path, |snapshot| write_atomic(&snapshot), cx)
    }

    /// Open with a caller-supplied writer, used by tests that need to force a
    /// failure or control completion order.
    pub fn open_with(
        path: Option<PathBuf>,
        write: impl Fn(Snapshot) -> std::io::Result<()> + Send + Sync + 'static,
        cx: &mut App,
    ) -> Entity<Self> {
        let store = Store::load(path);
        #[cfg(feature = "silvestris-ui")]
        let mut queue = store
            .path
            .is_some()
            .then(|| PersistQueue::new(move |snapshot: Snapshot| write(snapshot)));
        #[cfg(not(feature = "silvestris-ui"))]
        let _ = write;
        #[cfg(feature = "silvestris-ui")]
        if let Some(queue) = queue.as_ref() {
            queue.register(cx);
        }
        cx.new(|_| Self {
            store,
            #[cfg(feature = "silvestris-ui")]
            queue: queue.take(),
            #[cfg(feature = "silvestris-ui")]
            notified: false,
            last_error: None,
            dismissed: false,
        })
    }

    /// A document that never touches the disk, for previews and tests.
    pub fn memory(cx: &mut App) -> Entity<Self> {
        Self::open(None, cx)
    }

    #[must_use]
    pub fn values(&self) -> &Preferences {
        &self.store.values
    }

    #[cfg(feature = "silvestris-ui")]
    #[must_use]
    pub fn ui(&self) -> &crate::preferences::SharedUiPreferences {
        &self.store.ui
    }

    /// Whether this document may be written. False after an unreadable or
    /// unsupported existing file.
    #[must_use]
    pub fn writable(&self) -> bool {
        self.store.path.is_some()
    }

    /// The most recent background write failure, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// A failure the UI has not dismissed.
    #[must_use]
    pub fn error_visible(&self) -> bool {
        self.last_error.is_some() && !self.dismissed
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        if self.error_visible() {
            self.dismissed = true;
            cx.notify();
        }
    }

    /// Change the document and schedule the latest snapshot. Returns whether
    /// anything changed. The comparison happens before the write, so an
    /// observer or a redundant control commit cannot queue a save.
    pub fn mutate(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Store),
    ) -> bool {
        let before = (self.store.values.clone(), self.ui_before());
        change(&mut self.store);
        if self.store.values == before.0 && self.ui_before() == before.1 {
            return false;
        }
        self.schedule(cx, key);
        true
    }

    #[cfg(feature = "silvestris-ui")]
    fn ui_before(&self) -> Option<crate::preferences::SharedUiPreferences> {
        Some(self.store.ui.clone())
    }

    #[cfg(not(feature = "silvestris-ui"))]
    fn ui_before(&self) -> Option<()> {
        None
    }

    /// Publish the current document as the newest snapshot.
    fn schedule(&mut self, cx: &mut Context<Self>, key: &str) {
        #[cfg(feature = "silvestris-ui")]
        {
            self.install_notify(cx);
            let Some(queue) = self.queue.as_mut() else {
                return;
            };
            match self.store.snapshot() {
                Ok(Some(snapshot)) => queue.schedule(snapshot, cx),
                Ok(None) => {}
                Err(error) => self.report_error(error.to_string(), cx),
            }
            let _ = key;
        }
        #[cfg(not(feature = "silvestris-ui"))]
        {
            let _ = (cx, key);
        }
    }

    #[cfg(feature = "silvestris-ui")]
    fn install_notify(&mut self, cx: &mut Context<Self>) {
        if self.notified {
            return;
        }
        let Some(queue) = self.queue.as_mut() else {
            return;
        };
        let weak = cx.weak_entity();
        queue.set_notify(move |cx: &AsyncApp, result: &std::io::Result<()>| {
            cx.update(|cx| {
                let _ = weak.update(cx, |prefs, cx| prefs.write_finished(result, cx));
            });
        });
        self.notified = true;
    }

    #[cfg(feature = "silvestris-ui")]
    fn write_finished(&mut self, result: &std::io::Result<()>, cx: &mut Context<Self>) {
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

    #[cfg(any(feature = "silvestris-ui", test))]
    fn report_error(&mut self, message: String, cx: &mut Context<Self>) {
        if self.last_error.as_deref() != Some(message.as_str()) {
            self.last_error = Some(message);
            self.dismissed = false;
            cx.notify();
        }
    }

    /// Write the newest document synchronously. Application termination calls
    /// this after the UI has stopped changing preferences; the queue's lock
    /// serialises it with a background write already in flight.
    pub fn flush_now(&mut self, cx: &mut Context<Self>) -> std::io::Result<()> {
        #[cfg(feature = "silvestris-ui")]
        {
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
        #[cfg(not(feature = "silvestris-ui"))]
        {
            let _ = cx;
            self.store.save();
            Ok(())
        }
    }
}

struct GlobalDesktopPreferences(Entity<DesktopPreferences>);

impl Global for GlobalDesktopPreferences {}

/// Install the application's one preferences entity.
pub fn install(path: Option<PathBuf>, cx: &mut App) -> Entity<DesktopPreferences> {
    let entity = DesktopPreferences::open(path, cx);
    cx.set_global(GlobalDesktopPreferences(entity.clone()));
    entity
}

/// The installed entity, if application start-up created it.
#[must_use]
pub fn get(cx: &App) -> Option<Entity<DesktopPreferences>> {
    cx.try_global::<GlobalDesktopPreferences>()
        .map(|global| global.0.clone())
}

/// The installed entity, or a fresh in-memory document. Tests use this so a
/// preview does not write the developer's real preferences.
pub fn ensure(cx: &mut App) -> Entity<DesktopPreferences> {
    get(cx).unwrap_or_else(|| install(None, cx))
}

/// Install the document at `path` as the application owner. Tests use it to
/// replace the global with a reachable fixture.
pub fn install_at(path: Option<PathBuf>, cx: &mut App) -> Entity<DesktopPreferences> {
    install(path, cx)
}

#[cfg(feature = "silvestris-ui")]
impl DesktopPreferences {
    /// Record the theme the application actually applied (including a CLI
    /// override) without scheduling a write. A real theme edit later persists
    /// the current value.
    pub fn remember_active_theme(&mut self, id: silvestris::ThemeId) {
        self.store.ui.theme_family = id.family;
        self.store.ui.appearance = id.appearance;
    }

    /// Synchronise the persisted scale with the runtime after a menu, key or
    /// settings edit. Compares first, so a no-op command does not write.
    pub fn adopt_scale(
        &mut self,
        cx: &mut Context<Self>,
        preferences: silvestris::core::scale_preferences::ScalePreferences,
    ) -> bool {
        self.mutate("scale", cx, |store| {
            store.ui.scale = preferences;
        })
    }
}

/// Flush the installed document from an application-termination path. Runs
/// any Silvestris flush hooks first so queues other than this one also drain.
pub fn flush_on_quit(cx: &mut App) {
    // A Settings field defers its value until submit or blur. Publish the
    // last typed value before the queues take their final snapshot.
    #[cfg(feature = "silvestris-ui")]
    crate::settings_window::flush_pending(cx);
    #[cfg(feature = "silvestris-ui")]
    persist_queue::run_flush_hooks(cx);
    if let Some(entity) = get(cx) {
        if let Err(error) = entity.update(cx, |prefs, cx| prefs.flush_now(cx)) {
            tracing::warn!(%error, "cannot flush desktop preferences on quit");
        }
    }
    #[cfg(feature = "silvestris-ui")]
    if let Err(error) = persist_queue::flush_all(cx) {
        tracing::warn!(%error, "cannot flush queued preferences on quit");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                p.mutate("sessions", cx, |store| store.values.sessions_open = false)
            });
            other.update(cx, |p, cx| {
                p.mutate("inspector", cx, |store| {
                    store.values.inspector_width = 412.0
                })
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = crate::preferences::Store::load(Some(path.clone()));
            assert!(!fresh.values.sessions_open);
            assert_eq!(fresh.values.inspector_width, 412.0);
        });
        let _ = std::fs::remove_file(path);
    }

    /// The last drag value and the theme edit are both in the document when
    /// Quit flushes, even though no tick wrote synchronously.
    #[cfg(feature = "silvestris-ui")]
    #[test]
    fn rapid_drag_then_theme_then_quit_writes_the_last_values() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("drag-theme");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            for width in [350.0, 370.0, 390.0, 411.0] {
                prefs.update(cx, |p, cx| {
                    p.mutate("sessions_width", cx, |store| {
                        store.values.sessions_width = width
                    })
                });
            }
            prefs.update(cx, |p, cx| {
                p.mutate("theme", cx, |store| {
                    store.ui.theme_family = silvestris::ThemeFamily::Geist;
                    store.ui.appearance = silvestris::Appearance::Dark;
                })
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = crate::preferences::Store::load(Some(path.clone()));
            assert_eq!(fresh.values.sessions_width, 411.0);
            assert_eq!(fresh.ui.theme_id(), silvestris::ThemeId::GEIST_DARK);
        });
        let _ = std::fs::remove_file(path);
    }

    /// A writer that records every committed document sees the newer value
    /// last even when both edits are scheduled before the queue settles. The
    /// queue may drop the older snapshot entirely; it may never commit it
    /// after the newer one.
    #[cfg(feature = "silvestris-ui")]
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
                    crate::preferences::write_atomic(&snapshot)
                },
                cx,
            );
            prefs.update(cx, |p, cx| {
                p.mutate("older", cx, |store| store.values.sessions_width = 100.0)
            });
            prefs.update(cx, |p, cx| {
                p.mutate("newer", cx, |store| store.values.sessions_width = 220.0)
            });
            prefs
        });
        app.executor().advance_clock(
            silvestris::persist_queue::SETTLE + std::time::Duration::from_millis(20),
        );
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
        assert_eq!(
            crate::preferences::Store::load(Some(path.clone()))
                .values
                .sessions_width,
            220.0
        );
        let _ = std::fs::remove_file(path);
    }

    /// A coalesced pair of edits leaves the newer value, never the older one.
    #[test]
    fn an_older_snapshot_cannot_overwrite_the_latest_edit() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("ordering");
        app.update(|cx| {
            let prefs = install(Some(path.clone()), cx);
            prefs.update(cx, |p, cx| {
                p.mutate("first", cx, |store| store.values.sessions_width = 100.0)
            });
            prefs.update(cx, |p, cx| {
                p.mutate("second", cx, |store| store.values.sessions_width = 220.0)
            });
            // Quit publishes the current document as the newest revision.
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            let fresh = crate::preferences::Store::load(Some(path.clone()));
            assert_eq!(fresh.values.sessions_width, 220.0);
        });
        let _ = std::fs::remove_file(path);
    }

    /// A failing write leaves the previously written file intact and surfaces
    /// an error; the next write repairs the document and clears the error.
    /// The injected writer belongs to the queue-backed Silvestris build.
    #[cfg(feature = "silvestris-ui")]
    #[test]
    fn a_failed_write_keeps_the_last_file_and_retry_recovers() {
        let app = gpui::TestAppContext::single();
        let path = temp_path("retry");
        crate::preferences::Store::load(Some(path.clone())).save();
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
                        crate::preferences::write_atomic(&snapshot)
                    }
                },
                cx,
            );
            prefs.update(cx, |p, cx| {
                p.mutate("width", cx, |store| store.values.sessions_width = 500.0)
            });
            assert!(prefs.update(cx, |p, cx| p.flush_now(cx)).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before, "old file survives");
            assert!(prefs.read(cx).last_error().is_some());
            assert!(prefs.read(cx).error_visible());

            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            assert!(prefs.read(cx).last_error().is_none());
            assert_eq!(
                crate::preferences::Store::load(Some(path.clone()))
                    .values
                    .sessions_width,
                500.0
            );
        });
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        let _ = std::fs::remove_file(path);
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
                p.mutate("width", cx, |store| store.values.sessions_width = 999.0)
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
            assert_eq!(
                prefs.read(cx).values().sessions_width,
                999.0,
                "in-memory value applies"
            );
        });
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
        let _ = std::fs::remove_file(path);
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
                p.mutate("width", cx, |store| store.values.sessions_width = 333.0)
            });
            prefs.update(cx, |p, cx| p.flush_now(cx)).unwrap();
        });
        let output = std::process::Command::new("cat")
            .arg(&path)
            .output()
            .expect("fresh process reads the file");
        let document: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(document["sessions_width"], 333.0);
        let _ = std::fs::remove_file(path);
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
