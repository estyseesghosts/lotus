//! Showing the main window when the launcher hid it.
//!
//! This wraps Windows OS APIs: `IsWindowVisible` and `ShowWindow` have no safe
//! binding in our dependencies (`windows` exposes the raw FFI), so calling
//! them requires `unsafe`. Performance is not the reason for the wrapper: it
//! runs once at startup. The leaf keeps the handle conversion and the calls
//! together behind a safe `ensure_visible`.

use gpui::Window;

/// Show the window if the launching process hid it.
///
/// A parent that sets `STARTF_USESHOWWINDOW` with `SW_HIDE` (Node's `windowsHide`, used by
/// MCP clients spawning stdio servers) makes Windows apply `SW_HIDE` to the process's first
/// show request, which here is GPUI's `SetWindowPlacement` in `WindowsWindow::new`
/// (gpui_windows `window.rs`). A later `ShowWindow` is honoured (tests/test_window_visible.py).
pub fn ensure_visible(window: &Window) {
    use raw_window_handle::HasWindowHandle;
    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    use windows::Win32::UI::WindowsAndMessaging::ShowWindow;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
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
            let _was_visible = ShowWindow(hwnd, SW_SHOWNORMAL);
        }
    }
}
