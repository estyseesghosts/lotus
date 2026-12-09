//! Windowed LOTUS: one shared host per storage root.
//!
//! An ordinary launch, a packaged Desktop launch and `--mcp-host` (SharedDesktop) all
//! start the persistent host or ask the running one to activate. `--mcp` is a stdio bridge
//! to that host; `--mcp-stdio` stays explicitly isolated with its own single client. With
//! no `host.json` the launch resolver creates or reads the packaged configuration
//! (`--data-dir`, `--backend`, `--fixture`).
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use gpui::App;
use gpui::AppContext;
use gpui::Bounds;
use lotus_desktop::desktop_controller::DesktopController;
use lotus_desktop::desktop_controller::McpMode;
use lotus_desktop::lotus_window::LotusWindow;
#[cfg(windows)]
use lotus_desktop::platform::window_visibility::ensure_visible;
use lotus_desktop::shared_host;
use lotus_desktop::shared_host::Blocked;
use lotus_desktop::shared_host::HostState;
use lotus_desktop::shared_host::RequestPolicy;
use lotus_session::host_resolve;
use lotus_session::host_resolve::Launch;
use lotus_session::host_resolve::Locations;
use lotus_session::root_lock::HostLock;
use lotus_session::supervisor::HostConfig;

use lotus_desktop::launch_args::parse;
use lotus_desktop::launch_args::LaunchMode;
use lotus_desktop::launch_args::UsageError;

const USAGE: &str = "usage: lotus-desktop [--mcp | --mcp-host | --mcp-stdio] [host.json] [--data-dir DIR] [--backend CITnLO|AZAHAR] [--fixture FILE.3dsx] [--configure-only] [--asset-dir handle=path ...] [--theme aqua-light|aqua-dark|geist-light|geist-dark]";

type InitialTheme = silvestris::ThemeId;

fn main() {
    let args = match parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(UsageError::Help) => {
            eprintln!("{USAGE}");
            return;
        }
        Err(error) => {
            let message = error.to_string();
            if message.is_empty() {
                eprintln!("{USAGE}");
            } else {
                eprintln!("{message}\n{USAGE}");
            }
            std::process::exit(2);
        }
    };
    let resolved = host_resolve::resolve(
        Launch {
            config: args.config_path.map(PathBuf::from),
            data_dir: args.data_dir,
            backend: args.backend,
            fixture: args.fixture,
            asset_dirs: args.asset_dirs,
        },
        &Locations::from_process(),
    )
    .unwrap_or_else(|error| {
        eprintln!("LOTUS: {error}");
        std::process::exit(2);
    });
    let backend_kind = shared_host::BackendKind::from_resolved(resolved.backend, &resolved.worker);
    // The one place LOTUS_DESKTOP_PREFERENCES is read: an explicit
    // override wins over the resolved desktop-preferences path. It is
    // passed down explicitly; nothing is published back into the
    // process environment.
    let preferences_path = std::env::var_os("LOTUS_DESKTOP_PREFERENCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| resolved.desktop_preferences.clone());
    if args.configure_only {
        match &resolved.config_path {
            #[expect(
                clippy::print_stdout,
                reason = "configure-only prints the config path for scripts"
            )]
            Some(path) => println!("{}", path.display()),
            None => eprintln!("LOTUS: no configuration file for this launch"),
        }
        return;
    }
    let config = resolved.config;
    if args.mode == LaunchMode::Bridge {
        bridge_stdio(&config, backend_kind);
        return;
    }
    // Ordinary, packaged and --mcp-host launches share one host;
    // --mcp-stdio never does.
    let mcp = match args.mode {
        LaunchMode::IsolatedStdio => McpMode::Stdio,
        _ => McpMode::Shared,
    };
    let host_root = if mcp == McpMode::Shared {
        Some(prepare_host(&config, backend_kind))
    } else {
        None
    };
    run_window(config, mcp, host_root, args.theme, preferences_path);
}

/// Storage root, request policy and ownership lock for this host.
struct PreparedHost {
    root: PathBuf,
    policy: RequestPolicy,
    ownership: HostLock,
}

