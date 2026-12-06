//! Windowed LOTUS.
//!
//! On Windows `--mcp` bridges stdio to a shared desktop. `--mcp-host`
//! opens that desktop directly, and `--mcp-stdio` serves one client.
//! With no `host.json` the launch resolver creates or reads the packaged
//! configuration (`--data-dir`, `--backend`, `--fixture`).
use gpui::{App, AppContext, Bounds};
#[cfg(not(feature = "silvestris-ui"))]
use gpui::{TitlebarOptions, WindowBounds, WindowOptions};
use lotus_desktop::desktop_controller::McpMode;
use lotus_desktop::lotus_window::LotusWindow;
use lotus_session::host_resolve::{self, Backend, Launch, Locations};
use lotus_session::supervisor::parse_asset_dir;

const USAGE: &str = "usage: lotus-desktop [--mcp | --mcp-host (Windows) | --mcp-stdio] [host.json] [--data-dir DIR] [--backend CITnLO|AZAHAR] [--fixture FILE.3dsx] [--configure-only] [--asset-dir handle=path ...] [--theme aqua-light|aqua-dark|geist-light|geist-dark (silvestris-ui)]";

#[cfg(windows)]
gpui::actions!(lotus, [QuitSharedHost]);

fn main() {
    let mut mcp = McpMode::Off;
    #[cfg(windows)]
    let mut bridge = false;
    let mut config_path = None;
    let mut data_dir = None;
    let mut backend = None;
    let mut fixture = None;
    let mut configure_only = false;
    let mut asset_dirs = Vec::new();
    #[cfg(feature = "silvestris-ui")]
    let mut initial_theme = None;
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
            #[cfg(windows)]
            {
                bridge = true;
                mcp = McpMode::Shared;
            }
            #[cfg(not(windows))]
            {
                mcp = McpMode::Stdio;
            }
        } else if cfg!(windows) && argument == "--mcp-host" {
            #[cfg(windows)]
            {
                require_first_mcp_mode(mcp);
                mcp = McpMode::Shared;
            }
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
    #[cfg(windows)]
    let _host_lock = if mcp == McpMode::Shared || bridge {
        let endpoint = lotus_desktop::local_mcp::Endpoint::for_config(&config)
            .unwrap_or_else(shared_mcp_error);
        if bridge {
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
            let executable = std::env::current_exe().unwrap_or_else(shared_mcp_error);
            endpoint
                .bridge(&executable, &arguments)
                .unwrap_or_else(shared_mcp_error);
            return;
        }
        let Some(lock) = endpoint.claim_host().unwrap_or_else(shared_mcp_error) else {
            eprintln!("LOTUS already has a shared desktop for this storage root. Open it from the taskbar.");
            return;
        };
        Some(lock)
    } else {
        None
    };
    gpui_platform::application().run(move |cx: &mut App| {
        #[cfg(windows)]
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
        let build = |window: &mut gpui::Window, cx: &mut App| {
            cx.new(|cx| LotusWindow::new(Some(config), mcp, window, cx))
        };
        #[cfg(feature = "silvestris-ui")]
        #[cfg_attr(not(windows), allow(unused_variables))]
        let handle =
            silvestris::chrome::open_window(options, cx, build).expect("open LOTUS window");
        #[cfg(not(feature = "silvestris-ui"))]
        #[cfg_attr(not(windows), allow(unused_variables))]
        let handle = cx.open_window(options, build).expect("open LOTUS window");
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

#[cfg(windows)]
fn shared_mcp_error<T>(error: std::io::Error) -> T {
    eprintln!("LOTUS shared MCP: {error}");
    std::process::exit(1);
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
