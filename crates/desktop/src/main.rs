//! Windowed LOTUS: one shared host per storage root.
//!
//! An ordinary launch, a packaged Desktop launch and `--mcp-host` (SharedDesktop) all
//! start the persistent host or ask the running one to activate. `--mcp` is a stdio bridge
//! to that host; `--mcp-stdio` stays explicitly isolated with its own single client. With
//! no `host.json` the launch resolver creates or reads the packaged configuration
//! (`--data-dir`, `--backend`, `--fixture`).
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{App, AppContext, Bounds};
#[cfg(not(feature = "silvestris-ui"))]
use gpui::{TitlebarOptions, WindowBounds, WindowOptions};
use lotus_desktop::desktop_controller::McpMode;
use lotus_desktop::lotus_window::LotusWindow;
use lotus_desktop::shared_host::{self, Blocked, HostState, RequestPolicy};
use lotus_session::host_resolve::{self, Backend, Launch, Locations};
use lotus_session::root_lock::HostLock;
use lotus_session::supervisor::{parse_asset_dir, HostConfig};

const USAGE: &str = "usage: lotus-desktop [--mcp | --mcp-host | --mcp-stdio] [host.json] [--data-dir DIR] [--backend CITnLO|AZAHAR] [--fixture FILE.3dsx] [--configure-only] [--asset-dir handle=path ...] [--theme aqua-light|aqua-dark|geist-light|geist-dark (silvestris-ui)]";

gpui::actions!(lotus, [QuitSharedHost]);

#[cfg(feature = "silvestris-ui")]
type InitialTheme = silvestris::ThemeId;
#[cfg(not(feature = "silvestris-ui"))]
type InitialTheme = ();

fn main() {
    let mut mcp = McpMode::Off;
    let mut bridge = false;
    let mut config_path = None;
    let mut data_dir = None;
    let mut backend = None;
    let mut fixture = None;
    let mut configure_only = false;
    let mut asset_dirs = Vec::new();
    #[cfg_attr(not(feature = "silvestris-ui"), allow(unused_mut))]
    let mut initial_theme: Option<InitialTheme> = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--theme" {
            #[cfg(feature = "silvestris-ui")]
            {
                initial_theme = arguments.next().and_then(|value| {
                    lotus_desktop::ui_framework::parse_theme(&value.to_string_lossy())
                });
                if initial_theme.is_none() {
                    eprintln!("--theme expects a supported theme\n{USAGE}");
                    std::process::exit(2);
                }
            }
            #[cfg(not(feature = "silvestris-ui"))]
            {
                eprintln!("--theme requires a build with silvestris-ui");
                std::process::exit(2);
            }
        } else if argument == "--data-dir" {
            data_dir = Some(
                arguments
                    .next()
                    .ok_or_else(|| "--data-dir expects DIR".to_string())
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|error| {
                        eprintln!("{error}\n{USAGE}");
                        std::process::exit(2);
                    }),
            );
        } else if argument == "--backend" {
            let value = arguments.next().unwrap_or_default();
            backend = Backend::parse(&value.to_string_lossy()).or_else(|| {
                eprintln!("--backend expects CITnLO or AZAHAR\n{USAGE}");
                std::process::exit(2);
            });
        } else if argument == "--fixture" {
            fixture = Some(
                arguments
                    .next()
                    .ok_or_else(|| "--fixture expects FILE.3dsx".to_string())
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|error| {
                        eprintln!("{error}\n{USAGE}");
                        std::process::exit(2);
                    }),
            );
        } else if argument == "--configure-only" {
            configure_only = true;
        } else if argument == "--asset-dir" {
            let parsed = arguments
                .next()
                .ok_or_else(|| "--asset-dir expects handle=path".to_string())
                .and_then(|value| parse_asset_dir(&value.to_string_lossy()));
            match parsed {
                Ok(entry) => asset_dirs.push(entry),
                Err(error) => {
                    eprintln!("{error}\n{USAGE}");
                    std::process::exit(2);
                }
            }
        } else if argument == "--mcp-stdio" {
            require_first_mcp_mode(mcp);
            mcp = McpMode::Stdio;
        } else if argument == "--mcp" {
            require_first_mcp_mode(mcp);
            bridge = true;
        } else if argument == "--mcp-host" {
            require_first_mcp_mode(mcp);
            mcp = McpMode::Shared;
        } else if argument == "--help" || argument == "-h" {
            eprintln!("{USAGE}");
            return;
        } else if config_path.is_none() {
            config_path = Some(argument);
        } else {
            eprintln!("{USAGE}");
            std::process::exit(2);
        }
    }
    let resolved = host_resolve::resolve(
        Launch {
            config: config_path.map(std::path::PathBuf::from),
            data_dir,
            backend,
            fixture,
            asset_dirs,
        },
        &Locations::from_process(),
    )
    .unwrap_or_else(|error| {
        eprintln!("LOTUS: {error}");
        std::process::exit(2);
    });
    if std::env::var_os("LOTUS_DESKTOP_PREFERENCES").is_none() {
        std::env::set_var("LOTUS_DESKTOP_PREFERENCES", &resolved.desktop_preferences);
    }
    if configure_only {
        match &resolved.config_path {
            Some(path) => println!("{}", path.display()),
            None => eprintln!("LOTUS: no configuration file for this launch"),
        }
        return;
    }
    let config = resolved.config;
    if bridge {
        bridge_stdio(config);
        return;
    }
    // Ordinary and packaged desktop launches share one host; --mcp-stdio never does.
    if mcp == McpMode::Off {
        mcp = McpMode::Shared;
    }
    let host_root = if mcp == McpMode::Shared {
        Some(prepare_host(&config))
    } else {
        None
    };
    run_window(config, mcp, host_root, initial_theme);
}