/// Resolve the shared host for this storage root, activating a live one or claiming the
/// root for a new host. A second desktop never touches the first host's stores.
fn prepare_host(config: &HostConfig, backend_kind: shared_host::BackendKind) -> PreparedHost {
    let policy = RequestPolicy::of(config, backend_kind);
    let endpoint = shared_host::Endpoint::for_config(config).unwrap_or_else(|error| {
        eprintln!("LOTUS: {error}");
        std::process::exit(2);
    });
    let root = endpoint.root().to_path_buf();
    let mut busy_since: Option<Instant> = None;
    loop {
        if let Some(document) = shared_host::live_state(&root) {
            match shared_host::check_compatible(&document, &policy, &root) {
                Ok(()) => {
                    if endpoint.probe() {
                        activate_and_exit(&endpoint);
                    }
                    // A recycled PID can name a process that never served this root.
                    // Fall through to the ownership test instead of activating nothing.
                }
                Err(Blocked::Starting) => {
                    // A live host is still creating its controller and window.
                    shared_host::await_ready(&root, &policy).unwrap_or_else(|error| {
                        eprintln!("LOTUS: {error}");
                        std::process::exit(1);
                    });
                    continue;
                }
                Err(Blocked::Quitting) => {
                    // The previous host is stopping; wait for it to release the root.
                    wait_for_release(&root);
                    if shared_host::live_state(&root).is_some() {
                        eprintln!(
                            "LOTUS: the previous host for {} is still shutting down",
                            root.display()
                        );
                        std::process::exit(1);
                    }
                    continue;
                }
                Err(Blocked::Failed(error) | Blocked::Incompatible(error)) => {
                    eprintln!("LOTUS: {error}");
                    std::process::exit(1);
                }
            }
        }
        match HostLock::acquire(&root) {
            Ok(ownership) => {
                if let Err(error) =
                    shared_host::write_state(&root, &policy, HostState::Starting, None)
                {
                    eprintln!(
                        "LOTUS: cannot record host state at {}: {error}",
                        root.display()
                    );
                    std::process::exit(1);
                }
                return PreparedHost {
                    root,
                    policy,
                    ownership,
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::ResourceBusy => {
                // A raced launch may have won the root just after the state check. Give it
                // one startup to publish state; an owner that never does is a headless host.
                let since = *busy_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(2) {
                    eprintln!("LOTUS: {}", shared_host::root_busy(&root));
                    std::process::exit(1);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(error) => {
                eprintln!("LOTUS: {error}");
                std::process::exit(1);
            }
        }
    }
}

fn activate_and_exit(endpoint: &shared_host::Endpoint) -> ! {
    endpoint.activate().unwrap_or_else(|error| {
        eprintln!("LOTUS: cannot ask the running desktop to activate: {error}");
        std::process::exit(1);
    });
    eprintln!(
        "LOTUS is already running for {}; asked it to activate.",
        endpoint.root().display()
    );
    std::process::exit(0);
}

fn wait_for_release(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(45);
    while shared_host::live_state(root).is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// Bridge this process's stdin/stdout to the shared desktop, starting it when necessary.
fn bridge_stdio(config: &HostConfig, backend_kind: shared_host::BackendKind) {
    let endpoint = shared_host::Endpoint::for_config(config).unwrap_or_else(|error| {
        eprintln!("LOTUS shared MCP: {error}");
        std::process::exit(1);
    });
    let arguments: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|argument| {
            if argument == "--mcp" {
                "--mcp-host".into()
            } else {
                argument
            }
        })
        .collect();
    let executable = std::env::current_exe().unwrap_or_else(|error| {
        eprintln!("LOTUS shared MCP: {error}");
        std::process::exit(1);
    });
    if let Err(error) = endpoint.bridge(config, &executable, &arguments, backend_kind) {
        eprintln!("LOTUS shared MCP: {error}");
        std::process::exit(1);
    }
}

fn run_window(
    config: HostConfig,
    mcp: McpMode,
    host: Option<PreparedHost>,
    initial_theme: Option<InitialTheme>,
    preferences_path: PathBuf,
) {
    let application = gpui_platform::application();
    application.on_reopen(silvestris::lifecycle::reopen);
    application.run(move |cx: &mut App| {
        // One quit sequence (E2): install delegate + coordinator.
        let delegate = lotus_desktop::lotus_app::install(cx);
        if let Err(error) =
            lotus_desktop::ui_framework::initialize_with(Some(preferences_path), initial_theme, cx)
        {
            eprintln!("cannot initialize Silvestris: {error}");
            cx.quit();
            return;
        }
        let bounds = Bounds::centered(None, gpui::size(gpui::px(1280.0), gpui::px(880.0)), cx);
        let mut options = silvestris::window_role::role_options(
            silvestris::window_role::WindowRole::Document,
            "LOTUS",
            bounds,
            cx,
        );
        // Role options use a generic minimum; Lotus's main window has
        // a larger measured minimum that must survive role adoption.
        options.window_min_size = Some(gpui::size(gpui::px(720.), gpui::px(560.)));
        let (root, policy, ownership) = match host {
            Some(PreparedHost {
                root,
                policy,
                ownership,
            }) => (Some(root), Some(policy), Some(ownership)),
            None => (None, None, None),
        };
        // The app delegate owns the controller (G2): the window receives
        // only its handle, and Shutdown is wired to the same handle.
        let (controller, startup_error) = start_controller(config, mcp, ownership, &delegate);
        let window_controller = controller.clone();
        let window_error = startup_error.clone();
        let build = move |window: &mut gpui::Window, cx: &mut App| {
            cx.new(|cx| LotusWindow::new(window_controller, window_error, mcp, window, cx))
        };
        let opened = silvestris::chrome::open_window(options, cx, build);
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => {
                if let (Some(root), Some(policy)) = (&root, &policy) {
                    if let Err(write_error) = shared_host::write_state(
                        root,
                        policy,
                        HostState::Failed,
                        Some(error.to_string()),
                    ) {
                        eprintln!(
                            "LOTUS: cannot publish the failed state at {}: {write_error}",
                            shared_host::state_path(root).display()
                        );
                    }
                }
                eprintln!("LOTUS: cannot open the window: {error}");
                cx.quit();
                return;
            }
        };
        delegate.borrow_mut().set_reopen(move |cx| {
            drop(handle.update(cx, |_, window, _| window.activate_window()));
        });
        if !finish_startup(
            &root,
            &policy,
            controller.is_some(),
            &startup_error,
            &delegate,
            cx,
        ) {
            return;
        }
        #[cfg(windows)]
        drop(handle.update(cx, |_, window, _| ensure_visible(window)));
        cx.activate(true);
    });
}

/// Start the desktop controller and hand it to the app delegate, which
/// owns it (G2). Returns the window handle and the startup error, empty
/// when the controller started.
fn start_controller(
    config: HostConfig,
    mcp: McpMode,
    ownership: Option<HostLock>,
    delegate: &std::rc::Rc<std::cell::RefCell<lotus_desktop::lotus_app::LotusApp>>,
) -> (
    Option<lotus_desktop::desktop_controller::ControllerHandle>,
    String,
) {
    match DesktopController::start_owned(config, mcp, ownership) {
        Ok(started) => {
            let handle = started.handle();
            delegate.borrow_mut().adopt_controller(started);
            (Some(handle), String::new())
        }
        Err(error) => (None, error.to_string()),
    }
}

/// Act on the published startup state. Returns false when the caller
/// must stop the window.
fn finish_startup(
    root: &Option<PathBuf>,
    policy: &Option<RequestPolicy>,
    started: bool,
    startup_error: &str,
    delegate: &std::rc::Rc<std::cell::RefCell<lotus_desktop::lotus_app::LotusApp>>,
    cx: &mut App,
) -> bool {
    let (Some(root), Some(policy)) = (root, policy) else {
        if !started {
            eprintln!("LOTUS: {startup_error}");
        }
        return true;
    };
    match publish_startup_state(root, policy, started, startup_error) {
        Startup::Continue => true,
        Startup::Quit => {
            cx.quit();
            false
        }
        Startup::ExitFailure => {
            // A host bridges cannot discover is not a shared host:
            // run the shutdown sequence, then exit nonzero.
            let delegate = delegate.clone();
            cx.spawn(async move |cx| {
                let task = cx.update(|cx| delegate.borrow().begin_shutdown(cx));
                let report = task.await;
                tracing::debug!(?report, "shutdown finished before exit");
                std::process::exit(1);
            })
            .detach();
            false
        }
    }
}

/// What the caller does after the startup state is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Startup {
    /// The window keeps running.
    Continue,
    /// The controller never started: quit after reporting it.
    Quit,
    /// Ready could not be published: run the shutdown sequence, then
    /// exit 1.
    ExitFailure,
}

/// Publish the startup state for a claimed host (E2.6).
fn publish_startup_state(
    root: &Path,
    policy: &RequestPolicy,
    started: bool,
    startup_error: &str,
) -> Startup {
    if started {
        match publish_ready(root, policy) {
            Ok(()) => Startup::Continue,
            Err(message) => {
                eprintln!("{message}");
                Startup::ExitFailure
            }
        }
    } else {
        // Report the cause to waiting bridges, then release the root and listener
        // by dropping the controller (it never started, so nothing is serving).
        if let Err(write_error) = shared_host::write_state(
            root,
            policy,
            HostState::Failed,
            Some(startup_error.to_string()),
        ) {
            eprintln!(
                "LOTUS: cannot publish the failed state at {}: {write_error}",
                shared_host::state_path(root).display()
            );
        }
        eprintln!("LOTUS: {startup_error}");
        Startup::Quit
    }
}

/// Publish the Ready state, or return the exact launcher log line for
/// the failure. A failed Ready write is fatal (E2.6): bridges would
/// otherwise wait out their startup timeout against an undiscoverable
/// host.
fn publish_ready(root: &Path, policy: &RequestPolicy) -> Result<(), String> {
    shared_host::write_state(root, policy, HostState::Ready, None).map_err(|error| {
        format!(
            "LOTUS: cannot publish the ready state at {}: {error}; bridges cannot attach to this host",
            shared_host::state_path(root).display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::publish_ready;
    use super::publish_startup_state;
    use super::Startup;
    use lotus_desktop::shared_host;
    use lotus_desktop::shared_host::RequestPolicy;
    use lotus_session::supervisor::HostConfig;

    /// E2.6: an unwritable state path fails Ready immediately with the
    /// exact launcher message instead of a silent 20-second bridge wait.
    #[cfg(unix)]
    #[test]
    fn publish_ready_names_the_state_path_on_failure() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "lotus-ready-fail-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        std::fs::create_dir_all(&root).expect("root dir");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), &root);
        let policy = RequestPolicy::of(&config, shared_host::BackendKind::Custom);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500))
            .expect("make root read-only");
        let message = publish_ready(&root, &policy).expect_err("read-only root refuses");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("restore root");
        let path = shared_host::state_path(&root);
        assert!(
            message.starts_with(&format!(
                "LOTUS: cannot publish the ready state at {}: ",
                path.display()
            )),
            "message names the state path: {message}"
        );
        assert!(
            message.ends_with("; bridges cannot attach to this host"),
            "message states the consequence: {message}"
        );
        drop(std::fs::remove_dir_all(&root));
    }

    /// E2.6: an unpublishable Ready is the exit-1 decision, and a
    /// controller that never started quits instead.
    #[cfg(unix)]
    #[test]
    fn unpublishable_ready_exits_and_a_missing_controller_quits() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "lotus-startup-fail-{}",
            lotus_protocol::envelope::SessionUuid::generate()
        ));
        std::fs::create_dir_all(&root).expect("root dir");
        let config = HostConfig::new(std::env::current_exe().expect("exe"), &root);
        let policy = RequestPolicy::of(&config, shared_host::BackendKind::Custom);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500))
            .expect("make root read-only");
        let ready = publish_startup_state(&root, &policy, true, "");
        let missing = publish_startup_state(&root, &policy, false, "worker missing");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .expect("restore root");
        assert_eq!(
            ready,
            Startup::ExitFailure,
            "a host bridges cannot discover must exit nonzero"
        );
        assert_eq!(
            missing,
            Startup::Quit,
            "a controller that never started quits"
        );
        drop(std::fs::remove_dir_all(&root));
    }
}
