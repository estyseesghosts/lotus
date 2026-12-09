use std::io;

/// Cancellation is serialized with the transition from waiting for admission to
/// dispatch. Once dispatch starts, the worker exchange must drain to its reply.
#[derive(Clone, Debug)]
pub struct DebugCancellation(pub(super) tokio::sync::watch::Sender<DebugPhase>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DebugPhase {
    Waiting,
    Dispatched,
    Cancelled,
    Discarded,
}

impl Default for DebugCancellation {
    fn default() -> Self {
        Self(tokio::sync::watch::Sender::new(DebugPhase::Waiting))
    }
}

impl DebugCancellation {
    /// Returns whether the operation crossed its dispatch boundary.
    pub fn cancel(&self) -> bool {
        let mut dispatched = false;
        self.0.send_if_modified(|phase| match *phase {
            DebugPhase::Waiting => {
                *phase = DebugPhase::Cancelled;
                true
            }
            DebugPhase::Dispatched => {
                dispatched = true;
                *phase = DebugPhase::Discarded;
                true
            }
            DebugPhase::Cancelled => false,
            DebugPhase::Discarded => {
                dispatched = true;
                false
            }
        });
        dispatched
    }

    /// Refuse the command when the scope's precondition is not met.
    pub fn check(&self) -> io::Result<()> {
        match *self.0.borrow() {
            DebugPhase::Cancelled | DebugPhase::Discarded => Err(debug_cancelled()),
            DebugPhase::Waiting | DebugPhase::Dispatched => Ok(()),
        }
    }

    fn dispatch(&self) -> io::Result<()> {
        let changed = self.0.send_if_modified(|phase| {
            if *phase != DebugPhase::Waiting {
                return false;
            }
            *phase = DebugPhase::Dispatched;
            true
        });
        if changed {
            Ok(())
        } else {
            Err(debug_cancelled())
        }
    }
}

pub(super) fn debug_cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "debugger request cancelled")
}

/// What a debug command needs from the session before it runs.
#[derive(Clone, Copy, Default)]
pub enum DebugPrecondition<'a> {
    /// No precondition.
    #[default]
    None,
    /// The session must be paused.
    Paused,
    /// Guest memory at the command's address must equal these bytes.
    MemoryBytes(&'a [u8]),
    /// The session's scan generation must match.
    ScanGeneration(u64),
    /// A process and thread must be current.
    Thread {
        /// Process ID the command targets.
        process: u32,
        /// Thread ID it targets.
        thread: u32,
    },
}

#[derive(Default)]
pub(super) struct DebugScope<'a> {
    pub(super) target: Option<(u64, u64)>,
    pub(super) cancellation: Option<&'a DebugCancellation>,
    pub(super) precondition: DebugPrecondition<'a>,
}

impl DebugScope<'_> {
    pub(super) fn dispatch(&self) -> io::Result<()> {
        self.cancellation
            .map_or(Ok(()), DebugCancellation::dispatch)
    }
}

/// Host policy covers audio controls as well as guest writes.
pub fn debug_requires_control(command: &lotus_protocol::debug::DebugCommand) -> bool {
    use lotus_protocol::debug::DebugCommand;
    command.mutates()
        || matches!(
            command,
            DebugCommand::AudioFocus { .. } | DebugCommand::AudioCapture { .. }
        )
}