/// Resolve the shared host for this storage root, activating a live one or claiming the
/// root for a new host. A second desktop never touches the first host's stores.
fn prepare_host(config: &HostConfig) -> (std::path::PathBuf, RequestPolicy, HostLock) {
    let policy = RequestPolicy::of(config);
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
                        activate_and_exit(&root);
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
                return (root, policy, ownership);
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

fn activate_and_exit(root: &Path) -> ! {
    shared_host::request_activation(root).unwrap_or_else(|error| {
        eprintln!("LOTUS: cannot ask the running desktop to activate: {error}");
        std::process::exit(1);
    });
    eprintln!(
        "LOTUS is already running for {}; asked it to activate.",
        root.display()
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
fn bridge_stdio(config: HostConfig) {
    let endpoint = shared_host::Endpoint::for_config(&config).unwrap_or_else(|error| {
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
    if let Err(error) = endpoint.bridge(&config, &executable, &arguments) {
        eprintln!("LOTUS shared MCP: {error}");
        std::process::exit(1);
    }
}

fn run_window(
    config: HostConfig,
    mcp: McpMode,
    host: Option<(std::path::PathBuf, RequestPolicy, HostLock)>,
    #[cfg_attr(not(feature = "silvestris-ui"), allow(unused_variables))] initial_theme: Option<
        InitialTheme,
    >,
) {
    gpui_platform::application().run(move |cx: &mut App| {
        if mcp == McpMode::Shared {
            cx.bind_keys([gpui::KeyBinding::new("ctrl-shift-q", QuitSharedHost, None)]);
            cx.on_action(|_: &QuitSharedHost, cx| cx.quit());
        }
        #[cfg(feature = "silvestris-ui")]
        if let Err(error) = lotus_desktop::ui_framework::initialize(initial_theme, cx) {
            eprintln!("cannot initialize Silvestris: {error}");
            cx.quit();
            return;
        }
        let bounds = Bounds::centered(None, gpui::size(gpui::px(1280.0), gpui::px(880.0)), cx);
        let options = {
            #[cfg(feature = "silvestris-ui")]
            {
                let mut options = silvestris::window_role::role_options(
                    silvestris::window_role::WindowRole::Document,
                    "LOTUS",
                    bounds,
                    cx,
                );
                // Role options use a generic minimum; Lotus's main window has
                // a larger measured minimum that must survive role adoption.
                options.window_min_size = Some(gpui::size(gpui::px(720.), gpui::px(560.)));
                options
            }
            #[cfg(not(feature = "silvestris-ui"))]
            {
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("LOTUS".into()),
                        ..Default::default()
                    }),
                    window_min_size: Some(gpui::size(gpui::px(720.0), gpui::px(560.0))),
                    ..Default::default()
                }
            }
        };
        let (root, policy, ownership) = match host {
            Some((root, policy, ownership)) => (Some(root), Some(policy), Some(ownership)),
            None => (None, None, None),
        };
        let build = |window: &mut gpui::Window, cx: &mut App| match ownership {
            Some(ownership) => cx.new(|cx| LotusWindow::new_host(config, ownership, window, cx)),
            None => cx.new(|cx| LotusWindow::new(Some(config), mcp, window, cx)),
        };
        #[cfg(feature = "silvestris-ui")]
        let opened = silvestris::chrome::open_window(options, cx, build);
        #[cfg(not(feature = "silvestris-ui"))]
        let opened = cx.open_window(options, build);
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) => {
                if let (Some(root), Some(policy)) = (&root, &policy) {
                    let _ = shared_host::write_state(
                        root,
                        policy,
                        HostState::Failed,
                        Some(error.to_string()),
                    );
                }
                eprintln!("LOTUS: cannot open the window: {error}");
                cx.quit();
                return;
            }
        };
        let (started, startup_error) = handle
            .update(cx, |view, _, _| {
                (
                    view.controller_started(),
                    view.startup_error_text().to_string(),
                )
            })
            .unwrap_or((false, "the LOTUS window closed during startup".to_string()));
        if let (Some(root), Some(policy)) = (&root, &policy) {
            if started {
                let _ = shared_host::write_state(root, policy, HostState::Ready, None);
            } else {
                // Report the cause to waiting bridges, then release the root and listener
                // by dropping the controller (it never started, so nothing is serving).
                let _ = shared_host::write_state(
                    root,
                    policy,
                    HostState::Failed,
                    Some(startup_error.clone()),
                );
                eprintln!("LOTUS: {startup_error}");
                cx.quit();
                return;
            }
        } else if !started {
            eprintln!("LOTUS: {startup_error}");
        }
        #[cfg(windows)]
        let _ = handle.update(cx, |_, window, _| ensure_visible(window));
        cx.activate(true);
    });
}

fn require_first_mcp_mode(mode: McpMode) {
    if mode != McpMode::Off {
        eprintln!("Choose one MCP mode.\n{USAGE}");
        std::process::exit(2);
    }
}

/// Show the window if the launching process hid it.
///
/// A parent that sets `STARTF_USESHOWWINDOW` with `SW_HIDE` (Node's `windowsHide`, used by
/// MCP clients spawning stdio servers) makes Windows apply `SW_HIDE` to the process's first
/// show request, which here is GPUI's `SetWindowPlacement` in `WindowsWindow::new`
/// (gpui_windows `window.rs`). A later `ShowWindow` is honoured (tests/test_window_visible.py).
#[cfg(windows)]
fn ensure_visible(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{IsWindowVisible, ShowWindow, SW_SHOWNORMAL},
    };
    // gpui::Window has an inherent `window_handle()`; call the raw-window-handle trait.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
    // SAFETY: `hwnd` is the live top-level window GPUI just created on this thread.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        }
    }
}
