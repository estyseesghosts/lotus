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

#[derive(Clone, Copy, Default)]
pub enum DebugPrecondition<'a> {
    #[default]
    None,
    Paused,
    MemoryBytes(&'a [u8]),
    ScanGeneration(u64),
    Thread {
        process: u32,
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
