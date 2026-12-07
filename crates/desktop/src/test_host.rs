//! Live test host: a real supervisor + mock-native worker + controller.
//!
//! Constructed only in tests. `TestHost::drop` shuts the controller down by
//! dropping it (its `Drop` joins the supervisor thread and clears state).

use std::path::PathBuf;

use lotus_protocol::envelope::SessionUuid;
use lotus_session::supervisor::HostConfig;

use crate::desktop_controller::{ControllerHandle, DesktopController, McpMode};

/// A live mock-native host for window tests.
pub(crate) struct TestHost {
    directory: PathBuf,
    controller: Option<DesktopController>,
}

impl TestHost {
    /// Start with one primary session created from a dummy asset.
    pub(crate) fn new() -> Self {
        let directory =
            std::env::temp_dir().join(format!("lotus-test-host-{}", SessionUuid::generate()));
        std::fs::create_dir_all(&directory).expect("test host directory");
        let asset = directory.join("demo.3dsx");
        std::fs::write(&asset, b"3DSX").expect("test host asset");
        let mut config = HostConfig::new(crate::mock_native_worker(), directory.join("store"));
        config.allow_control = true;
        config.assets.insert("demo".into(), asset);
        let controller =
            DesktopController::start(config, McpMode::Off).expect("test host controller starts");
        Self {
            directory,
            controller: Some(controller),
        }
    }

    /// The window handle for this host's controller.
    pub(crate) fn handle(&self) -> ControllerHandle {
        self.controller
            .as_ref()
            .expect("test host controller")
            .handle()
    }

    /// The supervisor's storage root (scratch files live under it).
    #[must_use]
    pub(crate) fn storage_root(&self) -> PathBuf {
        self.directory.join("store")
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        drop(self.controller.take());
        drop(std::fs::remove_dir_all(&self.directory));
    }
}
