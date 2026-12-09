//! Presentation focus: the window's requested session, the session
//! holding exclusive audio focus, and the session whose worker runs
//! at raised priority. Session-touching methods take the
//! [`SessionRegistry`] they read through; control-gated methods take
//! the host's `allow_control` flag.

use std::io;
use std::sync::Mutex;

use super::lock;
use super::SessionRegistry;

/// Focus state for one host: a pending show request, the audio-focus
/// holder, and the priority-raised session.
#[derive(Default)]
pub struct PresentationFocus {
    pub(super) focus_request: Mutex<Option<String>>,
    pub(super) audio_focus: Mutex<Option<String>>,
    /// Session whose worker runs at raised priority (`policy.focus_priority`).
    pub(super) focused: Mutex<Option<String>>,
}

impl PresentationFocus {
    /// Clear `id`'s priority focus when it stops.
    pub(super) fn clear_focused(&self, id: &str) {
        let mut focused = lock(&self.focused, "PresentationFocus.focused");
        if focused.as_deref() == Some(id) {
            *focused = None;
        }
    }

    /// The session a person is looking at (desktop selection, `lotus_focus_session`). With
    /// `policy.focus_priority` its worker runs in the above-normal priority class and the
    /// previously focused worker returns to normal. Nothing changes otherwise.
    pub fn set_focus(&self, id: &str, sessions: &SessionRegistry, focus_priority: bool) {
        if !focus_priority {
            return;
        }
        let previous = lock(&self.focused, "PresentationFocus.focused").replace(id.to_string());
        if previous.as_deref() == Some(id) {
            return;
        }
        for (session, raised) in previous
            .iter()
            .map(|p| (p.as_str(), false))
            .chain([(id, true)])
        {
            let Some(pid) = sessions.summary(session).ok().and_then(|s| s.telemetry.pid) else {
                continue;
            };
            // The supervisor holds the child's process handle, so this PID is not reused.
            if let Err(error) = crate::policy::set_priority(pid, raised) {
                tracing::warn!("worker {pid} priority not changed: {error}");
            }
        }
    }

    /// Host presentation policy; never pauses the guest or changes deterministic capture.
    pub async fn focus_audio(
        &self,
        id: &str,
        enabled: bool,
        sessions: &SessionRegistry,
        config: &super::HostConfig,
    ) -> io::Result<serde_json::Value> {
        use lotus_protocol::debug::DebugCommand;
        if !config.allow_control {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ));
        }
        let handle = sessions.handle(id)?;
        // The latest request owns focus at once (#45). Exchanges on one worker are FIFO on
        // its session lock, so a later hand-off away from `id` is applied after this one.
        // The previous holder is muted concurrently: a stalled worker delays only its own
        // mute, and may keep audio until it answers.
        let previous = {
            let mut focus = lock(&self.audio_focus, "PresentationFocus.audio_focus");
            if enabled {
                focus.replace(id.to_string()).filter(|old| old != id)
            } else {
                if focus.as_deref() == Some(id) {
                    *focus = None;
                }
                None
            }
        };
        let mute = async {
            let Some(old) = previous.and_then(|previous| sessions.handle(&previous).ok()) else {
                return Ok(serde_json::Value::Null);
            };
            let mut native = old.native.lock().await;
            native
                .debug(&DebugCommand::AudioFocus { enabled: false })
                .await
        };
        let apply = async {
            handle
                .native
                .lock()
                .await
                .debug(&DebugCommand::AudioFocus { enabled })
                .await
        };
        let (muted, result) = tokio::join!(mute, apply);
        if result.is_err() && enabled {
            let mut focus = lock(&self.audio_focus, "PresentationFocus.audio_focus");
            if focus.as_deref() == Some(id) {
                *focus = None;
            }
        }
        let result = result?;
        muted?;
        Ok(result)
    }

    /// Ask a windowed frontend to show `id`. Headless hosts ignore it.
    pub fn request_focus(
        &self,
        id: &str,
        sessions: &SessionRegistry,
        focus_priority: bool,
    ) -> io::Result<()> {
        sessions.handle(id)?;
        self.set_focus(id, sessions, focus_priority);
        *lock(&self.focus_request, "PresentationFocus.focus_request") = Some(id.to_string());
        Ok(())
    }

    /// Take the pending focus request, if any.
    #[must_use]
    pub fn take_focus_request(&self) -> Option<String> {
        lock(&self.focus_request, "PresentationFocus.focus_request").take()
    }
}
